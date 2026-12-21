//! Graph intelligence on top of [`GraphStore`]: hubs (god nodes), deterministic
//! greedy-modularity communities, surprising cross-community bridges, import
//! cycles, shortest paths, node explanations, scoped subgraphs, and full
//! graph summary reports.
//!
//! Ported from `server/src/analyze.js` with index-based inner loops so
//! 10k-100k node graphs complete in milliseconds.

use crate::model::{Edge, Node};
use crate::store::GraphStore;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const CONFIDENCE_EXTRACTED: f64 = 1.0;
const CONFIDENCE_INFERRED: f64 = 0.6;
const LOUVAIN_RESOLUTION: f64 = 0.08;
const LOUVAIN_PASSES: usize = 10;
const MIN_COMMUNITY_SIZE: usize = 4;

/// Edge confidence tag: `"INFERRED"` when `meta.confidence == "INFERRED"`,
/// otherwise `"EXTRACTED"`.
pub fn confidence_of(e: &Edge) -> &'static str {
    match e.meta.get("confidence").and_then(|v| v.as_str()) {
        Some("INFERRED") => "INFERRED",
        _ => "EXTRACTED",
    }
}

#[inline]
fn confidence_factor(e: &Edge) -> f64 {
    if confidence_of(e) == "INFERRED" {
        CONFIDENCE_INFERRED
    } else {
        CONFIDENCE_EXTRACTED
    }
}

/// Finite positive edge weight, defaulting to `1.0` otherwise.
pub fn weight_of(e: &Edge) -> f64 {
    if e.weight.is_finite() && e.weight > 0.0 {
        e.weight
    } else {
        1.0
    }
}

#[inline]
fn is_structural(kind: &str) -> bool {
    matches!(
        kind,
        "defines" | "contains" | "imports" | "calls" | "inherits" | "mixes_in" | "depends-on"
    )
}

#[inline]
fn is_import_edge(kind: &str) -> bool {
    matches!(
        kind,
        "imports" | "import" | "calls" | "call" | "depends-on" | "depends_on" | "inherits" | "extends"
    )
}

#[inline]
fn round2(v: f64) -> f64 {
    let r = (v * 100.0 + 0.5).floor() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

#[inline]
fn round3(v: f64) -> f64 {
    let r = (v * 1000.0 + 0.5).floor() / 1000.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

#[inline]
fn node_label(n: &Node) -> &str {
    if n.label.is_empty() {
        &n.id
    } else {
        &n.label
    }
}

#[inline]
fn node_type(n: &Node) -> &str {
    if n.kind.is_empty() {
        "concept"
    } else {
        &n.kind
    }
}

#[inline]
fn edge_type(e: &Edge) -> &str {
    if e.kind.is_empty() {
        "related"
    } else {
        &e.kind
    }
}

fn degree_map(g: &GraphStore) -> HashMap<&str, usize> {
    let mut deg: HashMap<&str, usize> = HashMap::with_capacity(g.data.nodes.len());
    for e in &g.data.edges {
        if e.source.is_empty() || e.target.is_empty() {
            continue;
        }
        *deg.entry(e.source.as_str()).or_insert(0) += 1;
        if e.target != e.source {
            *deg.entry(e.target.as_str()).or_insert(0) += 1;
        }
    }
    deg
}

/// Weighted, confidence-aware hub ranking. Structural edges count 1.5x.
///
/// `limit` is clamped to `1..=200` (default `10`).
pub fn god_nodes(g: &GraphStore, limit: Option<usize>) -> Vec<Value> {
    let k = limit.unwrap_or(10).clamp(1, 200);
    let mut score: HashMap<&str, f64> = HashMap::with_capacity(g.data.nodes.len());
    let mut degree: HashMap<&str, usize> = HashMap::with_capacity(g.data.nodes.len());

    for e in &g.data.edges {
        if e.source.is_empty() || e.target.is_empty() {
            continue;
        }
        let bonus = if is_structural(&e.kind) { 1.5 } else { 1.0 };
        let v = weight_of(e) * confidence_factor(e) * bonus;
        *score.entry(e.source.as_str()).or_insert(0.0) += v;
        *degree.entry(e.source.as_str()).or_insert(0) += 1;
        if e.target != e.source {
            *score.entry(e.target.as_str()).or_insert(0.0) += v;
            *degree.entry(e.target.as_str()).or_insert(0) += 1;
        }
    }

    struct Row<'a> {
        id: &'a str,
        label: &'a str,
        kind: &'a str,
        score: f64,
        degree: usize,
    }

    let mut rows: Vec<Row<'_>> = score
        .into_iter()
        .filter_map(|(id, sc)| {
            let n = g.data.nodes.get(id)?;
            Some(Row {
                id,
                label: node_label(n),
                kind: node_type(n),
                score: round2(sc),
                degree: degree.get(id).copied().unwrap_or(0),
            })
        })
        .collect();

    rows.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.degree.cmp(&a.degree))
            .then_with(|| a.id.cmp(b.id))
    });
    rows.truncate(k);
    rows.into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "label": r.label,
                "type": r.kind,
                "score": r.score,
                "degree": r.degree,
            })
        })
        .collect()
}

