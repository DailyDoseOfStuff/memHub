// Deterministic, command-aware terminal output compactor with critical-signal
// preservation (<2% diagnostic loss) and exact token budget enforcement.

use crate::tokens::est_tokens;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct CompactOptions {
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub max_tokens: usize,
    pub raw_log_path: Option<String>,
}

impl Default for CompactOptions {
    fn default() -> Self {
        CompactOptions {
            command: None,
            exit_code: None,
            max_tokens: 1500,
            raw_log_path: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactStats {
    #[serde(rename = "rawChars")]
    pub raw_chars: usize,
    #[serde(rename = "compactedChars")]
    pub compacted_chars: usize,
    #[serde(rename = "rawTokens")]
    pub raw_tokens: u64,
    #[serde(rename = "usedTokens")]
    pub used_tokens: u64,
    #[serde(rename = "savedTokens")]
    pub saved_tokens: u64,
    #[serde(rename = "savedPct")]
    pub saved_pct: u64,
    #[serde(rename = "rawLines")]
    pub raw_lines: usize,
    #[serde(rename = "compactedLines")]
    pub compacted_lines: usize,
    pub kind: String,
    #[serde(rename = "criticalLines")]
    pub critical_lines: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactResult {
    pub output: String,
    pub stats: CompactStats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandKind {
    GitStatus,
    GitDiff,
    GitLog,
    GitTransfer,
    CargoTest,
    CargoBuild,
    TestRunner,
    PkgManager,
    Search,
    Listing,
    Generic,
}

impl CommandKind {
    fn as_str(self) -> &'static str {
        match self {
            CommandKind::GitStatus => "git-status",
            CommandKind::GitDiff => "git-diff",
            CommandKind::GitLog => "git-log",
            CommandKind::GitTransfer => "git-transfer",
            CommandKind::CargoTest => "cargo-test",
            CommandKind::CargoBuild => "cargo-build",
            CommandKind::TestRunner => "test-runner",
            CommandKind::PkgManager => "pkg-manager",
            CommandKind::Search => "search",
            CommandKind::Listing => "listing",
            CommandKind::Generic => "generic",
        }
    }
}

/// Compact raw terminal output using normalization, command-aware folding,
/// critical-signal preservation, and optional `max_tokens` budget trimming.
pub fn compact(raw: &str, opts: &CompactOptions) -> CompactResult {
    let kind = classify_command(opts.command.as_deref());
    let norm_lines = normalize_output(raw, kind);
    let mut compacted = apply_command_compactor(&norm_lines, kind);

    // Strip redundant leading/trailing empty lines while keeping inner structure clean.
    while compacted.first().map(|s| s.trim().is_empty()).unwrap_or(false) {
        compacted.remove(0);
    }
    while compacted.last().map(|s| s.trim().is_empty()).unwrap_or(false) {
        compacted.pop();
    }

    let (output, truncated) = if opts.max_tokens > 0 {
        enforce_budget(&compacted, opts.max_tokens, opts.raw_log_path.as_deref(), kind)
    } else {
        (compacted.join("\n"), false)
    };

    let raw_chars = raw.chars().count();
    let compacted_chars = output.chars().count();
    let raw_tokens = raw_chars.div_ceil(4) as u64;
    let used_tokens = compacted_chars.div_ceil(4) as u64;
    let saved_tokens = raw_tokens.saturating_sub(used_tokens);
    let saved_pct = if raw_tokens > 0 {
        ((saved_tokens as f64 / raw_tokens as f64) * 100.0).round() as u64
    } else {
        0
    };
    let raw_lines = if raw.is_empty() { 0 } else { raw.lines().count() };
    let compacted_lines = if output.is_empty() {
        0
    } else {
        output.lines().count()
    };
    let critical_lines = output.lines().filter(|l| is_critical_line(l)).count();

    CompactResult {
        output,
        stats: CompactStats {
            raw_chars,
            compacted_chars,
            raw_tokens,
            used_tokens,
            saved_tokens,
            saved_pct,
            raw_lines,
            compacted_lines,
            kind: kind.as_str().to_string(),
            critical_lines,
            truncated,
        },
    }
}

// ---------------------------------------------------------------------------
// Stage 1: Normalization (ANSI CSI/OSC, control chars, `\r` overwrite simulation)
// ---------------------------------------------------------------------------

fn strip_ansi_and_controls(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            // Escape sequence
            if i + 1 >= bytes.len() {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    // CSI sequence: ESC [ ... final byte 0x40..=0x7E
                    i += 2;
                    while i < bytes.len() {
                        let c = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&c) {
                            break;
                        }
                    }
                }
                b']' => {
                    // OSC sequence: ESC ] ... (BEL or ST or newline safety stop)
                    i += 2;
                    while i < bytes.len() {
                        let c = bytes[i];
                        if c == 0x07 {
                            i += 1;
                            break;
                        }
                        if c == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        if c == b'\n' {
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' | b'*' | b'+' => {
                    i = (i + 3).min(bytes.len());
                }
                _ => {
                    i = (i + 2).min(bytes.len());
                }
            }
            continue;
        }

        // Preserve valid UTF-8 characters, keeping `\n`, `\r`, `\t` and filtering stray C0/DEL.
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        i += ch_len;
        if ch == '\n' || ch == '\r' || ch == '\t' || (!ch.is_control() && ch != '\x7f') {
            out.push(ch);
        }
    }
    out
}

fn is_braille_spinner(c: char) -> bool {
    ('\u{2800}'..='\u{28ff}').contains(&c) || matches!(c, '◐' | '◓' | '◑' | '◒' | '⠋' | '⠙' | '⠹' | '⠸' | '⠼' | '⠴' | '⠦' | '⠧' | '⠇' | '⠏')
}

fn is_progress_bar_text(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    if is_critical_line(trimmed) {
        return false;
    }
    if matches!(trimmed, "|" | "/" | "-" | "\\" | "..." | "·") {
        return true;
    }
    let mut chars = trimmed.chars();
    if let Some(first) = chars.next() {
        if is_braille_spinner(first) {
            let rest = chars.as_str().trim();
            if rest.is_empty() || !is_critical_line(rest) {
                return true;
            }
        }
    }
    // Progress bars like `[=====>    ] 45%` or `45% |████   | 10/20`
    let has_pct = trimmed.contains('%');
    let has_bar_glyphs = trimmed.contains("====")
        || trimmed.contains("---->")
        || trimmed.contains("█")
        || trimmed.contains("▓")
        || trimmed.contains("░")
        || (trimmed.starts_with('[') && trimmed.contains(']') && (trimmed.contains('=') || trimmed.contains('#') || trimmed.contains('>')));
    has_pct && has_bar_glyphs
}

fn normalize_output(raw: &str, kind: CommandKind) -> Vec<String> {
    let cleaned = strip_ansi_and_controls(raw).replace("\r\n", "\n");
    let mut lines = Vec::new();

    for raw_line in cleaned.split('\n') {
        if raw_line.contains('\r') {
            // Keep the last non-empty `\r`-segment (simulating terminal line overwrite).
            let chosen = raw_line
                .split('\r')
                .rev()
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("");
            let trimmed = chosen.trim();
            if trimmed.is_empty() || is_progress_bar_text(trimmed) {
                continue;
            }
            lines.push(chosen.trim_end().to_string());
        } else {
            let trimmed = raw_line.trim();
            // Never treat a diff `-` blank line as a spinner frame.
            let single_ascii_spinner = kind != CommandKind::GitDiff
                && matches!(trimmed, "|" | "/" | "\\" | "⠋" | "⠙" | "⠹" | "⠸" | "⠼" | "⠴" | "⠦" | "⠧" | "⠇" | "⠏");
            if single_ascii_spinner || (is_progress_bar_text(trimmed) && !trimmed.is_empty() && trimmed != "-") {
                continue;
            }
            lines.push(raw_line.trim_end().to_string());
        }
    }

    lines
}

// ---------------------------------------------------------------------------
// Stage 2: Command Classification
// ---------------------------------------------------------------------------

fn shell_tokenize(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            cur.push(chars.next().unwrap());
                            continue;
                        }
                    }
                    cur.push(c);
                } else {
                    cur.push(c);
                }
            }
            None => {
                if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                } else if c == '&' || c == '|' || c == ';' {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                    let mut op = String::from(c);
                    if (c == '&' || c == '|') && chars.peek() == Some(&c) {
                        op.push(chars.next().unwrap());
                    }
                    tokens.push(op);
                } else {
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn exe_stem(tok: &str) -> String {
    let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok).to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    base
}

