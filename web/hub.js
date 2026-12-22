'use strict';

(async () => {
  const $ = (id) => document.getElementById(id);
  const TYPES = ['project', 'file', 'function', 'concept', 'decision', 'note', 'session'];
  const PALETTE = [
    1.0, 0.71, 0.28,
    0.62, 0.74, 1.0,
    0.74, 0.64, 1.0,
    0.86, 0.56, 1.0,
    1.0, 0.42, 0.38,
    0.5, 0.95, 0.82,
    0.95, 0.93, 0.6,
    0.8, 0.8, 0.86,
    0.82, 0.85, 1.0,
    0.46, 0.38, 0.66,
  ];
  const STRIDE = 9;
  const LABEL_POOL = 24;
  const canvas = $('gl');
  const enc = new TextEncoder();

  const state = {
    graph: '',
    nodes: [],
    labels: [],
    types: [],
    index: new Map(),
    notesBy: new Map(),
    neighbors: null,
    signature: '',
    rev: null,
    mode: 0,
    hover: -1,
    sel: -1,
    full: null,
    projectId: '',
    projectAllowed: null,
  };
  let feedBox = null;
  try { state.graph = localStorage.getItem('memhub.graph') || ''; } catch {}

  const wasmBytes = await (await fetch('/memhub_ui.wasm')).arrayBuffer();
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const X = instance.exports;
  const mem = () => X.memory.buffer;

  const gl = canvas.getContext('webgl2', {
    antialias: false,
    alpha: false,
    depth: false,
    stencil: false,
    premultipliedAlpha: false,
    powerPreference: 'high-performance',
  });
  if (!gl) {
    $('empty').textContent = 'This browser has no WebGL2. Open the Classic view instead.';
    $('empty').classList.remove('hidden');
    return;
  }

  const VS_POINTS = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_a;
layout(location=1) in vec3 a_b;
layout(location=2) in float a_size;
layout(location=3) in float a_seed;
layout(location=4) in float a_kind;
uniform mat4 u_vp;
uniform float u_t;
uniform float u_m;
uniform float u_px;
uniform float u_sel;
uniform float u_hov;
uniform float u_na;
uniform vec3 u_pal[10];
out vec4 v_c;
out float v_hard;
void main() {
  float ph = a_seed * 6.2831853;
  vec3 p = mix(a_a, a_b, u_m);
  float k = a_kind;
  float s = a_size;
  vec3 col = u_pal[int(k + 0.5)];
  float a;
  v_hard = 0.0;
  if (k < 7.5) {
    col = mix(vec3(0.93, 0.94, 1.0), col, 0.3 + 0.7 * u_m);
    a = u_na;
    float id = float(gl_VertexID);
    if (id == u_sel) { col = vec3(1.0, 0.24, 0.2); s *= 2.1; a = 1.0; }
    else if (id == u_hov) { col = mix(col, vec3(1.0, 0.45, 0.4), 0.75); s *= 1.7; a = 1.0; }
    s *= 0.92 + 0.1 * sin(u_t * 1.7 + ph);
    v_hard = 1.0;
  } else if (k < 8.5) {
    p += vec3(sin(u_t * 0.6 + ph), cos(u_t * 0.5 + ph * 1.3), sin(u_t * 0.4 + ph * 0.7)) * 0.003;
    a = (0.6 + 0.4 * sin(u_t * 1.1 + ph * 3.0)) * mix(0.5, 0.36, u_m);
  } else {
    a = 0.032 * u_m;
  }
  gl_Position = u_vp * vec4(p, 1.0);
  float ps = s * u_px / max(gl_Position.w, 0.05);
  gl_PointSize = clamp(ps, 1.0, 180.0);
  a *= clamp(ps, 0.0, 1.0);
  v_c = vec4(col * a, a);
}`;

  const FS_POINTS = `#version 300 es
precision mediump float;
in vec4 v_c;
in float v_hard;
out vec4 o;
void main() {
  vec2 d = gl_PointCoord * 2.0 - 1.0;
  float r = dot(d, d);
  if (r > 1.0) discard;
  float f = mix((1.0 - r) * (1.0 - r), exp(-r * 7.0) + (1.0 - r) * 0.22, v_hard);
  o = v_c * f;
}`;

  const VS_LINES = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_a;
layout(location=1) in vec3 a_b;
uniform mat4 u_vp;
uniform float u_m;
void main() {
  gl_Position = u_vp * vec4(mix(a_a, a_b, u_m), 1.0);
}`;

  const FS_LINES = `#version 300 es
precision mediump float;
uniform vec4 u_c;
out vec4 o;
void main() { o = u_c; }`;

  const VS_PL = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_p;
layout(location=1) in vec4 a_c;
uniform mat4 u_vp;
out vec4 v_c;
void main() {
  gl_Position = u_vp * vec4(a_p, 1.0);
  v_c = a_c;
}`;

  const FS_PL = `#version 300 es
precision mediump float;
in vec4 v_c;
out vec4 o;
void main() { o = vec4(v_c.rgb * v_c.a, v_c.a); }`;

  const VS_PP = `#version 300 es
precision highp float;
layout(location=0) in vec3 a_p;
layout(location=1) in vec4 a_c;
layout(location=2) in float a_sz;
uniform mat4 u_vp;
uniform float u_px;
out vec4 v_c;
void main() {
  gl_Position = u_vp * vec4(a_p, 1.0);
  gl_PointSize = clamp(a_sz * u_px / max(gl_Position.w, 0.05), 3.0, 96.0);
  v_c = a_c;
}`;

  const FS_PP = `#version 300 es
precision mediump float;
in vec4 v_c;
out vec4 o;
void main() {
  vec2 d = gl_PointCoord * 2.0 - 1.0;
  float r = dot(d, d);
  if (r > 1.0) discard;
  float f = exp(-r * 5.0) + (1.0 - r) * 0.35;
  o = vec4(v_c.rgb * v_c.a * f, v_c.a * f);
}`;

  function program(vs, fs) {
    const p = gl.createProgram();
    for (const [type, src] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
      gl.attachShader(p, s);
    }
    gl.linkProgram(p);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
    const u = {};
    const count = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS);
    for (let i = 0; i < count; i++) {
      const name = gl.getActiveUniform(p, i).name.replace('[0]', '');
      u[name] = gl.getUniformLocation(p, name);
    }
    return { p, u };
  }

  const P = program(VS_POINTS, FS_POINTS);
  const L = program(VS_LINES, FS_LINES);
  const PL = program(VS_PL, FS_PL);
  const PP = program(VS_PP, FS_PP);
  gl.useProgram(P.p);
  gl.uniform3fv(P.u.u_pal, new Float32Array(PALETTE));

  const vbo = gl.createBuffer();
  const ebo = gl.createBuffer();
  const sbo = gl.createBuffer();
  const plbo = gl.createBuffer();
  const ppbo = gl.createBuffer();
  function vao(elements) {
    const v = gl.createVertexArray();
    gl.bindVertexArray(v);
    gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
    const sizes = [3, 3, 1, 1, 1];
    let off = 0;
    sizes.forEach((n, i) => {
      gl.enableVertexAttribArray(i);
      gl.vertexAttribPointer(i, n, gl.FLOAT, false, STRIDE * 4, off * 4);
      off += n;
    });
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, elements);
    gl.bindVertexArray(null);
    return v;
  }
  const vaoMain = vao(ebo);
  const vaoSel = vao(sbo);

  const vaoPL = gl.createVertexArray();
  gl.bindVertexArray(vaoPL);
  gl.bindBuffer(gl.ARRAY_BUFFER, plbo);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 28, 0);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 28, 12);
  gl.bindVertexArray(null);

  const vaoPP = gl.createVertexArray();
  gl.bindVertexArray(vaoPP);
  gl.bindBuffer(gl.ARRAY_BUFFER, ppbo);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 32, 0);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 32, 12);
  gl.enableVertexAttribArray(2);
  gl.vertexAttribPointer(2, 1, gl.FLOAT, false, 32, 28);
  gl.bindVertexArray(null);
  gl.disable(gl.DEPTH_TEST);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE);
  gl.clearColor(0.016, 0.016, 0.035, 1);

  const timer = gl.getExtension('EXT_disjoint_timer_query_webgl2');
  let query = null;
  let lastQueryAt = 0;
  let gpuMs = null;

  let points = 0;
  let nodeLines = 0;
  let meshLines = 0;
  let selLines = 0;

  function upload(flags) {
    if (flags & 1) {
      points = X.mh_points();
      gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(mem(), X.mh_verts(), points * STRIDE), gl.STATIC_DRAW);
    }
    if (flags & 2) {
      nodeLines = X.mh_node_lines();
      meshLines = X.mh_mesh_lines();
      gl.bindVertexArray(null);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ebo);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint32Array(mem(), X.mh_lines(), nodeLines + meshLines), gl.STATIC_DRAW);
    }
    if (flags & 4) {
      selLines = X.mh_sel_len();
      gl.bindVertexArray(null);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, sbo);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, selLines ? new Uint32Array(mem(), X.mh_sel_lines(), selLines) : new Uint32Array(2), gl.DYNAMIC_DRAW);
    }
  }

  function apiUrl(path) {
    if (!state.graph || path.startsWith('/api/graphs')) return path;
    return path + (path.includes('?') ? '&' : '?') + 'graph=' + encodeURIComponent(state.graph);
  }

  function projectMembers(pid) {
    const edges = (state.full && state.full.edges) || [];
    const STRUCTURAL = new Set(['contains', 'defines', 'used-in']);
    const adj = new Map();
    for (const e of edges) {
      if (!STRUCTURAL.has(e.type)) continue;
      if (!adj.has(e.source)) adj.set(e.source, []);
      if (!adj.has(e.target)) adj.set(e.target, []);
      adj.get(e.source).push(e.target);
      adj.get(e.target).push(e.source);
    }
    const seen = new Set([pid]);
    const queue = [pid];
    for (let i = 0; i < queue.length; i++) {
      for (const nb of adj.get(queue[i]) || []) {
        if (!seen.has(nb)) { seen.add(nb); queue.push(nb); }
      }
    }
    return seen;
  }

  function ingest(full) {
    state.full = full;
    if (state.projectId) {
      if ((full.nodes || []).some((n) => n.id === state.projectId)) state.projectAllowed = projectMembers(state.projectId);
      else { state.projectId = ''; state.projectAllowed = null; }
    }
    loadData();
  }

  function setProject(id) {
    state.projectId = id || '';
    state.projectAllowed = state.projectId && state.full ? projectMembers(state.projectId) : null;
    if (feedBox) feedBox.setProject(state.projectId);
    if (state.full) loadData();
  }

  // Load state.full into the wasm graph. A selected project loads only its
  // galaxy, so layout, pulses and path replay never touch the full graph.
  function loadData() {
    const full = state.full;
    if (!full) return;
    let data = full;
    if (state.projectId && state.projectAllowed) {
      const ok = state.projectAllowed;
      data = {
        nodes: (full.nodes || []).filter((n) => ok.has(n.id)),
        edges: (full.edges || []).filter((e) => ok.has(e.source) && ok.has(e.target)),
        notes: (full.notes || []).filter((n) => ok.has(n.parent)),
        rev: full.rev,
      };
    }
    const nodes = data.nodes || [];
    const edges = data.edges || [];
    const n = nodes.length;
    const index = new Map();
    const types = new Uint8Array(n);
    const ids = new Array(n);
    const labels = new Array(n);
    for (let i = 0; i < n; i++) {
      const nd = nodes[i];
      index.set(nd.id, i);
      ids[i] = nd.id;
      labels[i] = nd.label || nd.id;
      const t = TYPES.indexOf(nd.type);
      types[i] = t < 0 ? 7 : t;
    }
    const pairs = new Uint32Array(edges.length * 2);
    let m = 0;
    for (const e of edges) {
      const a = index.get(e.source);
      const b = index.get(e.target);
      if (a === undefined || b === undefined) continue;
      pairs[m * 2] = a;
      pairs[m * 2 + 1] = b;
      m++;
    }
    const idBytes = enc.encode(ids.join('\n'));
    const pt = X.mh_alloc(Math.max(1, n));
    const pe = X.mh_alloc(Math.max(1, m * 8));
    const pi = X.mh_alloc(Math.max(1, idBytes.length));
    new Uint8Array(mem(), pt, n).set(types);
    new Uint32Array(mem(), pe, m * 2).set(pairs.subarray(0, m * 2));
    new Uint8Array(mem(), pi, idBytes.length).set(idBytes);
    const keepSel = state.sel >= 0 ? state.nodes[state.sel]?.id : null;
    const t0 = performance.now();
    X.mh_load(n, pt, m, pe, pi, idBytes.length);
    state.loadMs = performance.now() - t0;
    X.mh_free(pt, Math.max(1, n));
    X.mh_free(pe, Math.max(1, m * 8));
    X.mh_free(pi, Math.max(1, idBytes.length));

    state.nodes = nodes;
    state.labels = labels;
    state.types = types;
    state.index = index;
    state.edgesM = m;
    state.edgePairs = pairs.subarray(0, m * 2);
    state.neighbors = null;
    const notesBy = new Map();
    for (const nt of data.notes || []) {
      if (!notesBy.has(nt.parent)) notesBy.set(nt.parent, []);
      notesBy.get(nt.parent).push(nt);
    }
    state.notesBy = notesBy;
    state.notes = data.notes || [];
    $('empty').classList.toggle('hidden', n > 0);
    const s = keepSel != null ? index.get(keepSel) : undefined;
    state.sel = s === undefined ? -1 : s;
    X.mh_select(state.sel);
    if (state.sel < 0) $('detail').classList.add('hidden');
    renderHud();
    if (feedBox) { feedBox.refreshProjects(); feedBox.setProject(state.projectId); }
  }

  function neighbors(i) {
    if (!state.neighbors) {
      const n = state.nodes.length;
      const deg = new Uint32Array(n + 1);
      const p = state.edgePairs;
      for (let k = 0; k < p.length; k++) deg[p[k] + 1]++;
      for (let k = 0; k < n; k++) deg[k + 1] += deg[k];
      const fill = deg.slice();
      const adj = new Uint32Array(p.length);
      for (let k = 0; k < p.length; k += 2) {
        adj[fill[p[k]]++] = p[k + 1];
        adj[fill[p[k + 1]]++] = p[k];
      }
      state.neighbors = { off: deg, adj };
    }
    const { off, adj } = state.neighbors;
    return adj.subarray(off[i], off[i + 1]);
  }

  function ago(ts) {
    const s = Math.max(0, (Date.now() - ts) / 1000);
    if (s < 60) return Math.round(s) + 's';
    if (s < 3600) return Math.round(s / 60) + 'm';
    if (s < 86400) return Math.round(s / 3600) + 'h';
    return Math.round(s / 86400) + 'd';
  }

  function esc(s) {
    return String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  }

  function stamp(x) {
    const t = Date.parse(x.updatedAt || x.createdAt || '');
    return Number.isFinite(t) ? t : 0;
  }

  function renderHud() {
    const notes = state.notes;
    const items = [];
    for (const nt of notes) items.push({ t: stamp(nt), text: nt.text, id: nt.parent });
    for (const nd of state.nodes) {
      const t = stamp(nd);
      if (t) items.push({ t, text: nd.label || nd.id, id: nd.id });
    }
    items.sort((a, b) => b.t - a.t);
    const dayStart = new Date().setHours(0, 0, 0, 0);
    $('today').textContent = items.filter((x) => x.t >= dayStart).length + ' today';
    $('recent').innerHTML = items.slice(0, 6).map((x) =>
      `<li data-id="${esc(x.id)}"><span>${esc(String(x.text).slice(0, 60))}</span><span>${ago(x.t)}</span></li>`).join('');

    const days = 14;
    const buckets = new Array(days).fill(0);
    const now = Date.now();
    for (const x of items) {
      const d = Math.floor((now - x.t) / 86400000);
      if (d >= 0 && d < days) buckets[days - 1 - d]++;
    }
    const max = Math.max(1, ...buckets);
    const pts = buckets.map((v, i) => `${(i / (days - 1)) * 100},${26 - (v / max) * 24}`);
    $('spark-line').setAttribute('d', 'M' + pts.join('L'));
    $('spark-fill').setAttribute('d', 'M0,28L' + pts.join('L') + 'L100,28Z');
    $('act-total').textContent = buckets.reduce((a, b) => a + b, 0);

    const byType = new Map();
    for (const nd of state.nodes) byType.set(nd.type, (byType.get(nd.type) || 0) + 1);
    const rows = [
      ['Nodes', state.nodes.length],
      ['Links', state.edgesM],
      ['Notes', notes.length],
      ['Clusters', X.mh_communities()],
      ['Orphans', X.mh_orphans()],
    ];
    [...byType.entries()].sort((a, b) => b[1] - a[1]).slice(0, 5).forEach(([t, c]) => rows.push(['· ' + t, c]));
    $('vault').innerHTML = rows.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${Number(v).toLocaleString()}</dd>`).join('');
  }

  function openDetail(i) {
    if (i < 0 || i >= state.nodes.length) return;
    state.sel = i;
    const nd = state.nodes[i];
    $('detail-type').textContent = `${nd.type || 'node'} · ${X.mh_degree(i)} links`;
    $('detail-label').textContent = state.labels[i];
    $('detail-id').textContent = nd.id;
    const meta = [];
    if (nd.createdAt) meta.push(['Created', new Date(nd.createdAt).toLocaleString()]);
    if (nd.updatedAt) meta.push(['Updated', new Date(nd.updatedAt).toLocaleString()]);
    if (nd.meta && nd.meta.path) meta.push(['Path', nd.meta.path]);
    $('detail-meta').innerHTML = meta.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join('');
    const nb = [...new Set(neighbors(i))].sort((a, b) => X.mh_degree(b) - X.mh_degree(a)).slice(0, 40);
    $('detail-links').innerHTML = nb.map((j) =>
      `<li data-i="${j}"><em>${esc(state.nodes[j].type || '')}</em>${esc(state.labels[j])}</li>`).join('') || '<li>None</li>';
    const notes = (state.notesBy.get(nd.id) || []).slice().sort((a, b) => stamp(b) - stamp(a)).slice(0, 12);
    $('detail-notes').innerHTML = notes.map((nt) => `<li>${esc(nt.text)}</li>`).join('') || '<li>None</li>';
    $('detail').classList.remove('hidden');
  }

  function closeDetail() {
    state.sel = -1;
    X.mh_select(-1);
    $('detail').classList.add('hidden');
  }

  function choose(i) {
    X.mh_select(i);
    X.mh_focus(i);
    openDetail(i);
  }

  $('detail-close').onclick = closeDetail;
  $('detail-links').onclick = (e) => {
    const li = e.target.closest('li[data-i]');
    if (li) choose(Number(li.dataset.i));
  };
  $('recent').onclick = (e) => {
    const li = e.target.closest('li[data-id]');
    const i = li ? state.index.get(li.dataset.id) : undefined;
    if (i !== undefined) choose(i);
  };

  const pool = [];
  for (let k = 0; k < LABEL_POOL; k++) {
    const el = document.createElement('div');
    el.className = 'lbl';
    el.style.display = 'none';
    $('labels').appendChild(el);
    pool.push({ el, idx: -1, kind: -1, shown: false });
  }

  function drawLabels() {
    const len = X.mh_labels_len();
    const arr = new Float32Array(mem(), X.mh_labels(), len);
    let k = 0;
    for (let o = 0; o + 4 < len && k < LABEL_POOL; o += 5, k++) {
      const idx = arr[o] | 0;
      const kind = arr[o + 4] | 0;
      const slot = pool[k];
      if (slot.idx !== idx || slot.kind !== kind) {
        const nd = state.nodes[idx];
        if (!nd) continue;
        slot.el.innerHTML = `${esc(nd.type || 'node')} ${X.mh_degree(idx)}<small>${esc(state.labels[idx].slice(0, 34))}</small>`;
        slot.el.className = 'lbl k' + kind;
        slot.idx = idx;
        slot.kind = kind;
      }
      slot.el.style.transform = `translate3d(${arr[o + 1] + 6}px,${arr[o + 2] - 8}px,0)`;
      slot.el.style.opacity = arr[o + 3].toFixed(2);
      if (!slot.shown) {
        slot.el.style.display = '';
        slot.shown = true;
      }
    }
    for (; k < LABEL_POOL; k++) {
      if (pool[k].shown) {
        pool[k].el.style.display = 'none';
        pool[k].shown = false;
        pool[k].idx = -1;
      }
    }
  }

  let W = 1;
  let H = 1;
  let dpr = 1;
  function resize() {
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    W = canvas.clientWidth;
    H = canvas.clientHeight;
    canvas.width = Math.max(1, Math.round(W * dpr));
    canvas.height = Math.max(1, Math.round(H * dpr));
    gl.viewport(0, 0, canvas.width, canvas.height);
  }
  new ResizeObserver(resize).observe(canvas);
  resize();

  const perf = { frames: 0, cpu: 0, last: performance.now(), fps: 0, cpuMs: 0 };
  window.__memhub = { perf, state, X };

  function frame(t) {
    const t0 = performance.now();
    const flags = X.mh_frame(t, W, H, dpr);
    if (flags) upload(flags);
    const u = new Float32Array(mem(), X.mh_uniforms(), 24);
    const vp = u.subarray(0, 16);
    const morph = u[17];

    if (timer && !query && t - lastQueryAt > 250) {
      lastQueryAt = t;
      query = gl.createQuery();
      gl.beginQuery(timer.TIME_ELAPSED_EXT, query);
    }

    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(L.p);
    gl.uniformMatrix4fv(L.u.u_vp, false, vp);
    gl.uniform1f(L.u.u_m, morph);
    gl.bindVertexArray(vaoMain);
    if (meshLines && morph < 0.99) {
      const a = 0.05 * (1 - morph);
      gl.uniform4f(L.u.u_c, 0.75 * a, 0.78 * a, 0.9 * a, a);
      gl.drawElements(gl.LINES, meshLines, gl.UNSIGNED_INT, nodeLines * 4);
    }
    if (nodeLines) {
      const a = u[22] * (1.0 - 0.45 * morph);
      gl.uniform4f(L.u.u_c, a * (0.82 - 0.04 * morph), a * (0.86 - 0.18 * morph), a, a);
      gl.drawElements(gl.LINES, nodeLines, gl.UNSIGNED_INT, 0);
    }
    if (selLines) {
      gl.bindVertexArray(vaoSel);
      gl.uniform4f(L.u.u_c, 0.95, 0.16, 0.12, 0.9);
      gl.drawElements(gl.LINES, selLines, gl.UNSIGNED_INT, 0);
    }
    gl.useProgram(P.p);
    gl.uniformMatrix4fv(P.u.u_vp, false, vp);
    gl.uniform1f(P.u.u_t, u[16]);
    gl.uniform1f(P.u.u_m, morph);
    gl.uniform1f(P.u.u_px, u[18]);
    gl.uniform1f(P.u.u_sel, u[19]);
    gl.uniform1f(P.u.u_hov, u[20]);
    gl.uniform1f(P.u.u_na, u[23]);
    gl.bindVertexArray(vaoMain);
    gl.drawArrays(gl.POINTS, 0, points);

    const plCount = X.mh_pulse_line_count ? X.mh_pulse_line_count() : 0;
    if (plCount > 0) {
      gl.useProgram(PL.p);
      gl.uniformMatrix4fv(PL.u.u_vp, false, vp);
      gl.bindVertexArray(vaoPL);
      gl.bindBuffer(gl.ARRAY_BUFFER, plbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(mem(), X.mh_pulse_line_verts(), plCount * 7), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.LINES, 0, plCount);
    }
    const ppCount = X.mh_pulse_pt_count ? X.mh_pulse_pt_count() : 0;
    if (ppCount > 0) {
      gl.useProgram(PP.p);
      gl.uniformMatrix4fv(PP.u.u_vp, false, vp);
      gl.uniform1f(PP.u.u_px, u[18]);
      gl.bindVertexArray(vaoPP);
      gl.bindBuffer(gl.ARRAY_BUFFER, ppbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(mem(), X.mh_pulse_pt_verts(), ppCount * 8), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.POINTS, 0, ppCount);
    }
    gl.bindVertexArray(null);

    if (query) {
      gl.endQuery(timer.TIME_ELAPSED_EXT);
      const q = query;
      query = null;
      setTimeout(function poll() {
        if (gl.getQueryParameter(q, gl.QUERY_RESULT_AVAILABLE)) {
          if (!gl.getParameter(timer.GPU_DISJOINT_EXT)) gpuMs = gl.getQueryParameter(q, gl.QUERY_RESULT) / 1e6;
          gl.deleteQuery(q);
        } else setTimeout(poll, 30);
      }, 30);
    }

    drawLabels();
    const hov = X.mh_hover();
    if (hov !== state.hover) {
      state.hover = hov;
      canvas.classList.toggle('hot', hov >= 0);
    }

    if (perf.readyMs == null && state.nodes.length && points) perf.readyMs = performance.now();
    perf.cpu += performance.now() - t0;
    perf.frames++;
    if (t - perf.last >= 1000) {
      perf.fps = (perf.frames * 1000) / (t - perf.last);
      perf.cpuMs = perf.cpu / perf.frames;
      perf.gpuMs = gpuMs;
      $('perf').textContent = `CPU ${perf.cpuMs.toFixed(2)} ms` + (gpuMs != null ? ` · GPU ${gpuMs.toFixed(2)} ms` : '') +
        ` · ${perf.fps.toFixed(0)} FPS · ${state.nodes.length.toLocaleString()} nodes · ${points.toLocaleString()} pts` +
        (state.loadMs != null ? ` · build ${state.loadMs.toFixed(1)} ms` : '');
      perf.frames = 0;
      perf.cpu = 0;
      perf.last = t;
    }
    requestAnimationFrame(frame);
  }

  let canvasRect = canvas.getBoundingClientRect();
  let activePointer = null;
  function ptrPos(e) {
    return [e.clientX - canvasRect.left, e.clientY - canvasRect.top];
  }
  canvas.addEventListener('pointerdown', (e) => {
    canvasRect = canvas.getBoundingClientRect();
    activePointer = e.pointerId;
    try { canvas.setPointerCapture(e.pointerId); } catch {}
    canvas.classList.add('drag');
    const [x, y] = ptrPos(e);
    X.mh_down(x, y, e.button === 0 && !e.shiftKey ? 0 : 1);
  });
  function onPointerMove(e) {
    const [x, y] = ptrPos(e);
    X.mh_move(x, y);
  }
  function onPointerUp(e) {
    if (activePointer === null && e.target !== canvas) return;
    if (activePointer !== null) {
      try { canvas.releasePointerCapture(activePointer); } catch {}
      activePointer = null;
    }
    canvas.classList.remove('drag');
    const r = X.mh_up();
    if (r >= 0) openDetail(r);
    else if (r === -1) closeDetail();
  }
  canvas.addEventListener('pointermove', onPointerMove);
  window.addEventListener('pointerup', onPointerUp);
  window.addEventListener('pointercancel', onPointerUp);
  canvas.addEventListener('pointerleave', () => { if (activePointer === null) X.mh_leave(); });
  canvas.addEventListener('contextmenu', (e) => e.preventDefault());
  canvas.addEventListener('wheel', (e) => {
    e.preventDefault();
    X.mh_wheel(e.deltaY * (e.deltaMode === 1 ? 33 : 1));
  }, { passive: false });

  function setMode(m) {
    state.mode = m;
    X.mh_mode(m);
    $('mode-brain').classList.toggle('on', m === 0);
    $('mode-galaxy').classList.toggle('on', m === 1);
  }
  $('mode-brain').onclick = () => setMode(0);
  $('mode-galaxy').onclick = () => setMode(1);

  const search = $('search');
  const results = $('results');
  let hits = [];
  let cursor = 0;
  function runSearch() {
    const q = search.value.trim().toLowerCase();
    hits = [];
    if (q) {
      const starts = [];
      const has = [];
      const L = state.labels;
      for (let i = 0; i < L.length; i++) {
        const s = L[i].toLowerCase();
        const at = s.indexOf(q);
        if (at === 0) starts.push(i);
        else if (at > 0 || state.nodes[i].id.toLowerCase().includes(q)) has.push(i);
      }
      const byDeg = (a, b) => X.mh_degree(b) - X.mh_degree(a);
      hits = starts.sort(byDeg).concat(has.sort(byDeg)).slice(0, 10);
    }
    cursor = 0;
    results.innerHTML = hits.map((i, k) =>
      `<div data-i="${i}" class="${k === 0 ? 'on' : ''}"><em>${esc(state.nodes[i].type || '')}</em>${esc(state.labels[i])}</div>`).join('');
    results.classList.toggle('hidden', hits.length === 0);
  }
  search.addEventListener('input', runSearch);
  search.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!hits.length) return;
      cursor = (cursor + (e.key === 'ArrowDown' ? 1 : hits.length - 1)) % hits.length;
      [...results.children].forEach((el, k) => el.classList.toggle('on', k === cursor));
    } else if (e.key === 'Enter' && hits.length) {
      choose(hits[cursor]);
      results.classList.add('hidden');
      search.blur();
    } else if (e.key === 'Escape') {
      search.value = '';
      runSearch();
      search.blur();
    }
  });
  results.addEventListener('mousedown', (e) => {
    const d = e.target.closest('div[data-i]');
    if (!d) return;
    e.preventDefault();
    choose(Number(d.dataset.i));
    results.classList.add('hidden');
    search.blur();
  });

  window.addEventListener('keydown', (e) => {
    if (e.target === search || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === '/') { e.preventDefault(); search.focus(); search.select(); }
    else if (e.key === 'b' || e.key === 'B') setMode(0);
    else if (e.key === 'g' || e.key === 'G') setMode(1);
    else if (e.key === ' ') { e.preventDefault(); X.mh_spin(); }
    else if (e.key === 'r' || e.key === 'R') { X.mh_reset(); closeDetail(); }
    else if (e.key === 'f' || e.key === 'F') { if (state.sel >= 0) X.mh_focus(state.sel); }
    else if (e.key === 'Escape') closeDetail();
  });

  async function loadGraphs() {
    let meta = null;
    try {
      const r = await fetch('/api/graphs');
      if (r.ok) meta = await r.json();
    } catch {}
    const tabs = [];
    if (meta && Array.isArray(meta.graphs)) {
      for (const g of meta.graphs) tabs.push({ key: g.key, name: g.name || g.key, n: g.nodes });
      if (meta.cumulative && meta.graphs.length > 1) tabs.push({ key: meta.cumulative.key, name: meta.cumulative.name, n: meta.cumulative.nodes });
      if (!tabs.some((t) => t.key === state.graph)) state.graph = meta.default || (tabs[0] && tabs[0].key) || '';
    } else {
      tabs.push({ key: '', name: 'memHub', n: null });
      state.graph = '';
    }
    $('tabs').innerHTML = tabs.map((t) =>
      `<button data-key="${esc(t.key)}" class="${t.key === state.graph ? 'on' : ''}">${esc(t.name)}${t.n != null ? `<i>${t.n}</i>` : ''}</button>`).join('');
    const cur = tabs.find((t) => t.key === state.graph);
    $('net-name').textContent = ((cur && cur.name) || 'memHub') + ' network';
  }

  $('tabs').onclick = async (e) => {
    const b = e.target.closest('button[data-key]');
    if (!b || b.dataset.key === state.graph) return;
    state.graph = b.dataset.key;
    try { localStorage.setItem('memhub.graph', state.graph); } catch {}
    state.signature = '';
    state.rev = null;
    closeDetail();
    await loadGraphs();
    await poll(true);
  };

  function signature(d) {
    let last = '';
    const ns = d.notes || [];
    for (const x of ns) if ((x.updatedAt || '') > last) last = x.updatedAt;
    for (const x of d.nodes || []) if ((x.updatedAt || '') > last) last = x.updatedAt;
    return `${(d.nodes || []).length}:${(d.edges || []).length}:${ns.length}:${last}`;
  }

  let polling = false;
  async function poll(force) {
    if (polling || (!force && document.hidden)) return;
    polling = true;
    try {
      const url = apiUrl('/api/graph' + (state.rev != null && !force ? '?rev=' + encodeURIComponent(state.rev) : ''));
      const r = await fetch(url);
      if (!r.ok) throw new Error('HTTP ' + r.status);
      const d = await r.json();
      $('live').classList.remove('off');
      if (!d.unchanged) {
        if (d.rev != null) state.rev = d.rev;
        const sig = signature(d);
        if (force || sig !== state.signature) {
          state.signature = sig;
          ingest(d);
        }
      }
    } catch {
      $('live').classList.add('off');
    } finally {
      polling = false;
    }
  }

  function fmtTok(n) {
    if (n >= 1e6) return (n / 1e6).toFixed(2) + 'M';
    if (n >= 1e3) return (n / 1e3).toFixed(1) + 'k';
    return String(n | 0);
  }

  // Rust (wasm) resolves the event's node ids, queues the pulses and picks
  // the neighbor/hub fallback, so every event lights up without a click.
  function fireEventPulses(ev, hue) {
    if (!ev || !X.mh_pulse_event || !state.nodes.length) return;
    const h = hue == null ? MemHubFeed.hueOf(ev) : hue;
    const edgeIds = [];
    for (const pair of ev.edges || []) {
      if (Array.isArray(pair) && pair.length >= 2) edgeIds.push(pair[0], pair[1]);
    }
    const nb = enc.encode((ev.nodes || []).join('\n'));
    const eb = enc.encode(edgeIds.join('\n'));
    const pn = X.mh_alloc(Math.max(1, nb.length));
    const pe = X.mh_alloc(Math.max(1, eb.length));
    new Uint8Array(mem(), pn, nb.length).set(nb);
    new Uint8Array(mem(), pe, eb.length).set(eb);
    X.mh_pulse_event(pn, nb.length, pe, eb.length, h);
    X.mh_free(pn, Math.max(1, nb.length));
    X.mh_free(pe, Math.max(1, eb.length));
  }

  function previewPath(api) {
    if (state.nodes.length < 2) return;
    const start = state.sel >= 0 ? state.sel : Math.floor(Math.random() * Math.min(state.nodes.length, 200));
    const path = [start];
    const visited = new Set([start]);
    let cur = start;
    for (let step = 0; step < 5; step++) {
      const nbs = neighbors(cur);
      if (!nbs.length) break;
      const next = [...nbs].find((j) => !visited.has(j)) ?? nbs[0];
      if (visited.has(next)) break;
      visited.add(next);
      path.push(next);
      cur = next;
    }
    const edges = [];
    for (let k = 0; k + 1 < path.length; k++) edges.push([state.nodes[path[k]].id, state.nodes[path[k + 1]].id]);
    const ev = {
      ts: new Date().toISOString(),
      agent: 'preview',
      tool: 'memhub_path',
      summary: `${state.labels[path[0]]} → ${state.labels[path[path.length - 1]]}`,
      nodes: path.map((i) => state.nodes[i].id),
      edges,
      ok: true,
    };
    api.push(ev);
    api.fire(ev);
  }

  // Click a feed row: fly the camera to the whole path and open its first node.
  function pickEvent(ev) {
    const ids = (ev.nodes || []).filter((id) => state.index.has(id));
    if (!ids.length) return;
    if (X.mh_focus_nodes) {
      const nb = enc.encode(ids.join('\n'));
      const pn = X.mh_alloc(Math.max(1, nb.length));
      new Uint8Array(mem(), pn, nb.length).set(nb);
      X.mh_focus_nodes(pn, nb.length);
      X.mh_free(pn, Math.max(1, nb.length));
    }
    const first = state.index.get(ids[0]);
    X.mh_select(first);
    state.sel = first;
    openDetail(first);
  }

  feedBox = MemHubFeed.create({
    interval: 700,
    getProjects: () => ((state.full && state.full.nodes) || [])
      .filter((n) => n.type === 'project')
      .map((n) => ({ id: n.id, label: n.label || n.id }))
      .sort((a, b) => (a.label < b.label ? -1 : a.label > b.label ? 1 : 0)),
    onProject: (id) => setProject(id),
    onEditProject: (id) => {
      const idx = state.index.get(id);
      if (idx !== undefined) choose(idx);
    },
    inProject: (id) => state.index.has(id),
    onPulse: (ev, hue) => fireEventPulses(ev, hue),
    onPick: pickEvent,
    onPreview: previewPath,
    onSavings: () => pollTokens(),
  });

  let tokInFlight = false;
  let tokShown = -1;
  let tokCalls = -1;
  let tokAnim = 0;
  function paintTokens(saved, calls) {
    const pill = $('tok-pill');
    if (!pill) return;
    pill.textContent = `${fmtTok(saved)} tok saved`;
    pill.title = `Global savings: ${saved.toLocaleString()} tokens across ${calls.toLocaleString()} calls (click for Classic dashboard)`;
  }
  async function pollTokens() {
    if (tokInFlight || document.hidden) return;
    tokInFlight = true;
    try {
      const r = await fetch('/api/tokens');
      if (!r.ok) return;
      const t = await r.json();
      const saved = Number(t && t.all && t.all.saved) || 0;
      const calls = Number(t && t.all && t.all.calls) || 0;
      const from = tokShown;
      const changed = saved !== tokShown || calls !== tokCalls;
      tokShown = saved;
      tokCalls = calls;
      if (!changed) return;
      if (from < 0 || saved <= from) {
        paintTokens(saved, calls);
        return;
      }
      const pill = $('tok-pill');
      if (pill) {
        pill.classList.remove('bump');
        void pill.offsetWidth;
        pill.classList.add('bump');
      }
      cancelAnimationFrame(tokAnim);
      let finished = false;
      const t0 = performance.now();
      const step = (now) => {
        const k = Math.min(1, (now - t0) / 450);
        paintTokens(Math.round(from + (saved - from) * (1 - Math.pow(1 - k, 3))), calls);
        if (k < 1) tokAnim = requestAnimationFrame(step);
        else finished = true;
      };
      tokAnim = requestAnimationFrame(step);
      setTimeout(() => { if (!finished) { cancelAnimationFrame(tokAnim); paintTokens(saved, calls); } }, 600);
    } catch {} finally {
      tokInFlight = false;
    }
  }

  setInterval(() => {
    $('clock').textContent = new Date().toLocaleTimeString([], { hour12: false });
  }, 1000);
  setInterval(() => poll(false), 4000);
  setInterval(pollTokens, 2000);
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) return;
    poll(true);
    pollTokens();
  });

  pollTokens();
  await loadGraphs();
  await poll(true);
  await pollTokens();
  setMode(1);
  requestAnimationFrame(frame);
})();
