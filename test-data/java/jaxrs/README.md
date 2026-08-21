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
  `@BeanParam` types expanded one level into their annotated record
  components / fields.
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
  type's schema.

## Known Unsupported Or Partial Cases

- Dynamic `@Path` expressions (non-literal arguments) emit
  `CHARTE_RS_JAXRS_DYNAMIC_PATH` and skip the resource/method.
- Application-class resource registration scanning is not performed; every
  parsed class with JAX-RS annotations is considered.
- `GenericEntity<T>` wrappers are treated as their declared text rather than
  unwrapped.
- `@BeanParam` expansion is one level deep; nested bean params inside beans
  are not followed.
