#!/usr/bin/env node
// Deterministic synthetic dataset generator for the memHub benchmark.
//
// Writes a store.json directly into a temp MEMHUB_DATA directory. No server is
// required while seeding. The generated store follows the schema in
// server/data/store.json: { version, nodes, edges, notes, sessions, log,
// layout, tokens }.
//
// Embedding hashes are computed with the same recipe as
// server/src/store.js:embedHash(nodeEmbedText(...)). That matters: if the hash
// did not match, the Node server would re-embed every node on startup and the
// benchmark would measure the embedding model, not the store.
//
// Uses Node >=22 built-ins only.

import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, '..');

const CHAR_TOKEN = 4; // same estimate as server/src/graph.js
const EMBED_MODEL = 'Xenova/all-MiniLM-L6-v2';
const BASE_TIME = Date.parse('2026-01-01T00:00:00.000Z');
const MODELS = ['claude-sonnet-4-5', 'gpt-5.1', 'gemini-2.5-pro'];

const PROJECTS = [
  {
    key: 'memhub',
    title: 'memHub',
    root: 'apps/memhub',
    modules: ['auth', 'store', 'graph', 'api', 'layout', 'embed', 'mcp', 'search', 'tokens', 'backup', 'cli', 'web'],
    lang: 'typescript',
  },
  {
    key: 'atlas-api',
    title: 'Atlas API',
    root: 'apps/atlas-api',
    modules: ['billing', 'orders', 'webhooks', 'rate-limit', 'inventory', 'shipments', 'auth', 'notifications', 'jobs', 'reporting', 'db', 'telemetry'],
    lang: 'typescript',
  },
  {
    key: 'orbit-web',
    title: 'Orbit Web',
    root: 'apps/orbit-web',
    modules: ['router', 'components', 'state', 'forms', 'charts', 'theme', 'i18n', 'telemetry', 'tests', 'build', 'auth', 'search'],
    lang: 'typescript',
  },
];

const FILE_STEMS = [
  'service', 'controller', 'repository', 'handler', 'types', 'index', 'client',
  'middleware', 'utils', 'schema', 'adapter', 'worker', 'queue', 'policy',
  'mapper', 'serializer',
];

const FN_VERBS = [
  'load', 'save', 'parse', 'build', 'resolve', 'sync', 'apply', 'handle',
  'validate', 'render', 'schedule', 'flush', 'merge', 'inspect', 'collect',
];

