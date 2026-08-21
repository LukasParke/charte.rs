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

const ADAPTER_ID: &str = "rust/actix";

/// Actix attribute macros that declare exactly one HTTP method.
const ROUTE_MACROS: &[&str] = &["get", "post", "put", "patch", "delete"];

/// Method builders accepted by `web::<method>().to(handler)` registrations.
const METHOD_BUILDERS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "options", "head", "trace",
];

/// `HttpResponse::<Const>()` (CamelCase) and `StatusCode::<CONST>`
/// (SCREAMING_CASE) status mappings. Actix names the same statuses with two
/// different conventions depending on the entry point.
fn status_for_constant(name: &str) -> Option<&'static str> {
    match name {
        "Continue" | "CONTINUE" => Some("100"),
        "SwitchingProtocols" | "SWITCHING_PROTOCOLS" => Some("101"),
        "Ok" | "OK" => Some("200"),
        "Created" | "CREATED" => Some("201"),
        "Accepted" | "ACCEPTED" => Some("202"),
        "NonAuthoritativeInformation" | "NON_AUTHORITATIVE_INFORMATION" => Some("203"),
        "NoContent" | "NO_CONTENT" => Some("204"),
        "ResetContent" | "RESET_CONTENT" => Some("205"),
        "PartialContent" | "PARTIAL_CONTENT" => Some("206"),
        "MultipleChoices" | "MULTIPLE_CHOICES" => Some("300"),
        "MovedPermanently" | "MOVED_PERMANENTLY" => Some("301"),
        "Found" | "FOUND" => Some("302"),
        "SeeOther" | "SEE_OTHER" => Some("303"),
        "NotModified" | "NOT_MODIFIED" => Some("304"),
        "TemporaryRedirect" | "TEMPORARY_REDIRECT" => Some("307"),
        "PermanentRedirect" | "PERMANENT_REDIRECT" => Some("308"),
        "BadRequest" | "BAD_REQUEST" => Some("400"),
        "Unauthorized" | "UNAUTHORIZED" => Some("401"),
        "PaymentRequired" | "PAYMENT_REQUIRED" => Some("402"),
        "Forbidden" | "FORBIDDEN" => Some("403"),
        "NotFound" | "NOT_FOUND" => Some("404"),
        "MethodNotAllowed" | "METHOD_NOT_ALLOWED" => Some("405"),
        "NotAcceptable" | "NOT_ACCEPTABLE" => Some("406"),
        "RequestTimeout" | "REQUEST_TIMEOUT" => Some("408"),
        "Conflict" | "CONFLICT" => Some("409"),
        "Gone" | "GONE" => Some("410"),
        "LengthRequired" | "LENGTH_REQUIRED" => Some("411"),
        "PreconditionFailed" | "PRECONDITION_FAILED" => Some("412"),
        "PayloadTooLarge" | "PAYLOAD_TOO_LARGE" => Some("413"),
        "UnsupportedMediaType" | "UNSUPPORTED_MEDIA_TYPE" => Some("415"),
        "RangeNotSatisfiable" | "RANGE_NOT_SATISFIABLE" => Some("416"),
        "ExpectationFailed" | "EXPECTATION_FAILED" => Some("417"),
        "ImATeapot" | "IM_A_TEAPOT" => Some("418"),
        "UnprocessableEntity" | "UNPROCESSABLE_ENTITY" => Some("422"),
        "TooManyRequests" | "TOO_MANY_REQUESTS" => Some("429"),
        "InternalServerError" | "INTERNAL_SERVER_ERROR" => Some("500"),
        "NotImplemented" | "NOT_IMPLEMENTED" => Some("501"),
        "BadGateway" | "BAD_GATEWAY" => Some("502"),
        "ServiceUnavailable" | "SERVICE_UNAVAILABLE" => Some("503"),
        "GatewayTimeout" | "GATEWAY_TIMEOUT" => Some("504"),
        _ => None,
    }
}

pub struct ActixAdapter;

impl FrameworkAdapter for ActixAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::Rust
    }
    fn framework(&self) -> &'static str {
        "actix"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|f| f.source_file.language == Language::Rust && uses_actix(&f.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::Rust && uses_actix(&f.source))
            .collect();
        if files.is_empty() {
            return;
        }

        let mut allocator = FactIdAllocator::new(facts.len());
        let mut extractor = ActixExtractor::new(&files);
        extractor.run(&mut allocator, facts, diagnostics);
    }
}

fn uses_actix(source: &str) -> bool {
    source.contains("use actix_web") || source.contains("actix_web::")
}

// ---------------------------------------------------------------------------
// Extraction driver
// ---------------------------------------------------------------------------

/// Identifies a routing root (`App::new()`, `web::resource(..)`,
/// `web::scope(..)`) by its position so mounts compose across expressions.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct RootKey {
    file: usize,
    byte: usize,
}

struct StructDef<'a> {
    fields: Vec<(String, Node<'a>)>,
}

struct HandlerInfo<'a> {
    file_index: usize,
    node: Node<'a>,
}

struct ActixExtractor<'a> {
    files: &'a [&'a ParsedFile],
    structs: BTreeMap<String, StructDef<'a>>,
    handlers: BTreeMap<String, HandlerInfo<'a>>,
    /// Prefix contributed by each routing root itself (`""` for `App::new()`).
    root_bases: BTreeMap<RootKey, String>,
    /// Display name for each routing root, used as the middleware `router`.
    root_names: BTreeMap<RootKey, String>,
    /// Mount edges: routing root -> roots serviced into it.
    mounts: BTreeMap<RootKey, BTreeSet<RootKey>>,
    /// `.wrap(...)` evidence per routing root, sorted by source byte.
    wraps: BTreeMap<RootKey, Vec<WrapEvidence>>,
    /// Nodes already reported as `CHARTE_RS_ACTIX_DYNAMIC_PATH`.
    dynamic_reported: BTreeSet<RootKey>,
}

/// One `.wrap(...)` middleware registration attached to a routing root.
struct WrapEvidence {
    name: String,
    span: SourceSpan,
    byte: usize,
}

