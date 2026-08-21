# rust/actix Fixtures

These fixtures define the current supported surface for the `rust/actix` adapter.

## Supported In This Pass

- `#[route("/path", method = "GET", method = "HEAD")]` attribute macros expand to one route per listed method (qualified forms such as `#[actix_web::route]` included); verbs outside the supported set are skipped with `CHARTE_RS_ACTIX_UNKNOWN_METHOD`.
- `web::resource(path).route(web::get().to(handler))` chains, including multiple `.route` entries per resource and the one-argument resource `.route(web::get().to(handler))` form.
- `App::new().route(path, web::get().to(handler))` direct registrations.
- `web::scope(prefix)` composition through `let` bindings, inline `service(...)` chains, and nested scopes; prefixes compose through `App::new().service(...)` mounts.
- Handler extractors: `web::Path<T>` (scalars, tuples, and struct refs) typed against the `{token}` path template, `web::Query<T>` expanded from local struct fields (`Option<T>` fields become optional), `web::Json<T>` and `web::Form<T>` request bodies referencing local structs.
- Header evidence from `req.headers().get("x-name")` on `HttpRequest` parameters, emitted as optional string header parameters.
- Responses from `HttpResponse::<Const>()` chains: `.json(value)` (status + `application/json` + schema from the value), `.finish()` (status, no body), `.content_type(...)`, and `append_header`/`insert_header` response headers.
- `.wrap(...)` middleware evidence on `App::new()`, `web::scope`, and `web::resource` chains, emitted as route-scoped middleware facts named after the constructor head (`Logger::default()` -> `Logger`). Evidence follows each route's root chain outermost-first and source order within a root, and renders as `x-charte.rs-middleware`.
- `web::redirect(from, to)` service registrations render as `get` routes with a fixed `307` response whose `Location` header carries the target verbatim.
- Response headers named with SCREAMING_SNAKE constants (`header::LOCATION`, `X_REQUEST_ID`) are normalized to canonical header casing (`Location`, `X-Request-Id`) for `append_header`/`insert_header`.
- Serde renames are honored when building component schemas (and query parameters): field-level `#[serde(rename = "...")]` wins over container-level `#[serde(rename_all = "...")]` (`camelCase`, `snake_case`, `kebab-case`, `PascalCase`, `SCREAMING_SNAKE_CASE`, etc.), which wins over the Rust field name.
- `HttpResponse::build(StatusCode::CONST)` status mapping (SCREAMING_CASE `StatusCode` and CamelCase `HttpResponse` constants are both mapped).
- Handler return types `impl Responder`, `HttpResponse`, `Result<impl Responder, E>`, and `web::Json<T>`/`Result<web::Json<T>, E>` (the latter emits a `200` JSON response typed by `T`; responder returns fall back to a schema-less `200` when no response is found in the body).
- Response value schema inference: local struct names and struct literals become `$ref`s, string/integer/float/bool literals map to primitives, `vec![]` and arrays become arrays, `format!`/`to_string` become strings.
- Struct definitions become named component schemas with the standard type mapping: `String`/`str` to string, integer widths to integer (`int64` format for 64-bit), `f32`/`f64` to number, `bool` to boolean, `Vec<T>`/`HashSet<T>`/`BTreeSet<T>` to arrays, `Option<T>` to nullable (and not required), `HashMap<K, V>`/`BTreeMap<K, V>` to maps, and other named types to `$ref`s. The renderer prunes schemas unreachable from operations.
- Deterministic ordering: routes sorted by declaration byte offset, schemas in source order, diagnostics sorted by span.
- Handler `///` doc comments (and `/** ... */` blocks) on locally defined handler functions are lifted into the operation `description` as `description` facts; consecutive lines are stripped of comment markers, trimmed, and joined with single spaces.
- Diagnostics: dynamic (non-literal) path expressions emit `CHARTE_RS_ACTIX_DYNAMIC_PATH`; `service(...)` arguments that resolve to neither a handler nor a tracked scope/resource emit `CHARTE_RS_ACTIX_UNRESOLVED_SCOPE`.

## Known Unsupported Or Partial Cases

- Dynamic path expressions (function calls, variables, `format!`) on macros, `.route(...)`, `web::resource(...)`, or `web::scope(...)` skip the route and emit `CHARTE_RS_ACTIX_DYNAMIC_PATH`; no partial prefix is recovered.
- Cross-file scope/resource `let` bindings are tracked per file; a scope variable defined in another module is reported as `CHARTE_RS_ACTIX_UNRESOLVED_SCOPE`.
- A routing root mounted under more than one parent keeps the first (byte-ordered) parent's prefix.
- Guard-function middleware (`.wrap_fn(...)` / closure guards), `web::customize`, `HttpResponse::streaming`, and `body(...)` are not modeled.
- Routes declared by attribute macros (`#[get]`, `#[route]`, ...) carry no `.wrap(...)` middleware evidence: they are not registered through an `App`/scope chain in the extracted model, even though actix applies app-level middleware at runtime.
- Response chains whose status constant is outside the mapped set render as a `default` response.
