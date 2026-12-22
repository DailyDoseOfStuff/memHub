// MCP stdio server (JSON-RPC 2.0, newline-delimited). Adds an optional `graph`
// argument to every tool and a `memhub_graphs` discovery tool.
use crate::analyze;
use crate::compact::{self, CompactOptions};
use crate::embed;
use crate::events::{self, ActivityEvent};
use crate::exec::{self, ExecRequest};
use crate::export;
use crate::graph;
use crate::manager::Manager;
use crate::model::{Note, Node};
use crate::registry::CUMULATIVE_KEY;
use crate::store::GraphStore;
use crate::tokens;
use serde_json::{json, Map, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

pub fn run(mgr: Arc<Manager>) -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(body) = serde_json::from_str::<Value>(text) else {
            write_msg(
                &mut stdout,
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } }),
            );
            continue;
        };
        if !body.is_object() {
            write_msg(
                &mut stdout,
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "Invalid Request" } }),
            );
            continue;
        }
        let has_id = body.get("id").is_some();
        let method = body.get("method").and_then(|v| v.as_str()).unwrap_or("");
        match method {
            "initialize" => {
                if has_id {
                    write_msg(
                        &mut stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": body.get("id").cloned().unwrap_or(Value::Null),
                            "result": {
                                "protocolVersion": "2024-11-05",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "memhub", "version": crate::VERSION },
                            }
                        }),
                    );
                }
            }
            "tools/list" => {
                if has_id {
                    write_msg(
                        &mut stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": body.get("id").cloned().unwrap_or(Value::Null),
                            "result": { "tools": tools() },
                        }),
                    );
                }
            }
            "tools/call" => {
                if !has_id {
                    continue;
                }
                let params = body.get("params").cloned().unwrap_or(Value::Null);
                let started = std::time::Instant::now();
                let call_res = call_tool(&mgr, &params);
                let elapsed_ms = started.elapsed().as_millis() as u64;
                emit_tool_event(&mgr, &params, &call_res, elapsed_ms);
                let result = match call_res {
                    Ok(v) => json!({ "content": [{ "type": "text", "text": tool_text(&params, &v) }] }),
                    Err(e) => json!({
                        "content": [{ "type": "text", "text": json!({ "error": e }).to_string() }],
                        "isError": true,
                    }),
                };
                write_msg(
                    &mut stdout,
                    json!({
                        "jsonrpc": "2.0",
                        "id": body.get("id").cloned().unwrap_or(Value::Null),
                        "result": result,
                    }),
                );
            }
            _ => {
                if has_id {
                    write_msg(
                        &mut stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": body.get("id").cloned().unwrap_or(Value::Null),
                            "error": { "code": -32601, "message": "Method not found" },
                        }),
                    );
                }
            }
        }
    }
    mgr.flush_all();
    Ok(())
}

fn write_msg(stdout: &mut std::io::Stdout, msg: Value) {
    let _ = writeln!(stdout, "{}", msg);
    let _ = stdout.flush();
}

