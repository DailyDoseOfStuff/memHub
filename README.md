<p align="center">
  <a href="https://github.com/DailyDoseOfStuff/memHub"><img src="docs/logo.svg" width="96" height="96" alt="memHub"/></a>
</p>

<h1 align="center">memHub</h1>

<p align="center">
  <strong>A local-first second brain and knowledge graph for AI coding agents.</strong>
  <br/>
  One shared memory across Claude Code, Codex, Cursor, opencode, Gemini CLI, Copilot, and any MCP client — built to cut redundant context reads and save tokens.
</p>

<p align="center">
  <a href="CONTRACT.md"><strong>API &amp; MCP Contract</strong></a> &nbsp;&middot;&nbsp;
  <a href="INTEGRATION.md"><strong>Client Setup</strong></a> &nbsp;&middot;&nbsp;
  <a href="bench/README.md"><strong>Benchmarks</strong></a> &nbsp;&middot;&nbsp;
  <a href="CHANGELOG.md"><strong>Changelog</strong></a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.0-blue" alt="License: MITNC-1.0"/></a>
  <img src="https://img.shields.io/badge/node-%3E%3D22.12-339933?logo=nodedotjs&logoColor=white" alt="Node 22.12+"/>
  <img src="https://img.shields.io/badge/version-2.2.0-0b7285" alt="Version 2.2.0"/>
  <img src="https://img.shields.io/badge/tests-65%20JS%20%2B%2060%20Rust-118d4f" alt="Tests"/>
  <img src="https://img.shields.io/badge/layout-bit--identical-6f42c1" alt="Layout parity"/>
</p>

---

## Why memHub?

AI coding assistants waste thousands of tokens re-reading the same source files, rediscovering architecture decisions, and losing context every time you switch sessions or models.

**memHub** stores projects, files, functions, decisions, notes, and sessions in a single local knowledge graph. Instead of feeding whole repositories or old transcripts into every prompt, agents query `memhub_recall` under a strict token budget and pull only the ranked nodes, notes, and relationships they need.

- **One shared brain across models.** Claude Code, Codex, Cursor, opencode, Gemini CLI, Antigravity, Copilot, and any MCP client read and write the same local graph.
- **Strict token-budgeted recall.** `memhub_recall` ranks matches (hybrid lexical + local MiniLM embeddings), deduplicates redundant notes, compresses neighbor rows, and stays inside your token cap while logging exact savings.
- **Explainable graph structure.** Every edge carries a confidence tag (`EXTRACTED` from source/explicit writes vs. `INFERRED` by heuristic resolution), so agents know what is verified fact vs. inferred context.
- **Zero-lag interactive visualizer.** Explore your knowledge graph from the **inside-out 3D Center View**, orbit in **3D Overview**, or switch to a **2D Top-Down Clustered Map** with live animations as agents add new nodes.
- **Local-first, zero build step.** Core server runs on Node built-ins only. All data, embeddings, and layouts stay on your machine.

<p align="center">
  <img src="docs/graph-hero.svg" alt="memHub interactive knowledge graph showing color-coded clusters, real edges, and node detail sidebar" width="900">
</p>

---

## Quick Start

Requires **Node.js 22.12+** (core tests also run on Node 18+).

```bash
npm install -g @dailydoseofstuff/memhub   # install the CLI
memhub setup                              # auto-register installed AI assistants
memhub serve                              # launch web UI + REST API on :4777
```

Open **http://127.0.0.1:4777**, then call `memhub_recall` from any connected assistant:

```json
memhub_recall { "query": "current project decisions", "budget": 1500 }
```

> [!IMPORTANT]
> **Local loopback only.** memHub binds to `127.0.0.1`, rejects non-loopback `Host`/cross-origin requests, and requires a per-install token (`<data>/auth-token`, sent as `X-MemHub-Token` or `Authorization: Bearer`) on `/api/*`. It is designed strictly for local use. Do not expose or port-forward port `4777`.

---

## Interactive Graph UI

`http://127.0.0.1:4777` opens the **neural view**: a Rust renderer compiled to WebAssembly (`rust/ui`, no dependencies, 142 KB) that draws your graph as a wireframe **brain** or a spiral **galaxy** with WebGL2. Rust does the layout, camera, picking and labels; a small JS file only feeds the GPU and the HUD (recent edits, activity, vault stats, search, node details, live updates).

| Key | What it does |
|---|---|
| `B` / `G` | Brain view / galaxy view (morphs between them) |
| Drag, right-drag, wheel | Orbit, pan, zoom |
| Click a node | Red links to its neighbours, details on the right |
| `/` | Search node labels and ids |
| `Space`, `R`, `F`, `Esc` | Spin, reset, focus selection, close |

