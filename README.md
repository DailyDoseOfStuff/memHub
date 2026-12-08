# memHub

Cross-model memory and knowledge-graph hub for AI coding agents. One shared brain
for Claude Code, Claude Desktop, opencode, Codex, Gemini CLI, Antigravity, Cursor,
VS Code / Copilot, Copilot CLI, or any MCP client - with a 3D interactive universe
web UI - everything local. Core is dependency-free; the semantic layer adds one
optional local embedding package. Apache-2.0. v2.1.

v2.1 adds **graph intelligence**: hubs, deterministic communities, surprising
links, import cycles, paths, per-node explain, scoped queries, and exports
(html/svg/graphml/cypher/wiki/Obsidian). See [CHANGELOG.md](CHANGELOG.md).

v2.0 adds a **Rust engine** (`rust/`) with isolated per-project graphs and a
read-only cumulative graph. The JS server stays as the reference and fallback;
when `rust/target/release/memhubd` exists, `memhub serve` delegates to it
automatically (`MEMHUB_ENGINE=node` forces JS). MCP stays on the JS
implementation so the graph-intelligence tools work with either engine.

v1.3 adds a **code knowledge graph**: the importer walks your source trees and
turns every function and module-level variable into a first-class node wired to
its files (`defines` / `used-in`), so agents recall *symbols*, not just files.
Budgeted recall ships ~1,000 tokens of context for a 24-48k token graph with
**95% fact retention and 100% top-hit accuracy** (measured by
`tools/eval-quality.js`, 10 golden queries, ground truth).

```
AI models --(MCP stdio)-- mcp.js --.
                                     +-- store.json  <-- the one shared memory file
browser --(HTTP :4777)-- api.js --'
        (Obsidian-style graph UI)         +-- server/data/store.json
```

## Install everywhere (marketplace / installer)

**npm (public edition)** - fresh install, data lives in `~/.memhub-graph`:

```powershell
npm install -g @dailydoseofstuff/memhub
memhub setup       # wires Claude Desktop, Claude Code, Cursor, opencode,
                   # Codex, Gemini, Antigravity, VS Code, Copilot CLI
memhub serve       # web UI + API on http://127.0.0.1:4777
```

`memhub setup` re-run after every `npm update -g` (the recorded mcp.js path
moves with the version). `memhub data` prints where your graph lives;
`MEMHUB_DATA` overrides it.

**Claude Code - plugin marketplace** (this repo IS the marketplace):

```powershell
claude plugin marketplace add DailyDoseOfStuff/memHub
claude plugin install memhub@memhub-marketplace
```

Gives every Claude Code session the 10 memHub MCP tools, the shared-brain skill
(`memhub-protocol`: recall before building, save decisions with origin), and the
`/remember <text>` command.

**Everything else - one installer** (Codex CLI, Cursor, opencode, Gemini CLI,
Antigravity IDE, Claude Desktop, VS Code / Copilot, Copilot CLI):

