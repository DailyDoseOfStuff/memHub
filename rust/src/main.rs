use memhub::compact::{self, CompactOptions};
use memhub::exec::{self, ExecRequest};
use memhub::manager::Manager;
use memhub::model::now_ms;
use memhub::{analyze, embed, events, export, graph, http, layout_service, mcp, paths, tokens};
use serde_json::{json, Value};
use std::io::Read;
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
    if args.is_empty() {
        run_server(
            std::env::var("MEMHUB_BIND").unwrap_or_else(|_| "127.0.0.1".to_string()),
            env_port(),
            None,
        );
        return;
    }

    let first = args[0].as_str();
    if matches!(first, "--version" | "-V") {
        println!("memhubd {}", memhub::VERSION);
        return;
    }
    if matches!(first, "--help" | "-h" | "help") {
        print_help();
        return;
    }

    let (cmd, rest) = if first.starts_with('-') {
        ("serve", args.as_slice())
    } else {
        (first, &args[1..])
    };

    match cmd {
        "run" | "exec" => run_exec(rest),
        "compact" => run_compact(rest),
        "tokens" => run_tokens(rest),
        "analyze" => run_analyze(rest),
        "god" | "hubs" => run_god(rest),
        "communities" => run_communities(rest),
        "path" => run_path(rest),
        "explain" => run_explain(rest),
        "query" | "scope" => run_scope(rest),
        "export" => run_export(rest),
        "serve" | "mcp" | "data" | "graphs" | "bench" | "recompute-layout" => {
            let mut port = env_port();
            let mut bind = std::env::var("MEMHUB_BIND").unwrap_or_else(|_| "127.0.0.1".to_string());
            let mut data: Option<PathBuf> = None;
            let mut iterations = 20usize;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--port" => {
                        if let Some(v) = rest.get(i + 1) {
                            port = v.parse().unwrap_or(port);
                        }
                        i += 1;
                    }
                    "--bind" => {
                        if let Some(v) = rest.get(i + 1) {
                            bind = v.clone();
                        }
                        i += 1;
                    }
                    "--data" => {
                        if let Some(v) = rest.get(i + 1) {
                            data = Some(PathBuf::from(v));
                        }
                        i += 1;
                    }
                    "--iterations" => {
                        if let Some(v) = rest.get(i + 1) {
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
            match cmd {
                "serve" => run_server(bind, port, data),
                "mcp" => {
                    let mgr = open_mgr(data, true);
                    spawn_updater();
                    mgr.start_saver();
                    if let Err(e) = mcp::run(mgr) {
                        eprintln!("[memhub] mcp: {}", e);
                        std::process::exit(1);
                    }
                }
                "data" => {
                    let mgr = open_mgr(data, false);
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
                    let mgr = open_mgr(data, false);
                    println!("{}", serde_json::to_string_pretty(&mgr.list_graphs()).unwrap_or_default());
                }
                "recompute-layout" => {
                    let mgr = open_mgr(data, false);
                    let out = layout_service::recompute_now(&mgr, &mgr.default_key);
                    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
                    mgr.flush_all();
                }
                "bench" => {
                    let mgr = open_mgr(data, false);
                    run_bench(mgr, iterations);
                }
                _ => print_help(),
            }
        }
        other => {
            eprintln!("unknown command: {} (try: memhubd --help)", other);
            std::process::exit(2);
        }
    }
}

fn env_port() -> u16 {
    std::env::var("MEMHUB_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4777)
}

fn open_mgr(data: Option<PathBuf>, auto_project: bool) -> Arc<Manager> {
    let data_dir = data.unwrap_or_else(paths::resolve_data_dir);
    match Manager::new(data_dir, auto_project) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[memhub] {}", e.message);
            std::process::exit(1);
        }
    }
}

fn run_server(bind: String, port: u16, data: Option<PathBuf>) {
    let mgr = open_mgr(data, false);
    mgr.start_saver();
    if let Err(e) = http::serve(mgr, &bind, port) {
        eprintln!("[memhub] {}", e);
        std::process::exit(1);
    }
}

fn shell_quote_arg(a: &str) -> String {
    if a.is_empty() {
        return "\"\"".to_string();
    }
    if a.contains([' ', '\t', '"']) {
        format!("\"{}\"", a.replace('"', "\\\""))
    } else {
        a.to_string()
    }
}

