use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, DescriptionFact, ExtractionFact, MiddlewareFact, ParameterFact,
        ParameterLocation, RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaFact, SchemaFactShape, SchemaPropertyFact,
        SchemaRefFact, SecurityFact, SecuritySchemeFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "rust/axum";

/// Method-router constructor functions recognized inside `route(path, ...)`.
/// `any` is recognized but intentionally not expanded; it emits a diagnostic.
const METHOD_FUNCTIONS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "options", "head", "any",
];

/// Extractors that never carry custom authorization semantics; tuple-pattern
/// parameters typed with anything else surface as `extractor:<Type>` route
/// constraints.
const KNOWN_EXTRACTORS: &[&str] = &[
    "Path",
    "Query",
    "Json",
    "Form",
    "State",
    "HeaderMap",
    "TypedHeader",
    "Multipart",
    "Option",
];

pub struct AxumAdapter;

impl FrameworkAdapter for AxumAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::Rust
    }
    fn framework(&self) -> &'static str {
        "axum"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::Rust && uses_axum(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let rust_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::Rust)
            .collect();

        let structs = collect_structs(&rust_files);
        let mut ordered_structs: Vec<&StructDef> = structs.values().collect();
        ordered_structs.sort_by(|a, b| {
            (&a.file.source_file.relative_path, a.decl_node.start_byte())
                .cmp(&(&b.file.source_file.relative_path, b.decl_node.start_byte()))
        });
        let handlers = collect_handlers(&rust_files);
        let mut allocator = FactIdAllocator::new(facts.len());

        for file in &rust_files {
            if !uses_axum(&file.source) {
                continue;
            }
            extract_file(
                file,
                &structs,
                &handlers,
                &mut allocator,
                facts,
                diagnostics,
            );
        }

        emit_struct_schemas(&ordered_structs, &structs, &mut allocator, facts);
    }
}

fn uses_axum(source: &str) -> bool {
    source.contains("use axum") || source.contains("axum::")
}

// ---------------------------------------------------------------------------
// Local type + handler indexes
// ---------------------------------------------------------------------------

struct StructFieldDef<'a> {
    name: String,
    ty: Node<'a>,
    decl_node: Node<'a>,
}

struct StructDef<'a> {
    file: &'a ParsedFile,
    name: String,
    decl_node: Node<'a>,
    fields: Vec<StructFieldDef<'a>>,
}

struct HandlerDef<'a> {
    file: &'a ParsedFile,
    node: Node<'a>,
}

type StructRegistry<'a> = BTreeMap<String, StructDef<'a>>;

fn collect_structs<'a>(files: &[&'a ParsedFile]) -> StructRegistry<'a> {
    let mut registry: StructRegistry = BTreeMap::new();
    for file in files {
        let source = &file.source;
        let mut found: Vec<StructDef> = Vec::new();
        for_each_node(file, |node| {
            if node.kind() != "struct_item" {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let Some(body) = node.child_by_field_name("body") else {
                return;
            };
            if body.kind() != "field_declaration_list" {
                return;
            }
            let mut fields = Vec::new();
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if child.kind() != "field_declaration" {
                    continue;
                }
                let Some(field_name) = child.child_by_field_name("name") else {
                    continue;
                };
                let Some(field_type) = child.child_by_field_name("type") else {
                    continue;
                };
                fields.push(StructFieldDef {
                    name: node_text(source, field_name).to_string(),
                    ty: field_type,
                    decl_node: child,
                });
            }
            found.push(StructDef {
                file,
                name: node_text(source, name_node).to_string(),
                decl_node: node,
                fields,
            });
        });
        for def in found {
            registry.insert(def.name.clone(), def);
        }
    }
    registry
}

fn collect_handlers<'a>(files: &[&'a ParsedFile]) -> BTreeMap<String, HandlerDef<'a>> {
    let mut handlers = BTreeMap::new();
    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() != "function_item" {
                return;
            }
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            handlers
                .entry(node_text(source, name_node).to_string())
                .or_insert_with(|| HandlerDef { file, node });
        });
    }
    handlers
}

// ---------------------------------------------------------------------------
// Per-file route extraction
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    path: String,
    router_var: Option<String>,
    handler: String,
    decl_node: Node<'a>,
}

struct NestEdge {
    owner: String,
    prefix: String,
    target: String,
}

struct LayerEvidence {
    name: String,
    span: SourceSpan,
    byte: usize,
}

fn extract_file<'a>(
    file: &'a ParsedFile,
    structs: &StructRegistry<'_>,
    handlers: &BTreeMap<String, HandlerDef<'a>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let (router_vars, router_spans) = collect_router_variables(file);

    let mut routes: Vec<DetectedRoute> = Vec::new();
    let mut nest_edges: Vec<NestEdge> = Vec::new();
    let mut layers: BTreeMap<String, Vec<LayerEvidence>> = BTreeMap::new();

    for_each_node(file, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() != "field_expression" {
            return;
        }
        let Some(field) = function.child_by_field_name("field") else {
            return;
        };
        if field.kind() != "field_identifier" {
            return;
        }
        let receiver = match function.child_by_field_name("value") {
            Some(r) => r,
            None => return,
        };
        let owner = match chain_root(receiver, source) {
            ChainRoot::RouterNew => owner_for_node(&router_spans, node),
            ChainRoot::Variable(name) if router_vars.contains(name) => Some(name.to_string()),
            _ => return,
        };

        match node_text(source, field) {
            "route" => collect_route_calls(node, owner, &rel, source, &mut routes, diagnostics),
            "nest" => collect_nest_edge(
                node,
                owner,
                &rel,
                source,
                &router_vars,
                &mut nest_edges,
                diagnostics,
            ),
            "layer" | "route_layer" => collect_layer_evidence(node, owner, source, &mut layers),
            _ => {}
        }
    });

    for evidence in layers.values_mut() {
        evidence.sort_by_key(|entry| entry.byte);
    }

    // Compose prefixes through nest chains until stable.
    let mut prefixes: BTreeMap<String, String> = router_vars
        .iter()
        .map(|v| (v.clone(), String::new()))
        .collect();
    for _ in 0..16 {
        let mut changed = false;
        for edge in &nest_edges {
            let base = prefixes.get(&edge.owner).cloned().unwrap_or_default();
            let composed = join_paths(&base, &edge.prefix);
            if prefixes.get(&edge.target) != Some(&composed) {
                prefixes.insert(edge.target.clone(), composed);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    routes.sort_by_key(|r| r.decl_node.start_byte());

    for route in routes {
        let prefix = route
            .router_var
            .as_deref()
            .and_then(|var| prefixes.get(var).cloned())
            .unwrap_or_default();
        let full_path = join_paths(&prefix, &route.path);

        let id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: route.method.clone(),
            path: full_path,
            handler: route.handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "axum_route"),
            extraction_reason: "axum_route".to_string(),
        }));

        if let Some(handler_for_route) = handlers.get(&route.handler) {
            emit_handler_facts(&route, &id, handler_for_route, structs, allocator, facts);
        }

        if let Some(var) = &route.router_var
            && let Some(evidence) = layers.get(var)
        {
            for (order, entry) in evidence.iter().enumerate() {
                facts.push(ExtractionFact::Middleware(MiddlewareFact {
                    schema_version: 1,
                    id: allocator.next_id("middleware"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: id.clone(),
                    router: var.clone(),
                    middleware: entry.name.clone(),
                    order,
                    confidence: Confidence::Inferred,
                    source_span: entry.span.clone(),
                    extraction_reason: "axum_router_layer".to_string(),
                }));
            }
        }
    }
}

