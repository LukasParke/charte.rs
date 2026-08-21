use std::path::PathBuf;

use charte_rs::{generate, to_pretty_json};

fn fixture_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("test-data/typescript/fastify/{name}"))
}

#[test]
fn fastify_fixtures_match_golden_files() {
    let name = "basic-service";
    let result = generate(fixture_root(name)).expect("generate fastify fixture");

    assert_eq!(
        to_pretty_json(&result.facts).expect("serialize facts"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/test-data/typescript/fastify/basic-service/expected.facts.json"
        )),
        "{name} facts changed",
    );
    assert_eq!(
        to_pretty_json(&result.diagnostics).expect("serialize diagnostics"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/test-data/typescript/fastify/basic-service/expected.diagnostics.json"
        )),
        "{name} diagnostics changed",
    );
    assert_eq!(
        to_pretty_json(&result.openapi).expect("serialize openapi"),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/test-data/typescript/fastify/basic-service/expected.openapi.json"
        )),
        "{name} OpenAPI changed",
    );
}
