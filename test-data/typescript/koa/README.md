# typescript/koa Fixtures

These fixtures define the current supported surface for the `typescript/koa`
adapter (`koa` + `@koa/router`). The `basic-service` fixture is the reference
contract for this adapter.

## Supported In This Pass

- Koa apps and routers created with `new Koa()` and `new Router()`, detected
  from a `koa` or `@koa/router` import (`from 'koa'`, `from '@koa/router'`,
  or their `require(...)` forms).
- Cross-file router resolution: an import/export map (`import x from './y'`,
  named imports with aliases, `require('./y')`, and destructured requires) lets
  mounts reference routers defined in other modules. The fixture splits into
  `src/app.ts`, `src/routes/users.ts`, and `src/routes/admin.ts`: `app.ts`
  default-imports `usersRouter` as `usersApi`, `users.ts` named-imports
  `adminRouter`, and nested mount prefixes compose through the export table to
  a fixed point (e.g. `/users/admin/keys/list`).
- Literal string route paths and static template-string route paths (no
  substitutions).
- Standard HTTP verbs: `get`, `post`, `put`, `patch`, `delete`, `options`,
  `head`.
- Router prefix composition: `router.prefix('/p')` calls stack per router in
  source order, and prefixes propagate through `parent.use('/mount',
  child.routes())` mount chains — including a parent's own prefix, so
  `usersRouter.prefix('/users')` + `use('/admin', adminRouter.routes())`
  yields `/users/admin/...` for the mounted routes.
- App-level wiring via `app.use(router.routes())` (no path prefix), with the
  paired `.allowedMethods()` calls ignored.
- Chained verb calls (`router.get('/a', h).post('/b', h2)`); each verb in the
  chain is extracted as its own route with its own path.
- Koa `:param` path tokens normalized to OpenAPI `{param}` path parameters
  (required, string). `ctx.params.x` reads resolve against the same tokens and
  add nothing new.
- Query parameters from `ctx.query.name` and `ctx.query['name']`.
- Header parameters from `ctx.get('name')`, `ctx.headers.get('name')`,
  `ctx.headers.name`, and subscript forms such as `ctx.headers['x-token']`.
- Cookie parameters from `ctx.cookies.get('name')` and `ctx.cookies.name`.
- JSON request bodies inferred from `ctx.request.body.field` accesses
  (including optional chaining, e.g. `ctx.request.body?.name`), rendered as an
  inline `application/json` object with the accessed fields; whole-body access
  (`ctx.request.body`) emits an untyped body.
- Typed request bodies: a declaration annotated with a named TypeScript type
  and assigned `ctx.request.body` (`const draft: ReportDraft =
  ctx.request.body`) resolves to that component schema via `$ref`.
- Named component schemas: top-level `interface X {...}` and object-shaped
  `type X = { ... }` declarations are extracted from every parsed file
  (including model modules that never import koa, e.g. `src/models.ts`) into
  `components.schemas`. Primitive props, arrays, nested named-type refs,
  optional `?` markers, and `T | null` unions are modeled.
- Response bodies from `ctx.body = value` assignments: literal values infer
  inline schemas (plain strings render as `text/plain`, everything else as
  `application/json`); typed values resolve to `$ref`s when the assigned
  expression is a type assertion (`rows as User[]`) or an identifier bound to
  a locally annotated declaration (`const profile: User`).
- Response status from `ctx.status = n`; a status assignment without any
  `ctx.body` write renders a no-content response at the assigned status
  (e.g. `ctx.status = 204`). A body assignment without an explicit status
  defaults to `200`.
- Response headers from `ctx.set('Name', value)` and
  `ctx.response.set('Name', value)`. When the value argument is a string
  literal it is captured (e.g. `X-Users: v1`, `X-Key-Ring: primary`);
  non-literal values render name-only.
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
  operation `description`. Inline handlers and cross-file references are
  not lifted (e.g. `auditHandler`'s doc applies, while middleware helpers do
  not attach descriptions).

## Known Unsupported Or Partial Cases

- Regex route paths (`router.get(/^\/legacy\/(\w+)$/,...)`) are not modeled
  and emit `CHARTE_RS_KOA_UNSUPPORTED_REGEX_ROUTE`.
- Dynamic (non-literal) route paths, including template strings with
  substitutions, emit `CHARTE_RS_KOA_UNSUPPORTED_DYNAMIC_ROUTE`.
- `router.all(...)` maps to several HTTP methods and is not expanded; it emits
  `CHARTE_RS_KOA_ALL_METHOD_UNSUPPORTED`.
- Handler context variables are assumed to be the first handler parameter;
  non-standard handler signatures are not recognized.
- Untyped request bodies still infer only their accessed field names (typed
  `unknown`) and the request body media type is assumed to be
  `application/json`; only annotated declarations (`const x: T =
  ctx.request.body`) produce typed schemas. Type-only imports and generic
  types such as `Record<string, T>` map to `unknown`.
- Response schemas built from untyped variables or computed values render as
  an `unknown` schema; only literal values, type assertions, and locally
  annotated identifiers resolve to typed schemas.
- Middleware registered on the app (`app.use(requestLogger)`) is recorded for
  the app variable but is not inherited by routes on mounted child routers;
  security promotion considers only middleware attached to a route's own
  router variable.
- Only the first element of an array literal is used to infer the array item
  schema.
