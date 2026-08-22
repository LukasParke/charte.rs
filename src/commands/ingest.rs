//! ingest command: normalize existing contract artifacts (OpenAPI, JSON Schema,
//! Prisma models, SQL DDL) into an OpenAPI 3.1 document.

use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use serde_json::{Map, Value};

use crate::commands::Outcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum IngestKind {
    Openapi,
    JsonSchema,
    Prisma,
    Sql,
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum LedgerAction {
    /// Append the current extraction to the ledger.
    Record,
    /// Verify ledger integrity (hash chain).
    Verify,
    /// Print the per-endpoint history report.
    Report,
}

#[derive(Debug, clap::Args)]
pub struct IngestArgs {
    #[arg(long = "kind", value_enum, default_value_t = IngestKind::Openapi)]
    pub kind: IngestKind,
    /// Input artifact paths.
    pub inputs: Vec<PathBuf>,
    #[arg(short, long)]
    pub output: PathBuf,
    /// Merge multiple inputs into one document.
    #[arg(long, default_value_t = false)]
    pub merge: bool,
}

/// Build an empty-but-valid OpenAPI 3.1 document skeleton.
fn empty_doc() -> Value {
    let mut root = Map::new();
    root.insert("openapi".into(), Value::String("3.1.0".into()));
    let mut info = Map::new();
    info.insert("title".into(), Value::String("Ingested contract".into()));
    info.insert("version".into(), Value::String("0.0.0".into()));
    root.insert("info".into(), Value::Object(info));
    root.insert("paths".into(), Value::Object(Map::new()));
    Value::Object(root)
}

/// Ensure `components` (and optionally a named sub-object) exists, returning a
/// mutable handle to the sub-object (created as `{}` when missing).
fn components_entry<'a>(doc: &'a mut Value, section: &str) -> &'a mut Map<String, Value> {
    let root = doc.as_object_mut().expect("document is an object");
    let comps = root
        .entry("components")
        .or_insert_with(|| Value::Object(Map::new()));
    let comps = comps.as_object_mut().expect("components is an object");
    comps
        .entry(section.to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .expect("component section is an object")
}

/// Union `src` into `dst` for the given top-level key plus every component
/// section; existing keys in `dst` win over `src`.
fn union_docs(dst: &mut Value, src: &Value) {
    if let Some(paths) = src.get("paths").and_then(Value::as_object) {
        let dst_paths = dst
            .as_object_mut()
            .unwrap()
            .entry("paths")
            .or_insert_with(|| Value::Object(Map::new()));
        merge_maps(
            dst_paths.as_object_mut().expect("paths is an object"),
            paths,
        );
    }
    if let Some(comps) = src.get("components").and_then(Value::as_object) {
        for (section, entries) in comps {
            if let Some(entries) = entries.as_object() {
                let dst_section = components_entry(dst, section);
                merge_maps(dst_section, entries);
            }
        }
    }
}

