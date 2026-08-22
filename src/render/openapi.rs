use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Map, Value, json, to_value};

use crate::{
    facts::ParameterLocation,
    ir::{ApiDocument, Schema, SchemaProperty, SchemaRef, SecurityScheme},
    render::RenderError,
};

#[derive(Serialize)]
struct OpenApiDocument {
    openapi: &'static str,
    info: Info,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<Value>,
    paths: BTreeMap<String, BTreeMap<String, OpenApiOperation>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    components: Option<OpenApiComponents>,
    #[serde(
        rename = "x-charte.rs-diagnostics",
        skip_serializing_if = "Vec::is_empty"
    )]
    diagnostics: Vec<Value>,
}

#[derive(Serialize)]
struct Info {
    title: &'static str,
    version: &'static str,
}

#[derive(Serialize)]
struct OpenApiOperation {
    #[serde(rename = "operationId")]
    operation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    deprecated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parameters: Vec<Value>,
    #[serde(rename = "requestBody", skip_serializing_if = "Option::is_none")]
    request_body: Option<Value>,
    responses: BTreeMap<String, OpenApiResponse>,
    #[serde(rename = "x-charte.rs-handler")]
    handler: String,
    #[serde(rename = "x-charte.rs-confidence")]
    confidence: String,
    #[serde(rename = "x-charte.rs-provenance")]
    provenance: Vec<Value>,
    #[serde(rename = "x-charte.rs-source")]
    source: Vec<Value>,
    #[serde(
        rename = "x-charte.rs-middleware",
        skip_serializing_if = "Vec::is_empty"
    )]
    middleware: Vec<Value>,
    #[serde(
        rename = "x-charte.rs-route-constraints",
        skip_serializing_if = "Vec::is_empty"
    )]
    route_constraints: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    security: Vec<Value>,
    #[serde(rename = "x-charte.rs-security", skip_serializing_if = "Vec::is_empty")]
    security_metadata: Vec<Value>,
}

#[derive(Serialize)]
struct OpenApiResponse {
    description: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    content: BTreeMap<String, Value>,
}

#[derive(Serialize)]
struct OpenApiComponents {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    schemas: BTreeMap<String, Value>,
    #[serde(rename = "securitySchemes", skip_serializing_if = "BTreeMap::is_empty")]
    security_schemes: BTreeMap<String, Value>,
}

