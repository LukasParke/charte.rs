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
  variant.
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
- Responses: `@ResponseStatus(HttpStatus.X)`, `ResponseEntity<T>` returns,
  `ResponseEntity.status(...).body(...)`, `ResponseEntity.ok(...)`,
  `ResponseEntity.noContent()`, direct return types on `@RestController`
  methods (200 + schema from the declared type).
- `produces` / `consumes` attributes on mappings.

## Known Unsupported Or Partial Cases

- Composed custom annotations (meta-annotated `@MyMapping`) emit
  `CHARTE_RS_SPRING_CUSTOM_COMPOSED_ANNOTATION` and are skipped.
- Dynamic mapping path values (variables, concatenation) emit
  `CHARTE_RS_SPRING_DYNAMIC_PATH` and are skipped.
- `@ModelAttribute` aggregation renders each model property inline rather
  than resolving nested DTO references beyond same-file records/classes.
- Reactive return types (`Mono<T>` / `Flux<T>`) are treated as their declared
  text without unwrapping.
