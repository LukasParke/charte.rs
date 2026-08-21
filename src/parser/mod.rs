pub mod go;

use std::fs;

use thiserror::Error;
use tree_sitter::{Parser, Tree};

use crate::{
    diagnostics::Diagnostic,
    facts::SourceSpan,
    workspace::{Language, SourceFile},
};

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("unsupported language for generic parsing: {0}")]
    Unsupported(String),
    #[error("failed to read source: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to configure tree-sitter grammar: {0}")]
    Language(#[from] tree_sitter::LanguageError),
    #[error("tree-sitter did not produce a parse tree for {0}")]
    MissingTree(String),
}

/// A parsed source file for any non-Go language.
///
/// Go files are parsed by [`go::parse_go_file`] into [`go::ParsedGoFile`]; the two
/// share the same fields and are kept separate so the Go path (build tags, module
/// resolution) stays independent.
#[derive(Debug)]
pub struct ParsedFile {
    pub source_file: SourceFile,
    pub source: String,
    pub tree: Tree,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parse a non-Go source file with its language's tree-sitter grammar.
pub fn parse_file(source_file: &SourceFile) -> Result<ParsedFile, ParseError> {
    let language = source_file.language;
    let grammar = match language {
        Language::Java => tree_sitter_java::LANGUAGE.into(),
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::Go => {
            return Err(ParseError::Unsupported(
                "go is parsed by parse_go_file".to_string(),
            ));
        }
    };

    let source = fs::read_to_string(&source_file.path)?;
    let mut parser = Parser::new();
    parser.set_language(&grammar)?;
    let tree = parser
        .parse(&source, None)
        .ok_or_else(|| ParseError::MissingTree(source_file.relative_path.clone()))?;

    let mut diagnostics = Vec::new();
    collect_parse_errors(
        tree.root_node(),
        &source_file.relative_path,
        parse_error_code(language),
        &mut diagnostics,
    );

    Ok(ParsedFile {
        source_file: source_file.clone(),
        source,
        tree,
        diagnostics,
    })
}

fn parse_error_code(language: Language) -> &'static str {
    match language {
        Language::Go => "CHARTE_RS_GO_PARSE_ERROR",
        Language::Java => "CHARTE_RS_JAVA_PARSE_ERROR",
        Language::TypeScript => "CHARTE_RS_TYPESCRIPT_PARSE_ERROR",
        Language::Python => "CHARTE_RS_PYTHON_PARSE_ERROR",
        Language::Rust => "CHARTE_RS_RUST_PARSE_ERROR",
    }
}

fn collect_parse_errors(
    node: tree_sitter::Node<'_>,
    relative_path: &str,
    code: &'static str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if node.is_error() || node.is_missing() {
        diagnostics.push(Diagnostic::warning(
            code,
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
        collect_parse_errors(child, relative_path, code, diagnostics);
    }
}
