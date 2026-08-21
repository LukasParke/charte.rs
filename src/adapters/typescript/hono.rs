use std::collections::BTreeMap;

use tree_sitter::Node;

use super::{
    anonymous_handler_name, has_template_substitution, join_paths, schema_from_js_value,
    template_literal,
};
use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, ExtractionFact, MiddlewareFact, ParameterFact, ParameterLocation,
        RequestBodyFact, ResponseFact, ResponseHeaderFact, RouteConstraintFact,
        RouteConstraintKind, RouteFact, SchemaFactShape, SchemaRefFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/hono";

/// Verbs that map to a single OpenAPI operation method.
const SINGLE_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

/// `app.all` registers the handler for every standard method; each expansion
/// becomes its own route fact so the renderer emits one operation per verb.
const ALL_METHOD_EXPANSION: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];

pub struct HonoAdapter;

impl FrameworkAdapter for HonoAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "hono"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::TypeScript && uses_hono(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut ts_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript && uses_hono(&f.source))
            .collect();
        ts_files.sort_by(|a, b| {
            a.source_file
                .relative_path
                .cmp(&b.source_file.relative_path)
        });

        let prefixes = build_app_prefixes(&ts_files);
        let middlewares = build_app_middlewares(&ts_files, &prefixes);
        let mut allocator = FactIdAllocator::new(facts.len());

        for file in &ts_files {
            extract_file(
                file,
                &prefixes,
                &middlewares,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_hono(source: &str) -> bool {
    source.contains("from 'hono'")
        || source.contains("from \"hono\"")
        || source.contains("require('hono')")
        || source.contains("require(\"hono\")")
        || source.contains("from 'hono/")
        || source.contains("from \"hono/")
        || source.contains("require('hono/")
        || source.contains("require(\"hono/")
}

// ---------------------------------------------------------------------------
// App registry (basePath / route mounts)
// ---------------------------------------------------------------------------

/// Resolves an expression down to the root of a Hono app chain.
enum AppRoot {
    /// A named app variable (e.g. `app` in `app.get(...)`).
    Variable(String),
    /// An anonymous `new Hono()...` chain.
    Anonymous,
}

/// Descends a call/new expression chain to its root, collecting any
/// `basePath(...)` arguments encountered from the innermost outward.
fn resolve_app_root(value: Node, source: &str, base_paths: &mut Vec<String>) -> Option<AppRoot> {
    match value.kind() {
        "new_expression" => is_new_hono(value, source).then_some(AppRoot::Anonymous),
        "call_expression" => {
            let function = value.child_by_field_name("function")?;
            if function.kind() != "member_expression" {
                return None;
            }
            let property = function.child_by_field_name("property")?;
            if property.kind() != "property_identifier" {
                return None;
            }
            let object = function.child_by_field_name("object")?;
            let root = resolve_app_root(object, source, base_paths)?;
            if node_text(source, property) == "basePath" {
                if let Some(args) = value.child_by_field_name("arguments") {
                    if let Some(prefix) = first_string_literal(args, source) {
                        base_paths.push(prefix);
                    }
                }
            }
            Some(root)
        }
        "identifier" => Some(AppRoot::Variable(node_text(source, value).to_string())),
        _ => None,
    }
}

fn is_new_hono(node: Node, source: &str) -> bool {
    if node.kind() != "new_expression" {
        return false;
    }
    node.child_by_field_name("constructor")
        .is_some_and(|ctor| ctor.kind() == "identifier" && node_text(source, ctor) == "Hono")
}

fn first_string_literal(args: Node, source: &str) -> Option<String> {
    match first_argument(args, source)? {
        ArgValue::String(value) => Some(value),
        _ => None,
    }
}

/// Content of a plain string-literal node.
fn string_literal(node: Node, source: &str) -> Option<String> {
    if node.kind() == "string" {
        string_content(node, source)
    } else {
        None
    }
}

/// Folds a chain of `basePath` prefixes onto a base prefix, left to right.
fn compose_prefixes(base: String, base_paths: &[String]) -> String {
    let mut composed = base;
    for path in base_paths {
        composed = join_paths(&composed, path);
    }
    composed
}

/// Collects every Hono app variable and composes mount/basePath prefixes to a
/// fixed point. The returned map holds the fully composed prefix per variable.
fn build_app_prefixes(files: &[&ParsedFile]) -> BTreeMap<String, String> {
    // Prefix each app variable owns on its own (basePath initializers and
    // aliases); mount composition never modifies these.
    let mut own_bases: BTreeMap<String, String> = BTreeMap::new();
    let mut prefixes: BTreeMap<String, String> = BTreeMap::new();
    // (parent app, literal mount prefix, child app identifier text)
    let mut mounts: Vec<(String, String, String)> = Vec::new();

    for file in files {
        let source = &file.source;
        for_each_node(file, |node| match node.kind() {
            "variable_declarator" => {
                let (Some(name), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                let name = node_text(source, name).to_string();
                let mut base_paths = Vec::new();
                match resolve_app_root(value, source, &mut base_paths) {
                    Some(AppRoot::Anonymous) => {
                        let base = compose_prefixes(String::new(), &base_paths);
                        own_bases.insert(name.clone(), base.clone());
                        prefixes.insert(name, base);
                    }
                    Some(AppRoot::Variable(root)) => {
                        // Only alias known apps; arbitrary call results are not
                        // Hono apps.
                        if let Some(base) = prefixes.get(&root).cloned() {
                            let base = compose_prefixes(base, &base_paths);
                            own_bases.insert(name.clone(), base.clone());
                            prefixes.insert(name, base);
                        }
                    }
                    None => {}
                }
            }
            "call_expression" => {
                if let Some(mount) = as_route_mount(node, source, &prefixes) {
                    mounts.push(mount);
                }
            }
            _ => {}
        });
    }

    // Compose mount chains until stable: parent prefix + mount prefix + the
    // child's own base.
    for _ in 0..16 {
        let mut changed = false;
        for (parent, prefix, child) in mounts.iter() {
            if let Some(base) = prefixes.get(parent) {
                let mounted = join_paths(base, prefix);
                let child_base = own_bases.get(child).cloned().unwrap_or_default();
                let composed = join_paths(&mounted, &child_base);
                if prefixes.get(child) != Some(&composed) {
                    prefixes.insert(child.clone(), composed);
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

/// Recognizes `parent.route('/prefix', child)` and `parent.route(child)`
/// registrations between known Hono apps.
fn as_route_mount(
    node: Node,
    source: &str,
    prefixes: &BTreeMap<String, String>,
) -> Option<(String, String, String)> {
    let function = node.child_by_field_name("function")?;
    if function.kind() != "member_expression" {
        return None;
    }
    let property = function.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || node_text(source, property) != "route" {
        return None;
    }
    let object = function.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let parent = node_text(source, object).to_string();
    if !prefixes.contains_key(&parent) {
        return None;
    }

    let args = node.child_by_field_name("arguments")?;
    let all = real_arguments(args);
    match all.as_slice() {
        [first] => {
            // `app.route(child)` mounts at the root.
            if first.kind() == "identifier" {
                Some((
                    parent,
                    "/".to_string(),
                    node_text(source, *first).to_string(),
                ))
            } else {
                None
            }
        }
        [first, second, ..] => {
            let prefix = string_literal(*first, source)?;
            if second.kind() != "identifier" {
                return None;
            }
            Some((parent, prefix, node_text(source, *second).to_string()))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Middleware evidence (`app.use(...)`)
// ---------------------------------------------------------------------------

struct MiddlewareEvidence {
    name: String,
    span: SourceSpan,
}

/// Collects `app.use(...)` registrations for every known Hono app variable.
/// Path-scoped uses keep their middleware evidence; the scope path itself is
/// not modeled. Mount-style uses (`app.use('/x', subApp)`) are excluded.
fn build_app_middlewares(
    files: &[&ParsedFile],
    apps: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<MiddlewareEvidence>> {
    let mut collected: BTreeMap<String, Vec<(usize, MiddlewareEvidence)>> = BTreeMap::new();

    for file in files {
        let source = &file.source;
        let rel = file.source_file.relative_path.clone();
        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            let Some(function) = node.child_by_field_name("function") else {
                return;
            };
            if function.kind() != "member_expression" {
                return;
            }
            let Some(property) = function.child_by_field_name("property") else {
                return;
            };
            if property.kind() != "property_identifier" || node_text(source, property) != "use" {
                return;
            }
            let Some(object) = function.child_by_field_name("object") else {
                return;
            };
            if object.kind() != "identifier" {
                return;
            }
            let app = node_text(source, object).to_string();
            if !apps.contains_key(&app) {
                return;
            }
            let Some(args_node) = node.child_by_field_name("arguments") else {
                return;
            };
            for arg in real_arguments(args_node) {
                let name = match arg.kind() {
                    "identifier" => node_text(source, arg).to_string(),
                    "arrow_function" | "function" | "function_expression" => {
                        format!(
                            "<anonymous:{}>",
                            SourceSpan::from_node(String::new(), arg, "").start_line
                        )
                    }
                    _ => continue,
                };
                // Mount-style use of another known app is not middleware.
                if arg.kind() == "identifier" && apps.contains_key(&name) {
                    continue;
                }
                let span = SourceSpan::from_node(rel.clone(), arg, "hono_app_middleware");
                collected
                    .entry(app.clone())
                    .or_default()
                    .push((arg.start_byte(), MiddlewareEvidence { name, span }));
            }
        });
    }

    collected
        .into_iter()
        .map(|(app, mut list)| {
            list.sort_by_key(|(byte, _)| *byte);
            (app, list.into_iter().map(|(_, ev)| ev).collect())
        })
        .collect()
}

/// Emits the `app.use(...)` middleware registrations that apply to a route's
/// own app. Returns the next middleware order index.
fn emit_router_middlewares(
    app: &str,
    route_id: &str,
    middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) -> usize {
    let Some(evidence) = middlewares.get(app) else {
        return 0;
    };
    for (order, entry) in evidence.iter().enumerate() {
        facts.push(ExtractionFact::Middleware(MiddlewareFact {
            schema_version: 1,
            id: allocator.next_id("middleware"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            router: app.to_string(),
            middleware: entry.name.clone(),
            order,
            confidence: Confidence::Inferred,
            source_span: entry.span.clone(),
            extraction_reason: "hono_router_middleware".to_string(),
        }));
    }
    evidence.len()
}

// ---------------------------------------------------------------------------
// Per-file route + sub-fact extraction
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    raw_path: String,
    router: String,
    handler: String,
    handler_node: Node<'a>,
    decl_node: Node<'a>,
    middlewares: Vec<(String, Node<'a>)>,
}

enum PathSpec<'a> {
    Literal(String),
    Unsupported(Node<'a>, &'static str),
}

fn extract_file(
    file: &ParsedFile,
    prefixes: &BTreeMap<String, String>,
    middlewares: &BTreeMap<String, Vec<MiddlewareEvidence>>,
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
        classify_call(node, source, prefixes, &rel, &mut routes, diagnostics);
    });
    routes.sort_by_key(|r| r.decl_node.start_byte());

    for route in routes {
        let normalized = normalize_path(&route.raw_path);

        for method in expand_method(&route.method) {
            let id = allocator.next_id("route");
            facts.push(ExtractionFact::Route(RouteFact {
                schema_version: 1,
                id: id.clone(),
                adapter_id: ADAPTER_ID.to_string(),
                method: method.to_string(),
                path: normalized.path.clone(),
                handler: route.handler.clone(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "hono_route"),
                extraction_reason: "hono_route".to_string(),
            }));
            emit_sub_facts(file, &route, &normalized, &id, allocator, facts);
            let mut order =
                emit_router_middlewares(&route.router, &id, middlewares, allocator, facts);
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
                        "hono_handler_middleware",
                    ),
                    extraction_reason: "hono_handler_middleware".to_string(),
                }));
                order += 1;
            }
        }
    }
}

/// Expands `all` into the standard verb set; single verbs pass through.
fn expand_method(method: &str) -> Vec<&'static str> {
    if method == "all" {
        ALL_METHOD_EXPANSION.to_vec()
    } else {
        SINGLE_METHODS
            .iter()
            .copied()
            .filter(|m| *m == method)
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_call<'a>(
    node: Node<'a>,
    source: &'a str,
    prefixes: &BTreeMap<String, String>,
    rel: &str,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(function) = node.child_by_field_name("function") else {
        return;
    };
    if function.kind() != "member_expression" {
        return;
    }
    let Some(property) = function.child_by_field_name("property") else {
        return;
    };
    if property.kind() != "property_identifier" {
        return;
    }
    let prop = node_text(source, property);
    if !SINGLE_METHODS.contains(&prop) && prop != "all" && prop != "on" {
        return;
    }

    let Some(object) = function.child_by_field_name("object") else {
        return;
    };

    // Resolve the app this call targets; unknown receivers are ignored (they
    // may be unrelated objects such as Map.get). basePath links inside the
    // call chain itself compose on top of the app's registered prefix.
    let mut chain_bases = Vec::new();
    let (router, prefix) = match resolve_app_root(object, source, &mut chain_bases) {
        Some(AppRoot::Variable(name)) => {
            if !prefixes.contains_key(&name) {
                return;
            }
            let base = prefixes.get(&name).cloned().unwrap_or_default();
            let prefix = compose_prefixes(base, &chain_bases);
            (name, prefix)
        }
        Some(AppRoot::Anonymous) => (String::new(), compose_prefixes(String::new(), &chain_bases)),
        None => return,
    };

    let args = match node.child_by_field_name("arguments") {
        Some(a) => a,
        None => return,
    };

    if prop == "on" {
        classify_on_call(
            node,
            args,
            source,
            &router,
            &prefix,
            rel,
            routes,
            diagnostics,
        );
    } else {
        let Some(path_arg) = real_arguments(args).first().copied() else {
            return;
        };
        match classify_path(path_arg, source) {
            PathSpec::Literal(raw) => push_route(
                routes,
                prop.to_string(),
                router,
                join_paths(&prefix, &raw),
                node,
                source,
            ),
            PathSpec::Unsupported(bad, kind) => {
                diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
            }
        }
    }
}

/// Handles `app.on(method|methods[], path|paths[], handler)`, expanding each
/// standard method against each literal path. Non-standard methods emit
/// `CHARTE_RS_HONO_CUSTOM_METHOD`.
#[allow(clippy::too_many_arguments)]
fn classify_on_call<'a>(
    decl_node: Node<'a>,
    args: Node,
    source: &'a str,
    router: &str,
    prefix: &str,
    rel: &str,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let all_args = real_arguments(args);
    let (Some(method_spec), Some(path_spec)) =
        (all_args.first().copied(), all_args.get(1).copied())
    else {
        return;
    };
    let mut methods: Vec<String> = Vec::new();
    match method_spec.kind() {
        "string" => {
            if let Some(value) = string_literal(method_spec, source) {
                methods.push(value);
            }
        }
        "array" => {
            for element in real_arguments(method_spec) {
                if let Some(value) = string_literal(element, source) {
                    methods.push(value);
                }
            }
        }
        _ => {}
    }

    let mut paths: Vec<String> = Vec::new();
    match path_spec.kind() {
        "string" | "template_string" => match classify_path(path_spec, source) {
            PathSpec::Literal(raw) => paths.push(raw),
            PathSpec::Unsupported(bad, kind) => {
                diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
            }
        },
        "array" => {
            for element in real_arguments(path_spec) {
                match classify_path(element, source) {
                    PathSpec::Literal(raw) => paths.push(raw),
                    PathSpec::Unsupported(bad, kind) => {
                        diagnostics.push(unsupported_path_diagnostic(rel, bad, kind));
                    }
                }
            }
        }
        _ => {
            diagnostics.push(unsupported_path_diagnostic(rel, path_spec, "dynamic"));
        }
    }

    for method in methods {
        let lower = method.to_ascii_lowercase();
        if !ALL_METHOD_EXPANSION.contains(&lower.as_str()) {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_HONO_CUSTOM_METHOD",
                format!(
                    "Custom HTTP method `{method}` registered via app.on cannot be \
                     represented in OpenAPI; it was skipped."
                ),
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel,
                    method_spec,
                    "hono_custom_method",
                )),
            ));
            continue;
        }
        for path in &paths {
            push_route(
                routes,
                lower.clone(),
                router.to_string(),
                join_paths(prefix, path),
                decl_node,
                source,
            );
        }
    }
}

