use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, ExtractionFact, ParameterFact, ParameterLocation, RequestBodyFact,
        ResponseFact, ResponseHeaderFact, RouteFact, SchemaFact, SchemaFactShape,
        SchemaPropertyFact, SchemaRefFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/fastify";
const SHORTHAND_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];
const SCHEMA_CONSTRAINT_KEYS: &[&str] = &[
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minItems",
    "maxItems",
];

pub struct FastifyAdapter;

impl FrameworkAdapter for FastifyAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "fastify"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_fastify(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let ts_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript && uses_fastify(&f.source))
            .collect();
        if ts_files.is_empty() {
            return;
        }

        let mut allocator = FactIdAllocator::new(facts.len());
        let mut emitted_schemas: BTreeSet<String> = BTreeSet::new();

        let file_contexts: Vec<FileContext> = ts_files
            .iter()
            .map(|file| FileContext::collect(file))
            .collect();
        let prefixes = build_instance_prefixes(&file_contexts);

        for file_context in &file_contexts {
            emit_add_schema_diagnostics(file_context, diagnostics);
            extract_file(
                file_context,
                &prefixes,
                &mut allocator,
                &mut emitted_schemas,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_fastify(source: &str) -> bool {
    source.contains("from 'fastify'")
        || source.contains("from \"fastify\"")
        || source.contains("require('fastify')")
        || source.contains("require(\"fastify\")")
}

// ---------------------------------------------------------------------------
// Per-file declaration context (schema constants, plugin functions, instances)
// ---------------------------------------------------------------------------

struct FileContext<'a> {
    file: &'a ParsedFile,
    /// Same-file `const name = { ... }` JSON Schema object literals.
    schema_constants: BTreeMap<String, Node<'a>>,
    /// Same-file named plugin candidates: `function name(...) {}` or
    /// `const name = (...) => ...` / `const name = function (...) {}`.
    plugin_functions: BTreeMap<String, Node<'a>>,
    /// Variables initialized from a Fastify factory call (`Fastify()`).
    root_instances: BTreeSet<String>,
    /// `receiver.register(plugin, { prefix })` registrations in source order.
    registrations: Vec<Registration>,
}

struct Registration {
    receiver: String,
    prefix: String,
    target_instance: Option<String>,
}

impl<'a> FileContext<'a> {
    fn collect(file: &'a ParsedFile) -> Self {
        let source = &file.source;
        let mut context = Self {
            file,
            schema_constants: BTreeMap::new(),
            plugin_functions: BTreeMap::new(),
            root_instances: BTreeSet::new(),
            registrations: Vec::new(),
        };

        for_each_node(file, |node| match node.kind() {
            "variable_declarator" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                let value = node.child_by_field_name("value");
                if let Some(value) = value {
                    if is_fastify_factory(value, source) {
                        context
                            .root_instances
                            .insert(node_text(source, name).to_string());
                    }
                }
                if let Some(value) = value {
                    if matches!(
                        value.kind(),
                        "arrow_function" | "function" | "function_expression"
                    ) {
                        context
                            .plugin_functions
                            .insert(node_text(source, name).to_string(), value);
                    } else if value.kind() == "object" {
                        context
                            .schema_constants
                            .insert(node_text(source, name).to_string(), value);
                    }
                }
            }
            "function_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    if name.kind() == "identifier" {
                        context
                            .plugin_functions
                            .insert(node_text(source, name).to_string(), node);
                    }
                }
            }
            _ => {}
        });

        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            let Some(fn_node) = node.child_by_field_name("function") else {
                return;
            };
            if fn_node.kind() != "member_expression" {
                return;
            }
            let Some(property) = fn_node.child_by_field_name("property") else {
                return;
            };
            if property.kind() != "property_identifier" || node_text(source, property) != "register"
            {
                return;
            }
            let Some(object) = fn_node.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let Some(args) = node.child_by_field_name("arguments") else {
                return;
            };
            let Some(plugin_arg) = first_argument(args) else {
                return;
            };
            let options = argument_at(args, 1);
            let prefix = options
                .and_then(|options| object_property(options, "prefix", source))
                .and_then(|prefix| string_content(prefix, source))
                .unwrap_or_default();
            context.registrations.push(Registration {
                receiver: node_text(source, object).to_string(),
                prefix,
                target_instance: plugin_scope_param(plugin_arg, source, &context),
            });
        });

        context
    }
}

fn is_fastify_factory(value: Node, source: &str) -> bool {
    match value.kind() {
        "call_expression" => {
            let fn_node = value.child_by_field_name("function");
            match fn_node {
                Some(fn_node) => match fn_node.kind() {
                    "identifier" => node_text(source, fn_node).eq_ignore_ascii_case("fastify"),
                    "call_expression" => {
                        // `require("fastify")()` shape.
                        first_string_arg(fn_node, source)
                            .is_some_and(|module| module.contains("fastify"))
                    }
                    _ => false,
                },
                None => false,
            }
        }
        _ => false,
    }
}

/// The scoped instance name a registered plugin receives: the first parameter
/// of an inline plugin function, or of a same-file named plugin resolved by
/// identifier.
fn plugin_scope_param<'a>(
    plugin_arg: Node<'a>,
    source: &str,
    context: &FileContext<'a>,
) -> Option<String> {
    let fn_node = match plugin_arg.kind() {
        "arrow_function" | "function" | "function_expression" => plugin_arg,
        "identifier" => {
            let name = node_text(source, plugin_arg);
            *context.plugin_functions.get(name)?
        }
        _ => return None,
    };
    first_function_param(fn_node, source)
}

