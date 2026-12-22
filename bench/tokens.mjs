#!/usr/bin/env node
// Token-savings projection for memHub budgeted recall.
//
// For each query in bench/tasks.json:
//   1. GET /api/recall?q=...&limit=10                     (legacy response)
//   2. GET /api/recall?q=...&limit=10&budget=1200         (budgeted response)
//   3. Build the pre-budget context baseline.
//
// This build's HTTP legacy /api/recall returns ranked hits only (the fat
// node+notes+neighbors blocks live behind /api/node/:id and the MCP legacy
// path). Summing that thin list would understate the baseline and make
// "savings" negative. So, unless the legacy response already contains full
// blocks, the harness reconstructs what an agent had to read before budget
// mode: one GET /api/node/:id per hit, raw bytes summed. Use --baseline to
// force "recall" (raw legacy response) or "nodes" (fan-out).
//
// Token estimate is chars / 4 on the raw JSON response bodies, the same
// engine-agnostic estimate the server uses. An "agent re-read" baseline is
// also reported: 1500 tokens per hit file node, i.e. reading every candidate
// file the hit list points at.
//
// Output: bench/RESULTS-tokens.md (override with --out). JSON is optional.
// Uses Node >=22 built-ins only.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));

function authHeaders(extra) {
  let token = (process.env.MEMHUB_TOKEN || '').trim();
  if (!token) {
    for (const dir of [process.env.MEMHUB_DATA, path.join(HERE, '..', 'server', 'data'), path.join(os.homedir(), '.memhub-graph')]) {
      if (!dir) continue;
      try { token = fs.readFileSync(path.join(dir, 'auth-token'), 'utf8').trim(); } catch { /* next */ }
      if (token) break;
    }
  }
  const out = { ...(extra || {}) };
  if (token) out['X-MemHub-Token'] = token;
  return out;
}
const CHAR_TOKEN = 4;
const FILE_READ_TOKENS = 1500;

function usage() {
  return `memHub token-savings projection

Usage:
  node bench/tokens.mjs [options]

Options:
  --base-url <url>     Running server (default: http://127.0.0.1:4777)
  --tasks <file>       Query file (default: bench/tasks.json)
  --budget <n>         Recall budget in tokens (default: 1200)
  --limit <n>          Recall hit limit (default: 10)
  --baseline <mode>    auto | nodes | recall (default: auto)
                       auto: use /api/node/:id fan-out when legacy /api/recall
                       returns ranking rows only
  --out <file>         Markdown output (default: bench/RESULTS-tokens.md)
  --json <file>        Optional JSON output
  --timeout-ms <n>     Per-request timeout (default: 30000)
  --graph <key>        Scope recall to one graph (default: server default)
  --help, -h           Show this help

Requires a seeded or real server. Example:
  node bench/seed.mjs
  node bench/run.mjs --data-dir bench/.data/seed --port 4781 --label node --no-embed
  # with a server still running on 4777:
  node bench/tokens.mjs --base-url http://127.0.0.1:4777
`;
}

function parseArgs(argv) {
  const opts = {
    baseUrl: 'http://127.0.0.1:4777',
    tasks: path.join(HERE, 'tasks.json'),
    budget: 1200,
    limit: 10,
    baseline: 'auto',
    out: path.join(HERE, 'RESULTS-tokens.md'),
    json: null,
    timeoutMs: 30000,
    graph: null,
    help: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => {
      const v = argv[++i];
      if (v == null) throw new Error(`missing value for ${a}`);
      return v;
    };
    const num = () => {
      const n = Number(val());
      if (!Number.isFinite(n) || n <= 0) throw new Error(`${a} must be a positive number`);
      return n;
    };
    if (a === '--help' || a === '-h') opts.help = true;
    else if (a === '--base-url') opts.baseUrl = val().replace(/\/+$/, '');
    else if (a === '--tasks') opts.tasks = path.resolve(val());
    else if (a === '--budget') opts.budget = Math.floor(num());
    else if (a === '--limit') opts.limit = Math.floor(num());
    else if (a === '--baseline') {
      const m = val();
      if (!['auto', 'nodes', 'recall'].includes(m)) throw new Error('--baseline must be auto, nodes, or recall');
      opts.baseline = m;
    } else if (a === '--out') opts.out = path.resolve(val());
    else if (a === '--json') opts.json = path.resolve(val());
    else if (a === '--timeout-ms') opts.timeoutMs = num();
    else if (a === '--graph') opts.graph = val();
    else throw new Error(`unknown option: ${a}`);
  }
  return opts;
}