// Curated files make the benchmark queries meaningful: real paths, real
// function names, and notes that mention bug fixes, decisions, and reviews.
const CURATED = [
  {
    path: 'src/auth/token-refresh.ts',
    module: 'auth',
    fns: ['refreshAccessToken', 'rotateRefreshToken', 'shouldRefresh'],
    notes: [
      'Auth token refresh is implemented in refreshAccessToken at {path}. It checks expiry skew, calls the refresh endpoint, and rotates the refresh token exactly once.',
      'Bug fix: refreshAccessToken double-rotated the refresh token on a 401 retry. Fix: guard rotateRefreshToken with a per-session in-flight promise.',
      'Review: token refresh expiry tests must cover clock skew and a revoked refresh token. refreshAccessToken returns null instead of throwing.',
    ],
  },
  {
    path: 'src/auth/session-store.ts',
    module: 'auth',
    fns: ['getSession', 'rotateSessionCookie'],
    notes: [
      'Session store keeps cookies HttpOnly and SameSite=Lax. rotateSessionCookie issues a new session id after login.',
      'Security review: session cookie rotation must invalidate the old session id server-side, not only overwrite the browser cookie.',
      'Bug: getSession returned a stale user after logout when the cache entry was not evicted. Fix: delete the cache key on logout.',
    ],
  },
  {
    path: 'src/graph/force-layout.ts',
    module: 'layout',
    fns: ['computeLayout', 'buildLinks', 'layoutHashStore'],
    notes: [
      'The graph layout is defined in src/graph/force-layout.ts. computeLayout runs deterministic relaxation; buildLinks builds union links from real edges and embedding KNN.',
      'Performance regression in the force layout worker: mutual KNN was O(n^2). Fix: bucket vectors and cap candidates before relaxation.',
      'Feature flag: incremental layout computation reuses positions when the layout hash is unchanged. layoutHashStore decides whether a full recompute is needed.',
    ],
  },
  {
    path: 'src/search/hybrid-recall.ts',
    module: 'search',
    fns: ['hybridRecall', 'mergeRankings', 'tokenScore'],
    notes: [
      'Hybrid recall combines token search with embedding cosine. Search ranking gives exact label hits an outrank bonus; mergeRankings blends lexical and semantic scores.',
      'Decision: hybrid recall uses 0.6 semantic and 0.4 lexical weight after the recall eval. tokenScore keeps exact names ahead of paraphrase matches.',
      'Bug: mergeRankings dropped token-only hits that had no embedding yet. Fix: append them below vector hits instead of discarding them.',
    ],
  },
  {
    path: 'src/store/json-store.ts',
    module: 'store',
    fns: ['saveNow', 'loadStore'],
    notes: [
      'The JSON store writes atomically with a temp file and rename. saveNow is debounced by 250ms; loadStore tolerates a missing or corrupt store.json.',
      'Decision about SQLite vs JSON: we kept the JSON store because zero dependencies and copy migration beat query features. Revisit when the store exceeds 500MB.',
      'Review note about atomic JSON store writes: a failed rename must keep the dirty flag set so the flush retries.',
    ],
  },
  {
    path: 'src/store/note-index.ts',
    module: 'store',
    fns: ['notesForNode', 'attachNote'],
    notes: [
      'Notes attach to file and function nodes through note.parent. notesForNode filters by parent and sorts newest first.',
      'How are notes attached to file nodes: addNote sets parent to the node id and refreshes the parent embedding so note text is searchable.',
      'Bug: deleting a node left orphan notes. Fix: deleteNode reparents notes to null instead of dropping them silently.',
    ],
  },
  {
    path: 'src/tokens/ledger.ts',
    module: 'tokens',
    fns: ['recordTokens', 'tokenUsage'],
    notes: [
      'The token savings ledger is recorded in recordTokens. Budgeted recall calls write used and saved token estimates into store.tokens.',
      'Decision: keep the ledger merge-on-record by max counters. Concurrent agents should add up instead of clobbering each other.',
      'Bug: tokenUsage double-counted agent calls after a foreign store reload. Fix: merge session buckets by max before rollup.',
    ],
  },
  {
    path: 'src/api/rate-limit.ts',
    module: 'api',
    fns: ['rateLimitMiddleware', 'consumeToken'],
    notes: [
      'Rate limit middleware uses a token bucket per API key. rateLimitMiddleware returns 429 with Retry-After when the bucket is empty.',
      'Bug: rate limiter returned 429 too early because the refill used seconds instead of milliseconds. Fix: convert elapsed ms correctly.',
      'Review: consumeToken must be atomic per key, otherwise parallel requests overshoot the configured burst.',
    ],
  },
  {
    path: 'src/jobs/webhook-retry.ts',
    module: 'jobs',
    fns: ['retryWebhook', 'backoffDelay'],
    notes: [
      'Webhook retry uses exponential backoff with jitter. backoffDelay is capped at five attempts, then the delivery is parked for manual replay.',
      'Debugging duplicate webhooks: retryWebhook re-sent after a timeout even when the receiver had committed. Add an idempotency key header.',
      'Feature: webhook retry now records the last response status in the delivery log for faster debugging.',
    ],
  },
  {
    path: 'src/cache/invalidate.ts',
    module: 'cache',
    fns: ['invalidateCache', 'nestedKeys'],
    notes: [
      'Cache invalidation walks nested keys and deletes the parent prefix. invalidateCache is called after every order update.',
      'Bug: cache invalidation missed nested keys when the prefix ended with a slash. Fix: normalize prefixes before matching.',
      'Debug: stale order totals came from a cache entry that survived a process restart. Persist a cache generation counter.',
    ],
  },
  {
    path: 'src/billing/ledger.ts',
    module: 'billing',
    fns: ['postLedgerEntry', 'reverseEntry'],
    notes: [
      'Ledger entries are append-only. postLedgerEntry writes a debit and credit pair in one transaction; reverseEntry links a correction.',
      'Bug: ledger entry was double posted on retry because the idempotency key was generated inside the retry loop. Move it outside.',
      'Feature: billing ledger exports daily CSV with signed amounts and the original entry id.',
    ],
  },
  {
    path: 'src/db/migrations/0003-add-index.ts',
    module: 'db',
    fns: ['up', 'down'],
    notes: [
      'Database migrations are applied by up and down in src/db/migrations. The runner records applied versions in schema_migrations.',
      'Decision: pagination cursor versus offset. Cursor pagination won for large order tables; offset stays for admin CSV exports.',
      'Debug: migration 0003 timed out because the index was created without CONCURRENTLY. Split the migration.',
    ],
  },
  {
    path: 'src/telemetry/trace.ts',
    module: 'telemetry',
    fns: ['startSpan', 'propagateContext'],
    notes: [
      'startSpan opens an OpenTelemetry span and propagateContext injects traceparent into outbound requests.',
      'Review: spans around database calls need a low-cardinality name; do not put order ids in the span name.',
      'Bug: trace context was lost across the job queue. Fix: serialize traceparent into the job payload.',
    ],
  },
  {
    path: 'docs/adr/0007-sqlite-vs-json.md',
    module: 'store',
    fns: [],
    kind: 'decision',
    notes: [
      'Decision about SQLite vs JSON: JSON wins for local-first installs with a single writer. SQLite is reconsidered if concurrent writers or full-text search become required.',
      'Trade-off review for sqlite vs json: JSON has zero native dependencies and simple backup; SQLite has indexed queries and crash-safe WAL.',
    ],
  },
];