/// Composes instance prefixes through `register` chains until stable. Root
/// factory instances start at "" and every plugin scope accumulates its
/// receiver's prefix plus its own registration prefix.
fn build_instance_prefixes(contexts: &[FileContext]) -> BTreeMap<String, String> {
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    for context in contexts {
        for instance in &context.root_instances {
            prefixes.entry(instance.clone()).or_default();
        }
    }

    for _ in 0..16 {
        let mut changed = false;
        for context in contexts {
            for registration in &context.registrations {
                let Some(base) = prefixes.get(&registration.receiver) else {
                    continue;
                };
                let Some(target) = &registration.target_instance else {
                    continue;
                };
                let composed = join_paths(base, &registration.prefix);
                if prefixes.get(target) != Some(&composed) {
                    prefixes.insert(target.clone(), composed);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    prefixes
}

// ---------------------------------------------------------------------------
// Route collection + emission
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    path: String,
    handler: String,
    handler_node: Node<'a>,
    schema_node: Option<Node<'a>>,
    decl_node: Node<'a>,
}

fn extract_file(
    context: &FileContext,
    prefixes: &BTreeMap<String, String>,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let file = context.file;
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut routes: Vec<DetectedRoute> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(fn_node) = node.child_by_field_name("function") else {
            return;
        };
        if fn_node.kind() != "member_expression" {
            return;
        }
        let Some(object) = fn_node.child_by_field_name("object") else {
            return;
        };
        if object.kind() != "identifier" || !prefixes.contains_key(node_text(source, object)) {
            return;
        }
        let Some(property) = fn_node.child_by_field_name("property") else {
            return;
        };
        if property.kind() != "property_identifier" {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let property_text = node_text(source, property);
        if property_text == "route" {
            routes.extend(parse_route_object_call(node, args, source, prefixes));
        } else if SHORTHAND_METHODS.contains(&property_text) {
            routes.extend(parse_shorthand_call(
                node,
                args,
                property_text,
                source,
                prefixes,
            ));
        }
    });
    routes.sort_by_key(|route| route.decl_node.start_byte());

    for route in &routes {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.method.clone(),
            path: route.path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "fastify_route"),
            extraction_reason: "fastify_route".to_string(),
        }));
        extract_sub_facts(
            context,
            route,
            &id,
            &rel,
            allocator,
            emitted_schemas,
            facts,
            diagnostics,
        );
    }
}

/// `fastify.route({ method, url, schema, handler })` — `method` may be a
/// single string or an array of strings, expanded into one route each.
fn parse_route_object_call<'a>(
    decl_node: Node<'a>,
    args: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> Vec<DetectedRoute<'a>> {
    let Some(options) = first_argument(args) else {
        return Vec::new();
    };
    if options.kind() != "object" {
        return Vec::new();
    }
    let mut methods: Vec<String> = Vec::new();
    let mut url: Option<String> = None;
    let mut schema_node: Option<Node> = None;
    let mut handler_node: Option<Node> = None;
    let mut cursor = options.walk();
    for pair in options.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        match object_key_text(key, source).as_str() {
            "method" => collect_method_values(value, source, &mut methods),
            "url" => url = string_content(value, source),
            "schema" => schema_node = Some(value),
            "handler" => handler_node = Some(value),
            _ => {}
        }
    }
    let Some(url) = url else {
        return Vec::new();
    };
    if !url.starts_with('/') {
        return Vec::new();
    }
    let Some(handler_node) = handler_node else {
        return Vec::new();
    };
    methods.retain(|method| method != "all");
    methods.sort();
    methods.dedup();
    methods
        .into_iter()
        .map(|method| {
            build_detected_route(
                method,
                url.clone(),
                decl_node,
                handler_node,
                schema_node,
                source,
                prefixes,
            )
        })
        .collect()
}

/// `fastify.get(url, options?, handler?)` shorthand forms. The handler may be
/// positional (last function argument) or nested in `options.handler`.
fn parse_shorthand_call<'a>(
    decl_node: Node<'a>,
    args: Node<'a>,
    method: &str,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> Vec<DetectedRoute<'a>> {
    let Some(url_arg) = first_argument(args) else {
        return Vec::new();
    };
    let raw_path = match url_arg.kind() {
        "string" => string_content(url_arg, source),
        "template_string" if !has_template_substitution(url_arg) => {
            template_literal(url_arg, source)
        }
        _ => None,
    };
    let Some(raw_path) = raw_path else {
        return Vec::new();
    };
    if !raw_path.starts_with('/') {
        return Vec::new();
    }

    let mut options_node: Option<Node> = None;
    let mut handler_node: Option<Node> = None;
    for arg in real_arguments(args).into_iter().skip(1) {
        match arg.kind() {
            "object" => {
                if options_node.is_none() {
                    options_node = Some(arg);
                }
            }
            "arrow_function" | "function" | "function_expression" | "identifier" => {
                handler_node = Some(arg)
            }
            _ => {}
        }
    }
    let handler_node = match handler_node
        .or_else(|| options_node.and_then(|options| object_property(options, "handler", source)))
    {
        Some(handler) => handler,
        None => return Vec::new(),
    };
    let schema_node = options_node.and_then(|options| object_property(options, "schema", source));
    vec![build_detected_route(
        method.to_string(),
        raw_path,
        decl_node,
        handler_node,
        schema_node,
        source,
        prefixes,
    )]
}

fn build_detected_route<'a>(
    method: String,
    raw_path: String,
    decl_node: Node<'a>,
    handler_node: Node<'a>,
    schema_node: Option<Node<'a>>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> DetectedRoute<'a> {
    let handler_name = match handler_node.kind() {
        "identifier" => node_text(source, handler_node).to_string(),
        _ => anonymous_handler_name(&method, &raw_path),
    };
    let receiver = decl_node
        .child_by_field_name("function")
        .and_then(|fn_node| fn_node.child_by_field_name("object"))
        .map(|object| node_text(source, object).to_string())
        .unwrap_or_default();
    let prefix = prefixes.get(&receiver).cloned().unwrap_or_default();
    let path = normalize_fastify_path(&join_paths(&prefix, &raw_path));
    DetectedRoute {
        method,
        path,
        handler: handler_name,
        handler_node,
        schema_node,
        decl_node,
    }
}

