use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, ExtractionFact, MiddlewareFact, ParameterFact, ParameterLocation,
        RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteFact, SchemaFactShape,
        SchemaPropertyFact, SchemaRefFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/express";
use super::{
    anonymous_handler_name, has_template_substitution, join_paths, schema_from_js_value,
    string_content, template_literal,
};
const ALL_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "options", "head", "all",
];

pub struct ExpressAdapter;

impl FrameworkAdapter for ExpressAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "express"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_express(&f.source))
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
            .filter(|f| f.source_file.language == Language::TypeScript)
            .collect();

        let prefixes = build_router_prefixes(&ts_files);
        let router_middlewares = build_router_middlewares(&ts_files, &prefixes);
        let mut allocator = FactIdAllocator::new(facts.len());

        for file in &ts_files {
            if !uses_express(&file.source) {
                continue;
            }
            extract_file(
                file,
                &prefixes,
                &router_middlewares,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_express(source: &str) -> bool {
    source.contains("from 'express'")
        || source.contains("from \"express\"")
        || source.contains("require('express')")
        || source.contains("require(\"express\")")
}

// ---------------------------------------------------------------------------
// Router prefix tracking (mounted routers)
// ---------------------------------------------------------------------------

fn build_router_prefixes(files: &[&ParsedFile]) -> BTreeMap<String, String> {
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    let mut mounts: Vec<(String, String, String)> = Vec::new();

    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() == "variable_declarator" {
                if let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) {
                    if name.kind() == "identifier" && is_express_app_or_router(value, source) {
                        prefixes
                            .entry(node_text(source, name).to_string())
                            .or_default();
                    }
                }
            }
            if node.kind() == "call_expression" {
                if let Some(mount) = as_mount(node, source) {
                    mounts.push(mount);
                }
            }
        });
    }

    // Compose prefixes through mount chains until stable.
    for _ in 0..16 {
        let mut changed = false;
        for (source_var, prefix, target) in mounts.iter() {
            if let Some(base) = prefixes.get(source_var) {
                let composed = join_paths(base, prefix);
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

/// A router-level middleware registration: its display name and source span.
struct MiddlewareEvidence {
    name: String,
    span: SourceSpan,
}

/// Collects `router.use(middleware)` registrations for every known Express
/// app/router variable. Mounts (`use(prefix, router)`) are excluded; each
/// list is sorted by source position for deterministic ordering.
fn build_router_middlewares(
    files: &[&ParsedFile],
    routers: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<MiddlewareEvidence>> {
    let mut collected: BTreeMap<String, Vec<(usize, MiddlewareEvidence)>> = BTreeMap::new();

    for file in files {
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
            if property.kind() != "property_identifier" || node_text(source, property) != "use" {
                return;
            }
            let Some(object) = fn_node.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let router = node_text(source, object).to_string();
            if !routers.contains_key(&router) {
                return;
            }
            let Some(args_node) = node.child_by_field_name("arguments") else {
                return;
            };
            let args = real_arguments(args_node);
            if args.first().is_some_and(|arg| arg.kind() == "string") {
                return;
            }
            for arg in args {
                let name = match arg.kind() {
                    "identifier" => node_text(source, arg).to_string(),
                    "call_expression" => node_text(source, arg).to_string(),
                    _ => continue,
                };
                let span = SourceSpan::from_node(rel.clone(), arg, "express_router_middleware");
                collected
                    .entry(router.clone())
                    .or_default()
                    .push((arg.start_byte(), MiddlewareEvidence { name, span }));
            }
        });
    }

    collected
        .into_iter()
        .map(|(router, mut list)| {
            list.sort_by_key(|(byte, _)| *byte);
            (
                router,
                list.into_iter().map(|(_, evidence)| evidence).collect(),
            )
        })
        .collect()
}

fn is_express_app_or_router(value: Node, source: &str) -> bool {
    if value.kind() != "call_expression" {
        return false;
    }
    let fn_node = match value.child_by_field_name("function") {
        Some(f) => f,
        None => return false,
    };
    match fn_node.kind() {
        "identifier" => node_text(source, fn_node) == "express",
        "member_expression" => {
            let object = fn_node.child_by_field_name("object");
            let property = fn_node.child_by_field_name("property");
            object.is_some_and(|o| o.kind() == "identifier" && node_text(source, o) == "express")
                && property.is_some_and(|p| {
                    p.kind() == "property_identifier" && node_text(source, p) == "Router"
                })
        }
        _ => false,
    }
}

fn as_mount(node: Node, source: &str) -> Option<(String, String, String)> {
    let fn_node = node.child_by_field_name("function")?;
    if fn_node.kind() != "member_expression" {
        return None;
    }
    let property = fn_node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || node_text(source, property) != "use" {
        return None;
    }
    let object = fn_node.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let source_var = node_text(source, object).to_string();

    let args = node.child_by_field_name("arguments")?;
    let first = first_argument(args)?;
    let second = argument_at(args, 1)?;
    let prefix = string_content(first, source)?;
    if second.kind() != "identifier" {
        return None;
    }
    Some((source_var, prefix, node_text(source, second).to_string()))
}

// ---------------------------------------------------------------------------
// Per-file route + sub-fact extraction
// ---------------------------------------------------------------------------

fn extract_file(
    file: &ParsedFile,
    prefixes: &BTreeMap<String, String>,
    router_middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let mut routes: Vec<DetectedRoute> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        match classify_route(node, source, prefixes) {
            RouteClass::Route(route) => routes.push(route),
            RouteClass::Regex(path_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_EXPRESS_UNSUPPORTED_REGEX_ROUTE",
                    "Express regex route path is not supported; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        path_node,
                        "express_regex_route",
                    )),
                ));
            }
            RouteClass::Dynamic(path_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_EXPRESS_UNSUPPORTED_DYNAMIC_ROUTE",
                    "Express dynamic (non-literal) route path is not supported; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(rel.clone(), path_node, "express_dynamic_route")),
                ));
            }
            RouteClass::All(node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_EXPRESS_ALL_METHOD_UNSUPPORTED",
                    "Express `app.all` maps to several HTTP methods and is not expanded; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(rel.clone(), node, "express_all_method")),
                ));
            }
            RouteClass::Array(path_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_EXPRESS_UNSUPPORTED_PATH_ARRAY",
                    "Express route path arrays are not supported; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.clone(),
                        path_node,
                        "express_path_array",
                    )),
                ));
            }
            RouteClass::None => {}
        }
    });
    routes.sort_by_key(|r| r.decl_node.start_byte());

    for route in routes {
        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.method.clone(),
            path: route.path.clone(),
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "express_route"),
            extraction_reason: "express_route".to_string(),
        }));
        extract_sub_facts(file, &route, &id, &rel, allocator, facts);
        let mut order =
            emit_router_middlewares(&route.router, &id, router_middlewares, allocator, facts);
        for (name, node) in &route.middlewares {
            facts.push(ExtractionFact::Middleware(MiddlewareFact {
                schema_version: 1,
                id: allocator.next_id("middleware"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: id.clone(),
                router: route.router.clone(),
                middleware: name.clone(),
                order,
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    *node,
                    "express_handler_middleware",
                ),
                extraction_reason: "express_handler_middleware".to_string(),
            }));
            order += 1;
        }
    }
}