fn graph_arg(args: &Value, default: &str) -> String {
    args.get("graph")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

/// MCP text for terminal tools: only the input command and the compacted
/// output (plus exit code / raw log line when relevant), not the stats JSON.
fn tool_text(params: &Value, v: &Value) -> String {
    let name = params.get("name").and_then(|x| x.as_str()).unwrap_or("");
    if name == "memhub_exec" {
        if let Ok(resp) = serde_json::from_value::<exec::ExecResponse>(v.clone()) {
            return resp.transcript();
        }
    }
    if name == "memhub_compact" {
        if let Some(out) = v.get("output").and_then(|x| x.as_str()) {
            return out.to_string();
        }
    }
    v.to_string()
}

fn call_tool(mgr: &Arc<Manager>, params: &Value) -> Result<Value, String> {
    let Some(obj) = params.as_object() else {
        return Err("tools/call requires params {name, arguments}".to_string());
    };
    let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = obj
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    if !args.is_object() {
        return Err("arguments must be an object".to_string());
    }
    let key = graph_arg(&args, &mgr.default_key);
    match name {
        "memhub_recall" => recall(mgr, &args, &key),
        "memhub_save_note" => {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "missing required argument: text".to_string())?;
            let parent = args.get("parent").and_then(|v| v.as_str()).map(|s| s.to_string());
            let tags = args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                .unwrap_or_default();
            let model = args.get("model").and_then(|v| v.as_str()).map(|s| s.to_string());
            let session = args.get("session").and_then(|v| v.as_str()).map(|s| s.to_string());
            let note = mgr
                .write(&key, |g| g.add_note(text, parent, tags, model, session))
                .map_err(|e| e.message)?;
            Ok(serde_json::to_value(note).unwrap_or(Value::Null))
        }
        "memhub_find_nodes" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let limit = args.get("limit").and_then(|v| v.as_i64());
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(Value::Array(graph::search(&g, q, limit)))
        }
        "memhub_get_node" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: id".to_string())?;
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            let nid = g.resolve_id(id).ok_or_else(|| "node not found".to_string())?;
            let node = g.data.nodes.get(&nid).ok_or_else(|| "node not found".to_string())?;
            let edges = g.edges_of(&nid);
            let neighbors: Vec<Value> = g
                .neighbor_ids(&nid)
                .into_iter()
                .filter_map(|x| g.data.nodes.get(&x).map(GraphStore::public_node))
                .collect();
            let notes = g.notes_of(&nid);
            Ok(json!({
                "node": GraphStore::public_node(node),
                "edges": edges,
                "neighbors": neighbors,
                "notes": notes,
                "origin": g.node_origin(&nid),
            }))
        }
        "memhub_create_node" => {
            let kind = args
                .get("type")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: type".to_string())?;
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: label".to_string())?;
            let meta = args.get("meta").cloned();
            let node: Node = mgr
                .write(&key, |g| g.upsert_node(kind, label, meta))
                .map_err(|e| e.message)?;
            Ok(GraphStore::public_node(&node))
        }
        "memhub_link_nodes" => {
            let source = args
                .get("source")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: source".to_string())?;
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: target".to_string())?;
            let kind = args.get("type").and_then(|v| v.as_str());
            let weight = args.get("weight").and_then(|v| v.as_f64());
            let meta = args.get("meta").cloned();
            let edge = mgr
                .write(&key, |g| Ok(g.upsert_edge(source, target, kind, weight, meta)))
                .map_err(|e| e.message)?;
            Ok(serde_json::to_value(edge).unwrap_or(Value::Null))
        }
        "memhub_neighborhood" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: id".to_string())?;
            let hops = args.get("hops").and_then(|v| v.as_i64());
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            graph::neighbors(&g, id, hops).map_err(|e| e.message)
        }
        "memhub_stats" => {
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(graph::stats(&g))
        }
        "memhub_list_notes" => {
            let parent = args.get("parent").and_then(|v| v.as_str());
            let q = args.get("q").and_then(|v| v.as_str());
            let tag = args.get("tag").and_then(|v| v.as_str());
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(serde_json::to_value(graph::list_notes(&g, parent, q, tag)).unwrap_or(Value::Null))
        }
        "memhub_backup" => crate::manager::backup(mgr, &key).map_err(|e| e.message),
        "memhub_graphs" => Ok(mgr.list_graphs()),
        "memhub_god_nodes" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).map(|n| n as usize);
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(json!({ "godNodes": analyze::god_nodes(&g, limit) }))
        }
        "memhub_communities" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).map(|n| n as usize);
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(json!({ "communities": analyze::communities(&g, limit) }))
        }
        "memhub_path" => {
            let from = args
                .get("from")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: from".to_string())?;
            let to = args
                .get("to")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: to".to_string())?;
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(analyze::shortest_path(&g, from, to))
        }
        "memhub_explain" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: id".to_string())?;
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(analyze::explain(&g, id))
        }
        "memhub_analyze" => {
            let god = args.get("god").and_then(|v| v.as_u64()).map(|n| n as usize);
            let comms = args.get("communities").and_then(|v| v.as_u64()).map(|n| n as usize);
            let cycles = args.get("cycles").and_then(|v| v.as_u64()).map(|n| n as usize);
            let surprising = args.get("surprising").and_then(|v| v.as_u64()).map(|n| n as usize);
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            Ok(analyze::summary(&g, god, comms, cycles, surprising))
        }
        "memhub_export" => {
            let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("json");
            let store = mgr.open(&key).map_err(|e| e.message)?;
            let g = store.read().map_err(|_| "store lock".to_string())?;
            let out = export::render(&g, format);
            if out.body.len() > 200_000 {
                Ok(json!({
                    "truncated": true,
                    "bytes": out.body.len(),
                    "hint": format!("GET /api/export?format={} for the full export", format),
                }))
            } else {
                Ok(json!({
                    "format": format,
                    "contentType": out.content_type,
                    "body": out.body,
                }))
            }
        }
        "memhub_exec" => {
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "missing required argument: command".to_string())?
                .to_string();
            let cwd = args
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let shell = args.get("shell").and_then(|v| v.as_str()).map(|s| s.to_string());
            let max_tokens = args
                .get("max_tokens")
                .or_else(|| args.get("maxTokens"))
                .and_then(|v| v.as_u64())
                .filter(|&n| n > 0)
                .map(|n| n as usize)
                .unwrap_or(1500);
            let session = args
                .get("session")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| Some("mcp".to_string()));
            let agent = args
                .get("agent")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| std::env::var("MEMHUB_AGENT").ok())
                .filter(|s| !s.trim().is_empty());
            let save_raw = args
                .get("save_raw")
                .or_else(|| args.get("saveRaw"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let target = if key == CUMULATIVE_KEY {
                mgr.default_key.clone()
            } else {
                key.clone()
            };
            let res = exec::exec_command(
                &mgr.data_dir,
                &ExecRequest {
                    command,
                    cwd,
                    shell,
                    max_tokens,
                    session,
                    agent,
                    graph: Some(target),
                    save_raw,
                },
            )?;
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "memhub_compact" => {
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing required argument: text".to_string())?;
            let command = args.get("command").and_then(|v| v.as_str()).map(|s| s.to_string());
            let exit_code = args.get("exit_code").or_else(|| args.get("exitCode")).and_then(|v| v.as_i64()).map(|n| n as i32);
            let max_tokens = args
                .get("max_tokens")
                .or_else(|| args.get("maxTokens"))
                .and_then(|v| v.as_u64())
                .filter(|&n| n > 0)
                .map(|n| n as usize)
                .unwrap_or(1500);
            let session = args
                .get("session")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("mcp");
            let agent = args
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
            let target = if key == CUMULATIVE_KEY {
                mgr.default_key.clone()
            } else {
                key.clone()
            };
            let _ = tokens::record_global(
                &mgr.data_dir,
                "terminal",
                Some(&target),
                Some(session),
                agent.as_deref(),
                res.stats.raw_tokens,
                res.stats.used_tokens,
                res.stats.saved_tokens,
            );
            Ok(serde_json::to_value(res).unwrap_or(Value::Null))
        }
        "memhub_tokens" => {
            let scope = args
                .get("scope")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase());
            if scope.as_deref() == Some("graph") {
                let store = mgr.open(&key).map_err(|e| e.message)?;
                let g = store.read().map_err(|_| "store lock".to_string())?;
                let mut v = g.token_usage();
                v["scope"] = json!("graph");
                v["graph"] = json!(g.key);
                Ok(v)
            } else {
                let ledger = tokens::load_global(&mgr.data_dir);
                Ok(tokens::usage_json(&ledger))
            }
        }
        other => Err(format!("unknown tool: {}", other)),
    }
}