fn push_route<'a>(
    routes: &mut Vec<DetectedRoute<'a>>,
    method: String,
    router: String,
    raw_path: String,
    decl_node: Node<'a>,
    source: &'a str,
) {
    let (handler_name, handler_node, middlewares) = route_handler(decl_node, source);
    let handler = if handler_name.is_empty() {
        anonymous_handler_name(&method, &raw_path)
    } else {
        handler_name
    };
    routes.push(DetectedRoute {
        method,
        raw_path,
        router,
        handler,
        handler_node,
        decl_node,
        middlewares,
    });
}

/// Picks the final non-literal argument as the handler; earlier identifier
/// arguments become per-route middleware evidence.
fn route_handler<'a>(
    decl_node: Node<'a>,
    source: &'a str,
) -> (String, Node<'a>, Vec<(String, Node<'a>)>) {
    let Some(args) = decl_node.child_by_field_name("arguments") else {
        return (String::new(), decl_node, Vec::new());
    };
    let mut entries: Vec<(String, Node)> = Vec::new();
    for arg in real_arguments(args) {
        match arg.kind() {
            "identifier" => entries.push((node_text(source, arg).to_string(), arg)),
            "arrow_function" | "function" | "function_expression" => {
                entries.push((String::new(), arg))
            }
            _ => {}
        }
    }
    let Some((handler_name, handler_node)) = entries.pop() else {
        return (String::new(), decl_node, Vec::new());
    };
    let middlewares = entries
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .collect();
    (handler_name, handler_node, middlewares)
}

