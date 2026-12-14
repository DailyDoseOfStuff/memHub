// HTTP surface. Same contract as v1 plus `?graph=<key>` scoping and
// `GET /api/graphs`. Uses a small worker pool and per-revision response caches.
use crate::embed;
use crate::graph;
use crate::layout_service;
use crate::manager::{self, Manager};
use crate::model::LayoutLink;
use crate::registry::CUMULATIVE_KEY;
use crate::store::{ApiError, GraphStore};
use flate2::write::GzEncoder;
use flate2::Compression;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const BODY_LIMIT: usize = 2 * 1024 * 1024;

struct GraphCacheEntry {
    rev: u64,
    plain: Arc<Vec<u8>>,
    gz: Arc<Vec<u8>>,
}

struct LayoutCacheEntry {
    key: String,
    plain: Arc<Vec<u8>>,
    gz: Arc<Vec<u8>>,
}

pub struct App {
    pub mgr: Arc<Manager>,
    cache: Mutex<HashMap<String, GraphCacheEntry>>,
    layout_cache: Mutex<HashMap<String, LayoutCacheEntry>>,
    web_dir: PathBuf,
    started: Instant,
}

impl App {
    pub fn new(mgr: Arc<Manager>) -> Arc<Self> {
        Arc::new(App {
            mgr,
            cache: Mutex::new(HashMap::new()),
            layout_cache: Mutex::new(HashMap::new()),
            web_dir: web_dir(),
            started: Instant::now(),
        })
    }

    fn handle(self: &Arc<Self>, mut req: Request, stop: &AtomicBool) {
        let method = req.method().clone();
        let raw_url = req.url().to_string();
        let (raw_path, raw_query) = match raw_url.split_once('?') {
            Some((p, q)) => (p, q),
            None => (raw_url.as_str(), ""),
        };
        let path = percent_decode_str(raw_path)
            .decode_utf8_lossy()
            .to_string();
        let query = parse_query(raw_query);

        if method == Method::Options {
            let resp = Response::from_data(Vec::new())
                .with_status_code(204)
                .with_header(cors_origin());
            let _ = req.respond(with_cors(resp));
            return;
        }

        if !path.starts_with("/api/") {
            if method == Method::Get || method == Method::Head {
                let _ = self.serve_static(req, &path);
            } else {
                let _ = respond_json(req, 405, json!({ "error": "method not allowed" }));
            }
            return;
        }

        let graph_key = match graph_key(&req, &query, &self.mgr.default_key) {
            Ok(k) => k,
            Err(e) => {
                let _ = respond_json(req, e.code, json!({ "error": e.message }));
                return;
            }
        };

        if method == Method::Get && path == "/api/graph" {
            let _ = self.respond_graph(req, &query, &graph_key);
            return;
        }

        if method == Method::Get && path == "/api/layout" {
            let _ = self.respond_layout(req, &graph_key);
            return;
        }

        let body = if method == Method::Post {
            match read_body(&mut req) {
                Ok(v) => v,
                Err(e) => {
                    let _ = respond_json(req, e.code, json!({ "error": e.message }));
                    return;
                }
            }
        } else {
            Value::Null
        };

        let out: Result<(u16, Value), ApiError> = self.route(&method, &path, &query, &body, &graph_key);
        match out {
            Ok((code, v)) => {
                let _ = respond_json(req, code, v);
            }
            Err(e) => {
                let _ = respond_json(req, e.code, json!({ "error": e.message }));
            }
        }
        let _ = stop;
    }

