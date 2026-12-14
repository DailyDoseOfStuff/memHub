'use strict';

const fs = require('fs');
const path = require('path');
const store = require('./store');

function clampHops(hops) {
  const n = Math.floor(Number(hops == null ? 2 : hops));
  return Number.isFinite(n) ? Math.max(1, Math.min(5, n)) : 2;
}

function clampLimit(limit) {
  const n = Math.floor(Number(limit == null ? 10 : limit));
  return Number.isFinite(n) && n >= 1 ? n : 10;
}

function neighbors(id, hops) {
  const s = store.getStore();
  if (!s.nodes[id]) throw new Error('node not found');
  const visited = new Set([id]);
  let frontier = [id];
  for (let depth = clampHops(hops); depth > 0; depth--) {
    const next = [];
    for (const nid of frontier) {
      for (const e of store.edgesOf(nid)) {
        const other = e.source === nid ? e.target : e.target === nid ? e.source : null;
        if (other && !visited.has(other)) {
          visited.add(other);
          next.push(other);
        }
      }
    }
    frontier = next;
  }
  return {
    center: id,
    subgraph: {
      nodes: [...visited].map((nid) => s.nodes[nid]).filter(Boolean),
      edges: s.edges.filter((e) => visited.has(e.source) && visited.has(e.target)),
    },
  };
}

// Token relevance search. Each query word scores nodes on:
//   label exact word +100 / prefix +80 / substring +60
//   meta value contains word +20
//   attached-note text contains word +40 first, +10 per extra note
//   +1 per edge (degree), recency bump: <24h +10, <7d +5
//   full-label match of the whole query +1000 (always ranks first)
// ponytail: linear scan per query; if a store ever grows past ~10k nodes,
// swap in an inverted index over label/meta/note text instead.
function search(q, limit) {
  const s = store.getStore();
  const query = String(q == null ? '' : q).trim();
  if (!query) return [];
  const ql = query.toLowerCase();
  const words = ql.split(/[^a-z0-9]+/).filter(Boolean);
  if (!words.length) return [];

  // word -> how many notes mention it, per parent node
  const noteHits = new Map(); // parentId -> { word: count }
  for (const n of Object.values(s.notes)) {
    if (n.parent == null) continue;
    const text = String(n.text || '').toLowerCase();
    if (!text) continue;
    let m = noteHits.get(n.parent);
    if (!m) noteHits.set(n.parent, (m = {}));
    for (const w of words) {
      if (text.includes(w)) m[w] = (m[w] || 0) + 1;
    }
  }

  const degree = new Map();
  for (const e of s.edges) {
    degree.set(e.source, (degree.get(e.source) || 0) + 1);
    degree.set(e.target, (degree.get(e.target) || 0) + 1);
  }
  const now = Date.now();

  const results = [];
  for (const node of Object.values(s.nodes)) {
    const ll = String(node.label || '').toLowerCase();
    let score = 0;
    for (const w of words) {
      if (ll === w) score += 100;
      else if (ll.startsWith(w)) score += 80;
      else if (ll.includes(w)) score += 60;
    }
    if (ll === ql) score += 1000;
    const idl = String(node.id || '').toLowerCase();
    if (idl && idl !== ll) {
      for (const w of words) {
        if (w.length > 2 && idl.includes(w) && !ll.includes(w)) score += 15;
      }
    }
    const metaText = node.meta && typeof node.meta === 'object' ? JSON.stringify(node.meta).toLowerCase() : '';
    if (metaText) {
      for (const w of words) {
        if (metaText.includes(w)) score += 20;
      }
    }
    const hits = noteHits.get(node.id);
    if (hits) {
      let first = false;
      for (const w of words) {
        if (hits[w]) {
          if (!first) {
            score += 40;
            first = true;
          } else score += 10;
        }
      }
    }
    // Degree tie-breaker, capped and gated on lexical relevance: the symbol
    // graph gives hub nodes 300+ edges, an uncapped +degree beat every
    // relevant node for every query. log2 keeps it a gentle nudge.
    if (score > 0) score += Math.min(8, Math.log2(1 + (degree.get(node.id) || 0)));
    const ts = Date.parse(node.updatedAt || node.createdAt || '') || 0;
    const age = ts ? now - ts : Infinity;
    if (age < 86400000) score += 10;
    else if (age < 7 * 86400000) score += 5;
    if (score > 0) results.push({ id: node.id, label: node.label, type: node.type, score });
  }
  results.sort((a, b) => b.score - a.score || (a.label < b.label ? -1 : a.label > b.label ? 1 : 0));
  return results.slice(0, clampLimit(limit));
}

