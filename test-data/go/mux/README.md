# go/mux Fixtures

These fixtures define the current supported surface for the `go/mux` adapter.

## Supported In This Pass

- Literal `HandleFunc(...).Methods(...)` routes.
- Literal `Handle(...).Methods(...)` routes when the handler argument can be named.
- Chained `Methods(...).Path(...).HandlerFunc(...)` and `Path(...).Methods(...).HandlerFunc(...)` routes.
- Chained `Path(...).Handler(...)` routes when the handler argument can be named.
- `NewRoute().Path(...).Methods(...).HandlerFunc(...)` routes.
- Literal `PathPrefix(...).Subrouter()` prefix composition.
- Static `PathPrefix(...).Handler(...)` and `PathPrefix(...).HandlerFunc(...)` catch-all routes, including `http.FileServer`/`http.StripPrefix` media hints.
- Multi-method route expansion.
- Routes without `.Methods(...)` are expanded to standard HTTP methods.
- Path normalization for mux regex templates such as `{id:[0-9]+}` to OpenAPI `{id}`, with regexes preserved as path parameter `pattern` constraints.
- Handler usage for `mux.Vars`, `r.URL.Query().Get`, `r.Header.Get`, and `r.Cookie`.
- Typed parameter inference from obvious `strconv` conversion calls.
- JSON request bodies from `json.NewDecoder(r.Body).Decode(&target)`, `json.NewDecoder(r.Body).Decode(target)`, and `json.Unmarshal(..., &target)` when the target variable type is locally resolvable, including pointer variables initialized with typed composite literals.
- Form and multipart request bodies from `FormValue`, `PostFormValue`, `ParseForm`, `ParseMultipartForm`, and `FormFile`.
- Raw request bodies from `io.ReadAll(r.Body)` as `application/octet-stream` binary schemas when no JSON unmarshal follows.
- Response statuses from `w.WriteHeader`, `http.Error`, and `http.Redirect`.
- JSON responses from `json.NewEncoder(w).Encode(value)`, `json.Marshal(value)` plus `w.Write(bytes)`, and framework helpers shaped like `WriteJSON(ctx, w, value)` when the value type is locally resolvable.
- Framework error helpers shaped like `BadRequest(...)`, `Unauthorized(...)`, `Forbidden(...)`, `InternalServerError(...)`, and `ServiceUnavailable(...)` as status-bearing JSON responses.
- Literal raw JSON responses written with `w.Write([]byte(...))`.
- Schema-less content for known response media types when the body shape is unknown.
- Text responses from `fmt.Fprint` and `fmt.Fprintf`.
- Response headers and static header values from `w.Header().Set` and `w.Header().Add`.
- Go model schemas from local module source, including structs, exported field filtering, JSON tags, nullable pointers, slices, maps, primitive aliases, enum aliases from typed string constants, embedded field promotion, validation/binding tags, well-known `time`, `json.RawMessage`, and UUID-shaped types, and same-package cross-file references.
- Router middleware from `Use(...)`, including helper-call middleware such as `RequireRights(...)`, subrouter inheritance, and rendering as `x-charte.rs-middleware`.
- Resolvable middleware short-circuit response/header effects before `next.ServeHTTP`, CORS/common header inference, and high-confidence or name-inferred auth promotion to OpenAPI `security`.
- Bearer auth middleware, anonymous middleware, OAuth-style claim/scope middleware, token parser/claim population hints, and request signature validation from generic Go middleware shapes.
- OpenAPI schema composition for embedded structs (`allOf`), safe interface variants (`oneOf` with discriminator), and permissive dynamic values (`anyOf`) when the source type supports a stable interpretation.
- Method declarations and method-value handlers when the method name is uniquely resolvable.
- Qualified local-package function handlers.
- `http.HandlerFunc(...)` wrappers and anonymous inline handlers with synthetic ids and body analysis through the normal request/response scanners.
- Decorator-wrapped handlers like `middleware()(http.HandlerFunc(handler))` when the inner `http.HandlerFunc` target is statically named.
- Host and scheme matchers rendered as operation-level OpenAPI `servers` when unambiguous, with server variables for mux host templates.
- Query and header matcher values rendered as parameter `const` constraints; key-only matchers still become required parameters.
- Route `Name(...)` values used as preferred `operationId` inputs when unique; method-value handler operation IDs are normalized to omit receiver variables.
- Host, scheme, query, header, route-name, path-pattern, and custom matcher facts retained as `x-charte.rs-route-constraints`.
- Package-level string constants, simple local string variables, and simple string concatenations for route paths.
- Package-qualified DTO resolution through local imports, including `internal/...` packages.
- Multi-module workspace resolution through `go.work` use entries.
- Local `replace` and explicit `vendored-source` resolver mode for DTO packages stored under `vendor/`.
- GOOS, GOARCH, `//go:build`, legacy `// +build`, and optional generated-source filtering during workspace discovery.
- `tools/charte-go` helper integration in `resolved` mode for package graph type facts, struct fields, tags, embeds, aliases, generics-visible underlying types, and dependency DTOs.
- Component schema and schema-property provenance in rendered OpenAPI, with public OpenAPI components pruned to schemas transitively reachable from operations.

- Handler `//` doc comment runs directly above named function/method declarations lifted into operation descriptions (`mux_doc_comment`) for routes that resolve the handler; handlers without doc comments emit no description fact.

## Known Unsupported Or Partial Cases

- Dependency type resolution from the Go module cache is available in `resolved` mode, but source-indexed provenance remains richer than helper-synthesized provenance.
- Vendored dependency source is only scanned in explicit `vendored-source` mode.
- Cross-package local module type resolution is package-qualified, but still source-index based rather than type-checker based.
- The `doc-quality-gaps` fixture captures anonymized real-world documentation patterns and locks in support for framework helper responses, pointer variable request decode targets, receiver-normalized operation IDs, public-doc component pruning, middleware/security helper effects, and non-renderable interface refs.
- The `security-polymorphism` fixture captures anonymized auth/JWT/request-signature and schema composition patterns using native Go mux middleware and DTOs. It also intentionally includes stacked auth middleware, constant-based required claims, and structured error-envelope helpers so remaining documentation-quality gaps are visible in goldens.
- Build tags are handled conservatively; full cgo and complex conditional compilation are not modeled.
- Middleware analysis only scans behavior before an obvious `ServeHTTP` handoff.
- Complex dynamic routes such as `fmt.Sprintf`, environment-driven paths, and function-call-derived paths emit `CHARTE_RS_GO_MUX_DYNAMIC_PATH`; stable literal prefixes are only partially represented.
- Deep Go semantics such as cgo-conditional files, build constraints beyond common tags, and highly dynamic generic/helper patterns remain partial.
