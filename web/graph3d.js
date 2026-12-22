/* memHub 3D context universe. Same constructor contract as ForceGraph / Graph2D
   (onSelect, onFocus, setData, setFilter, select, focusNeighborhood).

   High-scale renderer:
   - GPU SDF Sphere Impostors via THREE.Points + ShaderMaterial (1 vertex/node)
   - O(1) GPU-side 4-tier semantic zoom LOD culling via uniforms (zero CPU loops)
   - O(1) edge LOD via tier-sorted LineSegments + BufferGeometry.setDrawRange
   - O(1) average picking via uniform 3D spatial hash grid (SpatialGrid3D)
   - Zero-allocation O(N+E) CSR label propagation & histogram bounds */
(function () {
  'use strict';
  const root = typeof window !== 'undefined' ? window : globalThis;
  const MIN_COS = 0.35, KNN_K = 6, MAX_SIM_NODES = 2000;
  const LARGE_NODES = 1; // Always use GPU Points + LineSegments when THREE is loaded
  const NODE_REL_SIZE = 4.4;
  const MAX_PULSE_RINGS = 24;
  const COORDS = ['x', 'y', 'z', 'vx', 'vy', 'vz'];
  const TYPE = {
    project: '#a78bfa',
    folder: '#38bdf8',
    file: '#60a5fa',
    function: '#22d3ee',
    variable: '#2dd4bf',
    concept: '#f472b6',
    person: '#fbbf24',
    decision: '#34d399',
    session: '#f87171',
    note: '#94a3b8',
  };
  const idOf = (x) => (x && typeof x === 'object' ? x.id : x);
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const escLabel = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ESC[c]);
  const PALETTE = ['#4E79A7', '#F28E2B', '#E15759', '#76B7B2', '#59A14F', '#EDC948', '#B07AA1', '#FF9DA7', '#9C755F', '#BAB0AC'];
  const communityColor = (i) => PALETTE[Math.abs(i) % PALETTE.length];

  function isFolderNode(n) {
    if (!n) return false;
    return n.type === 'folder' || Boolean(n.meta && (n.meta.isDir || n.meta.dir));
  }

  /**
   * 4-tier semantic zoom hierarchy:
   * 0 = macro (project, decision, concept, person, session)
   * 1 = folders, files, notes
   * 2 = functions / methods / classes
   * 3 = variables / constants / fine symbols
   */
  function nodeTier(n) {
    if (!n) return 2;
    const t = n.type;
    if (t === 'project' || t === 'decision' || t === 'concept' || t === 'person' || t === 'session') return 0;
    if (t === 'folder' || t === 'file' || t === 'note') return 1;
    if (t === 'function') return 2;
    if (t === 'variable') return 3;
    if (Number.isInteger(n._tier) && n._tier >= 0 && n._tier <= 3) return n._tier;
    return 2;
  }

  /**
   * Strict hierarchical node radius ensuring:
   * radius(project) > radius(folder) > radius(file) > radius(function) > radius(variable)
   */
  function nodeRadius(n) {
    if (!n) return 4.4;
    const d = Math.max(0, (n._deg != null ? n._deg : n.deg) || 0);
    const sd = Math.sqrt(d);
    if (n.type === 'project') return 14.5 + Math.min(3.5, sd * 0.45);
    if (isFolderNode(n)) return 8.4 + Math.min(1.8, sd * 0.30);
    const t = n.type;
    if (t === 'decision' || t === 'concept' || t === 'person' || t === 'session') {
      return 7.2 + Math.min(2.6, sd * 0.40);
    }
    if (t === 'file') return 5.5 + Math.min(2.0, sd * 0.35);
    if (t === 'note') return 4.4 + Math.min(1.0, sd * 0.25);
    if (t === 'variable') return 1.4 + Math.min(0.7, sd * 0.18);
    return 2.4 + Math.min(1.1, sd * 0.25);
  }

  function clamp01(v) { return v <= 0 ? 0 : v >= 1 ? 1 : v; }

  /**
   * Compute 4-tier semantic LOD scales, active max edge tier, and HUD badge label
   * from normalized camera distance ratio.
   */
  function computeLodState(distRatio, focused) {
    if (focused) {
      return { t1Scale: 1, t2Scale: 1, t3Scale: 1, maxTier: 3, label: 'All Details' };
    }
    const r = Number.isFinite(distRatio) ? distRatio : 0;
    const t3Scale = clamp01(1 - (r - 0.60) / 0.35);
    const t2Scale = clamp01(1 - (r - 1.05) / 0.45);
    const t1Scale = clamp01(1 - (r - 1.75) / 0.60);
    let maxTier = 0;
    let label = 'Big Picture';
    if (t3Scale >= 0.08) {
      maxTier = 3;
      label = 'All Details';
    } else if (t2Scale >= 0.08) {
      maxTier = 2;
      label = 'Files & Functions';
    } else if (t1Scale >= 0.08) {
      maxTier = 1;
      label = 'Files & Ideas';
    }
    return { t1Scale, t2Scale, t3Scale, maxTier, label };
  }

  const fmtVal = (v) => (typeof v === 'number' ? (Math.round(v * 100) / 100).toString() : null);
  const nowMs = () => (root.performance && root.performance.now) ? root.performance.now() : Date.now();
  function recordPerf(name, ms, extra) {
    if (!root.__memhubPerf) root.__memhubPerf = [];
    root.__memhubPerf.push(Object.assign({ name, ms: Math.round(ms * 10) / 10 }, extra || null));
    if (root.__memhubPerf.length > 80) root.__memhubPerf.shift();
  }
  const getThree = () => root.THREE || (root.ForceGraph3D && root.ForceGraph3D.THREE) || null;

  function hashStr32(s) {
    let h = 2166136261 >>> 0;
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }
    return h >>> 0;
  }

  function nodeTitleHtml(n) {
    return `<b>${escLabel(n && n.label)}</b> <span style="color:#8b93a7">${escLabel(n && n.type)}</span>`;
  }
  function metaRowsHtml(meta) {
    if (!meta || typeof meta !== 'object') return '';
    const rows = [];
    for (const k of Object.keys(meta)) {
      const v = meta[k];
      if (v == null || typeof v === 'object') continue;
      rows.push(`<div><span style="color:#8b93a7">${escLabel(k)}</span> ${escLabel(String(v))}</div>`);
      if (rows.length >= 6) break;
    }
    return rows.join('');
  }
  function nodeDetailHtml(detail) {
    if (!detail) return '';
    let html = '';
    const desc = typeof detail.description === 'string' ? detail.description.trim() : '';
    if (desc) html += `<div style="margin-top:4px;white-space:pre-wrap">${escLabel(desc)}</div>`;
    const rows = metaRowsHtml(detail.node && detail.node.meta);
    if (rows) html += `<div style="margin-top:4px">${rows}</div>`;
    const notes = Array.isArray(detail.notes) ? detail.notes.length : 0;
    if (notes) html += `<div style="margin-top:3px;color:#8b93a7">${notes} note${notes === 1 ? '' : 's'}</div>`;
    return html;
  }

  // ---- vector math ----
  function cosine(a, b) {
    let dot = 0, na = 0, nb = 0;
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i++) { dot += a[i] * b[i]; na += a[i] * a[i]; nb += b[i] * b[i]; }
    return na && nb ? dot / Math.sqrt(na * nb) : 0;
  }

  function entriesOf(input) {
    if (input instanceof Map) return [...input.entries()];
    if (Array.isArray(input)) {
      return input.map((e) => {
        if (Array.isArray(e)) return e;
        return e && typeof e === 'object' ? [e.id, e.embedding ? e.embedding.v : e.v] : null;
      }).filter(Boolean);
    }
    return input && typeof input === 'object' ? Object.entries(input) : [];
  }

  function vectorOf(v) {
    if (Array.isArray(v)) return v;
    if (v && Array.isArray(v.v)) return v.v;
    return v && v.embedding && Array.isArray(v.embedding.v) ? v.embedding.v : null;
  }

  // Mutual top-k: keep a pair only when each side ranks the other in its top-k.
  function mutualKnn(vectors, k, minCos) {
    if (k && typeof k === 'object') { minCos = k.minCos != null ? k.minCos : k.threshold; k = k.k; }
    k = Number.isFinite(k) && k > 0 ? Math.floor(k) : KNN_K;
    minCos = typeof minCos === 'number' ? minCos : MIN_COS;
    const entries = entriesOf(vectors).map(([id, v]) => [String(id), vectorOf(v)])
      .filter(([id, v]) => id && v && v.length).slice(0, MAX_SIM_NODES);
    const vecById = new Map(entries), top = new Map();
    for (let i = 0; i < entries.length; i++) {
      const cand = [];
      for (let j = 0; j < entries.length; j++) {
        if (i === j) continue;
        const c = cosine(entries[i][1], entries[j][1]);
        if (c >= minCos) cand.push({ id: entries[j][0], c });
      }
      cand.sort((a, b) => b.c - a.c || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
      top.set(entries[i][0], new Set(cand.slice(0, k).map((x) => x.id)));
    }
    const out = [], seen = new Set();
    for (const [id, set] of top) {
      for (const other of set) {
        const back = top.get(other);
        if (!back || !back.has(id)) continue;
        const a = id < other ? id : other, b = id < other ? other : id;
        const key = a + '\u0000' + b;
        if (seen.has(key)) continue;
        seen.add(key);
        out.push({ source: a, target: b, sim: cosine(vecById.get(a), vecById.get(b)) });
      }
    }
    return out.sort((x, y) => (x.source < y.source ? -1 : x.source > y.source ? 1 : x.target < y.target ? -1 : 1));
  }

  /**
   * Run deterministic weighted label propagation on CSR adjacency arrays.
   * Zero inner-loop sorts; tie-break matches smallest-label rule.
   */
  function runLabelPropagationCSR(n, offsets, adjTgt, adjW, maxRounds) {
    const label = new Int32Array(n);
    for (let i = 0; i < n; i++) label[i] = i;
    const tally = new Float64Array(n);
    const touched = [];
    const rounds = maxRounds || 24;
    for (let round = 0; round < rounds; round++) {
      let changed = false;
      for (let i = 0; i < n; i++) {
        const start = offsets[i], end = offsets[i + 1];
        for (let e = start; e < end; e++) {
          const lab = label[adjTgt[e]];
          if (tally[lab] === 0) touched.push(lab);
          tally[lab] += adjW[e];
        }
        const cur = label[i];
        let best = cur, bestW = tally[cur];
        for (let k = 0; k < touched.length; k++) {
          const lab = touched[k];
          const w = tally[lab];
          if (w > bestW || (w === bestW && best !== cur && lab < best)) {
            best = lab;
            bestW = w;
          }
          tally[lab] = 0;
        }
        touched.length = 0;
        if (best !== cur) { label[i] = best; changed = true; }
      }
      if (!changed) break;
    }
    return label;
  }

  /**
   * Fast columnar community detection returning Int32Array(N) of remapped group ids (-1 = singleton).
   */
  function communitiesColumnar(n, validM, srcIdx, tgtIdx, weights, maxRounds) {
    const out = new Int32Array(n).fill(-1);
    if (!n) return out;
    const deg = new Int32Array(n);
    for (let j = 0; j < validM; j++) {
      const a = srcIdx[j], b = tgtIdx[j];
      if (a === b || a < 0 || b < 0 || a >= n || b >= n) continue;
      deg[a]++;
      deg[b]++;
    }
    const offsets = new Int32Array(n + 1);
    for (let i = 0; i < n; i++) offsets[i + 1] = offsets[i] + deg[i];
    const totalAdj = offsets[n];
    const adjTgt = new Int32Array(totalAdj);
    const adjW = new Float32Array(totalAdj);
    const cursor = new Int32Array(offsets);
    for (let j = 0; j < validM; j++) {
      const a = srcIdx[j], b = tgtIdx[j];
      if (a === b || a < 0 || b < 0 || a >= n || b >= n) continue;
      const w = (weights && weights[j] > 0) ? weights[j] : 1;
      const pa = cursor[a]++; adjTgt[pa] = b; adjW[pa] = w;
      const pb = cursor[b]++; adjTgt[pb] = a; adjW[pb] = w;
    }
    const label = runLabelPropagationCSR(n, offsets, adjTgt, adjW, maxRounds);
    const count = new Int32Array(n);
    for (let i = 0; i < n; i++) count[label[i]]++;
    const remap = new Int32Array(n).fill(-1);
    let gi = 0;
    for (let i = 0; i < n; i++) {
      const lab = label[i];
      if (count[lab] < 2) continue;
      if (remap[lab] < 0) remap[lab] = gi++;
      out[i] = remap[lab];
    }
    return out;
  }

  // Weighted label propagation returning Map<id, groupIndex (-1 for singleton)>.
  function communities(nodes, links, maxRounds) {
    const ids = [...new Set((nodes || []).map((n) => (typeof n === 'string' ? n : n && n.id)).filter(Boolean))].sort();
    const n = ids.length;
    if (!n) return new Map();
    const idx = new Map();
    for (let i = 0; i < n; i++) idx.set(ids[i], i);

    const linkArr = links || [];
    const deg = new Int32Array(n);
    const pairs = [];
    for (let j = 0; j < linkArr.length; j++) {
      const l = linkArr[j];
      const a = idx.get(idOf(l.source !== undefined ? l.source : l[0]));
      const b = idx.get(idOf(l.target !== undefined ? l.target : l[1]));
      if (a === undefined || b === undefined || a === b) continue;
      const w = (l && typeof l === 'object' && (l.sim || l.weight || l.val)) || 1;
      deg[a]++;
      deg[b]++;
      pairs.push(a, b, w);
    }
    const offsets = new Int32Array(n + 1);
    for (let i = 0; i < n; i++) offsets[i + 1] = offsets[i] + deg[i];
    const adjTgt = new Int32Array(offsets[n]);
    const adjW = new Float32Array(offsets[n]);
    const cursor = new Int32Array(offsets);
    for (let j = 0; j < pairs.length; j += 3) {
      const a = pairs[j], b = pairs[j + 1], w = pairs[j + 2];
      const pa = cursor[a]++; adjTgt[pa] = b; adjW[pa] = w;
      const pb = cursor[b]++; adjTgt[pb] = a; adjW[pb] = w;
    }
    const label = runLabelPropagationCSR(n, offsets, adjTgt, adjW, maxRounds);
    const count = new Int32Array(n);
    for (let i = 0; i < n; i++) count[label[i]]++;
    const remap = new Int32Array(n).fill(-1);
    const groups = new Map();
    let gi = 0;
    for (let i = 0; i < n; i++) {
      const lab = label[i];
      if (count[lab] < 2) { groups.set(ids[i], -1); continue; }
      if (remap[lab] < 0) remap[lab] = gi++;
      groups.set(ids[i], remap[lab]);
    }
    return groups;
  }

  /**
   * Uniform 3D spatial hash grid for O(1) average ray-sphere picking across 100k+ nodes.
   * Flat open-addressed Int32Array hash table + intrusive linked lists = zero GC allocations.
   */
  class SpatialGrid3D {
    constructor(cellSize) {
      this.cellSize = cellSize > 0 ? cellSize : 60;
      this.count = 0;
      this.pickData = null;
      this.next = null;
      this.cap = 0;
      this.mask = 0;
      this.cellHead = null;
      this.cellX = null;
      this.cellY = null;
      this.cellZ = null;
      this.cellStamp = null;
      this.stamp = 1;
      this.minX = 0; this.minY = 0; this.minZ = 0;
      this.maxX = 0; this.maxY = 0; this.maxZ = 0;
      this.maxPickR = 0;
      this.reach = 1;
    }

    build(pickData, count, maxRadius) {
      this.pickData = pickData;
      this.count = count | 0;
      if (!pickData || this.count <= 0) {
        this.next = null;
        if (this.cellHead) this.cellHead.fill(-1);
        return;
      }
      if (!this.next || this.next.length < this.count) {
        this.next = new Int32Array(this.count);
      }
      let needCap = 64;
      const targetCap = Math.max(64, this.count * 2);
      while (needCap < targetCap) needCap <<= 1;
      if (needCap > this.cap) {
        this.cap = needCap;
        this.mask = needCap - 1;
        this.cellHead = new Int32Array(needCap).fill(-1);
        this.cellX = new Int32Array(needCap);
        this.cellY = new Int32Array(needCap);
        this.cellZ = new Int32Array(needCap);
        this.cellStamp = new Int32Array(needCap);
        this.stamp = 1;
      } else {
        this.cellHead.fill(-1);
      }

      const next = this.next;
      const cellHead = this.cellHead, cellX = this.cellX, cellY = this.cellY, cellZ = this.cellZ;
      const mask = this.mask;
      const cs = this.cellSize;
      const invCs = 1 / cs;
      let minX = Infinity, minY = Infinity, minZ = Infinity;
      let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
      let maxR = maxRadius || 0;

      for (let i = 0; i < this.count; i++) {
        const p = i * 4;
        const x = pickData[p], y = pickData[p + 1], z = pickData[p + 2], r = pickData[p + 3];
        if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) {
          next[i] = -1;
          continue;
        }
        if (x < minX) minX = x; if (x > maxX) maxX = x;
        if (y < minY) minY = y; if (y > maxY) maxY = y;
        if (z < minZ) minZ = z; if (z > maxZ) maxZ = z;
        if (r > maxR) maxR = r;

        const ix = Math.floor(x * invCs) | 0;
        const iy = Math.floor(y * invCs) | 0;
        const iz = Math.floor(z * invCs) | 0;
        let slot = (Math.imul(ix, 73856093) ^ Math.imul(iy, 19349663) ^ Math.imul(iz, 83492791)) & mask;
        while (cellHead[slot] >= 0 && (cellX[slot] !== ix || cellY[slot] !== iy || cellZ[slot] !== iz)) {
          slot = (slot + 1) & mask;
        }
        if (cellHead[slot] < 0) {
          cellX[slot] = ix;
          cellY[slot] = iy;
          cellZ[slot] = iz;
          next[i] = -1;
        } else {
          next[i] = cellHead[slot];
        }
        cellHead[slot] = i;
      }

      if (!Number.isFinite(minX)) {
        this.count = 0;
        return;
      }
      const maxPickR = Math.max(2, maxR * 1.25);
      this.maxPickR = maxPickR;
      this.reach = Math.min(6, Math.max(1, Math.ceil(maxPickR / cs)));
      const pad = maxPickR + 1;
      this.minX = minX - pad; this.maxX = maxX + pad;
      this.minY = minY - pad; this.maxY = maxY + pad;
      this.minZ = minZ - pad; this.maxZ = maxZ + pad;
    }

    pickRay(ox, oy, oz, rx, ry, rz, filterFn) {
      if (this.count <= 0 || !this.pickData || !this.cellHead) return -1;
      const dLen = Math.hypot(rx, ry, rz);
      if (!(dLen > 0)) return -1;
      rx /= dLen; ry /= dLen; rz /= dLen;

      // Slab test against expanded AABB
      let tMin = 0, tMax = Infinity;
      if (Math.abs(rx) < 1e-12) {
        if (ox < this.minX || ox > this.maxX) return -1;
      } else {
        const inv = 1 / rx;
        let t1 = (this.minX - ox) * inv, t2 = (this.maxX - ox) * inv;
        if (t1 > t2) { const tmp = t1; t1 = t2; t2 = tmp; }
        if (t1 > tMin) tMin = t1;
        if (t2 < tMax) tMax = t2;
        if (tMin > tMax) return -1;
      }
      if (Math.abs(ry) < 1e-12) {
        if (oy < this.minY || oy > this.maxY) return -1;
      } else {
        const inv = 1 / ry;
        let t1 = (this.minY - oy) * inv, t2 = (this.maxY - oy) * inv;
        if (t1 > t2) { const tmp = t1; t1 = t2; t2 = tmp; }
        if (t1 > tMin) tMin = t1;
        if (t2 < tMax) tMax = t2;
        if (tMin > tMax) return -1;
      }
      if (Math.abs(rz) < 1e-12) {
        if (oz < this.minZ || oz > this.maxZ) return -1;
      } else {
        const inv = 1 / rz;
        let t1 = (this.minZ - oz) * inv, t2 = (this.maxZ - oz) * inv;
        if (t1 > t2) { const tmp = t1; t1 = t2; t2 = tmp; }
        if (t1 > tMin) tMin = t1;
        if (t2 < tMax) tMax = t2;
        if (tMin > tMax) return -1;
      }

      const cs = this.cellSize;
      const invCs = 1 / cs;
      let tCur = Math.max(0, tMin);
      let ix = Math.floor((ox + rx * tCur) * invCs) | 0;
      let iy = Math.floor((oy + ry * tCur) * invCs) | 0;
      let iz = Math.floor((oz + rz * tCur) * invCs) | 0;

      const stepX = rx >= 0 ? 1 : -1;
      const stepY = ry >= 0 ? 1 : -1;
      const stepZ = rz >= 0 ? 1 : -1;
      const tDeltaX = Math.abs(rx) > 1e-12 ? cs / Math.abs(rx) : Infinity;
      const tDeltaY = Math.abs(ry) > 1e-12 ? cs / Math.abs(ry) : Infinity;
      const tDeltaZ = Math.abs(rz) > 1e-12 ? cs / Math.abs(rz) : Infinity;
      let tMaxX = Math.abs(rx) > 1e-12 ? ((ix + (rx >= 0 ? 1 : 0)) * cs - ox) / rx : Infinity;
      let tMaxY = Math.abs(ry) > 1e-12 ? ((iy + (ry >= 0 ? 1 : 0)) * cs - oy) / ry : Infinity;
      let tMaxZ = Math.abs(rz) > 1e-12 ? ((iz + (rz >= 0 ? 1 : 0)) * cs - oz) / rz : Infinity;
      if (tMaxX < tCur) tMaxX = tCur;
      if (tMaxY < tCur) tMaxY = tCur;
      if (tMaxZ < tCur) tMaxZ = tCur;

      const reach = this.reach;
      const maxPickR = this.maxPickR;
      const pickData = this.pickData;
      const next = this.next;
      const cellHead = this.cellHead, cellX = this.cellX, cellY = this.cellY, cellZ = this.cellZ;
      const cellStamp = this.cellStamp;
      const mask = this.mask;
      let stamp = ++this.stamp;
      if (stamp >= 2000000000) { cellStamp.fill(0); stamp = this.stamp = 1; }
      let bestIdx = -1, bestT = Infinity;

      for (let guard = 0; guard < 4096 && tCur <= tMax && tCur <= bestT + maxPickR; guard++) {
        for (let dx = -reach; dx <= reach; dx++) {
          const cx = (ix + dx) | 0;
          const hx = Math.imul(cx, 73856093);
          for (let dy = -reach; dy <= reach; dy++) {
            const cy = (iy + dy) | 0;
            const hxy = hx ^ Math.imul(cy, 19349663);
            for (let dz = -reach; dz <= reach; dz++) {
              const cz = (iz + dz) | 0;
              let slot = (hxy ^ Math.imul(cz, 83492791)) & mask;
              while (cellHead[slot] >= 0 && (cellX[slot] !== cx || cellY[slot] !== cy || cellZ[slot] !== cz)) {
                slot = (slot + 1) & mask;
              }
              let idx = cellHead[slot];
              if (idx < 0 || cellStamp[slot] === stamp) continue;
              cellStamp[slot] = stamp;
              while (idx >= 0) {
                if (!filterFn || filterFn(idx)) {
                  const p = idx * 4;
                  const px = pickData[p], py = pickData[p + 1], pz = pickData[p + 2];
                  const r = pickData[p + 3] * 1.25;
                  const vx = px - ox, vy = py - oy, vz = pz - oz;
                  const t = vx * rx + vy * ry + vz * rz;
                  if (t > 0 && t < bestT) {
                    const ex = ox + rx * t - px, ey = oy + ry * t - py, ez = oz + rz * t - pz;
                    if (ex * ex + ey * ey + ez * ez <= r * r) {
                      bestT = t;
                      bestIdx = idx;
                    }
                  }
                }
                idx = next[idx];
              }
            }
          }
        }
        if (tMaxX <= tMaxY && tMaxX <= tMaxZ) {
          tCur = tMaxX; ix += stepX; tMaxX += tDeltaX;
        } else if (tMaxY <= tMaxZ) {
          tCur = tMaxY; iy += stepY; tMaxY += tDeltaY;
        } else {
          tCur = tMaxZ; iz += stepZ; tMaxZ += tDeltaZ;
        }
      }
      return bestIdx;
    }
  }

  // ---- GPU SDF Sphere Impostor Shaders ----
  const NODE_VERT = `
    attribute vec3 aColor;
    attribute float aSize;
    attribute float aTier;
    attribute float aVis;
    attribute float aIdx;
    attribute float aPinned;
    attribute float aAnim;

    uniform float uPixelHeight;
    uniform float uT1Scale;
    uniform float uT2Scale;
    uniform float uT3Scale;
    uniform float uSelectedIdx;
    uniform float uHoverIdx;
    uniform float uFocusAll;

    varying vec3 vColor;
    varying float vAlpha;
    varying float vGlow;

    void main() {
      if (aVis < 0.5) {
        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
        gl_PointSize = 0.0;
        vAlpha = 0.0;
        return;
      }

      float isSel = step(abs(aIdx - uSelectedIdx), 0.5);
      float isHov = step(abs(aIdx - uHoverIdx), 0.5);
      float pinned = max(max(aPinned, uFocusAll), max(isSel, isHov));

      float scale = 1.0;
      if (pinned < 0.5) {
        if (aTier > 2.5) scale = uT3Scale;
        else if (aTier > 1.5) scale = uT2Scale;
        else if (aTier > 0.5) scale = uT1Scale;
      }

      if (scale < 0.08) {
        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
        gl_PointSize = 0.0;
        vAlpha = 0.0;
        return;
      }

      vec4 mvPosition = modelViewMatrix * vec4(position, 1.0);
      if (mvPosition.z > -0.2) {
        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
        gl_PointSize = 0.0;
        vAlpha = 0.0;
        return;
      }

      gl_Position = projectionMatrix * mvPosition;
      float r = aSize * max(0.05, aAnim) * (0.35 + 0.65 * scale) * (1.0 + 0.28 * isSel + 0.20 * isHov);
      float projScale = projectionMatrix[1][1] * uPixelHeight;
      float px = (r * projScale) / max(0.2, -mvPosition.z);
      gl_PointSize = clamp(px, 1.35, 220.0);

      vColor = aColor;
      vAlpha = mix(0.30, 0.96, scale);
      vGlow = max(max(isSel, isHov), aTier < 0.5 ? 0.35 : 0.0);
    }
  `;

  const NODE_FRAG = `
    varying vec3 vColor;
    varying float vAlpha;
    varying float vGlow;

    void main() {
      if (vAlpha <= 0.01) discard;
      vec2 uv = vec2(gl_PointCoord.x * 2.0 - 1.0, 1.0 - gl_PointCoord.y * 2.0);
      float r2 = dot(uv, uv);
      if (r2 > 1.0) discard;

      float edge = smoothstep(1.0, 0.85, r2);
      if (edge < 0.08) discard;

      float z = sqrt(max(0.0, 1.0 - r2));
      vec3 n = vec3(uv, z);
      vec3 keyDir = normalize(vec3(0.45, 0.65, 0.62));
      vec3 rimDir = normalize(vec3(-0.6, -0.35, 0.72));
      float diff = max(dot(n, keyDir), 0.0);
      float rimLight = max(dot(n, rimDir), 0.0);
      float fresnel = pow(1.0 - z, 2.2);
      vec3 halfVec = normalize(keyDir + vec3(0.0, 0.0, 1.0));
      float spec = pow(max(dot(n, halfVec), 0.0), 28.0);

      vec3 col = vColor * (0.36 + 0.70 * diff + 0.16 * rimLight)
               + vColor * (fresnel * (0.28 + 0.45 * vGlow))
               + vec3(1.0) * (spec * (0.22 + 0.25 * vGlow));

      if (vGlow > 0.5) {
        float ring = smoothstep(0.68, 0.92, r2);
        col = mix(col, vec3(0.92, 0.97, 1.0), ring * 0.68);
      }

      gl_FragColor = vec4(col, vAlpha * edge);
      #include <colorspace_fragment>
    }
  `;

  /**
   * Deduplicate unordered integer node pairs (a < b) in O(M) using open addressing.
   * Returns deduplicated count.
   */
  function dedupePairsInto(n, edgeSrc, edgeTgt, edgeWeight, outSrc, outTgt, outW) {
    const E = edgeSrc.length;
    if (!E) return 0;
    let cap = 16;
    while (cap < E * 2) cap <<= 1;
    const keys = new Float64Array(cap).fill(-1);
    const mask = cap - 1;
    const stride = n + 1;
    let m = 0;
    for (let i = 0; i < E; i++) {
      let a = edgeSrc[i], b = edgeTgt[i];
      if (a >= n || b >= n || a === b) continue;
      if (a > b) { const tmp = a; a = b; b = tmp; }
      const pk = a * stride + b;
      let slot = (Math.imul(a ^ 0x9e3779b1, 2654435761) ^ Math.imul(b ^ 0x85ebca6b, 2246822519)) & mask;
      let found = false;
      while (keys[slot] >= 0) {
        if (keys[slot] === pk) { found = true; break; }
        slot = (slot + 1) & mask;
      }
      if (found) continue;
      keys[slot] = pk;
      outSrc[m] = a;
      outTgt[m] = b;
      outW[m] = edgeWeight && edgeWeight[i] > 0 ? edgeWeight[i] : 1;
      m++;
    }
    return m;
  }

  class ForceGraph {
    constructor(container, handlers) {
      this.handlers = handlers || {};
      this._full = { nodes: [], edges: [] };
      this._nodesById = new Map();
      this._vec = {}; this._rev = undefined; this._req = 0;
      this._cache = null; this._pending = null; this._timer = null; this._tries = 0;
      this._clickTimer = null; this._lastClickId = null;
      this.visibleTypes = null; this.focusedIds = null; this.selectedId = null;
      this._container = container;
      this._graphKey = '';
      this._builtKey = null;
      this._paused = false;
      this._idleTimer = null;
      this._engineIdle = true;
      this._big = null;
      this._ctl = null;
      this._batched = false;
      this._batch = null;
      this._kgCleared = false;
      this._lastHoverAt = 0;
      this._downPos = null;
      this._tooltip = null;
      this._hoverTimer = null;
      this._hoverDetailId = null;
      this._hoverDetail = new Map();
      this._fittedKey = null;
      this._cameraMode = 'center';
      this._active = true;
      this._nodeAnims = new Map();
      this._animRaf = null;
      this._pulseRingGeo = null;
      this._bounds = null;
      this._lastLodLabel = '';
      this._lodState = computeLodState(0, false);
      this._pathPulses = [];

      this.kg = new root.ForceGraph3D(container);
      this.kg.backgroundColor('rgba(0,0,0,0)').showNavInfo(false)
        .cooldownTicks(180)
        .cooldownTime(8000)
        .nodeRelSize(NODE_REL_SIZE)
        .nodeVal((n) => Math.pow(nodeRadius(n) / NODE_REL_SIZE, 3))
        .nodeColor((n) => n._color || '#8b929d')
        .nodeLabel(() => null)
        .linkColor((l) => (l.sim ? `rgba(129,140,248,${(0.30 + l.sim * 0.45).toFixed(2)})` : 'rgba(170,184,204,0.30)'))
        .linkWidth((l) => (l.sim ? Math.max(0.3, l.sim * 2.4) : Math.min(3.2, 0.3 + ((l.val || 1) - 1) * 0.7)))
        .linkOpacity(0.75)
        .linkLabel((l) => {
          if (l.sim) return `similarity ${fmtVal(l.sim) || l.sim}`;
          if (l.val != null) return `weight ${fmtVal(l.val)}`;
          return null;
        })
        .onNodeClick((node) => { if (!this._batched) this._handleNodeClick(node); })
        .onNodeHover((node) => { if (!this._batched) this._onHoverNode(node); })
        .onBackgroundClick(() => { if (!this._batched) this._handleBgClick(); })
        .onEngineStop(() => {
          this._engineIdle = true;
          if (this._pending && this._seek(this._pending)) this._pending = null;
          this._idleSoon(600);
        });

      container.style.cursor = 'grab';
      try {
        const ctl = this.kg.controls();
        this._ctl = ctl;
        if (ctl && typeof ctl.addEventListener === 'function') {
          ctl.autoRotate = true;
          ctl.autoRotateSpeed = 0.22;
          ctl.addEventListener('start', () => { ctl.autoRotate = false; });
          ctl.addEventListener('change', () => { this._onCameraChangeLod(); });
        }
      } catch {}
      this._resize = () => {
        const w = container.clientWidth || 1, h = container.clientHeight || 1;
        this.kg.width(w).height(h);
        if (this._batch && this._batch.nodeMat) {
          const renderer = typeof this.kg.renderer === 'function' ? this.kg.renderer() : null;
          const dpr = renderer && typeof renderer.getPixelRatio === 'function' ? renderer.getPixelRatio() : 1;
          this._batch.nodeMat.uniforms.uPixelHeight.value = Math.max(1, h * dpr);
          this._batch.nodeMat.uniformsNeedUpdate = true;
        }
        if (this._paused) this._wake(700);
      };
      this._resize();
      this._sv = null;
      if (typeof root.ResizeObserver !== 'undefined') {
        this._observer = new root.ResizeObserver(this._resize);
        this._observer.observe(container);
      }

      this._pointerDown = false;
      const wake = () => this.resume();
      const setDragClass = (on) => {
        const main = root.document && root.document.getElementById('main');
        if (main) main.classList.toggle('is-dragging', on);
      };
      const endPointer = () => {
        if (!this._pointerDown) return;
        this._pointerDown = false;
        setDragClass(false);
        this._idleSoon(1200);
      };
      container.addEventListener('pointerdown', (e) => {
        this._pointerDown = true;
        setDragClass(true);
        this._downPos = { x: e.clientX, y: e.clientY, btn: e.button };
        if (this._batched) this._hideTooltip();
        wake();
      }, { passive: true });
      container.addEventListener('pointermove', (e) => {
        this._lastPointer = { x: e.clientX, y: e.clientY };
        if (this._paused) { wake(); this._idleSoon(1200); }
        if (this._batched && !this._pointerDown) this._onBatchHover(e);
      }, { passive: true });
      container.addEventListener('pointerup', (e) => {
        if (!this._batched || !this._downPos) return;
        const down = this._downPos;
        this._downPos = null;
        if (down.btn !== 0) return;
        if (Math.hypot(e.clientX - down.x, e.clientY - down.y) >= 5) return;
        const idx = this._pickBatchNode(e.clientX, e.clientY);
        if (idx >= 0) this._handleNodeClick(this._batch.nodes[idx]);
        else this._handleBgClick();
      }, { passive: true });
      container.addEventListener('pointerleave', () => {
        if (this._batched) {
          this._setBatchHover(-1);
          this._hideTooltip();
          this._container.style.cursor = 'grab';
        }
      }, { passive: true });
      container.addEventListener('touchstart', wake, { passive: true });
      container.addEventListener('wheel', () => { wake(); this._idleSoon(1500); }, { passive: true });
      if (root.addEventListener) {
        root.addEventListener('pointerup', endPointer, { passive: true });
        root.addEventListener('pointercancel', endPointer, { passive: true });
      }
      this._onVisibility = () => {
        if (root.document && root.document.hidden) this._pauseNow();
        else { this.resume(); if (this._engineIdle) this._idleSoon(1200); }
      };
      if (root.document && typeof root.document.addEventListener === 'function') {
        root.document.addEventListener('visibilitychange', this._onVisibility);
      }
    }

    _handleNodeClick(node) {
      if (!node) return;
      if (this._clickTimer && this._lastClickId === node.id) {
        clearTimeout(this._clickTimer);
        this._clickTimer = null;
        this._lastClickId = null;
        if (this.handlers.onFocus) this.handlers.onFocus(node);
        return;
      }
      if (this._clickTimer) clearTimeout(this._clickTimer);
      this._lastClickId = node.id;
      this._clickTimer = setTimeout(() => {
        this._clickTimer = null;
        if (this.handlers.onSelect) this.handlers.onSelect(node);
      }, 260);
    }

    _handleBgClick() {
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      this._lastClickId = null;
      this.focusedIds = null;
      this._applyVisibility();
      this._applyBatchLod();
      if (this.handlers.onSelect) this.handlers.onSelect(null);
    }

    resume() {
      if (!this._paused) return;
      this._paused = false;
      try { this.kg.resumeAnimation(); } catch {}
    }

    _pauseNow() {
      if (this._paused) return;
      this._paused = true;
      try { this.kg.pauseAnimation(); } catch {}
    }

    _idleSoon(delay) {
      if (this._idleTimer) clearTimeout(this._idleTimer);
      this._idleTimer = setTimeout(() => {
        this._idleTimer = null;
        if (this._pointerDown) { this._idleSoon(1200); return; }
        if (this._pending) { this._idleSoon(1200); return; }
        if (!this._engineIdle) return;
        if (!this._batched && (!this._full || (this._full.nodes || []).length < LARGE_NODES)) {
          try { this.kg.cooldownTicks(40); } catch {}
        }
        this._pauseNow();
      }, delay || 600);
    }

    _wake(delay) {
      this.resume();
      this._idleSoon(delay || 1200);
    }

    setGraph(key) {
      const next = key || '';
      if (next === this._graphKey) return;
      this._graphKey = next;
      this._rev = undefined; this._vec = {}; this._cache = null; this._builtKey = null;
      this._fittedKey = null;
    }

    setData(graphData) {
      const t = nowMs();
      this._full = graphData || { nodes: [], edges: [] };
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      this._lastClickId = null;
      this.resume();
      this._rev = this._full.embedRev || 0;
      this._render();
      recordPerf('setData.total', nowMs() - t, { nodes: (this._full.nodes || []).length });
    }

    setFilter(types, allowedIds) {
      this.visibleTypes = types;
      this.allowedIds = allowedIds || null;
      this._applyVisibility();
      this._wake(900);
    }

    setServerLayout(data) {
      if (!data || !data.positions) return;
      if (this._sv && this._sv.hash && data.hash && this._sv.hash === data.hash) return;
      const t = nowMs();
      const prevSv = this._sv;
      this._sv = data;
      if (this._cache && this._nodesById.size) {
        const hasSim = data._bin
          ? this._svHasSimLinks(data)
          : (Array.isArray(data.links) && data.links.some((l) => !l.real));
        if (this._cache.server || (!hasSim && !prevSv)) {
          this._cache.server = true;
          this._seedPositions();
          recordPerf('layout.inplace', nowMs() - t, { nodes: this._nodesById.size });
          return;
        }
      }
      this._cache = null;
      this._builtKey = null;
      this.resume();
      this._render();
      recordPerf('layout.full', nowMs() - t);
    }

    _svHasSimLinks(sv) {
      if (!sv || !sv.linkFlags) return false;
      const flags = sv.linkFlags;
      for (let i = 0; i < sv.L; i++) {
        if ((flags[i] & 1) === 0) return true;
      }
      return false;
    }

    _lookupSvPosition(sv, id, hintIdx) {
      if (!sv) return null;
      if (sv._bin) {
        const pos = sv.positions;
        let idx = -1;
        if (hintIdx >= 0 && hintIdx < sv.N && sv.nodeIds && sv.nodeIds[hintIdx] === id) {
          idx = hintIdx;
        } else if (sv.idToIdx) {
          const v = sv.idToIdx.get(id);
          if (v !== undefined) idx = v;
        }
        if (idx >= 0) {
          const p = idx * 3;
          return [pos[p], pos[p + 1], pos[p + 2]];
        }
        return null;
      }
      return sv.positions ? sv.positions[id] || null : null;
    }

    _seedPositions() {
      const sv = this._sv;
      if (!sv || !sv.positions) return;
      let moved = 0;
      if (this._batched && this._batch) {
        const nodes = this._batch.nodes;
        for (let i = 0; i < nodes.length; i++) {
          const n = nodes[i];
          const p = this._lookupSvPosition(sv, n.id, i);
          if (!p) continue;
          n.x = p[0]; n.y = p[1]; n.z = p[2];
          n.vx = 0; n.vy = 0; n.vz = 0;
          moved++;
        }
        if (moved) this._syncBatchPositions();
      } else {
        for (const [id, n] of this._nodesById) {
          const p = this._lookupSvPosition(sv, id, -1);
          if (!p) continue;
          n.x = p[0]; n.y = p[1]; n.z = p[2];
          n.vx = 0; n.vy = 0; n.vz = 0;
          moved++;
        }
        if (moved) {
          try { this.kg.refresh(); } catch {}
        }
      }
      if (moved) {
        this._fitOnce();
        this._wake(600);
      }
    }

    // O(N) bounds computation using 256-bucket histogram (no 100k Float64Array.sort)
    _computeBounds() {
      const nodes = this._batch ? this._batch.nodes : [...this._nodesById.values()];
      if (!nodes || !nodes.length) return null;
      let sx = 0, sy = 0, sz = 0, count = 0;
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        if (!Number.isFinite(n.x)) continue;
        sx += n.x || 0; sy += n.y || 0; sz += n.z || 0; count++;
      }
      if (!count) return null;
      const cx = sx / count, cy = sy / count, cz = sz / count;
      let radius = 180;
      if (count <= 4096) {
        const dists = new Float64Array(count);
        let k = 0;
        for (let i = 0; i < nodes.length; i++) {
          const n = nodes[i];
          if (!Number.isFinite(n.x)) continue;
          const dx = (n.x || 0) - cx, dy = (n.y || 0) - cy, dz = (n.z || 0) - cz;
          dists[k++] = Math.sqrt(dx * dx + dy * dy + dz * dz);
        }
        dists.sort();
        radius = dists[Math.floor(dists.length * 0.96)] || dists[dists.length - 1] || 180;
      } else {
        let maxD = 0;
        for (let i = 0; i < nodes.length; i++) {
          const n = nodes[i];
          if (!Number.isFinite(n.x)) continue;
          const dx = (n.x || 0) - cx, dy = (n.y || 0) - cy, dz = (n.z || 0) - cz;
          const d = Math.sqrt(dx * dx + dy * dy + dz * dz);
          if (d > maxD) maxD = d;
        }
        if (maxD > 0) {
          const bins = new Int32Array(256);
          const scale = 255 / maxD;
          for (let i = 0; i < nodes.length; i++) {
            const n = nodes[i];
            if (!Number.isFinite(n.x)) continue;
            const dx = (n.x || 0) - cx, dy = (n.y || 0) - cy, dz = (n.z || 0) - cz;
            const d = Math.sqrt(dx * dx + dy * dy + dz * dz);
            const b = Math.min(255, (d * scale) | 0);
            bins[b]++;
          }
          const target = Math.floor(count * 0.96);
          let acc = 0, bIdx = 255;
          for (let b = 0; b < 256; b++) {
            acc += bins[b];
            if (acc >= target) { bIdx = b; break; }
          }
          radius = ((bIdx + 1) / 256) * maxD;
        }
      }
      this._bounds = { cx, cy, cz, radius: Math.max(80, radius) };
      return this._bounds;
    }

    _applyCameraMode(animate) {
      const b = this._computeBounds();
      if (!b) return;
      const { cx, cy, cz, radius } = b;
      const dur = animate ? 750 : 0;
      const cam = this.kg.camera();
      if (this._cameraMode === 'center') {
        if (cam) { cam.fov = 72; cam.near = 0.5; cam.far = Math.max(20000, radius * 20); cam.updateProjectionMatrix(); }
        if (this._ctl) { this._ctl.minDistance = 2; this._ctl.maxDistance = radius * 6; }
        const offset = Math.max(10, Math.min(28, radius * 0.06));
        try {
          this.kg.cameraPosition(
            { x: cx, y: cy + offset * 0.25, z: cz + offset },
            { x: cx, y: cy, z: cz - radius * 0.28 },
            dur
          );
          this._wake(dur + 1100);
        } catch {}
      } else {
        if (cam) { cam.fov = 52; cam.near = 1; cam.far = Math.max(20000, radius * 20); cam.updateProjectionMatrix(); }
        if (this._ctl) { this._ctl.minDistance = 10; this._ctl.maxDistance = radius * 8; }
        const fov = ((cam && cam.fov) || 52) * Math.PI / 180;
        const aspect = (cam && cam.aspect) || (this._container.clientWidth || root.innerWidth || 1280) / Math.max(1, this._container.clientHeight || root.innerHeight || 720);
        const fitH = radius / Math.sin(fov / 2);
        const fitW = radius / Math.sin(Math.atan(Math.tan(fov / 2) * aspect));
        const dist = Math.max(fitH, fitW) * 1.08;
        try {
          this.kg.cameraPosition({ x: cx, y: cy + radius * 0.14, z: cz + dist }, { x: cx, y: cy, z: cz }, dur);
          this._wake(dur + 1100);
        } catch {}
      }
      this._applyBatchLod();
    }

    _fitOnce() {
      if (this._fittedKey === this._graphKey) return;
      const nodes = this._batch ? this._batch.nodes : [...this._nodesById.values()];
      if (!nodes || !nodes.length) return;
      this._fittedKey = this._graphKey;
      this._applyCameraMode(true);
      setTimeout(() => this._applyBatchLod(), 800);
    }

    setCameraMode(mode) {
      this._cameraMode = mode === 'overview' ? 'overview' : 'center';
      this._applyCameraMode(true);
    }

    recenter() {
      this._applyCameraMode(true);
    }

    setActive(active) {
      this._active = !!active;
      if (this._active) {
        this._resize();
        this.resume();
        this._applyBatchLod();
        if (this._engineIdle) this._idleSoon(1200);
      } else {
        this._hideTooltip();
        this._pauseNow();
      }
    }

    notifyAdded(addedNodeIds) {
      if (!addedNodeIds || !addedNodeIds.length) return;
      const THREE = getThree();
      const scene = this.kg && typeof this.kg.scene === 'function' ? this.kg.scene() : null;
      const t = nowMs();
      const cap = Math.min(addedNodeIds.length, Math.max(0, MAX_PULSE_RINGS - this._nodeAnims.size));
      if (!cap) return;
      if (THREE && !this._pulseRingGeo) {
        this._pulseRingGeo = new THREE.RingGeometry(0.82, 1.0, 28);
      }
      const b = this._batch;
      for (let i = 0; i < cap; i++) {
        const id = addedNodeIds[i];
        const n = this._nodesById.get(id);
        let ring = null;
        if (THREE && scene && n && Number.isFinite(n.x) && this._pulseRingGeo) {
          try {
            const mat = new THREE.MeshBasicMaterial({
              color: new THREE.Color(n._color || '#38bdf8'),
              side: THREE.DoubleSide,
              transparent: true,
              opacity: 0.9,
              depthWrite: false,
            });
            ring = new THREE.Mesh(this._pulseRingGeo, mat);
            ring.position.set(n.x || 0, n.y || 0, n.z || 0);
            scene.add(ring);
          } catch { ring = null; }
        }
        if (b && b.idxById.has(id)) {
          const idx = b.idxById.get(id);
          b.pinArr[idx] = 1.0;
          b.pinAttr.needsUpdate = true;
        }
        this._nodeAnims.set(id, { start: t, dur: 1750, ring });
      }
      if (this._active) {
        this.resume();
        this._startAnimLoop();
      }
    }

    pulsePath(nodeIds, edges, color, dur) {
      const THREE = getThree();
      const scene = this.kg && typeof this.kg.scene === 'function' ? this.kg.scene() : null;
      if (!THREE || !scene) return;
      const nodes = [];
      const seen = new Set();
      const pick = (id) => {
        if (seen.has(id)) return this._nodesById.get(id) || null;
        const n = this._nodesById.get(id);
        if (!n || !Number.isFinite(n.x)) return null;
        seen.add(id);
        nodes.push(n);
        return n;
      };
      for (const id of nodeIds || []) pick(id);
      if (!nodes.length) return;
      const pairs = [];
      for (const pair of edges || []) {
        if (!Array.isArray(pair) || pair.length < 2) continue;
        const a = pick(pair[0]), b = pick(pair[1]);
        if (a && b && a !== b) pairs.push([a, b]);
      }
      if (!pairs.length && nodes.length > 1) {
        for (let i = 1; i < nodes.length; i++) pairs.push([nodes[i - 1], nodes[i]]);
      }
      const t = nowMs();
      const ms = Math.max(400, dur || 2400);
      const col = new THREE.Color(color || '#22d3ee');
      let line = null;
      const rings = [];
      try {
        if (pairs.length) {
          const pos = new Float32Array(pairs.length * 6);
          for (let i = 0; i < pairs.length; i++) {
            const [a, b] = pairs[i];
            pos.set([a.x, a.y, a.z, b.x, b.y, b.z], i * 6);
          }
          const geo = new THREE.BufferGeometry();
          geo.setAttribute('position', new THREE.BufferAttribute(pos, 3));
          const mat = new THREE.LineBasicMaterial({ color: col, transparent: true, opacity: 0.95, blending: THREE.AdditiveBlending, depthWrite: false });
          line = new THREE.LineSegments(geo, mat);
          scene.add(line);
        }
        if (!this._pulseRingGeo) this._pulseRingGeo = new THREE.RingGeometry(0.82, 1.0, 28);
        for (const n of nodes.slice(0, 12)) {
          const rm = new THREE.MeshBasicMaterial({ color: col, side: THREE.DoubleSide, transparent: true, opacity: 0.9, depthWrite: false, blending: THREE.AdditiveBlending });
          const ring = new THREE.Mesh(this._pulseRingGeo, rm);
          ring.position.set(n.x, n.y, n.z);
          scene.add(ring);
          rings.push({ ring, node: n });
        }
      } catch { return; }
      if (!line && !rings.length) return;
      this._pathPulses.push({ start: t, dur: ms, line, rings });
      if (this._active) { this.resume(); this._startAnimLoop(); }
    }

    _startAnimLoop() {
      if (this._animRaf) return;
      const tick = () => {
        this._animRaf = null;
        if ((!this._nodeAnims.size && !this._pathPulses.length) || !this._active) return;
        const now = nowMs();
        const b = this._batch;
        const cam = this.kg && typeof this.kg.camera === 'function' ? this.kg.camera() : null;
        const scene = this.kg && typeof this.kg.scene === 'function' ? this.kg.scene() : null;
        let touchedAnim = false;
        let touchedPin = false;

        for (const [id, anim] of this._nodeAnims) {
          const p = Math.min(1, (now - anim.start) / anim.dur);
          if (b && b.idxById.has(id)) {
            const idx = b.idxById.get(id);
            const ep = Math.min(1, p * 1.45);
            const elastic = ep >= 1 ? 1 : (Math.pow(2, -10 * ep) * Math.sin((ep * 10 - 0.75) * ((2 * Math.PI) / 3)) + 1);
            b.animArr[idx] = Math.max(0.08, elastic);
            touchedAnim = true;
          }
          if (anim.ring) {
            const n = this._nodesById.get(id);
            if (n && Number.isFinite(n.x)) anim.ring.position.set(n.x, n.y, n.z);
            const baseR = (b && b.idxById.has(id)) ? b.radii[b.idxById.get(id)] : 8;
            const s = baseR * (1.2 + p * 6.5);
            anim.ring.scale.set(s, s, s);
            if (cam) anim.ring.quaternion.copy(cam.quaternion);
            if (anim.ring.material) anim.ring.material.opacity = Math.max(0, (1 - p) * 0.85);
          }
          if (p >= 1) {
            if (b && b.idxById.has(id)) {
              const idx = b.idxById.get(id);
              b.animArr[idx] = 1.0;
              b.pinArr[idx] = 0.0;
              touchedAnim = true;
              touchedPin = true;
            }
            if (anim.ring) {
              try { if (scene) scene.remove(anim.ring); } catch {}
              try { anim.ring.material.dispose(); } catch {}
            }
            this._nodeAnims.delete(id);
          }
        }
        for (let pi = this._pathPulses.length - 1; pi >= 0; pi--) {
          const p = this._pathPulses[pi];
          const prog = Math.min(1, (now - p.start) / p.dur);
          const fade = Math.pow(1 - prog, 1.35);
          if (p.line && p.line.material) p.line.material.opacity = fade * (0.75 + 0.25 * Math.sin(now * 0.012));
          for (const r of p.rings) {
            const n = r.node;
            if (Number.isFinite(n.x)) r.ring.position.set(n.x, n.y, n.z);
            const idx = b && b.idxById.has(n.id) ? b.idxById.get(n.id) : -1;
            const base = idx >= 0 ? b.radii[idx] : 6;
            const s = base * (1.2 + prog * 5.5);
            r.ring.scale.set(s, s, s);
            if (cam) r.ring.quaternion.copy(cam.quaternion);
            if (r.ring.material) r.ring.material.opacity = fade * 0.9;
          }
          if (prog >= 1) {
            if (p.line) {
              try { scene.remove(p.line); p.line.geometry.dispose(); p.line.material.dispose(); } catch {}
            }
            for (const r of p.rings) {
              try { if (scene) scene.remove(r.ring); r.ring.material.dispose(); } catch {}
            }
            this._pathPulses.splice(pi, 1);
          }
        }
        if (touchedAnim && b && b.animAttr) b.animAttr.needsUpdate = true;
        if (touchedPin && b && b.pinAttr) b.pinAttr.needsUpdate = true;
        if (this._nodeAnims.size || this._pathPulses.length) {
          this.resume();
          this._animRaf = requestAnimationFrame(tick);
        } else {
          this._idleSoon(900);
        }
      };
      this._animRaf = requestAnimationFrame(tick);
    }

    _clearAnims() {
      if (this._animRaf) { cancelAnimationFrame(this._animRaf); this._animRaf = null; }
      const scene = this.kg && typeof this.kg.scene === 'function' ? this.kg.scene() : null;
      for (const anim of this._nodeAnims.values()) {
        if (anim.ring) {
          try { if (scene) scene.remove(anim.ring); } catch {}
          try { anim.ring.material.dispose(); } catch {}
        }
      }
      this._nodeAnims.clear();
      for (const p of this._pathPulses) {
        if (p.line) {
          try { if (scene) scene.remove(p.line); p.line.geometry.dispose(); p.line.material.dispose(); } catch {}
        }
        for (const r of p.rings) {
          try { if (scene) scene.remove(r.ring); r.ring.material.dispose(); } catch {}
        }
      }
      this._pathPulses.length = 0;
      if (this._pulseRingGeo) {
        try { this._pulseRingGeo.dispose(); } catch {}
        this._pulseRingGeo = null;
      }
    }

    reset() {
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      if (this._timer) { clearTimeout(this._timer); this._timer = null; }
      if (this._idleTimer) { clearTimeout(this._idleTimer); this._idleTimer = null; }
      this._req++;
      this._full = { nodes: [], edges: [] };
      this._nodesById = new Map();
      this._vec = {}; this._rev = undefined;
      this._cache = null; this._pending = null; this._tries = 0;
      this._sv = null; this._builtKey = null;
      this._fittedKey = null;
      this._bounds = null;
      this.focusedIds = null; this.selectedId = null; this.allowedIds = null;
      this._lastClickId = null;
      this._clearAnims();
      this._teardownBatch();
      this._hideTooltip();
      this._hoverDetail.clear();
      try { this.kg.graphData({ nodes: [], links: [] }); this._kgCleared = true; } catch {}
      this._engineIdle = true;
      this.resume();
    }

    select(id) {
      this.selectedId = id || null;
      const b = this._batch;
      if (b && b.nodeMat) {
        const idx = (id && b.idxById.has(id)) ? b.idxById.get(id) : -1;
        b.nodeMat.uniforms.uSelectedIdx.value = idx;
        b.nodeMat.uniformsNeedUpdate = true;
      }
      if (!id) {
        this._wake(600);
        return;
      }
      this._wake(1500);
      if (this._seek(id)) { this._pending = null; return; }
      this._retry(id);
    }

    focusNeighborhood(subgraph, centerId) {
      this.focusedIds = subgraph && Array.isArray(subgraph.nodes) ? new Set(subgraph.nodes.map((n) => idOf(n))) : null;
      this._applyVisibility();
      this._applyBatchLod();
      this._wake(1500);
      this.select(centerId);
    }

    _computeTopoKey(data) {
      const nodesIn = data.nodes || [];
      const edgesIn = data.edges || [];
      const svHash = (this._sv && this._sv.hash) || '';
      if (data._bin) {
        return `${this._rev || 0}|bin|${data._bin.N}|${data._bin.E}|${data._bin.topoHash}|${svHash}`;
      }
      let nXor = 0, nSum = 0;
      for (let i = 0; i < nodesIn.length; i++) {
        const h = hashStr32(nodesIn[i].id || '');
        nXor ^= h;
        nSum = (nSum + h) >>> 0;
      }
      let eXor = 0, eSum = 0;
      for (let i = 0; i < edgesIn.length; i++) {
        const e = edgesIn[i];
        const hs = hashStr32(idOf(e.source) || '');
        const ht = hashStr32(idOf(e.target) || '');
        const pairH = (hs ^ Math.imul(ht, 2654435761)) >>> 0;
        eXor ^= pairH;
        eSum = (eSum + pairH) >>> 0;
      }
      return `${this._rev || 0}|${nodesIn.length}|${edgesIn.length}|${nXor}:${nSum}|${eXor}:${eSum}|${svHash}`;
    }

    _render() {
      const t0 = nowMs();
      const data = this._full || { nodes: [], edges: [] };
      const nodesIn = data.nodes || [], edgesIn = data.edges || [];
      const key = this._computeTopoKey(data);
      this._tune(nodesIn.length);
      const tKey = nowMs();

      if (this._cache && this._cache.key === key && this._builtKey === key) {
        let metaChanged = false;
        for (let i = 0; i < nodesIn.length; i++) {
          const src = nodesIn[i];
          const n = this._nodesById.get(src.id);
          if (!n) continue;
          if (n.label !== src.label || n.meta !== src.meta) {
            n.label = src.label;
            n.meta = src.meta;
            metaChanged = true;
          }
        }
        if (metaChanged && !this._batched) this.kg.refresh();
        this._idleSoon(metaChanged ? 900 : 600);
        return;
      }

      const N = nodesIn.length;
      const idxById = new Map();
      for (let i = 0; i < N; i++) idxById.set(nodesIn[i].id, i);

      if (!this._cache || this._cache.key !== key) {
        const sv = this._sv;
        let usedServer = false;
        let validM = 0;
        let srcIdx = null, tgtIdx = null, weights = null, isSim = null;

        // 1) Binary server layout links fast path
        if (sv && sv._bin && sv.L >= 0) {
          let allExist = true;
          const svToLocal = new Int32Array(sv.N).fill(-1);
          const svIds = sv.nodeIds;
          for (let j = 0; j < sv.N; j++) {
            const li = (j < N && nodesIn[j].id === svIds[j]) ? j : idxById.get(svIds[j]);
            if (li === undefined) { allExist = false; break; }
            svToLocal[j] = li;
          }
          if (allExist && sv.N === N) {
            usedServer = true;
            const L = sv.L;
            srcIdx = new Int32Array(L);
            tgtIdx = new Int32Array(L);
            weights = new Float32Array(L);
            isSim = new Uint8Array(L);
            const sSrc = sv.linkSrc, sTgt = sv.linkTgt, sFlg = sv.linkFlags, sW = sv.linkWeight;
            for (let j = 0; j < L; j++) {
              const a = svToLocal[sSrc[j]], b = svToLocal[sTgt[j]];
              if (a < 0 || b < 0 || a === b) continue;
              srcIdx[validM] = a;
              tgtIdx[validM] = b;
              weights[validM] = sW[j] > 0 ? sW[j] : 1;
              isSim[validM] = (sFlg[j] & 1) ? 0 : 1;
              validM++;
            }
          }
        }

        // 2) JSON server layout links path
        if (!usedServer && sv && Array.isArray(sv.links)) {
          usedServer = true;
          const L = sv.links.length;
          srcIdx = new Int32Array(L);
          tgtIdx = new Int32Array(L);
          weights = new Float32Array(L);
          isSim = new Uint8Array(L);
          for (let j = 0; j < L; j++) {
            const l = sv.links[j];
            const si = idxById.get(l.source);
            const ti = idxById.get(l.target);
            if (si === undefined || ti === undefined) { usedServer = false; break; }
            if (si === ti) continue;
            srcIdx[validM] = si;
            tgtIdx[validM] = ti;
            weights[validM] = l.w || l.sim || 1;
            isSim[validM] = l.real ? 0 : 1;
            validM++;
          }
        }

        // 3) Binary graph edges fallback (without ready layout)
        if (!usedServer && data._bin) {
          const E = data._bin.E;
          const rawSrc = data._bin.edgeSrc, rawTgt = data._bin.edgeTgt, rawW = data._bin.edgeWeight;
          const vecKeys = Object.keys(this._vec || {});
          let simLinks = [];
          if (vecKeys.length) {
            const vec = {};
            for (const id of vecKeys) if (idxById.has(id)) vec[id] = this._vec[id];
            simLinks = mutualKnn(vec, KNN_K, MIN_COS);
          }
          const maxL = E + simLinks.length;
          srcIdx = new Int32Array(maxL);
          tgtIdx = new Int32Array(maxL);
          weights = new Float32Array(maxL);
          isSim = new Uint8Array(maxL);
          validM = dedupePairsInto(N, rawSrc, rawTgt, rawW, srcIdx, tgtIdx, weights);
          if (simLinks.length) {
            const seen = new Set();
            for (let j = 0; j < validM; j++) {
              const a = srcIdx[j], b = tgtIdx[j];
              seen.add(a < b ? a * (N + 1) + b : b * (N + 1) + a);
            }
            for (const l of simLinks) {
              const a = idxById.get(l.source), b = idxById.get(l.target);
              if (a === undefined || b === undefined || a === b) continue;
              const pk = a < b ? a * (N + 1) + b : b * (N + 1) + a;
              if (seen.has(pk)) continue;
              seen.add(pk);
              srcIdx[validM] = a;
              tgtIdx[validM] = b;
              weights[validM] = l.sim || 0.5;
              isSim[validM] = 1;
              validM++;
            }
          }
        }

        // 4) JSON edges fallback
        if (!usedServer && !data._bin) {
          const rawSrc = new Int32Array(edgesIn.length);
          const rawTgt = new Int32Array(edgesIn.length);
          const rawW = new Float32Array(edgesIn.length);
          let rc = 0;
          for (let j = 0; j < edgesIn.length; j++) {
            const e = edgesIn[j];
            const si = idxById.get(idOf(e.source));
            const ti = idxById.get(idOf(e.target));
            if (si === undefined || ti === undefined || si === ti) continue;
            rawSrc[rc] = si;
            rawTgt[rc] = ti;
            rawW[rc] = typeof e.weight === 'number' && e.weight > 0 ? e.weight : 1;
            rc++;
          }
          const vecKeys = Object.keys(this._vec || {});
          let simLinks = [];
          if (vecKeys.length) {
            const vec = {};
            for (const id of vecKeys) if (idxById.has(id)) vec[id] = this._vec[id];
            simLinks = mutualKnn(vec, KNN_K, MIN_COS);
          }
          const maxL = rc + simLinks.length;
          srcIdx = new Int32Array(maxL);
          tgtIdx = new Int32Array(maxL);
          weights = new Float32Array(maxL);
          isSim = new Uint8Array(maxL);
          validM = dedupePairsInto(N, rawSrc.subarray(0, rc), rawTgt.subarray(0, rc), rawW.subarray(0, rc), srcIdx, tgtIdx, weights);
          if (simLinks.length) {
            const seen = new Set();
            for (let j = 0; j < validM; j++) {
              const a = srcIdx[j], b = tgtIdx[j];
              seen.add(a < b ? a * (N + 1) + b : b * (N + 1) + a);
            }
            for (const l of simLinks) {
              const a = idxById.get(l.source), b = idxById.get(l.target);
              if (a === undefined || b === undefined || a === b) continue;
              const pk = a < b ? a * (N + 1) + b : b * (N + 1) + a;
              if (seen.has(pk)) continue;
              seen.add(pk);
              srcIdx[validM] = a;
              tgtIdx[validM] = b;
              weights[validM] = l.sim || 0.5;
              isSim[validM] = 1;
              validM++;
            }
          }
        }

        const degree = new Uint32Array(N);
        for (let j = 0; j < validM; j++) {
          degree[srcIdx[j]]++;
          degree[tgtIdx[j]]++;
        }

        const rounds = N >= 25000 ? 6 : N >= LARGE_NODES ? 8 : 24;
        const tComm = nowMs();
        const commGroups = communitiesColumnar(N, validM, srcIdx, tgtIdx, weights, rounds);
        this._cache = {
          key,
          links: { M: validM, srcIdx, tgtIdx, weights, isSim },
          commGroups,
          degree,
          server: usedServer,
        };
        recordPerf('links+communities', nowMs() - tKey, { nodes: N, links: validM, commMs: Math.round(nowMs() - tComm) });
      }

      const cache = this._cache, prev = this._nodesById, sv = this._sv;
      const total = N || 1;
      const nodes = new Array(N);
      const nextById = new Map();
      for (let idx = 0; idx < N; idx++) {
        const src = nodesIn[idx];
        const n = { ...src };
        const old = prev.get(n.id);
        if (old) {
          for (const p of COORDS) if (old[p] !== undefined) n[p] = old[p];
        }
        if (!old && n.x === undefined && sv) {
          const p = this._lookupSvPosition(sv, n.id, idx);
          if (p) { n.x = p[0]; n.y = p[1]; n.z = p[2]; }
        }
        if (n.x === undefined && N >= LARGE_NODES) {
          const phi = Math.acos(1 - (2 * (idx + 0.5)) / total);
          const theta = Math.PI * (1 + Math.sqrt(5)) * idx;
          const shell = n.type === 'project' ? 0.55 : (0.38 + 0.62 * Math.cbrt(((idx * 2654435761) >>> 0) / 4294967296));
          const r = Math.max(140, 62 * Math.cbrt(total)) * shell;
          n.x = r * Math.sin(phi) * Math.cos(theta);
          n.y = r * Math.sin(phi) * Math.sin(theta);
          n.z = r * Math.cos(phi);
        }
        const computedDeg = cache.degree[idx] || 0;
        n._deg = Math.max(computedDeg, src._deg || 0);
        n._proj = n.type === 'project';
        n._tier = nodeTier(n);
        n._r = nodeRadius(n);
        const g = cache.commGroups[idx];
        n._color = g >= 0 ? communityColor(g) : TYPE[n.type] || '#8b929d';
        nodes[idx] = n;
        nextById.set(n.id, n);
      }
      this._nodesById = nextById;
      this._builtKey = key;

      const THREE = getThree();
      const useBatch = N >= LARGE_NODES && THREE && typeof this.kg.scene === 'function';
      if (useBatch) {
        this._renderBatched(THREE, nodes, idxById, cache.links);
        this._engineIdle = true;
        this._idleSoon(500);
        recordPerf('render', nowMs() - t0, { nodes: N, batched: true, static: true, sinceKey: Math.round(nowMs() - tKey) });
        return;
      }

      this._teardownBatch();
      const cl = cache.links;
      const links = new Array(cl.M);
      for (let j = 0; j < cl.M; j++) {
        const sId = nodes[cl.srcIdx[j]].id;
        const tId = nodes[cl.tgtIdx[j]].id;
        links[j] = cl.isSim[j]
          ? { source: sId, target: tId, sim: cl.weights[j], val: cl.weights[j] }
          : { source: sId, target: tId, sim: 0, real: 1, val: cl.weights[j] };
      }
      const staticMode = N >= LARGE_NODES;
      try {
        this.kg.cooldownTicks(staticMode ? 0 : 180);
        this.kg.cooldownTime(staticMode ? 0 : 8000);
      } catch {}
      this._kgCleared = false;
      this.kg.graphData({ nodes, links });
      this._applyVisibility();
      this._engineIdle = staticMode;
      if (staticMode) this._idleSoon(500);
      recordPerf('render', nowMs() - t0, { nodes: N, batched: false, static: staticMode, sinceKey: Math.round(nowMs() - tKey) });
    }

    // ---- Batched GPU SDF Sphere Impostor + Tier-Sorted LineSegments (2 draw calls) ----
    _renderBatched(THREE, nodes, idxById, linkCols) {
      if (!this._batched) {
        this._batched = true;
        try { this.kg.enablePointerInteraction(false); } catch {}
      }
      if (!this._kgCleared) {
        try { this.kg.graphData({ nodes: [], links: [] }); } catch {}
        this._kgCleared = true;
      }
      this._disposeBatchObjects();

      const N = nodes.length;
      const nodePosArr = new Float32Array(N * 3);
      const nodeColArr = new Float32Array(N * 3);
      const radii = new Float32Array(N);
      const tierFloatArr = new Float32Array(N);
      const tiers = new Uint8Array(N);
      const visAttrArr = new Float32Array(N);
      const idxAttrArr = new Float32Array(N);
      const pinArr = new Float32Array(N);
      const animArr = new Float32Array(N);
      const pickData = new Float32Array(N * 4);
      const col = new THREE.Color();
      let maxR = 4;

      for (let i = 0; i < N; i++) {
        const n = nodes[i];
        const x = n.x || 0, y = n.y || 0, z = n.z || 0;
        const tier = n._tier != null ? n._tier : nodeTier(n);
        const r = n._r != null ? n._r : nodeRadius(n);
        if (r > maxR) maxR = r;
        radii[i] = r;
        tiers[i] = tier;
        tierFloatArr[i] = tier;
        idxAttrArr[i] = i;
        animArr[i] = 1.0;

        const p3 = i * 3;
        nodePosArr[p3] = x; nodePosArr[p3 + 1] = y; nodePosArr[p3 + 2] = z;
        const p4 = i * 4;
        pickData[p4] = x; pickData[p4 + 1] = y; pickData[p4 + 2] = z; pickData[p4 + 3] = r;

        col.set(n._color || '#8b929d');
        nodeColArr[p3] = col.r; nodeColArr[p3 + 1] = col.g; nodeColArr[p3 + 2] = col.b;
      }

      const nodeGeo = new THREE.BufferGeometry();
      const nodePosAttr = new THREE.BufferAttribute(nodePosArr, 3);
      const nodeColAttr = new THREE.BufferAttribute(nodeColArr, 3);
      const sizeAttr = new THREE.BufferAttribute(radii, 1);
      const tierAttr = new THREE.BufferAttribute(tierFloatArr, 1);
      const visAttr = new THREE.BufferAttribute(visAttrArr, 1);
      const idxAttr = new THREE.BufferAttribute(idxAttrArr, 1);
      const pinAttr = new THREE.BufferAttribute(pinArr, 1);
      const animAttr = new THREE.BufferAttribute(animArr, 1);
      nodeGeo.setAttribute('position', nodePosAttr);
      nodeGeo.setAttribute('aColor', nodeColAttr);
      nodeGeo.setAttribute('aSize', sizeAttr);
      nodeGeo.setAttribute('aTier', tierAttr);
      nodeGeo.setAttribute('aVis', visAttr);
      nodeGeo.setAttribute('aIdx', idxAttr);
      nodeGeo.setAttribute('aPinned', pinAttr);
      nodeGeo.setAttribute('aAnim', animAttr);

      const renderer = typeof this.kg.renderer === 'function' ? this.kg.renderer() : null;
      const dpr = renderer && typeof renderer.getPixelRatio === 'function' ? renderer.getPixelRatio() : 1;
      const initPixelH = Math.max(1, (this._container.clientHeight || 1) * dpr);
      const selIdx = (this.selectedId && idxById.has(this.selectedId)) ? idxById.get(this.selectedId) : -1;

      const nodeMat = new THREE.ShaderMaterial({
        uniforms: {
          uPixelHeight: { value: initPixelH },
          uT1Scale: { value: 1.0 },
          uT2Scale: { value: 1.0 },
          uT3Scale: { value: 1.0 },
          uSelectedIdx: { value: selIdx },
          uHoverIdx: { value: -1.0 },
          uFocusAll: { value: this.focusedIds ? 1.0 : 0.0 },
        },
        vertexShader: NODE_VERT,
        fragmentShader: NODE_FRAG,
        transparent: true,
        depthTest: true,
        depthWrite: true,
        toneMapped: false,
      });

      const nodePoints = new THREE.Points(nodeGeo, nodeMat);
      nodePoints.frustumCulled = false;
      nodePoints.raycast = () => {};
      const tmpSizeVec = new THREE.Vector2();
      nodePoints.onBeforeRender = (rnd) => {
        rnd.getDrawingBufferSize(tmpSizeVec);
        if (tmpSizeVec.y > 0 && nodeMat.uniforms.uPixelHeight.value !== tmpSizeVec.y) {
          nodeMat.uniforms.uPixelHeight.value = tmpSizeVec.y;
          nodeMat.uniformsNeedUpdate = true;
        }
      };

      // Tier-sorted links (O(M) 4-bucket counting sort by max(tier[src], tier[dst]))
      const M = linkCols.M || 0;
      const rawSrc = linkCols.srcIdx, rawTgt = linkCols.tgtIdx;
      const rawW = linkCols.weights, rawSim = linkCols.isSim;
      const tierCounts = [0, 0, 0, 0];
      for (let j = 0; j < M; j++) {
        const et = Math.max(tiers[rawSrc[j]], tiers[rawTgt[j]]);
        tierCounts[et]++;
      }
      const writeOff = [
        0,
        tierCounts[0],
        tierCounts[0] + tierCounts[1],
        tierCounts[0] + tierCounts[1] + tierCounts[2],
      ];
      const srcIdx = new Int32Array(M);
      const tgtIdx = new Int32Array(M);
      const edgeTiers = new Uint8Array(M);
      const linkColTemplate = new Float32Array(M * 3);
      const simColor = new THREE.Color('#818cf8');
      const realColor = new THREE.Color('#aab8cc');

      for (let j = 0; j < M; j++) {
        const si = rawSrc[j], ti = rawTgt[j];
        const et = Math.max(tiers[si], tiers[ti]);
        const pos = writeOff[et]++;
        srcIdx[pos] = si;
        tgtIdx[pos] = ti;
        edgeTiers[pos] = et;
        const base = pos * 3;
        if (rawSim[j]) {
          const boost = 0.65 + (rawW[j] || 0) * 0.65;
          linkColTemplate[base] = Math.min(1, simColor.r * boost);
          linkColTemplate[base + 1] = Math.min(1, simColor.g * boost);
          linkColTemplate[base + 2] = Math.min(1, simColor.b * boost);
        } else {
          linkColTemplate[base] = realColor.r * 0.65;
          linkColTemplate[base + 1] = realColor.g * 0.65;
          linkColTemplate[base + 2] = realColor.b * 0.65;
        }
      }

      const posArr = new Float32Array(M * 6);
      const colArr = new Float32Array(M * 6);
      const linkGeo = new THREE.BufferGeometry();
      const posAttr = new THREE.BufferAttribute(posArr, 3);
      const colAttr = new THREE.BufferAttribute(colArr, 3);
      linkGeo.setAttribute('position', posAttr);
      linkGeo.setAttribute('color', colAttr);
      const linkMat = new THREE.LineBasicMaterial({
        vertexColors: true,
        transparent: true,
        opacity: 0.42,
        depthWrite: false,
      });
      const linkSegs = new THREE.LineSegments(linkGeo, linkMat);
      linkSegs.frustumCulled = false;
      linkSegs.raycast = () => {};
      linkSegs.renderOrder = 10;

      const group = new THREE.Group();
      group.add(linkSegs);
      group.add(nodePoints);
      this.kg.scene().add(group);

      this._batch = {
        group, nodePoints, linkSegs, nodeGeo, nodeMat, linkGeo, linkMat,
        nodePosArr, nodePosAttr, nodeColArr, nodeColAttr,
        visAttrArr, visAttr, pinArr, pinAttr, animArr, animAttr,
        posArr, posAttr, colArr, colAttr,
        nodes, idxById, radii, tiers, pickData, maxR,
        visMask: new Uint8Array(N),
        validM: M, srcIdx, tgtIdx, edgeTiers, linkColTemplate,
        tierEndVerts: [0, 0, 0, 0],
        spatialGrid: null,
        hoverIdx: -1,
        raycaster: new THREE.Raycaster(),
      };

      this._bounds = null;
      const bounds = this._computeBounds();
      const cellSize = Math.max(40, (bounds ? bounds.radius : 180) / 14, maxR * 1.25);
      const grid = new SpatialGrid3D(cellSize);
      grid.build(pickData, N, maxR);
      this._batch.spatialGrid = grid;

      this._applyBatchVisibility();
      this._fitOnce();
      this._applyBatchLod();
    }

    _syncBatchPositions() {
      const b = this._batch;
      if (!b) return;
      const { nodes, nodePosArr, nodePosAttr, pickData } = b;
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        const x = n.x || 0, y = n.y || 0, z = n.z || 0;
        const p3 = i * 3;
        nodePosArr[p3] = x; nodePosArr[p3 + 1] = y; nodePosArr[p3 + 2] = z;
        const p4 = i * 4;
        pickData[p4] = x; pickData[p4 + 1] = y; pickData[p4 + 2] = z;
      }
      nodePosAttr.needsUpdate = true;

      this._bounds = null;
      const bounds = this._computeBounds();
      const cellSize = Math.max(40, (bounds ? bounds.radius : 180) / 14, b.maxR * 1.25);
      if (!b.spatialGrid || Math.abs(b.spatialGrid.cellSize - cellSize) > cellSize * 0.25) {
        b.spatialGrid = new SpatialGrid3D(cellSize);
      }
      b.spatialGrid.build(pickData, nodes.length, b.maxR);

      this._packBatchLinks();
      this._applyBatchLod();
    }

    // Re-pack LineSegments buffer ONLY when visibility mask or node positions change.
    // Preserves tier-sorted order and computes cumulative vertex offsets tierEndVerts[0..3].
    _packBatchLinks() {
      const b = this._batch;
      if (!b) return;
      const { validM, srcIdx, tgtIdx, edgeTiers, visMask, pickData, posArr, colArr, linkColTemplate, posAttr, colAttr, linkGeo, tierEndVerts } = b;
      let k = 0;
      let curTier = 0;
      for (let j = 0; j < validM; j++) {
        const et = edgeTiers[j];
        while (curTier < et) {
          tierEndVerts[curTier] = k / 3;
          curTier++;
        }
        const si = srcIdx[j], ti = tgtIdx[j];
        if (!visMask[si] || !visMask[ti]) continue;
        const sp = si * 4, tp = ti * 4;
        posArr[k] = pickData[sp];     posArr[k + 1] = pickData[sp + 1]; posArr[k + 2] = pickData[sp + 2];
        posArr[k + 3] = pickData[tp]; posArr[k + 4] = pickData[tp + 1]; posArr[k + 5] = pickData[tp + 2];
        const c = j * 3;
        const cr = linkColTemplate[c], cg = linkColTemplate[c + 1], cb = linkColTemplate[c + 2];
        colArr[k] = cr; colArr[k + 1] = cg; colArr[k + 2] = cb;
        colArr[k + 3] = cr; colArr[k + 4] = cg; colArr[k + 5] = cb;
        k += 6;
      }
      while (curTier < 4) {
        tierEndVerts[curTier] = k / 3;
        curTier++;
      }
      posAttr.needsUpdate = true;
      colAttr.needsUpdate = true;
      const maxTier = this._lodState ? this._lodState.maxTier : 3;
      linkGeo.setDrawRange(0, tierEndVerts[maxTier]);
    }

    _onCameraChangeLod() {
      if (!this._active || !this._batched || !this._batch) return;
      this._applyBatchLod();
    }

    // Strictly O(1): updates GPU uniforms + LineSegments.setDrawRange(0, tierEndVerts[maxTier])
    _applyBatchLod() {
      const b = this._batch;
      if (!b || !this.kg) return;
      const cam = typeof this.kg.camera === 'function' ? this.kg.camera() : null;
      const bounds = this._bounds || this._computeBounds();
      if (!cam || !bounds) return;

      const dx = cam.position.x - bounds.cx;
      const dy = cam.position.y - bounds.cy;
      const dz = cam.position.z - bounds.cz;
      const camDist = Math.sqrt(dx * dx + dy * dy + dz * dz);
      let effectiveDist = camDist;
      if (this._ctl && this._ctl.target) {
        const tx = cam.position.x - this._ctl.target.x;
        const ty = cam.position.y - this._ctl.target.y;
        const tz = cam.position.z - this._ctl.target.z;
        const targetDist = Math.sqrt(tx * tx + ty * ty + tz * tz);
        if (targetDist * 1.15 < effectiveDist) effectiveDist = targetDist * 1.15;
      }
      const distRatio = effectiveDist / Math.max(80, bounds.radius);
      const lod = computeLodState(distRatio, Boolean(this.focusedIds));
      this._lodState = lod;

      if (this.handlers.onLodChange && lod.label !== this._lastLodLabel) {
        this._lastLodLabel = lod.label;
        this.handlers.onLodChange(lod.label);
      }

      const u = b.nodeMat.uniforms;
      u.uT1Scale.value = lod.t1Scale;
      u.uT2Scale.value = lod.t2Scale;
      u.uT3Scale.value = lod.t3Scale;
      u.uFocusAll.value = this.focusedIds ? 1.0 : 0.0;
      b.nodeMat.uniformsNeedUpdate = true;

      b.linkGeo.setDrawRange(0, b.tierEndVerts[lod.maxTier]);
    }

    _applyBatchVisibility() {
      const b = this._batch;
      if (!b) return;
      const types = this.visibleTypes, focus = this.focusedIds, allowed = this.allowedIds;
      const typeSet = types ? new Set(types) : null;
      const { nodes, visMask, visAttrArr, visAttr } = b;
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        const vis = (!typeSet || typeSet.has(n.type)) && (!allowed || allowed.has(n.id)) && (!focus || focus.has(n.id));
        visMask[i] = vis ? 1 : 0;
        visAttrArr[i] = vis ? 1.0 : 0.0;
      }
      visAttr.needsUpdate = true;
      this._packBatchLinks();
    }

    _setBatchHover(idx) {
      const b = this._batch;
      if (!b || b.hoverIdx === idx) return;
      b.hoverIdx = idx;
      b.nodeMat.uniforms.uHoverIdx.value = idx >= 0 ? idx : -1.0;
      b.nodeMat.uniformsNeedUpdate = true;
      this._wake(600);
    }

    _pickBatchNode(clientX, clientY) {
      const b = this._batch;
      if (!b || !this.kg || !b.spatialGrid) return -1;
      const rect = this._container.getBoundingClientRect();
      if (!rect.width || !rect.height) return -1;
      const mx = ((clientX - rect.left) / rect.width) * 2 - 1;
      const my = -((clientY - rect.top) / rect.height) * 2 + 1;
      const cam = this.kg.camera();
      if (!cam) return -1;
      b.raycaster.setFromCamera({ x: mx, y: my }, cam);
      const { origin, direction } = b.raycaster.ray;
      const { visMask, tiers, nodes } = b;
      const lod = this._lodState || computeLodState(0, Boolean(this.focusedIds));
      const focusAll = Boolean(this.focusedIds);
      const selId = this.selectedId;
      const anims = this._nodeAnims;

      return b.spatialGrid.pickRay(
        origin.x, origin.y, origin.z,
        direction.x, direction.y, direction.z,
        (i) => {
          if (!visMask[i]) return false;
          if (focusAll) return true;
          const tier = tiers[i];
          if (tier === 0) return true;
          const n = nodes[i];
          if ((selId && n.id === selId) || anims.has(n.id)) return true;
          const s = tier === 1 ? lod.t1Scale : tier === 2 ? lod.t2Scale : lod.t3Scale;
          return s >= 0.08;
        }
      );
    }

    _onBatchHover(e) {
      const now = nowMs();
      if (now - this._lastHoverAt < 50) return;
      this._lastHoverAt = now;
      const idx = this._pickBatchNode(e.clientX, e.clientY);
      this._setBatchHover(idx);
      if (idx < 0) {
        this._container.style.cursor = 'grab';
        this._hideTooltip();
        return;
      }
      this._showHoverNode(this._batch.nodes[idx], e.clientX, e.clientY);
    }

    _onHoverNode(node) {
      if (!node) {
        this._container.style.cursor = 'grab';
        this._hideTooltip();
        return;
      }
      const p = this._lastPointer || { x: 0, y: 0 };
      this._showHoverNode(node, p.x, p.y);
    }

    _showHoverNode(node, x, y) {
      this._container.style.cursor = 'pointer';
      this._ensureTooltip();
      if (!this._tooltip) return;
      if (!this._hoverNode || this._hoverNode.id !== node.id) {
        this._hoverNode = node;
        this._tooltip.innerHTML = nodeTitleHtml(node);
        this._hoverDetailId = node.id;
        this._scheduleDetail(node.id);
      }
      const vw = root.innerWidth || 1920;
      this._tooltip.style.left = Math.min(x + 14, vw - 360) + 'px';
      this._tooltip.style.top = (y + 14) + 'px';
      this._tooltip.style.display = 'block';
    }

    _ensureTooltip() {
      if (this._tooltip || !root.document) return;
      const tip = root.document.createElement('div');
      tip.className = 'scene-tooltip';
      tip.style.cssText = 'position:fixed;pointer-events:none;z-index:50;display:none;max-width:340px;color:#e0e0e0;background:rgba(15,15,26,0.92);border:1px solid #3a3a5e;border-radius:6px;padding:5px 8px;font-size:12px;line-height:1.35;';
      root.document.body.appendChild(tip);
      this._tooltip = tip;
    }

    _scheduleDetail(id) {
      if (this._hoverTimer) { clearTimeout(this._hoverTimer); this._hoverTimer = null; }
      const cached = this._hoverDetail.get(id);
      if (cached) { this._renderDetail(cached); return; }
      this._hoverTimer = setTimeout(() => {
        this._hoverTimer = null;
        if (this._hoverDetailId !== id) return;
        this._fetchDetail(id);
      }, 1000);
    }

    async _fetchDetail(id) {
      const graph = this._graphKey;
      let detail = null;
      try {
        const res = await fetch('/api/node/' + encodeURIComponent(id) +
          (graph ? '?graph=' + encodeURIComponent(graph) : ''));
        if (res.ok) detail = await res.json();
      } catch {}
      if (!detail) return;
      this._hoverDetail.set(id, detail);
      if (this._hoverDetail.size > 200) {
        const oldest = this._hoverDetail.keys().next();
        if (!oldest.done) this._hoverDetail.delete(oldest.value);
      }
      if (this._hoverDetailId === id) this._renderDetail(detail);
    }

    _renderDetail(detail) {
      if (!this._tooltip || !detail) return;
      this._tooltip.innerHTML = nodeTitleHtml(this._hoverNode) + nodeDetailHtml(detail);
    }

    _hideTooltip() {
      this._hoverNode = null;
      this._hoverDetailId = null;
      if (this._hoverTimer) { clearTimeout(this._hoverTimer); this._hoverTimer = null; }
      if (this._tooltip) this._tooltip.style.display = 'none';
    }

    _disposeBatchObjects() {
      const b = this._batch;
      if (!b) return;
      try { this.kg.scene().remove(b.group); } catch {}
      try { b.nodeGeo.dispose(); } catch {}
      try { b.nodeMat.dispose(); } catch {}
      try { b.linkGeo.dispose(); } catch {}
      try { b.linkMat.dispose(); } catch {}
      this._batch = null;
      this._hideTooltip();
    }

    _teardownBatch() {
      this._disposeBatchObjects();
      if (this._batched) {
        this._batched = false;
        try { this.kg.enablePointerInteraction(true); } catch {}
      }
    }

    _tune(count) {
      const big = count >= 2500;
      if (big === this._big) return;
      this._big = big;
      try { this.kg.nodeResolution(big ? 3 : 8); } catch {}
      try { if (this._ctl) this._ctl.autoRotate = !big; } catch {}
      try {
        const dpr = Math.min(root.devicePixelRatio || 1, big ? 1 : 1.5);
        this.kg.renderer().setPixelRatio(dpr);
        if (this._batch && this._batch.nodeMat && this._container) {
          this._batch.nodeMat.uniforms.uPixelHeight.value = Math.max(1, (this._container.clientHeight || 1) * dpr);
          this._batch.nodeMat.uniformsNeedUpdate = true;
        }
      } catch {}
    }

    _applyVisibility() {
      if (this._batched && this._batch) {
        this._applyBatchVisibility();
        return;
      }
      const nodes = this._nodesById, types = this.visibleTypes, focus = this.focusedIds, allowed = this.allowedIds;
      const typeSet = types ? new Set(types) : null;
      const visible = (id) => {
        const n = nodes.get(id);
        if (!n) return false;
        if (typeSet && !typeSet.has(n.type)) return false;
        if (allowed && !allowed.has(id)) return false;
        if (focus && !focus.has(id)) return false;
        return true;
      };
      this.kg.nodeVisibility((n) => visible(n.id));
      this.kg.linkVisibility((l) => visible(idOf(l.source)) && visible(idOf(l.target)));
    }

    _seek(id) {
      const n = this._nodesById.get(id);
      if (!n || !Number.isFinite(n.x) || !Number.isFinite(n.y) || !Number.isFinite(n.z)) return false;
      const dist = Math.max(55, Math.min(180, (n._r || 5) * 18));
      this.kg.cameraPosition({ x: n.x, y: n.y, z: n.z + dist }, n, 700);
      setTimeout(() => this._applyBatchLod(), 750);
      return true;
    }

    _retry(id) {
      this._pending = id; this._tries = 0;
      if (this._timer) clearTimeout(this._timer);
      const tick = () => {
        this._timer = null;
        if (this._pending !== id) return;
        if (this._seek(id) || ++this._tries > 20) { this._pending = null; return; }
        this._timer = setTimeout(tick, 200);
      };
      this._timer = setTimeout(tick, 200);
    }
  }

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = {
      cosine,
      mutualKnn,
      communities,
      isFolderNode,
      nodeTier,
      nodeRadius,
      computeLodState,
      SpatialGrid3D,
      ForceGraph,
    };
  }
  if (typeof window !== 'undefined') window.ForceGraph = ForceGraph;
})();
