// Per-graph store with in-memory indexes and a fast binary snapshot.
//
// v1 wrote one 50MB JSON file and re-parsed it on every process start. v2
// splits graphs into independent files and keeps a CBOR snapshot beside
// the JSON so startup is a memory map away from instant.

use crate::model::*;
use crate::paths::slugify;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(not(windows))]
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

pub const LOG_CAP: usize = 500;
pub const SAVE_DELAY: Duration = Duration::from_millis(300);
pub const JSON_EXPORT_DEFAULT_SECS: u64 = 30;

#[derive(Clone, Debug)]
pub struct Adj {
    pub edge_id: String,
    pub other: String,
    pub weight: f64,
    pub kind: String,
}

pub struct GraphStore {
    pub key: String,
    pub name: String,
    pub dir: PathBuf,
    pub data: StoreData,
    pub cumulative: bool,
    pub rev: u64,
    pub dirty: bool,
    pub json_dirty: bool,
    pub loaded_at: Instant,
    pub last_stat: Instant,
    pub disk_stamp: Option<SystemTime>,
    pub last_json_save: Instant,
    pub edge_idx: HashMap<String, usize>,
    pub adj: HashMap<String, Vec<Adj>>,
    pub degree: HashMap<String, usize>,
    pub notes_by_parent: HashMap<String, Vec<String>>,
    pub lower_label: HashMap<String, String>,
    pub lower_meta: HashMap<String, String>,
    pub lower_id: HashMap<String, String>,
    pub lower_note: HashMap<String, String>,
    pub layout_dirty: bool,
    pub layout_running: bool,
    pub layout_epoch: u64,
    /// Last persist failure, if the most recent save did not reach disk.
    pub save_error: Option<String>,
}

pub struct ApiError {
    pub code: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(code: u16, msg: impl Into<String>) -> Self {
        ApiError {
            code,
            message: msg.into(),
        }
    }
    pub fn bad(msg: impl Into<String>) -> Self {
        Self::new(400, msg)
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(404, msg)
    }
}

impl std::fmt::Debug for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code, self.message)
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

fn obj() -> Value {
    Value::Object(Map::new())
}

impl GraphStore {
    pub fn from_data(key: &str, name: &str, dir: PathBuf, mut data: StoreData, cumulative: bool) -> Self {
        data.ensure_defaults();
        // Stamp the files we just loaded: otherwise refresh_if_stale treats the
        // next open (1 s later) as an external write, reloads, and bumps the
        // layout epoch — discarding an in-flight layout compute.
        let disk_stamp = [
            crate::paths::file_mtime(&dir.join("store.json")),
            crate::paths::file_mtime(&dir.join("store.bin")),
        ]
        .into_iter()
        .flatten()
        .max();
        let mut s = GraphStore {
            key: key.to_string(),
            name: name.to_string(),
            dir,
            data,
            cumulative,
            rev: 1,
            dirty: false,
            json_dirty: false,
            loaded_at: Instant::now(),
            last_stat: Instant::now(),
            disk_stamp,
            last_json_save: Instant::now(),
            edge_idx: HashMap::new(),
            adj: HashMap::new(),
            degree: HashMap::new(),
            notes_by_parent: HashMap::new(),
            lower_label: HashMap::new(),
            lower_meta: HashMap::new(),
            lower_id: HashMap::new(),
            lower_note: HashMap::new(),
            layout_dirty: true,
            layout_running: false,
            layout_epoch: 0,
            save_error: None,
        };
        s.rebuild_indexes();
        s.layout_dirty = s.data.layout.hash.is_none() || s.data.layout.positions.is_empty();
        s
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (self.data.nodes.len(), self.data.edges.len(), self.data.notes.len())
    }

    pub fn graph_rev(&self) -> u64 {
        self.rev
    }

    pub fn bump(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        self.layout_epoch = self.layout_epoch.wrapping_add(1);
        self.layout_dirty = true;
    }

