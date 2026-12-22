'use strict';

// Local API guard. The server is loopback-only by default, but a loopback
// listener is still reachable from any web page in the browser (CSRF, DNS
// rebinding) and from any local process. Every /api request therefore needs:
//   1. an allowed Host header (blocks DNS rebinding),
//   2. a same-origin Origin when the browser sends one (blocks cross-site),
//   3. the per-install token from <data>/auth-token.
// The token is served only inside same-origin HTML, so a cross-origin page
// cannot read it (unlike a token served from a script tag).

const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { DATA_DIR } = require('./paths');

const TOKEN_FILE = path.join(DATA_DIR, 'auth-token');
const TOKEN_HEADER = 'x-memhub-token';
const LOOPBACK = new Set(['localhost', '127.0.0.1', '::1', '::ffff:127.0.0.1']);

function cleanToken(value) {
  if (typeof value !== 'string') return null;
  const token = value.trim();
  return token.length ? token : null;
}

function readToken() {
  const env = cleanToken(process.env.MEMHUB_TOKEN);
  if (env) return env;
  try {
    return cleanToken(fs.readFileSync(TOKEN_FILE, 'utf8'));
  } catch {
    return null;
  }
}

function ensureToken() {
  const existing = readToken();
  if (existing) return existing;
  fs.mkdirSync(DATA_DIR, { recursive: true });
  const token = crypto.randomBytes(32).toString('hex');
  fs.writeFileSync(TOKEN_FILE, token + '\n', { mode: 0o600 });
  return token;
}

function safeEqual(a, b) {
  const left = Buffer.from(String(a || ''));
  const right = Buffer.from(String(b || ''));
  return left.length === right.length && crypto.timingSafeEqual(left, right);
}

function hostname(value) {
  let host = String(value || '').trim().toLowerCase();
  if (!host) return '';
  if (host.startsWith('[')) {
    const end = host.indexOf(']');
    return end > 0 ? host.slice(1, end) : host;
  }
  const first = host.indexOf(':');
  const last = host.lastIndexOf(':');
  if (first === last && first > 0) host = host.slice(0, first);
  return host;
}

function allowedHosts() {
  const hosts = new Set(LOOPBACK);
  const bind = String(process.env.MEMHUB_BIND || '127.0.0.1').trim().toLowerCase();
  if (bind && bind !== '0.0.0.0' && bind !== '::' && bind !== '[::]') {
    hosts.add(hostname(bind));
  }
  for (const item of String(process.env.MEMHUB_ALLOWED_HOSTS || '').split(',')) {
    const h = hostname(item);
    if (h) hosts.add(h);
  }
  return hosts;
}

function allowedOrigins() {
  const origins = new Set();
  for (const item of String(process.env.MEMHUB_ALLOWED_ORIGINS || '').split(',')) {
    const value = item.trim().toLowerCase();
    if (value) origins.add(value);
  }
  return origins;
}

function requestHost(req) {
  return String(req.headers.host || '').trim().toLowerCase();
}

function tokenFrom(req) {
  const direct = cleanToken(req.headers[TOKEN_HEADER]);
  if (direct) return direct;
  const auth = String(req.headers.authorization || '');
  const match = auth.match(/^Bearer\s+(.+)$/i);
  return match ? cleanToken(match[1]) : null;
}

function validHost(value) {
  return typeof value === 'string' && /^[a-z0-9._\-:[\]]+$/.test(value);
}

// Host validation alone (used for static HTML, which carries the token).
function checkHost(req) {
  const host = requestHost(req);
  if (!validHost(host) || !allowedHosts().has(hostname(host))) {
    return { code: 403, error: 'host not allowed' };
  }
  return null;
}

// Returns null when allowed, else { code, error }.
function check(req, token) {
  const hostDenied = checkHost(req);
  if (hostDenied) return hostDenied;

  const host = requestHost(req);
  const origin = String(req.headers.origin || '').trim().toLowerCase();
  if (origin) {
    if (origin === 'null') return { code: 403, error: 'origin not allowed' };
    let originHost = '';
    try {
      originHost = new URL(origin).host.toLowerCase();
    } catch {
      return { code: 403, error: 'origin not allowed' };
    }
    if (originHost !== host && !allowedOrigins().has(origin)) {
      return { code: 403, error: 'origin not allowed' };
    }
  }

  const site = String(req.headers['sec-fetch-site'] || '').trim().toLowerCase();
  if (site === 'cross-site') return { code: 403, error: 'cross-site request blocked' };

  const presented = tokenFrom(req);
  if (!presented || !safeEqual(presented, token)) {
    return { code: 401, error: 'missing or invalid token' };
  }
  return null;
}

// Header object for in-process HTTP clients (MCP ledger, tools, tests).
function headers(extra) {
  const token = readToken();
  const out = { ...(extra || {}) };
  if (token) out[TOKEN_HEADER] = token;
  return out;
}

// Inline bootstrap for HTML pages: token plus a fetch wrapper so every
// same-origin /api call carries the header without touching each script.
function bootstrapScript(token) {
  return (
    '<script>window.__MEMHUB_TOKEN__=' + JSON.stringify(token) + ';' +
    '(function(){var t=window.__MEMHUB_TOKEN__;if(!t)return;var f=window.fetch;' +
    'window.fetch=function(input,init){init=init||{};var u=typeof input==="string"?input:(input&&input.url)||"";' +
    'if(u.indexOf("/api/")===0||u.indexOf(location.origin+"/api/")===0){' +
    'init.headers=new Headers(init.headers||{});init.headers.set("X-MemHub-Token",t);}' +
    'return f.call(this,input,init);};})();</script>'
  );
}

function injectToken(html, token) {
  const tag = bootstrapScript(token);
  const head = /<head[^>]*>/i.exec(html);
  if (!head) return tag + html;
  const at = head.index + head[0].length;
  return html.slice(0, at) + tag + html.slice(at);
}

module.exports = {
  TOKEN_FILE,
  TOKEN_HEADER,
  readToken,
  ensureToken,
  check,
  checkHost,
  headers,
  injectToken,
};