```powershell
git clone https://github.com/DailyDoseOfStuff/memHub
cd memHub
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

Idempotent, PowerShell 5.1 compatible, covers 9 harnesses. Skippable per tool:
`-SkipCodex`, `-SkipCursor`, `-SkipOpCode`, `-SkipGemini`, `-SkipAntigravity`,
`-SkipClaudeDesktop`, `-SkipVSCode`, `-SkipCopilot`, `-SkipClaude`. Full per-tool
JSON snippets: [INTEGRATION.md](INTEGRATION.md).

Then start the universe (server is optional; MCP tools work without it):

```powershell
docker compose up -d --build    # or: npm start
```

## Quickstart

```powershell
cd .\memHub         # repo root (anywhere you cloned it)
npm install        # once: local embedding model runtime (first run downloads ~23MB, then offline)
npm start          # web UI + REST API on http://127.0.0.1:4777
npm test           # e2e suite (own port + temp data dir, offline-safe)
```

Open http://127.0.0.1:4777 - a 3D universe of everything your models remember.
Semantically close context clusters into colour-coded groups; real edges always
render. Click a node for its notes and neighbours; double-click to focus its
2-hop neighbourhood; drag to orbit, wheel to zoom; `/` to search; `+ Node` to add.

## Docker (the container way)

Same `npm start` behavior, but isolated: web UI + API + embedding model run in one container; the data dir is bind-mounted so agent-side MCP (which stays on the host) shares the exact same memory file.

**Setup**

```powershell
cd <path-to-memhub>
# stop any host npm start first - the container takes port 4777
docker compose up -d --build     # first run: builds memhub:latest (~1-2 min)
docker compose logs -f memhub    # watch
docker compose down              # stop
```

Open http://127.0.0.1:4777 - same universe, now in its own container.

- **Ports**: published to `127.0.0.1:4777` only (loopback, the app has no auth - never port-forward it).
- **Data**: `./server/data` on the host IS the container's `/data`. store.json, backups, `llm-cache` (the ~23MB model download) all persist there across container rebuilds. No volume dance.
- **MCP agents**: unchanged. Claude Code / opencode / Cursor / Antigravity keep running `server\src\mcp.js` as a host process; the container's filesystem watcher converges with them in ~2s. Verified both directions.
- **Embedded model**: works inside the container (`/api/embed/status` -> `ready`). onnxruntime-node needs glibc, that's why the image is `node:24-slim` and NOT alpine.
- **Auto-start on reboot**: `restart: unless-stopped` is set; start Docker Desktop (Settings -> General -> Start when you log in) and memHub comes back with it.
- **Env knobs**: `MEMHUB_NO_EMBED=1` in docker-compose.yml to run vector-less; `MEMHUB_PORT` if you must move the host port (change the publish map, not CMD).

**Host standalone (the old way)** still works: `npm start`. Run one or the other, never both - they fight over 4777.

## Inter-model usage (the point)

Connect each tool to the same MCP server (they all read/write `server/data/store.json`):

- **Claude Code**: `claude mcp add memHub -- node "<repo>\server\src\mcp.js"` (or the plugin marketplace above)
- **Claude Desktop**: `mcpServers` in `%APPDATA%\Claude\claude_desktop_config.json`
- **opencode**: `mcp` block in `~/.config/opencode/opencode.json`
- **Codex CLI**: `[mcp_servers.memhub]` in `~/.codex/config.toml`
- **Gemini CLI**: `mcpServers` in `~/.gemini/settings.json`
- **Antigravity IDE**: `mcpServers` in `~/.gemini/antigravity-ide/mcp_config.json`
- **Cursor**: `~/.cursor/mcp.json`
- **VS Code / Copilot**: `servers` in `%APPDATA%\Code\User\mcp.json`
- **Copilot CLI**: `mcpServers` in `~/.copilot/config.json`

`install.ps1` does all of the above in one run.

Full details and JSON blocks: [INTEGRATION.md](INTEGRATION.md).

After that, context flows between models:

```
opencode session:  memHub_save_note("DB schema locked: users+v2 ids", tags:["decision"], model:"opencode")
                   memHub_link_nodes("project:myapp", "concept:user-schema")
Claude Code session:  memHub_neighborhood("project:myapp") -> sees the schema decision
                      memHub_find_nodes("user schema") -> finds it, builds on it