/// Deterministic greedy-modularity Louvain local moving with `RESOLUTION = 0.08`,
/// up to 10 passes over sorted node ids, and `MIN_SIZE = 4` folding into each
/// small group's strongest neighbor community.
pub fn community_partition(g: &GraphStore) -> Vec<(String, Vec<String>)> {
    let n = g.data.nodes.len();
    if n == 0 {
        return Vec::new();
    }

    // `g.data.nodes` is a BTreeMap, so keys are already sorted ascending.
    // Because community keys are initial node ids, comparing usize indices
    // preserves string lexicographic tie-breaking (`ids[a] < ids[b]` <=> `a < b`).
    let ids: Vec<&str> = g.data.nodes.keys().map(|s| s.as_str()).collect();
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, &id) in ids.iter().enumerate() {
        id_to_idx.insert(id, i);
    }

    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut k: Vec<f64> = vec![0.0; n];
    let mut m2: f64 = 0.0;

    for e in &g.data.edges {
        if e.source.is_empty() || e.target.is_empty() {
            continue;
        }
        let w = weight_of(e) * confidence_factor(e);
        m2 += 2.0 * w;
        let si = id_to_idx.get(e.source.as_str()).copied();
        let ti = id_to_idx.get(e.target.as_str()).copied();
        if let Some(s) = si {
            k[s] += w;
        }
        if let Some(t) = ti {
            k[t] += w;
        }
        if let (Some(s), Some(t)) = (si, ti) {
            adj[s].push((t, w));
            if s != t {
                adj[t].push((s, w));
            }
        }
    }

    let mut comm: Vec<usize> = (0..n).collect();
    let mut tot: Vec<f64> = k.clone();

    let mut weights: Vec<f64> = vec![0.0; n];
    let mut seen_stamp: Vec<u32> = vec![0; n];
    let mut stamp: u32 = 0;
    let mut touched: Vec<usize> = Vec::new();

    if m2 > 0.0 {
        for _ in 0..LOUVAIN_PASSES {
            let mut moved = 0usize;
            for i in 0..n {
                let ki = k[i];
                if ki == 0.0 {
                    continue;
                }
                let cur = comm[i];
                stamp = stamp.wrapping_add(1);
                if stamp == 0 {
                    seen_stamp.fill(0);
                    stamp = 1;
                }
                touched.clear();
                for &(nb, w) in &adj[i] {
                    let c = comm[nb];
                    if seen_stamp[c] != stamp {
                        seen_stamp[c] = stamp;
                        weights[c] = w;
                        touched.push(c);
                    } else {
                        weights[c] += w;
                    }
                }

                let cur_w = if seen_stamp[cur] == stamp {
                    weights[cur]
                } else {
                    0.0
                };
                let mut best = cur;
                let mut best_gain = cur_w - (LOUVAIN_RESOLUTION * ki * tot[cur]) / m2;

                for &c in &touched {
                    if c == cur {
                        continue;
                    }
                    let gain = weights[c] - (LOUVAIN_RESOLUTION * ki * tot[c]) / m2;
                    if gain > best_gain + 1e-12
                        || ((gain - best_gain).abs() <= 1e-12 && c < best)
                    {
                        best = c;
                        best_gain = gain;
                    }
                }

                if best != cur {
                    tot[cur] -= ki;
                    tot[best] += ki;
                    comm[i] = best;
                    moved += 1;
                }
            }
            if moved == 0 {
                break;
            }
        }
    }

    let mut group_members: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut group_alive: Vec<bool> = vec![false; n];
    let mut order: Vec<usize> = Vec::new();
    let mut group_of: Vec<usize> = comm.clone();

    for i in 0..n {
        let c = comm[i];
        if !group_alive[c] {
            group_alive[c] = true;
            order.push(c);
        }
        group_members[c].push(i);
    }

    let mut small: Vec<(usize, usize)> = order
        .iter()
        .copied()
        .filter(|&c| group_members[c].len() < MIN_COMMUNITY_SIZE)
        .map(|c| (c, group_members[c].len()))
        .collect();
    small.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    for (key, _) in small {
        if !group_alive[key] {
            continue;
        }
        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            seen_stamp.fill(0);
            stamp = 1;
        }
        touched.clear();
        for &id in &group_members[key] {
            for &(nb, w) in &adj[id] {
                let c = group_of[nb];
                if c == key {
                    continue;
                }
                if seen_stamp[c] != stamp {
                    seen_stamp[c] = stamp;
                    weights[c] = w;
                    touched.push(c);
                } else {
                    weights[c] += w;
                }
            }
        }

        let mut target: Option<usize> = None;
        let mut best_w = -1.0f64;
        for &c in &touched {
            let w = weights[c];
            if w > best_w || (w == best_w && target.map_or(true, |t| c < t)) {
                target = Some(c);
                best_w = w;
            }
        }

        if let Some(t) = target {
            let members = std::mem::take(&mut group_members[key]);
            for &id in &members {
                group_of[id] = t;
            }
            group_members[t].extend(members);
            group_alive[key] = false;
        }
    }

    order
        .into_iter()
        .filter(|&c| group_alive[c])
        .map(|c| {
            let key = ids[c].to_string();
            let members = group_members[c]
                .iter()
                .map(|&m| ids[m].to_string())
                .collect();
            (key, members)
        })
        .collect()
}

