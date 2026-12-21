// Global token savings ledger persisted atomically in `<data_dir>/tokens.json`
// with cross-process file locking so concurrent serve/mcp/run invocations
// never drop updates.

use crate::model::{now_iso, Tokens};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn default_version() -> u32 {
    1
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalBucket {
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub saved: u64,
    #[serde(default)]
    pub raw: u64,
    #[serde(rename = "lastAt", default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalSession {
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub saved: u64,
    #[serde(default)]
    pub raw: u64,
    #[serde(rename = "lastAt", default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalLedger {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub all: GlobalBucket,
    #[serde(rename = "bySource", default)]
    pub by_source: BTreeMap<String, GlobalBucket>,
    #[serde(rename = "byGraph", default)]
    pub by_graph: BTreeMap<String, GlobalBucket>,
    #[serde(default)]
    pub sessions: BTreeMap<String, GlobalSession>,
}

impl Default for GlobalLedger {
    fn default() -> Self {
        GlobalLedger {
            version: default_version(),
            all: GlobalBucket::default(),
            by_source: BTreeMap::new(),
            by_graph: BTreeMap::new(),
            sessions: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize, Default)]
struct StoreTokensOnly {
    #[serde(default)]
    tokens: Tokens,
}

/// Estimate token count using Memhub's 4-chars-per-token ceiling heuristic.
pub fn est_tokens(text: &str) -> u64 {
    text.chars().count().div_ceil(4) as u64
}

fn normalize_source(source: &str) -> &'static str {
    match source.trim().to_ascii_lowercase().as_str() {
        "recall" => "recall",
        "terminal" => "terminal",
        _ => "other",
    }
}

fn normalize_session(session: Option<&str>) -> String {
    session
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect())
        .unwrap_or_else(|| "default".to_string())
}

fn normalize_agent(agent: Option<&str>) -> Option<String> {
    agent
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(40).collect())
}

fn normalize_graph(graph: Option<&str>) -> Option<String> {
    graph
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect())
}

fn update_last_at(slot: &mut Option<String>, candidate: Option<&str>) {
    let Some(c) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let should_replace = match slot.as_deref() {
        Some(cur) => c > cur,
        None => true,
    };
    if should_replace {
        *slot = Some(c.to_string());
    }
}

fn add_bucket(
    bucket: &mut GlobalBucket,
    calls: u64,
    used: u64,
    saved: u64,
    raw: u64,
    last_at: Option<&str>,
) {
    bucket.calls = bucket.calls.saturating_add(calls);
    bucket.used = bucket.used.saturating_add(used);
    bucket.saved = bucket.saved.saturating_add(saved);
    bucket.raw = bucket.raw.saturating_add(raw);
    update_last_at(&mut bucket.last_at, last_at);
}

fn merge_session_source(slot: &mut Option<String>, src: &str) {
    match slot.as_deref() {
        None => *slot = Some(src.to_string()),
        Some(existing) if existing == src || existing == "mixed" => {}
        Some(_) => *slot = Some("mixed".to_string()),
    }
}

fn add_session(
    sess: &mut GlobalSession,
    calls: u64,
    used: u64,
    saved: u64,
    raw: u64,
    last_at: Option<&str>,
    agent: Option<String>,
    source: &str,
    graph: Option<String>,
) {
    sess.calls = sess.calls.saturating_add(calls);
    sess.used = sess.used.saturating_add(used);
    sess.saved = sess.saved.saturating_add(saved);
    sess.raw = sess.raw.saturating_add(raw);
    update_last_at(&mut sess.last_at, last_at);
    if sess.agent.is_none() {
        sess.agent = agent;
    }
    merge_session_source(&mut sess.source, source);
    if sess.graph.is_none() {
        sess.graph = graph;
    }
}

fn collect_legacy_store_paths(data_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut stores: Vec<(String, PathBuf)> = Vec::new();
    let graphs_dir = data_dir.join("graphs");
    if let Ok(entries) = fs::read_dir(&graphs_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let store_json = path.join("store.json");
            if store_json.is_file() {
                let key = entry.file_name().to_string_lossy().to_string();
                stores.push((key, store_json));
            }
        }
    }
    stores.sort_by(|a, b| a.0.cmp(&b.0));

    let default_store = graphs_dir.join("default").join("store.json");
    let legacy_store = data_dir.join("store.json");
    if !default_store.is_file() && legacy_store.is_file() {
        stores.push(("default".to_string(), legacy_store));
    }
    stores
}

