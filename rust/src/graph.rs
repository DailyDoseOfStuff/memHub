// Graph algorithms: token search, hybrid recall, token-budgeted context,
// neighborhoods, stats. Ported from server/src/graph.js with the same scoring
// tiers and budget math so agent-facing numbers stay comparable.

use crate::model::*;
use crate::store::{ApiError, GraphStore, Result};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const CHAR_TOKEN: usize = 4;
const MIN_BUDGET: i64 = 200;
const MAX_BUDGET: i64 = 100000;
const NOTE_SOFT_CAP: usize = 1400;
const DEDUPE_JACCARD: f64 = 0.8;
const RECALL_MAX_NEIGHBORS: usize = 40;

pub fn clamp_hops(hops: Option<i64>) -> usize {
    hops.unwrap_or(2).clamp(1, 5) as usize
}

pub fn clamp_limit(limit: Option<i64>) -> usize {
    match limit {
        Some(n) if n >= 1 => n as usize,
        _ => 10,
    }
}

fn est_tokens(s: &str) -> usize {
    s.chars().count().div_ceil(CHAR_TOKEN)
}

pub fn search(g: &GraphStore, q: &str, limit: Option<i64>) -> Vec<Value> {
    let query = q.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let ql = query.to_lowercase();
    let words: Vec<String> = ql
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    if words.is_empty() {
        return Vec::new();
    }

    // parent -> word -> note count
    let mut note_hits: HashMap<String, HashMap<&str, u32>> = HashMap::new();
    for note in g.data.notes.values() {
        let Some(parent) = &note.parent else { continue };
        let Some(text) = g.lower_note.get(&note.id) else { continue };
        if text.is_empty() {
            continue;
        }
        let entry = note_hits.entry(parent.clone()).or_default();
        for w in &words {
            if text.contains(w.as_str()) {
                *entry.entry(w.as_str()).or_insert(0) += 1;
            }
        }
    }

    let now = now_ms() as i64;
    let mut results: Vec<Value> = Vec::new();
    for node in g.data.nodes.values() {
        let owned_lower;
        let ll: &str = match g.lower_label.get(&node.id) {
            Some(s) => s.as_str(),
            None => {
                owned_lower = node.label.to_lowercase();
                owned_lower.as_str()
            }
        };
        let mut score: f64 = 0.0;
        for w in &words {
            if ll == *w {
                score += 100.0;
            } else if ll.starts_with(w) {
                score += 80.0;
            } else if ll.contains(w) {
                score += 60.0;
            }
        }
        if ll == ql {
            score += 1000.0;
        }
        if let Some(meta) = g.lower_meta.get(&node.id) {
            if !meta.is_empty() {
                for w in &words {
                    if meta.contains(w.as_str()) {
                        score += 20.0;
                    }
                }
            }
        }
        if let Some(hits) = note_hits.get(&node.id) {
            let mut first = false;
            for w in &words {
                if hits.get(w.as_str()).copied().unwrap_or(0) > 0 {
                    if !first {
                        score += 40.0;
                        first = true;
                    } else {
                        score += 10.0;
                    }
                }
            }
        }
        if score > 0.0 {
            let degree = g.degree.get(&node.id).copied().unwrap_or(0) as f64;
            score += (1.0 + degree).log2().min(8.0);
            let ts = parse_time(&node.updated_at)
                .or_else(|| parse_time(&node.created_at))
                .unwrap_or(0);
            if ts > 0 {
                let age = now - ts;
                if age < 86_400_000 {
                    score += 10.0;
                } else if age < 7 * 86_400_000 {
                    score += 5.0;
                }
            }
            results.push(json!({
                "id": node.id,
                "label": node.label,
                "type": node.kind,
                "score": score,
            }));
        }
    }
    results.sort_by(|a, b| {
        let sa = a["score"].as_f64().unwrap_or(0.0);
        let sb = b["score"].as_f64().unwrap_or(0.0);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a["label"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["label"].as_str().unwrap_or(""))
            })
    });
    results.truncate(clamp_limit(limit));
    results
}

