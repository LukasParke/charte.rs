use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, ExtractionFact, ParameterFact, ParameterLocation, RequestBodyFact,
        ResponseFact, ResponseHeaderFact, RouteFact, SchemaFactShape, SchemaPropertyFact,
        SchemaRefFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "typescript/sveltekit";
const HTTP_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];
const ROUTES_MARKER: &str = "src/routes/";

pub struct SveltekitAdapter;

impl FrameworkAdapter for SveltekitAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::TypeScript
    }
    fn framework(&self) -> &'static str {
        "sveltekit"
    }

    /// SvelteKit endpoints are detected purely from the filesystem layout: any
    /// parsed TypeScript file below a `src/routes/` directory. No framework
    /// import is required.
    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context.parsed_files.iter().any(|f| {
            f.source_file.language == Language::TypeScript
                && routes_suffix(&f.source_file.relative_path).is_some()
        })
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut server_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|f| f.source_file.language == Language::TypeScript)
            .filter(|f| routes_suffix(&f.source_file.relative_path).is_some_and(is_server_module))
            .collect();
        server_files.sort_by(|a, b| {
            a.source_file
                .relative_path
                .cmp(&b.source_file.relative_path)
        });

        let mut allocator = FactIdAllocator::new(facts.len());
        for file in server_files {
            extract_file(file, &mut allocator, facts, diagnostics);
        }
    }
}

/// Portion of the workspace-relative path after the `src/routes/` marker.
fn routes_suffix(relative_path: &str) -> Option<&str> {
    let index = relative_path.find(ROUTES_MARKER)?;
    Some(&relative_path[index + ROUTES_MARKER.len()..])
}

fn is_server_module(suffix: &str) -> bool {
    suffix == "+server.ts" || suffix.ends_with("/+server.ts")
}

// ---------------------------------------------------------------------------
// Filesystem route derivation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SegmentKind {
    Required,
    Optional,
    Rest,
}

struct PathSegmentParam {
    name: String,
    kind: SegmentKind,
}

/// Derives the OpenAPI path and its parameters from the directory segments of
/// a `+server.ts` file relative to `src/routes/`.
///
/// - static segments stay literal
/// - `[id]` becomes `{id}` (required)
/// - `[[id]]` becomes `{id}` (optional)
/// - `[...path]` becomes `{path}` (rest; caller emits a diagnostic)
/// - `[id=integer]` matcher suffixes are stripped (`{id}`)
/// - `(group)` segments never appear in the URL and are dropped
fn openapi_path(suffix: &str) -> Option<(String, Vec<PathSegmentParam>)> {
    let dir = suffix.strip_suffix("+server.ts")?;
    let mut path = String::new();
    let mut params = Vec::new();

    for segment in dir.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment.starts_with('(') && segment.ends_with(')') {
            continue;
        }
        if segment.starts_with("[[") && segment.ends_with("]]") {
            let name = &segment[2..segment.len() - 2];
            params.push(PathSegmentParam {
                name: name.to_string(),
                kind: SegmentKind::Optional,
            });
            push_param(&mut path, name);
        } else if segment.starts_with('[') && segment.ends_with(']') {
            let inner = &segment[1..segment.len() - 1];
            if let Some(rest) = inner.strip_prefix("...") {
                params.push(PathSegmentParam {
                    name: rest.to_string(),
                    kind: SegmentKind::Rest,
                });
                push_param(&mut path, rest);
            } else {
                let name = inner.split('=').next().unwrap_or(inner);
                params.push(PathSegmentParam {
                    name: name.to_string(),
                    kind: SegmentKind::Required,
                });
                push_param(&mut path, name);
            }
        } else {
            path.push('/');
            path.push_str(segment);
        }
    }

    if path.is_empty() {
        path.push('/');
    }
    Some((path, params))
}

fn push_param(path: &mut String, name: &str) {
    path.push('/');
    path.push('{');
    path.push_str(name);
    path.push('}');
}

/// The raw SvelteKit filesystem path (e.g. `/api/users/[id]`) used in handler
/// display names.
fn raw_fs_path(suffix: &str) -> String {
    match suffix.strip_suffix("+server.ts") {
        Some(dir) => {
            let trimmed = dir.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                format!("/{trimmed}")
            }
        }
        None => "/".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Exported HTTP method handlers
// ---------------------------------------------------------------------------

struct ExportedHandler<'a> {
    method: String,
    display_name: String,
    handler_node: Node<'a>,
    decl_node: Node<'a>,
}

