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
        Language::TypeScript => {
            if source_file.path.extension().and_then(|ext| ext.to_str()) == Some("tsx") {
                tree_sitter_typescript::LANGUAGE_TSX.into()
            } else {
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
            }
        }
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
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
        Language::CSharp => "CHARTE_RS_CSHARP_PARSE_ERROR",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Language, SourceFile};
    use std::fs;
    use std::path::PathBuf;

    fn source_file(relative: &str, language: Language) -> SourceFile {
        SourceFile {
            path: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative),
            relative_path: relative.to_string(),
            language,
        }
    }

    fn write_temp(relative: &str, contents: &str) -> SourceFile {
        let path =
            std::env::temp_dir().join(format!("charte-parse-{}", relative.replace('/', "_")));
        fs::write(&path, contents).unwrap();
        SourceFile {
            path,
            relative_path: relative.to_string(),
            language: Language::TypeScript,
        }
    }

    #[test]
    fn valid_typescript_parses_without_diagnostics() {
        let parsed = parse_file(&source_file(
            "test-data/typescript/express/basic-service/src/app.ts",
            Language::TypeScript,
        ))
        .unwrap();
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    }

    #[test]
    fn syntax_errors_surface_as_diagnostics() {
        let broken = write_temp("broken.ts", "const x: = {{{;;");
        let parsed = parse_file(&broken).unwrap();
        assert!(
            !parsed.diagnostics.is_empty(),
            "expected parse-error diagnostics"
        );
        let _ = fs::remove_file(broken.path);
    }

    #[test]
    fn go_files_reject_generic_parsing() {
        let error = parse_file(&source_file(
            "test-data/go/mux/basic-service/main.go",
            Language::Go,
        ))
        .unwrap_err();
        assert!(matches!(error, ParseError::Unsupported(_)));
    }

    #[test]
    fn every_supported_language_parses_its_fixture() {
        let cases = [
            (
                "test-data/python/flask/basic-service/app.py",
                Language::Python,
            ),
            (
                "test-data/java/jaxrs/basic-service/src/main/java/com/example/api/UserResource.java",
                Language::Java,
            ),
            (
                "test-data/rust/axum/basic-service/src/main.rs",
                Language::Rust,
            ),
        ];
        for (relative, language) in cases {
            let parsed = parse_file(&source_file(relative, language)).unwrap();
            assert!(
                parsed.diagnostics.is_empty(),
                "{relative}: {:?}",
                parsed.diagnostics
            );
        }
    }
}