fn bootstrap_from_stores(data_dir: &Path) -> GlobalLedger {
    let mut ledger = GlobalLedger::default();
    if !data_dir.is_dir() {
        return ledger;
    }

    for (graph_key, store_path) in collect_legacy_store_paths(data_dir) {
        let Ok(raw_json) = fs::read_to_string(&store_path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<StoreTokensOnly>(&raw_json) else {
            continue;
        };
        let tokens = parsed.tokens;

        let mut sess_calls = 0u64;
        let mut sess_used = 0u64;
        let mut sess_saved = 0u64;
        let mut max_last_at = tokens.all.last_at.clone();

        for (sid, b) in &tokens.sessions {
            if b.calls == 0 && b.used == 0 && b.saved == 0 {
                continue;
            }
            sess_calls = sess_calls.saturating_add(b.calls);
            sess_used = sess_used.saturating_add(b.used);
            sess_saved = sess_saved.saturating_add(b.saved);
            update_last_at(&mut max_last_at, b.last_at.as_deref());

            let skey = normalize_session(Some(sid));
            let agent = normalize_agent(b.agent.as_deref());
            let raw_t = b.used.saturating_add(b.saved);
            let entry = ledger.sessions.entry(skey).or_default();
            add_session(
                entry,
                b.calls,
                b.used,
                b.saved,
                raw_t,
                b.last_at.as_deref(),
                agent,
                "recall",
                Some(graph_key.clone()),
            );
        }

        let (tot_calls, tot_used, tot_saved) =
            if tokens.all.calls > 0 || tokens.all.used > 0 || tokens.all.saved > 0 {
                (tokens.all.calls, tokens.all.used, tokens.all.saved)
            } else {
                (sess_calls, sess_used, sess_saved)
            };

        if tot_calls == 0 && tot_used == 0 && tot_saved == 0 {
            continue;
        }

        // Preserve exact conservation between `all` and `sessions` when legacy
        // store.json had aggregate tokens without corresponding session rows.
        if tot_calls > sess_calls || tot_used > sess_used || tot_saved > sess_saved {
            let rem_calls = tot_calls.saturating_sub(sess_calls);
            let rem_used = tot_used.saturating_sub(sess_used);
            let rem_saved = tot_saved.saturating_sub(sess_saved);
            let rem_raw = rem_used.saturating_add(rem_saved);
            let entry = ledger.sessions.entry("default".to_string()).or_default();
            add_session(
                entry,
                rem_calls,
                rem_used,
                rem_saved,
                rem_raw,
                tokens.all.last_at.as_deref(),
                normalize_agent(tokens.all.agent.as_deref()),
                "recall",
                Some(graph_key.clone()),
            );
        }

        let tot_raw = tot_used.saturating_add(tot_saved);
        let last_ref = max_last_at.as_deref();
        add_bucket(&mut ledger.all, tot_calls, tot_used, tot_saved, tot_raw, last_ref);
        add_bucket(
            ledger.by_source.entry("recall".to_string()).or_default(),
            tot_calls,
            tot_used,
            tot_saved,
            tot_raw,
            last_ref,
        );
        add_bucket(
            ledger.by_graph.entry(graph_key).or_default(),
            tot_calls,
            tot_used,
            tot_saved,
            tot_raw,
            last_ref,
        );
    }

    ledger
}

fn write_atomic(data_dir: &Path, tokens_path: &Path, ledger: &GlobalLedger) -> Result<(), String> {
    let tmp_path = data_dir.join("tokens.json.tmp");
    let serialized = serde_json::to_vec_pretty(ledger)
        .map_err(|e| format!("failed to serialize global ledger: {}", e))?;
    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {}", tmp_path.display(), e))?;
        f.write_all(&serialized)
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("failed to write {}: {}", tmp_path.display(), e))?;
    }
    fs::rename(&tmp_path, tokens_path).map_err(|e| {
        format!(
            "failed to rename {} to {}: {}",
            tmp_path.display(),
            tokens_path.display(),
            e
        )
    })
}

