use super::gin::{
    Dialect, ExtractionContext, http_error_statuses, http_redirect_statuses, package_for_function,
    push_parameter, push_response, schema_ref_for_expression, status_expression, string_args_after,
    string_schema_ref, write_header_statuses,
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

pub struct EchoAdapter;

static ECHO: Dialect = Dialect {
    id: "go/echo",
    code: "ECHO",
    short: "echo",
    import_marker: "github.com/labstack/echo",
    constructors: &[("echo", "New")],
    route_methods: &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"],
    middleware_calls: &["Use", "Pre"],
    group_call: "Group",
    uses_net_http: true,
    middleware_handoff: "next(",
    handler_index: 1,
    handler_last: false,
    extract_handler_parameters: extract_echo_handler_parameters,
    extract_request_body: extract_echo_request_body,
    extract_responses: extract_echo_responses,
    response_headers: echo_response_headers,
};

impl EchoAdapter {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self
    }

    /// True when a Go source file imports the framework.
    pub fn matches(&self, source: &str) -> bool {
        source.contains(ECHO.import_marker)
    }

    pub fn extract(
        &self,
        parsed: &ParsedGoFile,
        go_index: &GoIndex,
        facts: &mut Vec<ExtractionFact>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let mut context = ExtractionContext::new(parsed, facts.len(), &ECHO);
        super::gin::visit_for_dialect(parsed, &mut context);
        super::gin::collect_handler_docs(parsed, &mut context);
        super::gin::emit_routes(&mut context);
        super::gin::extract_handler_facts(&mut context, go_index);
        facts.extend(context.facts);
        diagnostics.extend(context.diagnostics);
    }
}

fn extract_echo_handler_parameters(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
) {
    let source = &function.source;
    for name in string_args_after(source, ".QueryParam(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Query,
            false,
            "echo_query_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Param(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Path,
            true,
            "echo_path_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Request().Header.Get(")
        .into_iter()
        .chain(string_args_after(source, ".Request.Header.Get("))
    {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Header,
            false,
            "echo_header_parameter_usage",
        );
    }
    for name in string_args_after(source, ".Cookie(") {
        push_parameter(
            context,
            route,
            function,
            name,
            ParameterLocation::Cookie,
            false,
            "echo_cookie_parameter_usage",
        );
    }
}

fn extract_echo_request_body(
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

    for target in super::gin::bind_targets(&function.source, &[".Bind("]) {
        let Some(go_type) = variable_types.get(&target) else {
            context.diagnostics.push(Diagnostic::warning(
                "CHARTE_RS_ECHO_UNRESOLVED_REQUEST_BODY_TARGET",
                format!("request body bind target `{target}` could not be resolved"),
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
            "echo_json_bind_request_body",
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
                                    extraction_reason: "echo_form_request_body_field".to_string(),
                                    ..function.source_span.clone()
                                },
                            },
                        )
                    })
                    .collect(),
            },
        },
        true,
        "echo_form_request_body",
    );
}

fn echo_response_headers(function: &FunctionDecl) -> Vec<ResponseHeaderFact> {
    let mut headers = Vec::new();
    for needle in [".Response().Header().Set(", ".Response().Header().Add("] {
        for (_, args) in super::gin::call_sites(&function.source, needle) {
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
                    extraction_reason: "echo_response_header".to_string(),
                    ..function.source_span.clone()
                },
            });
        }
    }
    headers.sort();
    headers.dedup_by(|left, right| left.name == right.name);
    headers
}

fn extract_echo_responses(
    context: &mut ExtractionContext<'_>,
    route: &RouteFact,
    function: &FunctionDecl,
    go_index: &GoIndex,
) {
    let package = package_for_function(go_index, function);
    let variable_types = super::gin::local_variable_types_for_function(function, go_index, package);
    let headers = echo_response_headers(function);
    let source = function.source.as_str();

    for status in write_header_statuses(source) {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            None,
            SchemaRefFact::Unknown,
            headers.clone(),
            "echo_write_header_response",
        );
    }
    for status in http_error_statuses(source) {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            Some("text/plain".to_string()),
            string_schema_ref(),
            Vec::new(),
            "echo_http_error_response",
        );
    }
    for (status, location) in http_redirect_statuses(source) {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            None,
            SchemaRefFact::Unknown,
            vec![ResponseHeaderFact {
                name: "Location".to_string(),
                value: location,
                source_span: SourceSpan {
                    extraction_reason: "echo_http_redirect_location_header".to_string(),
                    ..function.source_span.clone()
                },
            }],
            "echo_http_redirect_response",
        );
    }

    // Echo's default error handler serializes `echo.NewHTTPError` as JSON.
    for (_, args) in super::gin::call_sites(source, ".NewHTTPError(") {
        let parts = super::gin::split_top_level_args(&args);
        let Some(status) = parts.first().and_then(|arg| status_expression(arg)) else {
            continue;
        };
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            Some("application/json".to_string()),
            string_schema_ref(),
            headers.clone(),
            "echo_http_error_response",
        );
    }

    for (_, args) in super::gin::call_sites(source, ".JSON(") {
        let parts = super::gin::split_top_level_args(&args);
        let Some(status) = parts.first().and_then(|arg| status_expression(arg)) else {
            continue;
        };
        let Some(object) = parts.get(1).cloned() else {
            continue;
        };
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
            "echo_json_response",
        );
    }

    for status in super::gin::call_args_after(source, ".NoContent(")
        .into_iter()
        .filter_map(|args| status_expression(&args))
    {
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            None,
            SchemaRefFact::Unknown,
            headers.clone(),
            "echo_no_content_response",
        );
    }

    for (_, args) in super::gin::call_sites(source, ".String(") {
        let parts = super::gin::split_top_level_args(&args);
        let Some(status) = parts.first().and_then(|arg| status_expression(arg)) else {
            continue;
        };
        push_response(
            context,
            route,
            function,
            status.clone(),
            super::gin::response_description(&status),
            Some("text/plain".to_string()),
            string_schema_ref(),
            headers.clone(),
            "echo_string_response",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_dialect_is_configured_for_uppercase_methods() {
        assert!(ECHO.route_methods.contains(&"GET"));
        assert!(!ECHO.route_methods.contains(&"Get"));
        assert_eq!(ECHO.handler_index, 1);
        assert!(!ECHO.handler_last);
    }
}
