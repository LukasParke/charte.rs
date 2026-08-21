# rust/axum Fixtures

These fixtures define the current supported surface for the `rust/axum` adapter.

## Supported In This Pass

- `Router::new().route(path, get(handler))` routes for the `get`, `post`, `put`,
  `patch`, `delete`, `options`, and `head` method-router constructors, either
  bare (`get(h)`) or fully qualified (`axum::routing::post(h)`; the last path
  segment selects the method).
- Router variables bound with `let name = ... Router::new() ...` (or an explicit
  `Router` type annotation), including chains that end in `.with_state(...)`.
- `nest(prefix, router_var)` prefix composition across same-file router
  variables, resolved to a fixed point through nested nest chains.
- `nest(prefix, router_var)` where the nested router variable is bound after
  its use site inside the same function (bottom-up router assembly).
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
- `TypedHeader<Authorization<Bearer>>` (also `headers::Authorization<Bearer>`)
  emits an http bearer security requirement (`bearerAuth`) on the operation
  instead of a plain header parameter.
- Custom `TypedHeader<T>` where `T` is a local struct with named fields
  expands to one header parameter per field (kebab-cased field name,
  `Option` fields optional and nullable).
- `Multipart` marker parameters produce a `multipart/form-data` request body
  with an unknown schema (binary field shapes are not recovered).
- `Query<T>` struct fields render full schema shapes: `Vec<T>` arrays,
  `Option<Vec<T>>` nullable arrays, and nested local structs as `$ref`s.
- Duplicate registrations of the same method + path on one router are merged
  into one operation by the IR, which emits `CHARTE_RS_IR_CONFLICTING_ROUTES`
  (locked in the fixture via `/duplicate`; surfaced through the adapter
  end-to-end under `x-charte.rs-diagnostics`).
- Header evidence from `HeaderMap` reads shaped like `headers.get("x-name")`.
- Plain `TypedHeader<T>` with a non-local, non-bearer `T` keeps the legacy
  fallback: a single required header parameter named after the type.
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
- Handler doc comments (`///` and `/** */`) attached to the handler function
  become the operation `description` (first fact wins; markers stripped,
  lines trimmed and joined with newlines).
- `Result<Ok, E>` return types: responses are derived from `Ok`
  (`Json<Vec<T>>` becomes an array of `$ref`s, `Json<T>` a `$ref`) plus a
  `default` response referencing `E` when it is a local struct.
- Serde attributes on struct fields: `#[serde(rename = "...")]`,
  container-level `#[serde(rename_all = "...")]` casings, and skipped fields
  (`#[serde(skip)]` / `#[serde(skip_serializing)]`) are honored in component
  schemas and query parameter names.
- Custom tuple extractors such as `Admin(user): Admin` emit
  `RouteConstraintKind::CustomMatcher` constraints named
  `extractor:<Type>` (standard extractors are excluded).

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
- `(StatusCode, HeaderMap, Json<T>)` tuples do not attach static header names;
  header names come only from body-level `HeaderMap::new()` inserts.
- Layer middleware is attributed to every route declared on the same router
  variable regardless of registration order relative to `.route(...)` calls.
- Cross-crate handler functions and macros generating routes are out of scope.