fn merge_maps(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    for (k, v) in src {
        dst.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

/// Normalize any OpenAPI-flavored document to 3.1: upgrades Swagger 2.0 when
/// detected, fills required skeleton fields, and leaves 3.x mostly untouched.
fn normalize_openapi(mut doc: Value) -> Result<Value, String> {
    if !doc.is_object() {
        return Err("input is not an OpenAPI object document".into());
    }
    if doc.get("swagger").is_some() {
        doc = upgrade_swagger2(doc);
    }
    let root = doc.as_object_mut().expect("checked above");
    root.insert("openapi".into(), Value::String("3.1.0".into()));
    root.remove("swagger");
    if !root.contains_key("info") || !root["info"].is_object() {
        let mut info = Map::new();
        info.insert("title".into(), Value::String("Ingested contract".into()));
        info.insert("version".into(), Value::String("0.0.0".into()));
        root.insert("info".into(), Value::Object(info));
    }
    root.entry("paths")
        .or_insert_with(|| Value::Object(Map::new()));
    Ok(doc)
}

/// Convert a Swagger 2.0 document to OpenAPI 3.1: definitions/responses move
/// under `components`, per-response `schema` becomes `content`, and
/// host/basePath become `servers`.
fn upgrade_swagger2(mut doc: Value) -> Value {
    let root = doc.as_object_mut().expect("swagger doc is an object");

    // Move top-level reusable parts into components.
    let mut components = Map::new();
    for (old_key, section) in [("definitions", "schemas"), ("responses", "responses")] {
        if let Some(entries) = root.remove(old_key)
            && let Some(obj) = entries.as_object()
        {
            components.insert(section.to_string(), Value::Object(obj.clone()));
        }
    }
    if !components.is_empty() {
        root.insert("components".into(), Value::Object(components));
    }

    // host + basePath -> servers.
    let host = root.remove("host").and_then(|h| scheme_prefix(&h));
    let base_path = root
        .remove("basePath")
        .and_then(|b| b.as_str().map(String::from))
        .unwrap_or_default();
    if host.is_some() || !base_path.is_empty() {
        let mut url = host.unwrap_or_default();
        url.push_str(base_path.trim_end_matches('/'));
        let mut server = Map::new();
        server.insert("url".into(), Value::String(url));
        root.insert("servers".into(), Value::Array(vec![Value::Object(server)]));
    }

    // Per-operation response `schema` -> content.application/json.schema.
    if let Some(paths) = root.get_mut("paths").and_then(Value::as_object_mut) {
        for (_p, item) in paths.iter_mut() {
            if let Some(ops) = item.as_object_mut() {
                for (_m, op) in ops.iter_mut() {
                    upgrade_operation_responses(op);
                }
            }
        }
    }

    doc
}

fn scheme_prefix(host: &Value) -> Option<String> {
    host.as_str().map(|h| format!("https://{h}"))
}

fn upgrade_operation_responses(op: &mut Value) {
    let Some(responses) = op.get_mut("responses").and_then(Value::as_object_mut) else {
        return;
    };
    for (_code, resp) in responses.iter_mut() {
        let Some(resp_obj) = resp.as_object_mut() else {
            continue;
        };
        if let Some(schema) = resp_obj.remove("schema") {
            let mut media = Map::new();
            media.insert("schema".into(), schema);
            let mut content = Map::new();
            content.insert("application/json".into(), Value::Object(media));
            resp_obj.insert("content".into(), Value::Object(content));
        }
        resp_obj.remove("produces");
    }
    if let Some(op_obj) = op.as_object_mut() {
        op_obj.remove("consumes");
        op_obj.remove("produces");
    }
}

/// Wrap JSON Schema definition(s) as component schemas in an empty document.
/// Recognizes `definitions` / `$defs` maps; otherwise the whole document
/// becomes one schema named after its file stem.
fn json_schema_to_doc(doc: Value, name_hint: &str) -> Result<Value, String> {
    let mut out = empty_doc();
    let schemas = components_entry(&mut out, "schemas");
    if let Some(defs) = doc
        .get("$defs")
        .or_else(|| doc.get("definitions"))
        .and_then(Value::as_object)
    {
        for (name, schema) in defs {
            schemas.insert(name.clone(), schema.clone());
        }
    } else {
        schemas.insert(name_hint.to_string(), doc);
    }
    Ok(out)
}

/// Parse `model Name { ... }` blocks from Prisma schema text and emit one
/// component schema per model.
fn prisma_to_doc(text: &str) -> Result<Value, String> {
    let mut out = empty_doc();
    let schemas = components_entry(&mut out, "schemas");

    let mut current: Option<(String, Map<String, Value>, Vec<String>)> = None;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("model ") {
            let name = rest
                .split_whitespace()
                .next()
                .ok_or_else(|| "malformed model declaration".to_string())?
                .to_string();
            current = Some((name, Map::new(), Vec::new()));
            continue;
        }
        if line.starts_with('}') {
            flush_model(&mut *schemas, &mut current);
            continue;
        }
        if let Some((_name, props, required)) = current.as_mut() {
            let mut tokens = line.split_whitespace();
            let (Some(field), Some(ty)) = (tokens.next(), tokens.next()) else {
                continue; // attribute-only or malformed line: ignore
            };
            if field.starts_with("@@") {
                continue;
            }
            props.insert(field.to_string(), prisma_type(ty));
            if !ty.ends_with('?') {
                required.push(field.to_string());
            }
        }
    }
    // Flush a trailing block missing its closing brace.
    flush_model(&mut *schemas, &mut current);

    if schemas.is_empty() {
        return Err("no Prisma models found".into());
    }
    Ok(out)
}

/// Insert the accumulated model as `{type: object, properties, required}`.
fn flush_model(
    schemas: &mut Map<String, Value>,
    current: &mut Option<(String, Map<String, Value>, Vec<String>)>,
) {
    if let Some((name, props, required)) = current.take() {
        let mut schema = Map::new();
        schema.insert("type".into(), Value::String("object".into()));
        schema.insert("properties".into(), Value::Object(props));
        if !required.is_empty() {
            schema.insert(
                "required".into(),
                Value::Array(required.into_iter().map(Value::String).collect()),
            );
        }
        schemas.insert(name, Value::Object(schema));
    }
}

fn strip_comment(line: &str) -> &str {
    match line.find("//") {
        Some(idx) => &line[..idx],
        None => line,
    }
}

/// Map one Prisma field type (with optional `?` / `[]` markers) to a schema.
fn prisma_type(ty: &str) -> Value {
    if let Some(item_ty) = ty.strip_suffix("[]") {
        let mut arr = Map::new();
        arr.insert("type".into(), Value::String("array".into()));
        arr.insert("items".into(), prisma_type(item_ty));
        return Value::Object(arr);
    }
    let base = ty.trim_end_matches('?');
    match base {
        "String" => scalar("string", None),
        "Int" | "BigInt" => scalar("integer", None),
        "Float" | "Decimal" => scalar("number", None),
        "Boolean" => scalar("boolean", None),
        "DateTime" => scalar("string", Some("date-time")),
        "Json" => Value::Object(Map::new()),
        // Unknown (another model): reference it as a component.
        other => {
            let mut r = Map::new();
            r.insert(
                "$ref".into(),
                Value::String(format!("#/components/schemas/{other}")),
            );
            Value::Object(r)
        }
    }
}

fn scalar(ty: &str, format: Option<&str>) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), Value::String(ty.into()));
    if let Some(f) = format {
        m.insert("format".into(), Value::String(f.into()));
    }
    Value::Object(m)
}