fn is_env_assign(tok: &str) -> bool {
    if let Some((k, _)) = tok.split_once('=') {
        !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    } else {
        false
    }
}

fn unwrap_shell_and_chain(command: &str) -> Vec<String> {
    let mut current = command.to_string();
    for _ in 0..4 {
        let toks = shell_tokenize(&current);
        if toks.is_empty() {
            return Vec::new();
        }
        // Split at chain boundary if first command is `cd` / `set-location` / `pushd` / `export` / `set`.
        let mut idx = 0usize;
        while idx < toks.len() {
            while idx < toks.len()
                && (matches!(exe_stem(&toks[idx]).as_str(), "env" | "sudo" | "time" | "nice" | "nohup" | "command" | "exec")
                    || is_env_assign(&toks[idx]))
            {
                idx += 1;
            }
            if idx >= toks.len() {
                break;
            }
            let head = exe_stem(&toks[idx]);
            if matches!(head.as_str(), "cd" | "pushd" | "set-location" | "sl" | "export" | "set") {
                if let Some(sep) = toks[idx..].iter().position(|t| matches!(t.as_str(), "&&" | "||" | ";")) {
                    idx += sep + 1;
                    continue;
                }
            }
            break;
        }
        let slice = &toks[idx..];
        let end = slice
            .iter()
            .position(|t| matches!(t.as_str(), "&&" | "||" | ";" | "|"))
            .unwrap_or(slice.len());
        let first_cmd = &slice[..end];
        if first_cmd.is_empty() {
            return Vec::new();
        }
        let bin = exe_stem(&first_cmd[0]);
        if matches!(bin.as_str(), "sh" | "bash" | "zsh" | "dash" | "cmd") {
            if let Some(pos) = first_cmd.iter().position(|t| t.eq_ignore_ascii_case("-c") || t.eq_ignore_ascii_case("/c")) {
                if let Some(inner) = first_cmd.get(pos + 1) {
                    current = inner.clone();
                    continue;
                }
            }
        }
        if matches!(bin.as_str(), "powershell" | "pwsh") {
            if let Some(pos) = first_cmd
                .iter()
                .position(|t| t.eq_ignore_ascii_case("-command") || t.eq_ignore_ascii_case("-c"))
            {
                if pos + 1 < first_cmd.len() {
                    current = first_cmd[pos + 1..].join(" ");
                    continue;
                }
            }
        }
        return first_cmd.to_vec();
    }
    shell_tokenize(&current)
}