impl<'a> ActixExtractor<'a> {
    fn new(files: &'a [&'a ParsedFile]) -> Self {
        let mut extractor = Self {
            files,
            structs: BTreeMap::new(),
            handlers: BTreeMap::new(),
            root_bases: BTreeMap::new(),
            root_names: BTreeMap::new(),
            mounts: BTreeMap::new(),
            wraps: BTreeMap::new(),
            dynamic_reported: BTreeSet::new(),
        };
        extractor.collect_structs();
        extractor.collect_handlers();
        extractor
    }

    fn collect_structs(&mut self) {
        let mut structs = BTreeMap::new();
        for file in self.files {
            let source = file.source.as_str();
            for_each_node(file, |node| {
                if node.kind() != "struct_item" {
                    return;
                }
                let (Some(name), Some(body)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("body"),
                ) else {
                    return;
                };
                let mut fields = Vec::new();
                let mut cursor = body.walk();
                for child in body.children(&mut cursor) {
                    if child.kind() != "field_declaration" {
                        continue;
                    }
                    if let (Some(field_name), Some(field_type)) = (
                        child.child_by_field_name("name"),
                        child.child_by_field_name("type"),
                    ) {
                        let rust_name = node_text(source, field_name);
                        fields.push((
                            serialized_field_name(child, node, source, rust_name),
                            field_type,
                        ));
                    }
                }
                structs.insert(node_text(source, name).to_string(), StructDef { fields });
            });
        }
        self.structs = structs;
    }

    fn collect_handlers(&mut self) {
        let mut handlers = BTreeMap::new();
        for (index, file) in self.files.iter().enumerate() {
            let source = file.source.as_str();
            for_each_node(file, |node| {
                if node.kind() != "function_item" {
                    return;
                }
                if let Some(name) = node.child_by_field_name("name") {
                    handlers.insert(
                        node_text(source, name).to_string(),
                        HandlerInfo {
                            file_index: index,
                            node,
                        },
                    );
                }
            });
        }
        self.handlers = handlers;
    }

    fn run(
        &mut self,
        allocator: &mut FactIdAllocator,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        emit_struct_schemas(self, allocator, facts);

        let mut candidates: Vec<RouteCandidate<'a>> = Vec::new();
        for index in 0..self.files.len() {
            let file = self.files[index];
            let mut scan = ScanState::new(index, file);
            self.collect_bindings(&mut scan);
            self.collect_routes(&mut scan);
            candidates.append(&mut scan.candidates);
            diagnostics.append(&mut scan.file_diagnostics);
            for (key, evidence) in scan.take_wraps() {
                self.wraps.entry(key).or_default().extend(evidence);
            }
        }

        for evidence in self.wraps.values_mut() {
            evidence.sort_by_key(|entry| entry.byte);
        }

        let mut memo = BTreeMap::new();
        candidates.sort_by_key(|candidate| candidate.sort_byte);
        for candidate in candidates {
            let full_path = match candidate.root_key {
                None => candidate.rel_path.clone(),
                Some(key) => match self.total_prefix(key, &mut memo) {
                    Some(total) => join_paths(&total, &candidate.rel_path),
                    None => continue,
                },
            };
            emit_route(self, &candidate, &full_path, allocator, facts);
        }

        diagnostics.sort_by(|a, b| {
            let a_byte = a.source_span.as_ref().map(|s| s.byte_start).unwrap_or(0);
            let b_byte = b.source_span.as_ref().map(|s| s.byte_start).unwrap_or(0);
            a_byte.cmp(&b_byte).then_with(|| a.code.cmp(&b.code))
        });
    }

    /// Composed prefix for a routing root: the parent mount chain total
    /// followed by the root's own base prefix. Cycles resolve to `None`.
    fn total_prefix(
        &self,
        key: RootKey,
        memo: &mut BTreeMap<RootKey, Option<String>>,
    ) -> Option<String> {
        if let Some(cached) = memo.get(&key) {
            return cached.clone();
        }
        memo.insert(key, None);
        let base = self.root_bases.get(&key).cloned().unwrap_or_default();
        let total = match self
            .mounts
            .get(&key)
            .and_then(|parents| parents.iter().next())
        {
            Some(parent) => self
                .total_prefix(*parent, memo)
                .map(|parent_total| join_paths(&parent_total, &base)),
            None => Some(base),
        };
        memo.insert(key, total.clone());
        total
    }

    fn report_dynamic(&mut self, scan: &mut ScanState<'a>, node: Node<'_>) {
        let key = RootKey {
            file: scan.file_index,
            byte: node.start_byte(),
        };
        if !self.dynamic_reported.insert(key) {
            return;
        }
        scan.file_diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_ACTIX_DYNAMIC_PATH",
            "Actix dynamic (non-literal) path expression is not supported; the route was skipped.",
            Some(ADAPTER_ID.to_string()),
            Some(SourceSpan::from_node(
                scan.rel.clone(),
                node,
                "actix_dynamic_path",
            )),
        ));
    }

    fn report_unresolved_scope(&mut self, scan: &mut ScanState<'a>, node: Node<'_>, name: &str) {
        scan.file_diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_ACTIX_UNRESOLVED_SCOPE",
            format!(
                "Actix `service` argument `{name}` could not be resolved to a handler, resource, or scope; the registration was skipped."
            ),
            Some(ADAPTER_ID.to_string()),
            Some(SourceSpan::from_node(
                scan.rel.clone(),
                node,
                "actix_unresolved_scope",
            )),
        ));
    }

    /// Resolves an expression to the routing root it is chained onto,
    /// registering the root's base prefix when first seen.
    fn resolve_root(&mut self, scan: &mut ScanState<'a>, node: Node<'_>) -> Option<RootKey> {
        match node.kind() {
            "call_expression" => {
                let func = node.child_by_field_name("function")?;
                match func.kind() {
                    "identifier" | "scoped_identifier" => {
                        let text = node_text(scan.source, func);
                        let last = last_path_segment(text);
                        let key = RootKey {
                            file: scan.file_index,
                            byte: node.start_byte(),
                        };
                        if text == "App::new" {
                            self.root_bases.entry(key).or_default();
                            self.root_names
                                .entry(key)
                                .or_insert_with(|| text.to_string());
                            Some(key)
                        } else if last == "resource" || last == "scope" {
                            let args = node.child_by_field_name("arguments")?;
                            let first = first_argument(args)?;
                            match string_literal_text(first, scan.source) {
                                Some(prefix) => {
                                    self.root_bases.entry(key).or_insert_with(|| prefix.clone());
                                    self.root_names
                                        .entry(key)
                                        .or_insert_with(|| format!("{last}({prefix:?})"));
                                    Some(key)
                                }
                                None => {
                                    self.report_dynamic(scan, first);
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    }
                    "field_expression" => {
                        let value = func.child_by_field_name("value")?;
                        self.resolve_root(scan, value)
                    }
                    _ => None,
                }
            }
            "identifier" => {
                let name = node_text(scan.source, node);
                scan.bindings.get(name).copied()
            }
            _ => None,
        }
    }

    /// Tracks `let name = <app/scope/resource chain>;` bindings so later
    /// `service(name)` calls and chained registrations resolve to the same
    /// routing root.
    fn collect_bindings(&mut self, scan: &mut ScanState<'a>) {
        let file = self.files[scan.file_index];
        for_each_node(file, |node| {
            if node.kind() != "let_declaration" {
                return;
            }
            let (Some(pattern), Some(value)) = (
                node.child_by_field_name("pattern"),
                node.child_by_field_name("value"),
            ) else {
                return;
            };
            if pattern.kind() != "identifier" {
                return;
            }
            if let Some(key) = self.resolve_root(scan, value) {
                let name = node_text(scan.source, pattern).to_string();
                scan.bindings.insert(name, key);
            }
        });
    }

    fn collect_routes(&mut self, scan: &mut ScanState<'a>) {
        let file = self.files[scan.file_index];
        self.collect_macro_routes(scan, file);
        for_each_node(file, |node| {
            if node.kind() != "call_expression" {
                return;
            }
            let Some(func) = node.child_by_field_name("function") else {
                return;
            };
            if func.kind() != "field_expression" {
                return;
            }
            let Some(field) = func.child_by_field_name("field") else {
                return;
            };
            match node_text(scan.source, field) {
                "route" => self.collect_route_call(scan, node, func),
                "service" => self.collect_service_call(scan, node, func),
                "wrap" => self.collect_wrap_call(scan, node, func),
                _ => {}
            }
        });
    }

    /// `#[get("/path")]` (and siblings) directly above a handler function.
    /// `#[route("/path", method = "GET", ...)]` expands to one route per
    /// listed method.
    fn collect_macro_routes(&mut self, scan: &mut ScanState<'a>, file: &'a ParsedFile) {
        let source = file.source.as_str();
        let mut pending: Vec<Node> = Vec::new();
        let root = file.tree.root_node();
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            match child.kind() {
                "attribute_item" => pending.push(child),
                "function_item" => {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| node_text(source, n).to_string());
                    for attribute in pending.drain(..) {
                        let Some((macro_name, arguments)) =
                            attribute_macro_parts(attribute, source)
                        else {
                            continue;
                        };
                        let mut args = named_children(arguments).into_iter();
                        let Some(path_node) = args.next() else {
                            continue;
                        };
                        let Some(rel_path) = string_literal_text(path_node, source) else {
                            self.report_dynamic(scan, path_node);
                            continue;
                        };
                        let methods: Vec<&'static str> = if macro_name == "route" {
                            self.route_attribute_methods(scan, arguments)
                        } else {
                            ROUTE_MACROS
                                .iter()
                                .find(|candidate| **candidate == macro_name)
                                .copied()
                                .into_iter()
                                .collect()
                        };
                        if methods.is_empty() {
                            continue;
                        }
                        let handler = name.clone().unwrap_or_default();
                        let info = self.handlers.get(&handler);
                        for method in methods {
                            scan.candidates.push(RouteCandidate {
                                sort_byte: attribute.start_byte(),
                                method: method.to_string(),
                                rel_path: rel_path.clone(),
                                handler: handler.clone(),
                                root_key: None,
                                path_node,
                                handler_file: info.map(|info| info.file_index),
                                handler_node: info.map(|info| info.node),
                                redirect_target: None,
                            });
                        }
                    }
                }
                _ => pending.clear(),
            }
        }
    }

    /// Reads the `method = "VERB"` pairs of a `#[route(...)]` argument list
    /// into supported HTTP methods; unrecognized verbs are reported.
    fn route_attribute_methods(
        &mut self,
        scan: &mut ScanState<'a>,
        arguments: Node<'_>,
    ) -> Vec<&'static str> {
        let mut methods = Vec::new();
        let mut args = named_children(arguments).into_iter().peekable();
        while let Some(item) = args.next() {
            if item.kind() != "identifier" || node_text(scan.source, item) != "method" {
                continue;
            }
            let Some(value) = args.peek().copied() else {
                break;
            };
            let Some(verb) = string_literal_text(value, scan.source) else {
                continue;
            };
            match METHOD_BUILDERS.iter().find(|m| **m == verb.to_ascii_lowercase()) {
                Some(method) => methods.push(*method),
                None => scan.file_diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_ACTIX_UNKNOWN_METHOD",
                    format!(
                        "Actix `#[route]` HTTP method `{verb}` is not supported; the expansion was skipped."
                    ),
                    Some(ADAPTER_ID.to_string()),
                    Some(SourceSpan::from_node(
                        scan.rel.clone(),
                        value,
                        "actix_unknown_method",
                    )),
                )),
            }
            args.next();
        }
        methods
    }

    /// `web::<method>().to(handler)` registered through `.route(path, ..)`
    /// (App/scope form) or `.route(web::<method>().to(handler))` where the
    /// path lives on the surrounding `web::resource(..)`.
    fn collect_route_call(&mut self, scan: &mut ScanState<'a>, call: Node<'a>, func: Node<'_>) {
        let Some(object) = func.child_by_field_name("value") else {
            return;
        };
        let Some(root_key) = self.resolve_root(scan, object) else {
            return;
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let args = real_arguments(args);
        let (rel_path, method_call, path_node) = match (args.first(), args.get(1)) {
            // `.route(path, web::get().to(h))`
            (Some(path_node), Some(method_call)) => {
                let Some(rel_path) = string_literal_text(*path_node, scan.source) else {
                    self.report_dynamic(scan, *path_node);
                    return;
                };
                (rel_path, *method_call, Some(*path_node))
            }
            // `.route(web::get().to(h))` on a `web::resource(..)`
            (Some(method_call), None) => (String::new(), *method_call, None),
            _ => return,
        };
        let Some((method, handler)) = method_builder_target(method_call, scan.source) else {
            return;
        };
        let info = self.handlers.get(&handler);
        scan.candidates.push(RouteCandidate {
            sort_byte: call.start_byte(),
            method,
            rel_path,
            handler,
            path_node: path_node.unwrap_or(method_call),
            root_key: Some(root_key),
            handler_file: info.map(|info| info.file_index),
            handler_node: info.map(|info| info.node),
            redirect_target: None,
        });
    }

    /// `.wrap(...)` middleware evidence attached to a routing root.
    fn collect_wrap_call(&mut self, scan: &mut ScanState<'a>, call: Node<'_>, func: Node<'_>) {
        let Some(object) = func.child_by_field_name("value") else {
            return;
        };
        let Some(root_key) = self.resolve_root(scan, object) else {
            return;
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let Some(arg) = first_argument(args) else {
            return;
        };
        let name = match arg.kind() {
            "identifier" | "scoped_identifier" => last_path_segment(node_text(scan.source, arg)),
            "call_expression" => {
                let Some(inner) = arg.child_by_field_name("function") else {
                    return;
                };
                if !matches!(inner.kind(), "identifier" | "scoped_identifier") {
                    return;
                }
                // Head of the constructor path: `Logger::default` -> `Logger`.
                let text = node_text(scan.source, inner);
                text.split("::").next().unwrap_or(text).to_string()
            }
            _ => return,
        };
        scan.wraps.entry(root_key).or_default().push(WrapEvidence {
            span: SourceSpan::from_node(scan.rel.clone(), arg, "actix_wrap"),
            byte: arg.start_byte(),
            name,
        });
    }

    /// Display name for a routing root (`App::new`,
    /// `web::scope("/api")`, ...), used as the middleware `router`.
    fn root_name(&self, key: RootKey) -> String {
        self.root_names.get(&key).cloned().unwrap_or_default()
    }

    /// `.wrap(...)` evidence for a route's root chain: outermost root first,
    /// source order within each root.
    fn wrap_entries(&self, key: RootKey) -> Vec<&WrapEvidence> {
        let mut chain = Vec::new();
        let mut current = Some(key);
        while let Some(step) = current {
            if chain.contains(&step) {
                break; // cycle guard; mirrors `total_prefix`'s first-parent rule
            }
            chain.push(step);
            current = self
                .mounts
                .get(&step)
                .and_then(|parents| parents.iter().next())
                .copied();
        }
        chain.reverse();
        chain
            .into_iter()
            .filter_map(|step| self.wraps.get(&step))
            .flatten()
            .collect()
    }

    /// `.service(x)` mounts compose prefixes; unresolvable identifiers are
    /// reported instead of silently dropped.
    fn collect_service_call(&mut self, scan: &mut ScanState<'a>, call: Node<'a>, func: Node<'_>) {
        let Some(object) = func.child_by_field_name("value") else {
            return;
        };
        let Some(parent_root) = self.resolve_root(scan, object) else {
            return;
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let Some(arg) = first_argument(args) else {
            return;
        };
        match arg.kind() {
            "identifier" => {
                let name = node_text(scan.source, arg).to_string();
                if self.handlers.contains_key(&name) {
                    // Macro-attributed handlers emit their routes from the
                    // attribute itself; there is nothing to mount.
                    return;
                }
                if let Some(child_root) = scan.bindings.get(&name).copied() {
                    self.mounts
                        .entry(child_root)
                        .or_default()
                        .insert(parent_root);
                    return;
                }
                self.report_unresolved_scope(scan, arg, &name);
            }
            "call_expression" => {
                if let Some(((from_path, from_node), target)) =
                    redirect_call_parts(arg, scan.source)
                {
                    scan.candidates.push(RouteCandidate {
                        sort_byte: arg.start_byte(),
                        method: "get".to_string(),
                        rel_path: from_path,
                        handler: "web::redirect".to_string(),
                        path_node: from_node,
                        root_key: Some(parent_root),
                        handler_file: None,
                        handler_node: None,
                        redirect_target: Some(target),
                    });
                    return;
                }
                if let Some(child_root) = self.resolve_root(scan, arg) {
                    self.mounts
                        .entry(child_root)
                        .or_default()
                        .insert(parent_root);
                }
            }
            _ => {}
        }
    }
}

/// Per-file mutable state produced while scanning.
struct ScanState<'a> {
    file_index: usize,
    source: &'a str,
    rel: String,
    bindings: BTreeMap<String, RootKey>,
    candidates: Vec<RouteCandidate<'a>>,
    file_diagnostics: Vec<Diagnostic>,
    wraps: BTreeMap<RootKey, Vec<WrapEvidence>>,
}

impl<'a> ScanState<'a> {
    fn new(file_index: usize, file: &'a ParsedFile) -> Self {
        Self {
            file_index,
            source: file.source.as_str(),
            rel: file.source_file.relative_path.clone(),
            bindings: BTreeMap::new(),
            candidates: Vec::new(),
            file_diagnostics: Vec::new(),
            wraps: BTreeMap::new(),
        }
    }

    /// Moves collected `.wrap(...)` evidence out for merging across files.
    fn take_wraps(&mut self) -> BTreeMap<RootKey, Vec<WrapEvidence>> {
        std::mem::take(&mut self.wraps)
    }
}
struct RouteCandidate<'a> {
    sort_byte: usize,
    method: String,
    rel_path: String,
    handler: String,
    /// `None` for macro-attributed handlers whose paths are always absolute.
    root_key: Option<RootKey>,
    path_node: Node<'a>,
    handler_file: Option<usize>,
    handler_node: Option<Node<'a>>,
    /// `Some(target)` marks a `web::redirect(from, target)` service route.
    redirect_target: Option<String>,
}