fn recall(mgr: &Arc<Manager>, args: &Value, key: &str) -> Result<Value, String> {
    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let k = args
        .get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(5)
        .clamp(1, 20);
    let budget = args
        .get("budget")
        .and_then(|v| v.as_i64())
        .filter(|b| *b > 0);
    let session = args
        .get("session")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("mcp");
    let agent = args
        .get("agent")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| std::env::var("MEMHUB_AGENT").ok())
        .filter(|s| !s.trim().is_empty());

    let qvec = embed::embed(q);
    let ranked = {
        let store = mgr.open(key).map_err(|e| e.message)?;
        let g = store.read().map_err(|_| "store lock".to_string())?;
        graph::recall(&g, q, Some(k), qvec.as_deref())
    };
    let hits = ranked["results"].as_array().cloned().unwrap_or_default();
    if let Some(budget) = budget {
        let ctx = {
            let store = mgr.open(key).map_err(|e| e.message)?;
            let mut g = store.write().map_err(|_| "store lock".to_string())?;
            graph::recall_context(
                &mut *g,
                &hits,
                Some(budget),
                Some(session),
                agent.as_deref(),
                false,
            )
        };
        let used = ctx["tokens"]["used"].as_u64().unwrap_or(0);
        let saved = ctx["tokens"]["saved"].as_u64().unwrap_or(0);
        let target = if key == CUMULATIVE_KEY {
            mgr.default_key.clone()
        } else {
            key.to_string()
        };
        mgr.write(&target, |g| {
            g.record_tokens(Some(session), used, saved, agent.as_deref());
            Ok(())
        })
        .map_err(|e| e.message)?;
        let _ = tokens::record_global(
            &mgr.data_dir,
            "recall",
            Some(&target),
            Some(session),
            agent.as_deref(),
            used.saturating_add(saved),
            used,
            saved,
        );
        return Ok(ctx);
    }
    let store = mgr.open(key).map_err(|e| e.message)?;
    let g = store.read().map_err(|_| "store lock".to_string())?;
    Ok(Value::Array(graph::legacy_blocks(&g, &hits)))
}

