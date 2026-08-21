use std::{fs, path::PathBuf};

use serde_json::{Value, json};

use clap::{Parser, Subcommand};

use crate::{
    CharteRsError,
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
    Generate(GenerateArgs),
}

#[derive(Debug, Parser)]
struct GenerateArgs {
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
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
    /// Global prefix prepended to every path (also emitted as a server).
    #[arg(long)]
    base_path: Option<String>,
}

/// Applies the --base-path global prefix to rendered paths and emits it as the document server.
pub fn apply_base_path(openapi: &mut Value, base_path: &str) {
    let base = base_path.trim_end_matches('/');
    if base.is_empty() {
        return;
    }
    if let Some(paths) = openapi
        .get_mut("paths")
        .and_then(|paths| paths.as_object_mut())
    {
        let renamed: Vec<(String, Value)> = paths
            .iter()
            .map(|(path, operations)| {
                let prefixed = if path.starts_with('/') {
                    format!("{base}{path}")
                } else {
                    format!("{base}/{path}")
                };
                (prefixed, operations.clone())
            })
            .collect();
        paths.clear();
        for (path, operations) in renamed {
            paths.insert(path, operations);
        }
    }
    openapi["servers"] = json!([{ "url": base }]);
}

pub fn run() -> Result<(), CharteRsError> {
    let cli = Cli::parse();

    match cli.command {
        Command::Generate(args) => generate_command(args),
    }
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
            base_path: args.base_path,
        },
    )?;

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
