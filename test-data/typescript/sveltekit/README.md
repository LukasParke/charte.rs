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
- Locally declared `interface` and `type` declarations in route modules become named component schemas (`sveltekit_payload_type` facts): object properties with primitive types, arrays, nested refs to other locally declared types, `Record<string, T>` maps, optional properties (`?`), and unions that strip a single `null`/`undefined` member.
- Typed payload components: `json(value satisfies T)` / `json(value as T)` type the response payload as a ref to `T`; `(await request.json()) as T` / `satisfies T` type the request JSON body; `JSON.stringify(x as T)` inside `new Response(...)` types that response body; and a `RequestHandler<RouteVars, T>` annotation on an exported handler types every `json(...)` response of that handler that carries no explicit `as`/`satisfies` type.
- Handler documentation: a `/** ... */` or `///` comment directly above an exported handler declaration is lifted into a `sveltekit_doc_comment` `DescriptionFact` and rendered as the OpenAPI operation `description`; plain `//` remarks are ignored.
- Payload type annotations naming a type that is not declared in the same module emit `CHARTE_RS_SVELTEKIT_UNKNOWN_TYPE_REF` and fall back to shape inference.
- `event.locals.*` accesses are deliberately not modeled: no parameter, header, or schema is ever fabricated from them. They surface only through the handler-level `x-charte.rs-provenance` spans already attached to extracted facts.
- Route groups `(group)` never appear in the URL path, at any nesting depth (locked by both `(dashboard)/settings` and the nested `(marketing)/blog/[slug]`).
- `+page.server.ts` route modules exporting `actions` (arrow-function pairs, object methods, shorthand keys, optionally wrapped in `satisfies Actions` / `as Actions`) contribute a single `POST` operation at the page path — form actions post back to the same URL — with a description listing every declared action name in source order (`sveltekit_form_actions` facts). A doc comment directly above `export const actions` is prepended to that description.
- `src/hooks.server.ts` is parsed by the workspace but lies outside `src/routes/`, so it never becomes an endpoint; the fixture locks that its auth-ish `handle()` export produces no facts.

## Deliberately Out Of Scope

SvelteKit has no idiomatic per-route middleware, security-annotation, or tag surface, so none is extracted:

- **No middleware concept.** SvelteKit's only middleware-like construct is `hooks.server.ts`, whose exported `handle()` is runtime-global request plumbing chained across every route — it is not attached to any individual endpoint, so there is no honest per-route middleware fact to emit.
- **No security annotations or guards.** SvelteKit declares no authorization metadata on route modules; guards live in shared code (`hooks.server.ts`, `locals`) invisible to the route file itself.
- **No tag syntax.** There is no tag/annotation mechanism on SvelteKit routes to lift.

Fabricating middleware, security, or tag facts from these signals would be unfaithful: the source does not declare them per-route, and heuristics would invent structure the framework does not have.

**If `hooks.server.ts` exists in a scanned file and exports `handle()` with auth-ish content, emit NOTHING.** The fixture includes `basic-service/src/hooks.server.ts` whose `handle()` performs session/bearer checks precisely to lock in that no `SecurityFact`, `MiddlewareFact`, or route is derived from it.

## Known Unsupported Or Partial Cases

- Rest segments `[...name]` are rendered as a single-segment `{name}` path parameter; wildcard depth semantics are not representable and emit `CHARTE_RS_SVELTEKIT_REST_SEGMENT`.
- Response constructions whose status cannot be resolved to a numeric literal (variables, calls, expressions) or whose `new Response(...)` body is too dynamic (opaque identifiers/calls) emit `CHARTE_RS_SVELTEKIT_DYNAMIC_RESPONSE` and the affected response is skipped.
- Optional segments `[[id]]` are emitted as not-required path parameter facts, but the shared IR re-derives path parameters from the `{id}` template and renders them as required in the final OpenAPI document.
- The form-actions `POST` operation carries only its description and action-name list: per-action request bodies, per-action parameters, and `fail()`/return response shapes are not modeled.
- Param matchers such as `[page=integer]` are stripped rather than modeled as validation constraints on the parameter schema.
- Non-literal header values (e.g. `traceID ?? 'missing'`) are listed as headers without concrete values.
