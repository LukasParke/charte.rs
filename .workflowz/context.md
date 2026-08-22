# charte.rs — current state (shared background for research agents)

charte.rs is a Rust CLI that generates OpenAPI 3.1 from SOURCE CODE using tree-sitter grammars (no annotations required). Every extracted element carries provenance (file/byte-range/line + extraction reason) and confidence levels. Facts flow into a language-agnostic IR, then render deterministically to JSON or YAML. All output byte-deterministic; 49 tests incl. a parity suite that mechanically enforces a uniform capability bar across adapters.

## Adapters today (13)
- Go: gorilla/mux, chi
- TypeScript: Express, Fastify, Hono, NestJS, Next.js App Router, SvelteKit
- Python: FastAPI, Flask
- Java: JAX-RS, Spring MVC
- Rust: Axum, Actix Web

## Capabilities per adapter (uniform bar enforced by tests)
routes; path/query/header/cookie params; request bodies; response statuses/bodies/headers; named component schemas (structs/interfaces/dataclasses/pydantic records w/ serde+validation constraints); middleware evidence; security schemes (annotations, guards, name-heuristic promotion); route constraints (host/scheme/query matchers) -> servers; doc comments -> descriptions; tags (explicit source metadata only).

## Deliberately out of scope today
runtime traffic capture; full type-checking; per-language semantic analysis beyond tree-sitter + optional Go type-checker helper (golang.org/x/tools via a sidecar binary in `resolved` mode).

## Real-world validation
Validated on a large production TS monorepo (openrouter-web): 20k files, Hono services on Cloudflare Workers, Next.js frontend (296 app-router files), Temporal workers, pub/sub queue packages, a hand-maintained management OpenAPI yaml.

## Your task context
We are charting the future: which popular languages/frameworks/packages to add next, which API paradigms beyond HTTP REST exist in real codebases, what features comparable tooling offers that we lack, and genuinely revolutionary directions that leverage our unique assets (multi-language tree-sitter core, provenance-first facts IR, deterministic goldens).
