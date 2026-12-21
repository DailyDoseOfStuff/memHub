// Multi-graph manager: lazy load, cross-process refresh, slot-in binary
// snapshots, cumulative read-only merge, background saver.

use crate::model::*;
use crate::paths;
use crate::registry::{self, RegistryFile, Registry, CUMULATIVE_KEY};
use crate::store::{ApiError, GraphStore, Result, JSON_EXPORT_DEFAULT_SECS, SAVE_DELAY};
use fs2::FileExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub struct CumulativeCache {
    deps: Vec<(String, u64)>,
    store: Arc<RwLock<GraphStore>>,
}

struct CumCountsCache {
    deps: Vec<(String, u64)>,
    counts: (usize, usize, usize),
}

pub struct Manager {
    pub data_dir: PathBuf,
    pub registry: RwLock<RegistryFile>,
    pub default_key: String,
    stores: RwLock<HashMap<String, Arc<RwLock<GraphStore>>>>,
    cum: RwLock<Option<CumulativeCache>>,
    cum_counts: RwLock<Option<CumCountsCache>>,
    json_export_secs: u64,
}

impl Manager {
    pub fn new(data_dir: PathBuf, auto_project: bool) -> std::result::Result<Arc<Self>, ApiError> {
        fs::create_dir_all(&data_dir)
            .map_err(|e| ApiError::new(500, format!("cannot create data dir: {}", e)))?;
        Self::migrate_legacy(&data_dir)?;
        let mut registry = RegistryFile::load(&data_dir);
        let default_key = registry::default_graph_key(&mut registry, auto_project);
        registry.save().ok();
        Ok(Arc::new(Manager {
            data_dir,
            registry: RwLock::new(registry),
            default_key,
            stores: RwLock::new(HashMap::new()),
            cum: RwLock::new(None),
            cum_counts: RwLock::new(None),
            json_export_secs: std::env::var("MEMHUB_JSON_EXPORT_SECS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(JSON_EXPORT_DEFAULT_SECS),
        }))
    }

    fn migrate_legacy(data_dir: &Path) -> std::result::Result<(), ApiError> {
        let registry_path = data_dir.join("graphs.json");
        let legacy = data_dir.join("store.json");
        if registry_path.exists() || !legacy.is_file() {
            return Ok(());
        }
        let target_dir = data_dir.join("graphs").join(registry::DEFAULT_KEY);
        fs::create_dir_all(&target_dir)
            .map_err(|e| ApiError::new(500, format!("migration mkdir failed: {}", e)))?;
        let target = target_dir.join("store.json");
        // Never overwrite a migrated graph: if graphs.json was lost or deleted
        // after an earlier migration, the old top-level store.json is stale.
        if !target.exists() && !target_dir.join("store.bin").exists() {
            fs::copy(&legacy, &target)
                .map_err(|e| ApiError::new(500, format!("legacy store copy failed: {}", e)))?;
        }
        let mut reg = Registry::default();
        reg.graphs.insert(
            registry::DEFAULT_KEY.to_string(),
            crate::registry::GraphEntry {
                key: registry::DEFAULT_KEY.to_string(),
                name: "Default".to_string(),
                root: None,
                created_at: now_iso(),
                updated_at: None,
                legacy: true,
            },
        );
        fs::write(&registry_path, serde_json::to_vec_pretty(&reg).unwrap_or_default())
            .map_err(|e| ApiError::new(500, format!("registry write failed: {}", e)))?;
        Ok(())
    }

    pub fn graph_dir(&self, key: &str) -> PathBuf {
        self.data_dir.join("graphs").join(key)
    }

    pub fn open(&self, key: &str) -> Result<Arc<RwLock<GraphStore>>> {
        if key == CUMULATIVE_KEY {
            return self.cumulative();
        }
        let key = if key.trim().is_empty() {
            self.default_key.clone()
        } else {
            paths::sanitize_key(key).ok_or_else(|| ApiError::bad("invalid graph key"))?
        };
        if let Some(s) = self.stores.read().ok().and_then(|m| m.get(&key).cloned()) {
            self.refresh_if_stale(&s);
            return Ok(s);
        }
        let (name, root, known) = {
            let mut reg = self.registry.write().map_err(|_| ApiError::new(500, "registry lock"))?;
            let known = reg.data.graphs.contains_key(&key);
            let e = reg.ensure(&key, &key, None);
            if !known {
                reg.save().ok();
            }
            (e.name, e.root, known)
        };
        let _ = root;
        let _ = known;
        let dir = self.graph_dir(&key);
        let data = self.load_data(&key, &dir)?;
        let store = Arc::new(RwLock::new(GraphStore::from_data(&key, &name, dir, data, false)));
        {
            let mut map = self.stores.write().map_err(|_| ApiError::new(500, "store lock"))?;
            map.insert(key.clone(), store.clone());
        }
        self.refresh_if_stale(&store);
        Ok(store)
    }

    fn load_data(&self, key: &str, dir: &Path) -> std::result::Result<StoreData, ApiError> {
        let json_path = dir.join("store.json");
        let bin_path = dir.join("store.bin");
        let jm = paths::file_mtime(&json_path);
        let bm = paths::file_mtime(&bin_path);
        let use_bin = match (jm, bm) {
            (Some(j), Some(b)) => b >= j,
            (None, Some(_)) => true,
            _ => false,
        };
        if use_bin {
            if let Ok(raw) = fs::read(&bin_path) {
                if let Ok(mut d) = ciborium::from_reader::<StoreData, _>(raw.as_slice()) {
                    d.ensure_defaults();
                    return Ok(d);
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(&json_path) {
            match serde_json::from_str::<StoreData>(&raw) {
                Ok(mut d) => {
                    d.ensure_defaults();
                    return Ok(d);
                }
                Err(e) => {
                    return Err(ApiError::new(
                        500,
                        format!("graph {} store.json parse failed: {}", key, e),
                    ))
                }
            }
        }
        let _ = key;
        Ok(StoreData::default())
    }

    fn refresh_if_stale(&self, store: &Arc<RwLock<GraphStore>>) {
        let mut s = match store.try_write() {
            Ok(s) => s,
            Err(_) => return,
        };
        if s.cumulative || s.dirty || s.last_stat.elapsed() < Duration::from_millis(1000) {
            return;
        }
        s.last_stat = Instant::now();
        let dir = s.dir.clone();
        let key = s.key.clone();
        let bin = dir.join("store.bin");
        let json = dir.join("store.json");
        let newest = [paths::file_mtime(&bin), paths::file_mtime(&json)]
            .into_iter()
            .flatten()
            .max();
        let Some(newest) = newest else { return };
        if s.disk_stamp.map(|d| newest <= d).unwrap_or(false) {
            return;
        }
        if let Ok(data) = self.load_data(&key, &dir) {
            s.data = data;
            s.disk_stamp = Some(newest);
            s.rebuild_indexes();
            s.bump();
        }
    }

    pub fn cumulative(&self) -> Result<Arc<RwLock<GraphStore>>> {
        let keys: Vec<String> = self
            .registry
            .read()
            .map(|r| r.data.graphs.keys().cloned().collect())
            .unwrap_or_default();
        let mut stores = Vec::new();
        for k in keys {
            if let Ok(s) = self.open(&k) {
                stores.push((k, s));
            }
        }
        let deps: Vec<(String, u64)> = stores
            .iter()
            .map(|(k, s)| (k.clone(), s.read().map(|g| g.rev).unwrap_or(0)))
            .collect();
        if let Some(c) = self.cum.read().ok().and_then(|c| c.as_ref().map(|c| (c.deps.clone(), c.store.clone()))) {
            if c.0 == deps {
                return Ok(c.1);
            }
        }
        let mut merged = StoreData {
            version: 1,
            ..Default::default()
        };
        let mut seen_edges = std::collections::HashSet::new();
        let mut seen_notes = std::collections::HashSet::new();
        for (_, arc) in &stores {
            let Ok(g) = arc.read() else { continue };
            for (id, n) in &g.data.nodes {
                match merged.nodes.get(id) {
                    Some(old) if old.updated_at >= n.updated_at => {}
                    Some(old)
                        if old.embedding.as_ref().map(|e| e.at).unwrap_or(0)
                            > n.embedding.as_ref().map(|e| e.at).unwrap_or(0) =>
                    {
                        let mut newer = n.clone();
                        newer.embedding = old.embedding.clone();
                        merged.nodes.insert(id.clone(), newer);
                    }
                    _ => {
                        merged.nodes.insert(id.clone(), n.clone());
                    }
                }
            }
            for e in &g.data.edges {
                if seen_edges.insert(e.id.clone()) {
                    merged.edges.push(e.clone());
                }
            }
            for (id, n) in &g.data.notes {
                if seen_notes.insert(id.clone()) {
                    merged.notes.insert(id.clone(), n.clone());
                }
            }
            for (id, s) in &g.data.sessions {
                merged.sessions.entry(id.clone()).or_insert_with(|| s.clone());
            }
            for l in &g.data.log {
                merged.log.push(l.clone());
            }
            let t = &g.data.tokens;
            merged.tokens.all.calls += t.all.calls;
            merged.tokens.all.used += t.all.used;
            merged.tokens.all.saved += t.all.saved;
            for (k, b) in &t.sessions {
                let e = merged.tokens.sessions.entry(k.clone()).or_default();
                e.calls += b.calls;
                e.used += b.used;
                e.saved += b.saved;
                if e.agent.is_none() {
                    e.agent = b.agent.clone();
                }
                if b.last_at.as_ref().map(|s| e.last_at.as_ref().map(|x| s > x).unwrap_or(true)).unwrap_or(false) {
                    e.last_at = b.last_at.clone();
                }
            }
        }
        if merged.log.len() > crate::store::LOG_CAP {
            let cut = merged.log.len() - crate::store::LOG_CAP;
            merged.log.drain(0..cut);
        }
        let mut gs = GraphStore::from_data(CUMULATIVE_KEY, "All projects", self.data_dir.clone(), merged, true);
        gs.rev = deps.iter().map(|(_, r)| *r).sum::<u64>().max(1);
        let arc = Arc::new(RwLock::new(gs));
        if let Ok(mut c) = self.cum.write() {
            *c = Some(CumulativeCache {
                deps,
                store: arc.clone(),
            });
        }
        Ok(arc)
    }

    pub fn list_graphs(&self) -> Value {
        let keys: Vec<String> = self
            .registry
            .read()
            .map(|r| r.data.graphs.keys().cloned().collect())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(keys.len());
        let mut deps = Vec::with_capacity(keys.len());
        let mut non_empty: Vec<(Arc<RwLock<GraphStore>>, (usize, usize, usize))> = Vec::new();
        for key in keys {
            if let Ok(s) = self.open(&key) {
                if let Ok(g) = s.read() {
                    let counts = g.counts();
                    let (nodes, edges, notes) = counts;
                    deps.push((g.key.clone(), g.rev));
                    out.push(json!({
                        "key": g.key,
                        "name": g.name,
                        "nodes": nodes,
                        "edges": edges,
                        "notes": notes,
                        "isDefault": g.key == self.default_key,
                    }));
                    if nodes > 0 || edges > 0 || notes > 0 {
                        non_empty.push((s.clone(), counts));
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            a.get("name")
                .and_then(|v| v.as_str())
                .cmp(&b.get("name").and_then(|v| v.as_str()))
        });
        let cached = self
            .cum_counts
            .read()
            .ok()
            .and_then(|c| c.as_ref().filter(|cc| cc.deps == deps).map(|cc| cc.counts));
        let (cum_nodes, cum_edges, cum_notes) = if let Some(counts) = cached {
            counts
        } else {
            let counts = match non_empty.len() {
                0 => (0, 0, 0),
                1 => non_empty[0].1,
                _ => {
                    let guards: Vec<_> = non_empty.iter().filter_map(|(s, _)| s.read().ok()).collect();
                    let mut node_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
                    let mut edge_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
                    let mut note_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
                    for g in &guards {
                        for id in g.data.nodes.keys() {
                            node_ids.insert(id.as_str());
                        }
                        for e in &g.data.edges {
                            edge_ids.insert(e.id.as_str());
                        }
                        for id in g.data.notes.keys() {
                            note_ids.insert(id.as_str());
                        }
                    }
                    (node_ids.len(), edge_ids.len(), note_ids.len())
                }
            };
            if let Ok(mut c) = self.cum_counts.write() {
                *c = Some(CumCountsCache { deps, counts });
            }
            counts
        };
        json!({
            "graphs": out,
            "default": self.default_key,
            "cumulative": { "key": CUMULATIVE_KEY, "name": "All projects", "nodes": cum_nodes, "edges": cum_edges, "notes": cum_notes }
        })
    }

    pub fn flush(&self, key: &str, force_json: bool) {
        let Ok(store) = self.open(key) else { return };
        let Ok(mut s) = store.write() else { return };
        if s.dirty || s.json_dirty || force_json {
            self.save(&mut s, force_json);
        }
    }

    pub fn flush_all(&self) {
        let stores: Vec<Arc<RwLock<GraphStore>>> = self
            .stores
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for arc in stores {
            if let Ok(mut s) = arc.write() {
                if s.dirty
                    || (s.json_dirty
                        && s.last_json_save.elapsed() >= Duration::from_secs(self.json_export_secs))
                {
                    self.save(&mut s, false);
                }
            }
        }
    }

    /// Persist a store. Never panics; a failure is logged once per distinct
    /// error, kept in `save_error`, and leaves the store dirty so the background
    /// saver retries instead of dropping the write.
    pub fn save(&self, s: &mut GraphStore, force_json: bool) {
        if s.cumulative {
            s.dirty = false;
            s.json_dirty = false;
            return;
        }
        match self.persist(s, force_json) {
            Ok(()) => {
                if s.save_error.take().is_some() {
                    eprintln!("[memhub] save {}: recovered", s.dir.display());
                }
                s.dirty = false;
            }
            Err(e) => {
                if s.save_error.as_deref() != Some(e.as_str()) {
                    eprintln!("[memhub] save {} failed: {}", s.dir.display(), e);
                }
                s.save_error = Some(e);
                s.dirty = true;
            }
        }
    }

    fn persist(&self, s: &mut GraphStore, force_json: bool) -> std::result::Result<(), String> {
        fs::create_dir_all(&s.dir).map_err(|e| format!("mkdir: {}", e))?;
        let lock_path = s.dir.join(".write.lock");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path);
        let _guard = lock.ok().inspect(|f| {
            let _ = f.lock_exclusive();
        });
        // Rewrite store.bin only for real changes; a JSON-only export skips it.
        if s.dirty || force_json {
            let bin_tmp = s.dir.join("store.bin.tmp");
            let bin = s.dir.join("store.bin");
            // CBOR, not bincode: the model uses #[serde(flatten)], which bincode
            // cannot encode, so every bincode save failed and nothing reached disk.
            let mut bytes = Vec::new();
            ciborium::into_writer(&s.data, &mut bytes).map_err(|e| format!("encode store.bin: {}", e))?;
            write_atomic(&bin_tmp, &bin, &bytes).map_err(|e| format!("store.bin: {}", e))?;
            s.disk_stamp = paths::file_mtime(&bin);
        }
        let should_json = force_json
            || (s.json_dirty && s.last_json_save.elapsed() >= Duration::from_secs(self.json_export_secs));
        if should_json {
            let bytes = serde_json::to_vec(&s.data).map_err(|e| format!("encode store.json: {}", e))?;
            let json_tmp = s.dir.join("store.json.tmp");
            write_atomic(&json_tmp, &s.dir.join("store.json"), &bytes)
                .map_err(|e| format!("store.json: {}", e))?;
            s.json_dirty = false;
            s.last_json_save = Instant::now();
        }
        Ok(())
    }

    pub fn start_saver(self: &Arc<Self>) {
        let mgr = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(250));
            let stores: Vec<Arc<RwLock<GraphStore>>> = mgr
                .stores
                .read()
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default();
            let json_interval = Duration::from_secs(mgr.json_export_secs);
            for arc in stores {
                if let Ok(mut s) = arc.try_write() {
                    let need_bin = s.dirty && s.last_json_save.elapsed() >= SAVE_DELAY;
                    let need_json = s.json_dirty && s.last_json_save.elapsed() >= json_interval;
                    if need_bin || need_json {
                        mgr.save(&mut s, false);
                    }
                }
            }
        });
    }

    /// Write a mutation and persist immediately (MCP/CLI durability).
    pub fn write<T>(&self, key: &str, f: impl FnOnce(&mut GraphStore) -> Result<T>) -> Result<T> {
        let store = self.open(key)?;
        let mut s = store.write().map_err(|_| ApiError::new(500, "store lock"))?;
        if s.cumulative {
            return Err(ApiError::bad("cumulative graph is read-only"));
        }
        let out = f(&mut s)?;
        s.dirty = true;
        self.save(&mut s, false);
        Ok(out)
    }
}

fn write_atomic(tmp: &Path, dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, dest)
}

/// Absolute path for a graph store, used by backup.
pub fn store_file(mgr: &Manager, key: &str) -> PathBuf {
    mgr.graph_dir(key).join("store.json")
}

pub fn backup(mgr: &Manager, key: &str) -> std::result::Result<Value, ApiError> {
    let store = mgr.open(key)?;
    let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
    let dir = mgr.data_dir.clone();
    fs::create_dir_all(&dir).map_err(|e| ApiError::new(500, e.to_string()))?;
    let ts = now_iso().replace([':', '.'], "-");
    let file = dir.join(format!("backup-{}-{}.json", g.key.replace('*', "all"), ts));
    let bytes = serde_json::to_vec_pretty(&g.data).map_err(|e| ApiError::new(500, e.to_string()))?;
    fs::write(&file, bytes).map_err(|e| ApiError::new(500, e.to_string()))?;
    Ok(json!({ "ok": true, "file": file.to_string_lossy() }))
}

pub fn graph_key_from_parts(explicit: Option<&str>, fallback: &str) -> String {
    explicit
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

pub type StoreHandle = Arc<RwLock<GraphStore>>;
pub type SharedGraph = Arc<RwLock<GraphStore>>;