/// Ranked communities with cohesion and up to 20 sample members each.
///
/// `limit` is clamped to `1..=500` (default `50`).
pub fn communities(g: &GraphStore, limit: Option<usize>) -> Vec<Value> {
    let cap = limit.unwrap_or(50).clamp(1, 500);
    let deg = degree_map(g);

    struct Group {
        key: String,
        members: Vec<String>,
        anchor: String,
    }

    let mut sorted: Vec<Group> = community_partition(g)
        .into_iter()
        .filter(|(_, members)| !members.is_empty())
        .map(|(key, members)| {
            let mut anchor_idx = 0usize;
            let mut best_deg = deg.get(members[0].as_str()).copied().unwrap_or(0);
            for (idx, m) in members.iter().enumerate().skip(1) {
                let d = deg.get(m.as_str()).copied().unwrap_or(0);
                if d > best_deg || (d == best_deg && m < &members[anchor_idx]) {
                    best_deg = d;
                    anchor_idx = idx;
                }
            }
            let anchor = members[anchor_idx].clone();
            Group {
                key,
                members,
                anchor,
            }
        })
        .collect();

    sorted.sort_by(|a, b| {
        b.members
            .len()
            .cmp(&a.members.len())
            .then_with(|| a.key.cmp(&b.key))
    });
    sorted.truncate(cap);

    // Count internal edges across all returned communities in a single O(E) pass.
    let mut member_comm: HashMap<&str, usize> = HashMap::new();
    for (ci, grp) in sorted.iter().enumerate() {
        for m in &grp.members {
            member_comm.insert(m.as_str(), ci);
        }
    }
    let mut internal_counts = vec![0usize; sorted.len()];
    for e in &g.data.edges {
        if let (Some(&ca), Some(&cb)) = (
            member_comm.get(e.source.as_str()),
            member_comm.get(e.target.as_str()),
        ) {
            if ca == cb {
                internal_counts[ca] += 1;
            }
        }
    }

    sorted
        .into_iter()
        .enumerate()
        .map(|(i, grp)| {
            let len = grp.members.len();
            let possible = if len > 1 {
                (len as f64 * (len - 1) as f64) / 2.0
            } else {
                1.0
            };
            let cohesion = round3(internal_counts[i] as f64 / possible);
            let label = match g.data.nodes.get(&grp.anchor) {
                Some(n) if !n.label.is_empty() => n.label.clone(),
                Some(n) if !n.kind.is_empty() => n.kind.clone(),
                _ => grp.key.clone(),
            };
            let sample: Vec<String> = grp.members.into_iter().take(20).collect();
            json!({
                "id": format!("c{}", i + 1),
                "label": label,
                "size": len,
                "cohesion": cohesion,
                "anchor": grp.anchor,
                "members": sample,
            })
        })
        .collect()
}

