//! Next.js App Router adapter (`typescript/nextjs`).
//!
//! Next.js exposes endpoints as exported HTTP-method functions inside
//! `route.ts` / `route.tsx` files under an `app` (or `src/app`) directory
//! root. The URL is derived from the directory layout:
//!
//! - `[id]` dynamic segments become `{id}`
//! - `[...path]` catch-alls become `{path}`; `[[...path]]` optional
//!   catch-alls map the same way
//! - `(group)` route groups are dropped from the URL
//! - `@slot` parallel segments are skipped with a diagnostic
//!
//! Extraction covers the request/response signals real services use:
//! `request.nextUrl.searchParams.get(..)`, `request.headers.get(..)`,
//! `request.cookies.get(..)`, `await request.json()`, second-argument route
//! params in both sync (`params.id`) and async (`const { id } = await
//! params`) forms, `NextResponse.json/redirect/error`, `Response.json`,
//! `new Response(body, { status })`, numeric and `HTTPStatus.S500_*`-style
//! status constants, wrapper calls such as
//! `withContext({ request, requireAdmin: true, handler })` whose object
//! arguments carry auth-hinted flags, and root-level `middleware.ts`.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaRefFact, SecurityFact, SecuritySchemeFact,
        SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/nextjs";
const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
/// Substrings marking a middleware/guard/wrapper flag as authentication
/// related. Name heuristics are documented in the fixture README.
const AUTH_HINTS: &[&str] = &[
    "auth", "jwt", "bearer", "apikey", "api_key", "api-key", "token", "passport",
];

pub struct NextjsAdapter;

impl FrameworkAdapter for NextjsAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn framework(&self) -> &'static str {
        "nextjs"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context.parsed_files.iter().any(|file| {
            file.source_file.language == Language::TypeScript
                && (is_route_file(&file.source_file.relative_path)
                    || is_middleware_file(&file.source_file.relative_path))
        })
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut apps: BTreeMap<String, Vec<&ParsedFile>> = BTreeMap::new();
        for file in context.parsed_files.iter() {
            let relative = &file.source_file.relative_path;
            if file.source_file.language != Language::TypeScript {
                continue;
            }
            if is_route_file(relative) {
                if let Some(root) = app_root_dir(relative) {
                    apps.entry(root).or_default().push(file);
                }
            } else if is_middleware_file(relative)
                && let Some(root) = middleware_app_root(relative)
            {
                apps.entry(root).or_default().push(file);
            }
        }

        for (root, files) in apps {
            extract_app(&root, &files, facts, diagnostics);
        }
    }
}

// ---------------------------------------------------------------------------
// Filesystem conventions
// ---------------------------------------------------------------------------

fn is_route_file(relative: &str) -> bool {
    let lowered = relative.to_ascii_lowercase();
    (lowered.ends_with("/route.ts") || lowered.ends_with("/route.tsx"))
        && app_root_dir(relative).is_some()
}

fn is_middleware_file(relative: &str) -> bool {
    let lowered = relative.to_ascii_lowercase();
    lowered.ends_with("middleware.ts") && middleware_app_root(relative).is_some()
}

/// App root for a middleware file: `src/middleware.ts` belongs to
/// `src/app/`, root-level `middleware.ts` to `app/`. Files already inside an
/// app directory use the normal app-root rule.
fn middleware_app_root(relative: &str) -> Option<String> {
    if let Some(root) = app_root_dir(relative) {
        return Some(root);
    }
    let lowered = relative.to_ascii_lowercase();
    if !lowered.ends_with("middleware.ts") {
        return None;
    }
    let dir = match relative.rfind('/') {
        Some(index) => &relative[..index],
        None => "",
    };
    if dir.is_empty() || dir.ends_with("/src") || dir == "src" {
        Some(format!("{dir}/app/"))
    } else {
        None
    }
}

/// Directory prefix of the closest ancestor named `app`, with trailing slash.
fn app_root_dir(relative: &str) -> Option<String> {
    let mut best: Option<usize> = None;
    let mut search = 0usize;
    while let Some(offset) = relative[search..].find("app/") {
        let absolute = search + offset;
        let boundary_ok = absolute == 0 || relative.as_bytes()[absolute - 1] == b'/';
        if boundary_ok {
            best = Some(absolute + "app/".len());
        }
        search = absolute + 4;
    }
    best.map(|end| relative[..end].to_string())
}