fn tools() -> Value {
    let graph_prop = json!({ "type": "string", "description": "Optional graph key. Omit for this project's graph; use \"*\" for the cumulative read-only graph." });
    json!([
        {
            "name": "memhub_recall",
            "description": "Context recall in one call: top nodes matching a natural-language query, each with attached notes and neighbor labels. Use at session start.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to remember. Plain words." },
                    "limit": { "type": "number", "description": "Max nodes returned (default 5, max 20)." },
                    "budget": { "type": "number", "description": "Approximate token cap (200-100000) for rank-ordered context." },
                    "session": { "type": "string", "description": "Session id for the savings ledger." },
                    "agent": { "type": "string", "description": "Agent label for the savings dashboard." },
                    "graph": graph_prop
                },
                "required": ["query"]
            }
        },
        {
            "name": "memhub_save_note",
            "description": "Save a freeform memory/context note. Optionally attach to a node id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "parent": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "model": { "type": "string" },
                    "session": { "type": "string" },
                    "graph": graph_prop
                },
                "required": ["text"]
            }
        },
        {
            "name": "memhub_find_nodes",
            "description": "Search nodes by label/notes relevance.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "number" },
                    "graph": graph_prop
                },
                "required": ["query"]
            }
        },
        {
            "name": "memhub_get_node",
            "description": "Get node details, edges, neighbors, notes, provenance.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" }, "graph": graph_prop },
                "required": ["id"]
            }
        },
        {
            "name": "memhub_create_node",
            "description": "Create or update a node.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "type": { "type": "string" },
                    "label": { "type": "string" },
                    "meta": { "type": "object" },
                    "graph": graph_prop
                },
                "required": ["type", "label"]
            }
        },
        {
            "name": "memhub_link_nodes",
            "description": "Create/update an edge between nodes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string" },
                    "target": { "type": "string" },
                    "type": { "type": "string" },
                    "weight": { "type": "number" },
                    "meta": { "type": "object" },
                    "graph": graph_prop
                },
                "required": ["source", "target"]
            }
        },
        {
            "name": "memhub_neighborhood",
            "description": "BFS subgraph around a node.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" }, "hops": { "type": "number" }, "graph": graph_prop },
                "required": ["id"]
            }
        },
        {
            "name": "memhub_stats",
            "description": "Counts + most-connected nodes.",
            "inputSchema": { "type": "object", "properties": { "graph": graph_prop }, "required": [] }
        },
        {
            "name": "memhub_list_notes",
            "description": "Search/list notes with filters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "parent": { "type": "string" },
                    "q": { "type": "string" },
                    "tag": { "type": "string" },
                    "graph": graph_prop
                },
                "required": []
            }
        },
        {
            "name": "memhub_backup",
            "description": "Write a full JSON backup into the data dir.",
            "inputSchema": { "type": "object", "properties": { "graph": graph_prop }, "required": [] }
        },
        {
            "name": "memhub_graphs",
            "description": "List isolated project graphs and the cumulative graph.",
            "inputSchema": { "type": "object", "properties": {}, "required": [] }
        },
        {
            "name": "memhub_god_nodes",
            "description": "Most-connected nodes (god nodes / hubs), ranked by confidence-weighted degree.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "number", "description": "Max hubs (default 10, max 200)." },
                    "graph": graph_prop
                },
                "required": []
            }
        },
        {
            "name": "memhub_communities",
            "description": "Deterministic communities (weighted label propagation) with size, cohesion and label.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "number", "description": "Max communities (default 50)." },
                    "graph": graph_prop
                },
                "required": []
            }
        },
        {
            "name": "memhub_path",
            "description": "Shortest path between two nodes, with weakest-hop confidence (EXTRACTED or INFERRED).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "Start node id (or exact label)." },
                    "to": { "type": "string", "description": "End node id (or exact label)." },
                    "graph": graph_prop
                },
                "required": ["from", "to"]
            }
        },
        {
            "name": "memhub_explain",
            "description": "Explain one node: type, community, degree, edge types and strongest neighbours.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Node id (or exact label)." },
                    "graph": graph_prop
                },
                "required": ["id"]
            }
        },
        {
            "name": "memhub_analyze",
            "description": "Graph report in one call: hubs, communities, import cycles and surprising cross-community links.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "god": { "type": "number", "description": "Hub count (default 10)." },
                    "communities": { "type": "number", "description": "Community count (default 20)." },
                    "cycles": { "type": "number", "description": "Cycle count (default 10)." },
                    "surprising": { "type": "number", "description": "Surprising-link count (default 10)." },
                    "graph": graph_prop
                },
                "required": []
            }
        },
        {
            "name": "memhub_export",
            "description": "Export the graph as json, html, svg, graphml, cypher, wiki or obsidian. Large outputs are truncated; use GET /api/export for the full file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "format": { "type": "string", "description": "json (default), html, svg, graphml, cypher, wiki, obsidian." },
                    "graph": graph_prop
                },
                "required": []
            }
        },
        {
            "name": "memhub_exec",
            "description": "Run a terminal command through the Rust terminal layer. Returns only `$ command` plus the compacted output (errors/diagnostics kept, noise stripped). Raw log persisted on failure/heavy truncation; savings recorded globally.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Terminal command string to execute." },
                    "cwd": { "type": "string", "description": "Optional working directory." },
                    "shell": { "type": "string", "description": "auto (default), cmd, pwsh, powershell, or sh." },
                    "max_tokens": { "type": "number", "description": "Approximate token budget (default 1500)." },
                    "session": { "type": "string", "description": "Session id for the global token ledger." },
                    "agent": { "type": "string", "description": "Agent label for the global token ledger." },
                    "save_raw": { "type": "boolean", "description": "Persist full raw log on failure or truncation (default true)." },
                    "graph": graph_prop
                },
                "required": ["command"]
            }
        },
        {
            "name": "memhub_compact",
            "description": "Compact raw terminal output without executing a command. Returns only the compacted output and records saved tokens globally.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Raw terminal output text to compact." },
                    "command": { "type": "string", "description": "Optional command hint for command-aware folding." },
                    "exit_code": { "type": "number", "description": "Optional exit code (non-zero strengthens critical retention)." },
                    "max_tokens": { "type": "number", "description": "Approximate token budget (default 1500)." },
                    "session": { "type": "string", "description": "Session id for the global token ledger." },
                    "agent": { "type": "string", "description": "Agent label for the global token ledger." },
                    "graph": graph_prop
                },
                "required": ["text"]
            }
        },
        {
            "name": "memhub_tokens",
            "description": "Read global token savings across recall and terminal compaction (or scope=graph for one graph).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "description": "global (default) or graph." },
                    "graph": graph_prop
                },
                "required": []
            }
        }
    ])
}

