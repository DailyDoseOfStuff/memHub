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

// ---- HTTP API security: exec needs the install token, foreign origins are refused ----

fn http_raw(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    use std::io::Read;
    let mut s = match std::net::TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(_) => return (0, String::new()),
    };
    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {}\r\n",
        method,
        path,
        port,
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let status = out.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, out)
}

#[test]
fn http_exec_refuses_unauthenticated_and_cross_origin_requests() {
    let dir = temp_dir("httpsec");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let exe = env!("CARGO_BIN_EXE_memhubd");
    let mut child = Command::new(exe)
        .args(["serve", "--port", &port.to_string(), "--data"])
        .arg(&dir)
        .env_remove("MEMHUB_TOKEN")
        .env_remove("MEMHUB_ALLOWED_ORIGINS")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn memhubd serve");

    let start = std::time::Instant::now();
    while http_raw(port, "GET", "/api/health", &[], "").0 != 200 {
        assert!(start.elapsed().as_secs() < 15, "server did not start");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    let marker = dir.join("exec-ran");
    let body = json!({ "command": "echo hi > exec-ran", "cwd": dir.to_string_lossy() }).to_string();
    let token = std::fs::read_to_string(dir.join("auth-token")).expect("token file").trim().to_string();
    let bearer = format!("Bearer {}", token);
    let own = format!("http://127.0.0.1:{}", port);

    // A page on another site: refused before anything runs, no CORS grant.
    let (code, raw) = http_raw(
        port,
        "POST",
        "/api/exec",
        &[("Origin", "http://evil.example"), ("Content-Type", "text/plain")],
        &body,
    );
    assert_eq!(code, 403, "{}", raw);
    assert!(!raw.to_ascii_lowercase().contains("access-control-allow-origin"), "{}", raw);
    // Even with a stolen token, a foreign origin is refused.
    let (code, _) = http_raw(port, "POST", "/api/exec", &[("Origin", "http://evil.example"), ("Authorization", &bearer)], &body);
    assert_eq!(code, 403);
    // Preflight from a foreign origin is refused too.
    let (code, _) = http_raw(port, "OPTIONS", "/api/exec", &[("Origin", "http://evil.example")], "");
    assert_eq!(code, 403);
    // No token, from the app's own origin or no origin at all: refused.
    let (code, _) = http_raw(port, "POST", "/api/exec", &[("Origin", &own)], &body);
    assert_eq!(code, 401);
    let (code, _) = http_raw(port, "POST", "/api/exec", &[("Authorization", "Bearer wrong")], &body);
    assert_eq!(code, 401);
    assert!(!marker.exists(), "exec ran without auth");

    // The app's own UI origin still reads the API, and the grant names that origin, not "*".
    let (code, raw) = http_raw(port, "GET", "/api/health", &[("Origin", &own)], "");
    assert_eq!(code, 200);
    let lower = raw.to_ascii_lowercase();
    assert!(lower.contains(&format!("access-control-allow-origin: {}", own)), "{}", raw);
    assert!(!lower.contains("access-control-allow-origin: *"), "{}", raw);

    // With the install token, exec works.
    let (code, raw) = http_raw(port, "POST", "/api/exec", &[("Authorization", &bearer)], &body);
    assert_eq!(code, 200, "{}", raw);
    assert!(marker.exists(), "exec with token did not run");

    let _ = child.kill();
    let _ = child.wait();
}