/// Emits the router-level `use(middleware)` registrations that apply to a
/// route's own router. Returns the next middleware order index.
fn emit_router_middlewares(
    router: &str,
    route_id: &str,
    router_middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> usize {
    let Some(evidence) = router_middlewares.get(router) else {
        return 0;
    };
    for (order, entry) in evidence.iter().enumerate() {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: router.to_string(),
            middleware: entry.name.clone(),
            order,
            confidence: Confidence::Inferred,
            source_span: entry.span.clone(),
            extraction_reason: "express_router_middleware".to_string(),
        }));
    }
    evidence.len()
}

enum RouteClass<'a> {
    Route(DetectedRoute<'a>),
    Regex(Node<'a>),
    Dynamic(Node<'a>),
    All(Node<'a>),
    Array(Node<'a>),
    None,
}

struct DetectedRoute<'a> {
    method: String,
    path: String,
    raw_path: String,
    router: String,
    handler: String,
    handler_node: Node<'a>,
    decl_node: Node<'a>,
    middlewares: Vec<(String, Node<'a>)>,
}

struct RouteHead<'a> {
    method: String,
    router: String,
    path_node: Node<'a>,
}

fn parse_route_head<'a>(node: Node<'a>, source: &str) -> Option<RouteHead<'a>> {
    let fn_node = node.child_by_field_name("function")?;
    if fn_node.kind() != "member_expression" {
        return None;
    }
    let property = fn_node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" {
        return None;
    }
    let method = node_text(source, property).to_ascii_lowercase().to_string();
    if !ALL_METHODS.contains(&method.as_str()) {
        return None;
    }
    let object = fn_node.child_by_field_name("object")?;
    let (router, path_node) = if object.kind() == "identifier" {
        let router = node_text(source, object).to_string();
        let args = node.child_by_field_name("arguments")?;
        let path_node = first_argument(args)?;
        (router, path_node)
    } else if object.kind() == "call_expression" {
        find_chain_route(object, source)?
    } else {
        return None;
    };
    Some(RouteHead {
        method,
        router,
        path_node,
    })
}

