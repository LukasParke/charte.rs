# rust/axum Fixtures

These fixtures define the current supported surface for the `rust/axum` adapter.

## Supported In This Pass

- `Router::new().route(path, get(handler))` routes for the `get`, `post`, `put`,
  `patch`, `delete`, `options`, and `head` method-router constructors.
- Chained method routers on one path such as `get(h).put(h2).delete(h3)`.
- Router variables bound with `let name = ... Router::new() ...` (or an explicit
  `Router` type annotation), including chains that end in `.with_state(...)`.
- `nest(prefix, router_var)` prefix composition across same-file router
  variables, resolved to a fixed point through nested nest chains.
- `merge(router_var)` composition: merged routers contribute their own routes
  under their own prefixes.
- Path normalization from axum templates to OpenAPI templates (`:id` and `{id}`
  both become `{id}`).
- Typed path parameters from `Path<T>` and tuple extractors `Path<(A, B)>`
  (string, integers, floats, bools, nested local structs).
- Query parameters from `Query<T>` where `T` is a struct defined in the scanned
  sources; `Option<T>` fields become optional parameters.
- JSON request bodies from `Json<T>` referencing a local struct as a named
  schema component.
- Form request bodies from `Form<T>` as `application/x-www-form-urlencoded`.
- Header evidence from `TypedHeader<T>` (header name derived from the type
  name) and from `HeaderMap` reads shaped like `headers.get("x-name")`.
- `State<T>` extractors are recognized and intentionally skipped.
- Responses from return types: `Json<T>`, `StatusCode`,
  `(StatusCode, Json<T>)`, `(StatusCode, HeaderMap, Json<T>)`; status constants
  are mapped from `StatusCode::X` names.
- Response headers from locals initialized with `HeaderMap::new()` and written
  via `.insert("x-name", ...)`.
- Handlers returning `impl IntoResponse` or `Response` produce no response fact;
  the IR emits its explicit unknown default response.
- Middleware evidence from `.layer(...)` / `.route_layer(...)` registrations,
  attached to every route of the router variable they appear on.
- Named schemas from local structs with named fields, including primitives,
  `Vec<T>`, `Option<T>` (nullable), `HashMap`/`BTreeMap` maps, boxed/shared
  pointers, and nested local struct references; components are pruned to
  operation-reachable schemas by the renderer.
- Handler resolution across all scanned Rust files (first declaration wins).

## Known Unsupported Or Partial Cases

- `any(handler)` matches every HTTP method and is not expanded; it emits
  `CHARTE_RS_AXUM_ANY_METHOD`.
- Dynamic route paths and nest prefixes (variables, `format!`, concatenation)
  are skipped with `CHARTE_RS_AXUM_DYNAMIC_PATH`.
- `nest(prefix, target)` where the target is not a router variable defined in
  the same file emits `CHARTE_RS_AXUM_UNRESOLVED_NEST` and contributes no
  routes.
- Method-router values held in variables (e.g. `route(path, users_router)`)
  rather than inline constructor calls are ignored silently.
- `Query<T>` / `Json<T>` / `Form<T>` referencing types that are not local
  structs fall back to unknown schemas instead of named components.
- Tuple structs, unit structs, and enums are not extracted as schemas.
- `Result<Ok, Err>` return types are not analyzed; only the shapes listed above
  produce response facts.
- `(StatusCode, HeaderMap, Json<T>)` tuples do not attach static header names;
  header names come only from body-level `HeaderMap::new()` inserts.
- Layer middleware is attributed to every route declared on the same router
  variable regardless of registration order relative to `.route(...)` calls.
- Cross-crate handler functions and macros generating routes are out of scope.
