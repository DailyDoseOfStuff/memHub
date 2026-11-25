// Data-directory resolution, identical rules to server/src/paths.js:
//   1. MEMHUB_DATA
//   2. repo-local server/data when it already has store.json (personal edition)
//   3. ~/.memhub-graph (public npm edition)
use std::path::{Path, PathBuf};

pub fn memhub_root() -> Option<PathBuf> {
    if let Ok(root) = std::env::var("MEMHUB_ROOT") {
        let p = PathBuf::from(root);
        if p.join("server").is_dir() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    for a in exe.ancestors().skip(1).take(8) {
        if a.join("server").join("src").join("paths.js").is_file() {
            return Some(a.to_path_buf());
        }
    }
    None
}

pub fn resolve_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MEMHUB_DATA") {
        let d = d.trim();
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Some(root) = memhub_root() {
        let repo_data = root.join("server").join("data");
        if repo_data.join("store.json").is_file() {
            return repo_data;
        }
    }
    home_dir().join(".memhub-graph")
}

pub fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn slugify(label: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in label.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn sanitize_key(raw: &str) -> Option<String> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() || s.len() > 64 {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(s)
}

pub fn short_hash(s: &str, n: usize) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(s.as_bytes());
    hex(&h.finalize())[..n.min(40)].to_string()
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Walk up from cwd to the nearest project marker (.memhub file or .git dir).
pub fn project_root() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    for a in cwd.ancestors() {
        if a.join(".memhub").is_file() || a.join(".git").is_dir() {
            return Some(a.to_path_buf());
        }
    }
    None
}

pub fn file_mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}
