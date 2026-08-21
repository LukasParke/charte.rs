# typescript/express Fixtures

These fixtures define the current supported surface for the `typescript/express`
adapter. The `basic-service` fixture is the reference contract for this adapter.

## Supported In This Pass

- Express apps and routers created with `express()` and `express.Router()`,
  detected from an `express` import (`from 'express'` or `require('express')`).
- Literal string route paths and static template-string route paths (no
  substitutions).
- Standard HTTP verbs: `get`, `post`, `put`, `patch`, `delete`, `options`, `head`.
- Mounted router prefix composition through `use('/prefix', router)` chains,
  resolved to a fixed point so nested mounts (e.g. `app.use('/api/v1', router)`
  then `router.use('/admin', adminRouter)`) produce fully-qualified paths.
- Chained `app.route('/path').get(...).post(...)` route calls, with each verb in
  the chain extracted as its own route.
- Express `:param` path tokens normalized to OpenAPI `{param}` path parameters
  (required, string).
- Query parameters from `req.query.name` and `req.query['name']`.
- Header parameters from `req.headers.name`, `req.get('name')`, and
  `req.header('name')`.
- Cookie parameters from `req.cookies.name` and `req.signedCookies.name`,
  including type-asserted / optional-chained forms such as
  `(req as Request & { cookies?: ... }).cookies?.session`.
- JSON request bodies inferred from `req.body.field` accesses, rendered as an
  inline `application/json` object with the accessed fields.
- Response status from `res.status(n)`, `res.sendStatus(n)`, and `res.send(n)`,
  defaulting to `200` when a response is produced without an explicit status.
- Response bodies from `res.json(value)`, `res.send(value)`, `res.type(mime)`, and
  no-content `res.end()`.
- Response headers from `res.set('Name', value)`, `res.header('Name', value)`,
  and `res.location(value)` (rendered as the `Location` header).
- Inline response schemas inferred from literal object, array, string, number,
  and boolean values, including shorthand object properties (e.g. `{ id, name }`).
- Router-level middleware evidence from `app.use(middleware)` /
  `router.use(middleware)` registrations and handler-array middleware
  (`router.get(path, middleware, handler)`), rendered as
  `x-charte.rs-middleware` with source ordering.

## Known Unsupported Or Partial Cases

- Regex route paths (`app.get(/^\/legacy\/(\w+)$/)` ) are not modeled and emit
  `CHARTE_RS_EXPRESS_UNSUPPORTED_REGEX_ROUTE`.
- Dynamic (non-literal) route paths, including template strings with
  substitutions, emit `CHARTE_RS_EXPRESS_UNSUPPORTED_DYNAMIC_ROUTE`.
- `app.all(...)` maps to several HTTP methods and is not expanded; it emits
  `CHARTE_RS_EXPRESS_ALL_METHOD_UNSUPPORTED`.
- Handler `req`/`res` variables are assumed to be the first and second handler
  parameters; non-standard handler signatures are not recognized.
- Request body fields are typed `unknown` (no TypeScript type inference) and the
  request body media type is assumed to be `application/json`.
- Response schemas are inferred only from simple literal values; responses built
  from variables or typed values render as an `unknown` schema.
- All schemas are emitted inline; no named component schemas or TypeScript-to-OpenAPI
  type mapping is performed.
- Middleware registered on a parent app is not inherited by routes on mounted
  child routers; only middleware attached to a route's own router variable is
  reported. Security extraction remains out of scope.
- Route path arrays (`app.get(['/a', '/b'], ...)`) are not expanded; they emit
  `CHARTE_RS_EXPRESS_UNSUPPORTED_PATH_ARRAY`.
- Only the first element of an array literal is used to infer the array item
  schema.