/// Cross-community bridges ranked so low-degree endpoints and structural edges win.
///
/// `limit` is clamped to `1..=100` (default `10`).
pub fn surprising_connections(g: &GraphStore, limit: Option<usize>) -> Vec<Value> {
    let k = limit.unwrap_or(10).clamp(1, 100);
    let partition = community_partition(g);
    let mut full: HashMap<String, String> = HashMap::with_capacity(g.data.nodes.len());
    for (key, members) in partition {
        for id in members {
            full.insert(id, key.clone());
        }
    }
    let deg = degree_map(g);

    struct Row<'a> {
        source: &'a str,
        target: &'a str,
        source_label: &'a str,
        target_label: &'a str,
        kind: &'a str,
        confidence: &'static str,
        comm_a: &'a str,
        comm_b: &'a str,
        score: f64,
    }

    let mut rows: Vec<Row<'_>> = Vec::new();
    for e in &g.data.edges {
        let Some(a) = full.get(e.source.as_str()) else {
            continue;
        };
        let Some(b) = full.get(e.target.as_str()) else {
            continue;
        };
        if a == b {
            continue;
        }
        let da = deg.get(e.source.as_str()).copied().unwrap_or(0).max(1);
        let db = deg.get(e.target.as_str()).copied().unwrap_or(0).max(1);
        let base = weight_of(e) * confidence_factor(e);
        let bonus = if is_structural(&e.kind) { 1.4 } else { 1.0 };
        let score = round3((base * bonus) / (1.0 + da.min(db) as f64));
        let source_label = g
            .data
            .nodes
            .get(e.source.as_str())
            .map(node_label)
            .unwrap_or(e.source.as_str());
        let target_label = g
            .data
            .nodes
            .get(e.target.as_str())
            .map(node_label)
            .unwrap_or(e.target.as_str());
        rows.push(Row {
            source: e.source.as_str(),
            target: e.target.as_str(),
            source_label,
            target_label,
            kind: edge_type(e),
            confidence: confidence_of(e),
            comm_a: a.as_str(),
            comm_b: b.as_str(),
            score,
        });
    }

    rows.sort_by(|x, y| {
        y.score
            .partial_cmp(&x.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| x.source.cmp(y.source))
            .then_with(|| x.target.cmp(y.target))
    });
    rows.truncate(k);
    rows.into_iter()
        .map(|r| {
            json!({
                "source": r.source,
                "target": r.target,
                "sourceLabel": r.source_label,
                "targetLabel": r.target_label,
                "type": r.kind,
                "confidence": r.confidence,
                "communities": [r.comm_a, r.comm_b],
                "score": r.score,
            })
        })
        .collect()
}

/// Iterative cycle detection over directed import/call/dependency/inheritance edges.
///
/// `limit` is clamped to `1..=100` (default `10`). Uses an explicit stack so deep
/// chains on 100k-node graphs never overflow the call stack.
pub fn find_import_cycles(g: &GraphStore, limit: Option<usize>) -> Vec<Value> {
    let k = limit.unwrap_or(10).clamp(1, 100);
    let mut out_map: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut id_set: BTreeMap<&str, usize> = BTreeMap::new();

    for e in &g.data.edges {
        if !is_import_edge(&e.kind) || e.source.is_empty() || e.target.is_empty() {
            continue;
        }
        out_map
            .entry(e.source.as_str())
            .or_default()
            .push(e.target.as_str());
        id_set.insert(e.source.as_str(), 0);
        id_set.insert(e.target.as_str(), 0);
    }

    if out_map.is_empty() {
        return Vec::new();
    }

    let mut all_ids: Vec<&str> = Vec::with_capacity(id_set.len());
    for (idx, (id, slot)) in id_set.iter_mut().enumerate() {
        *slot = idx;
        all_ids.push(*id);
    }
    let m = all_ids.len();
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); m];
    let mut roots: Vec<usize> = Vec::with_capacity(out_map.len());
    for (src, targets) in out_map {
        let u = id_set[src];
        roots.push(u);
        let list = &mut out[u];
        for t in targets {
            list.push(id_set[t]);
        }
        list.sort_unstable();
    }

    let mut color = vec![0u8; m];
    let mut in_path_pos = vec![-1isize; m];
    let mut path_stack: Vec<usize> = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut cycles: Vec<Vec<usize>> = Vec::new();
    let mut seen: HashSet<Vec<usize>> = HashSet::new();

    for root in roots {
        if cycles.len() >= k {
            break;
        }
        if color[root] != 0 {
            continue;
        }
        color[root] = 1;
        in_path_pos[root] = path_stack.len() as isize;
        path_stack.push(root);
        frames.push((root, 0));

        while let Some((u, pos)) = frames.last_mut() {
            let u = *u;
            if cycles.len() >= k || *pos >= out[u].len() {
                frames.pop();
                path_stack.pop();
                in_path_pos[u] = -1;
                color[u] = 2;
                continue;
            }
            let next = out[u][*pos];
            *pos += 1;
            if color[next] == 0 {
                color[next] = 1;
                in_path_pos[next] = path_stack.len() as isize;
                path_stack.push(next);
                frames.push((next, 0));
            } else if color[next] == 1 {
                let at = in_path_pos[next] as usize;
                let mut cycle = path_stack[at..].to_vec();
                cycle.push(next);
                let mut key = cycle.clone();
                key.sort_unstable();
                if seen.insert(key) {
                    cycles.push(cycle);
                }
            }
        }
    }

    cycles
        .into_iter()
        .map(|path| {
            let hops = path.len().saturating_sub(1);
            let nodes: Vec<Value> = path
                .into_iter()
                .map(|idx| {
                    let id = all_ids[idx];
                    match g.data.nodes.get(id) {
                        Some(n) => json!({
                            "id": id,
                            "label": node_label(n),
                            "type": node_type(n),
                        }),
                        None => json!({
                            "id": id,
                            "label": id,
                            "type": "concept",
                        }),
                    }
                })
                .collect();
            json!({
                "hops": hops,
                "nodes": nodes,
            })
        })
        .collect()
}

