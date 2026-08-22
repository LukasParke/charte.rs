//! ASP.NET Core adapter (minimal APIs + MVC controllers).
//!
//! Emits [`ExtractionFact`]s for:
//! - Minimal API endpoints: `app.MapGet("/path", handler)` and siblings
//!   (`MapPost`, `MapPut`, `MapDelete`, `MapPatch`), with `app.MapGroup("/prefix")`
//!   composition tracked through the variable the group is assigned to.
//! - Controller actions: `[Route("api/[controller]")]` classes inheriting
//!   `ControllerBase`/`Controller` with `[HttpGet]`-style verb attributes.
//! - Request signals: typed lambda parameters on minimal API handlers
//!   (`int id`, `string? search`) and explicit binding attributes on actions
//!   (`[FromRoute]`, `[FromQuery]`, `[FromHeader]`, `[FromBody]`, `[FromCookie]`).
//! - Responses: `Results.*` / `TypedResults.*` calls inside minimal API handlers
//!   and `Ok(...)`-style helper calls inside controller actions.

use std::collections::BTreeMap;

use tree_sitter::Node;

use crate::{
    adapters::{AdapterContext, FactIdAllocator, FrameworkAdapter},
    diagnostics::Diagnostic,
    facts::{
        Confidence, ExtractionFact, ParameterFact, ParameterLocation, RequestBodyFact,
        ResponseFact, RouteFact, SchemaFactShape, SchemaRefFact, SourceSpan, node_text,
    },
    parser::ParsedFile,
    workspace::Language,
};

const ADAPTER_ID: &str = "csharp/aspnet";
const SCHEMA_VERSION: u16 = 1;

/// `(member name, HTTP method)` pairs for the minimal API surface.
const MAP_METHODS: &[(&str, &str)] = &[
    ("MapGet", "GET"),
    ("MapPost", "POST"),
    ("MapPut", "PUT"),
    ("MapDelete", "DELETE"),
    ("MapPatch", "PATCH"),
];

/// Controller helper / `Results` factory names mapped to response status codes.
const RESULT_STATES: &[(&str, &str)] = &[
    ("Ok", "200"),
    ("Created", "201"),
    ("CreatedAtAction", "201"),
    ("CreatedAtRoute", "201"),
    ("Accepted", "202"),
    ("AcceptedAtAction", "202"),
    ("AcceptedAtRoute", "202"),
    ("NoContent", "204"),
    ("BadRequest", "400"),
    ("NotFound", "404"),
    ("Conflict", "409"),
    ("UnprocessableEntity", "422"),
];

/// Receivers that mark a `Results.Ok(...)`-style call inside a minimal API handler.
const RESULT_RECEIVERS: &[&str] = &["Results", "TypedResults"];

pub struct AspnetAdapter;

impl FrameworkAdapter for AspnetAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn language(&self) -> Language {
        Language::CSharp
    }

    fn framework(&self) -> &'static str {
        "aspnet"
    }

    fn matches(&self, context: &AdapterContext<'_>) -> bool {
        context
            .parsed_files
            .iter()
            .any(|file| file.source_file.language == Language::CSharp && uses_aspnet(&file.source))
    }

    fn extract(
        &self,
        context: &AdapterContext<'_>,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let cs_files: Vec<&ParsedFile> = context
            .parsed_files
            .iter()
            .filter(|file| file.source_file.language == Language::CSharp)
            .collect();

        let mut allocator = FactIdAllocator::new(facts.len());
        for file in &cs_files {
            if !uses_aspnet(&file.source) {
                continue;
            }
            extract_file(file, &mut allocator, facts, diagnostics);
        }
    }
}

fn uses_aspnet(source: &str) -> bool {
    MAP_METHODS.iter().any(|(name, _)| source.contains(name))
        || source.contains("[ApiController]")
        || source.contains("ControllerBase")
}

// ---------------------------------------------------------------------------
// File-level extraction
// ---------------------------------------------------------------------------

