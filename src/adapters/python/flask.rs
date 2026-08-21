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

const ADAPTER_ID: &str = "python/flask";

pub struct FlaskAdapter;

impl FrameworkAdapter for FlaskAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }
    fn language(&self) -> Language {
        Language::Python
    }
    fn framework(&self) -> &'static str {
        "flask"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|file| file.source_file.language == Language::Python && uses_flask(&file.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let py_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|file| file.source_file.language == Language::Python)
            .collect();

        let prefixes = build_blueprint_prefixes(&py_files);
        let functions = collect_functions(&py_files);
        let mut allocator = FactIdAllocator::new(facts.len());

        for (index, file) in py_files.iter().enumerate() {
            if !uses_flask(&file.source) {
                continue;
            }
            extract_file(
                index,
                file,
                &py_files,
                &prefixes,
                &functions,
                &mut allocator,
                facts,
                diagnostics,
            );
        }
    }
}

fn uses_flask(source: &str) -> bool {
    source.contains("from flask") || source.contains("import flask")
}

fn extract_file<'a>(
    file_index: usize,
    file: &'a ParsedFile,
    files: &[&'a ParsedFile],
    prefixes: &BTreeMap<String, String>,
    functions: &BTreeMap<String, (usize, Node<'a>)>,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let rel = file.source_file.relative_path.clone();
    let routes = collect_routes(file_index, file, prefixes, functions, diagnostics);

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
            source_span: SourceSpan::from_node(rel.clone(), route.decl_node, route.reason),
            extraction_reason: route.reason.to_string(),
        }));
        emit_sub_facts(files, &route, &id, &rel, allocator, facts);
    }
}

// ---------------------------------------------------------------------------
// Sub-fact emission (params, body, responses)
// ---------------------------------------------------------------------------

fn emit_sub_facts<'a>(
    files: &[&'a ParsedFile],
    route: &DetectedRoute<'a>,
    route_id: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let string_schema = || SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        },
    };
    let analysis = route
        .handler_node
        .and_then(|handler| {
            files
                .get(route.handler_file)
                .map(|file| analyze_handler(file, handler))
        })
        .unwrap_or_default();

    let mut push_parameter = |name: String,
                              location: ParameterLocation,
                              required: bool,
                              node: Node<'_>,
                              reason: &'static str| {
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            name,
            location,
            required,
            schema: string_schema(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(analysis.rel.clone(), node, reason),
            extraction_reason: reason.to_string(),
        }));
    };

    for (name, node) in &analysis.path_params {
        push_parameter(
            name.clone(),
            ParameterLocation::Path,
            true,
            *node,
            "flask_view_args_param",
        );
    }
    for (name, node) in &analysis.query_params {
        push_parameter(
            name.clone(),
            ParameterLocation::Query,
            false,
            *node,
            "flask_query_param",
        );
    }
    for (name, node) in &analysis.header_params {
        push_parameter(
            name.clone(),
            ParameterLocation::Header,
            false,
            *node,
            "flask_header_param",
        );
    }
    for (name, node) in &analysis.cookie_params {
        push_parameter(
            name.clone(),
            ParameterLocation::Cookie,
            false,
            *node,
            "flask_cookie_param",
        );
    }

    if let Some(body_node) = analysis.json_body {
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: "application/json".to_string(),
            schema: analysis
                .json_annotation
                .clone()
                .unwrap_or(SchemaRefFact::Unknown),
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(analysis.rel.clone(), body_node, "flask_json_body"),
            extraction_reason: "flask_json_body".to_string(),
        }));
    }

    // `request.files` implies multipart and carries the form fields too.
    let mut form_media: Option<&'static str> = None;
    let mut form_field_names: Vec<String> = Vec::new();
    if analysis.files_present || !analysis.file_fields.is_empty() {
        form_media = Some("multipart/form-data");
        form_field_names.extend(analysis.form_fields.union(&analysis.file_fields).cloned());
    } else if analysis.form_present || !analysis.form_fields.is_empty() {
        form_media = Some("application/x-www-form-urlencoded");
        form_field_names.extend(analysis.form_fields.iter().cloned());
    }
    if let Some(media_type) = form_media {
        let multipart = media_type == "multipart/form-data";
        let schema = if form_field_names.is_empty() {
            SchemaRefFact::Unknown
        } else {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            for field in &form_field_names {
                properties.insert(
                    field.clone(),
                    SchemaPropertyFact {
                        schema: SchemaRefFact::Unknown,
                        required: true,
                        source_span: SourceSpan::from_node(
                            rel.to_string(),
                            route.decl_node,
                            "flask_form_field",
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
        let reason = if multipart {
            "flask_multipart_body"
        } else {
            "flask_form_body"
        };
        facts.push(ExtractionFact::RequestBody(RequestBodyFact {
            schema_version: 1,
            id: allocator.next_id("request-body"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            media_type: media_type.to_string(),
            schema,
            required: false,
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel.to_string(), route.decl_node, reason),
            extraction_reason: reason.to_string(),
        }));
    }

    for plan in &analysis.responses {
        facts.push(ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: allocator.next_id("response"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.to_string(),
            handler: route.handler.clone(),
            status: plan.status.clone(),
            description: String::new(),
            media_type: plan.media_type.clone(),
            schema: plan.schema.clone(),
            headers: plan
                .headers
                .iter()
                .map(|header| ResponseHeaderFact {
                    name: header.name.clone(),
                    value: header.value.clone(),
                    source_span: SourceSpan::from_node(
                        plan.rel.clone(),
                        header.node,
                        "flask_response_header",
                    ),
                })
                .collect(),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(plan.rel.clone(), plan.node, plan.reason),
            extraction_reason: plan.reason.to_string(),
        }));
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

/// Named children of an `argument_list`, excluding keyword arguments.
fn positional_args(args: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut cursor = args.walk();
    for child in args.children(&mut cursor) {
        if child.is_named() && child.kind() != "keyword_argument" {
            out.push(child);
        }
    }
    out
}

fn kwarg_node<'a>(call: Node<'a>, source: &str, name: &str) -> Option<Node<'a>> {
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    args.children(&mut cursor).find(|child| {
        child.kind() == "keyword_argument"
            && child
                .child_by_field_name("name")
                .is_some_and(|n| node_text(source, n) == name)
    })
}

/// A plain string literal without interpolation.
fn plain_string(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut out = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_content" => out.push_str(node_text(source, child)),
            "interpolation" => return None,
            _ => {}
        }
    }
    Some(out)
}

/// Classification of a URL rule argument.
enum RuleLiteral {
    Value(String),
    Dynamic,
    NotALiteral,
}

fn classify_rule_literal(node: Node<'_>, source: &str) -> RuleLiteral {
    match node.kind() {
        "string" => match plain_string(node, source) {
            Some(value) => RuleLiteral::Value(value),
            None => RuleLiteral::Dynamic,
        },
        "concatenated_string" => {
            let mut out = String::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "string" {
                    match classify_rule_literal(child, source) {
                        RuleLiteral::Value(value) => out.push_str(&value),
                        other => return other,
                    }
                }
            }
            RuleLiteral::Value(out)
        }
        _ => RuleLiteral::NotALiteral,
    }
}