async function get(baseUrl, pathname, timeoutMs, graph) {
  const url = graph
    ? baseUrl + pathname + (pathname.includes('?') ? '&' : '?') + 'graph=' + encodeURIComponent(graph)
    : baseUrl + pathname;
  const res = await fetch(url, {
    headers: authHeaders({ Accept: 'application/json' }),
    signal: AbortSignal.timeout(timeoutMs),
  });
  const text = await res.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    json = null;
  }
  return { status: res.status, chars: text.length, bytes: Buffer.byteLength(text), text, json };
}

const estTokens = (chars) => Math.ceil(chars / CHAR_TOKEN);

function round(n, digits = 1) {
  const f = 10 ** digits;
  return Math.round(n * f) / f;
}

function pct(saved, baseline) {
  return baseline > 0 ? round((saved / baseline) * 100, 1) : 0;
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

  if (!fs.existsSync(opts.tasks)) throw new Error(`tasks file not found: ${opts.tasks}`);
  const tasks = JSON.parse(fs.readFileSync(opts.tasks, 'utf8'));
  if (!Array.isArray(tasks) || !tasks.length) throw new Error('tasks file must be a non-empty JSON array');
  for (const t of tasks) {
    if (!t || typeof t.q !== 'string' || !t.q.trim()) throw new Error('every task needs a non-empty "q" field');
  }

  // Fail early with a useful message instead of 20 identical errors.
  const health = await get(opts.baseUrl, '/api/health', opts.timeoutMs);
  if (health.status !== 200) throw new Error(`/api/health returned ${health.status} at ${opts.baseUrl}`);

  const rows = [];
  for (let i = 0; i < tasks.length; i++) {
    const task = tasks[i];
    const category = task.category || 'uncategorized';
    const q = task.q;
    const base = `/api/recall?q=${encodeURIComponent(q)}&limit=${opts.limit}`;
    const budgetedPath = `${base}&budget=${opts.budget}`;

    try {
      const legacy = await get(opts.baseUrl, base, opts.timeoutMs, opts.graph);
      const budgeted = await get(opts.baseUrl, budgetedPath, opts.timeoutMs, opts.graph);
      if (legacy.status !== 200) throw new Error(`legacy recall HTTP ${legacy.status}`);
      if (budgeted.status !== 200) throw new Error(`budgeted recall HTTP ${budgeted.status}`);

      const legacyJson = legacy.json || {};
      const budgetJson = budgeted.json || {};
      const legacyHits = Array.isArray(legacyJson.results) ? legacyJson.results : [];
      const budgetRanking = Array.isArray(budgetJson.ranking) ? budgetJson.ranking : [];
      const budgetBlocks = Array.isArray(budgetJson.nodes) ? budgetJson.nodes : [];

      // Baseline selection.
      const legacyHasBlocks = legacyHits.some((h) => h && typeof h === 'object' && h.node);
      let baselineChars = 0;
      let baselineSource = 'nodes';
      let baselineErrors = 0;
      if (opts.baseline === 'recall' || (opts.baseline === 'auto' && legacyHasBlocks)) {
        baselineChars = legacy.chars;
        baselineSource = legacyHasBlocks ? 'recall-full' : 'recall-ranking';
      } else {
        const seen = new Set();
        for (const hit of legacyHits.slice(0, opts.limit)) {
          const id = hit && hit.id;
          if (!id || seen.has(id)) continue;
          seen.add(id);
          try {
            const node = await get(opts.baseUrl, `/api/node/${encodeURIComponent(id)}`, opts.timeoutMs, opts.graph);
            if (node.status === 200) baselineChars += node.chars;
            else baselineErrors++;
          } catch {
            baselineErrors++;
          }
        }
      }

      // Files cited by either ranking: what an agent would open to read them.
      const fileIds = new Set();
      for (const hit of [...legacyHits, ...budgetRanking]) {
        if (hit && hit.type === 'file' && hit.id) fileIds.add(hit.id);
      }
      for (const block of budgetBlocks) {
        if (block && block.node && block.node.type === 'file' && block.node.id) fileIds.add(block.node.id);
      }

      const baselineTokens = estTokens(baselineChars);
      const legacyTokens = estTokens(legacy.chars);
      const budgetedTokens = estTokens(budgeted.chars);
      const saved = baselineTokens - budgetedTokens;
      const rereadTokens = fileIds.size * FILE_READ_TOKENS;
      const rereadSaved = rereadTokens - budgetedTokens;

      rows.push({
        id: task.id || String(i + 1),
        category,
        q,
        baselineSource,
        baselineErrors,
        baselineTokens,
        legacyTokens,
        budgetedTokens,
        saved,
        savedPct: pct(saved, baselineTokens),
        files: fileIds.size,
        rereadTokens,
        rereadSaved,
        rereadSavedPct: pct(rereadSaved, rereadTokens),
        mode: budgetJson.mode || legacyJson.mode || null,
      });
      console.log(
        `[tokens] ${String(i + 1).padStart(2)}/${tasks.length} ${category.padEnd(12)} baseline ${baselineTokens} -> budget ${budgetedTokens} (${pct(saved, baselineTokens)}% saved)`,
      );
    } catch (err) {
      rows.push({
        id: task.id || String(i + 1),
        category,
        q,
        error: String(err && err.message ? err.message : err),
      });
      console.error(`[tokens] ${String(i + 1).padStart(2)}/${tasks.length} FAILED: ${task.q}: ${err && err.message ? err.message : err}`);
    }
  }

  const ok = rows.filter((r) => !r.error);
  const sum = (key) => ok.reduce((a, r) => a + (r[key] || 0), 0);
  const agg = {
    queries: ok.length,
    failed: rows.length - ok.length,
    baselineTokens: sum('baselineTokens'),
    legacyTokens: sum('legacyTokens'),
    budgetedTokens: sum('budgetedTokens'),
    files: sum('files'),
    rereadTokens: sum('rereadTokens'),
  };
  agg.saved = agg.baselineTokens - agg.budgetedTokens;
  agg.savedPct = pct(agg.saved, agg.baselineTokens);
  agg.rereadSaved = agg.rereadTokens - agg.budgetedTokens;
  agg.rereadSavedPct = pct(agg.rereadSaved, agg.rereadTokens);

  const md = renderMarkdown(opts, rows, agg);
  fs.mkdirSync(path.dirname(opts.out), { recursive: true });
  fs.writeFileSync(opts.out, md);
  if (opts.json) {
    fs.mkdirSync(path.dirname(opts.json), { recursive: true });
    fs.writeFileSync(
      opts.json,
      JSON.stringify(
        {
          schema: 'memhub-tokens/1',
          generatedAt: new Date().toISOString(),
          baseUrl: opts.baseUrl,
          budget: opts.budget,
          limit: opts.limit,
          baselineMode: opts.baseline,
          charToken: CHAR_TOKEN,
          fileReadTokens: FILE_READ_TOKENS,
          queries: rows,
          aggregate: agg,
        },
        null,
        2,
      ),
    );
  }

  console.log('');
  console.log(
    `[tokens] aggregate: baseline ${agg.baselineTokens} -> budget ${agg.budgetedTokens} tokens; saved ${agg.saved} (${agg.savedPct}%)`,
  );
  console.log(`[tokens] agent re-read baseline: ${agg.rereadTokens} tokens; saved ${agg.rereadSaved} (${agg.rereadSavedPct}%)`);
  console.log(`[tokens] wrote ${path.relative(process.cwd(), opts.out)}`);
}

