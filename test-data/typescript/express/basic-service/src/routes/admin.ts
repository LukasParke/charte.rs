import express, { Request, Response } from 'express';
import { ReportDraft } from '../models';

export const adminRouter = express.Router();

function requireJwt(_req: Request, _res: Response, next: () => void) {
  next();
}

adminRouter.use(requireJwt);

adminRouter.post('/reports/:reportId', (req, res) => {
  const reportID = req.params.reportId;
  const session = (req as Request & { cookies?: Record<string, string> }).cookies?.session;
  res.type('application/json').status(202).send({ reportID, session });
});

// Typed request body resolved through a variable annotation.
adminRouter.put('/reports/:reportId', (req, res) => {
  const draft: ReportDraft = req.body;
  res.json(draft);
});

// API-key-protected subgroup mounted under the JWT-guarded router.
export const keyRouter = express.Router();

function assertApiKey(_req: Request, _res: Response, next: () => void) {
  next();
}

keyRouter.use(assertApiKey);

keyRouter.get('/keys', (_req, res) => {
  res.set('X-Key-Ring', 'primary').json([{ id: 'k_1' }]);
});

/**
 * Lists every API key visible to the caller.
 */
function listKeys(_req: Request, res: Response) {
  res.set('X-Key-Ring', 'primary').json([{ id: 'k_1' }]);
}

keyRouter.get('/keys/all', listKeys);

adminRouter.use('/keys', keyRouter);