    pub fn bump_graph_only(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn rebuild_indexes(&mut self) {
        self.edge_idx.clear();
        self.adj.clear();
        self.degree.clear();
        self.notes_by_parent.clear();
        self.lower_label.clear();
        self.lower_meta.clear();
        self.lower_id.clear();
        self.lower_note.clear();

        for (i, e) in self.data.edges.iter().enumerate() {
            self.edge_idx.insert(e.id.clone(), i);
        }
        for (id, n) in self.data.nodes.iter() {
            self.lower_label.insert(id.clone(), n.label.to_lowercase());
            self.lower_meta
                .insert(id.clone(), serde_json::to_string(&n.meta).unwrap_or_default().to_lowercase());
            self.lower_id.insert(id.to_lowercase(), id.clone());
        }
        for i in 0..self.data.edges.len() {
            let e = self.data.edges[i].clone();
            self.index_edge(i, &e);
        }
        for (id, n) in self.data.notes.iter() {
            self.lower_note.insert(id.clone(), n.text.to_lowercase());
            if let Some(p) = &n.parent {
                self.notes_by_parent.entry(p.clone()).or_default().push(id.clone());
            }
        }
        for v in self.notes_by_parent.values_mut() {
            v.sort();
        }
        self.layout_dirty = true;
    }

    fn index_edge(&mut self, i: usize, e: &Edge) {
        self.degree.entry(e.source.clone()).and_modify(|d| *d += 1).or_insert(1);
        self.degree.entry(e.target.clone()).and_modify(|d| *d += 1).or_insert(1);
        self.adj.entry(e.source.clone()).or_default().push(Adj {
            edge_id: e.id.clone(),
            other: e.target.clone(),
            weight: e.weight,
            kind: e.kind.clone(),
        });
        if e.source != e.target {
            self.adj.entry(e.target.clone()).or_default().push(Adj {
                edge_id: e.id.clone(),
                other: e.source.clone(),
                weight: e.weight,
                kind: e.kind.clone(),
            });
        }
        let _ = i;
    }

    fn unindex_edge(&mut self, e: &Edge) {
        for id in [&e.source, &e.target] {
            if let Some(d) = self.degree.get_mut(id) {
                *d = d.saturating_sub(1);
            }
        }
        for id in [&e.source, &e.target] {
            if let Some(list) = self.adj.get_mut(id) {
                list.retain(|a| a.edge_id != e.id);
            }
        }
    }

    fn lower_node_fields(&mut self, id: &str) {
        if let Some(n) = self.data.nodes.get(id) {
            self.lower_label.insert(id.to_string(), n.label.to_lowercase());
            self.lower_meta.insert(
                id.to_string(),
                serde_json::to_string(&n.meta).unwrap_or_default().to_lowercase(),
            );
            self.lower_id.insert(id.to_lowercase(), id.to_string());
        }
    }

    pub fn append_log(&mut self, action: &str, detail: Value) {
        self.data.log.push(LogEntry {
            ts: now_iso(),
            action: action.to_string(),
            detail,
        });
        if self.data.log.len() > LOG_CAP {
            let cut = self.data.log.len() - LOG_CAP;
            self.data.log.drain(0..cut);
        }
        self.dirty = true;
        self.json_dirty = true;
    }

    pub fn node_id_for(kind: &str, label: &str, meta: Option<&Value>) -> String {
        if kind == "function" || kind == "variable" {
            if let Some(file) = meta.and_then(|m| m.get("file")).and_then(|v| v.as_str()) {
                if !file.trim().is_empty() {
                    let f = file.to_lowercase().replace('\\', "/");
                    return format!("{}:{}::{}", kind, f, slugify(label));
                }
            }
        }
        let sanitized = if kind == "file" || kind == "project" {
            label.to_lowercase().trim().replace('\\', "/")
        } else {
            slugify(label)
        };
        format!("{}:{}", kind, sanitized)
    }

    pub fn public_node(n: &Node) -> Value {
        let mut c = n.clone();
        c.embedding = None;
        serde_json::to_value(c).unwrap_or_else(|_| json!({}))
    }

    pub fn resolve_id(&self, raw: &str) -> Option<String> {
        if self.data.nodes.contains_key(raw) {
            return Some(raw.to_string());
        }
        let lower = raw.to_lowercase();
        // URL-decoding already happened at the transport layer; only try one
        // more decode when the raw form is absent, matching JS resolveId.
        let decoded = percent_encoding::percent_decode_str(raw)
            .decode_utf8_lossy()
            .to_string();
        if let Some(n) = self.data.nodes.get(&decoded) {
            return Some(n.id.clone());
        }
        self.lower_id.get(&lower).cloned()
    }

    pub fn edges_of(&self, id: &str) -> Vec<Edge> {
        let Some(list) = self.adj.get(id) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for a in list {
            if !seen.insert(a.edge_id.as_str()) {
                continue;
            }
            if let Some(i) = self.edge_idx.get(&a.edge_id) {
                if let Some(e) = self.data.edges.get(*i) {
                    out.push(e.clone());
                }
            }
        }
        out
    }

    pub fn neighbor_ids(&self, id: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Some(list) = self.adj.get(id) {
            for a in list {
                if a.other != id && seen.insert(a.other.clone()) {
                    out.push(a.other.clone());
                }
            }
        }
        out
    }

    pub fn notes_of(&self, id: &str) -> Vec<Note> {
        let Some(ids) = self.notes_by_parent.get(id) else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|nid| self.data.notes.get(nid).cloned())
            .collect()
    }

