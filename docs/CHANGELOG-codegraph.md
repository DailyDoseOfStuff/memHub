# Code Knowledge Graph — Change Log

Project: memHub (`C:\Users\Allen\not-hentai\memhub`)
Scope: symbol-aware code graph (functions/variables as first-class nodes), token-optimized budgeted recall, quality verification.
Date range: 2026-11-15 → 2026-11-16. Final state verified by `tools/eval-quality.js`.

Final store: **9,866 nodes / 31,027 edges** (28 project, 1,202 file, 6,499 function, 2,098 variable, plus concept/decision/etc.), 41 notes.

---

## Round 1 — Symbol import (`tools/codegraph.js`)

**What:** New importer that scans project source files and creates `function` and `variable` nodes connected to their files by `defines` and `used-in` edges.

**Changes**
- `server/src/store.js`: added `function` / `variable` to `NODE_TYPES`; `nodeIdFor` scopes symbol ids by file path (`function:<abs-path>::<name>`) to avoid cross-project name collisions.
- `server/src/graph.js`: `TYPE_PURPOSE` entries for the new types.
- `tools/codegraph.js`: regex-based extraction per language (JS/TS/Python/Rust/Swift), top-level functions/classes + module-level variables. Caps to stay bounded: 350 files/project (shallow-first), 25 symbols/file, 10 vars/file, 40 `used-in` edges max. Flags: `--dry-run`, `--only <slug>`, `--verify-only`, `--max-files`, `--max-symbols`. HTTP-API writes only (server owns `store.json`), retry logic on `api()`.
- Web UI: function/variable colors (`web/graph3d.js`, `web/app.js`), project filter dropdown (`web/index.html` `#project-filter`) using BFS over containment edges only (`contains`, `defines`, `used-in` — `related` excluded to avoid galaxy flooding).

**Result:** 28 projects → 9,866 nodes / 31,027 edges. `--verify-only` passes: 0 dangling edges, every symbol has a `defines` edge + project meta.

**Mistake avoided/known:** 4 projects (AI Content, AI Sales Coaching, Automation Things, Test Roblox Game) have empty/missing dirs — 0 files scanned, not a bug.

---

## Round 2 — Budget recall compaction (first pass)

**What:** Shrink the budgeted recall payload. Budget mode only; full-fat payload untouched.

**Changes (`server/src/graph.js`)**
- Neighbor rows as compact strings `label*w` (strongest bond per neighbor, weight-sorted, hard cap 40/block — `RECALL_MAX_NEIGHBORS`).
- File neighbor labels shortened to last 2 path segments.
- Notes as plain strings (provenance/tags remain in full mode).
- Removed the `id` field from neighbor rows (absolute paths ≈ 20 tok/row).

**Mistake made:** Reported "99% saved, used: 16" — **the token ledger was fiction.** `dedupeLabels` registered every neighbor label into `seenLabels` and `blockCost` skipped labels already seen, run *after* dedupe, so all neighbor labels were charged 0 tokens. Ledger said 16 for a payload carrying 38 neighbor rows. The "optimization" also gutted content: blocks shipped with 0–1 neighbors.

---

## Round 3 — Ledger honesty (audit + recalibration)

**What:** Make the ledger bill what actually ships.

**Changes**
- `blockCost` rewritten: no `seenLabels` skip; costs the post-dedupe block exactly.
- Ordering fixed: dedupe → fit → cost, so fitting sees the final payload.
- `ranking` array billed (`rankCost`); blocks fit into `budget − rankCost`.
- JSON overhead calibrated against real payload bytes (per-row, per-note, per-block constants).

**Mistake made (round 2, caught here):** constants were calibrated for object rows, then rows became strings — ledger overstated again (max drift 51%). Recalibrated to string-row costs; drift ≤6% after.

