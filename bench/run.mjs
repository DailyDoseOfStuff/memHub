#!/usr/bin/env node
// Latency + payload benchmark for memHub.
//
// Starts a server command (default: the Node server), waits for /api/health,
// then measures warmup + N iterations of health, search, budgeted recall,
// 2-hop query, full graph, unchanged-rev graph poll, and layout (cold +
// cached). Reports p50/p95 ms, payload bytes, cold start, and child RSS.
//
// Works on Windows PowerShell (tasklist for RSS, taskkill for cleanup) and on
// POSIX. Uses Node >=22 built-ins only.
//
//   node bench/run.mjs --cmd "node server/src/index.js" --port 4781
//   node bench/run.mjs --base-url http://127.0.0.1:4777 --label existing
//
// Output: bench/results/<label>.json and bench/results/<label>.md

import { execFileSync, spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, '..');
const IS_WIN = process.platform === 'win32';

function authHeaders(extra) {
  let token = (process.env.MEMHUB_TOKEN || '').trim();
  if (!token) {
    for (const dir of [process.env.MEMHUB_DATA, path.join(REPO_ROOT, 'server', 'data'), path.join(os.homedir(), '.memhub-graph')]) {
      if (!dir) continue;
      try { token = fs.readFileSync(path.join(dir, 'auth-token'), 'utf8').trim(); } catch { /* next */ }
      if (token) break;
    }
  }
  const out = { ...(extra || {}) };
  if (token) out['X-MemHub-Token'] = token;
  return out;
}

const DEFAULTS = {
  cmd: 'node server/src/index.js',
  baseUrl: null,
  port: null,
  dataDir: null,
  cwd: REPO_ROOT,
  iterations: 10,
  warmup: 3,
  timeoutMs: 120000,
  startTimeoutMs: 60000,
  layoutTimeoutMs: 120000,
  settleMs: 500,
  label: null,
  outDir: path.join(HERE, 'results'),
  noEmbed: false,
  shell: false,
  env: [],
  help: false,
};

function usage() {
  return `memHub benchmark runner

Usage:
  node bench/run.mjs [options]

Options:
  --cmd <command>          Server command to spawn (default: "node server/src/index.js")
  --base-url <url>         Benchmark an already-running server instead of spawning
  --port <n>               Port for the spawned server (default: MEMHUB_PORT or 4777)
  --data-dir <dir>         Sets MEMHUB_DATA for the spawned server (seed output dir)
  --cwd <dir>              Working directory for the spawned server (default: repo root)
  --iterations <n>         Measured iterations per endpoint (default: 10)
  --warmup <n>             Warmup iterations per endpoint (default: 3)
  --label <name>           Result file label (default: derived from --cmd / "external")
  --out-dir <dir>          Result directory (default: bench/results)
  --timeout-ms <n>         Per-request timeout (default: 120000)
  --start-timeout-ms <n>   Spawn -> health timeout (default: 60000)
  --layout-timeout-ms <n>  Wait for async layout readiness (default: 120000)
  --settle-ms <n>          Pause after health before measuring (default: 500)
  --no-embed               Set MEMHUB_NO_EMBED=1 for the child (stable token-only recall)
  --env <KEY=VALUE>        Extra child env var (repeatable). Rust registry build:
                           --env MEMHUB_GRAPH=default
  --shell                  Spawn through the platform shell (needed for some wrappers)
  --help, -h               Show this help

Endpoints measured:
  GET /api/health
  GET /api/search?q=...
  GET /api/recall?q=...&limit=10&budget=1200
  GET /api/query/:id?hops=2
  GET /api/graph                      (cold, n=1)
  GET /api/graph?rev=<rev>            (unchanged poll)
  GET /api/layout                     (cold, n=1)
  GET /api/layout                     (cached after ready)

Notes:
  - Without --base-url the harness refuses to start if /api/health already
    answers on the chosen port. Use --port to pick a free port.
  - RSS is sampled with tasklist on win32 and ps elsewhere.
  - The spawned server is killed on exit (taskkill /T /F on win32).

Examples (PowerShell):
  node bench/seed.mjs --graphs 3 --nodes 400
  node bench/run.mjs --cmd "node server/src/index.js" --data-dir bench/.data/seed --port 4781 --label node --no-embed
  node bench/run.mjs --cmd "rust/target/release/memhubd.exe" --data-dir bench/.data/seed --port 4782 --label rust --no-embed
`;
}

