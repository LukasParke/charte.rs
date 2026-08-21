use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::FactIdAllocator,
    adapters::go::index::{
        FunctionDecl, GoIndex, GoPackage, StructField, SymbolResolution, TypeDecl, TypeKind,
    },
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, HandlerFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaDiscriminatorFact, SchemaFact, SchemaFactShape,
        SchemaPropertyFact, SchemaRefFact, SecurityFact, SecurityMetadataFact, SecuritySchemeFact,
        SourceSpan, TokenSourceFact, node_text,
    },
    parser::go::ParsedGoFile,
};

const ADAPTER_ID: &str = "go/chi";

/// HTTP method convenience registrations on `chi.Router`.
const ROUTE_METHODS: [&str; 9] = [
    "Get", "Head", "Post", "Put", "Patch", "Delete", "Connect", "Options", "Trace",
];

#[derive(Default)]
pub struct ChiAdapter;

impl ChiAdapter {
    pub fn extract(
        &self,
        parsed: &ParsedGoFile,
        go_index: &GoIndex,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut context = ExtractionContext::new(parsed, facts.len());
        visit_program(parsed.tree.root_node(), parsed, &mut context);
        collect_handler_docs(parsed, &mut context);
        emit_routes(&mut context);
        extract_handler_facts(&mut context, go_index);
        facts.extend(context.facts);
        diagnostics.extend(context.diagnostics);
    }
}

/// A router scope during traversal: which top-level router variable owns the
/// routes, the literal prefix accumulated through nested `Route` calls, and
/// the middleware stack inherited from the parent scope at creation time.
#[derive(Clone)]
struct Scope {
    owner: String,
    prefix: String,
    middlewares: Vec<(String, SourceSpan)>,
}

struct RouteRecord {
    owner: String,
    router: String,
    methods: Vec<String>,
    path: String,
    handler: String,
    inline_source: Option<String>,
    middlewares: Vec<(String, SourceSpan)>,
    span: SourceSpan,
    start_byte: usize,
    reason: &'static str,
}

struct MountEdge {
    child_expr: String,
    child: Option<String>,
    base_prefix: String,
    inherited: Vec<(String, SourceSpan)>,
    span: SourceSpan,
    start_byte: usize,
}

struct Emission {
    router: String,
    methods: Vec<String>,
    path: String,
    handler: String,
    inline_source: Option<String>,
    middlewares: Vec<(String, SourceSpan)>,
    span: SourceSpan,
    start_byte: usize,
    reason: &'static str,
}

struct ExtractionContext<'a> {
    parsed: &'a ParsedGoFile,
    ids: FactIdAllocator,
    string_values: BTreeMap<String, String>,
    synthetic_handlers: BTreeMap<String, FunctionDecl>,
    handler_docs: BTreeMap<String, (String, SourceSpan)>,
    route_records: Vec<RouteRecord>,
    mount_edges: Vec<MountEdge>,
    facts: Vec<ExtractionFact>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> ExtractionContext<'a> {
    fn new(parsed: &'a ParsedGoFile, existing_fact_count: usize) -> Self {
        Self {
            parsed,
            ids: FactIdAllocator::new(existing_fact_count),
            string_values: parse_string_constants(&parsed.source),
            handler_docs: BTreeMap::new(),
            synthetic_handlers: BTreeMap::new(),
            route_records: Vec::new(),
            mount_edges: Vec::new(),
            facts: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn span(&self, node: Node<'_>, reason: &str) -> SourceSpan {
        SourceSpan::from_node(
            self.parsed.source_file.relative_path.clone(),
            node,
            reason.to_string(),
        )
    }

    fn warn(&mut self, code: &str, message: &str, node: Node<'_>, reason: &str) {
        self.diagnostics.push(Diagnostic::warning(
            code,
            message,
            Some(ADAPTER_ID.to_string()),
            Some(self.span(node, reason)),
        ));
    }
}

fn visit_program(node: Node<'_>, parsed: &ParsedGoFile, context: &mut ExtractionContext<'_>) {
    let mut scopes = BTreeMap::new();
    let mut active: Option<(String, Scope)> = None;
    visit_node(node, parsed, context, &mut scopes, &mut active);
}

fn visit_node(
    node: Node<'_>,
    parsed: &ParsedGoFile,
    context: &mut ExtractionContext<'_>,
    scopes: &mut BTreeMap<String, Scope>,
    active: &mut Option<(String, Scope)>,
) {
    match node.kind() {
        "function_declaration" | "method_declaration" => {
            if let Some(body) = node.child_by_field_name("body") {
                let mut fresh_scopes = BTreeMap::new();
                let mut fresh_active = None;
                visit_node(body, parsed, context, &mut fresh_scopes, &mut fresh_active);
            }
            return;
        }
        // Function literals are either Route/Group closures (visited explicitly
        // with a sub-scope) or inline handlers (analyzed from their source).
        "func_literal" => return,
        "short_var_declaration" | "assignment_statement" => {
            handle_assignment(node, parsed, context, scopes);
        }
        "expression_statement"
            if handle_router_statement(node, parsed, context, scopes, active) =>
        {
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit_node(child, parsed, context, scopes, active);
    }
}

fn handle_assignment(
    node: Node<'_>,
    parsed: &ParsedGoFile,
    context: &mut ExtractionContext<'_>,
    scopes: &mut BTreeMap<String, Scope>,
) {
    let text = node_text(&parsed.source, node);
    let Some((left, right)) = split_assignment(text) else {
        return;
    };

    let Some(variable) = first_identifier(left) else {
        return;
    };

    if let Some(value) = resolve_string_expression(right, context) {
        context.string_values.insert(variable.to_string(), value);
        return;
    }

    let Some(chain) = parse_call_chain(right) else {
        return;
    };

    if chain.has_call("NewRouter") {
        scopes.insert(
            variable.to_string(),
            Scope {
                owner: variable.to_string(),
                prefix: String::new(),
                middlewares: Vec::new(),
            },
        );
    }
}

fn handle_router_statement(
    node: Node<'_>,
    parsed: &ParsedGoFile,
    context: &mut ExtractionContext<'_>,
    scopes: &mut BTreeMap<String, Scope>,
    active: &mut Option<(String, Scope)>,
) -> bool {
    let text = node_text(&parsed.source, node);
    let Some(chain) = parse_call_chain(text) else {
        return false;
    };
    let receiver = chain.receiver.clone();

    let mut from_active = false;
    let scope = match active {
        Some((name, scope)) if *name == receiver => {
            from_active = true;
            Some(scope.clone())
        }
        _ => scopes.get(&receiver).cloned(),
    };
    let Some(mut scope) = scope else {
        return false;
    };

    if let Some(use_call) = chain.call("Use") {
        let span = context.span(node, "chi_middleware_registration");
        for arg in &use_call.args {
            if let Some(middleware) = middleware_arg(arg) {
                scope.middlewares.push((middleware, span.clone()));
            }
        }
        commit_scope(scopes, active, from_active, receiver, scope);
        return true;
    }

    if let Some(group_call) = chain.call("Route").or_else(|| chain.call("Group")) {
        let prefix = if chain.has_call("Route") {
            match group_call
                .args
                .first()
                .and_then(|arg| resolve_string_expression(arg, context))
            {
                Some(prefix) => prefix,
                None => {
                    context.warn(
                        "CHARTE_RS_CHI_DYNAMIC_PATH",
                        "route group prefix expression could not be resolved to a stable literal path",
                        node,
                        "chi_dynamic_path",
                    );
                    return true;
                }
            }
        } else {
            String::new()
        };

        let Some((param, body)) = func_literal_closure(node, parsed) else {
            return true;
        };
        let sub = Scope {
            owner: scope.owner.clone(),
            prefix: join_paths(&scope.prefix, &prefix),
            middlewares: scope.middlewares.clone(),
        };
        visit_node(body, parsed, context, scopes, &mut Some((param, sub)));
        return true;
    }

    if let Some(mount_call) = chain.call("Mount") {
        let prefix = mount_call
            .args
            .first()
            .and_then(|arg| resolve_string_expression(arg, context));
        let child_expr = mount_call.args.get(1).map(|arg| arg.trim().to_string());
        match (prefix, child_expr) {
            (Some(prefix), Some(child_expr)) => {
                let child = identifier_arg(&child_expr)
                    .filter(|name| scopes.contains_key(*name))
                    .map(str::to_string);
                context.mount_edges.push(MountEdge {
                    base_prefix: join_paths(&scope.prefix, &prefix),
                    child,
                    child_expr,
                    inherited: scope.middlewares.clone(),
                    span: context.span(node, "chi_mount"),
                    start_byte: node.start_byte(),
                });
            }
            _ => context.warn(
                "CHARTE_RS_CHI_DYNAMIC_PATH",
                "mount prefix expression could not be resolved to a stable literal path",
                node,
                "chi_dynamic_path",
            ),
        }
        return true;
    }

    match chi_route_record(&chain, context, node, &scope) {
        RouteMatch::NotARoute => {}
        RouteMatch::Invalid => return true,
        RouteMatch::Matched(record) => {
            context.route_records.push(record);
            return true;
        }
    }

    false
}

fn commit_scope(
    scopes: &mut BTreeMap<String, Scope>,
    active: &mut Option<(String, Scope)>,
    from_active: bool,
    receiver: String,
    scope: Scope,
) {
    if from_active {
        *active = Some((receiver, scope));
    } else {
        scopes.insert(receiver, scope);
    }
}

#[allow(clippy::large_enum_variant)]
enum RouteMatch {
    NotARoute,
    Invalid,
    Matched(RouteRecord),
}

fn chi_route_record(
    chain: &CallChain,
    context: &mut ExtractionContext<'_>,
    node: Node<'_>,
    scope: &Scope,
) -> RouteMatch {
    let Some(last) = chain.calls.last() else {
        return RouteMatch::NotARoute;
    };
    let (methods, path_index, handler_index, reason): (Vec<String>, usize, usize, &'static str) =
        if ROUTE_METHODS.contains(&last.name.as_str()) {
            (
                vec![last.name.to_ascii_uppercase()],
                0,
                1,
                "chi_route_declaration",
            )
        } else if last.name == "Method" || last.name == "MethodFunc" {
            let Some(method) = last.args.first().and_then(|arg| string_literal_arg(arg)) else {
                context.warn(
                    "CHARTE_RS_CHI_DYNAMIC_PATH",
                    "route method expression could not be resolved to a literal HTTP method",
                    node,
                    "chi_dynamic_path",
                );
                return RouteMatch::Invalid;
            };
            (
                vec![method.to_ascii_uppercase()],
                1,
                2,
                "chi_method_route_declaration",
            )
        } else {
            return RouteMatch::NotARoute;
        };

    let Some(path_arg) = last.args.get(path_index) else {
        return RouteMatch::Invalid;
    };
    let Some(raw_path) = resolve_string_expression(path_arg, context) else {
        context.warn(
            "CHARTE_RS_CHI_DYNAMIC_PATH",
            "route path expression could not be resolved to a stable literal path",
            node,
            "chi_dynamic_path",
        );
        return RouteMatch::Invalid;
    };

    let Some(raw_handler) = last.args.get(handler_index) else {
        return RouteMatch::Invalid;
    };
    let Some(handler) = handler_arg(raw_handler) else {
        context.warn(
            "CHARTE_RS_CHI_UNRESOLVED_HANDLER",
            "route handler argument could not be statically named",
            node,
            "chi_unresolved_handler",
        );
        return RouteMatch::Invalid;
    };
    let inline_source = function_literal_source(raw_handler);

    let mut middlewares = scope.middlewares.clone();
    let with_span = context.span(node, "chi_with_middleware");
    for call in &chain.calls[..chain.calls.len() - 1] {
        if call.name == "With" {
            for arg in &call.args {
                if let Some(middleware) = middleware_arg(arg) {
                    middlewares.push((middleware, with_span.clone()));
                }
            }
        }
    }

    RouteMatch::Matched(RouteRecord {
        owner: scope.owner.clone(),
        router: chain.receiver.clone(),
        methods,
        path: join_paths(&scope.prefix, &raw_path),
        handler,
        inline_source,
        middlewares,
        span: context.span(node, reason),
        start_byte: node.start_byte(),
        reason,
    })
}

fn func_literal_closure<'a>(
    statement: Node<'a>,
    parsed: &ParsedGoFile,
) -> Option<(String, Node<'a>)> {
    let literal = find_descendant(statement, "func_literal")?;
    let parameters = literal.child_by_field_name("parameters")?;
    let mut cursor = parameters.walk();
    let first = parameters
        .children(&mut cursor)
        .find(|child| child.kind() == "parameter_declaration")?;
    let name_node = first.child_by_field_name("name")?;
    let name = node_text(&parsed.source, name_node).trim().to_string();
    let body = literal.child_by_field_name("body")?;
    Some((name, body))
}

fn find_descendant<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == kind {
            return Some(child);
        }
        if let Some(found) = find_descendant(child, kind) {
            return Some(found);
        }
    }
    None
}

