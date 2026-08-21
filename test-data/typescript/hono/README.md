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
  a fixed point so nested mounts produce fully-qualified paths. Mounts may
  reference apps exported from other parsed TypeScript files: an import/export
  map resolves `parent.route('/p', importedApp)` to the app variable defined
  in the module named by a relative import (named exports, default exports,
  and renamed import bindings are all followed).
- Path parameters normalized to OpenAPI templates: `:id` → `{id}`,
  optional `:name?` → `{name}`, and regex-constrained `:date{[0-9]+}` → `{date}`
  with the regex preserved as a `pattern` route constraint (rendered as a
  constrained parameter schema and in `x-charte.rs-route-constraints`).
- Request signals from handlers whose first parameter is the context variable:
  `c.req.param('id')`, destructured `const { a, b } = c.req.param()`,
  `c.req.query('name')`, `c.req.queries('name')`, `c.req.header('name')`,
  `c.req.json()` (JSON body; with `c.req.json<T>()` the type argument becomes
  the request-body schema), `c.req.parseBody()` (multipart body), and
  `c.req.valid('json' | 'form')` as validator-backed body evidence.
- Responses from `c.json(value[, status[, headers]])`, `c.text(value)`,
  `c.html(value)`, `c.body(value[, status])`, `c.redirect(location[, status])`
  (with a `Location` response header), `c.status(n)` status hints applied to
  `c.header(name, value)` handler-level headers. Response values that are
  typed locals (`const out: T = ...` or `const x = await c.req.json<T>()`)
  resolve to the component schema for `T` when one exists.
- Named component schemas: same-set `interface X {...}` / `type X = {...}`
  object declarations are emitted as `Schema` facts (primitives, arrays,
  nested refs between known schemas, optional `?` properties) and referenced
  from `c.req.json<T>()` bodies and typed-local response values via
  `$ref`. The first declaration of a name wins.
- `c.req.valid('query')` / `c.req.valid('param')`: when the route carries
  `zValidator(target, schema)` middleware whose schema resolves to a same-file
  zod-style object variable (`const q = z.object({...})`), an inline
  `z.object({...})`, or an interface/type alias name, its fields become
  query/path parameters (`.optional()` chains respected).
- Middleware evidence from `app.use(middleware)` registrations (rendered with
  source ordering) and per-route middleware arguments such as
  `app.get(path, middleware, handler)`. A literal scope path on
  `app.use('/x', mw)` restricts the middleware evidence to routes of that app
  under `/x` (`/x` itself and deeper); unscooped uses still apply to every
  route.
- Handler documentation: JSDoc (`/** ... */`) or `//` comment blocks directly
  above a named, locally-defined handler (function declaration or `const`
  handler = arrow/function) are lifted into a `Description` fact and rendered
  as the OpenAPI operation `description`. Markers are stripped and lines join
  with spaces; inline anonymous handlers carry no docs.
- Anonymous handlers get deterministic synthetic names (`<method>_<path>`).

- Security promotion from middleware name hints (documented heuristic):
  middleware registered with `app.use('/x', mw)` (scoped) or passed as a
  per-route middleware argument whose identifier matches an auth hint
  (`auth`, `bearer`, `apikey`, `api-key`, `api_key`, `token`, `passport`,
  `jwt`, case-insensitive; call forms are reduced to their callee) promotes
  every affected route to a `Security` fact — an HTTP bearer scheme with
  `JWT` bearer format whose scheme name is the middleware identifier — plus
  a `middleware_auth:<name>` custom-matcher route constraint. The fixture
  locks in `requireAuth` (per-route arg on `/protected`), `authMiddleware`
  (scoped `app.use('/secure', ...)` covering `/secure/data`), and negative
  cases: `scopedLogger` and `loggerMiddleware` routes carry middleware facts
  but no security. Inline arrow middleware has no identifier and is never
  promoted.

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
  usage; only inline arrow/function handlers are analyzed. Their doc comments
  are still lifted into descriptions when the declaration is local to a parsed
  file.
- `c.req.valid('query')` / `c.req.valid('param')` produce field facts only
  when the route's `zValidator(target, schema)` schema resolves (same-file
  zod-style object variable, inline `z.object({...})`, or interface/type
  alias). Without a resolvable validator the no-fact behavior is kept
  (`/unvalidated-query` in the fixture locks this in). Nested `z.object(...)`
  fields and non-zod validators map to `unknown`.
- Component schemas cover object-shaped interfaces and type aliases only;
  union/intersection type aliases and mapped/conditional types are skipped.
  Response schemas from untyped literal values remain inline.
- Middleware scope matching is exact-or-deeper on literal paths only;
  wildcard scope paths (`app.use('/x/*', mw)`) are treated as unscooped.
- Cross-file mount resolution follows one import hop to a module inside the
  parsed file set (relative specifiers, `.ts` or `index.ts`); re-exports
  (`export { x } from './y'`), namespace imports, and node_modules specifiers
  are not followed.
