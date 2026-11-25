// Graph registry: each project gets an independent store file. A cumulative
// ("*") view merges them read-only at request time.
use crate::paths::{project_root, sanitize_key, short_hash, slugify};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_KEY: &str = "default";
pub const CUMULATIVE_KEY: &str = "*";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GraphEntry {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub legacy: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub graphs: BTreeMap<String, GraphEntry>,
}

fn one() -> u32 {
    1
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            version: 1,
            graphs: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
pub struct RegistryFile {
    pub path: PathBuf,
    pub data: Registry,
}

impl RegistryFile {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("graphs.json");
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Registry>(&s).ok())
            .unwrap_or_default();
        RegistryFile { path, data }
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.data)?)?;
        fs::rename(&tmp, &self.path)
    }

    pub fn ensure(&mut self, key: &str, name: &str, root: Option<&Path>) -> GraphEntry {
        if let Some(e) = self.data.graphs.get(key) {
            return e.clone();
        }
        let e = GraphEntry {
            key: key.to_string(),
            name: name.to_string(),
            root: root.map(|p| p.to_string_lossy().to_string()),
            created_at: crate::model::now_iso(),
            updated_at: None,
            legacy: false,
        };
        self.data.graphs.insert(key.to_string(), e.clone());
        e
    }

    pub fn graph_dir(&self, data_dir: &Path, key: &str) -> PathBuf {
        data_dir.join("graphs").join(key)
    }

    pub fn store_path(&self, data_dir: &Path, key: &str) -> PathBuf {
        self.graph_dir(data_dir, key).join("store.json")
    }

    pub fn bin_path(&self, data_dir: &Path, key: &str) -> PathBuf {
        self.graph_dir(data_dir, key).join("store.bin")
    }
}

/// Resolve the default graph for a process. Explicit env wins, then the
/// nearest project marker, then the shared `default` graph.
pub fn default_graph_key(registry: &mut RegistryFile, auto_project: bool) -> String {
    if let Ok(raw) = std::env::var("MEMHUB_GRAPH") {
        if raw == CUMULATIVE_KEY {
            return CUMULATIVE_KEY.to_string();
        }
        if let Some(k) = sanitize_key(&raw) {
            registry.ensure(&k, &raw, None);
            return k;
        }
    }
    if auto_project {
        if let Some(root) = project_root() {
            let name = root
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "project".to_string());
            let slug = slugify(&name);
            let slug = if slug.is_empty() { "project".to_string() } else { slug };
            let key = format!("{}-{}", slug, short_hash(&root.to_string_lossy(), 6));
            registry.ensure(&key, &name, Some(&root));
            return key;
        }
    }
    if registry.data.graphs.contains_key(DEFAULT_KEY) {
        return DEFAULT_KEY.to_string();
    }
    if let Some(k) = registry.data.graphs.keys().next().cloned() {
        return k;
    }
    registry.ensure(DEFAULT_KEY, "Default", None);
    DEFAULT_KEY.to_string()
}
