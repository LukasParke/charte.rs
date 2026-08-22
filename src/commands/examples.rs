//! `examples` command: mine request/response examples from existing test suites.
//!
//! Walks a repository for `*.test.ts` / `*.spec.ts` files, parses each with
//! tree-sitter-typescript, and extracts HTTP call patterns:
//!
//! - `fetch('/path', { method: 'POST', body: JSON.stringify({...}) })`
//! - `supertest(app).post('/path').send({...})`
//! - `expect(response.body).toEqual({...})`
//!
//! Extracted paths are matched (prefix-tolerant) against the operations of the
//! OpenAPI document generated for the same repository, and the mined examples
//! are attached per operation as an enrichment JSON document.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use tree_sitter::{Node, Parser};

use crate::commands::{Outcome, print_json};
use crate::ir::Operation;

/// HTTP verbs recognized in supertest-style call chains.
const HTTP_VERBS: [&str; 7] = ["get", "post", "put", "patch", "delete", "head", "options"];

/// Assertion methods whose argument is treated as a response body.
const BODY_ASSERTIONS: [&str; 3] = ["toEqual", "toStrictEqual", "toMatchObject"];

/// Test-runner entry points that establish a named test scope.
const TEST_RUNNERS: [&str; 3] = ["it", "test", "describe"];

#[derive(Debug, clap::Args)]
pub struct ExamplesArgs {
    pub repo: PathBuf,
    #[arg(long)]
    pub output: Option<PathBuf>,
}

pub fn run(args: &ExamplesArgs) -> std::io::Result<Outcome> {
    let repo = &args.repo;
    if !repo.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("repo directory not found: {}", repo.display()),
        ));
    }

    let test_files = collect_test_files(repo);

    // Generated operations to enrich. Generation is best-effort: a repo whose
    // sources are not recognized still yields its mined examples, just unmatched.
    let operations = match crate::generate(repo) {
        Ok(result) => result.document.operations,
        Err(_) => Vec::new(),
    };

    let mut entries = Vec::new();
    for path in &test_files {
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        let relative = relative_path(repo, path);
        entries.extend(mine_source(&source, &relative));
    }

    let report = build_report(repo, &operations, &entries, test_files.len());

    match &args.output {
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            let text = serde_json::to_string_pretty(&report)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            fs::write(path, text + "\n")?;
        }
        None => print_json(&report)?,
    }

    Ok(Outcome::Ok)
}

// ---------------------------------------------------------------------------
// Output model
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct ExamplesReport {
    schema_version: u16,
    repo: String,
    files_scanned: usize,
    operations: Vec<OperationExamples>,
    unmatched: Vec<UnmatchedRequest>,
}

#[derive(Debug, Serialize)]
struct OperationExamples {
    operation_key: String,
    method: String,
    path: String,
    examples: Vec<MinedExample>,
}

#[derive(Debug, Serialize)]
struct MinedExample {
    request_body: Value,
    response_body: Value,
    test_file: String,
}

#[derive(Debug, Serialize)]
struct UnmatchedRequest {
    method: String,
    path: String,
    test_file: String,
}

// ---------------------------------------------------------------------------
// Test-suite discovery
// ---------------------------------------------------------------------------

/// Directories never worth mining.
const SKIPPED_DIRS: [&str; 7] = [
    "node_modules",
    ".git",
    "dist",
    "build",
    "target",
    "coverage",
    "vendor",
];

fn collect_test_files(repo: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_test_files_recursive(repo, &mut files);
    files.sort();
    files
}

fn collect_test_files_recursive(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_dir() {
            if !SKIPPED_DIRS.contains(&name) {
                collect_test_files_recursive(&path, files);
            }
        } else if is_test_file(name) {
            files.push(path);
        }
    }
}

fn is_test_file(file_name: &str) -> bool {
    let Some(stem) = file_name
        .strip_suffix(".ts")
        .or_else(|| file_name.strip_suffix(".tsx"))
    else {
        return false;
    };
    stem.ends_with(".test") || stem.ends_with(".spec")
}