fn classify_route<'a>(
    node: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> RouteClass<'a> {
    let RouteHead {
        method,
        router,
        path_node,
    } = match parse_route_head(node, source) {
        Some(h) => h,
        None => return RouteClass::None,
    };
    if method == "all" {
        return RouteClass::All(node);
    }
    match path_node.kind() {
        "string" => match string_content(path_node, source) {
            Some(p) if p.starts_with('/') => {
                RouteClass::Route(build_route(method, router, p, node, source, prefixes))
            }
            _ => RouteClass::None,
        },
        "template_string" => {
            if has_template_substitution(path_node) {
                return RouteClass::Dynamic(path_node);
            }
            match template_literal(path_node, source) {
                Some(p) if p.starts_with('/') => {
                    RouteClass::Route(build_route(method, router, p, node, source, prefixes))
                }
                _ => RouteClass::None,
            }
        }
        "regex" => RouteClass::Regex(path_node),
        "array" => RouteClass::Array(path_node),
        _ => {
            if prefixes.contains_key(&router) {
                RouteClass::Dynamic(path_node)
            } else {
                RouteClass::None
            }
        }
    }
}

fn build_route<'a>(
    method: String,
    router: String,
    raw_path: String,
    decl_node: Node<'a>,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> DetectedRoute<'a> {
    let (middlewares, handler_pair) = handler_and_middleware_args(decl_node, source);
    let (handler_name, handler_node) = handler_pair.unwrap_or((String::new(), decl_node));
    let handler = if handler_name.is_empty() {
        anonymous_handler_name(&method, &raw_path)
    } else {
        handler_name
    };
    let prefix = prefixes.get(&router).cloned().unwrap_or_default();
    let full_raw = join_paths(&prefix, &raw_path);
    let path = normalize_express_path(&full_raw);
    DetectedRoute {
        method,
        path,
        raw_path,
        handler,
        handler_node,
        decl_node,
        router,
        middlewares,
    }
}

fn find_chain_route<'a>(call: Node<'a>, source: &str) -> Option<(String, Node<'a>)> {
    let inner_fn = call.child_by_field_name("function")?;
    if inner_fn.kind() != "member_expression" {
        return None;
    }
    let prop = inner_fn.child_by_field_name("property")?;
    let inner_obj = inner_fn.child_by_field_name("object")?;
    if prop.kind() == "property_identifier" && node_text(source, prop) == "route" {
        if inner_obj.kind() == "identifier" {
            let args = call.child_by_field_name("arguments")?;
            let path_node = first_argument(args)?;
            return Some((node_text(source, inner_obj).to_string(), path_node));
        }
        return None;
    }
    if inner_obj.kind() == "call_expression" {
        return find_chain_route(inner_obj, source);
    }
    None
}