fn collect_method_values(value: Node, source: &str, methods: &mut Vec<String>) {
    match value.kind() {
        "string" => {
            if let Some(method) = string_content(value, source) {
                methods.push(method.to_ascii_lowercase());
            }
        }
        "array" => {
            let mut cursor = value.walk();
            for element in value.children(&mut cursor) {
                if element.kind() == "string" {
                    if let Some(method) = string_content(element, source) {
                        methods.push(method.to_ascii_lowercase());
                    }
                }
            }
        }
        _ => {}
    }
}

fn anonymous_handler_name(method: &str, raw_path: &str) -> String {
    let cleaned: Vec<&str> = raw_path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    format!("{}_{}", method, cleaned.join("_")).to_lowercase()
}

// ---------------------------------------------------------------------------
// Sub-fact extraction (schema slots + handler signals)
// ---------------------------------------------------------------------------

fn extract_sub_facts(
    context: &FileContext,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &context.file.source;

    let mut covered_statuses: BTreeSet<String> = BTreeSet::new();
    if let Some(schema_node) = route.schema_node {
        let mut cursor = schema_node.walk();
        for pair in schema_node.children(&mut cursor) {
            if pair.kind() != "pair" {
                continue;
            }
            let Some(key) = pair.child_by_field_name("key") else {
                continue;
            };
            let Some(value) = pair.child_by_field_name("value") else {
                continue;
            };
            match object_key_text(key, source).as_str() {
                "params" => {
                    let properties_node =
                        object_property(value, "properties", source).unwrap_or(value);
                    for (name, property) in object_properties(properties_node, source) {
                        let schema = convert_json_schema(
                            context,
                            property,
                            rel,
                            allocator,
                            emitted_schemas,
                            facts,
                            diagnostics,
                        );
                        facts.push(ExtractionFact::Parameter(ParameterFact {
                            schema_version: 1,
                            id: allocator.next_id("parameter"),
                            adapter_id: ADAPTER_ID.to_string(),
                            route_id: route_id.to_string(),
                            handler: route.handler.clone(),
                            name,
                            location: ParameterLocation::Path,
                            required: true,
                            schema,
                            confidence: Confidence::Exact,
                            source_span: SourceSpan::from_node(
                                rel,
                                property,
                                "fastify_schema_params",
                            ),
                            extraction_reason: "fastify_schema_params".to_string(),
                        }));
                    }
                }
                "querystring" | "query" => {
                    emit_parameter_slot(
                        context,
                        value,
                        ParameterLocation::Query,
                        route,
                        route_id,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                }
                "headers" => {
                    emit_parameter_slot(
                        context,
                        value,
                        ParameterLocation::Header,
                        route,
                        route_id,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                }
                "body" => {
                    let schema = convert_json_schema(
                        context,
                        value,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    let required = !required_names(value, source).is_empty();
                    facts.push(ExtractionFact::RequestBody(RequestBodyFact {
                        schema_version: 1,
                        id: allocator.next_id("request-body"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        handler: route.handler.clone(),
                        media_type: "application/json".to_string(),
                        schema,
                        required,
                        confidence: Confidence::Exact,
                        source_span: SourceSpan::from_node(rel, value, "fastify_schema_body"),
                        extraction_reason: "fastify_schema_body".to_string(),
                    }));
                }
                "response" => {
                    let mut cursor = value.walk();
                    for status_pair in value.children(&mut cursor) {
                        if status_pair.kind() != "pair" {
                            continue;
                        }
                        let Some(status_key) = status_pair.child_by_field_name("key") else {
                            continue;
                        };
                        let Some(status_value) = status_pair.child_by_field_name("value") else {
                            continue;
                        };
                        let Some(status) = response_status_text(status_key, source) else {
                            continue;
                        };
                        let schema = convert_json_schema(
                            context,
                            status_value,
                            rel,
                            allocator,
                            emitted_schemas,
                            facts,
                            diagnostics,
                        );
                        let is_null = matches!(
                            &schema,
                            SchemaRefFact::Inline {
                                schema: SchemaFactShape::Primitive { name, .. },
                            } if name == "null"
                        );
                        covered_statuses.insert(status.clone());
                        facts.push(ExtractionFact::Response(ResponseFact {
                            schema_version: 1,
                            id: allocator.next_id("response"),
                            adapter_id: ADAPTER_ID.to_string(),
                            route_id: route_id.to_string(),
                            handler: route.handler.clone(),
                            status,
                            description: String::new(),
                            media_type: if is_null {
                                None
                            } else {
                                Some("application/json".to_string())
                            },
                            schema: if is_null {
                                SchemaRefFact::Unknown
                            } else {
                                schema
                            },
                            headers: Vec::new(),
                            confidence: Confidence::Exact,
                            source_span: SourceSpan::from_node(
                                rel,
                                status_value,
                                "fastify_schema_response",
                            ),
                            extraction_reason: "fastify_schema_response".to_string(),
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    let has_schema = route.schema_node.is_some();
    extract_handler_facts(
        context,
        route,
        route_id,
        rel,
        &covered_statuses,
        has_schema && route_has_schema_slot(route.schema_node, source, "querystring"),
        has_schema && route_has_schema_slot(route.schema_node, source, "headers"),
        allocator,
        facts,
    );
}

fn route_has_schema_slot(schema_node: Option<Node>, source: &str, key: &str) -> bool {
    schema_node.is_some_and(|schema_node| object_property(schema_node, key, source).is_some())
}

/// Emits typed parameters from a `querystring`/`headers` JSON Schema object.
fn emit_parameter_slot(
    context: &FileContext,
    value: Node,
    location: ParameterLocation,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &context.file.source;
    let required = required_names(value, source);
    let properties_node = object_property(value, "properties", source).unwrap_or(value);
    for (name, property) in object_properties(properties_node, source) {
        let schema = convert_json_schema(
            context,
            property,
            rel,
            allocator,
            emitted_schemas,
            facts,
            diagnostics,
        );
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: location.clone(),
            required: required.contains(&name),
            schema,
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, property, "fastify_schema_parameter"),
            extraction_reason: "fastify_schema_parameter".to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// JSON Schema -> SchemaFactShape conversion
// ---------------------------------------------------------------------------

/// Converts an inline JSON Schema object literal into a [`SchemaRefFact`].
///
/// Supports the `$ref`-free subset: `type`, `properties`, `required`, `items`,
/// `enum`, `format`, `additionalProperties`, `nullable`, and common numeric and
/// string constraints. Identifiers resolve against same-file schema constants
/// and are emitted as named schema facts. `$ref`, `addSchema` references, and
/// builder-call expressions emit `CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`.
fn convert_json_schema(
    context: &FileContext,
    node: Node,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) -> SchemaRefFact {
    let source = &context.file.source;
    match node.kind() {
        "identifier" => {
            let name = node_text(source, node);
            let Some(const_node) = context.schema_constants.get(name) else {
                return SchemaRefFact::Unknown;
            };
            if emitted_schemas.insert(name.to_string()) {
                let shape = json_schema_shape(
                    context,
                    *const_node,
                    rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                );
                facts.push(ExtractionFact::Schema(SchemaFact {
                    schema_version: 1,
                    id: allocator.next_id("schema"),
                    adapter_id: ADAPTER_ID.to_string(),
                    name: name.to_string(),
                    schema: shape,
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(rel, *const_node, "fastify_schema_constant"),
                    extraction_reason: "fastify_schema_constant".to_string(),
                }));
            }
            SchemaRefFact::Ref {
                name: name.to_string(),
            }
        }
        "object" => {
            if has_ref_pair(node, source) {
                diagnostics.push(unsupported_schema_diagnostic(
                    rel,
                    node,
                    "`$ref` schema references are not supported; the schema slot was left unknown.",
                ));
                return SchemaRefFact::Unknown;
            }
            SchemaRefFact::Inline {
                schema: json_schema_shape(
                    context,
                    node,
                    rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                ),
            }
        }
        _ => {
            diagnostics.push(unsupported_schema_diagnostic(
                rel,
                node,
                "Schema expressions such as `addSchema` references or fluent-json-schema \
                 builder chains are not supported; the schema slot was left unknown.",
            ));
            SchemaRefFact::Unknown
        }
    }
}

fn unsupported_schema_diagnostic(rel: &str, node: Node, message: &str) -> Diagnostic {
    Diagnostic::warning(
        "CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF",
        message,
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(
            rel,
            node,
            "fastify_unsupported_schema",
        )),
    )
}

/// Emits one diagnostic per `instance.addSchema({...})` registration.
fn emit_add_schema_diagnostics(context: &FileContext, diagnostics: &mut Vec<Diagnostic>) {
    let file = context.file;
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(fn_node) = node.child_by_field_name("function") else {
            return;
        };
        if fn_node.kind() != "member_expression" {
            return;
        }
        let Some(property) = fn_node.child_by_field_name("property") else {
            return;
        };
        if property.kind() != "property_identifier" || node_text(source, property) != "addSchema" {
            return;
        }
        diagnostics.push(unsupported_schema_diagnostic(
            &rel,
            node,
            "`addSchema` shared schema registrations are not supported; the schema was skipped.",
        ));
    });
}

fn has_ref_pair(object_node: Node, source: &str) -> bool {
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        if let Some(key) = pair.child_by_field_name("key") {
            if object_key_text(key, source) == "$ref" {
                return true;
            }
        }
    }
    false
}

fn json_schema_shape(
    context: &FileContext,
    node: Node,
    rel: &str,
    allocator: &mut FactIdAllocator,
    emitted_schemas: &mut BTreeSet<String>,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) -> SchemaFactShape {
    let source = &context.file.source;
    let mut type_name: Option<String> = None;
    let mut format: Option<String> = None;
    let mut properties_node: Option<Node> = None;
    let mut required: Vec<String> = Vec::new();
    let mut items_node: Option<Node> = None;
    let mut enum_values: Option<Vec<String>> = None;
    let mut additional_properties: Option<Node> = None;
    let mut nullable = false;
    let mut constraints: BTreeMap<String, String> = BTreeMap::new();

    let mut cursor = node.walk();
    for pair in node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        match object_key_text(key, source).as_str() {
            "type" => type_name = string_content(value, source),
            "format" => format = string_content(value, source),
            "properties" => properties_node = Some(value),
            "required" => required = string_array(value, source),
            "items" => items_node = Some(value),
            "enum" => enum_values = Some(string_array(value, source)),
            "additionalProperties" => {
                if value.kind() == "object" || value.kind() == "identifier" {
                    additional_properties = Some(value);
                }
            }
            "nullable" => nullable = value.kind() == "true",
            key_text if SCHEMA_CONSTRAINT_KEYS.contains(&key_text) => {
                if matches!(value.kind(), "string" | "number") {
                    constraints.insert(
                        key_text.to_string(),
                        scalar_literal_text(value, source).unwrap_or_default(),
                    );
                }
            }
            _ => {}
        }
    }

    let mut shape = match type_name.as_deref() {
        Some("object") => {
            let mut props = BTreeMap::new();
            if let Some(properties_node) = properties_node {
                for (name, property) in object_properties(properties_node, source) {
                    let schema = convert_json_schema(
                        context,
                        property,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    props.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: required.contains(&name),
                            source_span: SourceSpan::from_node(
                                String::new(),
                                property,
                                "fastify_json_schema_property",
                            ),
                        },
                    );
                }
            }
            SchemaFactShape::Object {
                properties: props,
                required,
            }
        }
        Some("array") => {
            let items = items_node
                .map(|items| {
                    convert_json_schema(
                        context,
                        items,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    )
                })
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaFactShape::Array {
                items: Box::new(items),
            }
        }
        Some(kind @ ("string" | "number" | "integer" | "boolean" | "null")) => {
            SchemaFactShape::Primitive {
                name: kind.to_string(),
                format,
            }
        }
        _ => match (properties_node, additional_properties) {
            (Some(properties_node), _) => {
                let mut props = BTreeMap::new();
                for (name, property) in object_properties(properties_node, source) {
                    let schema = convert_json_schema(
                        context,
                        property,
                        rel,
                        allocator,
                        emitted_schemas,
                        facts,
                        diagnostics,
                    );
                    props.insert(
                        name.clone(),
                        SchemaPropertyFact {
                            schema,
                            required: required.contains(&name),
                            source_span: SourceSpan::from_node(
                                String::new(),
                                property,
                                "fastify_json_schema_property",
                            ),
                        },
                    );
                }
                SchemaFactShape::Object {
                    properties: props,
                    required,
                }
            }
            (None, Some(additional)) => {
                let additional = convert_json_schema(
                    context,
                    additional,
                    rel,
                    allocator,
                    emitted_schemas,
                    facts,
                    diagnostics,
                );
                SchemaFactShape::Map {
                    additional_properties: Box::new(additional),
                }
            }
            (None, None) => SchemaFactShape::Primitive {
                name: type_name.unwrap_or_else(|| "object".to_string()),
                format,
            },
        },
    };

    if let Some(values) = enum_values {
        shape = SchemaFactShape::Enum {
            base: Box::new(shape),
            values,
        };
    }
    if !constraints.is_empty() {
        shape = SchemaFactShape::Constrained {
            schema: Box::new(shape),
            constraints,
        };
    }
    if nullable {
        shape = SchemaFactShape::Nullable {
            schema: Box::new(SchemaRefFact::Inline { schema: shape }),
        };
    }
    shape
}

// ---------------------------------------------------------------------------
// Handler signal analysis (request access, reply usage, async returns)
// ---------------------------------------------------------------------------

struct ReplyResponse<'a> {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    no_content: bool,
    node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    body_present: bool,
    body_fields: BTreeSet<String>,
    body_node: Option<Node<'a>>,
    responses: Vec<ReplyResponse<'a>>,
    /// Response headers with the reply status active when each call happened.
    response_headers: Vec<(String, ResponseHeaderFact)>,
}

#[allow(clippy::too_many_arguments)]
fn extract_handler_facts(
    context: &FileContext,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    covered_statuses: &BTreeSet<String>,
    has_schema_query: bool,
    has_schema_headers: bool,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &context.file.source;
    let (request_var, reply_var) = handler_param_names(route.handler_node, source);
    let analysis = analyze_handler(
        route.handler_node,
        source,
        request_var.as_deref(),
        reply_var.as_deref(),
    );

    if !has_schema_query {
        for (name, node) in &analysis.query_params {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                name: name.clone(),
                location: ParameterLocation::Query,
                required: false,
                schema: string_schema_ref(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, *node, "fastify_request_query_access"),
                extraction_reason: "fastify_request_query_access".to_string(),
            }));
        }
    }
    if !has_schema_headers {
        for (name, node) in &analysis.header_params {
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: 1,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                name: name.clone(),
                location: ParameterLocation::Header,
                required: false,
                schema: string_schema_ref(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, *node, "fastify_request_header_access"),
                extraction_reason: "fastify_request_header_access".to_string(),
            }));
        }
    }

    if analysis.body_present && !route_has_body_schema(route.schema_node, source) {
        let schema = if analysis.body_fields.is_empty() {
            SchemaRefFact::Unknown
        } else {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            for field in &analysis.body_fields {
                properties.insert(
                    field.clone(),
                    SchemaPropertyFact {
                        schema: SchemaRefFact::Unknown,
                        required: true,
                        source_span: SourceSpan::from_node(
                            rel,
                            analysis.body_node.unwrap_or(route.decl_node),
                            "fastify_request_body_field",
                        ),
                    },
                );
                required.push(field.clone());
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        };
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: "application/json".to_string(),
            schema,
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                rel,
                analysis.body_node.unwrap_or(route.decl_node),
                "fastify_request_body_access",
            ),
            extraction_reason: "fastify_request_body_access".to_string(),
        }));
    }

    // Reply-driven responses, skipping statuses already covered by the route's
    // `schema.response` block.
    let mut emitted_statuses: BTreeSet<String> = covered_statuses.clone();
    for response in &analysis.responses {
        if response.no_content {
            if emitted_statuses.insert(response.status.clone()) {
                facts.push(ExtractionFact::Response(ResponseFact {
                    schema_version: 1,
                    id: allocator.next_id("response"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    status: response.status.clone(),
                    description: String::new(),
                    media_type: None,
                    schema: SchemaRefFact::Unknown,
                    headers: Vec::new(),
                    confidence: Confidence::Inferred,
                    source_span: SourceSpan::from_node(rel, response.node, "fastify_reply_send"),
                    extraction_reason: "fastify_reply_send".to_string(),
                }));
            }
            continue;
        }
        if !emitted_statuses.insert(response.status.clone()) {
            continue;
        }
        let media_type = response
            .media_type
            .clone()
            .unwrap_or_else(|| "application/json".to_string());
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: response.status.clone(),
            description: String::new(),
            media_type: Some(media_type),
            schema: response.schema.clone(),
            headers: Vec::new(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, response.node, "fastify_reply_send"),
            extraction_reason: "fastify_reply_send".to_string(),
        }));
    }

    // Async handler return values fill uncovered statuses (default 200).
    if is_async_function(route.handler_node) {
        let return_values = bare_return_values(route.handler_node, source, reply_var.as_deref());
        for (value, node) in return_values {
            if !emitted_statuses.insert("200".to_string()) {
                continue;
            }
            let schema = value
                .map(|value| schema_from_js_value(value, source))
                .unwrap_or(SchemaRefFact::Unknown);
            let is_plain_text = matches!(
                &schema,
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive { name, .. },
                } if name == "string"
            ) || value.is_some_and(|value| value.kind() == "string");
            let media_type = if is_plain_text {
                "text/plain".to_string()
            } else {
                "application/json".to_string()
            };
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                status: "200".to_string(),
                description: String::new(),
                media_type: Some(media_type),
                schema,
                headers: Vec::new(),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, node, "fastify_async_return"),
                extraction_reason: "fastify_async_return".to_string(),
            }));
            break;
        }
    }

    // Response headers attach to the response of the reply status active when
    // each header call happened; fall back to the route's first response.
    for (target_status, header) in &analysis.response_headers {
        let mut applied = false;
        for fact in facts.iter_mut().rev() {
            if let ExtractionFact::Response(response) = fact {
                if response.route_id == route_id && response.status == *target_status {
                    response.headers.push(header.clone());
                    applied = true;
                    break;
                }
            }
        }
        if !applied {
            for fact in facts.iter_mut() {
                if let ExtractionFact::Response(response) = fact {
                    if response.route_id == route_id {
                        response.headers.push(header.clone());
                        break;
                    }
                }
            }
        }
    }
}

