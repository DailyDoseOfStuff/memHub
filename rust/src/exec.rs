// Terminal wrapper execution with shell auto-detection, deterministic output
// compaction, bounded raw log fallback, and global token ledger recording.

use crate::compact::{compact, CompactOptions, CompactResult, CompactStats};
use crate::model::now_ms;
use crate::tokens;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

const MAX_RAW_LOGS: usize = 100;
static LOG_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct ExecRequest {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub shell: Option<String>,
    pub max_tokens: usize,
    pub session: Option<String>,
    pub agent: Option<String>,
    pub graph: Option<String>,
    pub save_raw: bool,
}

impl Default for ExecRequest {
    fn default() -> Self {
        ExecRequest {
            command: String::new(),
            cwd: None,
            shell: None,
            max_tokens: 1500,
            session: None,
            agent: None,
            graph: None,
            save_raw: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecResponse {
    pub command: String,
    #[serde(rename = "exitCode")]
    pub exit_code: i32,
    #[serde(rename = "durationMs")]
    pub duration_ms: u64,
    pub output: String,
    #[serde(rename = "rawLogPath", skip_serializing_if = "Option::is_none")]
    pub raw_log_path: Option<String>,
    pub stats: CompactStats,
}

impl ExecResponse {
    /// Agent-facing view: only the input command and the compacted output,
    /// plus the exit code and raw log line when they matter.
    pub fn transcript(&self) -> String {
        let mut out = format!("$ {}", self.command);
        let body = self.output.trim_end_matches(['\r', '\n']);
        if !body.is_empty() {
            out.push('\n');
            out.push_str(body);
        }
        if self.exit_code != 0 {
            out.push_str(&format!("\n[exit {}]", self.exit_code));
        }
        if let Some(p) = &self.raw_log_path {
            if !p.is_empty() && !self.output.contains(p.as_str()) {
                out.push_str(&format!("\n[raw log: {}]", p));
            }
        }
        out
    }
}

#[cfg(windows)]
fn looks_like_powershell(command: &str) -> bool {
    let trimmed = command.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    const PS_PREFIXES: &[&str] = &[
        "get-",
        "set-",
        "invoke-",
        "select-",
        "where-",
        "foreach-",
        "new-",
        "remove-",
        "test-",
        "out-",
        "format-",
        "convertto-",
        "convertfrom-",
        "$",
    ];
    if PS_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    const PS_PIPE_TOKENS: &[&str] = &[
        "| select-",
        "| where-",
        "| foreach-",
        "| format-",
        "| out-",
        "| sort-",
        "| measure-",
        "| convertto-",
        "| convertfrom-",
        "| select ",
        "| where ",
        "| % ",
        "| ? ",
    ];
    PS_PIPE_TOKENS.iter().any(|t| lower.contains(t))
}

#[cfg(windows)]
fn cmd_exec(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("cmd");
    // /S /C "..." preserves inner quotes verbatim instead of MSVC \" escaping.
    c.raw_arg("/S");
    c.raw_arg("/C");
    c.raw_arg(format!("\"{}\"", command));
    c
}

#[cfg(windows)]
fn build_shell_command(command: &str, shell: Option<&str>) -> Result<Command, String> {
    let mode = shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "auto".to_string());

    let cmd = match mode.as_str() {
        "cmd" => cmd_exec(command),
        "pwsh" => {
            let mut c = Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        "powershell" => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        "bash" | "sh" => {
            let mut c = Command::new(&mode);
            c.args(["-c", command]);
            c
        }
        "auto" => {
            if looks_like_powershell(command) {
                let mut c = Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c
            } else {
                cmd_exec(command)
            }
        }
        other => return Err(format!("unsupported shell: {}", other)),
    };
    Ok(cmd)
}

#[cfg(not(windows))]
fn build_shell_command(command: &str, shell: Option<&str>) -> Result<Command, String> {
    let mode = shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "auto".to_string());

    let cmd = match mode.as_str() {
        "bash" | "zsh" | "sh" => {
            let mut c = Command::new(&mode);
            c.args(["-c", command]);
            c
        }
        "pwsh" => {
            let mut c = Command::new("pwsh");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        "auto" => {
            let mut c = Command::new("sh");
            c.args(["-c", command]);
            c
        }
        other => return Err(format!("unsupported shell: {}", other)),
    };
    Ok(cmd)
}

fn combine_streams(stdout: &[u8], stderr: &[u8]) -> String {
    let out_s = String::from_utf8_lossy(stdout);
    let err_s = String::from_utf8_lossy(stderr);
    let has_out = !out_s.trim().is_empty();
    let has_err = !err_s.trim().is_empty();

    if has_out && has_err {
        format!(
            "{}\n[stderr]\n{}",
            out_s.trim_end_matches(['\r', '\n']),
            err_s
        )
    } else if !out_s.is_empty() && (has_out || !has_err) {
        out_s.into_owned()
    } else {
        err_s.into_owned()
    }
}

fn write_raw_log_and_prune(data_dir: &Path, raw: &str) -> Result<String, String> {
    let logs_dir = data_dir.join("logs");
    fs::create_dir_all(&logs_dir)
        .map_err(|e| format!("failed to create log dir {}: {}", logs_dir.display(), e))?;

    let seq = LOG_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!("exec-{}-{}-{}.log", now_ms(), std::process::id(), seq);
    let log_path = logs_dir.join(name);
    fs::write(&log_path, raw.as_bytes())
        .map_err(|e| format!("failed to write raw log {}: {}", log_path.display(), e))?;

    prune_old_logs(&logs_dir, MAX_RAW_LOGS);
    Ok(log_path.to_string_lossy().to_string())
}

fn prune_old_logs(logs_dir: &Path, max_files: usize) {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((mtime, p));
    }
    if files.len() <= max_files {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let to_remove = files.len() - max_files;
    for (_, path) in files.into_iter().take(to_remove) {
        let _ = fs::remove_file(path);
    }
}

/// Execute a shell command, compact its combined output, persist raw logs when
/// failures or large compactions occur, and record terminal token savings.
pub fn exec_command(data_dir: &Path, req: &ExecRequest) -> Result<ExecResponse, String> {
    if req.command.trim().is_empty() {
        return Err("command is required".to_string());
    }

    let mut cmd = build_shell_command(&req.command, req.shell.as_deref())?;
    if let Some(ref cwd) = req.cwd {
        cmd.current_dir(cwd);
    }

    let started = Instant::now();
    let output = cmd
        .output()
        .map_err(|e| format!("failed to spawn command '{}': {}", req.command, e))?;
    let duration_ms = started.elapsed().as_millis() as u64;
    let exit_code = output
        .status
        .code()
        .unwrap_or(if output.status.success() { 0 } else { 1 });

    let raw_combined = combine_streams(&output.stdout, &output.stderr);

    let mut result: CompactResult = compact(
        &raw_combined,
        &CompactOptions {
            command: Some(req.command.clone()),
            exit_code: Some(exit_code),
            max_tokens: req.max_tokens,
            raw_log_path: None,
        },
    );

    let need_raw = exit_code != 0
        || (req.save_raw
            && (result.stats.truncated
                || (result.stats.raw_tokens > result.stats.used_tokens.saturating_mul(2)
                    && result.stats.raw_tokens > 500)));

    let raw_log_path = if need_raw {
        let path = write_raw_log_and_prune(data_dir, &raw_combined)?;
        if result.stats.truncated {
            result = compact(
                &raw_combined,
                &CompactOptions {
                    command: Some(req.command.clone()),
                    exit_code: Some(exit_code),
                    max_tokens: req.max_tokens,
                    raw_log_path: Some(path.clone()),
                },
            );
        }
        Some(path)
    } else {
        None
    };

    tokens::record_global(
        data_dir,
        "terminal",
        req.graph.as_deref(),
        req.session.as_deref(),
        req.agent.as_deref(),
        result.stats.raw_tokens,
        result.stats.used_tokens,
        result.stats.saved_tokens,
    )?;

    Ok(ExecResponse {
        command: req.command.clone(),
        exit_code,
        duration_ms,
        output: result.output,
        raw_log_path,
        stats: result.stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "memhub-exec-{}-{}-{}-{}",
            tag,
            std::process::id(),
            n,
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn transcript_is_input_plus_compacted_output() {
        let ok = ExecResponse {
            command: "cargo test".into(),
            exit_code: 0,
            duration_ms: 5,
            output: "[2 passed tests omitted]\nerror[E0308]: mismatched types\n".into(),
            raw_log_path: None,
            stats: CompactStats::default(),
        };
        assert_eq!(
            ok.transcript(),
            "$ cargo test\n[2 passed tests omitted]\nerror[E0308]: mismatched types"
        );
        let plain = ExecResponse { command: "true".into(), output: String::new(), ..ok.clone() };
        assert_eq!(plain.transcript(), "$ true");
        let fail = ExecResponse {
            command: "cargo test".into(),
            exit_code: 101,
            output: "error: boom".into(),
            raw_log_path: Some("/tmp/x.log".into()),
            ..ok.clone()
        };
        assert_eq!(
            fail.transcript(),
            "$ cargo test\nerror: boom\n[exit 101]\n[raw log: /tmp/x.log]"
        );
        let named = ExecResponse {
            output: "error: boom\n[raw log: /tmp/x.log]".into(),
            ..fail
        };
        assert_eq!(
            named.transcript(),
            "$ cargo test\nerror: boom\n[raw log: /tmp/x.log]\n[exit 101]"
        );
    }

    #[test]
    fn combine_streams_formats_stdout_and_stderr() {
        assert_eq!(combine_streams(b"ok\n", b""), "ok\n");
        assert_eq!(combine_streams(b"", b"err\n"), "err\n");
        assert_eq!(combine_streams(b"out\n", b"err\n"), "out\n[stderr]\nerr\n");
    }

    #[test]
    fn exec_command_success_and_ledger_recording() {
        let dir = temp_dir("ok");
        let resp = exec_command(
            &dir,
            &ExecRequest {
                command: "echo hello-memhub".into(),
                session: Some("exec-sess".into()),
                agent: Some("tester".into()),
                graph: Some("demo".into()),
                ..Default::default()
            },
        )
        .expect("exec ok");
        assert_eq!(resp.exit_code, 0);
        assert!(resp.output.contains("hello-memhub"));
        assert!(resp.raw_log_path.is_none());

        let ledger = tokens::load_global(&dir);
        assert_eq!(ledger.all.calls, 1);
        assert_eq!(ledger.by_source["terminal"].calls, 1);
        assert_eq!(ledger.by_graph["demo"].calls, 1);
        assert_eq!(ledger.sessions["exec-sess"].agent.as_deref(), Some("tester"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exec_command_nonzero_writes_raw_log_and_prunes_above_100() {
        let dir = temp_dir("fail");
        let logs_dir = dir.join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        for i in 0..105 {
            fs::write(logs_dir.join(format!("exec-old-{:03}.log", i)), b"old").unwrap();
        }

        let cmd = if cfg!(windows) {
            "echo boom 1>&2 & exit /b 7"
        } else {
            "echo boom >&2; exit 7"
        };
        let resp = exec_command(
            &dir,
            &ExecRequest {
                command: cmd.into(),
                ..Default::default()
            },
        )
        .expect("exec failing cmd");
        assert_eq!(resp.exit_code, 7);
        assert!(resp.output.contains("boom"));
        let raw_path = resp.raw_log_path.expect("raw log created on failure");
        assert!(Path::new(&raw_path).is_file());

        let remaining = fs::read_dir(&logs_dir).unwrap().count();
        assert_eq!(remaining, MAX_RAW_LOGS);
        let _ = fs::remove_dir_all(&dir);
    }
}
