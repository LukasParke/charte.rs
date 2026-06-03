# OpenAPI Generation Plan

## Project Vision

Build a Rust command-line tool that crawls source code with tree-sitter, extracts API surface area directly from concrete syntax trees and abstracted semantic context, and emits accurate OpenAPI documents that remain faithful to the raw code.

The tool should avoid fragile regex-style parsing. Its core advantage is language-aware source traversal: parse real code, identify framework conventions, infer routes, request/response shapes, parameters, status codes, authentication behavior, and metadata, then serialize those findings into OpenAPI 3.x.

## Goals

- Generate OpenAPI documents from source code without requiring developers to maintain separate annotations for every endpoint.
- Support multiple languages and web frameworks through pluggable language/framework adapters.
- Preserve source fidelity by attaching generated OpenAPI elements back to file paths, syntax ranges, and extraction evidence.
- Make unsupported or ambiguous behavior explicit instead of guessing silently.
- Provide a stable intermediate representation so parsing, inference, validation, and rendering stay decoupled.

## Non-Goals for the First Version

- Full semantic type checking across every supported language.
- Perfect inference for dynamic routing or highly metaprogrammed APIs.
- Runtime traffic capture.
- Replacing hand-written OpenAPI documents immediately.
- Broad language support before one or two frameworks are deeply understood.

## Core Pipeline

1. Discover source files.
   - Walk the target repository.
   - Apply include/exclude rules.
   - Detect candidate languages by extension and tree-sitter grammar availability.
   - Record dependency manifests and lockfiles as workspace facts without resolving them by default.

2. Parse source files.
   - Use tree-sitter grammars to produce syntax trees.
   - Keep file contents, parse errors, and node ranges available for later evidence.
   - Cache parse results by file hash for incremental runs.

3. Run language/framework adapters.
   - Identify route declarations, controllers, handlers, middleware, schemas, and response builders.
   - Follow local references where possible.
   - Emit extraction facts instead of OpenAPI directly.

4. Build an intermediate API model.
   - Normalize route facts into endpoints, operations, parameters, request bodies, responses, security requirements, and schema references.
   - Track confidence and provenance for every inferred field.

5. Validate and resolve.
   - Merge duplicate discoveries.
   - Resolve schema references.
   - Surface conflicts and unknowns as diagnostics.
   - Fail only when output would be structurally invalid.

6. Render OpenAPI.
   - Generate OpenAPI 3.1 by default.
   - Preserve deterministic ordering for clean diffs.
   - Support JSON and YAML output.

## Reference Adapter Contract

The first phase should prove one adapter deeply before broadening the roadmap. `go/mux` is the reference adapter because it exercises route builders, chained calls, subrouters, handler references, unsupported matchers, and common Go project layout without requiring full type checking.

The reference adapter is complete only when the entire product loop is stable:

- Workspace discovery identifies application source files, dependency manifests, lockfiles, and intentionally excluded generated dependency trees.
- Tree-sitter parsing produces syntax trees, parse diagnostics, and source spans.
- The adapter emits extraction facts, not OpenAPI.
- The IR normalizer converts facts into deterministic operations and diagnostics.
- The renderer emits OpenAPI 3.1 from the IR.
- Fixture tests compare expected facts, diagnostics, and OpenAPI separately.

### Versioned Contracts

The first implementation should treat internal contracts as product surfaces even if they are not public APIs yet.

Extraction facts should include:

- `schema_version`.
- `adapter_id`.
- `kind`, such as `route_declared`, `unsupported_pattern`, `request_signal`, or `response_signal`.
- `confidence`.
- `source_span`.
- `extraction_reason`.

The IR should define stable invariants:

- Operation identity is method plus normalized OpenAPI path.
- Operation ordering is deterministic.
- Path parameters are unique per operation.
- Unknown schemas are represented explicitly instead of fabricated.
- Duplicate or conflicting route facts become diagnostics before rendering.

Diagnostics should include:

- Stable diagnostic code.
- Severity.
- Message.
- Source span when available.
- Adapter id.
- Related fact ids when useful.
- Whether the diagnostic affects output validity.

### Adapter Lifecycle

Adapters should move through explicit support states:

- `experimental`: can extract useful facts but contracts and diagnostics may change.
- `reference`: used to prove or evolve core contracts.
- `supported`: has fixture coverage, expected facts, expected diagnostics, expected OpenAPI, and a README documenting supported patterns and known limitations.
- `deprecated`: still loadable, but no longer a target for new inference work.

No adapter should be called supported until it satisfies the adapter support criteria and has stable fixture outputs.

## Dependency Scanning Strategy

Dependency scanning may matter for Java and Go projects, especially for classpath/module-aware analysis. It should be designed as an explicit capability rather than accidentally introduced by walking generated dependency folders.

The first pass is source-only extraction with manifest awareness:

