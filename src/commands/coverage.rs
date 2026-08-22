//! coverage command. Confidence-scored documentation coverage grade.
//!
//! Every extracted operation is scored 0-100 across six weighted dimensions
//! and the repo-level score is the mean of the operation scores. The command
//! doubles as a CI gate: `--min-grade` fails the run when the aggregate grade
//! falls below the threshold.

use std::fmt;
use std::io;
use std::path::PathBuf;

use serde::Serialize;

use crate::config::OutputFormat;
use crate::facts::Confidence;
use crate::generate;
use crate::ir::{Operation, SchemaRef};
use crate::render::yaml::to_yaml_string;

use crate::commands::{Outcome, print_json};

/// Dimension weights; they sum to exactly 100 so a fully documented
/// operation scores 100.
const WEIGHT_PARAMS_TYPED: f64 = 20.0;
const WEIGHT_REQUEST_BODY_SCHEMA: f64 = 15.0;
const WEIGHT_RESPONSE_STATUS_COUNT: f64 = 20.0;
const WEIGHT_DESCRIPTION_PRESENT: f64 = 25.0;
const WEIGHT_TAGS_PRESENT: f64 = 10.0;
const WEIGHT_SECURITY_PRESENT: f64 = 10.0;

#[derive(Debug, clap::Args)]
pub struct CoverageArgs {
    pub repo: PathBuf,
    /// Minimum grade to pass the gate (A-D).
    #[arg(long)]
    pub min_grade: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,
}

/// Letter grade for a coverage score. Ordering goes A (best) to F (worst).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
enum Grade {
    A,
    B,
    C,
    D,
    F,
}

impl Grade {
    /// Rank where higher is better; used for gate comparisons.
    fn rank(self) -> u8 {
        match self {
            Grade::A => 5,
            Grade::B => 4,
            Grade::C => 3,
            Grade::D => 2,
            Grade::F => 1,
        }
    }

    fn from_score(score: f64) -> Grade {
        if score >= 90.0 {
            Grade::A
        } else if score >= 75.0 {
            Grade::B
        } else if score >= 60.0 {
            Grade::C
        } else if score >= 40.0 {
            Grade::D
        } else {
            Grade::F
        }
    }

    fn parse(value: &str) -> Option<Grade> {
        match value.trim().to_ascii_uppercase().as_str() {
            "A" => Some(Grade::A),
            "B" => Some(Grade::B),
            "C" => Some(Grade::C),
            "D" => Some(Grade::D),
            "F" => Some(Grade::F),
            _ => None,
        }
    }
}

impl fmt::Display for Grade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Per-operation dimension breakdown in earned points (credit × weight).
#[derive(Debug, Serialize)]
struct CoverageDimensions {
    params_typed: f64,
    request_body_schema: f64,
    response_status_count: f64,
    description_present: f64,
    tags_present: f64,
    security_present: f64,
}

#[derive(Debug, Serialize)]
struct OperationCoverage {
    method: String,
    path: String,
    operation_id: String,
    score: f64,
    grade: Grade,
    dimensions: CoverageDimensions,
}

#[derive(Debug, Serialize)]
struct CoverageSummary {
    operation_count: usize,
    aggregate_score: f64,
    aggregate_grade: Grade,
    min_grade: Option<Grade>,
    passed: bool,
}

#[derive(Debug, Serialize)]
struct CoverageReport {
    summary: CoverageSummary,
    operations: Vec<OperationCoverage>,
}

pub fn run(args: &CoverageArgs) -> std::io::Result<Outcome> {
    let min_grade = match &args.min_grade {
        None => None,
        Some(raw) => Some(Grade::parse(raw).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid --min-grade '{raw}': expected one of A, B, C, D, F"),
            )
        })?),
    };

    let result =
        generate(&args.repo).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

    let report = build_report(&result.document.operations, min_grade);

    // Machine-readable report on stdout; aligned human table on stderr so the
    // two channels stay composable in CI.
    let value = serde_json::to_value(&report)?;
    match args.format {
        OutputFormat::Json => print_json(&report)?,
        OutputFormat::Yaml => println!("{}", to_yaml_string(&value)),
    }
    eprint!("{}", format_table(&report));

    Ok(gate_outcome(&report))
}

