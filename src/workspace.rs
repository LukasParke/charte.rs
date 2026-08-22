use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use ignore::WalkBuilder;
use serde::Serialize;
use thiserror::Error;

use crate::config::{GenerateOptions, GeneratedSourcePolicy};

static DEFAULT_EXCLUDED_DIRS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    vec![
        ".git",
        ".svelte-kit",
        ".venv",
        "build",
        "dist",
        "node_modules",
        "target",
    ]
});

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("repository root does not exist: {0}")]
    MissingRoot(PathBuf),
    #[error("failed to walk workspace: {0}")]
    Walk(#[from] ignore::Error),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    Go,
    Java,
    TypeScript,
    Python,
    Rust,
    CSharp,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SourceFile {
    pub path: PathBuf,
    pub relative_path: String,
    pub language: Language,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DependencyManifest {
    pub path: String,
    pub kind: ManifestKind,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestKind {
    CargoLock,
    CargoToml,
    GoMod,
    GoSum,
    GoWork,
    GradleBuild,
    MavenPom,
    NpmPackageJson,
    NpmPackageLock,
    PythonPyproject,
    PythonRequirements,
    PythonUvLock,
}

#[derive(Debug, Serialize)]
pub struct Workspace {
    pub root: PathBuf,
    pub source_files: Vec<SourceFile>,
    pub dependency_manifests: Vec<DependencyManifest>,
}

pub fn discover_workspace(
    root: &Path,
    options: &GenerateOptions,
) -> Result<Workspace, WorkspaceError> {
    if !root.exists() {
        return Err(WorkspaceError::MissingRoot(root.to_path_buf()));
    }

    let mut source_files = Vec::new();
    let mut dependency_manifests = Vec::new();
    let include_vendor = options.include_vendor();
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(true)
        .hidden(false)
        .filter_entry(move |entry| !is_excluded_entry(entry.path(), include_vendor));
    let walker = builder.build();

    for entry in walker {
        let entry = entry?;
        let path = entry.path();

        if !path.is_file() {
            continue;
        }

        if let Some(kind) = manifest_kind(path) {
            dependency_manifests.push(DependencyManifest {
                path: relative_path(root, path),
                kind,
            });
        }

        let Some(language) = language_for_path(path) else {
            continue;
        };
        if language == Language::Go && !should_include_go_file(path, options) {
            continue;
        }

        source_files.push(SourceFile {
            path: path.to_path_buf(),
            relative_path: relative_path(root, path),
            language,
        });
    }

    source_files.sort();
    dependency_manifests.sort();

    Ok(Workspace {
        root: root.to_path_buf(),
        source_files,
        dependency_manifests,
    })
}

fn is_excluded_entry(path: &Path, include_vendor: bool) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            DEFAULT_EXCLUDED_DIRS.contains(&name) || (name == "vendor" && !include_vendor)
        })
}

fn should_include_go_file(path: &Path, options: &GenerateOptions) -> bool {
    if !matches!(
        filename_matches_build_context(path, options),
        BuildMatch::Include
    ) {
        return false;
    }

    let source = fs::read_to_string(path).unwrap_or_default();
    if options.generated_source_policy == GeneratedSourcePolicy::Exclude
        && is_generated_source(&source)
    {
        return false;
    }

    build_tags_match(&source, options)
}

enum BuildMatch {
    Include,
    Exclude,
}

fn filename_matches_build_context(path: &Path, options: &GenerateOptions) -> BuildMatch {
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return BuildMatch::Include;
    };
    let parts = stem.split('_').collect::<Vec<_>>();
    for part in parts.iter().rev().take(2) {
        if is_known_goos(part) && options.goos.as_deref().is_some_and(|goos| goos != *part) {
            return BuildMatch::Exclude;
        }
        if is_known_goarch(part)
            && options
                .goarch
                .as_deref()
                .is_some_and(|goarch| goarch != *part)
        {
            return BuildMatch::Exclude;
        }
    }
    BuildMatch::Include
}

fn build_tags_match(source: &str, options: &GenerateOptions) -> bool {
    let enabled = options
        .go_build_tags
        .iter()
        .map(String::as_str)
        .chain(options.goos.as_deref())
        .chain(options.goarch.as_deref())
        .collect::<Vec<_>>();

    for line in source.lines().take(12).map(str::trim) {
        if let Some(expr) = line.strip_prefix("//go:build ") {
            return build_expr_matches(expr, &enabled);
        }
        if let Some(expr) = line.strip_prefix("// +build ") {
            return expr
                .split_whitespace()
                .any(|group| group.split(',').all(|tag| tag_matches(tag, &enabled)));
        }
        if !(line.is_empty() || line.starts_with("//")) {
            break;
        }
    }
    true
}

fn build_expr_matches(expr: &str, enabled: &[&str]) -> bool {
    let mut saw_tag = false;
    let mut any_group = false;
    for group in expr.split("||") {
        let group_match = group
            .split("&&")
            .map(|tag| tag.trim().trim_matches(['(', ')']))
            .filter(|tag| !tag.is_empty())
            .all(|tag| {
                saw_tag = true;
                tag_matches(tag, enabled)
            });
        any_group |= group_match;
    }
    !saw_tag || any_group
}

fn tag_matches(tag: &str, enabled: &[&str]) -> bool {
    if let Some(tag) = tag.strip_prefix('!') {
        !enabled.contains(&tag)
    } else {
        enabled.contains(&tag)
            || (enabled.is_empty() && !is_known_goos(tag) && !is_known_goarch(tag))
    }
}

fn is_generated_source(source: &str) -> bool {
    source
        .lines()
        .take(8)
        .any(|line| line.contains("Code generated") && line.contains("DO NOT EDIT"))
}