fn parse_time(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for i in 0..n {
        let x = a[i];
        let y = b[i];
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na > 0.0 && nb > 0.0 {
        dot / (na * nb).sqrt()
    } else {
        0.0
    }
}

pub fn recall(g: &GraphStore, q: &str, limit: Option<i64>, qvec: Option<&[f64]>) -> Value {
    let k = clamp_limit(limit);
    let token = search(g, q, Some(k as i64));
    let Some(qv) = qvec.filter(|v| !v.is_empty()) else {
        return json!({ "mode": "token", "results": token });
    };
    let token_by_id: HashMap<&str, &Value> = token
        .iter()
        .filter_map(|r| r["id"].as_str().map(|id| (id, r)))
        .collect();
    let max_tok = token
        .iter()
        .map(|r| r["score"].as_f64().unwrap_or(0.0))
        .fold(1.0f64, f64::max);
    let mut merged: Vec<Value> = Vec::new();
    for node in g.data.nodes.values() {
        let Some(emb) = &node.embedding else { continue };
        if emb.v.len() != qv.len() {
            continue;
        }
        let cos = cosine(qv, &emb.v);
        let t = token_by_id.get(node.id.as_str()).copied();
        let lex = t
            .and_then(|r| r["score"].as_f64())
            .map(|s| s / max_tok)
            .unwrap_or(0.0);
        let exact = if t.and_then(|r| r["score"].as_f64()).unwrap_or(0.0) >= 1000.0 {
            2.0
        } else {
            0.0
        };
        let score = exact + 0.6 * ((cos + 1.0) / 2.0) + 0.4 * lex;
        merged.push(json!({
            "id": node.id,
            "label": node.label,
            "type": node.kind,
            "score": (score * 1000.0).round() / 1000.0,
            "cos": (cos * 1000.0).round() / 1000.0,
        }));
    }
    for t in &token {
        let id = t["id"].as_str().unwrap_or("");
        if merged.iter().any(|m| m["id"].as_str() == Some(id)) {
            continue;
        }
        let mut row = t.clone();
        let s = t["score"].as_f64().unwrap_or(0.0);
        row["score"] = json!((0.4 * (s / max_tok) * 0.5 * 1000.0).round() / 1000.0);
        row["cos"] = Value::Null;
        merged.push(row);
    }
    merged.sort_by(|a, b| {
        let sa = a["score"].as_f64().unwrap_or(0.0);
        let sb = b["score"].as_f64().unwrap_or(0.0);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a["label"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["label"].as_str().unwrap_or(""))
            })
    });
    merged.truncate(k);
    json!({ "mode": "semantic", "results": merged })
}

pub fn neighbors(g: &GraphStore, id: &str, hops: Option<i64>) -> Result<Value> {
    let Some(center) = g.resolve_id(id) else {
        return Err(ApiError::not_found("node not found"));
    };
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(center.clone());
    let mut order = vec![center.clone()];
    let mut frontier = vec![center.clone()];
    for _ in 0..clamp_hops(hops) {
        let mut next = Vec::new();
        for nid in &frontier {
            for other in g.neighbor_ids(nid) {
                if visited.insert(other.clone()) {
                    order.push(other.clone());
                    next.push(other);
                }
            }
        }
        frontier = next;
    }
    let nodes: Vec<Value> = order
        .iter()
        .filter_map(|id| g.data.nodes.get(id))
        .map(GraphStore::public_node)
        .collect();
    let edges: Vec<&Edge> = g
        .data
        .edges
        .iter()
        .filter(|e| visited.contains(&e.source) && visited.contains(&e.target))
        .collect();
    Ok(json!({
        "center": center,
        "subgraph": { "nodes": nodes, "edges": edges },
    }))
}

pub fn stats(g: &GraphStore) -> Value {
    let mut by_type: BTreeMap<String, u64> = BTreeMap::new();
    for n in g.data.nodes.values() {
        *by_type.entry(n.kind.clone()).or_insert(0) += 1;
    }
    let mut ranked: Vec<(&Node, usize)> = g
        .data
        .nodes
        .values()
        .map(|n| (n, g.degree.get(&n.id).copied().unwrap_or(0)))
        .collect();
    let cmp_top = |a: &(&Node, usize), b: &(&Node, usize)| {
        b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id))
    };
    if ranked.len() > 10 {
        ranked.select_nth_unstable_by(9, cmp_top);
        ranked.truncate(10);
    }
    ranked.sort_by(cmp_top);
    let top: Vec<Value> = ranked
        .into_iter()
        .map(|(n, deg)| {
            json!({
                "id": n.id,
                "label": n.label,
                "type": n.kind,
                "degree": deg,
            })
        })
        .collect();
    json!({
        "nodes": g.data.nodes.len(),
        "edges": g.data.edges.len(),
        "notes": g.data.notes.len(),
        "byType": by_type,
        "topConnected": top,
    })
}

