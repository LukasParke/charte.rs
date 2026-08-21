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
- Swagger decorators such as `@ApiTags`, `@ApiOperation`, `@ApiResponse`,
  `@ApiBody`, `@ApiParam`, and `@ApiQuery` are ignored silently; they only
  carry documentation metadata.

## Known Unsupported Or Partial Cases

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
- `@Module({ controllers: [...] })` discovery is not modeled; controllers are
  detected per-file by decorator, which covers single-service layouts.
- Wildcard routes (`*splat`) and versioned URIs (`@Version()`) are passed
  through verbatim rather than interpreted.
- Non-DTO class references (types imported from other modules) resolve to
  unknown schemas; only classes visible in scanned files become named schemas.