fn extract_file(
    file: &ParsedFile,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let rel = file.source_file.relative_path.clone();
    let source = &file.source;
    let root = file.tree.root_node();

    let mut groups: BTreeMap<String, String> = BTreeMap::new();
    let mut routes: Vec<RouteHit> = Vec::new();
    collect_minimal_routes(root, source, &mut groups, &mut routes, &rel, diagnostics);

    for route in routes {
        emit_minimal_route(route, file, &rel, allocator, facts);
    }

    for controller in collect_controllers(root, source) {
        emit_controller(controller, file, &rel, allocator, facts);
    }
}

// ---------------------------------------------------------------------------
// Minimal APIs
// ---------------------------------------------------------------------------

struct RouteHit<'a> {
    method: &'static str,
    path: String,
    decl_node: Node<'a>,
    handler_arg: Option<Node<'a>>,
}

/// Walks the tree in source order, resolving `MapGroup` prefixes into the
/// variables they are assigned to and collecting endpoint declarations.
fn collect_minimal_routes<'a>(
    node: Node<'a>,
    source: &str,
    groups: &mut BTreeMap<String, String>,
    routes: &mut Vec<RouteHit<'a>>,
    rel: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if node.kind() == "invocation_expression"
        && let Some(call) = map_call(node, source)
    {
        match call.http_method {
            "" => {
                // `var group = app.MapGroup("/prefix")`: remember the composed
                // prefix under the assigned variable name.
                if let Some(variable) = enclosing_declarator_name(node.parent(), source) {
                    let prefix = first_literal_argument(node, source).unwrap_or_default();
                    let base = groups
                        .get(call.receiver.as_str())
                        .cloned()
                        .unwrap_or_default();
                    groups.insert(variable, join_paths(&base, &prefix));
                }
            }
            http_method => {
                let path = match first_literal_argument(node, source) {
                    Some(path) => path,
                    None => {
                        diagnostics.push(Diagnostic::warning(
                            "CHARTE_RS_ASPNET_DYNAMIC_ROUTE",
                            "minimal API route template is not a string literal; \
                                 the endpoint is skipped"
                                .to_string(),
                            Some(ADAPTER_ID.to_string()),
                            Some(SourceSpan::from_node(rel, node, "aspnet_dynamic_route")),
                        ));
                        return;
                    }
                };
                let handler_arg = arguments(node).nth(1).and_then(argument_expression);
                routes.push(RouteHit {
                    method: http_method,
                    path,
                    decl_node: node,
                    handler_arg,
                });
            }
        }
        // Do not descend into map/group invocations.
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_minimal_routes(child, source, groups, routes, rel, diagnostics);
    }
}

/// Recognizes `receiver.MapXxx(...)` calls where `MapXxx` is a known minimal
/// API method (`http_method` is `""` for `MapGroup`). Returns `None` otherwise.
fn map_call(invocation: Node<'_>, source: &str) -> Option<MapCall> {
    let function = invocation.child_by_field_name("function")?;
    if function.kind() != "member_access_expression" {
        return None;
    }
    let name_node = function.child_by_field_name("name")?;
    let name = node_text(source, name_node);
    let receiver = function.child_by_field_name("expression")?;
    if name == "MapGroup" {
        return Some(MapCall {
            http_method: "",
            receiver: node_text(source, receiver).trim().to_string(),
        });
    }
    MAP_METHODS
        .iter()
        .find(|(method_name, _)| *method_name == name)
        .map(|(_, http_method)| MapCall {
            http_method,
            receiver: node_text(source, receiver).trim().to_string(),
        })
}

struct MapCall {
    http_method: &'static str,
    receiver: String,
}

/// Name of the variable an initializer expression is assigned to, when the
/// ancestor chain runs through `variable_declarator <- variable_declaration`.
fn enclosing_declarator_name(mut current: Option<Node<'_>>, source: &str) -> Option<String> {
    while let Some(node) = current {
        if node.kind() == "variable_declarator" {
            return node
                .child_by_field_name("name")
                .map(|name| node_text(source, name).to_string());
        }
        current = node.parent();
    }
    None
}