/// Splits a route-declaring attribute item into its macro name and argument
/// token tree, e.g. `#[get("/x")]` or `#[actix_web::route("/x", method = "GET")]`.
fn attribute_macro_parts<'a>(
    attribute_item: Node<'a>,
    source: &'a str,
) -> Option<(String, Node<'a>)> {
    let attribute = named_children(attribute_item).into_iter().next()?;
    if attribute.kind() != "attribute" {
        return None;
    }
    let name = named_children(attribute).into_iter().next()?;
    if !matches!(name.kind(), "identifier" | "scoped_identifier") {
        return None;
    }
    let macro_name = last_path_segment(node_text(source, name));
    let arguments = attribute.child_by_field_name("arguments")?;
    Some((macro_name, arguments))
}

/// Recognizes a `web::redirect(from, to)` registration and returns its
/// `((from path, from node), target URL)` parts.
fn redirect_call_parts<'a>(call: Node<'a>, source: &str) -> Option<((String, Node<'a>), String)> {
    let func = call.child_by_field_name("function")?;
    if !matches!(func.kind(), "identifier" | "scoped_identifier") {
        return None;
    }
    if last_path_segment(node_text(source, func)) != "redirect" {
        return None;
    }
    let args = real_arguments(call.child_by_field_name("arguments")?);
    if args.len() != 2 {
        return None;
    }
    let from = string_literal_text(args[0], source)?;
    let to = string_literal_text(args[1], source)?;
    Some(((from, args[0]), to))
}

/// Converts a SCREAMING_SNAKE_CASE header constant (`LOCATION`,
/// `X_REQUEST_ID`) to its canonical header casing (`Location`,
/// `X-Request-Id`); non-constant names are rejected.
fn header_constant_name(text: &str) -> Option<String> {
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
    {
        return None;
    }
    let parts: Vec<String> = text
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    first.to_ascii_uppercase().to_string() + &chars.as_str().to_ascii_lowercase()
                }
                None => String::new(),
            }
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("-"))
    }
}

