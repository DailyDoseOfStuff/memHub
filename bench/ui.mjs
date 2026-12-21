#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const TYPES = ['project', 'file', 'function', 'concept', 'decision', 'note', 'session'];
const stores = process.argv.slice(2);
if (!stores.length) {
  console.error('usage: node bench/ui.mjs <store.json> [...]');
  process.exit(1);
}
const wasm = fs.readFileSync(path.join(HERE, '..', 'web', 'memhub_ui.wasm'));
const median = (a) => a.slice().sort((x, y) => x - y)[a.length >> 1];
const rows = [];
for (const file of stores) {
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const X = instance.exports;
  const t0 = performance.now();
  const raw = fs.readFileSync(file, 'utf8');
  const s = JSON.parse(raw);
  const nodes = Array.isArray(s.nodes) ? s.nodes : Object.values(s.nodes);
  const edges = Array.isArray(s.edges) ? s.edges : Object.values(s.edges);
  const parseMs = performance.now() - t0;
  const n = nodes.length;
  const index = new Map();
  const types = new Uint8Array(n);
  const ids = new Array(n);
  nodes.forEach((nd, i) => {
    index.set(nd.id, i);
    ids[i] = nd.id;
    const t = TYPES.indexOf(nd.type);
    types[i] = t < 0 ? 7 : t;
  });
  const pairs = [];
  for (const e of edges) {
    const a = index.get(e.source);
    const b = index.get(e.target);
    if (a !== undefined && b !== undefined) pairs.push(a, b);
  }
  const idBytes = new TextEncoder().encode(ids.join('\n'));
  const m = pairs.length / 2;
  const loads = [];
  for (let r = 0; r < 5; r++) {
    const pt = X.mh_alloc(n || 1);
    const pe = X.mh_alloc(m * 8 || 1);
    const pi = X.mh_alloc(idBytes.length || 1);
    new Uint8Array(X.memory.buffer, pt, n).set(types);
    new Uint32Array(X.memory.buffer, pe, m * 2).set(pairs);
    new Uint8Array(X.memory.buffer, pi, idBytes.length).set(idBytes);
    const a = performance.now();
    X.mh_load(n, pt, m, pe, pi, idBytes.length);
    loads.push(performance.now() - a);
    X.mh_free(pt, n || 1);
    X.mh_free(pe, m * 8 || 1);
    X.mh_free(pi, idBytes.length || 1);
  }
  const W = 1440;
  const H = 900;
  for (let f = 0; f < 60; f++) X.mh_frame(f * 16.7, W, H, 2);
  const frames = [];
  for (let f = 0; f < 600; f++) {
    X.mh_move(400 + (f % 600), 300 + (f % 300));
    const a = performance.now();
    X.mh_frame(1000 + f * 16.7, W, H, 2);
    frames.push(performance.now() - a);
  }
  X.mh_mode(1);
  for (let f = 0; f < 300; f++) X.mh_frame(11000 + f * 16.7, W, H, 2);
  const avg = frames.reduce((a, b) => a + b, 0) / frames.length;
  const p95 = frames.slice().sort((x, y) => x - y)[Math.floor(frames.length * 0.95)];
  rows.push({
    store: path.basename(path.dirname(file)),
    nodes: n,
    edges: m,
    points: X.mh_points(),
    jsonParseMs: +parseMs.toFixed(1),
    buildMs: +median(loads).toFixed(2),
    frameMs: +avg.toFixed(3),
    frameP95Ms: +p95.toFixed(3),
    wasmMemMB: +(X.memory.buffer.byteLength / 1048576).toFixed(1),
  });
}
console.table(rows);