    fn route(
        self: &Arc<Self>,
        method: &Method,
        path: &str,
        query: &HashMap<String, String>,
        body: &Value,
        graph_key: &str,
    ) -> Result<(u16, Value), ApiError> {
        // ---- health ----
        if *method == Method::Get && path == "/api/health" {
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let (nodes, edges, notes) = g.counts();
            return Ok((
                200,
                json!({
                    "ok": true,
                    "version": crate::VERSION,
                    "graph": g.key,
                    "counts": { "nodes": nodes, "edges": edges, "notes": notes, "sessions": g.data.sessions.len() },
                    "saveError": g.save_error,
                }),
            ));
        }

        // ---- graph registry ----
        if *method == Method::Get && path == "/api/graphs" {
            return Ok((200, self.mgr.list_graphs()));
        }

        // ---- full graph is handled before body parsing (raw byte cache) ----

        // ---- cached vectors ----
        if *method == Method::Get && path == "/api/embeddings" {
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let mut vectors = Map::new();
            for n in g.data.nodes.values() {
                if let Some(e) = &n.embedding {
                    if !e.v.is_empty() {
                        vectors.insert(n.id.clone(), json!(e.v));
                    }
                }
            }
            return Ok((
                200,
                json!({
                    "status": embed::status(),
                    "rev": embed_rev(&g),
                    "dim": 384,
                    "vectors": vectors,
                }),
            ));
        }

        if *method == Method::Get && path == "/api/embed/status" {
            return Ok((200, embed::status()));
        }

        if *method == Method::Get && path == "/api/stats" {
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, graph::stats(&g)));
        }

        if *method == Method::Get && path == "/api/tokens" {
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, g.token_usage()));
        }

        if *method == Method::Post && path == "/api/tokens/record" {
            let session = body.get("session").and_then(|v| v.as_str());
            let agent = body.get("agent").and_then(|v| v.as_str());
            let used = body.get("used").and_then(|v| v.as_u64()).unwrap_or(0);
            let saved = body.get("saved").and_then(|v| v.as_u64()).unwrap_or(0);
            let target = if graph_key == CUMULATIVE_KEY {
                self.mgr.default_key.clone()
            } else {
                graph_key.to_string()
            };
            let sess = self.mgr.write(&target, |g| {
                g.record_tokens(session, used, saved, agent);
                Ok(g.data.tokens.sessions.get(session.unwrap_or("default")).cloned())
            })?;
            return Ok((200, json!({ "ok": true, "session": sess })));
        }

        // ---- deterministic layout: handled before routing (raw gzip cache) ----

        // ---- node ----
        if let Some(rest) = path.strip_prefix("/api/node/") {
            if *method == Method::Get {
                return self.get_node(rest, graph_key);
            }
            if *method == Method::Delete {
                let raw = rest.to_string();
                let store = self.mgr.open(graph_key)?;
                let resolved = {
                    let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
                    g.resolve_id(&raw)
                };
                let Some(nid) = resolved else {
                    return Err(ApiError::not_found("node not found"));
                };
                self.mgr.write(graph_key, |g| Ok(g.delete_node(&nid)))?;
                return Ok((200, json!({ "deleted": true })));
            }
        }

        if *method == Method::Post && path == "/api/node" {
            let kind = require_str(body, "type")?;
            let label = require_str(body, "label")?;
            let meta = body.get("meta").cloned();
            let node = self.mgr.write(graph_key, |g| g.upsert_node(kind, label, meta))?;
            return Ok((200, json!({ "node": public_value(&node) })));
        }

        // ---- edge ----
        if *method == Method::Post && path == "/api/edge" {
            let source = require_str(body, "source")?;
            let target = require_str(body, "target")?;
            let kind = body.get("type").and_then(|v| v.as_str());
            let weight = body.get("weight").and_then(|v| v.as_f64());
            let meta = body.get("meta").cloned();
            let edge = self
                .mgr
                .write(graph_key, |g| Ok(g.upsert_edge(source, target, kind, weight, meta)))?;
            return Ok((200, json!({ "edge": edge })));
        }

        if let Some(rest) = path.strip_prefix("/api/edge/") {
            if *method == Method::Delete {
                let id = rest.to_string();
                self.mgr.write(graph_key, |g| Ok(g.delete_edge(&id)))?;
                return Ok((200, json!({ "deleted": true })));
            }
        }

        // ---- notes ----
        if *method == Method::Post && path == "/api/notes" {
            let text = require_str(body, "text")?;
            let parent = body
                .get("parent")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let tags = body
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let model = body.get("model").and_then(|v| v.as_str()).map(|s| s.to_string());
            let session = body
                .get("session")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let note = self
                .mgr
                .write(graph_key, |g| g.add_note(text, parent, tags, model, session))?;
            return Ok((200, json!({ "note": note })));
        }

        if *method == Method::Get && path == "/api/notes" {
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let notes = graph::list_notes(
                &g,
                query.get("parent").map(|s| s.as_str()),
                query.get("q").map(|s| s.as_str()),
                query.get("tag").map(|s| s.as_str()),
            );
            return Ok((200, json!({ "notes": notes })));
        }

        if let Some(rest) = path.strip_prefix("/api/notes/") {
            if *method == Method::Delete {
                let id = rest.to_string();
                self.mgr.write(graph_key, |g| Ok(g.delete_note(&id)))?;
                return Ok((200, json!({ "deleted": true })));
            }
        }

        // ---- sessions ----
        if *method == Method::Post && path == "/api/sessions" {
            let model = require_str(body, "model")?;
            let agent = body.get("agent").and_then(|v| v.as_str()).map(|s| s.to_string());
            let summary = body
                .get("summary")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let session =
                self.mgr
                    .write(graph_key, |g| Ok(g.add_session(model, agent, summary)))?;
            return Ok((200, json!({ "session": session })));
        }

        // ---- search ----
        if *method == Method::Get && path == "/api/search" {
            let q = query.get("q").map(|s| s.as_str()).unwrap_or("");
            let limit = query.get("limit").and_then(|s| s.parse::<i64>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, json!({ "results": graph::search(&g, q, limit) })));
        }

        // ---- recall ----
        if *method == Method::Get && path == "/api/recall" {
            let q = query.get("q").map(|s| s.as_str()).unwrap_or("");
            let limit = query.get("limit").and_then(|s| s.parse::<i64>().ok());
            let budget = query
                .get("budget")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|b| *b > 0);
            let session = query.get("session").map(|s| s.as_str());
            let agent = query
                .get("agent")
                .map(|s| s.to_string())
                .or_else(|| std::env::var("MEMHUB_AGENT").ok())
                .filter(|s| !s.trim().is_empty());
            let qvec = embed::embed(q);
            let store = self.mgr.open(graph_key)?;
            let ranked = {
                let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
                graph::recall(&g, q, limit, qvec.as_deref())
            };
            let hits = ranked["results"].as_array().cloned().unwrap_or_default();
            if let Some(budget) = budget {
                let ctx = {
                    let store = self.mgr.open(graph_key)?;
                    let mut g = store.write().map_err(|_| ApiError::new(500, "store lock"))?;
                    graph::recall_context(
                        &mut g,
                        &hits,
                        Some(budget),
                        session,
                        agent.as_deref(),
                        false,
                    )
                };
                let used = ctx["tokens"]["used"].as_u64().unwrap_or(0);
                let saved = ctx["tokens"]["saved"].as_u64().unwrap_or(0);
                let target = if graph_key == CUMULATIVE_KEY {
                    self.mgr.default_key.clone()
                } else {
                    graph_key.to_string()
                };
                self.mgr.write(&target, |g| {
                    g.record_tokens(session, used, saved, agent.as_deref());
                    Ok(())
                })?;
                return Ok((
                    200,
                    json!({
                        "mode": ranked["mode"],
                        "ranking": ctx["rankedHits"],
                        "nodes": ctx["nodes"],
                        "tokens": ctx["tokens"],
                    }),
                ));
            }
            return Ok((200, ranked));
        }

        // ---- query / neighborhood ----
        if let Some(rest) = path.strip_prefix("/api/query/") {
            if *method == Method::Get {
                let hops = query.get("hops").and_then(|s| s.parse::<i64>().ok());
                let store = self.mgr.open(graph_key)?;
                let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
                return Ok((200, graph::neighbors(&g, rest, hops)?));
            }
        }

        // ---- backup ----
        if *method == Method::Post && path == "/api/backup" {
            return Ok((200, manager::backup(&self.mgr, graph_key)?));
        }

        // ---- log ----
        if *method == Method::Get && path == "/api/log" {
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50);
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let log: Vec<Value> = if limit == 0 {
                Vec::new()
            } else {
                let len = g.data.log.len();
                g.data.log[len.saturating_sub(limit)..]
                    .iter()
                    .map(|l| serde_json::to_value(l).unwrap_or(Value::Null))
                    .collect()
            };
            return Ok((200, json!({ "log": log })));
        }

        // ---- graph intelligence and exports (JS reference engine only) ----
        // The analysis functions are pure JS shared by REST, MCP and the CLI, so
        // there is one implementation to keep correct. The Rust engine says so
        // plainly instead of returning a bare 404 that looks like a bug.
        if *method == Method::Get && is_js_only_path(path) {
            return Ok((
                501,
                json!({
                    "error": "not available on the Rust engine",
                    "hint": "Run `memhub serve` with MEMHUB_ENGINE=node to serve this over HTTP, or use the `memhub analyze|god|communities|path|explain|query|export` CLI commands and the MCP tools, which read the store directly.",
                    "path": path,
                }),
            ));
        }

        Ok((404, json!({ "error": "not found" })))
    }

    fn get_node(&self, raw_id: &str, graph_key: &str) -> Result<(u16, Value), ApiError> {
        let store = self.mgr.open(graph_key)?;
        let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
        let id = g
            .resolve_id(raw_id)
            .ok_or_else(|| ApiError::not_found("node not found"))?;
        let node = g
            .data
            .nodes
            .get(&id)
            .ok_or_else(|| ApiError::not_found("node not found"))?;
        let edges = g.edges_of(&id);
        let mut weights: HashMap<String, f64> = HashMap::new();
        for e in &edges {
            let other = if e.source == id { &e.target } else { &e.source };
            if other == &id {
                continue;
            }
            let w = if e.weight > 0.0 { e.weight } else { 1.0 };
            weights
                .entry(other.clone())
                .and_modify(|x| {
                    if w > *x {
                        *x = w;
                    }
                })
                .or_insert(w);
        }
        let neighbors: Vec<Value> = weights
            .iter()
            .filter_map(|(nid, w)| {
                g.data.nodes.get(nid).map(|n| {
                    let mut v = public_value(n);
                    v["value"] = json!(w);
                    v
                })
            })
            .collect();
        let notes = g.notes_of(&id);
        Ok((
            200,
            json!({
                "node": public_value(node),
                "edges": edges,
                "neighbors": neighbors,
                "notes": notes,
                "description": graph::describe(&g, node),
                "origin": g.node_origin(&id),
            }),
        ))
    }

    fn respond_graph(
        &self,
        req: Request,
        query: &HashMap<String, String>,
        graph_key: &str,
    ) -> std::io::Result<()> {
        let accepts_gzip = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Accept-Encoding") && h.value.as_str().contains("gzip"));
        let store = match self.mgr.open(graph_key) {
            Ok(s) => s,
            Err(e) => return respond_json(req, e.code, json!({ "error": e.message })),
        };
        let g = match store.read() {
            Ok(g) => g,
            Err(_) => return respond_json(req, 500, json!({ "error": "store lock" })),
        };
        let rev = g.rev;
        let client_rev = query.get("rev").and_then(|s| s.parse::<u64>().ok());
        if client_rev == Some(rev) {
            if let Ok(c) = self.cache.lock() {
                if c.get(graph_key).map(|e| e.rev == rev).unwrap_or(false) {
                    drop(g);
                    return respond_json(req, 200, json!({ "unchanged": true, "rev": rev }));
                }
            }
        }
        if let Ok(c) = self.cache.lock() {
            if let Some(e) = c.get(graph_key) {
                if e.rev == rev {
                    let bytes = if accepts_gzip {
                        e.gz.clone()
                    } else {
                        e.plain.clone()
                    };
                    drop(g);
                    return respond_bytes(req, 200, &bytes, accepts_gzip);
                }
            }
        }
        let nodes: Vec<GraphNode<'_>> = g
            .data
            .nodes
            .values()
            .map(|n| GraphNode {
                id: &n.id,
                kind: &n.kind,
                label: &n.label,
                meta: slim_meta(&n.meta),
            })
            .collect();
        let edges: Vec<GraphEdge<'_>> = g
            .data
            .edges
            .iter()
            .map(|e| GraphEdge {
                source: &e.source,
                target: &e.target,
                kind: &e.kind,
                weight: e.weight,
            })
            .collect();
        let notes: Vec<&crate::model::Note> = g.data.notes.values().collect();
        let payload = GraphResponse {
            nodes,
            edges,
            notes,
            embed_rev: embed_rev(&g),
            rev,
            graph: &g.key,
        };
        let plain = Arc::new(serde_json::to_vec(&payload).unwrap_or_default());
        drop(g);
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        let gz = if enc.write_all(&plain).is_ok() {
            Arc::new(enc.finish().unwrap_or_default())
        } else {
            Arc::new(Vec::new())
        };
        if let Ok(mut c) = self.cache.lock() {
            c.insert(
                graph_key.to_string(),
                GraphCacheEntry {
                    rev,
                    plain: plain.clone(),
                    gz: gz.clone(),
                },
            );
        }
        let bytes = if accepts_gzip { gz } else { plain };
        respond_bytes(req, 200, &bytes, accepts_gzip)
    }

    fn respond_layout(&self, req: Request, graph_key: &str) -> std::io::Result<()> {
        let accepts_gzip = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Accept-Encoding") && h.value.as_str().contains("gzip"));
        let store = match self.mgr.open(graph_key) {
            Ok(s) => s,
            Err(_) => {
                let bytes = serde_json::to_vec(&json!({
                    "status": "stale",
                    "hash": null,
                    "rev": 0,
                    "positions": {},
                    "links": [],
                }))
                .unwrap_or_default();
                return respond_bytes(req, 200, &bytes, false);
            }
        };

        let needs_ensure = {
            let g = match store.read() {
                Ok(g) => g,
                Err(_) => return respond_json(req, 500, json!({ "error": "store lock" })),
            };
            let fresh = layout_service::is_fresh(&g);
            if fresh || g.layout_running {
                let rev = embed_rev(&g);
                let status = if fresh { "ready" } else { "stale" };
                let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
                let key = format!("{rev}|{hash_str}|{status}");
                if let Ok(cache) = self.layout_cache.lock() {
                    if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                        let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                        drop(cache);
                        drop(g);
                        return respond_bytes(req, 200, &bytes, accepts_gzip);
                    }
                }
                let payload = LayoutResponse {
                    status,
                    hash: &g.data.layout.hash,
                    rev: &rev,
                    positions: &g.data.layout.positions,
                    links: &g.data.layout.links,
                };
                let plain = Arc::new(serde_json::to_vec(&payload).unwrap_or_default());
                drop(g);
                return self.cache_and_respond_layout(req, graph_key, key, plain, accepts_gzip);
            }
            true
        };

        if needs_ensure {
            layout_service::ensure_state(&self.mgr, graph_key);
        }

        let g = match store.read() {
            Ok(g) => g,
            Err(_) => return respond_json(req, 500, json!({ "error": "store lock" })),
        };
        let rev = embed_rev(&g);
        let status = if layout_service::is_fresh(&g) { "ready" } else { "stale" };
        let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
        let key = format!("{rev}|{hash_str}|{status}");
        if let Ok(cache) = self.layout_cache.lock() {
            if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                drop(cache);
                drop(g);
                return respond_bytes(req, 200, &bytes, accepts_gzip);
            }
        }
        let payload = LayoutResponse {
            status,
            hash: &g.data.layout.hash,
            rev: &rev,
            positions: &g.data.layout.positions,
            links: &g.data.layout.links,
        };
        let plain = Arc::new(serde_json::to_vec(&payload).unwrap_or_default());
        drop(g);
        self.cache_and_respond_layout(req, graph_key, key, plain, accepts_gzip)
    }

    fn cache_and_respond_layout(
        &self,
        req: Request,
        graph_key: &str,
        key: String,
        plain: Arc<Vec<u8>>,
        accepts_gzip: bool,
    ) -> std::io::Result<()> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        let gz = if enc.write_all(&plain).is_ok() {
            Arc::new(enc.finish().unwrap_or_default())
        } else {
            Arc::new(Vec::new())
        };
        {
            let mut cache = match self.layout_cache.lock() {
                Ok(c) => c,
                Err(e) => e.into_inner(),
            };
            if cache.len() > 16 {
                cache.clear();
            }
            cache.insert(
                graph_key.to_string(),
                LayoutCacheEntry {
                    key,
                    plain: plain.clone(),
                    gz: gz.clone(),
                },
            );
        }
        let bytes = if accepts_gzip { gz } else { plain };
        respond_bytes(req, 200, &bytes, accepts_gzip)
    }

    fn serve_static(&self, req: Request, path: &str) -> std::io::Result<()> {
        let rel = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
        if rel.contains("..") || rel.contains('\\') {
            return respond_json(req, 400, json!({ "error": "bad path" }));
        }
        let file = self.web_dir.join(rel);
        let data = match std::fs::read(&file) {
            Ok(d) => d,
            Err(_) => return respond_json(req, 404, json!({ "error": "not found" })),
        };
        let mime = mime_for(rel);
        let resp = Response::from_data(data)
            .with_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap())
            .with_header(cors_origin());
        let _ = req.respond(with_cors(resp));
        Ok(())
    }

    pub fn uptime_ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }
}

