#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

run() {
  echo "==> $1"
  shift
  "$@"
}

run "go/mux/basic-service" bash -c "cd '$ROOT/go/mux/basic-service' && GOWORK=off go test ./..."
run "go/mux/request-usage" bash -c "cd '$ROOT/go/mux/request-usage' && GOWORK=off go test ./..."
run "go/mux/middleware" bash -c "cd '$ROOT/go/mux/middleware' && GOWORK=off go test ./..."
run "go/mux/module-resolution" bash -c "cd '$ROOT/go/mux/module-resolution' && GOWORK=off go test ./..."
run "go/mux/go-work" bash -c "cd '$ROOT/go/mux/go-work' && GOWORK='$ROOT/go/mux/go-work/go.work' go test ./app"
run "go/mux/vendor-source" bash -c "cd '$ROOT/go/mux/vendor-source' && GOWORK=off GOFLAGS=-mod=mod go test ./..."
run "go/mux/response-usage" bash -c "cd '$ROOT/go/mux/response-usage' && GOWORK=off go test ./..."
run "go/mux/type-models" bash -c "cd '$ROOT/go/mux/type-models' && GOWORK=off go test ./..."
run "go/mux/route-matchers" bash -c "cd '$ROOT/go/mux/route-matchers' && GOWORK=off go test ./..."
run "go/mux/standard-openapi-promotions" bash -c "cd '$ROOT/go/mux/standard-openapi-promotions' && GOWORK=off go test ./..."
run "go/mux/inline-prefix-dynamic" bash -c "cd '$ROOT/go/mux/inline-prefix-dynamic' && GOWORK=off go test ./..."
run "go/mux/doc-quality-gaps" bash -c "cd '$ROOT/go/mux/doc-quality-gaps' && GOWORK=off go test ./..."
run "go/mux/security-polymorphism" bash -c "cd '$ROOT/go/mux/security-polymorphism' && GOWORK=off go test ./..."
run "go/mux/resolved-helper-dependency" bash -c "cd '$ROOT/go/mux/resolved-helper-dependency' && GOWORK=off go test ./..."
run "go/chi" bash -c "cd '$ROOT/go/chi/basic-service' && GOWORK=off go test ./..."

run "java/jaxrs" bash -c "cd '$ROOT/java/jaxrs/basic-service' && mkdir -p target/classes && javac -d target/classes \$(rg --files ../../stubs/src/main/java src/main/java -g '*.java') && java -cp target/classes com.example.api.Smoke"
run "java/spring" bash -c "cd '$ROOT/java/spring/basic-service' && mkdir -p target/classes && javac -d target/classes \$(rg --files ../../stubs/src/main/java src/main/java -g '*.java') && java -cp target/classes com.example.api.Smoke"

run "typescript/nestjs" bash -c "cd '$ROOT/typescript/nestjs/basic-service' && npm install --silent && npm run check --silent"
run "typescript/sveltekit" bash -c "cd '$ROOT/typescript/sveltekit/basic-service' && npm install --silent && npm run check --silent"
run "typescript/express" bash -c "cd '$ROOT/typescript/express/basic-service' && npm install --silent && npm run check --silent"
run "typescript/fastify" bash -c "cd '$ROOT/typescript/fastify/basic-service' && npm install --silent && npm run check --silent"
run "typescript/hono" bash -c "cd '$ROOT/typescript/hono/basic-service' && npm install --silent && npm run check --silent"

run "python/fastapi" bash -c "cd '$ROOT/python/fastapi/basic-service' && uv run python -c 'from app.main import app; print(app.title)'"
run "python/flask" bash -c "cd '$ROOT/python/flask/basic-service' && uv run python -c 'from app import app; print(app.name)'"

run "rust/axum" bash -c "cd '$ROOT/rust/axum/basic-service' && cargo check --quiet"
run "rust/actix" bash -c "cd '$ROOT/rust/actix/basic-service' && cargo check --quiet"

echo "All fixture projects passed."