/// Regex-free CREATE TABLE parser: finds each `CREATE TABLE name (` header and
/// consumes column lines until the statement-closing parenthesis.
fn sql_to_doc(text: &str) -> Result<Value, String> {
    let mut out = empty_doc();
    let schemas = components_entry(&mut out, "schemas");
    let upper = text.to_uppercase();

    let mut cursor = 0usize;
    while let Some(header_off) = upper[cursor..].find("CREATE TABLE") {
        let after = cursor + header_off + "CREATE TABLE".len();
        let rest = &text[after..];
        let Some(open_rel) = rest.find('(') else {
            break;
        };
        let table_name = extract_table_name(&rest[..open_rel])
            .ok_or_else(|| "CREATE TABLE without a table name".to_string())?;
        let body_start = after + open_rel + 1;

        // Find the matching close paren for this column list.
        let body_text = &text[body_start..];
        let mut depth = 1i32;
        let mut end_rel = body_text.len();
        for (idx, ch) in body_text.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end_rel = idx;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &body_text[..end_rel];
        let schema = parse_sql_columns(body);
        schemas.insert(table_name, schema);
        cursor = body_start + end_rel + 1;
        if cursor >= text.len() {
            break;
        }
    }

    if schemas.is_empty() {
        return Err("no CREATE TABLE statements found".into());
    }
    Ok(out)
}

/// Pull the table name from the text between `CREATE TABLE` and `(`, skipping
/// IF NOT EXISTS and quoting while preserving the identifier's case.
fn extract_table_name(header: &str) -> Option<String> {
    let mut rest = header.trim_start();
    loop {
        let (tok, tail) = take_identifier(rest)?;
        match tok.to_ascii_uppercase().as_str() {
            "IF" | "NOT" | "EXISTS" | "" => rest = tail.trim_start(),
            _ => return Some(tok.to_string()),
        }
    }
}

/// Take the next identifier from `s`: a quoted span (`"..."`, backticks, or
/// `[...]`, which may contain spaces) or a whitespace-delimited word.
/// Returns the unquoted identifier and the remainder of `s`.
fn take_identifier(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let open = s.chars().next()?;
    if open == '"' || open == '`' || open == '[' {
        let close = match open {
            '"' => '"',
            '`' => '`',
            _ => ']',
        };
        let end = s[1..].find(close)? + 1;
        Some((&s[1..end], &s[end + 1..]))
    } else {
        match s.find(char::is_whitespace) {
            Some(idx) => Some((&s[..idx], &s[idx..])),
            None => Some((s, "")),
        }
    }
}