/// Walks an attribute/subscript access chain down to a base identifier,
/// returning segments left-to-right (e.g. `["request", "args", "get"]`).
/// Subscript keys must be plain string literals.
fn access_chain(node: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut segments: Vec<String> = Vec::new();
    let mut current = node;
    loop {
        match current.kind() {
            "attribute" => {
                let attribute = current.child_by_field_name("attribute")?;
                segments.push(node_text(source, attribute).to_string());
                current = current.child_by_field_name("object")?;
            }
            "subscript" => {
                let key = current.child_by_field_name("subscript")?;
                segments.push(plain_string(key, source)?);
                current = current.child_by_field_name("value")?;
            }
            "identifier" => {
                segments.push(node_text(source, current).to_string());
                break;
            }
            "parenthesized_expression" => {
                current = current.named_child(0)?;
            }
            _ => return None,
        }
    }
    segments.reverse();
    Some(segments)
}

/// True when `node` is the outermost expression of an access chain, i.e. it is
/// not extended further by a parent attribute/subscript/call target.
fn is_full_access(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return true;
    };
    if parent.kind() == "attribute" && parent.child_by_field_name("object") == Some(node) {
        return false;
    }
    if parent.kind() == "subscript" && parent.child_by_field_name("value") == Some(node) {
        return false;
    }
    if parent.kind() == "call" && parent.child_by_field_name("function") == Some(node) {
        return false;
    }
    true
}

fn join_paths(base: &str, path: &str) -> String {
    if base.is_empty() {
        return path.to_string();
    }
    if path.is_empty() {
        return base.to_string();
    }
    let trimmed_base = base.strip_suffix('/').unwrap_or(base);
    let prefixed_path = if path.starts_with('/') {
        path
    } else {
        &format!("/{}", path)
    };
    format!("{}{}", trimmed_base, prefixed_path)
}