fn run_exec(rest: &[String]) {
    let mut data: Option<PathBuf> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut shell: Option<String> = None;
    let mut max_tokens: usize = 1500;
    let mut save_raw = true;
    let mut session: Option<String> = None;
    let mut agent: Option<String> = std::env::var("MEMHUB_AGENT").ok().filter(|s| !s.trim().is_empty());
    let mut graph_key: Option<String> = std::env::var("MEMHUB_GRAPH").ok().filter(|s| !s.trim().is_empty());
    let mut as_json = false;
    let mut verbose = false;
    let mut cmd_parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--" => {
                cmd_parts.extend_from_slice(&rest[i + 1..]);
                break;
            }
            "--data" => {
                data = rest.get(i + 1).map(PathBuf::from);
                i += 1;
            }
            "--cwd" => {
                cwd = rest.get(i + 1).map(PathBuf::from);
                i += 1;
            }
            "--shell" => {
                shell = rest.get(i + 1).cloned();
                i += 1;
            }
            "--max-tokens" => {
                if let Some(v) = rest.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    if v > 0 {
                        max_tokens = v;
                    }
                }
                i += 1;
            }
            "--no-raw" => save_raw = false,
            "--session" => {
                session = rest.get(i + 1).cloned();
                i += 1;
            }
            "--agent" => {
                agent = rest.get(i + 1).cloned();
                i += 1;
            }
            "--graph" => {
                graph_key = rest.get(i + 1).cloned();
                i += 1;
            }
            "--json" => as_json = true,
            "--verbose" => verbose = true,
            "--help" | "-h" => {
                eprintln!("usage: memhubd run [--shell auto|cmd|pwsh|powershell|sh] [--cwd DIR] [--max-tokens N] [--no-raw] [--session ID] [--agent NAME] [--graph KEY] [--json] [--verbose] [--] <cmd...>");
                return;
            }
            other if other.starts_with('-') => {
                eprintln!("unknown flag: {} (use -- before command flags)", other);
                std::process::exit(2);
            }
            _ => {
                cmd_parts.extend_from_slice(&rest[i..]);
                break;
            }
        }
        i += 1;
    }

    if cmd_parts.is_empty() {
        eprintln!("usage: memhubd run [--max-tokens N] [--] <command...>");
        std::process::exit(2);
    }
    let command = if cmd_parts.len() == 1 {
        cmd_parts[0].clone()
    } else {
        cmd_parts.iter().map(|a| shell_quote_arg(a)).collect::<Vec<_>>().join(" ")
    };

    let data_dir = data.unwrap_or_else(paths::resolve_data_dir);
    let resp = match exec::exec_command(
        &data_dir,
        &ExecRequest {
            command: command.clone(),
            cwd,
            shell,
            max_tokens,
            session: session.clone(),
            agent: agent.clone(),
            graph: graph_key.clone(),
            save_raw,
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[memhub] run failed: {}", e);
            std::process::exit(1);
        }
    };
    let _ = events::emit(
        &data_dir,
        events::ActivityEvent {
            agent: agent.unwrap_or_else(|| "cli".to_string()),
            session: session.unwrap_or_else(|| "cli".to_string()),
            graph: graph_key.unwrap_or_else(|| "default".to_string()),
            tool: "cli.run".to_string(),
            summary: command,
            output: resp.output.clone(),
            tokens_saved: resp.stats.saved_tokens,
            duration_ms: resp.duration_ms,
            ok: resp.exit_code == 0,
            ..Default::default()
        },
    );

    if as_json {
        println!("{}", serde_json::to_string_pretty(&resp).unwrap_or_default());
    } else {
        println!("{}", resp.transcript());
        if verbose {
            eprintln!(
                "[memhub] {} | exit={} | {}ms | {}->{} tok (saved {} / {}%)",
                resp.stats.kind,
                resp.exit_code,
                resp.duration_ms,
                resp.stats.raw_tokens,
                resp.stats.used_tokens,
                resp.stats.saved_tokens,
                resp.stats.saved_pct
            );
        }
    }
    std::process::exit(resp.exit_code);
}

