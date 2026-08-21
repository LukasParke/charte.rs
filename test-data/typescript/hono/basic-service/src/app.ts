import { Hono } from 'hono';

const app = new Hono();
const admin = new Hono();

app.use(async (_c, next) => {
  await next();
});

const requireAuth = async (_c, next) => {
  await next();
};

app.get('/health', (c) => c.body(null, 204));

app
  .get('/users/:id', (c) => {
    const id = c.req.param('id');
    const include = c.req.query('include');
    const tags = c.req.queries('tag');
    c.header('X-Fixture', 'hono');
    return c.json({ id, include });
  })
  .post('/users', async (c) => {
    const body = await c.req.json();
    return c.json({ id: 'u_123', ...body }, 201, { 'X-Created-By': 'hono-fixture' });
  });

app.get('/posts/:date{[0-9]+}/:title{[a-z]+}', (c) => {
  const { date, title } = c.req.param();
  return c.text(`post:${date}:${title}`);
});

app.get('/files/:name?', (c) => {
  const name = c.req.param('name');
  return c.html(`<h1>${name}</h1>`);
});

app.all('/any', (c) => c.text('any-method'));

app.head('/ping', (c) => c.body(null));

app.on(['PUT', 'DELETE'], '/users/:id', (c) => {
  c.req.param('id');
  c.status(204);
  return c.body(null);
});

app.on('GET', ['/legacy-a', '/legacy-b'], (c) => c.text('legacy'));

app.get('/protected', requireAuth, (c) => {
  const token = c.req.header('x-admin-token');
  return c.json({ secret: true });
});

app.post('/upload', async (c) => {
  await c.req.parseBody();
  return c.body({ ok: true });
});

app.post('/validated', async (c) => {
  const data = await c.req.valid('json');
  return c.json(data);
});

app.get('/old', (c) => c.redirect('/health', 301));

app.get('/moved', (c) => c.redirect('/health'));

admin.get('/metrics', (c) => {
  const token = c.req.header('x-admin-token');
  return c.json({ token });
});

app.route('/admin', admin);

const prefixed = new Hono().basePath('/api/v1');
prefixed.get('/reports/:reportId', (c) => c.json({ reportId: c.req.param('reportId') }));

app.route('/', prefixed);

const chained = new Hono();
chained
  .get('/chain-one', (c) => c.text('one'))
  .post('/chain-two', (c) => c.json({ ok: true }, 202));

app.route('/chained', chained);

new Hono().get('/anon-one', (c) => c.body('anon')).post('/anon-two', (c) => c.body('two'));

// --- Unsupported patterns (each must produce a diagnostic) ---

const dynamicPath = '/dynamic-' + 'suffix';
app.get(dynamicPath, (c) => c.text('dynamic'));

app.get('/assets/*', (c) => c.text('asset'));

app.get(['/array-a', '/array-b'], (c) => c.text('array'));

app.on('PURGE', '/cache', (c) => c.body(null));

export default app;