/// Records every `let <name> = ... Router::new() ...` binding as a router
/// variable. Bindings with an explicit `Router` type annotation are accepted
/// even when the initializer does not literally contain `Router::new()`.
fn collect_router_variables(file: &ParsedFile) -> (BTreeSet<String>, Vec<(usize, usize, String)>) {
    let source = &file.source;
    let mut vars = BTreeSet::new();
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    for_each_node(file, |node| {
        if node.kind() != "let_declaration" {
            return;
        }
        let pattern = node.child_by_field_name("pattern");
        let value = node.child_by_field_name("value");
        let ty = node.child_by_field_name("type");
        let Some(pattern) = pattern else {
            return;
        };
        if pattern.kind() != "identifier" {
            return;
        }
        let contains_new = value.is_some_and(|v| contains_router_new(v, source));
        let typed_router = ty.is_some_and(|t| node_text(source, t).contains("Router"));
        if contains_new || typed_router {
            let name = node_text(source, pattern).to_string();
            if let Some(value) = value {
                spans.push((value.start_byte(), value.end_byte(), name.clone()));
            }
            vars.insert(name);
        }
    });
    (vars, spans)
}

/// Finds the innermost router `let` binding whose initializer contains `node`,
/// so chains rooted at an inline `Router::new()` still resolve to the variable
/// they are assigned to.
fn owner_for_node(spans: &[(usize, usize, String)], node: Node<'_>) -> Option<String> {
    spans
        .iter()
        .filter(|(start, end, _)| *start <= node.start_byte() && node.end_byte() <= *end)
        .min_by_key(|(start, end, _)| end - start)
        .map(|(_, _, name)| name.clone())
}

enum ChainRoot<'a> {
    RouterNew,
    Variable(&'a str),
    Unknown,
}

/// Resolves the leftmost root of a method-chain receiver expression:
/// `Router::new()`, a variable identifier, or something unrecognized.
fn chain_root<'a>(node: Node<'a>, source: &'a str) -> ChainRoot<'a> {
    match node.kind() {
        "call_expression" => {
            let Some(function) = node.child_by_field_name("function") else {
                return ChainRoot::Unknown;
            };
            match function.kind() {
                "scoped_identifier" => {
                    if node_text(source, function) == "Router::new" {
                        ChainRoot::RouterNew
                    } else {
                        ChainRoot::Unknown
                    }
                }
                "field_expression" => match function.child_by_field_name("value") {
                    Some(object) => chain_root(object, source),
                    None => ChainRoot::Unknown,
                },
                _ => ChainRoot::Unknown,
            }
        }
        "identifier" => ChainRoot::Variable(node_text(source, node)),
        "parenthesized_expression" => match named_children(node).into_iter().next() {
            Some(inner) => chain_root(inner, source),
            None => ChainRoot::Unknown,
        },
        _ => ChainRoot::Unknown,
    }
}

fn contains_router_new(node: Node<'_>, source: &str) -> bool {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "call_expression"
            && current.child_by_field_name("function").is_some_and(|f| {
                f.kind() == "scoped_identifier" && node_text(source, f) == "Router::new"
            })
        {
            return true;
        }
        let count = current.child_count();
        for i in 0..count {
            if let Some(child) = current.child(i as u32) {
                stack.push(child);
            }
        }
    }
    false
}

fn collect_route_calls<'a>(
    node: Node<'a>,
    owner: Option<String>,
    rel: &str,
    source: &'a str,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(arguments) = node.child_by_field_name("arguments") else {
        return;
    };
    let args = named_children(arguments);
    let (Some(path_arg), Some(method_router)) = (args.first().copied(), args.get(1).copied())
    else {
        return;
    };

    let raw_path =
        match path_arg.kind() {
            "string_literal" => string_content(path_arg, source),
            _ => {
                diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_AXUM_DYNAMIC_PATH",
                "Axum dynamic (non-literal) route path is not supported; the route was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(rel.to_string(), path_arg, "axum_dynamic_path")),
            ));
                return;
            }
        };
    let Some(raw_path) = raw_path else {
        return;
    };
    let path = normalize_axum_path(&raw_path);

    for entry in parse_method_router(method_router, source) {
        match entry {
            MethodRouterEntry::Any(any_node) => {
                diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_AXUM_ANY_METHOD",
                    "Axum `any` matches every HTTP method and is not expanded; the route was skipped.",
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        rel.to_string(),
                        any_node,
                        "axum_any_method",
                    )),
                ));
            }
            MethodRouterEntry::Method(name, call_node) => {
                let handler = method_router_handler(call_node, source)
                    .unwrap_or_else(|| anonymous_handler_name(name, &path));
                routes.push(DetectedRoute {
                    method: name.to_ascii_uppercase(),
                    path: path.clone(),
                    router_var: owner.clone(),
                    handler,
                    decl_node: node,
                });
            }
        }
    }
}

fn collect_nest_edge(
    node: Node<'_>,
    owner: Option<String>,
    rel: &str,
    source: &str,
    router_vars: &BTreeSet<String>,
    edges: &mut Vec<NestEdge>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(arguments) = node.child_by_field_name("arguments") else {
        return;
    };
    let args = named_children(arguments);
    let (Some(prefix_arg), Some(target_arg)) = (args.first().copied(), args.get(1).copied()) else {
        return;
    };
    let Some(owner) = owner else {
        return;
    };
    let prefix = match prefix_arg.kind() {
        "string_literal" => string_content(prefix_arg, source),
        _ => {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_AXUM_DYNAMIC_PATH",
                "Axum dynamic (non-literal) nest prefix is not supported; the nested router was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(rel.to_string(), prefix_arg, "axum_dynamic_path")),
            ));
            return;
        }
    };
    let Some(prefix) = prefix else {
        return;
    };
    if target_arg.kind() != "identifier" {
        return;
    }
    let target = node_text(source, target_arg).to_string();
    if !router_vars.contains(&target) {
        diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_AXUM_UNRESOLVED_NEST",
            format!(
                "Axum nest target `{target}` is not a router variable defined in this file; \
                 its routes could not be composed."
            ),
            Some(ADAPTER_ID.to_string()),
            Some(SourceSpan::from_node(
                rel.to_string(),
                target_arg,
                "axum_unresolved_nest",
            )),
        ));
        return;
    }
    edges.push(NestEdge {
        owner,
        prefix,
        target,
    });
}