/// Converts Flask rule tokens (`<id>`, `<int:id>`) to OpenAPI `{id}`.
fn normalize_flask_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut inner = String::new();
            for next in chars.by_ref() {
                if next == '>' {
                    break;
                }
                inner.push(next);
            }
            let name = inner.rsplit(':').next().unwrap_or("").trim();
            if !name.is_empty() {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Blueprint prefix composition
// ---------------------------------------------------------------------------

/// Tracks `name = Blueprint(...)` definitions and
/// `app.register_blueprint(name, url_prefix=...)` mounts, then composes each
/// registered blueprint's effective URL prefix.
fn build_blueprint_prefixes(files: &[&ParsedFile]) -> BTreeMap<String, String> {
    let mut own_prefixes: BTreeMap<String, String> = BTreeMap::new();
    let mut mounts: Vec<(usize, String, String)> = Vec::new();

    for file in files {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() == "assignment" {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return;
                };
                if left.kind() == "identifier"
                    && right.kind() == "call"
                    && right.child_by_field_name("function").is_some_and(|f| {
                        f.kind() == "identifier" && node_text(source, f) == "Blueprint"
                    })
                {
                    let prefix = kwarg_node(right, source, "url_prefix")
                        .and_then(|kw| kw.child_by_field_name("value"))
                        .and_then(|value| plain_string(value, source))
                        .unwrap_or_default();
                    own_prefixes
                        .entry(node_text(source, left).to_string())
                        .or_insert(prefix);
                }
            }
            if node.kind() == "call" {
                if let Some(mount) = as_register_blueprint(node, source) {
                    mounts.push((node.start_byte(), mount.0, mount.1));
                }
            }
        });
    }

    mounts.sort_by_key(|(byte, _, _)| *byte);
    let mut prefixes = own_prefixes;
    let mut mounted: BTreeSet<String> = BTreeSet::new();
    for (_, blueprint_var, register_prefix) in mounts {
        // First registration wins so repeated mounts stay deterministic.
        if mounted.insert(blueprint_var.clone()) {
            let base = prefixes.get(&blueprint_var).cloned().unwrap_or_default();
            prefixes.insert(blueprint_var, join_paths(&register_prefix, &base));
        }
    }
    prefixes
}

fn as_register_blueprint(node: Node<'_>, source: &str) -> Option<(String, String)> {
    let function = node.child_by_field_name("function")?;
    if function.kind() != "attribute" {
        return None;
    }
    let attribute = function.child_by_field_name("attribute")?;
    if node_text(source, attribute) != "register_blueprint" {
        return None;
    }
    let object = function.child_by_field_name("object")?;
    if object.kind() != "identifier" {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = positional_args(args).into_iter().next()?;
    if first.kind() != "identifier" {
        return None;
    }
    let prefix = kwarg_node(node, source, "url_prefix")
        .and_then(|kw| kw.child_by_field_name("value"))
        .and_then(|value| plain_string(value, source))
        .unwrap_or_default();
    Some((node_text(source, first).to_string(), prefix))
}

/// Index of every named function definition across the workspace, used to
/// resolve `add_url_rule(view_func=...)` targets for body analysis.
fn collect_functions<'a>(files: &[&'a ParsedFile]) -> BTreeMap<String, (usize, Node<'a>)> {
    let mut functions: BTreeMap<String, (usize, Node<'a>)> = BTreeMap::new();
    for (index, file) in files.iter().enumerate() {
        let source = &file.source;
        for_each_node(file, |node| {
            if node.kind() != "function_definition" {
                return;
            }
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            functions
                .entry(node_text(source, name).to_string())
                .or_insert((index, node));
        });
    }
    functions
}

// ---------------------------------------------------------------------------
// Route detection
// ---------------------------------------------------------------------------

struct DetectedRoute<'a> {
    method: String,
    path: String,
    handler: String,
    decl_node: Node<'a>,
    handler_file: usize,
    handler_node: Option<Node<'a>>,
    reason: &'static str,
}

