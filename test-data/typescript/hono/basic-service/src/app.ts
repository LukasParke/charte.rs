import { Hono } from 'hono';

const app = new Hono();
const admin = new Hono();

app.get('/health', (c) => c.body(null, 204));

app
  .get('/users/:id', (c) => {
    const id = c.req.param('id');
    const include = c.req.query('include');
    c.header('X-Fixture', 'hono');
    return c.json({ id, include });
  })
  .post('/users', async (c) => {
    const body = await c.req.json();
    return c.json({ id: 'u_123', ...body }, 201, { 'X-Created-By': 'hono-fixture' });
  });

app.get('/posts/:date{[0-9]+}/:title{[a-z]+}', (c) => {
  const { date, title } = c.req.param();
  return c.text(`${date}:${title}`);
});

app.on(['PUT', 'DELETE'], '/users/:id', (c) => {
  c.req.param('id');
  c.status(204);
  return c.body(null);
});

admin.get('/metrics', (c) => {
  const token = c.req.header('x-admin-token');
  return c.json({ token });
});

app.route('/admin', admin);

const prefixed = new Hono().basePath('/api/v1');
prefixed.get('/reports/:reportId', (c) => c.json({ reportId: c.req.param('reportId') }));

app.route('/', prefixed);

export default app;