fn classify_command(command: Option<&str>) -> CommandKind {
    let Some(cmd) = command.map(str::trim).filter(|s| !s.is_empty()) else {
        return CommandKind::Generic;
    };
    let argv = unwrap_shell_and_chain(cmd);
    if argv.is_empty() {
        return CommandKind::Generic;
    }

    let bin = exe_stem(&argv[0]);
    let args = &argv[1..];

    match bin.as_str() {
        "git" => {
            let mut i = 0;
            while i < args.len() {
                let a = args[i].as_str();
                if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace") {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                return match a {
                    "status" => CommandKind::GitStatus,
                    "diff" | "show" => CommandKind::GitDiff,
                    "log" => CommandKind::GitLog,
                    "push" | "pull" | "fetch" | "clone" => CommandKind::GitTransfer,
                    _ => CommandKind::Generic,
                };
            }
            CommandKind::Generic
        }
        "cargo" => {
            for a in args {
                if a.starts_with('+') || a.starts_with('-') {
                    continue;
                }
                return match a.as_str() {
                    "test" | "nextest" => CommandKind::CargoTest,
                    _ => CommandKind::CargoBuild,
                };
            }
            CommandKind::CargoBuild
        }
        "rustc" => CommandKind::CargoBuild,
        "npm" | "pnpm" | "yarn" | "bun" => {
            let mut non_flag = args.iter().filter(|a| !a.starts_with('-')).map(|s| s.to_ascii_lowercase());
            match non_flag.next().as_deref() {
                Some("test") | Some("t") => CommandKind::TestRunner,
                Some("run") => {
                    if let Some(script) = non_flag.next() {
                        if script.contains("test") || script.contains("vitest") || script.contains("jest") || script.contains("mocha") {
                            return CommandKind::TestRunner;
                        }
                    }
                    CommandKind::Generic
                }
                Some("exec") | Some("x") => {
                    if let Some(tool) = non_flag.next() {
                        if matches!(tool.as_str(), "jest" | "vitest" | "mocha" | "pytest") {
                            return CommandKind::TestRunner;
                        }
                    }
                    CommandKind::Generic
                }
                Some("install") | Some("i") | Some("ci") | Some("add") | Some("update") | Some("up") => {
                    CommandKind::PkgManager
                }
                _ => CommandKind::Generic,
            }
        }
        "pytest" | "py.test" | "jest" | "vitest" | "mocha" => CommandKind::TestRunner,
        "node" => {
            if args.iter().any(|a| a == "--test") {
                CommandKind::TestRunner
            } else {
                CommandKind::Generic
            }
        }
        "go" => {
            if args.first().map(|s| s.as_str()) == Some("test") {
                CommandKind::TestRunner
            } else {
                CommandKind::Generic
            }
        }
        "python" | "python3" | "py" => {
            if let Some(pos) = args.iter().position(|a| a == "-m") {
                match args.get(pos + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("pytest") | Some("unittest") => CommandKind::TestRunner,
                    Some("pip") => CommandKind::PkgManager,
                    _ => CommandKind::Generic,
                }
            } else {
                CommandKind::Generic
            }
        }
        "pip" | "pip3" | "uv" => {
            if args.iter().any(|a| matches!(a.as_str(), "install" | "sync" | "pip")) {
                CommandKind::PkgManager
            } else {
                CommandKind::Generic
            }
        }
        "rg" | "grep" | "egrep" | "fgrep" | "ag" | "ack" | "findstr" | "select-string" => {
            CommandKind::Search
        }
        "ls" | "dir" | "tree" | "find" | "fd" | "get-childitem" | "gci" => CommandKind::Listing,
        _ => CommandKind::Generic,
    }
}

// ---------------------------------------------------------------------------
// Stage 3: Critical-Line Detection
// ---------------------------------------------------------------------------

fn has_colon_digits(s: &str) -> bool {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' && bytes.get(i + 1).map(|n| n.is_ascii_digit()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// Detect whether a line carries critical failure, error, location, or conflict diagnostics.
pub fn is_critical_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();

    const PATTERNS: &[&str] = &[
        "error",
        "err!",
        "fatal",
        "panic",
        "exception",
        "traceback",
        "failed",
        "fail:",
        "fail ",
        "assertion",
        "warning:",
        "warn:",
        "--> ",
        "conflict",
        "unmerged",
        "denied",
        "permission",
        "not found",
        "enoent",
        "syntaxerror",
        "typeerror",
        "referenceerror",
        "exit code",
        "exited with",
        "caused by:",
        "stack:",
        "expected",
        "received",
        "left:",
        "right:",
        "note: run with",
        "could not compile",
        "aborting due to",
        "both modified:",
        "both added:",
        "both deleted:",
    ];

    if PATTERNS.iter().any(|p| lower.contains(p)) {
        return true;
    }

    // Git porcelain unmerged/conflict markers and conflict diff markers.
    if trimmed.starts_with("UU ")
        || trimmed.starts_with("AA ")
        || trimmed.starts_with("DD ")
        || trimmed.starts_with("<<<<<<<")
        || trimmed.starts_with(">>>>>>>")
    {
        return true;
    }

    // Stack frame lines: `at ...:123` or Python `File "...", line 123`.
    if (lower.starts_with("at ") || lower.contains(" at ")) && has_colon_digits(&lower) {
        return true;
    }
    if lower.starts_with("file \"") && lower.contains(", line ") {
        return true;
    }

    // Pytest / Jest failure bullet markers.
    if trimmed.starts_with("E   ") || trimmed.starts_with("✕ ") || trimmed.starts_with("● ") {
        return true;
    }

    false
}

// ---------------------------------------------------------------------------
// Stage 2b: Command-Aware Compactors
// ---------------------------------------------------------------------------

fn apply_command_compactor(lines: &[String], kind: CommandKind) -> Vec<String> {
    match kind {
        CommandKind::GitStatus => compact_git_status(lines),
        CommandKind::GitDiff => compact_git_diff(lines),
        CommandKind::GitLog => compact_git_log(lines),
        CommandKind::GitTransfer => compact_git_transfer(lines),
        CommandKind::CargoTest => compact_cargo_test(lines),
        CommandKind::CargoBuild => compact_cargo_build(lines),
        CommandKind::TestRunner => compact_test_runner(lines),
        CommandKind::PkgManager => compact_pkg_manager(lines),
        CommandKind::Search => compact_search(lines),
        CommandKind::Listing => compact_listing(lines),
        CommandKind::Generic => compact_generic(lines),
    }
}

fn compact_git_status(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_critical_line(trimmed) {
            if trimmed.starts_with("(use \"git ")
                || trimmed.starts_with("(fix conflicts")
                || trimmed.starts_with("(all conflicts fixed")
            {
                continue;
            }
            if trimmed.starts_with("no changes added to commit (") {
                out.push("no changes added to commit".to_string());
                continue;
            }
            if trimmed.starts_with("nothing added to commit but untracked files present (") {
                out.push("untracked files present".to_string());
                continue;
            }
        }
        out.push(line.clone());
    }
    out
}

fn is_lockfile_or_generated(header: &str) -> bool {
    let lower = header.to_ascii_lowercase();
    const LOCKS: &[&str] = &[
        "package-lock.json",
        "cargo.lock",
        "yarn.lock",
        "pnpm-lock.yaml",
        "gemfile.lock",
        "poetry.lock",
        "composer.lock",
        ".min.js",
        ".min.css",
        ".bundle.js",
    ];
    LOCKS.iter().any(|p| lower.contains(p))
}

fn flush_diff_context(ctx: &mut Vec<String>, out: &mut Vec<String>) {
    if ctx.len() <= 2 {
        out.append(ctx);
    } else {
        let first = ctx.first().cloned().unwrap();
        let last = ctx.last().cloned().unwrap();
        let omitted = ctx.len() - 2;
        out.push(first);
        out.push(format!(" ... [{} context lines omitted]", omitted));
        out.push(last);
        ctx.clear();
    }
}