// Hybrid recall for agents: token search (exact/name hits) blended with
// embedding cosine (paraphrase hits). Falls back to token-only when the
// embedder is unavailable or no node has a vector yet.
// ponytail: 0.6 semantic / 0.4 lexical is a hand-tuned prior; the eval script
// (eval/recall.js) is the knob - retune only against that golden set.
async function recall(q, limit, embedFn) {
  const k = clampLimit(limit);
  const token = search(q, k);
  if (!embedFn) return { mode: 'token', results: token };
  let qv = null;
  try {
    qv = await embedFn(String(q == null ? '' : q));
  } catch {
    qv = null;
  }
  if (!qv || !qv.length) return { mode: 'token', results: token };

  const s = store.getStore();
  const tokenById = new Map(token.map((r) => [r.id, r]));
  const maxTok = Math.max(1, ...token.map((r) => r.score));
  const merged = [];
  for (const n of Object.values(s.nodes)) {
    const v = n.embedding && n.embedding.v;
    if (!Array.isArray(v) || v.length !== qv.length) continue;
    let dot = 0, na = 0, nb = 0;
    for (let i = 0; i < qv.length; i++) {
      dot += qv[i] * v[i];
      na += qv[i] * qv[i];
      nb += v[i] * v[i];
    }
    const cos = dot / (Math.sqrt(na) * Math.sqrt(nb) || 1);
    const t = tokenById.get(n.id);
    const lex = t ? t.score / maxTok : 0;
    const exact = t && t.score >= 1000 ? 2 : 0; // exact label always outranks
    const score = exact + 0.6 * ((cos + 1) / 2) + 0.4 * lex;
    merged.push({ id: n.id, label: n.label, type: n.type, score: Math.round(score * 1000) / 1000, cos: Math.round(cos * 1000) / 1000 });
  }
  // token hits with no vector yet stay reachable, ranked below vector hits
  for (const t of token) {
    if (merged.some((m) => m.id === t.id)) continue;
    merged.push({ ...t, score: Math.round(0.4 * (t.score / maxTok) * 0.5 * 1000) / 1000, cos: null });
  }
  merged.sort((a, b) => b.score - a.score || (a.label < b.label ? -1 : a.label > b.label ? 1 : 0));
  return { mode: 'semantic', results: merged.slice(0, k) };
}

// ---------------------------------------------------------------------------
// Token-efficient recall assembly (agent-facing one-call payload).
//
// Techniques, in evidence order (LongLLMLingua question-aware keep-to-budget,
// contextual compression, MMR redundancy pruning):
//   1. rank-then-fill: hits arrive ranked, fill the budget in rank order,
//      top hit always survives whole;
//   2. near-duplicate notes are dropped payload-wide (word-set Jaccard) -
//      repeated text is the biggest silent token sink;
//   3. budget mode strips meta/updatedAt, keeps id/label/type only;
//   4. truncation is word/sentence boundary + explicit `...(+N chars)` marker
//      so the model knows it saw a prefix;
//   5. neighbor labels reranked/deduped, then cut to the remaining budget;
//   6. ~4 chars/token estimate - dependency-free, close enough for budgeting.
// Without budget: legacy full-fat payload, unchanged (back-compat).
// ---------------------------------------------------------------------------
const CHAR_TOKEN = 4; // ~4 chars per token for engine-agnostic estimation
const MIN_BUDGET = 200;
const MAX_BUDGET = 100000;
const NOTE_SOFT_CAP = 1400; // per-note char cap inside budget mode
const DEDUPE_JACCARD = 0.8;

const estTokens = (s) => Math.ceil(String(s || '').length / CHAR_TOKEN);

// Word/sentence-boundary cut that never lies: the marker says exactly how
// many chars it ate. Empty result when even a sentence head doesn't fit.
function sliceForBudget(text, maxChars) {
  const t = String(text || '');
  if (t.length <= maxChars) return { text: t, cut: null };
  if (maxChars <= 80) return { text: '', cut: t.length };
  const head = t.slice(0, maxChars);
  const dot = head.lastIndexOf('. ');
  const brk = dot >= maxChars * 0.5 ? head.slice(0, dot + 1) : head.slice(0, head.lastIndexOf(' '));
  const out = brk.trim().length > 0 ? brk : head.trim();
  return { text: `${out} ...(+${t.length - out.length} chars)`, cut: t.length - out.length };
}