Antigravity:          same store, same graph, same notes
You in the browser:   watch it all accumulate live
```

## Code knowledge graph (your repositories, symbol-level)

`tools/codegraph.js` scans a folder of projects and imports every top-level
function/class and module-level variable as a `function:` / `variable:` node,
wired to its files by `defines` and `used-in` edges. Agents then recall symbols
directly - "which function upserts nodes" ranks the exact function first, and
its parent file's block ships the sibling symbols next to it.

```powershell
node tools\codegraph.js C:\path\to\projects            # full scan, commits
node tools\codegraph.js <root> --dry-run               # preview
node tools\codegraph.js <root> --only myproject        # one project
node tools\codegraph.js <root> --verify-only           # integrity check
```

- Node ids are path-scoped (`function:c:/.../store.js::upsertnode`) - no
  cross-project name collisions. Idempotent: re-run updates in place.
- Literal imports (`import`/`require`/Python `from`/Rust `mod`) become typed
  `imports` edges between file nodes (`EXTRACTED`); word-usage links are
  `used-in` (`INFERRED`), so the graph tells you what was read from the source
  and what was inferred.
- Capped per project (350 files shallow-first, 25 symbols/file, 10 vars/file,
  40 `used-in` edges) so huge trees stay fast; scale a repo down with
  `--max-files` / `--max-symbols`.
- The web UI gets a project filter (structural BFS over `contains`/`defines`/
  `used-in` only) and distinct colors for the new node types.
- Full run across a machine's projects: ~10k nodes / ~31k edges, `/api/graph`
  ~16MB, layout in <200ms.

## Recall quality (measured, not vibes)

`tools/eval-quality.js` runs 10 golden queries with ground-truth facts against
a live server and scores budgeted recall at budgets 1500 / 800 / 400, plus
graph/layout performance:

```
budget=1500: fact-retention=95% topHit=100% blocks-shipped=100% ~1,000 tok  <80ms
budget=800:  fact-retention=95% topHit=100% blocks-shipped=100%   ~810 tok
budget=400:  fact-retention=90% topHit=100% blocks-shipped=90%    ~440 tok
```

Token economics per budgeted recall: the full-fat payload of the same hits on
an imported graph costs 24-48k tokens; the budgeted payload ships ~1,000 -
**96-98% saved**, with an honest ledger (`GET /api/tokens`) that counts the
ranking array and final shipped blocks. Tight budgets keep the whole cap
honest by trimming the hit list (`ranking` in the response reflects exactly
what shipped) rather than silently overrunning.

## Graph intelligence (hubs, subsystems, paths, exports)

Beyond recall, the graph answers structural questions. The same pure functions
back the REST API, the MCP tools and the CLI, so every surface returns the same
answer:

- **God nodes / hubs** - confidence-weighted degree, structural edges
  (`defines`, `imports`, `calls`) count 1.5x.
- **Communities** - deterministic greedy-modularity partition (no seed), with
  size, cohesion and an LLM-free label taken from the community anchor. Tiny
  fragments fold into their strongest neighbour so the wiki stays readable.
- **Surprising links** - edges that bridge two communities, ranked so low-degree
  bridges beat hub noise.
- **Import cycles** - back-edge search over `imports`/`calls`/`depends-on`.
- **Path** - shortest connection between two nodes, ending with the weakest-hop
  confidence (`EXTRACTED` vs `INFERRED`).
- **Explain** - one node's type, community, degree, edge types and strongest
  neighbours.
- **Exports** - `json`, standalone `html`, `svg`, `graphml`, `cypher`,
  Obsidian vault and a markdown wiki. Deterministic output: same store, same
  bytes.

```powershell
memhub analyze                      # hubs + communities + cycles + bridges
memhub god --limit 20
memhub communities --limit 50
memhub path project:myapp concept:auth
memhub explain store.js
memhub query "where does recall trim the budget" --hops 1
memhub export html --out graph.html
memhub export wiki --out memhub-wiki
```

`memhub query` / `analyze` / `export` read `store.json` directly, so they work
whether the JS or Rust engine is serving HTTP.

## MCP tools (what models get)

| Tool | Args | Purpose |
|---|---|---|
| `memhub_recall` | `query, limit?, budget?, session?` | One-call context recall: matched nodes + their notes + neighbours. `budget` (tokens) caps the payload honestly: rank-ordered fair-share fill, near-duplicate notes deduped, compact `label*weight` neighbor rows, truncation marked `...(+N chars)`, and the hit list itself trimmed so ranking + blocks stay inside the cap. `session` groups the call in the token-savings ledger |
| `memhub_save_note` | `text, parent?, tags?, model?, session?` | Store a memory/fact/decision |
| `memhub_find_nodes` | `query, limit?` | Search the graph by label/notes |
| `memhub_get_node` | `id` | Full node: edges, neighbors, notes |
| `memhub_create_node` | `type, label, meta?` | project/file/function/variable/concept/person/decision/session |
| `memhub_link_nodes` | `source, target, type?, weight?` | Connect things (auto-creates missing nodes) |
| `memhub_neighborhood` | `id, hops?` | BFS subgraph around a node |
| `memhub_stats` | `{}` | Counts + most-connected nodes |
| `memhub_list_notes` | `parent?, q?, tag?` | Search notes |
| `memhub_backup` | `{}` | Full backup to `server/data/` |
| `memhub_god_nodes` | `limit?` | Hubs ranked by confidence-weighted degree |
| `memhub_communities` | `limit?` | Deterministic subsystems with cohesion |
| `memhub_path` | `from, to` | Shortest connection + weakest-hop confidence |
| `memhub_explain` | `id` | Node community, degree, neighbours |
| `memhub_analyze` | `god?, communities?, cycles?, surprising?` | Full structural report in one call |
| `memhub_export` | `format?` | json/html/svg/graphml/cypher/wiki/obsidian (large output truncated; use the REST route for the file) |

## CLI (humans / scripted agents)

```powershell
memhub analyze                      # structural report
memhub path project:myapp concept:auth
memhub export html --out graph.html
.\client\memHub.ps1 stats
.\client\memHub.ps1 notes "Chose SQLite over Postgres" -Model claude-opus-4 -Tags decision
.\client\memHub.ps1 find "auth"
.\client\memHub.ps1 link project:myapp concept:auth -Type depends-on
.\client\memHub.ps1 hops project:myapp 2
.\client\memHub.ps1 backup
```

## Universal project import (a whole folder tree)

`tools/import.js` scans a folder tree and builds the interconnection web:

```powershell
node tools\import.js                    # scan the current directory
node tools\import.js <root> --dry-run   # preview without writing
node tools\import.js <root> --max-files 20   # deeper per-project
```

- One `project:` node per top-level directory, `meta.path` points at the folder.
- Key files (README, package manifests, a few src files; default 12, `--max-files` to change) become `file:` nodes with `contains` edges; file ids encode the full relative path.
- The README head is stored as a `project-importer` note on the project, so embeddings cluster related projects in the 3D universe.
- Projects sharing >= 3 distinctive summary words get a weighted `related` edge; weaker legacy related edges are pruned on re-run.
- Idempotent: re-run anytime, updates in place, never duplicates.
- Set `MEMHUB_TREE_ROOT` to the scanned root to keep `codegraph.js` file ids relative to that tree; otherwise symbol file ids are project-rooted.

## Rust engine (optional, used automatically when built)

```powershell
cargo build --release --manifest-path rust/Cargo.toml
memhub serve        # delegates to rust/target/release/memhubd
memhub mcp          # stdio MCP tools (JS; analysis works on either engine)
memhub graphs       # isolated project graphs + cumulative "*"
memhub recompute-layout
```

- **Core parity, shared analysis.** Both engines implement the core REST
  surface in [CONTRACT.md](CONTRACT.md); MCP stays on the JS implementation so
  the graph-intelligence tools are available regardless of which engine serves
  HTTP. Layout math is a line-for-line port
  (mulberry32, SHA-1, 250 iterations, identical link order, libm-free seeding),
  verified bit-identical to `server/src/layout.js` by `npm run test:parity`
  (same store, hash + links + every coordinate compared). Rust also reads
  vectors with `serde_json/float_roundtrip` and stores them as `f64`, so cosine
  values match JavaScript to the last bit.
- **Per-project graphs are isolated.** Data lives in
  `<data>/graphs/<key>/store.json` (+ a fast `store.bin` cache) and a registry
  in `<data>/graphs.json`. MCP picks the nearest `.git`/`.memhub` project for
  its default graph; HTTP defaults to `default` or the first registered graph.
  The cumulative graph `*` merges all graphs read-only. Writes to `*` return
  400. Override with `MEMHUB_GRAPH`, `?graph=` or `X-MemHub-Graph`.
- **Measured locally** (`bench/`, 1,200 nodes / 2,700 edges / 3,600 notes,
  20 iterations each, same store):

  | endpoint | Node | Rust |
  | --- | ---: | ---: |
  | cold start | 188 ms | 145 ms |
  | search p50 | 7.7 ms | 4.7 ms |
  | budgeted recall p50 | 21.9 ms | 5.7 ms |
  | graph poll unchanged p50 | 1.3 ms | 0.56 ms |
  | layout cold | stale, ready in 5.7 s | ready in 0.78 s |
  | RSS median | 117 MB | 25 MB |

  Budgeted recall projected **91.3% fewer tokens** across 20 coding queries
  (294,544 -> 25,580), and 83.1% against the agent file re-read baseline
  (`bench/RESULTS-tokens.md`).
- **Embeddings stay compatible.** The Rust core never loads a model. It uses
  stored vectors, and can ask an optional sidecar for query vectors:
  `node server/src/embed-server.js` (default `http://127.0.0.1:4779/embed`)
  with `MEMHUB_EMBED_URL=http://127.0.0.1:4779/embed`.
