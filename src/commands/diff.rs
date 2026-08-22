//! `diff`: semantic breaking-change detection between two extractions.
//!
//! Each side is either a repository directory (re-extracted with `generate`)
//! or a previously exported facts JSON array. Facts are aligned by
//! `(method, path)` and classified into breaking / non-breaking changes, each
//! carrying provenance spans from the source facts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::commands::{Outcome, print_json};
use crate::generate;

#[derive(Debug, clap::Args)]
pub struct DiffArgs {
    /// Baseline: repository directory or previously exported facts JSON.
    pub baseline: PathBuf,
    /// Current: repository directory or facts JSON.
    #[arg(long)]
    pub against: PathBuf,
    /// Optional JSON report output path.
    #[arg(long)]
    pub output: Option<PathBuf>,
    /// Exit non-zero when breaking changes are found.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub fail_on_breaking: bool,
}

/// Severity of a detected change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Severity {
    #[serde(rename = "breaking")]
    Breaking,
    #[serde(rename = "nonbreaking")]
    NonBreaking,
}

/// One classified difference between the baseline and current extraction.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    /// Machine-readable change kind, e.g. `route_removed`.
    pub kind: &'static str,
    pub severity: Severity,
    /// Route path the change applies to (`*` for whole-document changes).
    pub path: String,
    /// HTTP method the change applies to (`*` when not method-specific).
    pub method: String,
    /// Dotted field selector within the operation, e.g. `query.limit`.
    pub field: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    /// Source span of the new-side fact that caused this change.
    pub root_cause: Option<Value>,
    /// Provenance span from the baseline fact this change was measured against.
    pub baseline_span: Option<Value>,
}

impl Change {
    fn is_breaking(&self) -> bool {
        self.severity == Severity::Breaking
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    pub total: usize,
    pub breaking: usize,
    pub nonbreaking: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiffReport {
    pub baseline: String,
    pub against: String,
    pub summary: Summary,
    pub changes: Vec<Change>,
}

/// Extracted per-operation detail attached to one `(method, path)` route.
#[derive(Clone, Debug, Default)]
struct RouteEntry {
    span: Option<Value>,
    /// (name, location) -> required, plus the parameter's source span.
    params: BTreeMap<(String, String), (bool, Option<Value>)>,
    response_statuses: BTreeMap<String, Option<Value>>,
    body_media_types: BTreeMap<String, Option<Value>>,
    security_schemes: BTreeMap<String, Option<Value>>,
    tags: BTreeMap<String, Option<Value>>,
    description: Option<(String, Option<Value>)>,
    deprecated: Option<Value>,
}

type RouteIndex = BTreeMap<String, BTreeMap<String, RouteEntry>>;

pub fn run(args: &DiffArgs) -> std::io::Result<Outcome> {
    let baseline_facts = load_side(&args.baseline)?;
    let against_facts = load_side(&args.against)?;

    let baseline_index = index_routes(&baseline_facts);
    let against_index = index_routes(&against_facts);

    let changes = compute_changes(&baseline_index, &against_index);
    let summary = summarize(&changes);
    let report = DiffReport {
        baseline: args.baseline.display().to_string(),
        against: args.against.display().to_string(),
        summary,
        changes,
    };

    match &args.output {
        Some(path) => fs::write(path, serde_json::to_string_pretty(&report)? + "\n")?,
        None => print_json(&report)?,
    }

    Ok(gate(&report, args.fail_on_breaking))
}

/// CI gate: fail with exit code 1 when breaking changes exist and the flag is set.
pub fn gate(report: &DiffReport, fail_on_breaking: bool) -> Outcome {
    if fail_on_breaking && report.summary.breaking > 0 {
        Outcome::Fail(1)
    } else {
        Outcome::Ok
    }
}

fn summarize(changes: &[Change]) -> Summary {
    Summary {
        total: changes.len(),
        breaking: changes.iter().filter(|c| c.is_breaking()).count(),
        nonbreaking: changes.iter().filter(|c| !c.is_breaking()).count(),
    }
}

/// Loads one side of the comparison: a repo directory (fresh extraction) or a
/// facts JSON file (previously exported `Vec<ExtractionFact>`).
pub fn load_side(path: &Path) -> std::io::Result<Vec<Value>> {
    let value = if path.is_dir() {
        let result = generate(path).map_err(|e| std::io::Error::other(e.to_string()))?;
        serde_json::to_value(&result.facts)?
    } else {
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text)?
    };
    match value {
        Value::Array(items) => Ok(items),
        _ => Err(std::io::Error::other(format!(
            "{}: expected a JSON array of extraction facts",
            path.display()
        ))),
    }
}

/// Indexes facts by `path -> method -> RouteEntry`. Route facts establish the
/// keys; every other fact attaches to its route via `route_id`.
fn index_routes(facts: &[Value]) -> RouteIndex {
    let mut route_ids: BTreeMap<&str, (String, String)> = BTreeMap::new();
    let mut index: RouteIndex = BTreeMap::new();

    for fact in facts {
        if fact.get("kind").and_then(Value::as_str) != Some("route") {
            continue;
        }
        let (Some(method), Some(path)) = (str_field(fact, "method"), str_field(fact, "path"))
        else {
            continue;
        };
        let method = method.to_ascii_uppercase();
        if let Some(id) = str_field(fact, "id") {
            route_ids.insert(id, (path.to_string(), method.clone()));
        }
        let entry = index
            .entry(path.to_string())
            .or_default()
            .entry(method)
            .or_default();
        entry.span = fact.get("source_span").cloned();
    }

    for fact in facts {
        let kind = match fact.get("kind").and_then(Value::as_str) {
            Some(k) => k,
            None => continue,
        };
        let Some(route_id) = str_field(fact, "route_id") else {
            continue;
        };
        let Some((path, method)) = route_ids.get(route_id) else {
            continue;
        };
        let Some(entry) = index.get_mut(path).and_then(|m| m.get_mut(method)) else {
            continue;
        };
        let span = || fact.get("source_span").cloned();
        match kind {
            "parameter" => {
                if let Some(name) = str_field(fact, "name") {
                    let location = str_field(fact, "location").unwrap_or("query").to_string();
                    let required = fact
                        .get("required")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    entry
                        .params
                        .insert((name.to_string(), location), (required, span()));
                }
            }
            "request_body" => {
                if let Some(media_type) = str_field(fact, "media_type") {
                    entry
                        .body_media_types
                        .insert(media_type.to_string(), span());
                }
            }
            "response" => {
                if let Some(status) = str_field(fact, "status") {
                    entry.response_statuses.insert(status.to_string(), span());
                }
            }
            "security" => {
                if let Some(scheme) = str_field(fact, "scheme_name") {
                    entry.security_schemes.insert(scheme.to_string(), span());
                }
            }
            "tag" => {
                if let Some(name) = str_field(fact, "name") {
                    entry.tags.insert(name.to_string(), span());
                }
            }
            "description" => {
                if let Some(text) = str_field(fact, "text") {
                    entry.description = Some((text.to_string(), span()));
                }
            }
            "deprecation" => {
                entry.deprecated = span();
            }
            _ => {}
        }
    }

    index
}

fn str_field<'a>(fact: &'a Value, key: &str) -> Option<&'a str> {
    fact.get(key).and_then(Value::as_str)
}

