// Layout worker: layout.computeLayout + mutual-KNN link building over the
// whole graph block the event loop for seconds on large graphs (the UI froze:
// every request queued behind it). The heavy math runs here instead; the main
// process stays responsive. Requires: crypto only, so worker-safe.
const { parentPort, workerData } = require('worker_threads');
const layout = require('./layout');

const { nodes, vec, edges, types } = workerData;
try {
  const links = layout.buildLinks(nodes, vec, edges);
  const ids = Object.keys(nodes).sort();
  const { hash, positions } = layout.computeLayout(ids, links, vec, types);
  parentPort.postMessage({ hash, positions, links });
} catch (err) {
  parentPort.postMessage({ error: err && err.message ? err.message : String(err) });
}