const TYPE_PURPOSE: &[(&str, &str)] = &[
    ("project", "core of a project galaxy — its branches point to the files and concepts it holds"),
    ("folder", "Holds a directory grouping files and subfolders inside a project"),
    ("file", "Holds a file: its saved context lives in the attached notes and meta"),
    ("function", "Holds a function or class found by the codegraph importer, linked to its file and the files that use it"),
    ("variable", "Holds a module-level variable or constant found by the codegraph importer, linked to its file and the files that use it"),
    ("concept", "Holds an abstract idea used to tie related topics together"),
    ("person", "Holds facts about a person"),
    ("decision", "Holds a decision and the reasoning behind it"),
    ("session", "Holds one agent or model session"),
    ("note", "Holds a standalone note"),
];

pub fn describe(g: &GraphStore, node: &Node) -> String {
    let purpose = TYPE_PURPOSE
        .iter()
        .find(|(t, _)| *t == node.kind)
        .map(|(_, p)| *p)
        .unwrap_or("A stored memory point.");
    let mut parts = vec![format!(
        "{} is a {} node. {}",
        node.label, node.kind, purpose
    )];
    let meta = node.meta.as_object();
    if let Some(m) = meta {
        if let Some(desc) = m.get("desc").and_then(|v| v.as_str()).map(|s| s.trim()) {
            if !desc.is_empty() {
                parts.push(format!("Purpose: {}", desc));
            }
        } else if !m.is_empty() {
            let holds: Vec<String> = m.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
            parts.push(format!("Holds: {}", holds.join(", ")));
        }
    }
    let nb_ids = g.neighbor_ids(&node.id);
    if !nb_ids.is_empty() {
        let mut by_type: BTreeMap<String, u64> = BTreeMap::new();
        for x in &nb_ids {
            let t = g
                .data
                .nodes
                .get(x)
                .map(|n| n.kind.clone())
                .unwrap_or_else(|| "unknown".to_string());
            *by_type.entry(t).or_insert(0) += 1;
        }
        let mut rows: Vec<(String, u64)> = by_type.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let top = rows
            .iter()
            .map(|(t, c)| format!("{} {}", c, t))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "Branches: {} connection{} ({}) — distance on the map mirrors bond strength, so close stars are the strongest matches.",
            nb_ids.len(),
            if nb_ids.len() == 1 { "" } else { "s" },
            top
        ));
    } else {
        parts.push("No branches yet: an unattached star — add edges to place it in a galaxy.".to_string());
    }
    let n_notes = g.notes_of(&node.id).len();
    if n_notes > 0 {
        parts.push(format!(
            "Context bank: {} attached note{} hold its detailed memory.",
            n_notes,
            if n_notes == 1 { "" } else { "s" }
        ));
    }
    parts.join(" ")
}

fn notes_for_node(g: &GraphStore, id: &str) -> Vec<Note> {
    let mut notes = g.notes_of(id);
    notes.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    notes
}

fn full_node_block(g: &GraphStore, node: &Node) -> Value {
    let notes: Vec<Value> = notes_for_node(g, &node.id)
        .into_iter()
        .map(|n| {
            let text = if n.text.chars().count() > 4000 {
                let cut = n.text.chars().take(4000).collect::<String>();
                format!("{}... (+{} chars)", cut, n.text.chars().count() - 4000)
            } else {
                n.text.clone()
            };
            json!({
                "text": text,
                "tags": n.tags,
                "model": n.model,
                "createdAt": n.created_at,
            })
        })
        .collect();
    let neighbors: Vec<Value> = g
        .neighbor_ids(&node.id)
        .into_iter()
        .map(|x| match g.data.nodes.get(&x) {
            Some(n) => json!({ "id": x, "label": n.label }),
            None => json!({ "id": x }),
        })
        .collect();
    json!({
        "node": {
            "id": node.id,
            "type": node.kind,
            "label": node.label,
            "meta": if node.meta.is_object() { node.meta.clone() } else { json!({}) },
            "updatedAt": node.updated_at,
        },
        "notes": notes,
        "neighbors": neighbors,
    })
}