fn arguments<'a>(invocation: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    let items: Vec<Node<'a>> = invocation
        .child_by_field_name("arguments")
        .map(|list| list.named_children(&mut list.walk()).collect())
        .unwrap_or_default();
    items.into_iter()
}
/// The expression carried by an `argument` node (this grammar exposes it as a
/// plain named child, not a field).
fn argument_expression(argument: Node<'_>) -> Option<Node<'_>> {
    argument.named_children(&mut argument.walk()).next()
}

fn first_literal_argument(invocation: Node<'_>, source: &str) -> Option<String> {
    let argument = arguments(invocation).next()?;
    let expression = argument_expression(argument)?;
    literal_string(expression, source)
}

fn literal_string(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "string_literal" {
        return None;
    }
    Some(node_text(source, node).trim_matches('"').to_string())
}

#[allow(clippy::too_many_arguments)]
fn emit_minimal_route(
    route: RouteHit<'_>,
    file: &ParsedFile,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;
    let path = finalize_path(&route.path);
    let handler = anonymous_handler_name(route.method, &path);

    let route_id = allocator.next_id("route");
    facts.push(ExtractionFact::Route(RouteFact {
        schema_version: SCHEMA_VERSION,
        id: route_id.clone(),
        adapter_id: ADAPTER_ID.to_string(),
        method: route.method.to_string(),
        path: path.clone(),
        handler: handler.clone(),
        confidence: Confidence::Exact,
        source_span: SourceSpan::from_node(rel, route.decl_node, "aspnet_minimal_map_method"),
        extraction_reason: "aspnet_minimal_map_method".to_string(),
    }));

    let Some(lambda) = route
        .handler_arg
        .filter(|node| node.kind() == "lambda_expression")
    else {
        return;
    };

    let placeholders = path_placeholders(&path);
    for parameter in lambda_parameters(lambda, source) {
        if parameter.type_text == "CancellationToken" {
            continue;
        }
        let location = if placeholders.iter().any(|n| n == &parameter.name) {
            ParameterLocation::Path
        } else if primitive_schema(&parameter.type_text).is_some() {
            ParameterLocation::Query
        } else {
            emit_request_body(
                &parameter,
                &route_id,
                &handler,
                rel,
                "aspnet_body_parameter",
                allocator,
                facts,
            );
            continue;
        };
        facts.push(ExtractionFact::Parameter(ParameterFact {
            schema_version: SCHEMA_VERSION,
            id: allocator.next_id("parameter"),
            adapter_id: ADAPTER_ID.to_string(),
            route_id: route_id.clone(),
            handler: handler.clone(),
            name: parameter.name.clone(),
            location,
            required: !parameter.nullable,
            schema: typed_schema(&parameter.type_text),
            confidence: Confidence::Inferred,
            source_span: SourceSpan::from_node(rel, parameter.node, "aspnet_lambda_parameter"),
            extraction_reason: "aspnet_lambda_parameter".to_string(),
        }));
    }

    if let Some(body) = lambda.child_by_field_name("body") {
        for call in result_calls(body, source, true) {
            emit_response(call, &route_id, &handler, rel, allocator, facts);
        }
    }
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

struct ParameterInfo<'a> {
    node: Node<'a>,
    name: String,
    type_text: String,
    nullable: bool,
}

fn lambda_parameters<'a>(lambda: Node<'a>, source: &str) -> Vec<ParameterInfo<'a>> {
    let Some(parameters) = lambda.child_by_field_name("parameters") else {
        return Vec::new();
    };
    parameters
        .named_children(&mut parameters.walk())
        .filter(|node| node.kind() == "parameter")
        .map(|node| parameter_info(node, source))
        .collect()
}

fn parameter_info<'a>(node: Node<'a>, source: &str) -> ParameterInfo<'a> {
    let type_node = node.child_by_field_name("type");
    let (type_text, nullable) = match type_node.filter(|node| node.kind() == "nullable_type") {
        Some(inner) => (
            inner
                .child_by_field_name("type")
                .map(|inner| node_text(source, inner).trim().to_string())
                .unwrap_or_default(),
            true,
        ),
        None => (
            type_node
                .map(|type_node| node_text(source, type_node).trim().to_string())
                .unwrap_or_default(),
            false,
        ),
    };
    ParameterInfo {
        name: node
            .child_by_field_name("name")
            .map(|name| node_text(source, name).to_string())
            .unwrap_or_default(),
        type_text,
        nullable,
        node,
    }
}

// ---------------------------------------------------------------------------
// Controllers
// ---------------------------------------------------------------------------

