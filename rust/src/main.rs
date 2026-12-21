use memhub::manager::Manager;
use memhub::model::now_ms;
use memhub::{graph, http, layout_service, mcp, paths};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

fn spawn_updater() {
    if std::env::var_os("MEMHUB_NO_UPDATE").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(script) = exe.ancestors().map(|dir| dir.join("tools").join("update.js")).find(|file| file.is_file()) else {
        return;
    };
    let mut command = std::process::Command::new("node");
    command.arg(script).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0200);
        keep_std_handles_private();
    }
    let _ = command.spawn();
}

#[cfg(windows)]
fn keep_std_handles_private() {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }
    for handle in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
        unsafe { SetHandleInformation(handle, 1, 0) };
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = "serve".to_string();
    let mut port: u16 = std::env::var("MEMHUB_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4777);
    let mut bind = std::env::var("MEMHUB_BIND").unwrap_or_else(|_| "127.0.0.1".to_string());
    let mut data: Option<PathBuf> = None;
    let mut iterations = 20usize;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "serve" | "mcp" | "data" | "graphs" | "bench" | "recompute-layout" => {
                cmd = args[i].clone();
            }
            "--port" => {
                if let Some(v) = args.get(i + 1) {
                    port = v.parse().unwrap_or(port);
                }
                i += 1;
            }
            "--bind" => {
                if let Some(v) = args.get(i + 1) {
                    bind = v.clone();
                }
                i += 1;
            }
            "--data" => {
                if let Some(v) = args.get(i + 1) {
                    data = Some(PathBuf::from(v));
                }
                i += 1;
            }
            "--iterations" => {
                if let Some(v) = args.get(i + 1) {
                    iterations = v.parse().unwrap_or(iterations);
                }
                i += 1;
            }
            "--version" | "-V" => {
                println!("memhubd {}", memhub::VERSION);
                return;
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            other if other.starts_with('-') => {
                eprintln!("unknown flag: {}", other);
                std::process::exit(2);
            }
            _ => {}
        }
        i += 1;
    }

    let data_dir = data.unwrap_or_else(paths::resolve_data_dir);
    let mgr = match Manager::new(data_dir, cmd == "mcp") {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[memhub] {}", e.message);
            std::process::exit(1);
        }
    };

    match cmd.as_str() {
        "mcp" => {
            spawn_updater();
            mgr.start_saver();
            if let Err(e) = mcp::run(mgr) {
                eprintln!("[memhub] mcp: {}", e);
                std::process::exit(1);
            }
        }
        "serve" => {
            mgr.start_saver();
            if let Err(e) = http::serve(mgr, &bind, port) {
                eprintln!("[memhub] {}", e);
                std::process::exit(1);
            }
        }
        "data" => {
            println!("{}", mgr.data_dir.display());
            println!("default graph: {}", mgr.default_key);
            if let Ok(s) = mgr.open(&mgr.default_key) {
                if let Ok(g) = s.read() {
                    let (n, e, nn) = g.counts();
                    println!("nodes: {}  edges: {}  notes: {}", n, e, nn);
                }
            }
        }
        "graphs" => {
            println!("{}", serde_json::to_string_pretty(&mgr.list_graphs()).unwrap_or_default());
        }
        "recompute-layout" => {
            let out = layout_service::recompute_now(&mgr, &mgr.default_key);
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            mgr.flush_all();
        }
        "bench" => run_bench(mgr, iterations),
        _ => print_help(),
    }
}

fn print_help() {
    println!(
        "memhubd {}\n\n\
         usage:\n  \
         memhubd serve [--port 4777] [--bind 127.0.0.1] [--data DIR]\n  \
         memhubd mcp\n  \
         memhubd data\n  \
         memhubd graphs\n  \
         memhubd recompute-layout\n  \
         memhubd bench [--iterations 20]\n",
        memhub::VERSION
    );
}

fn pct(values: &mut Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((values.len() as f64 - 1.0) * p).round() as usize;
    values[idx.min(values.len() - 1)]
}

fn run_bench(mgr: Arc<Manager>, iters: usize) {
    let key = mgr.default_key.clone();
    let store = match mgr.open(&key) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("open failed: {}", e.message);
            return;
        }
    };
    let (nodes, edges, notes) = store.read().map(|g| g.counts()).unwrap_or((0, 0, 0));
    let q = "where is the auth token refresh implemented";
    let mut rows = Vec::new();

    let mut t = Vec::new();
    for _ in 0..iters {
        let start = Instant::now();
        let g = store.read().unwrap();
        let r = graph::search(&g, q, Some(10));
        std::hint::black_box(r);
        t.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    rows.push(json!({"op":"search","p50":pct(&mut t.clone(),0.5),"p95":pct(&mut t,0.95)}));

    let mut t = Vec::new();
    for _ in 0..iters {
        let start = Instant::now();
        let g = store.read().unwrap();
        let r = graph::recall(&g, q, Some(10), None);
        std::hint::black_box(r);
        t.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    rows.push(json!({"op":"recall","p50":pct(&mut t.clone(),0.5),"p95":pct(&mut t,0.95)}));

    let mut t = Vec::new();
    let mut budget_ms = 0.0;
    for n in 0..iters {
        let start = Instant::now();
        let mut g = store.write().unwrap();
        let ranked = graph::recall(&g, q, Some(10), None);
        let hits = ranked["results"].as_array().cloned().unwrap_or_default();
        let ctx = graph::recall_context(&mut g, &hits, Some(1200), Some("bench"), Some("memhubd"), false);
        std::hint::black_box(ctx);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        t.push(ms);
        if n == 0 {
            budget_ms = ms;
        }
    }
    rows.push(json!({"op":"recall_budget","p50":pct(&mut t.clone(),0.5),"p95":pct(&mut t,0.95),"first":budget_ms}));

    let mut t = Vec::new();
    for _ in 0..iters {
        let start = Instant::now();
        let g = store.read().unwrap();
        let nodes: Vec<serde_json::Value> =
            g.data.nodes.values().map(memhub::store::GraphStore::public_node).collect();
        let payload = json!({"nodes": nodes, "edges": g.data.edges, "notes": g.data.notes.values().collect::<Vec<_>>()});
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        std::hint::black_box(bytes);
        t.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    rows.push(json!({"op":"graph_serialize","p50":pct(&mut t.clone(),0.5),"p95":pct(&mut t,0.95)}));

    let start = Instant::now();
    let lay = layout_service::ensure(&mgr, &key);
    let layout_ms = start.elapsed().as_secs_f64() * 1000.0;
    rows.push(json!({"op":"layout_ensure","p50":layout_ms,"p95":layout_ms,"status":lay["status"]}));

    let out = json!({
        "graph": key,
        "nodes": nodes,
        "edges": edges,
        "notes": notes,
        "iterations": iters,
        "results": rows,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    eprintln!(
        "[memhub] bench done ({} nodes, {} edges, {} notes) at {}",
        nodes,
        edges,
        notes,
        now_ms()
    );
}