- Application source files are scanned.
- Dependency manifests and lockfiles are recorded as workspace facts where cheap, such as `go.mod`, `go.sum`, `pom.xml`, `build.gradle`, `package-lock.json`, `uv.lock`, and `Cargo.lock`.
- Generated dependency trees are excluded by default, including `node_modules`, `.venv`, `target`, `build`, `dist`, `.svelte-kit`, and Go `vendor`.
- Java fixture stubs are treated as test harness classpath material, not application source.
- Dependency resolution does not run package managers in the first implementation slice.

Later dependency modes should be explicit:

- `source-only`: scan application source and record manifests.
- `manifest-aware`: inspect manifests and lockfiles, but do not fetch or traverse dependency source.
- `vendored-source`: include checked-in dependency source such as Go `vendor` when configured.
- `resolved-classpath`: use a resolved Java classpath or Go module cache for deeper type and symbol evidence.

Fixture roots must be explicit. Scanning all of `test-data/` is not a valid adapter test because it mixes app source, stubs, generated output, and multiple ecosystems.

## Proposed Architecture

```text
CLI
  -> workspace discovery
  -> parser registry
  -> adapter registry
  -> language/framework adapters
  -> extraction facts
  -> API intermediate representation
  -> validation and diagnostics
  -> OpenAPI renderer
```

### Core Design

The core should be extremely fast, memory efficient, and intentionally small. It should own the generic mechanics of repository traversal, parsing, syntax tree access, fact collection, IR construction, diagnostics, and OpenAPI rendering. It should not contain framework-specific assumptions.

The core should be modular enough to load, import, or register handlers that know how to extract API data for a specific language and framework pair. This keeps the base engine stable while allowing framework logic to evolve independently.

Core responsibilities:

- Walk repositories quickly with predictable memory usage.
- Parse files with tree-sitter and expose compact syntax accessors.
- Register available language and framework adapters.
- Dispatch parsed files to matching adapters.
- Collect extraction facts with source provenance.
- Normalize facts into a shared IR.
- Render deterministic OpenAPI output.

Adapter responsibilities:

- Understand the exact framework patterns used to declare routers, controllers, handlers, middleware, schemas, request parsing, and response construction.
- Emit extraction facts, not OpenAPI documents.
- Keep framework-specific heuristics and edge cases out of the core.
- Report unsupported patterns clearly when code cannot be faithfully inferred.

### Rust Modules

- `cli`: command-line arguments, config loading, output paths, exit behavior.
- `workspace`: repository walking, ignore rules, file classification.
- `parser`: tree-sitter language registration, parse caching, syntax tree wrappers.
- `adapter_registry`: adapter discovery, registration, capability matching.
- `adapters`: language and framework-specific extraction handlers.
- `facts`: raw findings emitted by adapters with source provenance.
- `ir`: normalized API model independent of source language.
- `diagnostics`: warnings, confidence levels, unsupported patterns, conflict reporting.
- `render`: OpenAPI JSON/YAML serialization.
- `testing`: fixtures, golden outputs, snapshot helpers.

### Adapter Layout

Adapters should be organized by language first, then framework:

```text
adapters/
  typescript/
    express/
    fastify/
    hono/
    nestjs/
    sveltekit/
  java/
    jaxrs/
    spring/
  go/
    chi/
    mux/
  python/
    fastapi/
    flask/
  rust/
    axum/
    actix/
```

Each framework adapter should contain only the extraction logic for that framework's concrete source patterns. For example, an Express adapter should know about `app.get`, `router.post`, mounted routers, middleware chains, and request/response usage. A FastAPI adapter should know about decorators, dependency injection, Pydantic models, response models, and route metadata.

The adapter boundary should make it possible to add or remove a framework without changing the IR or renderer. Language-level helpers can be shared within a language directory when they are truly syntax-level concerns, such as import resolution or type declaration traversal.

### Adapter Interface

The first trait can stay small:

```rust
trait Adapter {
    fn id(&self) -> AdapterId;
    fn language(&self) -> LanguageId;
    fn framework(&self) -> FrameworkId;
    fn matches(&self, workspace: &WorkspaceFacts) -> MatchResult;
    fn extract(&self, input: AdapterInput<'_>, sink: &mut FactSink) -> Result<(), AdapterError>;
}
```

The important design constraint is that adapters receive parsed source and write facts. They should not mutate global state, perform rendering, or own cross-project orchestration.

## Intermediate Representation

The IR should be smaller and more explicit than OpenAPI. It should describe what the code says before renderer-specific expansion.

Key entities:

- `ApiDocument`: service-level metadata, operations, shared schemas, diagnostics.
- `Operation`: HTTP method, path template, handler identity, parameters, request body, responses, security.
- `Parameter`: name, location, required flag, schema, source evidence.
- `Schema`: primitive, object, array, enum, union, reference, unknown.
- `Response`: status code, body schema, content type, headers.
- `SourceSpan`: file path, byte range, row/column range, node kind, extraction reason.
- `Confidence`: exact, inferred, partial, unknown.

