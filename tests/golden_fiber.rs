use std::path::PathBuf;

use charte_rs::{generate, to_pretty_json};

struct GoldenFixture {
    name: &'static str,
    expected_facts: &'static str,
    expected_diagnostics: &'static str,
    expected_openapi: &'static str,
}

fn fixture_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("test-data/go/fiber/{name}"))
}

fn fixtures() -> Vec<GoldenFixture> {
    vec![GoldenFixture {
        name: "basic-service",
        expected_facts: include_str!("../test-data/go/fiber/basic-service/expected.facts.json"),
        expected_diagnostics: include_str!(
            "../test-data/go/fiber/basic-service/expected.diagnostics.json"
        ),
        expected_openapi: include_str!("../test-data/go/fiber/basic-service/expected.openapi.json"),
    }]
}

#[test]
fn fiber_fixtures_match_golden_files() {
    for fixture in fixtures() {
        let result = generate(fixture_root(fixture.name)).expect("generate fiber fixture");

        assert_eq!(
            to_pretty_json(&result.facts).expect("serialize facts"),
            fixture.expected_facts,
            "{} facts changed",
            fixture.name
        );
        assert_eq!(
            to_pretty_json(&result.diagnostics).expect("serialize diagnostics"),
            fixture.expected_diagnostics,
            "{} diagnostics changed",
            fixture.name
        );
        assert_eq!(
            to_pretty_json(&result.openapi).expect("serialize openapi"),
            fixture.expected_openapi,
            "{} OpenAPI changed",
            fixture.name
        );
    }
}