/// Keywords that mark a constraint line rather than a column definition.
const SQL_CONSTRAINT_KEYWORDS: [&str; 8] = [
    "PRIMARY",
    "FOREIGN",
    "UNIQUE",
    "CHECK",
    "CONSTRAINT",
    "KEY",
    "INDEX",
    "EXCLUDE",
];

fn parse_sql_columns(body: &str) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for raw in body.split(',') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let (Some(col), Some(ty)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        if SQL_CONSTRAINT_KEYWORDS.contains(&col.to_ascii_uppercase().as_str()) {
            continue;
        }
        let col = col.trim_matches(|c| c == '"' || c == '`');
        let rest = line[col.len() + ty.len()..].to_ascii_uppercase();
        props.insert(col.to_string(), sql_type(ty));

        // NOT NULL marks the column required; PRIMARY KEY implies NOT NULL.
        if rest.contains("NOT NULL") || rest.contains("PRIMARY KEY") {
            required.push(col.to_string());
        }
    }
    let mut schema = Map::new();
    schema.insert("type".into(), Value::String("object".into()));
    schema.insert("properties".into(), Value::Object(props));
    if !required.is_empty() {
        schema.insert(
            "required".into(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
    Value::Object(schema)
}

/// Map a SQL column type token onto an OpenAPI primitive.
fn sql_type(ty: &str) -> Value {
    let base: String = ty
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    match base.as_str() {
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "SERIAL" => scalar("integer", None),
        "VARCHAR" | "CHAR" | "TEXT" | "NVARCHAR" | "UUID" | "ENUM" => scalar("string", None),
        "BOOLEAN" | "BOOL" => scalar("boolean", None),
        "TIMESTAMP" | "DATETIME" | "DATE" | "TIME" => scalar("string", Some("date-time")),
        "DECIMAL" | "NUMERIC" | "FLOAT" | "DOUBLE" | "REAL" => scalar("number", None),
        _ => scalar("string", None),
    }
}

fn invalid_data(path: &Path, msg: String) -> Error {
    Error::new(ErrorKind::InvalidData, format!("{}: {msg}", path.display()))
}

/// Read one input artifact and convert it into an OpenAPI 3.1 document.
fn ingest_input(kind: IngestKind, path: &Path) -> std::io::Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::new(e.kind(), format!("cannot read {}: {e}", path.display())))?;
    let result = match kind {
        IngestKind::Openapi => {
            let doc = parse_document(&text).map_err(|msg| invalid_data(path, msg))?;
            normalize_openapi(doc)
        }
        IngestKind::JsonSchema => {
            let hint = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Schema")
                .to_string();
            let doc = parse_document(&text).map_err(|msg| invalid_data(path, msg))?;
            json_schema_to_doc(doc, &hint)
        }
        IngestKind::Prisma => prisma_to_doc(&text),
        IngestKind::Sql => sql_to_doc(&text),
    };
    result.map_err(|msg| invalid_data(path, msg))
}

/// Parse JSON first (most common), falling back to YAML.
fn parse_document(text: &str) -> Result<Value, String> {
    serde_json::from_str::<Value>(text)
        .or_else(|_| yaml_serde::from_str::<Value>(text))
        .map_err(|e| format!("cannot parse document: {e}"))
}

