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
- MicroProfile OpenAPI `@Tag(name = "x")` (`org.eclipse.microprofile.openapi.annotations.tags.Tag`)
  on resource classes and methods lifts into `TagFact`s (`jaxrs_mp_tag`).
  Class-level tags apply to every route of the resource; method-level tags
  add on top, and multiple `@Tag`s expand. Non-literal tag names emit
  `CHARTE_RS_JAXRS_TAG_NAME_MISSING` and skip only the tag (locked by the
  `dynamicTag` method).
- JSR-250 security annotations `@RolesAllowed({...})` / `@PermitAll` /
  `@DenyAll` on resource classes and methods emit a
  `RouteConstraintKind::CustomMatcher` (`jaxrs_roles:<ROLES>` joined sorted
  and comma-separated; `jaxrs_permit_all` / `jaxrs_deny_all` for the
  markers). Method-level annotations override class-level ones, matching
  JAX-RS inheritance semantics. HEURISTIC: when any role name contains
  `admin`, `auth`, or `user` (case-insensitive), the route additionally gets
  an HTTP bearer `SecurityFact` named `jaxrs-roles` — this is name-based
  promotion, not something the annotations declare.
- `@Provider` classes implementing `ContainerRequestFilter` whose simple
  class name hints at auth (`auth`/`bearer`/`apikey`/`api_key`/`api-key`/
  `token`/`passport`/`jwt`, case-insensitive) emit ONE `MiddlewareFact` per
  route (name = filter class name, `router: "application"`, order by sorted
  class name) plus an HTTP bearer `SecurityFact` named `jaxrs-filter`.
  COARSE SCOPE: JAX-RS wires filters through deployment, which cannot be
  recovered statically, so the filter is treated as applying to every route
  in the scanned set. Filters without an auth-hinted name (e.g.
  `LoggingFilter`) produce no facts (locked negative case).

## Known Unsupported Or Partial Cases

- Dynamic `@Path` expressions (non-literal arguments such as constant
  references or concatenations) emit `CHARTE_RS_JAXRS_DYNAMIC_PATH` and
  skip the resource/method (locked by the `stats` fixture method).
  `@Deprecated`/`@Encoded` provenance is facts-only; the renderer has no
  matching OpenAPI fields.
- Application-class resource registration scanning is not performed; every
  parsed class with JAX-RS annotations is considered.