enum SegmentError {
    Parallel(String),
}

/// URL segments for a route file relative to its app-root directory.
fn url_segments(app_root: &str, relative: &str) -> Result<Vec<String>, SegmentError> {
    let dir = match relative.rfind('/') {
        Some(index) => &relative[..index],
        None => return Ok(Vec::new()),
    };
    let inner = match dir.strip_prefix(app_root) {
        Some(inner) => inner,
        None => return Ok(Vec::new()),
    };
    let mut segments = Vec::new();
    for segment in inner.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment.starts_with('(') && segment.ends_with(')') {
            continue; // route group: dropped from the URL
        }
        if segment.starts_with('@') {
            return Err(SegmentError::Parallel(
                segment.trim_start_matches('@').to_string(),
            ));
        }
        segments.push(normalize_segment(segment));
    }
    Ok(segments)
}

fn normalize_segment(segment: &str) -> String {
    if let Some(name) = segment
        .strip_prefix("[[...")
        .and_then(|rest| rest.strip_suffix("]]"))
    {
        format!("{{{name}}}")
    } else if let Some(name) = segment
        .strip_prefix("[...")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        format!("{{{name}}}")
    } else if segment.starts_with('[') && segment.ends_with(']') {
        format!("{{{}}}", &segment[1..segment.len() - 1])
    } else {
        segment.to_string()
    }
}

// ---------------------------------------------------------------------------
// Export discovery
// ---------------------------------------------------------------------------

struct MethodExport<'a> {
    method: String,
    /// The export statement (or declaration when unwrapped); anchors spans.
    anchor: Node<'a>,
    /// The function/arrow whose body is analyzed.
    function: Node<'a>,
    request_var: Option<String>,
    params_container: Option<String>,
}