fn header_cost(block: &Value) -> usize {
    let Some(n) = block.get("node").filter(|v| v.is_object()) else {
        return 16;
    };
    let id_len = n.get("id").and_then(|v| v.as_str()).map(|s| s.chars().count()).unwrap_or(0);
    let type_len = n.get("type").and_then(|v| v.as_str()).map(|s| s.chars().count()).unwrap_or(0);
    let label_len = n.get("label").and_then(|v| v.as_str()).map(|s| s.chars().count()).unwrap_or(0);
    let mut chars = 36 + id_len + type_len + label_len;
    if let Some(meta) = n.get("meta").and_then(|v| v.as_object()) {
        if !meta.is_empty() {
            chars += serde_json::to_string(meta).map(|s| s.chars().count()).unwrap_or(0) + 8;
        }
    }
    chars.div_ceil(CHAR_TOKEN)
}

fn block_cost(block: &Value) -> usize {
    let mut t = header_cost(block);
    if let Some(notes) = block["notes"].as_array() {
        for n in notes {
            t += est_tokens(n.as_str().unwrap_or("")) + 2;
        }
    }
    if let Some(nbs) = block["neighbors"].as_array() {
        for nb in nbs {
            t += est_tokens(nb.as_str().unwrap_or("")) + 2;
        }
    }
    t
}

fn notes_cost(block: &Value) -> usize {
    let mut t = header_cost(block);
    if let Some(notes) = block["notes"].as_array() {
        for n in notes {
            t += est_tokens(n.as_str().unwrap_or("")) + 2;
        }
    }
    t
}

fn slice_for_budget(text: &str, max_chars: usize) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return (text.to_string(), 0);
    }
    if max_chars <= 80 {
        return (String::new(), chars.len());
    }
    let head: String = chars[..max_chars].iter().collect();
    let dot = head.rfind(". ");
    let (out, _cut) = if let Some(d) = dot {
        if d >= max_chars / 2 {
            (head[..d + 1].to_string(), chars.len() - (d + 1))
        } else {
            cut_at_space(&head, &chars)
        }
    } else {
        cut_at_space(&head, &chars)
    };
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return (String::new(), chars.len());
    }
    (
        format!("{} ...(+{} chars)", trimmed, chars.len() - trimmed.chars().count()),
        0,
    )
}

fn cut_at_space(head: &str, _all: &[char]) -> (String, usize) {
    match head.rfind(' ') {
        Some(i) => (head[..i].to_string(), 0),
        None => {
            let mut c: Vec<char> = head.chars().collect();
            c.pop();
            (c.into_iter().collect(), 0)
        }
    }
}

fn word_set(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() > 3)
        .map(|w| w.to_string())
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.iter().filter(|w| b.contains(*w)).count();
    inter as f64 / (a.len() + b.len() - inter) as f64
}

fn budget_neighbors(g: &GraphStore, nid: &str) -> Vec<String> {
    let mut best: HashMap<String, f64> = HashMap::new();
    for a in g.adj.get(nid).into_iter().flatten() {
        if a.other == nid {
            continue;
        }
        let w = if a.weight.is_finite() && a.weight > 0.0 {
            a.weight
        } else {
            1.0
        };
        best.entry(a.other.clone())
            .and_modify(|old| {
                if w > *old {
                    *old = w;
                }
            })
            .or_insert(w);
    }
    let mut rows: Vec<(String, f64)> = best.into_iter().collect();
    rows.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    rows.truncate(RECALL_MAX_NEIGHBORS);
    rows.into_iter()
        .filter_map(|(x, w)| {
            let n = g.data.nodes.get(&x)?;
            let mut label = n.label.clone();
            if n.kind == "file" && label.contains('/') {
                let segs: Vec<&str> = label.split('/').collect();
                if segs.len() > 2 {
                    label = segs[segs.len() - 2..].join("/");
                }
            }
            Some(format!("{}*{}", label, trim_num(w)))
        })
        .collect()
}

