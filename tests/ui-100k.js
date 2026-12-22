'use strict';
// Math-verified end-to-end tests for:
//   1. Hierarchical node sizing & 4-tier progressive LOD (graph3d.js & graph2d.js)
//   2. 100,000-node SpatialGrid3D / SpatialGrid2D / ClusterGrid2D exactness & speed
//   3. Live Rust binary protocols (MHG1 / MHL1) decoded by real web/app.js decoders
//   4. Native Rust analysis/export HTTP routes (zero 501s)
//   5. Global token savings conservation across recall, terminal exec/compact, CLI, MCP, and HTTP

const assert = require('assert');
const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const http = require('http');
const net = require('net');
const os = require('os');
const path = require('path');

const ROOT = path.join(__dirname, '..');
const BIN = path.join(ROOT, 'rust', 'target', 'release', process.platform === 'win32' ? 'memhubd.exe' : 'memhubd');

const g3d = require(path.join(ROOT, 'web', 'graph3d.js'));
const g2d = require(path.join(ROOT, 'web', 'graph2d.js'));
const app = require(path.join(ROOT, 'web', 'app.js'));

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
    srv.on('error', reject);
  });
}

const TOKEN = 'ui100k-token-0123456789abcdef0123456789abcdef';

function req(port, method, urlPath, body) {
  return new Promise((resolve, reject) => {
    const payload = body !== undefined ? Buffer.from(JSON.stringify(body)) : null;
    const headers = { 'X-MemHub-Token': TOKEN };
    if (payload) Object.assign(headers, { 'Content-Type': 'application/json', 'Content-Length': payload.length });
    const r = http.request({ host: '127.0.0.1', port, path: urlPath, method, headers }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => resolve({
        status: res.statusCode,
        headers: res.headers,
        buf: Buffer.concat(chunks),
      }));
    });
    r.on('error', reject);
    if (payload) r.write(payload);
    r.end();
  });
}

async function reqJson(port, method, urlPath, body) {
  const r = await req(port, method, urlPath, body);
  return { status: r.status, headers: r.headers, data: JSON.parse(r.buf.toString('utf8')) };
}

async function waitForHealth(port, timeoutMs = 10000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const r = await reqJson(port, 'GET', '/api/health');
      if (r.status === 200 && r.data.ok) return;
    } catch { /* retrying */ }
    await new Promise((r) => setTimeout(r, 80));
  }
  throw new Error(`memhubd did not become healthy on port ${port}`);
}

function assertLedgerConservation(ledger, label) {
  const all = ledger.all;
  assert.strictEqual(all.used + all.saved, all.raw, `${label}: all.used + all.saved !== all.raw`);

  const sumMap = (obj) => {
    const acc = { calls: 0, used: 0, saved: 0, raw: 0 };
    for (const v of Object.values(obj || {})) {
      acc.calls += v.calls;
      acc.used += v.used;
      acc.saved += v.saved;
      acc.raw += v.raw;
    }
    return acc;
  };

  for (const [name, m] of [['bySource', ledger.bySource], ['byGraph', ledger.byGraph], ['sessions', ledger.sessions]]) {
    const s = sumMap(m);
    assert.strictEqual(s.calls, all.calls, `${label}: ${name}.calls (${s.calls}) !== all.calls (${all.calls})`);
    assert.strictEqual(s.used, all.used, `${label}: ${name}.used (${s.used}) !== all.used (${all.used})`);
    assert.strictEqual(s.saved, all.saved, `${label}: ${name}.saved (${s.saved}) !== all.saved (${all.saved})`);
    assert.strictEqual(s.raw, all.raw, `${label}: ${name}.raw (${s.raw}) !== all.raw (${all.raw})`);
  }

  let agCalls = 0, agUsed = 0, agSaved = 0, agSess = 0;
  for (const v of Object.values(ledger.agents || {})) {
    agCalls += v.calls;
    agUsed += v.used;
    agSaved += v.saved;
    agSess += v.sessions;
  }
  assert.strictEqual(agCalls, all.calls, `${label}: agents.calls mismatch`);
  assert.strictEqual(agUsed, all.used, `${label}: agents.used mismatch`);
  assert.strictEqual(agSaved, all.saved, `${label}: agents.saved mismatch`);
  assert.strictEqual(agSess, Object.keys(ledger.sessions || {}).length, `${label}: agents.sessions mismatch`);

  const summary = app.extractTokenSummary(ledger);
  assert.strictEqual(summary.all.saved, all.saved, `${label}: extractTokenSummary.all.saved mismatch`);
  assert.strictEqual(summary.all.used, all.used, `${label}: extractTokenSummary.all.used mismatch`);
  assert.strictEqual(summary.all.calls, all.calls, `${label}: extractTokenSummary.all.calls mismatch`);
  assert.strictEqual(summary.recall.saved, (ledger.bySource.recall && ledger.bySource.recall.saved) || 0, `${label}: recall.saved mismatch`);
  assert.strictEqual(summary.terminal.saved, (ledger.bySource.terminal && ledger.bySource.terminal.saved) || 0, `${label}: terminal.saved mismatch`);
}

