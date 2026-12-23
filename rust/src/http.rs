// HTTP surface. Same contract as v1 plus `?graph=<key>` scoping and
// `GET /api/graphs`. Uses a small worker pool and per-revision response caches.
use crate::analyze;
use crate::auth;
use crate::compact::{self, CompactOptions};
use crate::embed;
use crate::events::{self, ActivityEvent};
use crate::exec::{self, ExecRequest};
use crate::export;
use crate::graph;
use crate::layout_service;
use crate::manager::{self, Manager};
use crate::model::LayoutLink;
use crate::registry::CUMULATIVE_KEY;
use crate::store::{ApiError, GraphStore};
use crate::tokens;
use flate2::write::GzEncoder;
use flate2::Compression;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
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
    graph_bin_cache: Mutex<HashMap<String, GraphCacheEntry>>,
    layout_cache: Mutex<HashMap<String, LayoutCacheEntry>>,
    layout_bin_cache: Mutex<HashMap<String, LayoutCacheEntry>>,
    web_dir: PathBuf,
    started: Instant,
    token: String,
}

impl App {
    pub fn new(mgr: Arc<Manager>) -> Arc<Self> {
        let token = auth::ensure_token(&mgr.data_dir);
        Arc::new(App {
            mgr,
            cache: Mutex::new(HashMap::new()),
            graph_bin_cache: Mutex::new(HashMap::new()),
            layout_cache: Mutex::new(HashMap::new()),
            layout_bin_cache: Mutex::new(HashMap::new()),
            web_dir: web_dir(),
            started: Instant::now(),
            token,
        })
    }