function wordSet(s) {
  return new Set(String(s || '').toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 3));
}

function jaccard(a, b) {
  if (!a.size || !b.size) return 0;
  let inter = 0;
  for (const w of a) if (b.has(w)) inter++;
  return inter / (a.size + b.size - inter);
}

function neighborIdList(nid) {
  const ids = new Set();
  for (const e of store.edgesOf(nid)) {
    ids.add(e.source);
    ids.add(e.target);
  }
  ids.delete(nid);
  return ids;
}

// Budget-mode neighbor rows, token-optimized:
//   - strongest bond per neighbor (max edge weight), sorted by weight desc —
//     a truncated list keeps the most meaningful bonds first;
//   - file labels shrink to their last two path segments ("editor/app.js");
//     full label stays visible on the node itself, paths in a neighbor list
//     were the single biggest token sink (~15 tok per entry);
//   - hard cap per block: a 300-neighbor hub adds nothing past the cap.
const RECALL_MAX_NEIGHBORS = 40;

function budgetNeighbors(s, nid) {
  const best = new Map(); // otherId -> max weight
  for (const e of store.edgesOf(nid)) {
    const other = e.source === nid ? e.target : e.target === nid ? e.source : null;
    if (!other || other === nid) continue;
    const w = typeof e.weight === 'number' && e.weight > 0 ? e.weight : 1;
    if (!best.has(other) || w > best.get(other)) best.set(other, w);
  }
  return [...best]
    .sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .slice(0, RECALL_MAX_NEIGHBORS)
    .map(([x, w]) => {
      const n = s.nodes[x];
      if (!n) return null;
      let label = n.label;
      if (n.type === 'file' && label.includes('/')) {
        const segs = label.split('/');
        label = segs.length > 2 ? segs.slice(-2).join('/') : label;
      }
      // Compact string row "label*w": no id (absolute paths ~20 tok/row) and
      // no object keys — the JSON overhead was ~4 tok per row of pure syntax.
      return `${label}*${w}`;
    })
    .filter(Boolean);
}

const notesForNode = (s, nid) => Object.values(s.notes)
  .filter((n) => n.parent === nid)
  .sort((a, b) => (a.createdAt < b.createdAt ? 1 : a.createdAt > b.createdAt ? -1 : 0));

function fullNodeBlock(s, nid, node) {
  return {
    node: { id: node.id, type: node.type, label: node.label, meta: node.meta || {}, updatedAt: node.updatedAt },
    notes: notesForNode(s, nid).map((n) => ({
      text: n.text.length > 4000 ? n.text.slice(0, 4000) + `... (+${n.text.length - 4000} chars)` : n.text,
      tags: n.tags || [],
      model: n.model,
      createdAt: n.createdAt,
    })),
    neighbors: [...neighborIdList(nid)].map((x) => (s.nodes[x] ? { id: x, label: s.nodes[x].label } : { id: x })),
  };
}

// Approx serialized cost: JSON keys/braces overhead + text + per-item costs.
// No seenLabels argument: callers must dedupe the block BEFORE costing it, so
// the number equals what actually ships. (The old skip-if-seen logic ran
// after dedupeLabels had already registered every label, silently charging
// zero for all neighbor labels and corrupting the savings ledger.)
function headerCost(block) {
  const n = block && block.node;
  if (!n) return 16;
  let chars = 36 + String(n.id || '').length + String(n.type || '').length + String(n.label || '').length;
  if (n.meta && Object.keys(n.meta).length) chars += JSON.stringify(n.meta).length + 8;
  return Math.ceil(chars / CHAR_TOKEN);
}

function blockCost(block) {
  let t = headerCost(block);
  for (const n of block.notes) t += estTokens(n) + 2; // compact string row
  for (const nb of block.neighbors) t += estTokens(nb) + 2; // "label*w" string row
  return t;
}

// Greedily shrink a block to a token ceiling. Returns false when nothing fits.
// Costs must mirror blockCost exactly (compact string rows).
function notesCost(block) {
  return headerCost(block) + block.notes.reduce((a, n) => a + estTokens(n) + 2, 0);
}

