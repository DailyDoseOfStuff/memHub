'use strict';
// Cross-engine layout parity: the JS reference and the Rust port must produce
// the same hash, union graph and coordinates for the same store.
//
//   node tools/parity.js            # uses rust/target/release/memhubd[.exe]
//   MEMHUB_BIN=/path/to/memhubd node tools/parity.js
//
// Exit 0 = bit-identical, 1 = drift, 2 = Rust binary missing (skipped).
// Kept out of test.js because it needs a built release binary and two servers.

const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawn } = require('child_process');

const TOKEN = 'parity-token-0123456789abcdef0123456789abcdef';
const ROOT = path.join(__dirname, '..');
const DIM = 384;
const N = 120;

// Deterministic store: three embedding clusters (exercises mutual-kNN), real
// project edges (exercises galaxies), cross-galaxy edges, one note.
function mulberry32(a) {
  return function () {
    a |= 0; a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function makeStore() {
  const rnd = mulberry32(42);
  const nodes = {}, edges = [], notes = {};
  const centers = [];
  for (let c = 0; c < 3; c++) centers.push(Array.from({ length: DIM }, () => rnd() * 2 - 1));
  for (let i = 0; i < N; i++) {
    const group = i % 3;
    const id = i < 3 ? `project:p${i}` : `concept:n${i}`;
    const v = centers[group].map((x) => x + (rnd() * 2 - 1) * 0.6);
    const norm = Math.sqrt(v.reduce((s, x) => s + x * x, 0));
    nodes[id] = {
      id, type: i < 3 ? 'project' : i % 2 ? 'file' : 'concept', label: `Node ${i}`,
      meta: {}, createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
      embedding: {
        model: 'synthetic', dim: DIM, v: v.map((x) => x / norm), at: 1,
        hash: `h${i % 7}`, stale: false,
      },
    };
  }
  for (let i = 3; i < N; i++) {
    const p = `project:p${i % 3}`;
    edges.push({ id: `e:${p}:concept:n${i}`, source: p, target: `concept:n${i}`, type: 'related', weight: 1, meta: {}, createdAt: '2026-01-01T00:00:00.000Z' });
  }
  for (let i = 3; i + 3 < N; i += 9) {
    edges.push({ id: `e:cross:${i}`, source: `concept:n${i}`, target: `concept:n${i + 3}`, type: 'related', weight: 2, meta: {}, createdAt: '2026-01-01T00:00:00.000Z' });
  }
  notes['note:1'] = {
    id: 'note:1', parent: 'concept:n3', text: 'layout parity probe', tags: ['test'], model: 'probe',
    session: null, createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  };
  return {
    version: 1, nodes, edges, notes, sessions: {}, log: [],
    tokens: { all: { calls: 0, used: 0, saved: 0 }, sessions: {} },
  };
}

function rustBinary() {
  if (process.env.MEMHUB_BIN) return process.env.MEMHUB_BIN;
  const exe = process.platform === 'win32' ? 'memhubd.exe' : 'memhubd';
  return path.join(ROOT, 'rust', 'target', 'release', exe);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function getJson(url) {
  const res = await fetch(url, { headers: { 'X-MemHub-Token': TOKEN } });
  if (!res.ok) throw new Error(`${url} -> ${res.status}`);
  return res.json();
}

async function waitHealthy(port) {
  for (let i = 0; i < 120; i++) {
    try {
      await getJson(`http://127.0.0.1:${port}/api/health`);
      return;
    } catch {
      await sleep(250);
    }
  }
  throw new Error(`server on ${port} did not become healthy`);
}

async function waitLayout(port) {
  let last = null;
  for (let i = 0; i < 240; i++) {
    last = await getJson(`http://127.0.0.1:${port}/api/layout`);
    if (last.status === 'ready') return last;
    await sleep(250);
  }
  throw new Error(`layout on ${port} not ready (last status: ${last && last.status})`);
}

async function main() {
  const rust = rustBinary();
  if (!fs.existsSync(rust)) {
    console.error(`[parity] skipped: Rust binary not found at ${rust} (cargo build --release --manifest-path rust/Cargo.toml)`);
    process.exit(2);
  }

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'memhub-parity-'));
  const store = makeStore();
  const jsDir = path.join(tmp, 'js');
  const rustDir = path.join(tmp, 'rust');
  fs.mkdirSync(jsDir, { recursive: true });
  fs.mkdirSync(path.join(rustDir, 'graphs', 'default'), { recursive: true });
  fs.writeFileSync(path.join(jsDir, 'store.json'), JSON.stringify(store));
  fs.writeFileSync(path.join(rustDir, 'graphs', 'default', 'store.json'), JSON.stringify(store));
  fs.writeFileSync(path.join(rustDir, 'graphs.json'), JSON.stringify({ graphs: { default: {} } }));

  const basePort = Number(process.env.MEMHUB_PARITY_PORT || 4891) | 0;
  const jsPort = basePort, rustPort = basePort + 1;
  const children = [];
  const logs = [];
  const start = (cmd, args, env) => {
    const child = spawn(cmd, args, { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    let log = '';
    child.stdout.on('data', (d) => (log += d));
    child.stderr.on('data', (d) => (log += d));
    children.push(child);
    logs.push(log);
    return child;
  };

  let code = 0;
  try {
    start(process.execPath, [path.join(ROOT, 'server', 'src', 'index.js')], {
      MEMHUB_DATA: jsDir, MEMHUB_PORT: String(jsPort), MEMHUB_ENGINE: 'node', MEMHUB_NO_EMBED: '1', MEMHUB_TOKEN: TOKEN,
    });
    start(rust, ['serve', '--data', rustDir, '--port', String(rustPort)], { MEMHUB_GRAPH: 'default', MEMHUB_TOKEN: TOKEN });

    await Promise.all([waitHealthy(jsPort), waitHealthy(rustPort)]);
    const [a, b] = await Promise.all([waitLayout(jsPort), waitLayout(rustPort)]);

    const problems = [];
    if (a.hash !== b.hash) problems.push(`hash js=${a.hash} rust=${b.hash}`);
    const ids = Object.keys(a.positions || {}).sort();
    const rustIds = Object.keys(b.positions || {}).sort();
    if (JSON.stringify(ids) !== JSON.stringify(rustIds)) problems.push('node id sets differ');
    let moved = 0;
    for (const id of ids) {
      const p = a.positions[id], q = b.positions[id];
      if (!q || p[0] !== q[0] || p[1] !== q[1] || p[2] !== q[2]) moved++;
    }
    if (moved) problems.push(`${moved}/${ids.length} positions differ`);
    const jsLinks = JSON.stringify(a.links || []);
    const rustLinks = JSON.stringify(b.links || []);
    if (jsLinks !== rustLinks) problems.push(`links differ (js ${(a.links || []).length}, rust ${(b.links || []).length})`);

    if (problems.length) {
      console.error('[parity] FAIL\n  ' + problems.join('\n  '));
      code = 1;
    } else {
      console.log(`[parity] ok: hash ${a.hash}, ${ids.length} positions, ${(a.links || []).length} links, bit-identical`);
    }
  } catch (err) {
    console.error(`[parity] FAIL: ${err && err.message ? err.message : err}`);
    logs.forEach((log, i) => log && console.error(`[parity] server ${i} log:\n${log.slice(-1200)}`));
    code = 1;
  } finally {
    for (const child of children) {
      try { child.kill(); } catch { /* already gone */ }
    }
    try { fs.rmSync(tmp, { recursive: true, force: true }); } catch { /* windows lock */ }
  }
  process.exit(code);
}

main();