/// Classifies a path argument: literal strings/templates become routes,
/// wildcard-heavy literals, arrays, and dynamic expressions are rejected with
/// a diagnostic category.
fn classify_path<'a>(node: Node<'a>, source: &str) -> PathSpec<'a> {
    match node.kind() {
        "string" => match string_literal(node, source) {
            Some(path) if path.starts_with('/') => {
                if path.contains('*') {
                    PathSpec::Unsupported(node, "wildcard")
                } else {
                    PathSpec::Literal(path)
                }
            }
            _ => PathSpec::Unsupported(node, "dynamic"),
        },
        "template_string" => {
            if has_template_substitution(node) {
                PathSpec::Unsupported(node, "dynamic")
            } else {
                match template_literal(node, source) {
                    Some(path) if path.starts_with('/') => {
                        if path.contains('*') {
                            PathSpec::Unsupported(node, "wildcard")
                        } else {
                            PathSpec::Literal(path)
                        }
                    }
                    _ => PathSpec::Unsupported(node, "dynamic"),
                }
            }
        }
        "array" => PathSpec::Unsupported(node, "array"),
        _ => PathSpec::Unsupported(node, "dynamic"),
    }
}

/// Wildcard-heavy or otherwise unmappable path forms share one diagnostic code.
fn unsupported_path_diagnostic(rel: &str, node: Node, kind: &str) -> Diagnostic {
    let message = match kind {
        "wildcard" => "Hono wildcard-heavy route path cannot be mapped cleanly to an \
                       OpenAPI path template; the route was skipped."
            .to_string(),
        "array" => "Hono route path arrays are not supported outside app.on expansions; the \
             route was skipped."
            .to_string(),
        _ => "Hono dynamic (non-literal) route path cannot be resolved locally; the \
              route was skipped."
            .to_string(),
    };
    Diagnostic::warning(
        "CHARTE_RS_HONO_UNSUPPORTED_PATH",
        message,
        Some(ADAPTER_ID.to_string()),
        Some(SourceSpan::from_node(rel, node, "hono_unsupported_path")),
    )
}

