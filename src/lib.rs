pub mod adapters;
pub mod cli;
pub mod config;
pub mod diagnostics;
pub mod facts;
pub mod ir;
pub mod parser;
pub mod render;
pub mod workspace;

use std::path::Path;

use adapters::go::{
    chi::ChiAdapter, index::GoIndex, mux::MuxAdapter, resolver::GoModuleGraph,
    semantic::GoSemanticIndex,
};
use adapters::{AdapterContext, framework_adapters};
use config::{GenerateOptions, GoAnalyzerMode};
use diagnostics::Diagnostic;
use facts::ExtractionFact;
use ir::ApiDocument;
use parser::{go::parse_go_file, parse_file};
use render::openapi::render_openapi;
use serde_json::Value;
use thiserror::Error;
use workspace::{Language, discover_workspace};

#[derive(Debug, Error)]
pub enum CharteRsError {
    #[error("workspace discovery failed: {0}")]
    Workspace(#[from] workspace::WorkspaceError),
    #[error("go parsing failed: {0}")]
    Parse(#[from] parser::go::GoParseError),
    #[error("parsing failed: {0}")]
    GenericParse(#[from] parser::ParseError),
    #[error("rendering failed: {0}")]
    Render(#[from] render::RenderError),
    #[error("io failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("json serialization failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug)]
pub struct GenerationResult {
    pub facts: Vec<ExtractionFact>,
    pub diagnostics: Vec<Diagnostic>,
    pub document: ApiDocument,
    pub openapi: Value,
}

pub fn generate(repo_root: impl AsRef<Path>) -> Result<GenerationResult, CharteRsError> {
    generate_with_options(repo_root, GenerateOptions::default())
}

pub fn generate_with_options(
    repo_root: impl AsRef<Path>,
    options: GenerateOptions,
) -> Result<GenerationResult, CharteRsError> {
    let workspace = discover_workspace(repo_root.as_ref(), &options)?;
    let mut facts = Vec::new();
    let mut diagnostics = Vec::new();

    // Go path: parse Go files, build the module graph + index (+ semantic), then run
    // the Go framework adapters (mux, chi) gated on detected framework usage.
    let mut parsed_go_files = Vec::new();
    for source_file in &workspace.source_files {
        if source_file.language != Language::Go {
            continue;
        }

        let parsed = parse_go_file(source_file)?;
        diagnostics.extend(parsed.diagnostics.clone());
        parsed_go_files.push(parsed);
    }

    if !parsed_go_files.is_empty() {
        let module_graph = GoModuleGraph::build(repo_root.as_ref(), &options, &mut diagnostics);
        let mut go_index = GoIndex::build(
            repo_root.as_ref(),
            &parsed_go_files,
            &options,
            &module_graph,
        );
        if options.go_analyzer_mode == GoAnalyzerMode::Semantic
            && let Some(semantic_index) = GoSemanticIndex::load(repo_root.as_ref(), &options)
        {
            semantic_index.merge_schema_types_into(&mut go_index.packages);
            go_index.refresh_schema_names();
            diagnostics.extend(semantic_index.diagnostics.clone());
        }

        let uses_mux = parsed_go_files
            .iter()
            .any(|f| f.source.contains("gorilla/mux"));
        let uses_chi = parsed_go_files
            .iter()
            .any(|f| f.source.contains("go-chi/chi"));

        if uses_mux {
            let adapter = MuxAdapter;
            for parsed in &parsed_go_files {
                adapter.extract(parsed, &go_index, &mut facts, &mut diagnostics);
            }
        }
        if uses_chi {
            let adapter = ChiAdapter;
            for parsed in &parsed_go_files {
                adapter.extract(parsed, &go_index, &mut facts, &mut diagnostics);
            }
        }
    }

    // Non-Go path: parse the remaining files and run the framework adapters that match.
    let mut parsed_other_files = Vec::new();
    for source_file in &workspace.source_files {
        if source_file.language == Language::Go {
            continue;
        }

        let parsed = parse_file(source_file)?;
        diagnostics.extend(parsed.diagnostics.clone());
        parsed_other_files.push(parsed);
    }

    if !parsed_other_files.is_empty() {
        let context = AdapterContext {
            workspace: &workspace,
            options: &options,
            parsed_files: &parsed_other_files,
        };
        for adapter in framework_adapters() {
            if adapter.matches(&context) {
                adapter.extract(&context, &mut facts, &mut diagnostics);
            }
        }
    }

    facts.sort();
    diagnostics.sort();

    let document = ApiDocument::from_facts(facts.clone(), diagnostics.clone());
    let mut openapi = render_openapi(&document)?;
    if let Some(base_path) = options.base_path.as_deref() {
        crate::cli::apply_base_path(&mut openapi, base_path);
    }

    Ok(GenerationResult {
        facts,
        diagnostics,
        document,
        openapi,
    })
}

pub fn to_pretty_json(value: &impl serde::Serialize) -> Result<String, CharteRsError> {
    let mut json = serde_json::to_string_pretty(value)?;
    json.push('\n');
    Ok(json)
}
