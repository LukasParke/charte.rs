use super::gin::{
    Dialect, ExtractionContext, package_for_function, push_parameter, push_response,
    schema_ref_for_expression, status_expression, string_args_after, string_schema_ref,
};
use crate::{
    adapters::go::index::{FunctionDecl, GoIndex},
    diagnostics::Diagnostic,
    facts::{
        ExtractionFact, ParameterLocation, ResponseHeaderFact, RouteFact, SchemaFactShape,
        SchemaRefFact, SourceSpan,
    },
    parser::go::ParsedGoFile,
};

pub struct FiberAdapter;

static FIBER: Dialect = Dialect {
    id: "go/fiber",
    code: "FIBER",
    short: "fiber",
    import_marker: "github.com/gofiber/fiber",
    constructors: &[("fiber", "New")],
    route_methods: &["Get", "Post", "Put", "Patch", "Delete", "Head", "Options"],
    middleware_calls: &["Use"],
    group_call: "Group",
    uses_net_http: false,
    middleware_handoff: ".Next()",
    handler_index: 1,
    handler_last: false,
    extract_handler_parameters: extract_fiber_handler_parameters,
    extract_request_body: extract_fiber_request_body,
    extract_responses: extract_fiber_responses,
    response_headers: fiber_response_headers,
};

impl FiberAdapter {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    /// True when a Go source file imports the framework (matches both the v1
    /// `github.com/gofiber/fiber` and v2 `/v2` module paths).
    pub fn matches(&self, source: &str) -> bool {
        source.contains(FIBER.import_marker)
    }

    pub fn extract(
        &self,
        parsed: &ParsedGoFile,
        go_index: &GoIndex,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut context = ExtractionContext::new(parsed, facts.len(), &FIBER);
        super::gin::visit_for_dialect(parsed, &mut context);
        super::gin::collect_handler_docs(parsed, &mut context);
        super::gin::emit_routes(&mut context);
        super::gin::extract_handler_facts(&mut context, go_index);
        facts.extend(context.facts);
        diagnostics.extend(context.diagnostics);
    }
}

fn extract_fiber_handler_parameters(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
) {
    let source = &function.source;
    for name in string_args_after(source, ".Query(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Query,
            false,
            "fiber_query_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Params(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Path,
            true,
            "fiber_path_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Get(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Header,
            false,
            "fiber_header_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Cookies(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Cookie,
            false,
            "fiber_cookie_parameter_usage",
        );
    }
}

fn extract_fiber_request_body(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    go_index: &GoIndex,
) {
    let Some(package) = package_for_function(go_index, function) else {
        return;
    };
    let variable_types =
        super::gin::local_variable_types_for_function(function, go_index, Some(package));

    for target in super::gin::bind_targets(&function.source, &[".BodyParser("]) {
        let Some(go_type) = variable_types.get(&target) else {
            context.diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_FIBER_UNRESOLVED_REQUEST_BODY_TARGET",
                format!("request body parse target `{target}` could not be resolved"),
                Some(context.dialect.id.to_string()),
                Some(function.source_span.clone()),
            ));
            continue;
        };
        super::gin::push_request_body(
            context,
            route,
            function,
            "application/json".to_string(),
            super::gin::schema_ref_for_go_type(go_type, go_index, package),
            true,
            "fiber_json_body_parser_request_body",
        );
    }

    let fields = super::gin::form_body_fields(&function.source, &[".FormValue("], &[]);
    if fields.is_empty() {
        return;
    }
    super::gin::push_request_body(
        context,
        route,
        function,
        "application/x-www-form-urlencoded".to_string(),
        SchemaRefFact::Inline {
            schema: SchemaFactShape::Object {
                required: fields.iter().map(|(name, _)| name.clone()).collect(),
                properties: fields
                    .into_iter()
                    .map(|(name, schema)| {
                        (
                            name,
                            crate::facts::SchemaPropertyFact {
                                schema,
                                required: true,
                                source_span: SourceSpan {
                                    extraction_reason: "fiber_form_request_body_field".to_string(),
                                    ..function.source_span.clone()
                                },
                            },
                        )
                    })
                    .collect(),
            },
        },
        true,
        "fiber_form_request_body",
    );
}