/// Extracts `(method, handler)` from `web::get().to(handler)`.
fn method_builder_target(call: Node<'_>, source: &str) -> Option<(String, String)> {
    let func = call.child_by_field_name("function")?;
    if func.kind() != "field_expression" {
        return None;
    }
    let field = func.child_by_field_name("field")?;
    if node_text(source, field) != "to" {
        return None;
    }
    let builder = func.child_by_field_name("value")?;
    let builder_func = builder.child_by_field_name("function")?;
    if !matches!(builder_func.kind(), "identifier" | "scoped_identifier") {
        return None;
    }
    let builder_name = last_path_segment(node_text(source, builder_func));
    if !METHOD_BUILDERS.contains(&builder_name.as_str()) {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let handler = first_argument(args)?;
    if handler.kind() != "identifier" {
        return None;
    }
    Some((builder_name, node_text(source, handler).to_string()))
}

// ---------------------------------------------------------------------------
// Serde rename attributes
// ---------------------------------------------------------------------------

/// Reads every `key = "value"` pair out of the `#[serde(...)]` attributes on
/// a node (struct item or field declaration); other attributes are ignored.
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
        if last_path_segment(node_text(source, name)) != "serde" {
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
            let Some(value) = args.peek().copied() else {
                break;
            };
            if let Some(text) = string_literal_text(value, source) {
                pairs.push((node_text(source, key).to_string(), text));
            }
        }
    }
    pairs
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

// ---------------------------------------------------------------------------
// Schema facts from struct definitions
// ---------------------------------------------------------------------------

fn emit_struct_schemas(
    extractor: &ActixExtractor<'_>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    for file in extractor.files {
        let source = file.source.as_str();
        let rel = file.source_file.relative_path.clone();
        let mut items: Vec<Node> = Vec::new();
        for_each_node(file, |node| {
            if node.kind() == "struct_item" {
                items.push(node);
            }
        });
        // `for_each_node` uses a stack; restore source order for determinism.
        items.sort_by_key(|node| node.start_byte());
        for item in items {
            let (Some(name), Some(body)) = (
                item.child_by_field_name("name"),
                item.child_by_field_name("body"),
            ) else {
                continue;
            };
            let mut properties = BTreeMap::new();
            let mut required: Vec<String> = Vec::new();
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if child.kind() != "field_declaration" {
                    continue;
                }
                let (Some(field_name), Some(field_type)) = (
                    child.child_by_field_name("name"),
                    child.child_by_field_name("type"),
                ) else {
                    continue;
                };
                let field =
                    serialized_field_name(child, item, source, node_text(source, field_name));
                let optional = is_option_type_named(field_type, source);
                properties.insert(
                    field.clone(),
                    SchemaPropertyFact {
                        schema: rust_type_schema(field_type, source),
                        required: !optional,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            child,
                            "actix_struct_field",
                        ),
                    },
                );
                if !optional {
                    required.push(field);
                }
            }
            facts.push(ExtractionFact::Schema(SchemaFact {
                schema_version: 1,
                id: allocator.next_id("schema"),
                adapter_id: ADAPTER_ID.to_string(),
                name: node_text(source, name).to_string(),
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), item, "actix_struct_definition"),
                extraction_reason: "actix_struct_definition".to_string(),
            }));
        }
    }
}