Every generated OpenAPI field that came from code should be traceable to one or more `SourceSpan` values.

## Adapter Strategy

Each adapter should be narrow and composable:

- A language handler understands syntax, imports, declarations, literals, and local symbol references.
- A framework handler understands conventions such as routes, decorators, handlers, middleware, serializers, and response helpers.
- A schema handler understands type declarations, validation schemas, DTOs, or framework-specific schema builders.

In the adapter architecture, these can be implemented as smaller internal handlers inside each framework adapter. The public adapter remains the unit the core loads and dispatches, while route extraction, parameter extraction, schema extraction, middleware extraction, and response extraction can stay separate internally.

Initial support should focus on one ecosystem enough to prove the architecture. Good first candidates:

- TypeScript with Express/Fastify/Hono/SvelteKit/NestJS because OpenAPI generation demand is high and tree-sitter support is mature.
- Python with FastAPI/Flask because route and schema conventions are common and visible in source.
- Java with Spring/JAX-RS because annotation-driven APIs are common in enterprise services.
- Go with chi/gorilla mux because route composition and `net/http` handlers are common in service code.
- Rust with Axum/Actix because the tool itself is Rust and handler extraction would exercise harder type patterns.

## Target Frameworks and Extraction Patterns

The adapter roadmap should be explicit about what each framework adapter recognizes. Every target below should map to fixture projects in `test-data/` before the adapter is considered supported.

### Target Order

10. `go/mux`: common legacy and existing-service Go router target.
11. `go/chi`: idiomatic Go router target.
12. `java/jaxrs`: standard Java REST annotation target.
13. `java/spring`: annotation-heavy enterprise Java target.
14. `typescript/nestjs`: decorator-heavy enterprise TypeScript target.
15. `typescript/sveltekit`: filesystem-routing TypeScript target.
16. `typescript/express`: early TypeScript adapter and architecture validation target.
17. `python/fastapi`: type-hint and metadata-rich Python target.
18. `typescript/fastify`: schema-rich JavaScript/TypeScript target.
19. `typescript/hono`: modern edge/runtime-neutral TypeScript target.
20. `python/flask`: common Python target with looser conventions.
21. `rust/axum`: Rust target with compositional routing.
22. `rust/actix`: Rust macro/attribute target.

The first five priorities should establish the fact model, route normalization, handler parameter inference, response/status detection, annotation/decorator extraction, and diagnostics style across Go, Java, and TypeScript. Later adapters should reuse those contracts rather than introduce new IR concepts unless the existing model is insufficient.

### Priority 10: Go Gorilla Mux

Adapter path: `adapters/go/mux`

Primary route declarations:

- `mux.NewRouter()`
- `r.HandleFunc(path, handler).Methods("GET")`
- `r.Handle(path, handler).Methods("POST")`
- `r.Methods("GET").Path(path).HandlerFunc(handler)`
- `r.Path(path).Methods("GET").HandlerFunc(handler)`
- `r.PathPrefix(prefix).Subrouter()`
- `r.PathPrefix(prefix).Handler(handler)` as low-confidence route evidence
- `r.NewRoute().Path(path).Methods(methods...).HandlerFunc(handler)`
- `r.Use(middleware)` as middleware evidence

Request extraction targets:

- `mux.Vars(r)["id"]`
- `r.URL.Query().Get("name")`
- `r.Header.Get("header-name")`
- `r.Cookie("name")`
- `json.NewDecoder(r.Body).Decode(&target)`
- `io.ReadAll(r.Body)`
- `r.FormValue("name")`
- `r.ParseForm()`, `r.ParseMultipartForm(...)`

Response extraction targets:

- `w.WriteHeader(code)`
- `json.NewEncoder(w).Encode(value)`
- `w.Write(bytes)`
- `fmt.Fprint(w, value)`, `fmt.Fprintf(w, ...)`
- `w.Header().Set(name, value)`
- `w.Header().Add(name, value)`
- `http.Error(w, message, code)`
- `http.Redirect(w, r, location, code)`

Fixture groups:

- `handle-func`: direct `HandleFunc(...).Methods(...)`
- `route-builders`: `Methods().Path().HandlerFunc()` and `NewRoute()`
- `subrouters`: `PathPrefix(...).Subrouter()`
- `request-usage`: mux vars, query, headers, cookies, JSON/form bodies
- `response-usage`: status codes, JSON encoding, headers, errors, redirects
- `unsupported-matchers`: host, scheme, custom matcher, and regex-heavy routes before support lands

### Priority 11: Go Chi

Adapter path: `adapters/go/chi`

Primary route declarations:

