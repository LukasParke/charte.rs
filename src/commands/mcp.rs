//! `mcp` command: emit an MCP tool manifest derived from extracted operations.
//!
//! The command runs the normal extraction pipeline, converts every operation
//! into an MCP tool descriptor (sanitized name, description, JSON Schema
//! input assembled from parameters and the request body), and writes the
//! manifest to `--output` or stdout.

use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use crate::commands::Outcome;
use crate::ir::{ApiDocument, ComponentSchema, Operation, Schema, SchemaRef};
use crate::{CharteRsError, generate};

#[derive(Debug, clap::Args)]
pub struct McpArgs {
    pub repo: PathBuf,
    #[arg(long)]
    pub output: Option<PathBuf>,
}

/// Top-level MCP manifest document.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct McpManifest {
    mcp_version: String,
    server: ServerInfo,
    tools: Vec<ToolDescriptor>,
}

#[derive(Debug, Serialize)]
struct ServerInfo {
    name: String,
    version: String,
}

/// One tool descriptor per extracted operation.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolDescriptor {
    name: String,
    description: String,
    input_schema: Value,
}

pub fn run(args: &McpArgs) -> std::io::Result<Outcome> {
    let result = generate(&args.repo).map_err(chartes_error)?;
    let manifest = build_manifest(&result.document);
    let mut body = serde_json::to_string_pretty(&manifest)?;
    body.push('\n');

    match &args.output {
        Some(path) => fs::write(path, body)?,
        None => print!("{body}"),
    }

    Ok(Outcome::Ok)
}

fn chartes_error(error: CharteRsError) -> io::Error {
    io::Error::other(error.to_string())
}