/// `[From*]` attribute names and the parameter location each selects.
const FROM_BINDINGS: &[(&str, ParameterLocation)] = &[
    ("FromRoute", ParameterLocation::Path),
    ("FromQuery", ParameterLocation::Query),
    ("FromHeader", ParameterLocation::Header),
    ("FromCookie", ParameterLocation::Cookie),
];

struct ControllerInfo<'a> {
    /// Class name with a trailing `Controller` suffix stripped (`UsersController` -> `Users`).
    display_name: String,
    /// Raw `[Route("...")]` template before token substitution.
    template: String,
    actions: Vec<ActionInfo<'a>>,
}

struct ActionInfo<'a> {
    method_node: Node<'a>,
    name: String,
    http_method: &'static str,
    /// Template of the winning verb attribute (`[HttpGet("{id}")]`) or plain `[Route]`.
    template: Option<String>,
}

const HTTP_VERBS: &[(&str, &str)] = &[
    ("HttpGet", "GET"),
    ("HttpPost", "POST"),
    ("HttpPut", "PUT"),
    ("HttpDelete", "DELETE"),
    ("HttpPatch", "PATCH"),
];

fn collect_controllers<'a>(root: Node<'a>, source: &str) -> Vec<ControllerInfo<'a>> {
    let mut controllers = Vec::new();
    collect_controllers_into(root, source, &mut controllers);
    controllers
}

fn collect_controllers_into<'a>(node: Node<'a>, source: &str, out: &mut Vec<ControllerInfo<'a>>) {
    if node.kind() == "class_declaration"
        && is_controller_base(node, source)
        && let Some(template) = attribute_template(node, source, "Route")
        && let Some(name) = node.child_by_field_name("name")
    {
        let class_name = node_text(source, name);
        let display_name = class_name.strip_suffix("Controller").unwrap_or(class_name);
        let body = node.child_by_field_name("body");
        let actions: Vec<ActionInfo> = body
            .map(|body| {
                let children: Vec<Node> = body.named_children(&mut body.walk()).collect();
                children
            })
            .unwrap_or_default()
            .into_iter()
            .filter_map(|child| action_info(child, source))
            .collect();
        out.push(ControllerInfo {
            display_name: display_name.to_string(),
            template,
            actions,
        });
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_controllers_into(child, source, out);
    }
}

fn is_controller_base(class: Node<'_>, source: &str) -> bool {
    class
        .named_children(&mut class.walk())
        .filter(|node| node.kind() == "base_list")
        .any(|base| {
            base.named_children(&mut base.walk()).any(|type_node| {
                matches!(
                    node_text(source, type_node).trim(),
                    "ControllerBase" | "Controller"
                )
            })
        })
}

fn action_info<'a>(method: Node<'a>, source: &str) -> Option<ActionInfo<'a>> {
    if method.kind() != "method_declaration" {
        return None;
    }
    let (attribute_name, http_method) = HTTP_VERBS
        .iter()
        .find(|(name, _)| has_named_attribute(method, source, name))?;

    // The action template comes from the verb attribute when present, falling
    // back to a plain `[Route]` on the method.
    let template = [attribute_name, "Route"]
        .into_iter()
        .find_map(|attribute| attribute_template(method, source, attribute));

    let name = method.child_by_field_name("name")?;
    Some(ActionInfo {
        method_node: method,
        name: node_text(source, name).to_string(),
        http_method,
        template,
    })
}

fn has_named_attribute(owner: Node<'_>, source: &str, name: &str) -> bool {
    attributes(owner).any(|attribute| {
        attribute
            .child_by_field_name("name")
            .is_some_and(|attr_name| attr_short_name(node_text(source, attr_name)) == name)
    })
}

fn attributes<'a>(owner: Node<'a>) -> impl Iterator<Item = Node<'a>> {
    let lists: Vec<Node<'a>> = owner
        .named_children(&mut owner.walk())
        .filter(|node| node.kind() == "attribute_list")
        .collect();
    lists
        .into_iter()
        .flat_map(|list| list.named_children(&mut list.walk()).collect::<Vec<_>>())
        .filter(|node| node.kind() == "attribute")
}

/// Last path segment of an attribute name (`Foo.BarAttribute` -> `Bar`).
fn attr_short_name(name: &str) -> &str {
    let trimmed = name.strip_suffix("Attribute").unwrap_or(name);
    trimmed.rsplit('.').next().unwrap_or(trimmed)
}