fn string_schema_ref() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    }
}

fn route_has_body_schema(schema_node: Option<Node>, source: &str) -> bool {
    schema_node.is_some_and(|schema_node| object_property(schema_node, "body", source).is_some())
}

fn handler_param_names(node: Node, source: &str) -> (Option<String>, Option<String>) {
    let params = match node.child_by_field_name("parameters") {
        Some(p) => p,
        None => return (None, None),
    };
    let mut names: Vec<String> = Vec::new();
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        if child.kind() == "required_parameter" || child.kind() == "optional_parameter" {
            if let Some(ident) = child.child_by_field_name("pattern") {
                if ident.kind() == "identifier" {
                    names.push(node_text(source, ident).to_string());
                }
            }
        } else if child.kind() == "identifier" {
            names.push(node_text(source, child).to_string());
        }
    }
    (names.first().cloned(), names.get(1).cloned())
}

fn first_function_param(node: Node, source: &str) -> Option<String> {
    let params = node.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        match child.kind() {
            "required_parameter" | "optional_parameter" => {
                if let Some(ident) = child.child_by_field_name("pattern") {
                    if ident.kind() == "identifier" {
                        return Some(node_text(source, ident).to_string());
                    }
                }
            }
            "identifier" => return Some(node_text(source, child).to_string()),
            _ => {}
        }
    }
    None
}