/// Collects the routes declared in one file, sorted by declaration position.
fn collect_routes<'a>(
    file_index: usize,
    file: &'a ParsedFile,
    prefixes: &BTreeMap<String, String>,
    functions: &BTreeMap<String, (usize, Node<'a>)>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<DetectedRoute<'a>> {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let mut routes: Vec<DetectedRoute> = Vec::new();

    for_each_node(file, |node| match node.kind() {
        "decorated_definition" => {
            let Some(definition) = node.child_by_field_name("definition") else {
                return;
            };
            if definition.kind() != "function_definition" {
                return;
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "decorator" {
                    continue;
                }
                let Some(expr) = child.named_child(0) else {
                    continue;
                };
                if expr.kind() != "call" {
                    continue;
                }
                collect_decorator_route(
                    expr,
                    definition,
                    file_index,
                    source,
                    &rel,
                    prefixes,
                    &mut routes,
                    diagnostics,
                );
            }
        }
        "call" => {
            collect_add_url_rule_routes(
                node,
                file_index,
                source,
                &rel,
                prefixes,
                functions,
                &mut routes,
                diagnostics,
            );
        }
        _ => {}
    });

    routes.sort_by_key(|route| route.decl_node.start_byte());
    routes
}

#[allow(clippy::too_many_arguments)]
fn collect_decorator_route<'a>(
    call: Node<'a>,
    definition: Node<'a>,
    file_index: usize,
    source: &str,
    rel: &str,
    prefixes: &BTreeMap<String, String>,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(function) = call.child_by_field_name("function") else {
        return;
    };
    if function.kind() != "attribute" {
        return;
    }
    let Some(attribute) = function.child_by_field_name("attribute") else {
        return;
    };
    if node_text(source, attribute) != "route" {
        return;
    }
    let Some(object) = function.child_by_field_name("object") else {
        return;
    };
    if object.kind() != "identifier" {
        return;
    }
    let Some(args) = call.child_by_field_name("arguments") else {
        return;
    };
    let Some(rule_node) = positional_args(args).into_iter().next() else {
        return;
    };
    let rule = match classify_rule_literal(rule_node, source) {
        RuleLiteral::Value(value) => value,
        _ => {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_FLASK_DYNAMIC_RULE",
                "Flask dynamic (non-literal) URL rule is not supported; the route was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(rel, rule_node, "flask_dynamic_rule")),
            ));
            return;
        }
    };
    let prefix = prefixes
        .get(&node_text(source, object).to_string())
        .cloned()
        .unwrap_or_default();
    let path = normalize_flask_path(&join_paths(&prefix, &rule));
    let handler = definition
        .child_by_field_name("name")
        .map(|name| node_text(source, name).to_string())
        .unwrap_or_default();
    for method in route_methods(call, source) {
        routes.push(DetectedRoute {
            method,
            path: path.clone(),
            handler: handler.clone(),
            decl_node: call,
            handler_file: file_index,
            handler_node: Some(definition),
            reason: "flask_route",
        });
    }
}

/// Methods from a `methods=[...]` keyword argument; Flask defaults to GET
/// (plus implicit HEAD/OPTIONS, which are intentionally not expanded).
fn route_methods(call: Node<'_>, source: &str) -> Vec<String> {
    let default = vec!["GET".to_string()];
    let Some(list) =
        kwarg_node(call, source, "methods").and_then(|kw| kw.child_by_field_name("value"))
    else {
        return default;
    };
    let mut methods: Vec<String> = Vec::new();
    let mut cursor = list.walk();
    for child in list.children(&mut cursor) {
        if child.kind() == "string" {
            if let Some(method) = plain_string(child, source) {
                let method = method.to_ascii_uppercase();
                if !methods.contains(&method) {
                    methods.push(method);
                }
            }
        }
    }
    if methods.is_empty() { default } else { methods }
}

#[allow(clippy::too_many_arguments)]
fn collect_add_url_rule_routes<'a>(
    call: Node<'a>,
    file_index: usize,
    source: &str,
    rel: &str,
    prefixes: &BTreeMap<String, String>,
    functions: &BTreeMap<String, (usize, Node<'a>)>,
    routes: &mut Vec<DetectedRoute<'a>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(function) = call.child_by_field_name("function") else {
        return;
    };
    if function.kind() != "attribute" {
        return;
    }
    let Some(attribute) = function.child_by_field_name("attribute") else {
        return;
    };
    if node_text(source, attribute) != "add_url_rule" {
        return;
    }
    let Some(object) = function.child_by_field_name("object") else {
        return;
    };
    if object.kind() != "identifier" {
        return;
    }
    let Some(args) = call.child_by_field_name("arguments") else {
        return;
    };
    let positionals = positional_args(args);
    let rule_node = kwarg_node(call, source, "rule")
        .and_then(|kw| kw.child_by_field_name("value"))
        .or_else(|| positionals.first().copied());
    let Some(rule_node) = rule_node else {
        return;
    };
    let rule = match classify_rule_literal(rule_node, source) {
        RuleLiteral::Value(value) => value,
        _ => {
            diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_FLASK_DYNAMIC_RULE",
                "Flask dynamic (non-literal) URL rule is not supported; the route was skipped.",
                Some(ADAPTER_ID.to_string()),
                Some(SourceSpan::from_node(rel, rule_node, "flask_dynamic_rule")),
            ));
            return;
        }
    };
    let view_func = kwarg_node(call, source, "view_func")
        .and_then(|kw| kw.child_by_field_name("value"))
        .or_else(|| {
            positionals
                .iter()
                .skip(1)
                .copied()
                .find(|arg| arg.kind() == "identifier")
        });
    let (handler, handler_file, handler_node) = match view_func {
        Some(view) if view.kind() == "identifier" => {
            let name = node_text(source, view).to_string();
            match functions.get(&name) {
                Some((index, node)) => (name, *index, Some(*node)),
                None => (name, file_index, None),
            }
        }
        _ => {
            let endpoint = kwarg_node(call, source, "endpoint")
                .and_then(|kw| kw.child_by_field_name("value"))
                .and_then(|value| plain_string(value, source));
            (
                endpoint.unwrap_or_else(|| "anonymous_view".to_string()),
                file_index,
                None,
            )
        }
    };
    let prefix = prefixes
        .get(&node_text(source, object).to_string())
        .cloned()
        .unwrap_or_default();
    let path = normalize_flask_path(&join_paths(&prefix, &rule));
    for method in route_methods(call, source) {
        routes.push(DetectedRoute {
            method,
            path: path.clone(),
            handler: handler.clone(),
            decl_node: call,
            handler_file,
            handler_node,
            reason: "flask_add_url_rule",
        });
    }
}

