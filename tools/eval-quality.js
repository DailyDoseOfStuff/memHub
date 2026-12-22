'use strict';

// Recall quality + performance eval for memHub's budget-mode recall.
// Measures, per golden query with known ground truth:
//   - top-hit correctness (does the best-ranked node match the expected one?)
//   - key-fact retention: fraction of expected facts (symbol names, file
//     basenames, note keywords) present anywhere in the budgeted payload
//   - blocks shipped + neighbor rows (content richness, not gutted)
//   - graceful degradation across budgets (1500 / 800 / 400)
// Plus performance: recall latency, /api/graph size + latency, layout status.
//
// Usage: node tools/eval-quality.js [--budget 1500,800,400] [--url http://...]

const auth = require('../server/src/auth');
const BASE = process.env.MEMHUB_URL || 'http://127.0.0.1:4777';
const argv = process.argv.slice(2);
const bIdx = argv.indexOf('--budget');
const BUDGETS = bIdx >= 0 && argv[bIdx + 1]
  ? argv[bIdx + 1].split(',').map((x) => parseInt(x, 10)).filter(Boolean)
  : [1500, 800, 400];

// Self-contained golden set for a graph imported from this repository: import
// the repo (tools/import.js + tools/codegraph.js --root .) before running.
// expect: string or array of substrings - top hit matches if ANY one matches.
// query -> { expect: nodeId substring(s) for top hit, facts: substrings that a
// GOOD context payload should contain }.
const GOLDEN = [
  { q: 'upsert node into the graph store', expect: 'store.js', facts: ['upsertnode', 'store.js'] },
  { q: 'budget recall context tokens saved', expect: ['graph.js', 'token-budgeted-recall'], facts: ['recallcontext', 'graph.js', 'token'] },
  { q: 'watch file reload external store change', expect: 'store.js', facts: ['watchexternal', 'savetimer'] },
  { q: 'stdio mcp json rpc tools list', expect: 'mcp.js', facts: ['initialize', 'tools/list', 'mcp'] },
  { q: 'http routes graph recall endpoints', expect: 'api.js', facts: ['/api/recall', '/api/graph'] },
  { q: 'deterministic 3d layout coordinates', expect: ['layout.js', 'layout.rs'], facts: ['computelayout', 'layout'] },
  { q: 'embedding model vectors', expect: 'embed.js', facts: ['embedding', 'minilm'] },
  { q: 'three js universe web view', expect: ['graph3d.js', 'app.js'], facts: ['graph3d', 'three'] },
  { q: 'install and wire mcp clients', expect: ['install.ps1', 'setup'], facts: ['mcp', 'install'] },
];

const est = (s) => Math.ceil(String(s || '').length / 4);

async function recall(q, budget, limit = 5) {
  const t0 = performance.now();
  const res = await fetch(`${BASE}/api/recall?q=${encodeURIComponent(q)}&limit=${limit}&budget=${budget}`, { headers: auth.headers() });
  const text = await res.text();
  const ms = Math.round(performance.now() - t0);
  return { d: JSON.parse(text), bytes: text.length, ms };
}

function payloadText(d) {
  let s = '';
  for (const b of d.nodes || []) {
    s += ' ' + (b.node ? `${b.node.id} ${b.node.label} ${JSON.stringify(b.node.meta || {})}` : '');
    for (const n of b.notes || []) s += ' ' + n;
    for (const n of b.neighbors || []) s += ' ' + n;
  }
  for (const r of d.ranking || []) s += ' ' + r.id;
  return s.toLowerCase();
}