function testSizingAndLod() {
  const types = ['project', 'folder', 'file', 'function', 'variable', 'concept', 'person', 'decision', 'session', 'note'];
  for (const t of types) {
    assert.strictEqual(g3d.nodeTier({ type: t }), g2d.nodeTier({ type: t }), `tier mismatch for ${t}`);
  }
  for (const deg of [0, 1, 10, 100, 10000]) {
    const rProj = g3d.nodeRadius({ type: 'project', _deg: deg });
    const rFold = g3d.nodeRadius({ type: 'folder', _deg: deg });
    const rFile = g3d.nodeRadius({ type: 'file', _deg: deg });
    const rFunc = g3d.nodeRadius({ type: 'function', _deg: deg });
    const rVar = g3d.nodeRadius({ type: 'variable', _deg: deg });
    assert(rProj > rFold && rFold > rFile && rFile > rFunc && rFunc > rVar, `3D hierarchy broken at deg=${deg}: ${[rProj, rFold, rFile, rFunc, rVar]}`);

    assert.strictEqual(rProj, g2d.nodeRadius({ type: 'project', _deg: deg }));
    assert.strictEqual(rFold, g2d.nodeRadius({ type: 'folder', _deg: deg }));
    assert.strictEqual(rFile, g2d.nodeRadius({ type: 'file', _deg: deg }));
    assert.strictEqual(rFunc, g2d.nodeRadius({ type: 'function', _deg: deg }));
    assert.strictEqual(rVar, g2d.nodeRadius({ type: 'variable', _deg: deg }));
  }

  // Strictly worst-case base ordering: smallest project > largest folder, etc.
  assert(g3d.nodeRadius({ type: 'project', _deg: 0 }) > g3d.nodeRadius({ type: 'folder', _deg: 1e9 }));
  assert(g3d.nodeRadius({ type: 'folder', _deg: 0 }) > g3d.nodeRadius({ type: 'file', _deg: 1e9 }));
  assert(g3d.nodeRadius({ type: 'file', _deg: 0 }) > g3d.nodeRadius({ type: 'function', _deg: 1e9 }));
  assert(g3d.nodeRadius({ type: 'function', _deg: 0 }) > g3d.nodeRadius({ type: 'variable', _deg: 1e9 }));

  // 3D progressive zoom-out LOD
  let prev3 = g3d.computeLodState(0, false);
  assert.strictEqual(prev3.maxTier, 3);
  for (const r of [0.2, 0.6, 0.8, 1.0, 1.2, 1.6, 2.0, 2.5, 4.0]) {
    const cur = g3d.computeLodState(r, false);
    assert(cur.t3Scale <= prev3.t3Scale + 1e-12 && cur.t2Scale <= prev3.t2Scale + 1e-12 && cur.t1Scale <= prev3.t1Scale + 1e-12);
    assert(cur.t3Scale <= cur.t2Scale + 1e-12 && cur.t2Scale <= cur.t1Scale + 1e-12);
    prev3 = cur;
  }
  assert.strictEqual(g3d.computeLodState(4.0, false).maxTier, 0);
  assert.strictEqual(g3d.computeLodState(4.0, true).maxTier, 3);

  // 2D progressive zoom-in LOD (higher zoom = more detail)
  assert.strictEqual(g2d.computeLod2D(0.2, false).maxTier, 0);
  assert.strictEqual(g2d.computeLod2D(0.6, false).maxTier, 1);
  assert.strictEqual(g2d.computeLod2D(1.0, false).maxTier, 2);
  assert.strictEqual(g2d.computeLod2D(2.0, false).maxTier, 3);
  assert.strictEqual(g2d.computeLod2D(0.1, true).maxTier, 3);

  console.log('PASS sizing & 4-tier progressive LOD (3D + 2D)');
}

