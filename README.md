# charte.rs

Generate OpenAPI 3.1 documents directly from web-framework source code.
charte.rs parses real code with tree-sitter, recognizes framework route
declarations, request/response signals, parameters, middleware, security
hints, and model types, then renders a deterministic OpenAPI document that
stays faithful to the source — every generated element carries provenance
back to a file, byte range, and extraction reason.

## Usage

```bash
cargo run -- generate <repo> --output openapi.json [options]

Options:
  --output <file>                 OpenAPI output path (required)
  --facts-output <file>           Extraction facts dump (JSON)
  --diagnostics-output <file>     Diagnostics dump (JSON)
  --format <json|yaml>            Output format (default: json)
  --generated-source-policy       include | exclude generated Go sources
  --base-path <prefix>            prepend a global URL prefix to every path
                                  and emit it as the document server
  --goos / --goarch               Go build context
  --go-build-tag <tag>            Enabled Go build tags (repeatable)
  --generated-source-policy       include | exclude generated Go sources
```

Facts and diagnostics are part of the product: low-confidence findings are
visible as `x-charte.rs-*` extensions in the OpenAPI output, as structured
facts, and as warnings — never silently guessed.

## Architecture

```text
CLI
 -> workspace discovery        (src/workspace.rs)   ignore rules, manifests, Go build context
 -> parser registry            (src/parser/)        tree-sitter grammars + parse diagnostics
 -> adapter registry           (src/adapters/mod.rs)
 -> language/framework adapters (src/adapters/*)    emit extraction facts, never OpenAPI
 -> intermediate representation (src/ir.rs)         deterministic operations + schemas
 -> validation & diagnostics    (src/diagnostics.rs, src/ir.rs)
 -> renderer                    (src/render/)       OpenAPI 3.1 JSON or YAML
```

Core invariants:

- Operation identity is `(path, method)`; ordering is deterministic; output
  diffs cleanly.
- Facts carry `schema_version`, `adapter_id`, `confidence`, `source_span`
  (`file`, byte range, row/column, node kind, `extraction_reason`).
- Unknown schemas render explicitly instead of being fabricated.
- Duplicate or conflicting route declarations become
  `CHARTE_RS_IR_CONFLICTING_ROUTES` diagnostics before rendering.
- Framework knowledge lives only inside framework adapters; the core stays
  generic.
- Handler documentation (`///`, JSDoc, docstrings) and grouping metadata
  (FastAPI `tags=[...]`, NestJS `@ApiTags`) lift into OpenAPI operation
  descriptions and `tags` where the adapter supports them.

## Adapter Status

| Adapter | Status |
| --- | --- |
| go/mux | Reference implementation (routes, schemas, middleware/security, constraints, vendor/go.work/resolved modes) |
| go/chi | Implemented (routes, groups/mounts, request/response, middleware evidence) |
| typescript/express | Implemented (routes, mounts, params, bodies, responses, middleware evidence, doc comments) |
| typescript/fastify | Implemented (route object/shorthand, JSON Schema, plugin prefixes, doc comments) |
| typescript/hono | Implemented (methods, chains, mounts/basePath, constrained params) |
| typescript/nextjs | Implemented (App Router filesystem routes, params, signals, middleware/security, doc comments) |
| typescript/nestjs | Implemented (decorators, DTOs, HttpCode/Header/Redirect) |
| typescript/sveltekit | Implemented (filesystem routes, event signals, response helpers, doc comments) |
| python/fastapi | Implemented (decorators, APIRouter/include_router, Pydantic, Annotated, docstring descriptions) |
| python/flask | Implemented (routes/blueprints/add_url_rule, request/response signals, docstring descriptions) |
| java/jaxrs | Implemented (annotations, BeanParam, Response builder, entity returns, javadoc descriptions) |
| java/spring | Implemented (mappings, parameter annotations, ResponseEntity, DTOs) |
| rust/axum | Implemented (routers/nest/merge, extractors, tuple responses, Result returns, serde renames, custom extractor hints, doc comments) |
| rust/actix | Implemented (macros, resource/scope, HttpResponse builders, doc comments) |

Per-adapter supported patterns and known limitations live in each fixture's
README under `test-data/<lang>/<framework>/`.

## Testing

- Golden tests compare facts, diagnostics, and OpenAPI against committed
  snapshots: `cargo test`.
- Fixture smoke suite compiles/type-checks every fixture project with its
  native toolchain: `make fixtures` (needs go/javac/npm/uv/cargo).

Fixture-first development: when an adapter gap is found, add an anonymized
fixture reproducing the pattern, capture goldens, then implement the smallest
generic change. See `test-data/README.md`.

## Adding an Adapter

1. **Read the contracts.** `src/adapters/mod.rs` defines `FrameworkAdapter`
   (`id`, `language`, `framework`, `matches`, `extract`) and
   `FactIdAllocator`. `src/facts.rs` defines every fact kind. `src/ir.rs`
   shows how facts become operations. Pick the closest reference adapter:
   `typescript/express.rs` for tree-sitter JS-family patterns,
   `go/mux.rs` for the Go path (module graph + index), and the sibling
   adapters for Python/Java/Rust conventions.
2. **Register it** in `framework_adapters()` (`src/adapters/mod.rs`) and, for
   Go, in the dispatch branch of `generate_with_options` (`src/lib.rs`).
3. **Write the fixture first.** Extend `test-data/<lang>/<fw>/basic-service`
   until it exercises every pattern from your plan section plus at least one
   unsupported pattern per diagnostic you will emit. Never weaken a fixture
   to make extraction easier.
4. **Implement `matches`** by scanning parsed files for real framework usage
   (imports, dependency strings). A false positive runs your extractor on
   unrelated code; a false negative silences the adapter entirely.
5. **Implement `extract`.** Sort routes by declaration position, allocate
   fact ids through `FactIdAllocator`, attach a `SourceSpan` with a
   descriptive `extraction_reason` to everything, and prefer
   `Confidence::Inferred` over fabrication. Emit named `Schema` facts for
   model types; the renderer prunes components to what operations reach.
6. **Diagnose every unsupported pattern** with a stable
   `CHARTE_RS_<FW>_<TOPIC>` warning code. Silence is a bug.
7. **Capture goldens**: run the CLI over the fixture into
   `expected.{facts,openapi,diagnostics}.json`, add `tests/golden_<fw>.rs`
   mirroring `tests/golden_express.rs`, and make it pass.
8. **Document** supported surface and known limitations in
   `test-data/<lang>/<fw>/README.md`.

An adapter is *supported* only when it has fixture coverage for direct and
mounted routes, parameters, bodies, responses, and unsupported cases;
source-span evidence on every operation; golden facts, diagnostics, and
OpenAPI; and a README documenting both sides.