// ---------------------------------------------------------------------------
// Path normalization (:name, :name?, :name{regex})
// ---------------------------------------------------------------------------

struct PathParam {
    name: String,
    pattern: Option<String>,
    optional: bool,
}

struct NormalizedPath {
    path: String,
    params: Vec<PathParam>,
}

/// Normalizes a raw Hono path to an OpenAPI template:
/// `/posts/:id` → `/posts/{id}`, `/:type?` → `/{type}` (optional),
/// `/:date{[0-9]+}` → `/{date}` with the regex kept as pattern evidence.
fn normalize_path(raw: &str) -> NormalizedPath {
    let mut out = String::with_capacity(raw.len());
    let mut params: Vec<PathParam> = Vec::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == ':' {
            let mut name = String::new();
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                name.push(chars[i]);
                i += 1;
            }
            if name.is_empty() {
                out.push(':');
                continue;
            }
            let mut pattern: Option<String> = None;
            if i < chars.len() && chars[i] == '{' {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end < chars.len() {
                    pattern = Some(chars[start..end].iter().collect());
                    i = end + 1;
                }
            }
            let mut optional = false;
            if i < chars.len() && chars[i] == '?' {
                optional = true;
                i += 1;
            }
            params.push(PathParam {
                name: name.clone(),
                pattern,
                optional,
            });
            out.push('{');
            out.push_str(&name);
            out.push('}');
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }

    NormalizedPath { path: out, params }
}