/// Resolve an exact id, else a unique case-insensitive id, else a unique
/// case-insensitive label match.
pub fn resolve_node(g: &GraphStore, raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if g.data.nodes.contains_key(raw) {
        return Some(raw.to_string());
    }
    let low = raw.to_lowercase();

    let mut id_match: Option<&str> = None;
    for id in g.data.nodes.keys() {
        if id.to_lowercase() == low {
            if id_match.is_some() {
                id_match = None;
                break;
            }
            id_match = Some(id.as_str());
        }
    }
    if let Some(id) = id_match {
        return Some(id.to_string());
    }

    let mut label_match: Option<&str> = None;
    for n in g.data.nodes.values() {
        if n.label.to_lowercase() == low {
            if label_match.is_some() {
                return None;
            }
            label_match = Some(n.id.as_str());
        }
    }
    label_match.map(|s| s.to_string())
}

/// Unweighted BFS shortest path between two resolved nodes, reporting weakest-hop
/// confidence (`"INFERRED"` if any traversed edge is inferred, else `"EXTRACTED"`).
pub fn shortest_path(g: &GraphStore, from: &str, to: &str) -> Value {
    let src = resolve_node(g, from);
    let dst = resolve_node(g, to);
    if src.is_none() || dst.is_none() {
        let err = if src.is_none() {
            format!("node not found: {}", from)
        } else {
            format!("node not found: {}", to)
        };
        return json!({ "error": err, "from": src, "to": dst });
    }
    let src = src.unwrap();
    let dst = dst.unwrap();
    if src == dst {
        return json!({
            "from": src,
            "to": dst,
            "hops": 0,
            "confidence": "EXTRACTED",
            "path": [{ "id": src }],
            "edges": [],
        });
    }

    let mut prev: HashMap<&str, Option<(&str, usize)>> = HashMap::new();
    prev.insert(src.as_str(), None);
    let mut queue: VecDeque<&str> = VecDeque::new();
    queue.push_back(src.as_str());

    while let Some(id) = queue.pop_front() {
        if id == dst.as_str() {
            break;
        }
        let Some(links) = g.adj.get(id) else {
            continue;
        };
        for link in links {
            if prev.contains_key(link.other.as_str()) {
                continue;
            }
            let Some(&eidx) = g.edge_idx.get(&link.edge_id) else {
                continue;
            };
            prev.insert(link.other.as_str(), Some((id, eidx)));
            queue.push_back(link.other.as_str());
        }
    }

    if !prev.contains_key(dst.as_str()) {
        return json!({
            "from": src,
            "to": dst,
            "hops": Value::Null,
            "path": [],
            "edges": [],
            "error": "no path",
        });
    }

    let mut nodes: Vec<Value> = Vec::new();
    let mut edges: Vec<Value> = Vec::new();
    let mut has_inferred = false;
    let mut cur: Option<&str> = Some(dst.as_str());

    while let Some(cid) = cur {
        let node_val = match g.data.nodes.get(cid) {
            Some(n) => json!({ "id": cid, "label": node_label(n), "type": node_type(n) }),
            None => json!({ "id": cid, "label": cid, "type": "concept" }),
        };
        nodes.push(node_val);
        match prev.get(cid).copied().flatten() {
            Some((pid, eidx)) => {
                let e = &g.data.edges[eidx];
                let conf = confidence_of(e);
                if conf == "INFERRED" {
                    has_inferred = true;
                }
                edges.push(json!({
                    "source": pid,
                    "target": cid,
                    "type": edge_type(e),
                    "weight": weight_of(e),
                    "confidence": conf,
                }));
                cur = Some(pid);
            }
            None => {
                cur = None;
            }
        }
    }

    nodes.reverse();
    edges.reverse();
    let hops = edges.len();
    let confidence = if has_inferred { "INFERRED" } else { "EXTRACTED" };

    json!({
        "from": src,
        "to": dst,
        "hops": hops,
        "confidence": confidence,
        "path": nodes,
        "edges": edges,
    })
}