fn relative_path(repo: &Path, path: &Path) -> String {
    path.strip_prefix(repo)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Mining
// ---------------------------------------------------------------------------

/// One mined observation from a test file, in source order.
#[derive(Debug)]
enum MinedEntry {
    Request {
        method: String,
        path: String,
        body: Option<Value>,
        test_file: String,
        scope: String,
        order: usize,
    },
    Expectation {
        body: Value,
        test_file: String,
        scope: String,
        order: usize,
    },
}

impl MinedEntry {
    fn test_file(&self) -> &str {
        match self {
            MinedEntry::Request { test_file, .. } | MinedEntry::Expectation { test_file, .. } => {
                test_file
            }
        }
    }

    fn scope(&self) -> &str {
        match self {
            MinedEntry::Request { scope, .. } | MinedEntry::Expectation { scope, .. } => scope,
        }
    }

    fn order(&self) -> usize {
        match self {
            MinedEntry::Request { order, .. } | MinedEntry::Expectation { order, .. } => *order,
        }
    }
}

/// Parse TypeScript test source and extract requests + expectations.
fn mine_source(source: &str, test_file: &str) -> Vec<MinedEntry> {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        .is_err()
    {
        return Vec::new();
    }
    let Some(tree) = parser.parse(source, None) else {
        return Vec::new();
    };

    let mut scopes: Vec<String> = Vec::new();
    let mut order = 0usize;
    let mut entries = Vec::new();
    walk(
        tree.root_node(),
        source,
        test_file,
        &mut scopes,
        &mut order,
        &mut entries,
    );
    entries
}

fn walk<'a>(
    node: Node<'a>,
    source: &'a str,
    test_file: &'a str,
    scopes: &mut Vec<String>,
    order: &mut usize,
    entries: &mut Vec<MinedEntry>,
) {
    if node.kind() == "call_expression" {
        // Test-scope tracking: it/test/describe establish a named scope.
        if let Some(func) = node.child_by_field_name("function")
            && func.kind() == "identifier"
            && TEST_RUNNERS.contains(&node_text(func, source))
        {
            scopes.push(scope_label(node, source));
            let mut cursor = node.walk();
            let children: Vec<_> = node.children(&mut cursor).collect();
            for child in children {
                walk(child, source, test_file, scopes, order, entries);
            }
            scopes.pop();
            return;
        }

        // Request patterns.
        if let Some((method, path, body)) =
            match_fetch(node, source).or_else(|| match_supertest(node, source))
        {
            *order += 1;
            entries.push(MinedEntry::Request {
                method,
                path,
                body,
                test_file: test_file.to_string(),
                scope: scopes.join(" > "),
                order: *order,
            });
            // Recurse only into the arguments of a matched call so the matched
            // call chain itself is not re-matched, while nested assertions
            // (e.g. inside `.expect(res => ...)` callbacks) are still found.
            if let Some(args) = node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                let children: Vec<_> = args.children(&mut cursor).collect();
                for child in children {
                    walk(child, source, test_file, scopes, order, entries);
                }
            }
            return;
        }

        // Response-body assertions: expect(...).toEqual({...}) and friends.
        if let Some(body) = match_expectation(node, source) {
            *order += 1;
            entries.push(MinedEntry::Expectation {
                body,
                test_file: test_file.to_string(),
                scope: scopes.join(" > "),
                order: *order,
            });
            return;
        }
    }

    let mut cursor = node.walk();
    let children: Vec<_> = node.children(&mut cursor).collect();
    for child in children {
        walk(child, source, test_file, scopes, order, entries);
    }
}

fn node_text<'a>(node: Node<'a>, source: &'a str) -> &'a str {
    &source[node.start_byte()..node.end_byte()]
}

fn scope_label(call: Node, source: &str) -> String {
    call.child_by_field_name("arguments")
        .and_then(first_argument)
        .map(|arg| unquote(node_text(arg, source)))
        .unwrap_or_default()
}

fn first_argument(args: Node) -> Option<Node> {
    // Named children only: `children` also yields the `(`/`)` delimiters.
    let mut cursor = args.walk();
    args.named_children(&mut cursor)
        .find(|child| child.kind() != "comment")
}

fn second_argument(args: Node) -> Option<Node> {
    let mut cursor = args.walk();
    args.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .nth(1)
}

fn named_children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

// ---------------------------------------------------------------------------
// Call-pattern matchers
// ---------------------------------------------------------------------------

