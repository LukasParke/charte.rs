//! context_pack command. Implementation owned by the context_pack workstream.
//!
//! Renders a compact plain-text API summary optimized for LLM context
//! windows: one short block per operation, no JSON schema, no provenance.

use std::io::Write as _;
use std::path::PathBuf;

use crate::ir::{ApiDocument, Operation, Parameter, Schema, SchemaRef};
use crate::{CharteRsError, commands::Outcome, generate};

#[derive(Debug, clap::Args)]
pub struct ContextPackArgs {
    pub repo: PathBuf,
    #[arg(long)]
    pub output: Option<PathBuf>,
}

pub fn run(args: &ContextPackArgs) -> std::io::Result<Outcome> {
    let result = generate(&args.repo).map_err(pack_error)?;
    let service = service_name(&args.repo);
    let text = render_pack(&result.document, &service);
    match &args.output {
        Some(path) => std::fs::write(path, text)?,
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
            stdout.flush()?;
        }
    }
    Ok(Outcome::Ok)
}

fn pack_error(err: CharteRsError) -> std::io::Error {
    std::io::Error::other(err)
}

/// Derive a human-facing service name from the repository directory.
fn service_name(repo: &std::path::Path) -> String {
    repo.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.to_string_lossy().into_owned())
}

/// Render the whole pack: header block plus one compact block per operation.
pub fn render_pack(document: &ApiDocument, service: &str) -> String {
    let mut out = String::new();
    out.push_str("service: ");
    out.push_str(service);
    out.push('\n');
    out.push_str(&format!("operations: {}\n", document.operations.len()));
    if let Some(base_url) = base_url(document) {
        out.push_str(&format!("base url: {base_url}\n"));
    }

    for operation in &document.operations {
        render_operation(&mut out, operation);
    }
    out
}

/// First server URL across operations, if any.
fn base_url(document: &ApiDocument) -> Option<String> {
    document
        .operations
        .iter()
        .flat_map(|op| op.servers.iter())
        .map(|server| server.url.clone())
        .next()
}

fn render_operation(out: &mut String, operation: &Operation) {
    let deprecated = if operation.deprecated {
        " [deprecated]"
    } else {
        ""
    };
    out.push_str(&format!(
        "\n{} {}{}\n",
        operation.method.to_ascii_uppercase(),
        operation.path,
        deprecated
    ));

    if !operation.parameters.is_empty() {
        let params: Vec<String> = operation.parameters.iter().map(render_parameter).collect();
        out.push_str(&format!("  params: {}\n", params.join(", ")));
    }

    if let Some(body) = &operation.request_body {
        out.push_str(&format!(
            "  body: {} {}\n",
            body.media_type,
            schema_label(&body.schema)
        ));
    }

    if !operation.responses.is_empty() {
        out.push_str(&format!(
            "  responses: {}\n",
            response_statuses(operation).join(", ")
        ));
    }

    if !operation.security.is_empty() {
        let schemes: Vec<&str> = operation
            .security
            .iter()
            .map(|req| req.scheme_name.as_str())
            .collect();
        out.push_str(&format!("  auth: {}\n", schemes.join(", ")));
    }

    if let Some(description) = operation.description.as_deref() {
        let one_line: String = description.split_whitespace().collect::<Vec<_>>().join(" ");
        if !one_line.is_empty() {
            out.push_str(&format!("  desc: {one_line}\n"));
        }
    }
}

/// One compact token per parameter: `name:location:type` with `?` when optional.
fn render_parameter(parameter: &Parameter) -> String {
    let location = serde_plain_location(&parameter.location);
    let label = schema_label(&parameter.schema);
    // A nullable type already ends in `?`; don't stack a second one for
    // optionality.
    let optional = if parameter.required || label.ends_with('?') {
        ""
    } else {
        "?"
    };
    format!("{}:{}:{}{}", parameter.name, location, label, optional)
}

fn serde_plain_location(location: &crate::facts::ParameterLocation) -> &'static str {
    use crate::facts::ParameterLocation::*;
    match location {
        Path => "path",
        Query => "query",
        Header => "header",
        Cookie => "cookie",
        Form => "form",
    }
}

