'use strict';

// Exports for the graph: standalone HTML, SVG, GraphML, Cypher, Obsidian and a
// markdown wiki. Dependency-free and deterministic: the same store always
// produces byte-identical output, so exports can be committed or diffed.

const TYPE_COLORS = {
  project: '#7aa2ff',
  file: '#59d0a8',
  function: '#ffd166',
  variable: '#c792ea',
  concept: '#89ddff',
  decision: '#ff8fa3',
  note: '#b8c1d9',
  session: '#ffa94d',
};
const DEFAULT_COLOR = '#a0aec0';

function colorOf(type) {
  return TYPE_COLORS[type] || DEFAULT_COLOR;
}

function clusterLayout(s, analyze) {
  const partition = analyze.communityPartition(s).slice().sort((a, b) => b.members.length - a.members.length || (a.key < b.key ? -1 : 1));
  const pos = new Map();
  const centers = new Map();
  const R = 460;
  partition.forEach((c, i) => {
    const angle = (i / Math.max(1, partition.length)) * Math.PI * 2;
    const cx = partition.length === 1 ? 0 : Math.cos(angle) * R;
    const cy = partition.length === 1 ? 0 : Math.sin(angle) * R;
    centers.set(c.key, [cx, cy, i + 1]);
    const localR = Math.min(190, 14 + Math.sqrt(c.members.length) * 10);
    c.members.slice().sort().forEach((id, j) => {
      const a = (j / Math.max(1, c.members.length)) * Math.PI * 2 + i;
      const rr = c.members.length === 1 ? 0 : localR * (0.55 + 0.45 * ((j % 5) / 4));
      pos.set(id, [cx + Math.cos(a) * rr, cy + Math.sin(a) * rr]);
    });
  });
  return { pos, centers, partition };
}

