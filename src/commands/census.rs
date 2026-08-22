//! census command. Implementation owned by the census workstream.
//!
//! Walks a monorepo root, detects service/app project roots, generates an
//! OpenAPI document for each one, and prints a JSON summary table of the whole
//! API estate: paths, operations, methods breakdown, which framework adapters
//! fired, and security/description coverage percentages. A service whose
//! generation fails produces an error entry instead of aborting the census.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::adapters::{AdapterContext, framework_adapters};
use crate::commands::{Outcome, print_json};
use crate::config::GenerateOptions;
use crate::generate;
use crate::ir::ApiDocument;
use crate::parser::go::parse_go_file;
use crate::parser::{ParsedFile, parse_file};
use crate::workspace::{Language, discover_workspace};

/// Directories never descended into while hunting for service roots. Mirrors
/// the workspace walker's exclusions plus dependency/vendored trees that can
/// nest foreign manifests deep inside an unrelated service.
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".next",
    ".svelte-kit",
    ".venv",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "target",
    "vendor",
];

/// How deep below the census root to keep looking for service roots.
const MAX_SCAN_DEPTH: usize = 8;

/// TypeScript entry files that, together with a `package.json`, mark an app root.
const TS_ENTRYPOINTS: &[&str] = &[
    "src/app.ts",
    "src/app.tsx",
    "src/index.ts",
    "src/main.ts",
    "src/server.ts",
];

#[derive(Debug, clap::Args)]
pub struct CensusArgs {
    pub root: PathBuf,
}

/// One row of the census summary table.
#[derive(Debug, Serialize)]
pub struct ServiceEntry {
    /// Service location relative to the census root.
    pub service: String,
    /// Comma-joined framework adapter ids that fired, or `"unknown"`.
    pub adapter: String,
    pub paths: usize,
    pub operations: usize,
    /// Operations per HTTP method (uppercase).
    pub methods: BTreeMap<String, usize>,
    /// Percentage of operations carrying security requirements/metadata.
    pub security_pct: u8,
    /// Percentage of operations carrying a non-empty description.
    pub docs_pct: u8,
    /// Present only when generation failed for this service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn run(args: &CensusArgs) -> std::io::Result<Outcome> {
    if !args.root.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("census root is not a directory: {}", args.root.display()),
        ));
    }
    let report = collect(&args.root)?;
    print_json(&report)?;
    Ok(Outcome::Ok)
}

/// Full census over `root`: detect every service, then summarize each one.
/// Per-service generation failures degrade to error entries, never abort.
fn collect(root: &Path) -> std::io::Result<Vec<ServiceEntry>> {
    let services = discover_services(root)?;
    Ok(services.iter().map(|dir| build_entry(root, dir)).collect())
}

/// Recursively locates service roots below `root`, sorted for determinism.
/// A detected service is not descended into, so nested detection cannot
/// double-count one codebase.
fn discover_services(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut services = Vec::new();
    visit(root, root, 0, &mut services)?;
    services.sort();
    Ok(services)
}

fn visit(
    root: &Path,
    dir: &Path,
    depth: usize,
    services: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let _ = root;
    if is_service_root(dir) {
        services.push(dir.to_path_buf());
        return Ok(());
    }
    if depth >= MAX_SCAN_DEPTH {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .collect::<Result<Vec<fs::DirEntry>, std::io::Error>>()?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();

    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str()) {
            continue;
        }
        visit(root, &path, depth + 1, services)?;
    }
    Ok(())
}

/// True when `dir` carries an app-root marker directory or a known framework
/// entrypoint pairing.
fn is_service_root(dir: &Path) -> bool {
    dir.join("app").is_dir()
        || dir.join("src/app").is_dir()
        || dir.join("src/routes").is_dir()
        || (dir.join("go.mod").is_file() && has_go_entrypoint(dir))
        || (dir.join("Cargo.toml").is_file() && dir.join("src/main.rs").is_file())
        || (dir.join("package.json").is_file()
            && TS_ENTRYPOINTS.iter().any(|entry| dir.join(entry).is_file()))
}

/// `main.go` at the root or under the `cmd/<name>/` layout.
fn has_go_entrypoint(dir: &Path) -> bool {
    if dir.join("main.go").is_file() {
        return true;
    }
    match fs::read_dir(dir.join("cmd")) {
        Ok(entries) => entries.flatten().any(|entry| {
            entry.file_type().is_ok_and(|ft| ft.is_dir()) && entry.path().join("main.go").is_file()
        }),
        Err(_) => false,
    }
}

