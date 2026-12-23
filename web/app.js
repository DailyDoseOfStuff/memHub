/* memHub app controller: binary MHG1/MHL1 transport, graph, sidebar, search, modals, Global Token Savings UI. */
(function () {
  'use strict';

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
  const TYPES = Object.keys(TYPE_COLORS);
  const BIN_TYPE_MAP = ['project', 'file', 'function', 'variable', 'concept', 'person', 'decision', 'session', 'note', 'folder'];
  const BIN_EDGE_TYPE_MAP = ['related', 'contains', 'defines', 'used-in', 'imports', 'calls', 'depends-on', 'other'];

  const align4 = (n) => (n + 3) & ~3;
  const _td = typeof TextDecoder !== 'undefined' ? new TextDecoder() : null;

  function decodeArenaSlice(arena, off, len, td) {
    if (!len) return '';
    if (off + len > arena.length) return '';
    if (len <= 64) {
      let ascii = true;
      for (let i = 0; i < len; i++) {
        if (arena[off + i] >= 0x80) { ascii = false; break; }
      }
      if (ascii) {
        let s = '';
        for (let i = 0; i < len; i++) s += String.fromCharCode(arena[off + i]);
        return s;
      }
    }
    return td ? td.decode(arena.subarray(off, off + len)) : '';
  }

  /**
   * Decode binary "MHG1" graph buffer into lightweight nodes + columnar typed arrays.
   * Returns null if buffer header or bounds are invalid.
   */
  function decodeGraphBin(buf) {
    if (!buf || buf.byteLength < 32) return null;
    const u8 = new Uint8Array(buf);
    if (u8[0] !== 0x4d || u8[1] !== 0x48 || u8[2] !== 0x47 || u8[3] !== 0x31) return null;
    const dv = new DataView(buf);
    const rev = Number(dv.getBigUint64(4, true));
    const N = dv.getUint32(12, true);
    const E = dv.getUint32(16, true);
    const embedCount = dv.getUint32(20, true);
    const embedSumAt = Number(dv.getBigUint64(24, true));

    const minSize = 32 + align4(N) * 2 + N * 20 + align4(N * 2) * 4 + E * 12 + align4(E) + 8;
    if (minSize > buf.byteLength) return null;

    let off = 32;
    const nodeTypes = new Uint8Array(buf, off, N); off += align4(N);
    const nodeTiers = new Uint8Array(buf, off, N); off += align4(N);
    const nodeDegs = new Uint32Array(buf, off, N); off += N * 4;
    const nodeProjIdx = new Int32Array(buf, off, N); off += N * 4;
    const nodeIdOff = new Uint32Array(buf, off, N); off += N * 4;
    const nodeIdLen = new Uint16Array(buf, off, N); off += align4(N * 2);
    const nodeLabelOff = new Uint32Array(buf, off, N); off += N * 4;
    const nodeLabelLen = new Uint16Array(buf, off, N); off += align4(N * 2);
    const nodeDescOff = new Uint32Array(buf, off, N); off += N * 4;
    const nodeDescLen = new Uint16Array(buf, off, N); off += align4(N * 2);
    const nodeNoteCount = new Uint16Array(buf, off, N); off += align4(N * 2);

    const edgeSrc = new Uint32Array(buf, off, E); off += E * 4;
    const edgeTgt = new Uint32Array(buf, off, E); off += E * 4;
    const edgeType = new Uint8Array(buf, off, E); off += align4(E);
    const edgeWeight = new Float32Array(buf, off, E); off += E * 4;

    if (off + 4 > buf.byteLength) return null;
    const graphKeyLen = dv.getUint32(off, true); off += 4;
    if (off + graphKeyLen + 4 > buf.byteLength) return null;
    const graphKey = _td ? _td.decode(new Uint8Array(buf, off, graphKeyLen)) : '';

    // Support either raw or 4B-aligned graphKey padding before arenaLen
    let arenaHdrOff = off + graphKeyLen;
    const alignedHdrOff = off + align4(graphKeyLen);
    if (arenaHdrOff !== alignedHdrOff && alignedHdrOff + 4 <= buf.byteLength) {
      const lenUnaligned = dv.getUint32(arenaHdrOff, true);
      const lenAligned = dv.getUint32(alignedHdrOff, true);
      const endUnaligned = arenaHdrOff + 4 + lenUnaligned;
      const endAligned = alignedHdrOff + 4 + lenAligned;
      if (endUnaligned !== buf.byteLength && (endAligned === buf.byteLength || align4(endAligned) === buf.byteLength)) {
        arenaHdrOff = alignedHdrOff;
      }
    }

    const arenaLen = dv.getUint32(arenaHdrOff, true);
    const arenaStart = arenaHdrOff + 4;
    if (arenaStart + arenaLen > buf.byteLength) return null;
    const arena = new Uint8Array(buf, arenaStart, arenaLen);

    const nodes = new Array(N);
    let topoHash = (rev ^ Math.imul(N, 2654435761) ^ Math.imul(E, 2246822519)) >>> 0;
    for (let i = 0; i < N; i++) {
      const id = decodeArenaSlice(arena, nodeIdOff[i], nodeIdLen[i], _td);
      const label = decodeArenaSlice(arena, nodeLabelOff[i], nodeLabelLen[i], _td);
      const desc = nodeDescLen[i] ? decodeArenaSlice(arena, nodeDescOff[i], nodeDescLen[i], _td) : '';
      const type = BIN_TYPE_MAP[nodeTypes[i]] || 'note';
      nodes[i] = {
        id,
        type,
        label,
        meta: desc ? { desc } : null,
        _tier: nodeTiers[i],
        _deg: nodeDegs[i],
        _projIdx: nodeProjIdx[i],
        _noteCount: nodeNoteCount[i],
        _search: (label + ' ' + type + ' ' + desc).toLowerCase(),
      };
    }
    const sampleStep = Math.max(1, (E / 64) | 0);
    for (let i = 0; i < E; i += sampleStep) {
      topoHash = (topoHash ^ Math.imul(edgeSrc[i] + 1, 2654435761) ^ Math.imul(edgeTgt[i] + 7, 2246822519)) >>> 0;
    }

    return {
      rev,
      graph: graphKey,
      embedRev: `${embedCount}:${embedSumAt}`,
      nodes,
      edges: [],
      notes: [],
      _bin: {
        N, E, topoHash,
        nodeTypes, nodeTiers, nodeDegs, nodeProjIdx,
        edgeSrc, edgeTgt, edgeType, edgeWeight,
      },
    };
  }

  /**
   * Decode binary "MHL1" layout buffer into typed positions & link arrays.
   * Returns null if header or bounds are invalid.
   */
  function decodeLayoutBin(buf) {
    if (!buf || buf.byteLength < 40) return null;
    const u8 = new Uint8Array(buf);
    if (u8[0] !== 0x4d || u8[1] !== 0x48 || u8[2] !== 0x4c || u8[3] !== 0x31) return null;
    const dv = new DataView(buf);
    const flags = dv.getUint32(4, true);
    const N = dv.getUint32(8, true);
    const L = dv.getUint32(12, true);
    const hashLen = dv.getUint32(16, true);
    const hash = hashLen > 0 && _td
      ? _td.decode(new Uint8Array(buf, 20, Math.min(20, hashLen)))
      : null;

    const minSize = 40 + N * 12 + L * 12 + align4(L) + N * 4 + align4(N * 2) + 4;
    if (minSize > buf.byteLength) return null;

    let off = 40;
    const positions = new Float32Array(buf, off, N * 3); off += N * 12;
    const linkSrc = new Uint32Array(buf, off, L); off += L * 4;
    const linkTgt = new Uint32Array(buf, off, L); off += L * 4;
    const linkFlags = new Uint8Array(buf, off, L); off += align4(L);
    const linkWeight = new Float32Array(buf, off, L); off += L * 4;
    const nodeIdOff = new Uint32Array(buf, off, N); off += N * 4;
    const nodeIdLen = new Uint16Array(buf, off, N); off += align4(N * 2);

    if (off + 4 > buf.byteLength) return null;
    const arenaLen = dv.getUint32(off, true); off += 4;
    if (off + arenaLen > buf.byteLength) return null;
    const arena = new Uint8Array(buf, off, arenaLen);

    const nodeIds = new Array(N);
    const idToIdx = new Map();
    for (let i = 0; i < N; i++) {
      const id = decodeArenaSlice(arena, nodeIdOff[i], nodeIdLen[i], _td);
      nodeIds[i] = id;
      idToIdx.set(id, i);
    }

    return {
      _bin: true,
      status: (flags & 1) ? 'ready' : 'stale',
      hash,
      N,
      L,
      positions,
      linkSrc,
      linkTgt,
      linkFlags,
      linkWeight,
      nodeIds,
      idToIdx,
    };
  }

  /**
   * Normalize /api/tokens response across both legacy and global multi-source schemas.
   */
  function extractTokenSummary(t) {
    const src = t && typeof t === 'object' ? t : {};
    const all = (src.all && typeof src.all === 'object')
      ? { calls: Number(src.all.calls) || 0, used: Number(src.all.used) || 0, saved: Number(src.all.saved) || 0 }
      : { calls: 0, used: 0, saved: 0 };

    const rawBySource = src.bySource && typeof src.bySource === 'object' ? src.bySource : null;
    const normBucket = (b) => ({
      calls: Number(b && b.calls) || 0,
      used: Number(b && b.used) || 0,
      saved: Number(b && b.saved) || 0,
    });
    const recallRaw = rawBySource && (rawBySource.recall || rawBySource.graph || rawBySource.knowledgeGraph || rawBySource['knowledge-graph']);
    const termRaw = rawBySource && (rawBySource.terminal || rawBySource.compaction || rawBySource.terminalCompaction || rawBySource['terminal-compaction']);

    const recall = recallRaw ? normBucket(recallRaw) : (rawBySource ? { calls: 0, used: 0, saved: 0 } : { ...all });
    const terminal = termRaw ? normBucket(termRaw) : { calls: 0, used: 0, saved: 0 };

    const bySource = [];
    if (rawBySource) {
      for (const [k, v] of Object.entries(rawBySource)) {
        if (!v || typeof v !== 'object') continue;
        bySource.push({ key: k, ...normBucket(v) });
      }
    }

    const byGraph = [];
    if (Array.isArray(src.byGraph)) {
      for (const g of src.byGraph) {
        if (!g || typeof g !== 'object') continue;
        byGraph.push({
          key: g.key || g.graph || g.name || 'default',
          name: g.name || g.key || g.graph || 'default',
          calls: Number(g.calls) || 0,
          used: Number(g.used) || 0,
          saved: Number(g.saved) || 0,
          recallSaved: Number(g.recallSaved ?? g.recall?.saved ?? 0) || 0,
          terminalSaved: Number(g.terminalSaved ?? g.terminal?.saved ?? 0) || 0,
        });
      }
    } else if (src.byGraph && typeof src.byGraph === 'object') {
      for (const [k, g] of Object.entries(src.byGraph)) {
        if (!g || typeof g !== 'object') continue;
        byGraph.push({
          key: k,
          name: g.name || k,
          calls: Number(g.calls) || 0,
          used: Number(g.used) || 0,
          saved: Number(g.saved) || 0,
          recallSaved: Number(g.recallSaved ?? g.recall?.saved ?? 0) || 0,
          terminalSaved: Number(g.terminalSaved ?? g.terminal?.saved ?? 0) || 0,
        });
      }
    }
    byGraph.sort((a, b) => b.saved - a.saved || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));

    return { all, recall, terminal, bySource, byGraph };
  }

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = { decodeGraphBin, decodeLayoutBin, extractTokenSummary, BIN_TYPE_MAP, BIN_EDGE_TYPE_MAP };
  }
  if (typeof window === 'undefined' || typeof document === 'undefined') return;

  // Crash surfacing: an uncaught init error otherwise looks like "the page is dead".
  window.addEventListener('error', (e) => {
    let b = document.getElementById('err-banner');
    if (!b) {
      b = document.createElement('div');
      b.id = 'err-banner';
      b.style.cssText = 'position:fixed;top:0;left:0;right:0;z-index:9999;background:#f87171;color:#0b0e14;padding:6px 10px;font-size:12px;font-family:ui-monospace,monospace';
      (document.body || document.documentElement).appendChild(b);
    }
    b.textContent = 'JS error: ' + (e.message || e.error) + ' @ ' + (e.filename || '?') + ':' + (e.lineno || '?');
  });

  const $ = (id) => document.getElementById(id);
  let graphData = { nodes: [], edges: [] };
  let nodeById = new Map();
  let libGroupsCache = null;
  let libraryDirty = false;
  let selectedNodeId = null;
  let forceGraph = null;
  let graph3d = null;
  let graph2d = null;
  let viewMode = '3d';
  let camMode = 'center';
  try {
    const savedView = localStorage.getItem('memhub-view-mode');
    if (savedView === '2d' || savedView === '3d') viewMode = savedView;
    const savedCam = localStorage.getItem('memhub-cam-mode');
    if (savedCam === 'center' || savedCam === 'overview') camMode = savedCam;
  } catch {}
  let knownNodeIds = null;
  let knownEdgeIds = null;
  let sidebarPin = false;
  let recents = [];
  try { recents = JSON.parse(localStorage.getItem('memhub-recents') || '[]'); if (!Array.isArray(recents)) recents = []; } catch { recents = []; }

  const GRAPH_LS_KEY = 'memhub.graph';
  const CUMULATIVE_KEY = '*';
  let selectedGraph = '';
  let graphReadOnly = false;
  let graphsMeta = null;
  try { selectedGraph = localStorage.getItem(GRAPH_LS_KEY) || ''; } catch { selectedGraph = ''; }

  let graphBinUnsupported = false;
  let layoutBinUnsupported = false;
  let graphInFlightGraph = null;
  let graphLoadSeq = 0;
  let layoutInFlightGraph = null;
  let layoutLoadSeq = 0;
  let tokensInFlight = false;
  let healthInFlight = false;
  let lastSidebarRev = null;
  let feedApi = null;

  function apiUrl(path) {
    if (!selectedGraph) return path;
    if (path === '/api/graphs' || path.indexOf('/api/graphs?') === 0) return path;
    return path + (path.indexOf('?') >= 0 ? '&' : '?') + 'graph=' + encodeURIComponent(selectedGraph);
  }

  async function api(path, opts) {
    const res = await fetch(apiUrl(path), opts);
    let body = {};
    try { body = await res.json(); } catch { body = {}; }
    if (!res.ok) {
      const msg = body.error || `HTTP ${res.status}`;
      toast(`Error: ${msg}`, true);
      throw new Error(msg);
    }
    return body;
  }

  function toast(msg, isError) {
    const box = $('toasts');
    while (box.children.length >= 5) box.firstChild.remove();
    const el = document.createElement('div');
    el.className = 'toast' + (isError ? ' error' : '');
    el.textContent = msg;
    box.appendChild(el);
    setTimeout(() => el.remove(), 3200);
  }

  function bindRow(el, fn) {
    el.setAttribute('tabindex', '0');
    el.setAttribute('role', 'button');
    el.addEventListener('click', fn);
    el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); fn(e); }
    });
  }

  /* ---------- graph selector ---------- */
  function cumulativeInfo() {
    if (graphsMeta && graphsMeta.cumulative && graphsMeta.cumulative.key) return graphsMeta.cumulative;
    return { key: CUMULATIVE_KEY, name: 'All projects', nodes: 0, edges: 0, notes: 0 };
  }

  function persistGraph() {
    try {
      if (selectedGraph) localStorage.setItem(GRAPH_LS_KEY, selectedGraph);
      else localStorage.removeItem(GRAPH_LS_KEY);
    } catch {}
  }

  async function loadGraphs() {
    let body = null;
    try {
      const res = await fetch(apiUrl('/api/graphs'));
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      body = await res.json();
    } catch {
      body = null;
    }
    graphsMeta = body && Array.isArray(body.graphs) ? body : null;
    if (!graphsMeta) {
      selectedGraph = '';
      graphReadOnly = false;
      if (forceGraph) forceGraph.setGraph('');
      renderGraphSelect();
      syncReadOnly();
      return;
    }
    const list = graphsMeta.graphs.filter((g) => g && g.key);
    const cum = cumulativeInfo();
    const valid = new Set(list.map((g) => g.key).concat([cum.key]));
    let pick = selectedGraph;
    if (!pick || !valid.has(pick)) {
      const def = list.find((g) => g.isDefault) || list[0];
      pick = def ? def.key : cum.key;
    }
    selectedGraph = pick;
    graphReadOnly = selectedGraph === CUMULATIVE_KEY;
    if (forceGraph) forceGraph.setGraph(selectedGraph);
    persistGraph();
    renderGraphSelect();
    syncReadOnly();
  }

  function renderGraphSelect() {
    const sel = $('graph-select');
    if (!sel) return;
    if (!graphsMeta) {
      sel.innerHTML = '<option value="">Default graph</option>';
      sel.value = '';
      sel.disabled = true;
      return;
    }
    const opt = (g) =>
      `<option value="${esc(g.key)}">${esc(g.name || g.key)} (${Number(g.nodes) || 0} nodes / ${Number(g.edges) || 0} edges)</option>`;
    sel.disabled = false;
    sel.innerHTML = graphsMeta.graphs.filter((g) => g && g.key).map(opt).join('') + opt(cumulativeInfo());
    sel.value = selectedGraph;
  }

  function syncReadOnly() {
    const badge = $('readonly-badge');
    if (badge) badge.classList.toggle('hidden', !graphReadOnly);
    const add = $('add-node-btn');
    if (add) {
      add.disabled = graphReadOnly;
      add.title = graphReadOnly ? 'All projects is read-only' : 'Create node';
    }
    const backup = $('backup-btn');
    if (backup) {
      backup.disabled = graphReadOnly;
      backup.title = graphReadOnly ? 'All projects is read-only' : 'Write full backup to server/data/';
    }
  }

  function resetViewState() {
    graphRev = null;
    lastSidebarRev = null;
    lastLayoutHash = undefined;
    lastMembershipKey = '';
    window.__memhubMembers = null;
    projectFilterId = '';
    if (feedApi) feedApi.setProject('');
    const pf = $('project-filter');
    if (pf) { pf.innerHTML = '<option value="">All projects</option>'; pf.value = ''; }
    selectedNodeId = null;
    closeModal();
    $('search-results').classList.add('hidden');
    $('graph-empty').classList.add('hidden');
    const main = $('main');
    if (main) main.classList.remove('big-graph');
    graphData = { nodes: [], edges: [] };
    knownNodeIds = null;
    knownEdgeIds = null;
    nodeById = new Map();
    libGroupsCache = null;
    libraryDirty = false;
    if (forceGraph) { forceGraph.setGraph(selectedGraph); forceGraph.reset(); }
    renderLibrary();
    renderSidebar();
    if (location.hash) history.replaceState(null, '', location.pathname + location.search);
  }

  async function switchGraph(key) {
    if (!key || key === selectedGraph) return;
    selectedGraph = key;
    graphReadOnly = key === CUMULATIVE_KEY;
    persistGraph();
    renderGraphSelect();
    syncReadOnly();
    resetViewState();
    await loadLayout().catch(() => {});
    await loadGraph(true).catch(() => {});
    pollTokens();
    renderRecents();
  }

  /* ---------- graph loading (binary MHG1 fast path + JSON fallback) ---------- */
  let graphRev = null;

  async function fetchGraphPayload(canRev) {
    const revQ = canRev ? '?rev=' + graphRev : '';
    if (!graphBinUnsupported) {
      try {
        const res = await fetch(apiUrl('/api/graph.bin' + revQ));
        if (res.status === 404 || res.status === 501) {
          graphBinUnsupported = true;
        } else if (res.ok) {
          const buf = await res.arrayBuffer();
          if (buf.byteLength >= 4) {
            const u8 = new Uint8Array(buf);
            if (u8[0] === 0x4d && u8[1] === 0x48 && u8[2] === 0x47 && u8[3] === 0x31) {
              const decoded = decodeGraphBin(buf);
              if (decoded) return decoded;
            } else {
              const txt = _td ? _td.decode(buf).trim() : '';
              if (txt.startsWith('{')) return JSON.parse(txt);
            }
          }
        }
      } catch {
        // Fall through to JSON /api/graph
      }
    }
    const res = await fetch(apiUrl('/api/graph' + revQ));
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const text = await res.text();
    try {
      return JSON.parse(text);
    } catch (err) {
      graphRev = null;
      throw err;
    }
  }

  async function loadGraph(quiet) {
    if (quiet && graphInFlightGraph === selectedGraph) return;
    const reqGraph = selectedGraph;
    const seq = ++graphLoadSeq;
    graphInFlightGraph = reqGraph;
    try {
      const canRev = graphRev != null && graphData.nodes.length > 0;
      const data = await fetchGraphPayload(canRev);
      if (reqGraph !== selectedGraph || seq !== graphLoadSeq) return;
      if (!data || data.unchanged) return;
      if (canRev && data.rev != null && data.rev === graphRev && graphData.nodes.length > 0) return;

      const nextNodes = data.nodes || [];
      const nextEdges = data.edges || [];
      const eCount = data._bin ? data._bin.E : nextEdges.length;

      for (let i = 0; i < nextNodes.length; i++) {
        const n = nextNodes[i];
        if (n._search === undefined) {
          const desc = n.meta && typeof n.meta.desc === 'string' ? n.meta.desc : '';
          n._search = ((n.label || '') + ' ' + (n.type || '') + ' ' + desc).toLowerCase();
        }
      }

      const addedNodeIds = [];
      const addedEdgeIds = [];
      if (knownNodeIds !== null) {
        for (let i = 0; i < nextNodes.length; i++) {
          if (!knownNodeIds.has(nextNodes[i].id)) addedNodeIds.push(nextNodes[i].id);
        }
        if (!data._bin && knownEdgeIds !== null && nextEdges.length <= 15000) {
          for (let i = 0; i < nextEdges.length; i++) {
            const e = nextEdges[i];
            if (e.id && !knownEdgeIds.has(e.id)) addedEdgeIds.push(e.id);
          }
        }
      }
      knownNodeIds = new Set(nextNodes.map((n) => n.id));
      knownEdgeIds = (!data._bin && nextEdges.length <= 15000)
        ? new Set(nextEdges.map((e) => e.id).filter(Boolean))
        : null;

      graphRev = data.rev;
      graphData = data;
      const nextMap = new Map();
      for (let i = 0; i < nextNodes.length; i++) nextMap.set(nextNodes[i].id, nextNodes[i]);
      nodeById = nextMap;
      libGroupsCache = null;

      const mainEl = $('main');
      if (mainEl) mainEl.classList.toggle('big-graph', nextNodes.length > 2500);
      $('graph-empty').classList.toggle('hidden', nextNodes.length > 0);
      forceGraph.setData(graphData);
      updateLiveHud(nextNodes.length, eCount, addedNodeIds.length);
      if (addedNodeIds.length || addedEdgeIds.length) {
        forceGraph.notifyAdded(addedNodeIds, addedEdgeIds);
        if (addedNodeIds.length) {
          toast('+' + addedNodeIds.length + ' node' + (addedNodeIds.length === 1 ? '' : 's') + ' added to graph');
        }
      }
      renderProjectFilter();
      applyGraphFilter();
      renderLibrary();
      if (selectedNodeId && !nodeById.has(selectedNodeId)) {
        selectedNodeId = null;
        renderSidebar();
      }
    } catch (err) {
      if (!quiet) toast(`Error: ${err && err.message ? err.message : 'failed to load graph'}`, true);
      throw err;
    } finally {
      if (graphLoadSeq === seq) graphInFlightGraph = null;
    }
  }

  /* ---------- server layout (binary MHL1 fast path + JSON fallback) ---------- */
  let lastLayoutHash = undefined;

  async function fetchLayoutPayload() {
    const hashQ = (lastLayoutHash !== undefined && lastLayoutHash !== null)
      ? '?hash=' + encodeURIComponent(lastLayoutHash)
      : '';
    if (!layoutBinUnsupported) {
      try {
        const res = await fetch(apiUrl('/api/layout.bin' + hashQ));
        if (res.status === 404 || res.status === 501) {
          layoutBinUnsupported = true;
        } else if (res.status === 304) {
          return { unchanged: true };
        } else if (res.ok) {
          const buf = await res.arrayBuffer();
          if (buf.byteLength >= 4) {
            const u8 = new Uint8Array(buf);
            if (u8[0] === 0x4d && u8[1] === 0x48 && u8[2] === 0x4c && u8[3] === 0x31) {
              const decoded = decodeLayoutBin(buf);
              if (decoded) return decoded;
            } else {
              const txt = _td ? _td.decode(buf).trim() : '';
              if (txt.startsWith('{')) return JSON.parse(txt);
            }
          }
        }
      } catch {
        // Fall through to JSON /api/layout
      }
    }
    const res = await fetch(apiUrl('/api/layout' + hashQ));
    if (res.status === 304) return { unchanged: true };
    if (!res.ok) return null;
    return res.json();
  }

  async function loadLayout() {
    if (layoutInFlightGraph === selectedGraph) return;
    const reqGraph = selectedGraph;
    const seq = ++layoutLoadSeq;
    layoutInFlightGraph = reqGraph;
    try {
      const data = await fetchLayoutPayload();
      if (!data || reqGraph !== selectedGraph || seq !== layoutLoadSeq) return;
      if (data.unchanged) return;
      const hash = data.hash || null;
      if (hash && hash === lastLayoutHash) return;
      lastLayoutHash = hash;
      if (data.status === 'ready') forceGraph.setServerLayout(data);
    } catch {
      // keep existing coordinates on transient layout error
    } finally {
      if (layoutLoadSeq === seq) layoutInFlightGraph = null;
    }
  }

  function visibleTypes() {
    return TYPES.filter((t) => {
      const cb = document.querySelector(`#type-filters input[value="${t}"]`);
      return cb && cb.checked;
    });
  }

  /* ---------- project filter (galaxy membership, undirected BFS) ---------- */
  let projectFilterId = '';
  let lastMembershipKey = '';

  function projectMembers(pid) {
    const nodes = graphData.nodes || [], edges = graphData.edges || [];
    const eLen = graphData._bin ? graphData._bin.E : edges.length;
    const key = `${pid}|${graphRev || 0}|${nodes.length}|${eLen}`;
    if (key === lastMembershipKey && window.__memhubMembers) return window.__memhubMembers;

    const seen = new Set([pid]);
    if (graphData._bin) {
      const b = graphData._bin;
      const N = nodes.length;
      let pidIdx = -1;
      for (let i = 0; i < N; i++) {
        if (nodes[i].id === pid) { pidIdx = i; break; }
      }
      if (pidIdx >= 0) {
        const adj = new Array(N);
        for (let i = 0; i < N; i++) adj[i] = [];
        const es = b.edgeSrc, et = b.edgeTgt, ety = b.edgeType;
        // Binary edgeType: 1 = contains, 2 = defines, 3 = used-in
        for (let i = 0; i < b.E; i++) {
          const kind = ety[i];
          if (kind !== 1 && kind !== 2 && kind !== 3) continue;
          const s = es[i], t = et[i];
          if (s < N && t < N) { adj[s].push(t); adj[t].push(s); }
        }
        const vis = new Uint8Array(N);
        vis[pidIdx] = 1;
        const queue = [pidIdx];
        let head = 0;
        while (head < queue.length) {
          const cur = queue[head++];
          const nbs = adj[cur];
          for (let k = 0; k < nbs.length; k++) {
            const nb = nbs[k];
            if (!vis[nb]) {
              vis[nb] = 1;
              seen.add(nodes[nb].id);
              queue.push(nb);
            }
          }
        }
      }
    } else {
      const STRUCTURAL = new Set(['contains', 'defines', 'used-in']);
      const adj = new Map();
      for (let i = 0; i < edges.length; i++) {
        const e = edges[i];
        if (!STRUCTURAL.has(e.type)) continue;
        const s = e.source, t = e.target;
        if (!adj.has(s)) adj.set(s, []);
        if (!adj.has(t)) adj.set(t, []);
        adj.get(s).push(t);
        adj.get(t).push(s);
      }
      const frontier = [pid];
      let head = 0;
      while (head < frontier.length) {
        const cur = frontier[head++];
        const nbs = adj.get(cur) || [];
        for (let k = 0; k < nbs.length; k++) {
          const nb = nbs[k];
          if (!seen.has(nb)) { seen.add(nb); frontier.push(nb); }
        }
      }
    }
    window.__memhubMembers = seen;
    lastMembershipKey = key;
    return seen;
  }

  function applyGraphFilter() {
    const allowed = projectFilterId ? projectMembers(projectFilterId) : null;
    forceGraph.setFilter(visibleTypes(), allowed);
  }

  function updateLibraryActive() {
    const body = $('library-body');
    if (!body) return;
    const prev = body.querySelector('.lib-node.active');
    if (prev) prev.classList.remove('active');
    if (!selectedNodeId) return;
    for (const el of body.querySelectorAll('.lib-node')) {
      if (el.dataset.id === selectedNodeId) { el.classList.add('active'); break; }
    }
  }

  async function selectNode(id) {
    const reqGraph = selectedGraph;
    selectedNodeId = id;
    if (id) pushRecent(id);
    updateLibraryActive();
    location.hash = id ? '#' + encodeURIComponent(id) : '';
    if (id) {
      try {
        const detail = await api(`/api/node/${encodeURIComponent(id)}`);
        if (selectedNodeId !== id || reqGraph !== selectedGraph) return;
        lastSidebarRev = graphRev;
        renderSidebar(detail);
      } catch {
        if (selectedNodeId !== id || reqGraph !== selectedGraph) return;
        selectedNodeId = null;
        renderSidebar();
      }
    } else {
      lastSidebarRev = null;
      renderSidebar();
    }
    forceGraph.select(id);
  }

  /* ---------- project filter dropdown ---------- */
  function renderProjectFilter() {
    const sel = $('project-filter');
    if (!sel) return;
    const projects = (graphData.nodes || []).filter((n) => n.type === 'project')
      .sort((a, b) => (a.label < b.label ? -1 : a.label > b.label ? 1 : 0));
    const current = sel.value;
    sel.innerHTML = '<option value="">All projects</option>' +
      projects.map((p) => `<option value="${esc(p.id)}">${esc(p.label)}</option>`).join('');
    if (current && projects.some((p) => p.id === current)) sel.value = current;
    if (feedApi) {
      feedApi.refreshProjects();
      feedApi.setProject(projectFilterId);
    }
  }

  /* ---------- library column: nodes grouped by project galaxy ---------- */
  function storedSummary(n, noteCount) {
    if (n.meta && typeof n.meta.desc === 'string' && n.meta.desc.trim()) return n.meta.desc.trim();
    if (n.meta && Object.keys(n.meta).length) {
      const [k, v] = Object.entries(n.meta)[0];
      return `${k}: ${String(v).slice(0, 42)}`;
    }
    const nc = noteCount || n._noteCount || 0;
    if (nc) return `${nc} note${nc === 1 ? '' : 's'} stored`;
    return n.type === 'project' ? 'Galaxy core - no context yet' : 'No stored context yet';
  }

  let libOpenSet = null;
  let libQuery = '';
  let libTimer = null;
  let libEventsBound = false;

  function computeLibraryGroups() {
    const nodes = graphData.nodes || [];
    const edges = graphData.edges || [];
    const eLen = graphData._bin ? graphData._bin.E : edges.length;
    const key = `${graphRev || 0}|${nodes.length}|${eLen}`;
    if (libGroupsCache && libGroupsCache.key === key) return libGroupsCache;

    const noteCount = {};
    if (graphData._bin) {
      for (let i = 0; i < nodes.length; i++) {
        if (nodes[i]._noteCount) noteCount[nodes[i].id] = nodes[i]._noteCount;
      }
    } else {
      for (const n of graphData.notes || []) {
        if (n.parent) noteCount[n.parent] = (noteCount[n.parent] || 0) + 1;
      }
    }

    const projectIds = [];
    const projectSet = new Set();
    for (let i = 0; i < nodes.length; i++) {
      if (nodes[i].type === 'project') { projectIds.push(nodes[i].id); projectSet.add(nodes[i].id); }
    }

    const byProject = new Map(projectIds.map((id) => [id, []]));
    const orphans = [];

    if (graphData._bin) {
      const b = graphData._bin;
      const memberProj = new Int32Array(nodes.length).fill(-1);
      for (let i = 0; i < nodes.length; i++) {
        const pi = nodes[i]._projIdx;
        if (pi >= 0 && pi < nodes.length && nodes[pi].type === 'project') memberProj[i] = pi;
      }
      for (let i = 0; i < b.E; i++) {
        const s = b.edgeSrc[i], t = b.edgeTgt[i];
        if (s >= nodes.length || t >= nodes.length) continue;
        if (nodes[s].type === 'project' && nodes[t].type !== 'project' && memberProj[t] < 0) memberProj[t] = s;
        else if (nodes[t].type === 'project' && nodes[s].type !== 'project' && memberProj[s] < 0) memberProj[s] = t;
      }
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        if (n.type === 'project') continue;
        const pi = memberProj[i];
        if (pi >= 0 && byProject.has(nodes[pi].id)) byProject.get(nodes[pi].id).push(n);
        else orphans.push(n);
      }
    } else {
      const memberOf = new Map();
      for (let i = 0; i < edges.length; i++) {
        const e = edges[i];
        if (projectSet.has(e.source) && !projectSet.has(e.target) && !memberOf.has(e.target)) memberOf.set(e.target, e.source);
        else if (projectSet.has(e.target) && !projectSet.has(e.source) && !memberOf.has(e.source)) memberOf.set(e.source, e.target);
      }
      for (let i = 0; i < nodes.length; i++) {
        const n = nodes[i];
        if (n.type === 'project') continue;
        let p = memberOf.get(n.id);
        if (!p && n.meta && typeof n.meta.project === 'string' && projectSet.has(n.meta.project)) p = n.meta.project;
        (p && byProject.has(p) ? byProject.get(p) : orphans).push(n);
      }
    }

    const groups = projectIds
      .map((pid) => ({ node: nodeById.get(pid) || nodes.find((n) => n.id === pid), members: byProject.get(pid) }))
      .filter((g) => g.node);
    if (orphans.length) groups.push({ node: null, members: orphans });
    libGroupsCache = { key, groups, noteCount };
    return libGroupsCache;
  }

  function renderLibrary() {
    const lib = $('library');
    if (lib && lib.classList.contains('collapsed')) {
      libraryDirty = true;
      return;
    }
    libraryDirty = false;

    const body = $('library-body');
    if (!body) return;
    if (!libEventsBound) {
      libEventsBound = true;
      const onActivate = (el) => {
        const nodeEl = el.closest('.lib-node');
        if (nodeEl && body.contains(nodeEl)) { selectNode(nodeEl.dataset.id); return; }
        const headEl = el.closest('.lib-head');
        if (headEl && body.contains(headEl)) {
          const gid = headEl.dataset.gid;
          if (libOpenSet === null) {
            libOpenSet = new Set();
            body.querySelectorAll('.lib-head').forEach((x) => libOpenSet.add(x.dataset.gid));
          }
          if (libOpenSet.has(gid)) libOpenSet.delete(gid); else libOpenSet.add(gid);
          renderLibrary();
        }
      };
      body.addEventListener('click', (e) => onActivate(e.target));
      body.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          const nodeEl = e.target.closest('.lib-node');
          if (nodeEl && body.contains(nodeEl)) { e.preventDefault(); selectNode(nodeEl.dataset.id); }
        }
      });
    }
    const q = libQuery.toLowerCase();
    const nodes = graphData.nodes || [];
    const { groups, noteCount } = computeLibraryGroups();
    const matches = (n) => {
      if (!q) return true;
      if (n._search && n._search.includes(q)) return true;
      return storedSummary(n, noteCount[n.id] || 0).toLowerCase().includes(q);
    };
    const row = (n) => {
      const nc = noteCount[n.id] || 0;
      return `<div class="lib-node${selectedNodeId === n.id ? ' active' : ''}" data-id="${esc(n.id)}" tabindex="0" role="button">
        <span class="swatch" style="background:${TYPE_COLORS[n.type] || '#8b949e'}"></span>
        <span class="lib-txt"><span class="lib-label">${esc(n.label)}</span><span class="lib-sub">${esc(storedSummary(n, nc))}</span></span>
      </div>`;
    };
    const CAP = q ? 400 : 1200;
    let emitted = 0;
    let totalMatches = 0;
    body.innerHTML = groups.map((g) => {
      const members = q ? g.members.filter(matches) : g.members;
      const inGroup = g.node && (!q || matches(g.node));
      if (!members.length && !inGroup) return '';
      totalMatches += members.length + (inGroup ? 1 : 0);
      const gidRaw = g.node ? g.node.id : '__orphans';
      const open = libOpenSet ? libOpenSet.has(gidRaw) : true;
      let inner = '';
      let hidden = 0;
      if (open) {
        const room = Math.max(0, CAP - emitted);
        const shown = members.slice(0, room);
        emitted += shown.length;
        hidden = members.length - shown.length;
        inner = (inGroup ? row(g.node) : '') + shown.map(row).join('') +
          (hidden > 0 ? `<div class="lib-more">+${hidden} more - use the filter to narrow</div>` : '');
      }
      const id = esc(gidRaw);
      const dot = g.node ? `<span class="swatch" style="background:${TYPE_COLORS.project}"></span>` : '<span class="swatch" style="background:#8b949e"></span>';
      const label = g.node ? esc(g.node.label) : 'Unassigned stars';
      const sub = g.node ? storedSummary(g.node, noteCount[g.node.id] || 0) : '';
      return `<div class="lib-group${open ? ' open' : ''}">
        <div class="lib-head" data-gid="${id}">
          ${dot}<span class="lib-txt"><span class="lib-label">${label}</span>${sub ? `<span class="lib-sub">${esc(sub)}</span>` : ''}</span>
          <span class="lib-count">${members.length + (g.node && 1 || 0)}</span><span class="lib-caret">${open ? '&#9662;' : '&#9656;'}</span>
        </div>
        ${inner}
      </div>`;
    }).join('') || `<p class="lib-empty">${nodes.length && totalMatches === 0 ? 'No matches' : 'No nodes yet'}</p>`;
  }

  /* ---------- recents trail ---------- */
  function renderRecents() {
    const box = $('recents');
    const chips = recents
      .map((id) => {
        const n = nodeById.get(id) || graphData.nodes.find((x) => x.id === id);
        return n ? `<span class="chip-mini" data-id="${esc(id)}" tabindex="0" role="button">${esc(n.label)}</span>` : null;
      })
      .filter(Boolean);
    box.innerHTML = chips.join('');
    box.classList.toggle('hidden', chips.length === 0);
    box.querySelectorAll('.chip-mini').forEach((el) => bindRow(el, () => selectNode(el.dataset.id)));
  }

  function pushRecent(id) {
    recents = [id, ...recents.filter((x) => x !== id)].slice(0, 7);
    try { localStorage.setItem('memhub-recents', JSON.stringify(recents)); } catch {}
    renderRecents();
  }

  /* ---------- sidebar ---------- */
  function chip(type) {
    const color = TYPE_COLORS[type] || '#8b929d';
    return `<span class="chip" style="outline-color:${color};color:${color};border:1px solid ${color}">${esc(type)}</span>`;
  }

  function relDate(iso) {
    if (!iso) return '';
    const diff = (Date.now() - new Date(iso).getTime()) / 1000;
    if (diff < 90) return 'just now';
    if (diff < 3600) return Math.round(diff / 60) + 'm ago';
    if (diff < 86400) return Math.round(diff / 3600) + 'h ago';
    return new Date(iso).toLocaleDateString();
  }

  function renderSidebar(detail) {
    const sb = $('sidebar');
    const body = $('sidebar-body');
    if (!selectedNodeId) {
      if (!sidebarPin) {
        sb.classList.remove('open');
        return;
      }
      sb.classList.add('open');
      body.innerHTML = '<section><h3>Pinned panel</h3><p style="color:var(--muted);font-size:12px">Click a node to inspect it. Double-click to focus its neighborhood.</p></section>';
      return;
    }
    sb.classList.add('open');
    if (!detail) return;
    body.dataset.id = detail.node.id;
    const { node, edges, neighbors, notes } = detail;
    const metaRows = Object.entries(node.meta || {})
      .map(([k, v]) => `<tr><td>${esc(k)}</td><td>${esc(String(v))}</td></tr>`)
      .join('');
    const nbRows = (neighbors || [])
      .map((n) => `<div class="row" data-id="${esc(n.id)}"><span class="swatch" style="width:8px;height:8px;border-radius:50%;background:${TYPE_COLORS[n.type] || '#8b929d'}"></span><span class="label">${esc(n.label)}</span><span class="nb-val">bond ${esc(n.value != null ? n.value : 1)}</span><span class="nb-type">${esc(n.type)}</span></div>`)
      .join('') || '<p style="color:var(--muted);font-size:12px">No connections yet.</p>';
    const noteRows = (notes || []).slice().reverse()
      .map((n) => `
        <div class="note">
          <div class="note-text">${esc(n.text)}</div>
          <div class="note-meta">
            <span>${esc(n.model)}</span>
            ${(n.tags || []).map((t) => `<span class="tag">${esc(t)}</span>`).join('')}
            <span>${relDate(n.createdAt)}</span>
            ${graphReadOnly ? '' : `<button class="note-del" data-note="${esc(n.id)}">delete</button>`}
          </div>
        </div>`)
      .join('') || '<p style="color:var(--muted);font-size:12px">No notes attached.</p>';
    let savedModel = '';
    try { savedModel = localStorage.getItem('memhub-model') || ''; } catch {}
    const origin = detail.origin || {};
    const originChips = (origin.models || [])
      .map((m) => `<span class="chip origin">${esc(m.model)}<b>${m.notes}</b></span>`)
      .join('');
    const originSessions = (origin.sessions || [])
      .filter((s) => s.notes > 0)
      .map((s) => `<div class="origin-session"><span class="chip">${esc(s.agent || s.model || s.id)}</span><span class="origin-meta">${relDate(s.startedAt || s.id)} &middot; ${s.notes} note${s.notes === 1 ? '' : 's'}</span></div>`)
      .join('');
    const originSection = (originChips || originSessions)
      ? `<section><h3>Origin</h3>${originChips ? `<div class="origin-models">${originChips}</div>` : ''}${originSessions || ''}</section>` : '';
    body.innerHTML = `
      <section>
        <h2>${esc(node.label)}</h2>
        <div style="margin-bottom:6px">${chip(node.type)}</div>
        <div class="id">${esc(node.id)}</div>
        <div style="color:var(--muted);font-size:11px">updated ${relDate(node.updatedAt)}</div>
      </section>
      ${detail.description ? `<section><h3>Description</h3><p class="node-desc">${esc(detail.description)}</p></section>` : ''}
      ${originSection}
      ${metaRows ? `<section><h3>Meta</h3><table class="meta-table">${metaRows}</table></section>` : ''}
      <section><h3>Connections (${(neighbors || []).length})</h3><div class="nb-list">${nbRows}</div></section>
      <section>
        <h3>Notes (${(notes || []).length})</h3>
        <div class="notes">${noteRows}</div>
        <div class="note-form">
          ${graphReadOnly ? '<div class="readonly-note">All projects is read-only. Switch to a project graph to add notes.</div>' : ''}
          <textarea id="note-text" placeholder="Attach a note to this node..."${graphReadOnly ? ' disabled' : ''}></textarea>
          <input id="note-tags" placeholder="tags, comma, separated"${graphReadOnly ? ' disabled' : ''} />
          <input id="note-model" placeholder="your model / agent name" value="${esc(savedModel)}"${graphReadOnly ? ' disabled' : ''} />
          <button class="btn primary" id="add-note-btn" style="width:100%"${graphReadOnly ? ' disabled' : ''}>Save note</button>
        </div>
      </section>
      <section><button class="btn danger" id="del-node-btn" style="width:100%"${graphReadOnly ? ' disabled' : ''}>Delete node</button></section>`;

    body.querySelectorAll('.nb-list .row').forEach((r) => bindRow(r, () => selectNode(r.dataset.id)));
    body.querySelectorAll('.note-del').forEach((b) =>
      b.addEventListener('click', async () => {
        if (graphReadOnly) return toast('All projects is read-only', true);
        await api(`/api/notes/${encodeURIComponent(b.dataset.note)}`, { method: 'DELETE' });
        toast('Note deleted');
        selectNode(selectedNodeId);
      }));
    $('add-note-btn').addEventListener('click', async () => {
      if (graphReadOnly) return toast('All projects is read-only', true);
      const text = $('note-text').value.trim();
      if (!text) return toast('Note text is empty', true);
      const model = $('note-model').value.trim() || 'unknown';
      try { localStorage.setItem('memhub-model', model); } catch {}
      await api('/api/notes', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          text,
          parent: selectedNodeId,
          tags: $('note-tags').value.split(',').map((t) => t.trim()).filter(Boolean),
          model,
        }),
      });
      toast('Note saved');
      selectNode(selectedNodeId);
    });
    $('del-node-btn').addEventListener('click', async () => {
      if (graphReadOnly) return toast('All projects is read-only', true);
      if (!confirm(`Delete node "${node.label}" and its ${edges.length} connections? Notes are kept.`)) return;
      await api(`/api/node/${encodeURIComponent(selectedNodeId)}`, { method: 'DELETE' });
      toast('Node deleted');
      loadGraph();
      selectNode(null);
    });
  }

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }

  /* ---------- search ---------- */
  let searchTimer = null;
  function onSearchInput() {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(async () => {
      const reqGraph = selectedGraph;
      const q = $('search-input').value.trim();
      const box = $('search-results');
      if (q.length < 2) { box.classList.add('hidden'); return; }
      const { results } = await api(`/api/search?q=${encodeURIComponent(q)}&limit=10`);
      if (reqGraph !== selectedGraph) return;
      box.innerHTML = results.length
        ? results.map((r) => `<div class="row" data-id="${esc(r.id)}"><span>${esc(r.label)}</span><span style="font-size:10px;color:var(--muted)">${esc(r.type)}</span><span class="score">${r.score}</span></div>`).join('')
        : '<div class="row" style="color:var(--muted)">No matches</div>';
      box.classList.remove('hidden');
      box.querySelectorAll('.row[data-id]').forEach((r) =>
        bindRow(r, () => { box.classList.add('hidden'); selectNode(r.dataset.id); }));
    }, 250);
  }

  /* ---------- modals ---------- */
  function openModal(html, wide) {
    const ov = $('modal-overlay');
    ov.innerHTML = `<div class="modal${wide ? ' modal-wide' : ''}" role="dialog" aria-modal="true">${html}</div>`;
    ov.classList.remove('hidden');
    return ov.querySelector('.modal');
  }
  function closeModal() {
    const ov = $('modal-overlay');
    ov.classList.add('hidden');
    ov.innerHTML = '';
  }

  function modalMetaParsed(raw) {
    const meta = {};
    for (const part of raw.split(',')) {
      const kv = part.split('=');
      if (kv.length >= 2 && kv[0].trim()) meta[kv[0].trim()] = kv.slice(1).join('=').trim();
    }
    return meta;
  }

  function modalAddNode() {
    if (graphReadOnly) return toast('All projects is read-only', true);
    const m = openModal(`
      <h2>Create node</h2>
      <div class="field"><label>Type</label>
        <select id="m-type">${TYPES.map((t) => `<option value="${t}">${t}</option>`).join('')}</select></div>
      <div class="field"><label>Label</label><input id="m-label" placeholder="e.g. auth-service decision" /></div>
      <div class="field"><label>Meta (key=value, comma separated)</label><input id="m-meta" placeholder="status=planned, owner=allen" /></div>
      <div class="modal-actions">
        <button class="btn" id="m-cancel">Cancel</button>
        <button class="btn primary" id="m-save">Create</button>
      </div>`);
    m.querySelector('#m-cancel').addEventListener('click', closeModal);
    m.querySelector('#m-label').focus();
    m.querySelector('#m-save').addEventListener('click', async () => {
      const label = m.querySelector('#m-label').value.trim();
      if (!label) return toast('Label required', true);
      const node = (await api('/api/node', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          type: m.querySelector('#m-type').value,
          label,
          meta: modalMetaParsed(m.querySelector('#m-meta').value),
        }),
      })).node;
      closeModal();
      toast(`Node created: ${node.id}`);
      await loadGraph();
      selectNode(node.id);
    });
  }

  async function modalDashboard() {
    const t = await api('/api/tokens');
    const summary = extractTokenSummary(t);
    const { all, recall, terminal, bySource, byGraph } = summary;
    const total = all.saved + all.used;
    const pct = total > 0 ? Math.round((all.saved / total) * 100) : 0;

    const boxes = [
      ['Global Tokens Saved', fmtTok(all.saved)],
      ['Tokens Used', fmtTok(all.used)],
      ['Total Calls', String(all.calls)],
      ['Saved %', pct + '%'],
      ['Recall Saved', fmtTok(recall.saved)],
      ['Terminal Saved', fmtTok(terminal.saved)],
    ].map(([lbl, n]) => `<div class="stat-box"><div class="num">${esc(n)}</div><div class="lbl">${lbl}</div></div>`).join('');

    const svbar = (used, saved) => {
      const tot = used + saved;
      const s = tot > 0 ? Math.round((saved / tot) * 100) : 0;
      return `<div class="svbar" title="${s}% saved"><div class="saved" style="width:${s}%"></div><div class="spent" style="width:${100 - s}%"></div></div>`;
    };
    const fmtPct = (used, saved) => {
      const tot = used + saved;
      return tot > 0 ? Math.round((saved / tot) * 100) + '%' : '\u2014';
    };

    const sourceItems = bySource.length
      ? bySource
      : [
          { key: 'recall', ...recall },
          { key: 'terminal', ...terminal },
        ];
    const sourceLabel = (k) => {
      const low = String(k).toLowerCase();
      if (low.includes('recall') || low === 'graph' || low === 'knowledgegraph') return 'Knowledge Graph Recall';
      if (low.includes('term') || low.includes('compact')) return 'Terminal Compaction';
      return k;
    };
    const sourceCards = `
      <div class="dash-section-title">Savings by Source</div>
      <div class="token-source-grid">
        ${sourceItems.map((s) => `
          <div class="token-source-card">
            <div class="token-source-head">
              <span class="token-source-name">${esc(sourceLabel(s.key))}</span>
              <span class="token-source-pct">${fmtTok(s.saved)} saved (${fmtPct(s.used, s.saved)})</span>
            </div>
            <div class="token-source-meta">${s.calls} calls &middot; ${fmtTok(s.used)} used</div>
            ${svbar(s.used, s.saved)}
          </div>`).join('')}
      </div>`;

    const graphSection = byGraph.length ? `
      <div class="dash-section-title">Savings by Project / Graph</div>
      <table class="data">
        <thead><tr><th>Project / Graph</th><th class="num">calls</th><th class="num">recall saved</th><th class="num">terminal saved</th><th class="num">total saved</th><th class="num">used</th><th class="num">saved %</th></tr></thead>
        <tbody>
          ${byGraph.map((g) => `
            <tr>
              <td>${esc(g.name)}</td>
              <td class="num">${g.calls}</td>
              <td class="num">${fmtTok(g.recallSaved)}</td>
              <td class="num">${fmtTok(g.terminalSaved)}</td>
              <td class="num"><b>${fmtTok(g.saved)}</b></td>
              <td class="num">${fmtTok(g.used)}</td>
              <td class="num">${fmtPct(g.used, g.saved)}</td>
            </tr>`).join('')}
        </tbody>
      </table>` : '';

    const byAgent = t.agents && Object.keys(t.agents).length
      ? Object.entries(t.agents)
      : [['unlabeled', { calls: all.calls, used: all.used, saved: all.saved, sessions: Object.keys(t.sessions || {}).length }]];
    byAgent.sort((a, b) => b[1].saved - a[1].saved || (a[0] < b[0] ? -1 : 1));
    const sessionsByAgent = {};
    for (const [id, v] of Object.entries(t.sessions || {})) {
      const a = v.agent || 'unlabeled';
      (sessionsByAgent[a] || (sessionsByAgent[a] = [])).push([id, v]);
    }
    const mine = sessionKey();
    const groups = byAgent.map(([ag, a]) => {
      const sess = (sessionsByAgent[ag] || []).sort((x, y) => y[1].saved - x[1].saved || (x[0] < y[0] ? -1 : 1));
      const rows = sess
        .map(([k, v]) => `<tr${k === mine ? ' class="clickable"' : ''}><td>${esc(k)}${k === mine ? ' (this tab)' : ''}</td><td class="num">${v.calls}</td><td class="num">${fmtTok(v.used)}</td><td class="num">${fmtTok(v.saved)}</td><td class="num">${fmtPct(v.used, v.saved)}</td><td>${relDate(v.lastAt)}</td></tr>`)
        .join('') || '<tr><td colspan="6" style="color:var(--muted)">no calls recorded</td></tr>';
      return `<div class="agent-group">
        <div class="agent-head"><span class="agent-name">${esc(ag)}</span><span class="agent-tot">${a.sessions} session${a.sessions === 1 ? '' : 's'} &middot; ${a.calls} calls &middot; ${fmtTok(a.used)} spent &middot; <b>${fmtTok(a.saved)} saved (${fmtPct(a.used, a.saved)})</b></span></div>
        ${svbar(a.used, a.saved)}
        <table class="data"><thead><tr><th>Session</th><th class="num">calls</th><th class="num">used</th><th class="num">saved</th><th class="num">saved %</th><th>last use</th></tr></thead><tbody>${rows}</tbody></table>
      </div>`;
    }).join('');

    openModal(`
      <h2>Global Token Savings Dashboard</h2>
      <div class="stats-grid">${boxes}</div>
      ${svbar(all.used, all.saved)}
      <p style="font-size:12px;color:var(--muted);margin:6px 0 12px">Aggregated token savings across Knowledge Graph Recall and Terminal Compaction across all projects (${Object.keys(t.agents || {}).length} agents &middot; ${Object.keys(t.sessions || {}).length} sessions).</p>
      ${sourceCards}
      ${graphSection}
      <div class="dash-section-title">By Agent &amp; Session</div>
      ${groups}`, true);
  }

  async function modalStats() {
    const s = await api('/api/stats');
    const boxes = [['nodes', s.nodes], ['edges', s.edges], ['notes', s.notes]]
      .map(([lbl, n]) => `<div class="stat-box"><div class="num">${n}</div><div class="lbl">${lbl}</div></div>`).join('');
    const byType = Object.entries(s.byType || {}).map(([t, n]) => `<span>${esc(t)}: <b>${n}</b></span>`).join(' &nbsp; ');
    const rows = (s.topConnected || [])
      .map((r) => `<tr class="clickable" data-id="${esc(r.id)}"><td>${esc(r.label)}</td><td>${esc(r.type)}</td><td>${r.degree}</td></tr>`).join('');
    const m = openModal(`
      <h2>Graph statistics</h2>
      <div class="stats-grid">${boxes}</div>
      <div style="margin-bottom:14px;font-size:12px;color:var(--muted)">${byType}</div>
      <table class="data"><thead><tr><th>Most connected</th><th>type</th><th>degree</th></tr></thead><tbody>${rows}</tbody></table>`);
    m.querySelectorAll('tr.clickable').forEach((r) =>
      bindRow(r, () => { closeModal(); selectNode(r.dataset.id); }));
  }

  async function modalLog() {
    const { log } = await api('/api/log?limit=50');
    const rows = log.slice().reverse()
      .map((l) => `<div class="row"><span class="ts">${new Date(l.ts).toLocaleTimeString()}</span><span class="action">${esc(l.action)}</span><span class="detail">${esc(l.detail || '')}</span></div>`)
      .join('') || '<p style="color:var(--muted);font-size:12px">No activity yet.</p>';
    openModal(`<h2>Activity log</h2><div class="log-list">${rows}</div>`);
  }

  function updateLiveHud(nCount, eCount, addedCount) {
    const el = $('live-status');
    if (!el) return;
    el.textContent = nCount + ' nodes \u00b7 ' + eCount + ' links';
    if (addedCount > 0) {
      el.classList.add('pulse');
      clearTimeout(el._pt);
      el._pt = setTimeout(() => el.classList.remove('pulse'), 1800);
    }
  }

  function applyViewMode(mode) {
    viewMode = mode === '2d' ? '2d' : '3d';
    try { localStorage.setItem('memhub-view-mode', viewMode); } catch {}
    const is2d = viewMode === '2d';
    const el3d = $('graph-3d'), el2d = $('graph-2d'), camGroup = $('cam-mode-group');
    if (el3d) el3d.classList.toggle('hidden', is2d);
    if (el2d) el2d.classList.toggle('hidden', !is2d);
    if (camGroup) camGroup.classList.toggle('hidden', is2d);
    const b3 = $('view-3d-btn'), b2 = $('view-2d-btn');
    if (b3) b3.classList.toggle('active', !is2d);
    if (b2) b2.classList.toggle('active', is2d);
    if (graph3d && graph3d.setActive) graph3d.setActive(!is2d);
    if (graph2d && graph2d.setActive) graph2d.setActive(is2d);
  }

  function applyCamMode(mode) {
    camMode = mode === 'overview' ? 'overview' : 'center';
    try { localStorage.setItem('memhub-cam-mode', camMode); } catch {}
    const bc = $('cam-center-btn'), bo = $('cam-overview-btn');
    if (bc) bc.classList.toggle('active', camMode === 'center');
    if (bo) bo.classList.toggle('active', camMode === 'overview');
    if (graph3d && graph3d.setCameraMode) graph3d.setCameraMode(camMode);
  }

  /* ---------- live agent feed (MCP / CLI activity) ---------- */
  function graphNeighbors(id) {
    const out = [];
    const g = graphData;
    if (g._bin) {
      const idx = g.nodes.findIndex((n) => n.id === id);
      if (idx < 0) return out;
      const b = g._bin;
      for (let i = 0; i < b.E && out.length < 12; i++) {
        const s = b.edgeSrc[i], t = b.edgeTgt[i];
        if (s === idx) out.push(g.nodes[t].id);
        else if (t === idx) out.push(g.nodes[s].id);
      }
    } else {
      for (const e of g.edges || []) {
        if (e.source === id) out.push(e.target);
        else if (e.target === id) out.push(e.source);
        if (out.length >= 12) break;
      }
    }
    return [...new Set(out)].filter((x) => nodeById.has(x));
  }

  function replayPathPulse(api) {
    const allowed = projectFilterId ? projectMembers(projectFilterId) : null;
    const inScope = (id) => !allowed || allowed.has(id);
    const nodes = (graphData.nodes || []).filter((n) => inScope(n.id));
    if (nodes.length < 2) return;
    const startId = selectedNodeId && inScope(selectedNodeId) && nodeById.has(selectedNodeId) ? selectedNodeId : nodes[0].id;
    const path = [startId];
    for (let step = 0; step < 5; step++) {
      const next = graphNeighbors(path[path.length - 1]).find((id) => !path.includes(id) && inScope(id));
      if (!next) break;
      path.push(next);
    }
    if (path.length < 2) return;
    const edges = path.slice(1).map((id, i) => [path[i], id]);
    const label = (id) => (nodeById.get(id) || {}).label || id;
    const ev = {
      ts: new Date().toISOString(), agent: 'preview', tool: 'memhub_path',
      summary: `${label(path[0])} → ${label(path[path.length - 1])}`,
      nodes: path, edges, ok: true,
    };
    api.push(ev);
    api.fire(ev);
  }

  function initFeed() {
    if (!window.MemHubFeed) return;
    const allowedNow = () => (projectFilterId ? projectMembers(projectFilterId) : null);
    feedApi = MemHubFeed.create({
      interval: 900,
      getProjects: () => (graphData.nodes || []).filter((n) => n.type === 'project')
        .map((p) => ({ id: p.id, label: p.label || p.id }))
        .sort((a, b) => (a.label < b.label ? -1 : a.label > b.label ? 1 : 0)),
      onProject: (id) => {
        projectFilterId = id || '';
        const pf = $('project-filter');
        if (pf) pf.value = projectFilterId;
        applyGraphFilter();
      },
      onEditProject: (id) => { if (nodeById.has(id)) selectNode(id); },
      inProject: (id) => { const a = allowedNow(); return !a || a.has(id); },
      onPulse: (ev, hue, color) => {
        const allowed = allowedNow();
        const nodes = (ev.nodes || []).filter((id) => !allowed || allowed.has(id));
        const edges = (ev.edges || []).filter((p) => Array.isArray(p) && p.length >= 2 && (!allowed || (allowed.has(p[0]) && allowed.has(p[1]))));
        if (!nodes.length && !edges.length) return;
        if (forceGraph && forceGraph.pulsePath) forceGraph.pulsePath(nodes, edges, color);
      },
      onPick: (ev) => {
        const allowed = allowedNow();
        const first = (ev.nodes || []).find((id) => nodeById.has(id) && (!allowed || allowed.has(id)));
        if (first) selectNode(first);
      },
      onPreview: replayPathPulse,
      onSavings: () => pollTokens(),
    });
  }

  /* ---------- init ---------- */
  function init() {
    pollTokens();
    const handlers = {
      onSelect: (node) => selectNode(node ? node.id : null),
      onFocus: async (node) => {
        const r = await api(`/api/query/${encodeURIComponent(node.id)}?hops=2`);
        forceGraph.focusNeighborhood(r.subgraph, node.id);
        selectNode(node.id);
      },
      onLodChange: (label) => {
        const el = $('lod-badge');
        if (el && label) el.textContent = label;
      },
    };
    graph3d = new window.ForceGraph($('graph-3d'), handlers);
    if (graph3d.setCameraMode) graph3d._cameraMode = camMode;
    graph2d = window.Graph2D ? new window.Graph2D($('graph-2d'), handlers) : null;
    const views = () => (graph2d ? [graph3d, graph2d] : [graph3d]);
    forceGraph = {
      setGraph: (k) => views().forEach((v) => v.setGraph(k)),
      setData: (d) => views().forEach((v) => v.setData(d)),
      setServerLayout: (l) => views().forEach((v) => v.setServerLayout(l)),
      setFilter: (t, a) => views().forEach((v) => v.setFilter(t, a)),
      select: (id) => views().forEach((v) => v.select(id)),
      focusNeighborhood: (sg, cid) => views().forEach((v) => v.focusNeighborhood(sg, cid)),
      reset: () => views().forEach((v) => v.reset()),
      resume: () => { const cur = viewMode === '2d' && graph2d ? graph2d : graph3d; if (cur) cur.resume(); },
      notifyAdded: (nIds, eIds) => views().forEach((v) => { if (v.notifyAdded) v.notifyAdded(nIds, eIds); }),
      recenter: () => { const cur = viewMode === '2d' && graph2d ? graph2d : graph3d; if (cur && cur.recenter) cur.recenter(); },
      pulsePath: (nodeIds, edges, color) => views().forEach((v) => { if (v.pulsePath) v.pulsePath(nodeIds, edges, color); }),
    };

    const b3 = $('view-3d-btn'), b2 = $('view-2d-btn');
    if (b3) b3.addEventListener('click', () => applyViewMode('3d'));
    if (b2) b2.addEventListener('click', () => applyViewMode('2d'));
    const bc = $('cam-center-btn'), bo = $('cam-overview-btn'), br = $('recenter-btn');
    if (bc) bc.addEventListener('click', () => applyCamMode('center'));
    if (bo) bo.addEventListener('click', () => applyCamMode('overview'));
    if (br) br.addEventListener('click', () => forceGraph.recenter());
    applyViewMode(viewMode);
    if (bc) bc.classList.toggle('active', camMode === 'center');
    if (bo) bo.classList.toggle('active', camMode === 'overview');

    $('type-filters').innerHTML = TYPES.map((t) =>
      `<label><input type="checkbox" value="${t}" checked /><span style="color:${TYPE_COLORS[t]}">${t}</span></label>`).join('');
    $('type-filters').addEventListener('change', () => applyGraphFilter());
    const pf = $('project-filter');
    if (pf) pf.addEventListener('change', () => {
      projectFilterId = pf.value;
      applyGraphFilter();
      if (feedApi) feedApi.setProject(projectFilterId);
    });

    const searchWrap = $('search-wrap');
    const menuPopup = $('menu-popup');
    const toggleSearchPop = (force) => {
      if (!searchWrap) return;
      const open = force !== undefined ? force : searchWrap.classList.contains('hidden');
      searchWrap.classList.toggle('hidden', !open);
      if (open && menuPopup) menuPopup.classList.add('hidden');
      if (open) { const inp = $('search-input'); if (inp) { inp.focus(); inp.select(); } }
    };
    const toggleMenuPop = (force) => {
      if (!menuPopup) return;
      const open = force !== undefined ? force : menuPopup.classList.contains('hidden');
      menuPopup.classList.toggle('hidden', !open);
      if (open && searchWrap) searchWrap.classList.add('hidden');
    };
    const spb = $('search-pop-btn');
    if (spb) spb.addEventListener('click', (e) => { e.stopPropagation(); toggleSearchPop(); });
    const mpb = $('menu-pop-btn');
    if (mpb) mpb.addEventListener('click', (e) => { e.stopPropagation(); toggleMenuPop(); });
    const tb = $('token-bar');
    if (tb) bindRow(tb, () => { toggleMenuPop(false); modalDashboard(); });

    const setLibraryCollapsed = (gone) => {
      $('library-collapse').textContent = gone ? '\u00AB' : '\u00BB';
      try { localStorage.setItem('memhub-library', gone ? 'hidden' : 'open'); } catch {}
      if (!gone && libraryDirty) renderLibrary();
    };
    const lob = $('library-open-btn');
    if (lob) lob.addEventListener('click', () => {
      const lib = $('library');
      const gone = lib.classList.toggle('collapsed');
      setLibraryCollapsed(gone);
    });

    $('search-input').addEventListener('input', onSearchInput);
    $('search-input').addEventListener('keydown', (e) => {
      if (e.key === 'Escape') { e.target.value = ''; $('search-results').classList.add('hidden'); toggleSearchPop(false); }
    });
    document.addEventListener('click', (e) => {
      const sw = $('search-wrap');
      const mp = $('menu-popup');
      if (sw && !sw.contains(e.target) && e.target !== $('search-pop-btn')) {
        $('search-results').classList.add('hidden');
        sw.classList.add('hidden');
      }
      if (mp && !mp.contains(e.target) && e.target !== $('menu-pop-btn')) {
        mp.classList.add('hidden');
      }
    });

    $('add-node-btn').addEventListener('click', modalAddNode);
    $('dashboard-btn').addEventListener('click', () => { toggleMenuPop(false); modalDashboard(); });
    $('modal-overlay').addEventListener('click', (e) => { if (e.target === $('modal-overlay')) closeModal(); });
    $('graph-select').addEventListener('change', (e) => { switchGraph(e.target.value); });
    $('library-search').addEventListener('input', (e) => {
      libQuery = e.target.value.trim();
      clearTimeout(libTimer);
      libTimer = setTimeout(renderLibrary, 120);
    });
    $('library-collapse').addEventListener('click', () => {
      const lib = $('library');
      const gone = lib.classList.toggle('collapsed');
      setLibraryCollapsed(gone);
    });
    try {
      if (localStorage.getItem('memhub-library') === 'hidden') {
        $('library').classList.add('collapsed');
        $('library-collapse').textContent = '\u00AB';
      }
    } catch {}
    $('stats-btn').addEventListener('click', () => { toggleMenuPop(false); modalStats(); });
    $('log-btn').addEventListener('click', () => { toggleMenuPop(false); modalLog(); });
    initFeed();
    $('backup-btn').addEventListener('click', async () => {
      if (graphReadOnly) return toast('All projects is read-only', true);
      const r = await api('/api/backup', { method: 'POST' });
      toast(`Backup written: ${r.file}`);
    });
    $('sidebar-toggle').addEventListener('click', () => {
      sidebarPin = !sidebarPin;
      $('sidebar-toggle').title = sidebarPin ? 'Unpin panel' : 'Pin panel open';
      renderSidebar();
    });
    $('sidebar-close').addEventListener('click', () => selectNode(null));

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        const hadModal = !$('modal-overlay').classList.contains('hidden');
        closeModal();
        if (!hadModal) selectNode(null);
      }
      const ae = document.activeElement;
      if (e.key === '/' && !(ae && /INPUT|TEXTAREA|SELECT/.test(ae.tagName))) {
        e.preventDefault();
        toggleSearchPop(true);
      }
      if (!(ae && /INPUT|TEXTAREA|SELECT/.test(ae.tagName)) && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (e.key === 'v' || e.key === 'V') applyViewMode(viewMode === '3d' ? '2d' : '3d');
        else if (e.key === 'c' || e.key === 'C') forceGraph.recenter();
      }
    });

    loadGraphs().then(() => {
      pollHealth();
      setInterval(pollHealth, 15000);
      loadLayout().catch(() => {}).then(() => loadGraph()).then(() => {
        renderRecents();
        const hid = location.hash.slice(1);
        if (hid) selectNode(decodeURIComponent(hid));
      }).catch(() => {
        setTimeout(() => loadGraph(true).catch(() => {}), 2000);
      });
      setInterval(() => { if (!document.hidden) loadLayout(); }, 30000);
      setInterval(() => { if (!document.hidden) pollTokens(); }, 2000);
    });

    document.addEventListener('visibilitychange', () => {
      if (document.hidden) return;
      pollHealth();
      pollTokens();
      loadLayout();
      if (forceGraph) forceGraph.resume();
      loadGraph(true).catch(() => {});
    });

    let pollSidebarInFlight = false;
    setInterval(async () => {
      if (document.hidden || pollSidebarInFlight) return;
      pollSidebarInFlight = true;
      try {
        await loadGraph(true);
        const id = selectedNodeId;
        if (!id) return;
        if (graphRev != null && graphRev === lastSidebarRev) return;
        const sidebar = $('sidebar');
        if (!sidebar.classList.contains('open')) return;
        if (sidebar.contains(document.activeElement)) return;
        const ta = $('note-text');
        if (ta && ta.value.trim()) return;
        const res = await fetch(apiUrl(`/api/node/${encodeURIComponent(id)}`));
        if (!res.ok) return;
        const detail = await res.json();
        if (selectedNodeId !== id) return;
        lastSidebarRev = graphRev;
        renderSidebar(detail);
      } catch {
        // ignore transient poll failures
      } finally {
        pollSidebarInFlight = false;
      }
    }, 2500);
  }

  let lastSaveError = null; // toast a disk-save failure once, not every poll
  async function pollHealth() {
    if (document.hidden || healthInFlight) return;
    healthInFlight = true;
    try {
      const res = await fetch(apiUrl('/api/health'));
      const h = res.ok ? await res.json().catch(() => ({})) : {};
      const saveErr = h.saveError || null;
      $('conn-dot').className = saveErr ? 'dot off' : 'dot on';
      $('conn-dot').title = saveErr ? `connected, but not saving to disk: ${saveErr}` : 'connected';
      if (saveErr && saveErr !== lastSaveError) toast(`Not saving to disk: ${saveErr}`, true);
      lastSaveError = saveErr;
    } catch {
      $('conn-dot').className = 'dot off';
      $('conn-dot').title = 'offline';
    } finally {
      healthInFlight = false;
    }
  }

  function sessionKey() {
    let k = null;
    try {
      k = sessionStorage.getItem('memhub-session');
      if (!k) {
        k = 'web:' + Math.random().toString(36).slice(2, 10);
        sessionStorage.setItem('memhub-session', k);
      }
    } catch { k = 'web:ephemeral'; }
    return k;
  }

  function fmtTok(n) {
    if (!Number.isFinite(n) || n <= 0) return '0';
    if (n < 1000) return String(Math.round(n));
    if (n < 1000000) return (n / 1000).toFixed(1).replace(/\.0$/, '') + 'k';
    return (n / 1000000).toFixed(2).replace(/\.?0+$/, '') + 'M';
  }

  let tokShown = -1;
  let tokAnim = 0;
  async function pollTokens() {
    if (document.hidden || tokensInFlight) return;
    tokensInFlight = true;
    try {
      const r = await fetch(apiUrl('/api/tokens'));
      if (!r.ok) return;
      const t = await r.json();
      const key = sessionKey();
      const mine = (t.sessions && t.sessions[key]) || { calls: 0, used: 0, saved: 0 };
      const { all, recall, terminal } = extractTokenSummary(t);
      const sessions = Object.keys((t && t.sessions) || {}).length - (mine.calls ? 1 : 0);
      const total = all.saved + all.used;
      const pct = total > 0 ? Math.round((all.saved / total) * 100) : 0;

      $('token-bar-fill').style.width = pct + '%';
      const label = (s) => (total > 0 ? fmtTok(s) + ' tok saved (' + pct + '%)' : '0 tok saved');
      const from = tokShown;
      if (all.saved !== tokShown) {
        tokShown = all.saved;
        cancelAnimationFrame(tokAnim);
        if (from < 0 || all.saved <= from) {
          $('token-bar-label').textContent = label(all.saved);
        } else {
          const bar = $('token-bar');
          if (bar) {
            bar.classList.remove('bump');
            void bar.offsetWidth;
            bar.classList.add('bump');
          }
          let finished = false;
          const t0 = performance.now();
          const step = (now) => {
            const k = Math.min(1, (now - t0) / 450);
            $('token-bar-label').textContent = label(Math.round(from + (all.saved - from) * (1 - Math.pow(1 - k, 3))));
            if (k < 1) tokAnim = requestAnimationFrame(step);
            else finished = true;
          };
          tokAnim = requestAnimationFrame(step);
          setTimeout(() => { if (!finished) { cancelAnimationFrame(tokAnim); $('token-bar-label').textContent = label(all.saved); } }, 600);
        }
      }

      const tips = Object.entries(t.sessions || {})
        .sort((a, b) => b[1].saved - a[1].saved)
        .slice(0, 5)
        .map(([k, v]) => `${k}: ${fmtTok(v.saved)} saved / ${fmtTok(v.used)} spent (${v.calls} calls)`);
      $('token-bar').title =
        `Global Token Savings: ${fmtTok(all.saved)} saved / ${fmtTok(all.used)} used (${pct}%, ${all.calls} calls)\n` +
        `Recall: ${fmtTok(recall.saved)} saved (${recall.calls} calls) \u00b7 Terminal: ${fmtTok(terminal.saved)} saved (${terminal.calls} calls)\n` +
        (tips.length ? tips.join('\n') : 'no savings recorded yet');
      if (sessions > 0) $('token-bar-label').dataset.sessions = String(sessions);
      else delete $('token-bar-label').dataset.sessions;
    } catch {
      // server down: bar keeps last value
    } finally {
      tokensInFlight = false;
    }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