fn collect_layer_evidence(
    node: Node<'_>,
    owner: Option<String>,
    source: &str,
    layers: &mut BTreeMap<String, Vec<LayerEvidence>>,
) {
    let Some(owner) = owner else {
        return;
    };
    let Some(arguments) = node.child_by_field_name("arguments") else {
        return;
    };
    let Some(arg) = named_children(arguments).into_iter().next() else {
        return;
    };
    let name = match arg.kind() {
        "identifier" | "call_expression" => node_text(source, arg).to_string(),
        _ => return,
    };
    let byte = arg.start_byte();
    let span = SourceSpan::from_node(String::new(), arg, "axum_router_layer");
    layers
        .entry(owner)
        .or_default()
        .push(LayerEvidence { name, span, byte });
}

enum MethodRouterEntry<'a> {
    Method(&'a str, Node<'a>),
    Any(Node<'a>),
}

/// Walks a method-router expression such as `get(h).post(h2)` and returns one
/// entry per recognized method-router constructor, outermost first.
fn parse_method_router<'a>(node: Node<'a>, source: &'a str) -> Vec<MethodRouterEntry<'a>> {
    let mut entries = Vec::new();
    let mut current = node;
    #[allow(clippy::while_let_loop)]
    loop {
        match current.kind() {
            "call_expression" => {
                let Some(function) = current.child_by_field_name("function") else {
                    break;
                };
                match function.kind() {
                    "identifier" => {
                        let name = node_text(source, function);
                        if METHOD_FUNCTIONS.contains(&name) {
                            entries.push(match name {
                                "any" => MethodRouterEntry::Any(current),
                                _ => MethodRouterEntry::Method(name, current),
                            });
                        }
                        break;
                    }
                    "scoped_identifier" => {
                        // Fully-qualified constructors such as
                        // `axum::routing::post(handler)`; only the last path
                        // segment decides whether this is a method router.
                        let name = node_text(source, function)
                            .rsplit("::")
                            .next()
                            .unwrap_or_default();
                        if METHOD_FUNCTIONS.contains(&name) {
                            entries.push(match name {
                                "any" => MethodRouterEntry::Any(current),
                                _ => MethodRouterEntry::Method(name, current),
                            });
                        }
                        break;
                    }
                    "field_expression" => {
                        let Some(field) = function.child_by_field_name("field") else {
                            break;
                        };
                        if field.kind() != "field_identifier" {
                            break;
                        }
                        let name = node_text(source, field);
                        if METHOD_FUNCTIONS.contains(&name) {
                            entries.push(match name {
                                "any" => MethodRouterEntry::Any(current),
                                _ => MethodRouterEntry::Method(name, current),
                            });
                            match function.child_by_field_name("value") {
                                Some(next) => current = next,
                                None => break,
                            }
                        } else {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            _ => break,
        }
    }
    entries
}

fn method_router_handler<'a>(call: Node<'a>, source: &'a str) -> Option<String> {
    let arguments = call.child_by_field_name("arguments")?;
    let first = named_children(arguments).into_iter().next()?;
    match first.kind() {
        "identifier" => Some(node_text(source, first).to_string()),
        "scoped_identifier" | "field_expression" => Some(
            node_text(source, first)
                .rsplit("::")
                .next()
                .unwrap_or_default()
                .to_string(),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Handler sub-fact extraction (params, body, response)
// ---------------------------------------------------------------------------

enum ExtractorKind {
    Path,
    Query,
    Json,
    Form,
    HeaderMap,
    TypedHeader,
    Multipart,
    State,
    Other,
}

struct Extractor<'a> {
    kind: ExtractorKind,
    binding: Option<String>,
    tuple_pattern: bool,
    ty: Node<'a>,
    param_node: Node<'a>,
}

fn parse_extractors<'a>(function_node: Node<'a>, source: &'a str) -> Vec<Extractor<'a>> {
    let Some(parameters) = function_node.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut extractors = Vec::new();
    let mut cursor = parameters.walk();
    for parameter in parameters.children(&mut cursor) {
        if parameter.kind() != "parameter" {
            continue;
        }
        let named = named_children(parameter);
        let (Some(pattern), Some(ty)) = (named.first().copied(), named.last().copied()) else {
            continue;
        };
        let tuple_pattern = pattern.kind() == "tuple_struct_pattern";
        let (kind, binding) = match pattern.kind() {
            "tuple_struct_pattern" => {
                let children = named_children(pattern);
                let Some(head) = children.first() else {
                    continue;
                };
                if head.kind() != "identifier" {
                    continue;
                }
                let name = node_text(source, *head);
                let inner = children
                    .iter()
                    .skip(1)
                    .find(|c| c.kind() == "identifier")
                    .map(|c| node_text(source, *c).to_string());
                (extractor_kind_from_name(name), inner)
            }
            "identifier" => {
                let type_name = type_head_name(ty, source).unwrap_or_default();
                (
                    match type_name {
                        "HeaderMap" => ExtractorKind::HeaderMap,
                        "Multipart" => ExtractorKind::Multipart,
                        _ => ExtractorKind::Other,
                    },
                    Some(node_text(source, pattern).to_string()),
                )
            }
            _ => continue,
        };
        extractors.push(Extractor {
            kind,
            binding,
            tuple_pattern,
            ty,
            param_node: parameter,
        });
    }
    extractors
}

fn extractor_kind_from_name(name: &str) -> ExtractorKind {
    match name {
        "Path" => ExtractorKind::Path,
        "Query" => ExtractorKind::Query,
        "Json" => ExtractorKind::Json,
        "Form" => ExtractorKind::Form,
        "TypedHeader" => ExtractorKind::TypedHeader,
        "State" => ExtractorKind::State,
        _ => ExtractorKind::Other,
    }
}

/// True for `Authorization<Bearer>` / `headers::Authorization<Bearer>` inner
/// types of a `TypedHeader<T>` extractor.
fn is_bearer_authorization(inner: Node<'_>, source: &str) -> bool {
    if type_head_name(inner, source) != Some("Authorization") {
        return false;
    }
    generic_type_argument(inner).and_then(|argument| type_head_name(argument, source))
        == Some("Bearer")
}

/// `RequestId` -> `request-id`; also normalizes snake_case field names so
/// `trace_id` becomes the HTTP-style `trace-id`.
fn header_name_from_field(field: &str) -> String {
    kebab_case(&field.replace('_', "-"))
}

fn emit_handler_facts<'a>(
    route: &DetectedRoute<'a>,
    route_id: &str,
    handler: &HandlerDef<'a>,
    structs: &StructRegistry<'a>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let file = handler.file;
    let source = &file.source;
    let handler_rel = file.source_file.relative_path.clone();
    let function_node = handler.node;

    // Handler doc comments become the operation description.
    if let Some((text, doc_node)) = doc_comment_text(function_node, source) {
        facts.push(ExtractionFact::Description(DescriptionFact {
            schema_version: 1,
            id: allocator.next_id("description"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            text,
            source_span: SourceSpan::from_node(handler_rel.clone(), doc_node, "axum_doc_comment"),
            extraction_reason: "axum_doc_comment".to_string(),
        }));
    }

    let extractors = parse_extractors(function_node, source);
    let tokens = path_tokens(&route.path);

    // Custom tuple extractors (e.g. `Admin(user): Admin`) surface as
    // machine-readable matcher constraints so RBAC signals survive into the
    // rendered route constraints.
    for extractor in extractors.iter().filter(|entry| entry.tuple_pattern) {
        if !matches!(extractor.kind, ExtractorKind::Other) {
            continue;
        }
        let Some(type_name) = type_head_name(extractor.ty, source) else {
            continue;
        };
        if KNOWN_EXTRACTORS.contains(&type_name) {
            continue;
        }
        facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
            schema_version: 1,
            id: allocator.next_id("route-constraint"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            constraint: RouteConstraintKind::CustomMatcher {
                name: format!("extractor:{type_name}"),
            },
            confidence: Confidence::Partial,
            source_span: SourceSpan::from_node(
                handler_rel.clone(),
                extractor.param_node,
                "axum_custom_extractor",
            ),
            extraction_reason: "axum_custom_extractor".to_string(),
        }));
    }

    // Path parameters typed through `Path<T>` / `Path<(A, B)>` extractors.
    if let Some(path_extractor) = extractors
        .iter()
        .find(|e| matches!(e.kind, ExtractorKind::Path))
    {
        let types = path_extractor_types(path_extractor.ty);
        if types.len() == tokens.len() {
            for (token, ty) in tokens.iter().zip(types) {
                facts.push(ExtractionFact::Parameter(ParameterFact {
                    schema_version: 1,
                    id: allocator.next_id("parameter"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    name: token.clone(),
                    location: ParameterLocation::Path,
                    required: true,
                    schema: schema_ref_for_type(ty, structs, source),
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        handler_rel.clone(),
                        path_extractor.param_node,
                        "axum_path_extractor",
                    ),
                    extraction_reason: "axum_path_extractor".to_string(),
                }));
            }
        }
    }

    // Query, body, and header extractors.
    for extractor in &extractors {
        match extractor.kind {
            ExtractorKind::Query => {
                let Some(inner) = generic_type_argument(extractor.ty) else {
                    continue;
                };
                let Some(name) = type_head_name(inner, source) else {
                    continue;
                };
                let Some(def) = structs.get(name) else {
                    continue;
                };
                let def_source = &def.file.source;
                let def_rel = def.file.source_file.relative_path.clone();
                for field in &def.fields {
                    if is_serde_skipped(field.decl_node, def_source) {
                        continue;
                    }
                    facts.push(ExtractionFact::Parameter(ParameterFact {
                        schema_version: 1,
                        id: allocator.next_id("parameter"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        handler: route.handler.clone(),
                        name: serialized_field_name(
                            field.decl_node,
                            def.decl_node,
                            def_source,
                            &field.name,
                        ),
                        location: ParameterLocation::Query,
                        required: !is_option_type(field.ty, def_source),
                        schema: schema_ref_for_type(field.ty, structs, def_source),
                        confidence: Confidence::Exact,
                        source_span: SourceSpan::from_node(
                            def_rel.clone(),
                            field.decl_node,
                            "axum_query_field",
                        ),
                        extraction_reason: "axum_query_field".to_string(),
                    }));
                }
            }
            ExtractorKind::Json | ExtractorKind::Form => {
                let (media_type, reason) = if matches!(extractor.kind, ExtractorKind::Json) {
                    ("application/json", "axum_json_extractor")
                } else {
                    ("application/x-www-form-urlencoded", "axum_form_extractor")
                };
                let schema = generic_type_argument(extractor.ty)
                    .and_then(|inner| type_head_name(inner, source))
                    .map(|name| {
                        if structs.contains_key(name) {
                            SchemaRefFact::Ref {
                                name: name.to_string(),
                            }
                        } else {
                            SchemaRefFact::Unknown
                        }
                    })
                    .unwrap_or(SchemaRefFact::Unknown);
                facts.push(ExtractionFact::RequestBody(RequestBodyFact {
                    schema_version: 1,
                    id: allocator.next_id("request-body"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    media_type: media_type.to_string(),
                    schema,
                    required: true,
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        handler_rel.clone(),
                        extractor.param_node,
                        reason,
                    ),
                    extraction_reason: reason.to_string(),
                }));
            }
            ExtractorKind::TypedHeader => {
                let Some(inner) = generic_type_argument(extractor.ty) else {
                    continue;
                };
                if is_bearer_authorization(inner, source) {
                    facts.push(ExtractionFact::Security(SecurityFact {
                        schema_version: 1,
                        id: allocator.next_id("security"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        scheme_name: "bearerAuth".to_string(),
                        scheme: SecuritySchemeFact::Http {
                            scheme: "bearer".to_string(),
                            bearer_format: None,
                        },
                        metadata: None,
                        confidence: Confidence::Exact,
                        source_span: SourceSpan::from_node(
                            handler_rel.clone(),
                            extractor.param_node,
                            "axum_typed_header_bearer",
                        ),
                        extraction_reason: "axum_typed_header_bearer".to_string(),
                    }));
                    continue;
                }
                let Some(name) = type_head_name(inner, source) else {
                    continue;
                };
                if let Some(def) = structs.get(name) {
                    let def_source = &def.file.source;
                    let def_rel = def.file.source_file.relative_path.clone();
                    for field in &def.fields {
                        facts.push(ExtractionFact::Parameter(ParameterFact {
                            schema_version: 1,
                            id: allocator.next_id("parameter"),
                            adapter_id: ADAPTER_ID.to_string(),
                            route_id: route_id.to_string(),
                            handler: route.handler.clone(),
                            name: header_name_from_field(&field.name),
                            location: ParameterLocation::Header,
                            required: !is_option_type(field.ty, def_source),
                            schema: schema_ref_for_type(field.ty, structs, def_source),
                            confidence: Confidence::Exact,
                            source_span: SourceSpan::from_node(
                                def_rel.clone(),
                                field.decl_node,
                                "axum_typed_header_field",
                            ),
                            extraction_reason: "axum_typed_header_field".to_string(),
                        }));
                    }
                    continue;
                }
                facts.push(ExtractionFact::Parameter(ParameterFact {
                    schema_version: 1,
                    id: allocator.next_id("parameter"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    name: kebab_case(name),
                    location: ParameterLocation::Header,
                    required: true,
                    schema: string_schema_ref(),
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        handler_rel.clone(),
                        extractor.param_node,
                        "axum_typed_header_extractor",
                    ),
                    extraction_reason: "axum_typed_header_extractor".to_string(),
                }));
            }
            ExtractorKind::HeaderMap => {
                let Some(binding) = &extractor.binding else {
                    continue;
                };
                for (header_name, call_node) in header_map_reads(function_node, binding, source) {
                    facts.push(ExtractionFact::Parameter(ParameterFact {
                        schema_version: 1,
                        id: allocator.next_id("parameter"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        handler: route.handler.clone(),
                        name: header_name,
                        location: ParameterLocation::Header,
                        required: false,
                        schema: string_schema_ref(),
                        confidence: Confidence::Inferred,
                        source_span: SourceSpan::from_node(
                            handler_rel.clone(),
                            call_node,
                            "axum_header_map_access",
                        ),
                        extraction_reason: "axum_header_map_access".to_string(),
                    }));
                }
            }
            ExtractorKind::Path | ExtractorKind::State | ExtractorKind::Other => {}
            ExtractorKind::Multipart => {
                facts.push(ExtractionFact::RequestBody(RequestBodyFact {
                    schema_version: 1,
                    id: allocator.next_id("request-body"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: route.handler.clone(),
                    media_type: "multipart/form-data".to_string(),
                    schema: SchemaRefFact::Unknown,
                    required: true,
                    confidence: Confidence::Exact,
                    source_span: SourceSpan::from_node(
                        handler_rel.clone(),
                        extractor.param_node,
                        "axum_multipart_extractor",
                    ),
                    extraction_reason: "axum_multipart_extractor".to_string(),
                }));
            }
        }
    }

    // Response inferred from the return type.
    if let Some(return_type) = function_node.child_by_field_name("return_type") {
        let headers = response_header_inserts(function_node, source)
            .into_iter()
            .map(|(name, node)| ResponseHeaderFact {
                name,
                value: None,
                source_span: SourceSpan::from_node(
                    handler_rel.clone(),
                    node,
                    "axum_response_header_insert",
                ),
            })
            .collect::<Vec<_>>();
        for analysis in analyze_return_type(return_type, structs, source, function_node) {
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: route.handler.clone(),
                status: analysis.status,
                description: String::new(),
                media_type: analysis.media_type,
                schema: analysis.schema,
                headers: headers.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    handler_rel.clone(),
                    return_type,
                    "axum_return_type",
                ),
                extraction_reason: "axum_return_type".to_string(),
            }));
        }
    }
}

struct ResponseAnalysis {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
}

/// Interprets a handler return type:
/// - `Json<T>` -> 200 with an application/json body.
/// - `Result<Ok, E>` -> the responses of `Ok` (recursively) plus a `default`
///   response typed by `E` when it resolves to a local schema component.
/// - `StatusCode` -> status-only response; the concrete constant is recovered
///   from the handler body when unambiguous.
/// - `(StatusCode, Json<T>)` and `(StatusCode, HeaderMap, Json<T>)` tuples.
/// - `impl IntoResponse`, `Response`, and everything else stay undocumented so
///   the IR emits its explicit unknown default response.
fn analyze_return_type<'a>(
    return_type: Node<'a>,
    structs: &StructRegistry<'_>,
    source: &'a str,
    function_node: Node<'a>,
) -> Vec<ResponseAnalysis> {
    match return_type.kind() {
        "generic_type" => {
            let head = match type_head_name(return_type, source) {
                Some(head) => head,
                None => return Vec::new(),
            };
            if head == "Result" {
                let arguments = return_type
                    .child_by_field_name("type_arguments")
                    .map(named_children)
                    .unwrap_or_default();
                let mut analyses = Vec::new();
                if let Some(ok_type) = arguments.first() {
                    analyses.extend(analyze_return_type(
                        *ok_type,
                        structs,
                        source,
                        function_node,
                    ));
                }
                if let Some(err_type) = arguments.get(1) {
                    let schema = type_head_name(*err_type, source)
                        .map(|name| {
                            if structs.contains_key(name) {
                                SchemaRefFact::Ref {
                                    name: name.to_string(),
                                }
                            } else {
                                SchemaRefFact::Unknown
                            }
                        })
                        .unwrap_or(SchemaRefFact::Unknown);
                    analyses.push(ResponseAnalysis {
                        status: "default".to_string(),
                        media_type: None,
                        schema,
                    });
                }
                return analyses;
            }
            if head != "Json" {
                return Vec::new();
            }
            let Some(inner) = generic_type_argument(return_type) else {
                return Vec::new();
            };
            vec![ResponseAnalysis {
                status: "200".to_string(),
                media_type: Some("application/json".to_string()),
                schema: json_body_schema(inner, structs, source),
            }]
        }
        "type_identifier" => {
            if node_text(source, return_type) != "StatusCode" {
                return Vec::new();
            }
            vec![ResponseAnalysis {
                status: status_from_body(function_node, source),
                media_type: None,
                schema: SchemaRefFact::Unknown,
            }]
        }
        "tuple_type" => {
            let mut status: Option<String> = None;
            let mut json_inner: Option<Node> = None;
            for element in named_children(return_type) {
                match element.kind() {
                    "scoped_identifier" => {
                        let text = node_text(source, element);
                        if let Some(constant) = text.strip_prefix("StatusCode::") {
                            status =
                                Some(status_code_constant(constant).unwrap_or("200").to_string());
                        }
                    }
                    "type_identifier" => {
                        if node_text(source, element) == "StatusCode" && status.is_none() {
                            status = Some(status_from_body(function_node, source));
                        }
                    }
                    "generic_type" if type_head_name(element, source) == Some("Json") => {
                        json_inner = generic_type_argument(element);
                    }
                    _ => {}
                }
            }
            let Some(status) = status else {
                return Vec::new();
            };
            let (media_type, schema) = match json_inner {
                Some(inner) => (
                    Some("application/json".to_string()),
                    json_body_schema(inner, structs, source),
                ),
                None => (None, SchemaRefFact::Unknown),
            };
            vec![ResponseAnalysis {
                status,
                media_type,
                schema,
            }]
        }
        _ => Vec::new(),
    }
}

fn json_body_schema(inner: Node<'_>, structs: &StructRegistry<'_>, source: &str) -> SchemaRefFact {
    // `Json<Vec<T>>` renders an array whose items reference `T`.
    if inner.kind() == "generic_type"
        && type_head_name(inner, source) == Some("Vec")
        && let Some(element) = generic_type_argument(inner)
    {
        return SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(schema_ref_for_type(element, structs, source)),
            },
        };
    }
    match type_head_name(inner, source) {
        Some(name) if structs.contains_key(name) => SchemaRefFact::Ref {
            name: name.to_string(),
        },
        _ => SchemaRefFact::Unknown,
    }
}