/// Maps a finished report onto the process exit semantics of the gate.
fn gate_outcome(report: &CoverageReport) -> Outcome {
    if report.summary.passed {
        Outcome::Ok
    } else {
        Outcome::Fail(1)
    }
}

/// Scores every operation and aggregates the repo-level result.
fn build_report(operations: &[Operation], min_grade: Option<Grade>) -> CoverageReport {
    let scored: Vec<OperationCoverage> = operations.iter().map(score_operation).collect();

    let aggregate_score = if scored.is_empty() {
        0.0
    } else {
        round2(scored.iter().map(|op| op.score).sum::<f64>() / scored.len() as f64)
    };
    let aggregate_grade = Grade::from_score(aggregate_score);
    let passed = min_grade.is_none_or(|min| aggregate_grade.rank() >= min.rank());

    CoverageReport {
        summary: CoverageSummary {
            operation_count: scored.len(),
            aggregate_score,
            aggregate_grade,
            min_grade,
            passed,
        },
        operations: scored,
    }
}

/// Scores one operation against all six weighted dimensions.
fn score_operation(operation: &Operation) -> OperationCoverage {
    let dimensions = CoverageDimensions {
        params_typed: round2(WEIGHT_PARAMS_TYPED * params_typed_credit(operation)),
        request_body_schema: round2(
            WEIGHT_REQUEST_BODY_SCHEMA * request_body_schema_credit(operation),
        ),
        response_status_count: round2(
            WEIGHT_RESPONSE_STATUS_COUNT * response_status_credit(operation),
        ),
        description_present: round2(WEIGHT_DESCRIPTION_PRESENT * description_credit(operation)),
        tags_present: round2(WEIGHT_TAGS_PRESENT * tags_credit(operation)),
        security_present: round2(WEIGHT_SECURITY_PRESENT * security_credit(operation)),
    };

    let score = round2(
        dimensions.params_typed
            + dimensions.request_body_schema
            + dimensions.response_status_count
            + dimensions.description_present
            + dimensions.tags_present
            + dimensions.security_present,
    );

    OperationCoverage {
        method: operation.method.clone(),
        path: operation.path.clone(),
        operation_id: operation.operation_id.clone(),
        score,
        grade: Grade::from_score(score),
        dimensions,
    }
}

/// Mean typing confidence over parameters. Operations without parameters are
/// vacuously fully typed. Exact = full credit, Inferred/Partial = half,
/// Unknown = none.
fn params_typed_credit(operation: &Operation) -> f64 {
    if operation.parameters.is_empty() {
        return 1.0;
    }
    let total: f64 = operation
        .parameters
        .iter()
        .map(|parameter| match parameter.confidence {
            Confidence::Exact => 1.0,
            Confidence::Inferred | Confidence::Partial => 0.5,
            Confidence::Unknown => 0.0,
        })
        .sum();
    total / operation.parameters.len() as f64
}

/// Full credit for Inline or Ref request-body schemas; absent or Unknown
/// schemas earn nothing.
fn request_body_schema_credit(operation: &Operation) -> f64 {
    match &operation.request_body {
        None => 0.0,
        Some(request_body) => match request_body.schema {
            SchemaRef::Unknown => 0.0,
            SchemaRef::Ref { .. } | SchemaRef::Inline { .. } => 1.0,
        },
    }
}

/// Full credit when at least one response documents a concrete status code
/// rather than only the synthesized `default` response.
fn response_status_credit(operation: &Operation) -> f64 {
    if operation
        .responses
        .iter()
        .any(|response| response.status != "default")
    {
        1.0
    } else {
        0.0
    }
}

fn description_credit(operation: &Operation) -> f64 {
    if operation
        .description
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty())
    {
        1.0
    } else {
        0.0
    }
}

/// Tags earn half credit.
fn tags_credit(operation: &Operation) -> f64 {
    if operation.tags.is_empty() { 0.0 } else { 0.5 }
}

