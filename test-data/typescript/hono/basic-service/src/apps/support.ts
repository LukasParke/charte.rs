import { Hono } from 'hono';

const supportApp = new Hono();

supportApp.get('/tickets/:ticketId', (c) => {
  const ticketId = c.req.param('ticketId');
  return c.json({ ticketId });
});

// Default export mounted under a different local name in app.ts.
export default supportApp;
