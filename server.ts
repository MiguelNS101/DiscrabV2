import express from 'express';
import path from 'node:path';
import { createServer as createViteServer } from 'vite';

async function startServer() {
  const app = express();
  const isProd = process.env.NODE_ENV === 'production';
  const port = parseInt(process.env.PORT || '3000', 10);

  app.get('/api/health', (_req, res) => {
    res.json({ status: 'ok', app: 'discrab-v2' });
  });

  if (!isProd) {
    const vite = await createViteServer({
      server: { middlewareMode: true },
      appType: 'spa',
    });
    app.use(vite.middlewares);
  } else {
    const distPath = path.resolve(process.cwd(), 'dist');
    app.use(express.static(distPath));
    app.get('*', (_req, res) => {
      res.sendFile(path.join(distPath, 'index.html'));
    });
  }

  app.listen(port, '0.0.0.0', () => {
    console.log(`[DisCrab V2] Preview web ativo em http://0.0.0.0:${port}`);
  });
}

startServer();
