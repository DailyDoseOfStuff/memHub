// Optional embedding sidecar client. The Rust core never blocks on a model:
// stored vectors are used directly; new query vectors come from a local
// sidecar (the existing Node embedder or any HTTP service returning floats).
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum EmbedStatus {
    Disabled,
    Ready,
    Failed(String),
}

pub fn status() -> Value {
    let url = sidecar_url();
    let (s, err) = if url.is_none() {
        (EmbedStatus::Disabled, Some("embedding sidecar not configured".to_string()))
    } else {
        (EmbedStatus::Ready, None)
    };
    let (status, err) = match s {
        EmbedStatus::Ready => ("ready", err),
        EmbedStatus::Disabled => ("failed", err),
        EmbedStatus::Failed(e) => ("failed", Some(e)),
    };
    serde_json::json!({
        "status": status,
        "model": std::env::var("MEMHUB_EMBED_MODEL").unwrap_or_else(|_| "all-MiniLM-L6-v2".to_string()),
        "dim": 384,
        "error": err,
    })
}

fn sidecar_url() -> Option<String> {
    std::env::var("MEMHUB_EMBED_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

struct CacheEntry {
    at: Instant,
    v: Vec<f32>,
}

fn cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static C: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn embed(text: &str) -> Option<Vec<f32>> {
    let url = sidecar_url()?;
    if text.is_empty() {
        return None;
    }
    if let Ok(c) = cache().lock() {
        if let Some(e) = c.get(text) {
            if e.at.elapsed() < Duration::from_secs(600) {
                return Some(e.v.clone());
            }
        }
    }
    let v = post_embed(&url, text)?;
    if let Ok(mut c) = cache().lock() {
        if c.len() > 512 {
            c.clear();
        }
        c.insert(
            text.to_string(),
            CacheEntry {
                at: Instant::now(),
                v: v.clone(),
            },
        );
    }
    Some(v)
}

fn post_embed(url: &str, text: &str) -> Option<Vec<f32>> {
    let (host, port, path) = parse_url(url)?;
    let addr = format!("{}:{}", host, port);
    let mut stream = TcpStream::connect_timeout(&addr.parse().ok()?, Duration::from_millis(400)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let body = serde_json::json!({ "text": text }).to_string();
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        path,
        addr,
        body.len(),
        body
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    let v: Value = serde_json::from_str(body).ok()?;
    let arr = v
        .get("embedding")
        .or_else(|| v.get("vector"))
        .or_else(|| v.get("vectors").and_then(|x| x.get(0)))
        .and_then(|x| x.as_array())?;
    let out: Vec<f32> = arr
        .iter()
        .filter_map(|x| x.as_f64().map(|f| f as f32))
        .collect();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), 80),
    };
    Some((host, port, path.to_string()))
}