fn trim_num(v: f64) -> String {
    if (v - v.round()).abs() < f64::EPSILON {
        format!("{}", v.round() as i64)
    } else {
        format!("{}", v)
    }
}

fn dedupe_labels(block: &mut Value, seen: &mut HashSet<String>) {
    if let Some(nbs) = block["neighbors"].as_array_mut() {
        nbs.retain(|nb| {
            let key = nb.as_str().map(|s| s.to_string());
            match key {
                Some(k) => {
                    if seen.contains(&k) {
                        false
                    } else {
                        seen.insert(k);
                        true
                    }
                }
                None => true,
            }
        });
    }
}

fn header_only_fit(block: &mut Value, remaining: i64) {
    block["notes"] = json!([]);
    let mut spent = header_cost(block) as i64;
    let mut keep = Vec::new();
    if let Some(nbs) = block["neighbors"].as_array() {
        for nb in nbs {
            let c = est_tokens(nb.as_str().unwrap_or("")) as i64 + 2;
            if spent + c <= remaining {
                keep.push(nb.clone());
                spent += c;
            }
        }
    }
    block["neighbors"] = Value::Array(keep);
}

fn fit_block(block: &mut Value, max_tokens: i64, stats: &mut Map<String, Value>) -> bool {
    let h_cost = header_cost(block) as i64;
    if max_tokens < h_cost + 8 {
        return false;
    }
    loop {
        let notes_len = block["notes"].as_array().map(|a| a.len()).unwrap_or(0);
        if notes_len <= 1 || notes_cost(block) as i64 <= max_tokens {
            break;
        }
        if let Some(a) = block["notes"].as_array_mut() {
            a.pop();
        }
        bump(stats, "notesDropped");
    }
    let notes_len = block["notes"].as_array().map(|a| a.len()).unwrap_or(0);
    if notes_len == 1 && notes_cost(block) as i64 > max_tokens {
        let last = block["notes"][0].as_str().unwrap_or("").to_string();
        let cleaned = strip_marker(&last);
        let (s, _) = slice_for_budget(&cleaned, ((max_tokens - h_cost - 24).max(0) as usize) * CHAR_TOKEN);
        if s.trim().is_empty() {
            if let Some(a) = block["notes"].as_array_mut() {
                a.pop();
            }
            bump(stats, "notesDropped");
        } else {
            block["notes"] = json!([s]);
        }
    }
    if block["notes"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
        header_only_fit(block, max_tokens);
        return block_cost(block) as i64 <= max_tokens;
    }
    let mut spent = notes_cost(block) as i64;
    let mut keep = Vec::new();
    if let Some(nbs) = block["neighbors"].as_array() {
        for nb in nbs {
            let c = est_tokens(nb.as_str().unwrap_or("")) as i64 + 2;
            if spent + c <= max_tokens {
                keep.push(nb.clone());
                spent += c;
            }
        }
    }
    block["neighbors"] = Value::Array(keep);
    spent <= max_tokens
}

fn strip_marker(s: &str) -> String {
    let re_marker = " ...(+";
    if let Some(i) = s.rfind(re_marker) {
        if s.ends_with(" chars)") {
            return s[..i].to_string();
        }
    }
    s.to_string()
}

fn bump(stats: &mut Map<String, Value>, key: &str) {
    let n = stats.get(key).and_then(|v| v.as_u64()).unwrap_or(0) + 1;
    stats.insert(key.to_string(), json!(n));
}

fn rank_cost(g: &GraphStore, hits: &[Value]) -> i64 {
    let mut c = 0i64;
    for hit in hits {
        let Some(id) = hit["id"].as_str() else { continue };
        let label = g.data.nodes.get(id).map(|n| n.label.as_str()).unwrap_or("");
        c += est_tokens(id) as i64 + est_tokens(label) as i64 + 18;
    }
    c
}