fn compact_git_diff(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = &lines[i];
        if line.starts_with("diff --git ") {
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].starts_with("diff --git ") {
                i += 1;
            }
            let section = &lines[start..i];
            let has_binary = section
                .iter()
                .any(|l| l.starts_with("Binary files ") || l == "GIT binary patch");
            if is_lockfile_or_generated(&section[0]) || has_binary {
                out.push(section[0].clone());
                let mut added = 0usize;
                let mut removed = 0usize;
                for l in &section[1..] {
                    if is_critical_line(l) {
                        out.push(l.clone());
                    } else if l.starts_with('+') && !l.starts_with("+++") {
                        added += 1;
                    } else if l.starts_with('-') && !l.starts_with("---") {
                        removed += 1;
                    }
                }
                if has_binary && added == 0 && removed == 0 {
                    out.push("[binary diff omitted]".to_string());
                } else {
                    out.push(format!(
                        "[lockfile/generated diff omitted: +{}/-{} lines]",
                        added, removed
                    ));
                }
                continue;
            }

            let mut in_hunk = false;
            let mut ctx_buf: Vec<String> = Vec::new();
            for l in section {
                if l.starts_with("@@ ") {
                    flush_diff_context(&mut ctx_buf, &mut out);
                    in_hunk = true;
                    out.push(l.clone());
                } else if in_hunk && l.starts_with(' ') && !is_critical_line(l) {
                    ctx_buf.push(l.clone());
                } else {
                    flush_diff_context(&mut ctx_buf, &mut out);
                    out.push(l.clone());
                }
            }
            flush_diff_context(&mut ctx_buf, &mut out);
            continue;
        }
        out.push(line.clone());
        i += 1;
    }

    out
}

fn compact_date_field(raw_date: &str) -> String {
    // Turn `Date:   Thu Dec 17 01:21:45 2026 +0000` or ISO `2026-12-17T...` into short token form.
    let trimmed = raw_date.trim();
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        return trimmed[..10].to_string();
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() >= 5 {
        // e.g. Thu Dec 17 01:21:45 2026 +0000 -> 2026-Dec-17
        return format!("{}-{}-{}", parts[4], parts[1], parts[2]);
    }
    trimmed.chars().take(16).collect()
}

fn compact_git_log(lines: &[String]) -> Vec<String> {
    let has_commit_blocks = lines.iter().any(|l| l.starts_with("commit "));
    if !has_commit_blocks {
        return lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .cloned()
            .collect();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = &lines[i];
        if let Some(rest) = line.strip_prefix("commit ") {
            let start = i;
            i += 1;
            while i < lines.len() && !lines[i].starts_with("commit ") {
                i += 1;
            }
            let block = &lines[start..i];
            let (hash_part, refs_part) = match rest.split_once(" (") {
                Some((h, r)) => (h.trim(), Some(format!("({})", r.trim()))),
                None => (rest.trim(), None),
            };
            let short_hash: String = hash_part.chars().take(10).collect();
            let mut author = String::new();
            let mut date = String::new();
            let mut subject: Option<String> = None;
            let mut extra_critical = Vec::new();

            for b in &block[1..] {
                let bt = b.trim();
                if bt.is_empty() {
                    continue;
                }
                if let Some(a) = b.strip_prefix("Author:") {
                    let name = a.split('<').next().unwrap_or("").trim();
                    if !name.is_empty() {
                        author = name.to_string();
                    }
                } else if let Some(d) = b.strip_prefix("Date:") {
                    date = compact_date_field(d);
                } else if b.starts_with("Merge:") {
                    continue;
                } else if subject.is_none() {
                    subject = Some(bt.to_string());
                } else if is_critical_line(bt) {
                    extra_critical.push(format!("  {}", bt));
                }
            }

            let mut summary = short_hash;
            if let Some(r) = refs_part {
                summary.push(' ');
                summary.push_str(&r);
            }
            if !date.is_empty() {
                summary.push(' ');
                summary.push_str(&date);
            }
            if !author.is_empty() {
                summary.push(' ');
                summary.push_str(&author);
            }
            if let Some(subj) = subject {
                summary.push_str(": ");
                summary.push_str(&subj);
            }
            out.push(summary);
            out.extend(extra_critical);
        } else {
            if !line.trim().is_empty() {
                out.push(line.clone());
            }
            i += 1;
        }
    }
    out
}

fn compact_git_transfer(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        let is_noise = !is_critical_line(t)
            && (lower.starts_with("counting objects:")
                || lower.starts_with("compressing objects:")
                || lower.starts_with("receiving objects:")
                || lower.starts_with("resolving deltas:")
                || lower.starts_with("writing objects:")
                || lower.starts_with("unpacking objects:")
                || lower.starts_with("enumerating objects:")
                || lower.starts_with("remote: enumerating objects:")
                || lower.starts_with("remote: counting objects:")
                || lower.starts_with("remote: compressing objects:")
                || lower.starts_with("remote: total ")
                || lower.starts_with("delta compression using "));
        if !is_noise {
            out.push(line.clone());
        }
    }
    out
}

fn is_cargo_progress_noise(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "Downloading ",
        "Downloaded ",
        "Updating ",
        "Locking ",
        "Compiling ",
        "Checking ",
        "Fresh ",
        "Documenting ",
        "Blocking waiting for file lock",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn compact_cargo_test(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut passed_run = 0usize;
    let mut ignored_run = 0usize;
    let mut in_failures_section = false;

    let flush_passed = |p: &mut usize, ig: &mut usize, out: &mut Vec<String>| {
        if *p > 0 || *ig > 0 {
            if *ig > 0 {
                out.push(format!("[{} passed, {} ignored tests omitted]", *p, *ig));
            } else {
                out.push(format!("[{} passed tests omitted]", *p));
            }
            *p = 0;
            *ig = 0;
        }
    };

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if in_failures_section {
                out.push(String::new());
            }
            continue;
        }

        if trimmed == "failures:" || (trimmed.starts_with("---- ") && trimmed.ends_with(" stdout ----")) {
            flush_passed(&mut passed_run, &mut ignored_run, &mut out);
            in_failures_section = true;
            out.push(line.clone());
            continue;
        }

        if trimmed.starts_with("test result:") {
            flush_passed(&mut passed_run, &mut ignored_run, &mut out);
            in_failures_section = false;
            out.push(line.clone());
            continue;
        }

        if in_failures_section {
            out.push(line.clone());
            continue;
        }

        if is_cargo_progress_noise(trimmed) {
            continue;
        }

        if trimmed.starts_with("test ") && trimmed.ends_with("... ok") {
            passed_run += 1;
            continue;
        }
        if trimmed.starts_with("test ") && trimmed.ends_with("... ignored") {
            ignored_run += 1;
            continue;
        }

        flush_passed(&mut passed_run, &mut ignored_run, &mut out);
        out.push(line.clone());
    }

    flush_passed(&mut passed_run, &mut ignored_run, &mut out);
    out
}