Rebuild it with `npm run build:ui` (needs the `wasm32-unknown-unknown` Rust target); `npm run test:ui` and `npm run bench:ui -- <store.json>` test and time it. The prebuilt `web/memhub_ui.wasm` is committed, so serving needs no build step.

The previous UI, with editing, filters, the savings dashboard and backups, is at `/classic.html`. It is built with vanilla JS, vendored Three.js, and Canvas 2D—no bundler, no CDN calls, and GPU-batched rendering for smooth 60 FPS interaction.

| View / Control | Shortcut | What it does |
|---|---|---|
| **3D View (Inside Center)** | `V` | Places your viewpoint at the **center of the constellation** looking outward in 360&deg;—never boxed into a cube. |
| **3D View (Overview)** | HUD toggle | Smoothly pulls back to orbit the full 3D graph and inspect cross-project bridges. |
| **2D Clusters (Top-Down)** | `V` | Hardware-accelerated Canvas 2D top-down map spreading projects and semantic communities into clean, non-overlapping cluster islands with curved cross-cluster links. |
| **Live Node Animations** | Automatic | When an AI agent, importer, or `+ Node` adds new nodes, they pop in elastically with expanding ripple rings and highlighted edges. |
| **Re-center / Search** | `C` / `/` | Glide back to the center viewpoint or jump straight to any node. |
| **Token Savings Meter** | Top bar | Displays cumulative tokens saved across all active MCP agents and sessions; click **Dashboard** for per-agent rollups. |

---

## Verified Token Savings & Benchmarks

All token estimates use an engine-agnostic `ceil(chars / 4)` count over serialized JSON payloads.

| Benchmark | Result | Methodology |
|---|---|---|
| **Budgeted recall vs. full node context** | **91.3% tokens saved** (`292,864 -> 25,561`) | `bench/tokens.mjs`, 20 coding queries, 1,200-node seeded graph, `budget=1200` |
| **Budgeted recall vs. candidate file re-reads** | **83.1% tokens saved** (`151,500 -> 25,561`) | Same 20-query suite vs. 1,500 tok/file re-read baseline |
| **Live server token ledger (self-indexed repo)** | **84.9% tokens saved** (`114,393` saved / `20,282` used) | `GET /api/tokens` across 27 recalls on `memHub` (701 nodes, 2,304 edges) |
| **Budgeted recall vs. full-repo read** | **~374–965 tok/query** vs. **~209k tok** full repo | 63 source/doc files (`838 KB`) indexed via `tools/codegraph.js` |
| **Hybrid recall quality (with MiniLM embeddings)** | **95% fact retention, 100% top-hit** (`budget=1500/800`) | `tools/eval-quality.js` on indexed repo with embeddings enabled |
| **Node vs. Rust layout parity** | **Bit-identical** (`hash 05dfcba127bed3c0`) | `npm run test:parity` (mulberry32, SHA-1, 250 iterations) |
| **Rust engine performance** | **5.7 ms** recall p50, **25 MB** RSS | `bench/RESULTS.md` vs. Node (`21.9 ms` p50, `117 MB` RSS) |

> [!NOTE]
> Running with `MEMHUB_NO_EMBED=1` disables the local MiniLM embedding model and falls back to lexical token search. Token savings remain high (84–91%), while semantic paraphrase matching requires embeddings (`npm install` once to cache the ~23 MB ONNX model locally).

Full methodology and reproducible scripts live in [bench/README.md](bench/README.md), [bench/RESULTS.md](bench/RESULTS.md), and [bench/RESULTS-tokens.md](bench/RESULTS-tokens.md).

---

## Core Capabilities

| Capability | Details |
|---|---|
| **Cross-Model Shared Memory** | Unified local store for Claude Code, Claude Desktop, Codex, Cursor, opencode, Gemini CLI, Antigravity, VS Code Copilot, Copilot CLI, and Freebuff Desktop. |
| **Budgeted Context Recall** | Rank-then-fill assembly, Jaccard near-duplicate note pruning, compact neighbor rows (`label*weight`), and hard token ceiling enforcement. |
| **Terminal Output Compaction** | `memhub run -- <cmd>` or MCP `memhub_exec` runs a command and returns only `$ command` plus the compacted output (errors kept, ANSI/progress/log noise stripped). Raw log on failure; savings in the token dashboard. |
| **Codebase Graph Importer** | Built-in zero-dependency parser (`tools/codegraph.js`) for JS/TS, Python, Rust, and Swift extracting `contains`, `defines`, `used-in`, and `imports` edges. |
| **Graph Intelligence** | Structural hubs (*god nodes*), deterministic greedy-modularity communities, shortest-path confidence tracing, import cycle detection, and cross-cluster bridge discovery. |
| **Deterministic Exports** | Reproducible exports to standalone HTML, SVG, GraphML (Gephi/yEd/NetworkX), Cypher (Neo4j), Markdown Wiki, and Obsidian vaults. |
| **Multi-Process Coherence** | Atomic writes (temp file + rename) with filesystem watching (~500 ms convergence) so multiple MCP agents and the HTTP server stay in sync. |

