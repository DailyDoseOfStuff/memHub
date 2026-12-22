'use strict';

const fs = require('fs');
const path = require('path');
const auth = require('./auth');

const WEB_DIR = path.join(__dirname, '..', '..', 'web');
const TOKEN = auth.ensureToken();

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.json': 'application/json',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.wasm': 'application/wasm',
};

const HEADERS = {
  'X-Content-Type-Options': 'nosniff',
  'X-Frame-Options': 'DENY',
  'Referrer-Policy': 'no-referrer',
  // Local tool serves editable files: no validators sent, so heuristic browser
  // caching would pin stale app.js/graph.js across edits. Revalidate always.
  'Cache-Control': 'no-cache',
  Pragma: 'no-cache',
};

function send(res, code, contentType, body) {
  res.writeHead(code, { 'Content-Type': contentType, ...HEADERS });
  res.end(body);
}

function handle(req, res, url) {
  try {
    const denied = auth.checkHost(req);
    if (denied) {
      send(res, denied.code, 'text/plain; charset=utf-8', denied.error);
      return true;
    }

    if (req.method !== 'GET') {
      send(res, 405, 'text/plain; charset=utf-8', 'method not allowed');
      return true;
    }

    let pathname;
    try {
      pathname = decodeURIComponent(url.pathname);
    } catch {
      send(res, 400, 'text/plain; charset=utf-8', 'bad path encoding');
      return true;
    }

    if (pathname.includes('..')) {
      send(res, 403, 'text/plain; charset=utf-8', 'forbidden');
      return true;
    }

    const rel = pathname === '/' ? 'index.html' : pathname.replace(/^\/+/, '');
    const file = path.join(WEB_DIR, rel);
    if (!file.startsWith(WEB_DIR + path.sep) && file !== WEB_DIR) {
      send(res, 403, 'text/plain; charset=utf-8', 'forbidden');
      return true;
    }

    fs.readFile(file, (err, data) => {
      if (err) {
        send(res, 404, 'text/plain; charset=utf-8', 'not found');
        return;
      }
      const ext = path.extname(file).toLowerCase();
      const type = MIME[ext] || 'application/octet-stream';
      // Token goes into same-origin HTML only. A cross-origin page cannot read
      // an HTML response, but it could execute a JS file loaded via <script>.
      const body = ext === '.html'
        ? auth.injectToken(data.toString('utf8'), TOKEN)
        : data;
      send(res, 200, type, body);
    });
    return true;
  } catch {
    try {
      send(res, 500, 'text/plain; charset=utf-8', 'error');
    } catch {
      // headers already sent
    }
    return false;
  }
}

module.exports = { handle };
