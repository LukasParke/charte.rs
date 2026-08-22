//! check command: reconciles the OpenAPI extracted from source code against a
//! hand-written spec, reporting routes only in code, routes only in the spec,
//! and per-field drift where both sides describe the same operation.
//!
//! The report is informational: the command always exits 0.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

use crate::commands::Outcome;
use crate::config::OutputFormat;
use crate::facts::ParameterLocation;
use crate::{generate, render::yaml::to_yaml_string};

#[derive(Debug, clap::Args)]
pub struct CheckArgs {
    pub repo: PathBuf,
    /// Hand-written spec to reconcile against.
    #[arg(long)]
    pub against: PathBuf,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,
}

/// One route that exists on exactly one side of the reconciliation.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RouteRef {
    pub method: String,
    pub path: String,
}

/// A single field-level disagreement between spec and code.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DriftEntry {
    pub path: String,
    pub method: String,
    /// Differing field, e.g. `parameter.limit.query`, `response.404`, or
    /// `security.bearerAuth`.
    pub field: String,
    /// What the hand-written spec says.
    pub expected: String,
    /// What the extracted source truth says.
    pub actual: String,
}

#[derive(Debug, Serialize)]
pub struct ReconciliationReport {
    /// Routes present in code but missing from the spec.
    pub code_only: Vec<RouteRef>,
    /// Routes documented in the spec but not found in code.
    pub spec_only: Vec<RouteRef>,
    /// Routes on both sides whose parameters, responses, or security differ.
    pub drift: Vec<DriftEntry>,
}

/// HTTP methods recognized in the spec; anything else under a path is treated
/// as metadata (e.g. OpenAPI-style `parameters` / `summary` keys).
const SPEC_METHODS: [&str; 8] = [
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

pub fn run(args: &CheckArgs) -> std::io::Result<Outcome> {
    let generation = generate(&args.repo).map_err(|err| std::io::Error::other(err.to_string()))?;

    let code_routes: Vec<CodeRoute> = generation
        .document
        .operations
        .iter()
        .map(|operation| CodeRoute {
            method: operation.method.to_ascii_lowercase(),
            path: normalize_path(&operation.path),
            parameters: operation
                .parameters
                .iter()
                .map(|parameter| (parameter.name.clone(), location_name(&parameter.location)))
                .collect(),
            responses: operation
                .responses
                .iter()
                .map(|r| r.status.clone())
                .collect(),
            security: operation
                .security
                .iter()
                .map(|requirement| requirement.scheme_name.clone())
                .collect(),
        })
        .collect();

    let spec_text = fs::read_to_string(&args.against)?;
    let spec: Value = parse_spec(&spec_text, &args.against)?;
    let spec_routes = extract_spec_routes(&spec);

    let report = reconcile(&code_routes, &spec_routes);
    print_report(&report, args.format)?;
    Ok(Outcome::Ok)
}

fn print_report(report: &ReconciliationReport, format: OutputFormat) -> std::io::Result<()> {
    match format {
        OutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(report)?);
        }
        OutputFormat::Yaml => {
            let value = serde_json::to_value(report)?;
            print!("{}", to_yaml_string(&value));
        }
    }
    Ok(())
}

fn parse_spec(text: &str, path: &std::path::Path) -> std::io::Result<Value> {
    let parsed = match path.extension().and_then(|ext| ext.to_str()) {
        Some("json") => serde_json::from_str(text).map_err(|err| err.to_string()),
        _ => yaml_serde::from_str(text).map_err(|err| err.to_string()),
    };
    parsed.map_err(|err| {
        std::io::Error::other(format!("failed to parse spec {}: {err}", path.display()))
    })
}

// ---------------------------------------------------------------------------
// Spec extraction
// ---------------------------------------------------------------------------

/// A route as described by the hand-written spec.
#[derive(Debug)]
struct SpecRoute {
    method: String,
    path: String,
    parameters: BTreeSet<(String, String)>,
    responses: BTreeSet<String>,
    security: BTreeSet<String>,
}