/// Recovers the single `StatusCode::X` constant used in a handler body, if any.
fn status_from_body(function_node: Node<'_>, source: &str) -> String {
    let mut found: Option<&str> = None;
    for_each_node_from(function_node, |node| {
        if node.kind() == "scoped_identifier" {
            let text = node_text(source, node);
            if let Some(constant) = text.strip_prefix("StatusCode::")
                && found.is_none()
            {
                found = Some(constant);
            }
        }
    });
    found
        .and_then(status_code_constant)
        .unwrap_or("200")
        .to_string()
}

fn path_extractor_types<'a>(ty: Node<'a>) -> Vec<Node<'a>> {
    let Some(inner) = generic_type_argument(ty) else {
        return Vec::new();
    };
    if inner.kind() == "tuple_type" {
        named_children(inner)
    } else {
        vec![inner]
    }
}

fn header_map_reads<'a>(
    function_node: Node<'a>,
    binding: &str,
    source: &'a str,
) -> Vec<(String, Node<'a>)> {
    let mut reads = Vec::new();
    for_each_node_from(function_node, |node| {
        if node.kind() != "call_expression" {
            return;
        }
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() != "field_expression" {
            return;
        }
        let Some(field) = function.child_by_field_name("field") else {
            return;
        };
        if field.kind() != "field_identifier" || node_text(source, field) != "get" {
            return;
        }
        let Some(receiver) = function.child_by_field_name("value") else {
            return;
        };
        if receiver.kind() != "identifier" || node_text(source, receiver) != binding {
            return;
        }
        let Some(arguments) = node.child_by_field_name("arguments") else {
            return;
        };
        let Some(first) = named_children(arguments).into_iter().next() else {
            return;
        };
        if first.kind() == "string_literal"
            && let Some(name) = string_content(first, source)
        {
            reads.push((name, node));
        }
    });
    reads.sort_by_key(|(_, node)| node.start_byte());
    reads
}