/// `fetch('/path', { method: 'POST', body: ... })`
fn match_fetch(call: Node, source: &str) -> Option<(String, String, Option<Value>)> {
    let func = call.child_by_field_name("function")?;
    if func.kind() != "identifier" || node_text(func, source) != "fetch" {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    let path = string_literal_value(first, source)?;

    let mut method = "GET".to_string();
    let mut body = None;
    if let Some(options) = second_argument(args)
        && options.kind() == "object"
    {
        for pair in named_children(options) {
            if pair.kind() != "pair" {
                continue;
            }
            let (Some(key), Some(value)) = (
                pair.child_by_field_name("key"),
                pair.child_by_field_name("value"),
            ) else {
                continue;
            };
            match unquote(node_text(key, source)).as_str() {
                "method" => {
                    let raw = unquote(node_text(value, source));
                    if !raw.is_empty() {
                        method = raw.to_ascii_uppercase();
                    }
                }
                "body" => body = Some(js_value(value, source)),
                _ => {}
            }
        }
    }
    Some((method, path, body))
}

/// `supertest(app).post('/path').send({...})` chains.
///
/// Walks the member-call chain from the outermost call down to the
/// `supertest(...)` origin, collecting the first HTTP-verb call (method + path)
/// and the outermost `.send(...)` payload.
fn match_supertest(call: Node, source: &str) -> Option<(String, String, Option<Value>)> {
    let mut method: Option<String> = None;
    let mut path: Option<String> = None;
    let mut body: Option<Value> = None;

    let mut current = call;
    loop {
        let func = current.child_by_field_name("function")?;
        if func.kind() != "member_expression" {
            return None;
        }
        let property = func.child_by_field_name("property")?;
        let property_name = node_text(property, source).to_ascii_lowercase();
        let object = func.child_by_field_name("object")?;

        if property_name == "send" && body.is_none() {
            body = current
                .child_by_field_name("arguments")
                .and_then(first_argument)
                .map(|arg| js_value(arg, source));
        } else if HTTP_VERBS.contains(&property_name.as_str()) && method.is_none() {
            method = Some(property_name.to_ascii_uppercase());
            path = current
                .child_by_field_name("arguments")
                .and_then(first_argument)
                .and_then(|arg| string_literal_value(arg, source));
        }

        if object.kind() != "call_expression" {
            return None;
        }
        if let Some(inner) = object.child_by_field_name("function")
            && inner.kind() == "identifier"
            && node_text(inner, source) == "supertest"
        {
            break;
        }
        current = object;
    }

    Some((method?, path?, body))
}

/// `expect(x).toEqual({...})` / `toMatchObject` / `toStrictEqual`.
fn match_expectation(call: Node, source: &str) -> Option<Value> {
    let func = call.child_by_field_name("function")?;
    if func.kind() != "member_expression" {
        return None;
    }
    let property = func.child_by_field_name("property")?;
    if !BODY_ASSERTIONS.contains(&node_text(property, source)) {
        return None;
    }
    let object = func.child_by_field_name("object")?;
    if object.kind() != "call_expression" {
        return None;
    }
    let inner = object.child_by_field_name("function")?;
    if inner.kind() != "identifier" || node_text(inner, source) != "expect" {
        return None;
    }
    call.child_by_field_name("arguments")
        .and_then(first_argument)
        .map(|arg| js_value(arg, source))
}

// ---------------------------------------------------------------------------
// JavaScript literal -> JSON value
// ---------------------------------------------------------------------------

fn js_value(node: Node, source: &str) -> Value {
    match node.kind() {
        "string" | "template_string" => {
            let raw = node_text(node, source);
            if node.kind() == "template_string" && raw.contains("${") {
                return Value::String(raw.to_string());
            }
            Value::String(unquote(raw))
        }
        "number" => {
            let raw = node_text(node, source);
            raw.parse::<i64>()
                .map(Value::from)
                .or_else(|_| raw.parse::<f64>().map(Value::from))
                .unwrap_or_else(|_| Value::String(raw.to_string()))
        }
        "identifier" | "undefined" => match node_text(node, source) {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "null" | "undefined" => Value::Null,
            // Bare references (variables, imports) can't be resolved; keep the
            // snippet so consumers still see what the test passed.
            raw => Value::String(raw.to_string()),
        },
        "object" => {
            let mut map = serde_json::Map::new();
            for child in named_children(node) {
                if child.kind() != "pair" {
                    continue; // spread elements and shorthands are dropped
                }
                if let (Some(key), Some(value)) = (
                    child.child_by_field_name("key"),
                    child.child_by_field_name("value"),
                ) {
                    map.insert(unquote(node_text(key, source)), js_value(value, source));
                }
            }
            Value::Object(map)
        }
        "array" => {
            let items: Vec<Value> = named_children(node)
                .into_iter()
                .filter(|child| child.kind() != "spread_element")
                .map(|child| js_value(child, source))
                .collect();
            Value::Array(items)
        }
        "parenthesized_expression" => named_children(node)
            .into_iter()
            .next()
            .map(|child| js_value(child, source))
            .unwrap_or(Value::Null),
        "call_expression" => match stringify_argument(node, source) {
            // JSON.stringify(x) -> x
            Some(arg) => js_value(arg, source),
            None => fallback_value(node, source),
        },
        _ => fallback_value(node, source),
    }
}

/// If `call` is `JSON.stringify(x)`, returns `x`.
fn stringify_argument<'a>(call: Node<'a>, source: &'a str) -> Option<Node<'a>> {
    let func = call.child_by_field_name("function")?;
    if func.kind() != "member_expression" {
        return None;
    }
    let object = func.child_by_field_name("object")?;
    let property = func.child_by_field_name("property")?;
    if node_text(object, source) != "JSON" || node_text(property, source) != "stringify" {
        return None;
    }
    call.child_by_field_name("arguments")
        .and_then(first_argument)
}

/// Last-resort conversion: try the raw text as JSON, else keep it as a string.
fn fallback_value(node: Node, source: &str) -> Value {
    let raw = node_text(node, source).trim();
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

/// Strip surrounding quotes and resolve the common escape sequences.
fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let inner = if bytes.len() >= 2
        && (bytes[0] == b'\'' || bytes[0] == b'"' || bytes[0] == b'`')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(escaped) => out.push(escaped),
            None => out.push('\\'),
        }
    }
    out
}