fn method_exports(file: &ParsedFile) -> Vec<MethodExport<'_>> {
    let source = &file.source;
    let mut exports = Vec::new();

    fn function_of<'a>(node: Node<'a>) -> Option<Node<'a>> {
        match node.kind() {
            "function_declaration" | "function_signature" => Some(node),
            "arrow_function" | "function_expression" => Some(node),
            _ => None,
        }
    }

    let mut cursor = file.tree.root_node().walk();
    for child in file.tree.root_node().children(&mut cursor) {
        // Shapes: `export async function GET(...) {}` and
        // `export const GET = async (...) => {...}`.
        let (method_name_node, function): (Option<Node>, Option<Node>) = match child.kind() {
            "function_declaration" => (child.child_by_field_name("name"), Some(child)),
            "export_statement" => {
                let mut inner = child.walk();
                let mut found = (None, None);
                for grandchild in child.children(&mut inner) {
                    match grandchild.kind() {
                        "function_declaration" => {
                            found = (grandchild.child_by_field_name("name"), Some(grandchild));
                            break;
                        }
                        "lexical_declaration" => {
                            let mut declarators = grandchild.walk();
                            for declarator in grandchild.children(&mut declarators) {
                                if declarator.kind() != "variable_declarator" {
                                    continue;
                                }
                                if let Some(value) = declarator.child_by_field_name("value")
                                    && function_of(value).is_some()
                                {
                                    found = (declarator.child_by_field_name("name"), Some(value));
                                }
                                break;
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                found
            }
            _ => (None, None),
        };

        let Some(method_name_node) = method_name_node else {
            continue;
        };
        let method = node_text(source, method_name_node).to_string();
        if !METHODS.contains(&method.as_str()) {
            continue;
        }
        let Some(function) = function.and_then(function_of) else {
            continue;
        };

        let mut request_var = None;
        let mut params_container = None;
        if let Some(parameters) = function.child_by_field_name("parameters") {
            let mut walk = parameters.walk();
            let positional: Vec<Node<'_>> = parameters
                .children(&mut walk)
                .filter(|parameter| parameter.is_named())
                .collect();
            if let Some(first) = positional.first() {
                request_var = parameter_text(*first, source);
            }
            if let Some(second) = positional.get(1) {
                // `(request, { params }: Props)` inline destructuring binds a
                // `params` identifier; `(request, props)` names a container.
                let mut walk = second.walk();
                let mut destructured = false;
                for part in second.children(&mut walk) {
                    if part.kind() == "object_pattern" {
                        let mut pattern_walk = part.walk();
                        for piece in part.children(&mut pattern_walk) {
                            if piece.kind() == "shorthand_property_identifier_pattern"
                                && node_text(source, piece) == "params"
                            {
                                destructured = true;
                            }
                        }
                    }
                }
                if destructured {
                    params_container = Some("params".to_string());
                } else {
                    params_container = parameter_text(*second, source);
                }
            }
        }

        exports.push(MethodExport {
            method,
            anchor: child,
            function,
            request_var,
            params_container,
        });
    }
    exports
}

fn parameter_text(parameter: Node<'_>, source: &str) -> Option<String> {
    if parameter.kind() == "identifier" {
        return Some(node_text(source, parameter).to_string());
    }
    parameter
        .child_by_field_name("pattern")
        .map(|pattern| node_text(source, pattern).to_string())
        .or_else(|| Some(node_text(source, parameter).to_string()))
}

// ---------------------------------------------------------------------------
// App extraction
// ---------------------------------------------------------------------------

struct PlannedRoute<'a> {
    source: &'a str,
    relative: String,
    path: String,
    method: String,
    handler: String,
    anchor: Node<'a>,
    function: Node<'a>,
    doc: Option<String>,
    request_var: Option<String>,
    params_container: Option<String>,
}

fn extract_app(
    root: &str,
    files: &[&ParsedFile],
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let middleware: Vec<MiddlewareEvidence> = files
        .iter()
        .filter(|file| is_middleware_file(&file.source_file.relative_path))
        .filter_map(|file| middleware_evidence(file))
        .collect();

    let mut planned: Vec<PlannedRoute<'_>> = Vec::new();
    for file in files {
        let relative = &file.source_file.relative_path;
        let segments = match url_segments(root, relative) {
            Ok(segments) => segments,
            Err(SegmentError::Parallel(slot)) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_NEXTJS_PARALLEL_SEGMENT",
                    format!(
                        "`@{slot}` parallel segment cannot be addressed as an API route; skipped"
                    ),
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        relative.clone(),
                        file.tree.root_node(),
                        "nextjs_parallel_segment",
                    )),
                ));
                continue;
            }
        };
        let mut path = String::new();
        for segment in &segments {
            path.push('/');
            path.push_str(segment);
        }
        if path.is_empty() {
            path.push('/');
        }

        let source = &file.source;
        for export in method_exports(file) {
            planned.push(PlannedRoute {
                source,
                relative: relative.clone(),
                path: path.clone(),
                method: export.method.clone(),
                handler: handler_name(export.function, source),
                anchor: export.anchor,
                function: export.function,
                doc: attached_doc_comment(file, export.anchor),
                request_var: export.request_var.clone(),
                params_container: export.params_container.clone(),
            });
        }
    }

    let mut allocator = FactIdAllocator::new(facts.len());
    for route in &planned {
        let route_id = emit_route(route, &middleware, &mut allocator, facts);
        analyze_handler(route, &route_id, &route.relative, &mut allocator, facts);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_route(
    route: &PlannedRoute<'_>,
    middleware: &[MiddlewareEvidence],
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> String {
    let route_id = allocator.next_id("route");
    let span = SourceSpan::from_node(route.relative.clone(), route.anchor, "nextjs_route_export");
    facts.push(ExtractionFact::Route(RouteFact {
        schema_version: 1,
        id: route_id.clone(),
        adapter_id: ADAPTER_ID.to_string(),
        method: route.method.clone(),
        path: route.path.clone(),
        handler: route.handler.clone(),
        confidence: Confidence::Exact,
        source_span: span,
        extraction_reason: "nextjs_route_export".to_string(),
    }));

    if let Some(doc) = &route.doc {
        facts.push(ExtractionFact::Description(DescriptionFact {
            schema_version: 1,
            id: allocator.next_id("description"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.clone(),
            text: doc.clone(),
            source_span: SourceSpan::from_node(
                route.relative.clone(),
                route.anchor,
                "nextjs_doc_comment",
            ),
            extraction_reason: "nextjs_doc_comment".to_string(),
        }));
    }

    for evidence in middleware {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.clone(),
            router: String::new(),
            middleware: evidence.name.clone(),
            order: 0,
            confidence: Confidence::Exact,
            source_span: evidence.span.clone(),
            extraction_reason: "nextjs_root_middleware".to_string(),
        }));
        if evidence.auth_hinted {
            facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: allocator.next_id("security"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                scheme_name: evidence.name.clone(),
                scheme: SecuritySchemeFact::Http {
                    scheme: "bearer".to_string(),
                    bearer_format: None,
                },
                metadata: None,
                confidence: Confidence::Inferred,
                source_span: evidence.span.clone(),
                extraction_reason: "nextjs_middleware_auth_hint".to_string(),
            }));
        }
    }
    route_id
}