fn is_async_function(node: Node) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| child.kind() == "async")
}

fn analyze_handler<'a>(
    handler_node: Node<'a>,
    source: &str,
    request_var: Option<&str>,
    reply_var: Option<&str>,
) -> HandlerAnalysis<'a> {
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut body_present = false;
    let mut body_fields: BTreeSet<String> = BTreeSet::new();
    let mut body_node: Option<Node> = None;
    let mut responses: Vec<ReplyResponse> = Vec::new();
    let mut response_headers: Vec<(String, ResponseHeaderFact)> = Vec::new();
    let mut pending_status = String::from("200");
    let mut content_type: Option<String> = None;

    for_each_node_from(handler_node, |node| {
        if node.kind() == "member_expression" || node.kind() == "subscript_expression" {
            if let (Some(req), Some(segs)) = (request_var, access_segments(node, source)) {
                if segs.first().map(String::as_str) == Some(req) && segs.len() >= 3 {
                    match segs[1].as_str() {
                        "query" => query_params.push((segs[2].clone(), node)),
                        "headers" => header_params.push((segs[2].clone(), node)),
                        "body" => {
                            body_present = true;
                            body_fields.insert(segs[2].clone());
                            if body_node.is_none() {
                                body_node = Some(node);
                            }
                        }
                        _ => {}
                    }
                } else if let Some(req) = request_var {
                    if segs.first().map(String::as_str) == Some(req)
                        && segs.len() == 2
                        && segs[1] == "body"
                    {
                        body_present = true;
                        if body_node.is_none() {
                            body_node = Some(node);
                        }
                    }
                }
            }
        }

        if node.kind() != "call_expression" {
            return;
        }
        let base = call_base(node, source);
        let prop = call_property(node, source);

        if let Some(req) = request_var {
            if base.as_deref() == Some(req)
                && matches!(prop.as_deref(), Some("get") | Some("header"))
            {
                if let Some(name) = first_string_arg(node, source) {
                    header_params.push((name, node));
                }
            }
        }
        if let Some(reply) = reply_var {
            if base.as_deref() != Some(reply) {
                return;
            }
            match prop.as_deref() {
                Some("code") | Some("status") => {
                    if let Some(status) = first_number_arg(node, source) {
                        pending_status = status;
                    }
                }
                Some("type") => {
                    content_type = first_string_arg(node, source);
                }
                Some("send") => {
                    let value = first_arg_value(node);
                    let no_content = value.is_none();
                    let schema = value
                        .map(|value| schema_from_js_value(value, source))
                        .unwrap_or(SchemaRefFact::Unknown);
                    let status = chained_reply_status(node, source)
                        .unwrap_or_else(|| pending_status.clone());
                    responses.push(ReplyResponse {
                        status,
                        media_type: content_type.clone(),
                        schema,
                        no_content,
                        node,
                    });
                    pending_status = String::from("200");
                }
                Some("header") => {
                    if let Some(name) = first_string_arg(node, source) {
                        let args = node.child_by_field_name("arguments");
                        let value = args
                            .and_then(|args| argument_at(args, 1))
                            .and_then(|value| string_content(value, source));
                        response_headers.push((
                            pending_status.clone(),
                            ResponseHeaderFact {
                                name,
                                value,
                                source_span: SourceSpan::from_node(
                                    String::new(),
                                    node,
                                    "fastify_reply_header",
                                ),
                            },
                        ));
                    }
                }
                Some("headers") => {
                    let args = node.child_by_field_name("arguments");
                    if let Some(object) = args.and_then(|args| first_arg_value(args)) {
                        if object.kind() == "object" {
                            let mut cursor = object.walk();
                            for pair in object.children(&mut cursor) {
                                if pair.kind() != "pair" {
                                    continue;
                                }
                                if let Some(key) = pair.child_by_field_name("key") {
                                    response_headers.push((
                                        pending_status.clone(),
                                        ResponseHeaderFact {
                                            name: object_key_text(key, source),
                                            value: None,
                                            source_span: SourceSpan::from_node(
                                                String::new(),
                                                pair,
                                                "fastify_reply_headers",
                                            ),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });

    HandlerAnalysis {
        query_params,
        header_params,
        body_present,
        body_fields,
        body_node,
        responses,
        response_headers,
    }
}

/// Status from `.code(n)`/`.status(n)` links inside the same reply chain, e.g.
/// the 204 in `reply.code(204).send()`. The inner call is visited after the
/// outer `send` during traversal, so the chain is inspected directly.
fn chained_reply_status(call: Node, source: &str) -> Option<String> {
    let mut cur = call.child_by_field_name("function")?;
    loop {
        if cur.kind() != "member_expression" {
            return None;
        }
        cur = cur.child_by_field_name("object")?;
        if cur.kind() != "call_expression" {
            return None;
        }
        if let Some(prop) = call_property(cur, source) {
            if prop == "code" || prop == "status" {
                if let Some(status) = first_number_arg(cur, source) {
                    return Some(status);
                }
            }
        }
        cur = cur.child_by_field_name("function")?;
    }
}

fn bare_return_values<'a>(
    handler_node: Node<'a>,
    source: &str,
    reply_var: Option<&str>,
) -> Vec<(Option<Node<'a>>, Node<'a>)> {
    let mut out = Vec::new();
    collect_return_values(handler_node, source, reply_var, &mut out, true);
    out
}

/// Collects `return <expr>` statements that do not route through the reply
/// variable, plus a concise arrow handler's expression body. Nested functions
/// are not descended into.
fn collect_return_values<'a>(
    node: Node<'a>,
    source: &str,
    reply_var: Option<&str>,
    out: &mut Vec<(Option<Node<'a>>, Node<'a>)>,
    is_root: bool,
) {
    if !is_root
        && matches!(
            node.kind(),
            "arrow_function" | "function" | "function_expression" | "function_declaration"
        )
    {
        return;
    }

    if node.kind() == "return_statement" {
        let inner = real_arguments(node)
            .into_iter()
            .next()
            .and_then(|value| unwrap_parentheses(value));
        let is_reply_routed = inner.is_some_and(|value| {
            reply_var.is_some_and(|reply| call_base(value, source).as_deref() == Some(reply))
        });
        if !is_reply_routed {
            out.push((inner, node));
        }
        return;
    }

    // Concise arrow bodies (`async () => ({ ok: true })`).
    if is_root && node.kind() == "arrow_function" {
        if let Some(body) = node
            .child_by_field_name("body")
            .and_then(|body| unwrap_parentheses(body))
        {
            if body.kind() != "statement_block"
                && !reply_var.is_some_and(|reply| call_base(body, source).as_deref() == Some(reply))
            {
                out.push((Some(body), node));
            }
        }
    }

    let count = node.child_count() as u32;
    for i in 0..count {
        if let Some(child) = node.child(i) {
            collect_return_values(child, source, reply_var, out, false);
        }
    }
}

/// Strips wrapping parentheses: `({ ok: true })` -> the object literal.
fn unwrap_parentheses<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let mut cur = node;
    while cur.kind() == "parenthesized_expression" {
        cur = real_arguments(cur).into_iter().next()?;
    }
    Some(cur)
}

// ---------------------------------------------------------------------------
// Tree + expression helpers
// ---------------------------------------------------------------------------

fn for_each_node<'a>(file: &'a ParsedFile, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![file.tree.root_node()];
    while let Some(node) = stack.pop() {
        f(node);
        let count = node.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
}

fn for_each_node_from<'a>(node: Node<'a>, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        f(n);
        let count = n.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = n.child(i) {
                stack.push(child);
            }
        }
    }
}

/// Walks a member/subscript access chain down to a base identifier, returning
/// segments left-to-right (e.g. `["request", "query", "limit"]`).
fn access_segments(node: Node, source: &str) -> Option<Vec<String>> {
    let mut segs: Vec<String> = Vec::new();
    let mut cur = node;
    loop {
        match cur.kind() {
            "member_expression" => {
                let object = cur.child_by_field_name("object")?;
                let property = cur.child_by_field_name("property")?;
                if property.kind() != "property_identifier" {
                    return None;
                }
                segs.push(node_text(source, property).to_string());
                cur = object;
            }
            "subscript_expression" => {
                let object = cur.child_by_field_name("object")?;
                let index = cur.child_by_field_name("index")?;
                segs.push(index_text(index, source)?);
                cur = object;
            }
            "identifier" => {
                segs.push(node_text(source, cur).to_string());
                break;
            }
            "parenthesized_expression" => cur = real_arguments(cur).into_iter().next()?,
            "as_expression" | "type_cast_expression" => cur = cur.child(0 as u32)?,
            _ => return None,
        }
    }
    segs.reverse();
    Some(segs)
}

fn index_text(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => string_content(node, source),
        "number" => Some(node_text(source, node).to_string()),
        _ => None,
    }
}

/// Leftmost identifier of a call's target, e.g. `reply` for
/// `reply.code(204).send()`.
fn call_base(call: Node, source: &str) -> Option<String> {
    let mut cur = call.child_by_field_name("function")?;
    loop {
        match cur.kind() {
            "member_expression" => cur = cur.child_by_field_name("object")?,
            "call_expression" => cur = cur.child_by_field_name("function")?,
            "parenthesized_expression" => cur = real_arguments(cur).into_iter().next()?,
            "identifier" => return Some(node_text(source, cur).to_string()),
            _ => return None,
        }
    }
}

fn call_property(call: Node, source: &str) -> Option<String> {
    let fn_node = call.child_by_field_name("function")?;
    if fn_node.kind() == "member_expression" {
        let prop = fn_node.child_by_field_name("property")?;
        if prop.kind() == "property_identifier" {
            return Some(node_text(source, prop).to_string());
        }
    }
    None
}

/// The value of `key` in an object literal, when present.
fn object_property<'a>(object_node: Node<'a>, key: &str, source: &str) -> Option<Node<'a>> {
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        if let Some(pair_key) = pair.child_by_field_name("key") {
            if object_key_text(pair_key, source) == key {
                return pair.child_by_field_name("value");
            }
        }
    }
    None
}