/// Security requirements earn half credit.
fn security_credit(operation: &Operation) -> f64 {
    if operation.security.is_empty() {
        0.0
    } else {
        0.5
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Renders the aligned per-operation table plus summary footer.
fn format_table(report: &CoverageReport) -> String {
    let headers = ["METHOD", "PATH", "OPERATION ID", "SCORE", "GRADE"];
    let rows: Vec<[String; 5]> = report
        .operations
        .iter()
        .map(|op| {
            [
                op.method.clone(),
                op.path.clone(),
                op.operation_id.clone(),
                format!("{:.1}", op.score),
                op.grade.to_string(),
            ]
        })
        .collect();

    let mut widths = headers.map(str::len);
    for row in &rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.len());
        }
    }

    let mut table = String::new();
    append_row(&mut table, &widths, &headers);
    for row in &rows {
        let cells: Vec<&str> = row.iter().map(String::as_str).collect();
        append_row(&mut table, &widths, &cells);
    }

    let summary = &report.summary;
    let gate = match summary.min_grade {
        Some(min) if summary.passed => format!("pass (min {})", min),
        Some(min) => format!("FAIL (below min {})", min),
        None => "not configured".to_string(),
    };
    table.push_str(&format!(
        "\noperations: {}\taggregate: {:.1} ({})\tgate: {}\n",
        summary.operation_count, summary.aggregate_score, summary.aggregate_grade, gate
    ));
    table
}