- `chi.NewRouter()`
- `r.Get(path, handler)`
- `r.Post(path, handler)`
- `r.Put(path, handler)`
- `r.Patch(path, handler)`
- `r.Delete(path, handler)`
- `r.Options(path, handler)`
- `r.Head(path, handler)`
- `r.Method(method, path, handler)`
- `r.MethodFunc(method, path, handlerFunc)`
- `r.Route(prefix, func(r chi.Router) { ... })`
- `r.Mount(prefix, childRouter)`
- `r.Group(func(r chi.Router) { ... })`
- `r.With(middleware...).Get(path, handler)` as middleware evidence

Request extraction targets:

- `chi.URLParam(r, "id")`
- `r.URL.Query().Get("name")`
- `r.Header.Get("header-name")`
- `r.Cookie("name")`
- `json.NewDecoder(r.Body).Decode(&target)`
- `io.ReadAll(r.Body)`
- `r.FormValue("name")`
- `r.ParseForm()`, `r.ParseMultipartForm(...)`

Response extraction targets:

- `w.WriteHeader(code)`
- `json.NewEncoder(w).Encode(value)`
- `w.Write(bytes)`
- `fmt.Fprint(w, value)`, `fmt.Fprintf(w, ...)`
- `w.Header().Set(name, value)`
- `w.Header().Add(name, value)`
- `http.Error(w, message, code)`
- `http.Redirect(w, r, location, code)`

Fixture groups:

- `basic-routes`: direct chi HTTP methods
- `route-groups`: `Route`, `Mount`, and `Group`
- `middleware`: `With` and nested middleware
- `request-usage`: URL params, query, headers, cookies, JSON/form bodies
- `response-usage`: status codes, JSON encoding, headers, errors, redirects
- `unsupported-dynamic-routes`: variable routers and dynamic path construction

### Priority 12: Java JAX-RS

Adapter path: `adapters/java/jaxrs`

Primary route declarations:

- Class-level `@Path`
- Method-level `@Path`
- `@GET`, `@POST`, `@PUT`, `@DELETE`, `@HEAD`, `@OPTIONS`
- `@PATCH` where the implementation or dependency provides it
- Resource classes registered through common application classes as later project-level evidence

Request extraction targets:

- `@PathParam`
- `@QueryParam`
- `@HeaderParam`
- `@CookieParam`
- `@FormParam`
- `@BeanParam`
- `@Context`
- Unannotated entity parameters as request bodies where framework rules make that clear
- Bean classes used through `@BeanParam`

Response and metadata extraction targets:

- `@Consumes`
- `@Produces`
- `Response.ok(entity).build()`
- `Response.status(code).entity(entity).build()`
- `Response.noContent().build()`
- `Response.created(uri).build()`
- Direct entity return types
- `GenericEntity<T>` wrappers

Fixture groups:

- `resource-classes`: class and method `@Path` composition
- `http-methods`: `@GET`, `@POST`, `@PUT`, `@PATCH`, `@DELETE`
- `parameters`: path, query, header, cookie, form, bean params
- `media-types`: `@Consumes` and `@Produces`
- `response-builder`: `Response` status/entity/header patterns
- `entity-returns`: direct POJO and generic return types
- `unsupported-registration`: application scanning and custom resource registration

### Priority 13: Java Spring

Adapter path: `adapters/java/spring`

Primary route declarations:

- `@RestController`
- `@Controller` with `@ResponseBody`
- Class-level `@RequestMapping(path)` or `@RequestMapping(value=...)`
- Method-level `@RequestMapping(path, method = RequestMethod.GET)`
- `@GetMapping(path)`, `@PostMapping`, `@PutMapping`, `@PatchMapping`, `@DeleteMapping`
- Multiple route aliases through `path`, `value`, or arrays

Request extraction targets:

- `@PathVariable`
- `@RequestParam`
- `@RequestBody`
- `@RequestHeader`
- `@CookieValue`
- `@ModelAttribute`
- `@RequestPart`
- `@Valid` and validation annotations as schema constraints where visible
- Java record/class DTOs used as request bodies

Response and metadata extraction targets:

- `@ResponseStatus(HttpStatus.CREATED)`
- `ResponseEntity<T>`
- `ResponseEntity.status(...).body(...)`
- `ResponseEntity.ok(...)`
- `ResponseEntity.noContent().build()`
- Direct return types from `@ResponseBody`/`@RestController` methods
- `produces` and `consumes` on mapping annotations
- `HttpHeaders` and `ResponseEntity` headers as response header evidence

Fixture groups:

- `rest-controllers`: class and method mappings
- `request-mapping`: generic `@RequestMapping` methods and composed mappings
- `parameters`: path variables, query params, headers, cookies, bodies
- `dto-schemas`: Java classes, records, validation annotations
- `response-entity`: status codes, headers, bodies, empty responses
- `mapping-arrays`: multiple paths and multiple methods
- `unsupported-custom-annotations`: composed annotations before meta-annotation resolution