**Mistake made (critical, round 2, caught here):** after neighbor rows became strings, `dedupeLabels` still read `nb.label` → `undefined` for every row; the first row added `undefined` to the seen-set and **all later rows were dropped as duplicates** (blocks showed 1 neighbor instead of 35, later blocks 0). Same bug class in the MMR note-dedupe loop calling `.text` on string notes, and `fitBlock` still using pre-compact cost constants (+14/+16). All fixed: `dedupeLabels` handles both shapes, MMR uses `wordSet(n)` on strings, `fitBlock`/`notesCost`/`headerOnlyFit` mirror `blockCost` exactly.

**New allocation:** fair-share budgeting — rank-1 may use 2× its share, later blocks get `remaining/blocksLeft`. Previously one note-heavy hub ate the budget and tail hits were dropped entirely (2/5 blocks shipped → 5/5).

**Result:** real payload 1,265–1,457 tok/call (from ~4,600–5,100), ledger drift ≤6%, 0/5 over budget, 94–97% savings vs full-fat (24–48k tok per recall on the imported graph).

---

## Round 4 — Quality evaluation + critical search fix

**What:** Verify ≥90–95% context retention with ground truth, not vibes. New `tools/eval-quality.js`: 10 golden queries with expected facts, fact-retention / top-hit / blocks metrics across budgets 1500/800/400, plus /api/graph and layout perf checks.

**First run: FAIL — fact retention 19%, top hits 30%.**

**Root cause (the most serious bug of the whole effort):** `search()` scored `score += degree`. The symbol import inflated hub degrees to 300+, so deepseek-harness and pomegranate files outranked every relevant node for *every* multi-word query — "rust overlay window crate" returned a Swift editor file; results were nearly query-independent. It had been silently corrupting recall tops since the import (earlier "successful" spot checks compared against the same broken baseline, so the regression was invisible).

**Fix:** degree bonus capped at `min(8, log2(1 + deg))` and gated on lexical relevance (`score > 0`).

**Second fix:** symbol hits now ship their parent file block immediately after them (`defines` edge → file). A function's neighbors are its usages; the sibling symbols defined in the same file are the context that makes the hit navigable. Parents are appended after ranked hits, never displace them. Wired into all three paths in `recallContext` (full-fat, rankCost, budget loop) so the savings denominator stays consistent.

**Eval harness fixes:** two "misses" were over-strict expectations, not ranking bugs — "budget recall context tokens saved" legitimately ranks a decision node about budgeted recall #1, "flashcard srs review deck" ranks the `flashcarddeck` function #1. `expect` now accepts a list; also fixed the eval process hanging (undici keep-alive sockets vs `process.exitCode`).

**Result: PASS at every budget.**

| budget | fact retention | top hits | 5-blocks | avg rows | avg payload | latency |
|---|---|---|---|---|---|---|
| 1500 | 95% | 100% | 100% | 94 | 980 tok | 56–98ms |
| 800 | 95% | 100% | 100% | 77 | 876 tok | ~63ms |
| 400 | 95% | 100% | 100% | 67 | 832 tok | ~62ms |

Graceful degradation confirmed: payload gets leaner at low budgets, never gutted (blocks don't drop, only surplus neighbor rows).

**Performance:** recall 56–98ms; `/api/graph` 16.5KB→16.4MB in 165ms (full symbol graph; UI-only one-time load, not the token path); layout `ready`, 9,866 positions; health 9,866/31,027.

---

## Known issues / accepted tradeoffs

1. **`saveTimer` fact miss** (95%, not 96–100%): among equal bond weights, trimming keeps the alphabetically-first rows; `saveTimer` lost the tie under budget pressure. Legit budget tradeoff, threshold met.
2. **`/api/graph` is 16MB** (was ~1.5MB pre-import): long absolute-path ids repeated across nodes and edges. Not the token path; 165ms server-side. Compacting (edge tuples, short ids) would need UI changes — deferred.
3. **Old MCP memhub processes** started before the change reject `function`/`variable` node types until their host agent restarts. HTTP API on 127.0.0.1:4777 is the safe write path; never write `store.json` directly.
4. **Server lifecycle quirk:** a supervisor auto-respawns memHub on port 4777 and often wins the bind race; after killing the listener, wait and re-check `/api/health` rather than trusting the background shell's exit code (background relaunches frequently report exit 1 EADDRINUSE while the supervisor's instance is fine).
5. **Search is a linear scan** (~10k nodes) — currently 56–98ms, fine; swap in an inverted index only if the store grows well past this.
6. **Stale-baseline trap (process lesson):** every spot check in rounds 2–3 reused tops from earlier runs as the regression reference — those tops were themselves corrupted by the degree bug. The eval with independent ground truth is what caught it.

