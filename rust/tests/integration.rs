// Integration tests for the parts that are easy to get subtly wrong: graph
// isolation, the read-only cumulative view, layout determinism, the recall
// budget, and the MCP wire protocol.

use memhub::graph;
use memhub::layout_service;
use memhub::manager::Manager;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "memhub-test-{}-{}-{}-{}",
        tag,
        std::process::id(),
        n,
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn add_node(mgr: &Manager, key: &str, label: &str) -> String {
    mgr.write(key, |g| g.upsert_node("concept", label, None))
        .expect("write node")
        .id
}

#[test]
fn graphs_are_isolated_and_cumulative_is_read_only() {
    let dir = temp_dir("isolation");
    let mgr = Manager::new(dir, false).expect("manager");

    let a = add_node(&mgr, "alpha", "Alpha only");
    let b = add_node(&mgr, "beta", "Beta only");

    let alpha = mgr.open("alpha").unwrap();
    let beta = mgr.open("beta").unwrap();
    {
        let ga = alpha.read().unwrap();
        let gb = beta.read().unwrap();
        assert_eq!(ga.counts().0, 1);
        assert_eq!(gb.counts().0, 1);
        assert!(ga.data.nodes.contains_key(&a));
        assert!(!ga.data.nodes.contains_key(&b));
        assert!(gb.data.nodes.contains_key(&b));
        assert!(!gb.data.nodes.contains_key(&a));
    }

    let cum = mgr.open("*").expect("cumulative");
    {
        let gc = cum.read().unwrap();
        assert!(gc.cumulative);
        assert_eq!(gc.counts().0, 2);
        assert!(gc.data.nodes.contains_key(&a));
        assert!(gc.data.nodes.contains_key(&b));
    }

    let err = mgr
        .write("*", |g| g.upsert_node("concept", "Nope", None))
        .expect_err("cumulative write must fail");
    assert_eq!(err.code, 400);
}

#[test]
fn layout_is_deterministic_across_recomputes() {
    let dir = temp_dir("layout");
    let mgr = Manager::new(dir, false).expect("manager");
    let p = add_node(&mgr, "default", "Project Alpha");
    let a = add_node(&mgr, "default", "Auth module");
    let b = add_node(&mgr, "default", "Token refresh");
    mgr.write("default", |g| {
        g.upsert_edge(&p, &a, Some("related"), Some(1.0), None);
        g.upsert_edge(&p, &b, Some("related"), Some(1.0), None);
        g.upsert_edge(&a, &b, Some("related"), Some(1.0), None);
        Ok(())
    })
    .expect("edges");

    let first = layout_service::recompute_now(&mgr, "default");
    let second = layout_service::recompute_now(&mgr, "default");
    assert_eq!(first["status"], "ready");
    assert_eq!(first["hash"], second["hash"]);
    assert_eq!(first["positions"], second["positions"]);
    assert_eq!(first["positions"].as_object().unwrap().len(), 3);
}

#[test]
fn recall_budget_caps_output_and_reports_savings() {
    let dir = temp_dir("budget");
    let mgr = Manager::new(dir, false).expect("manager");
    let id = add_node(&mgr, "default", "Auth token refresh");
    let long = "The auth token refresh path validates the expiry, rotates the \
                refresh token, persists the new pair, and emits an audit event. "
        .repeat(40);
    mgr.write("default", |g| {
        g.add_note(&long, Some(id.clone()), vec![], Some("test".into()), None)
            .map(|_| ())
    })
    .expect("note");

    let payload = mgr
        .write("default", |g| {
            let ranked = graph::recall(g, "auth token refresh", Some(5), None);
            let hits = ranked["results"].as_array().cloned().unwrap_or_default();
            Ok(graph::recall_context(
                g,
                &hits,
                Some(1200),
                Some("test-session"),
                Some("test"),
                true,
            ))
        })
        .expect("recall");

    let tokens = &payload["tokens"];
    let used = tokens["used"].as_i64().unwrap();
    let full = tokens["full"].as_i64().unwrap();
    assert!(used <= 1200, "used {} exceeds budget", used);
    assert!(full > used, "full {} should exceed used {}", full, used);
    assert!(tokens["saved"].as_i64().unwrap() > 0);
}

#[test]
fn mcp_initialize_lists_tools_and_calls_them() {
    let dir = temp_dir("mcp");
    let exe = env!("CARGO_BIN_EXE_memhubd");
    let mut child = Command::new(exe)
        .arg("mcp")
        .env("MEMHUB_NO_UPDATE", "1")
        .env("MEMHUB_DATA", &dir)
        .env("MEMHUB_GRAPH", "default")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn memhubd mcp");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for msg in [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "memhub_graphs", "arguments": {} }
            }),
        ] {
            writeln!(stdin, "{}", msg).unwrap();
        }
    }

    let out = child.wait_with_output().expect("mcp exit");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("json line"))
        .collect();
    assert_eq!(lines.len(), 3, "responses: {:?}", lines);

    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "memhub");
    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "memhub_graphs"));
    assert!(tools
        .iter()
        .filter(|t| t["name"] != "memhub_graphs")
        .all(|t| t["inputSchema"]["properties"]["graph"].is_object()));
    assert!(lines[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("default"));
}

fn has_label(mgr: &Manager, key: &str, label: &str) -> bool {
    let store = mgr.open(key).expect("open");
    let g = store.read().expect("read");
    g.data.nodes.values().any(|n| n.label == label)
}