    fn handle(self: &Arc<Self>, mut req: Request, stop: &Arc<AtomicBool>) {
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

        if let Err((code, message)) = auth::check_host(&req) {
            let _ = respond_json(req, code, json!({ "error": message }));
            return;
        }

        if method == Method::Options {
            // No CORS headers on purpose: cross-origin browser calls must fail.
            let resp = Response::from_data(Vec::new()).with_status_code(204);
            let _ = req.respond(resp);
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

        if let Err((code, message)) = auth::check(&req, &self.token) {
            let _ = respond_json(req, code, json!({ "error": message }));
            return;
        }

        if method == Method::Post {
            let length = header_value(&req, "Content-Length")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let has_te = header_value(&req, "Transfer-Encoding").is_some();
            let ctype = header_value(&req, "Content-Type")
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if (length > 0 || has_te) && !ctype.starts_with("application/json") {
                let _ = respond_json(
                    req,
                    415,
                    json!({ "error": "Content-Type must be application/json" }),
                );
                return;
            }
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

        if method == Method::Get && path == "/api/graph.bin" {
            let _ = self.respond_graph_bin(req, &query, &graph_key);
            return;
        }

        if method == Method::Get && path == "/api/layout" {
            let _ = self.respond_layout(req, &query, &graph_key);
            return;
        }

        if method == Method::Get && path == "/api/layout.bin" {
            let _ = self.respond_layout_bin(req, &query, &graph_key);
            return;
        }

        if method == Method::Get && path == "/api/export" {
            let _ = self.respond_export(req, &query, &graph_key);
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

        if method == Method::Get && path == "/api/events/wait" {
            let since = query
                .get("since")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let timeout_ms = query
                .get("timeout")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(20_000)
                .clamp(1_000, 60_000);
            self.respond_event_wait(req, since, timeout_ms, stop.clone());
            return;
        }

        let out: Result<(u16, Value), ApiError> = self.route(&method, &path, &query, &body, &graph_key);
        match out {
            Ok((code, v)) => {
                let _ = respond_json(req, code, v);
            }
            Err(e) => {
                let _ = respond_json(req, e.code, json!({ "error": e.message }));
            }
        }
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
            let scope = query.get("scope").map(|s| s.trim().to_ascii_lowercase());
            if scope.as_deref() == Some("graph") {
                let store = self.mgr.open(graph_key)?;
                let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
                let mut v = g.token_usage();
                v["scope"] = json!("graph");
                v["graph"] = json!(g.key);
                return Ok((200, v));
            }
            let ledger = tokens::load_global(&self.mgr.data_dir);
            return Ok((200, tokens::usage_json(&ledger)));
        }

        if *method == Method::Post && path == "/api/tokens/record" {
            let session = body.get("session").and_then(|v| v.as_str());
            let agent = body.get("agent").and_then(|v| v.as_str());
            let used = body.get("used").map(parse_u64_lenient).unwrap_or(0);
            let saved = body.get("saved").map(parse_u64_lenient).unwrap_or(0);
            let raw = body
                .get("raw")
                .map(parse_u64_lenient)
                .unwrap_or_else(|| used.saturating_add(saved));
            let source = body
                .get("source")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("recall");
            let norm_sess = normalize_session_key(session);
            let target = if graph_key == CUMULATIVE_KEY {
                self.mgr.default_key.clone()
            } else {
                graph_key.to_string()
            };
            let ledger = tokens::record_global(
                &self.mgr.data_dir,
                source,
                Some(&target),
                Some(&norm_sess),
                agent,
                raw,
                used,
                saved,
            )
            .map_err(|e| ApiError::new(500, e))?;
            if source.eq_ignore_ascii_case("recall") {
                let _ = self.mgr.write(&target, |g| {
                    g.record_tokens(Some(&norm_sess), used, saved, agent);
                    Ok(())
                })?;
            }
            let sess = ledger.sessions.get(&norm_sess).cloned();
            return Ok((200, json!({ "ok": true, "session": sess })));
        }

        if *method == Method::Post && path == "/api/exec" {
            if std::env::var("MEMHUB_ALLOW_EXEC").ok().as_deref() != Some("1") {
                return Err(ApiError::new(
                    403,
                    "command execution over HTTP is disabled (set MEMHUB_ALLOW_EXEC=1 to opt in)",
                ));
            }
            let command = require_str(body, "command")?.to_string();
            let cwd = body
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let shell = body.get("shell").and_then(|v| v.as_str()).map(|s| s.to_string());
            let max_tokens = body
                .get("maxTokens")
                .or_else(|| body.get("max_tokens"))
                .map(parse_u64_lenient)
                .filter(|&n| n > 0)
                .map(|n| n as usize)
                .unwrap_or(1500);
            let session = body.get("session").and_then(|v| v.as_str()).map(|s| s.to_string());
            let agent = body
                .get("agent")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| std::env::var("MEMHUB_AGENT").ok())
                .filter(|s| !s.trim().is_empty());
            let save_raw = body
                .get("saveRaw")
                .or_else(|| body.get("save_raw"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let target = if graph_key == CUMULATIVE_KEY {
                self.mgr.default_key.clone()
            } else {
                graph_key.to_string()
            };
            let res = exec::exec_command(
                &self.mgr.data_dir,
                &ExecRequest {
                    command: command.clone(),
                    cwd,
                    shell,
                    max_tokens,
                    session: session.clone(),
                    agent: agent.clone(),
                    graph: Some(target.clone()),
                    save_raw,
                },
            )
            .map_err(|e| ApiError::new(500, e))?;
            let _ = events::emit(
                &self.mgr.data_dir,
                ActivityEvent {
                    agent: agent.unwrap_or_else(|| "http".to_string()),
                    session: session.unwrap_or_else(|| "http".to_string()),
                    graph: target,
                    tool: "http.exec".to_string(),
                    summary: command,
                    output: res.output.clone(),
                    tokens_saved: res.stats.saved_tokens,
                    duration_ms: res.duration_ms,
                    ok: res.exit_code == 0,
                    ..Default::default()
                },
            );
            return Ok((200, serde_json::to_value(res).unwrap_or_else(|_| json!({}))));
        }

        if *method == Method::Post && path == "/api/compact" {
            let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let command = body.get("command").and_then(|v| v.as_str()).map(|s| s.to_string());
            let cmd_label = command.clone().unwrap_or_else(|| "stdin".to_string());
            let exit_code = body
                .get("exitCode")
                .or_else(|| body.get("exit_code"))
                .and_then(|v| v.as_i64())
                .map(|n| n as i32);
            let max_tokens = body
                .get("maxTokens")
                .or_else(|| body.get("max_tokens"))
                .map(parse_u64_lenient)
                .filter(|&n| n > 0)
                .map(|n| n as usize)
                .unwrap_or(1500);
            let session = body.get("session").and_then(|v| v.as_str());
            let agent = body
                .get("agent")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| std::env::var("MEMHUB_AGENT").ok())
                .filter(|s| !s.trim().is_empty());
            let res = compact::compact(
                text,
                &CompactOptions {
                    command,
                    exit_code,
                    max_tokens,
                    raw_log_path: None,
                },
            );
            let target = if graph_key == CUMULATIVE_KEY {
                self.mgr.default_key.clone()
            } else {
                graph_key.to_string()
            };
            let _ = events::emit(
                &self.mgr.data_dir,
                ActivityEvent {
                    agent: agent.clone().unwrap_or_else(|| "http".to_string()),
                    session: session.unwrap_or("http").to_string(),
                    graph: target.clone(),
                    tool: "http.compact".to_string(),
                    summary: cmd_label,
                    output: res.output.clone(),
                    tokens_saved: res.stats.saved_tokens,
                    ok: exit_code.unwrap_or(0) == 0,
                    ..Default::default()
                },
            );
            let _ = tokens::record_global(
                &self.mgr.data_dir,
                "terminal",
                Some(&target),
                session,
                agent.as_deref(),
                res.stats.raw_tokens,
                res.stats.used_tokens,
                res.stats.saved_tokens,
            );
            return Ok((200, serde_json::to_value(res).unwrap_or_else(|_| json!({}))));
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
                let _ = tokens::record_global(
                    &self.mgr.data_dir,
                    "recall",
                    Some(&target),
                    session,
                    agent.as_deref(),
                    used.saturating_add(saved),
                    used,
                    saved,
                );
                let mut ev_nodes: Vec<String> = Vec::new();
                if let Some(arr) = ctx["rankedHits"].as_array() {
                    for h in arr.iter().take(12) {
                        if let Some(id) = h.get("id").and_then(|x| x.as_str()) {
                            ev_nodes.push(id.to_string());
                        }
                    }
                }
                let ev_edges: Vec<[String; 2]> =
                    ev_nodes.windows(2).map(|w| [w[0].clone(), w[1].clone()]).collect();
                let _ = events::emit(
                    &self.mgr.data_dir,
                    ActivityEvent {
                        agent: agent.clone().unwrap_or_else(|| "http".to_string()),
                        session: session.unwrap_or("http").to_string(),
                        graph: target,
                        tool: "memhub_recall".to_string(),
                        summary: q.to_string(),
                        nodes: ev_nodes,
                        edges: ev_edges,
                        tokens_saved: saved,
                        ok: true,
                        ..Default::default()
                    },
                );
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

        // ---- real-time agent activity events ----
        if *method == Method::Get && path == "/api/events" {
            let since = query
                .get("since")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(60);
            let (seq, evs) = events::read_since(&self.mgr.data_dir, since, limit);
            return Ok((200, json!({ "seq": seq, "events": evs })));
        }
        if *method == Method::Post && path == "/api/events" {
            let ev = ActivityEvent {
                agent: body.get("agent").and_then(|v| v.as_str()).unwrap_or("external").to_string(),
                session: body.get("session").and_then(|v| v.as_str()).unwrap_or("default").to_string(),
                graph: body.get("graph").and_then(|v| v.as_str()).unwrap_or(graph_key).to_string(),
                tool: body.get("tool").and_then(|v| v.as_str()).unwrap_or("event").to_string(),
                summary: body.get("summary").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                nodes: body
                    .get("nodes")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default(),
                edges: body
                    .get("edges")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|pair| {
                                let arr = pair.as_array()?;
                                Some([arr.first()?.as_str()?.to_string(), arr.get(1)?.as_str()?.to_string()])
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                tokens_saved: body.get("tokensSaved").map(parse_u64_lenient).unwrap_or(0),
                duration_ms: body.get("durationMs").map(parse_u64_lenient).unwrap_or(0),
                ok: body.get("ok").and_then(|v| v.as_bool()).unwrap_or(true),
                ..Default::default()
            };
            let seq = events::emit(&self.mgr.data_dir, ev);
            return Ok((200, json!({ "ok": true, "seq": seq })));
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

        // ---- graph intelligence (native Rust analyze module) ----
        if *method == Method::Get && path == "/api/god" {
            let limit = query.get("limit").and_then(|s| s.parse::<usize>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, json!({ "godNodes": analyze::god_nodes(&g, limit) })));
        }
        if *method == Method::Get && path == "/api/communities" {
            let limit = query.get("limit").and_then(|s| s.parse::<usize>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, json!({ "communities": analyze::communities(&g, limit) })));
        }
        if *method == Method::Get && path == "/api/surprising" {
            let limit = query.get("limit").and_then(|s| s.parse::<usize>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, json!({ "surprising": analyze::surprising_connections(&g, limit) })));
        }
        if *method == Method::Get && path == "/api/cycles" {
            let limit = query.get("limit").and_then(|s| s.parse::<usize>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, json!({ "cycles": analyze::find_import_cycles(&g, limit) })));
        }
        if *method == Method::Get && path == "/api/path" {
            let from = query
                .get("from")
                .or_else(|| query.get("a"))
                .map(|s| s.as_str())
                .unwrap_or("");
            let to = query
                .get("to")
                .or_else(|| query.get("b"))
                .map(|s| s.as_str())
                .unwrap_or("");
            if from.is_empty() || to.is_empty() {
                return Err(ApiError::bad("missing from/to"));
            }
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let r = analyze::shortest_path(&g, from, to);
            let missing = r.get("error").is_some()
                && r.get("from").map(|v| v.is_null()).unwrap_or(true);
            return Ok((if missing { 404 } else { 200 }, r));
        }
        if *method == Method::Get && path == "/api/explain" {
            let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
            if id.is_empty() {
                return Err(ApiError::bad("missing id"));
            }
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let r = analyze::explain(&g, id);
            let status = if r.get("error").is_some() { 404 } else { 200 };
            return Ok((status, r));
        }
        if *method == Method::Get && path == "/api/analyze" {
            let g_lim = query.get("god").and_then(|s| s.parse::<usize>().ok());
            let c_lim = query.get("communities").and_then(|s| s.parse::<usize>().ok());
            let s_lim = query.get("surprising").and_then(|s| s.parse::<usize>().ok());
            let y_lim = query.get("cycles").and_then(|s| s.parse::<usize>().ok());
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            return Ok((200, analyze::summary(&g, g_lim, c_lim, y_lim, s_lim)));
        }
        if *method == Method::Get && path == "/api/scope" {
            let q = query.get("q").map(|s| s.as_str()).unwrap_or("");
            if q.trim().is_empty() {
                return Ok((200, json!({ "nodes": [], "edges": [], "hits": [] })));
            }
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&n| n > 0)
                .unwrap_or(5);
            let hops = query.get("hops").and_then(|s| s.parse::<usize>().ok());
            let qvec = embed::embed(q);
            let store = self.mgr.open(graph_key)?;
            let g = store.read().map_err(|_| ApiError::new(500, "store lock"))?;
            let ranked = graph::recall(&g, q, Some(limit), qvec.as_deref());
            let hits = ranked["results"].as_array().cloned().unwrap_or_default();
            let mut sub = analyze::scope(&g, &hits, hops, Some(60));
            if let Some(obj) = sub.as_object_mut() {
                obj.insert("mode".to_string(), ranked["mode"].clone());
                obj.insert("hits".to_string(), Value::Array(hits));
            }
            return Ok((200, sub));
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
            if c.len() > 16 {
                c.clear();
            }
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

    fn respond_graph_bin(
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
            drop(g);
            return respond_json(req, 200, json!({ "unchanged": true, "rev": rev }));
        }
        if let Ok(c) = self.graph_bin_cache.lock() {
            if let Some(e) = c.get(graph_key).filter(|e| e.rev == rev) {
                let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                drop(c);
                drop(g);
                return respond_bytes_ct(req, 200, &bytes, b"application/octet-stream", accepts_gzip);
            }
        }
        let plain = Arc::new(encode_graph_bin(&g));
        drop(g);
        let gz = gzip_fast(&plain);
        if let Ok(mut c) = self.graph_bin_cache.lock() {
            if c.len() > 16 {
                c.clear();
            }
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
        respond_bytes_ct(req, 200, &bytes, b"application/octet-stream", accepts_gzip)
    }

    fn respond_layout(
        &self,
        req: Request,
        query: &HashMap<String, String>,
        graph_key: &str,
    ) -> std::io::Result<()> {
        let accepts_gzip = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Accept-Encoding") && h.value.as_str().contains("gzip"));
        let client_hash = query.get("hash").map(|s| s.as_str()).filter(|s| !s.is_empty());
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
            if fresh && hash_matches(g.data.layout.hash.as_deref(), client_hash) {
                let h = g.data.layout.hash.clone();
                drop(g);
                return respond_json(req, 200, json!({ "unchanged": true, "status": "ready", "hash": h }));
            }
            if fresh || g.layout_running {
                let status = if fresh { "ready" } else { "stale" };
                let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
                let key = format!("{}|{}|{}|{}", hash_str, status, g.data.layout.positions.len(), g.data.layout.links.len());
                if let Ok(cache) = self.layout_cache.lock() {
                    if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                        let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                        drop(cache);
                        drop(g);
                        return respond_bytes(req, 200, &bytes, accepts_gzip);
                    }
                }
                let rev = embed_rev(&g);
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
        let fresh = layout_service::is_fresh(&g);
        if fresh && hash_matches(g.data.layout.hash.as_deref(), client_hash) {
            let h = g.data.layout.hash.clone();
            drop(g);
            return respond_json(req, 200, json!({ "unchanged": true, "status": "ready", "hash": h }));
        }
        let status = if fresh { "ready" } else { "stale" };
        let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
        let key = format!("{}|{}|{}|{}", hash_str, status, g.data.layout.positions.len(), g.data.layout.links.len());
        if let Ok(cache) = self.layout_cache.lock() {
            if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                drop(cache);
                drop(g);
                return respond_bytes(req, 200, &bytes, accepts_gzip);
            }
        }
        let rev = embed_rev(&g);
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

    fn respond_layout_bin(
        &self,
        req: Request,
        query: &HashMap<String, String>,
        graph_key: &str,
    ) -> std::io::Result<()> {
        let accepts_gzip = req
            .headers()
            .iter()
            .any(|h| h.field.equiv("Accept-Encoding") && h.value.as_str().contains("gzip"));
        let client_hash = query.get("hash").map(|s| s.as_str()).filter(|s| !s.is_empty());
        let store = match self.mgr.open(graph_key) {
            Ok(s) => s,
            Err(e) => return respond_json(req, e.code, json!({ "error": e.message })),
        };
        let needs_ensure = {
            let g = match store.read() {
                Ok(g) => g,
                Err(_) => return respond_json(req, 500, json!({ "error": "store lock" })),
            };
            let fresh = layout_service::is_fresh(&g);
            if fresh && hash_matches(g.data.layout.hash.as_deref(), client_hash) {
                let h = g.data.layout.hash.clone();
                drop(g);
                return respond_json(req, 200, json!({ "unchanged": true, "status": "ready", "hash": h }));
            }
            if fresh || g.layout_running {
                let status = if fresh { "ready" } else { "stale" };
                let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
                let key = format!("{}|{}|{}|{}", hash_str, status, g.data.layout.positions.len(), g.data.layout.links.len());
                if let Ok(cache) = self.layout_bin_cache.lock() {
                    if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                        let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                        drop(cache);
                        drop(g);
                        return respond_bytes_ct(req, 200, &bytes, b"application/octet-stream", accepts_gzip);
                    }
                }
                let plain = Arc::new(encode_layout_bin(&g, fresh));
                drop(g);
                return self.cache_and_respond_layout_bin(req, graph_key, key, plain, accepts_gzip);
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
        let fresh = layout_service::is_fresh(&g);
        if fresh && hash_matches(g.data.layout.hash.as_deref(), client_hash) {
            let h = g.data.layout.hash.clone();
            drop(g);
            return respond_json(req, 200, json!({ "unchanged": true, "status": "ready", "hash": h }));
        }
        let status = if fresh { "ready" } else { "stale" };
        let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
        let key = format!("{}|{}|{}|{}", hash_str, status, g.data.layout.positions.len(), g.data.layout.links.len());
        if let Ok(cache) = self.layout_bin_cache.lock() {
            if let Some(e) = cache.get(graph_key).filter(|e| e.key == key) {
                let bytes = if accepts_gzip { e.gz.clone() } else { e.plain.clone() };
                drop(cache);
                drop(g);
                return respond_bytes_ct(req, 200, &bytes, b"application/octet-stream", accepts_gzip);
            }
        }
        let plain = Arc::new(encode_layout_bin(&g, fresh));
        drop(g);
        self.cache_and_respond_layout_bin(req, graph_key, key, plain, accepts_gzip)
    }

    fn respond_export(
        &self,
        req: Request,
        query: &HashMap<String, String>,
        graph_key: &str,
    ) -> std::io::Result<()> {
        let format = query.get("format").map(|s| s.as_str()).unwrap_or("json");
        let store = match self.mgr.open(graph_key) {
            Ok(s) => s,
            Err(e) => return respond_json(req, e.code, json!({ "error": e.message })),
        };
        let out = {
            let g = match store.read() {
                Ok(g) => g,
                Err(_) => return respond_json(req, 500, json!({ "error": "store lock" })),
            };
            export::render(&g, format)
        };
        let ext = if format == "obsidian" || format == "wiki" {
            "json"
        } else {
            format
        };
        let resp = Response::from_data(out.body.into_bytes())
            .with_status_code(200)
            .with_header(
                Header::from_bytes(&b"Content-Type"[..], out.content_type.as_bytes()).unwrap(),
            )
            .with_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap())
            .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap())
            .with_header(
                Header::from_bytes(
                    &b"Content-Disposition"[..],
                    format!("attachment; filename=\"memhub-graph.{}\"", ext).as_bytes(),
                )
                .unwrap(),
            );
        req.respond(resp)
    }

    fn cache_and_respond_layout(
        &self,
        req: Request,
        graph_key: &str,
        key: String,
        plain: Arc<Vec<u8>>,
        accepts_gzip: bool,
    ) -> std::io::Result<()> {
        let gz = gzip_fast(&plain);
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

    fn cache_and_respond_layout_bin(
        &self,
        req: Request,
        graph_key: &str,
        key: String,
        plain: Arc<Vec<u8>>,
        accepts_gzip: bool,
    ) -> std::io::Result<()> {
        let gz = gzip_fast(&plain);
        {
            let mut cache = match self.layout_bin_cache.lock() {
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
        respond_bytes_ct(req, 200, &bytes, b"application/octet-stream", accepts_gzip)
    }

    fn serve_static(&self, req: Request, path: &str) -> std::io::Result<()> {
        let rel = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
        if rel.contains("..") || rel.contains('\\') {
            return respond_json(req, 400, json!({ "error": "bad path" }));
        }
        let file = self.web_dir.join(rel);
        let raw = match std::fs::read(&file) {
            Ok(d) => d,
            Err(_) => return respond_json(req, 404, json!({ "error": "not found" })),
        };
        let mime = mime_for(rel);
        // Token goes into same-origin HTML only (see auth.rs).
        let data = if mime.starts_with("text/html") {
            auth::inject_token(&String::from_utf8_lossy(&raw), &self.token).into_bytes()
        } else {
            raw
        };
        let resp = Response::from_data(data)
            .with_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap())
            .with_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap())
            .with_header(Header::from_bytes(&b"X-Frame-Options"[..], &b"DENY"[..]).unwrap())
            .with_header(Header::from_bytes(&b"Referrer-Policy"[..], &b"no-referrer"[..]).unwrap())
            .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap());
        let _ = req.respond(resp);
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

fn parse_u64_lenient(v: &Value) -> u64 {
    if let Some(u) = v.as_u64() {
        return u;
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite() && f >= 0.0 {
            return f.round() as u64;
        }
        return 0;
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if let Ok(u) = trimmed.parse::<u64>() {
            return u;
        }
        if let Ok(f) = trimmed.parse::<f64>() {
            if f.is_finite() && f >= 0.0 {
                return f.round() as u64;
            }
        }
    }
    0
}

fn normalize_session_key(session: Option<&str>) -> String {
    session
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect())
        .unwrap_or_else(|| "default".to_string())
}

fn hash_matches(full: Option<&str>, client: Option<&str>) -> bool {
    let (Some(full), Some(client)) = (full, client) else {
        return false;
    };
    full == client || (client.len() == 20 && full.starts_with(client))
}

fn gzip_fast(plain: &[u8]) -> Arc<Vec<u8>> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    if enc.write_all(plain).is_ok() {
        Arc::new(enc.finish().unwrap_or_default())
    } else {
        Arc::new(Vec::new())
    }
}

fn pad4(buf: &mut Vec<u8>) {
    let rem = buf.len() & 3;
    if rem != 0 {
        buf.resize(buf.len() + (4 - rem), 0);
    }
}

fn push_utf8_clamped(arena: &mut Vec<u8>, s: &str, max_bytes: usize) -> (u32, u16) {
    let off = arena.len() as u32;
    if s.is_empty() {
        return (off, 0);
    }
    let bytes = s.as_bytes();
    let end = if bytes.len() <= max_bytes {
        bytes.len()
    } else {
        let mut e = max_bytes;
        while e > 0 && !s.is_char_boundary(e) {
            e -= 1;
        }
        e
    };
    arena.extend_from_slice(&bytes[..end]);
    (off, end as u16)
}

fn bin_node_type(kind: &str) -> u8 {
    match kind {
        "project" => 0,
        "file" => 1,
        "function" => 2,
        "variable" => 3,
        "concept" => 4,
        "person" => 5,
        "decision" => 6,
        "session" => 7,
        "note" => 8,
        "folder" => 9,
        _ => 8,
    }
}

fn bin_node_tier(kind: &str) -> u8 {
    match kind {
        "project" | "decision" | "concept" | "person" | "session" => 0,
        "folder" | "file" | "note" => 1,
        "function" => 2,
        "variable" => 3,
        _ => 1,
    }
}

fn bin_edge_type(kind: &str) -> u8 {
    match kind {
        "related" => 0,
        "contains" => 1,
        "defines" => 2,
        "used-in" => 3,
        "imports" => 4,
        "calls" => 5,
        "depends-on" => 6,
        _ => 7,
    }
}

/// Binary "MHG1" graph encoder matching `web/app.js:decodeGraphBin` byte-for-byte.
fn encode_graph_bin(g: &GraphStore) -> Vec<u8> {
    let n = g.data.nodes.len();
    let mut id_to_idx: HashMap<&str, u32> = HashMap::with_capacity(n);
    let mut project_by_name: HashMap<String, i32> = HashMap::new();
    let mut nodes_vec: Vec<&crate::model::Node> = Vec::with_capacity(n);

    let mut embed_count = 0u32;
    let mut embed_sum_at = 0u64;
    for (idx, node) in g.data.nodes.values().enumerate() {
        id_to_idx.insert(node.id.as_str(), idx as u32);
        if node.kind == "project" {
            project_by_name.insert(node.id.to_lowercase(), idx as i32);
            project_by_name.insert(node.label.to_lowercase(), idx as i32);
        }
        if let Some(e) = &node.embedding {
            if !e.v.is_empty() {
                embed_count = embed_count.wrapping_add(1);
                embed_sum_at = embed_sum_at.wrapping_add(e.at);
            }
        }
        nodes_vec.push(node);
    }

    let mut node_types = Vec::with_capacity(n);
    let mut node_tiers = Vec::with_capacity(n);
    let mut node_degs = Vec::with_capacity(n);
    let mut node_proj_idx = Vec::with_capacity(n);
    let mut node_id_off = Vec::with_capacity(n);
    let mut node_id_len = Vec::with_capacity(n);
    let mut node_label_off = Vec::with_capacity(n);
    let mut node_label_len = Vec::with_capacity(n);
    let mut node_desc_off = Vec::with_capacity(n);
    let mut node_desc_len = Vec::with_capacity(n);
    let mut node_note_count = Vec::with_capacity(n);
    let mut arena: Vec<u8> = Vec::with_capacity(n * 32);

    for (idx, node) in nodes_vec.iter().enumerate() {
        node_types.push(bin_node_type(&node.kind));
        node_tiers.push(bin_node_tier(&node.kind));
        node_degs.push(g.degree.get(&node.id).copied().unwrap_or(0) as u32);
        let proj_idx = if node.kind == "project" {
            idx as i32
        } else if let Some(p) = node
            .meta
            .as_object()
            .and_then(|o| o.get("project"))
            .and_then(|v| v.as_str())
        {
            let pl = p.to_lowercase();
            project_by_name
                .get(&pl)
                .or_else(|| project_by_name.get(&format!("project:{}", pl)))
                .copied()
                .unwrap_or(-1)
        } else {
            -1
        };
        node_proj_idx.push(proj_idx);

        let (io, il) = push_utf8_clamped(&mut arena, &node.id, u16::MAX as usize);
        node_id_off.push(io);
        node_id_len.push(il);
        let (lo, ll) = push_utf8_clamped(&mut arena, &node.label, u16::MAX as usize);
        node_label_off.push(lo);
        node_label_len.push(ll);

        let desc_preview = node
            .meta
            .as_object()
            .and_then(|o| o.get("desc"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(GRAPH_DESC_PREVIEW).collect::<String>())
            .unwrap_or_default();
        let (doff, dlen) = push_utf8_clamped(&mut arena, &desc_preview, u16::MAX as usize);
        node_desc_off.push(doff);
        node_desc_len.push(dlen);

        let nc = g
            .notes_by_parent
            .get(&node.id)
            .map(|v| v.len().min(u16::MAX as usize) as u16)
            .unwrap_or(0);
        node_note_count.push(nc);
    }

    let mut edge_src = Vec::with_capacity(g.data.edges.len());
    let mut edge_tgt = Vec::with_capacity(g.data.edges.len());
    let mut edge_type = Vec::with_capacity(g.data.edges.len());
    let mut edge_weight = Vec::with_capacity(g.data.edges.len());
    for e in &g.data.edges {
        if let (Some(&s), Some(&t)) = (id_to_idx.get(e.source.as_str()), id_to_idx.get(e.target.as_str())) {
            edge_src.push(s);
            edge_tgt.push(t);
            edge_type.push(bin_edge_type(&e.kind));
            edge_weight.push(if e.weight.is_finite() { e.weight as f32 } else { 1.0 });
        }
    }
    let ec = edge_src.len();

    let key_bytes = g.key.as_bytes();
    let mut out = Vec::with_capacity(
        32 + n * 40 + ec * 13 + key_bytes.len() + arena.len() + 64,
    );
    out.extend_from_slice(b"MHG1");
    out.extend_from_slice(&g.rev.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(ec as u32).to_le_bytes());
    out.extend_from_slice(&embed_count.to_le_bytes());
    out.extend_from_slice(&embed_sum_at.to_le_bytes());

    out.extend_from_slice(&node_types);
    pad4(&mut out);
    out.extend_from_slice(&node_tiers);
    pad4(&mut out);
    for v in node_degs { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_proj_idx { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_id_off { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_id_len { out.extend_from_slice(&v.to_le_bytes()); }
    pad4(&mut out);
    for v in node_label_off { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_label_len { out.extend_from_slice(&v.to_le_bytes()); }
    pad4(&mut out);
    for v in node_desc_off { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_desc_len { out.extend_from_slice(&v.to_le_bytes()); }
    pad4(&mut out);
    for v in node_note_count { out.extend_from_slice(&v.to_le_bytes()); }
    pad4(&mut out);

    for v in edge_src { out.extend_from_slice(&v.to_le_bytes()); }
    for v in edge_tgt { out.extend_from_slice(&v.to_le_bytes()); }
    out.extend_from_slice(&edge_type);
    pad4(&mut out);
    for v in edge_weight { out.extend_from_slice(&v.to_le_bytes()); }

    out.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(key_bytes);
    pad4(&mut out);
    out.extend_from_slice(&(arena.len() as u32).to_le_bytes());
    out.extend_from_slice(&arena);
    out
}

/// Binary "MHL1" layout encoder matching `web/app.js:decodeLayoutBin` byte-for-byte.
fn encode_layout_bin(g: &GraphStore, ready: bool) -> Vec<u8> {
    let n = g.data.layout.positions.len();
    let mut id_to_idx: HashMap<&str, u32> = HashMap::with_capacity(n);
    let mut positions: Vec<f32> = Vec::with_capacity(n * 3);
    let mut node_id_off: Vec<u32> = Vec::with_capacity(n);
    let mut node_id_len: Vec<u16> = Vec::with_capacity(n);
    let mut arena: Vec<u8> = Vec::with_capacity(n * 24);

    for (idx, (id, pos)) in g.data.layout.positions.iter().enumerate() {
        id_to_idx.insert(id.as_str(), idx as u32);
        positions.push(if pos[0].is_finite() { pos[0] as f32 } else { 0.0 });
        positions.push(if pos[1].is_finite() { pos[1] as f32 } else { 0.0 });
        positions.push(if pos[2].is_finite() { pos[2] as f32 } else { 0.0 });
        let (off, len) = push_utf8_clamped(&mut arena, id, u16::MAX as usize);
        node_id_off.push(off);
        node_id_len.push(len);
    }

    let mut link_src = Vec::with_capacity(g.data.layout.links.len());
    let mut link_tgt = Vec::with_capacity(g.data.layout.links.len());
    let mut link_flags = Vec::with_capacity(g.data.layout.links.len());
    let mut link_weight = Vec::with_capacity(g.data.layout.links.len());
    for l in &g.data.layout.links {
        if let (Some(&s), Some(&t)) = (id_to_idx.get(l.source.as_str()), id_to_idx.get(l.target.as_str())) {
            link_src.push(s);
            link_tgt.push(t);
            link_flags.push(if l.real == Some(1) { 1u8 } else { 0u8 });
            link_weight.push(if l.w.is_finite() { l.w as f32 } else { 1.0 });
        }
    }
    let lc = link_src.len();

    let hash_str = g.data.layout.hash.as_deref().unwrap_or("");
    let hash_bytes = hash_str.as_bytes();
    let hash_len = hash_bytes.len().min(20);
    let mut hash_slot = [0u8; 20];
    hash_slot[..hash_len].copy_from_slice(&hash_bytes[..hash_len]);

    let mut out = Vec::with_capacity(40 + n * 18 + lc * 13 + arena.len() + 32);
    out.extend_from_slice(b"MHL1");
    out.extend_from_slice(&(if ready { 1u32 } else { 0u32 }).to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(lc as u32).to_le_bytes());
    out.extend_from_slice(&(hash_len as u32).to_le_bytes());
    out.extend_from_slice(&hash_slot);

    for v in positions { out.extend_from_slice(&v.to_le_bytes()); }
    for v in link_src { out.extend_from_slice(&v.to_le_bytes()); }
    for v in link_tgt { out.extend_from_slice(&v.to_le_bytes()); }
    out.extend_from_slice(&link_flags);
    pad4(&mut out);
    for v in link_weight { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_id_off { out.extend_from_slice(&v.to_le_bytes()); }
    for v in node_id_len { out.extend_from_slice(&v.to_le_bytes()); }
    pad4(&mut out);
    out.extend_from_slice(&(arena.len() as u32).to_le_bytes());
    out.extend_from_slice(&arena);
    out
}

fn header_value<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn respond_json(req: Request, code: u16, value: Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(&value).unwrap_or_default();
    let resp = Response::from_data(body)
        .with_status_code(code)
        .with_header(
            Header::from_bytes(&b"Content-Type"[..], &b"application/json; charset=utf-8"[..])
                .unwrap(),
        )
        .with_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap())
        .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap());
    req.respond(resp)
}

fn respond_bytes(req: Request, code: u16, body: &[u8], gzip: bool) -> std::io::Result<()> {
    respond_bytes_ct(req, code, body, b"application/json; charset=utf-8", gzip)
}

fn respond_bytes_ct(
    req: Request,
    code: u16,
    body: &[u8],
    content_type: &[u8],
    gzip: bool,
) -> std::io::Result<()> {
    let mut resp = Response::from_data(body.to_vec())
        .with_status_code(code)
        .with_header(Header::from_bytes(&b"Content-Type"[..], content_type).unwrap())
        .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..]).unwrap())
        .with_header(Header::from_bytes(&b"X-Content-Type-Options"[..], &b"nosniff"[..]).unwrap());
    if gzip {
        resp = resp.with_header(
            Header::from_bytes(&b"Content-Encoding"[..], &b"gzip"[..]).unwrap(),
        );
    }
    req.respond(resp)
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

impl App {
    /// Park one request until new activity lands (or the timeout passes) and
    /// answer with the same JSON shape as `GET /api/events`. Runs on its own
    /// thread so the 8-worker pool stays free while tabs wait.
    fn respond_event_wait(
        self: &Arc<Self>,
        req: Request,
        since: u64,
        timeout_ms: u64,
        stop: Arc<AtomicBool>,
    ) {
        let dir = self.mgr.data_dir.clone();
        std::thread::spawn(move || {
            let (seq, evs) = events::wait_since(
                &dir,
                since,
                60,
                Duration::from_millis(timeout_ms),
                &stop,
            );
            let _ = respond_json(req, 200, json!({ "seq": seq, "events": evs }));
        });
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn test_app() -> (Arc<App>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "memhub-http-events-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = Manager::new(dir.clone(), false).unwrap();
        (App::new(mgr), dir)
    }

    #[test]
    fn events_api_post_and_read_since() {
        let (app, dir) = test_app();
        let body = json!({
            "agent": "claude-code",
            "session": "s1",
            "tool": "memhub_path",
            "summary": "a -> b",
            "nodes": ["a", "b"],
            "edges": [["a", "b"]],
            "tokensSaved": 250,
            "ok": false
        });
        let q = HashMap::new();
        let (code, res) = app
            .route(&Method::Post, "/api/events", &q, &body, "default")
            .unwrap();
        assert_eq!(code, 200);
        assert_eq!(res["seq"], 1);

        let (code, res) = app
            .route(&Method::Get, "/api/events", &q, &Value::Null, "default")
            .unwrap();
        assert_eq!(code, 200);
        assert_eq!(res["seq"], 1);
        let evs = res["events"].as_array().unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["seq"], 1);
        assert_eq!(evs[0]["agent"], "claude-code");
        assert_eq!(evs[0]["session"], "s1");
        assert_eq!(evs[0]["tool"], "memhub_path");
        assert_eq!(evs[0]["ok"], false);
        assert_eq!(evs[0]["tokensSaved"], 250);
        assert_eq!(evs[0]["edges"][0][1], "b");
        assert!(!evs[0]["ts"].as_str().unwrap().is_empty());

        let mut q2 = HashMap::new();
        q2.insert("since".to_string(), "1".to_string());
        let (_, res) = app
            .route(&Method::Get, "/api/events", &q2, &Value::Null, "default")
            .unwrap();
        assert_eq!(res["seq"], 1);
        assert!(res["events"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn events_wait_helper_pushes_new_events() {
        let (app, dir) = test_app();
        let stop = Arc::new(AtomicBool::new(false));
        let d2 = app.mgr.data_dir.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            events::emit(
                &d2,
                ActivityEvent {
                    agent: "a".into(),
                    tool: "memhub_recall".into(),
                    summary: "q".into(),
                    nodes: vec!["x".into()],
                    ok: true,
                    ..Default::default()
                },
            );
        });
        let t0 = Instant::now();
        let (seq, evs) = events::wait_since(&dir, 0, 60, Duration::from_secs(3), &stop);
        assert_eq!(seq, 1);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tool, "memhub_recall");
        assert!(t0.elapsed() < Duration::from_secs(2));
        stop.store(true, Ordering::Relaxed);
        let (seq, evs) = events::wait_since(&dir, 1, 60, Duration::from_secs(5), &stop);
        assert_eq!(seq, 1);
        assert!(evs.is_empty());
        assert!(t0.elapsed() < Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