function fitBlock(block, maxTokens, stats) {
  const hCost = headerCost(block);
  if (maxTokens < hCost + 8) return false; // header + at least a couple of neighbor rows
  while (block.notes.length > 1 && notesCost(block) > maxTokens) {
    block.notes.pop();
    stats.notesDropped++;
  }
  if (block.notes.length === 1 && notesCost(block) > maxTokens) {
    const sl = sliceForBudget(block.notes[0].replace(/ \.\.\.\(\+\d+ chars\)$/, ''), Math.max(0, (maxTokens - hCost - 24) * CHAR_TOKEN));
    if (!sl.text || !sl.text.trim()) { block.notes.pop(); stats.notesDropped++; }
    else block.notes[0] = sl.text;
  }
  if (!block.notes.length) {
    headerOnlyFit(block, maxTokens);
    return blockCost(block) <= maxTokens;
  }
  let spent = notesCost(block);
  const keep = [];
  for (const nb of block.neighbors) {
    const c = estTokens(nb) + 2;
    if (spent + c <= maxTokens) { keep.push(nb); spent += c; }
  }
  block.neighbors = keep;
  return spent <= maxTokens;
}

function recallContext(hits, opts) {
  const s = store.getStore();
  const budgetRaw = opts && opts.budget != null ? Math.floor(Number(opts.budget)) : null;
  const out = [];
  const stats = { used: 0, notesDropped: 0, dupesDropped: 0, nodesDropped: 0 };

  // Symbol hits (function/variable) ship their parent file right after them:
  // a function block's neighbors are its *usages*, but the sibling symbols it
  // lives next to are the context that makes the hit navigable. Parents are
  // appended after the direct hits so they never displace a ranked hit.
  const seenHit = new Set();
  const enriched = [];
  for (const hit of hits || []) {
    const id = hit && hit.id;
    if (!id || seenHit.has(id) || !s.nodes[id]) continue;
    seenHit.add(id);
    enriched.push(hit);
    for (const e of store.edgesOf(id)) {
      // defines edge: file -> symbol
      if (e.type === 'defines' && e.target === id && !seenHit.has(e.source)) {
        seenHit.add(e.source);
        enriched.push({ id: e.source });
      }
    }
  }

  if (budgetRaw == null) {
    for (const hit of enriched) {
      const node = s.nodes[hit && hit.id];
      if (node) out.push(fullNodeBlock(s, hit.id, node));
    }
    return { nodes: out, tokens: null };
  }

  const budget = Math.max(MIN_BUDGET, Math.min(MAX_BUDGET, budgetRaw));
  // Ranking rows cost tokens too. On a tight budget, ship fewer ranked hits
  // (parents first to go, they ride at the back) instead of promising a cap
  // and then blowing it.
  const rankCostOf = (list) => {
    let c = 0;
    for (const hit of list) {
      if (!hit) continue;
      const n = s.nodes[hit.id];
      c += estTokens(hit.id) + estTokens(n ? n.label : '') + 18; // row keys + type/score
    }
    return c;
  };
  let ranked = enriched;
  // Keep trimming until every remaining hit can fund a meaningful block
  // (~70 tok: header + a few neighbor rows). Without this the ranking array
  // alone could eat a tight budget and leave every block starved.
  while (ranked.length > 1 && Math.floor((budget - rankCostOf(ranked)) / ranked.length) < 70) {
    ranked = ranked.slice(0, -1);
  }
  // Full-fat cost of the same hits (what a non-budgeted recall would ship) —
  // the denominator of the savings bar. Same estTokens basis as stats.used.
  let fullCost = 0;
  for (const hit of ranked) {
    const n = s.nodes[hit && hit.id];
    if (n) fullCost += estTokens(JSON.stringify(fullNodeBlock(s, hit.id, n)));
  }
  // The ranking array rides above the blocks in the same response; count it
  // or the ledger understates what actually shipped.
  const rankCost = rankCostOf(ranked);
  // Blocks must fit in the budget LEFT OVER after the ranking array. The
  // floor is small (a header always fits): the old MIN_BUDGET floor here
  // plus rankCost could push the reported total past the caller's cap.
  const effBudget = Math.max(40, budget - rankCost);
  const seenWordSets = [];
  const seenLabels = new Set();
  let first = true;

  for (const hit of ranked) {
    const nid = hit && hit.id;
    const node = s.nodes[nid];
    if (!node) continue;

    const block = {
      // Budget-mode compaction: header drops updatedAt, notes and neighbors
      // are plain strings. Provenance/tags stay available via full mode.
      node: first
        ? { id: node.id, type: node.type, label: node.label, meta: node.meta || {} }
        : { id: node.id, type: node.type, label: node.label },
      notes: notesForNode(s, nid).map((n) => sliceForBudget(n.text, NOTE_SOFT_CAP).text),
      neighbors: budgetNeighbors(s, nid),
    };

    // payload-wide redundancy prune (MMR-lite)
    const kept = [];
    for (const n of block.notes) {
      const ws = wordSet(n); // budget-mode notes are plain strings
      if (seenWordSets.some((w) => jaccard(w, ws) >= DEDUPE_JACCARD)) { stats.dupesDropped++; continue; }
      seenWordSets.push(ws);
      kept.push(n);
    }
    block.notes = kept;

    const remaining = effBudget - stats.used;
    // Fair-share allocation: rank-1 may use up to 2x its share, later blocks
    // get remaining/blocksLeft. Without this, one note-heavy hub starves the
    // tail and whole hits get dropped (nodesDropped) for zero context gain.
    const softShare = Math.floor(effBudget / Math.max(1, ranked.length));
    const allowance = first
      ? Math.min(effBudget, softShare * 2)
      : Math.max(0, Math.min(remaining, Math.ceil(remaining / Math.max(1, ranked.length - out.length))));
    // Dedupe FIRST: what ships is the post-dedupe block, so fitting and the
    // ledger must both see the final payload.
    dedupeLabels(block, seenLabels);
    if (first) {
      // top hit keeps its freshest notes; over-budget notes get sliced off
      while (block.notes.length > 1 && blockCost(block) > allowance) {
        block.notes.pop();
        stats.notesDropped++;
      }
      if (block.notes.length === 1 && blockCost(block) > allowance) {
        const last = block.notes[0];
        const sl = sliceForBudget(last.replace(/ \.\.\.\(\+\d+ chars\)$/, ''), Math.max(0, (allowance - 40) * CHAR_TOKEN));
        if (!sl.text) { block.notes.pop(); stats.notesDropped++; }
        else block.notes[0] = sl.text;
      }
      if (!block.notes.length) { headerOnlyFit(block, allowance); }
      // last resort on a tight cap: neighbors off, header alone
      if (blockCost(block) > allowance) { block.neighbors = []; }
      stats.used += blockCost(block);
      out.push(block);
    } else if (blockCost(block) <= allowance) {
      stats.used += blockCost(block);
      out.push(block);
    } else {
      const before = block.notes.length;
      const fit = fitBlock(block, allowance, stats);
      if (fit) {
        stats.used += blockCost(block);
        stats.nodesDropped += 0;
        out.push(block);
      } else {
        stats.nodesDropped++;
        stats.notesDropped += before;
      }
    }
    first = false;
  }
  stats.full = fullCost;
  stats.used += rankCost;
  stats.saved = Math.max(0, fullCost - stats.used);
  stats.savedPct = fullCost > 0 ? Math.round((stats.saved / fullCost) * 100) : 0;
  if (opts.recordLedger !== false) store.recordTokens(opts.session, stats.used, stats.saved, opts.agent);
  // (HTTP server path records internally; MCP passes recordLedger:false and
  // POSTs the record to the server instead — one writer, no clobber races.)
  // rankedHits = the hit list that actually got blocks (tight budgets trim
  // lower hits so the ranking array + blocks stay inside the cap); callers
  // must ship THIS as the ranking array or the payload outruns the ledger.
  return { nodes: out, rankedHits: ranked, tokens: stats };
}