/// Literal template argument of the named attribute on `owner`, if present.
fn attribute_template(owner: Node<'_>, source: &str, name: &str) -> Option<String> {
    let attribute = attributes(owner).find(|attribute| {
        attribute
            .child_by_field_name("name")
            .is_some_and(|attr_name| attr_short_name(node_text(source, attr_name)) == name)
    })?;
    // `attribute` exposes its argument list as a plain named child, not a field.
    let arguments = attribute
        .named_children(&mut attribute.walk())
        .find(|child| child.kind() == "attribute_argument_list")?;
    arguments
        .named_children(&mut arguments.walk())
        .find_map(|argument| {
            argument_expression(argument).and_then(|expression| literal_string(expression, source))
        })
}

fn emit_controller(
    controller: ControllerInfo<'_>,
    file: &ParsedFile,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    let source = &file.source;

    for action in &controller.actions {
        let class_prefix =
            resolve_tokens(&controller.template, &controller.display_name, &action.name);
        let joined = match action.template.as_deref() {
            Some(template) => join_paths(
                &class_prefix,
                &resolve_tokens(template, &controller.display_name, &action.name),
            ),
            None => class_prefix,
        };
        let path = finalize_path(&joined);

        let handler = action.name.clone();
        let route_id = allocator.next_id("route");
        facts.push(ExtractionFact::Route(RouteFact {
            schema_version: SCHEMA_VERSION,
            id: route_id.clone(),
            adapter_id: ADAPTER_ID.to_string(),
            method: action.http_method.to_string(),
            path: path.clone(),
            handler: handler.clone(),
            confidence: Confidence::Exact,
            source_span: SourceSpan::from_node(
                rel,
                action.method_node,
                "aspnet_controller_http_attribute",
            ),
            extraction_reason: "aspnet_controller_http_attribute".to_string(),
        }));

        let placeholders = path_placeholders(&path);
        let parameters: Vec<Node> = action
            .method_node
            .child_by_field_name("parameters")
            .map(|parameters| {
                parameters
                    .named_children(&mut parameters.walk())
                    .filter(|node| node.kind() == "parameter")
                    .collect()
            })
            .unwrap_or_default();

        for parameter in parameters {
            let info = parameter_info(parameter, source);
            if info.type_text == "CancellationToken" {
                continue;
            }
            let binding = explicit_binding(parameter, source);
            let from_body = binding
                .as_ref()
                .is_some_and(|(_, reason)| *reason == REASON_FROM_BODY);
            let location = match binding.as_ref().map(|(location, _)| location.clone()) {
                Some(location) if !from_body => location,
                _ if placeholders.iter().any(|n| n == &info.name) => ParameterLocation::Path,
                _ if primitive_schema(&info.type_text).is_some() => ParameterLocation::Query,
                // No explicit binding and no simple type: ASP.NET binds complex
                // types from the request body.
                _ => {
                    emit_request_body(
                        &info,
                        &route_id,
                        &handler,
                        rel,
                        if from_body {
                            REASON_FROM_BODY
                        } else {
                            "aspnet_inferred_body"
                        },
                        allocator,
                        facts,
                    );
                    continue;
                }
            };
            let reason = binding_reason(binding);
            facts.push(ExtractionFact::Parameter(ParameterFact {
                schema_version: SCHEMA_VERSION,
                id: allocator.next_id("parameter"),
                adapter_id: ADAPTER_ID.to_string(),
                route_id: route_id.clone(),
                handler: handler.clone(),
                name: info.name.clone(),
                location,
                required: !info.nullable,
                schema: typed_schema(&info.type_text),
                confidence: Confidence::Inferred,
                source_span: SourceSpan::from_node(rel, info.node, reason),
                extraction_reason: reason.to_string(),
            }));
        }
        // The `body` field covers both `block` and `arrow_expression_clause`.
        if let Some(body) = action.method_node.child_by_field_name("body") {
            for call in result_calls(body, source, false) {
                emit_response(call, &route_id, &handler, rel, allocator, facts);
            }
        }
    }
}

/// Extraction reason shared by every explicit `[From*]` binding except `[FromBody]`.
const REASON_BINDING: &str = "aspnet_explicit_binding";
const REASON_FROM_BODY: &str = "aspnet_from_body";