fn handler_arg(arg: &str) -> Option<String> {
    if let Some(identifier) = identifier_arg(arg) {
        return Some(identifier.to_string());
    }
    if let Some(identifier) = qualified_identifier_arg(arg) {
        return Some(identifier.to_string());
    }
    if let Some(inner) = http_handler_func_inner(arg) {
        if inner.trim_start().starts_with("func(") {
            return Some(format!("inline_{}", stable_suffix(&inner)));
        }
        return handler_arg(&inner);
    }
    if arg.trim_start().starts_with("func(") {
        return Some(format!("inline_{}", stable_suffix(arg)));
    }
    None
}

fn function_literal_source(arg: &str) -> Option<String> {
    let trimmed = arg.trim();
    if trimmed.starts_with("func(") {
        return Some(trimmed.to_string());
    }
    http_handler_func_inner(trimmed)
        .as_deref()
        .map(str::trim)
        .filter(|inner| inner.starts_with("func("))
        .map(str::to_string)
}

fn http_handler_func_inner(input: &str) -> Option<String> {
    call_args_after(input, "http.HandlerFunc(")
        .into_iter()
        .next()
        .map(|inner| inner.trim().to_string())
}

fn emit_routes(context: &mut ExtractionContext<'_>) {
    let mut by_owner: BTreeMap<String, Vec<RouteRecord>> = BTreeMap::new();
    for record in std::mem::take(&mut context.route_records) {
        by_owner
            .entry(record.owner.clone())
            .or_default()
            .push(record);
    }

    let mounted: BTreeSet<String> = context
        .mount_edges
        .iter()
        .filter_map(|edge| edge.child.clone())
        .collect();

    let mut emissions: Vec<Emission> = Vec::new();
    for (owner, records) in &by_owner {
        if mounted.contains(owner) {
            continue;
        }
        for record in records {
            emissions.push(emission_from_record(
                record,
                record.path.clone(),
                record.middlewares.clone(),
                record.reason,
            ));
        }
    }

    let mut edges = std::mem::take(&mut context.mount_edges);
    edges.sort_by_key(|edge| edge.start_byte);
    for edge in &edges {
        let Some(child) = &edge.child else {
            context.diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_CHI_UNRESOLVED_MOUNT",
                format!(
                    "mounted router `{}` could not be resolved to a chi router defined in the same file",
                    edge.child_expr
                ),
                Some(ADAPTER_ID.to_string()),
                Some(edge.span.clone()),
            ));
            continue;
        };
        let Some(records) = by_owner.get(child) else {
            continue;
        };
        for record in records {
            let middlewares = edge
                .inherited
                .iter()
                .cloned()
                .chain(record.middlewares.iter().cloned())
                .collect();
            emissions.push(emission_from_record(
                record,
                join_paths(&edge.base_prefix, &record.path),
                middlewares,
                "chi_mounted_route",
            ));
        }
    }

    emissions.sort_by(|left, right| {
        left.start_byte
            .cmp(&right.start_byte)
            .then_with(|| left.methods.cmp(&right.methods))
            .then_with(|| left.path.cmp(&right.path))
    });

    for emission in emissions {
        push_chi_route(context, emission);
    }
}

fn emission_from_record(
    record: &RouteRecord,
    path: String,
    middlewares: Vec<(String, SourceSpan)>,
    reason: &'static str,
) -> Emission {
    Emission {
        router: record.router.clone(),
        methods: record.methods.clone(),
        path,
        handler: record.handler.clone(),
        inline_source: record.inline_source.clone(),
        middlewares,
        span: record.span.clone(),
        start_byte: record.start_byte,
        reason,
    }
}

fn push_chi_route(context: &mut ExtractionContext<'_>, emission: Emission) {
    if let Some(source) = &emission.inline_source {
        context.synthetic_handlers.insert(
            emission.handler.clone(),
            FunctionDecl {
                name: emission.handler.clone(),
                receiver_type: None,
                package: "main".to_string(),
                package_import_path: None,
                parameter_types: Vec::new(),
                return_types: Vec::new(),
                source: source.clone(),
                source_span: SourceSpan {
                    extraction_reason: "chi_inline_handler_literal".to_string(),
                    ..emission.span.clone()
                },
            },
        );
    }

    for method in &emission.methods {
        let id = context.ids.next_id("route");
        let raw_path = emission.path.clone();
        let path = normalize_chi_path(&raw_path);

        context.facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: method.clone(),
            path,
            handler: emission.handler.clone(),
            confidence: Confidence::Exact,
            source_span: emission.span.clone(),
            extraction_reason: emission.reason.to_string(),
        }));

        for (name, pattern) in chi_path_patterns(&raw_path) {
            let pattern_id = context.ids.next_id("route-constraint");
            let source_span = SourceSpan {
                extraction_reason: "chi_path_pattern".to_string(),
                ..emission.span.clone()
            };
            context
                .facts
                .push(ExtractionFact::RouteConstraint(RouteConstraintFact {
                    schema_version: 1,
                    id: pattern_id,
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: id.clone(),
                    constraint: RouteConstraintKind::PathPattern { name, pattern },
                    confidence: Confidence::Exact,
                    source_span: source_span.clone(),
                    extraction_reason: "chi_path_pattern".to_string(),
                }));
        }

        for (order, (middleware, source_span)) in emission.middlewares.iter().enumerate() {
            let middleware_id = context.ids.next_id("middleware");
            context
                .facts
                .push(ExtractionFact::Middleware(MiddlewareFact {
                    schema_version: 1,
                    id: middleware_id,
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: id.clone(),
                    router: emission.router.clone(),
                    middleware: middleware.clone(),
                    order,
                    confidence: Confidence::Inferred,
                    source_span: source_span.clone(),
                    extraction_reason: "chi_router_middleware".to_string(),
                }));
        }
    }
}

/// Lifts `//` comment runs directly above top-level function declarations in
/// the currently parsed file, keyed by function name, so route handlers
/// defined here can contribute DescriptionFacts. Only contiguous comment
/// lines count; any intervening code breaks the run.
fn collect_handler_docs(parsed: &ParsedGoFile, context: &mut ExtractionContext<'_>) {
    let root = parsed.tree.root_node();
    for child in root.children(&mut root.walk()) {
        if child.kind() != "function_declaration" {
            continue;
        }
        let Some(name_node) = child.child_by_field_name("name") else {
            continue;
        };
        let mut comments: Vec<Node<'_>> = Vec::new();
        let mut node = child;
        while let Some(prev) = node.prev_sibling().filter(|prev| prev.kind() == "comment") {
            comments.push(prev);
            node = prev;
        }
        comments.reverse();
        let mut lines: Vec<String> = Vec::new();
        for comment in &comments {
            for line in node_text(&parsed.source, *comment).lines() {
                let line = line.trim().trim_start_matches("//").trim();
                if !line.is_empty() {
                    lines.push(line.to_string());
                }
            }
        }
        let joined = lines.join("\n");
        if joined.is_empty() {
            continue;
        }
        let span = SourceSpan::from_node(
            parsed.source_file.relative_path.clone(),
            comments[0],
            "chi_doc_comment".to_string(),
        );
        context.handler_docs.insert(
            node_text(&parsed.source, name_node).to_string(),
            (joined, span),
        );
    }
}