- **Env:** `MEMHUB_ENGINE=node` force JS, `MEMHUB_BIN` alternate binary,
  `MEMHUB_GRAPH`, `MEMHUB_PORT`, `MEMHUB_BIND`, `MEMHUB_DATA`,
  `MEMHUB_EMBED_URL`. Rust serves gzip when the client sends
  `Accept-Encoding: gzip`.

## REST API

Core surface over HTTP (CORS *, local only): see [CONTRACT.md](CONTRACT.md).
Highlights: `GET /api/graph`, `GET /api/node/:id`, `POST /api/node`,
`POST /api/edge`, `POST /api/notes`, `GET /api/notes?q=&tag=`,
`GET /api/search?q=`, `GET /api/query/:id?hops=2`, `POST /api/backup`,
`GET /api/log`, `POST /api/sessions`.

Graph intelligence (JS reference engine): `GET /api/analyze`, `GET /api/god?limit=`,
`GET /api/communities?limit=`, `GET /api/surprising?limit=`,
`GET /api/cycles?limit=`, `GET /api/path?from=&to=`, `GET /api/explain?id=`,
`GET /api/scope?q=&hops=1&limit=5`, and
`GET /api/export?format=json|html|svg|graphml|cypher|wiki|obsidian`.
The Rust engine answers these with `501` and a hint: the same data is available
through the CLI and the MCP tools, and `MEMHUB_ENGINE=node memhub serve` serves
them over HTTP.

