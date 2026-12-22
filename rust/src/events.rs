// Cross-process real-time agent activity log persisted as bounded JSONL in
// `<data_dir>/events.jsonl` with exclusive file locking so concurrent MCP, CLI,
// and HTTP callers stream cleanly to the live Web UI without dropping lines.

use crate::model::now_iso;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = 256 * 1024;
const KEEP_LINES: usize = 250;
const MAX_NODES: usize = 24;
const MAX_EDGES: usize = 32;
const MAX_SUMMARY_CHARS: usize = 120;
const MAX_OUTPUT_CHARS: usize = 1200;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityEvent {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub graph: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<[String; 2]>,
    /// Compacted terminal output for exec/compact events; empty for other tools.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(rename = "tokensSaved", default, skip_serializing_if = "is_zero")]
    pub tokens_saved: u64,
    #[serde(rename = "durationMs", default, skip_serializing_if = "is_zero")]
    pub duration_ms: u64,
    #[serde(default = "default_true")]
    pub ok: bool,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

pub fn short_summary(s: &str, max_chars: usize) -> String {
    let clean: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = clean.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn read_last_seq(path: &Path) -> u64 {
    let Ok(mut f) = File::open(path) else { return 0 };
    let Ok(meta) = f.metadata() else { return 0 };
    let len = meta.len();
    if len == 0 {
        return 0;
    }
    let start = len.saturating_sub(8192);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return 0;
    }
    let mut tail = String::new();
    if f.read_to_string(&mut tail).is_err() {
        return 0;
    }
    tail.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| serde_json::from_str::<ActivityEvent>(l).ok())
        .map(|ev| ev.seq)
        .unwrap_or(0)
}

/// Append one activity event atomically to `<data_dir>/events.jsonl` and return
/// the assigned monotonic `seq` (0 on non-fatal I/O failure).
pub fn emit(data_dir: &Path, mut ev: ActivityEvent) -> u64 {
    if fs::create_dir_all(data_dir).is_err() {
        return 0;
    }
    let lock_path = data_dir.join(".events.lock");
    let Ok(lock_file) = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
    else {
        return 0;
    };
    if lock_file.lock_exclusive().is_err() {
        return 0;
    }

    let events_path = data_dir.join("events.jsonl");
    let seq = read_last_seq(&events_path).saturating_add(1);
    ev.seq = seq;
    if ev.ts.is_empty() {
        ev.ts = now_iso();
    }
    if ev.agent.trim().is_empty() {
        ev.agent = "unknown".to_string();
    }
    if ev.session.trim().is_empty() {
        ev.session = "default".to_string();
    }
    ev.summary = short_summary(&ev.summary, MAX_SUMMARY_CHARS);
    if ev.output.chars().count() > MAX_OUTPUT_CHARS {
        let head: String = ev.output.chars().take(MAX_OUTPUT_CHARS).collect();
        ev.output = format!("{}…", head.trim_end());
    }
    ev.nodes.truncate(MAX_NODES);
    ev.edges.truncate(MAX_EDGES);

    let Ok(mut line) = serde_json::to_vec(&ev) else {
        let _ = lock_file.unlock();
        return 0;
    };
    line.push(b'\n');

    let cur_len = fs::metadata(&events_path).map(|m| m.len()).unwrap_or(0);
    if cur_len > MAX_FILE_BYTES {
        let existing = fs::read_to_string(&events_path).unwrap_or_default();
        let kept: Vec<&str> = existing
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let start = kept.len().saturating_sub(KEEP_LINES);
        let mut buf = Vec::with_capacity(line.len() + existing.len() / 2);
        for k in &kept[start..] {
            buf.extend_from_slice(k.as_bytes());
            buf.push(b'\n');
        }
        buf.extend_from_slice(&line);
        let tmp = data_dir.join("events.jsonl.tmp");
        if let Ok(mut f) = File::create(&tmp) {
            if f.write_all(&buf).is_ok() {
                drop(f);
                let _ = fs::rename(&tmp, &events_path);
            }
        }
    } else if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events_path)
    {
        let _ = f.write_all(&line);
    }

    let _ = lock_file.unlock();
    seq
}