fn extract_handler_facts(context: &mut ExtractionContext<'_>, go_index: &GoIndex) {
    extract_schema_facts(context, go_index);

    let routes = context
        .facts
        .iter()
        .filter_map(|fact| match fact {
            ExtractionFact::Route(route) => Some(route.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();

    for route in routes {
        let package = go_index.package_for_file(&route.source_span.file);
        let function = match resolve_route_handler_function(go_index, package, &route) {
            SymbolResolution::Resolved(function) => function,
            SymbolResolution::Ambiguous => {
                context.diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_CHI_AMBIGUOUS_HANDLER",
                    format!(
                        "handler `{}` matched multiple indexed Go functions",
                        route.handler
                    ),
                    Some(ADAPTER_ID.to_string()),
                    Some(route.source_span.clone()),
                ));
                continue;
            }
            SymbolResolution::Unresolved => {
                if let Some(function) = context.synthetic_handlers.get(&route.handler).cloned() {
                    let id = context.ids.next_id("handler");
                    context.facts.push(ExtractionFact::Handler(HandlerFact {
                        schema_version: 1,
                        id,
                        adapter_id: ADAPTER_ID.to_string(),
                        handler: route.handler.clone(),
                        package: package
                            .map(|package| package.name.clone())
                            .unwrap_or_default(),
                        confidence: Confidence::Partial,
                        source_span: route.source_span.clone(),
                        extraction_reason: "chi_inline_handler_synthetic".to_string(),
                    }));
                    extract_route_template_parameters(context, &route);
                    extract_handler_parameters(context, &route, &function);
                    extract_request_body(context, &route, &function, go_index);
                    extract_responses(context, &route, &function, go_index);
                    continue;
                }
                context.diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_CHI_UNRESOLVED_HANDLER",
                    format!(
                        "handler `{}` could not be resolved in indexed Go source",
                        route.handler
                    ),
                    Some(ADAPTER_ID.to_string()),
                    Some(route.source_span.clone()),
                ));
                continue;
            }
        };

        let id = context.ids.next_id("handler");
        context.facts.push(ExtractionFact::Handler(HandlerFact {
            schema_version: 1,
            id,
            adapter_id: ADAPTER_ID.to_string(),
            handler: function.name.clone(),
            package: function.package.clone(),
            confidence: Confidence::Exact,
            source_span: function.source_span.clone(),
            extraction_reason: "chi_handler_resolution".to_string(),
        }));
        if function.source_span.file == context.parsed.source_file.relative_path
            && let Some((text, doc_span)) = context.handler_docs.get(&function.name)
        {
            let id = context.ids.next_id("description");
            context
                .facts
                .push(ExtractionFact::Description(DescriptionFact {
                    schema_version: 1,
                    id,
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route.id.clone(),
                    text: text.clone(),
                    source_span: doc_span.clone(),
                    extraction_reason: "chi_doc_comment".to_string(),
                }));
        }

        extract_route_template_parameters(context, &route);
        extract_handler_parameters(context, &route, function);
        extract_request_body(context, &route, function, go_index);
        extract_responses(context, &route, function, go_index);
    }

    extract_middleware_effects(context, go_index);
}

fn resolve_middleware_function<'a>(
    go_index: &'a GoIndex,
    package: Option<&GoPackage>,
    package_key: &str,
    middleware: &str,
) -> SymbolResolution<&'a FunctionDecl> {
    let middleware = middleware_base_name(middleware);
    if let Some((qualifier, name)) = middleware.split_once('.') {
        if let Some(import_path) = package.and_then(|package| package.imports.get(qualifier)) {
            return go_index
                .packages
                .get(import_path)
                .and_then(|package| package.functions.get(name))
                .map(SymbolResolution::Resolved)
                .unwrap_or(SymbolResolution::Unresolved);
        }
        return SymbolResolution::Unresolved;
    }

    go_index.resolve_function(package_key, middleware)
}

fn middleware_name_has_auth_hint(middleware: &str) -> bool {
    let lower = middleware_base_name(middleware).to_ascii_lowercase();
    lower.contains("claim")
        || lower.contains("auth")
        || lower.contains("authenticate")
        || lower.contains("authorization")
        || lower.contains("bearer")
        || lower.contains("token")
}

fn middleware_base_name(middleware: &str) -> &str {
    middleware
        .split_once('(')
        .map(|(name, _)| name.trim())
        .unwrap_or_else(|| middleware.trim())
}

fn push_bearer_middleware_security(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    middleware: &MiddlewareFact,
    metadata: Option<SecurityMetadataFact>,
    reason: &str,
) {
    let id = context.ids.next_id("route-constraint");
    context
        .facts
        .push(ExtractionFact::RouteConstraint(RouteConstraintFact {
            schema_version: 1,
            id,
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route.id.clone(),
            constraint: RouteConstraintKind::CustomMatcher {
                name: format!("middleware_auth:{}", middleware.middleware),
            },
            confidence: Confidence::Partial,
            source_span: middleware.source_span.clone(),
            extraction_reason: reason.to_string(),
        }));
    let security_id = context.ids.next_id("security");
    context.facts.push(ExtractionFact::Security(SecurityFact {
        schema_version: 1,
        id: security_id,
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route.id.clone(),
        scheme_name: "bearerAuth".to_string(),
        scheme: SecuritySchemeFact::Http {
            scheme: "bearer".to_string(),
            bearer_format: Some("JWT".to_string()),
        },
        metadata,
        confidence: Confidence::Inferred,
        source_span: middleware.source_span.clone(),
        extraction_reason: reason.to_string(),
    }));
}

fn security_metadata_for_middleware(
    middleware: &str,
    source: &str,
) -> Option<SecurityMetadataFact> {
    let is_bearer_source = is_bearer_middleware_source(source, middleware);
    let metadata = SecurityMetadataFact {
        token_source: is_bearer_source.then(|| TokenSourceFact {
            location: ParameterLocation::Header,
            name: "Authorization".to_string(),
            prefix: Some("Bearer".to_string()),
        }),
        required_claims: required_claims_from_middleware(middleware),
        claim_mappings: Vec::new(),
        token_validation: None,
        request_signature: None,
    };
    (!security_metadata_is_empty(&metadata)).then_some(metadata)
}

fn security_metadata_is_empty(metadata: &SecurityMetadataFact) -> bool {
    metadata.token_source.is_none() && metadata.required_claims.is_empty()
}

fn is_bearer_middleware_source(source: &str, middleware: &str) -> bool {
    let lower = middleware_base_name(middleware).to_ascii_lowercase();
    source.contains("Authorization")
        || source.contains("Bearer ")
        || source.contains(".Parse(")
        || (lower.contains("auth") && lower.contains("middleware"))
}

fn required_claims_from_middleware(middleware: &str) -> Vec<String> {
    let lower = middleware_base_name(middleware).to_ascii_lowercase();
    if !(lower.contains("claim")
        || lower.contains("scope")
        || lower.contains("rights")
        || lower.contains("permission"))
    {
        return Vec::new();
    }
    call_arguments(middleware)
        .into_iter()
        .filter_map(|arg| string_literal_arg(arg.trim()))
        .collect()
}

fn is_exported_type_name(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn api_key_header_name(source: &str) -> Option<String> {
    for name in string_args_after(source, ".Header.Get(") {
        let lower = name.to_ascii_lowercase();
        if lower.contains("api-key") || lower.contains("apikey") || lower.contains("api_key") {
            return Some(name);
        }
    }
    None
}

fn resolve_route_handler_function<'a>(
    go_index: &'a GoIndex,
    package: Option<&GoPackage>,
    route: &RouteFact,
) -> SymbolResolution<&'a FunctionDecl> {
    let package_key = package
        .and_then(|package| package.import_path.as_deref())
        .unwrap_or(&route.source_span.file);

    if let Some((qualifier, name)) = route.handler.split_once('.') {
        if let Some(package) = package
            && let Some(import_path) = package.imports.get(qualifier)
        {
            return go_index
                .packages
                .get(import_path)
                .and_then(|package| package.functions.get(name))
                .map(SymbolResolution::Resolved)
                .unwrap_or(SymbolResolution::Unresolved);
        }
        return go_index.resolve_function(package_key, name);
    }

    go_index.resolve_function(package_key, &route.handler)
}

fn extract_schema_facts(context: &mut ExtractionContext<'_>, go_index: &GoIndex) {
    let mut emitted = BTreeSet::new();

    for package in go_index.packages.values() {
        for type_decl in package.types.values() {
            if !is_exported_type_name(&type_decl.name) {
                continue;
            }
            if !emitted.insert(type_decl.schema_name.clone()) {
                continue;
            }

            let Some(schema) = schema_shape_for_type(type_decl, go_index, package) else {
                continue;
            };
            let id = context.ids.next_id("schema");
            context.facts.push(ExtractionFact::Schema(SchemaFact {
                schema_version: 1,
                id,
                adapter_id: ADAPTER_ID.to_string(),
                name: type_decl.schema_name.clone(),
                schema,
                confidence: Confidence::Inferred,
                source_span: type_decl.source_span.clone(),
                extraction_reason: "chi_type_schema".to_string(),
            }));
        }
    }
}

fn schema_shape_for_type(
    type_decl: &TypeDecl,
    go_index: &GoIndex,
    package: &GoPackage,
) -> Option<SchemaFactShape> {
    match &type_decl.kind {
        TypeKind::Struct { fields } => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            let mut all_of = Vec::new();

            for field in fields {
                if field.embedded {
                    all_of.push(schema_ref_for_go_type(&field.go_type, go_index, package));
                    continue;
                }

                let Some(json_name) = field_json_name(field) else {
                    continue;
                };
                if field.required {
                    required.push(json_name.clone());
                }
                properties.insert(
                    json_name,
                    SchemaPropertyFact {
                        schema: constrain_schema_ref(
                            schema_ref_for_go_type(&field.go_type, go_index, package),
                            field,
                        ),
                        required: field.required,
                        source_span: field.source_span.clone(),
                    },
                );
            }

            let object = SchemaFactShape::Object {
                properties,
                required,
            };
            if all_of.is_empty() {
                Some(object)
            } else {
                if !matches!(
                    &object,
                    SchemaFactShape::Object { properties, .. } if properties.is_empty()
                ) {
                    all_of.push(SchemaRefFact::Inline { schema: object });
                }
                Some(SchemaFactShape::AllOf { schemas: all_of })
            }
        }
        TypeKind::Alias { target } => {
            let schema = match schema_ref_for_go_type(target, go_index, package) {
                SchemaRefFact::Inline { schema } => schema,
                _ => return None,
            };
            if let Some(values) = package.enum_values_by_type.get(&type_decl.name) {
                Some(SchemaFactShape::Enum {
                    base: Box::new(schema),
                    values: values.clone(),
                })
            } else {
                Some(schema)
            }
        }
        TypeKind::Interface { .. } => None,
    }
}