## Design notes

- **Semantic layer.** `server/src/embed.js` runs MiniLM-L6-v2 (`all-MiniLM-L6-v2`, Apache-2.0, 384-d) locally through `@xenova/transformers`. Vectors are computed on node/note writes, cached in `server/data/llm-cache`, and never leave the machine. Missing/stale vectors are backfilled in the background (startup + 60s sweeps). Set `MEMHUB_NO_EMBED=1` to run fully without the model (vector-less; the UI then uses real edges + type colours).
- **Deterministic 3D map.** `server/src/layout.js` turns the union graph into stable 3D coordinates (seeded PRNG + 250 fixed iterations, hash-checked): same data always produces the same universe, so the map is one place agents and sessions agree on. Served via `GET /api/layout`, persisted under `layout` in `store.json`, and used by the browser to seed node positions and re-use the server's union graph. See the DESIGN section in [CONTRACT.md](CONTRACT.md).
- **3D math.** Similarity = cosine over stored vectors; mutual top-6 neighbours above 0.35 become soft springs. Communities come from weighted label propagation over the union of real edges (weight 1) and similarity links (weight = cosine), so semantic clusters and hand-made structure share one layout. `web/vendor/3d-force-graph.min.js` is a pinned UMD build (three bundled) - no build step, no CDN.
- **Zero dependencies (core).** Node built-ins only for store/API/MCP; the embedding model package is the single optional add-on.
- **Token ledger + savings dash.** Budgeted recalls record full-vs-shipped cost per session and per agent (`MEMHUB_AGENT` env stamped by install.ps1, or an explicit `agent` arg). The web UI's Dashboard shows totals, a saved-vs-spent bar, and per-agent/per-session rollups; `GET /api/tokens` returns `all`, `sessions`, and `agents`. MCP processes POST records to the hub (`POST /api/tokens/record`) when it's up — the HTTP server is the single ledger writer, so concurrent agents never clobber each other's records.
- **Env vars:** `MEMHUB_PORT` (default 4777), `MEMHUB_DATA` (default: repo-local
  `server/data` when it has a store.json - the personal edition - else
  `~/.memhub-graph` for npm installs; used by tests), `MEMHUB_DEBUG` (stderr
  trace, tagged with pid), `MEMHUB_NO_EMBED=1` (disable embeddings),
  `MEMHUB_URL` (remote hub for client/MCP ledger records), `MEMHUB_AGENT`
  (harness label for the savings dash). Client reads `MEMHUB_URL` for a remote
  hub. Node >= 22.12 (or 24) required.