---

## Example CLI Queries

```bash
# Explain a node's community, degree, notes, and edge confidence
memhub explain "store.js"

# Trace the shortest path and weakest-hop confidence between two nodes
memhub path "project:memhub" "concept:auth"

# Pull a scoped subgraph for a plain-language question
memhub query "where does recall trim the budget?" --hops 1

# Structural report: hubs, communities, cycles, and surprising bridges
memhub analyze

# Run a noisy command: agents see only the command line and the compacted output
memhub run -- cargo test
```

---

## Installation & Client Setup

### Option 1: npm (Recommended)

```bash
npm install -g @dailydoseofstuff/memhub
memhub setup
memhub serve
```

### Option 2: Claude Code Plugin Marketplace

```bash
claude plugin marketplace add DailyDoseOfStuff/memHub
claude plugin install memhub@memhub-marketplace
```

Installs all MCP tools, the `memhub-protocol` recall-first skill, and the `/remember <text>` command.

### Option 3: From Source

```bash
git clone https://github.com/DailyDoseOfStuff/memHub.git
cd memHub
npm install        # optional: installs @xenova/transformers for local embeddings
npm start          # starts web UI + REST API on http://127.0.0.1:4777
npm test           # 65 offline end-to-end tests + the auto-update suite
```

On Windows, `powershell -ExecutionPolicy Bypass -File .\install.ps1` auto-configures up to 10 AI coding harnesses in one pass.

<details>
<summary><strong>Supported MCP Clients &amp; Config Paths</strong></summary>