/// Collects `<local>.insert("<header>", ...)` writes on locals initialized
/// with `HeaderMap::new()` inside a handler body.
fn response_header_inserts<'a>(
    function_node: Node<'a>,
    source: &'a str,
) -> Vec<(String, Node<'a>)> {
    let mut header_locals: BTreeSet<String> = BTreeSet::new();
    let mut inserts: Vec<(String, Node)> = Vec::new();
    for_each_node_from(function_node, |node| {
        if node.kind() == "let_declaration" {
            let value = node.child_by_field_name("value");
            let pattern = node.child_by_field_name("pattern");
            let is_header_map = value.is_some_and(|v| {
                v.kind() == "call_expression"
                    && v.child_by_field_name("function").is_some_and(|f| {
                        f.kind() == "scoped_identifier" && node_text(source, f) == "HeaderMap::new"
                    })
            });
            if is_header_map
                && let Some(pattern) = pattern
                && pattern.kind() == "identifier"
            {
                header_locals.insert(node_text(source, pattern).to_string());
            }
            return;
        }
        if node.kind() != "call_expression" {
            return;
        }
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if function.kind() != "field_expression" {
            return;
        }
        let Some(field) = function.child_by_field_name("field") else {
            return;
        };
        if field.kind() != "field_identifier" || node_text(source, field) != "insert" {
            return;
        }
        let Some(receiver) = function.child_by_field_name("value") else {
            return;
        };
        if receiver.kind() != "identifier" || !header_locals.contains(node_text(source, receiver)) {
            return;
        }
        let Some(arguments) = node.child_by_field_name("arguments") else {
            return;
        };
        let Some(first) = named_children(arguments).into_iter().next() else {
            return;
        };
        if first.kind() == "string_literal"
            && let Some(name) = string_content(first, source)
        {
            inserts.push((name, node));
        }
    });
    inserts.sort_by_key(|(_, node)| node.start_byte());
    inserts.dedup_by(|a, b| a.0 == b.0);
    inserts
}

