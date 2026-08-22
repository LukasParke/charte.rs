import express, { Request, Response } from 'express';
import { User } from '../models';
import { z } from 'zod';
import { adminRouter } from './admin';

export const usersRouter = express.Router();

function requireAdmin(_req: Request, _res: Response, next: () => void) {
  next();
}

usersRouter.get('/users/:id', (req, res) => {
  const traceID = req.get('x-trace-id');
  res.header('X-Trace-ID', traceID ?? 'missing').json({ id: req.params.id });
});

usersRouter.delete('/users/:id', (req, res) => {
  req.params['id'];
  res.sendStatus(204);
});

usersRouter.get('/users/:id/audit', requireAdmin, (req, res) => {
  res.json({ audit: req.params.id });
});

// Typed response resolved through a variable annotation.
usersRouter.get('/profile', (_req, res) => {
  const profile: User = {
    id: 'u_123',
    name: 'Ada',
    address: { street: '1 Main', city: 'Ada' },
    tags: ['beta'],
  };
  res.json(profile);
});

// --- Zod runtime-validator schemas ---

export const loginRequest = z.object({
  email: z.string(),
  password: z.string(),
  remember: z.boolean().optional(),
});

usersRouter.post('/users/login', (req, res) => {
  const credentials = loginRequest.parse(req.body);
  res.json({ ok: true, email: credentials.email });
});

/**
 * Lists audit entries recorded for the given user.
 */
function auditHandler(req: Request, res: Response) {
  res.json({ audit: req.params.id });
}

usersRouter.get('/users/:id/audit-log', auditHandler);

usersRouter.use('/admin', adminRouter);

export default usersRouter;