fn fiber_response_headers(function: &FunctionDecl) -> Vec<ResponseHeaderFact> {
    let mut headers = Vec::new();
    for (_, args) in super::gin::call_sites(&function.source, ".Set(") {
        let parts = super::gin::split_top_level_args(&args);
        let Some(name) = parts
            .first()
            .and_then(|arg| super::gin::string_literal_arg(arg))
        else {
            continue;
        };
        let value = parts
            .get(1)
            .and_then(|arg| super::gin::string_literal_arg(arg));
        headers.push(ResponseHeaderFact {
            name,
            value,
            source_span: SourceSpan {
                extraction_reason: "fiber_response_header".to_string(),
                ..function.source_span.clone()
            },
        });
    }
    headers.sort();
    headers.dedup_by(|left, right| left.name == right.name);
    headers
}

/// Collects `c.JSON(object)`, `c.JSON(object, status)`, and chained
/// `c.Status(n).JSON(object)` calls.
fn fiber_json_calls(source: &str) -> Vec<(Option<String>, String)> {
    let mut calls = Vec::new();
    for (start, args) in super::gin::call_sites(source, ".JSON(") {
        let parts = super::gin::split_top_level_args(&args);
        match parts.as_slice() {
            [object] => {
                let status = super::gin::chained_status(&source[..start]);
                calls.push((status, object.clone()));
            }
            [object, status, ..] => {
                calls.push((status_expression(status), object.clone()));
            }
            _ => {}
        }
    }
    calls
}

/// Statuses from standalone `c.Status(n)` calls, excluding chained
/// `.Status(n).JSON(...)` occurrences (those carry their own status).
fn fiber_status_only_statuses(source: &str) -> Vec<String> {
    let mut statuses = Vec::new();
    for (start, args) in super::gin::call_sites(source, ".Status(") {
        let tail = &source[start + ".Status(".len() + args.len() + 1..];
        if tail.starts_with(".JSON(") {
            continue;
        }
        if let Some(status) = status_expression(&args) {
            statuses.push(status);
        }
    }
    statuses
}

fn extract_fiber_responses(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    go_index: &GoIndex,
) {
    let package = package_for_function(go_index, function);
    let variable_types = super::gin::local_variable_types_for_function(function, go_index, package);
    let headers = fiber_response_headers(function);
    let source = function.source.as_str();

    let explicit_statuses = fiber_status_only_statuses(source);
    let fallback_status = explicit_statuses
        .iter()
        .find(|status| status.as_str() != "204")
        .cloned()
        .unwrap_or_else(|| "200".to_string());
    for (status, object) in fiber_json_calls(source) {
        let status = status.unwrap_or_else(|| fallback_status.clone());
        let schema = package
            .and_then(|package| {
                schema_ref_for_expression(&object, &variable_types, go_index, package)
            })
            .unwrap_or(SchemaRefFact::Unknown);
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            Some("application/json".to_string()),
            schema,
            headers.clone(),
            "fiber_json_response",
        );
    }

    for status in explicit_statuses {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            None,
            SchemaRefFact::Unknown,
            headers.clone(),
            "fiber_status_response",
        );
    }

    for status in super::gin::call_args_after(source, ".SendStatus(")
        .into_iter()
        .filter_map(|args| status_expression(&args))
    {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            Some("text/plain".to_string()),
            string_schema_ref(),
            headers.clone(),
            "fiber_send_status_response",
        );
    }

    if super::gin::call_sites(source, ".SendString(")
        .iter()
        .any(|(_, args)| super::gin::string_literal_arg(args.trim()).is_some())
    {
        push_response(
            context,
            route,
            function,
            "200".to_string(),
            "OK".to_string(),
            Some("text/plain".to_string()),
            string_schema_ref(),
            headers,
            "fiber_send_string_response",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_fiber_json_call_shapes() {
        let source = "c.Status(400).JSON(fiber.Map{\"error\": \"bad\"})\nc.JSON(result, 201)";
        let calls = fiber_json_calls(source);

        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0.as_deref(), Some("400"));
        assert_eq!(calls[1].0.as_deref(), Some("201"));
    }

    #[test]
    fn fiber_dialect_uses_cased_method_names() {
        assert!(FIBER.route_methods.contains(&"Get"));
        assert!(!FIBER.route_methods.contains(&"GET"));
        assert!(!FIBER.uses_net_http);
    }
}