pub fn _note_helper(_: &Note, _: &str) {}

fn emit_tool_event(
    mgr: &Arc<Manager>,
    params: &Value,
    call_res: &Result<Value, String>,
    duration_ms: u64,
) {
    let tool = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if tool.is_empty() || tool == "memhub_tokens" || tool == "memhub_graphs" {
        return;
    }
    let args = params.get("arguments").unwrap_or(&Value::Null);
    let key = graph_arg(args, &mgr.default_key);
    let agent = args
        .get("agent")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| std::env::var("MEMHUB_AGENT").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "mcp".to_string());
    let session = args
        .get("session")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("mcp")
        .to_string();

    let mut summary = String::new();
    let mut output = String::new();
    let mut nodes: Vec<String> = Vec::new();
    let mut edges: Vec<[String; 2]> = Vec::new();
    let mut tokens_saved = 0u64;
    let mut ok = call_res.is_ok();

    if let Ok(v) = call_res {
        match tool {
            "memhub_recall" => {
                summary = args.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let list = v
                    .get("rankedHits")
                    .or_else(|| v.get("nodes"))
                    .and_then(|x| x.as_array());
                if let Some(arr) = list {
                    for item in arr.iter().take(12) {
                        if let Some(id) = item
                            .get("id")
                            .or_else(|| item.get("node").and_then(|n| n.get("id")))
                            .and_then(|x| x.as_str())
                        {
                            nodes.push(id.to_string());
                        }
                    }
                }
                for w in nodes.windows(2) {
                    edges.push([w[0].clone(), w[1].clone()]);
                }
                tokens_saved = v.get("tokens").and_then(|t| t.get("saved")).and_then(|x| x.as_u64()).unwrap_or(0);
            }
            "memhub_find_nodes" => {
                summary = args.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if let Some(arr) = v.as_array() {
                    for item in arr.iter().take(12) {
                        if let Some(id) = item.get("id").and_then(|x| x.as_str()) {
                            nodes.push(id.to_string());
                        }
                    }
                }
            }
            "memhub_get_node" => {
                if let Some(id) = v.get("node").and_then(|n| n.get("id")).and_then(|x| x.as_str()) {
                    summary = v.get("node").and_then(|n| n.get("label")).and_then(|x| x.as_str()).unwrap_or(id).to_string();
                    nodes.push(id.to_string());
                    if let Some(nbs) = v.get("neighbors").and_then(|x| x.as_array()) {
                        for nb in nbs.iter().take(10) {
                            if let Some(nid) = nb.get("id").and_then(|x| x.as_str()) {
                                nodes.push(nid.to_string());
                                edges.push([id.to_string(), nid.to_string()]);
                            }
                        }
                    }
                }
            }
            "memhub_explain" => {
                let id = v.get("id").and_then(|x| x.as_str()).or_else(|| args.get("id").and_then(|x| x.as_str())).unwrap_or("");
                summary = v.get("label").and_then(|x| x.as_str()).unwrap_or(id).to_string();
                if !id.is_empty() {
                    nodes.push(id.to_string());
                    if let Some(nbs) = v.get("topNeighbors").or_else(|| v.get("neighbors")).and_then(|x| x.as_array()) {
                        for nb in nbs.iter().take(10) {
                            if let Some(nid) = nb.get("id").and_then(|x| x.as_str()) {
                                nodes.push(nid.to_string());
                                edges.push([id.to_string(), nid.to_string()]);
                            }
                        }
                    }
                }
            }
            "memhub_path" => {
                let from = args.get("from").and_then(|x| x.as_str()).unwrap_or("");
                let to = args.get("to").and_then(|x| x.as_str()).unwrap_or("");
                summary = format!("{} → {}", from, to);
                if let Some(arr) = v.get("path").and_then(|x| x.as_array()) {
                    for item in arr {
                        let id_opt = item.as_str().or_else(|| item.get("id").and_then(|x| x.as_str()));
                        if let Some(id) = id_opt {
                            nodes.push(id.to_string());
                        }
                    }
                    for w in nodes.windows(2) {
                        edges.push([w[0].clone(), w[1].clone()]);
                    }
                }
            }
            "memhub_neighborhood" => {
                let center = v.get("center").and_then(|x| x.as_str()).or_else(|| args.get("id").and_then(|x| x.as_str())).unwrap_or("");
                summary = center.to_string();
                if let Some(sub) = v.get("subgraph") {
                    if let Some(ns) = sub.get("nodes").and_then(|x| x.as_array()) {
                        for n in ns.iter().take(16) {
                            if let Some(id) = n.get("id").and_then(|x| x.as_str()) {
                                nodes.push(id.to_string());
                            }
                        }
                    }
                    if let Some(es) = sub.get("edges").and_then(|x| x.as_array()) {
                        for e in es.iter().take(24) {
                            if let (Some(s), Some(t)) = (
                                e.get("source").and_then(|x| x.as_str()),
                                e.get("target").and_then(|x| x.as_str()),
                            ) {
                                edges.push([s.to_string(), t.to_string()]);
                            }
                        }
                    }
                }
            }
            "memhub_save_note" => {
                summary = args.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if let Some(p) = v.get("parent").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                    nodes.push(p.to_string());
                }
            }
            "memhub_create_node" => {
                summary = v.get("label").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
                    nodes.push(id.to_string());
                }
            }
            "memhub_link_nodes" => {
                if let (Some(s), Some(t)) = (
                    v.get("source").and_then(|x| x.as_str()),
                    v.get("target").and_then(|x| x.as_str()),
                ) {
                    summary = format!("{} → {}", s, t);
                    nodes.push(s.to_string());
                    nodes.push(t.to_string());
                    edges.push([s.to_string(), t.to_string()]);
                }
            }
            "memhub_exec" => {
                summary = args.get("command").and_then(|x| x.as_str()).unwrap_or("").to_string();
                output = v.get("output").and_then(|x| x.as_str()).unwrap_or("").to_string();
                tokens_saved = v.get("stats").and_then(|s| s.get("savedTokens")).and_then(|x| x.as_u64()).unwrap_or(0);
                ok = v.get("exitCode").and_then(|x| x.as_i64()).unwrap_or(0) == 0;
            }
            "memhub_compact" => {
                summary = args.get("command").and_then(|x| x.as_str()).unwrap_or("stdin").to_string();
                output = v.get("output").and_then(|x| x.as_str()).unwrap_or("").to_string();
                tokens_saved = v.get("stats").and_then(|s| s.get("savedTokens")).and_then(|x| x.as_u64()).unwrap_or(0);
                ok = args.get("exit_code").or_else(|| args.get("exitCode")).and_then(|x| x.as_i64()).unwrap_or(0) == 0;
            }
            "memhub_god_nodes" => {
                summary = "top hubs".to_string();
                if let Some(arr) = v.get("godNodes").and_then(|x| x.as_array()) {
                    for n in arr.iter().take(10) {
                        if let Some(id) = n.get("id").and_then(|x| x.as_str()) {
                            nodes.push(id.to_string());
                        }
                    }
                }
            }
            "memhub_analyze" => {
                summary = "graph summary".to_string();
                if let Some(arr) = v.get("godNodes").and_then(|x| x.as_array()) {
                    for n in arr.iter().take(8) {
                        if let Some(id) = n.get("id").and_then(|x| x.as_str()) {
                            nodes.push(id.to_string());
                        }
                    }
                }
            }
            _ => {
                summary = tool.to_string();
            }
        }
    } else if let Err(e) = call_res {
        summary = e.clone();
    }

    let _ = events::emit(
        &mgr.data_dir,
        ActivityEvent {
            agent,
            session,
            graph: key,
            tool: tool.to_string(),
            summary,
            nodes,
            edges,
            output,
            tokens_saved,
            duration_ms,
            ok,
            ..Default::default()
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_tool_text_is_input_plus_compacted_output() {
        let params = json!({ "name": "memhub_exec" });
        let v = serde_json::to_value(exec::ExecResponse {
            command: "cargo test".into(),
            exit_code: 101,
            duration_ms: 12,
            output: "[2 passed tests omitted]\nerror[E0308]: mismatched types".into(),
            raw_log_path: Some("/tmp/x.log".into()),
            stats: Default::default(),
        })
        .unwrap();
        assert_eq!(
            tool_text(&params, &v),
            "$ cargo test\n[2 passed tests omitted]\nerror[E0308]: mismatched types\n[exit 101]\n[raw log: /tmp/x.log]"
        );
        let cp = json!({ "name": "memhub_compact" });
        let cv = json!({ "output": "[2 passed tests omitted]\nerror: boom", "stats": {} });
        assert_eq!(tool_text(&cp, &cv), "[2 passed tests omitted]\nerror: boom");
        let other = json!({ "name": "memhub_stats" });
        assert_eq!(tool_text(&other, &json!({ "nodes": 1 })), "{\"nodes\":1}");
    }
}