/// Detailed report for a single node: metadata, degree, community membership,
/// attached notes count, edge-type histogram, and top-15 strongest neighbors.
pub fn explain(g: &GraphStore, raw_id: &str) -> Value {
    let Some(id) = resolve_node(g, raw_id) else {
        return json!({ "error": format!("node not found: {}", raw_id) });
    };
    let n = &g.data.nodes[&id];

    let mut links: Vec<(&str, &Edge)> = g
        .adj
        .get(&id)
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    let &eidx = g.edge_idx.get(&a.edge_id)?;
                    let e = g.data.edges.get(eidx)?;
                    Some((a.other.as_str(), e))
                })
                .collect()
        })
        .unwrap_or_default();

    links.sort_by(|a, b| {
        weight_of(b.1)
            .partial_cmp(&weight_of(a.1))
            .unwrap_or(Ordering::Equal)
    });

    let partition = community_partition(g);
    let mut community = Value::Null;
    for (index, (key, members)) in partition.iter().enumerate() {
        if members.iter().any(|m| m == &id) {
            community = json!({
                "id": format!("c{}", index + 1),
                "key": key,
                "size": members.len(),
            });
            break;
        }
    }

    let notes_count = g.notes_of(&id).len();
    let mut types: HashMap<&str, usize> = HashMap::new();
    for &(_, e) in &links {
        *types.entry(edge_type(e)).or_insert(0) += 1;
    }
    let mut edge_types: Vec<(&str, usize)> = types.into_iter().collect();
    edge_types.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let neighbors: Vec<Value> = links
        .iter()
        .take(15)
        .map(|&(other, e)| {
            let (label, kind) = match g.data.nodes.get(other) {
                Some(nb) => (node_label(nb), node_type(nb)),
                None => (other, "concept"),
            };
            let dir = if e.source == id { "out" } else { "in" };
            json!({
                "id": other,
                "label": label,
                "type": kind,
                "edge": edge_type(e),
                "weight": weight_of(e),
                "confidence": confidence_of(e),
                "direction": dir,
            })
        })
        .collect();

    let meta = if n.meta.is_null() {
        json!({})
    } else {
        n.meta.clone()
    };

    json!({
        "id": id,
        "label": node_label(n),
        "type": node_type(n),
        "meta": meta,
        "degree": links.len(),
        "community": community,
        "notes": notes_count,
        "edgeTypes": edge_types
            .into_iter()
            .map(|(t, c)| json!({ "type": t, "count": c }))
            .collect::<Vec<Value>>(),
        "neighbors": neighbors,
    })
}

/// Bounded BFS subgraph expansion around ranked search hits.
///
/// `hops` is clamped to `0..=2` (default `1`), `limit` to `1..=500` (default `40`).
pub fn scope(g: &GraphStore, hits: &[Value], hops: Option<usize>, limit: Option<usize>) -> Value {
    let hops = hops.unwrap_or(1).clamp(0, 2);
    let max_nodes = limit.unwrap_or(40).clamp(1, 500);

    let mut picked: HashMap<String, usize> = HashMap::new();
    let mut nodes: Vec<Value> = Vec::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();

    for hit in hits {
        if nodes.len() >= max_nodes {
            break;
        }
        let Some(id) = hit.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(n) = g.data.nodes.get(id) else {
            continue;
        };
        if picked.contains_key(id) {
            continue;
        }
        let score = hit.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        picked.insert(id.to_string(), 0);
        nodes.push(json!({
            "id": id,
            "label": node_label(n),
            "type": node_type(n),
            "score": score,
            "depth": 0,
        }));
        queue.push_back((id.to_string(), 0));
    }

    while let Some((id, depth)) = queue.pop_front() {
        if nodes.len() >= max_nodes {
            break;
        }
        if depth >= hops {
            continue;
        }
        let Some(links) = g.adj.get(&id) else {
            continue;
        };
        for link in links {
            if nodes.len() >= max_nodes {
                break;
            }
            if picked.contains_key(&link.other) {
                continue;
            }
            let (label, kind) = match g.data.nodes.get(&link.other) {
                Some(n) => (node_label(n), node_type(n)),
                None => (link.other.as_str(), "concept"),
            };
            let next_depth = depth + 1;
            picked.insert(link.other.clone(), next_depth);
            nodes.push(json!({
                "id": link.other,
                "label": label,
                "type": kind,
                "score": 0,
                "depth": next_depth,
            }));
            queue.push_back((link.other.clone(), next_depth));
        }
    }

    let edges: Vec<Value> = g
        .data
        .edges
        .iter()
        .filter(|e| picked.contains_key(&e.source) && picked.contains_key(&e.target))
        .map(|e| {
            json!({
                "source": e.source,
                "target": e.target,
                "type": edge_type(e),
                "weight": weight_of(e),
                "confidence": confidence_of(e),
            })
        })
        .collect();

    json!({
        "nodes": nodes,
        "edges": edges,
    })
}

