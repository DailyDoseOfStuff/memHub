/* memHub 2D Top-Down Clustered Graph View (Canvas 2D, zero-lag, animated).
   Implements the same controller contract as ForceGraph (graph3d.js):
   setGraph, setData, setServerLayout, setFilter, select, focusNeighborhood,
   reset, resume, setActive, notifyAdded, recenter. */
(function () {
  'use strict';
  const root = typeof window !== 'undefined' ? window : globalThis;

  const TYPE_COLORS = {
    project: '#a78bfa',
    file: '#60a5fa',
    function: '#22d3ee',
    variable: '#2dd4bf',
    concept: '#f472b6',
    person: '#fbbf24',
    decision: '#34d399',
    session: '#f87171',
    note: '#94a3b8',
  };
  const CLUSTER_PALETTE = [
    '#6366f1', '#38bdf8', '#34d399', '#f472b6', '#fbbf24',
    '#a78bfa', '#fb7185', '#2dd4bf', '#f97316', '#818cf8',
  ];
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const escLabel = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ESC[c]);
  const idOf = (x) => (x && typeof x === 'object' ? x.id : x);
  const nowMs = () => (root.performance && root.performance.now) ? root.performance.now() : Date.now();

  function hashStr(s) {
    let h = 2166136261 >>> 0;
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }
    return h / 4294967296;
  }

  function hexToRgba(hex, alpha) {
    const h = String(hex || '#6366f1').replace('#', '');
    const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h;
    const n = parseInt(full, 16);
    if (!Number.isFinite(n)) return `rgba(99,102,241,${alpha})`;
    const r = (n >> 16) & 255;
    const g = (n >> 8) & 255;
    const b = n & 255;
    return `rgba(${r},${g},${b},${alpha})`;
  }

  function easeOutElastic(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    return Math.pow(2, -10 * t) * Math.sin((t * 10 - 0.75) * ((2 * Math.PI) / 3)) + 1;
  }

  // Semantic zoom tiers: 0 = macro (always visible), 1 = files/notes, 2 = symbols/variables
  function nodeTier(n) {
    const t = n && n.type;
    if (t === 'project' || t === 'decision' || t === 'concept' || t === 'person' || t === 'session') return 0;
    if (t === 'file' || t === 'note') return 1;
    return 2; // function, variable, fine-grained elements
  }
  function clamp01(v) { return v <= 0 ? 0 : v >= 1 ? 1 : v; }

  function easeOutCubic(t) {
    return 1 - Math.pow(1 - Math.max(0, Math.min(1, t)), 3);
  }

  class Graph2D {
    constructor(container, handlers) {
      this._container = container;
      this.handlers = handlers || {};
      this._full = { nodes: [], edges: [] };
      this._sv = null;
      this._graphKey = '';
      this.visibleTypes = null;
      this.allowedIds = null;
      this.focusedIds = null;
      this.selectedId = null;
      this._active = false;

      // Layout state
      this._nodes = [];
      this._nodeById = new Map();
      this._edges = [];
      this._clusters = [];
      this._adj = new Map();
      this._layoutKey = null;

      // Camera state (world coords at screen center + zoom scale)
      this._cam = { x: 0, y: 0, k: 0.75 };
      this._fitK = 0.75;
      this._lastLodLabel = "";
      this._tween = null;
      this._fittedKey = null;

      // Live arrival animations: id -> { start, dur }
      this._nodeAnims = new Map();
      this._edgeAnims = new Map();

      // Interaction state
      this._hoverId = null;
      this._dragging = false;
      this._downPos = null;
      this._lastPointer = { x: 0, y: 0 };
      this._clickTimer = null;
      this._lastClickId = null;
      this._hoverTimer = null;
      this._hoverDetailId = null;
      this._hoverDetail = new Map();
      this._tooltip = null;

      // Render loop state
      this._raf = null;
      this._dirty = true;
      this._width = 1;
      this._height = 1;
      this._dpr = 1;

      // Create canvas element
      this._canvas = root.document.createElement('canvas');
      this._canvas.className = 'graph-2d-canvas';
      this._canvas.style.cssText = 'width:100%;height:100%;display:block;cursor:grab;touch-action:none;';
      this._ctx = this._canvas.getContext('2d');
      container.innerHTML = '';
      container.appendChild(this._canvas);

      this._bindEvents();
      this._resize();
      if (typeof root.ResizeObserver !== 'undefined') {
        this._observer = new root.ResizeObserver(() => this._resize());
        this._observer.observe(container);
      }
    }

    _resize() {
      const w = Math.max(1, this._container.clientWidth || 1);
      const h = Math.max(1, this._container.clientHeight || 1);
      const dpr = Math.min(root.devicePixelRatio || 1, 2);
      if (w === this._width && h === this._height && dpr === this._dpr) return;
      this._width = w;
      this._height = h;
      this._dpr = dpr;
      this._canvas.width = Math.round(w * dpr);
      this._canvas.height = Math.round(h * dpr);
      this._requestDraw();
    }

    setActive(active) {
      this._active = !!active;
      if (this._active) {
        this._resize();
        if (this._nodes.length && this._fittedKey !== this._graphKey) {
          this.recenter(false);
          this._fittedKey = this._graphKey;
        }
        this._requestDraw();
      } else {
        this._hideTooltip();
        if (this._raf) { cancelAnimationFrame(this._raf); this._raf = null; }
      }
    }

    setGraph(key) {
      const next = key || '';
      if (next === this._graphKey) return;
      this._graphKey = next;
      this._layoutKey = null;
      this._fittedKey = null;
      this._hoverDetail.clear();
      this._nodeAnims.clear();
      this._edgeAnims.clear();
    }

    setServerLayout(data) {
      if (!data || !data.positions) return;
      this._sv = data;
      // Server layout carries similarity links; rebuild clusters if topology exists
      if (this._full.nodes && this._full.nodes.length) {
        this._layoutKey = null;
        this._rebuildLayout();
      }
    }

    setData(graphData) {
      this._full = graphData || { nodes: [], edges: [] };
      this._rebuildLayout();
    }

    notifyAdded(addedNodeIds, addedEdgeIds) {
      const t = nowMs();
      for (const id of addedNodeIds || []) {
        this._nodeAnims.set(id, { start: t, dur: 1700 });
      }
      for (const id of addedEdgeIds || []) {
        this._edgeAnims.set(id, { start: t, dur: 1400 });
      }
      if ((addedNodeIds && addedNodeIds.length) || (addedEdgeIds && addedEdgeIds.length)) {
        this._requestDraw();
      }
    }

    setFilter(types, allowedIds) {
      this.visibleTypes = types;
      this.allowedIds = allowedIds || null;
      this._applyVisibility();
      this._requestDraw();
    }

    select(id) {
      this.selectedId = id || null;
      if (id) {
        const n = this._nodeById.get(id);
        if (n) {
          const targetK = Math.max(this._cam.k, 1.05);
          this._tweenCamera(n.x, n.y, targetK, 480);
        }
      }
      this._requestDraw();
    }

    focusNeighborhood(subgraph, centerId) {
      this.focusedIds = subgraph && Array.isArray(subgraph.nodes)
        ? new Set(subgraph.nodes.map((n) => idOf(n)))
        : null;
      this._applyVisibility();
      this.select(centerId);
      this._requestDraw();
    }

    reset() {
      this._full = { nodes: [], edges: [] };
      this._sv = null;
      this._nodes = [];
      this._nodeById.clear();
      this._edges = [];
      this._clusters = [];
      this._adj.clear();
      this._layoutKey = null;
      this._fittedKey = null;
      this.focusedIds = null;
      this.selectedId = null;
      this.allowedIds = null;
      this._nodeAnims.clear();
      this._edgeAnims.clear();
      this._hideTooltip();
      this._requestDraw();
    }

    resume() {
      if (this._active) this._requestDraw();
    }

    recenter(animate = true) {
      if (!this._nodes.length) return;
      let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      let count = 0;
      for (const n of this._nodes) {
        if (!n._vis) continue;
        if (n.x < minX) minX = n.x;
        if (n.x > maxX) maxX = n.x;
        if (n.y < minY) minY = n.y;
        if (n.y > maxY) maxY = n.y;
        count++;
      }
      if (!count) return;
      for (const c of this._clusters) {
        if (c.cx - c.radius < minX) minX = c.cx - c.radius;
        if (c.cx + c.radius > maxX) maxX = c.cx + c.radius;
        if (c.cy - c.radius < minY) minY = c.cy - c.radius;
        if (c.cy + c.radius > maxY) maxY = c.cy + c.radius;
      }
      const cx = (minX + maxX) / 2;
      const cy = (minY + maxY) / 2;
      const spanX = Math.max(200, maxX - minX + 140);
      const spanY = Math.max(200, maxY - minY + 140);
      const fitK = Math.min(this._width / spanX, this._height / spanY) * 0.92;
      const k = Math.max(0.06, Math.min(2.2, fitK));
      this._fitK = k;
      if (animate) this._tweenCamera(cx, cy, k, 520);
      else {
        this._tween = null;
        this._cam = { x: cx, y: cy, k };
        this._requestDraw();
      }
    }

    _tweenCamera(tx, ty, tk, dur) {
      this._tween = {
        sx: this._cam.x, sy: this._cam.y, sk: this._cam.k,
        tx, ty, tk,
        start: nowMs(),
        dur: dur || 480,
      };
      this._requestDraw();
    }

    // ---- Top-Down Clustered Layout ----
    _rebuildLayout() {
      const nodesIn = this._full.nodes || [];
      const edgesIn = this._full.edges || [];
      const ids = nodesIn.map((n) => n.id).sort();
      const eids = edgesIn.map((e) => e.id).sort();
      const key = `${ids.join(',')}|${eids.join(',')}|${(this._sv && this._sv.hash) || ''}`;
      if (this._layoutKey === key && this._nodes.length) {
        // Refresh metadata/labels in place without moving nodes
        for (const src of nodesIn) {
          const n = this._nodeById.get(src.id);
          if (n) { n.label = src.label; n.meta = src.meta; }
        }
        this._applyVisibility();
        this._requestDraw();
        return;
      }
      this._layoutKey = key;

      const nodeSet = new Set(ids);
      const deg = new Map();
      const adj = new Map();
      const edges = [];
      const seenPair = new Set();

      for (const e of edgesIn) {
        const s = idOf(e.source), t = idOf(e.target);
        if (!s || !t || s === t || !nodeSet.has(s) || !nodeSet.has(t)) continue;
        const a = s < t ? s : t, b = s < t ? t : s;
        const pk = a + '\u0000' + b;
        if (seenPair.has(pk)) continue;
        seenPair.add(pk);
        deg.set(s, (deg.get(s) || 0) + 1);
        deg.set(t, (deg.get(t) || 0) + 1);
        if (!adj.has(s)) adj.set(s, new Set());
        if (!adj.has(t)) adj.set(t, new Set());
        adj.get(s).add(t);
        adj.get(t).add(s);
        edges.push({ id: e.id || pk, source: s, target: t, type: e.type || 'related', weight: e.weight || 1, sim: 0 });
      }

      // Include server similarity links if available
      if (this._sv && Array.isArray(this._sv.links)) {
        for (const l of this._sv.links) {
          if (l.real) continue;
          const s = idOf(l.source), t = idOf(l.target);
          if (!s || !t || s === t || !nodeSet.has(s) || !nodeSet.has(t)) continue;
          const a = s < t ? s : t, b = s < t ? t : s;
          const pk = a + '\u0000' + b;
          if (seenPair.has(pk)) continue;
          seenPair.add(pk);
          edges.push({ id: 'sim:' + pk, source: s, target: t, type: 'sim', weight: l.w || 0.5, sim: l.w || 0.5 });
        }
      }

      // 1. Assign nodes to clusters: project galaxies first, then connected communities
      const projectNodes = nodesIn.filter((n) => n.type === 'project').sort((a, b) => a.label.localeCompare(b.label));
      const projectIds = new Set(projectNodes.map((p) => p.id));
      const clusterMap = new Map(); // clusterKey -> { key, title, color, members: [], isProject }

      for (let i = 0; i < projectNodes.length; i++) {
        const p = projectNodes[i];
        clusterMap.set(p.id, {
          key: p.id,
          title: p.label,
          color: CLUSTER_PALETTE[i % CLUSTER_PALETTE.length],
          members: [p],
          isProject: true,
        });
      }

      // Structural BFS from each project so project files & their symbols stay in that project's cluster
      const assigned = new Set(projectIds);
      const STRUCT = new Set(['contains', 'defines', 'used-in', 'imports']);
      const structAdj = new Map();
      for (const e of edgesIn) {
        if (!STRUCT.has(e.type)) continue;
        const s = idOf(e.source), t = idOf(e.target);
        if (!nodeSet.has(s) || !nodeSet.has(t)) continue;
        if (!structAdj.has(s)) structAdj.set(s, []);
        if (!structAdj.has(t)) structAdj.set(t, []);
        structAdj.get(s).push(t);
        structAdj.get(t).push(s);
      }
      const srcById = new Map(nodesIn.map((n) => [n.id, n]));
      for (const p of projectNodes) {
        const cl = clusterMap.get(p.id);
        const queue = [p.id];
        while (queue.length) {
          const cur = queue.shift();
          for (const nb of structAdj.get(cur) || []) {
            if (assigned.has(nb)) continue;
            assigned.add(nb);
            const node = srcById.get(nb);
            if (node) {
              cl.members.push(node);
              queue.push(nb);
            }
          }
        }
      }

      // Any node directly linked to a single project joins that project cluster
      for (const e of edges) {
        if (e.sim) continue;
        if (projectIds.has(e.source) && !assigned.has(e.target)) {
          assigned.add(e.target);
          clusterMap.get(e.source).members.push(srcById.get(e.target));
        } else if (projectIds.has(e.target) && !assigned.has(e.source)) {
          assigned.add(e.source);
          clusterMap.get(e.target).members.push(srcById.get(e.source));
        }
      }

      // Remaining nodes: group via connected components / label propagation
      const leftover = nodesIn.filter((n) => !assigned.has(n.id));
      if (leftover.length) {
        const compSeen = new Set();
        const loose = [];
        let compIdx = projectNodes.length;
        for (const n of leftover) {
          if (compSeen.has(n.id)) continue;
          const comp = [];
          const q = [n.id];
          compSeen.add(n.id);
          while (q.length) {
            const cur = q.shift();
            const obj = srcById.get(cur);
            if (obj) comp.push(obj);
            for (const nb of adj.get(cur) || []) {
              if (!assigned.has(nb) && !compSeen.has(nb)) {
                compSeen.add(nb);
                q.push(nb);
              }
            }
          }
          if (comp.length >= 2) {
            comp.sort((a, b) => (deg.get(b.id) || 0) - (deg.get(a.id) || 0) || a.label.localeCompare(b.label));
            const hub = comp[0];
            const ck = 'cluster:' + hub.id;
            clusterMap.set(ck, {
              key: ck,
              title: hub.label,
              color: CLUSTER_PALETTE[compIdx % CLUSTER_PALETTE.length],
              members: comp,
              isProject: false,
            });
            compIdx++;
          } else {
            loose.push(...comp);
          }
        }
        if (loose.length) {
          // Group loose singletons by type so even unlinked nodes form tidy clusters
          const byType = new Map();
          for (const n of loose) {
            const t = n.type || 'note';
            if (!byType.has(t)) byType.set(t, []);
            byType.get(t).push(n);
          }
          for (const [t, list] of byType) {
            const ck = 'type:' + t;
            clusterMap.set(ck, {
              key: ck,
              title: t.charAt(0).toUpperCase() + t.slice(1) + 's',
              color: TYPE_COLORS[t] || CLUSTER_PALETTE[compIdx % CLUSTER_PALETTE.length],
              members: list,
              isProject: false,
            });
            compIdx++;
          }
        }
      }

      // 2. Size each cluster & place cluster centers in a non-overlapping golden-angle spiral
      const clusters = [...clusterMap.values()].sort((a, b) => b.members.length - a.members.length || a.title.localeCompare(b.title));
      for (const cl of clusters) {
        const count = cl.members.length;
        // Radius scales smoothly with sqrt(count) so dense clusters stay airy and readable
        cl.radius = Math.max(58, 34 + Math.sqrt(count) * 26);
        cl.cx = 0;
        cl.cy = 0;
      }

      const GOLDEN = Math.PI * (3 - Math.sqrt(5));
      const GAP = 56;
      const placed = [];
      for (let i = 0; i < clusters.length; i++) {
        const cl = clusters[i];
        if (i === 0) {
          cl.cx = 0;
          cl.cy = 0;
          placed.push(cl);
          continue;
        }
        let bestX = 0, bestY = 0;
        // Spiral outward until no overlap with any already-placed cluster
        let step = 0;
        while (step < 8000) {
          const angle = i * GOLDEN + step * 0.22;
          const dist = (placed[0].radius + cl.radius + GAP) * 0.5 + Math.sqrt(step) * 24;
          const x = Math.cos(angle) * dist;
          const y = Math.sin(angle) * dist;
          let collides = false;
          for (const other of placed) {
            const minD = cl.radius + other.radius + GAP;
            const dx = x - other.cx, dy = y - other.cy;
            if (dx * dx + dy * dy < minD * minD) { collides = true; break; }
          }
          if (!collides) { bestX = x; bestY = y; break; }
          step++;
        }
        cl.cx = bestX;
        cl.cy = bestY;
        placed.push(cl);
      }

      // 3. Place member nodes inside each cluster in clean concentric rings
      const nodes = [];
      const nodeById = new Map();
      for (let ci = 0; ci < clusters.length; ci++) {
        const cl = clusters[ci];
        // Sort: project core first, then files/decisions/concepts by degree descending
        cl.members.sort((a, b) => {
          if (a.type === 'project' && b.type !== 'project') return -1;
          if (b.type === 'project' && a.type !== 'project') return 1;
          return (deg.get(b.id) || 0) - (deg.get(a.id) || 0) || a.label.localeCompare(b.label);
        });
        const mCount = cl.members.length;
        let ring = 0, idxInRing = 0, capInRing = 1;
        for (let k = 0; k < mCount; k++) {
          const src = cl.members[k];
          const d = deg.get(src.id) || 0;
          const tier = nodeTier(src);
          const rNode = src.type === 'project' ? 12.5
            : tier === 0 ? Math.min(9.5, 6.2 + Math.sqrt(d) * 0.9)
            : tier === 1 ? Math.min(7.2, 4.2 + Math.sqrt(d) * 0.75)
            : Math.min(4.6, 2.3 + Math.sqrt(d) * 0.45);
          let x = cl.cx, y = cl.cy;
          if (k > 0) {
            while (idxInRing >= capInRing) {
              ring++;
              idxInRing = 0;
              capInRing = Math.max(6, Math.floor(ring * 6.5));
            }
            const ringR = Math.min(cl.radius - 16, ring * 26 + (cl.isProject ? 14 : 6));
            const baseAngle = (idxInRing / capInRing) * Math.PI * 2 + ring * 0.618;
            const jitter = (hashStr(src.id) - 0.5) * 0.16;
            x = cl.cx + Math.cos(baseAngle + jitter) * ringR;
            y = cl.cy + Math.sin(baseAngle + jitter) * ringR;
            idxInRing++;
          }
          const node = {
            ...src,
            x,
            y,
            _r: rNode,
            _tier: tier,
            _deg: d,
            _cluster: ci,
            _color: TYPE_COLORS[src.type] || cl.color,
            _clusterColor: cl.color,
            _vis: true,
          };
          nodes.push(node);
          nodeById.set(node.id, node);
        }
      }

      this._nodes = nodes;
      this._nodeById = nodeById;
      this._edges = edges.map((e) => ({
        ...e,
        _s: nodeById.get(e.source),
        _t: nodeById.get(e.target),
      })).filter((e) => e._s && e._t);
      this._clusters = clusters;
      this._adj = adj;
      this._applyVisibility();

      if (this._active && this._fittedKey !== this._graphKey && nodes.length) {
        this.recenter(false);
        this._fittedKey = this._graphKey;
      }
      this._requestDraw();
    }

    _applyVisibility() {
      const types = this.visibleTypes ? new Set(this.visibleTypes) : null;
      const allowed = this.allowedIds;
      const focus = this.focusedIds;
      for (const n of this._nodes) {
        n._vis = (!types || types.has(n.type)) && (!allowed || allowed.has(n.id)) && (!focus || focus.has(n.id));
      }
    }

    // ---- Rendering ----
    _requestDraw() {
      if (!this._active) return;
      this._dirty = true;
      if (this._raf) return;
      this._raf = requestAnimationFrame(() => this._frame());
    }

    _frame() {
      this._raf = null;
      if (!this._active) return;
      const t = nowMs();
      let keepGoing = false;

      // Advance camera tween
      if (this._tween) {
        const tw = this._tween;
        const p = Math.min(1, (t - tw.start) / tw.dur);
        const e = easeOutCubic(p);
        this._cam.x = tw.sx + (tw.tx - tw.sx) * e;
        this._cam.y = tw.sy + (tw.ty - tw.sy) * e;
        this._cam.k = tw.sk + (tw.tk - tw.sk) * e;
        if (p >= 1) this._tween = null;
        else keepGoing = true;
      }

      // Prune completed node/edge arrival animations
      for (const [id, anim] of this._nodeAnims) {
        if (t - anim.start >= anim.dur) this._nodeAnims.delete(id);
        else keepGoing = true;
      }
      for (const [id, anim] of this._edgeAnims) {
        if (t - anim.start >= anim.dur) this._edgeAnims.delete(id);
        else keepGoing = true;
      }

      this._draw(t);
      this._dirty = false;
      if (keepGoing) {
        this._raf = requestAnimationFrame(() => this._frame());
      }
    }

    _relZoom() {
      return this._cam.k / Math.max(0.05, this._fitK);
    }

    _lodAlpha(n, relZ) {
      if (!n || !n._vis) return 0;
      if (n.id === this.selectedId || n.id === this._hoverId || this._nodeAnims.has(n.id) || this.focusedIds) return 1;
      if (n._tier === 0) return 1; // Projects, decisions, concepts, people, sessions always visible
      if (n._tier === 1) return clamp01((relZ - 0.52) / 0.30); // Files & notes fade out when zoomed far out
      return clamp01((relZ - 0.92) / 0.36); // Functions & variables disappear first as you zoom out
    }

    _updateLodLabel(relZ) {
      if (!this.handlers.onLodChange) return;
      const lbl = relZ < 0.65 ? 'Big Picture' : relZ < 1.10 ? 'Files & Ideas' : 'All Details';
      if (lbl !== this._lastLodLabel) {
        this._lastLodLabel = lbl;
        this.handlers.onLodChange(lbl);
      }
    }

    _draw(now) {
      const ctx = this._ctx;
      const W = this._width, H = this._height, dpr = this._dpr;
      const cam = this._cam;
      ctx.save();
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, W, H);

      // Subtle top-down architectural dot grid
      this._drawGrid(ctx, W, H, cam);

      // World transform: screen = (world - cam) * k + center
      ctx.translate(W / 2, H / 2);
      ctx.scale(cam.k, cam.k);
      ctx.translate(-cam.x, -cam.y);

      const invK = 1 / Math.max(0.05, cam.k);
      const viewMinX = cam.x - (W / 2) * invK - 80;
      const viewMaxX = cam.x + (W / 2) * invK + 80;
      const viewMinY = cam.y - (H / 2) * invK - 80;
      const viewMaxY = cam.y + (H / 2) * invK + 80;

      // 1. Cluster islands (soft translucent radial halos)
      for (const cl of this._clusters) {
        if (cl.cx + cl.radius < viewMinX || cl.cx - cl.radius > viewMaxX ||
            cl.cy + cl.radius < viewMinY || cl.cy - cl.radius > viewMaxY) continue;
        const grad = ctx.createRadialGradient(cl.cx, cl.cy, 6, cl.cx, cl.cy, cl.radius + 14);
        grad.addColorStop(0, hexToRgba(cl.color, 0.14));
        grad.addColorStop(0.75, hexToRgba(cl.color, 0.055));
        grad.addColorStop(1, hexToRgba(cl.color, 0));
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(cl.cx, cl.cy, cl.radius + 14, 0, Math.PI * 2);
        ctx.fill();

        ctx.strokeStyle = hexToRgba(cl.color, 0.24);
        ctx.lineWidth = Math.max(1, 1.2 * invK);
        ctx.setLineDash([5 * invK, 5 * invK]);
        ctx.beginPath();
        ctx.arc(cl.cx, cl.cy, cl.radius, 0, Math.PI * 2);
        ctx.stroke();
        ctx.setLineDash([]);
      }

      // Active highlight set (selected or hovered node + its immediate neighbors)
      const relZ = this._relZoom();
      this._updateLodLabel(relZ);
      const activeId = this._hoverId || this.selectedId;
      const activeNbrs = activeId ? (this._adj.get(activeId) || null) : null;

      // 2. Edges (batch intra-cluster straight lines, curve cross-cluster bridges)
      const maxEdges = this._edges.length > 6000 ? 6000 : this._edges.length;
      ctx.lineCap = 'round';
      for (let i = 0; i < maxEdges; i++) {
        const e = this._edges[i];
        const s = e._s, t = e._t;
        if (!s._vis || !t._vis) continue;
        const sa = this._lodAlpha(s, relZ), ta = this._lodAlpha(t, relZ);
        const edgeLod = Math.min(sa, ta);
        if (edgeLod < 0.06) continue;
        if (Math.max(s.x, t.x) < viewMinX || Math.min(s.x, t.x) > viewMaxX ||
            Math.max(s.y, t.y) < viewMinY || Math.min(s.y, t.y) > viewMaxY) continue;

        const isHighlighted = activeId && (s.id === activeId || t.id === activeId);
        const crossCluster = s._cluster !== t._cluster;
        const eAnim = this._edgeAnims.get(e.id);

        if (eAnim) {
          const p = easeOutCubic((now - eAnim.start) / eAnim.dur);
          ctx.strokeStyle = `rgba(56, 189, 248, ${(0.95 - p * 0.45).toFixed(2)})`;
          ctx.lineWidth = Math.max(1.6, 2.5 * invK);
          const ex = s.x + (t.x - s.x) * p;
          const ey = s.y + (t.y - s.y) * p;
          ctx.beginPath();
          ctx.moveTo(s.x, s.y);
          ctx.lineTo(ex, ey);
          ctx.stroke();
          continue;
        }

        if (activeId && !isHighlighted) {
          ctx.strokeStyle = crossCluster ? 'rgba(129, 140, 248, 0.06)' : 'rgba(148, 163, 184, 0.05)';
          ctx.lineWidth = Math.max(0.5, 0.7 * invK);
        } else if (isHighlighted) {
          ctx.strokeStyle = e.sim ? 'rgba(129, 140, 248, 0.85)' : 'rgba(224, 242, 254, 0.85)';
          ctx.lineWidth = Math.max(1.2, 1.8 * invK);
        } else if (crossCluster) {
          ctx.strokeStyle = e.sim ? 'rgba(129, 140, 248, 0.28)' : 'rgba(99, 102, 241, 0.30)';
          ctx.lineWidth = Math.max(0.8, 1.15 * invK);
        } else {
          ctx.strokeStyle = e.sim ? 'rgba(129, 140, 248, 0.16)' : 'rgba(170, 184, 204, 0.18)';
          ctx.lineWidth = Math.max(0.6, 0.9 * invK);
        }

        ctx.beginPath();
        ctx.moveTo(s.x, s.y);
        if (crossCluster) {
          const mx = (s.x + t.x) / 2;
          const my = (s.y + t.y) / 2;
          const dx = t.x - s.x, dy = t.y - s.y;
          ctx.quadraticCurveTo(mx - dy * 0.12, my + dx * 0.12, t.x, t.y);
        } else {
          ctx.lineTo(t.x, t.y);
        }
        ctx.stroke();
      }

      // 3. Nodes + arrival ripple animations
      for (const n of this._nodes) {
        const lodA = this._lodAlpha(n, relZ);
        if (lodA < 0.05) continue;
        if (n.x + 24 < viewMinX || n.x - 24 > viewMaxX || n.y + 24 < viewMinY || n.y - 24 > viewMaxY) continue;

        const isSel = n.id === this.selectedId;
        const isHov = n.id === this._hoverId;
        const isNbr = activeNbrs && activeNbrs.has(n.id);
        const dimmed = activeId && !isSel && !isHov && !isNbr;
        const anim = this._nodeAnims.get(n.id);

        let scale = 1;
        if (anim) {
          const p = Math.min(1, (now - anim.start) / anim.dur);
          scale = easeOutElastic(Math.min(1, p * 1.4));
          // Two expanding luminous ripple rings
          for (let ring = 0; ring < 2; ring++) {
            const rp = p - ring * 0.22;
            if (rp > 0 && rp < 1) {
              const rad = n._r * (1.2 + rp * 5.2);
              ctx.strokeStyle = hexToRgba(n._color, (1 - rp) * 0.78);
              ctx.lineWidth = Math.max(1.2, (2.2 * (1 - rp)) * invK);
              ctx.beginPath();
              ctx.arc(n.x, n.y, rad, 0, Math.PI * 2);
              ctx.stroke();
            }
          }
        }

        const r = Math.max(1.2, n._r * scale * (0.45 + 0.55 * lodA));
        ctx.save();
        ctx.globalAlpha = lodA;
        // Subtle glow for projects, hovered, selected, or newly added nodes
        if (n.type === 'project' || isSel || isHov || anim) {
          ctx.fillStyle = hexToRgba(n._color, isSel || isHov ? 0.32 : 0.20);
          ctx.beginPath();
          ctx.arc(n.x, n.y, r * 1.9, 0, Math.PI * 2);
          ctx.fill();
        }

        ctx.fillStyle = dimmed ? hexToRgba(n._color, 0.24) : n._color;
        ctx.beginPath();
        ctx.arc(n.x, n.y, r, 0, Math.PI * 2);
        ctx.fill();

        if (isSel || isHov) {
          ctx.strokeStyle = '#ffffff';
          ctx.lineWidth = Math.max(1.4, 2 * invK);
          ctx.stroke();
        }
        ctx.restore();
      }

      // 4. Cluster titles (always readable, scaled cleanly)
      const labelFontPx = Math.max(10, Math.min(14, 12 * invK));
      ctx.font = `600 ${labelFontPx}px ui-sans-serif, system-ui, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'bottom';
      for (const cl of this._clusters) {
        if (cl.cx + cl.radius < viewMinX || cl.cx - cl.radius > viewMaxX ||
            cl.cy + cl.radius < viewMinY || cl.cy - cl.radius > viewMaxY) continue;
        const text = `${cl.title} (${cl.members.length})`;
        const ly = cl.cy - cl.radius - 6 * invK;
        ctx.fillStyle = hexToRgba(cl.color, 0.92);
        ctx.fillText(text, cl.cx, ly);
      }

      // 5. Smart LOD node labels (hubs/selected/hovered always; all nodes when zoomed in)
      const showAllLabels = cam.k >= 1.15;
      const showHubLabels = cam.k >= 0.42;
      if (showHubLabels || activeId) {
        const nodeFont = Math.max(8, Math.min(12.5, 10.5 * invK));
        ctx.font = `500 ${nodeFont}px ui-sans-serif, system-ui, sans-serif`;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        for (const n of this._nodes) {
          if (this._lodAlpha(n, relZ) < 0.45) continue;
          if (n.x < viewMinX || n.x > viewMaxX || n.y < viewMinY || n.y > viewMaxY) continue;
          const important = n.id === this.selectedId || n.id === this._hoverId || n.type === 'project' || n._deg >= 12 || this._nodeAnims.has(n.id);
          if (!showAllLabels && !important) continue;
          const lbl = n.label && n.label.length > 26 ? n.label.slice(0, 24) + '\u2026' : (n.label || '');
          ctx.fillStyle = (n.id === this.selectedId || n.id === this._hoverId) ? '#ffffff' : 'rgba(226, 232, 240, 0.85)';
          ctx.fillText(lbl, n.x + n._r + 4 * invK, n.y);
        }
      }

      ctx.restore();
    }

    _drawGrid(ctx, W, H, cam) {
      let step = 64 * cam.k;
      while (step < 28) step *= 2;
      while (step > 120) step /= 2;
      const offX = ((W / 2 - cam.x * cam.k) % step + step) % step;
      const offY = ((H / 2 - cam.y * cam.k) % step + step) % step;
      ctx.fillStyle = 'rgba(167, 139, 250, 0.09)';
      for (let x = offX; x < W; x += step) {
        for (let y = offY; y < H; y += step) {
          ctx.fillRect(x, y, 1.5, 1.5);
        }
      }
    }

    // ---- Picking & Events ----
    _screenToWorld(clientX, clientY) {
      const rect = this._canvas.getBoundingClientRect();
      const sx = clientX - rect.left;
      const sy = clientY - rect.top;
      return {
        x: (sx - this._width / 2) / this._cam.k + this._cam.x,
        y: (sy - this._height / 2) / this._cam.k + this._cam.y,
      };
    }

    _pickNode(clientX, clientY) {
      const w = this._screenToWorld(clientX, clientY);
      const pad = 6 / Math.max(0.1, this._cam.k);
      let best = null, bestD2 = Infinity;
      const relZ = this._relZoom();
      for (const n of this._nodes) {
        if (this._lodAlpha(n, relZ) < 0.12) continue;
        const r = n._r + pad;
        const dx = n.x - w.x, dy = n.y - w.y;
        const d2 = dx * dx + dy * dy;
        if (d2 <= r * r && d2 < bestD2) {
          bestD2 = d2;
          best = n;
        }
      }
      return best;
    }

    _bindEvents() {
      const c = this._canvas;
      c.addEventListener('pointerdown', (e) => {
        if (!this._active || e.button !== 0) return;
        this._dragging = true;
        this._tween = null;
        this._downPos = { x: e.clientX, y: e.clientY, camX: this._cam.x, camY: this._cam.y };
        c.style.cursor = 'grabbing';
        c.setPointerCapture(e.pointerId);
      });

      c.addEventListener('pointermove', (e) => {
        if (!this._active) return;
        this._lastPointer = { x: e.clientX, y: e.clientY };
        if (this._dragging && this._downPos) {
          const dx = (e.clientX - this._downPos.x) / this._cam.k;
          const dy = (e.clientY - this._downPos.y) / this._cam.k;
          this._cam.x = this._downPos.camX - dx;
          this._cam.y = this._downPos.camY - dy;
          this._hideTooltip();
          this._requestDraw();
          return;
        }
        const hit = this._pickNode(e.clientX, e.clientY);
        const nextId = hit ? hit.id : null;
        if (nextId !== this._hoverId) {
          this._hoverId = nextId;
          this._requestDraw();
        }
        if (hit) {
          c.style.cursor = 'pointer';
          this._showTooltip(hit, e.clientX, e.clientY);
        } else {
          c.style.cursor = 'grab';
          this._hideTooltip();
        }
      });

      c.addEventListener('pointerup', (e) => {
        if (!this._active) return;
        const down = this._downPos;
        this._dragging = false;
        this._downPos = null;
        c.style.cursor = this._hoverId ? 'pointer' : 'grab';
        if (!down) return;
        if (Math.hypot(e.clientX - down.x, e.clientY - down.y) < 5) {
          const hit = this._pickNode(e.clientX, e.clientY);
          if (hit) this._handleNodeClick(hit);
          else this._handleBgClick();
        }
      });

      c.addEventListener('pointerleave', () => {
        this._hoverId = null;
        this._hideTooltip();
        this._requestDraw();
      });

      c.addEventListener('wheel', (e) => {
        if (!this._active) return;
        e.preventDefault();
        this._tween = null;
        const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
        const nextK = Math.max(0.05, Math.min(6, this._cam.k * factor));
        const before = this._screenToWorld(e.clientX, e.clientY);
        this._cam.k = nextK;
        const after = this._screenToWorld(e.clientX, e.clientY);
        this._cam.x += before.x - after.x;
        this._cam.y += before.y - after.y;
        this._requestDraw();
      }, { passive: false });
    }

    _handleNodeClick(node) {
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
      }, 240);
    }

    _handleBgClick() {
      if (this._clickTimer) { clearTimeout(this._clickTimer); this._clickTimer = null; }
      this._lastClickId = null;
      this.focusedIds = null;
      this._applyVisibility();
      this._requestDraw();
      if (this.handlers.onSelect) this.handlers.onSelect(null);
    }

    _showTooltip(node, x, y) {
      if (!this._tooltip && root.document) {
        const tip = root.document.createElement('div');
        tip.className = 'scene-tooltip';
        tip.style.cssText = 'position:fixed;pointer-events:none;z-index:55;display:none;max-width:340px;color:#e0e0e0;background:rgba(15,15,26,0.94);border:1px solid #3a3a5e;border-radius:8px;padding:6px 10px;font-size:12px;line-height:1.4;box-shadow:0 8px 24px rgba(0,0,0,0.45);';
        root.document.body.appendChild(tip);
        this._tooltip = tip;
      }
      if (!this._tooltip) return;
      if (this._hoverDetailId !== node.id) {
        this._hoverDetailId = node.id;
        this._tooltip.innerHTML = `<b>${escLabel(node.label)}</b> <span style="color:#8b93a7">${escLabel(node.type)}</span> <span style="color:#6366f1">(${node._deg} links)</span>`;
        if (this._hoverTimer) clearTimeout(this._hoverTimer);
        const cached = this._hoverDetail.get(node.id);
        if (cached) this._renderDetail(node, cached);
        else {
          this._hoverTimer = setTimeout(() => this._fetchDetail(node), 650);
        }
      }
      const vw = root.innerWidth || 1920;
      this._tooltip.style.left = Math.min(x + 14, vw - 360) + 'px';
      this._tooltip.style.top = (y + 14) + 'px';
      this._tooltip.style.display = 'block';
    }

    async _fetchDetail(node) {
      try {
        const q = this._graphKey ? '?graph=' + encodeURIComponent(this._graphKey) : '';
        const res = await fetch('/api/node/' + encodeURIComponent(node.id) + q);
        if (!res.ok) return;
        const d = await res.json();
        this._hoverDetail.set(node.id, d);
        if (this._hoverDetailId === node.id) this._renderDetail(node, d);
      } catch {}
    }

    _renderDetail(node, d) {
      if (!this._tooltip) return;
      let html = `<b>${escLabel(node.label)}</b> <span style="color:#8b93a7">${escLabel(node.type)}</span>`;
      const desc = typeof d.description === 'string' ? d.description.trim() : '';
      if (desc) html += `<div style="margin-top:4px;color:#cbd5e1">${escLabel(desc.slice(0, 180))}</div>`;
      const notes = Array.isArray(d.notes) ? d.notes.length : 0;
      if (notes) html += `<div style="margin-top:3px;color:#8b93a7">${notes} note${notes === 1 ? '' : 's'}</div>`;
      this._tooltip.innerHTML = html;
    }

    _hideTooltip() {
      this._hoverDetailId = null;
      if (this._hoverTimer) { clearTimeout(this._hoverTimer); this._hoverTimer = null; }
      if (this._tooltip) this._tooltip.style.display = 'none';
    }
  }

  if (typeof window !== 'undefined') window.Graph2D = Graph2D;
})();