#[derive(Serialize)]
struct GraphNode<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    label: &'a str,
    #[serde(skip_serializing_if = "Value::is_null")]
    meta: Value,
}

#[derive(Serialize)]
struct GraphEdge<'a> {
    source: &'a str,
    target: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    weight: f64,
}

/// /api/graph stays a topology payload: full node metadata arrives per node via
/// /api/node. Keep `meta.project` (library grouping) and a short desc preview.
const GRAPH_DESC_PREVIEW: usize = 140;

fn slim_meta(meta: &Value) -> Value {
    let Some(obj) = meta.as_object() else {
        return Value::Null;
    };
    let mut out = Map::new();
    if let Some(project) = obj.get("project").and_then(|v| v.as_str()) {
        out.insert("project".to_string(), Value::String(project.to_string()));
    }
    if let Some(desc) = obj.get("desc").and_then(|v| v.as_str()) {
        let desc = desc.trim();
        if !desc.is_empty() {
            let preview: String = desc.chars().take(GRAPH_DESC_PREVIEW).collect();
            out.insert("desc".to_string(), Value::String(preview));
        }
    }
    if out.is_empty() {
        Value::Null
    } else {
        Value::Object(out)
    }
}

#[derive(Serialize)]
struct GraphResponse<'a> {
    nodes: Vec<GraphNode<'a>>,
    edges: Vec<GraphEdge<'a>>,
    notes: Vec<&'a crate::model::Note>,
    #[serde(rename = "embedRev")]
    embed_rev: Value,
    rev: u64,
    graph: &'a str,
}