### Priority 14: TypeScript NestJS

Adapter path: `adapters/typescript/nestjs`

Primary route declarations:

- `@Controller(prefix)`
- `@Get(path)`, `@Post`, `@Put`, `@Patch`, `@Delete`, `@Options`, `@Head`, `@All`
- Class method handlers inside controller classes
- Module/controller discovery through `@Module({ controllers: [...] })`

Request extraction targets:

- `@Param(name)`
- `@Query(name)`
- `@Body()`, `@Body(name)`
- `@Headers(name)`
- `@Req()`, `@Request()`
- `@UploadedFile()`, `@UploadedFiles()`

Response and metadata extraction targets:

- `@HttpCode(code)`
- `@Header(name, value)`
- `@Redirect(url, statusCode)`
- `@Res()`, `@Response()`
- DTO classes used by `@Body()`
- Common Swagger decorators as a later extension: `@ApiTags`, `@ApiOperation`, `@ApiResponse`, `@ApiBody`, `@ApiParam`, `@ApiQuery`

### Priority 15: TypeScript SvelteKit

Adapter path: `adapters/typescript/sveltekit`

Primary route declarations:

- `src/routes/**/+server.ts`
- `src/routes/**/+server.js`
- Exported `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`, and `HEAD` functions
- `export function GET(event) { ... }`
- `export const POST: RequestHandler = async (event) => { ... }`
- Route path inference from filesystem segments

Filesystem path extraction targets:

- Static segments: `src/routes/api/users/+server.ts` -> `/api/users`
- Dynamic segments: `[id]` -> `{id}`
- Optional segments: `[[id]]`
- Rest segments: `[...path]`
- Route groups and layout-only segments as SvelteKit-specific path normalization cases
- Param matchers such as `[id=integer]` as validation evidence

Request extraction targets:

- Handler event destructuring: `{ params, url, request, cookies, locals, setHeaders }`
- `event.params.id`, `params.id`
- `event.url.searchParams.get("name")`, `url.searchParams.get("name")`
- `event.request.json()`, `request.json()`
- `event.request.formData()`, `request.formData()`
- `event.request.text()`, `request.text()`
- `event.request.headers.get("header-name")`, `request.headers.get("header-name")`
- `event.cookies.get("name")`, `cookies.get("name")`

Response extraction targets:

- `json(value)`
- `json(value, { status, headers })`
- `text(value)`
- `new Response(body)`
- `new Response(body, { status, headers })`
- `error(status, message)`
- `redirect(status, location)`
- `setHeaders({ ... })`

Fixture groups:

- `server-functions`: named and const HTTP method exports
- `filesystem-paths`: static, dynamic, optional, rest, and matcher segments
- `request-event`: params, query, headers, cookies, body parsing
- `response-helpers`: `json`, `text`, `Response`, `error`, `redirect`
- `typescript-types`: `RequestHandler` annotations and local type references
- `unsupported-dynamic-responses`: response construction too dynamic to infer

### Priority 16: TypeScript Express

Adapter path: `adapters/typescript/express`

Primary route declarations:

- `app.get(path, ...handlers)`, `app.post`, `app.put`, `app.patch`, `app.delete`, `app.options`, `app.head`, `app.all`
- `router.get(path, ...handlers)`, `router.post`, `router.put`, `router.patch`, `router.delete`, `router.options`, `router.head`, `router.all`
- `app.route(path).get(...handlers).post(...handlers)`
- `router.route(path).get(...handlers).put(...handlers).delete(...handlers)`
- `express.Router()` assignments and exported routers
- `app.use(prefix, router)` and `router.use(prefix, childRouter)` mounted routers

Initial supported path forms:

- Literal strings: `"/users"`, `"/users/:id"`
- Template literals with no expressions: `` `/users/:id` ``
- Mounted literal prefixes composed with child router literal paths

Diagnostic-only path forms:

- Regular expression routes
- Arrays of paths
- Template literals with expressions
- Paths built through variables that cannot be resolved locally

Request extraction targets:

- Path parameters from route tokens such as `:id`
- `req.params.id`, `req.params["id"]`
- `req.query.name`, `req.query["name"]`
- `req.body`, `req.body.field`, `req.body["field"]`
- `req.headers`, `req.headers["x-name"]`
- `req.get("header-name")`, `req.header("header-name")`
- `req.cookies.name`, `req.signedCookies.name`

Response extraction targets:

- `res.status(code).json(value)`
- `res.status(code).send(value)`
- `res.json(value)`
- `res.send(value)`
- `res.sendStatus(code)`
- `res.type(contentType)`
- `res.set(name, value)`, `res.header(name, value)`
- `res.location(value)`
- `res.end()`

Fixture groups:

