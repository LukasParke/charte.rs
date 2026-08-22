//! lint command. Implementation owned by the lint workstream.
//!
//! Runs IR-native quality rules over the API surface extracted from the
//! target repository and reports findings per rule.

use std::collections::HashSet;
use std::io;
use std::path::PathBuf;

use serde::Serialize;

use crate::commands::{Outcome, print_json};
use crate::config::OutputFormat;
use crate::ir::{ApiDocument, Operation, SchemaRef};
use crate::render::yaml::to_yaml_string;

#[derive(Debug, clap::Args)]
pub struct LintArgs {
    pub repo: PathBuf,
    #[arg(long)]
    pub rules: Vec<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,
    /// Exit non-zero when errors are found.
    #[arg(long, action = clap::ArgAction::Set, default_value_t = true)]
    pub fail_on_error: bool,
}

/// How severe a finding is: `Error` findings gate the command under
/// `--fail-on-error`; `Warning` findings are advisory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// One lint violation, anchored to the operation it was detected on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub severity: Severity,
    pub path: String,
    pub method: String,
    pub message: String,
}

type CheckFn = fn(&ApiDocument) -> Vec<Finding>;

#[derive(Debug)]
struct Rule {
    name: &'static str,
    severity: Severity,
    check: CheckFn,
}

static RULES: &[Rule] = &[
    Rule {
        name: "operation-no-summary",
        severity: Severity::Warning,
        check: check_operation_no_summary,
    },
    Rule {
        name: "operation-no-tags",
        severity: Severity::Warning,
        check: check_operation_no_tags,
    },
    Rule {
        name: "parameter-no-schema",
        severity: Severity::Error,
        check: check_parameter_no_schema,
    },
    Rule {
        name: "response-no-schema",
        severity: Severity::Error,
        check: check_response_no_schema,
    },
    Rule {
        name: "operation-no-security",
        severity: Severity::Warning,
        check: check_operation_no_security,
    },
    Rule {
        name: "path-param-missing",
        severity: Severity::Error,
        check: check_path_param_missing,
    },
    Rule {
        name: "deprecated-in-use",
        severity: Severity::Warning,
        check: check_deprecated_in_use,
    },
];

/// Selects the rules to run. An empty selection means every built-in rule;
/// naming an unknown rule is an error so typos never silently pass.
fn select_rules(requested: &[String]) -> io::Result<Vec<&'static Rule>> {
    if requested.is_empty() {
        return Ok(RULES.iter().collect());
    }
    let known: HashSet<&str> = RULES.iter().map(|rule| rule.name).collect();
    for name in requested {
        if !known.contains(name.as_str()) {
            let available = RULES.iter().map(|rule| rule.name).collect::<Vec<_>>();
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "unknown lint rule `{name}`; available rules: {}",
                    available.join(", ")
                ),
            ));
        }
    }
    // Preserve ruleset order rather than caller order so output stays stable.
    Ok(RULES
        .iter()
        .filter(|rule| requested.iter().any(|name| name == rule.name))
        .collect())
}

fn finding(
    rule_name: &'static str,
    severity: Severity,
    op: &Operation,
    message: String,
) -> Finding {
    Finding {
        rule: rule_name,
        severity,
        path: op.path.clone(),
        method: op.method.to_ascii_uppercase(),
        message,
    }
}

fn check_operation_no_summary(doc: &ApiDocument) -> Vec<Finding> {
    doc.operations
        .iter()
        .filter(|op| op.description.is_none())
        .map(|op| {
            finding(
                RULES[0].name,
                RULES[0].severity,
                op,
                "operation has no description".into(),
            )
        })
        .collect()
}

fn check_operation_no_tags(doc: &ApiDocument) -> Vec<Finding> {
    doc.operations
        .iter()
        .filter(|op| op.tags.is_empty())
        .map(|op| {
            finding(
                RULES[1].name,
                RULES[1].severity,
                op,
                "operation has no tags".into(),
            )
        })
        .collect()
}