#[test]
fn bfs_subgraph_counts_hops_per_level() {
    let dir = temp_dir("bfs");
    let mgr = Manager::new(dir, false).expect("manager");
    let key = mgr.default_key.clone();
    // a - b - c - d, plus a second branch a - e - f
    let ids: Vec<String> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .map(|l| add_node(&mgr, &key, l))
        .collect();
    for (s, t) in [(0, 1), (1, 2), (2, 3), (0, 4), (4, 5)] {
        let (s, t) = (ids[s].clone(), ids[t].clone());
        mgr.write(&key, |g| Ok(g.upsert_edge(&s, &t, None, None, None)))
            .expect("edge");
    }
    let store = mgr.open(&key).expect("open");
    let g = store.read().expect("read");
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    let pick = |ix: &[usize]| sorted(ix.iter().map(|&i| ids[i].clone()).collect());
    assert_eq!(sorted(graph::bfs_subgraph_ids(&g, &ids[0], 0)), pick(&[0]));
    assert_eq!(sorted(graph::bfs_subgraph_ids(&g, &ids[0], 1)), pick(&[0, 1, 4]));
    // Both branches reach depth 2; the old per-node counter only expanded b.
    assert_eq!(sorted(graph::bfs_subgraph_ids(&g, &ids[0], 2)), pick(&[0, 1, 2, 4, 5]));
    assert_eq!(sorted(graph::bfs_subgraph_ids(&g, &ids[0], 3)), pick(&[0, 1, 2, 3, 4, 5]));
}

#[test]
fn legacy_migration_never_overwrites_a_migrated_graph() {
    // A stale top-level store.json from the single-graph era.
    let old_dir = temp_dir("legacy-src");
    let old = Manager::new(old_dir.clone(), false).expect("manager");
    let k = old.default_key.clone();
    add_node(&old, &k, "stale");
    old.flush(&k, true);
    let stale_json = std::fs::read(old.graph_dir(&k).join("store.json")).expect("stale json");

    let dir = temp_dir("legacy");
    let mgr = Manager::new(dir.clone(), false).expect("manager");
    let key = mgr.default_key.clone();
    assert_eq!(key, "default");
    add_node(&mgr, &key, "fresh");
    drop(mgr);

    // graphs.json lost after migration, legacy file still lying around.
    std::fs::write(dir.join("store.json"), &stale_json).expect("legacy");
    std::fs::remove_file(dir.join("graphs.json")).expect("rm registry");

    let mgr = Manager::new(dir, false).expect("manager again");
    assert!(has_label(&mgr, "default", "fresh"), "migrated graph was replaced");
    assert!(!has_label(&mgr, "default", "stale"), "stale legacy data was copied in");
}

#[test]
fn legacy_migration_copies_into_an_empty_data_dir() {
    let old_dir = temp_dir("legacy-src2");
    let old = Manager::new(old_dir, false).expect("manager");
    let k = old.default_key.clone();
    add_node(&old, &k, "legacy-node");
    old.flush(&k, true);
    let json = std::fs::read(old.graph_dir(&k).join("store.json")).expect("json");

    let dir = temp_dir("legacy-fresh");
    std::fs::write(dir.join("store.json"), &json).expect("legacy");
    let mgr = Manager::new(dir, false).expect("manager");
    assert!(has_label(&mgr, "default", "legacy-node"));
}

#[test]
fn failed_save_is_reported_and_retried() {
    let dir = temp_dir("savefail");
    let mgr = Manager::new(dir, false).expect("manager");
    let key = mgr.default_key.clone();
    add_node(&mgr, &key, "first");
    let bin = mgr.graph_dir(&key).join("store.bin");
    // A directory where store.bin should go makes the atomic rename fail.
    std::fs::remove_file(&bin).expect("rm bin");
    std::fs::create_dir(&bin).expect("block bin");

    add_node(&mgr, &key, "second");
    {
        let store = mgr.open(&key).expect("open");
        let g = store.read().expect("read");
        assert!(g.save_error.is_some(), "save failure was swallowed");
        assert!(g.dirty, "a failed save must leave the store dirty for a retry");
    }

    std::fs::remove_dir(&bin).expect("unblock");
    mgr.flush(&key, false);
    {
        let store = mgr.open(&key).expect("open");
        let g = store.read().expect("read");
        assert!(g.save_error.is_none());
        assert!(!g.dirty);
    }
    let dir = mgr.graph_dir(&key).parent().and_then(|p| p.parent()).expect("data dir").to_path_buf();
    drop(mgr);
    let again = Manager::new(dir, false).expect("reopen");
    assert!(has_label(&again, &key, "second"), "retried save did not reach disk");
}

#[test]
fn writes_survive_a_quick_restart() {
    // Regression: store.bin never encoded (bincode vs #[serde(flatten)]) and
    // the JSON export waits 30s, so a short MCP session lost every write.
    let dir = temp_dir("restart");
    {
        let mgr = Manager::new(dir.clone(), false).expect("manager");
        let k = mgr.default_key.clone();
        add_node(&mgr, &k, "kept");
        mgr.write(&k, |g| g.add_note("a note", None, vec![], None, None)).expect("note");
        mgr.flush_all();
    }
    let mgr = Manager::new(dir, false).expect("manager again");
    let k = mgr.default_key.clone();
    assert!(has_label(&mgr, &k, "kept"), "write lost across restart");
    let store = mgr.open(&k).expect("open");
    assert_eq!(store.read().expect("read").data.notes.len(), 1, "note lost across restart");
}