// ---------------------------------------------------------------------------
// Handler signal analysis
// ---------------------------------------------------------------------------

fn analyze_handler(
    route: &PlannedRoute<'_>,
    route_id: &str,
    relative: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source_text = route.source;
    let body = route
        .function
        .child_by_field_name("body")
        .unwrap_or(route.function);

    let mut query_params: BTreeSet<String> = BTreeSet::new();
    let mut header_params: BTreeSet<String> = BTreeSet::new();
    let mut cookie_params: BTreeSet<String> = BTreeSet::new();
    let mut dynamic_params: BTreeSet<String> = BTreeSet::new();
    let mut has_json_body = false;
    let mut statuses: BTreeSet<String> = BTreeSet::new();
    let mut redirects = false;
    let mut auth_flags: Vec<(String, Node<'_>)> = Vec::new();

    collect_wrapper_flags(body, source_text, &mut auth_flags);

    for_each_descendant(body, |node| {
        // Route params: `props.params.id`, `params.id`, `context.params`.
        if node.kind() == "member_expression" {
            if let Some(container) = &route.params_container {
                let segments = access_segments(*node, source_text);
                if segments.len() == 3 && segments[0] == *container && segments[1] == "params" {
                    dynamic_params.insert(segments[2].clone());
                }
            }
            return;
        }
        // `const { id } = await props.params;` — names come from the
        // declarator's object pattern, values from the awaited chain.
        if node.kind() == "await_expression" {
            if let Some(container) = &route.params_container {
                let Some(inner) = node.named_child(0) else {
                    return;
                };
                let chained = access_segments(inner, source_text);
                if chained == vec![container.as_str(), "params"]
                    && let Some(parent) = node.parent()
                    && parent.kind() == "variable_declarator"
                    && let Some(name) = parent.child_by_field_name("name")
                {
                    collect_destructured_names(name, source_text, &mut dynamic_params);
                }
            }
            return;
        }
        if node.kind() != "call_expression" && node.kind() != "new_expression" {
            return;
        }

        let request = route.request_var.as_deref();
        let segment_strings = callee_segments(*node, source_text);
        let segment_refs: Vec<&str> = segment_strings.iter().map(String::as_str).collect();
        match segment_refs.as_slice() {
            [r, "nextUrl", "searchParams", "get"] if Some(*r) == request => {
                if let Some(name) = first_string_argument(*node, source_text) {
                    query_params.insert(name);
                }
            }
            [r, "url", "searchParams", "get"] if Some(*r) == request => {
                if let Some(name) = first_string_argument(*node, source_text) {
                    query_params.insert(name);
                }
            }
            [r, "headers", "get"] if Some(*r) == request => {
                if let Some(name) = first_string_argument(*node, source_text) {
                    header_params.insert(name);
                }
            }
            [r, "cookies", "get"] if Some(*r) == request => {
                if let Some(name) = first_string_argument(*node, source_text) {
                    cookie_params.insert(name);
                }
            }
            [r, "json"] if Some(*r) == request => {
                has_json_body = true;
            }
            ["NextResponse", "redirect"] => redirects = true,
            ["NextResponse", "error"] => {
                statuses.insert("500".to_string());
            }
            ["NextResponse", "json"] | ["Response", "json"] => {
                let status =
                    init_status_argument(*node, source_text).unwrap_or_else(|| "200".to_string());
                statuses.insert(status);
            }
            _ => {}
        }

        // `new Response(body, { status })`
        if node.kind() == "new_expression" && segment_refs.last().copied() == Some("Response") {
            statuses.extend(init_status_argument(*node, source_text));
        }

        // Error-helper convention: toXErrorResponse({ status: ... }).
        if segment_refs
            .last()
            .copied()
            .is_some_and(|tail| tail.contains("Error"))
            && let Some(status) = error_helper_status_call(*node, source_text)
        {
            statuses.insert(status);
        }
    });

    let handler_span =
        |reason: &str| SourceSpan::from_node(relative.to_string(), route.function, reason);

    for name in &dynamic_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: ParameterLocation::Path,
            required: true,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_params_access"),
            extraction_reason: "nextjs_params_access".to_string(),
        }));
    }
    for name in &query_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: ParameterLocation::Query,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_search_params"),
            extraction_reason: "nextjs_search_params".to_string(),
        }));
    }
    for name in &header_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: ParameterLocation::Header,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_headers_access"),
            extraction_reason: "nextjs_headers_access".to_string(),
        }));
    }
    for name in &cookie_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: name.clone(),
            location: ParameterLocation::Cookie,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_cookies_access"),
            extraction_reason: "nextjs_cookies_access".to_string(),
        }));
    }

    if has_json_body {
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: "application/json".to_string(),
            schema: SchemaRefFact::Unknown,
            required: true,
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_request_json"),
            extraction_reason: "nextjs_request_json".to_string(),
        }));
    }

    if statuses.is_empty() && !redirects {
        statuses.insert("200".to_string());
    }
    for status in &statuses {
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: status.clone(),
            description: String::new(),
            media_type: Some("application/json".to_string()),
            schema: SchemaRefFact::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_response_call"),
            extraction_reason: "nextjs_response_call".to_string(),
        }));
    }
    if redirects {
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: "302".to_string(),
            description: String::new(),
            media_type: None,
            schema: SchemaRefFact::Unknown,
            headers: vec![ResponseHeaderFact {
                name: "Location".to_string(),
                value: None,
                source_span: SourceSpan::from_node(
                    relative.to_string(),
                    route.anchor,
                    "nextjs_redirect",
                ),
            }],
            confidence: Confidence::Inferred,
            source_span: handler_span("nextjs_redirect_call"),
            extraction_reason: "nextjs_redirect_call".to_string(),
        }));
    }

    for (flag, node) in auth_flags {
        facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
            schema_version: 1,
            id: allocator.next_id("route-constraint"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            constraint: RouteConstraintKind::CustomMatcher {
                name: format!("nextjs_auth:{flag}"),
            },
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                relative.to_string(),
                node,
                "nextjs_wrapper_auth_flag",
            ),
            extraction_reason: "nextjs_wrapper_auth_flag".to_string(),
        }));
        if has_auth_hint(&flag) {
            facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: allocator.next_id("security"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                scheme_name: flag.clone(),
                scheme: SecuritySchemeFact::Http {
                    scheme: "bearer".to_string(),
                    bearer_format: None,
                },
                metadata: None,
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(
                    relative.to_string(),
                    node,
                    "nextjs_wrapper_auth_hint",
                ),
                extraction_reason: "nextjs_wrapper_auth_hint".to_string(),
            }));
        }
    }
}