- `basic-routes`: direct `app.METHOD` and `router.METHOD`
- `mounted-routers`: nested routers and prefixes
- `route-chains`: `app.route` and `router.route`
- `middleware`: middleware arrays and handler ordering
- `request-usage`: params, query, body, headers, cookies
- `response-usage`: status codes, content types, JSON bodies, empty responses
- `unsupported-dynamic-routes`: regex, arrays, and dynamic path construction

### Priority 17: Python FastAPI

Adapter path: `adapters/python/fastapi`

Primary route declarations:

- `@app.get(path)`, `@app.post`, `@app.put`, `@app.patch`, `@app.delete`, `@app.options`, `@app.head`
- `@router.get(path)`, `@router.post`, `@router.put`, `@router.patch`, `@router.delete`, `@router.options`, `@router.head`
- `@app.api_route(path, methods=[...])`
- `@router.api_route(path, methods=[...])`
- `APIRouter(prefix=..., tags=..., dependencies=..., responses=...)`
- `app.include_router(router, prefix=..., tags=..., dependencies=..., responses=...)`

Metadata extraction targets:

- Decorator `tags`
- Decorator `summary`
- Decorator `description`
- Decorator `response_description`
- Decorator `status_code`
- Decorator `response_model`
- Decorator `responses`
- Decorator `deprecated`
- Router-level prefix, tags, dependencies, and responses

Parameter and body extraction targets:

- Path parameters from route tokens such as `{item_id}`
- Function parameters with Python type annotations
- `typing.Annotated`
- `Path(...)`
- `Query(...)`
- `Body(...)`
- `Header(...)`
- `Cookie(...)`
- `Form(...)`
- `File(...)`
- `Depends(...)`
- Pydantic `BaseModel` request bodies

Response extraction targets:

- `response_model` as the primary response schema source
- `status_code` as the primary status source
- `responses={...}` for additional OpenAPI responses
- Direct returns of dict/list literals as low-confidence examples
- `JSONResponse`, `Response`, `PlainTextResponse`, `HTMLResponse`, and `StreamingResponse`

Fixture groups:

- `decorator-routes`: direct app/router decorators
- `router-prefixes`: `APIRouter` and `include_router`
- `parameters`: path, query, header, cookie, body, form, file
- `pydantic-models`: request and response models
- `metadata`: tags, summaries, descriptions, status codes, deprecated routes
- `dependencies`: global, router, and operation dependencies
- `responses`: response models, extra responses, explicit response classes

### Priority 18: TypeScript Fastify

Adapter path: `adapters/typescript/fastify`

Primary route declarations:

- `fastify.route({ method, url, schema, handler })`
- `fastify.get(url, options, handler)`
- `fastify.post(url, options, handler)`
- `fastify.put(url, options, handler)`
- `fastify.patch(url, options, handler)`
- `fastify.delete(url, options, handler)`
- `fastify.options(url, options, handler)`
- `fastify.head(url, options, handler)`
- Plugin registration through `fastify.register(plugin, { prefix })`

Schema extraction targets:

- Route `schema.body`
- Route `schema.querystring`
- Route `schema.params`
- Route `schema.headers`
- Route `schema.response`
- Inline JSON Schema object literals
- Locally declared JSON Schema constants
- `addSchema` and `$ref` as a later extension once local schema references are stable
- `fluent-json-schema` builder chains as a later extension

Request extraction targets:

- `request.params`
- `request.query`
- `request.body`
- `request.headers`

Response extraction targets:

- `reply.code(code).send(value)`
- `reply.status(code).send(value)`
- `reply.send(value)`
- `reply.type(contentType)`
- `reply.header(name, value)`
- `reply.headers(headersObject)`
- Handler return values from `async` handlers

Fixture groups:

- `route-object`: `fastify.route` declarations
- `route-shorthand`: `fastify.get/post/...` declarations
- `schema-inline`: inline JSON Schema for params, query, body, headers, responses
- `schema-constants`: locally referenced schema constants
- `plugins-prefixes`: registered plugins with prefixes
- `reply-usage`: status codes, headers, content types, return values
- `unsupported-schema-builders`: `$ref`, shared schemas, fluent builders before support lands

### Priority 19: TypeScript Hono

Adapter path: `adapters/typescript/hono`

Primary route declarations:

- `app.get(path, handler)`, `app.post`, `app.put`, `app.patch`, `app.delete`, `app.options`, `app.all`
- `app.on(method, path, handler)`
- `app.on([methods], path, handler)`
- `app.on(method, [paths], handler)`
- `new Hono().get(path, handler).post(path, handler)` chained routes
- `app.route(prefix, childApp)` mounted Hono apps
- `app.basePath(prefix)` prefixed applications
- `app.use(path, middleware)` as middleware evidence

Initial supported path forms:

- Literal strings: `"/posts"`, `"/posts/:id"`
- Optional parameters such as `"/api/animal/:type?"`
- Hono regex-constrained parameters such as `"/post/:date{[0-9]+}"`
- Mounted literal prefixes composed through `route` or `basePath`