/// Collects exported `GET`/`POST`/... handlers from a `+server.ts` module:
/// either `export function GET(...)` or `export const GET ... = <function>`
/// (with or without a `RequestHandler` type annotation).
fn exported_handlers<'a>(file: &'a ParsedFile, fs_path: &str) -> Vec<ExportedHandler<'a>> {
    let source = &file.source;
    let mut out: Vec<ExportedHandler> = Vec::new();
    let root = file.tree.root_node();
    let mut cursor = root.walk();
    for statement in root.children(&mut cursor) {
        if statement.kind() != "export_statement" {
            continue;
        }
        let mut inner = statement.walk();
        for declaration in statement.children(&mut inner) {
            match declaration.kind() {
                "function_declaration" | "generator_function_declaration" => {
                    let Some(name_node) = declaration.child_by_field_name("name") else {
                        continue;
                    };
                    let name = node_text(source, name_node);
                    if !is_http_method(name) {
                        continue;
                    }
                    out.push(ExportedHandler {
                        method: name.to_ascii_lowercase(),
                        display_name: format!("{} {}", name.to_ascii_uppercase(), fs_path),
                        handler_node: declaration,
                        decl_node: declaration,
                    });
                }
                "lexical_declaration" => {
                    let mut declarators = declaration.walk();
                    for declarator in declaration.children(&mut declarators) {
                        if declarator.kind() != "variable_declarator" {
                            continue;
                        }
                        let Some(name_node) = declarator.child_by_field_name("name") else {
                            continue;
                        };
                        let name = node_text(source, name_node);
                        if !is_http_method(name) {
                            continue;
                        }
                        if let Some(value) = declarator.child_by_field_name("value") {
                            out.push(ExportedHandler {
                                method: name.to_ascii_lowercase(),
                                display_name: format!("{} {}", name.to_ascii_uppercase(), fs_path),
                                handler_node: value,
                                decl_node: declaration,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out.sort_by_key(|handler| handler.decl_node.start_byte());
    out
}

fn is_http_method(name: &str) -> bool {
    HTTP_METHODS.contains(&name.to_ascii_lowercase().as_str())
}

// ---------------------------------------------------------------------------
// Per-file extraction
// ---------------------------------------------------------------------------

fn extract_file(
    file: &ParsedFile,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let rel = file.source_file.relative_path.clone();
    let Some(suffix) = routes_suffix(&rel) else {
        return;
    };
    let Some((path, segment_params)) = openapi_path(suffix) else {
        return;
    };
    let fs_path = raw_fs_path(suffix);

    // Rest segments cannot map cleanly onto an OpenAPI path parameter: they
    // match any depth while `{name}` matches exactly one segment.
    for param in &segment_params {
        if param.kind == SegmentKind::Rest {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_SVELTEKIT_REST_SEGMENT",
                format!(
                    "SvelteKit rest segment `[...{}]` matches any number of trailing segments \
                     but is rendered as the single-segment path parameter `{{{}}}`.",
                    param.name, param.name
                ),
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(
                    rel.clone(),
                    file.tree.root_node(),
                    "sveltekit_rest_segment",
                )),
            ));
        }
    }

    for handler in exported_handlers(file, &fs_path) {
        let route_id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: route_id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: handler.method.clone(),
            path: path.clone(),
            handler: handler.display_name.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel.clone(),
                handler.decl_node,
                "sveltekit_server_route",
            ),
            extraction_reason: "sveltekit_fs_route".to_string(),
        }));
        emit_sub_facts(
            file,
            &handler,
            &segment_params,
            &route_id,
            allocator,
            facts,
            diagnostics,
        );
    }
}

// ---------------------------------------------------------------------------
// Event bindings
// ---------------------------------------------------------------------------

#[derive(Default)]
struct EventBindings {
    event: Option<String>,
    params: Option<String>,
    url: Option<String>,
    request: Option<String>,
    cookies: Option<String>,
    set_headers: Option<String>,
}