fn is_known_goos(value: &str) -> bool {
    matches!(
        value,
        "aix"
            | "android"
            | "darwin"
            | "dragonfly"
            | "freebsd"
            | "illumos"
            | "ios"
            | "js"
            | "linux"
            | "netbsd"
            | "openbsd"
            | "plan9"
            | "solaris"
            | "wasip1"
            | "windows"
    )
}

fn is_known_goarch(value: &str) -> bool {
    matches!(
        value,
        "386"
            | "amd64"
            | "amd64p32"
            | "arm"
            | "arm64"
            | "loong64"
            | "mips"
            | "mips64"
            | "mips64le"
            | "mipsle"
            | "ppc64"
            | "ppc64le"
            | "riscv64"
            | "s390x"
            | "sparc64"
            | "wasm"
    )
}

fn language_for_path(path: &Path) -> Option<Language> {
    let file_name = path.file_name()?.to_str()?;
    if file_name.ends_with(".d.ts") {
        return None;
    }
    match path.extension().and_then(|ext| ext.to_str())? {
        "go" => Some(Language::Go),
        "ts" | "tsx" => Some(Language::TypeScript),
        "py" => Some(Language::Python),
        "java" => Some(Language::Java),
        "cs" => Some(Language::CSharp),
        "rs" => Some(Language::Rust),
        _ => None,
    }
}

fn manifest_kind(path: &Path) -> Option<ManifestKind> {
    match path.file_name().and_then(|name| name.to_str()) {
        Some("Cargo.lock") => Some(ManifestKind::CargoLock),
        Some("Cargo.toml") => Some(ManifestKind::CargoToml),
        Some("go.mod") => Some(ManifestKind::GoMod),
        Some("go.sum") => Some(ManifestKind::GoSum),
        Some("go.work") => Some(ManifestKind::GoWork),
        Some("build.gradle") | Some("build.gradle.kts") => Some(ManifestKind::GradleBuild),
        Some("pom.xml") => Some(ManifestKind::MavenPom),
        Some("package.json") => Some(ManifestKind::NpmPackageJson),
        Some("package-lock.json") => Some(ManifestKind::NpmPackageLock),
        Some("pyproject.toml") => Some(ManifestKind::PythonPyproject),
        Some("requirements.txt") => Some(ManifestKind::PythonRequirements),
        Some("uv.lock") => Some(ManifestKind::PythonUvLock),
        _ => None,
    }
}

pub fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("charte-ws-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn language_for_path_covers_all_grammars() {
        let cases = [
            ("main.go", Some(Language::Go)),
            ("App.ts", Some(Language::TypeScript)),
            ("server.tsx", Some(Language::TypeScript)),
            ("app.py", Some(Language::Python)),
            ("Resource.java", Some(Language::Java)),
            ("lib.rs", Some(Language::Rust)),
            ("app.tsx", Some(Language::TypeScript)),
            ("types.d.ts", None),
            ("readme.md", None),
        ];
        for (file, expected) in cases {
            assert_eq!(language_for_path(Path::new(file)), expected, "{file}");
        }
    }

    #[test]
    fn manifest_kind_recognizes_ecosystem_files() {
        assert_eq!(
            manifest_kind(Path::new("go.mod")),
            Some(ManifestKind::GoMod)
        );
        assert_eq!(
            manifest_kind(Path::new("package-lock.json")),
            Some(ManifestKind::NpmPackageLock)
        );
        assert_eq!(
            manifest_kind(Path::new("uv.lock")),
            Some(ManifestKind::PythonUvLock)
        );
        assert_eq!(manifest_kind(Path::new("Makefile")), None);
    }

    #[test]
    fn discovery_finds_sources_and_manifests_and_skips_generated_trees() {
        let root = temp_root("discovery");
        write(&root, "main.go", "package main");
        write(&root, "internal/store/store.go", "package store");
        write(&root, "go.mod", "module example\n");
        write(&root, "src/app.ts", "export {};");
        write(&root, "src/lib.rs", "fn main() {}");
        write(&root, "Cargo.lock", "");
        write(&root, "app/main.py", "app = 1");
        write(&root, "src/Resource.java", "class Resource {}");
        write(&root, "pyproject.toml", "");
        // Generated / dependency trees must be excluded by default.
        write(&root, "node_modules/dep.ts", "export {};");
        write(&root, "vendor/example.com/x/x.go", "package x");
        write(&root, "target/debug/artifact.rs", "");

        let workspace = discover_workspace(&root, &GenerateOptions::default()).unwrap();
        let relatives: Vec<&str> = workspace
            .source_files
            .iter()
            .map(|source| source.relative_path.as_str())
            .collect();

        for expected in [
            "main.go",
            "internal/store/store.go",
            "src/app.ts",
            "src/lib.rs",
            "app/main.py",
        ] {
            assert!(
                relatives.contains(&expected),
                "missing {expected} in {relatives:?}"
            );
        }
        for excluded in [
            "node_modules/dep.ts",
            "vendor/example.com/x/x.go",
            "target/debug/artifact.rs",
        ] {
            assert!(
                !relatives.contains(&excluded),
                "unexpected {excluded} in {relatives:?}"
            );
        }

        let kinds: Vec<ManifestKind> = workspace
            .dependency_manifests
            .iter()
            .map(|manifest| manifest.kind.clone())
            .collect();
        assert!(kinds.contains(&ManifestKind::GoMod));
        assert!(kinds.contains(&ManifestKind::CargoLock));
        assert!(kinds.contains(&ManifestKind::PythonPyproject));

        let _ = fs::remove_dir_all(&root);
    }
}