/// Path argument: a plain string/template literal without interpolation.
fn string_literal_value(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => Some(unquote(node_text(node, source))),
        "template_string" => {
            let raw = node_text(node, source);
            if raw.contains("${") {
                None
            } else {
                Some(unquote(raw))
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pairing + path matching + report
// ---------------------------------------------------------------------------

/// Pair each request with the first unconsumed expectation that follows it in
/// the same (test file, test scope). Returns
/// `(method, path, request_body, response_body, test_file)`.
fn pair_examples(entries: &[MinedEntry]) -> Vec<(String, String, Option<Value>, Value, String)> {
    let mut results = Vec::new();
    let mut used = vec![false; entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        let MinedEntry::Request {
            method, path, body, ..
        } = entry
        else {
            continue;
        };
        let response = entries[index + 1..]
            .iter()
            .enumerate()
            .position(|(offset, candidate)| {
                matches!(candidate, MinedEntry::Expectation { .. })
                    && candidate.test_file() == entry.test_file()
                    && candidate.scope() == entry.scope()
                    && candidate.order() > entry.order()
                    && !used[index + 1 + offset]
            })
            .map(|offset| {
                used[index + 1 + offset] = true;
                match &entries[index + 1 + offset] {
                    MinedEntry::Expectation { body, .. } => body.clone(),
                    _ => Value::Null,
                }
            })
            .unwrap_or(Value::Null);
        results.push((
            method.clone(),
            path.clone(),
            body.clone(),
            response,
            entry.test_file().to_string(),
        ));
    }
    results
}

fn split_segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

fn is_parameter_segment(segment: &str) -> bool {
    (segment.starts_with('{') && segment.ends_with('}')) || segment.starts_with(':')
}

/// Prefix-tolerant match: the operation path pattern (with `{param}` / `:param`
/// wildcards) must align with a suffix of the test path, so base-URL or
/// version prefixes present only on one side are tolerated.
fn path_matches(operation_path: &str, test_path: &str) -> bool {
    let pattern = split_segments(operation_path);
    let test = split_segments(test_path);
    if pattern.is_empty() || pattern.len() > test.len() {
        return false;
    }
    let offset = test.len() - pattern.len();
    pattern
        .iter()
        .zip(&test[offset..])
        .all(|(p, t)| is_parameter_segment(p) || p == t)
}

/// Normalize a raw URL/path string from a test: strip scheme + host, query, and
/// fragment; require a leading `/`.
fn normalize_request_path(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if let Some(scheme_end) = s.find("://") {
        let rest = &s[scheme_end + 3..];
        s = {
            let slash = rest.find('/')?;
            &rest[slash..]
        };
    }
    let s = s.split(['?', '#']).next().unwrap_or(s);
    if s.is_empty() || !s.starts_with('/') {
        return None;
    }
    Some(s.to_string())
}

fn operation_key(method: &str, path: &str) -> String {
    format!("{} {}", method.to_ascii_uppercase(), path)
}

fn build_report(
    repo: &Path,
    operations: &[Operation],
    entries: &[MinedEntry],
    files_scanned: usize,
) -> ExamplesReport {
    let mut by_operation: BTreeMap<String, OperationExamples> = BTreeMap::new();
    for operation in operations {
        let key = operation_key(&operation.method, &operation.path);
        by_operation
            .entry(key.clone())
            .or_insert_with(|| OperationExamples {
                operation_key: key,
                method: operation.method.to_ascii_uppercase(),
                path: operation.path.clone(),
                examples: Vec::new(),
            });
    }

    let mut unmatched = Vec::new();
    for (method, raw_path, request_body, response_body, test_file) in pair_examples(entries) {
        let Some(path) = normalize_request_path(&raw_path) else {
            continue;
        };
        let matched = operations.iter().position(|operation| {
            operation.method.eq_ignore_ascii_case(&method) && path_matches(&operation.path, &path)
        });
        match matched {
            Some(index) => {
                let key = operation_key(&operations[index].method, &operations[index].path);
                if let Some(slot) = by_operation.get_mut(&key) {
                    slot.examples.push(MinedExample {
                        request_body: request_body.unwrap_or(Value::Null),
                        response_body,
                        test_file,
                    });
                }
            }
            None => unmatched.push(UnmatchedRequest {
                method,
                path,
                test_file,
            }),
        }
    }

    ExamplesReport {
        schema_version: 1,
        repo: repo.display().to_string(),
        files_scanned,
        operations: by_operation.into_values().collect(),
        unmatched,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn requests(source: &str) -> Vec<(String, String, Option<Value>)> {
        mine_source(source, "app.spec.ts")
            .into_iter()
            .filter_map(|entry| match entry {
                MinedEntry::Request {
                    method, path, body, ..
                } => Some((method, path, body)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn fetch_pattern_extracts_method_path_and_body() {
        let source = r#"
            it('creates a user', async () => {
                const res = await fetch('/api/users', {
                    method: 'POST',
                    headers: { 'content-type': 'application/json' },
                    body: JSON.stringify({ name: 'Ada', roles: ['admin'], active: true }),
                });
                expect(res.json()).toEqual({ id: 42, name: 'Ada' });
            });
        "#;
        let mined = requests(source);
        assert_eq!(mined.len(), 1);
        let (method, path, body) = &mined[0];
        assert_eq!(method, "POST");
        assert_eq!(path, "/api/users");
        assert_eq!(
            body.as_ref().unwrap(),
            &json!({"name": "Ada", "roles": ["admin"], "active": true})
        );

        // The trailing expectation pairs as response body.
        let paired = pair_examples(&mine_source(source, "app.spec.ts"));
        assert_eq!(paired.len(), 1);
        assert_eq!(paired[0].3, json!({"id": 42, "name": "Ada"}));
    }

    #[test]
    fn supertest_chain_extracts_verb_path_and_send_payload() {
        let source = r#"
            describe('users', () => {
                it('lists users', async () => {
                    const res = await supertest(app)
                        .get('/api/v1/users')
                        .expect(200);
                    expect(res.body).toEqual({ users: [] });
                });

                it('updates a user', async () => {
                    const res = await supertest(app)
                        .patch('/api/v1/users/7')
                        .send({ name: 'Grace', email: 'grace@navy.mil' })
                        .expect(200);
                    expect(res.body).toEqual({ id: 7, name: 'Grace' });
                });
            });
        "#;
        let mined = requests(source);
        assert_eq!(mined.len(), 2);

        assert_eq!(mined[0].0, "GET");
        assert_eq!(mined[0].1, "/api/v1/users");
        assert!(mined[0].2.is_none());

        assert_eq!(mined[1].0, "PATCH");
        assert_eq!(mined[1].1, "/api/v1/users/7");
        assert_eq!(
            mined[1].2.as_ref().unwrap(),
            &json!({"name": "Grace", "email": "grace@navy.mil"})
        );

        // Expectations stay scoped to their own test and pair in order.
        let paired = pair_examples(&mine_source(source, "app.spec.ts"));
        assert_eq!(paired[0].3, json!({"users": []}));
        assert_eq!(paired[1].3, json!({"id": 7, "name": "Grace"}));
    }

    #[test]
    fn path_matching_is_prefix_tolerant_and_parameterized() {
        // Exact structural match through a parameter segment.
        assert!(path_matches("/api/v1/users/{id}", "/api/v1/users/42"));
        // Test path carries extra base/version prefix segments.
        assert!(path_matches("/users/{id}", "/api/v1/users/42"));
        // Full URL with host and query still matches after normalization.
        assert_eq!(
            normalize_request_path("http://localhost:3000/api/users?page=2").as_deref(),
            Some("/api/users")
        );
        // Colon-style parameters match too.
        assert!(path_matches("/users/:id/posts", "/x/users/9/posts"));
        // Literal mismatch or truncated test path must not match.
        assert!(!path_matches("/users/{id}", "/orders/42"));
        assert!(!path_matches("/users/{id}/posts", "/users/42"));
        assert!(!path_matches("/users/{id}", "/users"));
        // Same segment count with a shifted literal is NOT tolerated.
        assert!(!path_matches("/users/{id}", "/api/users"));
    }

    #[test]
    fn unmatched_operations_are_reported_and_methods_gate_matching() {
        let source = r#"
            it('deletes a user', async () => {
                await fetch('/api/users/5', { method: 'DELETE' });
            });
        "#;
        let entries = mine_source(source, "app.spec.ts");

        let op_delete = Operation {
            method: "delete".to_string(),
            path: "/users/{id}".to_string(),
            operation_id: "deleteUser".to_string(),
            handler: String::new(),
            parameters: Vec::new(),
            request_body: None,
            responses: Vec::new(),
            middleware: Vec::new(),
            route_constraints: Vec::new(),
            servers: Vec::new(),
            security: Vec::new(),
            security_metadata: Vec::new(),
            route_name: None,
            tags: Vec::new(),
            description: None,
            deprecated: false,
            confidence: crate::facts::Confidence::Exact,
            source_spans: Vec::new(),
        };
        let report = build_report(Path::new("/repo"), &[op_delete], &entries, 1);
        assert_eq!(report.operations.len(), 1);
        assert_eq!(report.operations[0].examples.len(), 1);
        assert_eq!(report.operations[0].examples[0].request_body, Value::Null);
        assert_eq!(report.unmatched.len(), 0);

        // A GET-only operation table does not accept a DELETE request...
        let op_get = crate::ir::Operation {
            method: "GET".to_string(),
            path: "/users/{id}".to_string(),
            operation_id: "getUser".to_string(),
            handler: String::new(),
            parameters: Vec::new(),
            request_body: None,
            responses: Vec::new(),
            middleware: Vec::new(),
            route_constraints: Vec::new(),
            servers: Vec::new(),
            security: Vec::new(),
            security_metadata: Vec::new(),
            route_name: None,
            tags: Vec::new(),
            description: None,
            deprecated: false,
            confidence: crate::facts::Confidence::Exact,
            source_spans: Vec::new(),
        };
        let report = build_report(Path::new("/repo"), &[op_get], &entries, 1);
        assert!(report.operations[0].examples.is_empty());
        assert_eq!(report.unmatched.len(), 1);
        assert_eq!(report.unmatched[0].path, "/api/users/5");
        assert_eq!(report.unmatched[0].test_file, "app.spec.ts");
    }

    #[test]
    fn non_json_bodies_and_nested_scopes_are_handled() {
        // Unparseable body falls back to the raw snippet as a string.
        let mined = requests(
            r#"
            it('raw', () => { fetch('/x', { method: 'PUT', body: someVariable }); });
        "#,
        );
        assert_eq!(mined.len(), 1);
        assert_eq!(mined[0].2, Some(json!("someVariable")));

        // Nested describes produce scoped labels without cross-test leaks.
        let source = r#"
            describe('outer', () => {
                describe('inner', () => {
                    it('works', async () => {
                        const res = await supertest(app).post('/deep/path').send({ a: 1 });
                        expect(res.body).toEqual({ ok: true });
                    });
                });
                it('other', async () => {
                    const res = await supertest(app).get('/shallow');
                    expect(res.body).toEqual({ no: false });
                });
            });
        "#;
        let paired = pair_examples(&mine_source(source, "nested.test.ts"));
        assert_eq!(paired.len(), 2);
        assert_eq!(paired[0].3, json!({"ok": true}));
        assert_eq!(paired[1].3, json!({"no": false}));

        // Discovery skips vendored dirs and accepts both suffixes.
        assert!(is_test_file("routes.test.ts"));
        assert!(is_test_file("checkout.spec.tsx"));
        assert!(!is_test_file("routes.ts"));
        assert!(!is_test_file("contest.ts"));
    }
}