fn check_parameter_no_schema(doc: &ApiDocument) -> Vec<Finding> {
    let rule = &RULES[2];
    doc.operations
        .iter()
        .flat_map(|op| {
            op.parameters
                .iter()
                .filter(|param| matches!(param.schema, SchemaRef::Unknown))
                .map(|param| {
                    finding(
                        rule.name,
                        rule.severity,
                        op,
                        format!("parameter `{}` has an unresolved schema", param.name),
                    )
                })
        })
        .collect()
}

fn check_response_no_schema(doc: &ApiDocument) -> Vec<Finding> {
    let rule = &RULES[3];
    doc.operations
        .iter()
        .flat_map(|op| {
            op.responses
                .iter()
                // 204 responses have no body by definition.
                .filter(|response| response.status != "204")
                .filter(|response| matches!(response.body, SchemaRef::Unknown))
                .map(|response| {
                    finding(
                        rule.name,
                        rule.severity,
                        op,
                        format!("response status {} has no body schema", response.status),
                    )
                })
        })
        .collect()
}

fn check_operation_no_security(doc: &ApiDocument) -> Vec<Finding> {
    let rule = &RULES[4];
    // Fires only when the whole document lacks security: a single secured
    // operation means the authors consciously modelled auth.
    let any_secured = doc
        .operations
        .iter()
        .any(|op| !op.security.is_empty() || !op.security_metadata.is_empty());
    if any_secured {
        return Vec::new();
    }
    doc.operations
        .iter()
        .map(|op| {
            finding(
                rule.name,
                rule.severity,
                op,
                "no security requirements are defined on any operation".into(),
            )
        })
        .collect()
}

/// Extracts `{placeholder}` tokens from a path template. An unterminated
/// trailing token (`{z`) still counts as declared so it can be flagged.
fn path_template_params(path: &str) -> Vec<String> {
    let mut params = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        match rest[start..].find('}') {
            Some(end_rel) => {
                params.push(rest[start + 1..start + end_rel].to_string());
                rest = &rest[start + end_rel + 1..];
            }
            None => {
                params.push(rest[start + 1..].to_string());
                break;
            }
        }
    }
    params
}

fn check_path_param_missing(doc: &ApiDocument) -> Vec<Finding> {
    let rule = &RULES[5];
    doc.operations
        .iter()
        .flat_map(|op| {
            path_template_params(&op.path)
                .into_iter()
                .filter(|token| !op.parameters.iter().any(|param| param.name == *token))
                .map(move |token| {
                    finding(
                        rule.name,
                        rule.severity,
                        op,
                        format!(
                            "path template declares {{{token}}} but no matching parameter was extracted"
                        ),
                    )
                })
        })
        .collect()
}

fn check_deprecated_in_use(doc: &ApiDocument) -> Vec<Finding> {
    let rule = &RULES[6];
    doc.operations
        .iter()
        .filter(|op| op.deprecated)
        .map(|op| {
            finding(
                rule.name,
                rule.severity,
                op,
                "endpoint is marked deprecated but remains active".into(),
            )
        })
        .collect()
}

#[derive(Serialize)]
struct LintReport<'a> {
    total: usize,
    errors: usize,
    warnings: usize,
    findings: &'a [Finding],
}

