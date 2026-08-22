use std::{fs, path::PathBuf};

use clap::{Args, Parser, Subcommand};

use crate::commands::{
    census, check, compare, context_pack, coverage, diff, examples, ingest, ledger, lint, mcp, sdk,
    serve,
};

use crate::{
    CharteRsError,
    commands::Outcome,
    config::{GenerateOptions, GeneratedSourcePolicy, GoAnalyzerMode, OutputFormat, ResolverMode},
    generate_with_options,
    render::yaml::to_yaml_string,
    to_pretty_json,
};

#[derive(Debug, Parser)]
#[command(name = "charte.rs", bin_name = "charte.rs")]
#[command(about = "Generate OpenAPI from source code")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Generate an OpenAPI document from a repository.
    Generate(GenerateArgs),
    /// Semantic breaking-change diff between two extractions.
    Diff(diff::DiffArgs),
    /// Confidence-scored documentation coverage report and gate.
    Coverage(coverage::CoverageArgs),
    /// Emit an MCP tool manifest derived from extracted operations.
    Mcp(mcp::McpArgs),
    /// IR-native lint rules over the extracted API surface.
    Lint(lint::LintArgs),
    /// Ingest existing contract artifacts (OpenAPI, JSON Schema, Prisma, SQL).
    Ingest(ingest::IngestArgs),
    /// Reconcile extracted source truth against a hand-written spec.
    Check(check::CheckArgs),
    /// Append-only audit ledger of extraction history.
    Ledger(ledger::LedgerArgs),
    /// Cross-language port verification between two repositories.
    Compare(compare::CompareArgs),
    /// Monorepo-wide API estate census.
    Census(census::CensusArgs),
    /// Compact API context pack for LLM prompts.
    ContextPack(context_pack::ContextPackArgs),
    /// Mine request/response examples from existing test suites.
    Examples(examples::ExamplesArgs),
    /// Generate a minimal typed TypeScript client from a spec.
    Sdk(sdk::SdkArgs),
    /// Local docs/preview loop with optional mock responses.
    Serve(serve::ServeArgs),
}

#[derive(Debug, Args)]
pub struct GenerateArgs {
    repo: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long)]
    facts_output: Option<PathBuf>,
    #[arg(long)]
    diagnostics_output: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = ResolverMode::ManifestAware)]
    resolver_mode: ResolverMode,
    #[arg(long, value_enum, default_value_t = GoAnalyzerMode::Semantic)]
    go_analyzer_mode: GoAnalyzerMode,
    #[arg(long)]
    goos: Option<String>,
    #[arg(long)]
    goarch: Option<String>,
    #[arg(long = "go-build-tag")]
    go_build_tags: Vec<String>,
    #[arg(long, value_enum, default_value_t = GeneratedSourcePolicy::Include)]
    generated_source_policy: GeneratedSourcePolicy,
    /// Global prefix prepended to every path (also emitted as a server).
    #[arg(long)]
    base_path: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

fn generate_command(args: GenerateArgs) -> Result<(), CharteRsError> {
    let result = generate_with_options(
        &args.repo,
        GenerateOptions {
            resolver_mode: args.resolver_mode,
            go_analyzer_mode: args.go_analyzer_mode,
            goos: args.goos,
            goarch: args.goarch,
            go_build_tags: args.go_build_tags,
            generated_source_policy: args.generated_source_policy,
            base_path: args.base_path.clone(),
        },
    )?;

    // generate_with_options applies --base-path itself.
    let body = match args.format {
        OutputFormat::Json => to_pretty_json(&result.openapi)?,
        OutputFormat::Yaml => to_yaml_string(&result.openapi),
    };

    fs::write(args.output, body)?;

    if let Some(path) = args.facts_output {
        fs::write(path, to_pretty_json(&result.facts)?)?;
    }

    if let Some(path) = args.diagnostics_output {
        fs::write(path, to_pretty_json(&result.diagnostics)?)?;
    }

    Ok(())
}

/// Runs a gate-style command and maps its outcome to a process exit code.
fn run_with_exit(outcome: std::io::Result<Outcome>) -> i32 {
    match outcome {
        Ok(Outcome::Ok) => 0,
        Ok(Outcome::Fail(code)) => code as i32,
        Err(error) => {
            eprintln!("error: {error}");
            2
        }
    }
}

pub fn run() -> Result<(), CharteRsError> {
    let cli = Cli::parse();

    match cli.command {
        Command::Generate(args) => {
            generate_command(args)?;
        }
        Command::Diff(args) => {
            std::process::exit(run_with_exit(diff::run(&args)));
        }
        Command::Coverage(args) => {
            std::process::exit(run_with_exit(coverage::run(&args)));
        }
        Command::Mcp(args) => {
            mcp::run(&args)?;
        }
        Command::Lint(args) => {
            std::process::exit(run_with_exit(lint::run(&args)));
        }
        Command::Ingest(args) => {
            ingest::run(&args)?;
        }
        Command::Check(args) => {
            std::process::exit(run_with_exit(check::run(&args)));
        }
        Command::Ledger(args) => {
            ledger::run(&args)?;
        }
        Command::Compare(args) => {
            std::process::exit(run_with_exit(compare::run(&args)));
        }
        Command::Census(args) => {
            census::run(&args)?;
        }
        Command::ContextPack(args) => {
            context_pack::run(&args)?;
        }
        Command::Examples(args) => {
            examples::run(&args)?;
        }
        Command::Sdk(args) => {
            sdk::run(&args)?;
        }
        Command::Serve(args) => {
            serve::run(&args)?;
        }
    }
    Ok(())
}
