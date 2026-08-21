# typescript/express Fixtures

These fixtures define the current supported surface for the `typescript/express`
adapter. The `basic-service` fixture is the reference contract for this adapter.

## Supported In This Pass

- Express apps and routers created with `express()` and `express.Router()`,
  detected from an `express` import (`from 'express'` or `require('express')`).
- Cross-file router resolution: an import/export map (`import x from './y'`,
  named imports with aliases, `require('./y')`, and destructured requires) lets
  mounts reference routers defined in other modules. The fixture splits into
  `src/app.ts`, `src/routes/users.ts`, and `src/routes/admin.ts`: `app.ts`
  default-imports `usersRouter` as `usersApi`, `users.ts` named-imports
  `adminRouter`, and mount prefixes compose through the export table to a
  fixed point (e.g. `/api/v1/admin/keys`).
- Literal string route paths and static template-string route paths (no
  substitutions).
- Standard HTTP verbs: `get`, `post`, `put`, `patch`, `delete`, `options`, `head`.
- Mounted router prefix composition through `use('/prefix', router)` chains,
  resolved to a fixed point so nested mounts produce fully-qualified paths.
- Chained `app.route('/path').get(...).post(...)` route calls, with each verb in
  the chain extracted as its own route.
- Express `:param` path tokens normalized to OpenAPI `{param}` path parameters
  (required, string).
- Query parameters from `req.query.name` and `req.query['name']`.
- Header parameters from `req.headers.name`, `req.get('name')`, and
  `req.header('name')`.
- Cookie parameters from `req.cookies.name` and `req.signedCookies.name`,
  including type-asserted / optional-chained forms such as
  `(req as Request & { cookies?: Record<string, string> }).cookies?.session`.
- JSON request bodies inferred from `req.body.field` accesses, rendered as an
  inline `application/json` object with the accessed fields.
- Typed request bodies: a declaration annotated with a named TypeScript type
  and assigned `req.body` (`const draft: ReportDraft = req.body`) resolves to
  that component schema via `$ref`.
- Named component schemas: top-level `interface X {...}` and object-shaped
  `type X = { ... }` declarations are extracted from every parsed file
  (including model modules that never import express, e.g. `src/models.ts`)
  into `components.schemas`. Primitive props, arrays, nested named-type refs,
  optional `?` markers, and `T | null` unions are modeled.
- Typed responses: `res.json(x)` / `res.send(x)` arguments resolve to `$ref`s
  when the argument is a type assertion (`rows as User[]`) or an identifier
  bound to a locally annotated declaration (`const profile: User`).
- Response status from `res.status(n)`, `res.sendStatus(n)`, and `res.send(n)`,
  defaulting to `200` when a response is produced without an explicit status.
- Response bodies from `res.json(value)`, `res.send(value)`, `res.type(mime)`, and
  no-content `res.end()`.
- Response headers from `res.set('Name', value)`, `res.header('Name', value)`,
  and `res.location(value)` (rendered as the `Location` header). When the value
  argument is a string literal it is captured (e.g. `X-Fixture: express`,
  `X-Key-Ring: primary`); non-literal values render name-only.
- Inline response schemas inferred from literal object, array, string, number,
  and boolean values, including shorthand object properties (e.g. `{ id, name }`).
- Router-level middleware evidence from `app.use(middleware)` /
  `router.use(middleware)` registrations and handler-array middleware
  (`router.get(path, middleware, handler)`), rendered as
  `x-charte.rs-middleware` with source ordering.
- Security promotion: middleware registered via `use` whose name hints at auth
  (`auth`, `bearer`, `apikey`/`api_key`/`api-key`, `token`, `passport`, `jwt`,
  case-insensitive) promotes the routes of that router to OpenAPI security.
  Bearer-style names emit an HTTP bearer/JWT scheme (`bearerAuth`); api-key
  names emit an `X-API-Key` header scheme (`apiKeyAuth`). The fixture covers
  both: `requireJwt` guards `adminRouter` (and its nested mounts), while
  `assertApiKey` guards the `keyRouter` subgroup.
- Handler doc comments: a `//` or `/** ... */` comment on the line directly
  above a named, locally-defined handler declaration (`function` declaration
  or `const x = (...) => ...` binding) lifts into the route's OpenAPI
  operation `description`. Comment markers are stripped and multi-line docs
  collapse to a single line; inline handlers and cross-file references are
  not lifted (e.g. `auditHandler` in `src/routes/users.ts`, `listKeys` in
  `src/routes/admin.ts`).

## Known Unsupported Or Partial Cases

- Regex route paths (`app.get(/^\/legacy\/(\w+)$/)` ) are not modeled and emit
  `CHARTE_RS_EXPRESS_UNSUPPORTED_REGEX_ROUTE`.
- Dynamic (non-literal) route paths, including template strings with
  substitutions, emit `CHARTE_RS_EXPRESS_UNSUPPORTED_DYNAMIC_ROUTE`.
- `app.all(...)` maps to several HTTP methods and is not expanded; it emits
  `CHARTE_RS_EXPRESS_ALL_METHOD_UNSUPPORTED`.
- Handler `req`/`res` variables are assumed to be the first and second handler
  parameters; non-standard handler signatures are not recognized.
- Untyped request bodies still infer only their accessed field names (typed
  `unknown`) and the request body media type is assumed to be
  `application/json`; only annotated declarations (`const x: T = req.body`)
  produce typed schemas. Type-only imports and generic types such as
  `Record<string, T>` map to `unknown`.
- Response schemas built from untyped variables or computed values render as an
  `unknown` schema; only literal values, type assertions, and locally
  annotated identifiers resolve to typed schemas.
- Middleware registered on a parent app is not inherited by routes on mounted
  child routers; security promotion (like middleware evidence) considers only
  middleware attached to a route's own router variable, so routes of a router
  mounted under an auth-guarded parent do not inherit the parent's security.
- Route path arrays (`app.get(['/a', '/b'], ...)`) are not expanded; they emit
  `CHARTE_RS_EXPRESS_UNSUPPORTED_PATH_ARRAY`.
- Only the first element of an array literal is used to infer the array item
  schema.