function escapeXml(value) {
  return String(value == null ? '' : value)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

function degreeMap(s) {
  const d = new Map();
  for (const e of s.edges || []) {
    d.set(e.source, (d.get(e.source) || 0) + 1);
    d.set(e.target, (d.get(e.target) || 0) + 1);
  }
  return d;
}

function toSVG(s, analyze) {
  const { pos, centers, partition } = clusterLayout(s, analyze);
  const deg = degreeMap(s);
  const ns = s.nodes || {};
  const out = [];
  out.push('<svg xmlns="http://www.w3.org/2000/svg" viewBox="-640 -640 1280 1280" width="1280" height="1280" font-family="ui-sans-serif,system-ui,sans-serif">');
  out.push('<rect x="-640" y="-640" width="1280" height="1280" fill="#0b0f17"/>');
  out.push('<g stroke="#2a3550" stroke-width="0.6" opacity="0.5">');
  for (const e of s.edges || []) {
    const a = pos.get(e.source);
    const b = pos.get(e.target);
    if (!a || !b) continue;
    out.push(`<line x1="${a[0].toFixed(1)}" y1="${a[1].toFixed(1)}" x2="${b[0].toFixed(1)}" y2="${b[1].toFixed(1)}"/>`);
  }
  out.push('</g>');
  for (const c of partition) {
    const p = centers.get(c.key);
    if (!p) continue;
    out.push(`<circle cx="${p[0].toFixed(1)}" cy="${p[1].toFixed(1)}" r="200" fill="none" stroke="#24304a" stroke-dasharray="4 8"/>`);
  }
  for (const [id, p] of pos) {
    const n = ns[id] || {};
    const r = Math.min(7, 1.8 + Math.sqrt(deg.get(id) || 1) * 0.5);
    out.push(`<circle cx="${p[0].toFixed(1)}" cy="${p[1].toFixed(1)}" r="${r.toFixed(1)}" fill="${colorOf(n.type)}" opacity="0.9"><title>${escapeXml(n.label || id)} (${escapeXml(n.type || 'concept')})</title></circle>`);
  }
  const top = analyze.godNodes(s, 12);
  const named = new Set(top.map((g) => g.id));
  for (const id of named) {
    const p = pos.get(id);
    const n = ns[id] || {};
    if (!p) continue;
    out.push(`<text x="${(p[0] + 8).toFixed(1)}" y="${(p[1] + 3).toFixed(1)}" fill="#dbe4ff" font-size="11">${escapeXml(n.label || id)}</text>`);
  }
  out.push(`<text x="-620" y="-600" fill="#8ea0c0" font-size="16">memHub graph — ${Object.keys(ns).length} nodes, ${(s.edges || []).length} edges, ${partition.length} communities</text>`);
  out.push('</svg>');
  return out.join('\n');
}

function toHTML(s, analyze) {
  const svg = toSVG(s, analyze);
  const ns = s.nodes || {};
  const data = {};
  for (const n of analyze.godNodes(s, 400)) {
    const node = ns[n.id] || {};
    data[n.id] = { label: node.label || n.id, type: node.type || 'concept', meta: node.meta || {} };
  }
  const legend = Object.keys(TYPE_COLORS).map((t) => `<span><i style="background:${TYPE_COLORS[t]}"></i>${escapeXml(t)}</span>`).join('');
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>memHub graph</title>
<style>
:root{color-scheme:dark}
body{margin:0;background:#0b0f17;color:#dbe4ff;font:14px/1.45 ui-sans-serif,system-ui,sans-serif}
header{display:flex;gap:16px;align-items:center;padding:12px 18px;border-bottom:1px solid #1c2638;flex-wrap:wrap}
input{background:#111827;border:1px solid #2a3550;color:#dbe4ff;border-radius:8px;padding:7px 10px;min-width:260px}
#legend{display:flex;gap:12px;flex-wrap:wrap;color:#8ea0c0;font-size:12px}
#legend i{display:inline-block;width:9px;height:9px;border-radius:50%;margin-right:5px}
main{display:grid;grid-template-columns:1fr 320px;height:calc(100vh - 62px)}
#canvas{overflow:hidden;display:flex;align-items:center;justify-content:center}
#canvas svg{max-width:100%;max-height:100%}
#side{border-left:1px solid #1c2638;padding:16px;overflow:auto}
#side h2{font-size:15px;margin:0 0 8px}
#side pre{white-space:pre-wrap;word-break:break-word;color:#9fb0cc;font-size:12px}
.hit{filter:drop-shadow(0 0 6px #ffd166)}
</style></head>
<body>
<header><strong>memHub</strong><input id="q" placeholder="filter by label, type or id" autocomplete="off"><div id="legend">${legend}</div></header>
<main><div id="canvas">${svg}</div><aside id="side"><h2>Details</h2><pre id="detail">Click a node.</pre></aside></main>
<script>
const DATA=${JSON.stringify(data)};
const svg=document.querySelector('#canvas svg');
svg.querySelectorAll('circle[fill]').forEach((el)=>{
  const title=el.querySelector('title');
  if(!title) return;
  const label=title.textContent.replace(/ \\([^)]*\\)$/,'');
  const id=Object.keys(DATA).find((k)=>DATA[k].label===label)||null;
  if(id) el.dataset.id=id;
  el.style.cursor='pointer';
  el.addEventListener('click',()=>{ if(!id) return; document.getElementById('detail').textContent=JSON.stringify(DATA[id],null,2); });
});
document.getElementById('q').addEventListener('input',(ev)=>{
  const q=ev.target.value.trim().toLowerCase();
  svg.querySelectorAll('circle[fill]').forEach((el)=>{
    if(!q){el.classList.remove('hit');el.style.opacity='0.9';return;}
    const t=(el.dataset.id||'')+' '+(el.querySelector('title')||{textContent:''}).textContent;
    const ok=t.toLowerCase().includes(q);
    el.style.opacity=ok?'1':'0.08';
    el.classList.toggle('hit',ok);
  });
});
</script></body></html>`;
}

function toJSON(s, analyze) {
  const ns = s.nodes || {};
  return JSON.stringify({
    nodes: Object.keys(ns).sort().map((id) => ({
      id,
      label: ns[id].label || id,
      type: ns[id].type || 'concept',
      meta: ns[id].meta || {},
    })),
    edges: (s.edges || []).map((e) => ({
      source: e.source, target: e.target, type: e.type || 'related', weight: analyze.weightOf(e), confidence: analyze.confidenceOf(e),
    })),
    notes: Object.values(s.notes || {}).map((n) => ({ id: n.id, parent: n.parent, text: n.text, tags: n.tags || [] })),
    communities: analyze.communities(s, 50),
    godNodes: analyze.godNodes(s, 20),
  }, null, 2);
}

function toGraphML(s, analyze) {
  const esc = escapeXml;
  const out = ['<?xml version="1.0" encoding="UTF-8"?>',
    '<graphml xmlns="http://graphml.graphdrawing.org/xmlns">',
    '<key id="label" for="node" attr.name="label" attr.type="string"/>',
    '<key id="type" for="node" attr.name="type" attr.type="string"/>',
    '<key id="etype" for="edge" attr.name="type" attr.type="string"/>',
    '<key id="weight" for="edge" attr.name="weight" attr.type="double"/>',
    '<key id="confidence" for="edge" attr.name="confidence" attr.type="string"/>',
    '<graph id="memhub" edgedefault="directed">'];
  for (const [id, n] of Object.entries(s.nodes || {}).sort((a, b) => (a[0] < b[0] ? -1 : 1))) {
    out.push(`<node id="${esc(id)}"><data key="label">${esc(n.label || id)}</data><data key="type">${esc(n.type || 'concept')}</data></node>`);
  }
  for (const e of s.edges || []) {
    out.push(`<edge source="${esc(e.source)}" target="${esc(e.target)}"><data key="etype">${esc(e.type || 'related')}</data><data key="weight">${analyze.weightOf(e)}</data><data key="confidence">${esc(analyze.confidenceOf(e))}</data></edge>`);
  }
  out.push('</graph></graphml>');
  return out.join('\n');
}

function cypherString(value) {
  return `'${String(value == null ? '' : value).replace(/\\/g, '\\\\').replace(/'/g, "\\'")}'`;
}

function toCypher(s, analyze) {
  const out = ['// memHub graph export'];
  for (const [id, n] of Object.entries(s.nodes || {}).sort((a, b) => (a[0] < b[0] ? -1 : 1))) {
    out.push(`MERGE (n:Node {id:${cypherString(id)}}) SET n.label=${cypherString(n.label || id)}, n.type=${cypherString(n.type || 'concept')};`);
  }
  for (const e of s.edges || []) {
    out.push(`MATCH (a:Node {id:${cypherString(e.source)}}),(b:Node {id:${cypherString(e.target)}}) MERGE (a)-[r:REL {type:${cypherString(e.type || 'related')}}]->(b) SET r.weight=${analyze.weightOf(e)}, r.confidence=${cypherString(analyze.confidenceOf(e))};`);
  }
  return out.join('\n');
}

function markdownFiles(s, analyze, opts) {
  const o = opts || {};
  const obsidian = o.format === 'obsidian';
  const ns = s.nodes || {};
  const parts = analyze.communityPartition(s).slice().sort((a, b) => b.members.length - a.members.length || (a.key < b.key ? -1 : 1));
  const files = {};
  const safe = (x) => String(x).replace(/[^A-Za-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 60) || 'community';
  const indexLines = ['# memHub wiki', '', `Generated from ${Object.keys(ns).length} nodes and ${(s.edges || []).length} edges.`, '', '## Communities', ''];
  parts.forEach((c, i) => {
    const name = `${String(i + 1).padStart(2, '0')}-${safe(c.key)}`;
    files[`${name}.md`] = communityMarkdown(s, analyze, c, i, obsidian);
    indexLines.push(`- [${safe(c.key)}](${name}.md) — ${c.members.length} nodes`);
  });
  const god = analyze.godNodes(s, 20);
  indexLines.push('', '## Hubs', '');
  for (const g of god) indexLines.push(`- **${g.label}** (${g.type}) — score ${g.score}, degree ${g.degree}`);
  files['index.md'] = indexLines.join('\n') + '\n';
  if (obsidian) {
    for (const [name, body] of Object.entries(files)) {
      files[name] = `---\ntags:\n  - memhub\ntype: graph-community\n---\n\n${body}`;
    }
  }
  return files;
}

function communityMarkdown(s, analyze, community, index, obsidian) {
  const ns = s.nodes || {};
  const members = new Set(community.members);
  const edges = (s.edges || []).filter((e) => members.has(e.source) && members.has(e.target));
  const god = analyze.godNodes(s, 10).filter((g) => members.has(g.id));
  const lines = [`# Community ${index + 1}: ${community.key}`, '', `${community.members.length} nodes, ${edges.length} internal edges.`, ''];
  if (god.length) {
    lines.push('## Hubs', '');
    for (const g of god) lines.push(`- **${g.label}** (${g.type})`);
    lines.push('');
  }
  lines.push('## Members', '');
  for (const id of community.members.slice().sort()) {
    const n = ns[id] || {};
    const label = n.label || id;
    const ref = obsidian ? `[[${label}]]` : `\`${id}\``;
    lines.push(`- ${ref} — ${n.type || 'concept'}`);
  }
  const cross = (s.edges || []).filter((e) => members.has(e.source) !== members.has(e.target));
  if (cross.length) {
    lines.push('', '## Cross-community links', '');
    for (const e of cross.slice(0, 30)) {
      const a = (ns[e.source] || {}).label || e.source;
      const b = (ns[e.target] || {}).label || e.target;
      lines.push(`- ${a} —${e.type || 'related'}→ ${b} (${analyze.confidenceOf(e)})`);
    }
  }
  return lines.join('\n') + '\n';
}

function render(s, analyze, format) {
  const f = String(format || 'json').toLowerCase();
  if (f === 'html') return { contentType: 'text/html; charset=utf-8', body: toHTML(s, analyze) };
  if (f === 'svg') return { contentType: 'image/svg+xml', body: toSVG(s, analyze) };
  if (f === 'graphml') return { contentType: 'application/xml; charset=utf-8', body: toGraphML(s, analyze) };
  if (f === 'cypher') return { contentType: 'text/plain; charset=utf-8', body: toCypher(s, analyze) };
  if (f === 'wiki' || f === 'obsidian') return { contentType: 'application/json; charset=utf-8', body: JSON.stringify(markdownFiles(s, analyze, { format: f }), null, 2) };
  return { contentType: 'application/json; charset=utf-8', body: toJSON(s, analyze) };
}

module.exports = { TYPE_COLORS, colorOf, toSVG, toHTML, toJSON, toGraphML, toCypher, markdownFiles, render };