(async () => {
  console.log(`eval base=${BASE} budgets=${BUDGETS.join(',')}`);
  let worstRetention = 1;
  const perBudget = [];

  for (const budget of BUDGETS) {
    let totalFacts = 0, hitFacts = 0, topOk = 0, blocksAll = 0, rowSum = 0, msSum = 0, byteSum = 0;
    const fails = [];
    for (const g of GOLDEN) {
      const { d, bytes, ms } = await recall(g.q, budget);
      const text = payloadText(d);
      const blocks = (d.nodes || []).length;
      const rows = (d.nodes || []).reduce((a, b) => a + (b.neighbors || []).length, 0);
      const top = (d.ranking || [])[0];
      const topHit = top ? `${top.id} ${top.label}` : '';
      const expects = Array.isArray(g.expect) ? g.expect : [g.expect];
      const topMatch = expects.some((e) => topHit.toLowerCase().includes(e));
      let got = 0;
      const missing = [];
      for (const f of g.facts) {
        totalFacts++;
        if (text.includes(f.toLowerCase())) { got++; hitFacts++; }
        else missing.push(f);
      }
      const retention = g.facts.length ? got / g.facts.length : 1;
      if (retention < 1) fails.push(`${g.q.slice(0, 30)} -> ${Math.round(retention * 100)}% missing: ${missing.join(',')}`);
      if (topMatch) topOk++;
      // tight budgets intentionally trim the hit list (ranking array reflects
      // the shipped list); "all blocks" = every ranked hit got its block
      if (blocks >= Math.min(4, (d.ranking || []).length)) blocksAll++;
      rowSum += rows; msSum += ms; byteSum += bytes;
      worstRetention = Math.min(worstRetention, retention);
      console.log(`  b=${budget} q="${g.q.slice(0, 34)}" top=${topMatch ? 'OK' : 'MISS'} blocks=${blocks}/5 rows=${rows} facts=${got}/${g.facts.length} ${Math.round(bytes / 4)}tok ${ms}ms`);
    }
    const n = GOLDEN.length;
    perBudget.push({
      budget,
      factRetention: Math.round((hitFacts / totalFacts) * 100),
      topHitPct: Math.round((topOk / n) * 100),
      blocksPct: Math.round((blocksAll / n) * 100),
      avgRows: Math.round(rowSum / n),
      avgTok: Math.round(byteSum / n / 4),
      avgMs: Math.round(msSum / n),
    });
    if (fails.length) console.log(`  b=${budget} incomplete payloads:\n    ${fails.join('\n    ')}`);
  }

  console.log('\nSUMMARY per budget:');
  for (const s of perBudget) {
    console.log(`  budget=${s.budget}: fact-retention=${s.factRetention}% topHit=${s.topHitPct}% 5-blocks=${s.blocksPct}% avgRows=${s.avgRows} avgTok=${s.avgTok} avgLatency=${s.avgMs}ms`);
  }

  // performance: graph + layout endpoints (UI load path)
  const t0 = performance.now();
  const gres = await fetch(`${BASE}/api/graph`, { headers: auth.headers() });
  const gtext = await gres.text();
  const graphMs = Math.round(performance.now() - t0);
  console.log(`\nperf: /api/graph ${Math.round(gtext.length / 1024)}KB in ${graphMs}ms`);
  const lay = await (await fetch(`${BASE}/api/layout`, { headers: auth.headers() })).json();
  console.log(`perf: layout status=${lay.status} positions=${lay.positions ? Object.keys(lay.positions).length : 0}`);
  const h = await (await fetch(`${BASE}/api/health`, { headers: auth.headers() })).json();
  console.log(`perf: health nodes=${h.counts.nodes} edges=${h.counts.edges}`);

  const s1500 = perBudget.find((s) => s.budget === BUDGETS[0]);
  const pass = s1500 && s1500.factRetention >= 90 && s1500.topHitPct >= 90;
  console.log(`\nVERDICT @budget ${BUDGETS[0]}: ${pass ? 'PASS (>=90% fact retention + >=90% top hits)' : 'FAIL'}`);
  process.exit(pass ? 0 : 1); // undici keep-alive sockets hang a bare exitCode
})().catch((e) => { console.error('eval failed:', e.message); process.exit(1); });
