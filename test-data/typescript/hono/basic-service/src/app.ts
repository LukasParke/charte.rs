import { Hono } from 'hono';
import { z } from 'zod';
import { zValidator } from '@hono/zod-validator';
import { billingApp } from './apps/billing';
import supportApi from './apps/support';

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

/**
 * Reports liveness counters for the admin surface.
 */
const statusHandler = async (c) => {
  return c.json({ ok: true });
};
admin.get('/status', statusHandler);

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

// --- Scoped middleware (app.use('/x', mw) applies only under /x) ---

const scopedLogger = async (_c, next) => {
  await next();
};

app.use('/scoped', scopedLogger);

app.get('/scoped/thing', (c) => c.text('scoped'));

app.get('/outside', (c) => c.text('outside'));

// --- Security promotion (auth-hinted middleware names) ---

const authMiddleware = async (_c, next) => {
  await next();
};

const loggerMiddleware = async (_c, next) => {
  await next();
};

app.use('/secure', authMiddleware);

app.get('/secure/data', (c) => c.json({ secure: true }));

app.use('/audited', loggerMiddleware);

app.get('/audited/log', (c) => c.text('logged'));

// --- Named component schemas (interfaces / type aliases) ---

interface UserProfile {
  bio: string;
}

interface CreateUser {
  name: string;
  email?: string;
  roles: string[];
  profile: UserProfile;
}

type ListQuery = {
  page: number;
  limit?: number;
};

app.post('/typed-users', async (c) => {
  const body = await c.req.json<CreateUser>();
  return c.json(body, 201);
});

app.get('/typed-echo', async (c) => {
  const payload: CreateUser = { name: 'a', roles: [], profile: { bio: 'b' } };
  return c.json(payload);
});

// --- Validator-backed query/param fields ---

const listQuery = z.object({ page: z.string(), limit: z.string().optional() });

app.get('/items', zValidator('query', listQuery), (c) => {
  const q = c.req.valid('query');
  return c.json(q);
});

app.get(
  '/items/:itemId',
  zValidator('param', z.object({ itemId: z.string() })),
  (c) => {
    const p = c.req.valid('param');
    return c.json(p);
  },
);

// No resolvable validator: `c.req.valid('query')` produces no facts.
app.get('/unvalidated-query', (c) => {
  const q = c.req.valid('query');
  return c.json(q);
});

// --- Zod runtime-validator component schemas ---

const createUserInput = z.object({
  name: z.string(),
  age: z.number().optional(),
  active: z.boolean(),
  tags: z.array(z.string()),
  nickname: z.string().nullable(),
});

app.post(
  '/zod-users',
  zValidator('json', createUserInput),
  async (c) => {
    const body = await c.req.valid('json');
    return c.json(body, 201);
  },
);

app.post(
  '/zod-sessions',
  zValidator('json', z.object({ token: z.string(), ttl: z.number().optional() })),
  async (c) => {
    const session = await c.req.valid('json');
    return c.json(session, 201);
  },
);

const archiveQuery = z.object({ year: z.string(), tag: z.string().optional() });

app.get('/zod-archive', zValidator('query', archiveQuery), (c) => {
  const q = c.req.valid('query');
  return c.json(q);
});


// --- Cross-file mounts (apps exported from src/apps/) ---

app.route('/billing', billingApp);
app.route('/support', supportApi);

// --- Handler doc comments lifted into descriptions ---

/**
 * Lists every widget known to the service.
 * Includes soft-deleted records.
 */
async function listWidgets(c) {
  return c.json({ widgets: [] });
}
app.get('/widgets', listWidgets);

/** Deletes a widget by id and returns the removed record. */
async function deleteWidget(c) {
  return c.json({ id: c.req.param('widgetId') });
}
app.delete('/widgets/:widgetId', deleteWidget);

// Refreshes the cached report set.
// Returns the number of rebuilt reports as plain text.
function refreshReports(c) {
  return c.text('refreshed');
}
app.post('/reports/refresh', refreshReports);

// --- Unsupported patterns (each must produce a diagnostic) ---

const dynamicPath = '/dynamic-' + 'suffix';
app.get(dynamicPath, (c) => c.text('dynamic'));

app.get('/assets/*', (c) => c.text('asset'));

app.get(['/array-a', '/array-b'], (c) => c.text('array'));

app.on('PURGE', '/cache', (c) => c.body(null));

export default app;