---

## Ledger milestones (honest accounting)

- Pre-optimization: ~4,600–5,100 real tok/call.
- Fiction peak: ledger claimed `used: 16` while shipping 38 neighbor rows (~5k real).
- Final (budget 1500, 5-query suite): 634–1,421 real tok/call, **96–98% saved**, drift ≤6%, 0/5 over budget.
- Recorded sessions: `codegraph-pre` (pre-import), `codegraph-post`–`post7` (buggy-fiction eras), `codegraph-v2`/`v3` (recalibrated), `codegraph-final`. Use fresh session ids for new tests.

## Backups

- `server/data/backup-2026-11-15T09-03-38-111Z.json`
- `server/data/backup-2026-11-15T23-54-05-002Z.json`
- `server/data/backup-2026-11-16T07-05-33-916Z.json` (final)

## Round 5 — Install everywhere + release v1.3.0 (2026-11-16)

- MCP handshake re-verified (initialize/tools-list/tools-call) against the live
  server: 10 tools, version 1.3.0.
- `install.ps1` extended from 4 harnesses to 9: added Gemini CLI,
  Antigravity IDE (`~/.gemini/antigravity-ide/mcp_config.json`), Claude Desktop,
  VS Code / Copilot, Copilot CLI. New `-SkipGemini`, `-SkipAntigravity`,
  `-SkipClaudeDesktop`, `-SkipVSCode`, `-SkipCopilot` flags. `JsonReplace` now
  strips UTF-8 BOM before parsing (PS 5.1 `ConvertFrom-Json` fails on it; the
  existing configs all had BOMs). Installer run verified; all 9 configs parse
  and contain memhub; Codex TOML has exactly one block (no dupes).
- Version bumped 1.0.0/1.1.0 → 1.3.0 (package.json, package-lock.json, api.js
  health, mcp.js serverInfo, plugin.json, marketplace.json).
- README/INTEGRATION rewritten for public use: per-harness config for all 9,
  code-graph section, measured quality numbers, personal paths removed.
- E2E suite: 54/54 pass (was 53/54). Two real bugs fixed on the way:
  1. **Budget cap violation on tiny budgets** — `rankCost` (the ranking array)
     was billed into `used` but blocks were budgeted with a `MIN_BUDGET` floor,
     so a budget-300 recall reported 455 used. Fix: trim the hit list until
     every remaining hit can fund a ≥70-token block, drop the block-budget
     floor to 40, slice the top note to its allowance, and drop the old
     120-token `fitBlock` floor to 48 (header + a few rows).
  2. **Ranking array outran the ledger** — the response shipped all 5 ranking
     rows while `recallContext` had internally trimmed to 2 blocks. Now
     `recallContext` returns `rankedHits` and `/api/recall` ships exactly that
     as `ranking`, so payload and ledger agree.
- One latent test bug fixed: the truncation-marker assertion read `n.text` on
  string notes (budget-mode notes are strings since round 2).
- Final quality (eval, all budgets): 1500 → 95%/100%/100% blocks (~1,000 tok);
  800 → 95%/100%/100% (~810 tok); 400 → 90%/100%/90% (~440 tok). Honest at
  every budget: payload ≈ budget, hits trimmed visibly in `ranking`.
- Backups: `backup-2026-11-16T07-05-33-916Z.json`.

## Round 6 — Savings dashboard + single-writer ledger (2026-11-17)

