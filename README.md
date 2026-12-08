<p align="center">
  <a href="https://github.com/DailyDoseOfStuff/memHub"><img src="docs/logo.svg" width="96" height="96" alt="memHub"/></a>
</p>

<p align="center"><b>Docs:</b> <a href="CONTRACT.md">Contract</a> &nbsp;&middot;&nbsp; <b>Integration:</b> <a href="INTEGRATION.md">INTEGRATION.md</a> &nbsp;&middot;&nbsp; <b>Changes:</b> <a href="CHANGELOG.md">CHANGELOG.md</a></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache%202.0-blue" alt="License: Apache-2.0"/></a>
  <img src="https://img.shields.io/badge/node-%3E%3D22.12-339933?logo=nodedotjs&logoColor=white" alt="Node 22.12+"/>
  <img src="https://img.shields.io/badge/version-2.1.0-0b7285" alt="Version 2.1.0"/>
  <img src="https://img.shields.io/badge/tests-61%20JS%20%2B%2011%20Rust-118d4f" alt="Tests"/>
  <img src="https://img.shields.io/badge/layout-bit--identical-6f42c1" alt="Layout parity"/>
</p>

<p align="center">
  <b>One shared brain for every AI agent, and a code graph you can query.</b>
  <br/>
  memHub keeps projects, decisions, notes, files and symbols in a single local
  knowledge graph. Every model reads and writes the same memory, and every
  graph question has one deterministic answer.
</p>

<p align="center">
  <b>Code that remembers what every model learned.</b>
  <br/>
  Claude Code, opencode, Codex, Cursor, Gemini CLI, Antigravity, Copilot or any
  MCP client share context instead of repeating each other.
</p>

memHub turns your working context into a **knowledge graph** you can query
instead of grepping through files and re-reading old sessions.

- **Cross-model by design.** Writes from any agent land in one graph: projects,
  files, functions, variables, decisions and sessions. No per-tool silos.
- **Every edge is explained.** Each connection is tagged `EXTRACTED` (literal in
  the source or explicitly stored) or `INFERRED` (heuristic resolution), so you
  can tell what was read directly from what was inferred.
- **Local-first, zero build.** The core uses Node built-ins only. The graph, the
  vectors and the 3D map stay on your machine. The server is optional: the MCP
  tools read the store directly.

> [!NOTE]
> **Want recall before groping?** `memhub_recall` returns matched nodes, their
> notes and their neighbours under a token budget, and records the savings.
> Agents that call it first start from what another model already learned.

<p align="center">
  <img src="docs/graph-hero.svg" alt="memHub's 3D universe: a force-directed knowledge graph with colour-coded semantic clusters and a node detail panel" width="900">
</p>
<p align="center">
  <em>The memHub universe. Nodes are projects, files, symbols, decisions and notes; colour marks a semantic cluster; every real edge is drawn.</em>
</p>

**Get started** (30 seconds). Needs Node 22.12 or newer:

```bash
npm install -g @dailydoseofstuff/memhub   # the CLI
memhub setup                              # wire every installed assistant
memhub serve                              # web UI + REST API on :4777
```

Open http://127.0.0.1:4777. Then, in any connected assistant:

```
memhub_recall { "query": "current project decisions", "budget": 1500 }
```

That is the whole loop: one install, one graph, every assistant.