fn field_json_name(field: &StructField) -> Option<String> {
    field
        .json_name
        .clone()
        .or_else(|| Some(field.go_name.clone()))
        .filter(|name| name != "-")
}

fn schema_ref_for_go_type(go_type: &str, go_index: &GoIndex, package: &GoPackage) -> SchemaRefFact {
    let go_type = go_type.trim();
    if go_type == "any" || go_type == "interface{}" {
        return permissive_any_schema_ref();
    }
    if go_type == "json.RawMessage" {
        return json_raw_message_schema_ref();
    }

    if let Some(inner) = go_type.strip_prefix('*') {
        return SchemaRefFact::Inline {
            schema: SchemaFactShape::Nullable {
                schema: Box::new(schema_ref_for_go_type(inner, go_index, package)),
            },
        };
    }

    if let Some(item) = go_type.strip_prefix("[]") {
        return SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(schema_ref_for_go_type(item, go_index, package)),
            },
        };
    }

    if let Some(item) = go_type.strip_prefix("[")
        && let Some(end) = item.find(']')
    {
        return SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(schema_ref_for_go_type(&item[end + 1..], go_index, package)),
            },
        };
    }

    if let Some(rest) = go_type.strip_prefix("map[")
        && let Some(end) = rest.find(']')
    {
        return SchemaRefFact::Inline {
            schema: SchemaFactShape::Map {
                additional_properties: Box::new(schema_ref_for_go_type(
                    &rest[end + 1..],
                    go_index,
                    package,
                )),
            },
        };
    }

    if let Some(schema) = primitive_schema(go_type) {
        return SchemaRefFact::Inline { schema };
    }

    let (qualifier, name) = go_type
        .split_once('.')
        .map(|(qualifier, name)| (Some(qualifier), name))
        .unwrap_or((None, go_type));
    let package_key = package.import_path.as_deref().unwrap_or(&package.directory);

    match go_index.resolve_type(package_key, qualifier, name) {
        SymbolResolution::Resolved(type_decl) => match &type_decl.kind {
            TypeKind::Interface { methods } => interface_schema_ref(type_decl, methods, go_index),
            _ => SchemaRefFact::Ref {
                name: type_decl.schema_name.clone(),
            },
        },
        SymbolResolution::Ambiguous | SymbolResolution::Unresolved => SchemaRefFact::Unknown,
    }
}

fn permissive_any_schema_ref() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::AnyOf {
            variants: vec![
                primitive_schema_ref("string", None),
                primitive_schema_ref("number", Some("double")),
                primitive_schema_ref("boolean", None),
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Object {
                        properties: BTreeMap::new(),
                        required: Vec::new(),
                    },
                },
            ],
        },
    }
}

fn json_raw_message_schema_ref() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::AnyOf {
            variants: vec![
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Object {
                        properties: BTreeMap::new(),
                        required: Vec::new(),
                    },
                },
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Array {
                        items: Box::new(SchemaRefFact::Unknown),
                    },
                },
                primitive_schema_ref("string", None),
                primitive_schema_ref("number", Some("double")),
                primitive_schema_ref("boolean", None),
            ],
        },
    }
}

fn primitive_schema_ref(name: &str, format: Option<&str>) -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: format.map(str::to_string),
        },
    }
}

fn interface_schema_ref(
    interface_type: &TypeDecl,
    methods: &[String],
    go_index: &GoIndex,
) -> SchemaRefFact {
    if methods.is_empty() {
        return SchemaRefFact::Unknown;
    }

    let implementors = interface_implementors(interface_type, methods, go_index);
    if implementors.len() < 2 {
        return SchemaRefFact::Unknown;
    }

    let Some(discriminator) = discriminator_for_implementors(&implementors, go_index) else {
        return SchemaRefFact::Unknown;
    };

    SchemaRefFact::Inline {
        schema: SchemaFactShape::OneOf {
            variants: implementors
                .iter()
                .map(|type_decl| SchemaRefFact::Ref {
                    name: type_decl.schema_name.clone(),
                })
                .collect(),
            discriminator: Some(discriminator),
        },
    }
}

fn interface_implementors<'a>(
    interface_type: &TypeDecl,
    methods: &[String],
    go_index: &'a GoIndex,
) -> Vec<&'a TypeDecl> {
    let package_key = interface_type
        .package_import_path
        .as_deref()
        .unwrap_or(&interface_type.package);
    go_index
        .packages
        .get(package_key)
        .into_iter()
        .flat_map(|package| package.types.values())
        .filter(|type_decl| matches!(type_decl.kind, TypeKind::Struct { .. }))
        .filter(|type_decl| {
            methods
                .iter()
                .all(|method| implementation_method(type_decl, method, go_index).is_some())
        })
        .collect()
}

fn implementation_method<'a>(
    type_decl: &TypeDecl,
    method: &str,
    go_index: &'a GoIndex,
) -> Option<&'a FunctionDecl> {
    let package_key = type_decl
        .package_import_path
        .as_deref()
        .unwrap_or(&type_decl.package);
    go_index
        .packages
        .get(package_key)?
        .functions
        .get(&format!("{}.{}", type_decl.name, method))
}

fn discriminator_for_implementors(
    implementors: &[&TypeDecl],
    go_index: &GoIndex,
) -> Option<SchemaDiscriminatorFact> {
    let mut property_name: Option<String> = None;
    let mut mapping = BTreeMap::new();

    for type_decl in implementors {
        let TypeKind::Struct { fields } = &type_decl.kind else {
            return None;
        };
        let discriminator_field = fields
            .iter()
            .find(|field| matches!(field_json_name(field).as_deref(), Some("type" | "kind")))?;
        let json_name = field_json_name(discriminator_field)?;
        if let Some(existing) = &property_name {
            if existing != &json_name {
                return None;
            }
        } else {
            property_name = Some(json_name);
        }

        let value = discriminator_value(type_decl, discriminator_field, go_index)?;
        mapping.insert(
            value,
            format!("#/components/schemas/{}", type_decl.schema_name),
        );
    }

    Some(SchemaDiscriminatorFact {
        property_name: property_name?,
        mapping,
    })
}

fn discriminator_value(
    type_decl: &TypeDecl,
    field: &StructField,
    go_index: &GoIndex,
) -> Option<String> {
    if let Some(value) = oneof_single_value(field) {
        return Some(value);
    }
    let package_key = type_decl
        .package_import_path
        .as_deref()
        .unwrap_or(&type_decl.package);
    let package = go_index.packages.get(package_key)?;
    package
        .functions
        .values()
        .filter(|function| function.receiver_type.as_deref() == Some(&type_decl.name))
        .filter_map(|function| string_return_literal(&function.source))
        .next()
}

fn oneof_single_value(field: &StructField) -> Option<String> {
    for key in ["validate", "binding"] {
        let Some(tag) = field.tags.get(key) else {
            continue;
        };
        for part in tag.split(',').map(str::trim) {
            let Some(values) = part.strip_prefix("oneof=") else {
                continue;
            };
            let values = values.split_whitespace().collect::<Vec<_>>();
            if let [value] = values.as_slice() {
                return Some((*value).to_string());
            }
        }
    }
    None
}

fn string_return_literal(source: &str) -> Option<String> {
    source.lines().map(str::trim).find_map(|line| {
        line.strip_prefix("return ")
            .and_then(|value| string_literal_arg(value.trim()))
    })
}

fn constrain_schema_ref(schema: SchemaRefFact, field: &StructField) -> SchemaRefFact {
    let constraints = validation_constraints(field);
    if constraints.is_empty() {
        return schema;
    }

    match schema {
        SchemaRefFact::Inline { schema } => SchemaRefFact::Inline {
            schema: SchemaFactShape::Constrained {
                schema: Box::new(schema),
                constraints,
            },
        },
        other => other,
    }
}

fn validation_constraints(field: &StructField) -> BTreeMap<String, String> {
    let mut constraints = BTreeMap::new();
    for key in ["validate", "binding"] {
        let Some(tag) = field.tags.get(key) else {
            continue;
        };
        for part in tag.split(',').map(str::trim) {
            if part == "required" {
                continue;
            }
            if part == "email" {
                constraints.insert("format".to_string(), "email".to_string());
            } else if part == "uuid" || part == "uuid4" {
                constraints.insert("format".to_string(), "uuid".to_string());
            } else if let Some(value) = part.strip_prefix("min=") {
                constraints.insert("minimum".to_string(), value.to_string());
            } else if let Some(value) = part.strip_prefix("max=") {
                constraints.insert("maximum".to_string(), value.to_string());
            } else if let Some(value) = part.strip_prefix("len=") {
                constraints.insert("minLength".to_string(), value.to_string());
                constraints.insert("maxLength".to_string(), value.to_string());
            } else if let Some(value) = part.strip_prefix("minlen=") {
                constraints.insert("minLength".to_string(), value.to_string());
            } else if let Some(value) = part.strip_prefix("maxlen=") {
                constraints.insert("maxLength".to_string(), value.to_string());
            } else if let Some(value) = part.strip_prefix("oneof=") {
                constraints.insert(
                    "enum".to_string(),
                    value.split_whitespace().collect::<Vec<_>>().join("|"),
                );
            }
        }
    }
    constraints
}

fn primitive_schema(go_type: &str) -> Option<SchemaFactShape> {
    let (name, format) = match go_type {
        "string" => ("string", None),
        "bool" => ("boolean", None),
        "int" | "int8" | "int16" | "int32" | "uint" | "uint8" | "uint16" | "uint32" => {
            ("integer", Some("int32"))
        }
        "int64" | "uint64" => ("integer", Some("int64")),
        "float32" => ("number", Some("float")),
        "float64" => ("number", Some("double")),
        "time.Time" => ("string", Some("date-time")),
        "time.Duration" => ("string", Some("duration")),
        "json.RawMessage" | "[]byte" => ("string", Some("binary")),
        "uuid.UUID" => ("string", Some("uuid")),
        _ => return None,
    };

    Some(SchemaFactShape::Primitive {
        name: name.to_string(),
        format: format.map(str::to_string),
    })
}