// ---------------------------------------------------------------------------
// Sub-fact extraction (params, request signals, responses)
// ---------------------------------------------------------------------------

fn emit_sub_facts(
    file: &ParsedFile,
    route: &DetectedRoute,
    normalized: &NormalizedPath,
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();

    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };

    // Path parameters from the declared path tokens.
    for param in &normalized.params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name: param.name.clone(),
            location: ParameterLocation::Path,
            required: !param.optional,
            schema: string_schema(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, "hono_path_param"),
            extraction_reason: if param.optional {
                "hono_optional_path_token".to_string()
            } else {
                "hono_path_token".to_string()
            },
        }));
        if let Some(pattern) = &param.pattern {
            facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
                schema_version: 1,
                id: allocator.next_id("route-constraint"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                constraint: RouteConstraintKind::PathPattern {
                    name: param.name.clone(),
                    pattern: pattern.clone(),
                },
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    route.decl_node,
                    "hono_regex_param_constraint",
                ),
                extraction_reason: "hono_regex_constrained_param".to_string(),
            }));
        }
    }

    if route.handler_node.kind() == "identifier" {
        // Named handlers defined elsewhere cannot be scanned locally.
        return;
    }

    let ctx_var = handler_context_var(route.handler_node, source);
    let Some(ctx_var) = ctx_var else {
        return;
    };
    let analysis = analyze_handler(route.handler_node, source, &ctx_var);

    for (name, node, reason) in analysis.path_params {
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
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_ctx_param_access"),
            extraction_reason: reason,
        }));
    }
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
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_query_access"),
            extraction_reason: "c_req_query_access".to_string(),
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
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_header_access"),
            extraction_reason: "c_req_header_access".to_string(),
        }));
    }

    if let Some((media_type, node)) = analysis.body {
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: media_type.to_string(),
            schema: SchemaRefFact::Unknown,
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, "hono_request_body"),
            extraction_reason: "c_req_body_access".to_string(),
        }));
    }

    let global_headers: Vec<ResponseHeaderFact> = analysis
        .response_headers
        .iter()
        .map(|(name, value, node)| ResponseHeaderFact {
            name: name.clone(),
            value: value.clone(),
            source_span: SourceSpan::from_node(rel.clone(), *node, "hono_response_header"),
        })
        .collect();

    for call in &analysis.responses {
        let status = call
            .status
            .clone()
            .or_else(|| analysis.status_hint.clone())
            .unwrap_or_else(|| default_status(&call.kind).to_string());
        let media_type = match &call.kind {
            ResponseKind::Json => Some("application/json".to_string()),
            ResponseKind::Text => Some("text/plain".to_string()),
            ResponseKind::Html => Some("text/html".to_string()),
            ResponseKind::Body | ResponseKind::Redirect => None,
        };
        let schema = call
            .value_node
            .map(|v| schema_from_js_value(v, source))
            .unwrap_or(SchemaRefFact::Unknown);
        let mut headers = global_headers.clone();
        headers.extend(call.headers.clone());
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
            source_span: SourceSpan::from_node(rel.clone(), call.node, "hono_response"),
            extraction_reason: "c_response_call".to_string(),
        }));
    }
}

