# Test Data Projects

This directory contains generic fixture projects used to build and verify framework adapters.

Each fixture should represent source patterns the extractor must understand:

- Route declarations.
- Mounted or prefixed routers.
- Path, query, header, cookie, and body access.
- Response status, body, headers, and content type signals.
- Unsupported or ambiguous dynamic patterns that should produce diagnostics.

Fixtures are intentionally small. They are test inputs for static analysis, not full applications.

## Fixture-First Adapter Development

Every adapter change should start with an anonymized fixture that captures the source pattern found in a real codebase. Do not encode private service, customer, tenant, or package names into fixtures. Use domain-neutral names and keep examples small enough to review while still exercising realistic routing, request, response, schema, middleware, and security behavior.

When an adapter gap is found:

1. Identify the source pattern and expected OpenAPI behavior.
2. Create or extend an anonymized fixture under that adapter's `test-data` tree.
3. Generate the current facts, diagnostics, and OpenAPI goldens to capture the baseline.
4. Implement the smallest generic extractor, IR, or renderer change that handles the pattern.
5. Refresh only intentional golden changes.
6. Update the adapter README support matrix.
7. Run adapter-focused golden tests and the full fixture smoke suite.

Facts may stay exhaustive for debugging, but rendered OpenAPI should be public-doc focused: prefer route-reachable request/response schemas and avoid leaking test, mock, repository, or app wiring internals unless they are part of the API surface.

## Expected Fixture Shape

Each adapter directory should eventually include:

- Source files that exercise framework-specific patterns.
- Expected extraction facts where useful.
- Expected OpenAPI snapshots for end-to-end checks.
- Expected diagnostics for unsupported patterns.
- An adapter README describing supported patterns and known limitations.

The initial fixtures focus on source coverage first. Expected facts, OpenAPI snapshots, and diagnostics can be added as the IR and renderer stabilize.
