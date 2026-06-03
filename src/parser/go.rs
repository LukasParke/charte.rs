use std::fs;

use thiserror::Error;
use tree_sitter::{LanguageError, Parser, Tree};

use crate::{
    diagnostics::Diagnostic,
    facts::SourceSpan,
    workspace::{Language, SourceFile},
};

#[derive(Debug, Error)]
pub enum GoParseError {
    #[error("source file is not Go: {0}")]
    NotGo(String),
    #[error("failed to read Go source: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to configure tree-sitter Go grammar: {0}")]
    Language(#[from] LanguageError),
    #[error("tree-sitter did not produce a parse tree for {0}")]
    MissingTree(String),
}

pub struct ParsedGoFile {
    pub source_file: SourceFile,
    pub source: String,
    pub tree: Tree,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse_go_file(source_file: &SourceFile) -> Result<ParsedGoFile, GoParseError> {
    if source_file.language != Language::Go {
        return Err(GoParseError::NotGo(source_file.relative_path.clone()));
    }

    let source = fs::read_to_string(&source_file.path)?;
    let mut parser = Parser::new();
    let language = tree_sitter_go::LANGUAGE.into();
    parser.set_language(&language)?;
    let tree = parser
        .parse(&source, None)
        .ok_or_else(|| GoParseError::MissingTree(source_file.relative_path.clone()))?;

    let mut diagnostics = Vec::new();
    collect_parse_errors(
        tree.root_node(),
        &source_file.relative_path,
        &mut diagnostics,
    );

    Ok(ParsedGoFile {
        source_file: source_file.clone(),
        source,
        tree,
        diagnostics,
    })
}

fn collect_parse_errors(
    node: tree_sitter::Node<'_>,
    relative_path: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if node.is_error() || node.is_missing() {
        diagnostics.push(Diagnostic::warning(
            "CHARTE_RS_GO_PARSE_ERROR",
            "tree-sitter reported a parse error or missing node",
            None,
            Some(SourceSpan::from_node(
                relative_path.to_string(),
                node,
                "parse_error",
            )),
        ));
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_parse_errors(child, relative_path, diagnostics);
    }
}