    pub fn node_origin(&self, id: &str) -> Value {
        let mut models: BTreeMap<String, u64> = BTreeMap::new();
        let mut sessions: BTreeMap<String, Value> = BTreeMap::new();
        for n in self.notes_of(id) {
            if !n.model.is_empty() {
                *models.entry(n.model.clone()).or_insert(0) += 1;
            }
            let Some(sid) = n.session.clone() else {
                continue;
            };
            let sess = self.data.sessions.get(&sid);
            let entry = sessions.entry(sid.clone()).or_insert_with(|| {
                json!({
                    "id": sid,
                    "model": sess.map(|s| s.model.clone()),
                    "agent": sess.and_then(|s| s.agent.clone()),
                    "startedAt": sess.map(|s| s.started_at.clone()),
                    "notes": 0u64
                })
            });
            let c = entry.get("notes").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            entry["notes"] = json!(c);
            if !n.model.is_empty() && entry.get("model").map(|v| v.is_null()).unwrap_or(true) {
                entry["model"] = json!(n.model);
            }
        }
        let mut model_list: Vec<Value> = models
            .into_iter()
            .map(|(m, c)| json!({ "model": m, "notes": c }))
            .collect();
        model_list.sort_by(|a, b| {
            let ca = a.get("notes").and_then(|v| v.as_u64()).unwrap_or(0);
            let cb = b.get("notes").and_then(|v| v.as_u64()).unwrap_or(0);
            cb.cmp(&ca).then_with(|| {
                a.get("model")
                    .and_then(|v| v.as_str())
                    .cmp(&b.get("model").and_then(|v| v.as_str()))
            })
        });
        let mut session_list: Vec<Value> = sessions.into_values().collect();
        session_list.sort_by(|a, b| {
            let ca = a.get("notes").and_then(|v| v.as_u64()).unwrap_or(0);
            let cb = b.get("notes").and_then(|v| v.as_u64()).unwrap_or(0);
            cb.cmp(&ca).then_with(|| {
                a.get("id")
                    .and_then(|v| v.as_str())
                    .cmp(&b.get("id").and_then(|v| v.as_str()))
            })
        });
        json!({ "models": model_list, "sessions": session_list })
    }

    pub fn upsert_node(&mut self, kind: &str, label: &str, meta: Option<Value>) -> Result<Node> {
        if !is_valid_type(kind) {
            return Err(ApiError::bad(format!("unknown type: {}", kind)));
        }
        let has_meta = meta
            .as_ref()
            .map(|m| m.is_object() && m.as_object().map(|o| !o.is_empty()).unwrap_or(false))
            .unwrap_or(false);
        let id = Self::node_id_for(kind, label, meta.as_ref());
        if let Some(existing) = self.data.nodes.get_mut(&id) {
            existing.label = label.to_string();
            if has_meta {
                existing.meta = meta.clone().unwrap_or_else(obj);
            }
            existing.updated_at = now_iso();
            let out = existing.clone();
            self.lower_node_fields(&id);
            self.bump();
            self.dirty = true;
            self.json_dirty = true;
            return Ok(out);
        }
        let node = Node {
            id: id.clone(),
            kind: kind.to_string(),
            label: label.to_string(),
            meta: meta.filter(|m| m.is_object()).unwrap_or_else(obj),
            created_at: now_iso(),
            updated_at: now_iso(),
            embedding: None,
            extra: Map::new(),
        };
        self.data.nodes.insert(id.clone(), node.clone());
        self.lower_node_fields(&id);
        self.append_log("node.create", json!(id));
        self.bump();
        self.dirty = true;
        self.json_dirty = true;
        Ok(node)
    }

