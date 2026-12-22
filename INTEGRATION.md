# memHub Integration - Plug Into AI Tools

## Overview

memHub gives any AI model one shared, persistent memory: a knowledge graph of projects, files, concepts, decisions, and sessions, plus freeform notes. Models reach it over MCP stdio; humans reach it through a web UI and REST API. Both paths read and write the same store, so everyone sees the same memory.

```
+---------------------------------------------------------------+
| AI models: Claude Code, opencode, Cursor, Antigravity,        |
| any MCP client                                                |
+-------------------------------+-------------------------------+
                                | stdio: JSON-RPC 2.0, newline-delimited
                                v
+---------------------------------------------------------------+
| server/src/mcp.js  --  MCP tools (memHub_save_note, ...)      |
+-------------------------------+-------------------------------+
                                | direct import, no HTTP
                                v
+---------------------------------------------------------------+
| server/src/store.js                                           |
|   persists to server/data/store.json (the one shared file;    |
|   atomic temp-file + rename, debounced ~250ms)                |
+-------------------------------^-------------------------------+
                                | direct import, no HTTP
+-------------------------------+-------------------------------+
| server/src/api.js  --  REST routes on 127.0.0.1:4777          |
+-------------------------------^-------------------------------+
                                | http, JSON (token required, no CORS)
+-------------------------------+-------------------------------+
| browser: web/ SPA (Obsidian-style graph, notes panel)         |
| http://127.0.0.1:4777                                         |
+---------------------------------------------------------------+
```

Tools exposed over MCP (each returns the same JSON as its REST counterpart):

- `memhub_recall` `{ query, limit?, budget?, session? }` - one call at session start: top matched nodes, each with attached notes and neighbor labels. `budget` (tokens) caps the payload with an honest ledger; `session` groups the call in the savings bar
- `memHub_save_note` `{ text, parent?, tags?, model?, session? }`
- `memHub_find_nodes` `{ query, limit? }`
- `memHub_get_node` `{ id }`
- `memHub_create_node` `{ type, label, meta? }` - types: `project`, `file`, `function`, `variable`, `concept`, `person`, `decision`, `session`
- `memHub_link_nodes` `{ source, target, type?, weight? }`
- `memHub_neighborhood` `{ id, hops? }`
- `memHub_stats` `{}`
- `memHub_list_notes` `{ parent?, q?, tag? }`
- `memHub_backup` `{}`

## Shared memory principle

The MCP server (`server/src/mcp.js`) and the web server (`server/src/api.js`) both go through `server/src/store.js`, which persists everything to `server/data/store.json`. There is no separate database and no sync step: a note saved during one model's MCP session is instantly in the same file the web UI reads, and visible to every other model's next MCP call. Because `mcp.js` imports the store directly, MCP tools work even when the web server is not running; the web UI and REST API do need `npm start`.

## Claude Code

One-time setup:

```
claude mcp add memHub -- node "C:\path\to\memHub\server\src\mcp.js"
```

Alternative: declare it in `.mcp.json` (project scope):

```json
{
  "mcpServers": {
    "memHub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## opencode

In `opencode.json`:

```json
{
  "mcp": {
    "memHub": {
      "type": "local",
      "command": ["node", "<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

Note the backslash escaping: Windows paths in JSON must use `\\` double backslashes.

## Cursor

In `~/.cursor/mcp.json` (standard `mcpServers` shape):

```json
{
  "mcpServers": {
    "memHub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## Antigravity IDE

In `~/.gemini/antigravity-ide/mcp_config.json` (standard `mcpServers` shape):

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

The Antigravity app (non-IDE) manages MCP servers through its in-app store; use
the same command there.

## Freebuff Desktop

In `~/.agents/mcp.json` (standard `mcpServers` shape; the desktop app reads this
file, but new connectors start disabled, so enable `memhub` under Settings >
Connectors after adding it):

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"],
      "env": {
        "MEMHUB_AGENT": "freebuff",
        "MEMHUB_DATA": "<path-to-data-dir>"
      }
    }
  }
}
```

## Gemini CLI

In `~/.gemini/settings.json`:

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## Claude Desktop

In `%APPDATA%\Claude\claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## VS Code / GitHub Copilot (IDE)

In `%APPDATA%\Code\User\mcp.json` (VS Code's MCP shape - `servers`, not `mcpServers`):

```json
{
  "servers": {
    "memhub": {
      "transport": "stdio",
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## Codex CLI

In `~/.codex/config.toml` (TOML, not JSON):

```toml
[mcp_servers.memhub]
command = "node"
args = ["<path-to-memhub>\\server\\src\\mcp.js"]
```

## GitHub Copilot CLI

In `~/.copilot/config.json`:

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

## Any other MCP client

Any MCP client that configures stdio servers with the standard `mcpServers` shape works the same way:

```json
{
  "mcpServers": {
    "memhub": {
      "command": "node",
      "args": ["<path-to-memhub>\\server\\src\\mcp.js"]
    }
  }
}
```

Restart the client after editing its config. If the client cannot find `node` on PATH, use the full path to `node.exe` in `command`/`args`.

Restart the client after editing its config. If the client cannot find `node` on PATH, use the full path to `node.exe` in `command`/`args`.

## Starting the web UI

```
cd <path\to>\memHub
npm start
```

Then open `http://127.0.0.1:4777`. The UI reads and writes the same store that every MCP session uses; there is no login and the server binds to localhost only.

## Agent usage pattern (recommended)

1. Session start - call `memhub_recall` with the project/task words: one response carries matched nodes, their notes, and neighbour labels.
2. Discovered facts - save them with `memHub_save_note` (pass your model name as `model`; set `parent` to attach the note to a node), then `memHub_link_nodes` to connect the concepts involved.
3. Decisions - save a note with tags `["decision"]` and link it to the project node.
4. Before big changes - run `memHub_neighborhood` on the project node (2 hops) to check what is connected to what.

## Notes

- Everything is local-only: `127.0.0.1:4777` with a per-install API token (`<data>/auth-token`). Do not expose it to the network (no port forwarding, no public reverse proxy).
- Backups: `POST /api/backup`, or `.\client\memHub.ps1 backup` from the `memHub/` folder. Writes an immediate full copy to `server/data/backup-<ISO>.json`.
- The MCP server talks to the store directly, so MCP tools work even when the web server is not running.
