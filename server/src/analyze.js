'use strict';

// Graph intelligence on top of the store: hubs (god nodes), communities,
// surprising cross-community links, import cycles, shortest paths, explain and
// scoped query. Pure functions over the store shape, so the REST API, MCP and
// the CLI all return the same answers.
//
// Edges carry an optional meta.confidence: EXTRACTED (literal in the source or
// explicitly stored) or INFERRED (resolved by a heuristic such as word usage).
// Old stores have no tag; they are treated as EXTRACTED.

const CONFIDENCE = { EXTRACTED: 1, INFERRED: 0.6 };
const IMPORT_TYPES = new Set(['imports', 'import', 'calls', 'call', 'depends-on', 'depends_on', 'inherits', 'extends']);
const STRUCTURAL_TYPES = new Set(['defines', 'contains', 'imports', 'calls', 'inherits', 'mixes_in', 'depends-on']);

function confidenceOf(edge) {
  const c = edge && edge.meta && edge.meta.confidence;
  return c === 'INFERRED' ? 'INFERRED' : 'EXTRACTED';
}

function weightOf(edge) {
  const w = Number(edge && edge.weight);
  return Number.isFinite(w) && w > 0 ? w : 1;
}

function adjacency(s) {
  const adj = new Map();
  const add = (a, b, edge) => {
    let list = adj.get(a);
    if (!list) adj.set(a, (list = []));
    list.push({ id: b, edge });
  };
  for (const e of s.edges || []) {
    if (!e || !e.source || !e.target) continue;
    add(e.source, e.target, e);
    if (e.target !== e.source) add(e.target, e.source, e);
  }
  return adj;
}

function degreeMap(s) {
  const deg = new Map();
  for (const e of s.edges || []) {
    deg.set(e.source, (deg.get(e.source) || 0) + 1);
    if (e.target !== e.source) deg.set(e.target, (deg.get(e.target) || 0) + 1);
  }
  return deg;
}

// Weighted, confidence-aware degree. Structural edges (definition, import,
// call) count 1.5x because they describe how the code actually flows; generic
// "related" links are weaker evidence of importance.
function godNodes(s, limit) {
  const k = Math.max(1, Math.min(200, Number(limit) || 10));
  const score = new Map();
  const degree = new Map();
  for (const e of s.edges || []) {
    const bonus = STRUCTURAL_TYPES.has(e.type) ? 1.5 : 1;
    const v = weightOf(e) * (CONFIDENCE[confidenceOf(e)] || 1) * bonus;
    score.set(e.source, (score.get(e.source) || 0) + v);
    degree.set(e.source, (degree.get(e.source) || 0) + 1);
    if (e.target !== e.source) {
      score.set(e.target, (score.get(e.target) || 0) + v);
      degree.set(e.target, (degree.get(e.target) || 0) + 1);
    }
  }
  const rows = [...score.entries()]
    .map(([id, sc]) => {
      const n = (s.nodes || {})[id];
      if (!n) return null;
      return {
        id,
        label: n.label || id,
        type: n.type || 'concept',
        score: Math.round(sc * 100) / 100,
        degree: degree.get(id) || 0,
      };
    })
    .filter(Boolean)
    .sort((a, b) => b.score - a.score || b.degree - a.degree || (a.id < b.id ? -1 : 1));
  return rows.slice(0, k);
}