/// Explicit `[FromRoute]`/`[FromQuery]`/`[FromHeader]`/`[FromCookie]`/
/// `[FromBody]` binding on a controller action parameter.
fn explicit_binding(
    parameter: Node<'_>,
    source: &str,
) -> Option<(ParameterLocation, &'static str)> {
    attributes(parameter).find_map(|attribute| {
        let name = attribute.child_by_field_name("name")?;
        let short = attr_short_name(node_text(source, name));
        let location = FROM_BINDINGS
            .iter()
            .find(|(binding, _)| *binding == short)
            .map(|(_, location)| location.clone());
        match location {
            Some(location) => Some((location, REASON_BINDING)),
            None if short == "FromBody" => Some((ParameterLocation::Form, REASON_FROM_BODY)),
            None => None,
        }
    })
}

fn binding_reason(binding: Option<(ParameterLocation, &'static str)>) -> &'static str {
    binding
        .map(|(_, reason)| reason)
        .unwrap_or("aspnet_inferred_parameter")
}

// ---------------------------------------------------------------------------
// Result-call responses
// ---------------------------------------------------------------------------

struct ResultCall<'a> {
    status: &'static str,
    invocation: Node<'a>,
    has_payload: bool,
}

/// Collects `Results.Xxx(...)`/`TypedResults.Xxx(...)` calls inside minimal API
/// handlers and bare `Xxx(...)` helper calls inside controller actions, mapped
/// onto HTTP statuses.
fn result_calls<'a>(
    root: Node<'a>,
    source: &str,
    require_result_receiver: bool,
) -> Vec<ResultCall<'a>> {
    let mut calls = Vec::new();
    collect_result_calls(root, source, require_result_receiver, &mut calls);
    calls
}
fn collect_result_calls<'a>(
    node: Node<'a>,
    source: &str,
    require_result_receiver: bool,
    out: &mut Vec<ResultCall<'a>>,
) {
    if node.kind() == "invocation_expression"
        && let Some(status) = invocation_status(node, source, require_result_receiver)
    {
        out.push(ResultCall {
            status,
            invocation: node,
            has_payload: arguments(node).next().is_some(),
        });
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_result_calls(child, source, require_result_receiver, out);
    }
}

fn invocation_status(
    invocation: Node<'_>,
    source: &str,
    require_result_receiver: bool,
) -> Option<&'static str> {
    let function = invocation.child_by_field_name("function")?;
    let (name, receiver): (&str, Option<&str>) = if function.kind() == "member_access_expression" {
        (
            node_text(source, function.child_by_field_name("name")?).trim(),
            Some(node_text(
                source,
                function.child_by_field_name("expression")?,
            )),
        )
    } else if function.kind() == "identifier" {
        (node_text(source, function).trim(), None)
    } else {
        return None;
    };

    match receiver {
        Some(receiver)
            if RESULT_RECEIVERS
                .iter()
                .any(|allowed| *allowed == receiver.trim()) => {}
        Some(_) => return None,
        // Bare helper calls are only accepted inside controller actions.
        None if require_result_receiver => return None,
        None => {}
    }

    RESULT_STATES
        .iter()
        .find(|(state, _)| *state == name)
        .map(|(_, status)| *status)
}