fn build_manifest(document: &ApiDocument) -> McpManifest {
    McpManifest {
        mcp_version: "1.0".to_string(),
        server: ServerInfo {
            name: "charte-rs".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
        tools: document
            .operations
            .iter()
            .map(|operation| tool_from_operation(operation, &document.schemas))
            .collect(),
    }
}

fn tool_from_operation(
    operation: &Operation,
    schemas: &BTreeMap<String, ComponentSchema>,
) -> ToolDescriptor {
    ToolDescriptor {
        name: sanitize_tool_name(&operation.operation_id),
        description: operation
            .description
            .clone()
            .unwrap_or_else(|| operation.handler.clone()),
        input_schema: input_schema_for(operation, schemas),
    }
}

/// Assembles the JSON Schema object for a tool input: parameters plus the
/// request-body object's properties merged at the top level. Parameters win
/// on name collisions because their location semantics are more precise.
fn input_schema_for(operation: &Operation, schemas: &BTreeMap<String, ComponentSchema>) -> Value {
    let mut properties = Map::new();
    let mut required: Vec<String> = Vec::new();

    if let Some(body) = &operation.request_body {
        let body_schema = schema_ref_to_value(&body.schema, schemas);
        match body_schema.as_object() {
            Some(obj) if obj.contains_key("properties") => {
                if let Some(Value::Object(props)) = obj.get("properties") {
                    for (name, schema) in props {
                        properties.insert(name.clone(), schema.clone());
                    }
                }
                if let Some(Value::Array(required_list)) = obj.get("required") {
                    for name in required_list {
                        if let Value::String(name) = name {
                            required.push(name.clone());
                        }
                    }
                }
            }
            _ => {
                // Non-object body: exposed as a single `body` property.
                properties.insert("body".to_string(), body_schema);
                if body.required {
                    required.push("body".to_string());
                }
            }
        }
    }

    for parameter in &operation.parameters {
        properties.insert(
            parameter.name.clone(),
            schema_ref_to_value(&parameter.schema, schemas),
        );
        if parameter.required {
            required.push(parameter.name.clone());
        }
    }

    required.sort();
    required.dedup();

    let mut schema = Map::new();
    schema.insert("type".to_string(), Value::String("object".to_string()));
    schema.insert("properties".to_string(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert(
            "required".to_string(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
    Value::Object(schema)
}

/// Resolves a `SchemaRef` into JSON Schema, inlining component schemas where
/// they are known so the manifest is self-contained.
fn schema_ref_to_value(
    schema_ref: &SchemaRef,
    schemas: &BTreeMap<String, ComponentSchema>,
) -> Value {
    match schema_ref {
        SchemaRef::Unknown => Value::Object(Map::new()),
        SchemaRef::Ref { name } => match schemas.get(name) {
            Some(component) => schema_to_value(&component.schema, schemas),
            None => serde_json::json!({ "type": "object" }),
        },
        SchemaRef::Inline { schema } => schema_to_value(schema, schemas),
    }
}

fn schema_to_value(schema: &Schema, schemas: &BTreeMap<String, ComponentSchema>) -> Value {
    match schema {
        Schema::Primitive { name, format } => {
            let mut value = serde_json::json!({ "type": primitive_type(name) });
            if let Some(format) = format {
                value["format"] = Value::String(format.clone());
            }
            value
        }
        Schema::Array { items } => serde_json::json!({
            "type": "array",
            "items": schema_ref_to_value(items, schemas),
        }),
        Schema::Map {
            additional_properties,
        } => serde_json::json!({
            "type": "object",
            "additionalProperties": schema_ref_to_value(additional_properties, schemas),
        }),
        Schema::Nullable { schema } => {
            let inner = schema_ref_to_value(schema, schemas);
            match inner.get("type").cloned() {
                Some(Value::String(ty)) => serde_json::json!({ "type": [ty, "null"] }),
                Some(Value::Array(types)) => {
                    let mut types = types;
                    if !types.contains(&Value::String("null".to_string())) {
                        types.push(Value::String("null".to_string()));
                    }
                    serde_json::json!({ "type": types })
                }
                _ => inner,
            }
        }
        Schema::Enum { base, values } => {
            let mut value = schema_to_value(base, schemas);
            value["enum"] = Value::Array(values.iter().cloned().map(Value::String).collect());
            value
        }
        Schema::Constrained {
            schema,
            constraints,
        } => {
            let mut value = schema_to_value(schema, schemas);
            for (key, constraint) in constraints {
                value[key] = Value::String(constraint.clone());
            }
            value
        }
        Schema::Object {
            properties,
            required,
        } => {
            let props: Map<String, Value> = properties
                .iter()
                .map(|(name, property)| {
                    (name.clone(), schema_ref_to_value(&property.schema, schemas))
                })
                .collect();
            let mut value = serde_json::json!({ "type": "object", "properties": props });
            if !required.is_empty() {
                value["required"] =
                    Value::Array(required.iter().cloned().map(Value::String).collect());
            }
            value
        }
        Schema::AllOf { schemas: parts } => serde_json::json!({
            "allOf": parts.iter().map(|s| schema_ref_to_value(s, schemas)).collect::<Vec<_>>(),
        }),
        Schema::OneOf { variants, .. } => serde_json::json!({
            "oneOf": variants.iter().map(|s| schema_ref_to_value(s, schemas)).collect::<Vec<_>>(),
        }),
        Schema::AnyOf { variants } => serde_json::json!({
            "anyOf": variants.iter().map(|s| schema_ref_to_value(s, schemas)).collect::<Vec<_>>(),
        }),
    }
}

/// Maps extracted primitive names to JSON Schema primitive types.
fn primitive_type(name: &str) -> &'static str {
    let lowered = name.to_ascii_lowercase();
    let sized = |prefix: char| {
        lowered
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
    };
    if lowered.contains("bool") {
        "boolean"
    } else if lowered.contains("float")
        || lowered.contains("double")
        || lowered.contains("decimal")
        || sized('f')
    {
        "number"
    } else if lowered.contains("int")
        || lowered.contains("uint")
        || lowered.contains("integer")
        || sized('i')
        || sized('u')
    {
        "integer"
    } else {
        "string"
    }
}

/// Converts an operation id into a valid identifier: only `[A-Za-z0-9_]`,
/// never starts with a digit, never empty.
fn sanitize_tool_name(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let sanitized = sanitized.trim_matches('_');
    let mut sanitized = sanitized.to_string();
    if sanitized.is_empty() {
        return "tool".to_string();
    }
    if sanitized.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        sanitized.insert(0, '_');
    }
    sanitized
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::Value;

    use super::{build_manifest, input_schema_for, sanitize_tool_name};
    use crate::facts::{Confidence, ParameterLocation, SourceSpan};
    use crate::ir::{
        ApiDocument, ComponentSchema, Operation, Parameter, RequestBody, Schema, SchemaProperty,
        SchemaRef,
    };

    fn span() -> SourceSpan {
        SourceSpan {
            file: "test.rs".to_string(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            node_kind: "test".to_string(),
            extraction_reason: "unit_test".to_string(),
        }
    }

    fn operation(id: &str) -> Operation {
        Operation {
            method: "GET".to_string(),
            path: "/things".to_string(),
            operation_id: id.to_string(),
            handler: format!("handle_{id}"),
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
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn document(operations: Vec<Operation>) -> ApiDocument {
        ApiDocument {
            schema_version: 1,
            operations,
            schemas: BTreeMap::new(),
            security_schemes: BTreeMap::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn tool_count_matches_operations() {
        let doc = document(vec![
            operation("list_things"),
            operation("get_thing"),
            operation("create_thing"),
        ]);
        let manifest = build_manifest(&doc);
        assert_eq!(manifest.tools.len(), doc.operations.len());
        assert_eq!(manifest.mcp_version, "1.0");
        assert_eq!(manifest.server.name, "charte-rs");
        assert!(!manifest.server.version.is_empty());
        for (tool, op) in manifest.tools.iter().zip(&doc.operations) {
            assert_eq!(tool.name, sanitize_tool_name(&op.operation_id));
        }
    }

    #[test]
    fn input_schema_marks_required_parameters() {
        let mut op = operation("get_thing");
        op.parameters = vec![
            Parameter {
                name: "id".to_string(),
                location: ParameterLocation::Path,
                required: true,
                schema: SchemaRef::Inline {
                    schema: Schema::Primitive {
                        name: "u64".to_string(),
                        format: None,
                    },
                },
                confidence: Confidence::Exact,
                source_spans: vec![span()],
            },
            Parameter {
                name: "verbose".to_string(),
                location: ParameterLocation::Query,
                required: false,
                schema: SchemaRef::Inline {
                    schema: Schema::Primitive {
                        name: "bool".to_string(),
                        format: None,
                    },
                },
                confidence: Confidence::Exact,
                source_spans: vec![span()],
            },
        ];
        let schema = input_schema_for(&op, &BTreeMap::new());
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 2);
        assert_eq!(properties["id"]["type"], Value::String("integer".into()));
        assert_eq!(
            properties["verbose"]["type"],
            Value::String("boolean".into())
        );
        let required = schema["required"].as_array().unwrap();
        assert_eq!(required.len(), 1);
        assert_eq!(required[0], Value::String("id".into()));
    }

    #[test]
    fn sanitization_produces_valid_identifiers() {
        assert_eq!(sanitize_tool_name("list_users"), "list_users");
        assert_eq!(sanitize_tool_name("user-create.v2"), "user_create_v2");
        assert_eq!(sanitize_tool_name("GET /users/{id}"), "GET__users__id");
        assert_eq!(sanitize_tool_name("9lives"), "_9lives");
        assert_eq!(sanitize_tool_name("---"), "tool");
        for raw in ["ok", "user-create.v2", "9lives", "---"] {
            let name = sanitize_tool_name(raw);
            assert!(!name.is_empty());
            assert!(!name.chars().next().unwrap().is_ascii_digit());
            assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        }
    }

    #[test]
    fn request_body_ref_is_resolved_into_input_schema() {
        let mut schemas = BTreeMap::new();
        schemas.insert(
            "CreateUser".to_string(),
            ComponentSchema {
                schema: Schema::Object {
                    properties: [
                        (
                            "name".to_string(),
                            SchemaProperty {
                                schema: SchemaRef::Inline {
                                    schema: Schema::Primitive {
                                        name: "string".to_string(),
                                        format: None,
                                    },
                                },
                                required: true,
                                source_spans: vec![span()],
                            },
                        ),
                        (
                            "age".to_string(),
                            SchemaProperty {
                                schema: SchemaRef::Inline {
                                    schema: Schema::Primitive {
                                        name: "u32".to_string(),
                                        format: None,
                                    },
                                },
                                required: false,
                                source_spans: vec![span()],
                            },
                        ),
                    ]
                    .into_iter()
                    .collect(),
                    required: vec!["name".to_string()],
                },
                confidence: Confidence::Exact,
                source_spans: vec![span()],
            },
        );

        let mut op = operation("create_user");
        op.request_body = Some(RequestBody {
            media_type: "application/json".to_string(),
            schema: SchemaRef::Ref {
                name: "CreateUser".to_string(),
            },
            required: true,
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        });

        let schema = input_schema_for(&op, &schemas);
        assert_eq!(schema["type"], Value::String("object".into()));
        let properties = schema["properties"].as_object().unwrap();
        assert!(properties.contains_key("name"));
        assert!(properties.contains_key("age"));
        assert!(!properties.contains_key("body"));
        let required = schema["required"].as_array().unwrap();
        assert_eq!(required, &[Value::String("name".into())]);
    }

    #[test]
    fn description_falls_back_to_handler() {
        let mut op = operation("get_widget");
        op.description = Some("Fetches a widget.".to_string());
        let described = super::tool_from_operation(&op, &BTreeMap::new());
        assert_eq!(described.description, "Fetches a widget.");

        op.description = None;
        let fallback = super::tool_from_operation(&op, &BTreeMap::new());
        assert_eq!(fallback.description, "handle_get_widget");
    }
}