/// Status codes only — bodies stay out of the pack to keep it compact.
fn response_statuses(operation: &Operation) -> Vec<String> {
    operation
        .responses
        .iter()
        .map(|r| r.status.clone())
        .collect()
}

/// Human-readable type label for a schema reference; never emits braces or
/// JSON structure so the pack stays prose-friendly for LLM consumption.
pub fn schema_label(schema_ref: &SchemaRef) -> String {
    match schema_ref {
        SchemaRef::Unknown => "unknown".to_string(),
        SchemaRef::Ref { name } => name.clone(),
        SchemaRef::Inline { schema } => inline_schema_label(schema),
    }
}

fn inline_schema_label(schema: &Schema) -> String {
    match schema {
        Schema::Primitive { name, format } => match format {
            Some(format) => format!("{name}({format})"),
            None => name.clone(),
        },
        Schema::Array { items } => format!("{}[]", schema_label(items)),
        Schema::Map {
            additional_properties,
        } => {
            format!("map[{}]", schema_label(additional_properties))
        }
        Schema::Nullable { schema } => format!("{}?", schema_label(schema)),
        Schema::Enum { base, .. } => inline_schema_label(base),
        Schema::Constrained { schema, .. } => inline_schema_label(schema),
        Schema::Object { required, .. } => {
            if required.is_empty() {
                "object".to_string()
            } else {
                format!("object({})", required.join(","))
            }
        }
        Schema::AllOf { .. } => "allof".to_string(),
        Schema::OneOf { .. } => "oneof".to_string(),
        Schema::AnyOf { .. } => "anyof".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Confidence, ParameterLocation, SourceSpan};
    use crate::ir::{
        ComponentSchema, RequestBody, Response, SchemaProperty, SecurityRequirement, Server,
    };

    fn span() -> SourceSpan {
        SourceSpan {
            file: "src/main.go".to_string(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            node_kind: "function_declaration".to_string(),
            extraction_reason: "route".to_string(),
        }
    }

    fn param(name: &str, location: ParameterLocation, required: bool) -> Parameter {
        Parameter {
            name: name.to_string(),
            location,
            required,
            schema: SchemaRef::Inline {
                schema: Schema::Primitive {
                    name: "string".to_string(),
                    format: None,
                },
            },
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn response(status: &str) -> Response {
        Response {
            status: status.to_string(),
            description: String::new(),
            media_type: None,
            body: SchemaRef::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn security(scheme: &str) -> SecurityRequirement {
        SecurityRequirement {
            scheme_name: scheme.to_string(),
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn server(url: &str) -> Server {
        Server {
            url: url.to_string(),
            variables: Default::default(),
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn operation(method: &str, path: &str) -> Operation {
        Operation {
            method: method.to_string(),
            path: path.to_string(),
            operation_id: String::new(),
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
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    fn document(operations: Vec<Operation>) -> ApiDocument {
        ApiDocument {
            schema_version: 1,
            operations,
            schemas: Default::default(),
            security_schemes: Default::default(),
            diagnostics: Vec::new(),
        }
    }

    fn sample_document() -> ApiDocument {
        let mut list_users = operation("get", "/users");
        list_users.parameters = vec![
            param("limit", ParameterLocation::Query, false),
            param("X-Tenant", ParameterLocation::Header, true),
        ];
        list_users.responses = vec![response("200"), response("400")];
        list_users.servers = vec![server("https://api.example.com/v1")];
        list_users.description = Some("Lists all\nknown users.".to_string());

        let mut create_user = operation("post", "/users");
        create_user.request_body = Some(RequestBody {
            media_type: "application/json".to_string(),
            schema: SchemaRef::Ref {
                name: "UserInput".to_string(),
            },
            required: true,
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        });
        create_user.responses = vec![response("201")];
        create_user.security = vec![security("bearerAuth")];

        let mut delete_user = operation("delete", "/users/{id}");
        delete_user.parameters = vec![param("id", ParameterLocation::Path, true)];
        delete_user.responses = vec![response("204")];
        delete_user.deprecated = true;

        document(vec![list_users, create_user, delete_user])
    }

    #[test]
    fn operation_bodies_contain_no_json_braces() {
        let pack = render_pack(&sample_document(), "demo");
        // Path templates legitimately contain `{param}` placeholders, but no
        // other line may carry JSON-style braces: bodies stay schema-free.
        for line in pack.lines() {
            let is_path_header = line.starts_with("GET ")
                || line.starts_with("POST ")
                || line.starts_with("PUT ")
                || line.starts_with("DELETE ")
                || line.starts_with("PATCH ");
            if !is_path_header {
                assert!(
                    !line.contains('{') && !line.contains('}'),
                    "non-header line carries braces: {line:?}"
                );
            }
        }
        assert!(pack.lines().any(|l| l.contains("DELETE /users/{id}")));
    }

    #[test]
    fn every_operation_is_represented_once() {
        let doc = sample_document();
        let pack = render_pack(&doc, "demo");
        for op in &doc.operations {
            let header = format!("{} {}", op.method.to_ascii_uppercase(), op.path);
            assert_eq!(pack.matches(&header).count(), 1, "missing header: {header}");
        }
        assert!(pack.matches("\n").count() > 0);
        assert!(pack.contains("operations: 3"));
    }

    #[test]
    fn header_contains_service_and_base_url() {
        let pack = render_pack(&sample_document(), "payments-api");
        assert!(pack.starts_with("service: payments-api\n"));
        assert!(pack.contains("operations: 3"));
        assert!(pack.contains("base url: https://api.example.com/v1"));
    }

    #[test]
    fn params_responses_auth_are_compact_lines() {
        let pack = render_pack(&sample_document(), "demo");
        assert!(pack.contains("params: limit:query:string?, X-Tenant:header:string"));
        assert!(pack.contains("responses: 200, 400"));
        assert!(pack.contains("auth: bearerAuth"));
        assert!(pack.contains("body: application/json UserInput"));
        assert!(pack.contains("[deprecated]"));
        assert!(pack.contains("desc: Lists all known users."));
    }

    #[test]
    fn base_url_omitted_when_no_servers() {
        let doc = document(vec![operation("get", "/ping")]);
        let pack = render_pack(&doc, "demo");
        assert!(!pack.contains("base url:"));
    }

    #[test]
    fn schema_labels_stay_prose_friendly() {
        let object_required = SchemaRef::Inline {
            schema: Schema::Object {
                properties: [(
                    "name".to_string(),
                    SchemaProperty {
                        schema: SchemaRef::Unknown,
                        required: true,
                        source_spans: vec![span()],
                    },
                )]
                .into_iter()
                .collect(),
                required: vec!["name".to_string()],
            },
        };
        let array_of_object = SchemaRef::Inline {
            schema: Schema::Array {
                items: Box::new(object_required),
            },
        };
        assert_eq!(schema_label(&array_of_object), "object(name)[]");

        let nullable_enum = SchemaRef::Inline {
            schema: Schema::Nullable {
                schema: Box::new(SchemaRef::Inline {
                    schema: Schema::Enum {
                        base: Box::new(Schema::Primitive {
                            name: "string".to_string(),
                            format: None,
                        }),
                        values: vec!["a".to_string(), "b".to_string()],
                    },
                }),
            },
        };
        assert_eq!(schema_label(&nullable_enum), "string?");
    }

    #[test]
    fn empty_component_schema_renders_without_panicking() {
        let doc = ApiDocument {
            schema_version: 1,
            operations: Vec::new(),
            schemas: [(
                "User".to_string(),
                ComponentSchema {
                    schema: Schema::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                    confidence: Confidence::Exact,
                    source_spans: vec![span()],
                },
            )]
            .into_iter()
            .collect(),
            security_schemes: Default::default(),
            diagnostics: Vec::new(),
        };
        let pack = render_pack(&doc, "empty");
        assert!(pack.contains("service: empty"));
        assert!(pack.contains("operations: 0"));
    }
}