fn extract_route_template_parameters(context: &mut ExtractionContext<'_>, route: &RouteFact) {
    for name in path_parameter_names(&route.path) {
        let id = context.ids.next_id("parameter");
        context.facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id,
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route.id.clone(),
            handler: route.handler.clone(),
            name,
            location: ParameterLocation::Path,
            required: true,
            schema: string_schema_ref(),
            confidence: Confidence::Exact,
            source_span: SourceSpan {
                extraction_reason: "chi_path_template_parameter".to_string(),
                ..route.source_span.clone()
            },
            extraction_reason: "chi_path_template_parameter".to_string(),
        }));
    }
}

fn extract_handler_parameters(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
) {
    for name in string_args_after(&function.source, ".URL.Query().Get(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Query,
            false,
            "chi_query_parameter_usage",
        );
    }

    for name in string_args_after(&function.source, ".Header.Get(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Header,
            false,
            "chi_header_parameter_usage",
        );
    }

    for name in string_args_after(&function.source, ".Cookie(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Cookie,
            false,
            "chi_cookie_parameter_usage",
        );
    }

    for name in chi_url_param_names(&function.source) {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Path,
            true,
            "chi_url_param_usage",
        );
    }
}

fn push_parameter(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    name: String,
    location: ParameterLocation,
    required: bool,
    reason: &str,
) {
    let id = context.ids.next_id("parameter");
    let schema =
        inferred_named_parameter_schema(&function.source, &name).unwrap_or_else(string_schema_ref);
    context.facts.push(ExtractionFact::Parameter(ParameterFact {
        schema_version: 1,
        id,
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route.id.clone(),
        handler: route.handler.clone(),
        name,
        location,
        required,
        schema,
        confidence: Confidence::Inferred,
        source_span: SourceSpan {
            extraction_reason: reason.to_string(),
            ..function.source_span.clone()
        },
        extraction_reason: reason.to_string(),
    }));
}

fn inferred_named_parameter_schema(source: &str, name: &str) -> Option<SchemaRefFact> {
    for line in source.lines() {
        if !line.contains(name) {
            continue;
        }
        if line.contains("strconv.Atoi(")
            || line.contains("strconv.ParseInt(")
            || line.contains("strconv.ParseUint(")
        {
            return Some(SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "integer".to_string(),
                    format: Some("int64".to_string()),
                },
            });
        }
        if line.contains("strconv.ParseBool(") {
            return Some(SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "boolean".to_string(),
                    format: None,
                },
            });
        }
    }
    None
}

fn extract_request_body(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    go_index: &GoIndex,
) {
    let Some(package) = package_for_function(go_index, function) else {
        return;
    };
    let variable_types = local_variable_types_for_function(function, go_index, Some(package));

    for target in decode_targets(&function.source)
        .into_iter()
        .chain(json_unmarshal_targets(&function.source))
    {
        let Some(go_type) = variable_types.get(&target) else {
            context.diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_CHI_UNRESOLVED_REQUEST_BODY_TARGET",
                format!("request body decode target `{target}` could not be resolved"),
                Some(ADAPTER_ID.to_string()),
                Some(function.source_span.clone()),
            ));
            continue;
        };

        push_request_body(
            context,
            route,
            function,
            "application/json".to_string(),
            schema_ref_for_go_type(go_type, go_index, package),
            true,
            "chi_json_decode_request_body",
        );
    }

    let form_fields = form_body_fields(&function.source);
    if !form_fields.is_empty() {
        let multipart = function.source.contains("ParseMultipartForm(")
            || form_fields
                .iter()
                .any(|(_, schema)| matches!(schema, SchemaRefFact::Inline { schema: SchemaFactShape::Primitive { format: Some(format), .. } } if format == "binary"));
        push_request_body(
            context,
            route,
            function,
            if multipart {
                "multipart/form-data".to_string()
            } else {
                "application/x-www-form-urlencoded".to_string()
            },
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    required: form_fields.iter().map(|(name, _)| name.clone()).collect(),
                    properties: form_fields
                        .into_iter()
                        .map(|(name, schema)| {
                            (
                                name,
                                SchemaPropertyFact {
                                    schema,
                                    required: true,
                                    source_span: SourceSpan {
                                        extraction_reason: "chi_form_request_body_field"
                                            .to_string(),
                                        ..function.source_span.clone()
                                    },
                                },
                            )
                        })
                        .collect(),
                },
            },
            true,
            "chi_form_request_body",
        );
    }

    if function.source.contains("io.ReadAll(")
        && function.source.contains(".Body")
        && !function.source.contains("json.Unmarshal(")
    {
        push_request_body(
            context,
            route,
            function,
            "application/octet-stream".to_string(),
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "string".to_string(),
                    format: Some("binary".to_string()),
                },
            },
            true,
            "chi_raw_body_read",
        );
    }
}

fn push_request_body(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    media_type: String,
    schema: SchemaRefFact,
    required: bool,
    reason: &str,
) {
    let id = context.ids.next_id("request-body");
    context
        .facts
        .push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id,
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route.id.clone(),
            handler: route.handler.clone(),
            media_type,
            schema,
            required,
            confidence: Confidence::Inferred,
            source_span: SourceSpan {
                extraction_reason: reason.to_string(),
                ..function.source_span.clone()
            },
            extraction_reason: reason.to_string(),
        }));
}

