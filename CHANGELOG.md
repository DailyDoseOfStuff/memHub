# Changelog

## 2.2.0

### Added

- 2.2.0: installs update themselves. When an agent starts memHub over MCP,
  every memHub git checkout it can find (the running install, `~/.gemini`
  extension/plugin clones, Antigravity plugin clones, and Claude Code
  marketplace clones) fast-forwards to the default branch at most once an hour
  and rebuilds the Rust engine if `rust/` changed. Checkouts with local changes,
  on another branch, or that cannot fast-forward are left alone. Every provider
  wired by `install.ps1`/`memhub setup` launches that checkout, so one update
  covers Claude Desktop, Codex, Cursor, opencode, Gemini CLI, Antigravity,
  VS Code, Copilot CLI, and Freebuff Desktop. `memhub update` runs the check
  now; `MEMHUB_NO_UPDATE=1` turns it off.
- `memhub setup` turns on Claude Code auto-update for the memHub marketplace.
- Local HTTP API hardening: `/api/*` now requires a per-install token
  (`<data>/auth-token`, `X-MemHub-Token` or `Authorization: Bearer`), rejects
  non-loopback `Host` and cross-origin requests, drops wildcard CORS, and
  requires JSON content type on writes. `POST /api/exec` is opt-in
  (`MEMHUB_ALLOW_EXEC=1`).

- Neural view at `/`: a Rust graph renderer compiled to WebAssembly
  (`rust/ui`), drawn with WebGL2 as a wireframe brain or a spiral galaxy, with a
  HUD for recent edits, activity, vault stats, search, node details and live
  updates. `npm run build:ui`, `npm run test:ui`, `npm run bench:ui`.
- `bench/ui-seed.mjs` and `bench/ui.mjs`: synthetic large graphs and a timing
  run for the renderer.
- Terminal layer: `memhub run -- <cmd>` and MCP `memhub_exec` return only the
  input command plus compacted output, and MCP `memhub_compact` returns only
  the compacted text. The Rust compactor strips ANSI, progress bars, compiler
  and log noise while keeping errors and diagnostics; raw logs persist on
  failure, and saved tokens land in the global ledger. HTTP `POST /api/compact`
  and opt-in `POST /api/exec` mirror it.
- Live agent activity feed on `/` and `/classic.html`: per-session colours,
  project filter, failures in red, per-session call/token totals, and
  expandable terminal rows with the compacted output. The Rust server pushes
  events over `GET /api/events/wait` (long-poll); the feed falls back to
  polling.

### Changed

- The previous web UI moved to `/classic.html`.
- The Node static server serves `.wasm` as `application/wasm`.

## 2.1.0

Graph intelligence, shared by every surface (REST, MCP, CLI), plus code-graph
extraction quality. No schema break: older stores load unchanged.

### Added

- `server/src/analyze.js` - pure graph analysis: confidence-weighted hubs,
  deterministic greedy-modularity communities (no random seed), surprising
  cross-community links, import cycles, shortest path with weakest-hop
  confidence, per-node explain, scoped BFS query, and a combined summary.
- `server/src/export.js` - deterministic exports: JSON, standalone HTML, SVG,
  GraphML, Cypher, a markdown wiki, and an Obsidian vault (one file per node).
- REST: `GET /api/analyze`, `/api/god`, `/api/communities`, `/api/surprising`,
  `/api/cycles`, `/api/path`, `/api/explain`, `/api/scope`, `/api/export`.
- MCP: `memhub_god_nodes`, `memhub_communities`, `memhub_path`,
  `memhub_explain`, `memhub_analyze`, `memhub_export`.
- CLI: `analyze`, `god`, `communities`, `path`, `explain`, `query`, `export`.
- Edge confidence: `meta.confidence` is `EXTRACTED` (literal or explicit) or
  `INFERRED` (heuristic). Absent means `EXTRACTED`, so legacy stores are valid.
- Code graph emits literal `imports` edges between files (`import` / `require` /
  Python `from` / Rust `mod`, resolved relative specs) tagged `EXTRACTED`;
  word-usage links stay `used-in` / `INFERRED`.

### Changed

- README restructured around the query-instead-of-grep story: quickstart,
  capability and situation tables, measured benchmarks, install and MCP
  sections, limits, env vars, privacy and a full command reference. Added
  `docs/logo.svg` and `docs/graph-hero.svg`.
- `store.upsertEdge` accepts optional `meta`; `POST /api/edge` and the Rust
  engine pass it through, so confidence survives both engines.
- MCP runs on the JS implementation so analysis tools are available whichever
  engine serves HTTP. The Rust engine keeps the faster `serve` paths and answers
  the JS-only HTTP routes with `501` plus a hint (CLI, MCP or `MEMHUB_ENGINE=node`).
- `memhub mcp` no longer delegates to the Rust binary.
- Version 2.1.0 across `package.json`, the plugin manifests and `rust/Cargo.toml`.
- `GET /api/health` reports the package version instead of a hardcoded string.
- `tools/codegraph.js` and `tools/import.js` default to `process.cwd()` /
  `MEMHUB_TREE_ROOT` instead of a machine-specific path.
- Small communities fold into their strongest neighbour, so the wiki and the
  community list stay readable on a 10k-node code graph.

### Fixed

- Rust `upsert_edge` now persists `meta`, matching the JS contract.
- Repo is machine-neutral: personal paths removed from docs, eval sets and
  tools; only the marketplace manifests carry repo-relative references.

### Verified

- `node test.js`: 61 passed.
- `cargo test`: 7 unit + 4 integration passed.
- `npm run test:parity`: Node and Rust layout bit-identical
  (`hash 05dfcba127bed3c0`).
- Budgeted recall on the live 9,866-node graph: 400 tokens used, 3,216 full,
  88% saved, recorded in the token ledger.
