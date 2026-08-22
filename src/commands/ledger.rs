//! `ledger` command: append-only audit ledger of extraction history.
//!
//! Each `charte ledger record` run extracts the repository's facts, reduces
//! them to a summary, and appends one JSONL record to
//! `<repo>/.charte-ledger.jsonl`. Every record's hash is SHA-256 over the
//! canonical JSON of `{prev_hash, timestamp, facts_summary}`, chaining each
//! line to its predecessor (genesis `prev_hash` is 64 zeros). Any mutation of
//! any stored field therefore breaks every subsequent hash in the chain.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::commands::{Outcome, print_json};
use crate::facts::ExtractionFact;

/// Name of the ledger file inside the target repo directory.
pub const LEDGER_FILE: &str = ".charte-ledger.jsonl";
/// `prev_hash` of the first record.
const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum LedgerAction {
    /// Append the current extraction to the ledger.
    Record,
    /// Verify ledger integrity (hash chain).
    Verify,
    /// Print the per-endpoint history report.
    Report,
}

#[derive(Debug, clap::Args)]
pub struct LedgerArgs {
    pub repo: PathBuf,
    #[command(subcommand)]
    pub action: LedgerAction,
}

// ---------------------------------------------------------------------------
// Ledger records
// ---------------------------------------------------------------------------

/// One appended line of the JSONL ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LedgerRecord {
    /// Unix epoch seconds at recording time.
    pub timestamp: u64,
    /// SHA-256 hex digest over canonical `{prev_hash, timestamp, facts_summary}`.
    pub hash: String,
    /// Hash of the previous record (`GENESIS_HASH` for the first entry).
    pub prev_hash: String,
    /// Reduced view of the extraction covered by this record.
    pub facts_summary: FactsSummary,
}

/// The part of an extraction that the ledger retains per entry.
///
/// `deprecated_paths` carries which paths carry a deprecation signal so that
/// `Report` can surface added/removed/deprecated transitions over time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FactsSummary {
    pub operation_count: usize,
    pub path_list: Vec<String>,
    pub deprecated_paths: Vec<String>,
}

impl FactsSummary {
    fn contains(&self, path: &str) -> bool {
        self.path_list.iter().any(|p| p == path)
    }
}

/// Compute the chained hash for one record from its stored fields.
fn record_hash(prev_hash: &str, timestamp: u64, summary: &FactsSummary) -> String {
    let preimage = serde_json::json!({
        "facts_summary": summary,
        "prev_hash": prev_hash,
        "timestamp": timestamp,
    });
    let mut hasher = Sha256::new();
    hasher.update(canonical_json(&preimage).as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Serialize JSON with recursively sorted object keys and no whitespace, so a
/// hash preimage is stable regardless of map construction order.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(&map[k])
                    )
                })
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => {
            let body: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", body.join(","))
        }
        other => other.to_string(),
    }
}

/// Path of the ledger file for a repo directory.
fn ledger_path(repo: &Path) -> PathBuf {
    repo.join(LEDGER_FILE)
}

/// Parse every line of the ledger file into a [`LedgerRecord`].
///
/// Fails on a missing file or any malformed record.
fn load_records(path: &Path) -> std::io::Result<Vec<LedgerRecord>> {
    let file = std::fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut records = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record: LedgerRecord = serde_json::from_str(&line).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "{}:{}: malformed ledger record: {error}",
                    path.display(),
                    index + 1
                ),
            )
        })?;
        records.push(record);
    }
    Ok(records)
}

/// Replay the hash chain, returning the first violation found.
fn verify_chain(records: &[LedgerRecord]) -> Result<(), String> {
    let mut prev_hash = GENESIS_HASH.to_string();
    for (index, record) in records.iter().enumerate() {
        if record.prev_hash != prev_hash {
            return Err(format!(
                "record {}: prev_hash {} does not match previous hash {prev_hash}",
                index + 1,
                record.prev_hash
            ));
        }
        let expected = record_hash(&record.prev_hash, record.timestamp, &record.facts_summary);
        if record.hash != expected {
            return Err(format!(
                "record {}: hash mismatch (stored {}, recomputed {expected})",
                index + 1,
                record.hash
            ));
        }
        prev_hash = record.hash.clone();
    }
    Ok(())
}