// ---------------------------------------------------------------------------
// Signal helpers
// ---------------------------------------------------------------------------

fn handler_name(function: Node<'_>, source: &str) -> String {
    if let Some(name) = function.child_by_field_name("name") {
        return node_text(source, name).to_string();
    }
    // Const-arrow exports: the declarator name is not on the function node;
    // fall back to the enclosing export's identifier via a shallow search.
    let mut cursor = function.walk();
    for child in function.children(&mut cursor) {
        if child.kind() == "identifier" {
            return node_text(source, child).to_string();
        }
    }
    "handler".to_string()
}

fn string_schema() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: crate::facts::SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    }
}

fn for_each_descendant<'a>(node: Node<'a>, mut visit: impl FnMut(&Node<'a>)) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        visit(&current);
        let count = current.child_count() as u32;
        for index in (0..count).rev() {
            if let Some(child) = current.child(index) {
                stack.push(child);
            }
        }
    }
}

/// Status from `NextResponse.json(x, { status: ... })`-style init objects.
fn init_status_argument(call: Node<'_>, source: &str) -> Option<String> {
    let arguments = call.child_by_field_name("arguments")?;
    let mut walk = arguments.walk();
    let positional: Vec<Node<'_>> = arguments
        .children(&mut walk)
        .filter(|child| child.is_named())
        .collect();
    let init = positional.get(1)?;
    let mut status: Option<String> = None;
    for_each_descendant(*init, |node| {
        if status.is_some() || node.kind() != "pair" {
            return;
        }
        let key = node
            .child_by_field_name("key")
            .map(|key| node_text(source, key));
        if key == Some("status")
            && let Some(value) = node.child_by_field_name("value")
        {
            status = Some(status_from_value(value, source));
        }
    });
    status.filter(|status| !status.is_empty())
}

