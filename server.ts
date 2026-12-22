import express from 'express';
import path from 'node:path';
import { createServer as createViteServer } from 'vite';

function resolvePort(): number {
  const portFlagIdx = process.argv.indexOf('--port');
  if (portFlagIdx !== -1 && process.argv[portFlagIdx + 1]) {
    const parsed = parseInt(process.argv[portFlagIdx + 1], 10);
    if (!Number.isNaN(parsed)) return parsed;
  }
  return parseInt(process.env.PORT || '3000', 10);
}

async function startServer() {
  const app = express();
  const isProd = process.env.NODE_ENV === 'production';
  const port = resolvePort();

  app.get('/api/health', (_req, res) => {
    res.json({ status: 'ok', app: 'discrab-v2' });
  });

  if (!isProd) {
    const disableHmr = process.env.DISABLE_HMR === 'true';
    const vite = await createViteServer({
      server: {
        middlewareMode: true,
        allowedHosts: true,
        hmr: !disableHmr,
        watch: disableHmr ? null : {},
      },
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