function parseArgs(argv) {
  const opts = { ...DEFAULTS };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => {
      const v = argv[++i];
      if (v == null) throw new Error(`missing value for ${a}`);
      return v;
    };
    const num = () => {
      const n = Number(val());
      if (!Number.isFinite(n) || n < 0) throw new Error(`${a} must be a non-negative number`);
      return n;
    };
    if (a === '--help' || a === '-h') opts.help = true;
    else if (a === '--cmd') opts.cmd = val();
    else if (a === '--base-url') opts.baseUrl = val().replace(/\/+$/, '');
    else if (a === '--port') opts.port = num();
    else if (a === '--data-dir') opts.dataDir = path.resolve(val());
    else if (a === '--cwd') opts.cwd = path.resolve(val());
    else if (a === '--iterations') opts.iterations = Math.max(1, Math.floor(num()));
    else if (a === '--warmup') opts.warmup = Math.floor(num());
    else if (a === '--label') opts.label = val();
    else if (a === '--out-dir') opts.outDir = path.resolve(val());
    else if (a === '--timeout-ms') opts.timeoutMs = num();
    else if (a === '--start-timeout-ms') opts.startTimeoutMs = num();
    else if (a === '--layout-timeout-ms') opts.layoutTimeoutMs = num();
    else if (a === '--settle-ms') opts.settleMs = num();
    else if (a === '--no-embed') opts.noEmbed = true;
    else if (a === '--shell') opts.shell = true;
    else if (a === '--env') {
      const kv = val();
      const eq = kv.indexOf('=');
      if (eq < 1) throw new Error('--env must be KEY=VALUE');
      opts.env.push([kv.slice(0, eq), kv.slice(eq + 1)]);
    } else throw new Error(`unknown option: ${a}`);
  }
  return opts;
}

// Windows-friendly tokenizer: whitespace splits, single/double quotes group,
// backslashes are left alone (C:\path must survive).
function splitCommand(cmd) {
  const out = [];
  let cur = '';
  let quote = null;
  let has = false;
  for (const c of String(cmd)) {
    if (quote) {
      if (c === quote) quote = null;
      else {
        cur += c;
        has = true;
      }
    } else if (c === '"' || c === "'") {
      quote = c;
      has = true;
    } else if (/\s/.test(c)) {
      if (has || cur) {
        out.push(cur);
        cur = '';
        has = false;
      }
    } else {
      cur += c;
      has = true;
    }
  }
  if (has || cur) out.push(cur);
  return out;
}

function defaultLabel(opts) {
  if (opts.baseUrl) return 'external';
  const parts = splitCommand(opts.cmd);
  const base = path.basename(parts[0] || 'server');
  const name = base.replace(/\.(exe|cmd|bat|js|mjs)$/i, '');
  if (name === 'node') {
    const script = (parts[1] || '').split(/[\\/]/).pop() || 'node';
    return script.replace(/\.(js|mjs)$/i, '') || 'node';
  }
  return name || 'server';
}

