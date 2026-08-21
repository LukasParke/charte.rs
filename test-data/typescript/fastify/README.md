# typescript/fastify Fixtures

These fixtures define the current supported surface for the `typescript/fastify` adapter.

The fixture is split across files to prove cross-file resolution:

- `src/server.ts` — the Fastify instance, route declarations, inline schemas, and plugin registrations.
- `src/schemas.ts` — exported JSON Schema constants (`userSchema`, `teamSchema`) imported by `server.ts`.
- `src/plugins/admin.ts` — an exported plugin function (`adminRoutes`) registered from `server.ts` via `fastify.register`.

## Supported In This Pass

- `fastify.route({ method, url, schema, handler })` route-object declarations.
- Shorthand route declarations: `fastify.get/post/put/patch/delete/options/head(url, options?, handler?)`.
- HTTP method arrays in the route-object form (`method: ['GET', 'POST']`), expanded to one operation per method.
- Handlers as inline arrow/function expressions, positional identifiers, or `options.handler`; anonymous handlers get deterministic `{method}_{path}` names.
- Plugin scope prefixes from `fastify.register(plugin, { prefix })`, including inline plugin functions and named plugin functions (function declarations or const arrow functions), composed through nested register chains.
- Cross-file plugins: `fastify.register(importedPlugin, { prefix })` where the plugin is imported from another parsed TypeScript file. The importing file's import bindings are matched against every parsed file's module-level exports (`export const` / `export function`), so routes declared inside the imported plugin participate in prefix composition even though that file never imports fastify itself.
- Inline JSON Schema object literals for `schema.body`, `schema.querystring`/`query`, `schema.params`, `schema.headers`, and `schema.response`.
- JSON Schema features: `type` (`object`/`array`/`string`/`number`/`integer`/`boolean`/`null`), `properties`, `required`, `items`, `enum`, `format`, `additionalProperties`, `nullable`, and common constraints (`minLength`, `maxLength`, `pattern`, `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `minItems`, `maxItems`).
- Schema constants referenced by identifier inside route schemas; emitted once as named component schemas and referenced with `$ref` where used. Constants may be same-file declarations or imported from another parsed TypeScript file via relative specifiers (`./name`, `../name`, with implicit `.ts` or `/index.ts` resolution); identifiers nested inside a cross-file constant resolve against the defining file's own scope.
- Typed parameters from the `params`/`querystring`/`headers` schema slots (requiredness per the slot's `required` array); OpenAPI path parameters are otherwise auto-derived from `:token` templates.
- Request bodies from `schema.body` (application/json).
- Responses from `schema.response` status keys (numeric literals only); `null`-typed response schemas render as content-less responses.
- Handler request signals as fallbacks when no schema covers the slot: `request.query.x`, `request.headers['x']`, and `request.body` field accesses.
- Reply usage: `reply.code(n).send(v)`, `reply.status(n).send(v)`, bare `reply.send(v)` (default 200), `reply.type(contentType)`, `reply.header(name, value)`, and `reply.headers(object)`; statuses already covered by `schema.response` are not duplicated.
- Async handler return values: bare `return <expr>` statements and concise arrow bodies infer response schemas; unresolved expressions become unknown schemas at status 200.
- Response headers carry the reply status active when each header call happened.
- Operation descriptions from documentation comments: the JSDoc/`//` comment block attached to a named, locally-defined handler's declaration, and `//` comments attached directly to `fastify.route({...})` registrations. Comment markers are stripped and the lines are joined with single spaces; a blank line between the comment and the code detaches it.

## Diagnostics

- `CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`:
  - `$ref` references inside route schema slots.
  - `fastify.addSchema({...})` shared schema registrations on a known Fastify instance.
  - fluent-json-schema style builder chains in schema slots.
- `CHARTE_RS_FASTIFY_UNRESOLVED_SCHEMA`: a schema slot identifier that does not resolve to any visible constant (same-file or imported) falls back to an unknown schema instead of failing silently.
- `CHARTE_RS_FASTIFY_WILDCARD_STATUS`: wildcard response status class keys such as `'2xx'` are not expanded into concrete statuses (too noisy); the entry is skipped and warned about, while concrete numeric keys in the same slot still apply.

## Known Unsupported Or Partial Cases

- Fastify hooks (`onRequest`, `preHandler`) and decorators are not modeled. This is deliberate: hooks mutate per-request context (e.g. early replies, decorator assignments) rather than the API's shape, so their bodies carry no reliable body/query/response evidence for OpenAPI extraction. Modeling them would risk false parameters and responses.
- Namespace imports (`import * as ns from './x'`), `export default` re-exports of schema constants/plugins, and non-relative (bare package) module specifiers are not resolved cross-file.