function testSpatialGrids100k() {
  const N = 100000;
  const rng = mulberry32(42);
  const pickData = new Float32Array(N * 4);
  const nodes2d = new Array(N);
  let maxR = 0;

  for (let i = 0; i < N; i++) {
    const x = (rng() - 0.5) * 2000;
    const y = (rng() - 0.5) * 2000;
    const z = (rng() - 0.5) * 2000;
    const r = i % 500 === 0 ? 15 : (i % 20 === 0 ? 6 : 2);
    if (r > maxR) maxR = r;
    const p = i * 4;
    pickData[p] = x;
    pickData[p + 1] = y;
    pickData[p + 2] = z;
    pickData[p + 3] = r;
    nodes2d[i] = { id: i, x, y, _r: r };
  }

  // 3D grid build + 200 ray oracle comparisons
  const grid3 = new g3d.SpatialGrid3D(60);
  let t0 = performance.now();
  grid3.build(pickData, N, maxR);
  const build3Ms = performance.now() - t0;

  t0 = performance.now();
  let hits3 = 0;
  for (let q = 0; q < 200; q++) {
    const target = Math.floor(rng() * N) * 4;
    const ox = (rng() - 0.5) * 3000;
    const oy = (rng() - 0.5) * 3000;
    const oz = 2400;
    const tx = pickData[target] + (rng() - 0.5) * 1.5;
    const ty = pickData[target + 1] + (rng() - 0.5) * 1.5;
    const tz = pickData[target + 2];
    const rx = tx - ox, ry = ty - oy, rz = tz - oz;
    const dLen = Math.hypot(rx, ry, rz);
    const nx = rx / dLen, ny = ry / dLen, nz = rz / dLen;

    const got = grid3.pickRay(ox, oy, oz, nx, ny, nz);
    let bestT = Infinity, expected = -1;
    for (let i = 0; i < N; i++) {
      const p = i * 4;
      const px = pickData[p], py = pickData[p + 1], pz = pickData[p + 2];
      const r = pickData[p + 3] * 1.25;
      const vx = px - ox, vy = py - oy, vz = pz - oz;
      const t = vx * nx + vy * ny + vz * nz;
      if (t > 0 && t < bestT) {
        const ex = ox + nx * t - px, ey = oy + ny * t - py, ez = oz + nz * t - pz;
        if (ex * ex + ey * ey + ez * ez <= r * r) {
          bestT = t;
          expected = i;
        }
      }
    }
    assert.strictEqual(got, expected, `SpatialGrid3D ray ${q}: got ${got}, expected ${expected}`);
    if (got >= 0) hits3++;
  }
  const pick3Ms = performance.now() - t0;
  assert(hits3 > 100, `expected >100 ray hits, got ${hits3}`);

  // 2D grid build + 200 pick oracle comparisons
  const grid2 = new g2d.SpatialGrid2D(120);
  t0 = performance.now();
  grid2.build(nodes2d);
  const build2Ms = performance.now() - t0;

  let hits2 = 0;
  for (let q = 0; q < 200; q++) {
    const pickIdx = Math.floor(rng() * N);
    const wx = nodes2d[pickIdx].x + (rng() - 0.5) * 4;
    const wy = nodes2d[pickIdx].y + (rng() - 0.5) * 4;
    const pad = 4;
    const got = grid2.pick(wx, wy, pad);
    let expected = null, bestD2 = Infinity;
    for (let i = 0; i < N; i++) {
      const n = nodes2d[i];
      const r = n._r + pad;
      const dx = n.x - wx, dy = n.y - wy;
      const d2 = dx * dx + dy * dy;
      if (d2 <= r * r && d2 < bestD2) {
        bestD2 = d2;
        expected = n;
      }
    }
    assert.strictEqual(got ? got.id : null, expected ? expected.id : null, `SpatialGrid2D pick ${q} mismatch`);
    if (got) hits2++;
  }
  assert(hits2 > 100, `expected >100 2D hits, got ${hits2}`);

  // ClusterGrid2D non-overlapping circle packing check
  const cgrid = new g2d.ClusterGrid2D(256);
  const placed = [];
  for (let k = 0; k < 200; k++) {
    const rad = 40 + (k % 7) * 18;
    let cx = 0, cy = 0;
    let found = false;
    for (let step = 0; step < 4000; step++) {
      const ang = step * 0.5;
      const dist = step * 6;
      const tx = Math.cos(ang) * dist;
      const ty = Math.sin(ang) * dist;
      if (!cgrid.collides(tx, ty, rad, 10)) {
        cx = tx; cy = ty; found = true; break;
      }
    }
    assert(found, `failed to place cluster ${k}`);
    const cl = { cx, cy, radius: rad };
    cgrid.insert(cl);
    placed.push(cl);
  }
  for (let i = 0; i < placed.length; i++) {
    for (let j = i + 1; j < placed.length; j++) {
      const d = Math.hypot(placed[i].cx - placed[j].cx, placed[i].cy - placed[j].cy);
      assert(d >= placed[i].radius + placed[j].radius + 10 - 1e-6, `cluster overlap ${i} vs ${j}: d=${d}`);
    }
  }

  console.log(`PASS 100k spatial grids: 3D build=${build3Ms.toFixed(1)}ms (hits=${hits3}/200), 2D build=${build2Ms.toFixed(1)}ms (hits=${hits2}/200), ClusterGrid2D 200 clusters 0 overlaps`);
}

