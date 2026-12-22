// Mathematical verification, <2% critical-signal loss validation, concurrent
// token ledger conservation, and real terminal wrapper integration tests.

use memhub::compact::{compact, CompactOptions, CompactResult};
use memhub::exec::{exec_command, ExecRequest};
use memhub::model::{StoreData, TokenBucket};
use memhub::tokens::{est_tokens, load_global, record_global, usage_json};
use std::fs;
use std::path::{Path, PathBuf};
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
        "memhub-cmp-{}-{}-{}-{}",
        tag,
        std::process::id(),
        n,
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn assert_math_identities(raw: &str, opts: &CompactOptions, res: &CompactResult, label: &str) {
    let expected_raw_chars = raw.chars().count();
    let expected_comp_chars = res.output.chars().count();
    let expected_raw_tok = expected_raw_chars.div_ceil(4) as u64;
    let expected_used_tok = expected_comp_chars.div_ceil(4) as u64;
    let expected_saved_tok = expected_raw_tok.saturating_sub(expected_used_tok);
    let expected_pct = if expected_raw_tok > 0 {
        ((expected_saved_tok as f64 / expected_raw_tok as f64) * 100.0).round() as u64
    } else {
        0
    };
    let expected_raw_lines = if raw.is_empty() { 0 } else { raw.lines().count() };
    let expected_comp_lines = if res.output.is_empty() {
        0
    } else {
        res.output.lines().count()
    };

    assert_eq!(res.stats.raw_chars, expected_raw_chars, "{}: raw_chars", label);
    assert_eq!(
        res.stats.compacted_chars, expected_comp_chars,
        "{}: compacted_chars",
        label
    );
    assert_eq!(res.stats.raw_tokens, expected_raw_tok, "{}: raw_tokens", label);
    assert_eq!(
        res.stats.used_tokens, expected_used_tok,
        "{}: used_tokens",
        label
    );
    assert_eq!(
        res.stats.saved_tokens, expected_saved_tok,
        "{}: saved_tokens",
        label
    );
    assert_eq!(res.stats.saved_pct, expected_pct, "{}: saved_pct", label);
    assert_eq!(res.stats.raw_lines, expected_raw_lines, "{}: raw_lines", label);
    assert_eq!(
        res.stats.compacted_lines, expected_comp_lines,
        "{}: compacted_lines",
        label
    );
    assert_eq!(est_tokens(raw), res.stats.raw_tokens, "{}: est_tokens raw", label);
    assert_eq!(
        est_tokens(&res.output),
        res.stats.used_tokens,
        "{}: est_tokens out",
        label
    );

    if opts.max_tokens > 0 {
        assert!(
            res.stats.used_tokens <= opts.max_tokens as u64,
            "{}: used_tokens {} exceeded max_tokens {}",
            label,
            res.stats.used_tokens,
            opts.max_tokens
        );
    }
}