/// Maps a Rust type expression onto an OpenAPI schema reference.
fn rust_type_schema(node: Node<'_>, source: &str) -> SchemaRefFact {
    match node.kind() {
        "type_identifier" | "primitive_type" => primitive_schema(node_text(source, node)),
        "reference_type" => match node.child_by_field_name("inner_type") {
            Some(inner) => rust_type_schema(inner, source),
            None => SchemaRefFact::Unknown,
        },
        "generic_type" => {
            let Some(base) = generic_base_name(node, source) else {
                return SchemaRefFact::Unknown;
            };
            let args = type_argument_nodes(node);
            match base.as_str() {
                "Vec" | "HashSet" | "BTreeSet" => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Array {
                        items: Box::new(
                            args.first()
                                .map(|arg| rust_type_schema(*arg, source))
                                .unwrap_or(SchemaRefFact::Unknown),
                        ),
                    },
                },
                "Option" => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Nullable {
                        schema: Box::new(
                            args.first()
                                .map(|arg| rust_type_schema(*arg, source))
                                .unwrap_or(SchemaRefFact::Unknown),
                        ),
                    },
                },
                "HashMap" | "BTreeMap" => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Map {
                        additional_properties: Box::new(
                            args.get(1)
                                .or_else(|| args.first())
                                .map(|arg| rust_type_schema(*arg, source))
                                .unwrap_or(SchemaRefFact::Unknown),
                        ),
                    },
                },
                _ => SchemaRefFact::Ref { name: base },
            }
        }
        "scoped_type_identifier" => {
            primitive_schema(last_path_segment(node_text(source, node)).as_str())
        }
        _ => SchemaRefFact::Unknown,
    }
}

fn primitive_schema(name: &str) -> SchemaRefFact {
    let shape = match name {
        "String" | "str" | "char" => SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
        "i8" | "i16" | "i32" | "u8" | "u16" | "u32" | "int" | "i128" | "u128" => {
            SchemaFactShape::Primitive {
                name: "integer".to_string(),
                format: None,
            }
        }
        "i64" | "u64" | "isize" | "usize" => SchemaFactShape::Primitive {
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
        "bool" => SchemaFactShape::Primitive {
            name: "boolean".to_string(),
            format: None,
        },
        other => {
            return SchemaRefFact::Ref {
                name: other.to_string(),
            };
        }
    };
    SchemaRefFact::Inline { schema: shape }
}

fn is_option_type_named(node: Node<'_>, source: &str) -> bool {
    node.kind() == "generic_type" && generic_base_name(node, source).as_deref() == Some("Option")
}

/// Last segment of a (possibly scoped) Rust path, e.g. `web::Form` -> `Form`.
fn last_path_segment(path: &str) -> String {
    path.rsplit("::").next().unwrap_or(path).to_string()
}

/// Base type name of a `generic_type`, resolving qualified bases such as
/// `web::Form` to `Form`.
fn generic_base_name(generic: Node<'_>, source: &str) -> Option<String> {
    let base = generic.child_by_field_name("type")?;
    match base.kind() {
        "type_identifier" => Some(node_text(source, base).to_string()),
        "scoped_type_identifier" => Some(last_path_segment(node_text(source, base))),
        _ => None,
    }
}

fn type_argument_nodes(generic: Node<'_>) -> Vec<Node<'_>> {
    // The grammar names this field `type_arguments`.
    let Some(args) = generic.child_by_field_name("type_arguments") else {
        return Vec::new();
    };
    if args.kind() != "type_arguments" {
        return Vec::new();
    }
    named_children(args)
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

// ---------------------------------------------------------------------------
// Route fact emission
// ---------------------------------------------------------------------------

fn emit_route(
    extractor: &ActixExtractor<'_>,
    candidate: &RouteCandidate<'_>,
    full_path: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let route_id = allocator.next_id("route");
    let decl_file = candidate
        .root_key
        .map(|key| key.file)
        .or(candidate.handler_file)
        .unwrap_or(0);
    facts.push(ExtractionFact::Route(RouteFact {
        schema_version: 1,
        id: route_id.clone(),
        adapter_id: ADAPTER_ID.to_string(),
        method: candidate.method.clone(),
        path: full_path.to_string(),
        handler: candidate.handler.clone(),
        confidence: Confidence::Exact,
        source_span: SourceSpan::from_node(
            extractor.files[decl_file].source_file.relative_path.clone(),
            candidate.path_node,
            "actix_route",
        ),
        extraction_reason: if candidate.redirect_target.is_some() {
            "actix_redirect_service"
        } else if candidate.root_key.is_none() {
            "actix_route_macro"
        } else {
            "actix_route_call"
        }
        .to_string(),
    }));
    // `.wrap(...)` evidence from the route's root chain, outermost first.
    if let Some(root_key) = candidate.root_key {
        for (order, entry) in extractor.wrap_entries(root_key).into_iter().enumerate() {
            facts.push(ExtractionFact::Middleware(MiddlewareFact {
                schema_version: 1,
                id: allocator.next_id("middleware"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                router: extractor.root_name(root_key),
                middleware: entry.name.clone(),
                order,
                confidence: Confidence::Inferred,
                source_span: entry.span.clone(),
                extraction_reason: "actix_wrap".to_string(),
            }));
            // Name heuristic: a wrap whose name hints at authentication or
            // authorization (`Auth`, `JwtAuth`, `RequireAdmin`, ...) promotes
            // the route to a bearer security requirement named after the
            // middleware. Non-auth wraps stay middleware-only; see the
            // fixture README for the limits of this heuristic.
            if wrap_name_has_auth_hint(&entry.name) {
                facts.push(ExtractionFact::Security(SecurityFact {
                    schema_version: 1,
                    id: allocator.next_id("security"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.clone(),
                    scheme_name: entry.name.clone(),
                    scheme: SecuritySchemeFact::Http {
                        scheme: "bearer".to_string(),
                        bearer_format: None,
                    },
                    metadata: None,
                    confidence: Confidence::Inferred,
                    source_span: entry.span.clone(),
                    extraction_reason: "actix_wrap_auth_hint".to_string(),
                }));
            }
        }
    }

    // `web::redirect(from, to)`: a fixed `307 Temporary Redirect` whose
    // Location header carries the target verbatim.
    if let Some(target) = &candidate.redirect_target {
        let rel = extractor.files[decl_file].source_file.relative_path.clone();
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.clone(),
            handler: candidate.handler.clone(),
            status: "307".to_string(),
            description: String::new(),
            media_type: None,
            schema: SchemaRefFact::Unknown,
            headers: vec![ResponseHeaderFact {
                name: "Location".to_string(),
                value: Some(target.clone()),
                source_span: SourceSpan::from_node(
                    rel.clone(),
                    candidate.path_node,
                    "actix_redirect_location",
                ),
            }],
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel, candidate.path_node, "actix_redirect_service"),
            extraction_reason: "actix_redirect_service".to_string(),
        }));
        return;
    }

    let (Some(handler_node), Some(handler_file)) = (candidate.handler_node, candidate.handler_file)
    else {
        return;
    };
    extract_sub_facts(
        extractor,
        extractor.files[handler_file],
        handler_node,
        &route_id,
        &candidate.handler,
        full_path,
        allocator,
        facts,
    );
}

#[allow(clippy::too_many_arguments)]
fn extract_sub_facts(
    extractor: &ActixExtractor<'_>,
    handler_file: &ParsedFile,
    handler_node: Node<'_>,
    route_id: &str,
    handler: &str,
    full_path: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = handler_file.source.as_str();
    let rel = handler_file.source_file.relative_path.clone();

    // Handler documentation lifted verbatim into the operation description.
    if let Some((text, doc_node)) = handler_doc_text(handler_node, source) {
        facts.push(ExtractionFact::Description(DescriptionFact {
            schema_version: 1,
            id: allocator.next_id("description"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            text,
            source_span: SourceSpan::from_node(rel.clone(), doc_node, "actix_doc_comment"),
            extraction_reason: "actix_doc_comment".to_string(),
        }));
    }
    let signature = handler_node
        .child_by_field_name("parameters")
        .map(|parameters| signature_params(parameters, source))
        .unwrap_or_default();

    let mut responded = false;
    for param in &signature {
        match extractor_kind(param.type_node, source) {
            ExtractorKind::Path(inner) => {
                emit_path_params(
                    extractor, source, &rel, route_id, handler, param.node, inner, full_path,
                    allocator, facts,
                );
            }
            ExtractorKind::Query(inner) => {
                emit_query_params(
                    extractor, source, &rel, route_id, handler, param.node, inner, allocator, facts,
                );
            }
            ExtractorKind::Json(inner) => {
                responded = true;
                emit_body_fact(
                    extractor,
                    source,
                    &rel,
                    route_id,
                    handler,
                    param.node,
                    inner,
                    "application/json",
                    "actix_json_extractor",
                    allocator,
                    facts,
                );
            }
            ExtractorKind::Form(inner) => {
                responded = true;
                emit_body_fact(
                    extractor,
                    source,
                    &rel,
                    route_id,
                    handler,
                    param.node,
                    inner,
                    "application/x-www-form-urlencoded",
                    "actix_form_extractor",
                    allocator,
                    facts,
                );
            }
            ExtractorKind::HttpRequest | ExtractorKind::Other => {
                if let Some(type_name) = guard_extractor_name(param.type_node, source) {
                    facts.push(ExtractionFact::RouteConstraint(RouteConstraintFact {
                        schema_version: 1,
                        id: allocator.next_id("route-constraint"),
                        adapter_id: ADAPTER_ID.to_string(),
                        route_id: route_id.to_string(),
                        constraint: RouteConstraintKind::CustomMatcher {
                            name: format!("actix_guard:{type_name}"),
                        },
                        confidence: Confidence::Partial,
                        source_span: SourceSpan::from_node(
                            rel.clone(),
                            param.node,
                            "actix_guard_extractor",
                        ),
                        extraction_reason: "actix_guard_extractor".to_string(),
                    }));
                }
            }
        }
    }

    let analysis = analyze_handler_body(extractor, handler_file, handler_node, &signature);
    for (name, node) in analysis.header_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            name,
            location: ParameterLocation::Header,
            required: false,
            schema: SchemaRefFact::Inline {
                schema: SchemaFactShape::Primitive {
                    name: "string".to_string(),
                    format: None,
                },
            },
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, "actix_header_access"),
            extraction_reason: "actix_headers_get".to_string(),
        }));
    }
    for draft in analysis.responses {
        responded = true;
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            status: draft.status,
            description: String::new(),
            media_type: draft.media_type,
            schema: draft.schema,
            headers: draft.headers,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), draft.span_node, "actix_http_response"),
            extraction_reason: "actix_http_response".to_string(),
        }));
    }

    match return_kind(handler_node.child_by_field_name("return_type"), source) {
        ReturnKind::Json(inner) => {
            facts.push(ExtractionFact::Response(ResponseFact {
                schema_version: 1,
                id: allocator.next_id("response"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.to_string(),
                handler: handler.to_string(),
                status: "200".to_string(),
                description: String::new(),
                media_type: Some("application/json".to_string()),
                schema: extractor_type_schema(extractor, inner, source),
                headers: Vec::new(),
                confidence: Confidence::Exact,
                source_span: SourceSpan::from_node(rel.clone(), handler_node, "actix_return_type"),
                extraction_reason: "actix_return_type_json".to_string(),
            }));
        }
        ReturnKind::Responder | ReturnKind::HttpResponse => {
            if !responded {
                facts.push(ExtractionFact::Response(ResponseFact {
                    schema_version: 1,
                    id: allocator.next_id("response"),
                    adapter_id: ADAPTER_ID.to_string(),
                    route_id: route_id.to_string(),
                    handler: handler.to_string(),
                    status: "200".to_string(),
                    description: String::new(),
                    media_type: None,
                    schema: SchemaRefFact::Unknown,
                    headers: Vec::new(),
                    confidence: Confidence::Inferred,
                    source_span: SourceSpan::from_node(rel, handler_node, "actix_return_type"),
                    extraction_reason: "actix_return_type_responder".to_string(),
                }));
            }
        }
        ReturnKind::Other => {}
    }
}