#[derive(Serialize)]
struct LayoutResponse<'a> {
    status: &'static str,
    hash: &'a Option<String>,
    rev: &'a Value,
    positions: &'a BTreeMap<String, [f64; 3]>,
    links: &'a Vec<LayoutLink>,
}

fn public_value(n: &crate::model::Node) -> Value {
    GraphStore::public_node(n)
}

fn embed_rev(g: &GraphStore) -> Value {
    let mut count = 0u64;
    let mut sum = 0u64;
    for n in g.data.nodes.values() {
        if let Some(e) = &n.embedding {
            if !e.v.is_empty() {
                count += 1;
                sum += e.at;
            }
        }
    }
    if count == 0 {
        json!(0)
    } else {
        json!(format!("{}:{}", count, sum))
    }
}

fn graph_key(
    req: &Request,
    query: &HashMap<String, String>,
    default: &str,
) -> Result<String, ApiError> {
    if let Some(g) = query.get("graph").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if g == CUMULATIVE_KEY {
            return Ok(CUMULATIVE_KEY.to_string());
        }
        return crate::paths::sanitize_key(g).ok_or_else(|| ApiError::bad("invalid graph key"));
    }
    for h in req.headers() {
        if h.field.equiv("X-MemHub-Graph") {
            let g = h.value.as_str().trim();
            if g == CUMULATIVE_KEY {
                return Ok(CUMULATIVE_KEY.to_string());
            }
            if !g.is_empty() {
                return crate::paths::sanitize_key(g)
                    .ok_or_else(|| ApiError::bad("invalid graph key"));
            }
        }
    }
    Ok(default.to_string())
}