// ---------------------------------------------------------------------------
// Schema inference
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Doc comments + serde attributes
// ---------------------------------------------------------------------------

/// Lifts the `///` / `/** */` doc comments attached directly above a node
/// (attributes may interleave) into plain description text. Returns the text
/// and the first contributing doc-comment node.
fn doc_comment_text<'a>(node: Node<'a>, source: &'a str) -> Option<(String, Node<'a>)> {
    let parent = node.parent()?;
    let mut comments: Vec<Node<'_>> = Vec::new();
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        if child.id() == node.id() {
            break;
        }
        match child.kind() {
            // Grammar names differ across tree-sitter versions: newer
            // grammars emit `line_comment` / `block_comment`.
            "comment" | "line_comment" | "block_comment" => comments.push(child),
            "attribute_item" => {}
            _ => comments.clear(),
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for comment in &comments {
        let text = node_text(source, *comment);
        if let Some(rest) = text.strip_prefix("///") {
            lines.push(rest.trim().to_string());
        } else if text.starts_with("/**") {
            let inner = text.trim_start_matches("/**").trim_end_matches("*/");
            for line in inner.lines() {
                let line = line.trim().trim_start_matches('*').trim();
                if !line.is_empty() {
                    lines.push(line.to_string());
                }
            }
        }
    }
    let joined = lines
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if joined.is_empty() {
        None
    } else {
        comments
            .into_iter()
            .next()
            .map(|doc_node| (joined, doc_node))
    }
}

/// Reads every `key = "value"` pair out of the `#[serde(...)]` attributes on
/// a node (struct item or field declaration); bare flags are recorded with an
/// empty value. Other attributes are ignored.
fn serde_attr_pairs(node: Node<'_>, source: &str) -> Vec<(String, String)> {
    // Attributes live as sibling `attribute_item`s directly before their
    // item, so gather the run of them that immediately precedes `node`.
    let Some(parent) = node.parent() else {
        return Vec::new();
    };
    let mut attribute_items: Vec<Node> = Vec::new();
    let mut cursor = parent.walk();
    for child in parent.children(&mut cursor) {
        if child.id() == node.id() {
            break;
        }
        if child.kind() == "attribute_item" {
            attribute_items.push(child);
        } else if child.is_named() && !child.kind().ends_with("_comment") {
            attribute_items.clear();
        }
    }

    let mut pairs = Vec::new();
    for item in attribute_items {
        let Some(attribute) = named_children(item).into_iter().next() else {
            continue;
        };
        if attribute.kind() != "attribute" {
            continue;
        }
        let Some(name) = named_children(attribute).into_iter().next() else {
            continue;
        };
        if !matches!(name.kind(), "identifier" | "scoped_identifier") {
            continue;
        }
        let attr_name = node_text(source, name);
        if attr_name != "serde" && !attr_name.ends_with("::serde") {
            continue;
        }
        let Some(arguments) = attribute.child_by_field_name("arguments") else {
            continue;
        };
        let mut args = named_children(arguments).into_iter().peekable();
        while let Some(key) = args.next() {
            if key.kind() != "identifier" {
                continue;
            }
            match args.peek().copied() {
                Some(value) if value.kind() == "string_literal" => {
                    if let Some(text) = string_content(value, source) {
                        pairs.push((node_text(source, key).to_string(), text));
                        args.next();
                    }
                }
                _ => pairs.push((node_text(source, key).to_string(), String::new())),
            }
        }
    }
    pairs
}

/// True when serde omits the field entirely (`#[serde(skip)]` or
/// `#[serde(skip_serializing)]`).
fn is_serde_skipped(field: Node<'_>, source: &str) -> bool {
    serde_attr_pairs(field, source)
        .iter()
        .any(|(key, _)| key == "skip" || key == "skip_serializing")
}

/// Final serialized name for a struct field: an explicit
/// `#[serde(rename = "...")]` wins over the container's
/// `#[serde(rename_all = "...")]` casing, which wins over the Rust name.
fn serialized_field_name(field: Node<'_>, item: Node<'_>, source: &str, rust_name: &str) -> String {
    for (key, value) in serde_attr_pairs(field, source) {
        if key == "rename" {
            return value;
        }
    }
    match serde_attr_pairs(item, source)
        .into_iter()
        .find(|(key, _)| key == "rename_all")
    {
        Some((_, convention)) => apply_rename_case(&convention, rust_name),
        None => rust_name.to_string(),
    }
}

/// Applies a serde `rename_all` casing convention to a snake_case field.
fn apply_rename_case(convention: &str, field: &str) -> String {
    let words: Vec<&str> = field.split('_').filter(|word| !word.is_empty()).collect();
    let joined = |first_lower: bool| -> String {
        words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => {
                        let head = if first_lower && index == 0 {
                            first.to_ascii_lowercase()
                        } else {
                            first.to_ascii_uppercase()
                        };
                        head.to_string() + &chars.as_str().to_ascii_lowercase()
                    }
                    None => String::new(),
                }
            })
            .collect()
    };
    match convention {
        "lowercase" => field.to_ascii_lowercase(),
        "UPPERCASE" => field.to_ascii_uppercase(),
        "PascalCase" => joined(false),
        "camelCase" => joined(true),
        "snake_case" => field.to_string(),
        "SCREAMING_SNAKE_CASE" => field.to_ascii_uppercase(),
        "kebab-case" => field.to_ascii_lowercase().replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => field.to_ascii_uppercase().replace('_', "-"),
        _ => field.to_string(),
    }
}

