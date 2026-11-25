'use strict';
// Optional embedding sidecar for the Rust engine.
//
//   MEMHUB_EMBED_PORT=4779 node server/src/embed-server.js
//   MEMHUB_EMBED_URL=http://127.0.0.1:4779/embed memhub serve
//
// The Rust core never loads a model. It keeps stored vectors for layout and
// recall, and asks this sidecar for query vectors when MEMHUB_EMBED_URL is set.
// Same model and cache as the JS server, so vectors stay compatible.

const http = require('http');
const embed = require('./embed');

const HOST = process.env.MEMHUB_EMBED_HOST || '127.0.0.1';
const PORT = Number(process.env.MEMHUB_EMBED_PORT || 4779);

function send(res, code, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(code, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) });
  res.end(body);
}

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  if (req.method === 'GET' && url.pathname === '/health') {
    return send(res, 200, { ok: true, ...embed.status() });
  }
  if (req.method !== 'POST' || (url.pathname !== '/embed' && url.pathname !== '/')) {
    return send(res, 404, { error: 'not found' });
  }

  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', async () => {
    let body;
    try {
      body = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}');
    } catch {
      return send(res, 400, { error: 'invalid json' });
    }
    const texts = Array.isArray(body.texts)
      ? body.texts
      : typeof body.text === 'string'
        ? [body.text]
        : [];
    if (!texts.length) return send(res, 400, { error: 'text or texts required' });
    try {
      const vectors = await Promise.all(texts.map((t) => embed.embed(t)));
      if (vectors.some((v) => !v)) return send(res, 503, { error: 'embedding model not ready', ...embed.status() });
      if (Array.isArray(body.texts)) return send(res, 200, { vectors, dim: embed.EMBED_DIM });
      return send(res, 200, { embedding: vectors[0], dim: embed.EMBED_DIM });
    } catch (err) {
      return send(res, 500, { error: err && err.message ? err.message : String(err) });
    }
  });
});

server.listen(PORT, HOST, () => {
  console.log(`[memhub] embed sidecar http://${HOST}:${PORT}/embed (${embed.status().model})`);
});

for (const sig of ['SIGINT', 'SIGTERM']) {
  process.on(sig, () => server.close(() => process.exit(0)));
}