fn extract_responses(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    go_index: &GoIndex,
) {
    let package = package_for_function(go_index, function);
    let variable_types = local_variable_types_for_function(function, go_index, package);
    let headers = response_headers(function);
    let explicit_statuses = write_header_statuses(&function.source);

    for status in &explicit_statuses {
        push_response(
            context,
            route,
            function,
            status.clone(),
            response_description(status),
            None,
            SchemaRefFact::Unknown,
            headers.clone(),
            "chi_write_header_response",
        );
    }

    for status in http_error_statuses(&function.source) {
        push_response(
            context,
            route,
            function,
            status.clone(),
            response_description(&status),
            Some("text/plain".to_string()),
            string_schema_ref(),
            Vec::new(),
            "chi_http_error_response",
        );
    }

    for (status, location) in http_redirect_statuses(&function.source) {
        push_response(
            context,
            route,
            function,
            status.clone(),
            response_description(&status),
            None,
            SchemaRefFact::Unknown,
            vec![ResponseHeaderFact {
                name: "Location".to_string(),
                value: location,
                source_span: SourceSpan {
                    extraction_reason: "chi_http_redirect_location_header".to_string(),
                    ..function.source_span.clone()
                },
            }],
            "chi_http_redirect_response",
        );
    }

    let json_status = explicit_statuses
        .iter()
        .find(|status| status.as_str() != "204")
        .cloned()
        .unwrap_or_else(|| "200".to_string());
    for schema in package
        .map(|package| json_encode_schemas(&function.source, &variable_types, go_index, package))
        .unwrap_or_default()
    {
        push_response(
            context,
            route,
            function,
            json_status.clone(),
            response_description(&json_status),
            Some("application/json".to_string()),
            schema,
            headers.clone(),
            "chi_json_encode_response",
        );
    }

    if let Some(schema) = raw_json_write_schema(&function.source) {
        let status = explicit_statuses
            .iter()
            .find(|status| status.as_str() != "204")
            .cloned()
            .unwrap_or_else(|| "200".to_string());
        push_response(
            context,
            route,
            function,
            status.clone(),
            response_description(&status),
            Some("application/json".to_string()),
            schema,
            headers.clone(),
            "chi_raw_json_write_response",
        );
    }

    if has_raw_write(&function.source) {
        let status = explicit_statuses
            .iter()
            .find(|status| status.as_str() != "204")
            .cloned()
            .unwrap_or_else(|| "200".to_string());
        push_response(
            context,
            route,
            function,
            status.clone(),
            response_description(&status),
            raw_write_media_type(&function.source),
            SchemaRefFact::Unknown,
            headers.clone(),
            "chi_raw_write_response",
        );
    }

    if has_fmt_text_response(&function.source) {
        push_response(
            context,
            route,
            function,
            "200".to_string(),
            "OK".to_string(),
            Some("text/plain".to_string()),
            string_schema_ref(),
            headers,
            "chi_fmt_text_response",
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn push_response(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    status: String,
    description: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    headers: Vec<ResponseHeaderFact>,
    reason: &str,
) {
    let id = context.ids.next_id("response");
    context.facts.push(ExtractionFact::Response(ResponseFact {
        schema_version: 1,
        id,
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route.id.clone(),
        handler: route.handler.clone(),
        status,
        description,
        media_type,
        schema,
        headers,
        confidence: Confidence::Inferred,
        source_span: SourceSpan {
            extraction_reason: reason.to_string(),
            ..function.source_span.clone()
        },
        extraction_reason: reason.to_string(),
    }));
}

fn string_schema_ref() -> SchemaRefFact {
    SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    }
}

fn extract_middleware_effects(context: &mut ExtractionContext<'_>, go_index: &GoIndex) {
    let routes = context
        .facts
        .iter()
        .filter_map(|fact| match fact {
            ExtractionFact::Route(route) => Some((route.id.clone(), route.clone())),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    let middlewares = context
        .facts
        .iter()
        .filter_map(|fact| match fact {
            ExtractionFact::Middleware(fact) => Some(fact.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();

    for middleware in middlewares {
        let Some(route) = routes.get(&middleware.route_id) else {
            continue;
        };
        let package = go_index.package_for_file(&middleware.source_span.file);
        let package_key = package
            .and_then(|package| package.import_path.as_deref())
            .unwrap_or(&middleware.source_span.file);
        let function = match resolve_middleware_function(
            go_index,
            package,
            package_key,
            &middleware.middleware,
        ) {
            SymbolResolution::Resolved(function) => function,
            SymbolResolution::Ambiguous | SymbolResolution::Unresolved => {
                if middleware_name_has_auth_hint(&middleware.middleware) {
                    push_bearer_middleware_security(
                        context,
                        route,
                        &middleware,
                        security_metadata_for_middleware(&middleware.middleware, ""),
                        "chi_middleware_name_auth",
                    );
                } else {
                    context.diagnostics.push(Diagnostic::warning(
                        "CHARTE_RS_CHI_UNRESOLVED_MIDDLEWARE_EFFECTS",
                        format!(
                            "middleware `{}` may affect responses, auth, or headers but could not be analyzed",
                            middleware.middleware
                        ),
                        Some(ADAPTER_ID.to_string()),
                        Some(middleware.source_span.clone()),
                    ));
                }
                continue;
            }
        };

        let pre_next = function
            .source
            .split("ServeHTTP(")
            .next()
            .unwrap_or(&function.source)
            .to_string();
        if pre_next == function.source {
            if is_bearer_middleware_source(&function.source, &middleware.middleware) {
                push_bearer_middleware_security(
                    context,
                    route,
                    &middleware,
                    security_metadata_for_middleware(&middleware.middleware, &function.source),
                    "chi_middleware_bearer_auth",
                );
            }
            continue;
        }

        let scoped_function = FunctionDecl {
            source: pre_next.clone(),
            ..function.clone()
        };
        let middleware_headers = response_headers(&scoped_function);
        let statuses = write_header_statuses(&pre_next);
        for status in &statuses {
            push_response(
                context,
                route,
                &scoped_function,
                status.clone(),
                response_description(status),
                None,
                SchemaRefFact::Unknown,
                middleware_headers.clone(),
                "chi_middleware_write_header_response",
            );
        }
        for status in http_error_statuses(&pre_next) {
            push_response(
                context,
                route,
                &scoped_function,
                status.clone(),
                response_description(&status),
                Some("text/plain".to_string()),
                string_schema_ref(),
                middleware_headers.clone(),
                "chi_middleware_http_error_response",
            );
        }
        if !middleware_headers.is_empty() && statuses.is_empty() {
            push_response(
                context,
                route,
                &scoped_function,
                "default".to_string(),
                "Middleware response headers".to_string(),
                None,
                SchemaRefFact::Unknown,
                middleware_headers,
                "chi_middleware_response_headers",
            );
        }

        if is_bearer_middleware_source(&pre_next, &middleware.middleware) {
            push_bearer_middleware_security(
                context,
                route,
                &middleware,
                security_metadata_for_middleware(&middleware.middleware, &pre_next),
                "chi_middleware_bearer_auth",
            );
        } else if middleware_name_has_auth_hint(&middleware.middleware) {
            push_bearer_middleware_security(
                context,
                route,
                &middleware,
                security_metadata_for_middleware(&middleware.middleware, &pre_next),
                "chi_middleware_auth_requirement",
            );
        } else if let Some(header) = api_key_header_name(&pre_next) {
            let security_id = context.ids.next_id("security");
            context.facts.push(ExtractionFact::Security(SecurityFact {
                schema_version: 1,
                id: security_id,
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route.id.clone(),
                scheme_name: "apiKeyAuth".to_string(),
                scheme: SecuritySchemeFact::ApiKey {
                    name: header,
                    location: ParameterLocation::Header,
                },
                metadata: None,
                confidence: Confidence::Inferred,
                source_span: middleware.source_span.clone(),
                extraction_reason: "chi_middleware_api_key_auth".to_string(),
            }));
        }
    }
}

fn response_headers(function: &FunctionDecl) -> Vec<ResponseHeaderFact> {
    let mut headers = Vec::new();
    for needle in [".Header().Set(", ".Header().Add("] {
        for args in call_args_after(&function.source, needle) {
            let parts = split_top_level_args(&args);
            let Some(name) = parts.first().and_then(|arg| string_literal_arg(arg)) else {
                continue;
            };
            let value = parts.get(1).and_then(|arg| string_literal_arg(arg));
            headers.push(ResponseHeaderFact {
                name,
                value,
                source_span: SourceSpan {
                    extraction_reason: "chi_response_header".to_string(),
                    ..function.source_span.clone()
                },
            });
        }
    }
    headers.sort();
    headers.dedup_by(|left, right| left.name == right.name);
    headers
}

fn write_header_statuses(source: &str) -> Vec<String> {
    call_args_after(source, ".WriteHeader(")
        .into_iter()
        .filter_map(|arg| status_expression(&arg))
        .collect()
}

fn http_error_statuses(source: &str) -> Vec<String> {
    call_args_after(source, "http.Error(")
        .into_iter()
        .filter_map(|args| {
            split_top_level_args(&args)
                .last()
                .and_then(|arg| status_expression(arg))
        })
        .collect()
}

fn http_redirect_statuses(source: &str) -> Vec<(String, Option<String>)> {
    call_args_after(source, "http.Redirect(")
        .into_iter()
        .filter_map(|args| {
            let args = split_top_level_args(&args);
            let status = args.last().and_then(|arg| status_expression(arg))?;
            let location = args.get(2).and_then(|arg| string_literal_arg(arg));
            Some((status, location))
        })
        .collect()
}

fn json_encode_schemas(
    source: &str,
    variable_types: &BTreeMap<String, String>,
    go_index: &GoIndex,
    package: &GoPackage,
) -> Vec<SchemaRefFact> {
    call_args_after(source, ".Encode(")
        .into_iter()
        .filter_map(|arg| schema_ref_for_expression(&arg, variable_types, go_index, package))
        .chain(json_marshal_write_schemas(
            source,
            variable_types,
            go_index,
            package,
        ))
        .collect()
}

fn json_marshal_write_schemas(
    source: &str,
    variable_types: &BTreeMap<String, String>,
    go_index: &GoIndex,
    package: &GoPackage,
) -> Vec<SchemaRefFact> {
    let mut marshaled = BTreeMap::new();
    for line in source.lines().map(str::trim) {
        let Some((lhs, rhs)) = line.split_once(":=") else {
            continue;
        };
        if !rhs.contains("json.Marshal(") {
            continue;
        }
        let output = lhs.split(',').next().map(str::trim).unwrap_or(lhs);
        let Some(args) = call_args_after(rhs, "json.Marshal(").first().cloned() else {
            continue;
        };
        marshaled.insert(output.to_string(), args);
    }

    marshaled
        .into_iter()
        .filter_map(|(output, expression)| {
            source
                .contains(&format!(".Write({output})"))
                .then(|| schema_ref_for_expression(&expression, variable_types, go_index, package))
                .flatten()
        })
        .collect()
}

fn schema_ref_for_expression(
    expression: &str,
    variable_types: &BTreeMap<String, String>,
    go_index: &GoIndex,
    package: &GoPackage,
) -> Option<SchemaRefFact> {
    let expression = expression.trim().trim_start_matches('&');

    if let Some(type_name) = expression
        .split_once('{')
        .map(|(type_name, _)| type_name.trim())
        && !type_name.is_empty()
    {
        return Some(schema_ref_for_go_type(type_name, go_index, package));
    }

    variable_types
        .get(expression)
        .map(|go_type| schema_ref_for_go_type(go_type, go_index, package))
}

fn raw_json_write_schema(source: &str) -> Option<SchemaRefFact> {
    for args in call_args_after(source, ".Write(") {
        let expression = args.trim();
        let literal = expression
            .strip_prefix("[]byte(")
            .and_then(|value| value.strip_suffix(')'))
            .unwrap_or(expression);
        let Some(json_source) = string_literal_arg(literal) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&json_source) else {
            continue;
        };
        return Some(SchemaRefFact::Inline {
            schema: schema_from_json_value(&value),
        });
    }
    None
}

fn schema_from_json_value(value: &serde_json::Value) -> SchemaFactShape {
    match value {
        serde_json::Value::Bool(_) => SchemaFactShape::Primitive {
            name: "boolean".to_string(),
            format: None,
        },
        serde_json::Value::Number(number) if number.is_i64() || number.is_u64() => {
            SchemaFactShape::Primitive {
                name: "integer".to_string(),
                format: Some("int64".to_string()),
            }
        }
        serde_json::Value::Number(_) => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: Some("double".to_string()),
        },
        serde_json::Value::String(_) => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
        serde_json::Value::Array(values) => SchemaFactShape::Array {
            items: Box::new(
                values
                    .first()
                    .map(|value| SchemaRefFact::Inline {
                        schema: schema_from_json_value(value),
                    })
                    .unwrap_or(SchemaRefFact::Unknown),
            ),
        },
        serde_json::Value::Object(object) => SchemaFactShape::Object {
            properties: object
                .iter()
                .map(|(name, value)| {
                    (
                        name.clone(),
                        SchemaPropertyFact {
                            schema: SchemaRefFact::Inline {
                                schema: schema_from_json_value(value),
                            },
                            required: true,
                            source_span: SourceSpan {
                                file: String::new(),
                                byte_start: 0,
                                byte_end: 0,
                                start_line: 0,
                                start_column: 0,
                                end_line: 0,
                                end_column: 0,
                                node_kind: "json_literal".to_string(),
                                extraction_reason: "chi_raw_json_write_response".to_string(),
                            },
                        },
                    )
                })
                .collect(),
            required: object.keys().cloned().collect(),
        },
        serde_json::Value::Null => SchemaFactShape::Nullable {
            schema: Box::new(SchemaRefFact::Unknown),
        },
    }
}

fn package_for_function<'a>(
    go_index: &'a GoIndex,
    function: &FunctionDecl,
) -> Option<&'a GoPackage> {
    function
        .package_import_path
        .as_deref()
        .and_then(|package_key| go_index.packages.get(package_key))
        .or_else(|| {
            go_index
                .packages
                .values()
                .find(|package| package.name == function.package)
        })
}

fn has_raw_write(source: &str) -> bool {
    source.contains(".Write(")
}

fn has_fmt_text_response(source: &str) -> bool {
    source.contains("fmt.Fprint(") || source.contains("fmt.Fprintf(")
}

fn raw_write_media_type(source: &str) -> Option<String> {
    if source.contains("[]byte(`{") || source.contains("[]byte(\"{") {
        Some("application/json".to_string())
    } else {
        None
    }
}

fn path_parameter_names(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;

    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let raw_name = &after_start[..end];
        let name = raw_name.split(':').next().unwrap_or(raw_name).to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        rest = &after_start[end + 1..];
    }

    names
}

fn chi_path_patterns(path: &str) -> Vec<(String, String)> {
    let mut patterns = Vec::new();
    let mut rest = path;

    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let raw = &after_start[..end];
        if let Some((name, pattern)) = raw.split_once(':')
            && !name.is_empty()
            && !pattern.is_empty()
        {
            patterns.push((name.to_string(), pattern.to_string()));
        }
        rest = &after_start[end + 1..];
    }

    patterns
}

fn normalize_chi_path(path: &str) -> String {
    let mut normalized = String::new();
    let mut rest = path;

    while let Some(start) = rest.find('{') {
        normalized.push_str(&rest[..start + 1]);
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            normalized.push_str(after_start);
            return normalized;
        };
        let raw = &after_start[..end];
        let name = raw.split(':').next().unwrap_or(raw);
        normalized.push_str(name);
        normalized.push('}');
        rest = &after_start[end + 1..];
    }
    normalized.push_str(rest);
    normalized
}