| Client | Configuration Path / Command |
|---|---|
| Claude Code | `claude mcp add memHub -- node "<repo>/server/src/mcp.js"` |
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` |
| Cursor | `~/.cursor/mcp.json` |
| opencode | `~/.config/opencode/opencode.json` |
| Codex CLI | `~/.codex/config.toml` |
| Gemini CLI | `~/.gemini/settings.json` |
| Antigravity IDE | `~/.gemini/antigravity-ide/mcp_config.json` |
| VS Code / Copilot | `%APPDATA%\Code\User\mcp.json` |
| Copilot CLI | `~/.copilot/config.json` |
| Freebuff Desktop | `~/.agents/mcp.json` (enable in Settings > Connectors) |

Full JSON/TOML snippets: [INTEGRATION.md](INTEGRATION.md).

</details>

<details>
<summary><strong>Docker Setup</strong></summary>

```bash
docker compose up -d --build
docker compose logs -f memhub
docker compose down
```

- Publishes `127.0.0.1:4777` only and bind-mounts `./server/data` to `/data` so host MCP clients share the exact same `store.json` and `llm-cache`.
- Do not run the Docker container and host `npm start` simultaneously on port `4777`.

</details>

---

## Auto-update

Each time an agent starts memHub over MCP, a background check (at most once an hour) updates every memHub checkout it finds, so a push to the default branch reaches existing installs on a later start. Both MCP engines (`server/src/mcp.js` for Node, `memhubd mcp` for Rust) run `tools/update.js`. `memhub setup` and `install.ps1` wire every provider below to that same checkout, so one fast-forward updates them all.

| Install | How it updates |
|---|---|
| Git checkout wired into Claude Desktop, Codex, Cursor, opencode, Gemini CLI, Antigravity, VS Code, Copilot CLI, or Freebuff Desktop | Fast-forwards to the default branch and rebuilds `memhubd` when `rust/` changed. Every provider launches the checkout's `memhubd`/`mcp.js`, so all of them pick up the update on next start |
| Harness clones in `~/.gemini/extensions`, `~/.gemini/config/plugins`, `~/.gemini/antigravity/plugins`, `~/.gemini/antigravity-cli/plugins`, and `~/.claude/plugins/marketplaces` | Pulled in the same pass when their `package.json` name is `@dailydoseofstuff/memhub` |
| Claude Code plugin (`memhub@memhub-marketplace`) | Claude Code marketplace auto-update, turned on by `memhub setup` / `install.ps1` (`extraKnownMarketplaces.memhub-marketplace.autoUpdate = true`). The plugin cache is a copy, so every release must bump the version in `package.json`, `.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json`, `rust/Cargo.toml`, and the `web/index.html` header |

A checkout with local changes, on another branch, or that cannot fast-forward is left alone. Run `memhub update` to check now and see each checkout's result (`updated: 2.2.0, engine rebuilt`, `skipped: local changes`, ...). Set `MEMHUB_NO_UPDATE=1` to turn the check off. Installs older than 2.2.0 need one manual `git pull`, plus `cargo build --release --manifest-path rust/Cargo.toml` if they run `memhubd`. Whatever is pushed to the default branch runs on every install, so protect that branch.

## MCP Tools Reference

Point any MCP client at `node <path-to-memhub>/server/src/mcp.js` (the MCP server reads the store directly and works even when the web UI is not running).

| Tool | Purpose |
|---|---|
| `memhub_recall` | Hybrid search returning ranked nodes, notes, and neighbors under a token budget |
| `memhub_save_note` | Save a decision, fact, or session note linked to a node |
| `memhub_find_nodes` / `memhub_get_node` | Search nodes or inspect full node details, edges, and provenance |
| `memhub_create_node` / `memhub_link_nodes` | Upsert typed nodes and create weighted, confidence-tagged edges |
| `memhub_neighborhood` | Bounded BFS subgraph around a node |
| `memhub_analyze` / `memhub_god_nodes` / `memhub_communities` | Structural hubs, subsystems, import cycles, and cross-cluster bridges |
| `memhub_path` / `memhub_explain` | Shortest path with weakest-hop confidence; single-node structural summary |
| `memhub_export` | Export graph to `json`, `html`, `svg`, `graphml`, `cypher`, `wiki`, or `obsidian` |
| `memhub_exec` / `memhub_compact` | Run a terminal command, or compact raw output, and return only the input and compacted output |
| `memhub_stats` / `memhub_list_notes` / `memhub_backup` / `memhub_graphs` | Statistics, filtered note lookup, backups, and multi-graph discovery |

Full schemas and REST routes: [CONTRACT.md](CONTRACT.md).

---

## Storage & Environment Variables

By default, data is stored in `~/.memhub-graph/` (or `server/data/` when present):

```text
~/.memhub-graph/
├── store.json            # nodes, edges, notes, sessions, layout cache, token ledger
├── auth-token            # per-install API token (auto-generated, 0600)
├── store.json.backups/   # timestamped backups
└── llm-cache/            # local MiniLM-L6-v2 ONNX model (~23 MB, downloaded once)
```

| Variable | Default | Description |
|---|---|---|
| `MEMHUB_PORT` | `4777` | HTTP server port |
| `MEMHUB_BIND` | `127.0.0.1` | Bind address (keep on loopback) |
| `MEMHUB_DATA` | `~/.memhub-graph` | Active data directory |
| `MEMHUB_TOKEN` | auto-generated | API token override (otherwise read from/written to `<data>/auth-token`) |
| `MEMHUB_ALLOWED_HOSTS` | unset | Comma-separated extra `Host` names allowed on the HTTP server |
| `MEMHUB_ALLOWED_ORIGINS` | unset | Comma-separated extra cross-origin `Origin` values allowed on `/api/*` |
| `MEMHUB_ALLOW_EXEC` | unset | Set to `1` to enable `POST /api/exec` (command execution over HTTP is off by default) |
| `MEMHUB_GRAPH` | Nearest `.git`/`.memhub` | Default isolated graph key (Rust engine) |
| `MEMHUB_ENGINE` | `auto` | Set to `node` to force the JS reference engine |
| `MEMHUB_NO_EMBED` | unset | Set to `1` to disable local embeddings (lexical-only mode) |
| `MEMHUB_URL` | `http://127.0.0.1:4777` | Target hub URL for CLI tools and token ledger sync |
| `MEMHUB_NO_UPDATE` | unset | Set to `1` to turn off auto-update |
| `MEMHUB_AGENT` | unset | Agent label for per-harness token-savings rollups |

---

## Project Structure

```text
memHub/
├── bin/memhub.js              # Global CLI entry point
├── server/src/                # Zero-dependency Node HTTP API, MCP server, layout, analysis, exports
├── rust/                      # Optional high-performance Rust engine (bit-identical layout parity)
├── web/                       # Vanilla SPA: 3D Center/Overview (Three.js) + 2D Clustered Map (Canvas)
├── tools/                     # Folder importer, codegraph parser, quality eval, parity verifier
├── bench/                     # Latency, memory, and token-savings benchmark suite
├── client/                    # PowerShell REST CLI
├── skills/ & commands/        # Claude Code recall-first protocol skill and /remember command
└── test.js                    # 65 end-to-end tests (auto-update suite lives in tests/)
```

---

## Contributing

Pull requests and issues are welcome. Please keep the Node core dependency-free, keep the web UI build-step-free, update [CONTRACT.md](CONTRACT.md) for any REST/MCP schema changes, and verify `npm test` (and `cargo test --manifest-path rust/Cargo.toml` when touching Rust code) before opening a PR.

## License

Licensed under MITNC-1.0. See [LICENSE](LICENSE).