// When even the top note can't fit, the block degrades to header + neighbors
// (labels are the cheapest meaning-per-token in the payload).
// Runs after dedupeLabels, so every label here is fresh and will ship.
function headerOnlyFit(block, remaining) {
  block.notes = [];
  const keep = [];
  let spent = headerCost(block);
  for (const nb of block.neighbors) {
    const c = estTokens(nb) + 2;
    if (spent + c <= remaining) { keep.push(nb); spent += c; }
  }
  block.neighbors = keep;
}

// Mark labels already emitted; later blocks keep only fresh labels
// (a label seen twice costs extra tokens for zero new context).
// Neighbor rows may be objects ({label}) or compact strings ("label*w").
function dedupeLabels(block, seenLabels) {
  if (!seenLabels) return;
  block.neighbors = block.neighbors.filter((nb) => {
    const key = typeof nb === 'string' ? nb : nb && nb.label;
    if (key == null) return true;
    if (seenLabels.has(key)) return false;
    seenLabels.add(key);
    return true;
  });
}

// Plain-language "what is this node holding" card: identity, what it stores
// (a `desc` meta value wins verbatim), what branches out of it and how strong
// those bonds are, plus its recorded provenance. UI-only payload — it rides
// /api/node, never budgeted recall, so the token-savings math stays fixed.
const TYPE_PURPOSE = {
  project: 'core of a project galaxy — its branches point to the files and concepts it holds',
  file: 'Holds a file: its saved context lives in the attached notes and meta',
  function: 'Holds a function or class found by the codegraph importer, linked to its file and the files that use it',
  variable: 'Holds a module-level variable or constant found by the codegraph importer, linked to its file and the files that use it',
  concept: 'Holds an abstract idea used to tie related topics together',
  person: 'Holds facts about a person',
  decision: 'Holds a decision and the reasoning behind it',
  session: 'Holds one agent or model session',
  note: 'Holds a standalone note',
};