#[test]
fn mathematical_identities_hold_across_26_diverse_inputs() {
    let mut cases: Vec<(&str, Option<&str>, usize, String)> = Vec::new();

    // 1. Empty
    cases.push(("empty", None, 1500, String::new()));
    // 2. Tiny ASCII
    cases.push(("tiny_ascii", Some("echo hi"), 1500, "hi\n".into()));
    // 3. Multi-byte UTF-8
    cases.push((
        "unicode",
        None,
        1500,
        "🦀🦀🦀🦀🦀\n日本語テスト行\n".repeat(40),
    ));
    // 4. ANSI CSI + OSC flood
    cases.push((
        "ansi_csi_osc",
        None,
        1500,
        "\x1b]0;build\x07\x1b[32mOK\x1b[0m line\n".repeat(120),
    ));
    // 5. Carriage-return overwrite progress bars
    cases.push((
        "cr_overwrite",
        None,
        1500,
        "step 1\r[====>    ] 25%\r[========>] 90%\rCompleted task\n⠋\n/\n-\n\\\n".repeat(30),
    ));
    // 6. git status clean
    cases.push((
        "git_status_clean",
        Some("git status"),
        1500,
        "On branch main\nnothing to commit, working tree clean\n".into(),
    ));
    // 7. git status dirty + hints + conflict
    cases.push((
        "git_status_dirty",
        Some("git -C repo status"),
        1500,
        "On branch feat\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes)\n\tmodified:   src/a.rs\n\tboth modified:   src/b.rs\n".into(),
    ));
    // 8. git diff normal + lockfile + binary
    cases.push((
        "git_diff",
        Some("git diff"),
        1500,
        "diff --git a/src/lib.rs b/src/lib.rs\nindex 1..2 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,8 +1,8 @@\n c1\n c2\n c3\n c4\n-old\n+new\ndiff --git a/package-lock.json b/package-lock.json\n--- a/package-lock.json\n+++ b/package-lock.json\n@@ -1,2 +1,3 @@\n-a\n+b\n+c\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n".into(),
    ));
    // 9. git log verbose commits
    cases.push((
        "git_log",
        Some("git log -n 10"),
        1500,
        (0..10)
            .map(|i| {
                format!(
                    "commit {:040x} (HEAD -> main)\nAuthor: Dev <dev@example.com>\nDate:   Thu Dec 17 01:21:45 2026 +0000\n\n    feat: commit number {}\n\n    Detailed multi-line body.\n\n",
                    i + 1,
                    i
                )
            })
            .collect(),
    ));
    // 10. git push transfer
    cases.push((
        "git_push",
        Some("git push origin main"),
        1500,
        "Enumerating objects: 12, done.\nCounting objects: 100% (12/12), done.\nCompressing objects: 100% (8/8), done.\nWriting objects: 100% (12/12), 2.10 KiB | 2.10 MiB/s, done.\nTo github.com:user/repo.git\n   1111111..2222222  main -> main\n".into(),
    ));
    // 11. cargo test all passing
    cases.push((
        "cargo_test_pass",
        Some("cargo test"),
        1500,
        format!(
            "   Compiling memhub v2.1.0\nrunning 60 tests\n{}test result: ok. 60 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s\n",
            (0..60)
                .map(|i| format!("test mod_a::case_{} ... ok\n", i))
                .collect::<String>()
        ),
    ));
    // 12. cargo test failure
    cases.push((
        "cargo_test_fail",
        Some("env RUST_BACKTRACE=1 cargo test"),
        1500,
        "   Compiling memhub v2.1.0\ntest a ... ok\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\nthread 'b' panicked at src/x.rs:9:5:\nassertion `left == right` failed\n  left: 1\n right: 2\n\nfailures:\n    b\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n".into(),
    ));
    // 13. cargo clippy duplicate warnings
    cases.push((
        "cargo_clippy",
        Some("cargo clippy"),
        1500,
        "   Checking memhub v2.1.0\nwarning: dead code\n --> src/a.rs:3:4\n\nwarning: dead code\n --> src/a.rs:3:4\n\nFinished dev profile\n".into(),
    ));
    // 14. pytest failure
    cases.push((
        "pytest",
        Some("pytest -q"),
        1500,
        "tests/test_a.py ........ [ 80%]\ntests/test_b.py ..F\n=== FAILURES ===\n___ test_auth ___\nFile \"tests/test_b.py\", line 14\nE   AssertionError: expected 200\n= 1 failed, 10 passed in 0.2s =\n".into(),
    ));
    // 15. jest failure
    cases.push((
        "jest",
        Some("npx jest"),
        1500,
        "PASS tests/a.test.js\n✓ ok 1\n✓ ok 2\nFAIL tests/b.test.js\n● fails\nExpected: 1\nReceived: 2\n    at Object.<anonymous> (tests/b.test.js:12:3)\n".into(),
    ));
    // 16. go test
    cases.push((
        "go_test",
        Some("go test ./..."),
        1500,
        "=== RUN   TestOne\n--- PASS: TestOne (0.00s)\n=== RUN   TestTwo\n--- FAIL: TestTwo (0.01s)\n    two_test.go:19: error mismatch\nFAIL\n".into(),
    ));
    // 17. npm install
    cases.push((
        "npm_install",
        Some("npm install"),
        1500,
        "npm http fetch GET 200 registry/a\nnpm http fetch GET 200 registry/b\nadded 42 packages in 2s\n10 packages are looking for funding\n".into(),
    ));
    // 18. pip install
    cases.push((
        "pip_install",
        Some("pip install requests"),
        1500,
        "Collecting requests\nDownloading requests-2.32.0.whl\nUsing cached urllib3-2.0.whl\nSuccessfully installed requests-2.32.0\n".into(),
    ));
    // 19. rg search
    cases.push((
        "rg_search",
        Some("rg -n foo"),
        1500,
        "src/a.rs:1:fn foo() {}\nsrc/a.rs:9:let x = foo();\nsrc/b.rs:4:use crate::foo;\n".into(),
    ));
    // 20. dir / listing
    cases.push((
        "listing_ps",
        Some("powershell -Command \"Get-ChildItem\""),
        1500,
        "Directory: C:\\repo\nMode                 LastWriteTime         Length Name\n----                 -------------         ------ ----\n-a----        12/17/2026   1:00 AM           1024 Cargo.toml\n".into(),
    ));
    // 21. Generic exact duplicate lines
    cases.push((
        "generic_dupes",
        Some("mytool"),
        1500,
        "heartbeat ok\n".repeat(120),
    ));
    // 22. Generic timestamped log flood
    cases.push((
        "generic_sim",
        None,
        1500,
        (0..150)
            .map(|i| {
                format!(
                    "2026-12-17T01:02:{:02}.123Z INFO trace=0xdeadbeef{:02x} handled /ping {}\n",
                    i % 60,
                    i,
                    i
                )
            })
            .collect(),
    ));
    // 23. Tight budget enforcement
    cases.push((
        "tight_budget_80",
        Some("sh -c 'echo run'"),
        80,
        (0..200)
            .map(|i| format!("unique payload row {} with non repeating detail {}\n", i, i * 17))
            .collect(),
    ));
    // 24. Unlimited budget (max_tokens = 0)
    cases.push((
        "unlimited_budget",
        None,
        0,
        (0..100)
            .map(|i| format!("line {} payload {}\n", i, i * 13))
            .collect(),
    ));
    // 25. Single gigantic line clamped to budget
    cases.push((
        "giant_single_line",
        None,
        120,
        "x".repeat(20_000),
    ));
    // 26. Shell wrapper + cd prefix unwrapping
    cases.push((
        "cd_wrapped_cargo",
        Some("cmd /C \"cd rust && cargo check\""),
        1500,
        "   Compiling a v1.0\n   Checking b v1.0\nerror[E0308]: mismatched types\n --> src/lib.rs:5:9\n".into(),
    ));

    assert!(cases.len() >= 25);
    for (label, cmd, max_tokens, raw) in &cases {
        let opts = CompactOptions {
            command: cmd.map(|s| s.to_string()),
            exit_code: None,
            max_tokens: *max_tokens,
            raw_log_path: Some("raw.log".to_string()),
        };
        let res = compact(raw, &opts);
        assert_math_identities(raw, &opts, &res, label);
    }
}