/// Comma-joins a set of string values in sorted order.
fn joined(values: &BTreeSet<String>) -> String {
    values.iter().cloned().collect::<Vec<_>>().join(", ")
}

/// Aligns baseline and current routes by `(method, path)` and classifies every
/// difference into a concrete change kind.
fn compute_changes(baseline: &RouteIndex, against: &RouteIndex) -> Vec<Change> {
    let mut changes = Vec::new();

    let mut paths: BTreeSet<&String> = baseline.keys().collect();
    paths.extend(against.keys());

    for path in paths {
        match (baseline.get(path), against.get(path)) {
            (Some(old_methods), None) => {
                for (method, entry) in old_methods {
                    changes.push(Change {
                        kind: "route_removed",
                        severity: Severity::Breaking,
                        path: path.clone(),
                        method: method.clone(),
                        field: "route".into(),
                        old_value: None,
                        new_value: None,
                        root_cause: None,
                        baseline_span: entry.span.clone(),
                    });
                }
            }
            (None, Some(new_methods)) => {
                for (method, entry) in new_methods {
                    changes.push(Change {
                        kind: "new_route",
                        severity: Severity::NonBreaking,
                        path: path.clone(),
                        method: method.clone(),
                        field: "route".into(),
                        old_value: None,
                        new_value: None,
                        root_cause: entry.span.clone(),
                        baseline_span: None,
                    });
                }
            }
            (Some(old_methods), Some(new_methods)) => {
                diff_shared_path(path, old_methods, new_methods, &mut changes);
            }
            (None, None) => unreachable!(),
        }
    }

    changes
}

