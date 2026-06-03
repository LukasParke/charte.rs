import Fastify from 'fastify';

const fastify = Fastify();

const userSchema = {
  type: 'object',
  required: ['name'],
  properties: {
    name: { type: 'string' },
    email: { type: 'string' },
  },
};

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

fastify.get(
  '/users/:id',
  {
    schema: {
      params: {
        type: 'object',
        properties: {
          id: { type: 'string' },
        },
      },
      querystring: {
        type: 'object',
        properties: {
          include: { type: 'string' },
        },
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

fastify.register(async (api) => {
  api.delete('/users/:id', async (request, reply) => {
    request.params;
    return reply.code(204).send();
  });
}, { prefix: '/api/v1' });

export default fastify;