/// Lifts the Rust doc comment attached to a handler function into
/// operation-description text. Walks the items directly above the function,
/// skipping attributes, and collects consecutive `///` lines (or a single
/// `/** ... */` block). Comment markers are stripped, each line trimmed, and
/// non-empty lines joined with a single space. Returns `None` when no doc
/// comment is present or nothing remains after stripping.
fn handler_doc_text<'a>(handler_node: Node<'a>, source: &'a str) -> Option<(String, Node<'a>)> {
    let text_at = |node: Node<'_>| node.utf8_text(source.as_bytes()).ok();
    let mut lines: Vec<&str> = Vec::new();
    let mut doc_node: Option<Node<'a>> = None;
    let mut sibling = handler_node.prev_sibling();
    while let Some(node) = sibling {
        match node.kind() {
            // Attributes sit between the function and its docs; walk through.
            "attribute_item" => sibling = node.prev_sibling(),
            "line_comment" => {
                if let Some(doc) = text_at(node)?.strip_prefix("///") {
                    let line = doc.trim();
                    if !line.is_empty() {
                        lines.push(line);
                    }
                    doc_node = Some(node);
                    sibling = node.prev_sibling();
                } else {
                    break;
                }
            }
            "block_comment" => {
                let raw = text_at(node)?;
                if let Some(block) = raw.strip_prefix("/**") {
                    let inner = block.strip_suffix("*/").unwrap_or(block);
                    for line in inner.lines() {
                        let line = line.trim().trim_start_matches('*').trim();
                        if !line.is_empty() {
                            lines.push(line);
                        }
                    }
                    doc_node = Some(node);
                }
                break;
            }
            _ => break,
        }
    }

    let text = lines.iter().rev().copied().collect::<Vec<_>>().join(" ");
    let doc_node = doc_node?;
    (!text.is_empty()).then_some((text, doc_node))
}

struct SignatureParam<'a> {
    node: Node<'a>,
    name: String,
    type_node: Node<'a>,
}

fn signature_params<'a>(parameters: Node<'a>, source: &str) -> Vec<SignatureParam<'a>> {
    let mut out = Vec::new();
    let mut cursor = parameters.walk();
    for child in parameters.children(&mut cursor) {
        if child.kind() != "parameter" {
            continue;
        }
        let (Some(pattern), Some(type_node)) = (
            child.child_by_field_name("pattern"),
            child.child_by_field_name("type"),
        ) else {
            continue;
        };
        if pattern.kind() != "identifier" {
            continue;
        }
        out.push(SignatureParam {
            node: child,
            name: node_text(source, pattern).to_string(),
            type_node,
        });
    }
    out
}