/// `(key, value-node)` pairs of an object literal in source order.
fn object_properties<'a>(object_node: Node<'a>, source: &str) -> Vec<(String, Node<'a>)> {
    let mut out = Vec::new();
    let mut cursor = object_node.walk();
    for pair in object_node.children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair.child_by_field_name("key") else {
            continue;
        };
        let Some(value) = pair.child_by_field_name("value") else {
            continue;
        };
        out.push((object_key_text(key, source), value));
    }
    out
}

fn object_key_text(key: Node, source: &str) -> String {
    match key.kind() {
        "property_identifier" => node_text(source, key).to_string(),
        "string" => string_content(key, source).unwrap_or_default(),
        "number" => node_text(source, key).to_string(),
        _ => node_text(source, key).to_string(),
    }
}

/// Names listed in a JSON Schema `required: [...]` array.
fn required_names(object_node: Node, source: &str) -> Vec<String> {
    object_property(object_node, "required", source)
        .map(|required| string_array(required, source))
        .unwrap_or_default()
}

fn string_array(array_node: Node, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = array_node.walk();
    for element in array_node.children(&mut cursor) {
        if element.kind() == "string" {
            if let Some(text) = string_content(element, source) {
                out.push(text);
            }
        }
    }
    out
}

/// Raw literal text of a string or number node without quotes.
fn scalar_literal_text(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => string_content(node, source),
        "number" | "true" | "false" => Some(node_text(source, node).to_string()),
        _ => None,
    }
}