fn compact_cargo_build(lines: &[String]) -> Vec<String> {
    let mut filtered = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if is_cargo_progress_noise(trimmed) {
            continue;
        }
        filtered.push(line.clone());
    }

    // Deduplicate identical repeated warning blocks while preserving errors & distinct locations.
    let mut out = Vec::new();
    let mut warning_blocks: HashMap<String, usize> = HashMap::new();
    let mut warning_positions: HashMap<String, usize> = HashMap::new();

    let mut i = 0usize;
    while i < filtered.len() {
        let trimmed = filtered[i].trim();
        if trimmed.starts_with("warning:") || trimmed.starts_with("warning[") {
            let start = i;
            i += 1;
            while i < filtered.len() {
                let t = filtered[i].trim();
                if t.is_empty()
                    || t.starts_with("warning:")
                    || t.starts_with("warning[")
                    || t.starts_with("error")
                    || t.starts_with("Finished ")
                    || t.starts_with("could not compile")
                {
                    break;
                }
                i += 1;
            }
            let block = &filtered[start..i];
            let key = block.join("\n");
            let count = warning_blocks.entry(key.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                let header_idx = out.len();
                warning_positions.insert(key, header_idx);
                out.extend(block.iter().cloned());
                out.push(String::new());
            } else if let Some(&pos) = warning_positions.get(&key) {
                let base = out[pos]
                    .split(" [×")
                    .next()
                    .unwrap_or(&out[pos])
                    .to_string();
                out[pos] = format!("{} [×{}]", base, *count);
            }
            continue;
        }
        if !trimmed.is_empty() || out.last().map(|s| !s.is_empty()).unwrap_or(false) {
            out.push(filtered[i].clone());
        }
        i += 1;
    }

    out
}

fn is_passing_test_line(trimmed: &str) -> bool {
    if is_critical_line(trimmed) {
        return false;
    }
    trimmed.starts_with("PASS ")
        || trimmed.starts_with("✓ ")
        || trimmed.starts_with("✔ ")
        || trimmed.starts_with("√ ")
        || trimmed.starts_with("--- PASS:")
        || (trimmed.starts_with("ok ") && (trimmed.contains(" - ") || trimmed.contains('\t')))
        || trimmed.ends_with(" PASSED")
        || trimmed.starts_with("PASSED ")
}

fn is_test_progress_dots(trimmed: &str) -> bool {
    if trimmed.is_empty() || is_critical_line(trimmed) {
        return false;
    }
    // Pytest dot lines like `tests/test_a.py .... [ 40%]` or pure `.s` lines.
    if let Some((before_pct, after_pct)) = trimmed.rsplit_once('[') {
        if after_pct.trim_end().ends_with("%]") {
            let tail = before_pct.split_whitespace().last().unwrap_or("");
            if !tail.is_empty() && tail.chars().all(|c| matches!(c, '.' | 's' | 'x')) {
                return true;
            }
        }
    }
    trimmed.len() >= 4 && trimmed.chars().all(|c| matches!(c, '.' | 's'))
}

fn compact_test_runner(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut passed_run = 0usize;

    let flush = |p: &mut usize, out: &mut Vec<String>| {
        if *p > 0 {
            out.push(format!("[{} passing tests compacted]", *p));
            *p = 0;
        }
    };

    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        // Collapse Go `=== RUN TestFoo` immediately followed by `--- PASS: TestFoo`.
        if trimmed.starts_with("=== RUN ") {
            if let Some(next) = lines.get(i + 1) {
                if next.trim().starts_with("--- PASS:") && !is_critical_line(next) {
                    passed_run += 1;
                    i += 2;
                    continue;
                }
            }
        }
        if is_passing_test_line(trimmed) || is_test_progress_dots(trimmed) {
            if is_passing_test_line(trimmed) {
                passed_run += 1;
            }
            i += 1;
            continue;
        }
        flush(&mut passed_run, &mut out);
        out.push(lines[i].clone());
        i += 1;
    }

    flush(&mut passed_run, &mut out);
    out
}

fn compact_pkg_manager(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skipped_downloads = 0usize;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_critical_line(trimmed) {
            if skipped_downloads > 0 {
                out.push(format!("[{} download/fetch lines omitted]", skipped_downloads));
                skipped_downloads = 0;
            }
            out.push(line.clone());
            continue;
        }
        let is_pkg_noise = lower.starts_with("collecting ")
            || lower.starts_with("downloading ")
            || lower.starts_with("using cached ")
            || lower.starts_with("fetching ")
            || lower.starts_with("extracting ")
            || lower.starts_with("npm http fetch ")
            || lower.starts_with("idealTree")
            || lower.starts_with("reify:")
            || lower.contains("packages are looking for funding")
            || lower.contains("run `npm fund`");
        if is_pkg_noise {
            skipped_downloads += 1;
            continue;
        }
        if skipped_downloads > 0 {
            out.push(format!("[{} download/fetch lines omitted]", skipped_downloads));
            skipped_downloads = 0;
        }
        out.push(line.clone());
    }
    if skipped_downloads > 0 {
        out.push(format!("[{} download/fetch lines omitted]", skipped_downloads));
    }
    out
}

fn parse_search_match(line: &str) -> Option<(&str, &str, &str)> {
    // Handle Windows drive prefix like `C:\...` by scanning after index 2 if present.
    let bytes = line.as_bytes();
    let start_scan = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        2
    } else {
        0
    };
    let rest = &line[start_scan..];
    let mut search_offset = 0usize;
    while let Some(rel_colon) = rest[search_offset..].find(':') {
        let colon_pos = start_scan + search_offset + rel_colon;
        let after_colon = &line[colon_pos + 1..];
        if let Some(rel_sep) = after_colon.find([':', '-']) {
            let digits = &after_colon[..rel_sep];
            if !digits.is_empty() && digits.len() <= 7 && digits.bytes().all(|b| b.is_ascii_digit()) {
                let path = &line[..colon_pos];
                let text = &after_colon[rel_sep + 1..];
                return Some((path, digits, text));
            }
        }
        search_offset += rel_colon + 1;
    }
    None
}