// Deterministic greedy-modularity partition (Louvain local moving without the
// aggregation passes). Weighted by edge weight and confidence; nodes move to
// the neighbour community with the best modularity gain, ties break on the
// smallest community key, and node order is sorted. Stable across runs and
// engines without a random seed.
function partitionGroups(s) {
  const ids = Object.keys(s.nodes || {}).sort();
  const adj = adjacency(s);
  const comm = new Map(ids.map((id) => [id, id]));
  const k = new Map();
  let m2 = 0;
  for (const e of s.edges || []) {
    const w = weightOf(e) * (CONFIDENCE[confidenceOf(e)] || 1);
    m2 += e.source === e.target ? 2 * w : 2 * w;
    k.set(e.source, (k.get(e.source) || 0) + w);
    k.set(e.target, (k.get(e.target) || 0) + w);
  }
  const tot = new Map(ids.map((id) => [id, k.get(id) || 0]));
  // Resolution < 1 prefers fewer, larger subsystems. One flat pass otherwise
  // shatters a 10k-node code graph into hundreds of near-singletons.
  const RESOLUTION = 0.08;
  if (m2 > 0) {
    for (let pass = 0; pass < 10; pass++) {
      let moved = 0;
      for (const id of ids) {
        const cur = comm.get(id);
        const ki = k.get(id) || 0;
        if (!ki) continue;
        const weights = new Map();
        for (const link of adj.get(id) || []) {
          const c = comm.get(link.id);
          if (!c) continue;
          const w = weightOf(link.edge) * (CONFIDENCE[confidenceOf(link.edge)] || 1);
          weights.set(c, (weights.get(c) || 0) + w);
        }
        let best = cur;
        let bestGain = (weights.get(cur) || 0) - (RESOLUTION * ki * (tot.get(cur) || 0)) / m2;
        for (const [c, w] of weights) {
          if (c === cur) continue;
          const gain = w - (RESOLUTION * ki * (tot.get(c) || 0)) / m2;
          if (gain > bestGain + 1e-12 || (Math.abs(gain - bestGain) <= 1e-12 && c < best)) {
            best = c;
            bestGain = gain;
          }
        }
        if (best !== cur) {
          tot.set(cur, (tot.get(cur) || 0) - ki);
          tot.set(best, (tot.get(best) || 0) + ki);
          comm.set(id, best);
          moved++;
        }
      }
      if (!moved) break;
    }
  }
  const groups = new Map();
  for (const id of ids) {
    const l = comm.get(id);
    let g = groups.get(l);
    if (!g) groups.set(l, (g = []));
    g.push(id);
  }
  // Fold very small communities into their strongest neighbour: a 10k-node
  // code graph legitimately has fragments, but a wiki page per 1-2 symbols is
  // noise. Singletons with no edge stay as they are.
  const MIN_SIZE = 4;
  const groupOf = new Map();
  for (const [key, members] of groups) for (const id of members) groupOf.set(id, key);
  const small = [...groups.entries()].filter(([, m]) => m.length < MIN_SIZE).sort((a, b) => a[1].length - b[1].length || (a[0] < b[0] ? -1 : 1));
  for (const [key, members] of small) {
    if (!groups.has(key)) continue;
    const targetW = new Map();
    for (const id of members) {
      for (const link of adj.get(id) || []) {
        const c = groupOf.get(link.id);
        if (!c || c === key) continue;
        const w = weightOf(link.edge) * (CONFIDENCE[confidenceOf(link.edge)] || 1);
        targetW.set(c, (targetW.get(c) || 0) + w);
      }
    }
    let target = null;
    let bestW = -1;
    for (const [c, w] of targetW) {
      if (w > bestW || (w === bestW && (!target || c < target))) { target = c; bestW = w; }
    }
    if (!target) continue;
    groups.get(target).push(...members);
    for (const id of members) groupOf.set(id, target);
    groups.delete(key);
  }
  return [...groups.entries()].map(([key, members]) => ({ key, members }));
}

function communities(s, limit) {
  const deg = degreeMap(s);
  const rankOf = (id) => deg.get(id) || 0;
  const sorted = partitionGroups(s)
    .map((g) => {
      const anchor = g.members.slice().sort((a, b) => rankOf(b) - rankOf(a) || (a < b ? -1 : 1))[0];
      return { ...g, anchor };
    })
    .sort((a, b) => b.members.length - a.members.length || (a.key < b.key ? -1 : 1));
  const cap = Math.max(1, Math.min(500, Number(limit) || 50));
  return sorted.slice(0, cap).map((g, i) => {
    const node = (s.nodes || {})[g.anchor] || {};
    const memberSet = new Set(g.members);
    const internal = (s.edges || []).filter((e) => memberSet.has(e.source) && memberSet.has(e.target)).length;
    const possible = g.members.length > 1 ? (g.members.length * (g.members.length - 1)) / 2 : 1;
    return {
      id: `c${i + 1}`,
      label: node.label || node.type || g.key,
      size: g.members.length,
      cohesion: Math.round((internal / possible) * 1000) / 1000,
      anchor: g.anchor,
      members: g.members.slice(0, 20),
    };
  });
}