fn status_from_value(value: Node<'_>, source: &str) -> String {
    let text = node_text(source, value);
    if matches!(value.kind(), "identifier" | "member_expression")
        && let Some(digits) = extract_status_digits(text)
    {
        return digits;
    }
    if value.kind() == "number" {
        return text.to_string();
    }
    String::new()
}

/// Member chain of an expression as identifier segments, e.g.
/// `request.nextUrl.searchParams` -> ["request", "nextUrl", "searchParams"].
fn access_segments(node: Node<'_>, source: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = node;
    loop {
        match current.kind() {
            "member_expression" => {
                let property = current.child_by_field_name("property");
                match property {
                    Some(property) if property.kind() == "property_identifier" => {
                        segments.push(node_text(source, property).to_string());
                    }
                    _ => return Vec::new(),
                }
                match current.child_by_field_name("object") {
                    Some(object) => current = object,
                    None => return Vec::new(),
                }
            }
            "identifier" => {
                segments.push(node_text(source, current).to_string());
                segments.reverse();
                return segments;
            }
            _ => return Vec::new(),
        }
    }
}

/// Callee chain of a call expression / constructor of a new expression.
fn callee_segments(node: Node<'_>, source: &str) -> Vec<String> {
    let callee = match node.kind() {
        "call_expression" => node.child_by_field_name("function"),
        "new_expression" => node.child_by_field_name("constructor"),
        _ => None,
    };
    let Some(callee) = callee else {
        return Vec::new();
    };
    match callee.kind() {
        "member_expression" | "identifier" => access_segments(callee, source),
        _ => Vec::new(),
    }
}

fn first_string_argument(call: Node<'_>, source: &str) -> Option<String> {
    let arguments = call.child_by_field_name("arguments")?;
    let mut walk = arguments.walk();
    let first = arguments
        .children(&mut walk)
        .find(|child| child.is_named())?;
    if first.kind() != "string" {
        return None;
    }
    let mut text = String::new();
    let mut inner = first.walk();
    for fragment in first.children(&mut inner) {
        if fragment.kind() == "string_fragment" {
            text.push_str(node_text(source, fragment));
        }
    }
    (!text.is_empty()).then_some(text)
}

/// Status from an object argument carrying `status: <number|Status const>`.
fn error_helper_status_call(node: Node<'_>, source: &str) -> Option<String> {
    let arguments = node.child_by_field_name("arguments")?;
    let mut status: Option<String> = None;
    for_each_descendant(arguments, |pair| {
        if status.is_some() || pair.kind() != "pair" {
            return;
        }
        let key = pair
            .child_by_field_name("key")
            .map(|key| node_text(source, key));
        if key != Some("status") {
            return;
        }
        if let Some(value) = pair.child_by_field_name("value") {
            let text = node_text(source, value);
            if value.kind() == "number" {
                status = Some(text.to_string());
            } else if let Some(digits) = extract_status_digits(text) {
                status = Some(digits);
            }
        }
    });
    status
}

fn extract_status_digits(text: &str) -> Option<String> {
    let digits: String = text
        .chars()
        .skip_while(|character| !character.is_ascii_digit())
        .take_while(|character| character.is_ascii_digit())
        .collect();
    (digits.len() == 3).then_some(digits)
}