/// Append one record for `summary`, chaining onto whatever the file ends with.
fn append_record(repo: &Path, summary: &FactsSummary) -> std::io::Result<LedgerRecord> {
    let path = ledger_path(repo);
    let prev_hash = match std::fs::File::open(&path) {
        Ok(_) => load_records(&path)?
            .last()
            .map(|last| last.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => GENESIS_HASH.to_string(),
        Err(error) => return Err(error),
    };
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let hash = record_hash(&prev_hash, timestamp, summary);
    let record = LedgerRecord {
        timestamp,
        hash,
        prev_hash,
        facts_summary: summary.clone(),
    };
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let line = serde_json::to_string(&record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    writeln!(file, "{line}")?;
    Ok(record)
}

/// Reduce extracted facts into the ledger summary.
fn summarize(facts: &[ExtractionFact]) -> FactsSummary {
    // route_id -> path, so deprecation facts can be resolved to paths.
    let mut routes: BTreeMap<String, String> = BTreeMap::new();
    let mut deprecated_routes: BTreeSet<String> = BTreeSet::new();
    for fact in facts {
        match fact {
            ExtractionFact::Route(route) => {
                routes.insert(route.id.clone(), route.path.clone());
            }
            ExtractionFact::Deprecation(deprecation) => {
                deprecated_routes.insert(deprecation.route_id.clone());
            }
            _ => {}
        }
    }
    let path_set: BTreeSet<String> = routes.values().cloned().collect();
    let deprecated_paths: BTreeSet<String> = deprecated_routes
        .into_iter()
        .filter_map(|route_id| routes.get(&route_id).cloned())
        .collect();
    FactsSummary {
        operation_count: routes.len(),
        path_list: path_set.into_iter().collect(),
        deprecated_paths: deprecated_paths.into_iter().collect(),
    }
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum StatusChangeKind {
    Added,
    Removed,
    Deprecated,
}

#[derive(Debug, Serialize)]
struct StatusChange {
    timestamp: u64,
    change: StatusChangeKind,
}

#[derive(Debug, Serialize)]
struct PathTimeline {
    path: String,
    first_seen: u64,
    last_seen: u64,
    status_changes: Vec<StatusChange>,
}

#[derive(Debug, Serialize)]
struct LedgerReport {
    entries: usize,
    paths: Vec<PathTimeline>,
}

/// Build the per-path timeline by replaying entries in order.
///
/// A path is *added* when it appears after being absent (or at the start),
/// *removed* when it disappears, and *deprecated* when its deprecation flag
/// turns on between two consecutive entries where it is present.
fn build_report(records: &[LedgerRecord]) -> LedgerReport {
    #[derive(Default)]
    struct State {
        present: bool,
        deprecated: bool,
        timeline: Option<(u64, u64, Vec<StatusChange>)>, // first_seen, last_seen, changes
    }
    let mut states: BTreeMap<String, State> = BTreeMap::new();

    for record in records {
        let ts = record.timestamp;
        let summary = &record.facts_summary;
        let now_deprecated: BTreeSet<&str> = summary
            .deprecated_paths
            .iter()
            .map(String::as_str)
            .collect();

        for path in &summary.path_list {
            let state = states.entry(path.clone()).or_default();
            if !state.present {
                let changes = vec![StatusChange {
                    timestamp: ts,
                    change: StatusChangeKind::Added,
                }];
                state.present = true;
                state.deprecated = false;
                state.timeline = Some((ts, ts, changes));
            } else if let Some((_, last_seen, _)) = state.timeline.as_mut() {
                *last_seen = ts;
            }
            let newly_deprecated = now_deprecated.contains(path.as_str()) && !state.deprecated;
            if newly_deprecated && let Some((_, _, changes)) = state.timeline.as_mut() {
                changes.push(StatusChange {
                    timestamp: ts,
                    change: StatusChangeKind::Deprecated,
                });
            }
            state.deprecated = now_deprecated.contains(path.as_str());
        }

        // Paths known but absent from this entry were removed.
        let absent: Vec<String> = states
            .iter()
            .filter(|(path, state)| state.present && !summary.contains(path))
            .map(|(path, _)| path.clone())
            .collect();
        for path in absent {
            let state = states.get_mut(&path).expect("absent came from states");
            state.present = false;
            state.deprecated = false;
            if let Some((_, last_seen, changes)) = state.timeline.as_mut() {
                *last_seen = ts;
                changes.push(StatusChange {
                    timestamp: ts,
                    change: StatusChangeKind::Removed,
                });
            }
        }
    }

    let paths = states
        .into_iter()
        .map(|(path, state)| {
            let (first_seen, last_seen, status_changes) =
                state.timeline.expect("every visited path gains a timeline");
            PathTimeline {
                path,
                first_seen,
                last_seen,
                status_changes,
            }
        })
        .collect();
    LedgerReport {
        entries: records.len(),
        paths,
    }
}

// Entry point
// ---------------------------------------------------------------------------

pub fn run(args: &LedgerArgs) -> std::io::Result<Outcome> {
    match args.action {
        LedgerAction::Record => {
            let result = crate::generate(&args.repo).map_err(std::io::Error::other)?;
            let summary = summarize(&result.facts);
            let record = append_record(&args.repo, &summary)?;
            println!(
                "recorded {}..{} ({} operations, {} paths) -> {}",
                &record.hash[..16],
                &record.hash[56..],
                summary.operation_count,
                summary.path_list.len(),
                ledger_path(&args.repo).display()
            );
            Ok(Outcome::Ok)
        }
        LedgerAction::Verify => {
            let path = ledger_path(&args.repo);
            let records = load_records(&path)?;
            match verify_chain(&records) {
                Ok(()) => {
                    println!("OK ({} records)", records.len());
                    Ok(Outcome::Ok)
                }
                Err(reason) => {
                    eprintln!("TAMPERED: {reason}");
                    Ok(Outcome::Fail(1))
                }
            }
        }
        LedgerAction::Report => {
            let records = load_records(&ledger_path(&args.repo))?;
            print_json(&build_report(&records))?;
            Ok(Outcome::Ok)
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::process;

    use crate::facts::{Confidence, DeprecationFact, RouteFact, SourceSpan};

    /// Isolated temp dir unique per call (no tempfile dependency).
    fn temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "charte-ledger-test-{}-{}-{label}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn span() -> SourceSpan {
        SourceSpan {
            file: "src/main.go".to_string(),
            byte_start: 0,
            byte_end: 10,
            start_line: 1,
            start_column: 1,
            end_line: 2,
            end_column: 5,
            node_kind: "function_declaration".to_string(),
            extraction_reason: "test fixture".to_string(),
        }
    }

    fn route(id: &str, method: &str, path: &str) -> ExtractionFact {
        ExtractionFact::Route(RouteFact {
            schema_version: 1,
            id: id.to_string(),
            adapter_id: "test".to_string(),
            method: method.to_string(),
            path: path.to_string(),
            handler: format!("handlers::{id}"),
            confidence: Confidence::Exact,
            source_span: span(),
            extraction_reason: "test route".to_string(),
        })
    }
    fn deprecation(route_id: &str) -> ExtractionFact {
        ExtractionFact::Deprecation(DeprecationFact {
            schema_version: 1,
            id: format!("dep-{route_id}"),
            adapter_id: "test".to_string(),
            route_id: route_id.to_string(),
            note: None,
            source_span: span(),
            extraction_reason: "deprecated annotation".to_string(),
        })
    }

    #[test]
    fn summarize_counts_operations_paths_and_deprecations() {
        let facts = vec![
            route("r1", "GET", "/users"),
            route("r2", "POST", "/users"),
            route("r3", "DELETE", "/items/{{id}}"),
            deprecation("r2"),
            // A deprecation pointing at an unknown route must not surface.
            deprecation("missing-route"),
        ];
        let summary = summarize(&facts);
        assert_eq!(summary.operation_count, 3);
        assert_eq!(
            summary.path_list,
            vec!["/items/{{id}}".to_string(), "/users".to_string()]
        );
        assert_eq!(summary.deprecated_paths, vec!["/users".to_string()]);
    }

    #[test]
    fn record_creates_ledger_with_valid_chain() {
        let repo = temp_repo("create");
        assert!(!ledger_path(&repo).exists());

        let first = append_record(
            &repo,
            &FactsSummary {
                operation_count: 1,
                path_list: vec!["/a".to_string()],
                deprecated_paths: vec![],
            },
        )
        .unwrap();
        let second = append_record(
            &repo,
            &FactsSummary {
                operation_count: 2,
                path_list: vec!["/a".to_string(), "/b".to_string()],
                deprecated_paths: vec![],
            },
        )
        .unwrap();

        assert_eq!(second.prev_hash, first.hash);
        let records = load_records(&ledger_path(&repo)).unwrap();
        assert_eq!(records.len(), 2);
        verify_chain(&records).unwrap();
        std::fs::remove_dir_all(&repo).ok();
    }

    #[test]
    fn verify_passes_untampered_ledger() {
        let repo = temp_repo("verify-ok");
        for i in 0..4 {
            append_record(
                &repo,
                &FactsSummary {
                    operation_count: i,
                    path_list: vec![format!("/p{i}")],
                    deprecated_paths: vec![],
                },
            )
            .unwrap();
        }
        let records = load_records(&ledger_path(&repo)).unwrap();
        assert_eq!(records.len(), 4);
        verify_chain(&records).expect("untampered chain must verify");
        std::fs::remove_dir_all(&repo).ok();
    }

    #[test]
    fn verify_detects_tampering_anywhere_in_the_chain() {
        let repo = temp_repo("verify-bad");
        for i in 0..3 {
            append_record(
                &repo,
                &FactsSummary {
                    operation_count: i + 1,
                    path_list: vec![format!("/p{i}")],
                    deprecated_paths: vec![],
                },
            )
            .unwrap();
        }
        let path = ledger_path(&repo);

        // Tamper with the middle record's summary.
        let mut records = load_records(&path).unwrap();
        records[1].facts_summary.operation_count = 999;
        rewrite(&path, &records);
        let reloaded = load_records(&path).unwrap();
        assert!(
            verify_chain(&reloaded).is_err(),
            "edited middle record must break the chain"
        );

        // Tamper with the LAST record too: its own hash no longer matches.
        let mut records = load_records(&path).unwrap();
        records[2].timestamp += 60;
        rewrite(&path, &records);
        let reloaded = load_records(&path).unwrap();
        assert!(
            verify_chain(&reloaded).is_err(),
            "edited last record must fail"
        );

        // Reordering without rehashing breaks the linkage too.
        let mut records = load_records(&path).unwrap();
        records.swap(0, 1);
        rewrite(&path, &records);
        let reloaded = load_records(&path).unwrap();
        assert!(verify_chain(&reloaded).is_err());
        std::fs::remove_dir_all(&repo).ok();
    }

    fn rewrite(path: &Path, records: &[LedgerRecord]) {
        let mut file = std::fs::File::create(path).unwrap();
        for record in records {
            writeln!(file, "{}", serde_json::to_string(record).unwrap()).unwrap();
        }
    }

    #[test]
    fn report_shows_added_removed_and_deprecated_history() {
        let records = vec![
            LedgerRecord {
                timestamp: 100,
                hash: "h1".to_string(),
                prev_hash: GENESIS_HASH.to_string(),
                facts_summary: FactsSummary {
                    operation_count: 2,
                    path_list: vec!["/users".to_string()],
                    deprecated_paths: vec![],
                },
            },
            LedgerRecord {
                timestamp: 200,
                hash: "h2".to_string(),
                prev_hash: "h1".to_string(),
                facts_summary: FactsSummary {
                    operation_count: 2,
                    path_list: vec!["/users".to_string(), "/orders".to_string()],
                    deprecated_paths: vec!["/users".to_string()],
                },
            },
            LedgerRecord {
                timestamp: 300,
                hash: "h3".to_string(),
                prev_hash: "h2".to_string(),
                facts_summary: FactsSummary {
                    operation_count: 1,
                    path_list: vec!["/orders".to_string()],
                    deprecated_paths: vec![],
                },
            },
        ];

        let report = build_report(&records);
        assert_eq!(report.entries, 3);
        let by_path: BTreeMap<&str, &PathTimeline> =
            report.paths.iter().map(|t| (t.path.as_str(), t)).collect();

        let users = by_path["/users"];
        assert_eq!(users.first_seen, 100);
        assert_eq!(users.last_seen, 300); // removal observed at ts 300
        assert_eq!(
            users
                .status_changes
                .iter()
                .map(|c| c.change)
                .collect::<Vec<_>>(),
            vec![
                StatusChangeKind::Added,
                StatusChangeKind::Deprecated,
                StatusChangeKind::Removed
            ]
        );
        assert_eq!(users.status_changes[0].timestamp, 100);

        let orders = by_path["/orders"];
        assert_eq!(orders.first_seen, 200);
        assert_eq!(orders.last_seen, 300);
        assert_eq!(
            orders
                .status_changes
                .iter()
                .map(|c| c.change)
                .collect::<Vec<_>>(),
            vec![StatusChangeKind::Added]
        );
    }

    #[test]
    fn canonical_json_sorts_keys_recursively() {
        let value = serde_json::json!({
            "b": 1,
            "a": { "z": [3, {"y": 2, "x": 1}], "m": true },
        });
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"m":true,"z":[3,{"x":1,"y":2}]},"b":1}"#
        );
    }

    #[test]
    fn report_serializes_as_stable_json() {
        let records = vec![LedgerRecord {
            timestamp: 42,
            hash: "h".to_string(),
            prev_hash: GENESIS_HASH.to_string(),
            facts_summary: FactsSummary {
                operation_count: 1,
                path_list: vec!["/only".to_string()],
                deprecated_paths: vec![],
            },
        }];
        let json = serde_json::to_value(build_report(&records)).unwrap();
        assert_eq!(json["entries"], 1);
        assert_eq!(json["paths"][0]["path"], "/only");
        assert_eq!(json["paths"][0]["status_changes"][0]["change"], "added");
    }
}
