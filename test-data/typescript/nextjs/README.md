# typescript/nextjs Fixtures

These fixtures define the current supported surface for the `typescript/nextjs`
adapter (App Router). The `basic-service` fixture is the reference contract.

## Supported In This Pass

- Filesystem routing from `route.ts` / `route.tsx` files under an `app` or
  `src/app` directory root; multiple app roots in one repository are
  extracted independently.
- URL derivation: `[id]` -> `{id}`, `[...path]` catch-alls -> `{path}`,
  `[[...path]]` optional catch-alls -> `{path}` (documented lossy), and
  `(group)` segments dropped.
- Exported HTTP methods: `export async function GET(...)`,
  `export const POST = async (...) => ...`, for
  `GET/POST/PUT/PATCH/DELETE/HEAD/OPTIONS`.
- Route params from both Next.js styles: sync second-argument containers
  (`context.params.path`) and Next 15 promise params
  (`const { id } = await props.params`).
- Query parameters from `request.nextUrl.searchParams.get('x')` /
  `request.url.searchParams.get('x')`; header parameters from
  `request.headers.get('x')`; cookie parameters from
  `request.cookies.get('x')`.
- JSON request bodies from `await request.json()` on the request variable.
- Responses: `NextResponse.json(v[, { status }])`, `Response.json(...)`,
  `new Response(body, { status })`, `NextResponse.error()` (500),
  `NextResponse.redirect(...)` (302 + `Location` header), numeric status
  literals, and `HTTPStatus.S500_*`-style constant tails inside error-helper
  calls (`toXErrorResponse({ status })`).
- Wrapper functions carrying a handler plus truthy auth-hinted flags —
  `withContext({ request, requireAdmin: true, handler })` — emit
  `nextjs_auth:<flag>` route constraints and bearer security schemes
  (name heuristic, documented below).
- Root `middleware.ts` (project root or `src/`) applies to every route of its
  app root as middleware evidence; auth-hinted middleware names promote to
  bearer security (name heuristic).
- Handler doc comments (`/** */`, `///`, `//` runs) lift into operation
  descriptions.
- Negative diagnostics: `CHARTE_RS_NEXTJS_PARALLEL_SEGMENT` for `@slot`
  segments containing route files.

## Known Unsupported Or Partial Cases

- Security promotion from wrapper flags / middleware names is a NAME HEURISTIC:
  names containing auth/jwt/bearer/apikey/token/passport/session/clerk are
  treated as authentication signals; false positives are possible and no
  role semantics are derived.
- Optional catch-alls (`[[...slug]]`) map to a plain `{slug}` parameter; the
  optionality is not representable in OpenAPI path templates.
- Component schemas are not extracted: App Router handlers do not declare
  payload types at the boundary this adapter sees, so request/response bodies
  stay schema-unknown rather than fabricated. Typed response helpers used by
  specific codebases (e.g. `withContext`) are analyzed only for their inner
  handler's literal responses.
- Only same-file handler bodies are analyzed; wrappers/helpers imported from
  other modules contribute their object-literal flags when passed inline, but
  their internal logic is not followed across files.
- Segment config exports (`runtime`, `dynamic`, `revalidate`, `maxDuration`)
  are ignored.
- `middleware.ts` matcher configuration (`config.matcher`) is not modeled;
  middleware is reported for all routes of its app root.