fn parse_string_constants(source: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let mut in_const_block = false;

    for line in source.lines().map(str::trim) {
        if line.starts_with("const (") {
            in_const_block = true;
            continue;
        }
        if in_const_block && line == ")" {
            in_const_block = false;
            continue;
        }
        let line = if in_const_block {
            line
        } else if let Some(rest) = line.strip_prefix("const ") {
            rest
        } else {
            continue;
        };

        let Some((name, expr)) = line.split_once('=') else {
            continue;
        };
        let name = name.split_whitespace().next().unwrap_or("").trim();
        let Some(value) = resolve_string_expression_without_context(expr.trim(), &values) else {
            continue;
        };
        values.insert(name.to_string(), value);
    }

    values
}

fn resolve_string_expression(expression: &str, context: &ExtractionContext<'_>) -> Option<String> {
    resolve_string_expression_without_context(expression, &context.string_values)
}

fn resolve_string_expression_without_context(
    expression: &str,
    values: &BTreeMap<String, String>,
) -> Option<String> {
    let expression = expression.trim().trim_end_matches(';');
    if let Some(value) = string_literal_arg(expression) {
        return Some(value);
    }
    if let Some(value) = values.get(expression) {
        return Some(value.clone());
    }
    let parts = split_top_level_plus(expression);
    if parts.len() > 1 {
        let mut resolved = String::new();
        for part in parts {
            resolved.push_str(&resolve_string_expression_without_context(part, values)?);
        }
        return Some(resolved);
    }
    None
}

fn split_top_level_plus(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut literal = None;
    for (index, ch) in input.char_indices() {
        if let Some(quote) = literal {
            if ch == quote {
                literal = None;
            }
            continue;
        }
        match ch {
            '"' | '`' => literal = Some(ch),
            '+' => {
                parts.push(input[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(input[start..].trim());
    parts
}

fn string_args_after(source: &str, needle: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut rest = source;

    while let Some(index) = rest.find(needle) {
        let after = &rest[index + needle.len()..];
        if let Some(value) = string_literal_prefix(after) {
            values.push(value);
        }
        rest = &after[after.find(')').map(|end| end + 1).unwrap_or(after.len())..];
    }

    values
}

fn chi_url_param_names(source: &str) -> Vec<String> {
    call_args_after(source, "chi.URLParam(")
        .into_iter()
        .filter_map(|args| {
            split_top_level_args(&args)
                .get(1)
                .and_then(|arg| string_literal_arg(arg))
        })
        .collect()
}

fn local_variable_types(source: &str) -> BTreeMap<String, String> {
    let mut types = BTreeMap::new();

    for line in source.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("var ") {
            let mut tokens = rest.split_whitespace();
            if let (Some(name), Some(go_type)) = (tokens.next(), tokens.next()) {
                types.insert(name.trim_end_matches(',').to_string(), go_type.to_string());
            }
            continue;
        }

        if let Some((name, rhs)) = line.split_once(":=") {
            let name = name.trim();
            let rhs = rhs.trim();
            if let Some(type_name) = rhs.split_once('{').map(|(type_name, _)| type_name.trim()) {
                let type_name = composite_literal_type(type_name);
                if !name.is_empty() && !type_name.is_empty() {
                    types.insert(name.to_string(), type_name.to_string());
                }
            }
        }
    }

    types
}

fn local_variable_types_for_function(
    function: &FunctionDecl,
    go_index: &GoIndex,
    package: Option<&GoPackage>,
) -> BTreeMap<String, String> {
    let mut types = local_variable_types(&function.source);
    let Some(package) = package else {
        return types;
    };
    let package_key = package
        .import_path
        .as_deref()
        .unwrap_or(&function.source_span.file);

    for line in function.source.lines().map(str::trim) {
        let Some((lhs, rhs)) = line.split_once(":=") else {
            continue;
        };
        let Some(variable) = lhs.split(',').next().map(str::trim).filter(|name| {
            !name.is_empty()
                && name.chars().next().is_some_and(is_identifier_start)
                && !types.contains_key(*name)
        }) else {
            continue;
        };
        let Some(call_name) = called_function_name(rhs) else {
            continue;
        };
        let Some(callee) = resolve_called_function(go_index, package_key, &call_name, rhs, &types)
        else {
            continue;
        };
        let Some(return_type) = callee.return_types.first() else {
            continue;
        };
        types.insert(variable.to_string(), return_type.clone());
    }

    types
}

fn resolve_called_function<'a>(
    go_index: &'a GoIndex,
    package_key: &str,
    call_name: &str,
    expression: &str,
    variable_types: &BTreeMap<String, String>,
) -> Option<&'a FunctionDecl> {
    match go_index.resolve_function(package_key, call_name) {
        SymbolResolution::Resolved(function) => Some(function),
        SymbolResolution::Ambiguous | SymbolResolution::Unresolved => {
            resolve_called_function_by_args(go_index, call_name, expression, variable_types)
        }
    }
}

fn resolve_called_function_by_args<'a>(
    go_index: &'a GoIndex,
    call_name: &str,
    expression: &str,
    variable_types: &BTreeMap<String, String>,
) -> Option<&'a FunctionDecl> {
    let args = call_arguments(expression);
    let mut best_score = 0usize;
    let mut best = None;
    let mut tied = false;
    let mut seen = BTreeSet::new();

    for function in go_index
        .packages
        .values()
        .flat_map(|package| package.functions.values())
        .filter(|function| function.name == call_name)
    {
        if !seen.insert((
            function.source_span.file.clone(),
            function.source_span.byte_start,
            function.source_span.byte_end,
        )) {
            continue;
        }
        let score = args
            .iter()
            .enumerate()
            .filter(|(index, arg)| {
                let Some(arg_type) = variable_types.get(arg.trim()) else {
                    return false;
                };
                function
                    .parameter_types
                    .get(*index)
                    .is_some_and(|parameter_type| same_go_type_name(parameter_type, arg_type))
            })
            .count();
        if score == 0 {
            continue;
        }
        if score > best_score {
            best_score = score;
            best = Some(function);
            tied = false;
        } else if score == best_score {
            tied = true;
        }
    }

    (!tied).then_some(best).flatten()
}

fn same_go_type_name(left: &str, right: &str) -> bool {
    left == right
        || left.rsplit('.').next() == Some(right)
        || right.rsplit('.').next() == Some(left)
        || left.rsplit('.').next() == right.rsplit('.').next()
}

fn called_function_name(expression: &str) -> Option<String> {
    let before_args = expression.split_once('(')?.0.trim();
    let name = before_args
        .rsplit('.')
        .next()
        .unwrap_or(before_args)
        .trim()
        .trim_start_matches('&');
    (!name.is_empty() && name.chars().next().is_some_and(is_identifier_start))
        .then(|| name.to_string())
}

fn call_arguments(expression: &str) -> Vec<String> {
    let Some(start) = expression.find('(') else {
        return Vec::new();
    };
    let rest = &expression[start + 1..];
    let mut depth = 0usize;
    let mut end = rest.len();
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => {
                end = index;
                break;
            }
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    split_top_level_args(&rest[..end])
}

fn composite_literal_type(type_name: &str) -> &str {
    type_name.trim().trim_start_matches('&').trim()
}

fn decode_targets(source: &str) -> Vec<String> {
    call_args_after(source, ".Decode(")
        .into_iter()
        .filter_map(|args| {
            let target = args
                .trim()
                .trim_start_matches('&')
                .trim()
                .chars()
                .take_while(|ch| is_identifier_continue(*ch))
                .collect::<String>();
            (!target.is_empty()).then_some(target)
        })
        .collect()
}

fn json_unmarshal_targets(source: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = source;
    let needle = "json.Unmarshal(";

    while let Some(index) = rest.find(needle) {
        let after = &rest[index + needle.len()..];
        let Some(comma) = after.find(',') else {
            break;
        };
        let after_comma = after[comma + 1..].trim_start();
        let Some(after_amp) = after_comma.strip_prefix('&') else {
            rest = &after[comma + 1..];
            continue;
        };
        let target = after_amp
            .chars()
            .take_while(|ch| is_identifier_continue(*ch))
            .collect::<String>();
        if !target.is_empty() {
            targets.push(target);
        }
        rest = &after[after.find(')').map(|end| end + 1).unwrap_or(after.len())..];
    }

    targets
}

fn form_body_fields(source: &str) -> Vec<(String, SchemaRefFact)> {
    let mut fields = BTreeMap::new();

    for needle in [".FormValue(", ".PostFormValue("] {
        for name in string_args_after(source, needle) {
            fields.insert(name, string_schema_ref());
        }
    }

    for name in string_args_after(source, ".FormFile(") {
        fields.insert(
            name,
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "string".to_string(),
                    format: Some("binary".to_string()),
                },
            },
        );
    }

    if source.contains("ParseForm(") || source.contains("ParseMultipartForm(") {
        for (variable, field) in form_map_accesses(source) {
            fields.entry(field).or_insert_with(|| {
                inferred_parameter_schema(source, &variable).unwrap_or_else(string_schema_ref)
            });
        }
    }

    fields
        .into_iter()
        .map(|(name, schema)| {
            (
                name,
                match schema {
                    SchemaRefFact::Inline { schema } => SchemaRefFact::Inline {
                        schema: SchemaFactShape::Constrained {
                            schema: Box::new(schema),
                            constraints: BTreeMap::new(),
                        },
                    },
                    other => other,
                },
            )
        })
        .collect()
}

fn form_map_accesses(source: &str) -> Vec<(String, String)> {
    let mut accesses = Vec::new();
    for line in source.lines().map(str::trim) {
        let Some((variable, rhs)) = line.split_once(":=") else {
            continue;
        };
        for needle in [
            "r.Form.Get(",
            "r.PostForm.Get(",
            ".Form.Get(",
            ".PostForm.Get(",
        ] {
            if rhs.contains(needle)
                && let Some(value) = string_args_after(rhs, needle).first()
            {
                accesses.push((variable.trim().to_string(), value.clone()));
            }
        }
    }
    accesses
}