function describe(node, s) {
  if (!node) return '';
  const parts = [`${node.label} is a ${node.type} node. ${TYPE_PURPOSE[node.type] || 'A stored memory point.'}`];
  const meta = node.meta && typeof node.meta === 'object' ? node.meta : {};
  if (typeof meta.desc === 'string' && meta.desc.trim()) {
    parts.push(`Purpose: ${meta.desc.trim()}`);
  } else if (Object.keys(meta).length) {
    parts.push(`Holds: ${Object.entries(meta).map(([k, v]) => `${k}=${v}`).join(', ')}`);
  }
  const nbIds = [];
  for (const e of s.edges) {
    if (e.source === node.id && s.nodes[e.target]) nbIds.push(e.target);
    else if (e.target === node.id && s.nodes[e.source]) nbIds.push(e.source);
  }
  if (nbIds.length) {
    const byType = {};
    for (const x of nbIds) {
      const t = (s.nodes[x] && s.nodes[x].type) || 'unknown';
      byType[t] = (byType[t] || 0) + 1;
    }
    const top = Object.entries(byType).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).map(([t, c]) => `${c} ${t}`).join(', ');
    parts.push(`Branches: ${nbIds.length} connection${nbIds.length === 1 ? '' : 's'} (${top}) — distance on the map mirrors bond strength, so close stars are the strongest matches.`);
  } else {
    parts.push('No branches yet: an unattached star — add edges to place it in a galaxy.');
  }
  const nNotes = Object.values(s.notes).filter((n) => n.parent === node.id).length;
  if (nNotes) parts.push(`Context bank: ${nNotes} attached note${nNotes === 1 ? '' : 's'} hold its detailed memory.`);
  return parts.join(' ');
}

function stats() {
  const s = store.getStore();
  const byType = {};
  for (const n of Object.values(s.nodes)) byType[n.type] = (byType[n.type] || 0) + 1;
  const degree = new Map();
  for (const e of s.edges) {
    degree.set(e.source, (degree.get(e.source) || 0) + 1);
    degree.set(e.target, (degree.get(e.target) || 0) + 1);
  }
  const topConnected = Object.values(s.nodes)
    .map((n) => ({ id: n.id, label: n.label, type: n.type, degree: degree.get(n.id) || 0 }))
    .sort((a, b) => b.degree - a.degree || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
    .slice(0, 10);
  return {
    nodes: Object.keys(s.nodes).length,
    edges: s.edges.length,
    notes: Object.keys(s.notes).length,
    byType,
    topConnected,
  };
}

function makeBackupFile() {
  const { DATA_DIR } = require('./paths');
  const dir = DATA_DIR;
  fs.mkdirSync(dir, { recursive: true });
  const ts = new Date().toISOString().replace(/[:.]/g, '-');
  const file = path.join(dir, `backup-${ts}.json`);
  fs.writeFileSync(file, JSON.stringify(store.getStore(), null, 2));
  return { ok: true, file };
}

module.exports = { neighbors, search, recall, recallContext, describe, stats, makeBackupFile };

