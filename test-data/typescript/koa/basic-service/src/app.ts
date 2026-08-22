import Koa from 'koa';
import Router from '@koa/router';
import usersApi from './routes/users';

const app = new Koa();

app.use(requestLogger);

const health = new Router();

health.get('/health', (ctx) => {
  ctx.status = 204;
});

const api = new Router();
api.prefix('/api/v1');

api
  .get('/ping', (ctx) => {
    ctx.body = 'pong';
  })
  .post('/ping', (ctx) => {
    const name = ctx.request.body?.name;
    ctx.status = 201;
    ctx.body = { id: 'p_1', name };
  });

// Dynamic (non-literal) path: locked diagnostic.
api.get(`/env-${process.env.NODE_ENV}`, (ctx) => {
  ctx.body = 'dynamic';
});

// Regex path: locked diagnostic.
const legacy = new Router();

legacy.get(/^\/legacy\/(\w+)$/, (ctx) => {
  ctx.body = 'legacy';
});

app.use(health.routes());
app.use(api.routes());
app.use(legacy.routes());
app.use(usersApi.routes());

function requestLogger(ctx, next) {
  ctx.set('X-Logged', 'yes');
  return next();
}
