// Local API guard, matching server/src/auth.js:
//   1. Host header must be loopback/bind/allow-listed (blocks DNS rebinding).
//   2. Browser Origin must be same-origin or allow-listed (blocks cross-site).
//   3. Every /api request needs the per-install token from <data>/auth-token.
// The token is injected into same-origin HTML only, never served as a script.
use std::fs;
use std::path::{Path, PathBuf};
use tiny_http::Request;

const TOKEN_FILE: &str = "auth-token";

fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TOKEN_FILE)
}

fn clean_token(value: &str) -> Option<String> {
    let token = value.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

pub fn read_token(data_dir: &Path) -> Option<String> {
    if let Ok(v) = std::env::var("MEMHUB_TOKEN") {
        if let Some(t) = clean_token(&v) {
            return Some(t);
        }
    }
    fs::read_to_string(token_path(data_dir))
        .ok()
        .and_then(|s| clean_token(&s))
}

pub fn ensure_token(data_dir: &Path) -> String {
    if let Some(t) = read_token(data_dir) {
        return t;
    }
    let mut bytes = [0u8; 32];
    let _ = getrandom::getrandom(&mut bytes);
    let token = crate::paths::hex(&bytes);
    let _ = fs::create_dir_all(data_dir);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(token_path(data_dir)) {
        use std::io::Write;
        let _ = f.write_all(format!("{}\n", token).as_bytes());
    }
    token
}

pub fn hostname(value: &str) -> String {
    let host = value.trim().to_lowercase();
    if host.is_empty() {
        return host;
    }
    if let Some(rest) = host.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return rest[..end].to_string();
        }
        return host;
    }
    let first = host.find(':');
    let last = host.rfind(':');
    if first.is_some() && first == last {
        return host[..first.unwrap()].to_string();
    }
    host
}

fn loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "::ffff:127.0.0.1")
}

fn allowed_hosts() -> Vec<String> {
    let mut out: Vec<String> = vec![
        "localhost".into(),
        "127.0.0.1".into(),
        "::1".into(),
        "::ffff:127.0.0.1".into(),
    ];
    let bind = std::env::var("MEMHUB_BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let bind = bind.trim().to_lowercase();
    if !bind.is_empty() && bind != "0.0.0.0" && bind != "::" && bind != "[::]" {
        out.push(hostname(&bind));
    }
    if let Ok(list) = std::env::var("MEMHUB_ALLOWED_HOSTS") {
        for item in list.split(',') {
            let h = hostname(item);
            if !h.is_empty() {
                out.push(h);
            }
        }
    }
    out
}

fn allowed_origins() -> Vec<String> {
    std::env::var("MEMHUB_ALLOWED_ORIGINS")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn header<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn valid_host(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']' | b'_'))
}

pub fn check_host(req: &Request) -> Result<(), (u16, String)> {
    let host = header(req, "Host").unwrap_or("").trim().to_lowercase();
    if !valid_host(&host) || !allowed_hosts().contains(&hostname(&host)) {
        return Err((403, "host not allowed".into()));
    }
    Ok(())
}

fn origin_host(origin: &str) -> Option<String> {
    let rest = origin.split_once("://")?.1;
    let authority = rest.split('/').next()?.trim().to_lowercase();
    if authority.is_empty() {
        None
    } else {
        Some(authority)
    }
}

fn token_from(req: &Request) -> Option<String> {
    if let Some(v) = header(req, "X-MemHub-Token") {
        if let Some(t) = clean_token(v) {
            return Some(t);
        }
    }
    if let Some(v) = header(req, "Authorization") {
        let v = v.trim();
        if v.len() > 7 && v[..7].eq_ignore_ascii_case("Bearer ") {
            return clean_token(&v[7..]);
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn check(req: &Request, token: &str) -> Result<(), (u16, String)> {
    check_host(req)?;
    let host = header(req, "Host").unwrap_or("").trim().to_lowercase();

    if let Some(origin) = header(req, "Origin") {
        let origin = origin.trim().to_lowercase();
        if origin == "null" {
            return Err((403, "origin not allowed".into()));
        }
        let allowed = origin_host(&origin).map(|h| h == host).unwrap_or(false)
            || allowed_origins().contains(&origin);
        if !allowed {
            return Err((403, "origin not allowed".into()));
        }
    }

    if let Some(site) = header(req, "Sec-Fetch-Site") {
        if site.trim().eq_ignore_ascii_case("cross-site") {
            return Err((403, "cross-site request blocked".into()));
        }
    }

    match token_from(req) {
        Some(presented) if constant_time_eq(presented.as_bytes(), token.as_bytes()) => Ok(()),
        _ => Err((401, "missing or invalid token".into())),
    }
}

pub fn inject_token(html: &str, token: &str) -> String {
    let script = format!(
        "<script>window.__MEMHUB_TOKEN__={};(function(){{var t=window.__MEMHUB_TOKEN__;if(!t)return;var f=window.fetch;\
window.fetch=function(input,init){{init=init||{{}};var u=typeof input==='string'?input:(input&&input.url)||'';\
if(u.indexOf('/api/')===0||u.indexOf(location.origin+'/api/')===0){{init.headers=new Headers(init.headers||{{}});\
init.headers.set('X-MemHub-Token',t);}}return f.call(this,input,init);}};}})();</script>",
        serde_json::to_string(token).unwrap_or_else(|_| "\"\"".into())
    );
    let lower = html.to_ascii_lowercase();
    if let Some(pos) = lower.find("<head") {
        if let Some(end) = lower[pos..].find('>') {
            let at = pos + end + 1;
            let mut out = String::with_capacity(html.len() + script.len());
            out.push_str(&html[..at]);
            out.push_str(&script);
            out.push_str(&html[at..]);
            return out;
        }
    }
    format!("{}{}", script, html)
}

pub fn loopback_host(host: &str) -> bool {
    loopback(&hostname(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_strips_port_and_brackets() {
        assert_eq!(hostname("127.0.0.1:4777"), "127.0.0.1");
        assert_eq!(hostname("LOCALHOST:80"), "localhost");
        assert_eq!(hostname("[::1]:4777"), "::1");
        assert_eq!(hostname("example.com"), "example.com");
    }

    #[test]
    fn origin_host_extracts_authority() {
        assert_eq!(origin_host("http://127.0.0.1:4777").as_deref(), Some("127.0.0.1:4777"));
        assert_eq!(origin_host("https://evil.example/x").as_deref(), Some("evil.example"));
        assert_eq!(origin_host("null"), None);
    }

    #[test]
    fn token_roundtrip_and_injection() {
        let dir = std::env::temp_dir().join(format!("memhub-auth-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let token = ensure_token(&dir);
        assert!(token.len() >= 32);
        assert_eq!(read_token(&dir).as_deref(), Some(token.as_str()));
        let html = "<html><head><title>x</title></head><body></body></html>";
        let out = inject_token(html, &token);
        assert!(out.contains(&token));
        assert!(out.find("<head>").unwrap() < out.find(&token).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