fn emit_struct_schemas(
    ordered: &[&StructDef<'_>],
    structs: &StructRegistry<'_>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    for def in ordered {
        let source = &def.file.source;
        let rel = def.file.source_file.relative_path.clone();
        let mut properties = BTreeMap::new();
        let mut required = Vec::new();
        for field in &def.fields {
            if is_serde_skipped(field.decl_node, source) {
                continue;
            }
            let wire_name =
                serialized_field_name(field.decl_node, def.decl_node, source, &field.name);
            properties.insert(
                wire_name.clone(),
                SchemaPropertyFact {
                    schema: schema_ref_for_type(field.ty, structs, source),
                    required: !is_option_type(field.ty, source),
                    source_span: SourceSpan::from_node(
                        rel.clone(),
                        field.decl_node,
                        "rust_struct_field",
                    ),
                },
            );
            if !is_option_type(field.ty, source) {
                required.push(wire_name);
            }
        }
        facts.push(ExtractionFact::Schema(SchemaFact {
            schema_version: 1,
            id: allocator.next_id("schema"),
            adapter_id: ADAPTER_ID.to_string(),
            name: def.name.clone(),
            schema: SchemaFactShape::Object {
                properties,
                required,
            },
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, def.decl_node, "rust_struct"),
            extraction_reason: "rust_struct".to_string(),
        }));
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

fn primitive_shape(name: &str) -> Option<SchemaFactShape> {
    let shape = match name {
        "String" | "str" | "char" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
        "bool" => SchemaFactShape::Primitive {
            name: "boolean".to_string(),
            format: None,
        },
        "i8" | "i16" | "i32" | "u8" | "u16" | "u32" => SchemaFactShape::Primitive {
            name: "integer".to_string(),
            format: Some("int32".to_string()),
        },
        "i64" | "u64" | "isize" | "usize" | "i128" | "u128" => SchemaFactShape::Primitive {
            name: "integer".to_string(),
            format: Some("int64".to_string()),
        },
        "f32" => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: Some("float".to_string()),
        },
        "f64" => SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: Some("double".to_string()),
        },
        _ => return None,
    };
    Some(shape)
}