pub fn run(args: &LintArgs) -> std::io::Result<Outcome> {
    let result = crate::generate(&args.repo).map_err(|err| io::Error::other(err.to_string()))?;
    let selected = select_rules(&args.rules)?;

    let mut findings: Vec<Finding> = selected
        .iter()
        .flat_map(|rule| (rule.check)(&result.document))
        .collect();
    findings.sort_by(|a, b| (&a.path, &a.method, a.rule).cmp(&(&b.path, &b.method, b.rule)));

    let errors = findings
        .iter()
        .filter(|item| item.severity == Severity::Error)
        .count();
    let report = LintReport {
        total: findings.len(),
        errors,
        warnings: findings.len() - errors,
        findings: &findings,
    };
    match args.format {
        OutputFormat::Json => print_json(&report)?,
        OutputFormat::Yaml => println!("{}", to_yaml_string(&serde_json::to_value(&report)?)),
    }

    if errors > 0 && args.fail_on_error {
        Ok(Outcome::Fail(1))
    } else {
        Ok(Outcome::Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Confidence, ParameterLocation, SourceSpan};
    use crate::ir::{
        Parameter, RequestBody, Response, SecurityMetadata, SecurityRequirement, Server,
    };

    fn span(file: &str) -> SourceSpan {
        SourceSpan {
            file: file.into(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 0,
            end_line: 1,
            end_column: 1,
            node_kind: "unit".into(),
            extraction_reason: "test".into(),
        }
    }

    fn op(method: &str, path: &str) -> Operation {
        Operation {
            method: method.into(),
            path: path.into(),
            operation_id: format!("{method} {path}"),
            handler: "handler".into(),
            parameters: Vec::new(),
            request_body: None,
            responses: Vec::new(),
            middleware: Vec::new(),
            route_constraints: Vec::new(),
            servers: Vec::<Server>::new(),
            security: Vec::new(),
            security_metadata: Vec::<SecurityMetadata>::new(),
            route_name: None,
            tags: Vec::new(),
            description: None,
            deprecated: false,
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        }
    }

    fn doc(operations: Vec<Operation>) -> ApiDocument {
        ApiDocument {
            schema_version: 1,
            operations,
            schemas: Default::default(),
            security_schemes: Default::default(),
            diagnostics: Vec::new(),
        }
    }

    fn param(name: &str, location: ParameterLocation, schema: SchemaRef) -> Parameter {
        Parameter {
            name: name.into(),
            location,
            required: true,
            schema,
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        }
    }

    /// Runs exactly one named rule against a document.
    fn run_rule(name: &str, document: &ApiDocument) -> Vec<Finding> {
        let rule = RULES
            .iter()
            .find(|rule| rule.name == name)
            .unwrap_or_else(|| panic!("missing rule {name}"));
        (rule.check)(document)
    }

    #[test]
    fn missing_summary_and_tags_fire_per_operation() {
        let mut described = op("get", "/described");
        described.description = Some("documented".into());
        described.tags = vec!["users".into()];
        let document = doc(vec![described, op("post", "/bare")]);

        assert_eq!(run_rule("operation-no-summary", &document).len(), 1);
        assert_eq!(run_rule("operation-no-summary", &document)[0].path, "/bare");
        assert_eq!(run_rule("operation-no-tags", &document).len(), 1);
        assert_eq!(run_rule("operation-no-tags", &document)[0].method, "POST");
    }

    #[test]
    fn unknown_schemas_on_parameters_and_bodies_fire_as_errors() {
        let mut clean = op("get", "/clean");
        clean.parameters.push(param(
            "id",
            ParameterLocation::Path,
            SchemaRef::Inline {
                schema: crate::ir::Schema::Primitive {
                    name: "string".into(),
                    format: None,
                },
            },
        ));
        clean.responses.push(Response {
            status: "204".into(),
            description: "deleted".into(),
            media_type: None,
            body: SchemaRef::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        });

        let mut dirty = op("post", "/dirty");
        dirty
            .parameters
            .push(param("q", ParameterLocation::Query, SchemaRef::Unknown));
        dirty.responses.push(Response {
            status: "200".into(),
            description: "ok".into(),
            media_type: None,
            body: SchemaRef::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        });

        let document = doc(vec![clean, dirty]);

        let param_findings = run_rule("parameter-no-schema", &document);
        assert_eq!(param_findings.len(), 1);
        assert_eq!(param_findings[0].severity, Severity::Error);
        assert_eq!(param_findings[0].path, "/dirty");
        assert!(param_findings[0].message.contains("`q`"));

        let response_findings = run_rule("response-no-schema", &document);
        assert_eq!(response_findings.len(), 1);
        assert_eq!(response_findings[0].severity, Severity::Error);
        // 204 must not be flagged even with an Unknown body.
        assert_eq!(response_findings[0].path, "/dirty");
        assert!(response_findings[0].message.contains("200"));
    }

    #[test]
    fn resolved_request_body_and_responses_do_not_fire() {
        let mut with_body = op("post", "/items");
        with_body.request_body = Some(RequestBody {
            media_type: "application/json".into(),
            schema: SchemaRef::Ref {
                name: "Item".into(),
            },
            required: true,
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        });
        with_body.responses.push(Response {
            status: "200".into(),
            description: "ok".into(),
            media_type: Some("application/json".into()),
            body: SchemaRef::Ref {
                name: "Item".into(),
            },
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        });
        with_body.parameters.push(param(
            "id",
            ParameterLocation::Path,
            SchemaRef::Inline {
                schema: crate::ir::Schema::Primitive {
                    name: "string".into(),
                    format: None,
                },
            },
        ));

        let document = doc(vec![with_body]);
        assert!(run_rule("response-no-schema", &document).is_empty());
        assert!(run_rule("parameter-no-schema", &document).is_empty());
    }

    #[test]
    fn path_template_without_matching_parameter_fires() {
        let mut ok = op("get", "/users/{id}");
        ok.parameters
            .push(param("id", ParameterLocation::Path, SchemaRef::Unknown));
        let bad = op("delete", "/items/{itemId}/parts/{partId}");
        let document = doc(vec![ok, bad]);

        let findings = run_rule("path-param-missing", &document);
        assert_eq!(findings.len(), 2);
        assert!(findings.iter().all(|f| f.severity == Severity::Error));
        let messages = findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()
            .join("|");
        assert!(messages.contains("{itemId}"));
        assert!(messages.contains("{partId}"));
    }

    #[test]
    fn security_rule_fires_only_when_every_operation_is_insecure() {
        let mut secured = op("get", "/secure");
        secured.security.push(SecurityRequirement {
            scheme_name: "bearerAuth".into(),
            confidence: Confidence::Exact,
            source_spans: vec![span("main.go")],
        });
        let all_open = doc(vec![op("get", "/open"), op("get", "/open2")]);
        assert_eq!(run_rule("operation-no-security", &all_open).len(), 2);

        let mixed = doc(vec![secured, op("get", "/open")]);
        assert!(run_rule("operation-no-security", &mixed).is_empty());
    }

    #[test]
    fn deprecated_endpoints_fire_as_warnings() {
        let mut retired = op("get", "/legacy");
        retired.deprecated = true;
        let document = doc(vec![retired, op("get", "/current")]);

        let findings = run_rule("deprecated-in-use", &document);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "/legacy");
        assert_eq!(findings[0].severity, Severity::Warning);
    }

    #[test]
    fn rule_filtering_selects_subset_and_rejects_unknown_names() {
        let bare = op("get", "/bare");
        let document = doc(vec![bare]);

        // Empty selection runs everything; three warning rules fire on a bare op.
        let all = select_rules(&[]).unwrap();
        let all_findings: Vec<Finding> = all
            .iter()
            .flat_map(|rule| (rule.check)(&document))
            .collect();
        let all_rules: HashSet<&str> = all_findings.iter().map(|f| f.rule).collect();
        assert_eq!(all_rules.len(), 3);

        // Named subset only runs those checks.
        let subset = select_rules(&["operation-no-tags".to_string()]).unwrap();
        assert_eq!(subset.len(), 1);
        assert_eq!(subset[0].name, "operation-no-tags");

        // Unknown rule name is rejected instead of silently ignored.
        let unknown = select_rules(&["no-such-rule".to_string()]);
        assert!(unknown.is_err());
        assert_eq!(unknown.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn path_template_extraction_handles_multiple_and_unterminated_tokens() {
        assert_eq!(
            path_template_params("/a/{x}/b/{y}"),
            vec!["x".to_string(), "y".to_string()]
        );
        assert!(path_template_params("/plain").is_empty());
        assert_eq!(
            path_template_params("/broken/{z"),
            vec!["z".to_string()],
            "unterminated template still declares its token"
        );
    }
}