/// Port of graph.recallContext. Returns `{ nodes, rankedHits, tokens }`.
/// `record` writes the savings ledger.
pub fn recall_context(
    g: &mut GraphStore,
    hits: &[Value],
    budget: Option<i64>,
    session: Option<&str>,
    agent: Option<&str>,
    record: bool,
) -> Value {
    let mut enriched: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for hit in hits {
        let Some(id) = hit["id"].as_str() else { continue };
        if !seen.insert(id.to_string()) || !g.data.nodes.contains_key(id) {
            continue;
        }
        enriched.push(hit.clone());
        for e in g.edges_of(id) {
            if e.kind == "defines" && e.target == id && seen.insert(e.source.clone()) {
                enriched.push(json!({ "id": e.source }));
            }
        }
    }

    if budget.is_none() {
        let nodes: Vec<Value> = enriched
            .iter()
            .filter_map(|h| h["id"].as_str().and_then(|id| g.data.nodes.get(id)))
            .map(|n| full_node_block(g, n))
            .collect();
        return json!({ "nodes": nodes, "rankedHits": enriched, "tokens": Value::Null });
    }

    let budget = budget.unwrap().clamp(MIN_BUDGET, MAX_BUDGET);
    let mut ranked = enriched;
    while ranked.len() > 1
        && ((budget - rank_cost(g, &ranked)) / ranked.len() as i64) < 70
    {
        ranked.pop();
    }
    let mut full_cost = 0i64;
    for hit in &ranked {
        if let Some(n) = hit["id"].as_str().and_then(|id| g.data.nodes.get(id)) {
            let block = full_node_block(g, n);
            full_cost += est_tokens(&serde_json::to_string(&block).unwrap_or_default()) as i64;
        }
    }
    let rcost = rank_cost(g, &ranked);
    let eff_budget = (budget - rcost).max(40);
    let mut out: Vec<Value> = Vec::new();
    let mut seen_word_sets: Vec<HashSet<String>> = Vec::new();
    let mut seen_labels: HashSet<String> = HashSet::new();
    let mut used = 0i64;
    let mut stats = Map::new();
    stats.insert("notesDropped".into(), json!(0));
    stats.insert("dupesDropped".into(), json!(0));
    stats.insert("nodesDropped".into(), json!(0));
    let mut first = true;

    for hit in &ranked {
        let Some(id) = hit["id"].as_str() else { continue };
        let Some(node) = g.data.nodes.get(id) else {
            continue;
        };
        let header = if first {
            json!({ "id": node.id, "type": node.kind, "label": node.label, "meta": if node.meta.is_object() { node.meta.clone() } else { json!({}) } })
        } else {
            json!({ "id": node.id, "type": node.kind, "label": node.label })
        };
        let notes: Vec<String> = notes_for_node(g, id)
            .into_iter()
            .map(|n| slice_for_budget(&n.text, NOTE_SOFT_CAP).0)
            .collect();
        let neighbors = budget_neighbors(g, id);
        let mut block = json!({ "node": header, "notes": notes, "neighbors": neighbors });

        let mut kept: Vec<Value> = Vec::new();
        if let Some(arr) = block["notes"].as_array() {
            for n in arr {
                let s = n.as_str().unwrap_or("");
                let ws = word_set(s);
                if seen_word_sets
                    .iter()
                    .any(|w| jaccard(w, &ws) >= DEDUPE_JACCARD)
                {
                    bump(&mut stats, "dupesDropped");
                    continue;
                }
                seen_word_sets.push(ws);
                kept.push(n.clone());
            }
        }
        block["notes"] = Value::Array(kept);

        let remaining = eff_budget - used;
        let soft_share = eff_budget / ranked.len().max(1) as i64;
        let denom = (ranked.len() - out.len()).max(1) as i64;
        let fair = ((remaining.max(0) as f64) / denom as f64).ceil() as i64;
        let allowance = if first {
            eff_budget.min(soft_share * 2)
        } else {
            remaining.max(0).min(fair)
        };
        dedupe_labels(&mut block, &mut seen_labels);
        if first {
            loop {
                let len = block["notes"].as_array().map(|a| a.len()).unwrap_or(0);
                if len <= 1 || block_cost(&block) as i64 <= allowance {
                    break;
                }
                if let Some(a) = block["notes"].as_array_mut() {
                    a.pop();
                }
                bump(&mut stats, "notesDropped");
            }
            let len = block["notes"].as_array().map(|a| a.len()).unwrap_or(0);
            if len == 1 && block_cost(&block) as i64 > allowance {
                let last = block["notes"][0].as_str().unwrap_or("").to_string();
                let cleaned = strip_marker(&last);
                let max_chars = ((allowance - 40).max(0) as usize) * CHAR_TOKEN;
                let (s, _) = slice_for_budget(&cleaned, max_chars);
                if s.is_empty() {
                    if let Some(a) = block["notes"].as_array_mut() {
                        a.pop();
                    }
                    bump(&mut stats, "notesDropped");
                } else {
                    block["notes"] = json!([s]);
                }
            }
            if block["notes"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                header_only_fit(&mut block, allowance);
            }
            if block_cost(&block) as i64 > allowance {
                block["neighbors"] = json!([]);
            }
            used += block_cost(&block) as i64;
            out.push(block);
        } else if block_cost(&block) as i64 <= allowance {
            used += block_cost(&block) as i64;
            out.push(block);
        } else {
            let before = block["notes"].as_array().map(|a| a.len()).unwrap_or(0);
            if fit_block(&mut block, allowance, &mut stats) {
                used += block_cost(&block) as i64;
                out.push(block);
            } else {
                bump(&mut stats, "nodesDropped");
                let nd = stats["notesDropped"].as_u64().unwrap_or(0) + before as u64;
                stats.insert("notesDropped".into(), json!(nd));
            }
        }
        first = false;
    }

    used += rcost;
    let saved = (full_cost - used).max(0);
    let saved_pct = if full_cost > 0 {
        ((saved as f64 / full_cost as f64) * 100.0).round() as i64
    } else {
        0
    };
    stats.insert("used".into(), json!(used));
    stats.insert("full".into(), json!(full_cost));
    stats.insert("saved".into(), json!(saved));
    stats.insert("savedPct".into(), json!(saved_pct));
    if record {
        let u = used.max(0) as u64;
        let sv = saved.max(0) as u64;
        g.record_tokens(session, u, sv, agent);
    }
    json!({ "nodes": out, "rankedHits": ranked, "tokens": Value::Object(stats) })
}