// ---------------------------------------------------------------------------
// Handler analysis (request signals + response plans)
// ---------------------------------------------------------------------------

type ValueVars<'a> = BTreeMap<String, Node<'a>>;
type VarHeaders<'a> = BTreeMap<String, Vec<PlannedHeader<'a>>>;

#[derive(Default)]
struct HandlerAnalysis<'a> {
    rel: String,
    query_params: Vec<(String, Node<'a>)>,
    header_params: Vec<(String, Node<'a>)>,
    cookie_params: Vec<(String, Node<'a>)>,
    path_params: Vec<(String, Node<'a>)>,
    form_fields: BTreeSet<String>,
    file_fields: BTreeSet<String>,
    form_present: bool,
    files_present: bool,
    json_body: Option<Node<'a>>,
    json_annotation: Option<SchemaRefFact>,
    responses: Vec<ResponsePlan<'a>>,
}

struct PlannedHeader<'a> {
    name: String,
    value: Option<String>,
    node: Node<'a>,
}

impl Clone for PlannedHeader<'_> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            value: self.value.clone(),
            node: self.node,
        }
    }
}

struct ResponsePlan<'a> {
    status: String,
    media_type: Option<String>,
    schema: SchemaRefFact,
    headers: Vec<PlannedHeader<'a>>,
    rel: String,
    node: Node<'a>,
    reason: &'static str,
}

fn analyze_handler<'a>(file: &'a ParsedFile, function: Node<'a>) -> HandlerAnalysis<'a> {
    let source = &file.source;
    let rel = file.source_file.relative_path.clone();
    let mut analysis = HandlerAnalysis {
        rel: rel.clone(),
        ..HandlerAnalysis::default()
    };
    let mut value_vars: ValueVars = BTreeMap::new();
    let mut var_headers: VarHeaders = BTreeMap::new();

    for_each_node_from(function, |node| match node.kind() {
        "call" => {
            if let Some(function_node) = node.child_by_field_name("function") {
                if let Some(chain) = access_chain(function_node, source) {
                    let name = first_positional_string_arg(node, source);
                    note_request_access(&mut analysis, &chain, name, node);
                }
            }
        }
        "attribute" | "subscript" => {
            if is_full_access(node) {
                if let Some(chain) = access_chain(node, source) {
                    note_request_access(&mut analysis, &chain, None, node);
                }
            }
        }
        "assignment" => {
            handle_assignment(
                &mut analysis,
                &mut value_vars,
                &mut var_headers,
                node,
                source,
            );
        }
        "return_statement" => {
            handle_return(&mut analysis, &value_vars, &var_headers, node, source, &rel);
        }
        _ => {}
    });

    analysis
}

fn first_positional_string_arg(call: Node<'_>, source: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    positional_args(args)
        .into_iter()
        .next()
        .and_then(|first| plain_string(first, source))
}

