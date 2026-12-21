#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';

const args = Object.fromEntries(process.argv.slice(2).map((a, i, all) => a.startsWith('--') ? [a.slice(2), all[i + 1]] : null).filter(Boolean));
const N = Number(args.nodes || 10000);
const out = path.resolve(args.out || `bench/.data/ui-${N}`);
let seed = 1;
const rnd = () => ((seed = (seed * 1103515245 + 12345) >>> 0) / 4294967296);
const pick = (n) => Math.floor(rnd() * n);
const t0 = Date.parse('2026-12-01T00:00:00Z');
const iso = (k) => new Date(t0 + k * 61000).toISOString();

const nodes = {};
const edges = [];
const notes = {};
const ids = [];
const add = (id, type, label) => {
  nodes[id] = { id, type, label, meta: {}, createdAt: iso(ids.length), updatedAt: iso(ids.length) };
  ids.push(id);
};
const link = (a, b, type) => edges.push({ id: `edge:${a}::${b}::${type}`, source: a, target: b, type, weight: 1, meta: {}, createdAt: iso(edges.length) });

const projects = Math.max(3, Math.round(N / 2500));
for (let p = 0; p < projects; p++) add(`project:p${p}`, 'project', `Project ${p}`);
let k = 0;
while (ids.length < N) {
  const p = k % projects;
  const r = rnd();
  const type = r < 0.38 ? 'file' : r < 0.7 ? 'function' : r < 0.93 ? 'concept' : 'decision';
  const id = `${type}:p${p}/n${k}`;
  add(id, type, `${type} ${k}`);
  const peers = ids.length - projects;
  link(type === 'file' ? `project:p${p}` : ids[projects + Math.max(0, peers - 1 - pick(Math.min(peers, 400)))], id, 'contains');
  if (peers > 10 && rnd() < 0.9) link(id, ids[projects + pick(peers - 1)], 'relates');
  if (rnd() < 0.5) notes[`note:${k}`] = ({ id: `note:${k}`, parent: id, text: `Note about ${type} ${k}`, tags: [], model: 'bench', session: null, createdAt: iso(k), updatedAt: iso(k) });
  k++;
}
fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(path.join(out, 'store.json'), JSON.stringify({ version: 1, nodes, edges, notes, sessions: {}, log: [], layout: {}, tokens: { all: { calls: 0, used: 0, saved: 0 }, sessions: {} } }));
console.log(`[ui-seed] ${ids.length} nodes, ${edges.length} edges, ${Object.keys(notes).length} notes -> ${out}`);