/// Resolves which local identifiers carry the request event signals, from
/// either `event`-prefixed accesses or destructured `{ params, url, ... }`.
fn event_bindings(handler_node: Node<'_>, source: &str) -> EventBindings {
    let mut bindings = EventBindings::default();
    let Some(parameters) = parameters_node(handler_node) else {
        return bindings;
    };

    let mut cursor = parameters.walk();
    let entries: Vec<Node> = if parameters.kind() == "object_pattern" {
        vec![parameters]
    } else {
        parameters.children(&mut cursor).collect()
    };

    for entry in entries {
        let pattern = match entry.kind() {
            "identifier" => Some(entry),
            "required_parameter" | "optional_parameter" => entry.child_by_field_name("pattern"),
            "object_pattern" => Some(entry),
            _ => None,
        };
        let Some(pattern) = pattern else {
            continue;
        };
        if pattern.kind() == "identifier" {
            bindings.event = Some(node_text(source, pattern).to_string());
            continue;
        }
        let mut elements = pattern.walk();
        for element in pattern.children(&mut elements) {
            match element.kind() {
                "shorthand_property_identifier_pattern" => {
                    let name = node_text(source, element).to_string();
                    bind_destructured(&mut bindings, &name, &name);
                }
                "pair_pattern" => {
                    let key = element.child_by_field_name("key");
                    let value = element.child_by_field_name("value");
                    if let (Some(key), Some(value)) = (key, value) {
                        if key.kind() == "property_identifier" && value.kind() == "identifier" {
                            let name = node_text(source, key).to_string();
                            let local = node_text(source, value).to_string();
                            bind_destructured(&mut bindings, &name, &local);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    bindings
}

fn bind_destructured(bindings: &mut EventBindings, key: &str, local: &str) {
    match key {
        "params" => bindings.params = Some(local.to_string()),
        "url" => bindings.url = Some(local.to_string()),
        "request" => bindings.request = Some(local.to_string()),
        "cookies" => bindings.cookies = Some(local.to_string()),
        "setHeaders" => bindings.set_headers = Some(local.to_string()),
        _ => {}
    }
}

fn parameters_node(handler_node: Node<'_>) -> Option<Node<'_>> {
    if let Some(parameters) = handler_node.child_by_field_name("parameters") {
        return Some(parameters);
    }
    let mut cursor = handler_node.walk();
    handler_node.children(&mut cursor).find(|child| {
        matches!(
            child.kind(),
            "formal_parameters" | "object_pattern" | "identifier"
        )
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Target {
    Params,
    Url,
    Request,
    Cookies,
}

/// Resolves the leading segments of an access chain to an event target plus
/// the number of consumed segments (e.g. `event.request.headers` resolves to
/// `(Request, 2)` leaving `["headers"]`).
/// True when the access-chain tail equals `expected` segment names.
fn segs_are(tail: &[String], expected: &[&str]) -> bool {
    tail.len() == expected.len() && tail.iter().zip(expected).all(|(a, b)| a == b)
}

fn resolve_target(segments: &[String], bindings: &EventBindings) -> Option<(Target, usize)> {
    let head = segments.first()?;
    if bindings.event.as_deref() == Some(head.as_str()) {
        if segments.len() < 2 {
            return None;
        }
        return match segments[1].as_str() {
            "params" => Some((Target::Params, 2)),
            "url" => Some((Target::Url, 2)),
            "request" => Some((Target::Request, 2)),
            "cookies" => Some((Target::Cookies, 2)),
            _ => None,
        };
    }
    let consumed = 1;
    if bindings.params.as_deref() == Some(head.as_str()) {
        Some((Target::Params, consumed))
    } else if bindings.url.as_deref() == Some(head.as_str()) {
        Some((Target::Url, consumed))
    } else if bindings.request.as_deref() == Some(head.as_str()) {
        Some((Target::Request, consumed))
    } else if bindings.cookies.as_deref() == Some(head.as_str()) {
        Some((Target::Cookies, consumed))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Handler body analysis
// ---------------------------------------------------------------------------

struct ResponsePlan<'a> {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    headers: Vec<ResponseHeaderFact>,
    description: String,
    node: Node<'a>,
}

struct HandlerAnalysis<'a> {
    path_accesses: BTreeMap<String, Node<'a>>,
    query_params: BTreeMap<String, Node<'a>>,
    header_params: BTreeMap<String, Node<'a>>,
    cookie_params: BTreeMap<String, Node<'a>>,
    form_fields: BTreeSet<String>,
    json_body: Option<Node<'a>>,
    form_body: Option<Node<'a>>,
    text_body: Option<Node<'a>>,
    set_headers: Vec<(String, Option<String>, Node<'a>)>,
    responses: Vec<ResponsePlan<'a>>,
    /// A response construction the adapter recognized but could not fully
    /// infer: diagnostic detail plus the offending span.
    dynamic_responses: Vec<(String, SourceSpan)>,
}

impl<'a> HandlerAnalysis<'a> {
    fn dynamic_response_diagnostic(&mut self, node: Node<'a>, detail: &str) {
        self.dynamic_responses.push((
            detail.to_string(),
            SourceSpan::from_node(String::new(), node, "sveltekit_dynamic_response"),
        ));
    }

    /// Request bodies in fixed priority order (json, form data, plain text).
    fn request_bodies(&self) -> Vec<(&'static str, Node<'a>, &'static str, SchemaRefFact)> {
        let mut bodies = Vec::new();
        if let Some(node) = self.json_body {
            bodies.push((
                "application/json",
                node,
                "sveltekit_request_json",
                SchemaRefFact::Unknown,
            ));
        }
        if let Some(node) = self.form_body {
            let schema = if self.form_fields.is_empty() {
                SchemaRefFact::Unknown
            } else {
                let mut properties = BTreeMap::new();
                let mut required = Vec::new();
                for field in &self.form_fields {
                    properties.insert(
                        field.clone(),
                        SchemaPropertyFact {
                            schema: SchemaRefFact::Unknown,
                            required: true,
                            source_span: SourceSpan::from_node(
                                String::new(),
                                node,
                                "sveltekit_form_field",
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
            bodies.push((
                "multipart/form-data",
                node,
                "sveltekit_request_form_data",
                schema,
            ));
        }
        if let Some(node) = self.text_body {
            bodies.push((
                "text/plain",
                node,
                "sveltekit_request_text",
                SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                },
            ));
        }
        bodies
    }
}

fn analyze_handler<'a>(
    handler_node: Node<'a>,
    source: &str,
    bindings: &EventBindings,
) -> HandlerAnalysis<'a> {
    let mut analysis = HandlerAnalysis {
        path_accesses: BTreeMap::new(),
        query_params: BTreeMap::new(),
        header_params: BTreeMap::new(),
        cookie_params: BTreeMap::new(),
        form_fields: BTreeSet::new(),
        json_body: None,
        form_body: None,
        text_body: None,
        set_headers: Vec::new(),
        responses: Vec::new(),
        dynamic_responses: Vec::new(),
    };
    // Locals assigned from `await request.formData()` whose `.get(...)` calls
    // reveal form fields.
    let mut form_locals: BTreeSet<String> = BTreeSet::new();

    for_each_node_from(handler_node, |node| {
        if node.kind() == "variable_declarator" {
            if let Some(form_local) = form_data_local(node, source, bindings) {
                form_locals.insert(form_local);
            }
            return;
        }

        if node.kind() == "member_expression" || node.kind() == "subscript_expression" {
            if is_maximal_access(node) {
                if let Some(segments) = access_segments(node, source) {
                    if let Some((Target::Params, consumed)) = resolve_target(&segments, bindings) {
                        if let Some(name) = segments.get(consumed) {
                            analysis.path_accesses.entry(name.clone()).or_insert(node);
                        }
                    }
                }
            }
            return;
        }

        if node.kind() == "call_expression" {
            analyze_call(node, source, bindings, &form_locals, &mut analysis);
            return;
        }

        if node.kind() == "new_expression" {
            analyze_new_response(node, source, &mut analysis);
        }
    });

    analysis
}

/// Detects `const name = await request.formData()` and returns the local name.
fn form_data_local(declarator: Node<'_>, source: &str, bindings: &EventBindings) -> Option<String> {
    let name_node = declarator.child_by_field_name("name")?;
    if name_node.kind() != "identifier" {
        return None;
    }
    let value = declarator.child_by_field_name("value")?;
    let call = match value.kind() {
        "await_expression" => value
            .children(&mut value.walk())
            .find(|child| child.kind() == "call_expression")?,
        "call_expression" => value,
        _ => return None,
    };
    if call_property(call, source).as_deref() != Some("formData") {
        return None;
    }
    let function = call.child_by_field_name("function")?;
    let object = function.child_by_field_name("object")?;
    let segments = access_segments(object, source)?;
    match resolve_target(&segments, bindings)? {
        (Target::Request, consumed) if consumed >= segments.len() => {
            Some(node_text(source, name_node).to_string())
        }
        _ => None,
    }
}

/// True when `node` is not merely the object of a longer member chain.
fn is_maximal_access(node: Node<'_>) -> bool {
    match node.parent() {
        Some(parent)
            if parent.kind() == "member_expression" || parent.kind() == "subscript_expression" =>
        {
            parent.child_by_field_name("object") != Some(node)
        }
        _ => true,
    }
}

fn analyze_call<'a>(
    call: Node<'a>,
    source: &str,
    bindings: &EventBindings,
    form_locals: &BTreeSet<String>,
    analysis: &mut HandlerAnalysis<'a>,
) {
    let function = call.child_by_field_name("function");
    let property = call_property(call, source);
    let arguments = call.child_by_field_name("arguments");

    if let (Some(function), Some(property)) = (function, property.as_deref()) {
        // `setHeaders({...})` / `event.setHeaders({...})`.
        if property == "setHeaders" {
            let base = call_base(call, source);
            let applies = base
                .as_deref()
                .map(|base| bindings.event.as_deref() == Some(base))
                .unwrap_or(true);
            if applies {
                if let Some(args) = arguments {
                    collect_set_headers(args, source, analysis);
                }
            }
            return;
        }
        // `setHeaders` destructured into a local: `setHeaders({...})`.
        if function.kind() == "identifier"
            && bindings.set_headers.as_deref() == Some(node_text(source, function))
        {
            if let Some(args) = arguments {
                collect_set_headers(args, source, analysis);
            }
            return;
        }

        if function.kind() == "member_expression" {
            if let Some(object) = function.child_by_field_name("object") {
                // Accessor calls on event targets: `.get(...)`, `.json()`,
                // `.formData()`, `.text()`.
                if let Some(segments) = access_segments(object, source) {
                    if let Some((target, consumed)) = resolve_target(&segments, bindings) {
                        let tail = &segments[consumed..];
                        let matched = match (target, property) {
                            (Target::Url, "get") if segs_are(tail, &["searchParams"]) => {
                                if let Some(args) = arguments {
                                    if let Some(name) = first_string_arg(args, source) {
                                        analysis.query_params.entry(name).or_insert(call);
                                    }
                                }
                                true
                            }
                            (Target::Request, "get") if segs_are(tail, &["headers"]) => {
                                if let Some(args) = arguments {
                                    if let Some(name) = first_string_arg(args, source) {
                                        analysis.header_params.entry(name).or_insert(call);
                                    }
                                }
                                true
                            }
                            (Target::Cookies, "get") if tail.is_empty() => {
                                if let Some(args) = arguments {
                                    if let Some(name) = first_string_arg(args, source) {
                                        analysis.cookie_params.entry(name).or_insert(call);
                                    }
                                }
                                true
                            }
                            (Target::Request, "json") if tail.is_empty() => {
                                analysis.json_body.get_or_insert(call);
                                true
                            }
                            (Target::Request, "formData") if tail.is_empty() => {
                                analysis.form_body.get_or_insert(call);
                                true
                            }
                            (Target::Request, "text") if tail.is_empty() => {
                                analysis.text_body.get_or_insert(call);
                                true
                            }
                            _ => false,
                        };
                        if matched {
                            return;
                        }
                    }
                }
                // `<formLocal>.get('field')` reveals a multipart form field.
                if property == "get"
                    && object.kind() == "identifier"
                    && form_locals.contains(&node_text(source, object).to_string())
                {
                    if let Some(args) = arguments {
                        if let Some(name) = first_string_arg(args, source) {
                            analysis.form_fields.insert(name);
                        }
                    }
                }
            }
        }
    }

    // Framework response helpers called as bare identifiers.
    if let Some(function) = function {
        if function.kind() == "identifier" {
            match node_text(source, function) {
                "json" | "text" => {
                    if let Some(args) = arguments {
                        analyze_value_response(call, args, source, analysis);
                    }
                }
                "error" => {
                    if let Some(args) = arguments {
                        analyze_error_response(call, args, source, analysis);
                    }
                }
                "redirect" => {
                    if let Some(args) = arguments {
                        analyze_redirect(call, args, source, analysis);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Reads `status` and `headers` out of a helper options object literal.
/// Returns `(status, dynamic_status, headers)`.
fn parse_options_object(
    options: Node<'_>,
    source: &str,
) -> (Option<String>, bool, Vec<ResponseHeaderFact>) {
    let mut status = None;
    let mut dynamic_status = false;
    let mut headers = Vec::new();
    let mut cursor = options.walk();
    for child in options.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let name = match key.kind() {
            "property_identifier" => node_text(source, key).to_string(),
            "string" => string_content(key, source).unwrap_or_default(),
            _ => continue,
        };
        match name.as_str() {
            "status" => {
                let value = child.child_by_field_name("value");
                match value {
                    Some(v) if v.kind() == "number" => {
                        status = Some(node_text(source, v).to_string());
                    }
                    _ => dynamic_status = true,
                }
            }
            "headers" => {
                if let Some(value) = child.child_by_field_name("value") {
                    if value.kind() == "object" {
                        headers.extend(header_pairs(value, source));
                    }
                }
            }
            _ => {}
        }
    }
    (status, dynamic_status, headers)
}

fn header_pairs(object: Node<'_>, source: &str) -> Vec<ResponseHeaderFact> {
    let mut headers = Vec::new();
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
            "string" => string_content(key, source).unwrap_or_default(),
            _ => continue,
        };
        if name.is_empty() {
            continue;
        }
        let value = child
            .child_by_field_name("value")
            .and_then(|value| string_content(value, source));
        headers.push(ResponseHeaderFact {
            name,
            value,
            source_span: SourceSpan::from_node(String::new(), child, "sveltekit_header_pair"),
        });
    }
    headers
}

fn collect_set_headers<'a>(args: Node<'a>, source: &str, analysis: &mut HandlerAnalysis<'a>) {
    let Some(first) = first_argument(args) else {
        return;
    };
    if first.kind() != "object" {
        return;
    }
    let mut cursor = first.walk();
    for child in first.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let Some(key) = child.child_by_field_name("key") else {
            continue;
        };
        let name = match key.kind() {
            "property_identifier" => node_text(source, key).to_string(),
            "string" => string_content(key, source).unwrap_or_default(),
            _ => continue,
        };
        if name.is_empty() {
            continue;
        }
        let value = child
            .child_by_field_name("value")
            .and_then(|value| string_content(value, source));
        analysis.set_headers.push((name, value, child));
    }
}

fn analyze_value_response<'a>(
    call: Node<'a>,
    args: Node<'_>,
    source: &str,
    analysis: &mut HandlerAnalysis<'a>,
) {
    let is_json = call_property(call, source).as_deref() == Some("json");
    let arguments = real_arguments(args);
    let value_schema = arguments
        .first()
        .map(|value| schema_from_js_value(*value, source))
        .unwrap_or(SchemaRefFact::Unknown);

    let mut status = None;
    let mut dynamic_status = false;
    let mut headers = Vec::new();
    if let Some(options) = arguments.get(1) {
        if options.kind() == "object" {
            (status, dynamic_status, headers) = parse_options_object(*options, source);
        } else {
            dynamic_status = true;
        }
    }
    if dynamic_status {
        analysis.dynamic_response_diagnostic(
            call,
            "response status could not be resolved to a literal",
        );
        return;
    }
    analysis.responses.push(ResponsePlan {
        status: status.unwrap_or_else(|| "200".to_string()),
        media_type: Some(
            if is_json {
                "application/json"
            } else {
                "text/plain"
            }
            .to_string(),
        ),
        schema: value_schema,
        headers,
        description: String::new(),
        node: call,
    });
}

fn analyze_error_response<'a>(
    call: Node<'a>,
    args: Node<'_>,
    source: &str,
    analysis: &mut HandlerAnalysis<'a>,
) {
    let arguments = real_arguments(args);
    let status = arguments
        .first()
        .and_then(|node| (node.kind() == "number").then(|| node_text(source, *node).to_string()));
    let Some(status) = status else {
        analysis
            .dynamic_response_diagnostic(call, "error status could not be resolved to a literal");
        return;
    };
    let description = arguments
        .get(1)
        .and_then(|node| string_content(*node, source))
        .unwrap_or_default();
    analysis.responses.push(ResponsePlan {
        status,
        media_type: Some("application/json".to_string()),
        schema: SchemaRefFact::Unknown,
        headers: Vec::new(),
        description,
        node: call,
    });
}

fn analyze_redirect<'a>(
    call: Node<'a>,
    args: Node<'_>,
    source: &str,
    analysis: &mut HandlerAnalysis<'a>,
) {
    let arguments = real_arguments(args);
    let status = arguments
        .first()
        .and_then(|node| (node.kind() == "number").then(|| node_text(source, *node).to_string()));
    let location = arguments
        .get(1)
        .and_then(|node| string_content(*node, source));
    let (Some(status), Some(location)) = (status, location) else {
        analysis.dynamic_response_diagnostic(
            call,
            "redirect status or location could not be resolved to literals",
        );
        return;
    };
    analysis.responses.push(ResponsePlan {
        status,
        media_type: None,
        schema: SchemaRefFact::Unknown,
        headers: vec![ResponseHeaderFact {
            name: "Location".to_string(),
            value: Some(location),
            source_span: SourceSpan::from_node(String::new(), call, "sveltekit_redirect_location"),
        }],
        description: String::new(),
        node: call,
    });
}

fn analyze_new_response<'a>(
    expression: Node<'a>,
    source: &str,
    analysis: &mut HandlerAnalysis<'a>,
) {
    let Some(constructor) = expression.child_by_field_name("constructor") else {
        return;
    };
    if node_text(source, constructor) != "Response" {
        return;
    }
    let Some(arguments_node) = expression.child_by_field_name("arguments") else {
        return;
    };
    let arguments = real_arguments(arguments_node);

    let mut media_type: Option<String> = None;
    let mut schema = SchemaRefFact::Unknown;
    match arguments.first() {
        None => {}
        Some(&body) => match body.kind() {
            "null" | "undefined" => {}
            "call_expression" => {
                if call_property(body, source).as_deref() == Some("stringify")
                    && call_base(body, source).as_deref() == Some("JSON")
                {
                    let inner = body
                        .child_by_field_name("arguments")
                        .and_then(first_argument);
                    media_type = Some("application/json".to_string());
                    schema = inner
                        .map(|inner| schema_from_js_value(inner, source))
                        .unwrap_or(SchemaRefFact::Unknown);
                } else {
                    analysis.dynamic_response_diagnostic(
                        expression,
                        "response body construction is too dynamic to infer a shape",
                    );
                }
            }
            "string" => {
                media_type = Some("text/plain".to_string());
                schema = SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                };
            }
            "template_string" if !has_template_substitution(body) => {
                media_type = Some("text/plain".to_string());
                schema = SchemaRefFact::Inline {
                    schema: SchemaFactShape::Primitive {
                        name: "string".to_string(),
                        format: None,
                    },
                };
            }
            _ => {
                analysis.dynamic_response_diagnostic(
                    expression,
                    "response body construction is too dynamic to infer a shape",
                );
            }
        },
    }

    let mut status = None;
    let mut dynamic_status = false;
    let mut headers = Vec::new();
    if let Some(options) = arguments.get(1) {
        if options.kind() == "object" {
            (status, dynamic_status, headers) = parse_options_object(*options, source);
        } else {
            dynamic_status = true;
        }
    }
    if dynamic_status {
        analysis.dynamic_response_diagnostic(
            expression,
            "response status could not be resolved to a literal",
        );
        return;
    }

    // An explicit Content-Type header wins over body-shape inference.
    if media_type.is_none() {
        if let Some(content_type) = headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case("content-type"))
            .and_then(|header| header.value.clone())
        {
            media_type = Some(content_type);
        }
    }

    analysis.responses.push(ResponsePlan {
        status: status.unwrap_or_else(|| "200".to_string()),
        media_type,
        schema,
        headers,
        description: String::new(),
        node: expression,
    });
}

// ---------------------------------------------------------------------------
// Sub-fact emission
// ---------------------------------------------------------------------------

fn emit_sub_facts(
    file: &ParsedFile,
    handler: &ExportedHandler<'_>,
    segment_params: &[PathSegmentParam],
    route_id: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let rel = file.source_file.relative_path.clone();
    let source = &file.source;
    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };

    // Path parameters derived from the filesystem segments, in order.
    let mut declared: BTreeSet<String> = BTreeSet::new();
    for segment in segment_params {
        declared.insert(segment.name.clone());
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            name: segment.name.clone(),
            location: ParameterLocation::Path,
            required: segment.kind != SegmentKind::Optional,
            schema: string_schema(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel.clone(),
                handler.decl_node,
                "sveltekit_fs_segment",
            ),
            extraction_reason: "sveltekit_fs_segment".to_string(),
        }));
    }

    let bindings = event_bindings(handler.handler_node, source);
    let analysis = analyze_handler(handler.handler_node, source, &bindings);

    // Path parameters accessed through `params.x` that the filesystem did not
    // declare (defensive; keeps facts complete when names drift).
    for (name, node) in &analysis.path_accesses {
        if declared.contains(name) {
            continue;
        }
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            name: name.clone(),
            location: ParameterLocation::Path,
            required: true,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), *node, "sveltekit_params_access"),
            extraction_reason: "params_access".to_string(),
        }));
    }

    for (name, node) in &analysis.query_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            name: name.clone(),
            location: ParameterLocation::Query,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), *node, "sveltekit_query_param"),
            extraction_reason: "search_params_get".to_string(),
        }));
    }
    for (name, node) in &analysis.header_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            name: name.clone(),
            location: ParameterLocation::Header,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), *node, "sveltekit_header_param"),
            extraction_reason: "request_headers_get".to_string(),
        }));
    }
    for (name, node) in &analysis.cookie_params {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            name: name.clone(),
            location: ParameterLocation::Cookie,
            required: false,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), *node, "sveltekit_cookie_param"),
            extraction_reason: "cookies_get".to_string(),
        }));
    }

    for (media_type, node, reason, schema) in analysis.request_bodies() {
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            media_type: media_type.to_string(),
            schema,
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), node, reason),
            extraction_reason: reason.to_string(),
        }));
    }

    for (detail, span) in &analysis.dynamic_responses {
        diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_SVELTEKIT_DYNAMIC_RESPONSE",
            format!(
                "SvelteKit response construction is partially unsupported: {detail}; \
                 the response was skipped."
            ),
            Some(ADAPTER_ID.to_string()),
            Some(SourceSpan {
                file: rel.clone(),
                ..span.clone()
            }),
        ));
    }

    for plan in &analysis.responses {
        let mut headers = plan.headers.clone();
        headers.extend(
            analysis
                .set_headers
                .iter()
                .map(|(name, value, node)| ResponseHeaderFact {
                    name: name.clone(),
                    value: value.clone(),
                    source_span: SourceSpan::from_node(rel.clone(), *node, "sveltekit_set_headers"),
                }),
        );
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: handler.display_name.clone(),
            status: plan.status.clone(),
            description: plan.description.clone(),
            media_type: plan.media_type.clone(),
            schema: plan.schema.clone(),
            headers,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.clone(), plan.node, "sveltekit_response"),
            extraction_reason: "sveltekit_response_helper".to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// Tree + expression helpers
