# typescript/hono Fixtures

These fixtures define the current supported surface for the `typescript/hono`
adapter. The `basic-service` fixture is the reference contract for this adapter.

## Supported In This Pass

- Hono apps created with `new Hono()`, detected from a `hono` import
  (`from 'hono'`, `from 'hono/...'`, or `require('hono')`).
- Direct verb routes: `app.get/post/put/patch/delete/options/head(path, handler)`.
- `app.all(path, handler)` expanded to one route per standard HTTP method.
- `app.on(method, path, handler)` with string or string-array methods and
  string or string-array paths, expanded to one route per method x literal path.
- Chained routes: `new Hono().get(...).post(...)` anonymous chains and
  `app.get(...).post(...)` chains on a named app variable.
- Mount composition: `parent.route('/prefix', child)`, `parent.route(child)`
  (root mount), and `new Hono().basePath('/prefix')` initializers, resolved to
  a fixed point so nested mounts produce fully-qualified paths.
- Path parameters normalized to OpenAPI templates: `:id` → `{id}`,
  optional `:name?` → `{name}`, and regex-constrained `:date{[0-9]+}` → `{date}`
  with the regex preserved as a `pattern` route constraint (rendered as a
  constrained parameter schema and in `x-charte.rs-route-constraints`).
- Request signals from handlers whose first parameter is the context variable:
  `c.req.param('id')`, destructured `const { a, b } = c.req.param()`,
  `c.req.query('name')`, `c.req.queries('name')`, `c.req.header('name')`,
  `c.req.json()` (JSON body), `c.req.parseBody()` (multipart body), and
  `c.req.valid('json' | 'form')` as validator-backed body evidence.
- Responses from `c.json(value[, status[, headers]])`, `c.text(value)`,
  `c.html(value)`, `c.body(value[, status])`, `c.redirect(location[, status])`
  (with a `Location` response header), `c.status(n)` status hints applied to
  subsequent responses, and `c.header(name, value)` handler-level headers.
- Inline response schemas inferred from literal object, array, string, number,
  and boolean values, including shorthand object properties.
- Middleware evidence from `app.use(middleware)` registrations (rendered with
  source ordering) and per-route middleware arguments such as
  `app.get(path, middleware, handler)`.
- Anonymous handlers get deterministic synthetic names (`<method>_<path>`).

## Known Unsupported Or Partial Cases

- Dynamic (non-literal) route paths — identifiers, template strings with
  substitutions, concatenations — emit `CHARTE_RS_HONO_UNSUPPORTED_PATH`.
- Wildcard-heavy paths (`/assets/*`) emit `CHARTE_RS_HONO_UNSUPPORTED_PATH`.
- Path arrays on direct verb calls (`app.get(['/a', '/b'], ...)`) emit
  `CHARTE_RS_HONO_UNSUPPORTED_PATH`; only `app.on` path arrays are expanded.
- Custom HTTP methods registered via `app.on('PURGE', ...)` emit
  `CHARTE_RS_HONO_CUSTOM_METHOD` and are skipped.
- Optional path parameters (`:name?`) are normalized into the OpenAPI template,
  but the shared IR derives template parameters as required, so they render as
  required parameters despite being emitted with `required: false`.
- Named handlers referenced by identifier are not scanned for request/response
  usage; only inline arrow/function handlers are analyzed.
- `c.req.valid('query')` / `c.req.valid('param')` are recognized but produce no
  facts because individual field names are not recoverable without evaluating
  the validator.
- All schemas are emitted inline; no TypeScript interface/type-to-component
  mapping is performed. Response schemas come only from literal values.
- Middleware scope paths on `app.use('/x', mw)` are not modeled; the middleware
  is reported for all routes of its app.
- Security extraction remains out of scope.
