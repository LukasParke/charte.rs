# java/spring Fixtures

These fixtures define the current supported surface for the `java/spring`
adapter. The `basic-service` fixture is the reference contract for this
adapter.

## Supported In This Pass

- `@RestController` classes and `@Controller` + `@ResponseBody` pairs.
- Class-level `@RequestMapping("/base")` composed with method mappings.
- Method mappings: `@RequestMapping(path|value, method = RequestMethod.X)`,
  `@GetMapping` / `@PostMapping` / `@PutMapping` / `@PatchMapping` /
  `@DeleteMapping`, including path arrays (`{"/a", "/b"}`) expanded per
  variant. Positional (`@GetMapping("/{id}")`) and named (`path =`/`value =`)
  path attributes are equivalent.
- Parameters: `@PathVariable` (required; typed via primitive mapping),
  `@RequestParam(name, defaultValue, required)` (query; `defaultValue` makes
  it optional), `@RequestHeader`, `@CookieValue`, `@RequestBody` DTOs ->
  named component schemas, `@RequestPart` -> multipart bodies,
  `@ModelAttribute` -> form-encoded bodies.
- Jakarta validation annotations (`@NotNull`, `@Size`, `@Min`, `@Max`,
  `@Pattern`, ...) recorded as OpenAPI constraint evidence on parameter
  schemas.
- Records and POJOs collected as DTOs; simple names referenced by return or
  body types are emitted as reachable component schemas.
- Responses derived from `@ResponseStatus(HttpStatus.X)` (known constants)
  plus the declared return type: `ResponseEntity<T>` renders `T`'s schema,
  `ResponseEntity<Void>` renders a bodiless 204 (or the `@ResponseStatus`
  code), and direct return types render 200 + schema. `produces` /
  `consumes` attributes on mappings supply the media type.
- Reactive return types: `Mono<T>` unwraps to `T`'s schema; `Flux<T>` renders
  an array of `T` (unwrapping composes, e.g. `Mono<ResponseEntity<T>>`).
- `ResponseEntity<Map<String, Object>>` error envelopes render as an open
  object schema (`type: object`, `additionalProperties` unknown when the map
  value is `Object`). Best effort: typed map values map through the regular
  Java type mapping.
- Handler documentation: the Javadoc attached to a controller method lifts
  into an `ExtractionFact::Description` (`spring_doc_comment`) and renders as
  the OpenAPI operation `description`; multi-line comments are joined with
  single spaces.
- Springdoc annotations: `@Operation(summary = ...)` stays in the route
  fact's `extraction_reason` provenance
  (`spring_mapping_annotation; springdoc summary: ...`). When a method has no
  Javadoc, `@Operation(description = ...)` fills the operation description as
  a fallback; when both exist, the Javadoc text wins and only the summary is
  recorded in provenance. `@Parameter(name = ..., description = ...,
  required = ...)` on handler parameters refines the emitted parameter and
  its description lands in the parameter provenance.
- Springdoc tags: class-level `@Tag(name = "x")` lifts a `TagFact`
  (`spring_tag`) onto every route of the controller; the repeatable
  container form `@Tags({@Tag(...), @Tag(...)})` expands each array element
  into its own tag. Tags render as OpenAPI operation and document tags.
- Spring security annotations (`@PreAuthorize`, `@Secured`, `@RolesAllowed`)
  on controller classes or handler methods always record an explicit route
  constraint `spring_auth:<value>` (`CustomMatcher`; role arrays are joined
  with `,`, e.g. `spring_auth:ROLE_ADMIN,ROLE_AUDITOR`). Additionally, when
  the annotation value contains auth-ish content (`admin`, `auth`, `role`,
  case-insensitive), a `SecurityFact` is promoted with an HTTP bearer scheme
  named `spring-security`. This promotion is a documented NAME HEURISTIC:
  expressions without those hints (e.g. `hasIpAddress('192.168.1.0/24')`)
  produce a constraint only. Only literal string values are read.
- WebMvcConfigurer interceptors: `registry.addInterceptor(new X())` inside
  `addInterceptors` becomes a `MiddlewareFact` (`spring_add_interceptor`,
  router = the configuring class) on every route whose rendered path matches
  the registered pattern. Pattern matching is EXACT LITERAL equality:
  wildcards such as `/admin/**` never expand and match nothing but a
  verbatim-equal path. An interceptor registered without any
  `addPathPatterns` applies to every route; `excludePathPatterns` values are
  honored as exact-literal exclusions. Bean/factory-method registrations
  (anything but a direct `new X()`) carry no readable class name and are
  skipped.

## Known Unsupported Or Partial Cases

- Composed custom annotations (meta-annotated `@MyMapping`) emit
  `CHARTE_RS_SPRING_CUSTOM_COMPOSED_ANNOTATION` and are skipped.
- Dynamic mapping path values (variables, concatenation) emit
  `CHARTE_RS_SPRING_DYNAMIC_PATH` and are skipped.
- `@ModelAttribute` aggregation renders each model property inline rather
  than resolving nested DTO references beyond same-file records/classes.
- `@SessionAttribute` / `@RequestAttribute` parameters resolve server-side
  values with no OpenAPI location: they emit
  `CHARTE_RS_SPRING_UNSUPPORTED_PARAM_TARGET` and the parameter is skipped
  (the route itself is still emitted).
- `@ResponseStatus` constants outside the known `HttpStatus` table fall back
  to the return-type default status.