/// Runs the real framework-adapter matching for a service, mirroring how
/// `generate` selects adapters, so the census reports exactly which adapters
/// would fire. Detection failures yield an empty list (`"unknown"`), and the
/// subsequent generation attempt reports the real error.
fn detect_adapters(dir: &Path) -> Vec<String> {
    let options = GenerateOptions::default();
    let Ok(workspace) = discover_workspace(dir, &options) else {
        return Vec::new();
    };

    let mut parsed_other: Vec<ParsedFile> = Vec::new();
    let mut uses_mux = false;
    let mut uses_chi = false;
    for file in &workspace.source_files {
        if file.language == Language::Go {
            if let Ok(parsed) = parse_go_file(file) {
                uses_mux |= parsed.source.contains("gorilla/mux");
                uses_chi |= parsed.source.contains("go-chi/chi");
            }
        } else if let Ok(parsed) = parse_file(file) {
            parsed_other.push(parsed);
        }
    }

    let mut ids = Vec::new();
    if uses_mux {
        ids.push("go/mux".to_string());
    }
    if uses_chi {
        ids.push("go/chi".to_string());
    }
    if !parsed_other.is_empty() {
        let context = AdapterContext {
            workspace: &workspace,
            options: &options,
            parsed_files: &parsed_other,
        };
        for adapter in framework_adapters() {
            if adapter.matches(&context) {
                ids.push(adapter.id().to_string());
            }
        }
    }
    ids
}

/// Builds one census row, degrading a failed generation to an error entry.
fn build_entry(root: &Path, dir: &Path) -> ServiceEntry {
    let service = service_name(root, dir);
    let adapters = detect_adapters(dir);
    let adapter = if adapters.is_empty() {
        "unknown".to_string()
    } else {
        adapters.join(",")
    };

    match generate(dir) {
        Ok(result) => {
            let (paths, operations, methods, security_pct, docs_pct) = summarize(&result.document);
            ServiceEntry {
                service,
                adapter,
                paths,
                operations,
                methods,
                security_pct,
                docs_pct,
                error: None,
            }
        }
        Err(err) => ServiceEntry {
            service,
            adapter,
            paths: 0,
            operations: 0,
            methods: BTreeMap::new(),
            security_pct: 0,
            docs_pct: 0,
            error: Some(err.to_string()),
        },
    }
}

/// Counts paths, operations, per-method breakdown, and security/description
/// coverage across a generated document.
fn summarize(document: &ApiDocument) -> (usize, usize, BTreeMap<String, usize>, u8, u8) {
    let operations = &document.operations;
    let unique_paths: BTreeSet<&str> = operations.iter().map(|op| op.path.as_str()).collect();
    let mut methods: BTreeMap<String, usize> = BTreeMap::new();
    for op in operations {
        *methods.entry(op.method.to_uppercase()).or_default() += 1;
    }
    let secured = operations
        .iter()
        .filter(|op| !op.security.is_empty() || !op.security_metadata.is_empty())
        .count();
    let documented = operations
        .iter()
        .filter(|op| {
            op.description
                .as_deref()
                .is_some_and(|d| !d.trim().is_empty())
        })
        .count();
    (
        unique_paths.len(),
        operations.len(),
        methods,
        percent(secured, operations.len()),
        percent(documented, operations.len()),
    )
}

/// Rounded percentage; an empty operation set reports 0%.
fn percent(part: usize, total: usize) -> u8 {
    ((part * 100 + total.max(1) / 2) / total.max(1)) as u8
}

/// Display name for a service: path relative to the census root, falling back
/// to the directory name (e.g. when the root itself is the service).
fn service_name(root: &Path, dir: &Path) -> String {
    dir.strip_prefix(root)
        .ok()
        .and_then(|rel| rel.to_str())
        .filter(|rel| !rel.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            dir.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_string())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Creates a unique directory under the OS temp dir.
    fn temp_root(label: &str) -> PathBuf {
        let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "charte-census-{}-{}-{label}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        dir
    }

    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, contents).expect("write file");
    }

    const EXPRESS_APP: &str = r#"
import express, { Request, Response } from 'express';

const app = express();

app.get('/health', (_req: Request, res: Response) => {
  res.status(204).end();
});

app.post('/users', (req: Request, res: Response) => {
  res.status(201).json(req.body);
});