// A link that joins two otherwise separate communities is a surprising one.
// Score favours low-degree endpoints (a bridge, not a hub) and typed edges.
function surprisingConnections(s, limit) {
  const k = Math.max(1, Math.min(100, Number(limit) || 10));
  // Full membership: communities() caps its member sample for presentation.
  const full = new Map();
  for (const c of communityPartition(s)) for (const id of c.members) full.set(id, c.id);
  const deg = degreeMap(s);
  const rows = [];
  for (const e of s.edges || []) {
    const a = full.get(e.source);
    const b = full.get(e.target);
    if (!a || !b || a === b) continue;
    const da = deg.get(e.source) || 1;
    const db = deg.get(e.target) || 1;
    const base = weightOf(e) * (CONFIDENCE[confidenceOf(e)] || 1);
    const score = (base * (STRUCTURAL_TYPES.has(e.type) ? 1.4 : 1)) / (1 + Math.min(da, db));
    const ns = s.nodes || {};
    rows.push({
      source: e.source,
      target: e.target,
      sourceLabel: (ns[e.source] || {}).label || e.source,
      targetLabel: (ns[e.target] || {}).label || e.target,
      type: e.type || 'related',
      confidence: confidenceOf(e),
      communities: [a, b],
      score: Math.round(score * 1000) / 1000,
    });
  }
  rows.sort((x, y) => y.score - x.score || (x.source < y.source ? -1 : 1));
  return rows.slice(0, k);
}

// Full, uncapped partition (communities() caps and labels for presentation).
function communityPartition(s) {
  return partitionGroups(s);
}

function findImportCycles(s, limit) {
  const k = Math.max(1, Math.min(100, Number(limit) || 10));
  const out = new Map();
  for (const e of s.edges || []) {
    if (!IMPORT_TYPES.has(e.type)) continue;
    let list = out.get(e.source);
    if (!list) out.set(e.source, (list = []));
    list.push(e.target);
  }
  const color = new Map();
  const stack = [];
  const cycles = [];
  const seen = new Set();
  const visit = (id) => {
    if (cycles.length >= k) return;
    color.set(id, 1);
    stack.push(id);
    for (const next of (out.get(id) || []).sort()) {
      if (cycles.length >= k) break;
      const c = color.get(next) || 0;
      if (c === 0) visit(next);
      else if (c === 1) {
        const at = stack.lastIndexOf(next);
        if (at >= 0) {
          const path = stack.slice(at).concat(next);
          const key = [...path].sort().join('|');
          if (!seen.has(key)) {
            seen.add(key);
            cycles.push(path);
          }
        }
      }
    }
    stack.pop();
    color.set(id, 2);
  };
  for (const id of [...out.keys()].sort()) {
    if ((color.get(id) || 0) === 0) visit(id);
  }
  const ns = s.nodes || {};
  return cycles.map((path) => ({
    hops: path.length - 1,
    nodes: path.map((id) => ({ id, label: (ns[id] || {}).label || id, type: (ns[id] || {}).type || 'concept' })),
  }));
}

function shortestPath(s, from, to) {
  const src = resolve(s, from);
  const dst = resolve(s, to);
  if (!src || !dst) {
    return { error: !src ? `node not found: ${from}` : `node not found: ${to}`, from: src, to: dst };
  }
  if (src === dst) {
    return { from: src, to: dst, hops: 0, confidence: 'EXTRACTED', path: [{ id: src }], edges: [] };
  }
  const adj = adjacency(s);
  const prev = new Map([[src, null]]);
  const queue = [src];
  let head = 0;
  while (head < queue.length) {
    const id = queue[head++];
    if (id === dst) break;
    for (const link of adj.get(id) || []) {
      if (prev.has(link.id)) continue;
      prev.set(link.id, { id, edge: link.edge });
      queue.push(link.id);
    }
  }
  if (!prev.has(dst)) return { from: src, to: dst, hops: null, path: [], edges: [], error: 'no path' };
  const nodes = [];
  const edges = [];
  const ns = s.nodes || {};
  let cur = dst;
  while (cur !== null) {
    nodes.push({ id: cur, label: (ns[cur] || {}).label || cur, type: (ns[cur] || {}).type || 'concept' });
    const p = prev.get(cur);
    if (p) edges.push({ source: p.id, target: cur, type: p.edge.type || 'related', weight: weightOf(p.edge), confidence: confidenceOf(p.edge) });
    cur = p ? p.id : null;
  }
  nodes.reverse();
  edges.reverse();
  const confidence = edges.some((e) => e.confidence === 'INFERRED') ? 'INFERRED' : 'EXTRACTED';
  return { from: src, to: dst, hops: edges.length, confidence, path: nodes, edges };
}

// Resolve an exact id, then a unique case-insensitive id/label match.
function resolve(s, raw) {
  const id = String(raw == null ? '' : raw);
  if (!id) return null;
  if ((s.nodes || {})[id]) return id;
  const low = id.toLowerCase();
  const ids = Object.keys(s.nodes || {});
  const byId = ids.filter((x) => x.toLowerCase() === low);
  if (byId.length === 1) return byId[0];
  const byLabel = ids.filter((x) => String((s.nodes[x] || {}).label || '').toLowerCase() === low);
  return byLabel.length === 1 ? byLabel[0] : null;
}