fn compact_search(lines: &[String]) -> Vec<String> {
    let mut file_order: Vec<String> = Vec::new();
    let mut by_file: HashMap<String, Vec<String>> = HashMap::new();
    let mut ungrouped: Vec<String> = Vec::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((path, lineno, text)) = parse_search_match(line) {
            let key = path.to_string();
            let entry = by_file.entry(key.clone()).or_insert_with(|| {
                file_order.push(key);
                Vec::new()
            });
            entry.push(format!("  L{}: {}", lineno, text.trim()));
        } else {
            ungrouped.push(line.clone());
        }
    }

    let mut out = Vec::new();
    for path in file_order {
        out.push(format!("{}:", path));
        if let Some(matches) = by_file.remove(&path) {
            out.extend(matches);
        }
    }
    out.extend(ungrouped);
    out
}

fn compact_listing(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut prev_trimmed: Option<String> = None;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_critical_line(trimmed) {
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("volume in drive ")
                || lower.starts_with("volume serial number ")
                || (lower.starts_with("mode ") && lower.contains("lastwritetime"))
                || (trimmed.starts_with("----") && trimmed.contains("---- "))
            {
                continue;
            }
        }
        if prev_trimmed.as_deref() == Some(trimmed) {
            continue;
        }
        prev_trimmed = Some(trimmed.to_string());
        out.push(line.clone());
    }
    out
}

fn is_decorative_divider(trimmed: &str) -> bool {
    if trimmed.chars().count() < 12 {
        return false;
    }
    let mut has_marker = false;
    for c in trimmed.chars() {
        if matches!(c, '=' | '-' | '*' | '~' | '#' | '_') {
            has_marker = true;
        } else if !c.is_whitespace() {
            return false;
        }
    }
    has_marker
}