fn emit_response(
    call: ResultCall<'_>,
    route_id: &str,
    handler: &str,
    rel: &str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    facts.push(ExtractionFact::Response(ResponseFact {
        schema_version: SCHEMA_VERSION,
        id: allocator.next_id("response"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        handler: handler.to_string(),
        status: call.status.to_string(),
        description: String::new(),
        media_type: call.has_payload.then(|| "application/json".to_string()),
        schema: SchemaRefFact::Unknown,
        headers: Vec::new(),
        confidence: Confidence::Inferred,
        source_span: SourceSpan::from_node(rel, call.invocation, "aspnet_result_call"),
        extraction_reason: "aspnet_result_call".to_string(),
    }));
}

fn emit_request_body(
    parameter: &ParameterInfo<'_>,
    route_id: &str,
    handler: &str,
    rel: &str,
    reason: &'static str,
    allocator: &mut FactIdAllocator,
    facts: &mut Vec<ExtractionFact>,
) {
    facts.push(ExtractionFact::RequestBody(RequestBodyFact {
        schema_version: SCHEMA_VERSION,
        id: allocator.next_id("request-body"),
        adapter_id: ADAPTER_ID.to_string(),
        route_id: route_id.to_string(),
        handler: handler.to_string(),
        media_type: "application/json".to_string(),
        schema: complex_type_schema(&parameter.type_text),
        required: true,
        confidence: Confidence::Inferred,
        source_span: SourceSpan::from_node(rel, parameter.node, reason),
        extraction_reason: reason.to_string(),
    }));
}

// ---------------------------------------------------------------------------
// Type helpers
// ---------------------------------------------------------------------------

/// Inline primitive OpenAPI schema for simple C# types, `None` for anything else.
fn primitive_schema(type_text: &str) -> Option<SchemaRefFact> {
    let (name, format) = match type_text {
        "string" | "char" => ("string", None),
        "Guid" => ("string", Some("uuid")),
        "DateTime" | "DateTimeOffset" => ("string", Some("date-time")),
        "DateOnly" => ("string", Some("date")),
        "TimeOnly" => ("string", Some("time")),
        "bool" | "Boolean" => ("boolean", None),
        "int" | "Int32" | "uint" | "UInt32" | "short" | "Int16" | "ushort" | "UInt16" | "byte"
        | "sbyte" => ("integer", None),
        "long" | "Int64" | "ulong" | "UInt64" => ("integer", Some("int64")),
        "float" | "Single" | "double" | "Double" | "decimal" | "Decimal" => ("number", None),
        _ => return None,
    };
    Some(SchemaRefFact::Inline {
        schema: SchemaFactShape::Primitive {
            name: name.to_string(),
            format: format.map(str::to_string),
        },
    })
}

/// Schema for a parameter type: inline primitive, or `$ref` for complex types.
fn typed_schema(type_text: &str) -> SchemaRefFact {
    primitive_schema(type_text).unwrap_or_else(|| complex_type_schema(type_text))
}

fn complex_type_schema(type_text: &str) -> SchemaRefFact {
    match type_text {
        "" | "object" | "dynamic" => SchemaRefFact::Unknown,
        _ => SchemaRefFact::Ref {
            name: type_text.to_string(),
        },
    }
}

/// `{name}` / `{name:constraint}` placeholders of a route template.
fn path_placeholders(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        let token = &rest[start + 1..start + end];
        let name = token.split(':').next().unwrap_or(token).trim();
        if !name.is_empty() {
            names.push(name.to_string());
        }
        rest = &rest[start + end + 1..];
    }
    names
}
/// Normalizes a composed route template: strips ASP.NET route constraints
/// (`{id:int}` becomes `{id}`) and guarantees a leading slash.
fn finalize_path(path: &str) -> String {
    let mut normalized = String::with_capacity(path.len() + 1);
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        match rest[start..].find('}') {
            Some(end) => {
                normalized.push_str(&rest[..start]);
                let token = &rest[start + 1..start + end];
                let name = token.split(':').next().unwrap_or(token).trim();
                normalized.push('{');
                normalized.push_str(name);
                normalized.push('}');
                rest = &rest[start + end + 1..];
            }
            None => break,
        }
    }
    normalized.push_str(rest);
    if normalized.is_empty() {
        return "/".to_string();
    }
    if normalized.starts_with('/') {
        normalized
    } else {
        format!("/{normalized}")
    }
}
/// Replaces ASP.NET route tokens: `[controller]`, `[action]`.
fn resolve_tokens(template: &str, controller: &str, action: &str) -> String {
    template
        .replace("[controller]", controller)
        .replace("[action]", action)
}

fn join_paths(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    match (base.is_empty(), path.is_empty()) {
        (true, true) => "/".to_string(),
        (true, false) => format!("/{path}"),
        (false, true) => base.to_string(),
        (false, false) => format!("{base}/{path}"),
    }
}

/// Synthetic handler name for anonymous handlers, derived from method + path.
fn anonymous_handler_name(method: &str, raw_path: &str) -> String {
    let cleaned: Vec<&str> = raw_path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    format!("{}_{}", method, cleaned.join("_")).to_lowercase()
}