/// Read events with `seq > since` (up to `limit`, keeping the newest entries).
/// Returns `(latest_seq, events)` in ascending `seq` order.
pub fn read_since(data_dir: &Path, since: u64, limit: usize) -> (u64, Vec<ActivityEvent>) {
    let events_path = data_dir.join("events.jsonl");
    if !events_path.is_file() {
        return (since, Vec::new());
    }
    let lock_path = data_dir.join(".events.lock");
    let _lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok()
        .map(|f| {
            let _ = f.lock_shared();
            f
        });
    let Ok(raw) = fs::read_to_string(&events_path) else {
        return (since, Vec::new());
    };
    let mut latest = since;
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<ActivityEvent>(line) else {
            continue;
        };
        if ev.seq > latest {
            latest = ev.seq;
        }
        if ev.seq > since {
            out.push(ev);
        }
    }
    let cap = limit.clamp(1, 200);
    if out.len() > cap {
        let drop_n = out.len() - cap;
        out.drain(0..drop_n);
    }
    (latest, out)
}

/// Block until events with `seq > since` exist, `timeout` passes, or `stop` is
/// set. Used by the HTTP long-poll endpoint so the live feed pushes at once.
pub fn wait_since(
    data_dir: &Path,
    since: u64,
    limit: usize,
    timeout: Duration,
    stop: &AtomicBool,
) -> (u64, Vec<ActivityEvent>) {
    let deadline = Instant::now() + timeout;
    let events_path = data_dir.join("events.jsonl");
    let stamp = || {
        fs::metadata(&events_path)
            .ok()
            .and_then(|m| m.modified().ok().map(|t| (m.len(), t)))
    };
    loop {
        // Stamp before reading so a write racing with the read forces another pass.
        let before = stamp();
        let (seq, out) = read_since(data_dir, since, limit);
        if !out.is_empty() || Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
            return (seq, out);
        }
        // Idle wait: only stat the file; parse again only when it changed.
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
            if stamp() != before {
                break;
            }
        }
        if Instant::now() >= deadline || stop.load(Ordering::Relaxed) {
            return read_since(data_dir, since, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "memhub-events-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn emits_monotonic_seq_and_reads_since() {
        let dir = temp_dir("mono");
        let s1 = emit(
            &dir,
            ActivityEvent {
                agent: "claude-code".into(),
                graph: "default".into(),
                tool: "memhub_recall".into(),
                summary: "auth token refresh".into(),
                nodes: vec!["file:a.rs".into()],
                edges: vec![["file:a.rs".into(), "file:b.rs".into()]],
                tokens_saved: 420,
                ok: true,
                ..Default::default()
            },
        );
        let s2 = emit(
            &dir,
            ActivityEvent {
                agent: "opencode".into(),
                graph: "default".into(),
                tool: "memhub_exec".into(),
                summary: "cargo test".into(),
                tokens_saved: 1200,
                ok: true,
                ..Default::default()
            },
        );
        assert_eq!(s1, 1);
        assert_eq!(s2, 2);

        let (latest, all) = read_since(&dir, 0, 10);
        assert_eq!(latest, 2);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].agent, "claude-code");
        assert_eq!(all[1].tokens_saved, 1200);

        let (latest2, delta) = read_since(&dir, 1, 10);
        assert_eq!(latest2, 2);
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].tool, "memhub_exec");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_large_event_logs_and_keeps_seq_monotonic() {
        let dir = temp_dir("rot");
        let mut last = 0;
        let big = "x".repeat(120);
        for i in 0..700u64 {
            last = emit(
                &dir,
                ActivityEvent {
                    agent: "test".into(),
                    graph: "default".into(),
                    tool: "memhub_find_nodes".into(),
                    summary: format!("{} {}", i, big),
                    nodes: vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into(), "f".into()],
                    ok: true,
                    ..Default::default()
                },
            );
        }
        assert_eq!(last, 700);
        let len = fs::metadata(dir.join("events.jsonl")).unwrap().len();
        assert!(len <= MAX_FILE_BYTES + 1024, "log grew unbounded: {}", len);
        let (latest, recent) = read_since(&dir, 695, 20);
        assert_eq!(latest, 700);
        assert_eq!(recent.len(), 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fills_defaults_and_shortens_summary() {
        let dir = temp_dir("defaults");
        let long = format!("  line one\n\tline   two {}  ", "y".repeat(200));
        let seq = emit(
            &dir,
            ActivityEvent {
                summary: long,
                nodes: (0..40).map(|i| format!("n{}", i)).collect(),
                edges: (0..50).map(|i| [format!("a{}", i), format!("b{}", i)]).collect(),
                ok: true,
                ..Default::default()
            },
        );
        assert_eq!(seq, 1);
        let (_, evs) = read_since(&dir, 0, 10);
        assert_eq!(evs.len(), 1);
        let ev = &evs[0];
        assert_eq!(ev.agent, "unknown");
        assert_eq!(ev.session, "default");
        assert!(ev.ok);
        assert!(!ev.ts.is_empty());
        assert!(ev.summary.starts_with("line one line two yyy"));
        assert!(ev.summary.ends_with('…'));
        assert!(ev.summary.chars().count() <= MAX_SUMMARY_CHARS + 1);
        assert_eq!(ev.nodes.len(), MAX_NODES);
        assert_eq!(ev.edges.len(), MAX_EDGES);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_terminal_output_and_omits_it_when_empty() {
        let dir = temp_dir("output");
        let long = format!("$ cmd\n{}", "z".repeat(5000));
        emit(
            &dir,
            ActivityEvent {
                agent: "a".into(),
                tool: "memhub_exec".into(),
                output: long,
                ok: true,
                ..Default::default()
            },
        );
        emit(&dir, ActivityEvent { agent: "a".into(), tool: "t".into(), ..Default::default() });
        let (_, evs) = read_since(&dir, 0, 10);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].output.chars().count(), MAX_OUTPUT_CHARS + 1);
        assert!(evs[0].output.starts_with("$ cmd\n"));
        assert!(evs[0].output.ends_with('…'));
        let raw = fs::read_to_string(dir.join("events.jsonl")).unwrap();
        let second = raw.lines().nth(1).unwrap();
        assert!(!second.contains("\"output\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_malformed_lines_and_caps_limit() {
        let dir = temp_dir("malformed");
        for i in 0..5u32 {
            emit(
                &dir,
                ActivityEvent {
                    agent: "test".into(),
                    tool: format!("t{}", i),
                    ..Default::default()
                },
            );
        }
        let path = dir.join("events.jsonl");
        let mut raw = fs::read_to_string(&path).unwrap();
        raw.push_str("not json\n{\"seq\":\n\n");
        fs::write(&path, raw).unwrap();
        let (latest, all) = read_since(&dir, 0, 200);
        assert_eq!(latest, 5);
        assert_eq!(all.len(), 5);
        let (latest, newest) = read_since(&dir, 0, 2);
        assert_eq!(latest, 5);
        assert_eq!(newest.len(), 2);
        assert_eq!(newest[0].tool, "t3");
        assert_eq!(newest[1].tool, "t4");
        let (latest, none) = read_since(&dir, 5, 10);
        assert_eq!(latest, 5);
        assert!(none.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_since_returns_immediately_or_on_timeout() {
        let dir = temp_dir("wait");
        let stop = AtomicBool::new(false);
        emit(&dir, ActivityEvent { agent: "a".into(), tool: "t".into(), ..Default::default() });
        let t0 = Instant::now();
        let (seq, evs) = wait_since(&dir, 0, 10, Duration::from_secs(2), &stop);
        assert_eq!(seq, 1);
        assert_eq!(evs.len(), 1);
        assert!(t0.elapsed() < Duration::from_millis(500));
        let t1 = Instant::now();
        let (seq, evs) = wait_since(&dir, 1, 10, Duration::from_millis(200), &stop);
        assert_eq!(seq, 1);
        assert!(evs.is_empty());
        assert!(t1.elapsed() >= Duration::from_millis(180));
        stop.store(true, Ordering::Relaxed);
        let t2 = Instant::now();
        wait_since(&dir, 1, 10, Duration::from_secs(5), &stop);
        assert!(t2.elapsed() < Duration::from_millis(500));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_since_wakes_when_another_process_emits() {
        let dir = temp_dir("wake");
        let stop = AtomicBool::new(false);
        emit(&dir, ActivityEvent { agent: "a".into(), tool: "t".into(), ..Default::default() });
        let d2 = dir.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            emit(&d2, ActivityEvent { agent: "b".into(), tool: "later".into(), ..Default::default() });
        });
        let t0 = Instant::now();
        let (seq, evs) = wait_since(&dir, 1, 10, Duration::from_secs(3), &stop);
        assert_eq!(seq, 2);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tool, "later");
        assert!(t0.elapsed() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(&dir);
    }
}