fn run_compact(rest: &[String]) {
    let mut data: Option<PathBuf> = None;
    let mut command: Option<String> = None;
    let mut exit_code: Option<i32> = None;
    let mut max_tokens: usize = 1500;
    let mut session: Option<String> = None;
    let mut agent: Option<String> = std::env::var("MEMHUB_AGENT").ok().filter(|s| !s.trim().is_empty());
    let mut graph_key: Option<String> = std::env::var("MEMHUB_GRAPH").ok().filter(|s| !s.trim().is_empty());
    let mut as_json = false;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--data" => { data = rest.get(i + 1).map(PathBuf::from); i += 1; }
            "--command" => { command = rest.get(i + 1).cloned(); i += 1; }
            "--exit-code" => { exit_code = rest.get(i + 1).and_then(|s| s.parse().ok()); i += 1; }
            "--max-tokens" => {
                if let Some(v) = rest.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    if v > 0 { max_tokens = v; }
                }
                i += 1;
            }
            "--session" => { session = rest.get(i + 1).cloned(); i += 1; }
            "--agent" => { agent = rest.get(i + 1).cloned(); i += 1; }
            "--graph" => { graph_key = rest.get(i + 1).cloned(); i += 1; }
            "--json" => as_json = true,
            other if other.starts_with('-') => {
                eprintln!("unknown flag: {}", other);
                std::process::exit(2);
            }
            _ => {}
        }
        i += 1;
    }

    let mut raw = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
        eprintln!("[memhub] failed reading stdin: {}", e);
        std::process::exit(1);
    }
    let res = compact::compact(
        &raw,
        &CompactOptions {
            command: command.clone(),
            exit_code,
            max_tokens,
            raw_log_path: None,
        },
    );
    let data_dir = data.unwrap_or_else(paths::resolve_data_dir);
    let _ = tokens::record_global(
        &data_dir,
        "terminal",
        graph_key.as_deref(),
        session.as_deref(),
        agent.as_deref(),
        res.stats.raw_tokens,
        res.stats.used_tokens,
        res.stats.saved_tokens,
    );
    let _ = events::emit(
        &data_dir,
        events::ActivityEvent {
            agent: agent.unwrap_or_else(|| "cli".to_string()),
            session: session.unwrap_or_else(|| "cli".to_string()),
            graph: graph_key.unwrap_or_else(|| "default".to_string()),
            tool: "cli.compact".to_string(),
            summary: command.unwrap_or_else(|| "stdin".to_string()),
            output: res.output.clone(),
            tokens_saved: res.stats.saved_tokens,
            ok: exit_code.unwrap_or(0) == 0,
            ..Default::default()
        },
    );
    if as_json {
        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
    } else if !res.output.is_empty() {
        println!("{}", res.output);
    }
}

fn run_tokens(rest: &[String]) {
    let mut data: Option<PathBuf> = None;
    let mut graph_key: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--data" => { data = rest.get(i + 1).map(PathBuf::from); i += 1; }
            "--graph" => { graph_key = rest.get(i + 1).cloned(); i += 1; }
            other if other.starts_with('-') => {
                eprintln!("unknown flag: {}", other);
                std::process::exit(2);
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(key) = graph_key {
        let mgr = open_mgr(data, false);
        let Ok(store) = mgr.open(&key) else {
            eprintln!("[memhub] graph not found: {}", key);
            std::process::exit(1);
        };
        let Ok(g) = store.read() else {
            eprintln!("[memhub] store lock");
            std::process::exit(1);
        };
        let mut v = g.token_usage();
        v["scope"] = json!("graph");
        v["graph"] = json!(g.key);
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        let data_dir = data.unwrap_or_else(paths::resolve_data_dir);
        let ledger = tokens::load_global(&data_dir);
        println!("{}", serde_json::to_string_pretty(&tokens::usage_json(&ledger)).unwrap_or_default());
    }
}

fn parse_graph_args(rest: &[String]) -> (Option<PathBuf>, Option<String>, Vec<(String, String)>, Vec<String>) {
    let mut data = None;
    let mut graph_key = None;
    let mut flags = Vec::new();
    let mut pos = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--data" => { data = rest.get(i + 1).map(PathBuf::from); i += 1; }
            "--graph" => { graph_key = rest.get(i + 1).cloned(); i += 1; }
            f if matches!(f, "--limit" | "--hops" | "--god" | "--communities" | "--cycles" | "--surprising" | "--format" | "--out") => {
                if let Some(v) = rest.get(i + 1) {
                    flags.push((f.to_string(), v.clone()));
                }
                i += 1;
            }
            other => pos.push(other.to_string()),
        }
        i += 1;
    }
    (data, graph_key, flags, pos)
}

fn find_flag<'a>(flags: &'a [(String, String)], name: &str) -> Option<&'a str> {
    flags.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn run_analyze(rest: &[String]) {
    let (data, graph_key, flags, _) = parse_graph_args(rest);
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    let out = analyze::summary(
        &g,
        find_flag(&flags, "--god").and_then(|s| s.parse().ok()),
        find_flag(&flags, "--communities").and_then(|s| s.parse().ok()),
        find_flag(&flags, "--cycles").and_then(|s| s.parse().ok()),
        find_flag(&flags, "--surprising").and_then(|s| s.parse().ok()),
    );
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
}

fn run_god(rest: &[String]) {
    let (data, graph_key, flags, _) = parse_graph_args(rest);
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    let lim = find_flag(&flags, "--limit").and_then(|s| s.parse().ok()).or(Some(20));
    println!("{}", serde_json::to_string_pretty(&analyze::god_nodes(&g, lim)).unwrap_or_default());
}

fn run_communities(rest: &[String]) {
    let (data, graph_key, flags, _) = parse_graph_args(rest);
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    let lim = find_flag(&flags, "--limit").and_then(|s| s.parse().ok()).or(Some(50));
    println!("{}", serde_json::to_string_pretty(&analyze::communities(&g, lim)).unwrap_or_default());
}