/// Collects truthy flag keys from object literals that also carry a
/// `handler:` function property (the `withContext({...})` wrapper shape).
fn collect_wrapper_flags<'a>(root: Node<'a>, source: &str, flags: &mut Vec<(String, Node<'a>)>) {
    for_each_descendant(root, |node| {
        if node.kind() != "object" {
            return;
        }
        let mut has_handler = false;
        let mut candidates: Vec<(String, Node<'a>)> = Vec::new();
        let mut walk = node.walk();
        for child in node.children(&mut walk) {
            if child.kind() != "pair" {
                continue;
            }
            let key = child
                .child_by_field_name("key")
                .map(|key| node_text(source, key));
            let value = child.child_by_field_name("value");
            if let (Some(key), Some(value)) = (key, value) {
                if key == "handler"
                    && matches!(value.kind(), "arrow_function" | "function_expression")
                {
                    has_handler = true;
                } else if is_identifier_like(key)
                    && matches!(value.kind(), "true" | "false" | "string" | "number")
                {
                    candidates.push((key.to_string(), value));
                }
            }
        }
        if has_handler {
            for (name, node) in candidates {
                if has_auth_hint(&name) {
                    flags.push((name, node));
                }
            }
        }
    });
}

fn has_auth_hint(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    AUTH_HINTS.iter().any(|hint| lowered.contains(hint))
}

fn is_identifier_like(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '$'
        })
}

fn collect_destructured_names(node: Node<'_>, source: &str, names: &mut BTreeSet<String>) {
    if node.kind() != "object_pattern" {
        return;
    }
    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        match child.kind() {
            "shorthand_property_identifier_pattern" => {
                names.insert(node_text(source, child).to_string());
            }
            "pair" => {
                if let Some(value) = child.child_by_field_name("value")
                    && value.kind() == "identifier"
                {
                    names.insert(node_text(source, value).to_string());
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Middleware + docs
// ---------------------------------------------------------------------------

struct MiddlewareEvidence {
    name: String,
    span: SourceSpan,
    auth_hinted: bool,
}

fn middleware_evidence(file: &ParsedFile) -> Option<MiddlewareEvidence> {
    let source = &file.source;
    let mut cursor = file.tree.root_node().walk();
    for child in file.tree.root_node().children(&mut cursor) {
        let candidate = match child.kind() {
            "function_declaration" => Some(child),
            "export_statement" => {
                let mut inner = child.walk();
                child
                    .children(&mut inner)
                    .find(|grandchild| matches!(grandchild.kind(), "function_declaration"))
            }
            _ => None,
        };
        if let Some(function) = candidate {
            let name = function
                .child_by_field_name("name")
                .map(|name| node_text(source, name).to_string())
                .unwrap_or_else(|| "middleware".to_string());
            let span = SourceSpan::from_node(
                file.source_file.relative_path.clone(),
                function,
                "nextjs_middleware",
            );
            return Some(MiddlewareEvidence {
                auth_hinted: has_auth_hint(&name),
                name,
                span,
            });
        }
    }
    None
}

/// JSDoc / comment run attached directly above an export declaration.
fn attached_doc_comment(file: &ParsedFile, anchor: Node<'_>) -> Option<String> {
    let source = &file.source;
    let mut collected: Vec<String> = Vec::new();
    let mut cursor = anchor.prev_sibling()?;
    loop {
        if cursor.kind() != "comment" {
            break;
        }
        for line in node_text(source, cursor).lines().rev() {
            collected.push(line.to_string());
        }
        match cursor.prev_sibling() {
            Some(previous) => cursor = previous,
            None => break,
        }
    }
    collected.reverse();
    let joined = doc_comment_text(&collected);
    (!joined.is_empty()).then_some(joined)
}

fn doc_comment_text(lines: &[String]) -> String {
    let mut kept: Vec<String> = Vec::new();
    for line in lines {
        let mut trimmed = line.trim();
        while let Some(stripped) = trimmed.strip_prefix('/') {
            trimmed = stripped;
        }
        while let Some(stripped) = trimmed.strip_prefix('*') {
            trimmed = stripped;
        }
        let trimmed = trimmed.trim();
        if trimmed.is_empty() || trimmed == "/" {
            continue;
        }
        kept.push(trimmed.to_string());
    }
    kept.join(" ")
}