fn default_status(kind: &ResponseKind) -> &'static str {
    match kind {
        ResponseKind::Redirect => "302",
        _ => "200",
    }
}

fn handler_context_var(handler: Node, source: &str) -> Option<String> {
    let params = handler.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    for child in params.children(&mut cursor) {
        match child.kind() {
            "required_parameter" | "optional_parameter" => {
                if let Some(pattern) = child.child_by_field_name("pattern") {
                    if pattern.kind() == "identifier" {
                        return Some(node_text(source, pattern).to_string());
                    }
                }
            }
            "identifier" => return Some(node_text(source, child).to_string()),
            _ => {}
        }
    }
    None
}

enum ResponseKind {
    Json,
    Text,
    Html,
    Body,
    Redirect,
}

struct ResponseCall<'a> {
    kind: ResponseKind,
    status: Option<String>,
    value_node: Option<Node<'a>>,
    headers: Vec<ResponseHeaderFact>,
    node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    path_params: Vec<(String, Node<'a>, String)>,
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    body: Option<(&'static str, Node<'a>)>,
    status_hint: Option<String>,
    response_headers: Vec<(String, Option<String>, Node<'a>)>,
    responses: Vec<ResponseCall<'a>>,
}

fn analyze_handler<'a>(handler: Node<'a>, source: &'a str, ctx: &str) -> HandlerAnalysis<'a> {
    let mut path_params: Vec<(String, Node, String)> = Vec::new();
    let mut query_params: Vec<(String, Node)> = Vec::new();
    let mut header_params: Vec<(String, Node)> = Vec::new();
    let mut body: Option<(&'static str, Node)> = None;
    let mut status_hint: Option<String> = None;
    let mut response_headers: Vec<(String, Option<String>, Node)> = Vec::new();
    let mut responses: Vec<ResponseCall> = Vec::new();

    for_each_node_from(handler, |node| {
        // Destructured path params: const { a, b } = c.req.param();
        if node.kind() == "variable_declarator" {
            if let (Some(name), Some(value)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("value"),
            ) {
                if name.kind() == "object_pattern" && is_req_call(value, source, ctx, "param") {
                    collect_pattern_names(name, source, |param_name| {
                        path_params.push((param_name, node, "c_req_param_destructure".to_string()));
                    });
                }
            }
        }

        if node.kind() != "call_expression" {
            return;
        }
        let base = call_base(node, source);
        if base.as_deref() != Some(ctx) {
            return;
        }
        let Some(prop) = call_property(node, source) else {
            return;
        };
        let args = node.child_by_field_name("arguments");

        match prop.as_str() {
            "param" if is_req_target(node, source, ctx) => {
                if let Some(args) = args {
                    if let Some(ArgValue::String(name)) = first_argument(args, source) {
                        path_params.push((name, node, "c_req_param_access".to_string()));
                    }
                }
            }
            "query" | "queries" if is_req_target(node, source, ctx) => {
                if let Some(args) = args {
                    if let Some(ArgValue::String(name)) = first_argument(args, source) {
                        query_params.push((name, node));
                    }
                }
            }
            "header" if is_req_target(node, source, ctx) => {
                if let Some(args) = args {
                    if let Some(ArgValue::String(name)) = first_argument(args, source) {
                        header_params.push((name, node));
                    }
                }
            }
            "json" if is_req_target(node, source, ctx) => {
                if body.is_none() {
                    body = Some(("application/json", node));
                }
            }
            "parseBody" if is_req_target(node, source, ctx) => {
                if body.is_none() {
                    body = Some(("multipart/form-data", node));
                }
            }
            "valid" if is_req_target(node, source, ctx) => {
                if let Some(args) = args {
                    if let Some(ArgValue::String(target)) = first_argument(args, source) {
                        let media = match target.as_str() {
                            "json" => Some("application/json"),
                            "form" => Some("multipart/form-data"),
                            _ => None,
                        };
                        if let Some(media) = media {
                            if body.is_none() {
                                body = Some((media, node));
                            }
                        }
                    }
                }
            }
            "status" => {
                if let Some(args) = args {
                    if let Some(ArgValue::Number(n)) = first_argument(args, source) {
                        status_hint = Some(n);
                    }
                }
            }
            "header" => {
                if let Some(args) = args {
                    let all = real_arguments(args);
                    if let Some(name_node) = all.first() {
                        if let Some(name) = string_literal(*name_node, source) {
                            let literal =
                                all.get(1).and_then(|value| string_literal(*value, source));
                            response_headers.push((name, literal, node));
                        }
                    }
                }
            }
            "redirect" => {
                let all = args.map(real_arguments).unwrap_or_default();
                let status = arg_number_at(&all, 1, source);
                let location = all.first().and_then(|n| match arg_value(*n, source) {
                    ArgValue::String(s) => Some(s),
                    _ => None,
                });
                let mut headers = Vec::new();
                if let Some(location) = location {
                    headers.push(ResponseHeaderFact {
                        name: "Location".to_string(),
                        value: Some(location),
                        source_span: SourceSpan::from_node(
                            String::new(),
                            node,
                            "hono_redirect_location",
                        ),
                    });
                }
                responses.push(ResponseCall {
                    kind: ResponseKind::Redirect,
                    status,
                    value_node: None,
                    headers,
                    node,
                });
            }
            "json" | "text" | "html" | "body" => {
                let kind = match prop.as_str() {
                    "json" => ResponseKind::Json,
                    "text" => ResponseKind::Text,
                    "html" => ResponseKind::Html,
                    _ => ResponseKind::Body,
                };
                let all = args.map(real_arguments).unwrap_or_default();
                let status = arg_number_at(&all, 1, source);
                let mut headers = Vec::new();
                if let Some(headers_obj) = all.get(2) {
                    if headers_obj.kind() == "object" {
                        collect_object_string_pairs(*headers_obj, source, |name, value| {
                            headers.push(ResponseHeaderFact {
                                name,
                                value: Some(value),
                                source_span: SourceSpan::from_node(
                                    String::new(),
                                    *headers_obj,
                                    "hono_response_headers_arg",
                                ),
                            });
                        });
                    }
                }
                let value_node = all.first().copied();
                responses.push(ResponseCall {
                    kind,
                    status,
                    value_node,
                    headers,
                    node,
                });
            }
            _ => {}
        }
    });

    HandlerAnalysis {
        path_params,
        query_params,
        header_params,
        body,
        status_hint,
        response_headers,
        responses,
    }
}

/// True when the call target is `<ctx>.req.<method>` (request namespace).
fn is_req_target(call: Node, source: &str, ctx: &str) -> bool {
    let Some(function) = call.child_by_field_name("function") else {
        return false;
    };
    let Some(object) = function.child_by_field_name("object") else {
        return false;
    };
    access_segments(object, source)
        .is_some_and(|segs| segs.len() >= 2 && segs[0] == ctx && segs[1] == "req")
}

fn is_req_call(call: Node, source: &str, ctx: &str, method: &str) -> bool {
    let Some(prop) = call_property(call, source) else {
        return false;
    };
    prop == method && is_req_target(call, source, ctx)
}

fn collect_pattern_names(pattern: Node, source: &str, mut f: impl FnMut(String)) {
    let mut cursor = pattern.walk();
    for child in pattern.children(&mut cursor) {
        match child.kind() {
            "shorthand_property_identifier_pattern" => f(node_text(source, child).to_string()),
            "pair_pattern" => {
                if let Some(key) = child.child_by_field_name("key") {
                    if key.kind() == "property_identifier" {
                        f(node_text(source, key).to_string());
                    }
                }
            }
            "rest_pattern" => {
                if let Some(inner) = child.child_by_field_name("pattern") {
                    if inner.kind() == "identifier" {
                        f(node_text(source, inner).to_string());
                    }
                }
            }
            _ => {}
        }
    }
}

/// Reads literal string key/value pairs out of an object expression.
fn collect_object_string_pairs(object: Node, source: &str, mut f: impl FnMut(String, String)) {
    let mut cursor = object.walk();
    for child in object.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let name = match key.kind() {
            "property_identifier" => node_text(source, key).to_string(),
            "string" => match string_content(key, source) {
                Some(s) => s,
                None => continue,
            },
            _ => continue,
        };
        let Some(value) = child.child_by_field_name("value") else {
            continue;
        };
        if let Some(text) = string_content(value, source) {
            f(name, text);
        }
    }
}

enum ArgValue {
    String(String),
    Number(String),
    Other,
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
            if let Some(c) = n.child(i) {
                stack.push(c);
            }
        }
    }
}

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
    let function = call.child_by_field_name("function")?;
    if function.kind() == "member_expression" {
        let prop = function.child_by_field_name("property")?;
        if prop.kind() == "property_identifier" {
            return Some(node_text(source, prop).to_string());
        }
    }
    None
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
        if child.is_named() {
            out.push(child);
        }
    }
    out
}

fn first_argument(args: Node, source: &str) -> Option<ArgValue> {
    real_arguments(args)
        .into_iter()
        .next()
        .map(|node| arg_value(node, source))
}

/// Numeric literal at `index` in an argument list, if any.
fn arg_number_at(args: &[Node], index: usize, source: &str) -> Option<String> {
    match args.get(index) {
        Some(node) => match arg_value(*node, source) {
            ArgValue::Number(value) => Some(value),
            _ => None,
        },
        None => None,
    }
}

fn arg_value(node: Node, source: &str) -> ArgValue {
    match node.kind() {
        "string" => match string_content(node, source) {
            Some(s) => ArgValue::String(s),
            None => ArgValue::Other,
        },
        "template_string" if !has_template_substitution(node) => {
            match template_literal(node, source) {
                Some(s) => ArgValue::String(s),
                None => ArgValue::Other,
            }
        }
        "number" => ArgValue::Number(node_text(source, node).to_string()),
        _ => ArgValue::Other,
    }
}
