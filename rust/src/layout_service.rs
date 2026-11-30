// Deterministic layout orchestration. The math lives in layout.rs; this module
// snapshots inputs, caches by hash, and runs large recomputes off-thread.
use crate::layout;
use crate::manager::Manager;
use crate::model::{now_iso, LayoutLink};
use crate::store::GraphStore;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

const SYNC_LIMIT: usize = 400;

#[derive(Clone)]
struct Inputs {
    ids: Vec<String>,
    vectors: BTreeMap<String, Vec<f32>>,
    hashes: BTreeMap<String, String>,
    types: BTreeMap<String, String>,
    edges: Vec<(String, String, f64)>,
}

fn snapshot(g: &GraphStore) -> Inputs {
    let ids: Vec<String> = g.data.nodes.keys().cloned().collect();
    let mut vectors = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    let mut types = BTreeMap::new();
    for id in &ids {
        let n = &g.data.nodes[id];
        types.insert(id.clone(), n.kind.clone());
        if let Some(e) = &n.embedding {
            if !e.v.is_empty() {
                vectors.insert(id.clone(), e.v.clone());
                hashes.insert(id.clone(), e.hash.clone());
            }
        }
    }
    let edges = g
        .data
        .edges
        .iter()
        .map(|e| (e.source.clone(), e.target.clone(), e.weight))
        .collect();
    Inputs {
        ids,
        vectors,
        hashes,
        types,
        edges,
    }
}

fn build_links(inp: &Inputs) -> (String, Vec<layout::Link>) {
    let set: BTreeSet<String> = inp.ids.iter().cloned().collect();
    let links = layout::build_links(&set, &inp.vectors, &inp.edges, 6, 0.35, 2000);
    let hash = layout::layout_hash(
        &inp.vectors,
        &inp.hashes,
        &links,
        Some(&inp.types),
    );
    (hash, links)
}

fn links_json(links: &[layout::Link]) -> Vec<LayoutLink> {
    links
        .iter()
        .map(|l| LayoutLink {
            source: l.source.clone(),
            target: l.target.clone(),
            w: l.w,
            real: if l.real { Some(1) } else { None },
            sim: l.sim,
        })
        .collect()
}

fn ready_payload(g: &GraphStore) -> Value {
    json!({
        "status": "ready",
        "hash": g.data.layout.hash,
        "positions": g.data.layout.positions,
        "links": g.data.layout.links,
    })
}

fn stale_payload(g: &GraphStore) -> Value {
    json!({
        "status": "stale",
        "hash": g.data.layout.hash,
        "positions": g.data.layout.positions,
        "links": g.data.layout.links,
    })
}

pub fn is_fresh(g: &GraphStore) -> bool {
    !g.layout_dirty && g.data.layout.hash.is_some() && !g.data.layout.positions.is_empty()
}

/// Ensure layout computation has run or been kicked off off-thread without
/// allocating a `serde_json::Value` payload. Returns `true` when ready.
pub fn ensure_state(mgr: &Arc<Manager>, key: &str) -> bool {
    let Ok(store) = mgr.open(key) else {
        return false;
    };
    let (inp, epoch) = {
        let Ok(g) = store.read() else {
            return false;
        };
        if is_fresh(&g) {
            return true;
        }
        if g.layout_running {
            return false;
        }
        (snapshot(&g), g.layout_epoch)
    };

    let (hash, links) = build_links(&inp);

    let mut g = match store.write() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if g.layout_epoch != epoch {
        return is_fresh(&g);
    }
    if g.data.layout.hash.as_deref() == Some(hash.as_str())
        && !g.data.layout.positions.is_empty()
    {
        g.data.layout.links = links_json(&links);
        g.layout_dirty = false;
        return true;
    }
    if inp.ids.len() <= SYNC_LIMIT {
        let (hash, positions) =
            layout::compute_layout(&inp.ids, &links, &inp.vectors, &inp.hashes, Some(&inp.types));
        g.data.layout.hash = Some(hash);
        g.data.layout.positions = positions;
        g.data.layout.links = links_json(&links);
        g.layout_dirty = false;
        g.dirty = true;
        g.json_dirty = true;
        return true;
    }

    g.layout_running = true;
    let ids = inp.ids;
    let vectors = inp.vectors;
    let hashes = inp.hashes;
    let types = inp.types;
    drop(g);
    let store2 = store.clone();
    let started = Instant::now();
    std::thread::spawn(move || {
        let (hash, positions) =
            layout::compute_layout(&ids, &links, &vectors, &hashes, Some(&types));
        if let Ok(mut g) = store2.write() {
            g.layout_running = false;
            if g.layout_epoch != epoch {
                return;
            }
            g.data.layout.hash = Some(hash);
            g.data.layout.positions = positions;
            g.data.layout.links = links_json(&links);
            g.layout_dirty = false;
            g.dirty = true;
            g.json_dirty = true;
            g.append_log(
                "layout",
                json!({
                    "nodes": ids.len(),
                    "links": links.len(),
                    "ms": started.elapsed().as_millis() as u64,
                    "at": now_iso(),
                }),
            );
        }
    });
    false
}

/// Ensure a layout exists; returns the HTTP payload. Never blocks more than the
/// synchronous threshold (400 nodes).
pub fn ensure(mgr: &Arc<Manager>, key: &str) -> Value {
    let ready = ensure_state(mgr, key);
    let Ok(store) = mgr.open(key) else {
        return json!({ "status": "stale", "hash": null, "positions": {}, "links": [] });
    };
    let Ok(g) = store.read() else {
        return json!({ "status": "stale", "hash": null, "positions": {}, "links": [] });
    };
    if ready || is_fresh(&g) {
        ready_payload(&g)
    } else {
        stale_payload(&g)
    }
}

/// Force a synchronous recompute (used by tests and `memhubd bench`).
pub fn recompute_now(mgr: &Arc<Manager>, key: &str) -> Value {
    let Ok(store) = mgr.open(key) else {
        return json!({ "status": "error" });
    };
    let Ok(mut g) = store.write() else {
        return json!({ "status": "error" });
    };
    let inp = snapshot(&g);
    let (_, links) = build_links(&inp);
    let (hash, positions) =
        layout::compute_layout(&inp.ids, &links, &inp.vectors, &inp.hashes, Some(&inp.types));
    g.data.layout.hash = Some(hash);
    g.data.layout.positions = positions;
    g.data.layout.links = links_json(&links);
    g.layout_dirty = false;
    g.layout_running = false;
    g.dirty = true;
    g.json_dirty = true;
    ready_payload(&g)
}