/// Load the global token ledger from `<data_dir>/tokens.json`, bootstrapping
/// and persisting it once from existing `store.json` files when missing.
pub fn load_global(data_dir: &Path) -> GlobalLedger {
    if !data_dir.is_dir() {
        return GlobalLedger::default();
    }

    let lock_path = data_dir.join(".tokens.lock");
    let tokens_path = data_dir.join("tokens.json");

    {
        let _shared = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .ok()
            .map(|f| {
                let _ = f.lock_shared();
                f
            });
        if tokens_path.is_file() {
            return match fs::read_to_string(&tokens_path) {
                Ok(raw) => serde_json::from_str::<GlobalLedger>(&raw).unwrap_or_default(),
                Err(_) => GlobalLedger::default(),
            };
        }
    }

    // Double-checked locking under an exclusive lock so cold bootstrap runs once.
    let excl = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok();
    if let Some(ref f) = excl {
        let _ = f.lock_exclusive();
    }
    let ledger = if tokens_path.is_file() {
        match fs::read_to_string(&tokens_path) {
            Ok(raw) => serde_json::from_str::<GlobalLedger>(&raw).unwrap_or_default(),
            Err(_) => GlobalLedger::default(),
        }
    } else {
        let bootstrapped = bootstrap_from_stores(data_dir);
        if !collect_legacy_store_paths(data_dir).is_empty() {
            let _ = write_atomic(data_dir, &tokens_path, &bootstrapped);
        }
        bootstrapped
    };
    if let Some(f) = excl {
        let _ = f.unlock();
    }
    ledger
}

/// Atomically record a token-usage event into `<data_dir>/tokens.json` under
/// an exclusive file lock (`<data_dir>/.tokens.lock`).
pub fn record_global(
    data_dir: &Path,
    source: &str,
    graph: Option<&str>,
    session: Option<&str>,
    agent: Option<&str>,
    mut raw_tokens: u64,
    used_tokens: u64,
    saved_tokens: u64,
) -> Result<GlobalLedger, String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("failed to create data dir {}: {}", data_dir.display(), e))?;

    let lock_path = data_dir.join(".tokens.lock");
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("failed to open token lock {}: {}", lock_path.display(), e))?;
    lock_file
        .lock_exclusive()
        .map_err(|e| format!("failed to acquire token lock: {}", e))?;

    let tokens_path = data_dir.join("tokens.json");
    let mut ledger = if tokens_path.is_file() {
        let raw = fs::read_to_string(&tokens_path)
            .map_err(|e| format!("failed to read {}: {}", tokens_path.display(), e))?;
        serde_json::from_str::<GlobalLedger>(&raw)
            .map_err(|e| format!("failed to parse {}: {}", tokens_path.display(), e))?
    } else {
        bootstrap_from_stores(data_dir)
    };

    if raw_tokens == 0 && (used_tokens > 0 || saved_tokens > 0) {
        raw_tokens = used_tokens.saturating_add(saved_tokens);
    }

    let norm_source = normalize_source(source);
    let norm_session = normalize_session(session);
    let norm_agent = normalize_agent(agent);
    let norm_graph = normalize_graph(graph);
    let graph_key = norm_graph.clone().unwrap_or_else(|| "global".to_string());
    let now = now_iso();

    add_bucket(
        &mut ledger.all,
        1,
        used_tokens,
        saved_tokens,
        raw_tokens,
        Some(&now),
    );
    add_bucket(
        ledger.by_source.entry(norm_source.to_string()).or_default(),
        1,
        used_tokens,
        saved_tokens,
        raw_tokens,
        Some(&now),
    );
    add_bucket(
        ledger.by_graph.entry(graph_key).or_default(),
        1,
        used_tokens,
        saved_tokens,
        raw_tokens,
        Some(&now),
    );
    let sess_entry = ledger.sessions.entry(norm_session).or_default();
    add_session(
        sess_entry,
        1,
        used_tokens,
        saved_tokens,
        raw_tokens,
        Some(&now),
        norm_agent,
        norm_source,
        norm_graph,
    );

    write_atomic(data_dir, &tokens_path, &ledger)?;

    let _ = lock_file.unlock();
    Ok(ledger)
}