function renderMarkdown(opts, rows, agg) {
  const baselineMode = opts.baseline === 'auto' ? 'auto (node fan-out unless /api/recall returns full blocks)' : opts.baseline;
  const lines = [];
  lines.push('# memHub token-savings projection');
  lines.push('');
  lines.push(`- Generated: ${new Date().toISOString()}`);
  lines.push(`- Server: ${opts.baseUrl}`);
  lines.push(`- Queries: ${rows.length} (${agg.queries} ok, ${agg.failed} failed)`);
  lines.push(`- Budget: ${opts.budget} tokens, limit ${opts.limit}`);
  lines.push(`- Baseline mode: ${baselineMode}`);
  lines.push('');
  lines.push('Method:');
  lines.push('');
  lines.push(`1. Token estimates are \`ceil(raw JSON response chars / ${CHAR_TOKEN})\`, computed on the response bodies returned by the server.`);
  lines.push('2. Legacy response = `GET /api/recall?q=...&limit=...`. Budgeted response = the same URL plus `&budget=N`.');
  lines.push('3. In this build the legacy HTTP response is a ranked hit list only. The baseline therefore sums one `GET /api/node/:id` response per hit, i.e. the full context an agent had to read before budget mode. If a build returns full node blocks from `/api/recall`, the harness uses that raw response directly.');
  lines.push(`4. Agent re-read baseline = ${FILE_READ_TOKENS} tokens per file node cited by either ranking (a rough cost of opening every candidate file). File hits are counted per query, so a file cited by two queries counts twice.`);
  lines.push('5. Saved = baseline − budgeted. Negative values are possible on tiny contexts and are not clamped.');
  lines.push('');
  lines.push('## Per query');
  lines.push('');
  lines.push('| # | Category | Query | Baseline tokens | Legacy recall tokens | Budgeted tokens | Saved | Saved % | Files | Re-read tokens | vs re-read saved | vs re-read % |');
  lines.push('| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |');
  for (const r of rows) {
    if (r.error) {
      lines.push(`| ${r.id} | ${esc(r.category)} | ${esc(r.q)} | — | — | — | — | — | — | — | — | — |`);
      continue;
    }
    lines.push(
      `| ${r.id} | ${esc(r.category)} | ${esc(r.q)} | ${r.baselineTokens} | ${r.legacyTokens} | ${r.budgetedTokens} | ${r.saved} | ${r.savedPct}% | ${r.files} | ${r.rereadTokens} | ${r.rereadSaved} | ${r.rereadSavedPct}% |`,
    );
  }
  lines.push('');
  lines.push('## Aggregate');
  lines.push('');
  lines.push('| Metric | Tokens |');
  lines.push('| --- | ---: |');
  lines.push(`| Baseline (full node context) | ${agg.baselineTokens} |`);
  lines.push(`| Legacy \`/api/recall\` response only | ${agg.legacyTokens} |`);
  lines.push(`| Budgeted recall (${opts.budget} budget) | ${agg.budgetedTokens} |`);
  lines.push(`| Saved vs baseline | ${agg.saved} |`);
  lines.push(`| Saved vs baseline (%) | ${agg.savedPct}% |`);
  lines.push(`| Agent re-read baseline (${FILE_READ_TOKENS}/file) | ${agg.rereadTokens} |`);
  lines.push(`| Saved vs re-read | ${agg.rereadSaved} |`);
  lines.push(`| Saved vs re-read (%) | ${agg.rereadSavedPct}% |`);
  lines.push('');
  const failures = rows.filter((r) => r.error);
  if (failures.length) {
    lines.push('## Failures');
    lines.push('');
    for (const r of failures) lines.push(`- ${r.id} (${r.category}): ${r.q} — ${r.error}`);
    lines.push('');
  }
  lines.push('Caveats: `chars / 4` is a dependency-free estimate, not a tokenizer count. The legacy HTTP response in this build is thinner than the MCP legacy payload; the node fan-out baseline is the fair comparison for context cost. Re-read cost depends on file size and agent chunking.');
  return lines.join('\n') + '\n';
}

function esc(s) {
  return String(s).replace(/\|/g, '\\|');
}

main().catch((err) => {
  console.error(`[tokens] failed: ${err && err.stack ? err.stack : err}`);
  process.exit(1);
});