function explain(s, rawId) {
  const id = resolve(s, rawId);
  if (!id) return { error: `node not found: ${rawId}` };
  const n = s.nodes[id];
  const adj = adjacency(s);
  const links = (adj.get(id) || []).slice().sort((a, b) => weightOf(b.edge) - weightOf(a.edge));
  const partition = communityPartition(s);
  let community = null;
  let index = 0;
  for (const c of partition) {
    if (c.members.includes(id)) {
      community = c.key;
      break;
    }
    index++;
  }
  const members = community ? (partition.find((c) => c.key === community) || { members: [] }).members : [];
  const notes = Object.values(s.notes || {}).filter((x) => x.parent === id);
  const types = new Map();
  for (const link of links) types.set(link.edge.type || 'related', (types.get(link.edge.type || 'related') || 0) + 1);
  return {
    id,
    label: n.label || id,
    type: n.type || 'concept',
    meta: n.meta || {},
    degree: links.length,
    community: community ? { id: `c${index + 1}`, key: community, size: members.length } : null,
    notes: notes.length,
    edgeTypes: [...types.entries()].sort((a, b) => b[1] - a[1]).map(([type, count]) => ({ type, count })),
    neighbors: links.slice(0, 15).map((l) => ({
      id: l.id,
      label: ((s.nodes || {})[l.id] || {}).label || l.id,
      type: ((s.nodes || {})[l.id] || {}).type || 'concept',
      edge: l.edge.type || 'related',
      weight: weightOf(l.edge),
      confidence: confidenceOf(l.edge),
      direction: l.edge.source === id ? 'out' : 'in',
    })),
  };
}

// Scoped subgraph for a natural-language question: token/semantic rank via the
// caller-supplied ranker (usually graph.recall), then a bounded BFS expansion.
function scope(s, hits, opts) {
  const hops = Math.max(0, Math.min(2, Number(opts && opts.hops) || 1));
  const maxNodes = Math.max(1, Math.min(500, Number(opts && opts.limit) || 40));
  const adj = adjacency(s);
  const ns = s.nodes || {};
  const picked = new Map();
  const queue = [];
  for (const hit of hits || []) {
    if (!ns[hit.id]) continue;
    picked.set(hit.id, { id: hit.id, label: ns[hit.id].label || hit.id, type: ns[hit.id].type || 'concept', score: hit.score || 0, depth: 0 });
    queue.push(hit.id);
  }
  let head = 0;
  while (head < queue.length && picked.size < maxNodes) {
    const id = queue[head++];
    const depth = picked.get(id).depth;
    if (depth >= hops) continue;
    for (const link of adj.get(id) || []) {
      if (picked.size >= maxNodes) break;
      if (picked.has(link.id)) continue;
      picked.set(link.id, {
        id: link.id,
        label: (ns[link.id] || {}).label || link.id,
        type: (ns[link.id] || {}).type || 'concept',
        score: 0,
        depth: depth + 1,
      });
      queue.push(link.id);
    }
  }
  const ids = new Set(picked.keys());
  const edges = (s.edges || []).filter((e) => ids.has(e.source) && ids.has(e.target)).map((e) => ({
    source: e.source, target: e.target, type: e.type || 'related', weight: weightOf(e), confidence: confidenceOf(e),
  }));
  return { nodes: [...picked.values()], edges };
}

function summary(s, opts) {
  const o = opts || {};
  const typeCounts = {};
  for (const n of Object.values(s.nodes || {})) typeCounts[n.type || 'concept'] = (typeCounts[n.type || 'concept'] || 0) + 1;
  const edgeTypes = {};
  let extracted = 0;
  let inferred = 0;
  for (const e of s.edges || []) {
    edgeTypes[e.type || 'related'] = (edgeTypes[e.type || 'related'] || 0) + 1;
    if (confidenceOf(e) === 'INFERRED') inferred++;
    else extracted++;
  }
  return {
    nodes: Object.keys(s.nodes || {}).length,
    edges: (s.edges || []).length,
    notes: Object.keys(s.notes || {}).length,
    nodeTypes: typeCounts,
    edgeTypes,
    confidence: { extracted, inferred },
    godNodes: godNodes(s, o.god || 10),
    communities: communities(s, o.communities || 20),
    cycles: findImportCycles(s, o.cycles || 10),
    surprising: surprisingConnections(s, o.surprising || 10),
  };
}

module.exports = {
  confidenceOf,
  weightOf,
  godNodes,
  communities,
  communityPartition,
  surprisingConnections,
  findImportCycles,
  shortestPath,
  explain,
  scope,
  summary,
  resolve,
};
