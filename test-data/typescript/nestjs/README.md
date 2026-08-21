# typescript/nestjs Fixtures

These fixtures define the current supported surface for the `typescript/nestjs`
adapter.

## Supported In This Pass

- `@Controller('prefix')` classes with static string prefixes (also
  substitution-free template literals); prefix and method path are composed.
- Method decorators `@Get`, `@Post`, `@Put`, `@Patch`, `@Delete`, `@Options`,
  and `@Head` with an optional static path argument.
- `@All(path)` expanded into every standard HTTP method (`delete`, `get`,
  `head`, `options`, `patch`, `post`, `put`) at the composed path.
- NestJS `:name` path tokens normalized to OpenAPI `{name}` templates.
- `@Param('name')` path parameters typed from the parameter's TypeScript type
  annotation (defaulting to `string`); unnamed `@Param()` falls back to the
  parameter variable name with `Inferred` confidence.
- `@Query('name')` query parameters and `@Headers('name')` header parameters.
- `@Body()` request bodies: DTO-class types become named `$ref` schemas,
  unannotated bodies stay schema-unknown.
- `@Body('field')` single-field bodies as inline one-property objects with
  `Partial` confidence.
- `@UploadedFile()` / `@UploadedFiles()` as `multipart/form-data` bodies with
  binary string items (`Partial` confidence).
- DTO classes (undecorated classes with typed fields) emitted as named
  component schemas: `string`/`number`/`boolean` primitives, arrays, nested
  DTO references, optional (`?`) properties excluded from `required`.
- Return-type-driven responses: DTO references, DTO arrays, primitives,
  `Promise<T>` unwrapping, and `T | undefined` unions; `void`/`never` produce
  status-only responses; missing annotations produce unknown responses.
- `@HttpCode(n)` overriding the default `200` success status.
- `@Header('Name', 'value')` response headers merged into the operation's
  response.
- `@Redirect(url, statusCode)` producing a `3xx` response with a `Location`
  header (default status `302`).
- `@Res()`/`@Response()` parameters suppressing inferred response bodies
  (the handler writes the reply manually).
- `@ApiTags('a', 'b')` on controller classes and methods emits one `TagFact`
  per route per tag (class-level tags first, method-level tags appended,
  deduplicated); the renderer turns them into operation and document tags.
- `@Version('1')` / `@Version('v1')` on controller classes and methods
  prefixes the composed path with `/v1` (leading `v` normalized); a
  method-level `@Version` overrides the controller-level one.
- `@Module({ controllers: [...] })` discovery: controllers registered in a
  module file are extracted even when their own file does not import
  `@nestjs/common` directly, via an import map over all scanned TypeScript
  files (see `src/reports.controller.ts` + `src/app.module.ts`).
- JSDoc comments attached to a route handler method (`/** ... */` or `//`
  runs directly above the method and its decorators) are lifted into a
  `DescriptionFact` and rendered as the OpenAPI operation `description`;
  markers are stripped and lines are collapsed to a single trimmed line.
- Swagger decorators such as `@ApiOperation`, `@ApiResponse`, `@ApiBody`,
  `@ApiParam`, and `@ApiQuery` are ignored silently; they only carry
  documentation metadata.
- `@UseGuards(...)` on controller classes and methods emits one
  `MiddlewareFact` per route per guard (guard identifiers in argument order;
  class-level guards first, then method-level), rendered as the
  `x-charte.rs` middleware extension.
- Guard name security promotion (heuristic): a guard whose identifier
  contains `auth`, `jwt`, `bearer`, `apikey`, `api_key`, `api-key`, `token`,
  or `passport` (case-insensitive) promotes the route to a `SecurityFact`
  with the guard name as the scheme and an HTTP bearer (JWT) scheme. All
  other guards stay middleware-only. This is a name heuristic, not a
  semantic analysis of the guard implementation.

## Known Unsupported Or Partial Cases

- Dynamic `@UseGuards(...)` arguments (call expressions, member access, or
  any non-identifier argument) emit `CHARTE_RS_NESTJS_UNRESOLVED_GUARD` and
  the guard is skipped; the route itself is still extracted.
- Dynamic route paths (template literals with substitutions or any non-literal
  argument to a verb decorator) emit `CHARTE_RS_NESTJS_DYNAMIC_PATH` and the
  route is skipped.
- Dynamic controller prefixes emit `CHARTE_RS_NESTJS_DYNAMIC_PATH`; all routes
  of that controller are skipped because their full paths are unknowable.
- Dynamic redirect targets emit `CHARTE_RS_NESTJS_DYNAMIC_PATH`; the redirect
  metadata is skipped.
- Whole-object injections that cannot map onto discrete OpenAPI inputs —
  unnamed `@Query()`, unnamed `@Headers()`, unnamed `@Param()`, plus raw
  injectables `@Req()`, `@Request()`, `@Session()`, `@Next()`, `@Ip()`, and
  `@HostParam()` — emit `CHARTE_RS_NESTJS_UNSUPPORTED_PARAM_TARGET`.
- Wildcard route paths (NestJS v11 `*splat`, legacy `*`, or any other
  `*`-prefixed segment) emit `CHARTE_RS_NESTJS_WILDCARD_ROUTE` and the route
  is skipped.
- Dynamic `@Version(...)` values emit `CHARTE_RS_NESTJS_DYNAMIC_PATH` and the
  affected routes are skipped.
- Non-DTO class references (types imported from other modules) resolve to
  unknown schemas; only classes visible in scanned files become named schemas.
