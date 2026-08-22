//! compare command. Implementation owned by the compare workstream.
//!
//! Cross-language port verification: generates OpenAPI for two repositories and
//! aligns their operations by (method, normalized path) so that a port (e.g. a
//! Flask service rewritten in FastAPI) can be verified op-by-op even when each
//! repo mounts its routes under a different global base prefix.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::commands::Outcome;
use crate::generate;

#[derive(Debug, clap::Args)]
pub struct CompareArgs {
    pub repo_a: PathBuf,
    pub repo_b: PathBuf,
}

/// HTTP operation keys recognized in rendered OpenAPI `paths` objects.
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// A parameter identified by name and location (`query`, `path`, `header`, `cookie`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ParameterRef {
    pub name: String,
    pub location: String,
}

/// The port-relevant surface of a single operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperationSummary {
    pub method: String,
    /// Path after base-prefix stripping and template canonicalization.
    pub path: String,
    /// Raw path as rendered in the source repo's OpenAPI document.
    pub raw_path: String,
    pub parameters: BTreeSet<ParameterRef>,
    pub response_statuses: BTreeSet<String>,
    pub request_media_types: BTreeSet<String>,
}

impl OperationSummary {
    /// Match key: method plus path with base prefix and parameter names removed,
    /// so `/api/v1/users/{user_id}` aligns with `/v2/users/{id}`.
    fn key(&self) -> (String, String) {
        (self.method.clone(), self.path.clone())
    }
}

/// A matched pair whose parameter/response/media-type surface differs.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct OperationDifference {
    pub method: String,
    pub path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parameters_missing_in_a: Vec<ParameterRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parameters_missing_in_b: Vec<ParameterRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses_missing_in_a: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responses_missing_in_b: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media_types_missing_in_a: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media_types_missing_in_b: Vec<String>,
}

impl OperationDifference {
    fn is_empty(&self) -> bool {
        self.parameters_missing_in_a.is_empty()
            && self.parameters_missing_in_b.is_empty()
            && self.responses_missing_in_a.is_empty()
            && self.responses_missing_in_b.is_empty()
            && self.media_types_missing_in_a.is_empty()
            && self.media_types_missing_in_b.is_empty()
    }
}

/// An operation present in one repo only.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct UnmatchedOperation {
    pub method: String,
    pub path: String,
    pub raw_path: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CompareReport {
    pub repo_a: PathBuf,
    pub repo_b: PathBuf,
    pub matched_count: usize,
    pub unmatched_a: Vec<UnmatchedOperation>,
    pub unmatched_b: Vec<UnmatchedOperation>,
    pub differences: Vec<OperationDifference>,
    /// True when the ports expose identical operation surfaces.
    pub identical: bool,
}

impl CompareReport {
    /// A port is verified only when every operation matched and no matched pair
    /// diverged.
    pub fn is_clean(&self) -> bool {
        self.unmatched_a.is_empty() && self.unmatched_b.is_empty() && self.differences.is_empty()
    }
}

pub fn run(args: &CompareArgs) -> io::Result<Outcome> {
    let report = compare_repos(&args.repo_a, &args.repo_b)?;
    let json = serde_json::to_string_pretty(&report).map_err(io::Error::other)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{json}")?;
    stdout.flush()?;

    Ok(if report.is_clean() {
        Outcome::Ok
    } else {
        Outcome::Fail(1)
    })
}

/// Generates both repositories and produces the alignment report.
fn compare_repos(repo_a: &Path, repo_b: &Path) -> io::Result<CompareReport> {
    let doc_a = generate(repo_a).map_err(io::Error::other)?;
    let doc_b = generate(repo_b).map_err(io::Error::other)?;

    let mut ops_a = extract_operations(&doc_a.openapi);
    let mut ops_b = extract_operations(&doc_b.openapi);
    normalize_paths(&mut ops_a);
    normalize_paths(&mut ops_b);

    Ok(align(repo_a, repo_b, ops_a, ops_b))
}

