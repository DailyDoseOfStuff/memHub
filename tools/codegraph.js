'use strict';

// Codegraph importer for memHub: turns every project's source into a full
// knowledge graph. For each project it scans code files, extracts top-level
// functions/classes and module-level variables as first-class nodes
// (type "function"/"variable"), and wires them:
//   project -contains-> file              (galaxy membership)
//   file    -defines->  symbol            (definition site, weight 3)
//   symbol  -used-in->  file              (usage sites, weight by hits)
// Idempotent: re-run anytime, everything upserts in place.
//
// Usage:
//   node tools/codegraph.js [--dry-run] [--only <project-slug>] [--verify]
//                           [--max-files N] [--max-symbols N]
//
// Requires the web server on 127.0.0.1:4777.

const fs = require('fs');
const path = require('path');
const auth = require('../server/src/auth');

const BASE = process.env.MEMHUB_URL || 'http://127.0.0.1:4777';
const argv = process.argv.slice(2);
const DRY = argv.includes('--dry-run');
const VERIFY = argv.includes('--verify') || argv.includes('--verify-only');
const onlyIdx = argv.indexOf('--only');
const ONLY = onlyIdx >= 0 ? argv[onlyIdx + 1] : null;
let MAX_FILES = 350;
const mfIdx = argv.indexOf('--max-files');
if (mfIdx >= 0 && argv[mfIdx + 1]) MAX_FILES = Math.max(1, parseInt(argv[mfIdx + 1], 10) || 350);
let MAX_SYMBOLS_PER_FILE = 25;
const msIdx = argv.indexOf('--max-symbols');
if (msIdx >= 0 && argv[msIdx + 1]) MAX_SYMBOLS_PER_FILE = Math.max(1, parseInt(argv[msIdx + 1], 10) || 25);
const MAX_USED_IN = 10; // top usage sites per symbol
const CONCURRENCY = 8;
// Scan an arbitrary directory into its own project node instead of walking
// every project already in the graph: --root <dir> [--project <slug>].
const rootIdx = argv.indexOf('--root');
const ROOT = rootIdx >= 0 ? argv[rootIdx + 1] : null;
const projIdx = argv.indexOf('--project');
const PROJ = projIdx >= 0 ? argv[projIdx + 1] : null;
// Isolated graphs: memHub picks the graph from this header.
const GRAPH = process.env.MEMHUB_GRAPH || null;

const CODE_EXTS = new Set(['.js', '.mjs', '.cjs', '.ts', '.tsx', '.jsx', '.py', '.rs', '.swift']);
const SKIP_DIRS = new Set([
  'node_modules', '.git', '.github', '.vscode', '.idea', '.claude', '.agents',
  'dist', 'build', 'out', 'target', 'bin', 'obj', 'vendor', '__pycache__',
  '.venv', 'venv', '.next', 'coverage', '.cache', 'site-packages', 'assets',
  'data', 'backup', 'snapshots', 'test-results', '.playwright-mcp', '.wrangler',
  '.fallow', '.backfill', 'graphify-out', 'Pods', 'android', 'ios', '.expo',
  '.dart_tool', '.gradle', 'public', 'static',
]);

// Imported tree root (optional): when set, file node ids are relative to it,
// so one filesystem tree keeps stable ids across projects.
const TREE_ROOT = (process.env.MEMHUB_TREE_ROOT || '').replace(/\\/g, '/').toLowerCase().replace(/\/+$/, '');

// Identifiers too generic to be a meaningful variable node.
const STOP_VARS = new Set([
  'module', 'exports', 'require', 'default', 'window', 'document', 'global',
  'process', 'console', 'props', 'state', 'ref', 'key', 'index', 'self',
  'this', 'super', 'length', 'name', 'type', 'value', 'error', 'result',
  'response', 'request', 'config', 'options', 'params', 'args', 'data',
  'undefined', 'null', 'true', 'false', 'string', 'number', 'boolean',
]);