- **Two editions, one codebase.** Public: `npm i -g @dailydoseofstuff/memhub`,
  per-user data in `~/.memhub-graph`, `memhub setup` wires every harness.
  Personal: this repo, the pre-existing `server/data/store.json` graph, wired
  by `install.ps1`. Data-dir logic lives in `server/src/paths.js`.
- **One store per graph** (Rust: `<data>/graphs/<key>/store.json`; JS:
  `server/data/store.json`) - MCP processes and the web server are separate OS
  processes; a filesystem watcher keeps them coherent (~500ms), and writes are
  atomic (temp file + rename) with debounced saves. The Rust cumulative `*`
  graph merges all registered graphs at read time.
- **IDs are deterministic**: `concept:auth-system`, `file:c:/proj/src/app.js` -
  re-adding the same thing updates it instead of duplicating it.
- **Windows PowerShell 5.1 compatible** CLI.
- **Local-only by design**: binds 127.0.0.1, no auth. Do not port-forward it.

## Layout

```
memHub/
  server/src/index.js    HTTP entry (port 4777)
  server/src/engine.js   optional Rust engine handoff
  server/src/embed-server.js  optional embedding sidecar for Rust
  server/src/api.js      REST routes
  server/src/static.js   static file serving (no traversal)
  server/src/store.js    data layer + persistence + cross-process coherence
  server/src/graph.js    search / BFS / stats / backup
  server/src/layout.js   deterministic 3D positions (server-computed map)
  server/src/embed.js    local MiniLM embeddings (optional semantic layer)
  server/src/mcp.js      MCP stdio server (JSON-RPC 2.0)
  rust/src/              Rust engine (store, manager, graph, layout, HTTP, MCP)
  rust/tests/            isolation, cumulative read-only, layout, budget, MCP
  bench/                 Node-vs-Rust latency + token-savings harness
  web/                   3D universe SPA (vanilla, no build; vendored 3D lib)
  client/                PowerShell CLI
  tools/import.js        universal folder-tree importer (projects + files)
  tools/codegraph.js     symbol-level code importer (functions/variables)
  tools/eval-quality.js  golden-set recall quality + perf eval
  CONTRACT.md            exact data model + API spec
  INTEGRATION.md         per-tool MCP setup
```