fn align(
    repo_a: &Path,
    repo_b: &Path,
    ops_a: Vec<OperationSummary>,
    ops_b: Vec<OperationSummary>,
) -> CompareReport {
    let by_key_a: BTreeMap<(String, String), OperationSummary> =
        ops_a.iter().map(|op| (op.key(), op.clone())).collect();
    let by_key_b: BTreeMap<(String, String), OperationSummary> =
        ops_b.iter().map(|op| (op.key(), op.clone())).collect();

    let mut matched_count = 0usize;
    let mut differences = Vec::new();
    for (key, op_a) in &by_key_a {
        let Some(op_b) = by_key_b.get(key) else {
            continue;
        };
        matched_count += 1;
        let difference = diff_operation(op_a, op_b);
        if !difference.is_empty() {
            differences.push(difference);
        }
    }

    let unmatched_a = by_key_a
        .iter()
        .filter(|(key, _)| !by_key_b.contains_key(*key))
        .map(|(_, op)| UnmatchedOperation {
            method: op.method.clone(),
            path: op.path.clone(),
            raw_path: op.raw_path.clone(),
        })
        .collect();
    let unmatched_b = by_key_b
        .iter()
        .filter(|(key, _)| !by_key_a.contains_key(*key))
        .map(|(_, op)| UnmatchedOperation {
            method: op.method.clone(),
            path: op.path.clone(),
            raw_path: op.raw_path.clone(),
        })
        .collect();

    let identical = matched_count == by_key_a.len()
        && matched_count == by_key_b.len()
        && differences.is_empty();

    CompareReport {
        repo_a: repo_a.to_path_buf(),
        repo_b: repo_b.to_path_buf(),
        matched_count,
        unmatched_a,
        unmatched_b,
        differences,
        identical,
    }
}

fn diff_operation(op_a: &OperationSummary, op_b: &OperationSummary) -> OperationDifference {
    let parameters_missing_in_b = op_a
        .parameters
        .difference(&op_b.parameters)
        .cloned()
        .collect();
    let parameters_missing_in_a = op_b
        .parameters
        .difference(&op_a.parameters)
        .cloned()
        .collect();
    let responses_missing_in_b = op_a
        .response_statuses
        .difference(&op_b.response_statuses)
        .cloned()
        .collect();
    let responses_missing_in_a = op_b
        .response_statuses
        .difference(&op_a.response_statuses)
        .cloned()
        .collect();
    let media_types_missing_in_b = op_a
        .request_media_types
        .difference(&op_b.request_media_types)
        .cloned()
        .collect();
    let media_types_missing_in_a = op_b
        .request_media_types
        .difference(&op_a.request_media_types)
        .cloned()
        .collect();

    OperationDifference {
        method: op_a.method.clone(),
        path: op_a.path.clone(),
        parameters_missing_in_a,
        parameters_missing_in_b,
        responses_missing_in_a,
        responses_missing_in_b,
        media_types_missing_in_a,
        media_types_missing_in_b,
    }
}