/// Splits route arguments into named middleware identifiers (every named
/// identifier before the final handler entry) and the final handler itself.
fn handler_and_middleware_args<'a>(
    node: Node<'a>,
    source: &str,
) -> (Vec<(String, Node<'a>)>, Option<(String, Node<'a>)>) {
    let Some(args_node) = node.child_by_field_name("arguments") else {
        return (Vec::new(), None);
    };
    let mut entries: Vec<(String, Node)> = Vec::new();
    for arg in real_arguments(args_node) {
        match arg.kind() {
            "arrow_function" | "function" | "function_expression" => {
                entries.push((String::new(), arg));
            }
            "identifier" => entries.push((node_text(source, arg).to_string(), arg)),
            _ => {}
        }
    }
    let handler = entries.pop();
    let middlewares = entries
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .collect();
    (middlewares, handler)
}

// Sub-fact extraction (params, body, response)
// ---------------------------------------------------------------------------

fn extract_sub_facts(
    file: &ParsedFile,
    route: &DetectedRoute,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };

    // Path parameters come from the :tokens in the route path.
    for name in path_tokens(&route.raw_path) {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Path,
            required: true,
            schema: string_schema(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, route.decl_node, "express_path_param"),
            extraction_reason: "express_path_token".to_string(),
        }));
    }

    let (req_var, res_var) = handler_param_names(route.handler_node, source);
    let analysis = analyze_handler(
        route.handler_node,
        source,
        req_var.as_deref(),
        res_var.as_deref(),
    );

    for (name, node) in analysis.query_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Query,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "express_query_param"),
            extraction_reason: "req_query_access".to_string(),
        }));
    }
    for (name, node) in analysis.header_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Header,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "express_header_param"),
            extraction_reason: "req_header_access".to_string(),
        }));
    }
    for (name, node) in analysis.cookie_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Cookie,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, node, "express_cookie_param"),
            extraction_reason: "req_cookie_access".to_string(),
        }));
    }

    if analysis.body_present {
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
                            route.decl_node,
                            "express_body_field",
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
                "express_request_body",
            ),
            extraction_reason: "req_body_access".to_string(),
        }));
    }

    if analysis.has_response {
        let status = analysis.status.clone().unwrap_or_else(|| "200".to_string());
        let (media_type, schema) = if analysis.no_content {
            (None, SchemaRefFact::Unknown)
        } else {
            let media_type = analysis
                .content_type
                .clone()
                .unwrap_or_else(|| "application/json".to_string());
            (Some(media_type), analysis.response_schema.clone())
        };
        let headers = analysis
            .response_headers
            .iter()
            .map(|(name, node)| ResponseHeaderFact {
                name: name.clone(),
                value: None,
                source_span: SourceSpan::from_node(rel, *node, "express_response_header"),
            })
            .collect();
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status,
            description: String::new(),
            media_type,
            schema,
            headers,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(
                rel,
                analysis.response_node.unwrap_or(route.decl_node),
                "express_response",
            ),
            extraction_reason: "res_response_call".to_string(),
        }));
    }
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