**One install, any assistant, any OS.** Claude Code, Claude Desktop, opencode,
Codex, Gemini CLI, Antigravity, Cursor, VS Code Copilot and Copilot CLI: see
[pick your platform](#install) and [INTEGRATION.md](INTEGRATION.md).

---

## What you get

```
~/.memhub-graph/            or server/data/ when it already exists
├── store.json              the graph: nodes, edges, notes, sessions, tokens
├── store.json.backups/     dated copies
└── llm-cache/              the local embedding model (~23 MB, downloaded once)
```

Plus, wherever you ask for them:

```
memhub-graph.html           standalone interactive graph (no server)
memhub-graph.svg            vector map for docs and slides
memhub-wiki/                one markdown page per node, linked internally
memhub-obsidian/            the same vault, ready for Obsidian
graph.graphml               GraphML for Gephi / yEd / networkx
graph.cypher                Cypher for Neo4j
```

The store keeps `version` and graph metadata alongside the data, so older
stores load without migration. Exports are deterministic: the same store
produces the same bytes.

**One install, any assistant, any OS.** Writes are local files, reads are local
calls, nothing leaves the machine: [pick your platform](#install).

---

## See it in action

Once the graph exists you query it instead of reading files. Example output,
memHub run over a small project:

```text
$ memhub explain "auth"
{
  "id": "concept:auth",
  "type": "concept",
  "degree": 14,
  "community": { "id": "c3", "key": "file:src/auth.js", "size": 9 },
  "notes": 3,
  "edgeTypes": { "imports": 4, "defines": 3, "used-in": 7 },
  "neighbors": [
    { "id": "file:src/auth.js", "label": "auth.js", "type": "file", "direction": "in", "confidence": "EXTRACTED" },
    { "id": "concept:token-refresh", "label": "token refresh", "type": "concept", "direction": "out", "confidence": "INFERRED" }
  ]
}

$ memhub path "project:myapp" "concept:auth"
{
  "from": "project:myapp",
  "to": "concept:auth",
  "hops": 2,
  "confidence": "EXTRACTED",
  "path": ["project:myapp", "file:src/auth.js", "concept:auth"]
}

$ memhub query "where does recall trim the budget?"
{
  "hits": [ { "id": "function:c:/…/recall.js::trim", "score": 42 } ],
  "nodes": [ "…" ],
  "edges": [ "…" ]
}
```

Every edge carries a **confidence tag** (`EXTRACTED` = explicit in the source,
`INFERRED` = derived by resolution). `memhub path` ends with the path's overall
confidence: that of its weakest hop. `memhub query` returns a scoped subgraph
for a plain-language question.

---

## What it does

| Capability | What you get |
|---|---|
| **Cross-model memory** | One store for Claude Code, opencode, Codex, Cursor, Gemini, Antigravity, Copilot and any MCP client |
| **Budgeted recall** | `memhub_recall` ships ranked nodes, notes and neighbours under a token cap, and records what it saved |
| **Most-connected components** | Confidence-weighted degree; structural edges (`defines`, `imports`, `calls`) count 1.5x, the hubs of the graph (also called *god nodes*) |
| **Subsystems** | A deterministic greedy-modularity partition (no seed) with size, cohesion and an LLM-free label |
| **Cross-file links** | Literal `imports` resolved between files in JS/TS, Python, Rust and Swift; `defines` / `used-in` for symbols |
| **Query, path, explain** | Ask a question, trace the path between two things, or explain one node, all against the stored graph |
| **Surprising links + cycles** | Edges that bridge two subsystems, ranked so low-degree bridges beat hub noise; import cycles for refactor work |
| **Exports** | HTML, SVG, GraphML, Cypher, a markdown wiki and an Obsidian vault, all deterministic |
| **Rationale stays** | Decisions, notes and sessions become first-class nodes linked to the work that produced them |
| **Local-first** | Node built-ins for the core; embeddings are the only optional add-on; nothing leaves the machine |

---

## When to reach for memHub

Reach for the graph when you need continuity or structure, not just file reads:

| Situation | What to ask memHub |
|---|---|
| Starting a new session | "What did the last model decide about this project?" |
| Joining an unfamiliar project | "Which components are the hubs, and how do they connect?" |
| Changing a shared component | "What depends on this file or symbol?" |
| Investigating a bug | "Show the path between this endpoint and storage." |
| Reviewing an old decision | "Why was this approach chosen, and what cites it?" |
| Handing work to another model | "Save this decision and link it to the project." |

---

## Benchmarks: 100% top-hit, 88% tokens saved

| Measurement | Result | How |
|---|---|---|
| Recall quality, budget 1500 | **95% fact retention, 100% top-hit** | `tools/eval-quality.js`, 10 golden queries, ground truth |
| Recall quality, budget 800 | **95% fact retention, 100% top-hit** | same harness |
| Recall quality, budget 400 | **90% fact retention, 100% top-hit** | same harness |
| Live budgeted recall | **400 used vs 3,216 full (88% saved)** | `GET /api/tokens`, 9,866-node graph |
| Projected over 20 coding queries | **91.3% fewer tokens** (294,544 -> 25,580) | `bench/RESULTS-tokens.md` |
| Against the agent file re-read baseline | **83.1% fewer tokens** | same harness |
| Layout, Node vs Rust | **bit-identical** (`hash 05dfcba127bed3c0`) | `npm run test:parity` |
| Rust engine, cold start | **145 ms vs 188 ms** Node | `bench/RESULTS.md` |
| Rust engine, budgeted recall p50 | **5.7 ms vs 21.9 ms** Node | same bench |
| Rust engine, RSS median | **25 MB vs 117 MB** Node | same bench |

Full method and per-endpoint tables: [bench/RESULTS.md](bench/RESULTS.md) and
[bench/RESULTS-tokens.md](bench/RESULTS-tokens.md).

---

## Documentation

- **[CONTRACT.md](CONTRACT.md)**: data model, every REST route, every MCP tool
- **[INTEGRATION.md](INTEGRATION.md)**: JSON snippets for each assistant
- **[CHANGELOG.md](CHANGELOG.md)**: what changed in 2.1.0
- **[bench/](bench/)**: latency and token-savings harness
- **[skills/memhub-protocol/SKILL.md](skills/memhub-protocol/SKILL.md)**: the
  recall-first protocol an agent follows

---

## Prerequisites

| Requirement | Minimum | Check | Install |
|---|---|---|---|
| Node.js | 22.12 (or 24) | `node --version` | [nodejs.org](https://nodejs.org) |
| Rust *(optional engine)* | stable | `cargo --version` | [rustup.rs](https://rustup.rs) |
| Docker *(optional)* | any recent | `docker --version` | [docker.com](https://www.docker.com/products/docker-desktop/) |

**Windows quick install:**
```powershell
winget install OpenJS.NodeJS.LTS
```

**macOS quick install (Homebrew):**
```bash
brew install node
```

---

## Install

> [!IMPORTANT]
> **Local only.** The server binds `127.0.0.1`, has no authentication and must
> never be port-forwarded. The graph is your working memory.

**Install methods** (pick one):

```bash
npm install -g @dailydoseofstuff/memhub   # recommended, public edition
npx @dailydoseofstuff/memhub serve        # try without installing
```

Then run `memhub setup` once. It detects installed assistants and registers the
MCP server, so there is no per-assistant setup. Open an assistant and call
`memhub_recall`.

**Claude Code plugin marketplace** (this repo is the marketplace):

```powershell
claude plugin marketplace add DailyDoseOfStuff/memHub
claude plugin install memhub@memhub-marketplace
```

That gives every Claude Code session the 17 memHub MCP tools, the shared-brain
skill (`memhub-protocol`: recall before building, save decisions with origin),
and the `/remember <text>` command.

**Everything else, one installer** (Codex CLI, Cursor, opencode, Gemini CLI,
Antigravity IDE, Claude Desktop, VS Code / Copilot, Copilot CLI):

```powershell
git clone https://github.com/DailyDoseOfStuff/memHub
cd memHub
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

Idempotent, PowerShell 5.1 compatible, covers 9 harnesses. Skip per tool with
`-SkipCodex`, `-SkipCursor`, `-SkipOpCode`, `-SkipGemini`, `-SkipAntigravity`,
`-SkipClaudeDesktop`, `-SkipVSCode`, `-SkipCopilot`, `-SkipClaude`. Exact JSON
blocks: [INTEGRATION.md](INTEGRATION.md).

Then start the universe (the server is optional; MCP tools work without it):

```powershell
git clone https://github.com/DailyDoseOfStuff/memHub
cd memHub
npm install        # once: embedding runtime (first run downloads ~23 MB, then offline)
npm start          # web UI + REST API on http://127.0.0.1:4777
npm test           # e2e suite, own port + temp data dir, offline-safe
```

<details>
<summary><b>Pick your platform</b> (9 assistants, click to expand)</summary>

| Platform | Config file |
|---|---|
| Claude Code | `claude mcp add memHub -- node "<repo>/server/src/mcp.js"` |
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` |
| opencode | `~/.config/opencode/opencode.json` |
| Codex CLI | `~/.codex/config.toml` |
| Gemini CLI | `~/.gemini/settings.json` |
| Antigravity IDE | `~/.gemini/antigravity-ide/mcp_config.json` |
| Cursor | `~/.cursor/mcp.json` |
| VS Code / Copilot | `%APPDATA%\Code\User\mcp.json` |
| Copilot CLI | `~/.copilot/config.json` |

</details>

<details>
<summary><b>Docker (the container way)</b> (click to expand)</summary>

Same behavior as `npm start`, isolated: web UI + API + embedding model run in one
container; the data dir is bind-mounted so host-side MCP shares the exact same
memory file.

```powershell
cd <path-to-memhub>
# stop any host npm start first: the container takes port 4777
docker compose up -d --build     # first run builds memhub:latest (~1-2 min)
docker compose logs -f memhub
docker compose down
```

- **Ports**: published to `127.0.0.1:4777` only.
- **Data**: `./server/data` on the host is the container's `/data`. store.json,
  backups and `llm-cache` persist across rebuilds.
- **MCP agents**: unchanged. They keep running `server/src/mcp.js` on the host;
  the filesystem watcher converges in about 2 s.
- **Embedded model**: onnxruntime-node needs glibc, so the image is
  `node:24-slim`, not alpine.
- **Auto-start**: `restart: unless-stopped` is set.
- **Env knobs**: `MEMHUB_NO_EMBED=1` to run vector-less; `MEMHUB_PORT` changes
  the host port (edit the publish map, not CMD).

Run the container or the host process, never both: they fight over 4777.

</details>

---

## Make your assistant always use memHub

`memhub setup` writes the MCP registration and can install the skill. The skill
teaches the recall-first loop: query before assuming, save decisions with their
origin, avoid duplicating what another model already knows.

The same guidance works through MCP alone: call `memhub_recall` at session
start, `memhub_save_note` when a decision is locked, and `memhub_analyze` when
the question is structural.

`memhub setup` re-run after every `npm update -g`: the recorded `mcp.js` path
moves with the version. `memhub data` prints where your graph lives;
`MEMHUB_DATA` overrides it.

### CLI skill or MCP tools?

| Setup | Guidance to use | Query access |
|---|---|---|
| Installed skill (`memhub-protocol`) | The skill text written by setup | Call the memHub MCP tools in-process |
| MCP client with no skill | The tool descriptions returned by `tools/list` | Call the listed MCP tools; the server reads the store directly |

Both describe the same protocol. Use the one your assistant can actually reach.

---

## Connect your agent over MCP

Point any MCP-capable agent at the stdio server:

```json
{
  "mcpServers": {
    "memHub": {
      "command": "node",
      "args": ["<path-to-memhub>/server/src/mcp.js"]
    }
  }
}
```

No server process needed: the MCP server imports the store directly, so it works
even when the web UI is not running. Once connected, an agent gets these tools:

| Tool | What it does |
|---|---|
| `memhub_recall` | Ask a question, get matched nodes + notes + neighbours under a token budget |
| `memhub_save_note` | Store a memory, fact or decision and link it to a node |
| `memhub_find_nodes` / `memhub_get_node` | Search labels and notes; read one node with edges and notes |
| `memhub_create_node` / `memhub_link_nodes` | Create a typed node; connect two things (missing nodes are created) |
| `memhub_neighborhood` | BFS subgraph around a node |
| `memhub_stats` | Counts and most-connected nodes |
| `memhub_list_notes` / `memhub_backup` | Search notes; write a full backup |
| `memhub_god_nodes` / `memhub_communities` | Hubs ranked by confidence-weighted degree; deterministic subsystems |
| `memhub_path` / `memhub_explain` | Shortest connection + weakest-hop confidence; one node's community, degree and neighbours |
| `memhub_analyze` | Hubs, communities, cycles and surprising links in one call |
| `memhub_export` | json / html / svg / graphml / cypher / wiki / obsidian |
| `memhub_graphs` | Discover isolated project graphs and the cumulative view |

Every tool accepts an optional `graph` key. Full argument lists:
[CONTRACT.md](CONTRACT.md).

---

## What's in the graph

Node types: `project`, `file`, `function`, `variable`, `concept`, `person`,
`decision`, `session`, plus anything you create.

Edge types include `contains`, `defines`, `used-in`, `imports`, `calls`,
`depends-on`, `related`, `supports`, `shaped` and `justified-by`. Edges accept
`meta.confidence`:

| Tag | Meaning |
|---|---|
| `EXTRACTED` | Literal in the source, or explicitly stored by an agent |
| `INFERRED` | Derived by resolution or word usage |
| *(absent)* | Treated as `EXTRACTED`, so older stores stay valid |

IDs are deterministic (`concept:auth-system`, `file:c:/proj/src/app.js`,
`function:…/store.js::upsertnode`): adding the same thing updates it instead of
duplicating it. Symbol ids are path-scoped, so two projects can define
`main()` without colliding.

---

## What files it handles

`tools/codegraph.js` parses nine source extensions with built-in regex/AST
heuristics (no tree-sitter, no Python):

| Language | Extensions | Import edges |
|---|---|---|
| JavaScript / TypeScript | `.js`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.jsx` | `import` / `require` |
| Python | `.py` | `from` / `import` |
| Rust | `.rs` | `mod` |
| Swift | `.swift` | module imports are not file edges |

Everything else can still be imported as files, folders and projects with
`tools/import.js`. Binary, vendored and generated directories are skipped by a
fixed ignore list (`node_modules`, `.git`, `dist`, `build`, `target`, `vendor`,
`__pycache__`, `.venv`, `assets`, `data` and similar).

---

## Common commands

```bash
memhub serve                       # web UI + REST API on :4777
memhub setup                       # wire every installed assistant
memhub import <dir>                # folder tree -> project/file nodes
memhub codegraph <root>            # source tree -> function/variable nodes
memhub analyze                     # hubs + communities + cycles + bridges
memhub god --limit 20
memhub communities --limit 50
memhub path "project:myapp" "concept:auth"
memhub explain "store.js"
memhub query "where does recall trim the budget?" --hops 1
memhub export html --out graph.html
memhub export wiki --out memhub-wiki
memhub export obsidian --out memhub-obsidian
memhub backup
memhub data
memhub graphs                      # Rust engine: isolated graphs + cumulative *
memhub recompute-layout            # Rust engine: rebuild the 3D map
```

---

## Limits

- **Layout recompute** takes about 60 s on a 10,000-node graph with all cores
  busy. It runs off-thread; `/api/layout` serves the previous map with
  `status: "stale"` until the new one is stored.
- **Community detection** is a single greedy-modularity pass with resolution
  0.08; small fragments fold into their strongest neighbour. It is deterministic
  and fast, not a Leiden implementation.
- **Import caps**: 350 files per project (shallow-first), 25 symbols/file, 10
  variables/file, 40 `used-in` edges. Scale down with `--max-files` /
  `--max-symbols`.
- **Rust HTTP** implements the core routes, not the analysis/export routes. Those
  return `501` with a hint: use the CLI, MCP, or `MEMHUB_ENGINE=node memhub serve`.
- **Exports** of a 10k-node graph are large (about 3 MB for SVG/HTML). Prefer
  the wiki or Obsidian output for browsing.

---

## Ignoring files

The importers skip a fixed list of noisy directories: `.git`, `node_modules`,
`dist`, `build`, `out`, `target`, `bin`, `obj`, `vendor`, `__pycache__`,
`.venv`, `venv`, `.next`, `coverage`, `assets`, `.cache`, `site-packages`,
`data`, `backup`, and any directory whose name starts with `.`.

`tools/import.js` also stores the README head as a note, so related projects
cluster in the 3D universe.

---

## Team setup (one graph per project)

The Rust engine isolates project graphs:

- Data lives in `<data>/graphs/<key>/store.json` (plus a fast `store.bin` cache)
  and a registry in `<data>/graphs.json`.
- MCP picks the nearest `.git` / `.memhub` project for its default graph; HTTP
  defaults to `default` or the first registered graph.
- The cumulative key `*` merges every graph read-only. Writes to `*` return 400.
- Override with `MEMHUB_GRAPH`, `?graph=` or `X-MemHub-Graph`.

The JS engine uses one `store.json` per data dir instead. Both engines share the
same file format, so you can move a store between them.

---

## Using the graph directly

The web UI at http://127.0.0.1:4777 is a 3D universe: semantically close context
clusters into colour-coded groups, real edges always render, click a node for its
notes, double-click to focus its 2-hop neighbourhood, drag to orbit, wheel to
zoom, `/` to search, `+ Node` to add.

REST highlights (full list in [CONTRACT.md](CONTRACT.md)):

```text
GET  /api/graph                  full graph + notes
GET  /api/graphs                 registered graphs
GET  /api/layout                 deterministic 3D map
GET  /api/search?q=              ranked nodes
GET  /api/recall?q=&budget=      budgeted recall
GET  /api/tokens                 savings ledger
GET  /api/analyze                hubs, communities, cycles, bridges
GET  /api/god                    ranked hubs
GET  /api/communities            subsystems
GET  /api/path?from=&to=         shortest connection
GET  /api/explain?id=            one node's structure
GET  /api/export?format=         json/html/svg/graphml/cypher/wiki/obsidian
POST /api/node  /api/edge  /api/notes  /api/backup  /api/tokens/record
```

The analysis and export routes are served by the JS reference engine. The same
functions back the CLI and the MCP tools, so the answers are identical whichever
surface you use.

### How it works

- **Semantic layer.** `server/src/embed.js` runs MiniLM-L6-v2
  (`all-MiniLM-L6-v2`, Apache-2.0, 384-d) locally through
  `@xenova/transformers`. Vectors are computed on writes, cached in
  `llm-cache`, and never leave the machine. Missing vectors are backfilled in the
  background. `MEMHUB_NO_EMBED=1` runs vector-less.
- **Deterministic 3D map.** `server/src/layout.js` turns the union graph into
  stable coordinates (seeded PRNG, 250 fixed iterations, hash-checked). Same
  data, same universe. Served by `/api/layout` and persisted in `store.json`.
- **3D math.** Similarity is cosine over stored vectors; mutual top-6 neighbours
  above 0.35 become soft springs. Communities in the view combine real edges
  with similarity links, so semantic clusters and hand-made structure share one
  layout. The vendored 3D library is a pinned UMD build: no build step, no CDN.
- **One store per graph.** MCP processes and the web server are separate OS
  processes; a filesystem watcher keeps them coherent (about 500 ms), and writes
  are atomic (temp file + rename) with debounced saves.
- **Token ledger.** Budgeted recalls record full-vs-shipped cost per session and
  per agent (`MEMHUB_AGENT`, or an explicit `agent` arg). The UI shows totals, a
  saved-vs-spent bar and rollups; `GET /api/tokens` returns `all`, `sessions` and
  `agents`. The HTTP server is the only ledger writer, so concurrent agents do
  not clobber each other's records.

---

## Environment variables

| Variable | Default | Effect |
|---|---|---|
| `MEMHUB_PORT` | `4777` | HTTP port |
| `MEMHUB_BIND` | `127.0.0.1` | Bind address; keep it loopback |
| `MEMHUB_DATA` | repo `server/data` if it has a store, else `~/.memhub-graph` | Data directory |
| `MEMHUB_GRAPH` | nearest `.git` / `.memhub` project | Default graph key |
| `MEMHUB_ENGINE` | auto | `node` forces the JS engine |
| `MEMHUB_BIN` | `rust/target/release/memhubd` | Alternate Rust binary |
| `MEMHUB_NO_EMBED` | unset | `1` disables the embedding model |
| `MEMHUB_EMBED_URL` | `http://127.0.0.1:4779/embed` | Embedding sidecar for Rust |
| `MEMHUB_URL` | `http://127.0.0.1:4777` | Remote hub for client and ledger records |
| `MEMHUB_AGENT` | unset | Harness label in the savings dashboard |
| `MEMHUB_DEBUG` | unset | stderr trace, tagged with pid |
| `MEMHUB_TREE_ROOT` | unset | Root for stable file ids in `codegraph.js` |

---

## Privacy

memHub runs on your machine and makes no outbound network calls in normal use.
The embedding model is downloaded once from the npm package cache or Hugging
Face and then runs offline. Your graph, notes, vectors and exports stay in your
data directory. The server has no auth, binds loopback, and is not designed to
be exposed.

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| `memhub` not found after npm install | Check `npm bin -g` is on `PATH`, or reopen the shell |
| MCP tools missing in an assistant | Re-run `memhub setup`; the recorded `mcp.js` path moved after an update |
| UI shows `stale` layout | A recompute is running; it becomes `ready` when done (about 60 s at 10k nodes) |
| Embeddings never become `ready` | `npm install` the optional package, or set `MEMHUB_NO_EMBED=1` |
| Two writers diverge | Run one HTTP server only; MCP processes coordinate through the file watcher |
| Port 4777 in use | Stop the other server, or set `MEMHUB_PORT` and the matching publish map |

---

## Full command reference

| Command | Purpose |
|---|---|
| `memhub serve` / `start` / `web` | Start the web UI + REST API |
| `memhub mcp` | Start the stdio MCP server |
| `memhub setup` | Detect assistants and register the MCP server |
| `memhub import <dir>` | Import a folder tree as projects and files |
| `memhub codegraph <root>` | Import functions and variables from source |
| `memhub analyze` | Structural report: hubs, communities, cycles, bridges |
| `memhub god` / `hubs` | Ranked hubs |
| `memhub communities` | Deterministic subsystems |
| `memhub path <a> <b>` | Shortest connection between two nodes |
| `memhub explain <id>` | One node's community, degree and neighbours |
| `memhub query "<text>"` | Scoped subgraph for a question |
| `memhub export <format>` | json / html / svg / graphml / cypher / wiki / obsidian |
| `memhub backup` | Write a dated backup of the store |
| `memhub data` | Print the active data directory |
| `memhub graphs` | List isolated graphs (Rust engine) |
| `memhub recompute-layout` | Rebuild the 3D map (Rust engine) |
| `client/memhub.ps1` | PowerShell client: `stats`, `notes`, `find`, `link`, `hops`, `backup` |

`tools/import.js` flags: `--dry-run`, `--max-files N`.
`tools/codegraph.js` flags: `--dry-run`, `--only <project>`, `--verify-only`,
`--max-files N`, `--max-symbols N`.

---

## Learn more

- **[CONTRACT.md](CONTRACT.md)**: the exact data model, API and MCP contract
- **[INTEGRATION.md](INTEGRATION.md)**: per-assistant setup
- **[CHANGELOG.md](CHANGELOG.md)**: release notes
- **[bench/](bench/)**: how the numbers were measured and how to rerun them
- **Rust engine**: `cargo build --release --manifest-path rust/Cargo.toml`, then
  `memhub serve` uses it automatically. Layout is verified bit-identical to the
  JS reference by `npm run test:parity` (mulberry32, SHA-1, 250 iterations,
  identical link order, libm-free seeding; vectors stored as `f64`).
- **Tests**: `npm test` (61 cases), `cargo test --manifest-path rust/Cargo.toml`
  (7 unit + 4 integration), `npm run test:parity`.

---

## Layout

```
memHub/
  server/src/index.js         HTTP entry (port 4777)
  server/src/engine.js        optional Rust engine handoff
  server/src/embed-server.js  optional embedding sidecar for Rust
  server/src/api.js           REST routes
  server/src/static.js        static file serving (no traversal)
  server/src/store.js         data layer + persistence + cross-process coherence
  server/src/graph.js         search / BFS / stats / backup
  server/src/layout.js        deterministic 3D positions
  server/src/embed.js         local MiniLM embeddings (optional)
  server/src/analyze.js       hubs, communities, cycles, paths, explain, scope
  server/src/export.js        json/html/svg/graphml/cypher/wiki/obsidian
  server/src/mcp.js           MCP stdio server (JSON-RPC 2.0)
  rust/src/                   Rust engine (store, manager, graph, layout, HTTP)
  rust/tests/                 isolation, cumulative read-only, layout, budget, MCP
  bench/                      Node-vs-Rust latency + token-savings harness
  web/                        3D universe SPA (vanilla, no build)
  client/                     PowerShell CLI
  tools/import.js             folder-tree importer (projects + files)
  tools/codegraph.js          symbol-level code importer
  tools/eval-quality.js       golden-set recall quality + perf eval
  CONTRACT.md                 exact data model + API spec
  INTEGRATION.md              per-tool MCP setup
```

---

## Contributing

Issues and pull requests are welcome. Keep the core dependency-free, keep the
CSS and the JS build-step-free, and run `npm test` plus the Rust tests before
opening a PR. New REST or MCP behaviour belongs in [CONTRACT.md](CONTRACT.md)
first.

## License

Apache-2.0. See [LICENSE](LICENSE).