/// Flat legacy payload used by MCP without a budget.
pub fn legacy_blocks(g: &GraphStore, hits: &[Value]) -> Vec<Value> {
    hits.iter()
        .filter_map(|h| h["id"].as_str().and_then(|id| g.data.nodes.get(id)))
        .map(|n| {
            let mut block = full_node_block(g, n);
            if let Some(notes) = block["notes"].as_array_mut() {
                for note in notes {
                    if let Some(t) = note["text"].as_str() {
                        if t.chars().count() > 4000 {
                            let cut: String = t.chars().take(4000).collect();
                            note["text"] = json!(format!(
                                "{}... (+{} chars)",
                                cut,
                                t.chars().count() - 4000
                            ));
                        }
                    }
                }
            }
            block
        })
        .collect()
}

pub fn list_notes(
    g: &GraphStore,
    parent: Option<&str>,
    q: Option<&str>,
    tag: Option<&str>,
) -> Vec<Note> {
    let ql = q.map(|s| s.to_lowercase());
    g.data
        .notes
        .values()
        .filter(|n| {
            if let Some(p) = parent {
                if n.parent.as_deref() != Some(p) {
                    return false;
                }
            }
            if let Some(t) = tag {
                if !n.tags.iter().any(|x| x == t) {
                    return false;
                }
            }
            if let Some(ref ql) = ql {
                if !n.text.to_lowercase().contains(ql.as_str()) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect()
}

pub fn ancestors_hint() -> &'static str {
    ""
}

pub fn bfs_subgraph_ids(g: &GraphStore, id: &str, hops: usize) -> Vec<String> {
    let mut visited = HashSet::new();
    visited.insert(id.to_string());
    let mut order = vec![id.to_string()];
    // Track each node's own distance from the start: a single counter bumped
    // per popped node stops expanding after `hops` nodes, not `hops` levels.
    let mut q = VecDeque::from([(id.to_string(), 0usize)]);
    while let Some((cur, depth)) = q.pop_front() {
        if depth >= hops {
            continue;
        }
        for other in g.neighbor_ids(&cur) {
            if visited.insert(other.clone()) {
                order.push(other.clone());
                q.push_back((other, depth + 1));
            }
        }
    }
    order
}