struct HandlerAnalysis<'a> {
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    cookie_params: Vec<(String, Node<'a>)>,
    body_present: bool,
    body_fields: BTreeSet<String>,
    body_node: Option<Node<'a>>,
    status: Option<String>,
    content_type: Option<String>,
    response_headers: Vec<(String, Node<'a>)>,
    has_response: bool,
    no_content: bool,
    response_schema: SchemaRefFact,
    response_node: Option<Node<'a>>,
}

fn analyze_handler<'a>(
    handler_node: Node<'a>,
    source: &str,
    req_var: Option<&str>,
    res_var: Option<&str>,
) -> HandlerAnalysis<'a> {
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut cookie_params: Vec<(String, Node)> = Vec::new();
    let mut body_present = false;
    let mut body_fields: BTreeSet<String> = BTreeSet::new();
    let mut body_node: Option<Node> = None;
    let mut status: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut response_headers: Vec<(String, Node)> = Vec::new();
    let mut has_response = false;
    let mut no_content = false;
    let mut response_schema = SchemaRefFact::Unknown;
    let mut response_node: Option<Node> = None;

    for_each_node_from(handler_node, |node| {
        if node.kind() == "member_expression" || node.kind() == "subscript_expression" {
            if let Some(segs) = access_segments(node, source) {
                if let Some(req) = req_var {
                    if segs.first().map(String::as_str) == Some(req) {
                        if segs.len() >= 3 {
                            match segs[1].as_str() {
                                "query" => query_params.push((segs[2].clone(), node)),
                                "headers" => header_params.push((segs[2].clone(), node)),
                                "cookies" | "signedCookies" => {
                                    cookie_params.push((segs[2].clone(), node))
                                }
                                "body" => {
                                    body_present = true;
                                    body_fields.insert(segs[2].clone());
                                    if body_node.is_none() {
                                        body_node = Some(node);
                                    }
                                }
                                _ => {}
                            }
                        } else if segs.len() == 2 && segs[1] == "body" {
                            body_present = true;
                            if body_node.is_none() {
                                body_node = Some(node);
                            }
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

        if let Some(req) = req_var {
            if base.as_deref() == Some(req)
                && matches!(prop.as_deref(), Some("get") | Some("header"))
            {
                if let Some(name) = first_string_arg(node, source) {
                    header_params.push((name, node));
                }
            }
        }

        if let Some(res) = res_var {
            if base.as_deref() == Some(res) {
                match prop.as_deref() {
                    Some("status") => {
                        if let Some(n) = first_number_arg(node, source) {
                            status = Some(n);
                        }
                    }
                    Some("sendStatus") => {
                        if let Some(n) = first_number_arg(node, source) {
                            status = Some(n);
                            no_content = true;
                            has_response = true;
                            response_node = Some(node);
                        }
                    }
                    Some("type") => {
                        if let Some(ct) = first_string_arg(node, source) {
                            content_type = Some(ct);
                        }
                    }
                    Some("json") => {
                        has_response = true;
                        content_type = Some("application/json".to_string());
                        if let Some(v) = first_arg_value(node) {
                            response_schema = schema_from_js_value(v, source);
                            response_node = Some(node);
                        }
                    }
                    Some("send") => {
                        has_response = true;
                        if content_type.is_none() {
                            content_type = Some("text/plain".to_string());
                        }
                        if let Some(v) = first_arg_value(node) {
                            response_schema = schema_from_js_value(v, source);
                            response_node = Some(node);
                        }
                    }
                    Some("set") | Some("header") => {
                        if let Some(name) = first_string_arg(node, source) {
                            response_headers.push((name, node));
                        }
                    }
                    Some("location") => {
                        if first_string_arg(node, source).is_some() {
                            response_headers.push(("Location".to_string(), node));
                        }
                    }
                    Some("end") => {
                        has_response = true;
                        no_content = true;
                        if response_node.is_none() {
                            response_node = Some(node);
                        }
                    }
                    _ => {}
                }
            }
        }
    });

    HandlerAnalysis {
        query_params,
        header_params,
        cookie_params,
        body_present,
        body_fields,
        body_node,
        status,
        content_type,
        response_headers,
        has_response,
        no_content,
        response_schema,
        response_node,
    }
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
/// segments left-to-right (e.g. `["req", "query", "limit"]`).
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

/// Leftmost identifier of a call's target, e.g. `res` for `res.status(1).json()`.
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

fn real_arguments(args: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if child.is_named() {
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

fn normalize_express_path(path: &str) -> String {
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

fn path_tokens(path: &str) -> Vec<String> {
    let mut tokens = Vec::new();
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
            if !name.is_empty() {
                tokens.push(name);
            }
        }
    }
    tokens
}