pub fn render_openapi(document: &ApiDocument) -> Result<Value, RenderError> {
    let mut paths: BTreeMap<String, BTreeMap<String, OpenApiOperation>> = BTreeMap::new();

    for operation in &document.operations {
        let mut responses = BTreeMap::new();
        for response in &operation.responses {
            let mut headers = BTreeMap::new();
            for header in &response.headers {
                headers.insert(
                    header.name.clone(),
                    json!({
                        "schema": render_header_schema(&header.name, header.value.as_deref()),
                        "x-charte.rs-provenance": header.source_spans,
                    }),
                );
            }

            let mut content = BTreeMap::new();
            if response.body != SchemaRef::Unknown || response.media_type.is_some() {
                content.insert(
                    response
                        .media_type
                        .clone()
                        .unwrap_or_else(|| "application/json".to_string()),
                    json!({
                        "schema": render_schema_ref(&response.body),
                    }),
                );
            }

            responses.insert(
                response.status.clone(),
                OpenApiResponse {
                    description: response.description.clone(),
                    headers,
                    content,
                },
            );
        }

        paths.entry(operation.path.clone()).or_default().insert(
            operation.method.to_ascii_lowercase(),
            OpenApiOperation {
                operation_id: operation.operation_id.clone(),
                description: operation.description.clone(),
                deprecated: operation.deprecated,
                tags: operation.tags.clone(),
                parameters: operation
                    .parameters
                    .iter()
                    .map(|parameter| {
                        json!({
                            "name": parameter.name,
                            "in": parameter_location(parameter.location.clone()),
                            "required": parameter.required,
                            "schema": render_schema_ref(&parameter.schema),
                            "x-charte.rs-confidence": format!("{:?}", parameter.confidence).to_ascii_lowercase(),
                            "x-charte.rs-provenance": parameter.source_spans,
                        })
                    })
                    .collect(),
                request_body: operation.request_body.as_ref().map(|request_body| {
                    json!({
                        "required": request_body.required,
                        "content": {
                            request_body.media_type.clone(): {
                                "schema": render_schema_ref(&request_body.schema)
                            }
                        },
                        "x-charte.rs-confidence": format!("{:?}", request_body.confidence).to_ascii_lowercase(),
                        "x-charte.rs-provenance": request_body.source_spans,
                    })
                }),
                responses,
                handler: operation.handler.clone(),
                confidence: format!("{:?}", operation.confidence).to_ascii_lowercase(),
                provenance: operation
                    .source_spans
                    .iter()
                    .map(to_value)
                    .collect::<Result<Vec<_>, _>>()?,
                middleware: operation
                    .middleware
                    .iter()
                    .map(|middleware| {
                        json!({
                            "name": middleware.name,
                            "router": middleware.router,
                            "order": middleware.order,
                            "x-charte.rs-confidence": format!("{:?}", middleware.confidence).to_ascii_lowercase(),
                            "x-charte.rs-provenance": middleware.source_spans,
                        })
                    })
                    .collect(),

                source: operation.source_spans.iter().map(|span| json!({
                    "file": span.file,
                    "line": span.start_line,
                    "column": span.start_column,
                })).collect(),
                route_constraints: operation
                    .route_constraints
                    .iter()
                    .map(|constraint| {
                        json!({
                            "constraint": constraint.constraint,
                            "x-charte.rs-confidence": format!("{:?}", constraint.confidence).to_ascii_lowercase(),
                            "x-charte.rs-provenance": constraint.source_spans,
                        })
                    })
                    .collect(),
                servers: operation
                    .servers
                    .iter()
                    .map(|server| {
                        let mut value = json!({
                            "url": server.url,
                            "x-charte.rs-confidence": format!("{:?}", server.confidence).to_ascii_lowercase(),
                            "x-charte.rs-provenance": server.source_spans,
                        });
                        if !server.variables.is_empty() {
                            value["variables"] = to_value(&server.variables).unwrap_or(Value::Null);
                        }
                        value
                    })
                    .collect(),
                security: operation
                    .security
                    .iter()
                    .map(|security| json!({ security.scheme_name.clone(): [] }))
                    .collect(),
                security_metadata: operation
                    .security_metadata
                    .iter()
                    .map(to_value)
                    .collect::<Result<Vec<_>, _>>()?,
            },
        );
    }

    let components = if document.schemas.is_empty() && document.security_schemes.is_empty() {
        None
    } else {
        Some(OpenApiComponents {
            schemas: document
                .schemas
                .iter()
                .map(|(name, component)| {
                    let mut schema = render_schema(&component.schema);
                    if let Value::Object(ref mut object) = schema {
                        object.insert(
                            "x-charte.rs-confidence".to_string(),
                            Value::String(
                                format!("{:?}", component.confidence).to_ascii_lowercase(),
                            ),
                        );
                        object.insert(
                            "x-charte.rs-provenance".to_string(),
                            to_value(&component.source_spans).unwrap_or(Value::Null),
                        );
                    }
                    (name.clone(), schema)
                })
                .collect(),
            security_schemes: document
                .security_schemes
                .iter()
                .map(|(name, scheme)| (name.clone(), render_security_scheme(scheme)))
                .collect(),
        })
    };

    let mut document_tags: BTreeSet<String> = BTreeSet::new();
    for operation in &document.operations {
        document_tags.extend(operation.tags.iter().cloned());
    }

    Ok(to_value(OpenApiDocument {
        openapi: "3.1.0",
        info: Info {
            title: "Generated API",
            version: "0.1.0",
        },
        tags: document_tags
            .into_iter()
            .map(|name| json!({ "name": name }))
            .collect(),
        paths,
        components,
        diagnostics: document
            .diagnostics
            .iter()
            .map(to_value)
            .collect::<Result<Vec<_>, _>>()?,
    })?)
}

fn parameter_location(location: ParameterLocation) -> &'static str {
    match location {
        ParameterLocation::Path => "path",
        ParameterLocation::Query => "query",
        ParameterLocation::Header => "header",
        ParameterLocation::Cookie => "cookie",
        ParameterLocation::Form => "query",
    }
}

fn render_security_scheme(scheme: &SecurityScheme) -> Value {
    match scheme {
        SecurityScheme::Http {
            scheme,
            bearer_format,
        } => {
            let mut value = json!({
                "type": "http",
                "scheme": scheme,
            });
            if let Some(bearer_format) = bearer_format {
                value["bearerFormat"] = Value::String(bearer_format.clone());
            }
            value
        }
        SecurityScheme::ApiKey { name, location } => json!({
            "type": "apiKey",
            "name": name,
            "in": parameter_location(location.clone()),
        }),
    }
}