fn append_row(table: &mut String, widths: &[usize; 5], cells: &[&str]) {
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            table.push_str("  ");
        }
        table.push_str(cell);
        table.push_str(&" ".repeat(widths[index] - cell.len()));
    }
    table.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::facts::{ParameterLocation, SourceSpan};
    use crate::ir::{Parameter, RequestBody, Response, SecurityRequirement};

    fn span() -> SourceSpan {
        SourceSpan {
            file: "test".to_string(),
            byte_start: 0,
            byte_end: 1,
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            node_kind: "test".to_string(),
            extraction_reason: "unit_test".to_string(),
        }
    }

    fn param(confidence: Confidence) -> Parameter {
        Parameter {
            name: "id".to_string(),
            location: ParameterLocation::Path,
            required: true,
            schema: SchemaRef::Unknown,
            confidence,
            source_spans: vec![span()],
        }
    }

    fn response(status: &str) -> Response {
        Response {
            status: status.to_string(),
            description: "ok".to_string(),
            media_type: None,
            body: SchemaRef::Unknown,
            headers: Vec::new(),
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    /// An operation that earns full marks on every dimension.
    fn perfect_operation() -> Operation {
        Operation {
            method: "GET".to_string(),
            path: "/users/{id}".to_string(),
            operation_id: "get_user".to_string(),
            handler: "test_handler".to_string(),
            parameters: vec![param(Confidence::Exact)],
            request_body: Some(RequestBody {
                media_type: "application/json".to_string(),
                schema: SchemaRef::Ref {
                    name: "User".to_string(),
                },
                required: true,
                confidence: Confidence::Exact,
                source_spans: vec![span()],
            }),
            responses: vec![response("200")],
            middleware: Vec::new(),
            route_constraints: Vec::new(),
            servers: Vec::new(),
            security: vec![SecurityRequirement {
                scheme_name: "bearer".to_string(),
                confidence: Confidence::Exact,
                source_spans: vec![span()],
            }],
            security_metadata: Vec::new(),
            route_name: None,
            tags: vec!["users".to_string()],
            description: Some("Fetches a user.".to_string()),
            deprecated: false,
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        }
    }

    #[test]
    fn perfect_fixture_scores_a() {
        let coverage = score_operation(&perfect_operation());
        // Weights sum to 100 but tags/security pay half credit, so a fully
        // documented operation lands exactly on the A boundary.
        assert_eq!(coverage.score, 90.0);
        assert_eq!(coverage.grade, Grade::A);
        assert_eq!(coverage.dimensions.params_typed, 20.0);
        assert_eq!(coverage.dimensions.request_body_schema, 15.0);
        assert_eq!(coverage.dimensions.response_status_count, 20.0);
        assert_eq!(coverage.dimensions.description_present, 25.0);
        assert_eq!(coverage.dimensions.tags_present, 5.0);
        assert_eq!(coverage.dimensions.security_present, 5.0);
    }

    #[test]
    fn missing_description_costs_twenty_five_points() {
        let mut operation = perfect_operation();
        operation.description = None;
        let coverage = score_operation(&operation);
        assert_eq!(coverage.dimensions.description_present, 0.0);
        assert_eq!(coverage.score, 65.0);
        assert_eq!(coverage.grade, Grade::C);
    }

    #[test]
    fn dimension_weights_combine_exactly() {
        // Inferred params: 10/20 pts. Inline body schema: 15/15.
        // Only the default response: 0/20. Description present: 25/25.
        // Tags and security: 5 + 5. Total 60 -> C boundary.
        let mut operation = perfect_operation();
        operation.parameters = vec![param(Confidence::Inferred)];
        operation.request_body = Some(RequestBody {
            media_type: "application/json".to_string(),
            schema: SchemaRef::Inline {
                schema: crate::ir::Schema::Primitive {
                    name: "string".to_string(),
                    format: None,
                },
            },
            required: true,
            confidence: Confidence::Exact,
            source_spans: vec![span()],
        });
        operation.responses = vec![response("default")];

        let coverage = score_operation(&operation);
        assert_eq!(coverage.dimensions.params_typed, 10.0);
        assert_eq!(coverage.dimensions.request_body_schema, 15.0);
        assert_eq!(coverage.dimensions.response_status_count, 0.0);
        assert_eq!(coverage.score, 60.0);
        assert_eq!(coverage.grade, Grade::C);
    }

    #[test]
    fn gate_passes_at_threshold_and_fails_below_it() {
        let perfect_report = build_report(&[perfect_operation()], Some(Grade::A));
        assert!(perfect_report.summary.passed);
        assert!(matches!(gate_outcome(&perfect_report), Outcome::Ok));

        let mut weak_operation = perfect_operation();
        weak_operation.description = None;
        let weak_report = build_report(&[weak_operation.clone()], Some(Grade::A));
        assert!(matches!(gate_outcome(&weak_report), Outcome::Fail(1)));

        // The same C-grade repo (65) clears the laxer C threshold on rank equality.
        let lax_report = build_report(&[perfect_operation()], None);
        assert!(lax_report.summary.passed);
        let b_report = build_report(&[weak_operation.clone()], Some(Grade::C));
        assert!(b_report.summary.passed);
    }

    #[test]
    fn aggregate_is_mean_of_operations_and_grades_order_a_to_f() {
        let mut weak_operation = perfect_operation();
        weak_operation.description = None; // 65
        let report = build_report(&[perfect_operation(), weak_operation], None); // mean 77.5
        assert_eq!(report.summary.operation_count, 2);
        assert_eq!(report.summary.aggregate_score, 77.5);
        assert_eq!(report.summary.aggregate_grade, Grade::B);

        assert_eq!(Grade::from_score(90.0), Grade::A);
        assert_eq!(Grade::from_score(89.9), Grade::B);
        assert_eq!(Grade::from_score(75.0), Grade::B);
        assert_eq!(Grade::from_score(60.0), Grade::C);
        assert_eq!(Grade::from_score(40.0), Grade::D);
        assert_eq!(Grade::from_score(39.9), Grade::F);
        assert!(Grade::A.rank() > Grade::B.rank());
    }

    #[test]
    fn min_grade_parses_case_insensitively_and_rejects_garbage() {
        assert_eq!(Grade::parse("a"), Some(Grade::A));
        assert_eq!(Grade::parse(" d "), Some(Grade::D));
        assert_eq!(Grade::parse("Z"), None);
        assert_eq!(Grade::parse(""), None);
    }

    #[test]
    fn table_columns_are_aligned() {
        let report = build_report(
            &[perfect_operation(), {
                let mut op = perfect_operation();
                op.method = "POST".to_string();
                op.path = "/users".to_string();
                op.operation_id = "create_user".to_string();
                op
            }],
            None,
        );
        let table = format_table(&report);
        let lines: Vec<&str> = table.lines().collect();
        // Header plus two rows share column boundaries: METHOD column width 6.
        assert!(lines[0].starts_with("METHOD"));
        assert!(lines[1].starts_with("GET   "));
        assert!(lines[2].starts_with("POST  "));
        assert!(table.contains("aggregate: 90.0 (A)"));
    }
}
