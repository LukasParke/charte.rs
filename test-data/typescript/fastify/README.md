# typescript/fastify Fixtures

These fixtures define the current supported surface for the `typescript/fastify` adapter.

## Supported In This Pass

- `fastify.route({ method, url, schema, handler })` route-object declarations.
- Shorthand route declarations: `fastify.get/post/put/patch/delete/options/head(url, options?, handler?)`.
- HTTP method arrays in the route-object form (`method: ['GET', 'POST']`), expanded to one operation per method.
- Handlers as inline arrow/function expressions, positional identifiers, or `options.handler`; anonymous handlers get deterministic `{method}_{path}` names.
- Plugin scope prefixes from `fastify.register(plugin, { prefix })`, including inline plugin functions and same-file named plugin functions (function declarations or const arrow functions), composed through nested register chains.
- Inline JSON Schema object literals for `schema.body`, `schema.querystring`/`query`, `schema.params`, `schema.headers`, and `schema.response`.
- JSON Schema features: `type` (`object`/`array`/`string`/`number`/`integer`/`boolean`/`null`), `properties`, `required`, `items`, `enum`, `format`, `additionalProperties`, `nullable`, and common constraints (`minLength`, `maxLength`, `pattern`, `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `minItems`, `maxItems`).
- Locally declared schema constants (`const userSchema = {...}`) referenced by identifier inside route schemas; emitted once as named component schemas and referenced with `$ref` where used.
- Typed parameters from the `params`/`querystring`/`headers` schema slots (requiredness per the slot's `required` array); OpenAPI path parameters are otherwise auto-derived from `:token` templates.
- Request bodies from `schema.body` (application/json).
- Responses from `schema.response` status keys (numeric literals only); `null`-typed response schemas render as content-less responses.
- Handler request signals as fallbacks when no schema covers the slot: `request.query.x`, `request.headers['x']`, and `request.body` field accesses.
- Reply usage: `reply.code(n).send(v)`, `reply.status(n).send(v)`, bare `reply.send(v)` (default 200), `reply.type(contentType)`, `reply.header(name, value)`, and `reply.headers(object)`; statuses already covered by `schema.response` are not duplicated.
- Async handler return values: bare `return <expr>` statements and concise arrow bodies infer response schemas; unresolved expressions become unknown schemas at status 200.
- Response headers carry the reply status active when each header call happened.

## Known Unsupported Or Partial Cases

Each unsupported case below emits a `CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF` warning diagnostic:

- `$ref` references inside route schema slots (`CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`).
- `fastify.addSchema({...})` shared schema registrations (`CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`).
- fluent-json-schema style builder chains in schema slots (`CHARTE_RS_FASTIFY_UNSUPPORTED_SCHEMA_REF`).

Additionally partial by design:

- Wildcard response status keys such as `'2xx'` are skipped silently rather than expanded.
- Schema identifiers that do not resolve to a same-file constant fall back to an unknown schema without a diagnostic.
- Cross-file plugin functions and cross-file schema constants are not resolved; only same-file declarations participate.
- Fastify hooks (`onRequest`, `preHandler`, ...) and decorators are not modeled.