fn require_str<'a>(body: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    body.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad(format!("missing field: {}", key)))
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode_str(k).decode_utf8_lossy().to_string();
        let v = percent_decode_str(&v.replace('+', " "))
            .decode_utf8_lossy()
            .to_string();
        out.insert(k, v);
    }
    out
}

fn read_body(req: &mut Request) -> Result<Value, ApiError> {
    let mut buf = Vec::new();
    req.as_reader()
        .take(BODY_LIMIT as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ApiError::bad("request error"))?;
    if buf.len() > BODY_LIMIT {
        return Err(ApiError::new(413, "body too large"));
    }
    if buf.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_slice(&buf).map_err(|_| ApiError::bad("invalid JSON"))
}

fn is_js_only_path(path: &str) -> bool {
    matches!(
        path,
        "/api/analyze"
            | "/api/god"
            | "/api/communities"
            | "/api/surprising"
            | "/api/cycles"
            | "/api/path"
            | "/api/explain"
            | "/api/scope"
            | "/api/export"
    )
}

fn cors_origin() -> Header {
    Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap()
}

fn with_cors(resp: Response<Cursor<Vec<u8>>>) -> Response<Cursor<Vec<u8>>> {
    resp.with_header(Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"GET,POST,DELETE,OPTIONS"[..]).unwrap())
        .with_header(Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"Content-Type, X-MemHub-Graph"[..]).unwrap())
}