export default app;
"#;

    fn express_service_at(dir: &Path) {
        write(
            &dir.join("package.json"),
            r#"{ "name": "svc", "dependencies": { "express": "latest" } }"#,
        );
        write(&dir.join("src/app.ts"), EXPRESS_APP);
    }

    #[test]
    fn detects_single_service_and_counts_operations() {
        let root = temp_root("single");
        let service = root.join("apps/checkout");
        express_service_at(&service);
        // A non-service sibling must not be detected.
        write(&root.join("apps/docs/README.md"), "# docs");

        let services = discover_services(&root).expect("discover");
        assert_eq!(services, vec![service.clone()]);

        let entry = build_entry(&root, &service);
        assert_eq!(entry.service, "apps/checkout");
        assert_eq!(entry.adapter, "typescript/express");
        assert!(entry.error.is_none());
        assert!(entry.operations >= 2, "expected extracted operations");
        assert!(entry.paths >= 2);
        assert_eq!(entry.methods.get("GET"), Some(&1));
        assert_eq!(entry.methods.get("POST"), Some(&1));
        // Fixture has no security middleware and no descriptions.
        assert_eq!(entry.security_pct, 0);
        assert_eq!(entry.docs_pct, 0);

        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn counts_multiple_services_independently() {
        let root = temp_root("multi");
        express_service_at(&root.join("services/a"));
        express_service_at(&root.join("services/b"));
        // A nested service inside a detected service must not be re-counted.
        express_service_at(&root.join("services/a/inner"));

        let report = collect(&root).expect("collect");
        assert_eq!(report.len(), 2, "nested service must be skipped");
        assert_eq!(report[0].service, "services/a");
        assert_eq!(report[1].service, "services/b");
        for entry in &report {
            assert_eq!(entry.adapter, "typescript/express");
            assert!(entry.operations >= 2);
            assert_eq!(entry.methods.get("GET"), Some(&1));
        }

        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn failing_service_yields_error_entry_without_aborting() {
        let root = temp_root("failure");
        // Healthy express service.
        express_service_at(&root.join("good"));
        // Service root (src/routes marker) whose Python source is not valid
        // UTF-8, so generation fails while parsing.
        let broken = root.join("broken");
        write(&broken.join("src/routes/.keep"), "");
        fs::write(broken.join("src/routes/handlers.py"), [0xff, 0xfe, 0x00])
            .expect("write invalid utf-8");

        let report = collect(&root).expect("collect must not fail");
        assert_eq!(report.len(), 2);

        let broken_entry = report
            .iter()
            .find(|e| e.service == "broken")
            .expect("entry");
        assert!(broken_entry.error.is_some(), "expected an error entry");
        assert_eq!(broken_entry.operations, 0);
        assert_eq!(broken_entry.paths, 0);
        assert!(broken_entry.methods.is_empty());
        assert_eq!(broken_entry.security_pct, 0);

        let good_entry = report.iter().find(|e| e.service == "good").expect("entry");
        assert!(good_entry.error.is_none());
        assert!(good_entry.operations >= 2);

        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn service_root_markers() {
        let root = temp_root("markers");
        // Marker directories.
        let app_dir = root.join("m1");
        fs::create_dir_all(app_dir.join("app")).unwrap();
        let routes_dir = root.join("m2");
        fs::create_dir_all(routes_dir.join("src/routes")).unwrap();
        // Go service: go.mod + cmd/server/main.go.
        let go_dir = root.join("m3");
        write(
            &go_dir.join("go.mod"),
            "module example.com/svc\n\ngo 1.22\n",
        );
        write(&go_dir.join("cmd/server/main.go"), "package main\n");
        // Rust service: Cargo.toml + src/main.rs.
        let rust_dir = root.join("m4");
        write(&rust_dir.join("Cargo.toml"), "[package]\nname = \"svc\"\n");
        write(&rust_dir.join("src/main.rs"), "fn main() {}\n");
        // Not a service: package.json without an entrypoint.
        let bare = root.join("m5");
        write(&bare.join("package.json"), "{ \"name\": \"lib\" }");

        let services = discover_services(&root).expect("discover");
        let names: Vec<String> = services.iter().map(|p| service_name(&root, p)).collect();
        assert_eq!(names, vec!["m1", "m2", "m3", "m4"]);

        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn percent_rounds_and_handles_empty() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(1, 4), 25);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(3, 3), 100);
    }
}
