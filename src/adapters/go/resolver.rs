use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    config::{GenerateOptions, ResolverMode},
    diagnostics::Diagnostic,
    workspace::relative_path,
};

static GO_LIST_CACHE: LazyLock<Mutex<BTreeMap<PathBuf, Vec<GoListPackage>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

#[derive(Clone, Debug, Default, Serialize)]
pub struct GoModuleGraph {
    pub modules: Vec<GoModule>,
    pub workspaces: Vec<GoWork>,
    pub go_list_packages: Vec<GoListPackage>,
}

impl GoModuleGraph {
    #[allow(clippy::field_reassign_with_default)]
    pub fn build(
        root: &Path,
        options: &GenerateOptions,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Self {
        let mut graph = Self::default();
        graph.modules = discover_modules(root);
        graph.workspaces = discover_workspaces(root);

        if matches!(options.resolver_mode, ResolverMode::Resolved) {
            match run_go_list(root) {
                Ok(packages) => graph.go_list_packages = packages,
                Err(message) => diagnostics.push(Diagnostic::warning(
                    "CHARTE_RS_GO_LIST_FAILED",
                    message,
                    None,
                    None,
                )),
            }
        }

        graph
    }

    pub fn module_for_dir(&self, dir: &Path) -> Option<&GoModule> {
        self.modules
            .iter()
            .filter(|module| dir.starts_with(&module.root))
            .max_by_key(|module| module.root.components().count())
    }

    pub fn local_replace_for(&self, import_path: &str) -> Option<&GoReplace> {
        self.modules
            .iter()
            .flat_map(|module| module.replaces.iter())
            .find(|replace| replace.module_path == import_path && replace.local_path.is_some())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct GoModule {
    pub module_path: String,
    pub root: PathBuf,
    pub relative_root: String,
    pub requires: BTreeMap<String, String>,
    pub replaces: Vec<GoReplace>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GoReplace {
    pub module_path: String,
    pub version: Option<String>,
    pub replacement: String,
    pub local_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GoWork {
    pub path: PathBuf,
    pub uses: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct GoListPackage {
    pub import_path: String,
    pub dir: Option<PathBuf>,
    #[serde(default)]
    pub go_files: Vec<String>,
    #[serde(default)]
    pub imports: Vec<String>,
    #[serde(default)]
    pub deps: Vec<String>,
}

fn discover_modules(root: &Path) -> Vec<GoModule> {
    walk_files(root)
        .into_iter()
        .filter(|path| path.file_name().and_then(|name| name.to_str()) == Some("go.mod"))
        .filter_map(|path| parse_go_mod(root, &path))
        .collect()
}

fn discover_workspaces(root: &Path) -> Vec<GoWork> {
    walk_files(root)
        .into_iter()
        .filter(|path| path.file_name().and_then(|name| name.to_str()) == Some("go.work"))
        .filter_map(|path| parse_go_work(&path))
        .collect()
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(read_dir) = fs::read_dir(root) else {
        return files;
    };

    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name == ".git" || name == "node_modules" || name == ".venv" || name == "target"
                })
            {
                continue;
            }
            files.extend(walk_files(&path));
        } else {
            files.push(path);
        }
    }

    files
}

fn parse_go_mod(root: &Path, path: &Path) -> Option<GoModule> {
    let source = fs::read_to_string(path).ok()?;
    let module_root = path.parent()?.to_path_buf();
    let mut module_path = None;
    let mut requires = BTreeMap::new();
    let mut replaces = Vec::new();
    let mut in_require_block = false;

    for raw_line in source.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("module ") {
            module_path = Some(value.trim().to_string());
            continue;
        }
        if line == "require (" {
            in_require_block = true;
            continue;
        }
        if in_require_block && line == ")" {
            in_require_block = false;
            continue;
        }
        if in_require_block {
            parse_require(line, &mut requires);
            continue;
        }
        if let Some(value) = line.strip_prefix("require ") {
            parse_require(value, &mut requires);
            continue;
        }
        if let Some(value) = line.strip_prefix("replace ")
            && let Some(replace) = parse_replace(&module_root, value)
        {
            replaces.push(replace);
        }
    }

    Some(GoModule {
        module_path: module_path?,
        root: module_root.clone(),
        relative_root: relative_path(root, &module_root),
        requires,
        replaces,
    })
}

fn parse_require(line: &str, requires: &mut BTreeMap<String, String>) {
    let mut parts = line.split_whitespace();
    if let (Some(module), Some(version)) = (parts.next(), parts.next()) {
        requires.insert(module.to_string(), version.to_string());
    }
}

fn parse_replace(module_root: &Path, value: &str) -> Option<GoReplace> {
    let (left, right) = value.split_once("=>")?;
    let mut left_parts = left.split_whitespace();
    let module_path = left_parts.next()?.to_string();
    let version = left_parts.next().map(str::to_string);
    let replacement = right.trim().to_string();
    let local_path = (replacement.starts_with("./") || replacement.starts_with("../"))
        .then(|| module_root.join(&replacement));

    Some(GoReplace {
        module_path,
        version,
        replacement,
        local_path,
    })
}

fn parse_go_work(path: &Path) -> Option<GoWork> {
    let source = fs::read_to_string(path).ok()?;
    let root = path.parent()?;
    let mut uses = Vec::new();
    let mut in_use_block = false;

    for raw_line in source.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line == "use (" {
            in_use_block = true;
            continue;
        }
        if in_use_block && line == ")" {
            in_use_block = false;
            continue;
        }
        if in_use_block {
            uses.push(root.join(line));
            continue;
        }
        if let Some(value) = line.strip_prefix("use ") {
            uses.push(root.join(value.trim()));
        }
    }

    Some(GoWork {
        path: path.to_path_buf(),
        uses,
    })
}

fn run_go_list(root: &Path) -> Result<Vec<GoListPackage>, String> {
    if let Some(packages) = GO_LIST_CACHE
        .lock()
        .map_err(|_| "failed to lock go list cache".to_string())?
        .get(root)
        .cloned()
    {
        return Ok(packages);
    }

    let mut child = Command::new("go")
        .args(["list", "-e", "-json", "./..."])
        .current_dir(root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("failed to run `go list`: {error}"))?;

    let started = Instant::now();
    loop {
        if child
            .try_wait()
            .map_err(|error| format!("failed to poll `go list`: {error}"))?
            .is_some()
        {
            break;
        }

        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            return Err("`go list` timed out after 10 seconds".to_string());
        }

        std::thread::sleep(Duration::from_millis(25));
    }

    let output = child
        .wait_with_output()
        .map_err(|error| format!("failed to collect `go list` output: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "`go list` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let stream = serde_json::Deserializer::from_slice(&output.stdout).into_iter::<GoListPackage>();
    let packages = stream.filter_map(Result::ok).collect::<Vec<_>>();
    GO_LIST_CACHE
        .lock()
        .map_err(|_| "failed to lock go list cache".to_string())?
        .insert(root.to_path_buf(), packages.clone());
    Ok(packages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replace_directive() {
        let replace = parse_replace(Path::new("/repo/app"), "example.com/models => ../models")
            .expect("replace");
        assert_eq!(replace.module_path, "example.com/models");
        assert_eq!(
            replace.local_path,
            Some(PathBuf::from("/repo/app/../models"))
        );
    }
}
