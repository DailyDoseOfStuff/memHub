/* memHub 2D Top-Down Clustered Graph View (Canvas 2D, 100k-node lag-free).
   Implements the same controller contract as ForceGraph (graph3d.js):
   setGraph, setData, setServerLayout, setFilter, select, focusNeighborhood,
   reset, resume, setActive, notifyAdded, recenter. */
(function () {
  'use strict';
  const root = typeof window !== 'undefined' ? window : globalThis;

  const TYPE_COLORS = {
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
  const EDGE_TYPES = ['related', 'contains', 'defines', 'used-in', 'imports', 'calls', 'depends-on', 'other'];
  const CLUSTER_PALETTE = [
    '#6366f1', '#38bdf8', '#34d399', '#f472b6', '#fbbf24',
    '#a78bfa', '#fb7185', '#2dd4bf', '#f97316', '#818cf8',
  ];
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const escLabel = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ESC[c]);
  const idOf = (x) => (x && typeof x === 'object' ? x.id : x);
  const nowMs = () => (root.performance && root.performance.now) ? root.performance.now() : Date.now();
  const MAX_PULSE_ANIMS = 24;

  function hashStr(s) {
    let h = 2166136261 >>> 0;
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }
    return h / 4294967296;
  }

  function hashStr32(s) {
    let h = 2166136261 >>> 0;
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }
    return h >>> 0;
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

  const RGBA_CACHE = new Map();
  function colorStyles(hex) {
    let entry = RGBA_CACHE.get(hex);
    if (!entry) {
      entry = {
        dim: hexToRgba(hex, 0.24),
        g20: hexToRgba(hex, 0.20),
        g32: hexToRgba(hex, 0.32),
      };
      RGBA_CACHE.set(hex, entry);
    }
    return entry;
  }

  function easeOutElastic(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    return Math.pow(2, -10 * t) * Math.sin((t * 10 - 0.75) * ((2 * Math.PI) / 3)) + 1;
  }

  function isFolderNode(n) {
    if (!n) return false;
    return n.type === 'folder' || Boolean(n.meta && (n.meta.isDir || n.meta.dir));
  }

  // 4-tier hierarchy matching graph3d.js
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

  // Strict size hierarchy matching graph3d.js:
  // radius(project) > radius(folder) > radius(file) > radius(function) > radius(variable)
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

  function easeOutCubic(t) {
    return 1 - Math.pow(1 - Math.max(0, Math.min(1, t)), 3);
  }

  function computeLod2D(relZ, focused) {
    if (focused) {
      return { t1: 1, t2: 1, t3: 1, maxTier: 3, label: 'All Details' };
    }
    const z = Number.isFinite(relZ) ? relZ : 1;
    const t1 = clamp01((z - 0.45) / 0.25);
    const t2 = clamp01((z - 0.80) / 0.30);
    const t3 = clamp01((z - 1.25) / 0.35);
    let maxTier = 0;
    let label = 'Big Picture';
    if (t3 >= 0.08) {
      maxTier = 3;
      label = 'All Details';
    } else if (t2 >= 0.08) {
      maxTier = 2;
      label = 'Files & Functions';
    } else if (t1 >= 0.08) {
      maxTier = 1;
      label = 'Files & Ideas';
    }
    return { t1, t2, t3, maxTier, label };
  }

  /**
   * 2D spatial hash grid for O(1) viewport cell queries and O(1) pointer picking.
   * Flat open-addressed Int32Array hash table + intrusive linked lists = zero GC allocations.
   */
  class SpatialGrid2D {
    constructor(cellSize) {
      this.cellSize = cellSize > 0 ? cellSize : 120;
      this.nodes = [];
      this.next = null;
      this.cap = 0;
      this.mask = 0;
      this.cellHead = null;
      this.cellX = null;
      this.cellY = null;
      this.maxR = 18;
    }

    build(nodes) {
      this.nodes = nodes || [];
      const N = this.nodes.length;
      if (!N) {
        this.next = null;
        if (this.cellHead) this.cellHead.fill(-1);
        this.maxR = 18;
        return;
      }
      if (!this.next || this.next.length < N) {
        this.next = new Int32Array(N);
      }
      let needCap = 64;
      const targetCap = Math.max(64, N * 2);
      while (needCap < targetCap) needCap <<= 1;
      if (needCap > this.cap) {
        this.cap = needCap;
        this.mask = needCap - 1;
        this.cellHead = new Int32Array(needCap).fill(-1);
        this.cellX = new Int32Array(needCap);
        this.cellY = new Int32Array(needCap);
      } else {
        this.cellHead.fill(-1);
      }

      const next = this.next;
      const cellHead = this.cellHead, cellX = this.cellX, cellY = this.cellY, mask = this.mask;
      const invCs = 1 / this.cellSize;
      let maxR = 4;
      for (let i = 0; i < N; i++) {
        const n = this.nodes[i];
        const x = n.x, y = n.y;
        if (!Number.isFinite(x) || !Number.isFinite(y)) {
          next[i] = -1;
          continue;
        }
        const r = n._r || 4;
        if (r > maxR) maxR = r;
        const ix = Math.floor(x * invCs) | 0;
        const iy = Math.floor(y * invCs) | 0;
        let slot = (Math.imul(ix, 73856093) ^ Math.imul(iy, 19349663)) & mask;
        while (cellHead[slot] >= 0 && (cellX[slot] !== ix || cellY[slot] !== iy)) {
          slot = (slot + 1) & mask;
        }
        if (cellHead[slot] < 0) {
          cellX[slot] = ix;
          cellY[slot] = iy;
          next[i] = -1;
        } else {
          next[i] = cellHead[slot];
        }
        cellHead[slot] = i;
      }
      this.maxR = maxR;
    }

    queryRect(minX, minY, maxX, maxY, cb) {
      if (!this.nodes.length || !this.cellHead) return;
      const invCs = 1 / this.cellSize;
      const x0 = Math.floor(minX * invCs) | 0, x1 = Math.floor(maxX * invCs) | 0;
      const y0 = Math.floor(minY * invCs) | 0, y1 = Math.floor(maxY * invCs) | 0;
      const next = this.next;
      const nodes = this.nodes;
      const cellHead = this.cellHead, cellX = this.cellX, cellY = this.cellY, mask = this.mask;
      for (let ix = x0; ix <= x1; ix++) {
        const hx = Math.imul(ix, 73856093);
        for (let iy = y0; iy <= y1; iy++) {
          let slot = (hx ^ Math.imul(iy, 19349663)) & mask;
          while (cellHead[slot] >= 0 && (cellX[slot] !== ix || cellY[slot] !== iy)) {
            slot = (slot + 1) & mask;
          }
          let idx = cellHead[slot];
          while (idx >= 0) {
            cb(nodes[idx], idx);
            idx = next[idx];
          }
        }
      }
    }

    pick(wx, wy, pad, filterFn) {
      if (!this.nodes.length) return null;
      const searchR = this.maxR + (pad || 0);
      let best = null, bestD2 = Infinity;
      this.queryRect(wx - searchR, wy - searchR, wx + searchR, wy + searchR, (n) => {
        if (filterFn && !filterFn(n)) return;
        const r = (n._r || 4) + (pad || 0);
        const dx = n.x - wx, dy = n.y - wy;
        const d2 = dx * dx + dy * dy;
        if (d2 <= r * r && d2 < bestD2) {
          bestD2 = d2;
          best = n;
        }
      });
      return best;
    }
  }

  /**
   * 2D spatial hash grid of placed cluster bounding circles for O(1) collision tests.
   */
  class ClusterGrid2D {
    constructor(cellSize) {
      this.cellSize = cellSize > 0 ? cellSize : 256;
      this.cells = new Map();
      this.large = [];
      this._stamp = 1;
    }

    _key(ix, iy) {
      if (ix >= -524288 && ix < 524288 && iy >= -524288 && iy < 524288) {
        return (ix + 524288) * 1048576 + (iy + 524288);
      }
      return ix + ',' + iy;
    }

    insert(cl) {
      cl._chkStamp = 0;
      if (cl.radius > 1024) {
        this.large.push(cl);
        return;
      }
      const inv = 1 / this.cellSize;
      const x0 = Math.floor((cl.cx - cl.radius) * inv);
      const x1 = Math.floor((cl.cx + cl.radius) * inv);
      const y0 = Math.floor((cl.cy - cl.radius) * inv);
      const y1 = Math.floor((cl.cy + cl.radius) * inv);
      for (let ix = x0; ix <= x1; ix++) {
        for (let iy = y0; iy <= y1; iy++) {
          const key = this._key(ix, iy);
          let arr = this.cells.get(key);
          if (!arr) { arr = []; this.cells.set(key, arr); }
          arr.push(cl);
        }
      }
    }

    collides(x, y, radius, gap) {
      for (let i = 0; i < this.large.length; i++) {
        const other = this.large[i];
        const minD = radius + other.radius + gap;
        const dx = x - other.cx, dy = y - other.cy;
        if (dx * dx + dy * dy < minD * minD) return true;
      }
      const searchR = radius + 1024 + gap;
      const inv = 1 / this.cellSize;
      const x0 = Math.floor((x - searchR) * inv);
      const x1 = Math.floor((x + searchR) * inv);
      const y0 = Math.floor((y - searchR) * inv);
      const y1 = Math.floor((y + searchR) * inv);
      const stamp = ++this._stamp;
      for (let ix = x0; ix <= x1; ix++) {
        for (let iy = y0; iy <= y1; iy++) {
          const arr = this.cells.get(this._key(ix, iy));
          if (!arr) continue;
          for (let k = 0; k < arr.length; k++) {
            const other = arr[k];
            if (other._chkStamp === stamp) continue;
            other._chkStamp = stamp;
            const minD = radius + other.radius + gap;
            const dx = x - other.cx, dy = y - other.cy;
            if (dx * dx + dy * dy < minD * minD) return true;
          }
        }
      }
      return false;
    }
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
      this._needsRebuild = false;

      // Layout state
      this._nodes = [];
      this._tier0Nodes = [];
      this._tier1Nodes = [];
      this._nodeById = new Map();
      this._edges = [];
      this._tierEndEdge = [0, 0, 0, 0];
      this._clusters = [];
      this._adjIdx = [];
      this._idxById = new Map();
      this._idxToOutNode = [];
      this._activeNbrCache = { id: null, set: null };
      this._grid = new SpatialGrid2D(120);
      this._layoutKey = null;

      // Camera state
      this._cam = { x: 0, y: 0, k: 0.75 };
      this._fitK = 0.75;
      this._lastLodLabel = '';
      this._lod = computeLod2D(1, false);
      this._tween = null;
      this._fittedKey = null;

      // Live arrival animations
      this._nodeAnims = new Map();
      this._edgeAnims = new Map();
      this._pathPulses = [];

      // Interaction state
      this._hoverId = null;
      this._dragging = false;
      this._downPos = null;
      this._lastPointer = { x: 0, y: 0 };
      this._hoverRaf = null;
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

      if (root.document && container) {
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
    }

    _resize() {
      if (!this._container || !this._canvas) return;
      const w = Math.max(1, this._container.clientWidth || 1);
      const h = Math.max(1, this._container.clientHeight || 1);
      const dpr = Math.min(root.devicePixelRatio || 1, this._nodes.length > 2500 ? 1 : 2);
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
        if (this._needsRebuild) {
          this._needsRebuild = false;
          this._rebuildLayout();
        }
        if (this._nodes.length && this._fittedKey !== this._graphKey) {
          this.recenter(false);
          this._fittedKey = this._graphKey;
        }
        this._requestDraw();
      } else {
        this._hideTooltip();
        if (typeof cancelAnimationFrame === 'function') {
          if (this._raf) { cancelAnimationFrame(this._raf); this._raf = null; }
          if (this._hoverRaf) { cancelAnimationFrame(this._hoverRaf); this._hoverRaf = null; }
        } else {
          this._raf = null;
          this._hoverRaf = null;
        }
      }
    }

    setGraph(key) {
      const next = key || '';
      if (next === this._graphKey) return;
      this._graphKey = next;
      this._layoutKey = null;
      this._fittedKey = null;
      this._needsRebuild = false;
      this._hoverDetail.clear();
      this._nodeAnims.clear();
      this._edgeAnims.clear();
      this._pathPulses.length = 0;
    }

    setServerLayout(data) {
      if (!data || !data.positions) return;
      this._sv = data;
      if (this._full.nodes && this._full.nodes.length) {
        this._layoutKey = null;
        if (!this._active) {
          this._needsRebuild = true;
          return;
        }
        this._needsRebuild = false;
        this._rebuildLayout();
      }
    }

    setData(graphData) {
      this._full = graphData || { nodes: [], edges: [] };
      if (!this._active) {
        this._needsRebuild = true;
        return;
      }
      this._needsRebuild = false;
      this._rebuildLayout();
    }

    notifyAdded(addedNodeIds, addedEdgeIds) {
      const t = nowMs();
      const nCap = Math.min((addedNodeIds || []).length, Math.max(0, MAX_PULSE_ANIMS - this._nodeAnims.size));
      for (let i = 0; i < nCap; i++) {
        this._nodeAnims.set(addedNodeIds[i], { start: t, dur: 1700 });
      }
      const eCap = Math.min((addedEdgeIds || []).length, Math.max(0, MAX_PULSE_ANIMS - this._edgeAnims.size));
      for (let i = 0; i < eCap; i++) {
        this._edgeAnims.set(addedEdgeIds[i], { start: t, dur: 1400 });
      }
      if ((nCap || eCap) && this._active) {
        this._requestDraw();
      }
    }

    pulsePath(nodeIds, edges, color, dur) {
      const nodes = [];
      const seen = new Set();
      const pick = (id) => {
        if (seen.has(id)) return this._nodeById.get(id) || null;
        const n = this._nodeById.get(id);
        if (!n) return null;
        seen.add(id);
        nodes.push(n);
        return n;
      };
      for (const id of nodeIds || []) pick(id);
      if (!nodes.length) return;
      const segs = [];
      for (const pair of edges || []) {
        if (!Array.isArray(pair) || pair.length < 2) continue;
        const a = pick(pair[0]), b = pick(pair[1]);
        if (a && b && a !== b) segs.push([a.x, a.y, b.x, b.y]);
      }
      if (!segs.length && nodes.length > 1) {
        for (let i = 1; i < nodes.length; i++) {
          const a = nodes[i - 1], b = nodes[i];
          segs.push([a.x, a.y, b.x, b.y]);
        }
      }
      this._pathPulses.push({
        start: nowMs(),
        dur: Math.max(400, dur || 2400),
        color: color || '#22d3ee',
        segs,
        nodes: nodes.slice(0, 12),
      });
      if (this._active) this._requestDraw();
    }

    setFilter(types, allowedIds) {
      this.visibleTypes = types;
      this.allowedIds = allowedIds || null;
      if (!this._active) {
        this._needsRebuild = this._needsRebuild || !this._nodes.length;
        return;
      }
      this._applyVisibility();
      this._requestDraw();
    }

    select(id) {
      this.selectedId = id || null;
      if (id && this._active) {
        const n = this._nodeById.get(id);
        if (n) {
          const targetK = Math.max(this._cam.k, 1.05);
          this._tweenCamera(n.x, n.y, targetK, 480);
        }
      }
      if (this._active) this._requestDraw();
    }

    focusNeighborhood(subgraph, centerId) {
      this.focusedIds = subgraph && Array.isArray(subgraph.nodes)
        ? new Set(subgraph.nodes.map((n) => idOf(n)))
        : null;
      if (this._active) {
        this._applyVisibility();
        this.select(centerId);
        this._requestDraw();
      }
    }

    reset() {
      this._full = { nodes: [], edges: [] };
      this._sv = null;
      this._nodes = [];
      this._tier0Nodes = [];
      this._tier1Nodes = [];
      this._nodeById.clear();
      this._edges = [];
      this._tierEndEdge = [0, 0, 0, 0];
      this._clusters = [];
      this._adjIdx = [];
      this._idxById.clear();
      this._idxToOutNode = [];
      this._activeNbrCache = { id: null, set: null };
      this._grid.build([]);
      this._layoutKey = null;
      this._fittedKey = null;
      this._needsRebuild = false;
      this.focusedIds = null;
      this.selectedId = null;
      this.allowedIds = null;
      this._nodeAnims.clear();
      this._edgeAnims.clear();
      this._pathPulses.length = 0;
      this._hideTooltip();
      if (this._active) this._requestDraw();
    }

    resume() {
      if (this._active) this._requestDraw();
    }

    recenter(animate = true) {
      if (!this._nodes.length) return;
      let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      let count = 0;
      for (let i = 0; i < this._nodes.length; i++) {
        const n = this._nodes[i];
        if (!n._vis) continue;
        if (n.x < minX) minX = n.x;
        if (n.x > maxX) maxX = n.x;
        if (n.y < minY) minY = n.y;
        if (n.y > maxY) maxY = n.y;
        count++;
      }
      if (!count) return;
      for (let i = 0; i < this._clusters.length; i++) {
        const c = this._clusters[i];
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
      const k = Math.max(0.004, Math.min(2.2, fitK));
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

    _computeLayoutKey() {
      const nodesIn = this._full.nodes || [];
      const edgesIn = this._full.edges || [];
      const svHash = (this._sv && this._sv.hash) || '';
      if (this._full._bin) {
        return `bin|${this._full._bin.N}|${this._full._bin.E}|${this._full._bin.topoHash}|${svHash}`;
      }
      let nXor = 0, nSum = 0;
      for (let i = 0; i < nodesIn.length; i++) {
        const h = hashStr32(nodesIn[i].id || '');
        nXor ^= h; nSum = (nSum + h) >>> 0;
      }
      let eXor = 0, eSum = 0;
      for (let i = 0; i < edgesIn.length; i++) {
        const e = edgesIn[i];
        const hs = hashStr32(idOf(e.source) || '');
        const ht = hashStr32(idOf(e.target) || '');
        const ph = (hs ^ Math.imul(ht, 2654435761)) >>> 0;
        eXor ^= ph; eSum = (eSum + ph) >>> 0;
      }
      return `${nodesIn.length}|${edgesIn.length}|${nXor}:${nSum}|${eXor}:${eSum}|${svHash}`;
    }

    // ---- Top-Down Clustered Layout (O(N+E) BFS, Spatial Cluster Spiral, 2D Spatial Grid) ----
    _rebuildLayout() {
      const nodesIn = this._full.nodes || [];
      const edgesIn = this._full.edges || [];
      const key = this._computeLayoutKey();
      if (this._layoutKey === key && this._nodes.length) {
        for (let i = 0; i < nodesIn.length; i++) {
          const src = nodesIn[i];
          const n = this._nodeById.get(src.id);
          if (n) { n.label = src.label; n.meta = src.meta; }
        }
        this._applyVisibility();
        this._requestDraw();
        return;
      }
      this._layoutKey = key;

      const N = nodesIn.length;
      const idxById = new Map();
      for (let i = 0; i < N; i++) idxById.set(nodesIn[i].id, i);

      const deg = new Uint32Array(N);
      const adjIdx = new Array(N);
      const structAdjIdx = new Array(N);
      for (let i = 0; i < N; i++) { adjIdx[i] = []; structAdjIdx[i] = []; }

      const STRUCT_SET = new Set(['contains', 'defines', 'used-in', 'imports']);
      const rawEdges = [];
      const seenPair = new Set();
      const stride = N + 1;

      const addEdge = (si, ti, kind, weight, isSim, eid) => {
        if (si < 0 || ti < 0 || si === ti || si >= N || ti >= N) return;
        const a = si < ti ? si : ti, b = si < ti ? ti : si;
        const pk = a * stride + b;
        if (seenPair.has(pk)) return;
        seenPair.add(pk);
        if (!isSim) {
          deg[si]++;
          deg[ti]++;
          adjIdx[si].push(ti);
          adjIdx[ti].push(si);
          if (STRUCT_SET.has(kind)) {
            structAdjIdx[si].push(ti);
            structAdjIdx[ti].push(si);
          }
        }
        rawEdges.push({ id: eid || pk, si, ti, type: kind, weight: weight || 1, sim: isSim ? (weight || 0.5) : 0 });
      };

      if (this._full._bin) {
        const b = this._full._bin;
        const es = b.edgeSrc, et = b.edgeTgt, ety = b.edgeType, ew = b.edgeWeight;
        for (let i = 0; i < b.E; i++) {
          const kind = EDGE_TYPES[ety[i]] || 'related';
          addEdge(es[i], et[i], kind, ew[i], false, null);
        }
      } else {
        for (let i = 0; i < edgesIn.length; i++) {
          const e = edgesIn[i];
          const si = idxById.get(idOf(e.source));
          const ti = idxById.get(idOf(e.target));
          if (si === undefined || ti === undefined) continue;
          addEdge(si, ti, e.type || 'related', e.weight || 1, false, e.id);
        }
      }

      // Include server similarity links
      const sv = this._sv;
      if (sv && sv._bin && sv.L > 0) {
        const svIds = sv.nodeIds;
        const svToLocal = new Int32Array(sv.N).fill(-1);
        for (let j = 0; j < sv.N; j++) {
          const li = (j < N && nodesIn[j].id === svIds[j]) ? j : idxById.get(svIds[j]);
          if (li !== undefined) svToLocal[j] = li;
        }
        for (let j = 0; j < sv.L; j++) {
          if (sv.linkFlags[j] & 1) continue;
          const si = svToLocal[sv.linkSrc[j]], ti = svToLocal[sv.linkTgt[j]];
          addEdge(si, ti, 'sim', sv.linkWeight[j] || 0.5, true, null);
        }
      } else if (sv && Array.isArray(sv.links)) {
        for (let j = 0; j < sv.links.length; j++) {
          const l = sv.links[j];
          if (l.real) continue;
          const si = idxById.get(idOf(l.source));
          const ti = idxById.get(idOf(l.target));
          if (si === undefined || ti === undefined) continue;
          addEdge(si, ti, 'sim', l.w || 0.5, true, null);
        }
      }

      // 1. Assign nodes to clusters using flat index arrays & head-index BFS (O(V+E))
      const projectIndices = [];
      const isProject = new Uint8Array(N);
      const assigned = new Uint8Array(N);
      for (let i = 0; i < N; i++) {
        if (nodesIn[i].type === 'project') {
          projectIndices.push(i);
          isProject[i] = 1;
          assigned[i] = 1;
        }
      }
      projectIndices.sort((ia, ib) => {
        const a = nodesIn[ia].label || '', b = nodesIn[ib].label || '';
        return a < b ? -1 : a > b ? 1 : 0;
      });

      const clusterMap = new Map();
      for (let i = 0; i < projectIndices.length; i++) {
        const pi = projectIndices[i];
        const p = nodesIn[pi];
        clusterMap.set(pi, {
          key: p.id,
          title: p.label,
          color: CLUSTER_PALETTE[i % CLUSTER_PALETTE.length],
          memberIdx: [pi],
          isProject: true,
        });
      }

      // Fast binary project ownership if _projIdx was provided in MHG1
      if (this._full._bin) {
        for (let i = 0; i < N; i++) {
          if (assigned[i]) continue;
          const pi = nodesIn[i]._projIdx;
          if (pi >= 0 && pi < N && isProject[pi]) {
            assigned[i] = 1;
            clusterMap.get(pi).memberIdx.push(i);
          }
        }
      }

      // Structural BFS from each project (index pointer head instead of queue.shift())
      for (let i = 0; i < projectIndices.length; i++) {
        const pi = projectIndices[i];
        const cl = clusterMap.get(pi);
        const queue = [pi];
        let head = 0;
        while (head < queue.length) {
          const cur = queue[head++];
          const nbs = structAdjIdx[cur];
          for (let k = 0; k < nbs.length; k++) {
            const nb = nbs[k];
            if (assigned[nb]) continue;
            assigned[nb] = 1;
            cl.memberIdx.push(nb);
            queue.push(nb);
          }
        }
      }

      // Any node directly linked to a project joins that project cluster
      for (let i = 0; i < rawEdges.length; i++) {
        const e = rawEdges[i];
        if (e.sim) continue;
        if (isProject[e.si] && !assigned[e.ti]) {
          assigned[e.ti] = 1;
          clusterMap.get(e.si).memberIdx.push(e.ti);
        } else if (isProject[e.ti] && !assigned[e.si]) {
          assigned[e.si] = 1;
          clusterMap.get(e.ti).memberIdx.push(e.si);
        }
      }

      // Remaining nodes: connected components via O(V+E) head-index BFS
      const compSeen = new Uint8Array(N);
      const loose = [];
      let compIdx = projectIndices.length;
      for (let i = 0; i < N; i++) {
        if (assigned[i] || compSeen[i]) continue;
        const comp = [];
        const q = [i];
        compSeen[i] = 1;
        let head = 0;
        while (head < q.length) {
          const cur = q[head++];
          comp.push(cur);
          const nbs = adjIdx[cur];
          for (let k = 0; k < nbs.length; k++) {
            const nb = nbs[k];
            if (!assigned[nb] && !compSeen[nb]) {
              compSeen[nb] = 1;
              q.push(nb);
            }
          }
        }
        if (comp.length >= 2) {
          comp.sort((ia, ib) => {
            const dd = (deg[ib] || 0) - (deg[ia] || 0);
            if (dd !== 0) return dd;
            const la = nodesIn[ia].label || '', lb = nodesIn[ib].label || '';
            return la < lb ? -1 : la > lb ? 1 : 0;
          });
          const hub = nodesIn[comp[0]];
          const ck = 'cluster:' + hub.id;
          clusterMap.set(ck, {
            key: ck,
            title: hub.label,
            color: CLUSTER_PALETTE[compIdx % CLUSTER_PALETTE.length],
            memberIdx: comp,
            isProject: false,
          });
          compIdx++;
        } else {
          for (let k = 0; k < comp.length; k++) loose.push(comp[k]);
        }
      }

      if (loose.length) {
        const byType = new Map();
        for (let i = 0; i < loose.length; i++) {
          const idx = loose[i];
          const t = nodesIn[idx].type || 'note';
          let arr = byType.get(t);
          if (!arr) { arr = []; byType.set(t, arr); }
          arr.push(idx);
        }
        for (const [t, list] of byType) {
          const ck = 'type:' + t;
          clusterMap.set(ck, {
            key: ck,
            title: t.charAt(0).toUpperCase() + t.slice(1) + 's',
            color: TYPE_COLORS[t] || CLUSTER_PALETTE[compIdx % CLUSTER_PALETTE.length],
            memberIdx: list,
            isProject: false,
          });
          compIdx++;
        }
      }

      // 2. Size each cluster & place cluster centers using ClusterGrid2D (O(1) avg collision check)
      const clusters = [...clusterMap.values()].sort((a, b) => {
        const dl = b.memberIdx.length - a.memberIdx.length;
        if (dl !== 0) return dl;
        return a.title < b.title ? -1 : a.title > b.title ? 1 : 0;
      });
      for (let i = 0; i < clusters.length; i++) {
        const cl = clusters[i];
        cl.radius = Math.max(58, 34 + Math.sqrt(cl.memberIdx.length) * 26);
        cl.cx = 0;
        cl.cy = 0;
        cl.members = { length: cl.memberIdx.length };
        cl._fill0 = hexToRgba(cl.color, 0.14);
        cl._fill75 = hexToRgba(cl.color, 0.055);
        cl._fill1 = hexToRgba(cl.color, 0);
        cl._stroke24 = hexToRgba(cl.color, 0.24);
        cl._title92 = hexToRgba(cl.color, 0.92);
      }

      const GOLDEN = Math.PI * (3 - Math.sqrt(5));
      const GAP = 56;
      const clusterGrid = new ClusterGrid2D(256);
      let firstRadius = 0;
      for (let i = 0; i < clusters.length; i++) {
        const cl = clusters[i];
        if (i === 0) {
          cl.cx = 0;
          cl.cy = 0;
          firstRadius = cl.radius;
          clusterGrid.insert(cl);
          continue;
        }
        let bestX = 0, bestY = 0;
        const minStart = firstRadius + cl.radius + GAP;
        const radStep = 24 + Math.min(80, cl.radius * 0.15);
        let step = 0;
        while (step < 8000) {
          const angle = i * GOLDEN + step * 0.22;
          const dist = minStart + Math.sqrt(step) * radStep;
          const x = Math.cos(angle) * dist;
          const y = Math.sin(angle) * dist;
          if (!clusterGrid.collides(x, y, cl.radius, GAP)) {
            bestX = x;
            bestY = y;
            break;
          }
          step++;
        }
        cl.cx = bestX;
        cl.cy = bestY;
        clusterGrid.insert(cl);
      }

      // 3. Place member nodes inside each cluster in concentric rings
      const nodes = new Array(N);
      const nodeById = new Map();
      const idxToOutNode = new Array(N);
      const tier0Nodes = [];
      const tier1Nodes = [];
      let writeCursor = 0;

      for (let ci = 0; ci < clusters.length; ci++) {
        const cl = clusters[ci];
        cl.memberIdx.sort((ia, ib) => {
          const pa = nodesIn[ia].type === 'project', pb = nodesIn[ib].type === 'project';
          if (pa !== pb) return pa ? -1 : 1;
          const dd = (deg[ib] || 0) - (deg[ia] || 0);
          if (dd !== 0) return dd;
          const la = nodesIn[ia].label || '', lb = nodesIn[ib].label || '';
          return la < lb ? -1 : la > lb ? 1 : 0;
        });

        const mCount = cl.memberIdx.length;
        let ring = 0, idxInRing = 0, capInRing = 1;
        for (let k = 0; k < mCount; k++) {
          const srcIdx = cl.memberIdx[k];
          const src = nodesIn[srcIdx];
          const d = Math.max(deg[srcIdx] || 0, src._deg || 0);
          const tier = nodeTier(src);
          const rNode = nodeRadius({ type: src.type, meta: src.meta, _deg: d });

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

          const baseColor = TYPE_COLORS[src.type] || cl.color;
          const styles = colorStyles(baseColor);
          const node = {
            ...src,
            x,
            y,
            _r: rNode,
            _tier: tier,
            _deg: d,
            _cluster: ci,
            _color: baseColor,
            _colorDim: styles.dim,
            _colorGlow20: styles.g20,
            _colorGlow32: styles.g32,
            _clusterColor: cl.color,
            _vis: true,
          };
          nodes[writeCursor++] = node;
          nodeById.set(node.id, node);
          idxToOutNode[srcIdx] = node;
          if (tier === 0) tier0Nodes.push(node);
          else if (tier === 1) tier1Nodes.push(node);
        }
      }

      // Sort edges by edgeTier = max(s._tier, t._tier) (0 -> 1 -> 2 -> 3) in O(M)
      const M = rawEdges.length;
      const tierCounts = [0, 0, 0, 0];
      for (let i = 0; i < M; i++) {
        const e = rawEdges[i];
        const s = idxToOutNode[e.si], t = idxToOutNode[e.ti];
        if (!s || !t) continue;
        const et = s._tier > t._tier ? s._tier : t._tier;
        e._et = et;
        e._s = s;
        e._t = t;
        tierCounts[et]++;
      }
      const writeOff = [
        0,
        tierCounts[0],
        tierCounts[0] + tierCounts[1],
        tierCounts[0] + tierCounts[1] + tierCounts[2],
      ];
      const edges = new Array(tierCounts[0] + tierCounts[1] + tierCounts[2] + tierCounts[3]);
      for (let i = 0; i < M; i++) {
        const e = rawEdges[i];
        if (!e._s || !e._t) continue;
        edges[writeOff[e._et]++] = {
          id: e.id,
          source: e._s.id,
          target: e._t.id,
          type: e.type,
          weight: e.weight,
          sim: e.sim,
          _s: e._s,
          _t: e._t,
          _et: e._et,
          _cross: e._s._cluster !== e._t._cluster,
        };
      }

      this._nodes = nodes;
      this._tier0Nodes = tier0Nodes;
      this._tier1Nodes = tier1Nodes;
      this._nodeById = nodeById;
      this._edges = edges;
      this._tierEndEdge = [
        tierCounts[0],
        tierCounts[0] + tierCounts[1],
        tierCounts[0] + tierCounts[1] + tierCounts[2],
        edges.length,
      ];
      this._clusters = clusters;
      this._adjIdx = adjIdx;
      this._idxById = idxById;
      this._idxToOutNode = idxToOutNode;
      this._activeNbrCache = { id: null, set: null };
      this._grid.build(nodes);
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
      for (let i = 0; i < this._nodes.length; i++) {
        const n = this._nodes[i];
        n._vis = (!types || types.has(n.type)) && (!allowed || allowed.has(n.id)) && (!focus || focus.has(n.id));
      }
    }

    _activeNeighbors(id) {
      if (!id) return null;
      if (this._activeNbrCache.id === id) return this._activeNbrCache.set;
      const origIdx = this._idxById.get(id);
      if (origIdx === undefined) {
        this._activeNbrCache = { id, set: null };
        return null;
      }
      const list = this._adjIdx[origIdx] || [];
      const set = new Set();
      for (let k = 0; k < list.length; k++) {
        const nb = this._idxToOutNode[list[k]];
        if (nb) set.add(nb.id);
      }
      this._activeNbrCache = { id, set };
      return set;
    }

    // ---- Rendering ----
    _requestDraw() {
      if (!this._active || !this._ctx || typeof requestAnimationFrame !== 'function') return;
      this._dirty = true;
      if (this._raf) return;
      this._raf = requestAnimationFrame(() => this._frame());
    }

    _frame() {
      this._raf = null;
      if (!this._active) return;
      const t = nowMs();
      let keepGoing = false;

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

      for (const [id, anim] of this._nodeAnims) {
        if (t - anim.start >= anim.dur) this._nodeAnims.delete(id);
        else keepGoing = true;
      }
      for (const [id, anim] of this._edgeAnims) {
        if (t - anim.start >= anim.dur) this._edgeAnims.delete(id);
        else keepGoing = true;
      }

      for (let i = this._pathPulses.length - 1; i >= 0; i--) {
        if (t - this._pathPulses[i].start >= this._pathPulses[i].dur) this._pathPulses.splice(i, 1);
        else keepGoing = true;
      }

      this._draw(t);
      this._dirty = false;
      if (keepGoing) {
        this._raf = requestAnimationFrame(() => this._frame());
      }
    }

    _relZoom() {
      return this._cam.k / Math.max(0.004, this._fitK);
    }

    _lodAlpha(n, lod) {
      if (!n || !n._vis) return 0;
      if (n.id === this.selectedId || n.id === this._hoverId || this._nodeAnims.has(n.id) || this.focusedIds) return 1;
      if (n._tier === 0) return 1;
      if (n._tier === 1) return lod.t1;
      if (n._tier === 2) return lod.t2;
      return lod.t3;
    }

    _updateLodLabel(lod) {
      if (!this.handlers.onLodChange) return;
      if (lod.label !== this._lastLodLabel) {
        this._lastLodLabel = lod.label;
        this.handlers.onLodChange(lod.label);
      }
    }

    _draw(now) {
      const ctx = this._ctx;
      if (!ctx) return;
      const W = this._width, H = this._height, dpr = this._dpr;
      const cam = this._cam;
      ctx.save();
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, W, H);

      this._drawGrid(ctx, W, H, cam);

      ctx.translate(W / 2, H / 2);
      ctx.scale(cam.k, cam.k);
      ctx.translate(-cam.x, -cam.y);

      const invK = 1 / Math.max(0.004, cam.k);
      const viewMinX = cam.x - (W / 2) * invK - 80;
      const viewMaxX = cam.x + (W / 2) * invK + 80;
      const viewMinY = cam.y - (H / 2) * invK - 80;
      const viewMaxY = cam.y + (H / 2) * invK + 80;

      // 1. Cluster islands (pre-computed RGBA stops, no regex per frame)
      for (let i = 0; i < this._clusters.length; i++) {
        const cl = this._clusters[i];
        if (cl.cx + cl.radius < viewMinX || cl.cx - cl.radius > viewMaxX ||
            cl.cy + cl.radius < viewMinY || cl.cy - cl.radius > viewMaxY) continue;
        if (cl.radius * cam.k < 3) continue;

        const grad = ctx.createRadialGradient(cl.cx, cl.cy, 6, cl.cx, cl.cy, cl.radius + 14);
        grad.addColorStop(0, cl._fill0);
        grad.addColorStop(0.75, cl._fill75);
        grad.addColorStop(1, cl._fill1);
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(cl.cx, cl.cy, cl.radius + 14, 0, Math.PI * 2);
        ctx.fill();

        ctx.strokeStyle = cl._stroke24;
        ctx.lineWidth = Math.max(1, 1.2 * invK);
        ctx.setLineDash([5 * invK, 5 * invK]);
        ctx.beginPath();
        ctx.arc(cl.cx, cl.cy, cl.radius, 0, Math.PI * 2);
        ctx.stroke();
        ctx.setLineDash([]);
      }

      const relZ = this._relZoom();
      const lod = computeLod2D(relZ, Boolean(this.focusedIds));
      this._lod = lod;
      this._updateLodLabel(lod);

      const activeId = this._hoverId || this.selectedId;
      const activeNbrs = activeId ? this._activeNeighbors(activeId) : null;

      // 2. Edges: tier-bounded + batched into 4 stroke passes instead of thousands of individual strokes
      const maxEdgesForTier = this._tierEndEdge[lod.maxTier] || 0;
      const budget = (this._dragging || this._tween) ? 4000 : 7500;
      const edgeLimit = Math.min(maxEdgesForTier, budget);
      ctx.lineCap = 'round';

      const bIntraReal = [];
      const bIntraSim = [];
      const bCrossReal = [];
      const bCrossSim = [];
      const bHi = [];
      const bAnim = [];
      const hasEdgeAnims = this._edgeAnims.size > 0;
      const checkTiny = this._edges.length > 3500;

      for (let i = 0; i < edgeLimit; i++) {
        const e = this._edges[i];
        const s = e._s, t = e._t;
        if (!s._vis || !t._vis) continue;
        if (Math.max(s.x, t.x) < viewMinX || Math.min(s.x, t.x) > viewMaxX ||
            Math.max(s.y, t.y) < viewMinY || Math.min(s.y, t.y) > viewMaxY) continue;

        if (hasEdgeAnims && this._edgeAnims.has(e.id)) {
          bAnim.push(e);
          continue;
        }
        if (activeId && (s.id === activeId || t.id === activeId)) {
          bHi.push(e);
          continue;
        }
        if (checkTiny) {
          const dx = (t.x - s.x) * cam.k, dy = (t.y - s.y) * cam.k;
          if (dx * dx + dy * dy < 3) continue;
        }
        if (e._cross) {
          if (e.sim) bCrossSim.push(e); else bCrossReal.push(e);
        } else {
          if (e.sim) bIntraSim.push(e); else bIntraReal.push(e);
        }
      }

      const strokeBatch = (list, style, width, curved) => {
        if (!list.length) return;
        ctx.strokeStyle = style;
        ctx.lineWidth = width;
        ctx.beginPath();
        for (let i = 0; i < list.length; i++) {
          const e = list[i];
          const s = e._s, t = e._t;
          ctx.moveTo(s.x, s.y);
          if (curved) {
            const mx = (s.x + t.x) * 0.5, my = (s.y + t.y) * 0.5;
            const dx = t.x - s.x, dy = t.y - s.y;
            ctx.quadraticCurveTo(mx - dy * 0.12, my + dx * 0.12, t.x, t.y);
          } else {
            ctx.lineTo(t.x, t.y);
          }
        }
        ctx.stroke();
      };

      if (activeId) {
        strokeBatch(bIntraReal, 'rgba(148, 163, 184, 0.05)', Math.max(0.5, 0.7 * invK), false);
        strokeBatch(bIntraSim, 'rgba(129, 140, 248, 0.05)', Math.max(0.5, 0.7 * invK), false);
        strokeBatch(bCrossReal, 'rgba(129, 140, 248, 0.06)', Math.max(0.5, 0.7 * invK), true);
        strokeBatch(bCrossSim, 'rgba(129, 140, 248, 0.06)', Math.max(0.5, 0.7 * invK), true);
      } else {
        strokeBatch(bIntraReal, 'rgba(170, 184, 204, 0.18)', Math.max(0.6, 0.9 * invK), false);
        strokeBatch(bIntraSim, 'rgba(129, 140, 248, 0.16)', Math.max(0.6, 0.9 * invK), false);
        strokeBatch(bCrossReal, 'rgba(99, 102, 241, 0.30)', Math.max(0.8, 1.15 * invK), true);
        strokeBatch(bCrossSim, 'rgba(129, 140, 248, 0.28)', Math.max(0.8, 1.15 * invK), true);
      }

      if (bHi.length) {
        const hiReal = [], hiSim = [];
        for (let i = 0; i < bHi.length; i++) (bHi[i].sim ? hiSim : hiReal).push(bHi[i]);
        strokeBatch(hiReal, 'rgba(224, 242, 254, 0.85)', Math.max(1.2, 1.8 * invK), false);
        strokeBatch(hiSim, 'rgba(129, 140, 248, 0.85)', Math.max(1.2, 1.8 * invK), false);
      }
      for (let i = 0; i < bAnim.length; i++) {
        const e = bAnim[i];
        const eAnim = this._edgeAnims.get(e.id);
        const s = e._s, t = e._t;
        const p = easeOutCubic((now - eAnim.start) / eAnim.dur);
        ctx.strokeStyle = `rgba(56, 189, 248, ${(0.95 - p * 0.45).toFixed(2)})`;
        ctx.lineWidth = Math.max(1.6, 2.5 * invK);
        ctx.beginPath();
        ctx.moveTo(s.x, s.y);
        ctx.lineTo(s.x + (t.x - s.x) * p, s.y + (t.y - s.y) * p);
        ctx.stroke();
      }

      // 3. Nodes: SpatialGrid2D query when zoomed in, tier lists when zoomed far out
      const invCs = 1 / this._grid.cellSize;
      const cellSpanX = Math.floor(viewMaxX * invCs) - Math.floor(viewMinX * invCs) + 1;
      const cellSpanY = Math.floor(viewMaxY * invCs) - Math.floor(viewMinY * invCs) + 1;
      const useSpatialGrid = (cellSpanX * cellSpanY) <= 2500 && this._nodes.length > 0;

      const labelCandidates = [];
      const showAllLabels = cam.k >= 1.15;
      const showHubLabels = cam.k >= 0.42;
      let curAlpha = 1;
      const nodeBudget = 15000;
      let drawnNodes = 0;

      const drawNode = (n) => {
        if (drawnNodes >= nodeBudget) return;
        const lodA = this._lodAlpha(n, lod);
        if (lodA < 0.05) return;
        if (n.x + 24 < viewMinX || n.x - 24 > viewMaxX || n.y + 24 < viewMinY || n.y - 24 > viewMaxY) return;
        drawnNodes++;

        const isSel = n.id === this.selectedId;
        const isHov = n.id === this._hoverId;
        const isNbr = activeNbrs && activeNbrs.has(n.id);
        const dimmed = activeId && !isSel && !isHov && !isNbr;
        const anim = this._nodeAnims.size ? this._nodeAnims.get(n.id) : null;

        let scale = 1;
        if (anim) {
          const p = Math.min(1, (now - anim.start) / anim.dur);
          scale = easeOutElastic(Math.min(1, p * 1.4));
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
        if (Math.abs(lodA - curAlpha) > 0.02) {
          curAlpha = lodA;
          ctx.globalAlpha = curAlpha;
        }

        if (n.type === 'project' || isSel || isHov || anim) {
          ctx.fillStyle = (isSel || isHov) ? n._colorGlow32 : n._colorGlow20;
          ctx.beginPath();
          ctx.arc(n.x, n.y, r * 1.9, 0, Math.PI * 2);
          ctx.fill();
        }

        ctx.fillStyle = dimmed ? n._colorDim : n._color;
        ctx.beginPath();
        ctx.arc(n.x, n.y, r, 0, Math.PI * 2);
        ctx.fill();

        if (isSel || isHov) {
          ctx.strokeStyle = '#ffffff';
          ctx.lineWidth = Math.max(1.4, 2 * invK);
          ctx.stroke();
        }

        if ((showHubLabels || activeId) && lodA >= 0.45 && labelCandidates.length < 350) {
          const important = isSel || isHov || n.type === 'project' || n._deg >= 12 || !!anim;
          if (showAllLabels || important) labelCandidates.push(n);
        }
      };

      if (useSpatialGrid) {
        this._grid.queryRect(viewMinX, viewMinY, viewMaxX, viewMaxY, drawNode);
      } else {
        for (let i = 0; i < this._tier0Nodes.length; i++) drawNode(this._tier0Nodes[i]);
        if (lod.t1 >= 0.08) {
          for (let i = 0; i < this._tier1Nodes.length && drawnNodes < nodeBudget; i++) {
            drawNode(this._tier1Nodes[i]);
          }
        }
        if (lod.t2 >= 0.08 && drawnNodes < nodeBudget) {
          for (let i = 0; i < this._nodes.length && drawnNodes < nodeBudget; i++) {
            if (this._nodes[i]._tier >= 2) drawNode(this._nodes[i]);
          }
        }
      }
      if (curAlpha !== 1) ctx.globalAlpha = 1;

      // 4. Cluster titles
      const labelFontPx = Math.max(10, Math.min(14, 12 * invK));
      ctx.font = `600 ${labelFontPx}px ui-sans-serif, system-ui, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'bottom';
      for (let i = 0; i < this._clusters.length; i++) {
        const cl = this._clusters[i];
        if (cl.cx + cl.radius < viewMinX || cl.cx - cl.radius > viewMaxX ||
            cl.cy + cl.radius < viewMinY || cl.cy - cl.radius > viewMaxY) continue;
        if (cl.radius * cam.k < 8) continue;
        const text = `${cl.title} (${cl.members.length})`;
        const ly = cl.cy - cl.radius - 6 * invK;
        ctx.fillStyle = cl._title92;
        ctx.fillText(text, cl.cx, ly);
      }

      // 5. Smart LOD node labels (from viewport-culled candidate list)
      if (labelCandidates.length) {
        const nodeFont = Math.max(8, Math.min(12.5, 10.5 * invK));
        ctx.font = `500 ${nodeFont}px ui-sans-serif, system-ui, sans-serif`;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        for (let i = 0; i < labelCandidates.length; i++) {
          const n = labelCandidates[i];
          const lbl = n.label && n.label.length > 26 ? n.label.slice(0, 24) + '\u2026' : (n.label || '');
          ctx.fillStyle = (n.id === this.selectedId || n.id === this._hoverId) ? '#ffffff' : 'rgba(226, 232, 240, 0.85)';
          ctx.fillText(lbl, n.x + n._r + 4 * invK, n.y);
        }
      }

      if (this._pathPulses.length) {
        ctx.save();
        ctx.globalCompositeOperation = 'lighter';
        for (const p of this._pathPulses) {
          const prog = Math.min(1, (now - p.start) / p.dur);
          const fade = Math.pow(1 - prog, 1.35);
          const pulse = 0.75 + 0.25 * Math.sin(now * 0.012);
          if (p.segs.length) {
            ctx.strokeStyle = hexToRgba(p.color, fade * pulse);
            ctx.lineWidth = Math.max(1.4, 2.6 * invK);
            ctx.beginPath();
            for (const s of p.segs) { ctx.moveTo(s[0], s[1]); ctx.lineTo(s[2], s[3]); }
            ctx.stroke();
          }
          for (const n of p.nodes) {
            if (!Number.isFinite(n.x)) continue;
            ctx.strokeStyle = hexToRgba(p.color, fade * 0.9);
            ctx.lineWidth = Math.max(1.2, 2.2 * (1 - prog) * invK);
            ctx.beginPath();
            ctx.arc(n.x, n.y, Math.max(4, n._r || 4) * (1.6 + prog * 5.2), 0, Math.PI * 2);
            ctx.stroke();
            ctx.fillStyle = hexToRgba(p.color, fade * 0.5);
            ctx.beginPath();
            ctx.arc(n.x, n.y, Math.max(2, (n._r || 4) * 1.15), 0, Math.PI * 2);
            ctx.fill();
          }
        }
        ctx.restore();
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

    // ---- O(1) SpatialGrid2D Picking & RAF-throttled Events ----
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
      if (!this._canvas) return null;
      const w = this._screenToWorld(clientX, clientY);
      const pad = 6 / Math.max(0.05, this._cam.k);
      const lod = this._lod || computeLod2D(this._relZoom(), Boolean(this.focusedIds));
      return this._grid.pick(w.x, w.y, pad, (n) => this._lodAlpha(n, lod) >= 0.12);
    }

    _setDragClass(on) {
      const main = root.document && root.document.getElementById('main');
      if (main) main.classList.toggle('is-dragging', on);
    }

    _bindEvents() {
      const c = this._canvas;
      c.addEventListener('pointerdown', (e) => {
        if (!this._active || e.button !== 0) return;
        this._dragging = true;
        this._setDragClass(true);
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
        if (this._hoverRaf) return;
        this._hoverRaf = requestAnimationFrame(() => {
          this._hoverRaf = null;
          if (!this._active || this._dragging) return;
          const p = this._lastPointer;
          const hit = this._pickNode(p.x, p.y);
          const nextId = hit ? hit.id : null;
          if (nextId !== this._hoverId) {
            this._hoverId = nextId;
            this._requestDraw();
          }
          if (hit) {
            c.style.cursor = 'pointer';
            this._showTooltip(hit, p.x, p.y);
          } else {
            c.style.cursor = 'grab';
            this._hideTooltip();
          }
        });
      });

      c.addEventListener('pointerup', (e) => {
        if (!this._active) return;
        const down = this._downPos;
        this._dragging = false;
        this._setDragClass(false);
        this._downPos = null;
        c.style.cursor = this._hoverId ? 'pointer' : 'grab';
        if (!down) return;
        if (Math.hypot(e.clientX - down.x, e.clientY - down.y) < 5) {
          const hit = this._pickNode(e.clientX, e.clientY);
          if (hit) this._handleNodeClick(hit);
          else this._handleBgClick();
        }
      });

      c.addEventListener('pointercancel', () => {
        this._dragging = false;
        this._setDragClass(false);
        this._downPos = null;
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
        const nextK = Math.max(0.004, Math.min(8, this._cam.k * factor));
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

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = {
      Graph2D,
      SpatialGrid2D,
      ClusterGrid2D,
      isFolderNode,
      nodeTier,
      nodeRadius,
      computeLod2D,
    };
  }
  if (typeof window !== 'undefined') window.Graph2D = Graph2D;
})();