Diagnostic-only path forms:

- Wildcard-heavy paths that cannot map cleanly to OpenAPI
- Multiple path arrays until multi-operation expansion is implemented
- Dynamic path expressions that cannot be resolved locally
- Custom HTTP methods until the OpenAPI operation model supports extensions for them

Request extraction targets:

- `c.req.param("id")`
- `c.req.param()` object destructuring
- `c.req.query("name")`
- `c.req.queries("name")`
- `c.req.json()`
- `c.req.parseBody()`
- `c.req.header("header-name")`
- `c.req.valid("json")`, `c.req.valid("query")`, `c.req.valid("param")` as validator-backed schema evidence

Response extraction targets:

- `c.json(value)`
- `c.json(value, status)`
- `c.json(value, status, headers)`
- `c.text(value)`
- `c.html(value)`
- `c.body(value)`
- `c.redirect(location, status)`
- `c.status(code)`
- `c.header(name, value)`

Fixture groups:

- `basic-routes`: direct `app.METHOD` routes
- `chained-routes`: `new Hono().get(...).post(...)`
- `route-mounts`: `app.route` and `basePath`
- `path-params`: named, optional, and regex-constrained params
- `request-usage`: param, query, body, headers, validation
- `response-usage`: JSON/text/html/body redirects, status codes, headers
- `unsupported-dynamic-routes`: dynamic paths, multiple path arrays, custom methods

### Priority 20: Python Flask

Adapter path: `adapters/python/flask`

Primary route declarations:

- `@app.route(path, methods=[...])`
- `@blueprint.route(path, methods=[...])`
- `app.add_url_rule(path, endpoint, view_func, methods=[...])`
- `Blueprint(name, import_name, url_prefix=...)`
- `app.register_blueprint(blueprint, url_prefix=...)`

Request extraction targets:

- `request.args.get(name)`
- `request.args[name]`
- `request.view_args`
- `request.get_json()`
- `request.json`
- `request.form`
- `request.files`
- `request.headers.get(name)`
- `request.cookies.get(name)`

Response extraction targets:

- `jsonify(value)`
- `return value, status`
- `return value, status, headers`
- `make_response(value, status)`
- `Response(...)`
- `redirect(...)`
- `abort(status)`

### Priority 21: Rust Axum

Adapter path: `adapters/rust/axum`

Primary route declarations:

- `Router::new().route(path, get(handler))`
- `route(path, post(handler))`, `put`, `patch`, `delete`, `options`, `head`, `any`
- Chained method routers such as `get(handler).post(handler)`
- `nest(prefix, router)`
- `merge(router)`
- `route_layer(...)` and `layer(...)` as middleware evidence

Request extraction targets:

- `Path<T>`
- `Query<T>`
- `Json<T>`
- `Form<T>`
- `HeaderMap`
- `TypedHeader<T>`
- `State<T>`
- Tuples of extractors in handler parameters

Response extraction targets:

- Return types implementing `IntoResponse`
- `(StatusCode, Json<T>)`
- `(StatusCode, HeaderMap, Json<T>)`
- `Json<T>`
- `StatusCode`
- Explicit `Response`

### Priority 22: Rust Actix Web

Adapter path: `adapters/rust/actix`

Primary route declarations:

- `#[get(path)]`, `#[post(path)]`, `#[put(path)]`, `#[patch(path)]`, `#[delete(path)]`
- `web::resource(path).route(web::get().to(handler))`
- `web::scope(prefix)`
- `App::new().service(...)`
- `App::new().route(path, web::get().to(handler))`

Request extraction targets:

- `web::Path<T>`
- `web::Query<T>`
- `web::Json<T>`
- `web::Form<T>`
- `HttpRequest`
- Header access through request APIs

Response extraction targets:

- `HttpResponse::Ok().json(value)`
- `HttpResponse::Created().json(value)`
- `HttpResponse::BadRequest().finish()`
- `HttpResponse::build(StatusCode::...)`
- Handler return types such as `impl Responder`, `Result<impl Responder, E>`, and `web::Json<T>`

### Adapter Support Criteria

An adapter is considered supported only when it has:

- Fixture coverage for direct routes, mounted/prefixed routes, parameters, request bodies, responses, and unsupported dynamic cases.
- Source-span evidence for every extracted operation.
- Golden OpenAPI output for every fixture group.
- Diagnostics for every unsupported pattern the adapter intentionally skips.
- A short adapter README documenting supported patterns and known limitations.

## First Implementation Slice

Start with a reference-adapter vertical slice for Priority 10, `go/mux`:

1. CLI accepts `generate <repo> --output <file>`.
2. Workspace discovery finds Go application files and records dependency manifests as workspace facts.
3. Workspace discovery excludes generated dependency trees by default.
4. Tree-sitter parses Go files and reports parse diagnostics.
5. The `go/mux` adapter extracts simple literal routes:
   - HTTP method.
   - Path.
   - Handler function name.
   - Source span.
   - Initial route forms such as `r.HandleFunc(path, handler).Methods("GET")`, `r.Methods("GET").Path(path).HandlerFunc(handler)`, `r.Path(path).Methods("DELETE").HandlerFunc(handler)`, and `r.NewRoute().Path(path).Methods("POST").HandlerFunc(handler)`.
   - Literal prefix composition through `PathPrefix(...).Subrouter()`.
6. Unsupported mux patterns emit diagnostics instead of being silently ignored.
7. Facts are serialized in deterministic order for fixture tests.
8. IR stores operations with unknown schemas.
9. Renderer emits valid OpenAPI 3.1 JSON with `paths` and placeholder responses.
10. Golden fixture tests verify deterministic facts, diagnostics, and OpenAPI for `test-data/go/mux/basic-service`.

This slice should produce useful output even before deeper schema inference exists. It should also establish the test workflow that every later adapter must follow.

## Milestones

### Milestone 1: Skeleton

- Set up CLI argument parsing.
- Add tree-sitter dependency and the Go grammar.
- Parse target files.
- Add basic diagnostics and logging.
- Add fixture-based tests.

### Milestone 2: Route Extraction

- Implement the `go/mux` adapter.
- Extract method/path/handler triples.
- Normalize framework path syntax into OpenAPI path templates.
- Render minimal valid OpenAPI.

### Milestone 3: Parameters

- Infer path parameters from route templates.
- Infer query parameters from common request access patterns.
- Infer headers/cookies where framework APIs are explicit.
- Add confidence and provenance in diagnostics.

### Milestone 4: Schemas

- Extract request body schemas from validation/type declarations.
- Extract response body schemas from serializers, DTOs, typed handlers, or response builders.
- Resolve local schema references.
- Emit reusable `components.schemas`.

### Milestone 5: Project-Scale Accuracy

- Add import/reference resolution for common local patterns.
- Support incremental parsing/cache.
- Add conflict detection across files.
- Improve diagnostics for unsupported dynamic constructs.

### Milestone 6: Multi-Language Adapter Model

- Formalize adapter traits.
- Add a second language/framework implementation.
- Document how to add new adapters.
- Keep shared IR and renderer stable.

## Testing Strategy

- Unit tests for path normalization, schema conversion, and source-span mapping.
- Fixture tests with tiny representative applications.
- Extensive `test-data` projects for each language/framework adapter.
- Golden OpenAPI snapshots for deterministic renderer behavior.
- Golden fact snapshots for adapter extraction behavior.
- Golden diagnostic snapshots for unsupported, partial, or ambiguous behavior.
- Negative fixtures for dynamic or unsupported patterns.
- Regression tests for every extraction bug.

Fixtures should include both source code and expected diagnostics, not only expected OpenAPI output.

### Adapter Test Data

Each adapter should be developed against generic but realistic target codebases stored as test data. These codebases should be broad enough to capture real framework usage without depending on private application code.

Suggested structure:

```text
test-data/
  typescript/
    express/
      basic-routes/
      mounted-routers/
      middleware/
      request-response-shapes/
      unsupported-dynamic-routes/
    fastify/
    hono/
    nestjs/
    sveltekit/
  java/
    jaxrs/
    spring/
  go/
    chi/
    mux/
  python/
    fastapi/
    flask/
  rust/
    axum/
    actix/
```

Each fixture project should include:

- Source files that represent one framework pattern or edge case.
- Expected extraction facts.
- Expected OpenAPI output for stable end-to-end behavior.
- Expected diagnostics for unsupported, partial, or ambiguous extraction.
- A scanner root that excludes generated dependency trees unless a fixture explicitly tests dependency scanning.

Adapter development should start from these fixtures. The workflow should be: add or expand a generic target codebase, capture the expected facts and diagnostics, then implement the adapter logic until the generated OpenAPI is stable and source-faithful.

## Open Questions

- Should configuration live in `charte.rs.toml`, command-line flags, or both?
- Should the first renderer target OpenAPI 3.1 only, or support 3.0 from the start?
- How should the tool expose low-confidence findings: comments, diagnostics file, OpenAPI extensions, or all three?
- Should adapters attempt limited cross-file symbol resolution in the first version, or stay file-local until route extraction is stable?
- Should adapters be compiled into the binary at first, dynamically loaded later, or support both models?

## Design Principles

- Prefer faithful partial output over confident fabrication.
- Keep extraction facts separate from OpenAPI rendering.
- Make source provenance a first-class feature.
- Treat diagnostics as part of the product, not debug noise.
- Build one deep adapter before adding many shallow ones.
- Keep the core generic, fast, and memory-conscious.
- Keep framework knowledge inside framework adapters.
