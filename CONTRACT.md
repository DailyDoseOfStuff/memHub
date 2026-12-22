# memHub - Cross-Model Memory & Knowledge Graph Hub

A local web app + API that lets ANY AI model (Claude Code, opencode, Antigravity, Cursor, any MCP client) share one persistent memory: a knowledge graph of projects, files, concepts, decisions, and sessions, PLUS freeform context notes. Renders as an interactive Obsidian-style graph web UI.

## Architecture

- **server/** - Node.js reference implementation. Core is dependency-free built-ins (http, fs, crypto); the optional embedding layer uses `@xenova/transformers` (MiniLM-L6-v2, local, offline after first download). Node >= 22.12 (or 24) required.
  - `server/src/engine.js` - optional handoff: `memhub serve|mcp` execs `rust/target/release/memhubd` when present. `MEMHUB_ENGINE=node` forces JS; `MEMHUB_BIN` points elsewhere.
- **rust/** - Rust engine (`memhub` lib + `memhubd` bin) implementing the same REST/MCP/ layout contracts with per-graph stores, bincode caches, parallel layout and gzip. Build with `cargo build --release --manifest-path rust/Cargo.toml`; tests live in `rust/tests/`.
  - `server/src/index.js` - HTTP server, port **4777**, binds 127.0.0.1. Entry point. Imports all route modules.
  - `server/src/store.js` - data layer. All reads/writes go through it. Persists to `server/data/store.json` (atomic write: temp file + rename). Debounced (250ms). Data model:
    ```js
    {
      version: 1,
      nodes: { [id]: Node },   // Node = { id, type, label, meta: {}, createdAt, updatedAt }
      edges: [ Edge ],         // Edge = { id, source, target, type, weight, meta: {}, createdAt }
      notes: { [id]: Note },   // Note = { id, parent: null|nodeId, text, tags: [], model, session, createdAt, updatedAt }
      sessions: { [id]: Session } // Session = { id, model, agent, startedAt, summary }
      log: [ {ts, action, detail} ]  // capped at 500 entries, newest last
      layout: { hash, positions: { [id]: [x,y,z] }, links: [ {source,target,w,real?,sim?} ] }
    }
    ```
  - Node types: `project`, `file`, `concept`, `person`, `decision`, `session`, `note`.
  - IDs: `type:sanitized-label` e.g. `file:C:\proj\src\app.js` → deterministic; concept nodes use `concept:auth-system` (slugified).
  - `server/src/api.js` - REST routes. All JSON. See "API contract" below.
  - `server/src/graph.js` - graph algorithms: neighbors(id, hops), search(q), stats(), backup().
  - `server/src/static.js` - serves `web/` files with correct MIME types, path traversal protected.
  - `server/src/mcp.js` - MCP server over stdio (JSON-RPC 2.0, newline-delimited). Exposes the same ops as the API as MCP tools. Started via `node server/src/mcp.js`.
- **web/** - vanilla JS SPA, no build step, no CDN. Files:
  - `web/index.html`, `web/app.js`, `web/graph3d.js`, `web/style.css` (dark theme), `web/vendor/3d-force-graph.min.js` (pinned UMD build, three bundled)
  - Graph view: 3D force universe on WebGL. Similarity links come from stored MiniLM embeddings (mutual top-6, cosine floor 0.35); real edges always render. Communities via weighted label propagation colour the clusters. Type filters and neighbourhood focus use node/link visibility (no relayout). Positions persist across the 5s poll. Click selects, double-click 2-hop focus, orbit/zoom/pinch, hover label, 5s live poll. Search box.
  - Detail popup: floating panel slides in from the right on node select (graph stays centered underneath); - closes, Esc deselects, hamburger pins panel open; recents strip (localStorage) over the graph for fast hopping.
  - Notes panel: notes for selected node; form to add note (text + tags + model); notes shown timeline-style.
  - Top bar: search input, node-type filter checkboxes, add-node button, backup button, stats button.
- **client/** - CLI wrapper. `client/memHub.ps1` (PowerShell 5.1 compatible) and `client/README.md`.
- **INTEGRATION.md** - how to wire MCP into Claude Code / opencode / Antigravity / Cursor / Codex (JSON snippets edited per-user later).
- Root: `memHub/package.json` with `"start": "node server/src/index.js"`, `"mcp": "node server/src/mcp.js"`.

## Multi-graph isolation (v2.0)

Both engines implement the same rules; the Rust engine is the primary path when
its release binary exists.

- **Storage.** Rust: `<data>/graphs/<key>/store.json` (durable JSON) and
  `store.bin` (CBOR snapshot written on every save; JSON is re-exported at most every 30s). Registry:
  `<data>/graphs.json`. On first run a legacy `<data>/store.json` is copied to
  `graphs/default/store.json`. JS keeps the single `store.json`.
- **Keys** are lowercase `[a-z0-9_-]`, max 64 chars. `default` is the explicit
  `MEMHUB_GRAPH`, else the nearest `.git`/`.memhub` project for `memhub mcp`
  (`<slug>-<sha1:6>`), else `default` for HTTP.
- **Cumulative graph `*`.** Merges every registered graph at read time:
  nodes/notes union, edges deduped by id, layout computed over the union.
  Writes (node/edge/note/session mutation) return HTTP 400 or a tool error.
  Budgeted recall on `*` records its token ledger into the default graph.
- **Scope selection.** `?graph=<key>` on any `/api/...` request, or the
  `X-MemHub-Graph` header. MCP tools accept an optional `graph` argument.
- `GET /api/graphs` -> `{ default, graphs: [ {key, name, root, createdAt,
  updatedAt, nodes, notes, cumulative} ] }`. `memhub_graphs` returns the same
  discovery payload over MCP.
- **Layout parity.** The Rust port matches `server/src/layout.js` byte for byte
  on hash inputs, link order and coordinates. Large recomputes run off-thread
  (parallel repulsion preserves per-node summation order) and `/api/layout`
  serves the previous map with `status: "stale"` until the new one lands.

## API contract (exact paths & payloads - any agent:: DO NOT DEVIATE)

Base: `http://127.0.0.1:4777`. All responses JSON. No CORS: `OPTIONS` returns 204 without cross-origin grants. Every `/api/*` request must carry the per-install token from `<data>/auth-token` in `X-MemHub-Token` (or `Authorization: Bearer`), a loopback/allow-listed `Host`, and a same-origin `Origin` when the browser sends one. Writes must send `Content-Type: application/json`. The web UI gets the token injected into same-origin HTML automatically. `/api/exec` is disabled unless `MEMHUB_ALLOW_EXEC=1`.

External consumers (do NOT remove endpoints these use):
- A reference harness (`src/memHub.rs` in an MCP client): `GET /api/health`, `POST /api/node` (expects idempotent upsert, reads `node.id`), `GET /api/query/:id?hops=2` (reads `center` + `subgraph.nodes[].{id,label,type}`), `GET /api/notes?parent=` (reads `notes[].{id,text,model,createdAt}`), `POST /api/notes`, `GET /api/search?q&limit` (reads `results[].{id,label,type,score}`), `POST /api/sessions`, `DELETE /api/notes/:id`, `DELETE /api/node/:id`. Its web dashboard fetches `GET /api/graph` from the browser and must supply the token from `<data>/auth-token`.

- `GET /api/health` → `{ ok: true, version, counts: { nodes, edges, notes, sessions } }`
- `GET /api/graph` → `{ nodes: [Node], edges: [Edge], notes: [Note], embedRev }` (full graph + notes for the 3D UI; nodes are stripped of `embedding`; `embedRev` changes whenever any vector changes)
- `GET /api/embeddings` → `{ status: { status, model, dim, error }, rev, dim, vectors: { [nodeId]: [384 floats] } }` (only nodes with vectors; when the engine is ready, missing/stale nodes are refreshed in the background)
- `GET /api/embed/status` → `{ status: loading|ready|failed, model, dim, error }`
- `GET /api/stats` → `{ nodes, edges, notes, byType: {project: n, ...}, topConnected: [ {id, label, type, degree} x10 ] }`
- `GET /api/layout` → `{ rev, status: ready|stale, hash, positions: { [nodeId]: [x,y,z] }, links: [ {source,target,w,real?,sim?} ] }` - deterministic 3D context map (see DESIGN). hash = sha1 over node ids + vector hashes + union graph; same data -> same coordinates, always. `status: stale` means the hash changed after the stored layout was computed (or a >400-node background recompute is inflight) and the served positions/links are the previous snapshot; re-poll handles it. The union graph mirrors the browser: real edges (`real:1`, `w` = edge weight or 1) + mutual top-6 cosine similarity links (≥ 0.35, `sim` = cosine) over cached MiniLM vectors, pair-deduped, real edge wins.
- `GET /api/node/:id` → `{ node, edges: [edges involving id], neighbors: [Node], notes: [Note], origin }` - id must be URL-encoded by caller. `origin` = provenance (where the node's context came from): `{ models: [ { model, notes } ], sessions: [ { id, model, agent, startedAt, notes } ] }`, derived from attached notes' `model`/`session` fields, notes-count desc then name asc.
- `POST /api/node` body `{ type, label, meta? }` → `{ node }` (id derived deterministically; upsert: existing id updates label; `meta` is replaced ONLY when a non-empty object is provided - omitted or `{}` keeps the existing meta; createdAt preserved; `type` must be one of project|file|concept|person|decision|session|note, else 400)
- `DELETE /api/node/:id` → `{ deleted: true }`, 404 `{error}` if missing (also removes incident edges and detaches notes)
- `POST /api/edge` body `{ source, target, type?, weight? }` → `{ edge }` (both nodes must exist or are auto-created as type `concept` by re-slugging the id; edge id derived `edge:${source}::${target}::${type}`, `type` defaults to `related`; upsert)
- `DELETE /api/edge/:id` (id = The same derivation, URL-encoded) → `{ deleted: true }` - idempotent, 200 even if id never existed
- `POST /api/notes` body `{ text, parent?, tags?, model?, session? }` → `{ note }` (parent may be a node id, or omitted; non-array `tags` silently becomes `[]`)
- `GET /api/notes?parent=<id>&q=<text>&tag=<t>` → `{ notes: [Note] }` (filters optional, combinable)
- `DELETE /api/notes/:id` → `{ deleted: true }` - idempotent, 200 even if id never existed
- `POST /api/sessions` body `{ model, agent?, summary? }` → `{ session }` (id: `session:<model>-<timestamp>`; also creates a `session` node whose label is the session id → node id `session:session-<model>-<timestamp>`; no session edges; logged as `session.create`)
- `GET /api/recall?q=<query>&limit=10&session=<id>` → when `budget` is ABSENT: `{ mode, results: [ {id,label,type,score} ] }` (unchanged, ranking only). When `budget=<tokens>` (200-100000) is PRESENT: `{ mode, ranking, nodes: [ { node, notes: [ {text,tags,model,createdAt} ], neighbors: [ {id,label} ] } ], tokens: { used, notesDropped, dupesDropped, nodesDropped, full, saved, savedPct } }` - ranked results assembled into a token-budgeted context payload (see "Token budget" below). `session` (optional) tags the call in the token-savings ledger; `tokens.full`/`saved`/`savedPct` compare the spend to what an un-budgeted recall of the same hits would have shipped.
- `GET /api/search?q=<query>&limit=10` → `{ results: [ {id, label, type, score} ] }` - token match on label, meta, and attached-note text; score tiers: label word exact +100 / prefix +80 / substring +60, meta word +20, note-hit +40 first / +10 extra, degree +1, recency +10/+5, full-label exact +1000. Coercions: `limit` parsed as int (≥1, default 10, no max); empty/whitespace `q` → `[]`.
- `GET /api/query/:id?hops=2` → `{ center, subgraph: { nodes: [Node], edges: [Edge] } }` - BFS neighborhood. `hops` clamped to 1-5; missing/invalid → 2.
- `POST /api/backup` → `{ ok, file: "<ABSOLUTE path to server/data/backup-<ISO>.json>" }` (full copy, NOT debounced, writes immediately)
- `GET /api/log?limit=50` → `{ log: [...] }` (capped at 500 entries, oldest evicted)
- `POST /api/compact` body `{ text, command?, exitCode?, maxTokens?, session?, agent? }` → `{ output, stats }`; `POST /api/exec` (needs `MEMHUB_ALLOW_EXEC=1`) body `{ command, cwd?, shell?, maxTokens?, session?, agent? }` → `{ command, exitCode, durationMs, output, rawLogPath?, stats }`. Both record saved tokens under source `terminal` and emit an activity event with the compacted `output`.
- `GET /api/tokens` → `{ all: { calls, used, saved }, sessions: { <id>: { calls, used, saved, lastAt } } }` - token-savings ledger, recorded only by budgeted recall calls (HTTP `?session=` / MCP `session` arg; bucket defaults to `mcp`/`default` when absent). Persisted in store.json, survives restarts. Web UI renders it as the savings bar.
- `GET /api/god?limit=10` → `{ godNodes: [ { id, label, type, score, degree } ] }` - confidence-weighted degree; structural edges (`defines`, `imports`, `calls`) count 1.5x.
- `GET /api/communities?limit=50` → `{ communities: [ { id, label, size, cohesion, anchor, members } ] }` - deterministic greedy-modularity partition (no seed). `members` is a 20-node sample; `anchor` is the highest-degree member.
- `GET /api/surprising?limit=10` → `{ surprising: [ { source, target, sourceLabel, targetLabel, type, confidence, communities, score } ] }` - cross-community bridges, ranked so low-degree endpoints win.
- `GET /api/cycles?limit=10` → `{ cycles: [ { hops, nodes: [ {id,label,type} ] } ] }` - back edges over import/call/depends-on edges.
- `GET /api/path?from=<id>&to=<id>` → `{ from, to, hops, confidence, path: [ {id,label,type} ], edges: [ {source,target,type,weight,confidence} ] }` - `a`/`b` accepted as aliases. `confidence` is the weakest hop. 404 when an endpoint is unknown; `{ error: "no path" }` when disconnected.
- `GET /api/explain?id=<id>` → node type, meta, degree, community `{ id, key, size }`, note count, `edgeTypes`, `neighbors` (15 strongest with direction and confidence). Ids and exact labels both resolve; 404 when unknown.
- `GET /api/scope?q=<text>&hops=1&limit=5` → `{ mode, hits, nodes, edges }` - ranked hits plus a bounded BFS subgraph (`hops` 0-2, at most 60 nodes).
- `GET /api/export?format=json|html|svg|graphml|cypher|wiki|obsidian` → `json` default: `{ nodes, edges, notes, communities, godNodes }`; `html`/`svg`/`graphml`/`cypher` return the file body with the matching content type; `wiki`/`obsidian` return `{ "<file>.md": "<markdown>" }`. Deterministic: same store, same bytes.
- Edges accept an optional `meta` object. `meta.confidence` is `EXTRACTED` (literal in the source or explicitly stored) or `INFERRED` (heuristic, e.g. word-usage links); absent means `EXTRACTED`.
- The analysis and export routes above are served by the JS reference engine. The Rust engine (`memhubd serve`) answers them with `501` and a hint: use the CLI, the MCP tools, or `MEMHUB_ENGINE=node memhub serve`. Every other route in this section is implemented by both engines and must stay byte-compatible.

## MCP contract (tools exposed by server/src/mcp.js)

MCP protocol: JSON-RPC 2.0 over stdio, newline-delimited JSON. Respond to `initialize` with `protocolVersion: "2024-11-05"`, `capabilities: { tools: {} }`. Respond to `tools/list`, `tools/call` (params `{name, arguments}` → `{ content: [{type:"text", text:"<json-stringified>"}] }`). Respond with JSON-RPC error `-32601` for unknown method, `-32700` for parse errors, `-32600` for non-object request bodies. Tool errors return a normal result with `isError: true`. Notifications (no `id` field) get NO response.

Every tool accepts an optional `graph` string argument (see "Multi-graph
isolation"). `memhub_graphs` takes no arguments and returns the graph registry
plus counts; use it to discover valid keys before scoping a call.

Tools (thin wrappers over store/graph - each returns the same JSON as the REST counterpart):
1. `memhub_recall` args `{ query: string, limit?: number, budget?: number, session?: string }` - one-call context recall: top nodes with notes + neighbor labels. Without `budget`: array of full-fat node blocks (legacy shape). With `budget` (200-100000 tokens): `{ nodes: [...], tokens: { used, notesDropped, dupesDropped, nodesDropped, full, saved, savedPct } }` - rank-ordered fill to the budget, near-duplicate notes deduped payload-wide (word-set Jaccard >= 0.8), meta/updatedAt stripped past rank 1, word/sentence-boundary truncation with `...(+N chars)` markers, neighbor labels deduped. `session` (optional) groups the call in the token-savings ledger (default bucket `mcp`).
2. `memhub_save_note` args `{ text: string, parent?: string, tags?: string[], model?: string, session?: string }`
3. `memhub_find_nodes` args `{ query: string, limit?: number }`
4. `memhub_get_node` args `{ id: string }` (response includes `origin` provenance, same shape as REST)
5. `memhub_create_node` args `{ type: string, label: string, meta?: object }`
6. `memhub_link_nodes` args `{ source: string, target: string, type?: string, weight?: number }`
7. `memhub_neighborhood` args `{ id: string, hops?: number }`
8. `memhub_stats` args `{}` (empty ok)
9. `memhub_list_notes` args `{ parent?: string, q?: string, tag?: string }`
10. `memhub_backup` args `{}` (or `{graph}`)
11. `memhub_graphs` args `{}` - list isolated graphs and the cumulative view.
12. `memhub_god_nodes` args `{ limit?: number }`
13. `memhub_communities` args `{ limit?: number }`
14. `memhub_path` args `{ from: string, to: string }`
15. `memhub_explain` args `{ id: string }`
16. `memhub_analyze` args `{ god?: number, communities?: number, cycles?: number, surprising?: number }` - hubs, partition, cycles, bridges in one call.
17. `memhub_export` args `{ format?: string }` - returns `{ format, contentType, body }`; bodies over 200 KB return `{ truncated: true, bytes, hint }` instead.
18. `memhub_exec` args `{ command, cwd?, shell?, max_tokens?, session?, agent?, save_raw?, graph? }` - runs through the Rust terminal layer; the text result is only `$ command` plus the compacted output (with `[exit N]` / `[raw log: path]` lines when relevant).
19. `memhub_compact` args `{ text, command?, exit_code?, max_tokens?, session?, agent?, graph? }` - the text result is only the compacted output.
20. `memhub_tokens` args `{ scope?: "global"|"graph" }` - savings ledger across recall and terminal compaction.

The MCP server imports store/graph DIRECTLY (same process, no HTTP needed) - so it works even if the web server isn't running. New-analysis tools are pure functions over the store, so they work with either HTTP engine.

## Style rules
- Core stays dependency-free (Node built-ins). The only runtime dependency is `@xenova/transformers`, used solely by the optional embedding layer in `server/src/embed.js`. No build step. No frameworks. No TypeScript. Node 24 (>=22.12) / modern browsers only, so ES2024 is fine.
- Comments: minimal, only where non-obvious.
- All files end with newline. 2-space indent. Single quotes in JS.
- Passwords/keys: none. Everything local-only (127.0.0.1).

## Deterministic 3D layout (design)
`server/src/layout.js` computes THE 3D context map, pure + dependency-free:
1. Union graph via `buildLinks()`: real edges (their real `weight`, default 1) + mutual top-6 cosine kNN over cached vectors (floor 0.35) - same construction as `web/graph3d.js`, pair-deduped, real edge wins.
2. Hash (`layoutHashStore`): sha1 over sorted node ids + per-node embedding hashes + the union graph + the node-type map (when provided). Any text edit that changes vectors, links or types changes the hash.
3. `computeLayout(ids, links, vecs, types)`: mulberry32 PRNG seeded from hash of node ids + links; uniform sphere direction by rejection plus an `icbrt` radial shell (R0 = 70·cbrt(N)) using only +, *, /, sqrt and a fixed binary search, so JS and Rust agree bit for bit (no libm sin/cos/cbrt); then 250 fixed relaxation iterations (pairwise repulsion f = 25000/d, radially capped steps - project cores repel each other 4× - spring pull to per-link rest length L: real edges 60, sim links 130→60 by cosine strength, weak origin gravity, plus galaxy drift: each member of a project eases toward its core at GALAXY_PULL = 0.04). Galaxy membership: any node attached to a project by a real edge orbits that project's core (first real edge wins, links arrive sorted -> deterministic), so each project forms a star cluster and the spacing between galaxies shows how related two projects are. Positions are rounded to 0.1. `SEED_GEN` in the hash payload bumps when the seed or relaxation changes.
Same data -> same coordinates across sessions, processes, agents. Browser (`setServerLayout`) seeds fresh nodes with served positions and skips its client kNN when the server layout is fresh; live-dragged nodes keep their in-session coords across the 5s poll. >400-node recomputes run in `setImmediate` background; `/api/layout` serves the previous map with `status: stale` until they land.

## Token budget (design)
`graph.recallContext(hits, { budget })` turns ranked hits into a context payload that fits an approximate token cap. Techniques and their tradeoff:
1. **Rank-then-fill** (LongLLMLingua question-aware keep): top hit survives whole, later hits shrink or vanish - highest value-per-token first.
2. **Redundancy prune** (MMR-lite): word-set Jaccard >= 0.8 notes are near-duplicates; only the first survives. Long paraphrases of the same fact cost ~0 tokens extra.
3. **Metadata strip**: past rank 1 the block keeps id/label/type only - meta is fat JSON and rarely load-bearing; legacy (no budget) keeps everything.
4. **Honest truncation**: cuts at word/sentence boundary and appends `...(+N chars)` - the model knows it read a prefix, not a summary.
5. **Label dedupe**: a neighbor label seen once never emits again - repeated names are pure cost.
Budget estimate is `chars/4` (engine-agnostic, dependency-free). `tokens.used` in the reply makes the spend observable; callers can log drift between 4/char and their real tokenizer without changing the contract.

**Savings accounting**: every budgeted recall also prices the same hits un-budgeted (`tokens.full`, same chars/4 estimate) and reports `tokens.saved` = full - used, plus `savedPct`. Each of these calls appends to the ledger at `store.tokens` (via `GET /api/tokens`), grouped by the caller's `session` bucket, so any agent or the web UI bar can show "tokens saved this session" without any extra instrumentation from the caller.