/// Records one `request.*` access. `name` carries the `.get("x")` argument for
/// call-style accesses; subscript accesses carry the key inside the chain.
fn note_request_access<'a>(
    analysis: &mut HandlerAnalysis<'a>,
    chain: &[String],
    name: Option<String>,
    node: Node<'a>,
) {
    if chain.first().map(String::as_str) != Some("request") {
        return;
    }
    let rest: Vec<&str> = chain[1..].iter().map(String::as_str).collect();
    match rest.as_slice() {
        ["get_json"] | ["json"] => {
            if analysis.json_body.is_none() {
                analysis.json_body = Some(node);
            }
        }
        ["form"] => analysis.form_present = true,
        ["files"] => analysis.files_present = true,
        [container, key] => {
            let key = if *key == "get" {
                match name {
                    Some(name) => name,
                    None => return,
                }
            } else {
                (*key).to_string()
            };
            match *container {
                "args" => analysis.query_params.push((key, node)),
                "headers" => analysis.header_params.push((key, node)),
                "cookies" => analysis.cookie_params.push((key, node)),
                "view_args" => analysis.path_params.push((key, node)),
                "form" => {
                    analysis.form_fields.insert(key);
                }
                "files" => {
                    analysis.file_fields.insert(key);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn handle_assignment<'a>(
    analysis: &mut HandlerAnalysis<'a>,
    value_vars: &mut ValueVars<'a>,
    var_headers: &mut VarHeaders<'a>,
    node: Node<'a>,
    source: &str,
) {
    let (Some(left), Some(right)) = (
        node.child_by_field_name("left"),
        node.child_by_field_name("right"),
    ) else {
        return;
    };
    if left.kind() == "identifier" {
        if is_json_request_expression(right, source) && analysis.json_annotation.is_none() {
            if let Some(annotation_type) = node.child_by_field_name("type") {
                analysis.json_annotation =
                    Some(schema_from_annotation(&node_text(source, annotation_type)));
            }
        }
        if is_response_expression(right, source) {
            value_vars.insert(node_text(source, left).to_string(), right);
        }
        return;
    }
    if left.kind() == "subscript" {
        if let Some(chain) = access_chain(left, source) {
            // `<var>.headers["Name"] = value` on a tracked response variable.
            if chain.len() == 3 && chain[1] == "headers" && value_vars.contains_key(&chain[0]) {
                var_headers.entry(chain[0].clone()).or_default().push({
                    PlannedHeader {
                        name: chain[2].clone(),
                        value: plain_string(right, source),
                        node: left,
                    }
                });
            }
        }
    }
}

fn is_json_request_expression(node: Node<'_>, source: &str) -> bool {
    if node.kind() != "call" && node.kind() != "attribute" {
        return false;
    }
    let Some(chain) = access_chain(node, source) else {
        return false;
    };
    let segments: Vec<&str> = chain.iter().map(String::as_str).collect();
    segments == ["request", "get_json"] || segments == ["request", "json"]
}

fn is_response_expression(node: Node<'_>, source: &str) -> bool {
    if node.kind() != "call" {
        return false;
    }
    let Some(function) = node.child_by_field_name("function") else {
        return false;
    };
    let Some(chain) = access_chain(function, source) else {
        return false;
    };
    let unqualified = chain.len() == 1 || (chain.len() == 2 && chain[0] == "flask");
    unqualified
        && matches!(
            chain.last().map(String::as_str),
            Some("jsonify" | "make_response" | "Response" | "redirect")
        )
}

fn handle_return<'a>(
    analysis: &mut HandlerAnalysis<'a>,
    value_vars: &ValueVars<'a>,
    var_headers: &VarHeaders<'a>,
    node: Node<'a>,
    source: &str,
    rel: &str,
) {
    let Some(value) = node.named_child(0) else {
        return;
    };
    let values: Vec<Node> = match value.kind() {
        // `return value, status` (implicit tuple) and `return (value, status)`.
        "expression_list" | "tuple" => {
            let mut out = Vec::new();
            let mut cursor = value.walk();
            for child in value.children(&mut cursor) {
                if child.is_named() {
                    out.push(child);
                }
            }
            out
        }
        _ => vec![value],
    };
    let Some(first) = values.first().copied() else {
        return;
    };

    let mut status: Option<String> = None;
    if let Some(second) = values.get(1) {
        if second.kind() == "integer" {
            status = Some(node_text(source, *second).to_string());
        }
    }
    let mut extra_headers: Vec<PlannedHeader> = Vec::new();
    if let Some(third) = values.get(2) {
        if third.kind() == "dictionary" {
            extra_headers = dict_headers(*third, source);
        }
    }

    match interpret_value(first, source, rel, value_vars, var_headers, 0) {
        Some(mut plan) => {
            if let Some(status) = status {
                plan.status = status;
            }
            plan.headers.extend(extra_headers);
            analysis.responses.push(plan);
        }
        None => {
            analysis.responses.push(ResponsePlan {
                status: status.unwrap_or_else(|| "200".to_string()),
                media_type: None,
                schema: SchemaRefFact::Unknown,
                headers: extra_headers,
                rel: rel.to_string(),
                node: first,
                reason: "flask_response_return",
            });
        }
    }
}

fn dict_headers<'a>(dictionary: Node<'a>, source: &str) -> Vec<PlannedHeader<'a>> {
    let mut out = Vec::new();
    let mut cursor = dictionary.walk();
    for child in dictionary.children(&mut cursor) {
        if child.kind() != "pair" {
            continue;
        }
        let (Some(key), Some(value)) = (
            child.child_by_field_name("key"),
            child.child_by_field_name("value"),
        ) else {
            continue;
        };
        let Some(name) = plain_string(key, source) else {
            continue;
        };
        out.push(PlannedHeader {
            name,
            value: plain_string(value, source),
            node: child,
        });
    }
    out
}

fn interpret_value<'a>(
    node: Node<'a>,
    source: &str,
    rel: &str,
    value_vars: &ValueVars<'a>,
    var_headers: &VarHeaders<'a>,
    depth: usize,
) -> Option<ResponsePlan<'a>> {
    if depth > 8 {
        return None;
    }
    match node.kind() {
        "call" => {
            let function = node.child_by_field_name("function")?;
            let chain = access_chain(function, source)?;
            let unqualified = chain.len() == 1 || (chain.len() == 2 && chain[0] == "flask");
            if !unqualified {
                return None;
            }
            let args = node.child_by_field_name("arguments")?;
            let positionals = positional_args(args);
            match chain.last().map(String::as_str)? {
                "jsonify" => Some(ResponsePlan {
                    status: "200".to_string(),
                    media_type: Some("application/json".to_string()),
                    schema: positionals
                        .first()
                        .map(|value| schema_from_py_value(*value, source))
                        .unwrap_or(SchemaRefFact::Unknown),
                    headers: Vec::new(),
                    rel: rel.to_string(),
                    node,
                    reason: "flask_response_jsonify",
                }),
                "make_response" => {
                    let mut plan = positionals
                        .first()
                        .and_then(|inner| {
                            interpret_value(*inner, source, rel, value_vars, var_headers, depth + 1)
                        })
                        .unwrap_or(ResponsePlan {
                            status: "200".to_string(),
                            media_type: None,
                            schema: SchemaRefFact::Unknown,
                            headers: Vec::new(),
                            rel: rel.to_string(),
                            node,
                            reason: "flask_response_make_response",
                        });
                    plan.rel = rel.to_string();
                    plan.node = node;
                    plan.reason = "flask_response_make_response";
                    if let Some(second) = positionals.get(1) {
                        if second.kind() == "integer" {
                            plan.status = node_text(source, *second).to_string();
                        }
                    }
                    Some(plan)
                }
                "Response" => {
                    let status = kwarg_node(node, source, "status")
                        .and_then(|kw| kw.child_by_field_name("value"))
                        .filter(|value| value.kind() == "integer")
                        .map(|value| node_text(source, value).to_string())
                        .unwrap_or_else(|| "200".to_string());
                    Some(ResponsePlan {
                        status,
                        media_type: None,
                        schema: SchemaRefFact::Unknown,
                        headers: Vec::new(),
                        rel: rel.to_string(),
                        node,
                        reason: "flask_response_response",
                    })
                }
                "redirect" => {
                    let status = kwarg_node(node, source, "code")
                        .and_then(|kw| kw.child_by_field_name("value"))
                        .filter(|value| value.kind() == "integer")
                        .map(|value| node_text(source, value).to_string())
                        .or_else(|| {
                            positionals.get(1).and_then(|second| {
                                if second.kind() == "integer" {
                                    Some(node_text(source, *second).to_string())
                                } else {
                                    None
                                }
                            })
                        })
                        .unwrap_or_else(|| "302".to_string());
                    let location = positionals
                        .first()
                        .and_then(|target| plain_string(*target, source));
                    Some(ResponsePlan {
                        status,
                        media_type: None,
                        schema: SchemaRefFact::Unknown,
                        headers: vec![PlannedHeader {
                            name: "Location".to_string(),
                            value: location,
                            node,
                        }],
                        rel: rel.to_string(),
                        node,
                        reason: "flask_response_redirect",
                    })
                }
                "abort" => {
                    let status = positionals
                        .first()
                        .filter(|first| first.kind() == "integer")
                        .map(|first| node_text(source, *first).to_string())?;
                    Some(ResponsePlan {
                        status,
                        media_type: None,
                        schema: SchemaRefFact::Unknown,
                        headers: Vec::new(),
                        rel: rel.to_string(),
                        node,
                        reason: "flask_response_abort",
                    })
                }
                _ => None,
            }
        }
        "identifier" => {
            let name = node_text(source, node);
            let stored = *value_vars.get(name)?;
            let mut plan =
                interpret_value(stored, source, rel, value_vars, var_headers, depth + 1)?;
            if let Some(headers) = var_headers.get(name) {
                plan.headers.extend(headers.iter().cloned());
            }
            Some(plan)
        }
        "string" => {
            let content = plain_string(node, source)?;
            let media_type = if content.is_empty() {
                None
            } else {
                Some("text/html".to_string())
            };
            Some(ResponsePlan {
                status: "200".to_string(),
                media_type,
                schema: SchemaRefFact::Unknown,
                headers: Vec::new(),
                rel: rel.to_string(),
                node,
                reason: "flask_response_return",
            })
        }
        "dictionary" | "list" | "integer" | "float" | "true" | "false" | "none" => {
            Some(ResponsePlan {
                status: "200".to_string(),
                media_type: Some("application/json".to_string()),
                schema: schema_from_py_value(node, source),
                headers: Vec::new(),
                rel: rel.to_string(),
                node,
                reason: "flask_response_return",
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Schema inference
// ---------------------------------------------------------------------------

fn schema_from_py_value(node: Node<'_>, source: &str) -> SchemaRefFact {
    match node.kind() {
        "dictionary" => {
            let mut properties = BTreeMap::new();
            let mut required = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "pair" {
                    continue;
                }
                let (Some(key), Some(value)) = (
                    child.child_by_field_name("key"),
                    child.child_by_field_name("value"),
                ) else {
                    continue;
                };
                let name = plain_string(key, source).or_else(|| {
                    if key.kind() == "identifier" {
                        Some(node_text(source, key).to_string())
                    } else {
                        None
                    }
                });
                let Some(name) = name else {
                    continue;
                };
                properties.insert(
                    name.clone(),
                    SchemaPropertyFact {
                        schema: schema_from_py_value(value, source),
                        required: true,
                        source_span: SourceSpan::from_node(
                            String::new(),
                            child,
                            "flask_dict_property",
                        ),
                    },
                );
                required.push(name);
            }
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Object {
                    properties,
                    required,
                },
            }
        }
        "list" => {
            let mut cursor = node.walk();
            let items = node
                .children(&mut cursor)
                .find(|child| {
                    matches!(
                        child.kind(),
                        "dictionary" | "list" | "string" | "integer" | "float" | "true" | "false"
                    )
                })
                .map(|child| schema_from_py_value(child, source))
                .unwrap_or(SchemaRefFact::Unknown);
            SchemaRefFact::Inline {
                schema: SchemaFactShape::Array {
                    items: Box::new(items),
                },
            }
        }
        "string" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "string".to_string(),
                format: None,
            },
        },
        "integer" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Primitive {
                name: "integer".to_string(),
                format: None,
            },
        },
        "float" => SchemaRefFact::Inline {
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
        "none" => SchemaRefFact::Inline {
            schema: SchemaFactShape::Nullable {
                schema: Box::new(SchemaRefFact::Unknown),
            },
        },
        _ => SchemaRefFact::Unknown,
    }
}

/// Maps a simple variable annotation on a JSON body target to a schema;
/// unrecognized annotations keep the body schema unknown.
fn schema_from_annotation(annotation: &str) -> SchemaRefFact {
    let name = annotation.trim();
    let shape = if name == "str" {
        SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: None,
        }
    } else if name == "int" {
        SchemaFactShape::Primitive {
            name: "integer".to_string(),
            format: None,
        }
    } else if name == "float" {
        SchemaFactShape::Primitive {
            name: "number".to_string(),
            format: None,
        }
    } else if name == "bool" {
        SchemaFactShape::Primitive {
            name: "boolean".to_string(),
            format: None,
        }
    } else if name == "bytes" {
        SchemaFactShape::Primitive {
            name: "string".to_string(),
            format: Some("binary".to_string()),
        }
    } else if name.starts_with("dict") {
        SchemaFactShape::Object {
            properties: BTreeMap::new(),
            required: Vec::new(),
        }
    } else if name.starts_with("list") {
        SchemaFactShape::Array {
            items: Box::new(SchemaRefFact::Unknown),
        }
    } else {
        return SchemaRefFact::Unknown;
    };
    SchemaRefFact::Inline { schema: shape }
}