function safeLabel(s) {
  return String(s).replace(/[^a-zA-Z0-9._-]+/g, '-').replace(/^-+|-+$/g, '') || 'run';
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function round(n, digits = 2) {
  if (n == null || !Number.isFinite(n)) return null;
  const f = 10 ** digits;
  return Math.round(n * f) / f;
}

function percentile(values, p) {
  if (!values.length) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function median(values) {
  return percentile(values, 50);
}

function tail(s, max = 4000) {
  return s.length > max ? s.slice(s.length - max) : s;
}

async function request(baseUrl, pathname, timeoutMs) {
  const t0 = performance.now();
  const res = await fetch(baseUrl + pathname, {
    headers: authHeaders({ Accept: 'application/json' }),
    signal: AbortSignal.timeout(timeoutMs),
  });
  const buf = Buffer.from(await res.arrayBuffer());
  const ms = performance.now() - t0;
  let json = null;
  try {
    json = JSON.parse(buf.toString('utf8'));
  } catch {
    json = null;
  }
  return { ms, status: res.status, bytes: buf.length, json };
}

async function probeHealth(baseUrl, timeoutMs = 1000) {
  try {
    const res = await fetch(baseUrl + '/api/health', {
      headers: authHeaders(),
      signal: AbortSignal.timeout(timeoutMs),
    });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  }
}

function readRssKb(pid) {
  if (!pid) return null;
  try {
    if (IS_WIN) {
      const out = execFileSync('tasklist', ['/FI', `PID eq ${pid}`, '/FO', 'CSV', '/NH'], {
        encoding: 'utf8',
        timeout: 5000,
        windowsHide: true,
      }).trim();
      if (!out || /No tasks are running/i.test(out)) return null;
      const fields = out.split('","');
      const mem = fields[fields.length - 1].replace(/"/g, '');
      const digits = mem.replace(/[^\d]/g, '');
      return digits ? Number(digits) : null;
    }
    const out = execFileSync('ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8', timeout: 5000 }).trim();
    return out ? Number(out) : null;
  } catch {
    return null;
  }
}

function killChild(child) {
  if (!child || child.exitCode != null) return;
  try {
    if (IS_WIN) {
      execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', timeout: 10000 });
    } else {
      child.kill('SIGTERM');
    }
  } catch {
    try {
      child.kill('SIGKILL');
    } catch {
      /* already gone */
    }
  }
}

function summarize(name, latencies, byteSizes, statuses, errors) {
  return {
    endpoint: name,
    n: latencies.length,
    errors,
    p50Ms: round(percentile(latencies, 50)),
    p95Ms: round(percentile(latencies, 95)),
    minMs: round(latencies.length ? Math.min(...latencies) : null),
    maxMs: round(latencies.length ? Math.max(...latencies) : null),
    bytesP50: byteSizes.length ? percentile(byteSizes, 50) : null,
    statuses: [...new Set(statuses)].sort(),
  };
}

async function main() {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (err) {
    console.error(`error: ${err.message}\n`);
    console.error(usage());
    process.exit(2);
  }
  if (opts.help) {
    process.stdout.write(usage());
    return;
  }

  let baseUrl = opts.baseUrl;
  const spawnMode = !baseUrl;
  let port = opts.port;
  if (!baseUrl) {
    if (port == null) port = Number(process.env.MEMHUB_PORT || 4777);
    if (!Number.isInteger(port) || port <= 0 || port > 65535) throw new Error(`invalid port: ${port}`);
    baseUrl = `http://127.0.0.1:${port}`;
  } else {
    try {
      port = Number(new URL(baseUrl).port) || (baseUrl.startsWith('https:') ? 443 : 80);
    } catch {
      throw new Error(`invalid --base-url: ${opts.baseUrl}`);
    }
  }

  const label = safeLabel(opts.label || defaultLabel(opts));
  fs.mkdirSync(opts.outDir, { recursive: true });
  const jsonFile = path.join(opts.outDir, `${label}.json`);
  const mdFile = path.join(opts.outDir, `${label}.md`);
  const logFile = path.join(opts.outDir, `${label}.server.log`);

  let child = null;
  let outLog = '';
  let errLog = '';
  let exited = null;

  const cleanup = () => {
    if (child) killChild(child);
  };
  process.on('SIGINT', () => {
    cleanup();
    process.exit(130);
  });
  process.on('SIGTERM', () => {
    cleanup();
    process.exit(143);
  });

  const tasksFile = path.join(HERE, 'tasks.json');
  let tasks = [];
  if (fs.existsSync(tasksFile)) {
    try {
      tasks = JSON.parse(fs.readFileSync(tasksFile, 'utf8'));
    } catch {
      tasks = [];
    }
  }
  const benchQuery = (Array.isArray(tasks) && tasks[0] && tasks[0].q) || 'auth token refresh';

  try {
    let coldStartMs = null;
    let health = null;

    if (!spawnMode) {
      health = await probeHealth(baseUrl, 3000);
      if (!health) throw new Error(`no healthy /api/health at ${baseUrl}`);
      console.log(`[bench] external server ${baseUrl} (${health.counts ? `${health.counts.nodes} nodes` : 'counts unknown'})`);
    } else {
      const existing = await probeHealth(baseUrl, 700);
      if (existing) {
        throw new Error(`${baseUrl}/api/health already answers. Stop it or pass --port <free-port>.`);
      }
      if (opts.dataDir && !fs.existsSync(opts.dataDir)) {
        console.warn(`[bench] warning: --data-dir does not exist yet: ${opts.dataDir}`);
      }

      const parts = splitCommand(opts.cmd);
      if (!parts.length) throw new Error('empty --cmd');
      const env = { ...process.env, MEMHUB_PORT: String(port) };
      if (opts.dataDir) env.MEMHUB_DATA = opts.dataDir;
      if (opts.noEmbed) env.MEMHUB_NO_EMBED = '1';
      if (!env.MEMHUB_TOKEN) {
        env.MEMHUB_TOKEN = 'bench-' + crypto.randomBytes(24).toString('hex');
        process.env.MEMHUB_TOKEN = env.MEMHUB_TOKEN;
      }
      for (const [k, v] of opts.env) env[k] = v;

      const spawnOpts = {
        cwd: opts.cwd,
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      };
      const t0 = performance.now();
      if (opts.shell) {
        child = spawn(opts.cmd, { ...spawnOpts, shell: true });
      } else {
        child = spawn(parts[0], parts.slice(1), spawnOpts);
      }
      child.stdout.on('data', (d) => {
        outLog = tail(outLog + String(d));
      });
      child.stderr.on('data', (d) => {
        errLog = tail(errLog + String(d));
      });
      child.once('exit', (code, signal) => {
        exited = { code, signal };
      });
      child.once('error', (err) => {
        exited = { error: err.message };
      });

      const deadline = Date.now() + opts.startTimeoutMs;
      while (Date.now() < deadline) {
        if (exited && exited.error) throw new Error(`spawn failed: ${exited.error}`);
        if (exited && exited.code != null) {
          throw new Error(`server exited before health (code ${exited.code}${exited.signal ? `, ${exited.signal}` : ''})\n${tail(errLog, 2000)}`);
        }
        health = await probeHealth(baseUrl, 1000);
        if (health) break;
        await sleep(75);
      }
      if (!health) {
        throw new Error(`server did not become healthy in ${opts.startTimeoutMs} ms\n${tail(errLog, 2000)}`);
      }
      coldStartMs = performance.now() - t0;
      console.log(`[bench] cold start ${coldStartMs.toFixed(0)} ms -> ${baseUrl} (pid ${child.pid})`);
    }

    if (opts.settleMs) await sleep(opts.settleMs);

    const rssSamples = [];
    const sampleRss = () => {
      if (!child) return;
      const kb = readRssKb(child.pid);
      if (kb != null) rssSamples.push(kb);
    };
    sampleRss();

    const results = [];
    const doMeasure = async (name, pathnameFn) => {
      for (let i = 0; i < opts.warmup; i++) {
        try {
          await request(baseUrl, pathnameFn(), opts.timeoutMs);
        } catch {
          /* warmup failures are reported by the measured pass */
        }
      }
      const lat = [];
      const bytes = [];
      const statuses = [];
      let errors = 0;
      for (let i = 0; i < opts.iterations; i++) {
        try {
          const r = await request(baseUrl, pathnameFn(), opts.timeoutMs);
          lat.push(r.ms);
          bytes.push(r.bytes);
          statuses.push(r.status);
        } catch {
          errors++;
        }
      }
      sampleRss();
      const row = summarize(name, lat, bytes, statuses, errors);
      results.push(row);
      console.log(
        `[bench] ${name.padEnd(38)} p50 ${row.p50Ms ?? '-'} ms  p95 ${row.p95Ms ?? '-'} ms  ${row.bytesP50 ?? '-'} B` +
          (errors ? `  errors ${errors}` : ''),
      );
      return row;
    };

    // ---- health ----
    await doMeasure('GET /api/health', () => '/api/health');
    await doMeasure(`GET /api/search?q=${benchQuery}`, () => `/api/search?q=${encodeURIComponent(benchQuery)}&limit=10`);
    await doMeasure(
      `GET /api/recall?q=${benchQuery}&budget=1200`,
      () => `/api/recall?q=${encodeURIComponent(benchQuery)}&limit=10&budget=1200`,
    );

    // ---- query/neighborhood ----
    let targetId = null;
    try {
      const r = await request(baseUrl, `/api/search?q=${encodeURIComponent(benchQuery)}&limit=5`, opts.timeoutMs);
      targetId = r.json && r.json.results && r.json.results[0] && r.json.results[0].id;
      if (!targetId) {
        const r2 = await request(baseUrl, `/api/search?q=${encodeURIComponent('token refresh')}&limit=5`, opts.timeoutMs);
        targetId = r2.json && r2.json.results && r2.json.results[0] && r2.json.results[0].id;
      }
      if (!targetId) {
        const g = await request(baseUrl, '/api/graph', opts.timeoutMs);
        const arr = g.json && Array.isArray(g.json.nodes) ? g.json.nodes : g.json && g.json.nodes ? Object.values(g.json.nodes) : [];
        targetId = arr[0] && arr[0].id;
      }
    } catch {
      targetId = null;
    }
    if (targetId) {
      const qPath = `/api/query/${encodeURIComponent(targetId)}?hops=2`;
      await doMeasure(`GET /api/query/:id?hops=2`, () => qPath);
    } else {
      results.push({
        endpoint: 'GET /api/query/:id?hops=2',
        n: 0,
        errors: 0,
        p50Ms: null,
        p95Ms: null,
        minMs: null,
        maxMs: null,
        bytesP50: null,
        statuses: [],
        note: 'skipped: no node id found via /api/search',
      });
      console.log('[bench] GET /api/query/:id?hops=2           skipped: no node id');
    }

    // ---- graph: cold + unchanged rev poll ----
    {
      const t0 = performance.now();
      let g = null;
      let coldErr = null;
      try {
        g = await request(baseUrl, '/api/graph', opts.timeoutMs);
      } catch (err) {
        coldErr = String(err && err.message ? err.message : err);
      }
      const ms = performance.now() - t0;
      sampleRss();
      results.push({
        endpoint: 'GET /api/graph (cold)',
        n: g ? 1 : 0,
        errors: g ? 0 : 1,
        p50Ms: round(ms),
        p95Ms: round(ms),
        minMs: round(ms),
        maxMs: round(ms),
        bytesP50: g ? g.bytes : null,
        statuses: g ? [g.status] : [],
        note: coldErr || undefined,
      });
      console.log(`[bench] GET /api/graph (cold)                   ${round(ms)} ms  ${g ? g.bytes : 0} B`);
      const rev = g && g.json ? g.json.rev : null;
      if (rev != null) {
        await doMeasure('GET /api/graph?rev={rev} (unchanged)', () => `/api/graph?rev=${encodeURIComponent(String(rev))}`);
      } else {
        results.push({
          endpoint: 'GET /api/graph?rev={rev} (unchanged)',
          n: 0,
          errors: 0,
          p50Ms: null,
          p95Ms: null,
          minMs: null,
          maxMs: null,
          bytesP50: null,
          statuses: [],
          note: 'skipped: no rev in /api/graph response',
        });
      }
    }

    // ---- layout: cold trigger, wait for async compute, then cached ----
    let layoutReadyMs = null;
    {
      const t0 = performance.now();
      let cold = null;
      let coldErr = null;
      try {
        cold = await request(baseUrl, '/api/layout', opts.timeoutMs);
      } catch (err) {
        coldErr = String(err && err.message ? err.message : err);
      }
      const ms = performance.now() - t0;
      const coldStatus = cold && cold.json ? cold.json.status : null;
      results.push({
        endpoint: 'GET /api/layout (cold)',
        n: cold ? 1 : 0,
        errors: cold ? 0 : 1,
        p50Ms: round(ms),
        p95Ms: round(ms),
        minMs: round(ms),
        maxMs: round(ms),
        bytesP50: cold ? cold.bytes : null,
        statuses: cold ? [cold.status] : [],
        note: coldErr || (coldStatus ? `status=${coldStatus}` : undefined),
      });
      console.log(`[bench] GET /api/layout (cold)                 ${round(ms)} ms  ${cold ? cold.bytes : 0} B  status=${coldStatus}`);

      let ready = coldStatus === 'ready';
      const waitStart = performance.now();
      const deadline = Date.now() + opts.layoutTimeoutMs;
      while (!ready && Date.now() < deadline) {
        await sleep(250);
        try {
          const r = await request(baseUrl, '/api/layout', opts.timeoutMs);
          if (r.json && r.json.status === 'ready') {
            ready = true;
            layoutReadyMs = performance.now() - waitStart;
          }
        } catch {
          /* poll again until the deadline */
        }
      }
      if (layoutReadyMs != null) {
        console.log(`[bench] layout ready after ${layoutReadyMs.toFixed(0)} ms (async compute)`);
      }
      sampleRss();
      if (ready) {
        await doMeasure('GET /api/layout (cached)', () => '/api/layout');
      } else {
        results.push({
          endpoint: 'GET /api/layout (cached)',
          n: 0,
          errors: 0,
          p50Ms: null,
          p95Ms: null,
          minMs: null,
          maxMs: null,
          bytesP50: null,
          statuses: [],
          note: `skipped: layout not ready after ${opts.layoutTimeoutMs} ms`,
        });
      }
    }

    sampleRss();
    const rss = rssSamples.length
      ? { medianKb: median(rssSamples), maxKb: Math.max(...rssSamples), samples: rssSamples.length }
      : null;

    const payload = {
      schema: 'memhub-bench/1',
      generatedAt: new Date().toISOString(),
      label,
      mode: opts.baseUrl ? 'external' : 'spawn',
      cmd: opts.baseUrl ? null : opts.cmd,
      baseUrl,
      port,
      cwd: opts.baseUrl ? null : opts.cwd,
      dataDir: opts.dataDir,
      noEmbed: opts.noEmbed,
      shell: opts.shell,
      extraEnv: Object.fromEntries(opts.env),
      node: process.version,
      platform: `${process.platform} ${process.arch}`,
      iterations: opts.iterations,
      warmup: opts.warmup,
      coldStartMs: round(coldStartMs),
      layoutReadyMs: round(layoutReadyMs),
      health,
      counts: health && health.counts ? health.counts : null,
      rssKb: rss,
      results,
    };

    fs.writeFileSync(jsonFile, JSON.stringify(payload, null, 2));
    if (outLog || errLog) fs.writeFileSync(logFile, `--- stdout ---\n${outLog}\n--- stderr ---\n${errLog}\n`);

    const md = renderMarkdown(payload);
    fs.writeFileSync(mdFile, md);
    process.stdout.write('\n' + md + '\n');
    console.log(`[bench] wrote ${path.relative(process.cwd(), jsonFile)} and ${path.relative(process.cwd(), mdFile)}`);
  } finally {
    cleanup();
  }
}

function renderMarkdown(p) {
  const lines = [];
  lines.push(`# memHub benchmark — ${p.label}`);
  lines.push('');
  lines.push(`- Generated: ${p.generatedAt}`);
  lines.push(`- Mode: ${p.mode}${p.cmd ? ` (\`${p.cmd}\`)` : ''}`);
  lines.push(`- Base URL: ${p.baseUrl}`);
  lines.push(`- Node: ${p.node} — ${p.platform}`);
  lines.push(`- Iterations: ${p.iterations} measured + ${p.warmup} warmup per endpoint`);
  if (p.coldStartMs != null) lines.push(`- Cold start (spawn -> /api/health 200): **${p.coldStartMs} ms**`);
  if (p.layoutReadyMs != null) lines.push(`- Async layout ready after: ${p.layoutReadyMs} ms`);
  if (p.counts) {
    lines.push(
      `- Store: ${p.counts.nodes} nodes, ${p.counts.edges} edges, ${p.counts.notes} notes, ${p.counts.sessions} sessions`,
    );
  }
  if (p.dataDir) lines.push(`- MEMHUB_DATA: \`${p.dataDir}\``);
  if (p.noEmbed) lines.push('- MEMHUB_NO_EMBED=1 (token-only recall)');
  if (p.extraEnv && Object.keys(p.extraEnv).length) {
    lines.push(`- Extra env: ${Object.entries(p.extraEnv).map(([k, v]) => `\`${k}=${v}\``).join(', ')}`);
  }
  lines.push('');
  lines.push('| Endpoint | n | p50 ms | p95 ms | min ms | max ms | payload bytes (p50) |');
  lines.push('| --- | ---: | ---: | ---: | ---: | ---: | ---: |');
  const fmt = (v) => (v == null ? '—' : String(v));
  for (const r of p.results) {
    lines.push(
      `| ${r.endpoint.replace(/\|/g, '\\|')} | ${r.n} | ${fmt(r.p50Ms)} | ${fmt(r.p95Ms)} | ${fmt(r.minMs)} | ${fmt(r.maxMs)} | ${fmt(r.bytesP50)} |`,
    );
  }
  lines.push('');
  if (p.rssKb) {
    lines.push(`Child RSS: median ${p.rssKb.medianKb} KB, max ${p.rssKb.maxKb} KB (${p.rssKb.samples} samples).`);
    lines.push('');
  } else {
    lines.push('Child RSS: not measured (external server).');
    lines.push('');
  }
  const notes = p.results.filter((r) => r.note || r.errors);
  if (notes.length) {
    lines.push('Notes:');
    for (const r of notes) lines.push(`- ${r.endpoint}: ${r.note || ''}${r.errors ? ` (errors: ${r.errors})` : ''}`);
    lines.push('');
  }
  lines.push('Payload bytes are raw HTTP response bodies. p50/p95 use nearest-rank on the measured iterations.');
  return lines.join('\n') + '\n';
}

main().catch((err) => {
  console.error(`[bench] failed: ${err && err.stack ? err.stack : err}`);
  process.exit(1);
});