fn run_path(rest: &[String]) {
    let (data, graph_key, _, pos) = parse_graph_args(rest);
    if pos.len() < 2 {
        eprintln!("usage: memhubd path <from> <to>");
        std::process::exit(2);
    }
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    println!("{}", serde_json::to_string_pretty(&analyze::shortest_path(&g, &pos[0], &pos[1])).unwrap_or_default());
}

fn run_explain(rest: &[String]) {
    let (data, graph_key, _, pos) = parse_graph_args(rest);
    if pos.is_empty() {
        eprintln!("usage: memhubd explain <id-or-label>");
        std::process::exit(2);
    }
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    println!("{}", serde_json::to_string_pretty(&analyze::explain(&g, &pos[0])).unwrap_or_default());
}

fn run_scope(rest: &[String]) {
    let (data, graph_key, flags, pos) = parse_graph_args(rest);
    let q = pos.join(" ").trim().to_string();
    if q.is_empty() {
        eprintln!("usage: memhubd query \"<question>\" [--limit 5] [--hops 1]");
        std::process::exit(2);
    }
    let limit = find_flag(&flags, "--limit").and_then(|s| s.parse::<i64>().ok()).unwrap_or(5);
    let hops = find_flag(&flags, "--hops").and_then(|s| s.parse::<usize>().ok()).or(Some(1));
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    let qvec = embed::embed(&q);
    let ranked = graph::recall(&g, &q, Some(limit), qvec.as_deref());
    let hits = ranked["results"].as_array().cloned().unwrap_or_default();
    let mut sub = analyze::scope(&g, &hits, hops, Some(60));
    if let Some(obj) = sub.as_object_mut() {
        obj.insert("hits".to_string(), Value::Array(hits));
    }
    println!("{}", serde_json::to_string_pretty(&sub).unwrap_or_default());
}

fn run_export(rest: &[String]) {
    let (data, graph_key, flags, pos) = parse_graph_args(rest);
    let format = find_flag(&flags, "--format")
        .or_else(|| pos.first().map(|s| s.as_str()))
        .unwrap_or("json");
    let out_file = find_flag(&flags, "--out");
    let mgr = open_mgr(data, true);
    let key = graph_key.unwrap_or_else(|| mgr.default_key.clone());
    let store = mgr.open(&key).unwrap_or_else(|e| { eprintln!("[memhub] {}", e.message); std::process::exit(1); });
    let g = store.read().unwrap();
    if format == "wiki" || format == "obsidian" {
        let dir = out_file
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join(format!("memhub-{}", format)));
        let files = export::markdown_files(&g, format);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("[memhub] mkdir failed: {}", e);
            std::process::exit(1);
        }
        for (name, body) in &files {
            if let Err(e) = std::fs::write(dir.join(name), body) {
                eprintln!("[memhub] write {} failed: {}", name, e);
                std::process::exit(1);
            }
        }
        println!("Wrote {} markdown files to {}", files.len(), dir.display());
        return;
    }
    let out = export::render(&g, format);
    if let Some(path) = out_file {
        let p = PathBuf::from(path);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Err(e) = std::fs::write(&p, out.body) {
            eprintln!("[memhub] write failed: {}", e);
            std::process::exit(1);
        }
        println!("Wrote {} export to {}", format, p.display());
    } else if out.body.ends_with('\n') {
        print!("{}", out.body);
    } else {
        println!("{}", out.body);
    }
}

fn print_help() {
    println!(
        "memhubd {}\n\n\
         usage:\n  \
         memhubd serve [--port 4777] [--bind 127.0.0.1] [--data DIR]\n  \
         memhubd mcp [--data DIR]\n  \
         memhubd run|exec [--shell auto|cmd|pwsh|powershell|sh] [--cwd DIR] [--max-tokens N] [--no-raw] [--session ID] [--agent NAME] [--graph KEY] [--json] [--verbose] [--] <cmd...>\n  \
         memhubd compact [--command CMD] [--exit-code N] [--max-tokens N] [--session ID] [--agent NAME] [--graph KEY] [--json]\n  \
         memhubd tokens [--graph KEY] [--data DIR]\n  \
         memhubd analyze [--god N] [--communities N] [--cycles N] [--surprising N] [--graph KEY]\n  \
         memhubd god [--limit N] [--graph KEY]\n  \
         memhubd communities [--limit N] [--graph KEY]\n  \
         memhubd path <from> <to> [--graph KEY]\n  \
         memhubd explain <id> [--graph KEY]\n  \
         memhubd query <text> [--limit N] [--hops N] [--graph KEY]\n  \
         memhubd export [json|svg|html|graphml|cypher|wiki|obsidian] [--format F] [--out PATH]\n  \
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
