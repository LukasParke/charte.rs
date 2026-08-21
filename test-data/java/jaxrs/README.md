# java/jaxrs Fixtures

These fixtures define the current supported surface for the `java/jaxrs`
adapter. The `basic-service` fixture is the reference contract for this
adapter.

## Supported In This Pass

- Class-level `@Path("/base")` composed with method-level `@Path("/sub")`
  (literal values; `{param}` templates pass through to OpenAPI).
- HTTP binding marker annotations: `@GET`, `@POST`, `@PUT`, `@DELETE`,
  `@PATCH`, `@HEAD`, `@OPTIONS`.
- Parameters: `@PathParam("x")` (required), `@QueryParam("x")`,
  `@HeaderParam("x")`, `@CookieParam("x")` (optional), `@FormParam("x")`
  aggregated into an `application/x-www-form-urlencoded` body,
  `@BeanParam` types expanded recursively (nested beans inside beans are
  followed; cycles guarded).
- `@DefaultValue("x")` alongside a query/header/cookie param marks the
  parameter not required and records the default in the parameter fact's
  extraction reason (`jaxrs_query_param+default=x`).
- `@Deprecated` on a resource method and `@Encoded` on a parameter are
  recorded in extraction-reason provenance
  (`jaxrs_resource_method+deprecated`, `jaxrs_query_param+encoded`); the
  renderer has no dedicated `deprecated` field, so the OpenAPI document
  itself is unchanged.
- Primitive and boxed parameter/field types mapped to OpenAPI primitives;
  entity types resolved as named component schemas (`referenced` closure,
  expanded transitively).
- Unannotated non-`@Context` parameters treated as JSON entity request
  bodies (`@Consumes` media type when present).
- Media types: `@Consumes` / `@Produces` at class or method level, including
  `MediaType.*` constants.
- Responses from `Response` builder chains: `.ok()`, `.created()` (201 with
  `Location` header evidence), `.accepted()`, `.noContent()` (204),
  `.status(int | Response.Status constant)`, chained `.entity(x)` schemas.
- Direct entity return types rendered as 200 responses with the declared
  type's schema; when the declared type is opaque (`Response`), the schema
  is recovered from the returned expression.
- `GenericEntity<T>` unwrapped to `T`'s schema — as a declared return type,
  as a bare `return new GenericEntity<List<User>>(users){};` from a
  `Response`-typed method, and as a `Response.ok(new GenericEntity<...>){}`
  entity (lists render as `array` of the element's `$ref`).
- Javadoc (`/** ... */`) attached directly above a resource method lifts into
  the operation `description` (`jaxrs_doc_comment`); markers are stripped and
  non-empty lines join with single spaces. Plain `//` comments above methods
  are internal notes and are not lifted.

## Known Unsupported Or Partial Cases

- Dynamic `@Path` expressions (non-literal arguments such as constant
  references or concatenations) emit `CHARTE_RS_JAXRS_DYNAMIC_PATH` and
  skip the resource/method (locked by the `stats` fixture method).
  `@Deprecated`/`@Encoded` provenance is facts-only; the renderer has no
  matching OpenAPI fields.
- Application-class resource registration scanning is not performed; every
  parsed class with JAX-RS annotations is considered.