/// Flattens an OpenAPI document into per-operation summaries.
fn extract_operations(openapi: &serde_json::Value) -> Vec<OperationSummary> {
    let mut operations = Vec::new();
    let Some(paths) = openapi.get("paths").and_then(|paths| paths.as_object()) else {
        return operations;
    };

    for (path, path_item) in paths {
        for method in HTTP_METHODS {
            let Some(operation) = path_item.get(method) else {
                continue;
            };

            let parameters: BTreeSet<ParameterRef> = operation
                .get("parameters")
                .and_then(|params| params.as_array())
                .map(|params| {
                    params
                        .iter()
                        .filter_map(|param| {
                            Some(ParameterRef {
                                name: param.get("name")?.as_str()?.to_string(),
                                location: param.get("in")?.as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let response_statuses: BTreeSet<String> = operation
                .get("responses")
                .and_then(|responses| responses.as_object())
                .map(|responses| responses.keys().cloned().collect())
                .unwrap_or_default();

            let request_media_types: BTreeSet<String> = operation
                .get("requestBody")
                .and_then(|body| body.get("content"))
                .and_then(|content| content.as_object())
                .map(|content| content.keys().cloned().collect())
                .unwrap_or_default();

            operations.push(OperationSummary {
                method: method.to_string(),
                path: path.clone(),
                raw_path: path.clone(),
                parameters,
                response_statuses,
                request_media_types,
            });
        }
    }

    operations
}

/// Prepares extracted operations for cross-repo alignment: strips each repo's
/// leading base prefix and canonicalizes path-template variable names.
fn normalize_paths(operations: &mut [OperationSummary]) {
    let raw_paths: BTreeSet<String> = operations.iter().map(|op| op.raw_path.clone()).collect();
    let prefix = common_base_prefix(raw_paths.iter().map(String::as_str));
    for operation in operations {
        let stripped = if prefix == "/" {
            operation.raw_path.as_str()
        } else {
            operation
                .raw_path
                .strip_prefix(prefix.as_str())
                .unwrap_or(&operation.raw_path)
        };
        operation.path = canonicalize_path(stripped);
    }
}

/// Longest shared path prefix across all routes, cut at a `/` boundary.
///
/// This is the repo's global mount prefix (e.g. `/api/v1`): stripping it lets
/// ports that mount the same API under different prefixes align. Returns `"/"`
/// when no prefix can be inferred safely (fewer than two distinct routes, or
/// the routes share nothing beyond the root).
fn common_base_prefix<'a>(paths: impl IntoIterator<Item = &'a str>) -> String {
    let mut paths: Vec<&str> = paths.into_iter().collect();
    if paths.len() < 2 {
        return "/".to_string();
    }
    paths.sort_unstable();

    let first = paths.first().expect("non-empty");
    let last = paths.last().expect("non-empty");
    let shared = first
        .chars()
        .zip(last.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a)
        .collect::<String>();

    // Cut back to the last `/` so the prefix ends on a segment boundary, and
    // require it to contain a real segment (more than the root `/`). The
    // trailing slash is dropped so stripping keeps the leading `/` of routes.
    match shared.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(end) => shared[..end].to_string(),
    }
}

/// Replaces path-template variable names with a placeholder so that
/// `/users/{user_id}` and `/users/{id}` align; differences in parameter names
/// are still reported by the per-operation comparison.
fn canonicalize_path(path: &str) -> String {
    if !path.contains('{') {
        return path.to_string();
    }
    let mut canonical = String::with_capacity(path.len());
    let mut in_template = false;
    for ch in path.chars() {
        match ch {
            '{' => {
                in_template = true;
                canonical.push('{');
            }
            '}' => {
                in_template = false;
                canonical.push('}');
            }
            _ if in_template => {}
            _ => canonical.push(ch),
        }
    }
    canonical
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process;

    const FIXTURE: &str = "test-data/python/fastapi/basic-service";

    /// Recursively copies `src` into a fresh temp dir and returns its path.
    fn copy_fixture(name: &str) -> PathBuf {
        let dest = std::env::temp_dir().join(format!(
            "charte-compare-{}-{}-{name}",
            process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        copy_dir(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(FIXTURE)
                .as_path(),
            &dest,
        );
        dest
    }

    fn copy_dir(src: &Path, dest: &Path) {
        fs::create_dir_all(dest).expect("create dir");
        for entry in fs::read_dir(src).expect("read dir") {
            let entry = entry.expect("dir entry");
            let target = dest.join(entry.file_name());
            if entry.file_type().expect("file type").is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).expect("copy file");
            }
        }
    }

    fn rewrite_source(repo: &Path, from: &str, to: &str) {
        let main = repo.join("app/main.py");
        let source = fs::read_to_string(&main).expect("read main.py");
        assert!(source.contains(from), "fixture does not contain {from:?}");
        fs::write(main, source.replace(from, to)).expect("write main.py");
    }

    #[test]
    fn identical_repos_match_fully() {
        let repo = copy_fixture("identical");
        let report = compare_repos(&repo, &repo).expect("compare");

        assert!(
            report.matched_count >= 8,
            "expected real ops, got {report:?}"
        );
        assert!(report.is_clean(), "unexpected report: {report:?}");
        assert!(report.identical);
        assert_eq!(report.differences, Vec::new());
    }

    #[test]
    fn missing_operation_detected_as_unmatched() {
        let repo_a = copy_fixture("missing-a");
        let repo_b = copy_fixture("missing-b");
        // Drop the search route from repo B only.
        rewrite_source(
            &repo_b,
            "@router.get(\"/search\", tags=[\"search\"], response_model=list[UserResponse])",
            "@router.get(\"/gone\", tags=[\"search\"], response_model=list[UserResponse])",
        );

        let report = compare_repos(&repo_a, &repo_b).expect("compare");
        assert_eq!(report.unmatched_a.len(), 1, "{report:?}");
        assert_eq!(report.unmatched_b.len(), 1, "{report:?}");
        assert_eq!(report.unmatched_a[0].method, "get");
        assert_eq!(report.unmatched_a[0].path, "/api/v1/users/search");
        assert_eq!(report.unmatched_b[0].path, "/api/v1/users/gone");
        assert!(!report.is_clean());
        assert!(!report.identical);
    }

    #[test]
    fn parameter_mismatch_detected_on_matched_pair() {
        let repo_a = copy_fixture("param-a");
        let repo_b = copy_fixture("param-b");
        rewrite_source(
            &repo_b,
            "q: Annotated[str, Query(min_length=2)]",
            "query: Annotated[str, Query(min_length=2)]",
        );

        let report = compare_repos(&repo_a, &repo_b).expect("compare");
        assert_eq!(report.unmatched_a, Vec::new(), "{report:?}");
        assert_eq!(report.unmatched_b, Vec::new(), "{report:?}");
        assert_eq!(report.differences.len(), 1, "{report:?}");

        let diff = &report.differences[0];
        assert_eq!(diff.method, "get");
        assert_eq!(diff.path, "/api/v1/users/search");
        assert_eq!(
            diff.parameters_missing_in_b,
            vec![ParameterRef {
                name: "q".to_string(),
                location: "query".to_string(),
            }]
        );
        assert_eq!(
            diff.parameters_missing_in_a,
            vec![ParameterRef {
                name: "query".to_string(),
                location: "query".to_string(),
            }]
        );
        assert!(!report.is_clean());
    }

    #[test]
    fn response_status_mismatch_detected_on_matched_pair() {
        let repo_a = copy_fixture("status-a");
        let repo_b = copy_fixture("status-b");
        rewrite_source(&repo_b, "status_code=201", "status_code=202");

        let report = compare_repos(&repo_a, &repo_b).expect("compare");
        assert!(
            report.unmatched_a.is_empty() && report.unmatched_b.is_empty(),
            "{report:?}"
        );
        let diff = report
            .differences
            .iter()
            .find(|diff| diff.method == "post" && diff.path == "/api/v1/users/")
            .expect("post users diff");
        assert_eq!(diff.responses_missing_in_b, vec!["201"]);
        assert_eq!(diff.responses_missing_in_a, vec!["202"]);
        assert!(!report.is_clean());
    }

    #[test]
    fn base_prefixes_are_stripped_for_alignment() {
        let repo_a = copy_fixture("prefix-a");
        let repo_b = copy_fixture("prefix-b");

        // Mount every route of repo A under /api/v1 and the port (repo B)
        // under /v9, so each repo's global base prefix differs but is
        // uniformly inferable from its route set.
        for repo in [&repo_a, &repo_b] {
            rewrite_source(
                repo,
                "@app.get(\"/maybe-user\"",
                "@app.get(\"/ROOT/maybe-user\"",
            );
            rewrite_source(
                repo,
                "@app.post(\"/api-keys/rotate\")",
                "@app.post(\"/ROOT/api-keys/rotate\")",
            );
            rewrite_source(repo, "@app.get(\"/health\"", "@app.get(\"/ROOT/health\"");
            rewrite_source(
                repo,
                "@app.get(\"/raw-response\")",
                "@app.get(\"/ROOT/raw-response\")",
            );
        }
        let root_b = "/v9";
        rewrite_source(&repo_a, "/ROOT/", "/api/v1/");
        rewrite_source(
            &repo_b,
            "prefix=\"/api/v1\"",
            &format!("prefix=\"{root_b}\""),
        );
        rewrite_source(&repo_b, "/ROOT/", &format!("{root_b}/"));

        let report = compare_repos(&repo_a, &repo_b).expect("compare");
        assert!(report.is_clean(), "prefix stripping failed: {report:?}");
        assert!(report.identical);
    }

    #[test]
    fn common_base_prefix_only_cuts_shared_segments() {
        assert_eq!(
            common_base_prefix(["/api/v1/users", "/api/v1/items"]),
            "/api/v1"
        );
        assert_eq!(common_base_prefix(["/users", "/items"]), "/");
        assert_eq!(common_base_prefix(["/solo"]), "/");
        // Shared prefix must end on a segment boundary.
        assert_eq!(common_base_prefix(["/api-one/x", "/api-two/y"]), "/");
    }

    fn summary(raw_path: &str) -> OperationSummary {
        OperationSummary {
            method: "get".to_string(),
            path: raw_path.to_string(),
            raw_path: raw_path.to_string(),
            parameters: BTreeSet::new(),
            response_statuses: BTreeSet::new(),
            request_media_types: BTreeSet::new(),
        }
    }

    #[test]
    fn template_variables_canonicalize_for_matching() {
        assert_eq!(canonicalize_path("/users/{user_id}"), "/users/{}");
        assert_eq!(
            canonicalize_path("/files/{name}/lines/{line_no}"),
            "/files/{}/lines/{}"
        );
        assert_eq!(canonicalize_path("/plain"), "/plain");

        let mut ops = vec![summary("/users/{user_id}")];
        let mut other = vec![summary("/users/{id}")];
        normalize_paths(&mut ops);
        normalize_paths(&mut other);
        assert_eq!(ops[0].path, "/users/{}");
        assert_eq!(other[0].path, "/users/{}");
        assert_eq!(ops[0].key(), other[0].key());
    }

    #[test]
    fn normalize_paths_keeps_routes_when_no_prefix_is_inferable() {
        let mut ops = vec![summary("/health"), summary("/users/{id}")];
        normalize_paths(&mut ops);
        assert_eq!(ops[0].path, "/health");
        assert_eq!(ops[1].path, "/users/{}");
    }
}
