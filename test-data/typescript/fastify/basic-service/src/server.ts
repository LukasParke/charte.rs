import Fastify from 'fastify';

const fastify = Fastify();

// schema-constants: locally declared JSON Schema referenced by identifier.
const userSchema = {
  type: 'object',
  required: ['name'],
  properties: {
    name: { type: 'string' },
    email: { type: 'string', format: 'email' },
  },
};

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

// schema-constants body/response references + reply.status/type/send.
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

// plugins-prefixes: named plugin function resolved by identifier.
async function adminRoutes(admin) {
  admin.get('/ping', async () => ({ status: 'ok' }));
}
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

export default fastify;