async function testLiveServerBinaryAndLedger() {
  assert(fs.existsSync(BIN), `release binary missing: ${BIN}`);
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'memhub-ui100k-'));
  const port = await freePort();
  const proc = spawn(BIN, ['serve', '--port', String(port), '--data', dataDir], {
    env: { ...process.env, MEMHUB_TOKEN: TOKEN, MEMHUB_ALLOW_EXEC: '1' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  proc.stderr.on('data', (d) => { stderr += d.toString(); });

  try {
    await waitForHealth(port);

    // Seed two isolated graphs including folder, project, file, function, variable
    const pNode = await reqJson(port, 'POST', '/api/node?graph=alpha', { type: 'project', label: 'alpha', meta: { desc: 'Alpha root project' } });
    const fDir = await reqJson(port, 'POST', '/api/node?graph=alpha', { type: 'folder', label: 'src', meta: { project: 'alpha', desc: 'Source folder' } });
    const fFile = await reqJson(port, 'POST', '/api/node?graph=alpha', { type: 'file', label: 'src/auth.rs', meta: { project: 'alpha', desc: 'Auth token refresh logic' } });
    const fnNode = await reqJson(port, 'POST', '/api/node?graph=alpha', { type: 'function', label: 'refreshToken', meta: { project: 'alpha', file: 'src/auth.rs', desc: 'Rotates refresh tokens' } });
    const varNode = await reqJson(port, 'POST', '/api/node?graph=alpha', { type: 'variable', label: 'TOKEN_TTL', meta: { project: 'alpha', file: 'src/auth.rs', desc: 'Expiry seconds' } });
    assert.strictEqual(pNode.status, 200);
    assert.strictEqual(fDir.status, 200);

    await reqJson(port, 'POST', '/api/edge?graph=alpha', { source: pNode.data.node.id, target: fDir.data.node.id, type: 'contains', weight: 2 });
    await reqJson(port, 'POST', '/api/edge?graph=alpha', { source: fDir.data.node.id, target: fFile.data.node.id, type: 'contains', weight: 1.5 });
    await reqJson(port, 'POST', '/api/edge?graph=alpha', { source: fFile.data.node.id, target: fnNode.data.node.id, type: 'defines', weight: 1 });
    await reqJson(port, 'POST', '/api/edge?graph=alpha', { source: fFile.data.node.id, target: varNode.data.node.id, type: 'defines', weight: 1 });
    await reqJson(port, 'POST', '/api/edge?graph=alpha', { source: fnNode.data.node.id, target: varNode.data.node.id, type: 'used-in', weight: 1 });

    const longNote = 'The auth token refresh path checks expiry, rotates refresh tokens, persists pairs, and emits audit events. '.repeat(35);
    await reqJson(port, 'POST', '/api/notes?graph=alpha', { text: longNote, parent: fFile.data.node.id, tags: ['auth'], model: 'test' });
    await reqJson(port, 'POST', '/api/node?graph=beta', { type: 'concept', label: 'Caching', meta: { desc: 'Isolated beta node' } });

    // 1. Verify /api/graph.bin (MHG1) matches /api/graph 1:1
    const gj = await reqJson(port, 'GET', '/api/graph?graph=alpha');
    const gbRaw = await req(port, 'GET', '/api/graph.bin?graph=alpha');
    assert.strictEqual(gbRaw.status, 200);
    assert(String(gbRaw.headers['content-type']).includes('application/octet-stream'));
    const gbBuf = gbRaw.buf.buffer.slice(gbRaw.buf.byteOffset, gbRaw.buf.byteOffset + gbRaw.buf.byteLength);
    const gb = app.decodeGraphBin(gbBuf);
    assert(gb, 'decodeGraphBin returned null');
    assert.strictEqual(gb.rev, gj.data.rev);
    assert.strictEqual(gb.graph, 'alpha');
    assert.strictEqual(gb.nodes.length, gj.data.nodes.length);
    assert.strictEqual(gb._bin.E, gj.data.edges.length);

    for (let i = 0; i < gj.data.nodes.length; i++) {
      assert.strictEqual(gb.nodes[i].id, gj.data.nodes[i].id);
      assert.strictEqual(gb.nodes[i].label, gj.data.nodes[i].label);
      assert.strictEqual(gb.nodes[i].type, gj.data.nodes[i].type);
      assert.strictEqual(gb.nodes[i]._tier, g3d.nodeTier(gj.data.nodes[i]));
    }
    const gbSame = await reqJson(port, 'GET', `/api/graph.bin?graph=alpha&rev=${gb.rev}`);
    assert.deepStrictEqual(gbSame.data, { unchanged: true, rev: gb.rev });

    // 2. Verify /api/layout.bin (MHL1) matches /api/layout 1:1
    const lj = await reqJson(port, 'GET', '/api/layout?graph=alpha');
    assert.strictEqual(lj.data.status, 'ready');
    const lbRaw = await req(port, 'GET', '/api/layout.bin?graph=alpha');
    assert.strictEqual(lbRaw.status, 200);
    const lbBuf = lbRaw.buf.buffer.slice(lbRaw.buf.byteOffset, lbRaw.buf.byteOffset + lbRaw.buf.byteLength);
    const lb = app.decodeLayoutBin(lbBuf);
    assert(lb, 'decodeLayoutBin returned null');
    assert.strictEqual(lb.status, 'ready');
    assert(lj.data.hash.startsWith(lb.hash), `hash prefix mismatch: ${lb.hash} vs ${lj.data.hash}`);
    assert.strictEqual(lb.N, Object.keys(lj.data.positions).length);
    assert.strictEqual(lb.L, lj.data.links.length);
    for (let i = 0; i < lb.N; i++) {
      const id = lb.nodeIds[i];
      const jp = lj.data.positions[id];
      assert(jp, `missing position for ${id}`);
      for (let c = 0; c < 3; c++) {
        assert(Math.abs(lb.positions[i * 3 + c] - jp[c]) < 1e-4, `pos mismatch on ${id}[${c}]`);
      }
    }
    const lbSame = await reqJson(port, 'GET', `/api/layout.bin?graph=alpha&hash=${encodeURIComponent(lb.hash)}`);
    assert.strictEqual(lbSame.data.unchanged, true);
    const ljSame = await reqJson(port, 'GET', `/api/layout?graph=alpha&hash=${encodeURIComponent(lj.data.hash)}`);
    assert.strictEqual(ljSame.data.unchanged, true);

    // 3. Verify all 9 analysis/export HTTP routes return 200 (zero 501s)
    for (const p of [
      '/api/analyze?graph=alpha',
      '/api/god?graph=alpha',
      '/api/communities?graph=alpha',
      '/api/surprising?graph=alpha',
      '/api/cycles?graph=alpha',
      `/api/path?graph=alpha&from=${encodeURIComponent(pNode.data.node.id)}&to=${encodeURIComponent(varNode.data.node.id)}`,
      `/api/explain?graph=alpha&id=${encodeURIComponent(fFile.data.node.id)}`,
      '/api/scope?graph=alpha&q=auth+token&hops=2',
    ]) {
      const r = await reqJson(port, 'GET', p);
      assert.strictEqual(r.status, 200, `${p} returned ${r.status}`);
    }
    for (const fmt of ['json', 'svg', 'html', 'graphml', 'cypher', 'wiki', 'obsidian']) {
      const r = await req(port, 'GET', `/api/export?graph=alpha&format=${fmt}`);
      assert.strictEqual(r.status, 200, `/api/export?format=${fmt} returned ${r.status}`);
      assert(r.buf.length > 0, `empty export for ${fmt}`);
    }

    // 4. Exercise global token ledger across recall, HTTP exec/compact/record, CLI run/compact, and MCP
    const rec = await reqJson(port, 'GET', '/api/recall?graph=alpha&q=auth+token+refresh&budget=200&session=http-recall&agent=tester');
    assert.strictEqual(rec.status, 200);
    assert(rec.data.tokens.used <= 200);
    assert(rec.data.tokens.saved > 0);

    const ex = await reqJson(port, 'POST', '/api/exec?graph=alpha', {
      command: process.platform === 'win32'
        ? 'node -e "for(let i=0;i<300;i++) console.log(\'ok line \' + i); console.error(\'ERROR: critical boom\');"'
        : 'node -e "for(let i=0;i<300;i++) console.log(\'ok line \' + i); console.error(\'ERROR: critical boom\');"',
      maxTokens: 300,
      session: 'http-exec',
      agent: 'tester',
    });
    assert.strictEqual(ex.status, 200);
    assert(ex.data.output.includes('ERROR: critical boom'), `exec output missing error marker: ${JSON.stringify(ex.data)}`);
    assert(ex.data.stats.savedTokens > 0);

    const rawNoisy = Array.from({ length: 200 }, (_, i) => `test case_${i} ... ok`).join('\n') + '\nerror[E0308]: mismatched types\n';
    const cmp = await reqJson(port, 'POST', '/api/compact?graph=beta', {
      text: rawNoisy,
      command: 'cargo test',
      exitCode: 101,
      maxTokens: 300,
      session: 'http-compact',
      agent: 'beta-agent',
    });
    assert.strictEqual(cmp.status, 200);
    assert(cmp.data.output.includes('error[E0308]: mismatched types'));
    assert(cmp.data.stats.savedTokens > 0);

    // Lenient /api/tokens/record with float, string, whitespace session, and >80-char session
    const recFloat = await reqJson(port, 'POST', '/api/tokens/record?graph=alpha', {
      session: '   padded-session   ',
      agent: 'float-agent',
      used: '12.4',
      saved: 37.6,
      source: 'recall',
    });
    assert.strictEqual(recFloat.status, 200);
    assert(recFloat.data.session && recFloat.data.session.used === 12 && recFloat.data.session.saved === 38);

    const longKey = 'x'.repeat(120);
    const recLong = await reqJson(port, 'POST', '/api/tokens/record?graph=beta', {
      session: longKey,
      agent: 'long-agent',
      used: 5,
      saved: 15,
      source: 'terminal',
    });
    assert.strictEqual(recLong.status, 200);
    assert(recLong.data.session && recLong.data.session.used === 5 && recLong.data.session.saved === 15);

    // CLI `memhubd run` exit code passthrough (0 and 7)
    const cliOk = spawnSync(BIN, ['run', '--data', dataDir, '--session', 'cli-ok', '--agent', 'cli', '--', 'node', '-e', 'console.log("hello")'], { encoding: 'utf8' });
    assert.strictEqual(cliOk.status, 0);
    assert(cliOk.stdout.includes('hello'));
    const cliFail = spawnSync(BIN, ['run', '--data', dataDir, '--session', 'cli-fail', '--agent', 'cli', '--', 'node', '-e', 'console.error("fatal err"); process.exit(7);'], { encoding: 'utf8' });
    assert.strictEqual(cliFail.status, 7);
    assert(cliFail.stdout.includes('fatal err'));

    // CLI `memhubd compact`
    const cliCmp = spawnSync(BIN, ['compact', '--data', dataDir, '--command', 'cargo test', '--session', 'cli-cmp', '--agent', 'cli'], {
      input: rawNoisy,
      encoding: 'utf8',
    });
    assert.strictEqual(cliCmp.status, 0);
    assert(cliCmp.stdout.includes('error[E0308]: mismatched types'));

    // MCP stdio: id:null handling + new analysis/export/terminal/tokens tools
    const mcpMsgs = [
      { jsonrpc: '2.0', id: 1, method: 'initialize', params: {} },
      { jsonrpc: '2.0', id: null, method: 'tools/list' },
      { jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'memhub_exec', arguments: { command: 'node -e "console.log(123)"', graph: 'alpha', session: 'mcp-exec', agent: 'mcp' } } },
      { jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'memhub_compact', arguments: { text: rawNoisy, command: 'cargo test', graph: 'beta', session: 'mcp-cmp', agent: 'mcp' } } },
      { jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'memhub_analyze', arguments: { graph: 'alpha' } } },
      { jsonrpc: '2.0', id: 5, method: 'tools/call', params: { name: 'memhub_tokens', arguments: {} } },
    ];
    const mcpRes = spawnSync(BIN, ['mcp', '--data', dataDir], {
      input: mcpMsgs.map((m) => JSON.stringify(m)).join('\n') + '\n',
      encoding: 'utf8',
      env: { ...process.env, MEMHUB_DATA: dataDir, MEMHUB_GRAPH: 'alpha', MEMHUB_TOKEN: TOKEN },
    });
    assert.strictEqual(mcpRes.status, 0, mcpRes.stderr);
    const lines = mcpRes.stdout.trim().split('\n').map((l) => JSON.parse(l));
    assert.strictEqual(lines.length, 6, `expected 6 MCP replies (including id:null), got ${lines.length}`);
    assert.strictEqual(lines[1].id, null);
    const toolNames = lines[1].result.tools.map((t) => t.name);
    for (const needed of ['memhub_exec', 'memhub_compact', 'memhub_tokens', 'memhub_analyze', 'memhub_god_nodes', 'memhub_communities', 'memhub_path', 'memhub_explain', 'memhub_export', 'memhub_graphs']) {
      assert(toolNames.includes(needed), `missing MCP tool: ${needed}`);
    }
    const mcpTokens = JSON.parse(lines[5].result.content[0].text);
    assertLedgerConservation(mcpTokens, 'MCP memhub_tokens');

    // Final HTTP global ledger check + scoped graph check
    const tokGlobal = await reqJson(port, 'GET', '/api/tokens');
    assert.strictEqual(tokGlobal.status, 200);
    assert.strictEqual(tokGlobal.data.scope, 'global');
    assertLedgerConservation(tokGlobal.data, 'HTTP GET /api/tokens');
    assert(tokGlobal.data.bySource.recall.saved > 0);
    assert(tokGlobal.data.bySource.terminal.saved > 0);
    assert(tokGlobal.data.byGraph.alpha && tokGlobal.data.byGraph.beta);

    const tokGraph = await reqJson(port, 'GET', '/api/tokens?scope=graph&graph=alpha');
    assert.strictEqual(tokGraph.status, 200);
    assert.strictEqual(tokGraph.data.scope, 'graph');
    assert.strictEqual(tokGraph.data.graph, 'alpha');

    console.log(
      `PASS live memhubd binary (MHG1=${gbRaw.buf.length}B vs JSON=${Buffer.byteLength(JSON.stringify(gj.data))}B, MHL1=${lbRaw.buf.length}B vs JSON=${Buffer.byteLength(JSON.stringify(lj.data))}B), 9 analysis/export routes (0x501), CLI/MCP/HTTP global token conservation (total saved=${tokGlobal.data.all.saved}, recall=${tokGlobal.data.bySource.recall.saved}, terminal=${tokGlobal.data.bySource.terminal.saved})`
    );
  } finally {
    proc.kill();
    await new Promise((r) => proc.once('exit', r));
    fs.rmSync(dataDir, { recursive: true, force: true });
    if (stderr && /panic/i.test(stderr)) {
      throw new Error(`memhubd stderr contained panic:\n${stderr}`);
    }
  }
}

(async () => {
  testSizingAndLod();
  testSpatialGrids100k();
  await testLiveServerBinaryAndLedger();
  console.log('ALL UI 100K & LIVE INTEGRATION MATH TESTS PASSED');
})().catch((err) => {
  console.error('FAIL:', err);
  process.exit(1);
});