fn schema_ref_for_type<'a>(
    ty: Node<'a>,
    structs: &StructRegistry<'a>,
    source: &'a str,
) -> SchemaRefFact {
    match ty.kind() {
        "type_identifier" | "primitive_type" => {
            let name = node_text(source, ty);
            if let Some(shape) = primitive_shape(name) {
                SchemaRefFact::Inline { schema: shape }
            } else if structs.contains_key(name) {
                SchemaRefFact::Ref {
                    name: name.to_string(),
                }
            } else {
                SchemaRefFact::Unknown
            }
        }
        "reference_type" => match named_children(ty).into_iter().next() {
            Some(inner) => schema_ref_for_type(inner, structs, source),
            None => SchemaRefFact::Unknown,
        },
        "generic_type" => {
            let head = type_head_name(ty, source).unwrap_or_default().to_string();
            let arguments = ty
                .child_by_field_name("type_arguments")
                .map(named_children)
                .unwrap_or_default();
            let args: Vec<Node> = arguments;
            match (head.as_str(), args.first().copied(), args.get(1).copied()) {
                ("Option", Some(inner), _) => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Nullable {
                        schema: Box::new(schema_ref_for_type(inner, structs, source)),
                    },
                },
                ("Vec", Some(inner), _) => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Array {
                        items: Box::new(schema_ref_for_type(inner, structs, source)),
                    },
                },
                ("HashMap", _, Some(value)) | ("BTreeMap", _, Some(value)) => {
                    SchemaRefFact::Inline {
                        schema: SchemaFactShape::Map {
                            additional_properties: Box::new(schema_ref_for_type(
                                value, structs, source,
                            )),
                        },
                    }
                }
                ("Box", Some(inner), _) | ("Arc", Some(inner), _) | ("Rc", Some(inner), _) => {
                    schema_ref_for_type(inner, structs, source)
                }
                _ => SchemaRefFact::Unknown,
            }
        }
        _ => SchemaRefFact::Unknown,
    }
}

fn is_option_type(ty: Node<'_>, source: &str) -> bool {
    ty.kind() == "generic_type" && type_head_name(ty, source) == Some("Option")
}

/// Head identifier of a type node: `Vec` from `Vec<T>`, `StatusCode` from
/// `StatusCode`, `Id` from `crate::Id`.
fn type_head_name<'a>(ty: Node<'a>, source: &'a str) -> Option<&'a str> {
    match ty.kind() {
        "type_identifier" => Some(node_text(source, ty)),
        "generic_type" => {
            let inner = ty.child_by_field_name("type")?;
            type_head_name(inner, source)
        }
        "scoped_identifier" => {
            let name = ty.child_by_field_name("name")?;
            type_head_name(name, source)
        }
        "reference_type" => {
            let inner = named_children(ty).into_iter().next()?;
            type_head_name(inner, source)
        }
        _ => None,
    }
}

fn generic_type_argument<'a>(ty: Node<'a>) -> Option<Node<'a>> {
    if ty.kind() != "generic_type" {
        return None;
    }
    let arguments = ty.child_by_field_name("type_arguments")?;
    named_children(arguments).into_iter().next()
}

fn status_code_constant(constant: &str) -> Option<&'static str> {
    let code = match constant {
        "CONTINUE" => "100",
        "SWITCHING_PROTOCOLS" => "101",
        "PROCESSING" => "102",
        "OK" => "200",
        "CREATED" => "201",
        "ACCEPTED" => "202",
        "NON_AUTHORITATIVE_INFORMATION" => "203",
        "NO_CONTENT" => "204",
        "RESET_CONTENT" => "205",
        "PARTIAL_CONTENT" => "206",
        "MULTIPLE_CHOICES" => "300",
        "MOVED_PERMANENTLY" => "301",
        "FOUND" => "302",
        "SEE_OTHER" => "303",
        "NOT_MODIFIED" => "304",
        "USE_PROXY" => "305",
        "TEMPORARY_REDIRECT" => "307",
        "PERMANENT_REDIRECT" => "308",
        "BAD_REQUEST" => "400",
        "UNAUTHORIZED" => "401",
        "PAYMENT_REQUIRED" => "402",
        "FORBIDDEN" => "403",
        "NOT_FOUND" => "404",
        "METHOD_NOT_ALLOWED" => "405",
        "NOT_ACCEPTABLE" => "406",
        "REQUEST_TIMEOUT" => "408",
        "CONFLICT" => "409",
        "GONE" => "410",
        "LENGTH_REQUIRED" => "411",
        "PRECONDITION_FAILED" => "412",
        "PAYLOAD_TOO_LARGE" | "REQUEST_ENTITY_TOO_LARGE" => "413",
        "URI_TOO_LONG" | "REQUEST_URI_TOO_LONG" => "414",
        "UNSUPPORTED_MEDIA_TYPE" => "415",
        "RANGE_NOT_SATISFIABLE" | "REQUESTED_RANGE_NOT_SATISFIABLE" => "416",
        "EXPECTATION_FAILED" => "417",
        "IM_A_TEAPOT" => "418",
        "UNPROCESSABLE_ENTITY" => "422",
        "LOCKED" => "423",
        "FAILED_DEPENDENCY" => "424",
        "UPGRADE_REQUIRED" => "426",
        "INTERNAL_SERVER_ERROR" => "500",
        "NOT_IMPLEMENTED" => "501",
        "BAD_GATEWAY" => "502",
        "SERVICE_UNAVAILABLE" => "503",
        "GATEWAY_TIMEOUT" => "504",
        "HTTP_VERSION_NOT_SUPPORTED" => "505",
        _ => return None,
    };
    Some(code)
}

// ---------------------------------------------------------------------------
// Path + text helpers
// ---------------------------------------------------------------------------

/// Converts axum path syntax to OpenAPI templates: `:id` becomes `{id}`;
/// `{id}` is kept as-is.
fn normalize_axum_path(path: &str) -> String {
    if !path.contains(':') {
        return path.to_string();
    }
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
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let name = &after_start[..end];
        if !name.is_empty() {
            tokens.push(name.to_string());
        }
        rest = &after_start[end + 1..];
    }
    tokens
}

fn anonymous_handler_name(method: &str, raw_path: &str) -> String {
    let cleaned: Vec<&str> = raw_path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    format!("{}_{}", method, cleaned.join("_")).to_lowercase()
}

/// `Authorization` -> `authorization`, `ContentType` -> `content-type`.
fn kebab_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if ch.is_uppercase() && index > 0 {
            out.push('-');
        }
        out.extend(ch.to_lowercase());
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
        path
    } else {
        &format!("/{}", path)
    };
    format!("{}{}", b, p)
}

// ---------------------------------------------------------------------------
// Tree traversal helpers
// ---------------------------------------------------------------------------

fn for_each_node<'a>(file: &'a ParsedFile, f: impl FnMut(Node<'a>)) {
    for_each_node_from(file.tree.root_node(), f);
}

fn for_each_node_from<'a>(node: Node<'a>, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        f(current);
        let count = current.child_count();
        for i in (0..count).rev() {
            if let Some(child) = current.child(i as u32) {
                stack.push(child);
            }
        }
    }
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() {
            out.push(child);
        }
    }
    out
}

fn string_content(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string_literal" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "string_content" {
            out.push_str(node_text(source, child));
        }
    }
    Some(out)
}
