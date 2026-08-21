import express, { Request, Response } from 'express';

const app = express();
const router = express.Router();
const adminRouter = express.Router();

app.use(express.json());
app.use(requestLogger);

app.get('/health', (_req: Request, res: Response) => {
  res.status(204).end();
});

app
  .route('/users')
  .get((req, res) => {
    const limit = req.query.limit;
    res.set('X-Fixture', 'express').json([{ id: 'u_123', limit }]);
  })
  .post((req, res) => {
    const name = req.body.name;
    res.location('/users/u_456');
    res.status(201).json({ id: 'u_456', name });
  });

router.get('/users/:id', (req, res) => {
  const traceID = req.get('x-trace-id');
  res.header('X-Trace-ID', traceID ?? 'missing').json({ id: req.params.id });
});

router.delete('/users/:id', (req, res) => {
  req.params['id'];
  res.sendStatus(204);
});

adminRouter.post('/reports/:reportId', (req, res) => {
  const reportID = req.params.reportId;
  const session = (req as Request & { cookies?: Record<string, string> }).cookies?.session;
  res.type('application/json').status(202).send({ reportID, session });
});

router.get('/users/:id/audit', requireAdmin, (req, res) => {
  res.json({ audit: req.params.id });
});

app.get(['/one', '/two'], (_req: Request, res: Response) => {
  res.send('pick one');
});

function requestLogger(_req: Request, res: Response, next: () => void) {
  res.setHeader('X-Logged', 'yes');
  next();
}

function requireAdmin(_req: Request, _res: Response, next: () => void) {
  next();
}

app.use('/api/v1', router);
router.use('/admin', adminRouter);

app.get(/^\/legacy\/(\w+)$/, (req, res) => {
  res.send(req.params[0]);
});

export default app;