// ---------------------------------------------------------------------------

fn for_each_node_from<'a>(node: Node<'a>, mut f: impl FnMut(Node<'a>)) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        f(current);
        let count = current.child_count() as u32;
        for i in (0..count).rev() {
            if let Some(child) = current.child(i) {
                stack.push(child);
            }
        }
    }
}

/// Walks a member/subscript access chain down to a base identifier, returning
/// segments left-to-right (e.g. `["event", "url", "searchParams"]`).
fn access_segments(node: Node, source: &str) -> Option<Vec<String>> {
    let mut segments: Vec<String> = Vec::new();
    let mut current = node;
    loop {
        match current.kind() {
            "member_expression" => {
                let object = current.child_by_field_name("object")?;
                let property = current.child_by_field_name("property")?;
                if property.kind() != "property_identifier" {
                    return None;
                }
                segments.push(node_text(source, property).to_string());
                current = object;
            }
            "subscript_expression" => {
                let object = current.child_by_field_name("object")?;
                let index = current.child_by_field_name("index")?;
                segments.push(index_text(index, source)?);
                current = object;
            }
            "identifier" => {
                segments.push(node_text(source, current).to_string());
                break;
            }
            "parenthesized_expression" => current = real_arguments(current).into_iter().next()?,
            "as_expression" | "type_cast_expression" => current = current.child(0 as u32)?,
            _ => return None,
        }
    }
    segments.reverse();
    Some(segments)
}