    pub fn ensure_concept_node(&mut self, raw: &str) -> String {
        if self.data.nodes.contains_key(raw) {
            return raw.to_string();
        }
        let id = format!("concept:{}", slugify(raw));
        if !self.data.nodes.contains_key(&id) {
            let node = Node {
                id: id.clone(),
                kind: "concept".to_string(),
                label: raw.to_string(),
                meta: obj(),
                created_at: now_iso(),
                updated_at: now_iso(),
                embedding: None,
                extra: Map::new(),
            };
            self.data.nodes.insert(id.clone(), node);
            self.lower_node_fields(&id);
            self.bump();
        }
        id
    }

    pub fn delete_node(&mut self, id: &str) -> bool {
        if self.data.nodes.remove(id).is_none() {
            return false;
        }
        let incident: Vec<String> = self
            .adj
            .get(id)
            .map(|l| l.iter().map(|a| a.edge_id.clone()).collect())
            .unwrap_or_default();
        for eid in incident {
            self.delete_edge(&eid);
        }
        self.adj.remove(id);
        self.degree.remove(id);
        if let Some(note_ids) = self.notes_by_parent.remove(id) {
            for nid in note_ids {
                if let Some(note) = self.data.notes.get_mut(&nid) {
                    if note.parent.as_deref() == Some(id) {
                        note.parent = None;
                    }
                }
            }
        }
        self.lower_label.remove(id);
        self.lower_meta.remove(id);
        self.lower_id.remove(&id.to_lowercase());
        self.append_log("node.delete", json!(id));
        self.bump();
        self.dirty = true;
        self.json_dirty = true;
        true
    }

    pub fn upsert_edge(
        &mut self,
        source: &str,
        target: &str,
        kind: Option<&str>,
        weight: Option<f64>,
        meta: Option<Value>,
    ) -> Edge {
        let s = self.ensure_concept_node(source);
        let t = self.ensure_concept_node(target);
        let kind = kind.unwrap_or("related").to_string();
        let id = format!("edge:{}::{}::{}", s, t, kind);
        let meta_new = meta.clone();
        if let Some(i) = self.edge_idx.get(&id).copied() {
            if let Some(e) = self.data.edges.get_mut(i) {
                let old = e.clone();
                e.kind = kind;
                if let Some(w) = weight {
                    e.weight = w;
                }
                if let Some(Value::Object(map)) = meta {
                    if let Value::Object(cur) = &mut e.meta {
                        cur.extend(map);
                    } else {
                        e.meta = Value::Object(map);
                    }
                }
                let updated = e.clone();
                self.unindex_edge(&old);
                self.index_edge(i, &updated);
                self.bump();
                self.dirty = true;
                self.json_dirty = true;
                return updated;
            }
        }
        let edge = Edge {
            id: id.clone(),
            source: s.clone(),
            target: t.clone(),
            kind: kind.clone(),
            weight: weight.unwrap_or(1.0),
            meta: meta_new
                .filter(|m| m.is_object())
                .unwrap_or_else(obj),
            created_at: now_iso(),
            extra: Map::new(),
        };
        self.data.edges.push(edge.clone());
        let i = self.data.edges.len() - 1;
        self.edge_idx.insert(id, i);
        self.index_edge(i, &edge);
        self.append_log("edge.create", json!(format!("{} -> {}", s, t)));
        self.bump();
        self.dirty = true;
        self.json_dirty = true;
        edge
    }

    pub fn delete_edge(&mut self, id: &str) -> bool {
        let Some(i) = self.edge_idx.remove(id) else {
            return false;
        };
        if i >= self.data.edges.len() {
            return false;
        }
        let removed = self.data.edges.remove(i);
        self.unindex_edge(&removed);
        for (idx, e) in self.data.edges.iter().enumerate().skip(i) {
            self.edge_idx.insert(e.id.clone(), idx);
        }
        self.bump();
        self.dirty = true;
        self.json_dirty = true;
        true
    }

