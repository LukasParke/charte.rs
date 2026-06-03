use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

pub fn run_go_helper(input: &[u8]) -> Option<Vec<u8>> {
    let helper_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/charte-go");
    let executable = helper_executable_path();
    if needs_rebuild(&helper_dir, &executable) && !build_helper(&helper_dir, &executable) {
        return run_helper_with_go_run(&helper_dir, input);
    }
    run_helper_executable(&executable, input).or_else(|| run_helper_with_go_run(&helper_dir, input))
}

fn helper_executable_path() -> PathBuf {
    let suffix = std::env::consts::EXE_SUFFIX;
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("charte-go-helper{suffix}"))
}

fn needs_rebuild(helper_dir: &Path, executable: &Path) -> bool {
    let Ok(executable_modified) = modified_at(executable) else {
        return true;
    };
    ["main.go", "go.mod", "go.sum"]
        .iter()
        .map(|file| helper_dir.join(file))
        .filter_map(|path| modified_at(&path).ok())
        .any(|source_modified| source_modified > executable_modified)
}

fn modified_at(path: &Path) -> std::io::Result<SystemTime> {
    fs::metadata(path)?.modified()
}

fn build_helper(helper_dir: &Path, executable: &Path) -> bool {
    if let Some(parent) = executable.parent() {
        if fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    Command::new("go")
        .arg("build")
        .arg("-o")
        .arg(executable)
        .arg(".")
        .current_dir(helper_dir)
        .env("GOWORK", "off")
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn run_helper_executable(executable: &Path, input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new(executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.as_mut()?.write_all(input).ok()?;
    let output = child.wait_with_output().ok()?;
    output.status.success().then_some(output.stdout)
}

fn run_helper_with_go_run(helper_dir: &Path, input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new("go")
        .arg("run")
        .arg(".")
        .current_dir(helper_dir)
        .env("GOWORK", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.as_mut()?.write_all(input).ok()?;
    let output = child.wait_with_output().ok()?;
    output.status.success().then_some(output.stdout)
}
