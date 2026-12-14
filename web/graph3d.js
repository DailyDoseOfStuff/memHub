/* memHub 3D context universe. Same constructor contract as the old 2D graph
   (onSelect, onFocus, setData, setFilter, select, focusNeighborhood).

   Similarity links join each node to its mutual top-k cosine neighbours; real
   edges join the same graph. Weighted label propagation over that union graph
   assigns communities, one colour per group.
   ponytail: O(N^2) kNN pass; fine to ~2k nodes, switch to HNSW beyond that. */
(function () {
  'use strict';
  const root = typeof window !== 'undefined' ? window : globalThis;
  const MIN_COS = 0.35, KNN_K = 6, MAX_SIM_NODES = 2000;
  // Above this node count the server layout is authoritative and we render via
  // a single InstancedMesh + LineSegments (2 WebGL draw calls instead of 40k+)
  // with zero d3 simulation ticks in the browser.
  const LARGE_NODES = 1500;
  const NODE_REL_SIZE = 4.4;
  const COORDS = ['x', 'y', 'z', 'vx', 'vy', 'vz'];
  // graphify-derived star-map palette: saturated type colours on deep navy
  const TYPE = { project: '#a78bfa', file: '#60a5fa', function: '#22d3ee', variable: '#2dd4bf', concept: '#f472b6', person: '#fbbf24', decision: '#34d399', session: '#f87171', note: '#94a3b8' };
  const idOf = (x) => (x && typeof x === 'object' ? x.id : x);
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const escLabel = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ESC[c]);
  // graphify Tableau-10 community palette (exporters/base.py COMMUNITY_COLORS)
  const PALETTE = ['#4E79A7', '#F28E2B', '#E15759', '#76B7B2', '#59A14F', '#EDC948', '#B07AA1', '#FF9DA7', '#9C755F', '#BAB0AC'];
  const communityColor = (i) => PALETTE[Math.abs(i) % PALETTE.length];
  const fmtVal = (v) => (typeof v === 'number' ? (Math.round(v * 100) / 100).toString() : null);
  const nowMs = () => (root.performance && root.performance.now) ? root.performance.now() : Date.now();
  function recordPerf(name, ms, extra) {
    if (!root.__memhubPerf) root.__memhubPerf = [];
    root.__memhubPerf.push(Object.assign({ name, ms: Math.round(ms * 10) / 10 }, extra || null));
    if (root.__memhubPerf.length > 80) root.__memhubPerf.shift();
  }
  const getThree = () => root.THREE || (root.ForceGraph3D && root.ForceGraph3D.THREE) || null;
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
    return na && nb ? dot / Math.sqrt(na * nb) : 0; // vectors are rounded, not exactly unit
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
      // top-k per id, ties by id so runs are reproducible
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

  // Weighted label propagation. Real edges weigh 1, sim links weigh cosine.
  // Deterministic: sorted ids, current label wins ties, groups numbered by
  // first occurrence in sorted id order. Index-based: a 10k-node graph ran
  // ~600 ms with string Maps, ~60 ms with Int32 labels and flat heights.
  function communities(nodes, links, maxRounds) {
    const ids = [...new Set((nodes || []).map((n) => (typeof n === 'string' ? n : n && n.id)).filter(Boolean))].sort();
    const n = ids.length;
    if (!n) return new Map();
    const idx = new Map(ids.map((id, i) => [id, i]));
    const nbrs = new Array(n);
    for (let i = 0; i < n; i++) nbrs[i] = [];
    for (const l of links || []) {
      const a = idx.get(idOf(l.source !== undefined ? l.source : l[0]));
      const b = idx.get(idOf(l.target !== undefined ? l.target : l[1]));
      if (a === undefined || b === undefined || a === b) continue;
      const w = (l && typeof l === 'object' && (l.sim || l.weight)) || 1;
      nbrs[a].push(b, w);
      nbrs[b].push(a, w);
    }
    const label = new Int32Array(n);
    for (let i = 0; i < n; i++) label[i] = i;
    const tally = new Float64Array(n);
    const touched = [];
    for (let round = 0; round < (maxRounds || 24); round++) {
      let changed = false;
      for (let i = 0; i < n; i++) {
        const list = nbrs[i];
        for (let j = 0; j < list.length; j += 2) {
          const lab = label[list[j]];
          if (tally[lab] === 0) touched.push(lab);
          tally[lab] += list[j + 1];
        }
        const cur = label[i];
        let best = cur, bestW = tally[cur];
        touched.sort((x, y) => x - y); // ascending id = ascending label, stable ties
        for (const lab of touched) {
          const w = tally[lab];
          if (w > bestW) { best = lab; bestW = w; }
        }
        for (const lab of touched) tally[lab] = 0;
        touched.length = 0;
        if (best !== cur) { label[i] = best; changed = true; }
      }
      if (!changed) break;
    }
    const count = new Int32Array(n);
    for (let i = 0; i < n; i++) count[label[i]]++;
    const remap = new Int32Array(n).fill(-1);
    const groups = new Map();
    let gi = 0;
    for (let i = 0; i < n; i++) {
      const lab = label[i];
      if (count[lab] < 2) { groups.set(ids[i], -1); continue; } // singleton = type colour
      if (remap[lab] < 0) remap[lab] = gi++;
      groups.set(ids[i], remap[lab]);
    }
    return groups;
  }

  function isVisible(n, typeSet, allowed, focus) {
    return !!n && (!typeSet || typeSet.has(n.type)) && (!allowed || allowed.has(n.id)) && (!focus || focus.has(n.id));
  }

  // Centre and spread of the nodes that have coordinates. The radius is the
  // 97th percentile distance: a few far outliers would shrink the rest to a dot.
  function frameOf(nodes) {
    const pts = (nodes || []).filter((n) => Number.isFinite(n.x) && Number.isFinite(n.y) && Number.isFinite(n.z));
    if (!pts.length) return null;
    let sx = 0, sy = 0, sz = 0;
    for (const n of pts) { sx += n.x; sy += n.y; sz += n.z; }
    const cx = sx / pts.length, cy = sy / pts.length, cz = sz / pts.length;
    const dists = Float64Array.from(pts, (n) => Math.hypot(n.x - cx, n.y - cy, n.z - cz)).sort();
    const radius = dists[Math.floor(dists.length * 0.97)] || dists[dists.length - 1];
    return { cx, cy, cz, radius };
  }

  // Camera pose for a frame. 'overview' backs off until the cloud fits the
  // view; 'center' sits on the centroid so orbiting looks outward at the graph.
  function cameraFor(f, mode, fovDeg, aspect) {
    const lookAt = { x: f.cx, y: f.cy, z: f.cz };
    if (mode === 'center') return { pos: { x: f.cx, y: f.cy, z: f.cz + Math.max(1, f.radius * 0.02) }, lookAt };
    const fov = (fovDeg || 50) * Math.PI / 180;
    const fitH = f.radius / Math.sin(fov / 2);
    const fitW = f.radius / Math.sin(Math.atan(Math.tan(fov / 2) * (aspect || 1)));
    return { pos: { x: f.cx, y: f.cy, z: f.cz + Math.max(fitH, fitW) * 1.05 }, lookAt };
  }

  // 2D map transform: screen = (x * scale + tx, -y * scale + ty), y up like 3D.
  function fitView(nodes, w, h, pad) {
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const n of nodes || []) {
      if (!Number.isFinite(n.x) || !Number.isFinite(n.y)) continue;
      if (n.x < x0) x0 = n.x; if (n.x > x1) x1 = n.x;
      if (n.y < y0) y0 = n.y; if (n.y > y1) y1 = n.y;
    }
    if (x0 === Infinity) return { scale: 1, tx: w / 2, ty: h / 2 };
    const p = pad == null ? 32 : pad;
    const scale = Math.min(Math.max(1, w - 2 * p) / Math.max(1, x1 - x0), Math.max(1, h - 2 * p) / Math.max(1, y1 - y0));
    return { scale, tx: w / 2 - ((x0 + x1) / 2) * scale, ty: h / 2 + ((y0 + y1) / 2) * scale };
  }

  const flatRadius = (n) => (n._proj ? 6 : 2 + Math.min(4, Math.sqrt(n._deg || 0) * 0.7));

  // Nearest node to a screen point, within its radius plus a few pixels.
  function pickFlat(nodes, view, sx, sy) {
    let best = null, bestD = Infinity;
    for (const n of nodes || []) {
      if (!Number.isFinite(n.x) || !Number.isFinite(n.y)) continue;
      const d = Math.hypot(n.x * view.scale + view.tx - sx, -n.y * view.scale + view.ty - sy);
      if (d <= flatRadius(n) + 4 && d < bestD) { best = n; bestD = d; }
    }
    return best;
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
      this._builtKey = null;      // key of the last real scene rebuild
      this._paused = false;       // animation loop paused while idle/hidden
      this._idleTimer = null;
      this._engineIdle = true;    // true once the simulation has cooled down
      this._big = null;           // large-graph tuning applied?
      this._ctl = null;
      this._batched = false;      // true when using InstancedMesh + LineSegments
      this._batch = null;         // GPU buffers and picking state for batched mode
      this._kgCleared = false;
      this._lastHoverAt = 0;
      this._downPos = null;
      this._tooltip = null;
      this._hoverTimer = null;
      this._hoverDetailId = null;
      this._hoverDetail = new Map(); // node id -> /api/node detail (hover dwell cache)
      this._fittedKey = null;        // graph key whose layout the camera already framed
      this.cameraMode = 'overview';  // 'overview' | 'center'

      this.kg = new root.ForceGraph3D(container);
      // transparent canvas: the nebula/starfield depth lives in CSS behind it
      this.kg.backgroundColor('rgba(0,0,0,0)').showNavInfo(false)
        .cooldownTicks(180)       // initial settle only; lowered to 40 when idle
        .cooldownTime(8000)
        .nodeRelSize(NODE_REL_SIZE)
        .nodeVal((n) => (n._proj ? 9 : 2.2 + Math.sqrt(n._deg || 0) * 1.1)) // project cores are the big stars
        .nodeColor((n) => n._color || '#8b929d')
        .nodeLabel(() => null) // tooltip is ours: key/title first, details after a dwell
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
        .onEngineTick(() => this._changed())
        .onEngineStop(() => {
          this._engineIdle = true;
          // small live graphs get no auto-fit; still honour 'center' once per graph
          if (this.cameraMode === 'center' && this._fittedKey !== this._graphKey && this.recenter()) {
            this._fittedKey = this._graphKey;
          }
          this._changed();
          if (this._pending && this._seek(this._pending)) this._pending = null;
          this._idleSoon(600);
        });

      container.style.cursor = 'grab';
      // ambient drift until the user grabs the scene; slower than hand orbit.
      // Large graphs skip it: every rotated frame repaints the scene.
      try {
        const ctl = this.kg.controls();
        this._ctl = ctl;
        if (ctl && typeof ctl.addEventListener === 'function') {
          ctl.autoRotate = true;
          ctl.autoRotateSpeed = 0.35;
          ctl.addEventListener('start', () => { ctl.autoRotate = false; });
        }
      } catch {}
      this._resize = () => {
        this.kg.width(container.clientWidth || 1).height(container.clientHeight || 1);
        if (this._paused) this._wake(700); // repaint after a resize while idle-paused
      };
      this._resize();
      this._sv = null; // server layout: { hash, positions, links }
      if (typeof root.ResizeObserver !== 'undefined') {
        this._observer = new root.ResizeObserver(this._resize);
        this._observer.observe(container);
      }
      // any user grab wakes the paused render loop; hidden tabs stop it entirely
      this._pointerDown = false;
      const wake = () => this.resume();
      const endPointer = () => {
        if (!this._pointerDown) return;
        this._pointerDown = false;
        this._idleSoon(1200);
      };
      container.addEventListener('pointerdown', (e) => {
        this._pointerDown = true;
        this._downPos = { x: e.clientX, y: e.clientY, btn: e.button };
        if (this._batched) this._hideTooltip();
        wake();
      }, { passive: true });
      container.addEventListener('pointermove', (e) => {
        this._lastPointer = { x: e.clientX, y: e.clientY };
        if (this._paused) { wake(); this._idleSoon(1200); } // hover/tooltips need a live loop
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
      }, 260); // defer select so a double-click can become focus
    }

    _handleBgClick() {
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      this._lastClickId = null;
      this.focusedIds = null;
      this._applyVisibility();
      if (this.handlers.onSelect) this.handlers.onSelect(null);
    }

    // Resume the animation loop (paused when idle or while the tab is hidden).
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

    // After the initial cooldown only a short settle is allowed; then the
    // render loop stops. Drag/select/filter wake it up again.
    _idleSoon(delay) {
      if (this._idleTimer) clearTimeout(this._idleTimer);
      this._idleTimer = setTimeout(() => {
        this._idleTimer = null;
        if (this._pointerDown) { this._idleSoon(1200); return; } // drag in progress
        if (this._pending) { this._idleSoon(1200); return; }     // camera seek retrying
        if (!this._engineIdle) return; // engine still settling: let it finish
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

    // The graph key every API call must carry (embeddings live per graph).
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
      // a snapshot swap invalidates a pending deferred click on a vanished node
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      this._lastClickId = null;
      this.resume(); // a data swap needs a live render loop; idle pause resumes after the engine stops
      // Similarity links come from the server layout, which is deterministic and
      // already hashed for this exact node set. The old client-side kNN pulled
      // /api/embeddings (79 MB on a 10k-node graph) and re-did the same work.
      this._rev = this._full.embedRev || 0;
      this._render();
      recordPerf('setData.total', nowMs() - t, { nodes: (this._full.nodes || []).length });
    }

    setFilter(types, allowedIds) {
      this.visibleTypes = types;
      this.allowedIds = allowedIds || null; // optional project-galaxy filter (Set of node ids)
      this._applyVisibility(); // visibility only: no reheat, no graphData rebuild
      this._wake(900);         // paint the visibility change even if idle-paused
    }

    // Server-computed deterministic layout (GET /api/layout): seeds browser
    // coords for fresh nodes and replaces the client kNN pass when fresh.
    setServerLayout(data) {
      if (!data) return;
      if (!data.positions) return;
      // Same map hash: reuse the positions already in the simulation.
      if (this._sv && this._sv.hash && data.hash && this._sv.hash === data.hash) return;
      const t = nowMs();
      this._sv = data;
      // Topology already built from a previous server map: just move the nodes.
      // A full rebuild would re-run communities and re-create 10k three objects.
      if (this._cache && this._cache.server && this._nodesById.size) {
        this._seedPositions();
        recordPerf('layout.inplace', nowMs() - t, { nodes: this._nodesById.size });
        return;
      }
      this._cache = null;
      this._builtKey = null;
      this.resume();
      this._render();
      recordPerf('layout.full', nowMs() - t);
    }

    // Apply server coordinates to live node objects without touching topology.
    _seedPositions() {
      const sv = this._sv;
      if (!sv || !sv.positions) return;
      let moved = 0;
      for (const id in sv.positions) {
        const n = this._nodesById.get(id);
        if (!n) continue;
        const p = sv.positions[id];
        n.x = p[0]; n.y = p[1]; n.z = p[2];
        n.vx = 0; n.vy = 0; n.vz = 0;
        moved++;
      }
      if (moved) {
        if (this._batched && this._batch) {
          this._syncBatchPositions();
        } else {
          try { this.kg.refresh(); } catch {}
        }
        this._fitOnce();
        this._wake(600);
        this._changed();
      }
    }

    // Frame the whole layout once per graph. The spherical seed is much wider
    // than the old cube, so the default camera distance leaves most of it off
    // screen. Batched mode keeps nodes outside three's graphData, so zoomToFit
    // cannot see them; compute the bounds here instead.
    _fitOnce() {
      if (this._fittedKey === this._graphKey) return;
      if (!this._sv || !this._sv.positions) return; // frame the real layout, not the placeholder
      if (!this._batch || !this._batch.nodes.length) return;
      if (this.recenter()) this._fittedKey = this._graphKey;
    }

    setCameraMode(mode, move) {
      this.cameraMode = mode === 'center' ? 'center' : 'overview';
      if (move) this.recenter();
    }

    // Point the camera at the visible graph in the current mode.
    recenter(ms) {
      const f = frameOf(this._visibleNodes());
      if (!f || !Number.isFinite(f.radius) || f.radius <= 0) return false;
      try {
        const cam = this.kg.camera();
        const aspect = (cam && cam.aspect) || root.innerWidth / Math.max(1, root.innerHeight);
        const p = cameraFor(f, this.cameraMode, cam && cam.fov, aspect);
        this.kg.cameraPosition(p.pos, p.lookAt, ms == null ? 700 : ms);
        this._wake(1800); // keep the loop alive until the camera tween ends
      } catch { return false; }
      return true;
    }

    _visibleNodes() {
      const typeSet = this.visibleTypes ? new Set(this.visibleTypes) : null;
      const out = [];
      for (const n of this._nodesById.values()) if (isVisible(n, typeSet, this.allowedIds, this.focusedIds)) out.push(n);
      return out;
    }

    // Visible nodes and links for the 2D map (same objects the 3D view uses).
    snapshot() {
      const nodes = this._visibleNodes();
      const ids = new Set(nodes.map((n) => n.id));
      const links = ((this._cache && this._cache.links) || [])
        .filter((l) => ids.has(idOf(l.source)) && ids.has(idOf(l.target)));
      return { nodes, links, byId: this._nodesById, selectedId: this.selectedId };
    }

    _changed() {
      if (this.handlers.onChange) this.handlers.onChange();
    }

    // Clear everything tied to the previous graph (selection -> different store).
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
      this.focusedIds = null; this.selectedId = null; this.allowedIds = null;
      this._lastClickId = null;
      this._teardownBatch();
      this._hideTooltip();
      this._hoverDetail.clear();
      try { this.kg.graphData({ nodes: [], links: [] }); this._kgCleared = true; } catch {}
      this._engineIdle = true;
      this.resume();
      this._changed();
    }

    select(id) {
      this.selectedId = id || null;
      this._changed();
      if (!id) return;
      this._wake(1500);
      if (this._seek(id)) { this._pending = null; return; }
      this._retry(id); // coords may not exist until the layout settles
    }

    focusNeighborhood(subgraph, centerId) {
      this.focusedIds = subgraph && Array.isArray(subgraph.nodes) ? new Set(subgraph.nodes.map((n) => idOf(n))) : null;
      this._applyVisibility();
      this._wake(1500);
      this.select(centerId);
    }

    _render() {
      const t0 = nowMs();
      const data = this._full || { nodes: [], edges: [] };
      const nodesIn = data.nodes || [], edgesIn = data.edges || [];
      const ids = nodesIn.map((n) => n.id).sort(), eids = edgesIn.map((e) => e.id).sort();
      const nodeSet = new Set(ids);
      const key = `${this._rev || 0}|${ids.join(',')}|${eids.join(',')}`;
      this._tune(nodesIn.length);
      const tKey = nowMs();
      if (this._cache && this._cache.key === key && this._builtKey === key) {
        // Notes-only (or meta-only) snapshot refresh: the topology is identical,
        // so keep positions and the live simulation. Never reheat for a note.
        let metaChanged = false;
        for (const src of nodesIn) {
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
      if (!this._cache || this._cache.key !== key) {
        const seen = new Set(), links = [];
        // Server layout is authoritative when fresh: it cannot race a data
        // change because its links were hashed for exactly this node/edge set.
        let usedServer = false;
        if (this._sv && Array.isArray(this._sv.links)) {
          usedServer = true;
          for (const l of this._sv.links) {
            if (!nodeSet.has(l.source) || !nodeSet.has(l.target)) { usedServer = false; break; }
          }
        }
        if (usedServer) {
          for (const l of this._sv.links) {
            if (l.real) links.push({ source: l.source, target: l.target, sim: 0, real: 1, val: l.w });
            else links.push({ source: l.source, target: l.target, sim: l.w || l.sim || 1, val: l.w || l.sim || 1 });
          }
        } else {
          for (const e of edgesIn) {
            const s = idOf(e.source), t = idOf(e.target);
            if (!s || !t || !nodeSet.has(s) || !nodeSet.has(t)) continue;
            const a = s < t ? s : t, b = s < t ? t : s, pair = a + '\u0000' + b;
            if (seen.has(pair)) continue; // real edge wins, one link per pair
            seen.add(pair);
            const w = typeof e.weight === 'number' && e.weight > 0 ? e.weight : 1;
            links.push({ source: a, target: b, sim: 0, real: 1, val: w });
          }
          const vec = {};
          for (const id of Object.keys(this._vec || {})) {
            if (nodeSet.has(id)) vec[id] = this._vec[id];
          }
          for (const l of mutualKnn(vec, KNN_K, MIN_COS)) {
            if (!nodeSet.has(l.source) || !nodeSet.has(l.target)) continue;
            const pair = l.source + '\u0000' + l.target;
            if (seen.has(pair)) continue;
            seen.add(pair);
            links.push({ source: l.source, target: l.target, sim: l.sim, val: l.sim });
          }
        }
        const degree = new Map();
        for (const l of links) {
          degree.set(l.source, (degree.get(l.source) || 0) + 1);
          degree.set(l.target, (degree.get(l.target) || 0) + 1);
        }
        const rounds = nodesIn.length >= LARGE_NODES ? 8 : 24;
        const tComm = nowMs();
        this._cache = { key, links, groups: communities(nodesIn, links, rounds), degree, server: usedServer };
        recordPerf('links+communities', nowMs() - tKey, { nodes: nodesIn.length, links: links.length, commMs: Math.round(nowMs() - tComm) });
      }
      const cache = this._cache, prev = this._nodesById, sv = this._sv;
      const total = nodesIn.length || 1;
      const nodes = nodesIn.map((src, idx) => {
        const n = { ...src }, old = prev.get(n.id);
        if (old) for (const p of COORDS) if (old[p] !== undefined) n[p] = old[p];
        if (!old && n.x === undefined && sv && sv.positions && sv.positions[n.id]) {
          n.x = sv.positions[n.id][0];
          n.y = sv.positions[n.id][1];
          n.z = sv.positions[n.id][2];
        }
        if (n.x === undefined && nodesIn.length >= LARGE_NODES) {
          // Deterministic spherical placeholder until /api/layout lands.
          const phi = Math.acos(1 - (2 * (idx + 0.5)) / total);
          const theta = Math.PI * (1 + Math.sqrt(5)) * idx;
          const r = 180;
          n.x = r * Math.sin(phi) * Math.cos(theta);
          n.y = r * Math.sin(phi) * Math.sin(theta);
          n.z = r * Math.cos(phi);
        }
        n._deg = cache.degree.get(n.id) || 0;
        n._proj = n.type === 'project'; // galaxy core -> big white star
        const g = cache.groups.get(n.id);
        n._color = g >= 0 ? communityColor(g) : TYPE[n.type] || '#8b929d';
        return n;
      });
      this._nodesById = new Map(nodes.map((n) => [n.id, n]));
      this._builtKey = key;

      const THREE = getThree();
      const useBatch = nodes.length >= LARGE_NODES && THREE && typeof this.kg.scene === 'function';
      if (useBatch) {
        this._renderBatched(THREE, nodes, cache.links);
        this._engineIdle = true;
        this._idleSoon(500);
        recordPerf('render', nowMs() - t0, { nodes: nodes.length, batched: true, static: true, sinceKey: Math.round(nowMs() - tKey) });
        this._changed();
        return;
      }

      this._teardownBatch();
      const links = cache.links.map((l) => ({ source: l.source, target: l.target, sim: l.sim, real: l.real, val: l.val }));
      const staticMode = nodes.length >= LARGE_NODES;
      try {
        this.kg.cooldownTicks(staticMode ? 0 : 180);
        this.kg.cooldownTime(staticMode ? 0 : 8000);
      } catch {}
      this._kgCleared = false;
      this.kg.graphData({ nodes, links }); // fresh link objects: d3 mutates source/target to refs
      this._applyVisibility();
      this._engineIdle = staticMode; // live simulations set this on engine stop
      if (staticMode) this._idleSoon(500);
      recordPerf('render', nowMs() - t0, { nodes: nodes.length, batched: false, static: staticMode, sinceKey: Math.round(nowMs() - tKey) });
      this._changed();
    }

    // ---- Batched GPU rendering (1 InstancedMesh + 1 LineSegments = 2 draw calls) ----
    _renderBatched(THREE, nodes, linksIn) {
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
      const idxById = new Map();
      for (let i = 0; i < N; i++) idxById.set(nodes[i].id, i);

      // Nodes: single InstancedMesh with per-instance color and radius scaling
      const sphereGeo = new THREE.SphereGeometry(1, 6, 4);
      const nodeMat = new THREE.MeshLambertMaterial({ color: 0xffffff, transparent: true, opacity: 0.85 });
      const nodeMesh = new THREE.Mesh(sphereGeo, nodeMat);
      nodeMesh.isInstancedMesh = true;
      nodeMesh.morphTexture = null;
      nodeMesh.boundingBox = null;
      const bsCenter = new THREE.Vector3(0, 0, 0);
      nodeMesh.boundingSphere = {
        isSphere: true,
        center: bsCenter,
        radius: 1e6,
        copy(s) { this.center.copy(s.center); this.radius = s.radius; return this; },
        applyMatrix4() { return this; },
      };
      nodeMesh.computeBoundingBox = () => {};
      nodeMesh.computeBoundingSphere = () => {};
      nodeMesh.count = N;
      nodeMesh.frustumCulled = false;
      nodeMesh.raycast = () => {};

      const imArr = new Float32Array(N * 16);
      const icArr = new Float32Array(N * 3);
      const radii = new Float32Array(N);
      const pickData = new Float32Array(N * 4);
      const col = new THREE.Color();

      for (let i = 0; i < N; i++) {
        const n = nodes[i];
        const val = n._proj ? 9 : 2.2 + Math.sqrt(n._deg || 0) * 1.1;
        const r = Math.cbrt(val) * NODE_REL_SIZE;
        radii[i] = r;
        const off = i * 16;
        imArr[off] = r; imArr[off + 5] = r; imArr[off + 10] = r; imArr[off + 15] = 1;
        imArr[off + 12] = n.x || 0; imArr[off + 13] = n.y || 0; imArr[off + 14] = n.z || 0;
        const p = i * 4;
        pickData[p] = n.x || 0; pickData[p + 1] = n.y || 0; pickData[p + 2] = n.z || 0; pickData[p + 3] = r;
        col.set(n._color || '#8b929d');
        const c = i * 3;
        icArr[c] = col.r; icArr[c + 1] = col.g; icArr[c + 2] = col.b;
      }
      const imAttr = new THREE.InstancedBufferAttribute(imArr, 16);
      const icAttr = new THREE.InstancedBufferAttribute(icArr, 3);
      nodeMesh.instanceMatrix = imAttr;
      nodeMesh.instanceColor = icAttr;

      // Links: single LineSegments with vertex colors
      const M = linksIn.length;
      const srcIdx = new Int32Array(M);
      const tgtIdx = new Int32Array(M);
      const linkColTemplate = new Float32Array(M * 3);
      let validM = 0;
      const simColor = new THREE.Color('#818cf8');
      const realColor = new THREE.Color('#aab8cc');
      for (let j = 0; j < M; j++) {
        const l = linksIn[j];
        const si = idxById.get(idOf(l.source));
        const ti = idxById.get(idOf(l.target));
        if (si === undefined || ti === undefined) continue;
        srcIdx[validM] = si;
        tgtIdx[validM] = ti;
        const base = validM * 3;
        if (l.sim) {
          const boost = 0.65 + (l.sim || 0) * 0.65;
          linkColTemplate[base] = Math.min(1, simColor.r * boost);
          linkColTemplate[base + 1] = Math.min(1, simColor.g * boost);
          linkColTemplate[base + 2] = Math.min(1, simColor.b * boost);
        } else {
          linkColTemplate[base] = realColor.r * 0.65;
          linkColTemplate[base + 1] = realColor.g * 0.65;
          linkColTemplate[base + 2] = realColor.b * 0.65;
        }
        validM++;
      }

      const posArr = new Float32Array(validM * 6);
      const colArr = new Float32Array(validM * 6);
      const linkGeo = new THREE.BufferGeometry();
      const posAttr = new THREE.BufferAttribute(posArr, 3);
      const colAttr = new THREE.BufferAttribute(colArr, 3);
      linkGeo.setAttribute('position', posAttr);
      linkGeo.setAttribute('color', colAttr);
      const linkMat = new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity: 0.42, depthWrite: false });
      const linkSegs = new THREE.Line(linkGeo, linkMat);
      linkSegs.isLineSegments = true;
      linkSegs.type = 'LineSegments';
      linkSegs.frustumCulled = false;
      linkSegs.raycast = () => {};
      linkSegs.renderOrder = 10;

      const group = new THREE.Group();
      group.add(linkSegs);
      group.add(nodeMesh);
      this.kg.scene().add(group);

      this._batch = {
        group, nodeMesh, linkSegs, sphereGeo, nodeMat, linkGeo, linkMat,
        imArr, imAttr, posArr, posAttr, colArr, colAttr,
        nodes, idxById, radii, pickData, visMask: new Uint8Array(N),
        validM, srcIdx, tgtIdx, linkColTemplate,
        raycaster: new THREE.Raycaster(),
      };
      this._applyBatchVisibility();
      this._fitOnce();
    }

    _syncBatchPositions() {
      const b = this._batch;
      if (!b) return;
      const { nodes, radii, imArr, imAttr, pickData, visMask } = b;
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        const x = n.x || 0, y = n.y || 0, z = n.z || 0;
        const p = i * 4;
        pickData[p] = x; pickData[p + 1] = y; pickData[p + 2] = z;
        const r = visMask[i] ? radii[i] : 0;
        const off = i * 16;
        imArr[off] = r; imArr[off + 5] = r; imArr[off + 10] = r;
        imArr[off + 12] = x; imArr[off + 13] = y; imArr[off + 14] = z;
      }
      imAttr.needsUpdate = true;
      this._syncBatchLinks();
    }

    _syncBatchLinks() {
      const b = this._batch;
      if (!b) return;
      const { validM, srcIdx, tgtIdx, visMask, pickData, posArr, colArr, linkColTemplate, posAttr, colAttr, linkGeo } = b;
      let k = 0;
      for (let j = 0; j < validM; j++) {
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
      posAttr.needsUpdate = true;
      colAttr.needsUpdate = true;
      linkGeo.setDrawRange(0, k / 3);
    }

    _applyBatchVisibility() {
      const b = this._batch;
      if (!b) return;
      const types = this.visibleTypes, focus = this.focusedIds, allowed = this.allowedIds;
      const typeSet = types ? new Set(types) : null;
      const { nodes, radii, imArr, imAttr, visMask } = b;
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        const vis = isVisible(n, typeSet, allowed, focus);
        visMask[i] = vis ? 1 : 0;
        const r = vis ? radii[i] : 0;
        const off = i * 16;
        imArr[off] = r; imArr[off + 5] = r; imArr[off + 10] = r;
      }
      imAttr.needsUpdate = true;
      this._syncBatchLinks();
    }

    _pickBatchNode(clientX, clientY) {
      const b = this._batch;
      if (!b || !this.kg) return -1;
      const rect = this._container.getBoundingClientRect();
      if (!rect.width || !rect.height) return -1;
      const mx = ((clientX - rect.left) / rect.width) * 2 - 1;
      const my = -((clientY - rect.top) / rect.height) * 2 + 1;
      const cam = this.kg.camera();
      if (!cam) return -1;
      b.raycaster.setFromCamera({ x: mx, y: my }, cam);
      const { origin, direction } = b.raycaster.ray;
      const ox = origin.x, oy = origin.y, oz = origin.z;
      const rx = direction.x, ry = direction.y, rz = direction.z;
      const { nodes, pickData, visMask } = b;
      let bestIdx = -1, bestT = Infinity;
      for (let i = 0; i < nodes.length; i++) {
        if (!visMask[i]) continue;
        const p = i * 4;
        const px = pickData[p], py = pickData[p + 1], pz = pickData[p + 2], r = pickData[p + 3] * 1.25;
        const dx = px - ox, dy = py - oy, dz = pz - oz;
        const t = dx * rx + dy * ry + dz * rz;
        if (t <= 0 || t >= bestT) continue;
        const cx = ox + rx * t - px, cy = oy + ry * t - py, cz = oz + rz * t - pz;
        if (cx * cx + cy * cy + cz * cz <= r * r) {
          bestT = t;
          bestIdx = i;
        }
      }
      return bestIdx;
    }

    _onBatchHover(e) {
      const now = nowMs();
      if (now - this._lastHoverAt < 50) return;
      this._lastHoverAt = now;
      const idx = this._pickBatchNode(e.clientX, e.clientY);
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
        // Key/title only until the pointer has dwelt on this node.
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

    // Fetch full node detail only after a solid dwell on the same node.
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
      try { b.sphereGeo.dispose(); } catch {}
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

    // Tune the renderer once per graph size class: sphere detail,
    // ambient rotation and pixel ratio. Avoids paying full detail on 10k nodes.
    _tune(count) {
      const big = count >= LARGE_NODES;
      if (big === this._big) return;
      this._big = big;
      try { this.kg.nodeResolution(big ? 3 : 8); } catch {}
      try { if (this._ctl) this._ctl.autoRotate = !big; } catch {}
      try {
        const dpr = Math.min(root.devicePixelRatio || 1, big ? 1 : 1.5);
        this.kg.renderer().setPixelRatio(dpr);
      } catch {}
    }

    _applyVisibility() {
      this._changed();
      if (this._batched && this._batch) {
        this._applyBatchVisibility();
        return;
      }
      const nodes = this._nodesById, types = this.visibleTypes, focus = this.focusedIds, allowed = this.allowedIds;
      const typeSet = types ? new Set(types) : null;
      const visible = (id) => isVisible(nodes.get(id), typeSet, allowed, focus);
      this.kg.nodeVisibility((n) => visible(n.id));
      this.kg.linkVisibility((l) => visible(idOf(l.source)) && visible(idOf(l.target)));
    }

    _seek(id) {
      const n = this._nodesById.get(id);
      if (!n || !Number.isFinite(n.x) || !Number.isFinite(n.y) || !Number.isFinite(n.z)) return false;
      this.kg.cameraPosition({ x: n.x, y: n.y, z: n.z + 180 }, n, 700);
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
      this._timer = setTimeout(tick, 200); // first try after layout has a beat
    }
  }

  // Top-down 2D map of the same nodes, coloured by community. Clicks go
  // through the 3D graph's handlers, so select / double-click focus match.
  class FlatMap {
    constructor(host, graph) {
      this.host = host; this.graph = graph;
      this.canvas = root.document.createElement('canvas');
      this.canvas.style.display = 'block';
      host.appendChild(this.canvas);
      this.ctx = this.canvas.getContext('2d');
      this.view = null;
      this._userMoved = false; // keep auto-fitting (live layout still moving) until the user pans or zooms
      this.active = false;
      this._raf = 0; this._drag = null; this._nodes = [];
      host.style.cursor = 'grab';
      host.addEventListener('pointerdown', (e) => {
        if (e.button !== 0) return;
        this._drag = { x: e.clientX, y: e.clientY, moved: false };
        host.setPointerCapture && host.setPointerCapture(e.pointerId);
      });
      host.addEventListener('pointermove', (e) => {
        const d = this._drag;
        if (!d || !this.view) return;
        const dx = e.clientX - d.x, dy = e.clientY - d.y;
        if (!d.moved && Math.hypot(dx, dy) < 5) return;
        d.moved = true; this._userMoved = true; host.style.cursor = 'grabbing';
        this.view.tx += dx; this.view.ty += dy;
        d.x = e.clientX; d.y = e.clientY;
        this.draw();
      });
      host.addEventListener('pointerup', (e) => {
        const d = this._drag;
        this._drag = null; host.style.cursor = 'grab';
        if (!d || d.moved || !this.view) return;
        const r = host.getBoundingClientRect();
        const n = pickFlat(this._nodes, this.view, e.clientX - r.left, e.clientY - r.top);
        if (n) this.graph._handleNodeClick(n);
        else this.graph._handleBgClick();
      });
      host.addEventListener('wheel', (e) => {
        if (!this.view) return;
        e.preventDefault();
        const r = host.getBoundingClientRect();
        const mx = e.clientX - r.left, my = e.clientY - r.top;
        const k = Math.exp(-e.deltaY * 0.0015);
        const v = this.view;
        this._userMoved = true;
        v.tx = mx - (mx - v.tx) * k; v.ty = my - (my - v.ty) * k; v.scale *= k;
        this.draw();
      }, { passive: false });
      if (typeof root.ResizeObserver !== 'undefined') new root.ResizeObserver(() => this.draw()).observe(host);
    }

    show(on) {
      this.active = !!on;
      if (on) this.fit();
    }

    fit() { this._userMoved = false; this.draw(); }

    draw() {
      if (!this.active || this._raf) return;
      this._raf = root.requestAnimationFrame(() => { this._raf = 0; this._paint(); });
    }

    _paint() {
      const w = this.host.clientWidth || 1, h = this.host.clientHeight || 1;
      const dpr = root.devicePixelRatio || 1;
      const c = this.canvas, ctx = this.ctx;
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr); c.height = Math.round(h * dpr);
        c.style.width = w + 'px'; c.style.height = h + 'px';
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      const snap = this.graph.snapshot();
      const nodes = snap.nodes.filter((n) => Number.isFinite(n.x) && Number.isFinite(n.y));
      this._nodes = nodes;
      if (!nodes.length) return;
      if (!this.view || !this._userMoved) this.view = fitView(nodes, w, h, 32);
      const { scale, tx, ty } = this.view;
      const X = (n) => n.x * scale + tx, Y = (n) => -n.y * scale + ty;
      ctx.lineWidth = 0.6;
      ctx.strokeStyle = 'rgba(170,184,204,0.18)';
      ctx.beginPath();
      for (const l of snap.links) {
        const a = snap.byId.get(idOf(l.source)), b = snap.byId.get(idOf(l.target));
        if (!a || !b || !Number.isFinite(a.x) || !Number.isFinite(b.x)) continue;
        ctx.moveTo(X(a), Y(a)); ctx.lineTo(X(b), Y(b));
      }
      ctx.stroke();
      for (const n of nodes) {
        ctx.fillStyle = n._color || '#8b929d';
        ctx.beginPath(); ctx.arc(X(n), Y(n), flatRadius(n), 0, Math.PI * 2); ctx.fill();
      }
      ctx.font = '11px system-ui, sans-serif';
      ctx.fillStyle = 'rgba(226,232,240,0.85)';
      for (const n of nodes) if (n._proj && n.label) ctx.fillText(String(n.label), X(n) + 9, Y(n) + 4);
      const sel = snap.selectedId && snap.byId.get(snap.selectedId);
      if (sel && Number.isFinite(sel.x) && Number.isFinite(sel.y)) {
        ctx.strokeStyle = '#fff'; ctx.lineWidth = 2;
        ctx.beginPath(); ctx.arc(X(sel), Y(sel), flatRadius(sel) + 4, 0, Math.PI * 2); ctx.stroke();
      }
    }
  }

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = { cosine, mutualKnn, communities, isVisible, frameOf, cameraFor, fitView, pickFlat };
  }
  if (typeof window !== 'undefined') { window.ForceGraph = ForceGraph; window.FlatMap = FlatMap; }
})();