async function api(method, p, body) {
  let lastErr;
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const headers = auth.headers(body ? { 'Content-Type': 'application/json' } : {});
      if (GRAPH) headers['X-MemHub-Graph'] = GRAPH;
      const res = await fetch(BASE + p, {
        method,
        headers,
        body: body ? JSON.stringify(body) : undefined,
      });
      const json = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(`${method} ${p} -> ${res.status}: ${JSON.stringify(json).slice(0, 200)}`);
      return json;
    } catch (e) {
      if (String(e.message || e).includes('-> ') && attempt === 0) throw e; // HTTP status errors: not transient
      lastErr = e;
      await new Promise((r) => setTimeout(r, 250 * (attempt + 1)));
    }
  }
  throw new Error(`${method} ${p} failed after retries: ${lastErr && lastErr.message}`);
}

// small promise pool
async function pool(items, worker, size) {
  const out = new Array(items.length);
  let i = 0;
  async function run() {
    while (i < items.length) {
      const idx = i++;
      out[idx] = await worker(items[idx], idx).catch((e) => ({ error: String(e.message || e) }));
    }
  }
  await Promise.all(Array.from({ length: Math.min(size, items.length) }, run));
  return out;
}

function listCodeFiles(root) {
  const out = [];
  const walk = (dir, rel, depth) => {
    if (out.length >= MAX_FILES * 3) return; // headroom for sorting
    let entries;
    try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      if (out.length >= MAX_FILES * 3) break;
      const abs = path.join(dir, e.name);
      if (e.isDirectory()) {
        if (SKIP_DIRS.has(e.name) || e.name.startsWith('.')) continue;
        walk(abs, rel ? `${rel}/${e.name}` : e.name, depth + 1);
      } else if (e.isFile() && CODE_EXTS.has(path.extname(e.name).toLowerCase())) {
        out.push({ abs, rel: rel ? `${rel}/${e.name}` : e.name, depth });
      }
    }
  };
  walk(root, '', 0);
  // shallow-first: top-level and src files beat deep vendored trees
  out.sort((a, b) => a.depth - b.depth || (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
  return out.slice(0, MAX_FILES);
}

// ---- extraction ------------------------------------------------------------
// Returns [{name, kind: 'function'|'class'|'variable', line}]
function extractSymbols(text, ext) {
  const lines = text.split(/\r?\n/);
  const symbols = [];
  const seen = new Map(); // name -> symbol (first definition wins)
  const push = (name, kind, line) => {
    if (!name || seen.has(name)) return;
    seen.set(name, true);
    symbols.push({ name, kind, line });
  };
  const isPy = ext === '.py';
  const isRust = ext === '.rs';
  const isSwift = ext === '.swift';
  for (let i = 0; i < lines.length; i++) {
    const L = lines[i];
    if (isRust) {
      let m = L.match(/^\s*(?:pub\s+)?(?:async\s+)?(?:const\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'function', i + 1); continue; }
      m = L.match(/^\s*(?:pub\s+)?(?:struct|enum|trait)\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'class', i + 1); continue; }
      m = L.match(/^\s*(?:pub\s+)?(?:static|const)\s+([A-Z_][A-Z0-9_]*)\s*:/);
      if (m && !STOP_VARS.has(m[1].toLowerCase()) && m[1].length >= 3) push(m[1], 'variable', i + 1);
    } else if (isSwift) {
      let m = L.match(/^\s*(?:@\w+\s*)*(?:public\s+|private\s+|internal\s+|final\s+)*func\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'function', i + 1); continue; }
      m = L.match(/^\s*(?:@\w+\s*)*(?:public\s+|private\s+|internal\s+|final\s+)*(?:class|struct|enum)\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'class', i + 1); continue; }
    } else if (isPy) {
      let m = L.match(/^\s*(?:async\s+)?def\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'function', i + 1); continue; }
      m = L.match(/^\s*class\s+([A-Za-z_]\w*)/);
      if (m) { push(m[1], 'class', i + 1); continue; }
      m = L.match(/^([A-Za-z_]\w*)\s*(?::[^=]+)?=/); // top-level (zero indent) assignment
      if (m && !STOP_VARS.has(m[1]) && m[1].length >= 3) push(m[1], 'variable', i + 1);
    } else {
      let m = L.match(/^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)/);
      if (m) { push(m[1], 'function', i + 1); continue; }
      m = L.match(/^\s*(?:export\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)/);
      if (m) { push(m[1], 'class', i + 1); continue; }
      // arrow-function consts count as functions
      m = L.match(/^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>/);
      if (m) { push(m[1], 'function', i + 1); continue; }
      // zero-indent module-level variables only (keeps noise down)
      m = L.match(/^(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=/);
      if (m && !STOP_VARS.has(m[1]) && m[1].length >= 3) push(m[1], 'variable', i + 1);
    }
  }
  // cap per file: functions/classes first, then variables (they are noisier)
  const fns = symbols.filter((s) => s.kind !== 'variable').slice(0, MAX_SYMBOLS_PER_FILE);
  const vars = symbols.filter((s) => s.kind === 'variable').slice(0, 10);
  return [...fns, ...vars];
}

