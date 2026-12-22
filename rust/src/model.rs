// Data model. Mirrors store.json exactly so existing installs migrate by copy.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub type Extra = Map<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Embedding {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub dim: usize,
    #[serde(default)]
    pub v: Vec<f64>,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub stale: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Node {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub meta: Value,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Embedding>,
    #[serde(flatten, default)]
    pub extra: Extra,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Edge {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub target: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub weight: f64,
    #[serde(default)]
    pub meta: Value,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(flatten, default)]
    pub extra: Extra,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Note {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
    #[serde(flatten, default)]
    pub extra: Extra,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Session {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(rename = "startedAt", default)]
    pub started_at: String,
    #[serde(default)]
    pub summary: String,
    #[serde(flatten, default)]
    pub extra: Extra,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LogEntry {
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub detail: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LayoutLink {
    pub source: String,
    pub target: String,
    pub w: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LayoutCache {
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub positions: BTreeMap<String, [f64; 3]>,
    #[serde(default)]
    pub links: Vec<LayoutLink>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TokenBucket {
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub saved: u64,
    #[serde(rename = "lastAt", default)]
    pub last_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Tokens {
    #[serde(default)]
    pub all: TokenBucket,
    #[serde(default)]
    pub sessions: BTreeMap<String, TokenBucket>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StoreData {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub nodes: BTreeMap<String, Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub notes: BTreeMap<String, Note>,
    #[serde(default)]
    pub sessions: BTreeMap<String, Session>,
    #[serde(default)]
    pub log: Vec<LogEntry>,
    #[serde(default)]
    pub layout: LayoutCache,
    #[serde(default)]
    pub tokens: Tokens,
    #[serde(flatten, default)]
    pub extra: Extra,
}

impl StoreData {
    pub fn ensure_defaults(&mut self) {
        self.version = 1;
        for (id, n) in self.nodes.iter_mut() {
            if n.id.is_empty() {
                n.id = id.clone();
            }
            if n.meta.is_null() {
                n.meta = Value::Object(Map::new());
            }
        }
        for e in self.edges.iter_mut() {
            if e.meta.is_null() {
                e.meta = Value::Object(Map::new());
            }
            if !e.weight.is_finite() {
                e.weight = 1.0;
            }
        }
    }
}

pub const NODE_TYPES: &[&str] = &[
    "project",
    "folder",
    "file",
    "concept",
    "person",
    "decision",
    "session",
    "note",
    "function",
    "variable",
];

pub fn is_valid_type(t: &str) -> bool {
    NODE_TYPES.contains(&t)
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