- **Savings dash in the graph UI** (Dashboard button): totals row (saved /
  spent / calls / saved% / agents / sessions), saved-vs-spent stacked bar, and
  per-agent groups — each agent's totals with its own bar plus its session
  rows (calls, used, saved, saved %, last use). Current tab highlighted.
- **Agent attribution**: `MEMHUB_AGENT` env stamped per harness by install.ps1
  (cursor, gemini-cli, antigravity, claude-desktop, vscode, copilot-cli; the
  claude/codex/opencode blocks keep their existing wiring), or an explicit
  `agent` recall arg. Sessions without a label group under "unlabeled".
  `/api/tokens` now returns an `agents` rollup over the session buckets.
- **Race found and fixed**: with several processes writing store.json, ledger
  records were lost — a process writing from a pre-flush snapshot clobbered
  another's just-flushed record (observed: HTTP record vanished after an MCP
  child wrote; retest with swapped timing lost the MCP record instead).
  Two attempts, one lesson:
  1. Immediate save on record: fixed nothing (the other process still wrote
     from a stale snapshot) and cost ~1s recall latency (16MB store write per
     call) — reverted.
  2. **Single writer**: new `POST /api/tokens/record`; MCP processes POST the
     ledger record to the hub when it's reachable (500ms timeout, direct
     store write as fallback), so only the HTTP server mutates the ledger.
     `recallContext({recordLedger:false})` lets MCP skip the internal record.
     3/3 overlapping HTTP+MCP races verified clean; latency back to 50-100ms.
- Kept `mergeForeignTokens` in store.js as belt-and-braces for direct writers.
- e2e: 56/56 (new: agent rollup via `?agent`, MCP→hub ledger record).
  Test env now pins `MEMHUB_URL` to the test server so e2e never pollutes a
  production ledger.
- Quality eval unchanged after all changes: PASS, 95/95/90% retention,
  100% top hits, latency 51-62ms.

## Round 7 — Cross-engine layout parity (2026-12-06)

- **Claim tested, not assumed.** New `tools/parity.js` (`npm run test:parity`)
  seeds one deterministic store (120 nodes, 384-d vectors in three clusters,
  project galaxies, real + kNN links), serves it from both engines, and
  compares `hash`, union links, and every coordinate. First run failed.
- **Three real bugs found and fixed:**
  1. **Rust parsed vectors as `f32`** — every cosine differed ~1e-9, so the
     hash and the whole map diverged. Stored vectors are `f64` now
     (`model.rs`, `layout.rs`, `graph.rs`, `layout_service.rs`, `embed.rs`).
  2. **`serde_json` default float parsing is ~1 ULP off** — enabling the
     `float_roundtrip` feature makes parsed vectors bit-identical to
     `JSON.parse`. One-ULP input error still changed the layout seed.
  3. **The port was not line-for-line:** JS clamped each displacement axis
     separately while Rust clamped radially, and JS seeded with
     `Math.cbrt/sin/cos`, whose libm/V8 rounding differs from Rust. Both
     engines now use a fixed binary-search `icbrt` and sphere rejection
     sampling (only `+ - * / sqrt`), and both clamp radially.
- `SEED_GEN` 2 -> 3 in both engines: positions changed, so cached maps are
  invalidated through the existing hash payload. `/api/layout` recomputes on
  the next request.
- Result: `[parity] ok: hash 05dfcba127bed3c0, 120 positions, 323 links,
  bit-identical`. JS e2e 56/56, Rust 11/11.

## Key files

- `server/src/graph.js` — search scoring, recall merge, budget recall engine (`budgetNeighbors`, `blockCost`, `fitBlock`, `dedupeLabels`, fair-share allocation, parent-file enrichment).
- `server/src/store.js` — `NODE_TYPES`, path-scoped symbol ids.
- `tools/codegraph.js` — importer + `--verify-only`.
- `tools/eval-quality.js` — golden-set quality/perf eval (exit 0 = PASS).
- `web/app.js`, `web/graph3d.js`, `web/index.html` — project filter, symbol colors.