// ---- imports (cross-file) ---------------------------------------------------
// Extract module specifiers per language. Only resolvable, project-local
// targets become edges; package imports are left to the package manager.
function extractImports(text, ext, abs) {
  const out = [];
  const push = (spec) => {
    if (!spec || out.includes(spec)) return;
    out.push(spec);
  };
  if (ext === '.py') {
    for (const L of text.split(/\r?\n/)) {
      let m = L.match(/^\s*from\s+([.\w]+)\s+import\b/);
      if (m && m[1].startsWith('.')) push(m[1]);
      m = L.match(/^\s*from\s+([.\w]+)\s+import\b/);
      if (m && !m[1].startsWith('.')) {
        // absolute module: only follow when it maps to a sibling file
        push(m[1].replace(/\./g, '/'));
      }
    }
    return out;
  }
  if (ext === '.rs') {
    for (const L of text.split(/\r?\n/)) {
      const m = L.match(/^\s*(?:pub\s+)?mod\s+([A-Za-z_]\w*)\s*;/);
      if (m) push(`./${m[1]}`);
    }
    return out;
  }
  if (ext === '.swift') return out; // module imports are not file edges
  // JS/TS: static imports, re-exports, require and dynamic import
  const patterns = [
    /(?:^|\n)\s*(?:import|export)\s+(?:[^'";]*?\s+from\s+)?['"]([^'"]+)['"]/g,
    /\brequire\(\s*['"]([^'"]+)['"]\s*\)/g,
    /\bimport\(\s*['"]([^'"]+)['"]\s*\)/g,
  ];
  for (const re of patterns) {
    let m;
    while ((m = re.exec(text))) push(m[1]);
  }
  return out;
}

const JS_EXTS = ['.js', '.mjs', '.cjs', '.ts', '.tsx', '.jsx', '.json'];
const PY_EXTS = ['.py'];

// Turn a specifier into an existing absolute file, or null. Bare packages are
// intentionally ignored: they are not part of this repository's graph.
function resolveImport(fromAbs, spec, ext) {
  if (!spec || typeof spec !== 'string') return null;
  let base;
  if (spec.startsWith('.')) {
    if (ext === '.py') {
      const dots = (spec.match(/^\.+/) || [''])[0].length;
      const rest = spec.slice(dots).replace(/\./g, '/');
      base = path.resolve(path.dirname(fromAbs), '../'.repeat(Math.max(0, dots - 1)) + rest);
    } else {
      base = path.resolve(path.dirname(fromAbs), spec);
    }
  } else if (ext === '.py') {
    base = path.resolve(path.dirname(fromAbs), spec);
  } else if (ext === '.rs') {
    base = path.resolve(path.dirname(fromAbs), spec);
  } else {
    return null;
  }
  const exts = ext === '.py' ? PY_EXTS : ext === '.rs' ? ['.rs'] : JS_EXTS;
  const candidates = [base];
  for (const e of exts) candidates.push(base + e);
  for (const e of exts) candidates.push(path.join(base, 'index' + e));
  candidates.push(path.join(base, 'mod.rs'));
  for (const c of candidates) {
    try {
      if (fs.existsSync(c) && fs.statSync(c).isFile()) return c;
    } catch { /* unreadable path: skip */ }
  }
  return null;
}

// word -> occurrence count for one file (token-level: respects boundaries)
function wordCounts(text) {
  const counts = new Map();
  const re = /[A-Za-z_$][\w$]*/g;
  let m;
  while ((m = re.exec(text))) {
    const w = m[0];
    counts.set(w, (counts.get(w) || 0) + 1);
  }
  return counts;
}

// ---- main -------------------------------------------------------------------
(async () => {
  if (argv.includes('--verify-only')) { await verify(); return; }
  const graph = ROOT ? { nodes: [] } : await api('GET', '/api/graph');
  const projectNodes = graph.nodes.filter((n) => n.type === 'project');
  const projects = [];
  if (ROOT) {
    const dir = path.resolve(ROOT);
    if (!fs.existsSync(dir)) { console.error(`--root ${dir}: not found`); process.exit(1); }
    const label = PROJ || path.basename(dir);
    const id = `project:${label.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '')}`;
    if (!DRY) await api('POST', '/api/node', { type: 'project', label, meta: { path: dir } });
    projects.push({ id, label, dir });
  } else {
    for (const p of projectNodes) {
      const dir = p.meta && p.meta.path;
      if (!dir || !fs.existsSync(dir)) continue;
      projects.push({ id: p.id, label: p.label, dir });
    }
  }
  const filtered = ONLY ? projects.filter((p) => p.id === `project:${ONLY}` || p.label.toLowerCase() === ONLY.toLowerCase()) : projects;
  if (ONLY && !filtered.length) { console.error(`--only ${ONLY}: no matching project with a valid path`); process.exit(1); }
  console.log(`projects: ${filtered.length}${DRY ? ' (dry run)' : ''}`);

  let totals = { files: 0, symbols: 0, defines: 0, usedIn: 0, imports: 0, contains: 0, skippedNoSymbols: 0 };
  const perProject = [];

  for (const proj of filtered) {
    const files = listCodeFiles(proj.dir);
    const scanned = [];
    for (const f of files) {
      let text;
      try { text = fs.readFileSync(f.abs, 'utf8'); } catch { continue; }
      const ext = path.extname(f.abs).toLowerCase();
      const symbols = extractSymbols(text, ext);
      if (!symbols.length) continue;
      scanned.push({ ...f, symbols, imports: extractImports(text, ext, f.abs), counts: wordCounts(text), size: text.length });
    }
    totals.files += scanned.length;

    // File node id: <tree-root-relative-lowercase-path> when MEMHUB_TREE_ROOT
    // is set, else <project-slug>/<project-relative-path>. Unique per project.
    const fileLabel = (f) => {
      const absLower = f.abs.toLowerCase().replace(/\\/g, '/');
      if (TREE_ROOT && absLower.startsWith(TREE_ROOT + '/')) return absLower.slice(TREE_ROOT.length + 1);
      return `${proj.label.toLowerCase().replace(/[^a-z0-9]+/g, '-')}/${f.rel.replace(/\\/g, '/').toLowerCase()}`;
    };

    if (DRY) {
      const symCount = scanned.reduce((a, f) => a + f.symbols.length, 0);
      perProject.push({ id: proj.id, files: scanned.length, symbols: symCount });
      totals.symbols += symCount;
      continue;
    }

    // 1) project->file contains + file nodes
    await pool(scanned, async (f) => {
      const label = fileLabel(f);
      const up = await api('POST', '/api/node', { type: 'file', label, meta: { path: f.abs, project: proj.id } });
      await api('POST', '/api/edge', { source: proj.id, target: up.node.id, type: 'contains' });
      f.nodeId = up.node.id;
      totals.contains++;
    }, CONCURRENCY);

    // 2) symbol nodes + defines edges
    await pool(scanned, async (f) => {
      for (const s of f.symbols) {
        const type = s.kind === 'variable' ? 'variable' : 'function';
        const up = await api('POST', '/api/node', {
          type,
          label: s.name,
          meta: { file: f.abs, project: proj.id, kind: s.kind, line: s.line, defined_in: f.rel },
        });
        await api('POST', '/api/edge', { source: f.nodeId, target: up.node.id, type: 'defines', weight: 3, meta: { confidence: 'EXTRACTED', line: s.line } });
        totals.symbols++;
        totals.defines++;
      }
    }, CONCURRENCY);

    // 3) used-in edges: symbol -> other files that mention it
    for (const f of scanned) {
      for (const s of f.symbols) {
        const hits = [];
        for (const g of scanned) {
          if (g === f) continue;
          const c = (g.counts.get(s.name) || 0);
          if (c > 0) hits.push({ file: g, c });
        }
        hits.sort((a, b) => b.c - a.c || (a.file.rel < b.file.rel ? -1 : 1));
        const type = s.kind === 'variable' ? 'variable' : 'function';
        const sid = `${type}:${f.abs.toLowerCase().replace(/\\/g, '/')}::${s.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '')}`;
        for (const h of hits.slice(0, MAX_USED_IN)) {
          const w = 1 + Math.min(2, h.c / 10);
          await api('POST', '/api/edge', { source: sid, target: h.file.nodeId, type: 'used-in', weight: Math.round(w * 100) / 100, meta: { confidence: 'INFERRED', hits: h.c } });
          totals.usedIn++;
        }
      }
    }

    // 4) imports edges: file -> file, resolved literal specifier (EXTRACTED)
    const byAbs = new Map(scanned.map((f) => [f.abs.toLowerCase(), f]));
    for (const f of scanned) {
      const ext = path.extname(f.abs).toLowerCase();
      for (const spec of f.imports || []) {
        const target = resolveImport(f.abs, spec, ext);
        const dest = target ? byAbs.get(target.toLowerCase()) : null;
        if (!dest || dest === f) continue;
        await api('POST', '/api/edge', {
          source: f.nodeId,
          target: dest.nodeId,
          type: 'imports',
          weight: 2,
          meta: { confidence: 'EXTRACTED', specifier: spec },
        });
        totals.imports = (totals.imports || 0) + 1;
      }
    }

    const symCount = scanned.reduce((a, f) => a + f.symbols.length, 0);
    perProject.push({ id: proj.id, files: scanned.length, symbols: symCount });
    console.log(`${proj.id}: files=${scanned.length} symbols=${symCount}`);
  }

  console.log('\nTOTALS', JSON.stringify(totals));
  if (VERIFY) await verify();
  if (DRY) {
    for (const p of perProject) console.log(`[dry] ${p.id} files=${p.files} symbols=${p.symbols}`);
  }
})().catch((e) => { console.error('codegraph failed:', e.message); process.exit(1); });

// ---- verify ----------------------------------------------------------------
async function verify() {
  console.log('\nVERIFY...');
  const g = await api('GET', '/api/graph');
  const nodes = new Map(g.nodes.map((n) => [n.id, n]));
  let bad = 0;
  // 1) every edge endpoint exists
  for (const e of g.edges) {
    if (!nodes.has(e.source) || !nodes.has(e.target)) {
      bad++; console.log(`  dangling edge: ${e.id}`);
      if (bad > 5) break;
    }
  }
  // 2) every function/variable node has a defines edge + project meta
  const definesTargets = new Set(g.edges.filter((e) => e.type === 'defines').map((e) => e.target));
  let noDefines = 0, noProject = 0;
  for (const n of g.nodes) {
    if (n.type !== 'function' && n.type !== 'variable') continue;
    if (!definesTargets.has(n.id)) { noDefines++; if (noDefines <= 3) console.log(`  no defines edge: ${n.id}`); }
    if (!(n.meta && n.meta.project)) { noProject++; if (noProject <= 3) console.log(`  no project meta: ${n.id}`); }
  }
  console.log(`  dangling edges: ${bad}, symbols without defines: ${noDefines}, symbols without project meta: ${noProject}`);
  // 3) spot check: at least one function symbol has a used-in edge
  const fnIds = new Set(g.nodes.filter((n) => n.type === 'function').map((n) => n.id));
  const usedIn = g.edges.filter((e) => e.type === 'used-in' && fnIds.has(e.source)).length;
  if (usedIn > 0) {
    console.log(`  spot check used-in: ${usedIn} function usage edge(s)`);
  } else {
    console.log('  SPOT CHECK FAIL: no function has a used-in edge');
    bad++;
  }
  // 4) counts sane
  const byType = {};
  for (const n of g.nodes) byType[n.type] = (byType[n.type] || 0) + 1;
  console.log('  byType:', JSON.stringify(byType));
  if (bad || noDefines > 0 || noProject > 0) { console.log('VERIFY FAILED'); process.exitCode = 1; }
  else console.log('VERIFY OK');
}