    pub fn add_note(
        &mut self,
        text: &str,
        parent: Option<String>,
        tags: Vec<String>,
        model: Option<String>,
        session: Option<String>,
    ) -> Result<Note> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad("note text required"));
        }
        let mut rnd = [0u8; 2];
        let _ = getrandom_fill(&mut rnd);
        let id = format!(
            "note:{}{}",
            base36(now_ms()),
            crate::paths::hex(&rnd)
        );
        let note = Note {
            id: id.clone(),
            parent: parent.filter(|p| !p.is_empty()),
            text: trimmed.to_string(),
            tags,
            model: model.unwrap_or_else(|| "unknown".to_string()),
            session,
            created_at: now_iso(),
            updated_at: now_iso(),
            extra: Map::new(),
        };
        self.data.notes.insert(id.clone(), note.clone());
        if let Some(p) = &note.parent {
            self.notes_by_parent
                .entry(p.clone())
                .or_default()
                .push(id.clone());
        }
        self.lower_note.insert(id.clone(), note.text.to_lowercase());
        self.append_log("note.create", json!(format!("{} ({})", note.id, note.model)));
        self.bump_graph_only();
        self.dirty = true;
        self.json_dirty = true;
        Ok(note)
    }

    pub fn delete_note(&mut self, id: &str) -> bool {
        let Some(note) = self.data.notes.remove(id) else {
            return false;
        };
        if let Some(p) = &note.parent {
            if let Some(list) = self.notes_by_parent.get_mut(p) {
                list.retain(|x| x != id);
            }
        }
        self.lower_note.remove(id);
        self.append_log("note.delete", json!(id));
        self.bump_graph_only();
        self.dirty = true;
        self.json_dirty = true;
        true
    }

    pub fn add_session(
        &mut self,
        model: &str,
        agent: Option<String>,
        summary: Option<String>,
    ) -> Session {
        let id = format!("session:{}-{}", model, base36(now_ms()));
        let session = Session {
            id: id.clone(),
            model: model.to_string(),
            agent,
            started_at: now_iso(),
            summary: summary.unwrap_or_default(),
            extra: Map::new(),
        };
        self.data.sessions.insert(id.clone(), session.clone());
        let _ = self.upsert_node("session", &id, None);
        self.append_log(
            "session.create",
            json!(format!("{} ({})", id, session.model)),
        );
        session
    }

    pub fn record_tokens(&mut self, session: Option<&str>, used: u64, saved: u64, agent: Option<&str>) {
        let key = session
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(80).collect::<String>())
            .unwrap_or_else(|| "default".to_string());
        let ag = agent
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(40).collect::<String>());
        let t = &mut self.data.tokens;
        t.all.calls += 1;
        t.all.used += used;
        t.all.saved += saved;
        let bucket = t.sessions.entry(key).or_default();
        bucket.calls += 1;
        bucket.used += used;
        bucket.saved += saved;
        if bucket.agent.is_none() {
            bucket.agent = ag;
        }
        bucket.last_at = Some(now_iso());
        self.dirty = true;
        self.json_dirty = true;
    }

    pub fn token_usage(&self) -> Value {
        let mut agents: BTreeMap<String, Value> = BTreeMap::new();
        for s in self.data.tokens.sessions.values() {
            let a = s.agent.clone().unwrap_or_else(|| "unlabeled".to_string());
            let e = agents.entry(a).or_insert_with(|| json!({"calls":0,"used":0,"saved":0,"sessions":0}));
            e["calls"] = json!(e["calls"].as_u64().unwrap_or(0) + s.calls);
            e["used"] = json!(e["used"].as_u64().unwrap_or(0) + s.used);
            e["saved"] = json!(e["saved"].as_u64().unwrap_or(0) + s.saved);
            e["sessions"] = json!(e["sessions"].as_u64().unwrap_or(0) + 1);
        }
        json!({
            "all": self.data.tokens.all,
            "sessions": self.data.tokens.sessions,
            "agents": agents,
        })
    }
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_string();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(windows)]
fn getrandom_fill(buf: &mut [u8]) -> bool {
    // rand is not a dependency; SystemTime nanos plus pid is enough for a note suffix.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    for (i, b) in buf.iter_mut().enumerate() {
        *b = ((nanos >> (i * 8)) & 0xff) as u8;
    }
    true
}

#[cfg(not(windows))]
fn getrandom_fill(buf: &mut [u8]) -> bool {
    use std::io::Read;
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        return f.read_exact(buf).is_ok();
    }
    false
}