/// Numeric response status keys only; wildcard keys such as `2xx` are skipped.
fn response_status_text(key: Node, source: &str) -> Option<String> {
    match key.kind() {
        "number" => Some(node_text(source, key).to_string()),
        "string" => {
            let text = string_content(key, source)?;
            if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                Some(text)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn string_content(node: Node, source: &str) -> Option<String> {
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

fn real_arguments(args: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if child.is_named() && child.kind() != "comment" {
            out.push(child);
        }
    }
    out
}

fn first_argument(args: Node) -> Option<Node> {
    real_arguments(args).into_iter().next()
}

fn argument_at(args: Node, index: usize) -> Option<Node> {
    real_arguments(args).into_iter().nth(index)
}

fn first_string_arg(call: Node, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    string_content(first, source)
}

fn first_number_arg(call: Node, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    if first.kind() == "number" {
        Some(node_text(source, first).to_string())
    } else {
        None
    }
}

fn first_arg_value(call: Node) -> Option<Node> {
    let args = call.child_by_field_name("arguments")?;
    first_argument(args)
}

fn has_template_substitution(node: Node) -> bool {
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

fn template_literal(node: Node, source: &str) -> Option<String> {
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

/// Payload shape inference for reply/return values.
fn schema_from_js_value(node: Node, source: &str) -> SchemaRefFact {
    if node.kind() == "parenthesized_expression" {
        return real_arguments(node)
            .into_iter()
            .next()
            .map(|inner| schema_from_js_value(inner, source))
            .unwrap_or(SchemaRefFact::Unknown);
    }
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
                                "fastify_reply_payload_property",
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
                                "fastify_reply_payload_property",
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

/// Normalizes Fastify `:param` tokens to OpenAPI `{param}` templates.
fn normalize_fastify_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ':' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if name.is_empty() {
                out.push(':');
            } else {
                out.push('{');
                out.push_str(&name);
                out.push('}');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn join_paths(base: &str, path: &str) -> String {
    if base.is_empty() {
        return path.to_string();
    }
    if path.is_empty() {
        return base.to_string();
    }
    let b = base.strip_suffix('/').unwrap_or(base);
    let p = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{}", path)
    };
    format!("{}{}", b, p)
}