enum ExtractorKind<'a> {
    Path(Node<'a>),
    Query(Node<'a>),
    Json(Node<'a>),
    Form(Node<'a>),
    HttpRequest,
    Other,
}

fn extractor_kind<'a>(type_node: Node<'a>, source: &str) -> ExtractorKind<'a> {
    if type_node.kind() == "generic_type"
        && let Some(base) = generic_base_name(type_node, source)
    {
        let inner = type_argument_nodes(type_node)
            .into_iter()
            .next()
            .unwrap_or(type_node);
        return match base.as_str() {
            "Path" => ExtractorKind::Path(inner),
            "Query" => ExtractorKind::Query(inner),
            "Json" => ExtractorKind::Json(inner),
            "Form" => ExtractorKind::Form(inner),
            _ => ExtractorKind::Other,
        };
    }
    if type_node.kind() == "type_identifier" && node_text(source, type_node) == "HttpRequest" {
        return ExtractorKind::HttpRequest;
    }
    ExtractorKind::Other
}

/// Extractor types that never carry custom authorization semantics; handler
/// parameters typed with anything else surface as `actix_guard:<Type>` route
/// constraints. Anything under the `web::` namespace is treated as standard.
const KNOWN_EXTRACTORS: &[&str] = &[
    "Path",
    "Query",
    "Json",
    "Form",
    "State",
    "HeaderMap",
    "HttpRequest",
];

/// Type name for a handler parameter acting as a custom (guard-style)
/// extractor, or `None` for the standard extractors whose semantics are
/// extracted directly.
fn guard_extractor_name(type_node: Node<'_>, source: &str) -> Option<String> {
    let text = node_text(source, type_node);
    if text.starts_with("web::") {
        return None;
    }
    let base = match type_node.kind() {
        "generic_type" => generic_base_name(type_node, source)?,
        "type_identifier" | "scoped_type_identifier" => last_path_segment(text),
        _ => return None,
    };
    if KNOWN_EXTRACTORS.contains(&base.as_str()) {
        return None;
    }
    Some(base)
}

/// Case-insensitive name heuristic for `.wrap(...)` middleware: names
/// containing an auth/authorization hint promote their routes to bearer
/// security facts. This is deliberately shallow — see the fixture README.
fn wrap_name_has_auth_hint(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "auth", "jwt", "bearer", "apikey", "api-key", "token", "passport", "admin",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

#[allow(clippy::too_many_arguments)]
fn emit_path_params(
    extractor: &ActixExtractor<'_>,
    source: &str,
    rel: &str,
    route_id: &str,
    handler: &str,
    param_node: Node<'_>,
    inner: Node<'_>,
    full_path: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let tokens = path_tokens(full_path);
    if tokens.is_empty() {
        return;
    }
    // Pair each `{token}` with a schema: struct refs per token, tuple
    // elements zipped in order, or the single scalar type.
    let schemas: Vec<SchemaRefFact> = if inner.kind() == "tuple_type" {
        named_children(inner)
            .into_iter()
            .map(|element| rust_type_schema(element, source))
            .collect()
    } else {
        let schema = rust_type_schema(inner, source);
        match &schema {
            SchemaRefFact::Ref { name } if extractor.structs.contains_key(name) => {
                vec![schema; tokens.len()]
            }
            _ => vec![schema],
        }
    };

    for (index, token) in tokens.iter().enumerate() {
        let Some(schema) = schemas.get(index) else {
            continue;
        };
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            name: token.clone(),
            location: ParameterLocation::Path,
            required: true,
            schema: schema.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(rel.to_string(), param_node, "actix_path_extractor"),
            extraction_reason: "actix_path_extractor".to_string(),
        }));
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_query_params(
    extractor: &ActixExtractor<'_>,
    source: &str,
    rel: &str,
    route_id: &str,
    handler: &str,
    param_node: Node<'_>,
    inner: Node<'_>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let SchemaRefFact::Ref { name } = rust_type_schema(inner, source) else {
        return;
    };
    let Some(struct_def) = extractor.structs.get(&name) else {
        return;
    };
    for (field_name, field_type) in &struct_def.fields {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.to_string(),
            name: field_name.clone(),
            location: ParameterLocation::Query,
            required: !is_option_type_named(*field_type, source),
            schema: rust_type_schema(*field_type, source),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel.to_string(),
                param_node,
                "actix_query_extractor",
            ),
            extraction_reason: "actix_query_struct".to_string(),
        }));
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_body_fact(
    extractor: &ActixExtractor<'_>,
    source: &str,
    rel: &str,
    route_id: &str,
    handler: &str,
    param_node: Node<'_>,
    inner: Node<'_>,
    media_type: &str,
    reason: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    facts.push(ExtractionFact::RequestBody(RequestBodyFact {
        schema_version: 1,
        id: allocator.next_id("request-body"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        handler: handler.to_string(),
        media_type: media_type.to_string(),
        schema: extractor_type_schema(extractor, inner, source),
        required: true,
        confidence: Confidence::Exact,
        source_span: SourceSpan::from_node(rel.to_string(), param_node, reason),
        extraction_reason: reason.to_string(),
    }));
}

fn extractor_type_schema(
    extractor: &ActixExtractor<'_>,
    type_node: Node<'_>,
    source: &str,
) -> SchemaRefFact {
    let schema = rust_type_schema(type_node, source);
    match schema {
        SchemaRefFact::Ref { name } if extractor.structs.contains_key(&name) => {
            SchemaRefFact::Ref { name }
        }
        SchemaRefFact::Ref { .. } => SchemaRefFact::Unknown,
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Handler body analysis
// ---------------------------------------------------------------------------

enum ReturnKind<'a> {
    Responder,
    Json(Node<'a>),
    HttpResponse,
    Other,
}

fn return_kind<'a>(return_type: Option<Node<'a>>, source: &str) -> ReturnKind<'a> {
    let Some(return_type) = return_type else {
        return ReturnKind::Other;
    };
    match return_type.kind() {
        "abstract_type" => {
            if let Some(trait_node) = return_type.child_by_field_name("trait")
                && last_path_segment(node_text(source, trait_node)) == "Responder"
            {
                return ReturnKind::Responder;
            }
            ReturnKind::Other
        }
        "generic_type" => {
            let Some(base) = generic_base_name(return_type, source) else {
                return ReturnKind::Other;
            };
            let args = type_argument_nodes(return_type);
            match base.as_str() {
                "Json" => ReturnKind::Json(args.first().copied().unwrap_or(return_type)),
                "Result" => match args.first().copied() {
                    Some(first) => return_kind(Some(first), source),
                    None => ReturnKind::Other,
                },
                _ => ReturnKind::Other,
            }
        }
        "scoped_type_identifier" => {
            if last_path_segment(node_text(source, return_type)) == "Json" {
                ReturnKind::Json(return_type)
            } else {
                ReturnKind::Other
            }
        }
        "type_identifier" => {
            if node_text(source, return_type) == "HttpResponse" {
                ReturnKind::HttpResponse
            } else {
                ReturnKind::Other
            }
        }
        _ => ReturnKind::Other,
    }
}

struct ResponseDraft<'a> {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    headers: Vec<ResponseHeaderFact>,
    span_node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    header_params: Vec<(String, Node<'a>)>,
    responses: Vec<ResponseDraft<'a>>,
}

fn analyze_handler_body<'a>(
    extractor: &ActixExtractor<'a>,
    handler_file: &'a ParsedFile,
    handler_node: Node<'a>,
    signature: &[SignatureParam<'a>],
) -> HandlerAnalysis<'a> {
    let source = handler_file.source.as_str();
    let rel = handler_file.source_file.relative_path.clone();

    let request_vars: BTreeSet<String> = signature
        .iter()
        .filter(|param| {
            matches!(
                extractor_kind(param.type_node, source),
                ExtractorKind::HttpRequest
            )
        })
        .map(|param| param.name.clone())
        .collect();

    let mut header_params: Vec<(String, Node<'a>)> = Vec::new();
    let mut responses: Vec<ResponseDraft<'a>> = Vec::new();

    let mut stack: Vec<Node<'a>> = handler_node
        .child_by_field_name("body")
        .into_iter()
        .collect();
    while let Some(node) = stack.pop() {
        if node.kind() == "call_expression"
            && let Some(chain) = call_chain_info(node, source)
        {
            if chain.methods.len() >= 2
                && chain.methods[0].0 == "get"
                && chain.methods[1].0 == "headers"
                && request_vars.contains(&chain.terminal)
                && let Some(name) = chain.methods.first().and_then(|(_, call)| {
                    call.child_by_field_name("arguments")
                        .and_then(|args| first_argument(args))
                        .and_then(|arg| string_literal_text(arg, source))
                })
                && !header_params.iter().any(|(existing, _)| existing == &name)
            {
                header_params.push((name, node));
            }
            if let Some(constant) = chain.terminal.strip_prefix("HttpResponse::")
                && is_chain_top(node)
                && let Some(draft) =
                    build_response_draft(extractor, source, &rel, &chain, node, constant)
            {
                responses.push(draft);
            }
        }
        let count = node.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }

    HandlerAnalysis {
        header_params,
        responses,
    }
}

struct ChainInfo<'a> {
    /// Text of the chain's base identifier or scoped path.
    terminal: String,
    /// `(method, call node)` pairs from the outermost call inward.
    methods: Vec<(String, Node<'a>)>,
    /// The innermost call whose function is the chain's terminal path.
    innermost_call: Option<Node<'a>>,
}

fn call_chain_info<'a>(call: Node<'a>, source: &str) -> Option<ChainInfo<'a>> {
    let mut methods = Vec::new();
    let mut cur = call;
    loop {
        let func = cur.child_by_field_name("function")?;
        match func.kind() {
            "field_expression" => {
                let field = func.child_by_field_name("field")?;
                methods.push((node_text(source, field).to_string(), cur));
                let value = func.child_by_field_name("value")?;
                match value.kind() {
                    "call_expression" => cur = value,
                    "identifier" | "scoped_identifier" => {
                        return Some(ChainInfo {
                            terminal: node_text(source, value).to_string(),
                            methods,
                            innermost_call: None,
                        });
                    }
                    _ => return None,
                }
            }
            "identifier" | "scoped_identifier" => {
                return Some(ChainInfo {
                    terminal: node_text(source, func).to_string(),
                    methods,
                    innermost_call: Some(cur),
                });
            }
            _ => return None,
        }
    }
}