/// Format the global ledger plus dynamically computed per-agent rollups.
pub fn usage_json(ledger: &GlobalLedger) -> Value {
    let mut agents: BTreeMap<String, Value> = BTreeMap::new();
    for s in ledger.sessions.values() {
        let name = s.agent.clone().unwrap_or_else(|| "unlabeled".to_string());
        let entry = agents.entry(name).or_insert_with(|| {
            json!({
                "calls": 0u64,
                "used": 0u64,
                "saved": 0u64,
                "raw": 0u64,
                "sessions": 0u64,
            })
        });
        entry["calls"] = json!(entry["calls"].as_u64().unwrap_or(0) + s.calls);
        entry["used"] = json!(entry["used"].as_u64().unwrap_or(0) + s.used);
        entry["saved"] = json!(entry["saved"].as_u64().unwrap_or(0) + s.saved);
        entry["raw"] = json!(entry["raw"].as_u64().unwrap_or(0) + s.raw);
        entry["sessions"] = json!(entry["sessions"].as_u64().unwrap_or(0) + 1);
    }
    json!({
        "scope": "global",
        "all": ledger.all,
        "bySource": ledger.by_source,
        "byGraph": ledger.by_graph,
        "sessions": ledger.sessions,
        "agents": agents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{StoreData, TokenBucket};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "memhub-tokens-{}-{}-{}-{}",
            tag,
            std::process::id(),
            n,
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn est_tokens_matches_div_ceil_4() {
        assert_eq!(est_tokens(""), 0);
        assert_eq!(est_tokens("a"), 1);
        assert_eq!(est_tokens("abcd"), 1);
        assert_eq!(est_tokens("abcde"), 2);
        assert_eq!(est_tokens(&"x".repeat(400)), 100);
        assert_eq!(est_tokens("🦀🦀🦀🦀🦀"), 2);
    }

    #[test]
    fn record_normalizes_fields_and_mixed_source() {
        let dir = temp_dir("norm");
        let long_session = "s".repeat(120);
        let long_agent = "a".repeat(80);
        let long_graph = "g".repeat(100);

        let l1 = record_global(
            &dir,
            "  RECALL ",
            Some(&long_graph),
            Some(&long_session),
            Some(&long_agent),
            0,
            120,
            880,
        )
        .unwrap();
        assert_eq!(l1.all.calls, 1);
        assert_eq!(l1.all.raw, 1000);
        assert_eq!(l1.all.used, 120);
        assert_eq!(l1.all.saved, 880);
        assert_eq!(l1.by_source["recall"].calls, 1);
        let skey: String = long_session.chars().take(80).collect();
        let akey: String = long_agent.chars().take(40).collect();
        let gkey: String = long_graph.chars().take(64).collect();
        assert!(l1.by_graph.contains_key(&gkey));
        assert_eq!(l1.sessions[&skey].agent.as_deref(), Some(akey.as_str()));
        assert_eq!(l1.sessions[&skey].source.as_deref(), Some("recall"));

        // Second call in same session from terminal with different agent (first wins)
        let l2 = record_global(
            &dir,
            "terminal",
            None,
            Some(&long_session),
            Some("other-agent"),
            500,
            50,
            450,
        )
        .unwrap();
        assert_eq!(l2.all.calls, 2);
        assert_eq!(l2.all.raw, 1500);
        assert_eq!(l2.all.used, 170);
        assert_eq!(l2.all.saved, 1330);
        assert_eq!(l2.by_graph["global"].calls, 1);
        assert_eq!(l2.sessions[&skey].agent.as_deref(), Some(akey.as_str()));
        assert_eq!(l2.sessions[&skey].source.as_deref(), Some("mixed"));

        let usage = usage_json(&l2);
        assert_eq!(usage["scope"], "global");
        assert_eq!(usage["agents"][&akey]["calls"], 2);
        assert_eq!(usage["agents"][&akey]["raw"], 1500);
        assert_eq!(usage["agents"][&akey]["sessions"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bootstrap_migrates_graphs_without_double_counting_legacy_default() {
        let dir = temp_dir("bootstrap");
        let default_dir = dir.join("graphs").join("default");
        let alpha_dir = dir.join("graphs").join("alpha");
        fs::create_dir_all(&default_dir).unwrap();
        fs::create_dir_all(&alpha_dir).unwrap();

        let mut s_def = StoreData::default();
        s_def.tokens.all = TokenBucket {
            calls: 2,
            used: 100,
            saved: 300,
            last_at: Some("2026-01-01T00:00:00.000Z".into()),
            agent: None,
        };
        s_def.tokens.sessions.insert(
            "s1".into(),
            TokenBucket {
                calls: 2,
                used: 100,
                saved: 300,
                last_at: Some("2026-01-01T00:00:00.000Z".into()),
                agent: Some("claude".into()),
            },
        );
        fs::write(
            default_dir.join("store.json"),
            serde_json::to_vec(&s_def).unwrap(),
        )
        .unwrap();

        // Legacy root store.json must be ignored when graphs/default/store.json exists.
        fs::write(dir.join("store.json"), serde_json::to_vec(&s_def).unwrap()).unwrap();

        let mut s_alpha = StoreData::default();
        s_alpha.tokens.all = TokenBucket {
            calls: 1,
            used: 40,
            saved: 160,
            last_at: Some("2026-01-02T00:00:00.000Z".into()),
            agent: None,
        };
        s_alpha.tokens.sessions.insert(
            "s2".into(),
            TokenBucket {
                calls: 1,
                used: 40,
                saved: 160,
                last_at: Some("2026-01-02T00:00:00.000Z".into()),
                agent: None,
            },
        );
        fs::write(
            alpha_dir.join("store.json"),
            serde_json::to_vec(&s_alpha).unwrap(),
        )
        .unwrap();

        let loaded = load_global(&dir);
        assert_eq!(loaded.all.calls, 3);
        assert_eq!(loaded.all.used, 140);
        assert_eq!(loaded.all.saved, 460);
        assert!(dir.join("tokens.json").is_file(), "bootstrap must persist tokens.json");
        assert_eq!(loaded.all.raw, 600);
        assert_eq!(loaded.by_source["recall"].calls, 3);
        assert_eq!(loaded.by_graph["default"].calls, 2);
        assert_eq!(loaded.by_graph["alpha"].calls, 1);
        assert_eq!(loaded.sessions["s1"].agent.as_deref(), Some("claude"));
        assert_eq!(loaded.sessions["s2"].agent, None);

        let usage = usage_json(&loaded);
        assert_eq!(usage["agents"]["claude"]["calls"], 2);
        assert_eq!(usage["agents"]["unlabeled"]["calls"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bootstrap_imports_legacy_store_when_default_missing() {
        let dir = temp_dir("legacy-only");
        let mut s_def = StoreData::default();
        s_def.tokens.all = TokenBucket {
            calls: 4,
            used: 80,
            saved: 320,
            last_at: Some("2026-01-03T00:00:00.000Z".into()),
            agent: Some("codex".into()),
        };
        fs::write(dir.join("store.json"), serde_json::to_vec(&s_def).unwrap()).unwrap();

        let loaded = load_global(&dir);
        assert_eq!(loaded.all.calls, 4);
        assert_eq!(loaded.all.raw, 400);
        assert_eq!(loaded.by_graph["default"].calls, 4);
        assert_eq!(loaded.sessions["default"].calls, 4);
        assert_eq!(loaded.sessions["default"].agent.as_deref(), Some("codex"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_record_global_conserves_all_totals() {
        let dir = Arc::new(temp_dir("concurrent"));
        let threads = 8;
        let per_thread = 15;
        let mut handles = Vec::new();
        for t in 0..threads {
            let d = Arc::clone(&dir);
            handles.push(std::thread::spawn(move || {
                for i in 0..per_thread {
                    let src = if (t + i) % 2 == 0 { "terminal" } else { "recall" };
                    let graph = format!("g{}", t % 3);
                    let sess = format!("sess-{}", t % 4);
                    let agent = format!("agent-{}", t % 2);
                    record_global(
                        &d,
                        src,
                        Some(&graph),
                        Some(&sess),
                        Some(&agent),
                        100,
                        25,
                        75,
                    )
                    .expect("record_global");
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let ledger = load_global(&dir);
        let expected_calls = (threads * per_thread) as u64;
        assert_eq!(ledger.all.calls, expected_calls);
        assert_eq!(ledger.all.raw, expected_calls * 100);
        assert_eq!(ledger.all.used, expected_calls * 25);
        assert_eq!(ledger.all.saved, expected_calls * 75);

        let sum_source: u64 = ledger.by_source.values().map(|b| b.calls).sum();
        let sum_graph: u64 = ledger.by_graph.values().map(|b| b.calls).sum();
        let sum_sess: u64 = ledger.sessions.values().map(|s| s.calls).sum();
        assert_eq!(sum_source, ledger.all.calls);
        assert_eq!(sum_graph, ledger.all.calls);
        assert_eq!(sum_sess, ledger.all.calls);
        let _ = fs::remove_dir_all(&*dir);
    }
}
