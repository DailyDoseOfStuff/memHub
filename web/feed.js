/* Shared live agent activity feed panel for the neural (/) and classic views.
   Long-polls /api/events/wait (falls back to polling /api/events), gives each
   session a distinct color, filters by project and session, and pulses the
   host graph. Host supplies the callbacks. */
(function () {
  'use strict';
  // Must match PULSE_PAL in rust/ui/src/lib.rs.
  const PALETTE = ['#22d3ee', '#3dff8f', '#ffb547', '#ff4f7a', '#a78bfa', '#f472b6', '#60a5fa', '#facc15', '#2dd4bf', '#fb923c', '#c084fc', '#f87171'];
  const MAX_ROWS = 40;
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const esc = (s) => String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ESC[c]);
  const fmtTok = (n) => (n >= 1e6 ? (n / 1e6).toFixed(2) + 'M' : n >= 1e3 ? (n / 1e3).toFixed(1) + 'k' : String(n | 0));
  const hexA = (hex, a) => {
    const n = parseInt(hex.slice(1), 16);
    return `rgba(${(n >> 16) & 255},${(n >> 8) & 255},${n & 255},${a})`;
  };
  const sessionIndex = new Map();
  const sessionStats = new Map();
  const sessionKey = (ev) => String((ev && (ev.session || ev.agent)) || 'default');
  const note = (ev) => {
    const key = sessionKey(ev);
    const st = sessionStats.get(key) || { calls: 0, saved: 0 };
    st.calls++;
    if (ev.tokensSaved > 0) st.saved += ev.tokensSaved;
    sessionStats.set(key, st);
  };

  function hueOf(ev) {
    const key = sessionKey(ev);
    if (!sessionIndex.has(key)) sessionIndex.set(key, sessionIndex.size % PALETTE.length);
    return sessionIndex.get(key);
  }

  function create(opts) {
    const o = opts || {};
    const $ = (id) => document.getElementById(id);
    const panel = $('activity');
    const list = $('feed');
    if (!panel || !list) return null;
    const head = panel.querySelector('.act-head');
    const controls = document.createElement('div');
    controls.className = 'act-controls';
    controls.innerHTML = '<select id="act-project" title="Filter graph, pulses and sessions by project"><option value="">All projects</option></select>' +
      '<button id="act-edit" title="Open project details">Open</button>';
    const sBox = document.createElement('div');
    sBox.id = 'act-sessions';
    sBox.className = 'act-sessions';
    if (head) head.after(controls, sBox); else panel.prepend(controls, sBox);

    const rows = [];
    const hiddenSessions = new Set();
    let projects = [];
    let visible = [];
    let projectId = '';
    let lastSeq = 0;
    let inFlight = false;
    let ready = false;
    let noBackend = false;
    let listening = false;
    let waitCtl = null;
    let waitRetry = 0;

    // With a project selected, only events that touch that project's galaxy
    // count; events without nodes stay in the log but do not light the hub.
    const inProject = (ev) => {
      if (!projectId || !o.inProject) return true;
      const ns = ev.nodes || [];
      return !ns.length || ns.some((id) => o.inProject(id));
    };
    const lightsProject = (ev) => {
      if (!projectId) return true;
      const ns = ev.nodes || [];
      return ns.length > 0 && (!o.inProject || ns.some((id) => o.inProject(id)));
    };

    function syncEdit() {
      const edit = $('act-edit');
      if (edit) edit.disabled = !projectId || !o.onEditProject;
    }

    function refreshProjects() {
      const sel = $('act-project');
      if (!sel) return;
      const list2 = o.getProjects ? o.getProjects() : [];
      projects = Array.isArray(list2) ? list2 : [];
      if (projectId && !projects.some((p) => p.id === projectId)) projectId = '';
      sel.innerHTML = '<option value="">All projects</option>' +
        projects.map((p) => `<option value="${esc(p.id)}">${esc(p.label || p.id)}</option>`).join('');
      sel.value = projectId;
      sel.disabled = !projects.length;
      syncEdit();
    }

    function setProject(id) {
      projectId = id || '';
      const sel = $('act-project');
      if (sel) sel.value = projectId;
      syncEdit();
      render();
    }

    function renderSessions() {
      if (!sBox) return;
      sBox.innerHTML = [...sessionIndex.entries()].map(([name, idx]) => {
        const col = PALETTE[idx];
        const off = hiddenSessions.has(name);
        const st = sessionStats.get(name) || { calls: 0, saved: 0 };
        const meta = `${st.calls}${st.saved > 0 ? ' · -' + fmtTok(st.saved) : ''}`;
        const tip = `${name}: ${st.calls} calls${st.saved > 0 ? ', ' + st.saved.toLocaleString() + ' tokens saved' : ''} — click to show/hide on the graph`;
        return `<button class="sess-chip${off ? ' off' : ''}" data-s="${esc(name)}" title="${esc(tip)}">` +
          `<i class="sess-dot" style="background:${col}"></i><span class="sess-name">${esc(name)}</span><span class="sess-meta">${meta}</span></button>`;
      }).join('');
    }

    function render() {
      visible = rows.filter((ev) => !hiddenSessions.has(sessionKey(ev)) && inProject(ev));
      $('act-count').textContent = String(visible.length);
      if (!visible.length) {
        list.innerHTML = noBackend
          ? '<li class="feed-empty">Live feed needs the Rust engine (memhub serve).</li>'
          : '<li class="feed-empty">Waiting for agent MCP / CLI activity…</li>';
        return;
      }
      list.innerHTML = visible.map((ev, k) => {
        const fail = ev.ok === false;
        const col = PALETTE[fail ? 11 : hueOf(ev)];
        const agent = ev.agent || 'agent';
        const sess = ev.session && ev.session !== agent ? ev.session : '';
        const t = ev.ts ? new Date(ev.ts).toLocaleTimeString([], { hour12: false }) : '';
        const tok = ev.tokensSaved > 0 ? `-${fmtTok(ev.tokensSaved)} tok` : '';
        const meta = (ev.edges && ev.edges.length) ? `${ev.edges.length} hops` : (ev.nodes && ev.nodes.length) ? `${ev.nodes.length} nodes` : '';
        const right = tok || meta;
        const out = typeof ev.output === 'string' ? ev.output : '';
        const input = out ? '$ ' + (ev.summary || ev.tool || '') : (ev.summary || ev.tool || '');
        return `<li class="ev-row${fail ? ' ev-fail' : ''}" data-k="${k}" style="--ev:${col}" title="${out ? 'Click to expand or collapse the compacted output' : 'Click to focus & replay path'}">` +
          `<div class="ev-top"><span class="ev-agent" style="color:${col};border-color:${hexA(col, 0.45)};background:${hexA(col, 0.12)}">${esc(agent)}</span>` +
          (sess ? `<span class="ev-sess">${esc(sess)}</span>` : '') +
          `<span class="ev-tool">${esc(ev.tool || 'op')}</span>` +
          (fail ? '<span class="ev-fail-tag">failed</span>' : '') +
          `<span class="ev-time">${esc(t)}</span></div>` +
          `<div class="ev-bot"><span class="ev-sum${out ? ' ev-cmd' : ''}">${esc(input)}</span>` +
          (right ? `<span class="ev-tok">${esc(right)}</span>` : '') +
          `</div>` +
          (out ? `<pre class="ev-out${ev._open ? ' open' : ''}">${esc(out)}</pre>` : '') +
          `</li>`;
      }).join('');
    }

    function fire(ev) {
      if (!ev) return;
      if (hiddenSessions.has(sessionKey(ev))) return;
      if (!lightsProject(ev)) return;
      const fail = ev.ok === false;
      const hue = fail ? 11 : hueOf(ev);
      const col = PALETTE[hue];
      panel.style.borderColor = col;
      panel.style.boxShadow = `0 0 18px ${hexA(col, 0.28)}`;
      clearTimeout(panel._ft);
      panel._ft = setTimeout(() => { panel.style.borderColor = ''; panel.style.boxShadow = ''; }, 900);
      if (o.onPulse) o.onPulse(ev, hue, col);
    }

    function push(ev) {
      hueOf(ev);
      note(ev);
      rows.unshift(ev);
      if (rows.length > MAX_ROWS) rows.length = MAX_ROWS;
      renderSessions();
      render();
    }

    function apply(d) {
      if (!d || typeof d !== 'object') return;
      $('act-dot').classList.add('live');
      const incoming = Array.isArray(d.events) ? d.events : [];
      if (typeof d.seq === 'number' && d.seq > lastSeq) lastSeq = d.seq;
      if (!incoming.length) { ready = true; return; }
      let saved = false;
      for (const ev of incoming) {
        hueOf(ev);
        note(ev);
        if (ev.tokensSaved > 0) saved = true;
        rows.unshift(ev);
        if (ready) fire(ev);
      }
      if (rows.length > MAX_ROWS) rows.length = MAX_ROWS;
      renderSessions();
      render();
      if (!ready) fire(incoming[incoming.length - 1]);
      ready = true;
      if (saved && o.onSavings) o.onSavings();
    }

    async function poll() {
      if (inFlight || document.hidden || noBackend) return;
      inFlight = true;
      try {
        const r = await fetch(`/api/events?since=${encodeURIComponent(lastSeq)}&limit=30`);
        if (r.status === 404) { noBackend = true; render(); return; }
        if (!r.ok) return;
        apply(await r.json());
      } catch {
        $('act-dot').classList.remove('live');
      } finally {
        inFlight = false;
      }
    }

    // Long-poll against the Rust engine: one parked request returns the
    // moment a new event lands, so paths light at once and idle tabs are quiet.
    // The poll above stays as the fallback if this endpoint is missing.
    async function listen() {
      if (listening || document.hidden || noBackend) return;
      listening = true;
      waitCtl = new AbortController();
      const signal = waitCtl.signal;
      try {
        while (!document.hidden && !noBackend && !signal.aborted) {
          const r = await fetch(`/api/events/wait?since=${encodeURIComponent(lastSeq)}&timeout=20000`, { signal });
          if (r.status === 404) { noBackend = true; render(); break; }
          if (!r.ok) throw new Error('wait ' + r.status);
          waitRetry = 0;
          apply(await r.json());
        }
      } catch {
        $('act-dot').classList.remove('live');
      } finally {
        listening = false;
        if (!document.hidden && !noBackend) {
          waitRetry = Math.min(5000, waitRetry ? waitRetry * 2 : 700);
          setTimeout(() => { poll().then(listen); }, waitRetry);
        }
      }
    }

    list.addEventListener('click', (e) => {
      const li = e.target.closest('li[data-k]');
      if (!li) return;
      const ev = visible[Number(li.dataset.k)];
      if (!ev) return;
      if (typeof ev.output === 'string' && ev.output) {
        ev._open = !ev._open;
        render();
        return;
      }
      fire(ev);
      if (o.onPick) o.onPick(ev);
    });
    sBox.addEventListener('click', (e) => {
      const b = e.target.closest('button[data-s]');
      if (!b) return;
      const s = b.dataset.s;
      if (hiddenSessions.has(s)) hiddenSessions.delete(s); else hiddenSessions.add(s);
      renderSessions();
      render();
    });
    $('act-project').addEventListener('change', (e) => {
      projectId = e.target.value || '';
      syncEdit();
      render();
      if (o.onProject) o.onProject(projectId);
    });
    $('act-edit').addEventListener('click', () => {
      if (projectId && o.onEditProject) o.onEditProject(projectId);
    });
    $('act-toggle').addEventListener('click', () => {
      const c = panel.classList.toggle('collapsed');
      $('act-toggle').innerHTML = c ? '+' : '&minus;';
    });
    $('act-test').addEventListener('click', () => {
      if (o.onPreview) o.onPreview({ push, fire });
    });

    document.addEventListener('visibilitychange', () => {
      if (document.hidden) {
        if (waitCtl) waitCtl.abort();
      } else {
        poll().then(listen);
      }
    });
    refreshProjects();
    render();
    poll().then(listen);
    setInterval(() => { if (!listening) poll(); }, o.interval || 800);
    return { push, fire, rows, refreshProjects, setProject };
  }

  window.MemHubFeed = { create, hueOf };
})();