/// True when `call` is not the base of a longer method chain.
fn is_chain_top(call: Node<'_>) -> bool {
    match call.parent() {
        Some(parent) if parent.kind() == "field_expression" => {
            parent.child_by_field_name("value") != Some(call)
        }
        _ => true,
    }
}

fn build_response_draft<'a>(
    extractor: &ActixExtractor<'a>,
    source: &str,
    rel: &str,
    chain: &ChainInfo<'a>,
    top: Node<'a>,
    constant: &str,
) -> Option<ResponseDraft<'a>> {
    let status = if constant == "build" {
        chain
            .innermost_call
            .as_ref()
            .and_then(|call| call.child_by_field_name("arguments"))
            .and_then(|args| first_argument(args))
            .map(|arg| last_path_segment(node_text(source, arg)))
            .and_then(|name| status_for_constant(&name).map(str::to_string))
            .unwrap_or_else(|| "default".to_string())
    } else {
        status_for_constant(constant)
            .map(str::to_string)
            .unwrap_or_else(|| "default".to_string())
    };

    let mut media_type: Option<String> = None;
    let mut schema = SchemaRefFact::Unknown;
    let mut has_body = false;
    let mut headers: Vec<ResponseHeaderFact> = Vec::new();

    for (method, call) in &chain.methods {
        let first_arg = call
            .child_by_field_name("arguments")
            .and_then(|args| first_argument(args));
        match method.as_str() {
            "json" => {
                has_body = true;
                media_type = Some("application/json".to_string());
                if let Some(value) = first_arg {
                    schema = schema_from_expr(extractor, value, source);
                }
            }
            "content_type" => {
                if let Some(value) = first_arg.and_then(|arg| string_literal_text(arg, source)) {
                    media_type = Some(value);
                }
            }
            "append_header" | "insert_header" => {
                if let Some(head) = first_arg
                    .filter(|arg| arg.kind() == "tuple_expression")
                    .and_then(|tuple| named_children(tuple).into_iter().next())
                {
                    // Header names are string literals or SCREAMING_SNAKE
                    // constants such as `header::LOCATION`.
                    let name = match head.kind() {
                        "string_literal" => string_literal_text(head, source),
                        "identifier" | "scoped_identifier" => {
                            header_constant_name(&last_path_segment(node_text(source, head)))
                        }
                        _ => None,
                    };
                    if let Some(name) = name {
                        headers.push(ResponseHeaderFact {
                            name,
                            value: None,
                            source_span: SourceSpan::from_node(
                                rel.to_string(),
                                *call,
                                "actix_response_header",
                            ),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    Some(ResponseDraft {
        status,
        media_type: if has_body { media_type } else { None },
        schema: if has_body {
            schema
        } else {
            SchemaRefFact::Unknown
        },
        headers,
        span_node: top,
    })
}

/// Infers a schema reference from a response value expression.
fn schema_from_expr(extractor: &ActixExtractor<'_>, node: Node<'_>, source: &str) -> SchemaRefFact {
    match node.kind() {
        "string_literal" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
        },
        "integer_literal" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "integer".to_string(),
                format: None,
            },
        },
        "float_literal" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "number".to_string(),
                format: Some("double".to_string()),
            },
        },
        "true" | "false" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "boolean".to_string(),
                format: None,
            },
        },
        "identifier" => {
            let name = node_text(source, node).to_string();
            if extractor.structs.contains_key(&name) {
                SchemaRefFact::Ref { name }
            } else {
                SchemaRefFact::Unknown
            }
        }
        "struct_expression" => match node.child_by_field_name("name") {
            Some(name) => SchemaRefFact::Ref {
                name: node_text(source, name).to_string(),
            },
            None => SchemaRefFact::Unknown,
        },
        "reference_expression" => named_children(node)
            .into_iter()
            .next()
            .map(|inner| schema_from_expr(extractor, inner, source))
            .unwrap_or(SchemaRefFact::Unknown),
        "array_expression" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Array {
                items: Box::new(
                    named_children(node)
                        .into_iter()
                        .next()
                        .map(|inner| schema_from_expr(extractor, inner, source))
                        .unwrap_or(SchemaRefFact::Unknown),
                ),
            },
        },
        "macro_expression" => {
            let macro_name = node
                .child_by_field_name("macro")
                .map(|macro_node| last_path_segment(node_text(source, macro_node)))
                .unwrap_or_default();
            match macro_name.as_str() {
                "vec" => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Array {
                        items: Box::new(SchemaRefFact::Unknown),
                    },
                },
                "format" | "concat" => SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                },
                _ => SchemaRefFact::Unknown,
            }
        }
        "call_expression" => {
            if let Some(chain) = call_chain_info(node, source) {
                if chain
                    .methods
                    .iter()
                    .any(|(method, _)| method == "to_string" || method == "as_str")
                {
                    return SchemaRefFact::Inline {
                        schema: SchemaFactShape::Primitive {
                            name: "string".to_string(),
                            format: None,
                        },
                    };
                }
                if extractor.structs.contains_key(&chain.terminal) {
                    return SchemaRefFact::Ref {
                        name: chain.terminal,
                    };
                }
            }
            SchemaRefFact::Unknown
        }
        _ => SchemaRefFact::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------

fn string_literal_text(node: Node<'_>, source: &str) -> Option<String> {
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

fn real_arguments(args: Node<'_>) -> Vec<Node<'_>> {
    named_children(args)
}

fn first_argument(args: Node<'_>) -> Option<Node<'_>> {
    real_arguments(args).into_iter().next()
}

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

fn path_tokens(path: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('}') else {
            break;
        };
        let raw = &after_start[..end];
        let name = raw.split(':').next().unwrap_or(raw).to_string();
        if !name.is_empty() && !tokens.contains(&name) {
            tokens.push(name);
        }
        rest = &after_start[end + 1..];
    }
    tokens
}
