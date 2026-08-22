import Router from '@koa/router';
import { User } from '../models';
import { adminRouter } from './admin';

export const usersRouter = new Router();

usersRouter.prefix('/users');

usersRouter.get('/list', (ctx) => {
  const search = ctx.query.search;
  const session = ctx.cookies.get('session');
  ctx.set('X-Users', 'v1');
  ctx.body = { search, session };
});

usersRouter.get('/:id', (ctx) => {
  const traceID = ctx.headers.get('x-trace-id');
  ctx.set('X-Trace-ID', traceID ?? 'missing');
  ctx.body = { id: ctx.params.id };
});

usersRouter.delete('/:id', (ctx) => {
  ctx.status = 204;
});

usersRouter.get('/:id/audit', requireAdmin, (ctx) => {
  ctx.body = { audit: ctx.params.id };
});

// Typed response resolved through a variable annotation.
usersRouter.get('/profile', (ctx) => {
  const profile: User = {
    id: 'u_123',
    name: 'Ada',
    address: { street: '1 Main', city: 'Ada' },
    tags: ['beta'],
  };
  ctx.body = profile;
});

/**
 * Lists audit entries recorded for the given user.
 */
function auditHandler(ctx) {
  ctx.body = { audit: ctx.params.id };
}

usersRouter.get('/:id/audit-log', auditHandler);

// Cross-file router resolution: adminRouter is a named import of
// ./routes/admin, mounted under a path prefix.
usersRouter.use('/admin', adminRouter.routes());

export default usersRouter;

function requireAdmin(ctx, next) {
  return next();
}
