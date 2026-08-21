import express, { Request, Response } from 'express';
import usersApi from './routes/users';

const app = express();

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

app.get(['/one', '/two'], (_req: Request, res: Response) => {
  res.send('pick one');
});

function requestLogger(_req: Request, res: Response, next: () => void) {
  res.setHeader('X-Logged', 'yes');
  next();
}

// Cross-file router resolution: usersApi is a default import of
// ./routes/users, whose module default-exports the usersRouter variable.
app.use('/api/v1', usersApi);

app.get(/^\/legacy\/(\w+)$/, (req, res) => {
  res.send(req.params[0]);
});

export default app;