/// Accepts an OpenAPI-shaped document (`paths:` mapping) or a bare top-level
/// mapping of path -> method -> details.
fn extract_spec_routes(spec: &Value) -> Vec<SpecRoute> {
    let top = match spec.as_object() {
        Some(object) => object,
        None => return Vec::new(),
    };
    let paths = match top.get("paths").and_then(Value::as_object) {
        Some(paths) => paths,
        None => top,
    };

    let mut routes = Vec::new();
    for (path, methods) in paths {
        let methods = match methods.as_object() {
            Some(methods) => methods,
            None => continue,
        };
        for (method, details) in methods {
            let method = method.to_ascii_lowercase();
            if !SPEC_METHODS.contains(&method.as_str()) {
                continue;
            }
            routes.push(SpecRoute {
                path: normalize_path(path),
                method,
                parameters: spec_parameters(details),
                responses: spec_responses(details),
                security: spec_security(details),
            });
        }
    }
    routes
}

fn spec_parameters(operation: &Value) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Some(parameters) = operation.get("parameters").and_then(Value::as_array) else {
        return out;
    };
    for parameter in parameters {
        let Some(name) = parameter.get("name").and_then(Value::as_str) else {
            continue;
        };
        let location = parameter
            .get("in")
            .or_else(|| parameter.get("location"))
            .and_then(Value::as_str)
            .unwrap_or("query");
        out.insert((name.to_string(), location.to_ascii_lowercase()));
    }
    out
}

