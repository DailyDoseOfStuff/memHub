// Deterministic layout orchestration. The math lives in layout.rs (exact parity
// for N <= 2000) and layout_bh.rs (parallel 3D Barnes-Hut + SimHash LSH for N > 2000).
use crate::layout;
use crate::layout_bh;
use crate::manager::Manager;
use crate::model::{now_iso, LayoutLink};
use crate::store::GraphStore;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

const SYNC_LIMIT: usize = 400;
const BH_THRESHOLD: usize = 2000;

#[derive(Clone)]
enum VectorSnap {
    Exact(BTreeMap<String, Vec<f64>>),
    Fast(Vec<(String, Vec<f32>)>),
}

#[derive(Clone)]
struct Inputs {
    ids: Vec<String>,
    vectors: VectorSnap,
    hashes: BTreeMap<String, String>,
    types: BTreeMap<String, String>,
    edges: Vec<(String, String, f64)>,
}

fn snapshot(g: &GraphStore) -> Inputs {
    let ids: Vec<String> = g.data.nodes.keys().cloned().collect();
    let use_fast = ids.len() > BH_THRESHOLD;
    let mut hashes = BTreeMap::new();
    let mut types = BTreeMap::new();
    let vectors = if use_fast {
        let mut vecs = Vec::new();
        for id in &ids {
            let n = &g.data.nodes[id];
            types.insert(id.clone(), n.kind.clone());
            if let Some(e) = &n.embedding {
                if !e.v.is_empty() {
                    vecs.push((id.clone(), e.v.iter().map(|&x| x as f32).collect()));
                    hashes.insert(id.clone(), e.hash.clone());
                }
            }
        }
        VectorSnap::Fast(vecs)
    } else {
        let mut vecs = BTreeMap::new();
        for id in &ids {
            let n = &g.data.nodes[id];
            types.insert(id.clone(), n.kind.clone());
            if let Some(e) = &n.embedding {
                if !e.v.is_empty() {
                    vecs.insert(id.clone(), e.v.clone());
                    hashes.insert(id.clone(), e.hash.clone());
                }
            }
        }
        VectorSnap::Exact(vecs)
    };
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

fn compute_all(inp: &Inputs) -> (String, Vec<layout::Link>, BTreeMap<String, [f64; 3]>) {
    let set: BTreeSet<String> = inp.ids.iter().cloned().collect();
    match &inp.vectors {
        VectorSnap::Exact(vectors) => {
            let links = layout::build_links(&set, vectors, &inp.edges, 6, 0.35, 2000);
            let (hash, positions) =
                layout::compute_layout(&inp.ids, &links, vectors, &inp.hashes, Some(&inp.types));
            (hash, links, positions)
        }
        VectorSnap::Fast(vectors) => {
            let links = layout_bh::build_links_fast_f32(&set, vectors, &inp.edges, 6, 0.35);
            let (hash, flat) = layout_bh::compute_layout_bh_flat(
                &inp.ids,
                &links,
                &inp.hashes,
                Some(&inp.types),
                None,
            );
            let mut positions = BTreeMap::new();
            for (id, coord) in inp.ids.iter().zip(flat) {
                positions.insert(id.clone(), coord);
            }
            (hash, links, positions)
        }
    }
}

fn build_hash_and_links(inp: &Inputs) -> (String, Vec<layout::Link>) {
    let set: BTreeSet<String> = inp.ids.iter().cloned().collect();
    match &inp.vectors {
        VectorSnap::Exact(vectors) => {
            let links = layout::build_links(&set, vectors, &inp.edges, 6, 0.35, 2000);
            let hash = layout::layout_hash(vectors, &inp.hashes, &links, Some(&inp.types));
            (hash, links)
        }
        VectorSnap::Fast(vectors) => {
            let links = layout_bh::build_links_fast_f32(&set, vectors, &inp.edges, 6, 0.35);
            let iters = layout_bh::adaptive_iters(inp.ids.len());
            let types_arg = (!inp.types.is_empty()).then_some(&inp.types);
            let hash = layout_bh::layout_hash_bh(&inp.ids, &inp.hashes, &links, types_arg, iters);
            (hash, links)
        }
    }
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
/// blocking HTTP workers on large graphs. Returns `true` when ready.
pub fn ensure_state(mgr: &Arc<Manager>, key: &str) -> bool {
    let Ok(store) = mgr.open(key) else {
        return false;
    };
    let (inp, epoch) = {
        let Ok(mut g) = store.write() else {
            return false;
        };
        if is_fresh(&g) {
            return true;
        }
        if g.layout_running {
            return false;
        }
        let inp = snapshot(&g);
        if inp.ids.len() > SYNC_LIMIT {
            g.layout_running = true;
        }
        (inp, g.layout_epoch)
    };

    if inp.ids.len() <= SYNC_LIMIT {
        let (hash, links) = build_hash_and_links(&inp);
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
        let (hash, links, positions) = compute_all(&inp);
        g.data.layout.hash = Some(hash);
        g.data.layout.positions = positions;
        g.data.layout.links = links_json(&links);
        g.layout_dirty = false;
        g.dirty = true;
        g.json_dirty = true;
        return true;
    }

    let store2 = store.clone();
    let started = Instant::now();
    std::thread::spawn(move || {
        let (hash, links) = build_hash_and_links(&inp);
        {
            let Ok(mut g) = store2.write() else { return };
            if g.layout_epoch != epoch {
                g.layout_running = false;
                return;
            }
            if g.data.layout.hash.as_deref() == Some(hash.as_str())
                && !g.data.layout.positions.is_empty()
            {
                g.data.layout.links = links_json(&links);
                g.layout_dirty = false;
                g.layout_running = false;
                return;
            }
        }
        let (final_hash, positions) = match &inp.vectors {
            VectorSnap::Exact(vectors) => {
                layout::compute_layout(&inp.ids, &links, vectors, &inp.hashes, Some(&inp.types))
            }
            VectorSnap::Fast(_) => {
                let (h, flat) = layout_bh::compute_layout_bh_flat(
                    &inp.ids,
                    &links,
                    &inp.hashes,
                    Some(&inp.types),
                    None,
                );
                let mut pos = BTreeMap::new();
                for (id, coord) in inp.ids.iter().zip(flat) {
                    pos.insert(id.clone(), coord);
                }
                (h, pos)
            }
        };
        if let Ok(mut g) = store2.write() {
            g.layout_running = false;
            if g.layout_epoch != epoch {
                return;
            }
            g.data.layout.hash = Some(final_hash);
            g.data.layout.positions = positions;
            g.data.layout.links = links_json(&links);
            g.layout_dirty = false;
            g.dirty = true;
            g.json_dirty = true;
            g.append_log(
                "layout",
                json!({
                    "nodes": inp.ids.len(),
                    "links": links.len(),
                    "algo": if inp.ids.len() > BH_THRESHOLD { "bh" } else { "exact" },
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

/// Force a synchronous recompute (used by tests and `memhubd recompute-layout`).
pub fn recompute_now(mgr: &Arc<Manager>, key: &str) -> Value {
    let Ok(store) = mgr.open(key) else {
        return json!({ "status": "error" });
    };
    let inp = {
        let Ok(g) = store.read() else {
            return json!({ "status": "error" });
        };
        snapshot(&g)
    };
    let (hash, links, positions) = compute_all(&inp);
    let Ok(mut g) = store.write() else {
        return json!({ "status": "error" });
    };
    g.data.layout.hash = Some(hash);
    g.data.layout.positions = positions;
    g.data.layout.links = links_json(&links);
    g.layout_dirty = false;
    g.layout_running = false;
    g.dirty = true;
    g.json_dirty = true;
    ready_payload(&g)
}
