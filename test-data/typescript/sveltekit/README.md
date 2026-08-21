# typescript/sveltekit Fixtures

These fixtures define the current supported surface for the `typescript/sveltekit` adapter.

## Supported In This Pass

- Filesystem route discovery: every parsed TypeScript `src/routes/**/+server.ts` module becomes endpoint candidates (`matches()` uses the file path only, no framework import required).
- `.d.ts` files (such as `$types.d.ts`) are never parsed by the workspace and are therefore ignored.
- Exported HTTP method handlers `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`, and `HEAD`, both as `export function GET(...)` and as `export const GET ... = <function>` with or without an explicit `RequestHandler` type annotation.
- OpenAPI path derivation from directory segments relative to `src/routes/`: static segments stay literal, `[id]` becomes `{id}` (required), `[[id]]` becomes `{id}` (emitted as a not-required path parameter fact), `[...path]` becomes `{path}` plus `CHARTE_RS_SVELTEKIT_REST_SEGMENT`, `[id=integer]` matcher suffixes are stripped to `{id}`, and `(group)` segments are dropped from the URL.
- Event signal access in both shapes: `event.params.id` / destructured `params.id`, `event.url.searchParams.get("x")` / `url.searchParams.get("x")` (query), `event.request.headers.get("x")` / `request.headers.get("x")` (header), `event.cookies.get("x")` / `cookies.get("x")` (cookie), including aliased destructuring such as `{ url: u }`.
- Request bodies from `request.json()` (`application/json`), `request.formData()` (`multipart/form-data`, with fields collected from `<formLocal>.get('field')` accesses), and `request.text()` (`text/plain` string schema).
- Responses from the `@sveltejs/kit` helpers: `json(value)` / `json(value, { status, headers })`, `text(value)` / `text(value, { status })`, `error(status, message)` (error status response carrying the message as description), and `redirect(status, location)` (3xx response with a `Location` header).
- Responses from `new Response(body)` and `new Response(body, { status, headers })`; body shape is inferred for `JSON.stringify(...)` (`application/json`), string literals, and substitution-free template literals; an explicit literal `Content-Type` header wins over inference.
- `setHeaders({ ... })` (and destructured `setHeaders(...)`) rendered as response headers on every response of the handler, with literal string values captured.
- Inline JSON value schemas from object/array/string/number/boolean literals in `json(...)`/`JSON.stringify(...)` arguments.

## Known Unsupported Or Partial Cases

- Rest segments `[...name]` are rendered as a single-segment `{name}` path parameter; wildcard depth semantics are not representable and emit `CHARTE_RS_SVELTEKIT_REST_SEGMENT`.
- Response constructions whose status cannot be resolved to a numeric literal (variables, calls, expressions) or whose `new Response(...)` body is too dynamic (opaque identifiers/calls) emit `CHARTE_RS_SVELTEKIT_DYNAMIC_RESPONSE` and the affected response is skipped.
- Optional segments `[[id]]` are emitted as not-required path parameter facts, but the shared IR re-derives path parameters from the `{id}` template and renders them as required in the final OpenAPI document.
- Param matchers such as `[page=integer]` are stripped rather than modeled as validation constraints on the parameter schema.
- TypeScript interfaces/types are not turned into named component schemas; request/response bodies use inline or unknown schemas.
- Non-literal header values (e.g. `traceID ?? 'missing'`) are listed as headers without concrete values.
