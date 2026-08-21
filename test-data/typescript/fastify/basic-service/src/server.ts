import Fastify from 'fastify';
import { adminRoutes } from './plugins/admin';
import { teamSchema, userSchema } from './schemas';

const fastify = Fastify();


// route-object: fastify.route({ method, url, schema, handler }).

fastify.route({
  method: 'GET',
  url: '/health',
  schema: {
    response: {
      204: { type: 'null' },
    },
  },
  handler: async (_request, reply) => {
    return reply.code(204).send();
  },
});

// route-shorthand + schema-inline: params/querystring/headers/response slots
// plus a schema-constant response reference and reply.header usage.
fastify.get(
  '/users/:id',
  {
    schema: {
      params: {
        type: 'object',
        properties: {
          id: { type: 'string', minLength: 1 },
        },
        required: ['id'],
      },
      querystring: {
        type: 'object',
        properties: {
          include: { type: 'string', enum: ['profile', 'posts'] },
        },
      },
      headers: {
        type: 'object',
        properties: {
          'x-trace-id': { type: 'string' },
        },
        required: ['x-trace-id'],
      },
      response: {
        200: userSchema,
      },
    },
  },
  async (request, reply) => {
    const id = (request.params as { id: string }).id;
    const traceID = request.headers['x-trace-id'];
    reply.header('X-Trace-ID', String(traceID ?? 'missing'));
    return reply.send({ id, name: 'Ada' });
  },
);

// schema-constants: cross-file body/response references + reply.status/type/send.
fastify.post(
  '/users',
  {
    schema: {
      body: userSchema,
      response: {
        201: userSchema,
      },
    },
  },
  async (request, reply) => {
    const body = request.body as { name: string };
    return reply.status(201).type('application/json').send({ id: 'u_123', name: body.name });
  },
);

// schema-inline body + reply.code error path, reply.headers, and an async
// bare return value.
fastify.patch(
  '/users/:id',
  {
    schema: {
      body: {
        type: 'object',
        properties: {
          email: { type: 'string', format: 'email' },
        },
        required: ['email'],
      },
    },
  },
  async (request, reply) => {
    const payload = request.body as { email?: string };
    if (!payload.email) {
      return reply.code(422).send({ error: 'email required' });
    }
    reply.headers({ 'x-fastify-hook': 'patch-user' });
    return { id: 'u_123', email: payload.email };
  },
);

// plugins-prefixes: inline plugin scope with a prefix.
fastify.register(async (api) => {
  api.delete('/users/:id', async (request, reply) => {
    request.params;
    return reply.code(204).send();
  });
}, { prefix: '/api/v1' });

// plugins-prefixes: named plugin function resolved across files by import.
fastify.register(adminRoutes, { prefix: '/admin' });

// unsupported-schema-builders: shared addSchema registration.
fastify.addSchema({
  $id: 'user',
  type: 'object',
  properties: {
    name: { type: 'string' },
  },
});

// unsupported-schema-builders: $ref inside a route schema slot.
fastify.get('/refs', {
  schema: {
    response: {
      200: { $ref: 'user#' },
    },
  },
}, async () => ({ ref: true }));

// unsupported-schema-builders: fluent-json-schema style builder chain.
fastify.get('/built', {
  schema: {
    body: S.object().prop('name', S.string()),
  },
}, async () => ({ built: true }));

// schema-constants: cross-file constant with a nested same-file reference.
fastify.post(
  '/teams',
  {
    schema: {
      body: teamSchema,
      response: {
        201: teamSchema,
      },
    },
  },
  async (request, reply) => {
    const body = request.body as { name: string };
    return reply.code(201).send({ name: body.name, members: [] });
  },
);

// unresolved-schema: identifier with no visible constant falls back to an
// unknown schema and emits CHARTE_RS_FASTIFY_UNRESOLVED_SCHEMA.
fastify.get('/ghost', {
  schema: {
    response: {
      200: ghostSchema,
    },
  },
}, async () => ({ ghost: true }));

// wildcard-status: '2xx' keys emit CHARTE_RS_FASTIFY_WILDCARD_STATUS and are
// skipped; concrete numeric keys in the same slot still apply.
fastify.get('/wildcard', {
  schema: {
    response: {
      '2xx': { type: 'object', properties: { ok: { type: 'boolean' } } },
      404: { type: 'null' },
    },
  },
}, async () => ({ ok: true }));

/**
 * List every known user with their display name.
 */
function listUsersHandler() {
  return [{ id: 'u_1', name: 'Ada' }];
}

// docs-route-object: a comment attached to a fastify.route registration is
// lifted into the operation description.
fastify.route({
  method: 'GET',
  url: '/live',
  handler: async () => ({ live: true }),
});

// docs-named-handler: the JSDoc above a named, locally-defined handler is
// lifted into the operation description.
fastify.get('/users-list', listUsersHandler);

export default fastify;
