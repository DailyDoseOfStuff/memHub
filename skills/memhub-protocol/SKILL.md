---
name: memhub-protocol
description: Use this skill when resuming work on a project tracked in memHub, when the user references a "shared memory" or "memHub" or asks to remember/recall decisions across agents, or when finishing a session with decisions worth persisting. Teaches the memHub MCP tool protocol and the recall-first workflow.
---

# memHub protocol: shared memory across agents

memHub is the user's shared brain. Claude Code, opencode, Codex, Cursor, Antigravity, Gemini CLI, VS Code, and Copilot all read/write the same memory graph (`memhub mcp`: the Rust engine when built, otherwise a Node fallback that has no `memhub_exec`, `memhub_compact`, `memhub_tokens` or `memhub_graphs`). Work as one of many writers: do not duplicate what another model already knows.

## Session start: recall FIRST

Before assuming anything about project state, recall:

```
memhub_recall { query: "<project name + topic words>", budget: 1500, session: "<short session id>" }
```

Budget keeps the reply inside a token allowance (rank-ordered fill, near-duplicate notes deduped, truncation marked `...(+N chars)`). Omit `budget` for the full payload when the context window is roomy. The `session` id feeds the token-savings bar (`GET /api/tokens`, shown in the web UI) — pick something stable like the task name.

If the project is not yet in the graph, offer:

```
memhub import <project root>     # then recall again
```

## During work: capture decisions and context

Store things another agent (or the user, tomorrow) will need. Prefer attaching to a node so the 3D universe clusters and provenance ("Origin") stay meaningful:

```
memhub_save_note { text: "<fact/decision>", parent: "<node id>", tags: ["decision"], model: "<your model id>", session: "<session id if known>" }
```

Create missing concept nodes instead of free-floating notes:

```
memhub_create_node { type: "concept", label: "auth rate limiter" }
memhub_link_nodes { source: "project:myapp", target: "concept:auth-rate-limiter" }
```

Node types: `project`, `folder`, `file`, `function`, `variable`, `concept`, `person`, `decision`, `session`, `note`. Ids are deterministic (`project:memhub`, `file:c:/…/app.js`, `function:c:/…/store.js::upsertnode`), so `memhub_save_note`/`memhub_find_nodes` accepts either an id or plain text ids you can infer from labels.

The full code knowledge graph (functions/variables per project, `defines`/`used-in`/`contains` edges) is built by `memhub codegraph <dir>` — re-run anytime, idempotent. The web UI has a project dropdown that filters the 3D graph to one project's galaxy.

## Session end: handoff note

Write one handoff note when work leaves anything unfinished:

```
memhub_save_note { text: "<what is done><what is next><landmines>", parent: "project:<slug>", tags: ["handoff"], model: "<your model id>" }
```

## Understanding structure: analyze before reading files

When the question is about architecture ("how does X connect", "what depends on
this", "where should I start"), use the structural tools before opening files:

```
memhub_analyze { god: 10, communities: 10 }        # hubs + subsystems + cycles
memhub_path { from: "project:myapp", to: "file:src/store.js" }
memhub_explain { id: "function:…::upsertnode" }
memhub_communities { limit: 20 }
```

`EXTRACTED` edges come from the source (imports, definitions); `INFERRED` edges
are heuristic (word usage). `memhub_export` writes json/html/svg/graphml/cypher,
a markdown wiki or an Obsidian vault.

## Terminal output compaction (save tokens globally)

Prefer running noisy commands through memHub's Rust compaction layer so errors/diagnostics survive without bloating context:

- MCP: `memhub_exec { command: "cargo test", max_tokens: 1500, session: "<session>" }` returns only `$ command` + compacted output (exit code and raw log line when relevant; raw log persisted on failure/truncation)
- MCP: `memhub_compact { text: "<raw output>", command: "git diff" }` returns only the compacted output
- MCP: `memhub_tokens {}` (global savings across recall + terminal)
- CLI: `memhub run -- cargo test`, `git diff | memhub compact --command "git diff"`, `memhub tokens`

## Do not

- Do not dump chat logs or whole file contents into notes. Notes are distilled decisions, summaries, state — not transcripts.
- Do not restate what the neighborhood already holds; `memhub_neighborhood`/`memhub_get_node` shows current context first.
- Never write secrets/keys into the store.
- The web UI + REST live at http://127.0.0.1:4777 (Docker: `docker compose up -d`). MCP (this one) is stdio and works even when the server is down; hybrid semantic recall needs the server up.
