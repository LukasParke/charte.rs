import { Hono } from 'hono';

// Named export mounted from app.ts: `app.route('/billing', billingApp)`.
export const billingApp = new Hono().basePath('/v1');

billingApp.get('/invoices/:invoiceId', (c) => {
  const invoiceId = c.req.param('invoiceId');
  return c.json({ invoiceId });
});

billingApp.post('/invoices', async (c) => {
  const body = await c.req.json();
  return c.json({ created: true, body }, 201);
});

export default billingApp;