pub fn run(args: &IngestArgs) -> std::io::Result<Outcome> {
    if args.inputs.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "at least one input artifact is required",
        ));
    }
    if args.inputs.len() > 1 && !args.merge {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "multiple inputs require --merge",
        ));
    }

    let mut merged: Option<Value> = None;
    for input in &args.inputs {
        let doc = ingest_input(args.kind, input)?;
        merged = Some(match merged {
            None => doc,
            Some(mut acc) => {
                union_docs(&mut acc, &doc);
                acc
            }
        });
    }
    let doc = merged.expect("inputs checked non-empty");

    let json = serde_json::to_string_pretty(&doc)?;
    if let Some(parent) = args.output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(&args.output)?;
    file.write_all(json.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(Outcome::Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schemas(doc: &Value) -> &Map<String, Value> {
        doc["components"]["schemas"].as_object().expect("schemas")
    }

    #[test]
    fn openapi_3_passthrough_keeps_paths_and_fills_skeleton() {
        let text = r#"{
            "openapi": "3.0.0",
            "info": {"title": "Pets", "version": "1.0.0"},
            "paths": {"/pets": {"get": {"responses": {"200": {"description": "ok"}}}}}
        }"#;
        let doc = normalize_openapi(parse_document(text).unwrap()).unwrap();
        assert_eq!(doc["openapi"], json!("3.1.0"));
        assert_eq!(doc["info"]["title"], json!("Pets"));
        assert!(doc["paths"]["/pets"].is_object());
    }

    #[test]
    fn swagger2_is_upgraded_to_openapi31() {
        let text = r#"{
            "swagger": "2.0",
            "info": {"title": "Old", "version": "1.0"},
            "host": "example.com",
            "basePath": "/api",
            "paths": {"/ping": {"get": {"responses": {
                "200": {"description": "pong", "schema": {"type": "string"}}
            }}}},
            "definitions": {"Pet": {"type": "object"}},
            "responses": {"NotFound": {"description": "missing"}}
        }"#;
        let doc = normalize_openapi(parse_document(text).unwrap()).unwrap();
        assert_eq!(doc["openapi"], json!("3.1.0"));
        assert_eq!(doc["servers"][0]["url"], json!("https://example.com/api"));
        // definitions -> components/schemas
        assert!(schemas(&doc).contains_key("Pet"));
        assert_eq!(
            doc["components"]["responses"]["NotFound"]["description"],
            json!("missing")
        );
        // inline response schema moved into content
        let ok = &doc["paths"]["/ping"]["get"]["responses"]["200"];
        assert_eq!(
            ok["content"]["application/json"]["schema"]["type"],
            json!("string")
        );
        assert!(ok.get("schema").is_none());
        let get_op = doc["paths"]["/ping"]["get"].as_object().unwrap();
        assert!(!get_op.contains_key("consumes"));
        assert!(!get_op.contains_key("produces"));
    }

    #[test]
    fn yaml_openapi_input_is_parsed_and_normalized() {
        let text = "info:\n  title: Yaml Spec\n  version: '2'\npaths:\n  /y: {}\n";
        let doc = normalize_openapi(parse_document(text).unwrap()).unwrap();
        assert_eq!(doc["openapi"], json!("3.1.0"));
        assert_eq!(doc["info"]["title"], json!("Yaml Spec"));
        assert!(doc["paths"]["/y"].is_object());
    }

    #[test]
    fn prisma_models_become_component_schemas() {
        let text = "\nmodel User {\n  id        Int      @id @default(autoincrement())\n\
             email     String   @unique\n  name      String?\n  active    Boolean\n\
             createdAt DateTime\n  score     Float\n  posts     Post[]\n}\n";
        let doc = prisma_to_doc(text).unwrap();
        let user = &schemas(&doc)["User"];
        assert_eq!(user["properties"]["id"]["type"], json!("integer"));
        assert_eq!(user["properties"]["email"]["type"], json!("string"));
        assert_eq!(user["properties"]["active"]["type"], json!("boolean"));
        assert_eq!(user["properties"]["score"]["type"], json!("number"));
        assert_eq!(
            user["properties"]["createdAt"]["format"],
            json!("date-time")
        );
        // Post[] -> array of $ref
        assert_eq!(
            user["properties"]["posts"]["items"]["$ref"],
            json!("#/components/schemas/Post")
        );
        let required = user["required"].as_array().unwrap();
        assert!(required.contains(&json!("id")));
        assert!(!required.contains(&json!("name")));
    }

    #[test]
    fn sql_create_table_becomes_object_schema() {
        let text = "CREATE TABLE users (\n  id INT PRIMARY KEY,\n\
             name VARCHAR(255) NOT NULL,\n  bio TEXT,\n  active BOOLEAN,\n\
             created_at TIMESTAMP,\n  balance DECIMAL(10,2)\n);\n";
        let doc = sql_to_doc(text).unwrap();
        let users = &schemas(&doc)["users"];
        assert_eq!(users["properties"]["id"]["type"], json!("integer"));
        assert_eq!(users["properties"]["name"]["type"], json!("string"));
        assert_eq!(users["properties"]["bio"]["type"], json!("string"));
        assert_eq!(users["properties"]["active"]["type"], json!("boolean"));
        assert_eq!(
            users["properties"]["created_at"]["format"],
            json!("date-time")
        );
        assert_eq!(users["properties"]["balance"]["type"], json!("number"));
        let required = users["required"].as_array().unwrap();
        assert_eq!(required, &[json!("id"), json!("name")][..]);
    }

    #[test]
    fn sql_if_not_exists_quoted_names_and_multiple_tables_parse() {
        let text = "CREATE TABLE IF NOT EXISTS \"order items\" (\n  qty INTEGER NOT NULL\n);\n\
             CREATE TABLE tags (\n  id SERIAL PRIMARY KEY,\n  label TEXT NOT NULL\n);";
        let doc = sql_to_doc(text).unwrap();
        let items = &schemas(&doc)["order items"];
        assert_eq!(items["properties"]["qty"]["type"], json!("integer"));
        assert_eq!(items["required"], json!(["qty"]));
        let tags = &schemas(&doc)["tags"];
        assert_eq!(tags["properties"]["id"]["type"], json!("integer"));
        assert_eq!(tags["properties"]["label"]["type"], json!("string"));
    }

    #[test]
    fn json_schema_definitions_are_wrapped_as_components() {
        let text = r#"{
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": {
                "Address": {"type": "object", "properties": {"city": {"type": "string"}}}
            }
        }"#;
        let doc = json_schema_to_doc(parse_document(text).unwrap(), "Fallback").unwrap();
        assert!(schemas(&doc).contains_key("Address"));
        assert!(!schemas(&doc).contains_key("Fallback"));
        assert!(doc["paths"].as_object().unwrap().is_empty());

        // A bare schema wraps the whole document under the file-stem hint.
        let bare = json_schema_to_doc(json!({"type": "string"}), "Color").unwrap();
        assert_eq!(schemas(&bare)["Color"]["type"], json!("string"));
    }

    #[test]
    fn merge_unions_paths_and_components_later_wins() {
        let mut dst = json!({
            "openapi": "3.1.0",
            "info": {},
            "paths": {"/a": {"get": {}}},
            "components": {"schemas": {"Shared": {"type": "string"}, "OnlyFirst": {}}}
        });
        let src = json!({
            "openapi": "3.1.0",
            "info": {},
            "paths": {"/b": {"get": {}}, "/a": {"post": {}}},
            "components": {
                "schemas": {"Shared": {"type": "number"}},
                "responses": {"NotFound": {"description": "gone"}}
            }
        });
        union_docs(&mut dst, &src);
        let paths = dst["paths"].as_object().unwrap();
        assert!(paths.contains_key("/a") && paths.contains_key("/b"));
        // Existing dst keys win over src on conflict.
        assert!(dst["paths"]["/a"].get("get").is_some());
        assert!(schemas(&dst).contains_key("OnlyFirst"));
        assert_eq!(schemas(&dst)["Shared"]["type"], json!("string"));
        // New component sections are created on demand.
        assert_eq!(
            dst["components"]["responses"]["NotFound"]["description"],
            json!("gone")
        );
    }

    #[test]
    fn run_writes_merged_output_and_rejects_multi_input_without_merge() {
        let dir = std::env::temp_dir().join(format!("charte-ingest-{}", std::process::id()));

        // Two Prisma inputs merged into one document.
        let a = dir.join("a.prisma");
        let b = dir.join("b.prisma");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&a, "model Alpha {\n  id Int\n}").unwrap();
        std::fs::write(&b, "model Beta {\n  ok Boolean\n}").unwrap();
        let out = dir.join("merged.json");
        let res = run(&IngestArgs {
            kind: IngestKind::Prisma,
            inputs: vec![a.clone(), b.clone()],
            output: out.clone(),
            merge: true,
        })
        .unwrap();
        assert!(matches!(res, Outcome::Ok));
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert!(schemas(&doc).contains_key("Alpha"));
        assert!(schemas(&doc).contains_key("Beta"));

        // Multiple inputs without --merge is rejected.
        let err = run(&IngestArgs {
            kind: IngestKind::Prisma,
            inputs: vec![a.clone(), b],
            output: out.clone(),
            merge: false,
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);

        // Single SQL input without merge succeeds end-to-end.
        let t = dir.join("t.sql");
        std::fs::write(&t, "CREATE TABLE t (\n  n INT NOT NULL\n);").unwrap();
        let single = dir.join("single.json");
        run(&IngestArgs {
            kind: IngestKind::Sql,
            inputs: vec![t],
            output: single.clone(),
            merge: false,
        })
        .unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&single).unwrap()).unwrap();
        assert!(schemas(&doc)["t"]["properties"].get("n").is_some());

        // Unreadable input surfaces as an error.
        assert!(
            run(&IngestArgs {
                kind: IngestKind::Openapi,
                inputs: vec![dir.join("missing.yaml")],
                output: out,
                merge: true,
            })
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