#[test]
fn golden_corpus_critical_signal_loss_below_2_percent() {
    struct CorpusCase {
        name: &'static str,
        command: Option<&'static str>,
        max_tokens: usize,
        raw: String,
        must_survive: Vec<&'static str>,
    }

    let mut corpus: Vec<CorpusCase> = Vec::new();

    // 1. Cargo test with 250 passing tests + panic + assertion diff + compiler error
    {
        let mut raw = String::new();
        for i in 0..80 {
            raw.push_str(&format!("   Compiling dep_{} v0.{}.0\n", i, i % 10));
        }
        raw.push_str("running 252 tests\n");
        for i in 0..250 {
            raw.push_str(&format!("test unit::test_case_error_ok_{} ... ok\n", i));
        }
        raw.push_str(
            "test auth::verify_token ... FAILED\n\
             test store::atomic_write ... FAILED\n\n\
             failures:\n\n\
             ---- auth::verify_token stdout ----\n\
             thread 'auth::verify_token' panicked at src/auth.rs:142:13:\n\
             assertion `left == right` failed\n\
               left: \"expired\"\n\
              right: \"valid\"\n\
             note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n\
             ---- store::atomic_write stdout ----\n\
             thread 'store::atomic_write' panicked at src/store.rs:88:5:\n\
             Error: Permission denied (os error 13)\n\n\
             failures:\n\
                 auth::verify_token\n\
                 store::atomic_write\n\n\
             test result: FAILED. 250 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.31s\n",
        );
        corpus.push(CorpusCase {
            name: "cargo_test_failures",
            command: Some("cargo test"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "test auth::verify_token ... FAILED",
                "test store::atomic_write ... FAILED",
                "src/auth.rs:142:13",
                "left: \"expired\"",
                "right: \"valid\"",
                "src/store.rs:88:5",
                "Permission denied",
                "test result: FAILED",
            ],
        });
    }

    // 2. Cargo build with 60 noisy compiles + compiler errors & locations
    {
        let mut raw = String::new();
        for i in 0..60 {
            raw.push_str(&format!("   Checking crate_{} v1.0.0\n", i));
        }
        raw.push_str(
            "error[E0308]: mismatched types\n\
              --> src/exec.rs:73:21\n\
               |\n\
            73 |     let port: u16 = \"bad\";\n\
               |               ---   ^^^^^ expected `u16`, found `&str`\n\n\
            warning: unused import: `std::fmt`\n\
              --> src/tokens.rs:4:5\n\n\
            error: could not compile `memhub` (lib) due to 1 previous error; 1 warning emitted\n",
        );
        corpus.push(CorpusCase {
            name: "cargo_build_errors",
            command: Some("cargo check"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "error[E0308]: mismatched types",
                "--> src/exec.rs:73:21",
                "expected `u16`, found `&str`",
                "warning: unused import",
                "--> src/tokens.rs:4:5",
                "could not compile `memhub`",
            ],
        });
    }

    // 3. Git status with hints + conflict markers
    {
        let raw = "\
On branch release/v2
Changes to be committed:
  (use \"git restore --staged <file>...\" to unstage)
\tmodified:   rust/src/lib.rs

Unmerged paths:
  (use \"git add <file>...\" to mark resolution)
\tboth modified:   rust/src/tokens.rs
\tboth added:      rust/src/compact.rs

Changes not staged for commit:
  (use \"git add <file>...\" to update what will be committed)
  (use \"git restore <file>...\" to discard changes)
\tmodified:   rust/Cargo.toml

Untracked files:
  (use \"git add <file>...\" to include in what will be committed)
\trust/tests/compaction_math.rs
"
        .to_string();
        corpus.push(CorpusCase {
            name: "git_status_conflicts",
            command: Some("git status"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "On branch release/v2",
                "modified:   rust/src/lib.rs",
                "both modified:   rust/src/tokens.rs",
                "both added:      rust/src/compact.rs",
                "modified:   rust/Cargo.toml",
                "rust/tests/compaction_math.rs",
            ],
        });
    }

    // 4. Git diff with huge lockfile + conflict markers + real code change
    {
        let mut raw = String::from("diff --git a/package-lock.json b/package-lock.json\nindex 111..222 100644\n--- a/package-lock.json\n+++ b/package-lock.json\n@@ -1,200 +1,200 @@\n");
        for i in 0..200 {
            raw.push_str(&format!("-  \"pkg-{}\": \"1.0.{}\"\n+  \"pkg-{}\": \"1.1.{}\"\n", i, i, i, i));
        }
        raw.push_str(
            "diff --git a/src/router.rs b/src/router.rs\n\
             index 333..444 100644\n\
             --- a/src/router.rs\n\
             +++ b/src/router.rs\n\
             @@ -40,5 +40,8 @@\n\
              fn route() {\n\
             -    return 500;\n\
             +    return 200;\n\
             +<<<<<<< HEAD\n\
             +    panic!(\"merge conflict left in router\");\n\
             +>>>>>>> origin/main\n",
        );
        corpus.push(CorpusCase {
            name: "git_diff_lockfile_and_conflict",
            command: Some("git diff"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "diff --git a/package-lock.json b/package-lock.json",
                "diff --git a/src/router.rs b/src/router.rs",
                "-    return 500;",
                "+    return 200;",
                "<<<<<<< HEAD",
                "panic!(\"merge conflict left in router\")",
                ">>>>>>> origin/main",
            ],
        });
    }

    // 5. Pytest / Jest / Node runners with many passing tests and detailed failures
    {
        let mut raw = String::new();
        for i in 0..150 {
            raw.push_str(&format!("tests/unit/test_m{}.py .......... [ {:2}%]\n", i, (i * 100) / 150));
            raw.push_str(&format!("tests/unit/test_m{}.py::test_ok PASSED\n", i));
        }
        raw.push_str(
            "=== FAILURES ===\n\
             ___ test_token_budget ___\n\
             File \"tests/test_budget.py\", line 77, in test_token_budget\n\
             E   AssertionError: assert 512 == 256\n\
             TypeError: unsupported operand type(s) for -: 'NoneType' and 'int'\n\
             = 1 failed, 150 passed in 1.12s =\n",
        );
        corpus.push(CorpusCase {
            name: "pytest_failures",
            command: Some("python -m pytest"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "File \"tests/test_budget.py\", line 77",
                "AssertionError: assert 512 == 256",
                "TypeError: unsupported operand",
                "1 failed, 150 passed",
            ],
        });
    }

    {
        let mut raw = String::new();
        for i in 0..120 {
            raw.push_str(&format!("PASS src/components/c{}.test.tsx\n", i));
            raw.push_str(&format!("  ✓ renders item {}\n", i));
        }
        raw.push_str(
            "FAIL src/api/client.test.ts\n\
             ● api client › retries on 503\n\
               Expected: 3\n\
               Received: 1\n\
               ReferenceError: fetchImpl is not defined\n\
                 at Object.<anonymous> (src/api/client.test.ts:44:15)\n\
             Test Suites: 1 failed, 120 passed, 121 total\n",
        );
        corpus.push(CorpusCase {
            name: "jest_failures",
            command: Some("npm test"),
            max_tokens: 1500,
            raw,
            must_survive: vec![
                "FAIL src/api/client.test.ts",
                "Expected: 3",
                "Received: 1",
                "ReferenceError: fetchImpl is not defined",
                "src/api/client.test.ts:44:15",
                "Test Suites: 1 failed",
            ],
        });
    }

    // 6. Generic 1000-line noisy log flood with interspersed critical signals & tight budget
    {
        let mut raw = String::new();
        for i in 0..500 {
            raw.push_str(&format!(
                "2026-12-17T01:10:{:02}.{:03}Z DEBUG worker={} req=0x{:08x} heartbeat ok\n",
                i % 60,
                i % 1000,
                i % 4,
                i + 0x1000_0000
            ));
        }
        raw.push_str("FATAL: database connection pool exhausted\n");
        raw.push_str("Caused by: ENOENT: no such file or directory, open '/var/run/pg.sock'\n");
        raw.push_str("SyntaxError: Unexpected token '}' in config.json:18\n");
        raw.push_str("    at parseConfig (src/config.js:18:9)\n");
        for i in 500..1000 {
            raw.push_str(&format!(
                "2026-12-17T01:11:{:02}.{:03}Z DEBUG worker={} req=0x{:08x} heartbeat ok\n",
                i % 60,
                i % 1000,
                i % 4,
                i + 0x2000_0000
            ));
        }
        raw.push_str("Process exited with exit code 137\n");
        corpus.push(CorpusCase {
            name: "generic_log_flood",
            command: None,
            max_tokens: 800,
            raw,
            must_survive: vec![
                "FATAL: database connection pool exhausted",
                "Caused by: ENOENT",
                "SyntaxError: Unexpected token",
                "at parseConfig (src/config.js:18:9)",
                "exit code 137",
            ],
        });
    }

    // 7. Git push rejection + npm install EACCES
    corpus.push(CorpusCase {
        name: "git_push_rejected",
        command: Some("git push"),
        max_tokens: 1500,
        raw: "Enumerating objects: 5, done.\nCounting objects: 100% (5/5), done.\nCompressing objects: 100% (3/3), done.\nTo github.com:org/repo.git\n ! [rejected]        main -> main (non-fast-forward)\nerror: failed to push some refs to 'github.com:org/repo.git'\nhint: Updates were rejected because the tip of your current branch is behind\n".into(),
        must_survive: vec![
            "! [rejected]",
            "error: failed to push some refs",
            "main -> main",
        ],
    });

    corpus.push(CorpusCase {
        name: "npm_install_eacces",
        command: Some("npm ci"),
        max_tokens: 1500,
        raw: format!(
            "{}npm ERR! code EACCES\nnpm ERR! syscall open\nnpm ERR! path /usr/local/lib/node_modules\n",
            "npm http fetch GET 200 https://registry.npmjs.org/pkg\n".repeat(60)
        ),
        must_survive: vec![
            "npm ERR! code EACCES",
            "npm ERR! syscall open",
            "/usr/local/lib/node_modules",
        ],
    });

    let mut total_markers = 0usize;
    let mut survived_markers = 0usize;
    let mut total_raw_tokens = 0u64;
    let mut total_used_tokens = 0u64;

    for case in &corpus {
        let opts = CompactOptions {
            command: case.command.map(|s| s.to_string()),
            exit_code: Some(1),
            max_tokens: case.max_tokens,
            raw_log_path: None,
        };
        let res = compact(&case.raw, &opts);
        assert_math_identities(&case.raw, &opts, &res, case.name);
        total_raw_tokens += res.stats.raw_tokens;
        total_used_tokens += res.stats.used_tokens;

        for marker in &case.must_survive {
            total_markers += 1;
            if res.output.contains(marker) {
                survived_markers += 1;
            } else {
                eprintln!(
                    "MISSING critical marker in [{}]: {:?}\nOutput:\n{}",
                    case.name, marker, res.output
                );
            }
        }
    }

    let retention = survived_markers as f64 / total_markers as f64;
    let loss_pct = (1.0 - retention) * 100.0;
    assert!(
        total_markers >= 40,
        "corpus must test at least 40 critical markers, got {}",
        total_markers
    );
    assert!(
        retention >= 0.98,
        "critical signal retention {:.2}% (loss {:.2}%) fell below 98% ({}/{})",
        retention * 100.0,
        loss_pct,
        survived_markers,
        total_markers
    );
    assert!(
        total_used_tokens * 2 < total_raw_tokens,
        "expected >50% aggregate token compaction across noisy corpus (raw={}, used={})",
        total_raw_tokens,
        total_used_tokens
    );
}

#[test]
fn concurrent_global_ledger_conservation_and_bootstrap() {
    let dir = Arc::new(temp_dir("ledger-conserve"));

    // Seed two per-graph store.json files + a legacy root store.json (which must not be double-counted).
    let g_def = dir.join("graphs").join("default");
    let g_app = dir.join("graphs").join("app");
    fs::create_dir_all(&g_def).unwrap();
    fs::create_dir_all(&g_app).unwrap();

    let mut s_def = StoreData::default();
    s_def.tokens.all = TokenBucket {
        calls: 3,
        used: 150,
        saved: 450,
        last_at: Some("2026-01-01T00:00:00.000Z".into()),
        agent: None,
    };
    s_def.tokens.sessions.insert(
        "boot-1".into(),
        TokenBucket {
            calls: 3,
            used: 150,
            saved: 450,
            last_at: Some("2026-01-01T00:00:00.000Z".into()),
            agent: Some("claude".into()),
        },
    );
    fs::write(g_def.join("store.json"), serde_json::to_vec(&s_def).unwrap()).unwrap();
    fs::write(dir.join("store.json"), serde_json::to_vec(&s_def).unwrap()).unwrap();

    let mut s_app = StoreData::default();
    s_app.tokens.all = TokenBucket {
        calls: 2,
        used: 50,
        saved: 150,
        last_at: Some("2026-01-02T00:00:00.000Z".into()),
        agent: None,
    };
    s_app.tokens.sessions.insert(
        "boot-2".into(),
        TokenBucket {
            calls: 2,
            used: 50,
            saved: 150,
            last_at: Some("2026-01-02T00:00:00.000Z".into()),
            agent: Some("codex".into()),
        },
    );
    fs::write(g_app.join("store.json"), serde_json::to_vec(&s_app).unwrap()).unwrap();

    let threads = 10usize;
    let per_thread = 20usize;
    let mut handles = Vec::new();
    for t in 0..threads {
        let d = Arc::clone(&dir);
        handles.push(std::thread::spawn(move || {
            for i in 0..per_thread {
                let src = match (t + i) % 3 {
                    0 => "terminal",
                    1 => "recall",
                    _ => "unknown",
                };
                let graph = if (t + i) % 4 == 0 {
                    None
                } else if (t + i) % 2 == 0 {
                    Some("alpha")
                } else {
                    Some("beta")
                };
                let sess = format!("sess-{}", t % 5);
                let agent = if t % 5 == 4 {
                    None
                } else {
                    Some(if t % 2 == 0 { "claude" } else { "codex" })
                };
                record_global(&d, src, graph, Some(&sess), agent, 0, 30, 70)
                    .expect("record_global");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let ledger = load_global(&dir);
    let added_calls = (threads * per_thread) as u64;
    let expected_calls = 5 + added_calls;
    let expected_used = 200 + added_calls * 30;
    let expected_saved = 600 + added_calls * 70;
    let expected_raw = expected_used + expected_saved;

    assert_eq!(ledger.all.calls, expected_calls);
    assert_eq!(ledger.all.used, expected_used);
    assert_eq!(ledger.all.saved, expected_saved);
    assert_eq!(ledger.all.raw, expected_raw);

    let check_partition = |buckets: Vec<(u64, u64, u64, u64)>, name: &str| {
        let (mut c, mut u, mut s, mut r) = (0u64, 0u64, 0u64, 0u64);
        for (bc, bu, bs, br) in buckets {
            c += bc;
            u += bu;
            s += bs;
            r += br;
        }
        assert_eq!(c, ledger.all.calls, "{} calls", name);
        assert_eq!(u, ledger.all.used, "{} used", name);
        assert_eq!(s, ledger.all.saved, "{} saved", name);
        assert_eq!(r, ledger.all.raw, "{} raw", name);
    };

    check_partition(
        ledger
            .by_source
            .values()
            .map(|b| (b.calls, b.used, b.saved, b.raw))
            .collect(),
        "bySource",
    );
    check_partition(
        ledger
            .by_graph
            .values()
            .map(|b| (b.calls, b.used, b.saved, b.raw))
            .collect(),
        "byGraph",
    );
    check_partition(
        ledger
            .sessions
            .values()
            .map(|s| (s.calls, s.used, s.saved, s.raw))
            .collect(),
        "sessions",
    );

    // Mixed sources inside `sess-0` (receives terminal + recall + other)
    assert_eq!(ledger.sessions["sess-0"].source.as_deref(), Some("mixed"));

    let usage = usage_json(&ledger);
    assert_eq!(usage["scope"], "global");
    let agents_obj = usage["agents"].as_object().unwrap();
    let agent_calls: u64 = agents_obj
        .values()
        .map(|v| v["calls"].as_u64().unwrap())
        .sum();
    let agent_sessions: u64 = agents_obj
        .values()
        .map(|v| v["sessions"].as_u64().unwrap())
        .sum();
    assert_eq!(agent_calls, ledger.all.calls);
    assert_eq!(agent_sessions, ledger.sessions.len() as u64);

    let _ = fs::remove_dir_all(&*dir);
}

#[test]
fn real_exec_command_paths_raw_logs_and_ledger() {
    let dir = temp_dir("exec-e2e");

    // 1. Clean exit 0
    let ok = exec_command(
        &dir,
        &ExecRequest {
            command: "echo ok-path-123".into(),
            session: Some("e2e".into()),
            agent: Some("claude".into()),
            graph: Some("mygraph".into()),
            ..Default::default()
        },
    )
    .expect("exec exit 0");
    assert_eq!(ok.exit_code, 0);
    assert!(ok.output.contains("ok-path-123"));
    assert!(ok.raw_log_path.is_none());

    // 2. Non-zero exit code creates raw log
    let fail_cmd = if cfg!(windows) {
        "echo fatal-stderr-err 1>&2 & exit /b 9"
    } else {
        "echo fatal-stderr-err >&2; exit 9"
    };
    let fail = exec_command(
        &dir,
        &ExecRequest {
            command: fail_cmd.into(),
            session: Some("e2e".into()),
            agent: Some("claude".into()),
            graph: Some("mygraph".into()),
            ..Default::default()
        },
    )
    .expect("exec exit 9");
    assert_eq!(fail.exit_code, 9);
    assert!(fail.output.contains("fatal-stderr-err"));
    let log_p = fail.raw_log_path.as_deref().expect("raw log path");
    assert!(Path::new(log_p).is_file());
    let raw_disk = fs::read_to_string(log_p).unwrap();
    assert!(raw_disk.contains("fatal-stderr-err"));

    // 3. Truncated output triggers raw log fallback and respects max_tokens
    let (noisy_cmd, noisy_shell) = if cfg!(windows) {
        (
            "1..120 | ForEach-Object { $a=[char](97+($_ % 26)); $b=[char](97+([math]::Floor($_/26))); Write-Output ('svc_' + $a + $b + '_unique_endpoint_payload_status') }; Write-Output 'ERROR critical_sentinel_99'",
            Some("powershell".to_string()),
        )
    } else {
        (
            "for i in $(seq 1 120); do a=$(printf \\\\$(printf '%03o' $((97 + i % 26)))); b=$(printf \\\\$(printf '%03o' $((97 + i / 26)))); echo \"svc_${a}${b}_unique_endpoint_payload_status\"; done; echo \"ERROR critical_sentinel_99\"",
            None,
        )
    };
    let trunc = exec_command(
        &dir,
        &ExecRequest {
            command: noisy_cmd.into(),
            shell: noisy_shell,
            max_tokens: 150,
            session: Some("e2e".into()),
            agent: Some("claude".into()),
            graph: Some("mygraph".into()),
            save_raw: true,
            ..Default::default()
        },
    )
    .expect("exec noisy");
    assert_eq!(trunc.exit_code, 0);
    assert!(trunc.stats.truncated);
    assert!(trunc.stats.used_tokens <= 150);
    assert!(trunc.output.contains("ERROR critical_sentinel_99"));
    let trunc_log = trunc.raw_log_path.as_deref().expect("raw log on truncation");
    assert!(Path::new(trunc_log).is_file());
    assert!(trunc.output.contains("[raw log:"));

    // 4. Verify global ledger accumulated all 3 executions accurately
    let ledger = load_global(&dir);
    assert_eq!(ledger.all.calls, 3);
    assert_eq!(ledger.by_source["terminal"].calls, 3);
    assert_eq!(ledger.by_graph["mygraph"].calls, 3);
    assert_eq!(
        ledger.all.raw,
        ok.stats.raw_tokens + fail.stats.raw_tokens + trunc.stats.raw_tokens
    );
    assert_eq!(
        ledger.all.used,
        ok.stats.used_tokens + fail.stats.used_tokens + trunc.stats.used_tokens
    );
    assert_eq!(
        ledger.all.saved,
        ok.stats.saved_tokens + fail.stats.saved_tokens + trunc.stats.saved_tokens
    );

    let _ = fs::remove_dir_all(&dir);
}