fn render_header_schema(name: &str, value: Option<&str>) -> Value {
    let mut schema = match name.to_ascii_lowercase().as_str() {
        "access-control-max-age" | "content-length" | "retry-after" => {
            json!({ "type": "integer", "format": "int64" })
        }
        _ => json!({ "type": "string" }),
    };
    if let Some(value) = value {
        schema["const"] = Value::String(value.to_string());
    }
    schema
}

fn render_schema_ref(schema_ref: &SchemaRef) -> Value {
    match schema_ref {
        SchemaRef::Unknown => json!({}),
        SchemaRef::Ref { name } => json!({ "$ref": format!("#/components/schemas/{name}") }),
        SchemaRef::Inline { schema } => render_schema(schema),
    }
}

fn render_schema(schema: &Schema) -> Value {
    match schema {
        Schema::Primitive { name, format } => {
            let mut value = Map::new();
            value.insert("type".to_string(), Value::String(name.clone()));
            if let Some(format) = format {
                value.insert("format".to_string(), Value::String(format.clone()));
            }
            Value::Object(value)
        }
        Schema::Array { items } => json!({
            "type": "array",
            "items": render_schema_ref(items),
        }),
        Schema::Map {
            additional_properties,
        } => json!({
            "type": "object",
            "additionalProperties": render_schema_ref(additional_properties),
        }),
        Schema::Nullable { schema } => {
            let mut value = render_schema_ref(schema);
            if let Value::Object(ref mut object) = value {
                object.insert("nullable".to_string(), Value::Bool(true));
            }
            value
        }
        Schema::Enum { base, values } => {
            let mut value = render_schema(base);
            if let Value::Object(ref mut object) = value {
                object.insert("enum".to_string(), to_value(values).unwrap_or(Value::Null));
            }
            value
        }
        Schema::Constrained {
            schema,
            constraints,
        } => {
            let mut value = render_schema(schema);
            if let Value::Object(ref mut object) = value {
                for (key, value) in constraints {
                    object.insert(key.clone(), constraint_value(value));
                }
            }
            value
        }
        Schema::Object {
            properties,
            required,
        } => {
            let mut property_values = Map::new();
            for (name, property) in properties {
                property_values.insert(name.clone(), render_schema_property(property));
            }

            let mut value = Map::new();
            value.insert("type".to_string(), Value::String("object".to_string()));
            value.insert("properties".to_string(), Value::Object(property_values));
            if !required.is_empty() {
                value.insert(
                    "required".to_string(),
                    to_value(required).unwrap_or(Value::Null),
                );
            }
            Value::Object(value)
        }
        Schema::AllOf { schemas } => json!({
            "allOf": schemas.iter().map(render_schema_ref).collect::<Vec<_>>(),
        }),
        Schema::OneOf {
            variants,
            discriminator,
        } => {
            let mut value = json!({
                "oneOf": variants.iter().map(render_schema_ref).collect::<Vec<_>>(),
            });
            if let Some(discriminator) = discriminator {
                value["discriminator"] = json!({
                    "propertyName": discriminator.property_name,
                    "mapping": discriminator.mapping,
                });
            }
            value
        }
        Schema::AnyOf { variants } => json!({
            "anyOf": variants.iter().map(render_schema_ref).collect::<Vec<_>>(),
        }),
    }
}

fn render_schema_property(property: &SchemaProperty) -> Value {
    let mut value = render_schema_ref(&property.schema);
    if let Value::Object(ref mut object) = value {
        object.insert(
            "x-charte.rs-provenance".to_string(),
            to_value(&property.source_spans).unwrap_or(Value::Null),
        );
    }
    value
}

fn constraint_value(value: &str) -> Value {
    if let Ok(number) = value.parse::<i64>() {
        Value::Number(number.into())
    } else if let Ok(number) = value.parse::<f64>() {
        serde_json::Number::from_f64(number)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(value.to_string()))
    } else if value.contains('|') {
        Value::Array(
            value
                .split('|')
                .map(|part| Value::String(part.to_string()))
                .collect(),
        )
    } else {
        Value::String(value.to_string())
    }
}
