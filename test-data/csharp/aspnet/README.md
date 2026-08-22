# csharp/aspnet Fixtures

These fixtures define the current supported surface for the `csharp/aspnet` adapter (ASP.NET Core minimal APIs + MVC controllers).

## Supported In This Pass

- Minimal API endpoints: `app.MapGet("/path", handler)` and siblings `MapPost`, `MapPut`, `MapDelete`, `MapPatch` with literal string templates. The handler may be an inline lambda or a named local function/identifier reference (only inline lambdas get request/response analysis).
- Group composition: `var group = app.MapGroup("/prefix")` records the composed prefix under the assigned variable; endpoints declared on that variable (or on a group derived from it) inherit the prefix. The first assignment of a variable wins.
- ASP.NET route tokens in templates (`{id}`, `{id:int}`) are normalized to OpenAPI `{id}` placeholders; route constraints are stripped. The IR derives required string path parameters from the template, and typed handler parameters merge onto them.
- Minimal API handler parameters: typed lambda parameters (`int id`, `string? search`). A parameter whose name matches a route placeholder becomes a path parameter; simple types become query parameters; nullable types (`T?`) are optional, everything else is required. Complex-typed parameters become `application/json` request bodies whose schema is a `$ref` to the parameter type (dangling refs are pruned by the IR because this pass does not extract DTO schemas). `CancellationToken` parameters are ignored.
- Controller actions: classes decorated `[Route("template")]` inheriting `ControllerBase`/`Controller`, with `[HttpGet]`/`[HttpPost]`/`[HttpPut]`/`[HttpDelete]`/`[HttpPatch]` verb attributes. The `[controller]` token resolves to the class name minus a trailing `Controller` (`UsersController` -> `Users`), `[action]` to the method name; the class template and the verb attribute's optional template are joined.
- Explicit binding attributes on action parameters: `[FromRoute]`, `[FromQuery]`, `[FromHeader]`, `[FromCookie]` (each may carry `Name = "..."`, which is currently not renamed) and `[FromBody]`. Without an attribute, a parameter matching a route placeholder is a path parameter, simple types are query parameters, and complex types are inferred as JSON request bodies.
- Responses: `Results.Xxx(...)` / `TypedResults.Xxx(...)` calls inside minimal API handlers and bare `Xxx(...)` helper calls inside controller actions map onto statuses: `Ok` 200, `Created`/`CreatedAtAction`/`CreatedAtRoute` 201, `Accepted*` 202, `NoContent` 204, `BadRequest` 400, `NotFound` 404, `Conflict` 409, `UnprocessableEntity` 422. A call with a payload argument emits `application/json` content with an unknown schema; a bare call emits the status without content.

## Known Unsupported Or Partial Cases

- Dynamic route templates (interpolated strings, constants, or any non-literal first argument) emit `CHARTE_RS_ASPNET_DYNAMIC_ROUTE` and the endpoint is skipped.
- DTO/record classes are not extracted as named component schemas; body and response schemas stay unknown or reference pruned names.
- `Name = "..."` overrides on binding attributes are parsed but ignored (the C# parameter name is used).
- XML doc comments are not lifted into operation descriptions.
- `Accepts`/produces media-type overrides, `[Produces]`/`[Consumes]`, `Results.Problem`, custom `IResult` returns, and `StatusCode(int)` calls are not interpreted.
- `[Route]`-only actions without a verb attribute and `[ApiController]` convention-based routing are not emitted; a verb attribute is required.