fn spec_responses(operation: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        for status in responses.keys() {
            out.insert(status.clone());
        }
    } else if let Some(responses) = operation.get("responses").and_then(Value::as_array) {
        for response in responses {
            match response {
                Value::String(status) => {
                    out.insert(status.clone());
                }
                Value::Object(map) => {
                    if let Some(status) = map.get("status") {
                        out.insert(value_to_status(status));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn value_to_status(value: &Value) -> String {
    match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn spec_security(operation: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(security) = operation.get("security").and_then(Value::as_array) else {
        return out;
    };
    for requirement in security {
        match requirement {
            Value::String(scheme) => {
                out.insert(scheme.clone());
            }
            Value::Object(map) => {
                for scheme in map.keys() {
                    out.insert(scheme.clone());
                }
            }
            _ => {}
        }
    }
    out
}

fn location_name(location: &ParameterLocation) -> String {
    match location {
        ParameterLocation::Path => "path",
        ParameterLocation::Query => "query",
        ParameterLocation::Header => "header",
        ParameterLocation::Cookie => "cookie",
        ParameterLocation::Form => "form",
    }
    .to_string()
}

/// Normalizes a route template so both sides compare equal: we strip a
/// redundant trailing slash (except root).
fn normalize_path(path: &str) -> String {
    if path.len() > 1 {
        path.trim_end_matches('/').to_string()
    } else {
        path.to_string()
    }
}

// ---------------------------------------------------------------------------
// Reconciliation core
// ---------------------------------------------------------------------------

/// A route as extracted from source code.
#[derive(Debug)]
struct CodeRoute {
    method: String,
    path: String,
    parameters: BTreeSet<(String, String)>,
    responses: BTreeSet<String>,
    security: BTreeSet<String>,
}

impl CodeRoute {
    fn key(&self) -> (String, String) {
        (self.method.to_ascii_lowercase(), normalize_path(&self.path))
    }
}

fn reconcile(code_routes: &[CodeRoute], spec_routes: &[SpecRoute]) -> ReconciliationReport {
    let mut code_by_key: BTreeMap<(String, String), &CodeRoute> = BTreeMap::new();
    for route in code_routes {
        code_by_key.insert(route.key(), route);
    }
    let mut spec_by_key: BTreeMap<(String, String), &SpecRoute> = BTreeMap::new();
    for route in spec_routes {
        spec_by_key.insert(
            (
                route.method.to_ascii_lowercase(),
                normalize_path(&route.path),
            ),
            route,
        );
    }

    let mut code_only: Vec<RouteRef> = code_by_key
        .keys()
        .filter(|key| !spec_by_key.contains_key(*key))
        .map(|(method, path)| RouteRef {
            method: (*method).to_string(),
            path: (*path).to_string(),
        })
        .collect();
    code_only.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));

    let mut spec_only: Vec<RouteRef> = spec_by_key
        .keys()
        .filter(|key| !code_by_key.contains_key(*key))
        .map(|(method, path)| RouteRef {
            method: (*method).to_string(),
            path: (*path).to_string(),
        })
        .collect();
    spec_only.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));

    let mut drift = Vec::new();
    for ((method, path), code) in &code_by_key {
        let Some(spec) = spec_by_key.get(&(method.clone(), path.clone())) else {
            continue;
        };
        drift.extend(compare_operation(path, method, spec, code));
    }
    drift.sort();

    ReconciliationReport {
        code_only,
        spec_only,
        drift,
    }
}

fn compare_operation(
    path: &str,
    method: &str,
    spec: &SpecRoute,
    code: &CodeRoute,
) -> Vec<DriftEntry> {
    let mut drift = Vec::new();

    for (name, location) in &spec.parameters {
        if !code.parameters.contains(&(name.clone(), location.clone())) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("parameter.{name}.{location}"),
                expected: "present".to_string(),
                actual: "missing".to_string(),
            });
        }
    }
    for (name, location) in &code.parameters {
        if !spec.parameters.contains(&(name.clone(), location.clone())) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("parameter.{name}.{location}"),
                expected: "absent".to_string(),
                actual: "present".to_string(),
            });
        }
    }

    for status in &spec.responses {
        if !code.responses.contains(status) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("response.{status}"),
                expected: "documented".to_string(),
                actual: "missing".to_string(),
            });
        }
    }
    for status in &code.responses {
        if !spec.responses.contains(status) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("response.{status}"),
                expected: "not documented".to_string(),
                actual: "returned".to_string(),
            });
        }
    }

    for scheme in &spec.security {
        if !code.security.contains(scheme) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("security.{scheme}"),
                expected: "required".to_string(),
                actual: "missing".to_string(),
            });
        }
    }
    for scheme in &code.security {
        if !spec.security.contains(scheme) {
            drift.push(DriftEntry {
                path: path.to_string(),
                method: method.to_string(),
                field: format!("security.{scheme}"),
                expected: "not required".to_string(),
                actual: "required".to_string(),
            });
        }
    }

    drift
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn code_route(method: &str, path: &str) -> CodeRoute {
        CodeRoute {
            method: method.to_string(),
            path: path.to_string(),
            parameters: BTreeSet::new(),
            responses: BTreeSet::new(),
            security: BTreeSet::new(),
        }
    }

    fn spec_route(method: &str, path: &str) -> SpecRoute {
        SpecRoute {
            method: method.to_string(),
            path: path.to_string(),
            parameters: BTreeSet::new(),
            responses: BTreeSet::new(),
            security: BTreeSet::new(),
        }
    }

    #[test]
    fn detects_code_only_route() {
        let code = vec![
            code_route("get", "/users"),
            code_route("delete", "/users/{id}"),
        ];
        let spec = vec![spec_route("get", "/users")];
        let report = reconcile(&code, &spec);
        assert!(report.spec_only.is_empty());
        assert_eq!(
            report.code_only,
            vec![RouteRef {
                method: "delete".to_string(),
                path: "/users/{id}".to_string()
            }]
        );
    }

    #[test]
    fn detects_spec_only_route() {
        let code = vec![code_route("post", "/users")];
        let spec = vec![
            spec_route("post", "/users"),
            spec_route("get", "/users/{id}"),
        ];
        let report = reconcile(&code, &spec);
        assert!(report.code_only.is_empty());
        assert_eq!(report.spec_only.len(), 1);
        assert_eq!(report.spec_only[0].method, "get");
        assert_eq!(report.spec_only[0].path, "/users/{id}");
    }

    #[test]
    fn detects_parameter_drift_in_both_directions() {
        let mut code = code_route("get", "/users");
        code.parameters
            .insert(("limit".to_string(), "query".to_string()));
        code.parameters
            .insert(("verbose".to_string(), "query".to_string()));

        let mut spec = spec_route("get", "/users");
        spec.parameters
            .insert(("limit".to_string(), "query".to_string()));
        spec.parameters
            .insert(("offset".to_string(), "query".to_string()));

        let report = reconcile(&[code], &[spec]);
        assert!(report.code_only.is_empty() && report.spec_only.is_empty());
        assert_eq!(report.drift.len(), 2);

        let offset = report
            .drift
            .iter()
            .find(|entry| entry.field == "parameter.offset.query")
            .expect("offset drift");
        assert_eq!(offset.expected, "present");
        assert_eq!(offset.actual, "missing");

        let verbose = report
            .drift
            .iter()
            .find(|entry| entry.field == "parameter.verbose.query")
            .expect("verbose drift");
        assert_eq!(verbose.expected, "absent");
        assert_eq!(verbose.actual, "present");
    }

    #[test]
    fn clean_match_produces_empty_report() {
        let mut code = code_route("get", "/users/{id}");
        code.parameters
            .insert(("id".to_string(), "path".to_string()));
        code.responses.insert("200".to_string());
        code.security.insert("bearerAuth".to_string());

        let mut spec = spec_route("GET", "/users/{id}/");
        spec.parameters
            .insert(("id".to_string(), "path".to_string()));
        spec.responses.insert("200".to_string());
        spec.security.insert("bearerAuth".to_string());

        let report = reconcile(&[code], &[spec]);
        assert!(report.code_only.is_empty());
        assert!(report.spec_only.is_empty());
        assert!(report.drift.is_empty());
    }

    #[test]
    fn detects_response_and_security_drift() {
        let mut code = code_route("post", "/users");
        code.responses.insert("201".to_string());
        code.responses.insert("400".to_string());
        code.security.insert("apiKey".to_string());

        let mut spec = spec_route("post", "/users");
        spec.responses.insert("201".to_string());
        spec.responses.insert("409".to_string());
        spec.security.insert("bearerAuth".to_string());

        let report = reconcile(&[code], &[spec]);
        let fields: Vec<&str> = report.drift.iter().map(|d| d.field.as_str()).collect();
        assert_eq!(
            fields,
            vec![
                "response.400",
                "response.409",
                "security.apiKey",
                "security.bearerAuth"
            ]
        );
    }

    #[test]
    fn extracts_openapi_style_spec_document() {
        let spec = json!({
            "openapi": "3.1.0",
            "paths": {
                "/users": {
                    "summary": "Users collection",
                    "get": {
                        "parameters": [
                            {"name": "limit", "in": "query"},
                            {"name": "X-Trace", "in": "header"}
                        ],
                        "responses": {"200": {"description": "ok"}}
                    },
                    "post": {"security": [{"bearerAuth": []}], "responses": {"201": {}}}
                }
            }
        });

        let routes = extract_spec_routes(&spec);
        assert_eq!(routes.len(), 2);

        let get = routes.iter().find(|r| r.method == "get").unwrap();
        assert_eq!(get.parameters.len(), 2);
        assert!(
            get.parameters
                .contains(&("x-trace".to_string(), "header".to_string()))
                || get
                    .parameters
                    .contains(&("X-Trace".to_string(), "header".to_string()))
        );
        assert_eq!(get.responses, BTreeSet::from(["200".to_string()]));

        let post = routes.iter().find(|r| r.method == "post").unwrap();
        assert_eq!(post.security, BTreeSet::from(["bearerAuth".to_string()]));
    }

    #[test]
    fn extracts_flat_top_level_spec_mapping() {
        let spec = json!({
            "/health": {"get": {}},
            "/items": {"delete": {"responses": ["204", "404"]}}
        });
        let routes = extract_spec_routes(&spec);
        assert_eq!(routes.len(), 2);

        let delete = routes.iter().find(|r| r.method == "delete").unwrap();
        assert_eq!(
            delete.responses,
            BTreeSet::from(["204".to_string(), "404".to_string()])
        );
    }

    #[test]
    fn normalizes_trailing_slash_and_case_for_matching() {
        let code = vec![code_route("GET", "/users/")];
        let spec = vec![spec_route("get", "/users")];
        let report = reconcile(&code, &spec);
        assert!(report.code_only.is_empty());
        assert!(report.spec_only.is_empty());
        assert!(report.drift.is_empty());
    }
}