fn inferred_parameter_schema(source: &str, variable: &str) -> Option<SchemaRefFact> {
    let int_patterns = [
        format!("strconv.Atoi({variable})"),
        format!("strconv.ParseInt({variable},"),
        format!("strconv.ParseUint({variable},"),
    ];
    if int_patterns.iter().any(|pattern| source.contains(pattern)) {
        return Some(SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "integer".to_string(),
                format: Some("int64".to_string()),
            },
        });
    }
    if source.contains(&format!("strconv.ParseBool({variable})")) {
        return Some(SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "boolean".to_string(),
                format: None,
            },
        });
    }
    None
}

fn call_args_after(source: &str, needle: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut rest = source;

    while let Some(index) = rest.find(needle) {
        let after = &rest[index + needle.len()..];
        if let Some((arg, consumed)) = take_balanced_args(after) {
            args.push(arg);
            rest = &after[consumed..];
        } else {
            break;
        }
    }

    args
}

fn take_balanced_args(source: &str) -> Option<(String, usize)> {
    let mut depth = 0usize;
    let mut literal = None;

    for (index, ch) in source.char_indices() {
        if let Some(quote) = literal {
            if ch == '\\' && quote == '"' {
                continue;
            }
            if ch == quote {
                literal = None;
            }
            continue;
        }

        match ch {
            '"' | '`' => literal = Some(ch),
            '(' => depth += 1,
            ')' if depth == 0 => return Some((source[..index].to_string(), index + 1)),
            ')' => depth -= 1,
            _ => {}
        }
    }

    None
}

fn status_expression(expression: &str) -> Option<String> {
    let expression = expression.trim();
    if expression.chars().all(|ch| ch.is_ascii_digit()) {
        return Some(expression.to_string());
    }

    let status = match expression {
        "http.StatusOK" => "200",
        "http.StatusCreated" => "201",
        "http.StatusAccepted" => "202",
        "http.StatusNoContent" => "204",
        "http.StatusMovedPermanently" => "301",
        "http.StatusFound" => "302",
        "http.StatusSeeOther" => "303",
        "http.StatusTemporaryRedirect" => "307",
        "http.StatusPermanentRedirect" => "308",
        "http.StatusBadRequest" => "400",
        "http.StatusUnauthorized" => "401",
        "http.StatusForbidden" => "403",
        "http.StatusNotFound" => "404",
        "http.StatusInternalServerError" => "500",
        "http.StatusNotImplemented" => "501",
        "http.StatusServiceUnavailable" => "503",
        _ => return None,
    };

    Some(status.to_string())
}

fn response_description(status: &str) -> String {
    match status {
        "200" => "OK",
        "201" => "Created",
        "202" => "Accepted",
        "204" => "No Content",
        "301" => "Moved Permanently",
        "302" => "Found",
        "303" => "See Other",
        "307" => "Temporary Redirect",
        "308" => "Permanent Redirect",
        "400" => "Bad Request",
        "401" => "Unauthorized",
        "403" => "Forbidden",
        "404" => "Not Found",
        "500" => "Internal Server Error",
        "501" => "Not Implemented",
        "503" => "Service Unavailable",
        _ => "Response",
    }
    .to_string()
}

fn string_literal_prefix(source: &str) -> Option<String> {
    let source = source.trim_start();
    if !source.starts_with('"') {
        return None;
    }
    let mut escaped = false;
    for (index, ch) in source[1..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            return serde_json::from_str(&source[..index + 2]).ok();
        }
    }
    None
}

#[derive(Debug)]
struct CallChain {
    receiver: String,
    calls: Vec<CallSegment>,
}

impl CallChain {
    fn call(&self, name: &str) -> Option<&CallSegment> {
        self.calls.iter().find(|call| call.name == name)
    }

    fn has_call(&self, name: &str) -> bool {
        self.call(name).is_some()
    }
}

#[derive(Debug)]
struct CallSegment {
    name: String,
    args: Vec<String>,
}

fn parse_call_chain(input: &str) -> Option<CallChain> {
    let chars = strip_ws_outside_literals(input);
    let mut parser = ChainParser::new(&chars);
    parser.parse()
}

struct ChainParser<'a> {
    input: &'a str,
    index: usize,
}

impl<'a> ChainParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, index: 0 }
    }

    fn parse(&mut self) -> Option<CallChain> {
        let receiver = self.parse_identifier()?.to_string();
        let mut calls = Vec::new();

        while self.consume('.') {
            let name = self.parse_identifier()?.to_string();
            if !self.consume('(') {
                return None;
            }
            let args = self.parse_argument_list()?;
            calls.push(CallSegment { name, args });
        }

        (!calls.is_empty()).then_some(CallChain { receiver, calls })
    }

    fn parse_identifier(&mut self) -> Option<&'a str> {
        let start = self.index;
        let mut iter = self.input[self.index..].char_indices();
        let (_, first) = iter.next()?;
        if !is_identifier_start(first) {
            return None;
        }
        self.index += first.len_utf8();

        while let Some(ch) = self.peek() {
            if !is_identifier_continue(ch) {
                break;
            }
            self.index += ch.len_utf8();
        }

        Some(&self.input[start..self.index])
    }

    fn parse_argument_list(&mut self) -> Option<Vec<String>> {
        let start = self.index;
        let mut depth = 0usize;
        let mut literal = None;

        while let Some(ch) = self.peek() {
            self.index += ch.len_utf8();

            if let Some(quote) = literal {
                if ch == '\\' && quote == '"' {
                    if let Some(next) = self.peek() {
                        self.index += next.len_utf8();
                    }
                    continue;
                }
                if ch == quote {
                    literal = None;
                }
                continue;
            }

            match ch {
                '"' | '`' => literal = Some(ch),
                '(' => depth += 1,
                ')' if depth == 0 => {
                    let raw_args = &self.input[start..self.index - 1];
                    return Some(split_top_level_args(raw_args));
                }
                ')' => depth -= 1,
                _ => {}
            }
        }

        None
    }

    fn consume(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.index += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.index..].chars().next()
    }
}

fn strip_ws_outside_literals(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars();
    let mut literal = None;

    while let Some(ch) = chars.next() {
        if let Some(quote) = literal {
            output.push(ch);
            if ch == '\\' && quote == '"' {
                if let Some(next) = chars.next() {
                    output.push(next);
                }
                continue;
            }
            if ch == quote {
                literal = None;
            }
            continue;
        }

        match ch {
            '"' | '`' => {
                literal = Some(ch);
                output.push(ch);
            }
            ch if ch.is_whitespace() => {}
            _ => output.push(ch),
        }
    }

    output
}

fn split_top_level_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut literal = None;
    let mut index = 0usize;

    while index < input.len() {
        let ch = input[index..].chars().next().expect("index is in bounds");
        index += ch.len_utf8();

        if let Some(quote) = literal {
            if ch == '\\' && quote == '"' {
                if let Some(next) = input[index..].chars().next() {
                    index += next.len_utf8();
                }
                continue;
            }
            if ch == quote {
                literal = None;
            }
            continue;
        }

        match ch {
            '"' | '`' => literal = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(input[start..index - 1].trim().to_string());
                start = index;
            }
            _ => {}
        }
    }

    let tail = input[start..].trim();
    if !tail.is_empty() {
        args.push(tail.to_string());
    }

    args
}

fn split_assignment(input: &str) -> Option<(&str, &str)> {
    input
        .split_once(":=")
        .or_else(|| input.split_once('='))
        .map(|(left, right)| (left.trim(), right.trim()))
}

fn first_identifier(input: &str) -> Option<&str> {
    input
        .split(',')
        .next()
        .map(str::trim)
        .filter(|value| value.chars().next().is_some_and(is_identifier_start))
}

fn identifier_arg(input: &str) -> Option<&str> {
    let input = input.trim();
    input
        .chars()
        .all(is_identifier_continue)
        .then_some(input)
        .filter(|value| value.chars().next().is_some_and(is_identifier_start))
}

fn qualified_identifier_arg(input: &str) -> Option<&str> {
    let input = input.trim();
    let mut parts = input.split('.');
    let first = parts.next()?;
    identifier_arg(first)?;
    let mut saw_dot = false;
    for part in parts {
        saw_dot = true;
        identifier_arg(part)?;
    }
    saw_dot.then_some(input)
}

fn middleware_arg(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let candidate = trimmed
        .split_once('(')
        .map(|(name, _)| name)
        .unwrap_or(trimmed)
        .trim();
    identifier_arg(candidate).or_else(|| qualified_identifier_arg(candidate))?;
    if trimmed.contains('(') {
        Some(trimmed.to_string())
    } else {
        Some(candidate.to_string())
    }
}

fn stable_suffix(input: &str) -> String {
    let hash = input.bytes().fold(0u64, |hash, byte| {
        hash.wrapping_mul(1099511628211).wrapping_add(byte as u64)
    });
    format!("{hash:016x}")
}

fn string_literal_arg(input: &str) -> Option<String> {
    let input = input.trim();

    if input.starts_with('"') && input.ends_with('"') {
        serde_json::from_str(input).ok()
    } else if input.starts_with('`') && input.ends_with('`') {
        Some(input[1..input.len() - 1].to_string())
    } else {
        None
    }
}

fn join_paths(prefix: &str, path: &str) -> String {
    let prefix = prefix.trim_end_matches('/');
    let path = path.trim_start_matches('/');

    match (prefix.is_empty(), path.is_empty()) {
        (true, true) => "/".to_string(),
        (true, false) => format!("/{path}"),
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}/{path}"),
    }
}

fn is_identifier_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

fn is_identifier_continue(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chained_chi_calls() {
        let chain = parse_call_chain(r#"admin.With(requireAdmin).Get("/metrics", metrics)"#)
            .expect("valid chain");

        assert_eq!(chain.receiver, "admin");
        assert_eq!(chain.call("With").unwrap().args, vec!["requireAdmin"]);
        assert_eq!(
            chain.call("Get").unwrap().args.first().map(String::as_str),
            Some(r#""/metrics""#)
        );
    }

    #[test]
    fn joins_group_prefixes() {
        assert_eq!(join_paths("/projects", "/"), "/projects");
        assert_eq!(
            join_paths("/projects", "/{projectID}"),
            "/projects/{projectID}"
        );
        assert_eq!(join_paths("", "/health"), "/health");
    }

    #[test]
    fn extracts_url_param_names() {
        assert_eq!(
            chi_url_param_names(r#"id := chi.URLParam(r, "projectID")"#),
            vec!["projectID".to_string()]
        );
    }
}