/// Combined graph intelligence summary: counts, confidence breakdown, god nodes,
/// communities, import cycles, and surprising cross-community connections.
pub fn summary(
    g: &GraphStore,
    god: Option<usize>,
    comms: Option<usize>,
    cycles: Option<usize>,
    surprising: Option<usize>,
) -> Value {
    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    for n in g.data.nodes.values() {
        *type_counts.entry(node_type(n).to_string()).or_insert(0) += 1;
    }

    let mut edge_types: BTreeMap<String, usize> = BTreeMap::new();
    let mut extracted = 0usize;
    let mut inferred = 0usize;
    for e in &g.data.edges {
        *edge_types.entry(edge_type(e).to_string()).or_insert(0) += 1;
        if confidence_of(e) == "INFERRED" {
            inferred += 1;
        } else {
            extracted += 1;
        }
    }

    json!({
        "nodes": g.data.nodes.len(),
        "edges": g.data.edges.len(),
        "notes": g.data.notes.len(),
        "nodeTypes": type_counts,
        "edgeTypes": edge_types,
        "confidence": { "extracted": extracted, "inferred": inferred },
        "godNodes": god_nodes(g, Some(god.unwrap_or(10))),
        "communities": communities(g, Some(comms.unwrap_or(20))),
        "cycles": find_import_cycles(g, Some(cycles.unwrap_or(10))),
        "surprising": surprising_connections(g, Some(surprising.unwrap_or(10))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StoreData;
    use std::path::PathBuf;

    fn make_store(nodes: &[(&str, &str, &str)], edges: &[(&str, &str, &str, f64, Option<&str>)]) -> GraphStore {
        let mut data = StoreData::default();
        for &(id, kind, label) in nodes {
            data.nodes.insert(
                id.to_string(),
                Node {
                    id: id.to_string(),
                    kind: kind.to_string(),
                    label: label.to_string(),
                    meta: json!({}),
                    ..Default::default()
                },
            );
        }
        for (i, &(src, dst, kind, w, conf)) in edges.iter().enumerate() {
            let meta = match conf {
                Some(c) => json!({ "confidence": c }),
                None => json!({}),
            };
            data.edges.push(Edge {
                id: format!("e{}", i),
                source: src.to_string(),
                target: dst.to_string(),
                kind: kind.to_string(),
                weight: w,
                meta,
                ..Default::default()
            });
        }
        GraphStore::from_data("test", "test", PathBuf::from("."), data, false)
    }

    #[test]
    fn confidence_and_weight_defaults() {
        let e1 = Edge::default();
        assert_eq!(confidence_of(&e1), "EXTRACTED");
        assert_eq!(weight_of(&e1), 1.0);

        let e2 = Edge {
            weight: 2.5,
            meta: json!({ "confidence": "INFERRED" }),
            ..Default::default()
        };
        assert_eq!(confidence_of(&e2), "INFERRED");
        assert_eq!(weight_of(&e2), 2.5);

        let e3 = Edge {
            weight: f64::NAN,
            ..Default::default()
        };
        assert_eq!(weight_of(&e3), 1.0);

        let e4 = Edge {
            weight: -3.0,
            ..Default::default()
        };
        assert_eq!(weight_of(&e4), 1.0);
    }

    #[test]
    fn hubs_communities_cycles_paths_explain_scope() {
        let g = make_store(
            &[
                ("project:p", "project", "P"),
                ("file:a", "file", "a.js"),
                ("file:b", "file", "b.js"),
                ("file:c", "file", "c.js"),
            ],
            &[
                ("project:p", "file:a", "contains", 1.0, None),
                ("file:a", "file:b", "imports", 2.0, Some("EXTRACTED")),
                ("file:b", "file:c", "imports", 2.0, Some("EXTRACTED")),
                ("file:c", "file:a", "imports", 2.0, Some("EXTRACTED")),
                ("file:a", "file:c", "used-in", 1.0, Some("INFERRED")),
            ],
        );

        let hubs = god_nodes(&g, Some(3));
        assert_eq!(hubs.len(), 3);
        // file:a has: contains(1*1*1.5) + imports(2*1*1.5)*2 + used-in(1*0.6*1) = 8.1
        assert_eq!(hubs[0]["id"], "file:a");
        assert_eq!(hubs[0]["score"], 8.1);

        let comms = communities(&g, Some(10));
        assert_eq!(comms.len(), 1);
        assert_eq!(comms[0]["size"], 4);

        let cycles = find_import_cycles(&g, Some(5));
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0]["hops"], 3);

        let p = shortest_path(&g, "project:p", "file:c");
        assert_eq!(p["hops"], 2);
        assert_eq!(p["confidence"], "EXTRACTED");
        assert_eq!(p["path"][0]["id"], "project:p");

        let ex = explain(&g, "a.js");
        assert_eq!(ex["id"], "file:a");
        assert_eq!(ex["degree"], 4);

        let sc = scope(&g, &[json!({ "id": "file:a", "score": 1.0 })], Some(1), Some(10));
        assert_eq!(sc["nodes"].as_array().unwrap().len(), 4);

        let sum = summary(&g, None, None, None, None);
        assert_eq!(sum["nodes"], 4);
        assert_eq!(sum["edges"], 5);
        assert_eq!(sum["confidence"]["extracted"], 4);
        assert_eq!(sum["confidence"]["inferred"], 1);
    }

    #[test]
    fn surprising_detects_cross_community_bridge() {
        // Two dense 5-node cliques joined by one weak low-degree bridge.
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for i in 0..5 {
            nodes.push((format!("n:a{}", i), "concept", format!("A{}", i)));
            nodes.push((format!("n:b{}", i), "concept", format!("B{}", i)));
        }
        for i in 0..5 {
            for j in (i + 1)..5 {
                edges.push((format!("n:a{}", i), format!("n:a{}", j), "defines", 3.0));
                edges.push((format!("n:b{}", i), format!("n:b{}", j), "defines", 3.0));
            }
        }
        edges.push(("n:a0".to_string(), "n:b0".to_string(), "calls", 1.0));

        let n_refs: Vec<(&str, &str, &str)> = nodes
            .iter()
            .map(|(a, b, c)| (a.as_str(), *b, c.as_str()))
            .collect();
        let e_refs: Vec<(&str, &str, &str, f64, Option<&str>)> = edges
            .iter()
            .map(|(a, b, c, w)| (a.as_str(), b.as_str(), *c, *w, None))
            .collect();
        let g = make_store(&n_refs, &e_refs);

        let comms = communities(&g, Some(10));
        let total: usize = comms.iter().map(|c| c["size"].as_u64().unwrap() as usize).sum();
        assert_eq!(total, 10);
        assert_eq!(comms.len(), 2);

        let bridges = surprising_connections(&g, Some(5));
        assert_eq!(bridges.len(), 1);
        assert_eq!(bridges[0]["source"], "n:a0");
        assert_eq!(bridges[0]["target"], "n:b0");
    }

    #[test]
    fn cycles_handle_deep_chain_without_stack_overflow() {
        let n = 20_000usize;
        let mut data = StoreData::default();
        for i in 0..n {
            let id = format!("f:{}", i);
            data.nodes.insert(
                id.clone(),
                Node {
                    id,
                    kind: "file".to_string(),
                    label: format!("f{}", i),
                    ..Default::default()
                },
            );
        }
        for i in 0..(n - 1) {
            data.edges.push(Edge {
                id: format!("e{}", i),
                source: format!("f:{}", i),
                target: format!("f:{}", i + 1),
                kind: "imports".to_string(),
                weight: 1.0,
                ..Default::default()
            });
        }
        data.edges.push(Edge {
            id: "back".to_string(),
            source: format!("f:{}", n - 1),
            target: "f:0".to_string(),
            kind: "imports".to_string(),
            weight: 1.0,
            ..Default::default()
        });
        let g = GraphStore::from_data("deep", "deep", PathBuf::from("."), data, false);
        let cycles = find_import_cycles(&g, Some(5));
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0]["hops"], n);
    }

    #[test]
    fn shortest_path_confidence_and_missing_cases() {
        let g = make_store(
            &[
                ("a", "concept", "Alpha"),
                ("b", "concept", "Beta"),
                ("c", "concept", "Gamma"),
                ("iso", "concept", "Isolated"),
            ],
            &[
                ("a", "b", "related", 1.0, Some("EXTRACTED")),
                ("b", "c", "related", 1.0, Some("INFERRED")),
            ],
        );
        let p = shortest_path(&g, "Alpha", "Gamma");
        assert_eq!(p["hops"], 2);
        assert_eq!(p["confidence"], "INFERRED");
        assert_eq!(p["edges"].as_array().unwrap().len(), 2);

        let same = shortest_path(&g, "a", "a");
        assert_eq!(same["hops"], 0);
        assert_eq!(same["confidence"], "EXTRACTED");

        let none = shortest_path(&g, "a", "iso");
        assert_eq!(none["error"], "no path");

        let missing = shortest_path(&g, "a", "nope");
        assert!(missing["error"].as_str().unwrap().contains("node not found"));
    }
}
