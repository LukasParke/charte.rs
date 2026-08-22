import Router from '@koa/router';
import { ReportDraft } from '../models';

export const adminRouter = new Router();

function requireJwt(ctx, next) {
  return next();
}

adminRouter.use(requireJwt);

adminRouter.post('/reports/:reportId', (ctx) => {
  const reportID = ctx.params.reportId;
  ctx.set('X-Admin', 'yes');
  ctx.body = { reportID };
});

// Typed request body resolved through a variable annotation.
adminRouter.put('/reports/:reportId', (ctx) => {
  const draft: ReportDraft = ctx.request.body;
  ctx.status = 202;
  ctx.body = draft;
});

// API-key-protected subgroup mounted under the JWT-guarded router.
export const keyRouter = new Router();

function assertApiKey(ctx, next) {
  return next();
}

keyRouter.use(assertApiKey);

keyRouter.get('/list', (ctx) => {
  ctx.set('X-Key-Ring', 'primary');
  ctx.body = [{ id: 'k_1' }];
});

/**
 * Lists every API key visible to the caller.
 */
function listKeys(ctx) {
  ctx.body = [{ id: 'k_1' }];
}

keyRouter.get('/list/all', listKeys);

adminRouter.use('/keys', keyRouter.routes());