const DECISION_TOPICS = [
  'pagination cursor versus offset',
  'embedding model choice',
  'layout worker thread threshold',
  'note retention policy',
  'api versioning strategy',
  'retry idempotency keys',
  'error response envelope',
  'session storage backend',
];

// ---------------------------------------------------------------------------
// Deterministic randomness
// ---------------------------------------------------------------------------

function fnv1a(str) {
  let h = 0x811c9dc5;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

function mulberry32(seed) {
  let a = seed >>> 0;
  return function rand() {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function rngFor(seedText) {
  return mulberry32(fnv1a(seedText));
}

function pick(rand, arr) {
  return arr[Math.floor(rand() * arr.length) % arr.length];
}

// ---------------------------------------------------------------------------
// Node id + embedding text: mirrors server/src/store.js and graph.js
// ---------------------------------------------------------------------------

function slugify(label) {
  return String(label).toLowerCase().trim().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
}

function sanitizePath(label) {
  return String(label).toLowerCase().trim().replace(/\\/g, '/');
}

function nodeIdFor(type, label, meta) {
  if ((type === 'function' || type === 'variable') && meta && typeof meta.file === 'string' && meta.file.trim()) {
    return `${type}:${sanitizePath(meta.file)}::${slugify(label)}`;
  }
  const sanitized = type === 'file' || type === 'project' ? sanitizePath(label) : slugify(label);
  return `${type}:${sanitized}`;
}

const EMBED_TEXT_CAP = 2000;

// Exact copy of store.nodeEmbedText. Key/edge/note insertion order must match
// the final store.json order, which it does because we hash after building.
function nodeEmbedText(store, id) {
  const node = store.nodes[id];
  if (!node) return '';
  const parts = [node.label || '', node.id];
  const meta = node.meta || {};
  for (const k of Object.keys(meta)) parts.push(k, String(meta[k]));
  const linked = [];
  for (const e of store.edges) {
    const other = e.source === id ? e.target : e.target === id ? e.source : null;
    if (!other) continue;
    const on = store.nodes[other];
    if (on && on.label) linked.push(on.label);
    if (linked.length >= 20) break;
  }
  if (linked.length) parts.push('linked to', ...linked);
  let text = parts.join(' ');
  for (const n of Object.values(store.notes)) {
    if (text.length >= EMBED_TEXT_CAP) break;
    if (n.parent === id && n.text) text += ' ' + n.text;
  }
  return text.slice(0, EMBED_TEXT_CAP);
}

function embedHash(text) {
  return crypto.createHash('sha1').update(text).digest('hex').slice(0, 16);
}

// ---------------------------------------------------------------------------
// Content builders
// ---------------------------------------------------------------------------

function isoAt(offset) {
  return new Date(BASE_TIME + offset).toISOString();
}

function pascal(s) {
  return s.split(/[^a-z0-9]+/i).filter(Boolean).map((w) => w[0].toUpperCase() + w.slice(1)).join('');
}

function curatedFor(project) {
  return CURATED.map((c) => ({
    ...c,
    path: `${project.root}/${c.path}`,
    notes: c.notes.map((t) => t.replaceAll('{path}', `${project.root}/${c.path}`)),
  }));
}

function buildFileDefs(project, count, rand) {
  const defs = [];
  const seen = new Set();
  for (const c of curatedFor(project)) {
    if (defs.length >= count) break;
    if (seen.has(c.path)) continue;
    seen.add(c.path);
    defs.push({ ...c, fns: [...c.fns] });
  }
  const stems = [...FILE_STEMS];
  for (let mi = 0; defs.length < count && mi < 200; mi++) {
    const mod = project.modules[mi % project.modules.length];
    const stemBase = stems[Math.floor(mi / project.modules.length) % stems.length];
    const stem = stemBase === 'index' ? 'index' : stemBase;
    const p = `${project.root}/src/${mod}/${stem}.ts`;
    if (seen.has(p)) continue;
    seen.add(p);
    defs.push({
      path: p,
      module: mod,
      fns: [],
      notes: [],
      generated: true,
    });
  }
  // Deterministic extra functions spread across files.
  for (let i = 0; i < defs.length; i++) {
    const d = defs[i];
    if (d.fns.length) continue;
    const verb = FN_VERBS[(i + Math.floor(rand() * FN_VERBS.length)) % FN_VERBS.length];
    d.fns.push(`${verb}${pascal(d.module)}${pascal(path.basename(d.path, '.ts'))}`);
  }
  return defs;
}

function buildNotesForNode(node, project, index, count, sessionId, rand) {
  const out = [];
  const pathLabel = node.meta && node.meta.file ? node.meta.file : node.label;
  for (let j = 0; j < count; j++) {
    let text;
    if (node.type === 'project') {
      text = j === 0
        ? `${project.title} project root ${node.label}. Main modules: ${project.modules.slice(0, 6).join(', ')}.`
        : `${project.title} architecture note: ${pathLabel} is the entry point for ${project.modules[(index + j) % project.modules.length]} work.`;
    } else if (node.type === 'file') {
      const templates = [
        `Bug fix in ${node.label}: ${pick(rand, ['null check', 'retry guard', 'cache eviction', 'error mapping'])} was missing when ${pick(rand, ['the upstream call timed out', 'the response was empty', 'a retry raced the first write', 'the feature flag was off'])}. Fix landed with a regression test.`,
        `API decision for ${node.label}: ${pick(rand, ['keep the response shape stable', 'return a typed error envelope', 'paginate with a cursor', 'move validation to the edge'])} and document it in the module README.`,
        `Review note on ${node.label}: ${pick(rand, ['split the pure helper out', 'add an idempotency key', 'avoid leaking internal ids', 'cover the empty input case'])} before the next release.`,
        `Debugging ${project.key}: ${node.label} logged ${pick(rand, ['a duplicate request id', 'a stale cache hit', 'a race between save and reload', 'an unexpected 429'])}; traced to ${path.basename(node.label)} and fixed locally.`,
      ];
      text = node.notes && node.notes[j % node.notes.length] ? node.notes[j % node.notes.length] : templates[j % templates.length];
    } else if (node.type === 'function' || node.type === 'variable') {
      const parent = node.meta.file ? path.basename(node.meta.file) : 'module';
      text = `${node.label} in ${parent}: ${j === 0 ? 'add a unit test for the failure path' : j === 1 ? 'review note: keep the branch small and log the error code' : 'debug note: reproduce the bug with a fake clock before changing the retry logic'}.`;
    } else if (node.type === 'decision') {
      text = `${node.label}. Context: ${project.title} needed a call before scaling. Decision recorded with alternatives, consequences, and the revisit trigger.`;
    } else {
      text = `${node.label} in ${project.title}: ${pick(rand, ['pattern used by the API layer', 'concept referenced by the store docs', 'glossary entry for new contributors', 'shared vocabulary for review notes'])}.`;
    }
    // Guarantee some variation even when a template repeats.
    if (count > 4) text += ` (note ${j + 1}/${count})`;
    out.push({
      id: `note:seed-${project.key}-${index}-${j}`,
      parent: node.id,
      text: text.trim().split(/\s+/).join(' '),
      tags: noteTags(node, j),
      model: MODELS[(index + j) % MODELS.length],
      session: sessionId,
      createdAt: isoAt(index * 3600_000 + j * 60_000 + 1),
      updatedAt: isoAt(index * 3600_000 + j * 60_000 + 1),
    });
  }
  return out;
}

function noteTags(node, j) {
  const base = [node.type];
  if (node.type === 'file') base.push('path');
  if (node.type === 'function') base.push('function');
  if (node.type === 'decision') base.push('decision');
  base.push(['bug', 'review', 'feature', 'debug'][j % 4]);
  return [...new Set(base)];
}

function embeddingFor(id, dim) {
  const rand = rngFor(`embedding:${id}`);
  const v = new Array(dim);
  for (let i = 0; i < dim; i++) {
    // Sum of uniforms: cheap deterministic bell-ish shape, bounded by ~0.15.
    const x = (rand() + rand() + rand()) / 3 - 0.5;
    v[i] = Math.round(x * 0.3 * 1e4) / 1e4;
  }
  return v;
}

// ---------------------------------------------------------------------------
// Graph construction
// ---------------------------------------------------------------------------

function buildGraph(project, index, opts) {
  const rand = rngFor(`graph:${project.key}:${opts.nodes}`);
  const nodeCount = opts.nodes;
  const fileCount = Math.max(1, Math.round(nodeCount * 0.36));
  const fnCount = Math.max(0, Math.round(nodeCount * 0.30));
  const decCount = Math.max(1, Math.round(nodeCount * 0.05));
  const conceptCount = Math.max(0, nodeCount - 1 - fileCount - fnCount - decCount);

  const nodes = [];
  const meta = { project: project.key };

  const projectNode = {
    id: nodeIdFor('project', project.key),
    type: 'project',
    label: project.title,
    meta: { path: `C:/work/${project.key}` },
    createdAt: isoAt(0),
    updatedAt: isoAt(0),
  };
  nodes.push(projectNode);

  const fileDefs = buildFileDefs(project, fileCount, rand);
  const fileNodes = fileDefs.map((d, i) => ({
    id: nodeIdFor('file', d.path),
    type: 'file',
    label: d.path,
    meta: { path: d.path, language: project.lang, module: d.module },
    createdAt: isoAt(i * 60_000 + 10),
    updatedAt: isoAt(i * 60_000 + 10),
    notes: d.notes,
  }));
  nodes.push(...fileNodes);

  const fnNodes = [];
  for (let i = 0; i < fnCount; i++) {
    const file = fileDefs[i % fileDefs.length];
    const round = Math.floor(i / fileDefs.length);
    const label = file.fns[round] || `${FN_VERBS[(i + round) % FN_VERBS.length]}${pascal(file.module)}${i}`;
    const id = nodeIdFor('function', label, { file: file.path });
    fnNodes.push({
      id,
      type: 'function',
      label,
      meta: { file: file.path, signature: `${label}(input: ${pascal(file.module)}Input): Promise<void>` },
      createdAt: isoAt(i * 45_000 + 20),
      updatedAt: isoAt(i * 45_000 + 20),
    });
  }
  nodes.push(...fnNodes);

  const conceptNodes = [];
  const patterns = ['cache key prefix', 'retry budget', 'idempotency key', 'feature flag', 'rate limit bucket', 'trace context', 'cursor pagination', 'optimistic update'];
  for (let i = 0; i < conceptCount; i++) {
    const mod = project.modules[i % project.modules.length];
    const pattern = patterns[i % patterns.length];
    const label = `${project.title} ${mod} ${pattern}`;
    conceptNodes.push({
      id: nodeIdFor('concept', `${project.key}-${mod}-${pattern}-${i}`),
      type: 'concept',
      label,
      meta: { project: project.key, module: mod, kind: 'pattern' },
      createdAt: isoAt(i * 30_000 + 30),
      updatedAt: isoAt(i * 30_000 + 30),
    });
  }
  nodes.push(...conceptNodes);

  const decisionNodes = [];
  for (let i = 0; i < decCount; i++) {
    const topic = DECISION_TOPICS[i % DECISION_TOPICS.length];
    const label = `Decision: ${topic} (${project.key}#${i + 1})`;
    decisionNodes.push({
      id: nodeIdFor('decision', label),
      type: 'decision',
      label,
      meta: { status: 'accepted', project: project.key, topic },
      createdAt: isoAt(i * 120_000 + 40),
      updatedAt: isoAt(i * 120_000 + 40),
    });
  }
  nodes.push(...decisionNodes);

  if (nodes.length !== nodeCount) {
    throw new Error(`internal node count mismatch for ${project.key}: ${nodes.length} !== ${nodeCount}`);
  }

  // ---- edges ----
  const edges = [];
  const edgeIds = new Set();
  const addEdge = (source, target, type, weight) => {
    if (source === target) return false;
    const id = `edge:${source}::${target}::${type}`;
    if (edgeIds.has(id)) return false;
    edgeIds.add(id);
    edges.push({
      id,
      source,
      target,
      type,
      weight,
      meta: {},
      createdAt: isoAt(edges.length * 1000 + 50),
    });
    return true;
  };

  for (const f of fileNodes) addEdge(projectNode.id, f.id, 'contains', 3);
  for (const f of fnNodes) {
    const fnFile = f.meta.file;
    const fileId = nodeIdFor('file', fnFile);
    addEdge(fileId, f.id, 'defines', 2);
  }
  for (const d of decisionNodes) addEdge(projectNode.id, d.id, 'contains', 1);

  let guard = 0;
  while (edges.length < opts.edges && guard++ < opts.edges * 50) {
    const roll = Math.floor(rand() * 100);
    let a, b, type, weight;
    if (roll < 34) {
      const fa = fileNodes[Math.floor(rand() * fileNodes.length)];
      const fb = fileNodes[Math.floor(rand() * fileNodes.length)];
      a = fa.id; b = fb.id; type = 'imports'; weight = 1 + (guard % 3);
    } else if (roll < 68) {
      const fa = fnNodes[Math.floor(rand() * fnNodes.length)];
      const fb = fnNodes[Math.floor(rand() * fnNodes.length)];
      a = fa.id; b = fb.id; type = 'calls'; weight = 1 + (guard % 4);
    } else if (roll < 88) {
      const ca = conceptNodes[Math.floor(rand() * conceptNodes.length)];
      const cb = conceptNodes[Math.floor(rand() * conceptNodes.length)];
      a = ca.id; b = cb.id; type = 'related'; weight = 1;
    } else {
      const d = decisionNodes[Math.floor(rand() * decisionNodes.length)];
      const f = fileNodes[Math.floor(rand() * fileNodes.length)];
      a = d.id; b = f.id; type = 'affects'; weight = 2;
    }
    addEdge(a, b, type, weight);
  }
  // Fallback: deterministic sweep so the requested edge count is exact.
  if (edges.length < opts.edges) {
    const all = nodes.map((n) => n.id);
    outer:
    for (let i = 0; i < all.length; i++) {
      for (let j = 0; j < all.length; j++) {
        if (edges.length >= opts.edges) break outer;
        addEdge(all[i], all[(j + i * 7 + 1) % all.length], 'related', 1);
      }
    }
  }
  if (edges.length !== opts.edges) {
    throw new Error(`could not reach edge count for ${project.key}: ${edges.length} !== ${opts.edges}`);
  }

  // ---- notes ----
  const notes = [];
  const baseNotes = Math.floor(opts.notes / nodeCount);
  const extra = opts.notes % nodeCount;
  const sessionId = `session:seed-${project.key}`;
  const noteOwners = nodes;
  for (let i = 0; i < noteOwners.length; i++) {
    const n = noteOwners[i];
    const count = baseNotes + (i < extra ? 1 : 0);
    if (!count) continue;
    const built = buildNotesForNode(n, project, i, count, sessionId, rand);
    notes.push(...built);
  }
  if (notes.length !== opts.notes) {
    throw new Error(`note count mismatch for ${project.key}: ${notes.length} !== ${opts.notes}`);
  }

  // Strip private build fields before the store is serialized.
  for (const n of nodes) {
    delete n._def;
    delete n.notes;
  }

  return {
    project,
    nodes,
    edges,
    notes,
    session: {
      id: sessionId,
      model: MODELS[index % MODELS.length],
      agent: index === 0 ? 'bench-node' : index === 1 ? 'bench-rust' : null,
      startedAt: isoAt(0),
      summary: `Synthetic benchmark session for ${project.title}.`,
    },
  };
}

// ---------------------------------------------------------------------------
// Store assembly
// ---------------------------------------------------------------------------

function buildStore(opts) {
  const store = {
    version: 1,
    nodes: {},
    edges: [],
    notes: {},
    sessions: {},
    log: [],
    layout: { hash: null, positions: {}, links: [] },
    tokens: { all: { calls: 0, used: 0, saved: 0 }, sessions: {} },
  };

  let embeddingCount = 0;
  for (let g = 0; g < opts.graphs; g++) {
    const project = PROJECTS[g % PROJECTS.length];
    const suffix = g >= PROJECTS.length ? `-${g + 1}` : '';
    const scaled = suffix ? { ...project, key: project.key + suffix, title: project.title + ' ' + (g + 1), root: project.root + suffix } : project;
    const built = buildGraph(scaled, g, opts);
    for (const n of built.nodes) store.nodes[n.id] = n;
    store.edges.push(...built.edges);
    for (const n of built.notes) store.notes[n.id] = n;
    store.sessions[built.session.id] = built.session;
  }

  // Embeddings after the graph and notes exist: the hash covers both.
  let nodeIndex = 0;
  for (const node of Object.values(store.nodes)) {
    nodeIndex++;
    if (nodeIndex % 19 === 0) continue; // ~95% coverage, on purpose
    const hash = embedHash(nodeEmbedText(store, node.id));
    node.embedding = {
      model: EMBED_MODEL,
      dim: opts.dim,
      v: embeddingFor(node.id, opts.dim),
      at: BASE_TIME + 86_400_000,
      hash,
      stale: false,
    };
    embeddingCount++;
  }

  return { store, embeddingCount };
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    graphs: 3,
    nodes: 400,
    notes: null,
    edges: 900,
    dim: 384,
    out: path.join(HERE, '.data', 'seed'),
    force: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = (name) => {
      const v = argv[++i];
      if (v == null) throw new Error(`missing value for ${name}`);
      return v;
    };
    if (a === '--help' || a === '-h') opts.help = true;
    else if (a === '--force') opts.force = true;
    else if (a === '--graphs') opts.graphs = Number(val(a));
    else if (a === '--nodes') opts.nodes = Number(val(a));
    else if (a === '--notes') opts.notes = Number(val(a));
    else if (a === '--edges') opts.edges = Number(val(a));
    else if (a === '--dim') opts.dim = Number(val(a));
    else if (a === '--out') opts.out = path.resolve(val(a));
    else throw new Error(`unknown option: ${a}`);
  }
  for (const k of ['graphs', 'nodes', 'edges', 'dim']) {
    if (!Number.isInteger(opts[k]) || opts[k] < 1) throw new Error(`--${k} must be a positive integer`);
  }
  if (opts.notes == null) opts.notes = opts.nodes * 3;
  if (!Number.isInteger(opts.notes) || opts.notes < 0) throw new Error('--notes must be a non-negative integer');
  return opts;
}

function usage() {
  return `memHub benchmark seeder (deterministic, no server required)

Usage:
  node bench/seed.mjs [options]

Options:
  --graphs <n>   Number of synthetic project graphs        (default: 3)
  --nodes <n>    Nodes per graph                           (default: 400)
  --notes <n>    Notes per graph                           (default: nodes * 3)
  --edges <n>    Edges per graph                           (default: 900)
  --dim <n>      Embedding dimensions                      (default: 384)
  --out <dir>    MEMHUB_DATA directory to write store.json (default: bench/.data/seed)
  --force        Overwrite an existing store.json in --out
  --help, -h     Show this help

Writes a schema-compatible store.json directly. Embedding hashes match
server/src/store.js, so a server started with MEMHUB_DATA=<dir> will not
re-embed the synthetic nodes.

Example:
  node bench/seed.mjs --graphs 3 --nodes 400
  $env:MEMHUB_DATA = "$PWD/bench/.data/seed"
  $env:MEMHUB_PORT = "4777"
  node server/src/index.js
`;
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

  const outDir = path.resolve(opts.out);
  const storeFile = path.join(outDir, 'store.json');
  if (fs.existsSync(storeFile) && !opts.force) {
    console.error(`error: ${storeFile} already exists (use --force to overwrite)`);
    process.exit(2);
  }

  const t0 = performance.now();
  const { store, embeddingCount } = buildStore(opts);
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(storeFile, JSON.stringify(store));
  const ms = performance.now() - t0;
  const bytes = fs.statSync(storeFile).size;
  const noteCount = Object.keys(store.notes).length;
  const nodeCount = Object.keys(store.nodes).length;

  console.log(`[seed] ${nodeCount} nodes, ${store.edges.length} edges, ${noteCount} notes, ${embeddingCount} embeddings (dim ${opts.dim})`);
  console.log(`[seed] wrote ${storeFile} (${(bytes / 1024 / 1024).toFixed(2)} MB) in ${ms.toFixed(0)} ms`);
  console.log('');
  console.log('PowerShell:');
  console.log(`  $env:MEMHUB_DATA = "${outDir}"`);
  console.log('  $env:MEMHUB_PORT = "4777"');
  console.log('  node server/src/index.js');
  console.log('');
  console.log('Semantic recall needs the embedding model cache. Either copy it once:');
  console.log(`  Copy-Item -Recurse server/data/llm-cache "${path.join(outDir, 'llm-cache')}"`);
  console.log('or run the server with MEMHUB_NO_EMBED=1 (token-only recall; layout still');
  console.log('uses the stored vectors).');
}

main().catch((err) => {
  console.error(`[seed] failed: ${err && err.stack ? err.stack : err}`);
  process.exit(1);
});
