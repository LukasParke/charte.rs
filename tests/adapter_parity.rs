//! Adapter parity enforcement.
//!
//! Every adapter must clear the same extraction bar on its reference fixture:
//! routes, typed parameters, responses, handler documentation, component
//! schemas, and at least one locked diagnostic. Adapters whose frameworks
//! have idiomatic middleware/security/tag mechanisms must surface them as
//! facts. A new adapter — or a regression that silently drops a capability —
//! fails this suite.

use std::collections::BTreeMap;
use std::path::PathBuf;

use charte_rs::{generate, to_pretty_json};

struct ParitySpec {
    adapter: &'static str,
    fixture: &'static str,
    /// fact kind -> minimum count on the primary fixture
    min_facts: &'static [(&'static str, usize)],
    /// additional fixtures exercising capabilities outside the primary one
    extra_facts: &'static [(&'static str, &'static str, usize)],
    min_components: usize,
    min_diagnostics: usize,
}

const SPECS: &[ParitySpec] = &[
    ParitySpec {
        adapter: "go/mux",
        fixture: "test-data/go/mux/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("response", 1),
            ("description", 1),
        ],
        extra_facts: &[
            ("test-data/go/mux/middleware", "middleware", 1),
            ("test-data/go/mux/security-polymorphism", "security", 1),
            ("test-data/go/mux/type-models", "schema", 1),
        ],
        min_components: 0,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "go/chi",
        fixture: "test-data/go/chi/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "typescript/express",
        fixture: "test-data/typescript/express/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "typescript/fastify",
        fixture: "test-data/typescript/fastify/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 3,
    },
    ParitySpec {
        adapter: "typescript/hono",
        fixture: "test-data/typescript/hono/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 2,
    },
    ParitySpec {
        adapter: "typescript/nestjs",
        fixture: "test-data/typescript/nestjs/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("tag", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 2,
    },
    ParitySpec {
        adapter: "typescript/sveltekit",
        fixture: "test-data/typescript/sveltekit/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("response", 1),
            ("description", 1),
            ("schema", 1),
        ],
        // Deliberately absent: middleware/security/tags — SvelteKit has no
        // per-route idioms for them; fabricating would be unfaithful.
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 2,
    },
    ParitySpec {
        adapter: "typescript/nextjs",
        fixture: "test-data/typescript/nextjs/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
        ],
        // Deliberately absent: component schemas (handlers carry no payload
        // types at the boundary) and tags (no source-level tag syntax).
        extra_facts: &[],
        min_components: 0,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "python/fastapi",
        fixture: "test-data/python/fastapi/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("tag", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "python/flask",
        fixture: "test-data/python/flask/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "java/jaxrs",
        fixture: "test-data/java/jaxrs/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("tag", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
    ParitySpec {
        adapter: "java/spring",
        fixture: "test-data/java/spring/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("tag", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 2,
    },
    ParitySpec {
        adapter: "rust/axum",
        fixture: "test-data/rust/axum/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 2,
    },
    ParitySpec {
        adapter: "rust/actix",
        fixture: "test-data/rust/actix/basic-service",
        min_facts: &[
            ("route", 1),
            ("parameter", 1),
            ("request_body", 1),
            ("response", 1),
            ("description", 1),
            ("middleware", 1),
            ("security", 1),
            ("schema", 1),
        ],
        extra_facts: &[],
        min_components: 1,
        min_diagnostics: 1,
    },
];

fn fact_kind(fact: &charte_rs::facts::ExtractionFact) -> &'static str {
    use charte_rs::facts::ExtractionFact::*;
    match fact {
        Route(_) => "route",
        RouteConstraint(_) => "route_constraint",
        Security(_) => "security",
        Handler(_) => "handler",
        Middleware(_) => "middleware",
        Parameter(_) => "parameter",
        RequestBody(_) => "request_body",
        Response(_) => "response",
        Schema(_) => "schema",
        Tag(_) => "tag",
        Description(_) => "description",
        Deprecation(_) => "deprecation",
    }
}

fn counts(fixture_root: &str) -> BTreeMap<&'static str, usize> {
    let result = generate(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(fixture_root)
            .as_path(),
    )
    .unwrap_or_else(|error| panic!("generate {fixture_root}: {error}"));
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for fact in &result.facts {
        *counts.entry(fact_kind(fact)).or_default() += 1;
    }
    counts
}

#[test]
fn every_adapter_clears_the_uniform_extraction_bar() {
    for spec in SPECS {
        let counts = counts(spec.fixture);
        for (kind, minimum) in spec.min_facts {
            let actual = counts.get(kind).copied().unwrap_or(0);
            assert!(
                actual >= *minimum,
                "{}: {} facts = {actual}, required >= {minimum} (all: {counts:?})",
                spec.adapter,
                kind
            );
        }
    }
}

#[test]
fn capability_fixtures_exercise_their_capabilities() {
    for spec in SPECS {
        for (fixture, kind, minimum) in spec.extra_facts {
            let counts = counts(fixture);
            let actual = counts.get(kind).copied().unwrap_or(0);
            assert!(
                actual >= *minimum,
                "{} ({fixture}): {kind} facts = {actual}, required >= {minimum}",
                spec.adapter
            );
        }
    }
}

#[test]
fn every_adapter_renders_components_and_locks_diagnostics() {
    for spec in SPECS {
        let document_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(spec.fixture);
        let result = generate(&document_root)
            .unwrap_or_else(|error| panic!("generate {}: {error}", spec.fixture));
        let openapi = to_pretty_json(&result.openapi).unwrap();
        let value: serde_json::Value = serde_json::from_str(&openapi).unwrap();

        let components = value["components"]["schemas"]
            .as_object()
            .map(|schemas| schemas.len())
            .unwrap_or(0);
        if spec.min_components > 0 {
            assert!(
                components >= spec.min_components,
                "{}: {} component schemas, required >= {}",
                spec.adapter,
                components,
                spec.min_components
            );
        }

        let diagnostics = value["x-charte.rs-diagnostics"]
            .as_array()
            .map(|entries| entries.len())
            .unwrap_or_else(|| panic!("{}: x-charte.rs-diagnostics array missing", spec.adapter));
        assert!(
            diagnostics >= spec.min_diagnostics,
            "{}: {} diagnostics, required >= {} (unsupported patterns must be locked)",
            spec.adapter,
            diagnostics,
            spec.min_diagnostics
        );
    }
}

#[test]
fn every_adapter_documents_its_surface() {
    for spec in SPECS {
        let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(spec.fixture);
        // READMEs live either next to the fixture (basic-service/README.md)
        // or one level up at the framework root (go/mux style).
        let readme = fixture_dir.join("README.md");
        let framework_readme = fixture_dir.join("../README.md");
        assert!(
            readme.exists() || framework_readme.exists(),
            "{}: missing support-matrix README (checked {} and {})",
            spec.adapter,
            readme.display(),
            framework_readme.display()
        );
    }
}
