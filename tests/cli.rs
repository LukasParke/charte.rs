use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn temp_out(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charte-cli-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture() -> String {
    format!(
        "{}/test-data/typescript/express/basic-service",
        env!("CARGO_MANIFEST_DIR")
    )
}

#[test]
fn cli_generate_writes_yaml_facts_and_diagnostics() {
    let exe = env!("CARGO_BIN_EXE_charte-rs");
    let out = temp_out("yaml");
    let openapi = out.join("openapi.yaml");
    let facts = out.join("facts.json");
    let diagnostics = out.join("diagnostics.json");

    let status = Command::new(exe)
        .args([
            "generate",
            &fixture(),
            "--output",
            openapi.to_str().unwrap(),
            "--format",
            "yaml",
            "--facts-output",
            facts.to_str().unwrap(),
            "--diagnostics-output",
            diagnostics.to_str().unwrap(),
        ])
        .status()
        .expect("run charte-rs binary");
    assert!(status.success(), "generate exited with {status}");

    let yaml = fs::read_to_string(&openapi).unwrap();
    assert!(yaml.contains("openapi: 3.1.0"), "missing version header");
    assert!(yaml.contains("operationId"), "no operations rendered");
    assert!(yaml.contains("x-charte.rs-provenance"), "no provenance");

    let facts: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&facts).unwrap()).expect("facts JSON");
    assert!(facts.is_array());
    assert!(
        facts
            .as_array()
            .unwrap()
            .iter()
            .any(|fact| fact["kind"] == "route"),
        "facts must include routes"
    );

    let diagnostics: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&diagnostics).unwrap()).expect("diagnostics JSON");
    assert!(diagnostics.is_array());

    let _ = fs::remove_dir_all(&out);
}

#[test]
fn cli_defaults_to_json_output() {
    let exe = env!("CARGO_BIN_EXE_charte-rs");
    let out = temp_out("json");
    let openapi = out.join("openapi.json");

    let status = Command::new(exe)
        .args([
            "generate",
            &fixture(),
            "--output",
            openapi.to_str().unwrap(),
        ])
        .status()
        .expect("run charte-rs binary");
    assert!(status.success(), "generate exited with {status}");

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&openapi).unwrap()).expect("OpenAPI JSON");
    assert_eq!(json["openapi"], "3.1.0");
    assert!(!json["paths"].as_object().expect("paths object").is_empty());

    let _ = fs::remove_dir_all(&out);
}

#[test]
fn cli_base_path_prefixes_paths_and_emits_server() {
    let exe = env!("CARGO_BIN_EXE_charte-rs");
    let out = temp_out("base-path");
    let openapi = out.join("openapi.json");

    let status = Command::new(exe)
        .args([
            "generate",
            &fixture(),
            "--output",
            openapi.to_str().unwrap(),
            "--base-path",
            "/api/v2",
        ])
        .status()
        .expect("run charte-rs binary");
    assert!(status.success(), "generate exited with {status}");

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&openapi).unwrap()).expect("OpenAPI JSON");
    let paths = json["paths"].as_object().expect("paths object");
    assert!(
        paths.keys().all(|path| path.starts_with("/api/v2/")),
        "every path must carry the base path: {paths:?}"
    );
    assert_eq!(json["servers"][0]["url"], "/api/v2");

    let _ = fs::remove_dir_all(&out);
}

#[test]
fn cli_rejects_missing_arguments() {
    let exe = env!("CARGO_BIN_EXE_charte-rs");
    let status = Command::new(exe).args(["generate"]).output().expect("run");
    assert!(!status.status.success(), "missing --output must fail");
}