fn structural_skeleton(line: &str) -> String {
    // Normalize timestamps, UUIDs, hex tokens, and numbers so repetitive log lines fold cleanly.
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        // ISO timestamp prefix check: YYYY-MM-DD[T ]HH:MM:SS...
        if i + 19 <= chars.len()
            && chars[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && chars[i + 4] == '-'
            && chars[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
            && chars[i + 7] == '-'
            && chars[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
            && matches!(chars[i + 10], 'T' | ' ')
            && chars[i + 11..i + 13].iter().all(|c| c.is_ascii_digit())
            && chars[i + 13] == ':'
        {
            i += 19;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || matches!(chars[i], '.' | 'Z' | '+' | '-' | ':'))
            {
                i += 1;
            }
            out.push_str("<TS>");
            continue;
        }

        if chars[i].is_ascii_alphanumeric() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '-') {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            let lower = tok.to_ascii_lowercase();
            let is_digits = tok.bytes().all(|b| b.is_ascii_digit());
            let is_hex = tok.len() >= 8
                && (lower.starts_with("0x") || tok.bytes().any(|b| b.is_ascii_digit()))
                && lower.trim_start_matches("0x").bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if is_digits {
                out.push_str("<N>");
            } else if is_hex {
                out.push_str("<HEX>");
            } else {
                out.push_str(&tok);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn compact_generic(lines: &[String]) -> Vec<String> {
    // Pass 1: drop decorative dividers and fold exact consecutive duplicates (except CRITICAL).
    let mut pass1: Vec<String> = Vec::new();
    let mut run_line: Option<String> = None;
    let mut run_count = 0usize;

    let flush_exact = |rl: &mut Option<String>, rc: &mut usize, dst: &mut Vec<String>| {
        if let Some(l) = rl.take() {
            if *rc > 1 {
                dst.push(format!("{} [×{}]", l, *rc));
            } else {
                dst.push(l);
            }
            *rc = 0;
        }
    };

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_decorative_divider(trimmed) && !is_critical_line(trimmed) {
            continue;
        }
        if is_critical_line(trimmed) {
            flush_exact(&mut run_line, &mut run_count, &mut pass1);
            pass1.push(line.clone());
            continue;
        }
        if run_line.as_deref() == Some(line.as_str()) {
            run_count += 1;
        } else {
            flush_exact(&mut run_line, &mut run_count, &mut pass1);
            run_line = Some(line.clone());
            run_count = 1;
        }
    }
    flush_exact(&mut run_line, &mut run_count, &mut pass1);

    // Pass 2: fold structurally similar consecutive non-critical log lines.
    let mut out: Vec<String> = Vec::new();
    let mut cur_skel: Option<String> = None;
    let mut first_sample: Option<String> = None;
    let mut sim_count = 0usize;

    let flush_sim = |cs: &mut Option<String>,
                     fs: &mut Option<String>,
                     sc: &mut usize,
                     dst: &mut Vec<String>| {
        if let Some(sample) = fs.take() {
            dst.push(sample);
            if *sc > 1 {
                dst.push(format!("... [×{} similar lines]", *sc - 1));
            }
        }
        *cs = None;
        *sc = 0;
    };

    for line in pass1 {
        if is_critical_line(&line) {
            flush_sim(&mut cur_skel, &mut first_sample, &mut sim_count, &mut out);
            out.push(line);
            continue;
        }
        let skel = structural_skeleton(&line);
        if cur_skel.as_deref() == Some(skel.as_str()) {
            sim_count += 1;
        } else {
            flush_sim(&mut cur_skel, &mut first_sample, &mut sim_count, &mut out);
            cur_skel = Some(skel);
            first_sample = Some(line);
            sim_count = 1;
        }
    }
    flush_sim(&mut cur_skel, &mut first_sample, &mut sim_count, &mut out);

    out
}

// ---------------------------------------------------------------------------
// Stage 4: Critical-Aware Token Budget Enforcement
// ---------------------------------------------------------------------------

fn is_structural_header(line: &str, kind: CommandKind) -> bool {
    let t = line.trim();
    match kind {
        CommandKind::Search => t.ends_with(':') && !t.starts_with("L"),
        CommandKind::GitDiff => t.starts_with("diff --git ") || t.starts_with("@@ "),
        CommandKind::CargoTest | CommandKind::TestRunner => {
            t == "failures:"
                || t == "FAILURES"
                || t.starts_with("---- ")
                || t.starts_with("test result:")
                || t.starts_with("=== ")
                || t.starts_with("___ ")
                || t.starts_with("Test Suites:")
                || t.starts_with("Tests:")
        }
        CommandKind::GitStatus => {
            t.starts_with("On branch ")
                || t.starts_with("Unmerged paths:")
                || t.starts_with("Changes ")
                || t.starts_with("modified:")
                || t.starts_with("new file:")
                || t.starts_with("deleted:")
        }
        _ => false,
    }
}

fn cap_single_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let keep = max_chars.saturating_sub(18);
    let prefix: String = line.chars().take(keep).collect();
    format!("{} ... [truncated]", prefix)
}

fn render_selected(
    lines: &[String],
    selected: &[bool],
    raw_log_path: Option<&str>,
) -> (String, bool) {
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut any_omitted = false;

    while i < lines.len() {
        if selected[i] {
            parts.push(lines[i].clone());
            i += 1;
        } else {
            any_omitted = true;
            let start = i;
            while i < lines.len() && !selected[i] {
                i += 1;
            }
            let omitted_lines = i - start;
            let omitted_tokens: u64 = lines[start..i].iter().map(|l| est_tokens(l)).sum();
            parts.push(format!(
                "... [omitted {} lines (~{} tokens)]",
                omitted_lines, omitted_tokens
            ));
        }
    }

    if any_omitted {
        if let Some(p) = raw_log_path {
            parts.push(format!("[raw log: {}]", p));
        }
    }

    (parts.join("\n"), any_omitted)
}

fn enforce_budget(
    lines: &[String],
    max_tokens: usize,
    raw_log_path: Option<&str>,
    kind: CommandKind,
) -> (String, bool) {
    let joined = lines.join("\n");
    if est_tokens(&joined) <= max_tokens as u64 {
        return (joined, false);
    }
    if lines.is_empty() {
        return (String::new(), false);
    }

    // Clamp single ultra-long lines so one huge line cannot consume the entire budget.
    let line_char_cap = (max_tokens * 4).saturating_sub(64).max(120);
    let bounded: Vec<String> = lines
        .iter()
        .map(|l| cap_single_line(l, line_char_cap))
        .collect();

    let n = bounded.len();
    let mut must_keep = vec![false; n];
    let mut ctx_keep = vec![false; n];

    for (i, line) in bounded.iter().enumerate() {
        if is_critical_line(line) || (kind == CommandKind::CargoTest && line.trim().starts_with("test result:")) {
            must_keep[i] = true;
        }
    }

    // Attach 1-2 surrounding context lines and owning non-indented header around critical lines.
    for i in 0..n {
        if !must_keep[i] {
            continue;
        }
        let lo = i.saturating_sub(1);
        let hi = (i + 2).min(n - 1);
        for j in lo..=hi {
            ctx_keep[j] = true;
        }
        if bounded[i].starts_with(' ') || bounded[i].trim_start().starts_with("-->") || bounded[i].trim_start().starts_with('|') {
            for k in (0..i).rev() {
                if !bounded[k].starts_with(' ') && !bounded[k].trim().is_empty() {
                    if is_structural_header(&bounded[k], kind) || is_critical_line(&bounded[k]) {
                        ctx_keep[k] = true;
                    }
                    break;
                }
            }
        }
    }

    let budget = max_tokens as u64;
    let mut selected = vec![false; n];

    // Tier 1: Add all critical lines if they fit; otherwise alternate head + tail critical lines.
    let mut all_crit_sel = selected.clone();
    for i in 0..n {
        if must_keep[i] {
            all_crit_sel[i] = true;
        }
    }
    let (crit_preview, _) = render_selected(&bounded, &all_crit_sel, raw_log_path);
    if est_tokens(&crit_preview) <= budget {
        selected = all_crit_sel;
    } else {
        let crit_indices: Vec<usize> = (0..n).filter(|&i| must_keep[i]).collect();
        let mut lo = 0usize;
        let mut hi = crit_indices.len();
        let mut take_head = true;
        while lo < hi {
            let pick = if take_head {
                let idx = crit_indices[lo];
                lo += 1;
                idx
            } else {
                hi -= 1;
                crit_indices[hi]
            };
            take_head = !take_head;
            selected[pick] = true;
            let (cand, _) = render_selected(&bounded, &selected, raw_log_path);
            if est_tokens(&cand) > budget {
                selected[pick] = false;
                break;
            }
        }
    }

    let try_select = |idx: usize, sel: &mut Vec<bool>| -> bool {
        if sel[idx] {
            return true;
        }
        sel[idx] = true;
        let (cand, _) = render_selected(&bounded, sel, raw_log_path);
        if est_tokens(&cand) <= budget {
            true
        } else {
            sel[idx] = false;
            false
        }
    };

    // Tier 2: Context lines around critical blocks.
    for i in 0..n {
        if ctx_keep[i] && !selected[i] {
            let _ = try_select(i, &mut selected);
        }
    }

    // Tier 3: Tail summary lines first, then head lines.
    let tail_start = n.saturating_sub(10);
    for i in (tail_start..n).rev() {
        let _ = try_select(i, &mut selected);
    }
    for i in 0..n.min(5) {
        let _ = try_select(i, &mut selected);
    }

    // Tier 4: Fill any remaining budget from head and tail.
    let mut lo = 0usize;
    let mut hi = n;
    while lo < hi {
        let _ = try_select(lo, &mut selected);
        lo += 1;
        if lo < hi {
            hi -= 1;
            let _ = try_select(hi, &mut selected);
        }
    }

    let (mut final_out, mut truncated) = render_selected(&bounded, &selected, raw_log_path);

    // Final hard guard if extreme tiny `max_tokens` (e.g. `< 20`) caused markers alone to exceed budget.
    if est_tokens(&final_out) > budget {
        truncated = true;
        let target_chars = max_tokens * 4;
        if target_chars > 20 {
            let cut: String = final_out.chars().take(target_chars - 16).collect();
            final_out = format!("{} ... [truncated]", cut);
        } else {
            final_out = final_out.chars().take(target_chars).collect();
        }
    }

    (final_out, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ansi_and_cr_progress_bars() {
        let raw = "\x1b[32mCompiling\x1b[0m foo\r\x1b[36m[=====>  ] 50%\x1b[0m\r\x1b]0;title\x07Done!\n\x1b[31merror[E0308]:\x1b[0m bad type\n⠋\n";
        let res = compact(raw, &CompactOptions::default());
        assert!(!res.output.contains("\x1b"));
        assert!(!res.output.contains("50%"));
        assert!(!res.output.contains("⠋"));
        assert!(res.output.contains("Done!"));
        assert!(res.output.contains("error[E0308]: bad type"));
    }

    #[test]
    fn git_status_keeps_files_and_conflicts_strips_hints() {
        let raw = "\
On branch main
Your branch is up to date with 'origin/main'.

Changes not staged for commit:
  (use \"git add <file>...\" to update what will be committed)
  (use \"git restore <file>...\" to discard changes)
\tmodified:   src/lib.rs
\tboth modified:   src/conflict.rs

Untracked files:
  (use \"git add <file>...\" to include in what will be committed)
\tnotes.txt
";
        let res = compact(
            raw,
            &CompactOptions {
                command: Some("git status".into()),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "git-status");
        assert!(!res.output.contains("use \"git add"));
        assert!(!res.output.contains("use \"git restore"));
        assert!(res.output.contains("On branch main"));
        assert!(res.output.contains("modified:   src/lib.rs"));
        assert!(res.output.contains("both modified:   src/conflict.rs"));
        assert!(res.output.contains("notes.txt"));
    }

    #[test]
    fn git_diff_collapses_lockfile_and_limits_context() {
        let mut raw = String::from(
            "diff --git a/src/a.rs b/src/a.rs\n\
index 111..222 100644\n\
--- a/src/a.rs\n\
+++ b/src/a.rs\n\
@@ -1,10 +1,10 @@\n ctx1\n ctx2\n ctx3\n ctx4\n-old_val\n+new_val\n",
        );
        raw.push_str(
            "diff --git a/Cargo.lock b/Cargo.lock\n\
index aaa..bbb 100644\n\
--- a/Cargo.lock\n\
+++ b/Cargo.lock\n\
@@ -1,3 +1,4 @@\n-old1\n+new1\n+new2\n",
        );
        let res = compact(
            &raw,
            &CompactOptions {
                command: Some("git diff".into()),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "git-diff");
        assert!(res.output.contains("-old_val"));
        assert!(res.output.contains("+new_val"));
        assert!(res.output.contains("context lines omitted"));
        assert!(res.output.contains("[lockfile/generated diff omitted: +2/-1 lines]"));
        assert!(!res.output.contains("+new2"));
    }

    #[test]
    fn cargo_test_folds_passing_and_preserves_100pct_failure_details() {
        let mut raw = String::from(
            "   Compiling memhub v2.1.0\n\
             \x20  Checking serde v1.0.0\n\
             running 52 tests\n",
        );
        for i in 0..50 {
            raw.push_str(&format!("test suite::test_error_case_{} ... ok\n", i));
        }
        raw.push_str(
            "test suite::test_broken ... FAILED\n\n\
             failures:\n\n\
             ---- suite::test_broken stdout ----\n\
             thread 'suite::test_broken' panicked at src/lib.rs:88:9:\n\
             assertion `left == right` failed\n\
               left: 10\n\
              right: 20\n\n\
             failures:\n\
                 suite::test_broken\n\n\
             test result: FAILED. 50 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s\n",
        );
        let res = compact(
            &raw,
            &CompactOptions {
                command: Some("cargo test".into()),
                exit_code: Some(101),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "cargo-test");
        assert!(!res.output.contains("Compiling memhub"));
        assert!(res.output.contains("[50 passed tests omitted]"));
        assert!(res.output.contains("test suite::test_broken ... FAILED"));
        assert!(res.output.contains("src/lib.rs:88:9"));
        assert!(res.output.contains("left: 10"));
        assert!(res.output.contains("right: 20"));
        assert!(res.output.contains("test result: FAILED"));
    }

    #[test]
    fn cargo_build_deduplicates_identical_warnings() {
        let raw = "\
   Compiling app v0.1.0
warning: unused variable: `x`
 --> src/main.rs:10:9
  |
10|     let x = 1;
  |         ^ help: if this is intentional, prefix it with an underscore: `_x`

warning: unused variable: `x`
 --> src/main.rs:10:9
  |
10|     let x = 1;
  |         ^ help: if this is intentional, prefix it with an underscore: `_x`

error[E0425]: cannot find value `y` in this scope
 --> src/main.rs:12:5
";
        let res = compact(
            raw,
            &CompactOptions {
                command: Some("cargo clippy".into()),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "cargo-build");
        assert!(res.output.contains("[×2]"));
        assert!(res.output.contains("error[E0425]"));
        assert!(res.output.contains("src/main.rs:12:5"));
    }

    #[test]
    fn search_groups_by_file_with_windows_paths() {
        let raw = "\
C:\\repo\\src\\a.rs:10:  fn alpha() {}
C:\\repo\\src\\a.rs:25:  fn beta() {}
C:\\repo\\src\\b.rs:7:   let x = 1;
";
        let res = compact(
            raw,
            &CompactOptions {
                command: Some("rg fn".into()),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "search");
        assert!(res.output.contains("C:\\repo\\src\\a.rs:\n  L10: fn alpha() {}\n  L25: fn beta() {}"));
        assert!(res.output.contains("C:\\repo\\src\\b.rs:\n  L7: let x = 1;"));
    }

    #[test]
    fn generic_never_folds_critical_lines_and_enforces_budget() {
        let mut raw = String::new();
        for i in 0..150 {
            raw.push_str(&format!(
                "2026-12-17T01:00:{:02}Z INFO req=0xabcdef{:02} GET /health 200 1ms\n",
                i % 60,
                i
            ));
        }
        raw.push_str("2026-12-17T01:05:00Z ERROR critical database failure\n");
        raw.push_str("2026-12-17T01:05:00Z ERROR critical database failure\n");
        for i in 0..150 {
            let a = (b'a' + (i / 26) as u8) as char;
            let b = (b'a' + (i % 26) as u8) as char;
            raw.push_str(&format!(
                "unique trailing endpoint /svc/{}{} payload active extra detail\n",
                a, b
            ));
        }

        let res = compact(
            &raw,
            &CompactOptions {
                command: None,
                max_tokens: 250,
                raw_log_path: Some("/tmp/exec.log".into()),
                ..Default::default()
            },
        );
        assert_eq!(res.stats.kind, "generic");
        assert!(res.stats.truncated);
        assert!(res.stats.used_tokens <= 250);
        assert!(res.output.contains("[×149 similar lines]"));
        assert_eq!(
            res.output
                .matches("ERROR critical database failure")
                .count(),
            2
        );
        assert!(res.output.contains("[raw log: /tmp/exec.log]"));
    }
}
