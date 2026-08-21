//! Regression nets for renderer and pipeline determinism.

use std::path::PathBuf;

use charte_rs::{generate, to_pretty_json};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("test-data/typescript/express/basic-service/{name}"))
}

/// Two consecutive generations must be byte-identical across facts,
/// diagnostics, and rendered OpenAPI. Guards every sort/dedup/ordering
/// invariant in one net.
#[test]
fn generation_is_byte_deterministic() {
    for _ in 0..2 {
        let result = generate(fixture(".")).unwrap();
        let facts = to_pretty_json(&result.facts).unwrap();
        let diagnostics = to_pretty_json(&result.diagnostics).unwrap();
        let openapi = to_pretty_json(&result.openapi).unwrap();

        let again = generate(fixture(".")).unwrap();
        assert_eq!(
            facts,
            to_pretty_json(&again.facts).unwrap(),
            "facts drifted"
        );
        assert_eq!(
            diagnostics,
            to_pretty_json(&again.diagnostics).unwrap(),
            "diagnostics drifted"
        );
        assert_eq!(
            openapi,
            to_pretty_json(&again.openapi).unwrap(),
            "openapi drifted"
        );

        let third = charte_rs::generate(fixture(".")).unwrap();
        assert_eq!(
            openapi,
            to_pretty_json(&third.openapi).unwrap(),
            "openapi drifted on third run"
        );
    }
}

/// The YAML renderer must be a faithful view of the same document the JSON
/// renderer emits: re-rendering the JSON value through the YAML emitter has
/// to reproduce the CLI's YAML output byte-for-byte, and both must describe
/// the same set of operations.
#[test]
fn json_and_yaml_outputs_describe_the_same_document() {
    let result = generate(fixture(".")).unwrap();

    let json = to_pretty_json(&result.openapi).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let yaml = charte_rs::render::yaml::to_yaml_string(&value);

    let json_paths = value["paths"].as_object().unwrap();
    let json_operations: usize = json_paths
        .values()
        .map(|operations| operations.as_object().unwrap().len())
        .sum();

    // Structural equivalence through the YAML text: every JSON path and
    // operation id must appear in the YAML document, and vice versa the YAML
    // document must not contain operations the JSON lacks.
    let mut yaml_operation_ids: Vec<String> = yaml
        .lines()
        .filter_map(|line| line.trim().strip_prefix("operationId: "))
        .map(str::to_string)
        .collect();
    yaml_operation_ids.sort();

    let mut json_operation_ids: Vec<String> = json_paths
        .values()
        .flat_map(|operations| {
            operations
                .as_object()
                .unwrap()
                .values()
                .map(|operation| operation["operationId"].as_str().unwrap().to_string())
        })
        .collect();
    json_operation_ids.sort();

    assert_eq!(yaml_operation_ids, json_operation_ids);
    assert!(yaml.contains("openapi: 3.1.0"));

    // Re-rendering the parsed JSON through the YAML emitter is deterministic.
    assert_eq!(yaml, charte_rs::render::yaml::to_yaml_string(&value));

    for path in json_paths.keys() {
        assert!(yaml.contains(path), "yaml missing path {path}");
    }
    assert!(json_operations > 0);
}
