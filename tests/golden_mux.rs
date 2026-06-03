use std::path::PathBuf;

use charte_rs::{
    config::{GenerateOptions, ResolverMode},
    generate, generate_with_options, to_pretty_json,
};

struct GoldenFixture {
    name: &'static str,
    expected_facts: &'static str,
    expected_diagnostics: &'static str,
    expected_openapi: &'static str,
}

struct ModeGoldenFixture {
    name: &'static str,
    options: GenerateOptions,
    expected_facts: &'static str,
    expected_diagnostics: &'static str,
    expected_openapi: &'static str,
}

fn fixture_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("test-data/go/mux/{name}"))
}

fn mode_fixtures() -> Vec<ModeGoldenFixture> {
    vec![
        ModeGoldenFixture {
            name: "vendor-source",
            options: GenerateOptions {
                resolver_mode: ResolverMode::VendoredSource,
                ..GenerateOptions::default()
            },
            expected_facts: include_str!(
                "../test-data/go/mux/vendor-source/expected.vendored.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/vendor-source/expected.vendored.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/vendor-source/expected.vendored.openapi.json"
            ),
        },
        ModeGoldenFixture {
            name: "resolved-helper-dependency",
            options: GenerateOptions {
                resolver_mode: ResolverMode::Resolved,
                ..GenerateOptions::default()
            },
            expected_facts: include_str!(
                "../test-data/go/mux/resolved-helper-dependency/expected.resolved.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/resolved-helper-dependency/expected.resolved.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/resolved-helper-dependency/expected.resolved.openapi.json"
            ),
        },
    ]
}

fn fixtures() -> Vec<GoldenFixture> {
    vec![
        GoldenFixture {
            name: "basic-service",
            expected_facts: include_str!("../test-data/go/mux/basic-service/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/basic-service/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/basic-service/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "request-usage",
            expected_facts: include_str!("../test-data/go/mux/request-usage/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/request-usage/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/request-usage/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "middleware",
            expected_facts: include_str!("../test-data/go/mux/middleware/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/middleware/expected.diagnostics.json"
            ),
            expected_openapi: include_str!("../test-data/go/mux/middleware/expected.openapi.json"),
        },
        GoldenFixture {
            name: "module-resolution",
            expected_facts: include_str!(
                "../test-data/go/mux/module-resolution/expected.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/module-resolution/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/module-resolution/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "go-work",
            expected_facts: include_str!("../test-data/go/mux/go-work/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/go-work/expected.diagnostics.json"
            ),
            expected_openapi: include_str!("../test-data/go/mux/go-work/expected.openapi.json"),
        },
        GoldenFixture {
            name: "response-usage",
            expected_facts: include_str!("../test-data/go/mux/response-usage/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/response-usage/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/response-usage/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "type-models",
            expected_facts: include_str!("../test-data/go/mux/type-models/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/type-models/expected.diagnostics.json"
            ),
            expected_openapi: include_str!("../test-data/go/mux/type-models/expected.openapi.json"),
        },
        GoldenFixture {
            name: "route-matchers",
            expected_facts: include_str!("../test-data/go/mux/route-matchers/expected.facts.json"),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/route-matchers/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/route-matchers/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "standard-openapi-promotions",
            expected_facts: include_str!(
                "../test-data/go/mux/standard-openapi-promotions/expected.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/standard-openapi-promotions/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/standard-openapi-promotions/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "inline-prefix-dynamic",
            expected_facts: include_str!(
                "../test-data/go/mux/inline-prefix-dynamic/expected.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/inline-prefix-dynamic/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/inline-prefix-dynamic/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "doc-quality-gaps",
            expected_facts: include_str!(
                "../test-data/go/mux/doc-quality-gaps/expected.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/doc-quality-gaps/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/doc-quality-gaps/expected.openapi.json"
            ),
        },
        GoldenFixture {
            name: "security-polymorphism",
            expected_facts: include_str!(
                "../test-data/go/mux/security-polymorphism/expected.facts.json"
            ),
            expected_diagnostics: include_str!(
                "../test-data/go/mux/security-polymorphism/expected.diagnostics.json"
            ),
            expected_openapi: include_str!(
                "../test-data/go/mux/security-polymorphism/expected.openapi.json"
            ),
        },
    ]
}

#[test]
fn mux_resolver_mode_fixtures_match_golden_files() {
    for fixture in mode_fixtures() {
        let result = generate_with_options(fixture_root(fixture.name), fixture.options)
            .expect("generate mux resolver-mode fixture");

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

#[test]
fn mux_fixtures_match_golden_files() {
    for fixture in fixtures() {
        let result = generate(fixture_root(fixture.name)).expect("generate mux fixture");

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