fn index_text(node: Node, source: &str) -> Option<String> {
    match node.kind() {
        "string" => string_content(node, source),
        "number" => Some(node_text(source, node).to_string()),
        _ => None,
    }
}

/// Leftmost identifier of a call's target, e.g. `JSON` for `JSON.stringify(x)`.
fn call_base(call: Node, source: &str) -> Option<String> {
    let mut current = call.child_by_field_name("function")?;
    loop {
        match current.kind() {
            "member_expression" => current = current.child_by_field_name("object")?,
            "call_expression" => current = current.child_by_field_name("function")?,
            "parenthesized_expression" => current = real_arguments(current).into_iter().next()?,
            "identifier" => return Some(node_text(source, current).to_string()),
            _ => return None,
        }
    }
}

fn call_property(call: Node, source: &str) -> Option<String> {
    let function = call.child_by_field_name("function")?;
    if function.kind() == "member_expression" {
        let property = function.child_by_field_name("property")?;
        if property.kind() == "property_identifier" {
            return Some(node_text(source, property).to_string());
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

fn first_argument(args: Node) -> Option<Node> {
    real_arguments(args).into_iter().next()
}

fn first_string_arg(args: Node, source: &str) -> Option<String> {
    first_argument(args).and_then(|first| string_content(first, source))
}

fn has_template_substitution(node: Node) -> bool {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "template_substitution" {
            return true;
        }
        let count = current.child_count() as u32;
        for i in 0..count {
            if let Some(child) = current.child(i) {
                stack.push(child);
            }
        }
    }
    false
}

fn schema_from_js_value(node: Node, source: &str) -> SchemaRefFact {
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
