//! Shared TypeScript-syntax helpers: string/template literal extraction,
//! path prefix joining, and literal-value schema inference.
//! Framework-specific heuristics stay inside each adapter.

pub mod express;
pub mod fastify;
pub mod hono;
pub mod koa;
pub mod nestjs;
pub mod nextjs;
pub mod sveltekit;

use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::facts::{SchemaFactShape, SchemaPropertyFact, SchemaRefFact, SourceSpan, node_text};

/// Content of a plain string literal (`"..."`), without quotes.
pub fn string_content(node: Node, source: &str) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

/// True when a template literal contains `${...}` substitutions.
pub fn has_template_substitution(node: Node) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == "template_substitution" {
            return true;
        }
        let count = n.child_count() as u32;
        for i in 0..count {
            if let Some(c) = n.child(i) {
                stack.push(c);
            }
        }
    }
    false
}

/// Static text of a template literal (fragments only, substitutions dropped).
pub fn template_literal(node: Node, source: &str) -> Option<String> {
    if node.kind() != "template_string" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "string_fragment" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}

/// Infers an inline schema from a literal JS/TS value. Objects use their
/// literal properties, arrays their first element, everything else maps to
/// primitives or `unknown`.
pub fn schema_from_js_value(node: Node, source: &str) -> SchemaRefFact {
    match node.kind() {
        "object" => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "pair" {
                    let key = child.child_by_field_name("key");
                    let value = child.child_by_field_name("value");
                    let name = match key {
                        Some(k) if k.kind() == "property_identifier" => {
                            node_text(source, k).to_string()
                        }
                        Some(k) if k.kind() == "string" => {
                            string_content(k, source).unwrap_or_default()
                        }
                        _ => continue,
                    };
                    let schema = value
                        .map(|v| schema_from_js_value(v, source))
                        .unwrap_or(SchemaRefFact::Unknown);
                    properties.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: true,
                            source_span: SourceSpan::from_node(
                                String::new(),
                                child,
                                "js_object_property",
                            ),
                        },
                    );
                    required.push(name);
                } else if child.kind() == "shorthand_property_identifier" {
                    let name = node_text(source, child).to_string();
                    properties.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema: SchemaRefFact::Unknown,
                            required: true,
                            source_span: SourceSpan::from_node(
                                String::new(),
                                child,
                                "js_object_property",
                            ),
                        },
                    );
                    required.push(name);
                }
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        }
        "array" => {
            let mut cursor = node.walk();
            let first_elem = node
                .children(&mut cursor)
                .find(|c| {
                    matches!(
                        c.kind(),
                        "object" | "array" | "string" | "number" | "true" | "false"
                    )
                })
                .map(|c| schema_from_js_value(c, source))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(first_elem),
                },
            }
        }
        "string" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
        },
        "number" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "number".to_string(),
                format: None,
            },
        },
        "true" | "false" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "boolean".to_string(),
                format: None,
            },
        },
        _ => SchemaRefFact::Unknown,
    }
}

/// Joins a mounted prefix with a child path (`/api` + `users` -> `/api/users`).
pub fn join_paths(base: &str, path: &str) -> String {
    if base.is_empty() {
        return path.to_string();
    }
    if path.is_empty() {
        return base.to_string();
    }
    let b = base.strip_suffix('/').unwrap_or(base);
    let p = if path.starts_with('/') {
        path
    } else {
        &format!("/{}", path)
    };
    format!("{}{}", b, p)
}

/// Synthetic handler name for anonymous handlers, derived from method + path.
pub fn anonymous_handler_name(method: &str, raw_path: &str) -> String {
    let cleaned: Vec<&str> = raw_path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    format!("{}_{}", method, cleaned.join("_")).to_lowercase()
}