fn respond_json(req: Request, code: u16, value: Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(&value).unwrap_or_default();
    let resp = Response::from_data(body)
        .with_status_code(code)
        .with_header(
            Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..])
                .unwrap(),
        )
        .with_header(cors_origin());
    req.respond(with_cors(resp))
}

fn respond_bytes(req: Request, code: u16, body: &[u8], gzip: bool) -> std::io::Result<()> {
    let mut resp = Response::from_data(body.to_vec())
        .with_status_code(code)
        .with_header(
            Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..])
                .unwrap(),
        )
        .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap())
        .with_header(cors_origin());
    if gzip {
        resp = resp.with_header(
            Header::from_bytes(&b"Content-Encoding"[..], &b"gzip"[..]).unwrap(),
        );
    }
    req.respond(with_cors(resp))
}

fn mime_for(path: &str) -> String {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn web_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MEMHUB_WEB") {
        return PathBuf::from(d);
    }
    if let Some(root) = crate::paths::memhub_root() {
        let d = root.join("web");
        if d.is_dir() {
            return d;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for a in exe.ancestors().take(6) {
            let d = a.join("web");
            if d.is_dir() {
                return d;
            }
        }
    }
    PathBuf::from("web")
}

/// Start the HTTP server. Blocks until shutdown.
pub fn serve(mgr: Arc<Manager>, bind: &str, port: u16) -> Result<(), String> {
    let addr = format!("{}:{}", bind, port);
    let server = Arc::new(Server::http(&addr).map_err(|e| format!("bind {}: {}", addr, e))?);
    let app = App::new(mgr.clone());
    let stop = Arc::new(AtomicBool::new(false));

    {
        let stop = stop.clone();
        let _ = ctrlc_handler(stop);
    }

    let mut handles = Vec::new();
    for _ in 0..8 {
        let server = server.clone();
        let app = app.clone();
        let stop = stop.clone();
        handles.push(std::thread::spawn(move || loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            match server.recv_timeout(Duration::from_millis(500)) {
                Ok(Some(req)) => app.handle(req, &stop),
                Ok(None) => continue,
                Err(_) => break,
            }
        }));
    }
    println!(
        "[memhub] http://{}:{} (graph: {}, data: {})",
        bind,
        port,
        mgr.default_key,
        mgr.data_dir.display()
    );
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
    }
    mgr.flush_all();
    Ok(())
}

#[cfg(windows)]
fn ctrlc_handler(stop: Arc<AtomicBool>) -> Result<(), ()> {
    // Minimal console handler: SetConsoleCtrlHandler via std is unavailable,
    // so rely on process termination + the saver thread. Signal handling is
    // best-effort on Windows.
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(3600));
        if stop.load(Ordering::Relaxed) {
            break;
        }
    });
    Ok(())
}

#[cfg(not(windows))]
fn ctrlc_handler(stop: Arc<AtomicBool>) -> Result<(), ()> {
    // Signal handling via libc is intentionally avoided; shutdown flushes via
    // the saver thread and the 30s JSON export. Docker sends SIGTERM.
    let _ = stop;
    Ok(())
}

pub fn start_background(mgr: Arc<Manager>) {
    mgr.start_saver();
}

pub fn _unused(_: &Path, _: LayoutLink, _: &str, _: &str) {}