/// Diffs every method shared between the two extractions of one path, plus
/// methods that exist on only one side (`method_removed`).
fn diff_shared_path(
    path: &str,
    old_methods: &BTreeMap<String, RouteEntry>,
    new_methods: &BTreeMap<String, RouteEntry>,
    changes: &mut Vec<Change>,
) {
    let mut methods: BTreeSet<&String> = old_methods.keys().collect();
    methods.extend(new_methods.keys());

    for method in methods {
        match (old_methods.get(method), new_methods.get(method)) {
            (Some(old), None) => changes.push(Change {
                kind: "method_removed",
                severity: Severity::Breaking,
                path: path.to_string(),
                method: method.clone(),
                field: "method".into(),
                old_value: None,
                new_value: None,
                root_cause: None,
                baseline_span: old.span.clone(),
            }),
            (None, Some(new)) => changes.push(Change {
                kind: "new_route",
                severity: Severity::NonBreaking,
                path: path.to_string(),
                method: method.clone(),
                field: "route".into(),
                old_value: None,
                new_value: None,
                root_cause: new.span.clone(),
                baseline_span: None,
            }),
            (Some(old), Some(new)) => diff_operation(path, method, old, new, changes),
            (None, None) => unreachable!(),
        }
    }
}

/// Classifies parameter / response / body / security / description / tag /
/// deprecation differences between two versions of one operation.
fn diff_operation(
    path: &str,
    method: &str,
    old: &RouteEntry,
    new: &RouteEntry,
    changes: &mut Vec<Change>,
) {
    // Parameters.
    let mut names: BTreeSet<&(String, String)> = old.params.keys().collect();
    names.extend(new.params.keys());
    for key in names {
        match (old.params.get(key), new.params.get(key)) {
            (None, Some((required, span))) if *required => changes.push(Change {
                kind: "param_added_required",
                severity: Severity::Breaking,
                path: path.to_string(),
                method: method.to_string(),
                field: format!("{}.{}", key.1, key.0),
                old_value: None,
                new_value: Some("required".into()),
                root_cause: span.clone(),
                baseline_span: None,
            }),
            (Some((_, span)), None) => changes.push(Change {
                kind: "param_removed",
                severity: Severity::NonBreaking,
                path: path.to_string(),
                method: method.to_string(),
                field: format!("{}.{}", key.1, key.0),
                old_value: None,
                new_value: None,
                root_cause: None,
                baseline_span: span.clone(),
            }),
            _ => {}
        }
    }

    // Response statuses present before but gone now.
    for (status, span) in &old.response_statuses {
        if !new.response_statuses.contains_key(status) {
            changes.push(Change {
                kind: "response_status_removed",
                severity: Severity::Breaking,
                path: path.to_string(),
                method: method.to_string(),
                field: format!("responses.{status}"),
                old_value: Some(status.clone()),
                new_value: None,
                root_cause: None,
                baseline_span: span.clone(),
            });
        }
    }

    // Request body media type changed (both sides have bodies).
    if !old.body_media_types.is_empty() && !new.body_media_types.is_empty() {
        let old_types: BTreeSet<String> = old.body_media_types.keys().cloned().collect();
        let new_types: BTreeSet<String> = new.body_media_types.keys().cloned().collect();
        if old_types != new_types {
            changes.push(Change {
                kind: "request_body_media_type_changed",
                severity: Severity::Breaking,
                path: path.to_string(),
                method: method.to_string(),
                field: "requestBody.content".into(),
                old_value: Some(joined(&old_types)),
                new_value: Some(joined(&new_types)),
                root_cause: new.body_media_types.values().next().cloned().flatten(),
                baseline_span: old.body_media_types.values().next().cloned().flatten(),
            });
        }
    }

    // New security requirements are non-breaking additions.
    for (scheme, span) in &new.security_schemes {
        if !old.security_schemes.contains_key(scheme) {
            changes.push(Change {
                kind: "security_requirement_added",
                severity: Severity::NonBreaking,
                path: path.to_string(),
                method: method.to_string(),
                field: "security".into(),
                old_value: None,
                new_value: Some(scheme.clone()),
                root_cause: span.clone(),
                baseline_span: None,
            });
        }
    }

    // Description text.
    match (&old.description, &new.description) {
        (Some((old_text, _)), Some((new_text, span))) if old_text != new_text => {
            changes.push(Change {
                kind: "description_changed",
                severity: Severity::NonBreaking,
                path: path.to_string(),
                method: method.to_string(),
                field: "description".into(),
                old_value: Some(old_text.clone()),
                new_value: Some(new_text.clone()),
                root_cause: span.clone(),
                baseline_span: old.description.as_ref().and_then(|(_, s)| s.clone()),
            });
        }
        _ => {}
    }

    // Tags.
    let old_tags: BTreeSet<String> = old.tags.keys().cloned().collect();
    let new_tags: BTreeSet<String> = new.tags.keys().cloned().collect();
    if old_tags != new_tags {
        changes.push(Change {
            kind: "tag_changed",
            severity: Severity::NonBreaking,
            path: path.to_string(),
            method: method.to_string(),
            field: "tags".into(),
            old_value: (!old_tags.is_empty()).then(|| joined(&old_tags)),
            new_value: (!new_tags.is_empty()).then(|| joined(&new_tags)),
            root_cause: new.tags.values().next().cloned().flatten(),
            baseline_span: old.tags.values().next().cloned().flatten(),
        });
    }

    // Newly deprecated operations are breaking for consumers relying on them.
    if old.deprecated.is_none()
        && let Some(span) = &new.deprecated
    {
        changes.push(Change {
            kind: "deprecation_added",
            severity: Severity::Breaking,
            path: path.to_string(),
            method: method.to_string(),
            field: "deprecated".into(),
            old_value: Some("false".into()),
            new_value: Some("true".into()),
            root_cause: Some(span.clone()),
            baseline_span: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{
        Confidence, DeprecationFact, DescriptionFact, ExtractionFact, ParameterFact,
        ParameterLocation, ResponseFact, RouteFact, SchemaRefFact, SourceSpan, TagFact,
    };

    fn span(file: &str) -> SourceSpan {
        SourceSpan {
            file: file.to_string(),
            byte_start: 0,
            byte_end: 10,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 11,
            node_kind: "test_node".to_string(),
            extraction_reason: "test".to_string(),
        }
    }

    fn route(id: &str, method: &str, path: &str) -> ExtractionFact {
        ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.to_string(),
            adapter_id: "test".to_string(),
            method: method.to_string(),
            path: path.to_string(),
            handler: "handler".to_string(),
            confidence: Confidence::Exact,
            source_span: span("src/main.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn param(
        route_id: &str,
        name: &str,
        location: ParameterLocation,
        required: bool,
    ) -> ExtractionFact {
        ExtractionFact::Parameter(ParameterFact {
            schema_version: 1,
            id: format!("{route_id}:{name}"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            handler: "handler".to_string(),
            name: name.to_string(),
            location,
            required,
            schema: SchemaRefFact::Unknown,
            confidence: Confidence::Exact,
            source_span: span("src/handler.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn tag(route_id: &str, name: &str) -> ExtractionFact {
        ExtractionFact::Tag(TagFact {
            schema_version: 1,
            id: format!("{route_id}:tag:{name}"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            name: name.to_string(),
            confidence: Confidence::Exact,
            source_span: span("src/tags.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn description(route_id: &str, text: &str) -> ExtractionFact {
        ExtractionFact::Description(DescriptionFact {
            schema_version: 1,
            id: format!("{route_id}:desc"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            text: text.to_string(),
            source_span: span("src/desc.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn deprecation(route_id: &str) -> ExtractionFact {
        ExtractionFact::Deprecation(DeprecationFact {
            schema_version: 1,
            id: format!("{route_id}:deprecated"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            note: None,
            source_span: span("src/deprecated.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn response(route_id: &str, status: &str) -> ExtractionFact {
        ExtractionFact::Response(ResponseFact {
            schema_version: 1,
            id: format!("{route_id}:{status}"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            handler: "handler".to_string(),
            status: status.to_string(),
            description: String::new(),
            media_type: None,
            schema: SchemaRefFact::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_span: span("src/response.go"),
            extraction_reason: "test".to_string(),
        })
    }

    fn to_values(facts: &[ExtractionFact]) -> Vec<Value> {
        facts
            .iter()
            .map(|f| serde_json::to_value(f).expect("serialize fact"))
            .collect()
    }

    fn diff(old: &[ExtractionFact], new: &[ExtractionFact]) -> Vec<Change> {
        compute_changes(
            &index_routes(&to_values(old)),
            &index_routes(&to_values(new)),
        )
    }

    #[test]
    fn route_removal_is_detected_as_breaking() {
        let old = vec![route("r1", "GET", "/users"), route("r2", "POST", "/items")];
        let new = vec![route("r2", "POST", "/items")];
        let changes = diff(&old, &new);

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, "route_removed");
        assert_eq!(changes[0].path, "/users");
        assert_eq!(changes[0].method, "GET");
        assert_eq!(changes[0].severity, Severity::Breaking);
        assert!(changes[0].root_cause.is_none());
        assert!(changes[0].baseline_span.is_some());
    }

    #[test]
    fn required_param_added_is_breaking_but_optional_is_not_reported() {
        let old = vec![route("r1", "GET", "/users")];
        let new = vec![
            route("r1", "GET", "/users"),
            param("r1", "verbose", ParameterLocation::Query, false),
            param("r1", "tenant", ParameterLocation::Header, true),
        ];
        let changes = diff(&old, &new);

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].kind, "param_added_required");
        assert_eq!(changes[0].severity, Severity::Breaking);
        assert_eq!(changes[0].field, "header.tenant");
        assert_eq!(changes[0].new_value.as_deref(), Some("required"));
        assert!(changes[0].root_cause.is_some());
    }

    #[test]
    fn tag_and_description_changes_are_nonbreaking() {
        let old = vec![
            route("r1", "GET", "/users"),
            tag("r1", "public"),
            description("r1", "List users."),
        ];
        let new = vec![
            route("r1", "GET", "/users"),
            tag("r1", "admin"),
            description("r1", "List all users."),
        ];
        let changes = diff(&old, &new);

        assert_eq!(changes.len(), 2);
        let kinds: BTreeSet<&str> = changes.iter().map(|c| c.kind).collect();
        assert!(kinds.contains("tag_changed") && kinds.contains("description_changed"));
        assert!(changes.iter().all(|c| c.severity == Severity::NonBreaking));
        let tags = changes.iter().find(|c| c.kind == "tag_changed").unwrap();
        assert_eq!(tags.old_value.as_deref(), Some("public"));
        assert_eq!(tags.new_value.as_deref(), Some("admin"));
    }

    #[test]
    fn exit_code_semantics_follow_gate_rule() {
        // Breaking change + fail_on_breaking => Fail(1).
        let report = DiffReport {
            baseline: "a".into(),
            against: "b".into(),
            summary: Summary {
                total: 1,
                breaking: 1,
                nonbreaking: 0,
            },
            changes: vec![Change {
                kind: "route_removed",
                severity: Severity::Breaking,
                path: "/x".into(),
                method: "GET".into(),
                field: "route".into(),
                old_value: None,
                new_value: None,
                root_cause: None,
                baseline_span: None,
            }],
        };
        assert!(matches!(gate(&report, true), Outcome::Fail(1)));
        assert!(matches!(gate(&report, false), Outcome::Ok));

        // Only nonbreaking changes never fail.
        let clean = DiffReport {
            baseline: "a".into(),
            against: "b".into(),
            summary: Summary {
                total: 1,
                breaking: 0,
                nonbreaking: 1,
            },
            changes: Vec::new(),
        };
        assert!(matches!(gate(&clean, true), Outcome::Ok));
    }

    #[test]
    fn response_status_removal_and_deprecation_are_breaking() {
        let old = vec![
            route("r1", "GET", "/users"),
            response("r1", "200"),
            response("r1", "404"),
        ];
        let new = vec![
            route("r1", "GET", "/users"),
            response("r1", "200"),
            deprecation("r1"),
        ];
        let changes = diff(&old, &new);

        assert_eq!(changes.len(), 2);
        assert!(changes.iter().all(|c| c.severity == Severity::Breaking));
        let removed = changes
            .iter()
            .find(|c| c.kind == "response_status_removed")
            .unwrap();
        assert_eq!(removed.old_value.as_deref(), Some("404"));
        assert_eq!(removed.field, "responses.404");
        let deprecated = changes
            .iter()
            .find(|c| c.kind == "deprecation_added")
            .unwrap();
        assert_eq!(deprecated.new_value.as_deref(), Some("true"));
    }

    #[test]
    fn load_side_parses_exported_facts_json() {
        let dir = std::env::temp_dir().join(format!(
            "charte_diff_test_{}_{}",
            std::process::id(),
            line!()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("facts.json");
        fs::write(
            &path,
            serde_json::to_string(&vec![route("r1", "GET", "/ping"), response("r1", "200")])
                .unwrap(),
        )
        .unwrap();

        let values = load_side(&path).expect("load facts json");
        let index = index_routes(&values);
        assert!(index.contains_key("/ping"));
        assert!(index["/ping"].contains_key("GET"));
        assert!(index["/ping"]["GET"].response_statuses.contains_key("200"));

        fs::remove_dir_all(&dir).ok();
    }
}
