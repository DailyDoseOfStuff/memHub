# memHub PowerShell Client

`client/memhub.ps1` is a lightweight Windows PowerShell client for the memHub REST API. Changes written through the CLI appear immediately in the web UI and in every connected MCP agent session.

## Prerequisites

- A running memHub server (`memhub serve` or `npm start` on `http://127.0.0.1:4777`)
- Windows PowerShell 5.1+ or PowerShell 7+

Override the server URL with `MEMHUB_URL`:

```powershell
$env:MEMHUB_URL = 'http://127.0.0.1:4777'
.\client\memhub.ps1 stats
```

## Commands

| Command | Description | Example |
|---|---|---|
| `stats` | Show node/edge/note counts and top-connected hubs | `.\memhub.ps1 stats` |
| `find <query>` | Search node labels, metadata, and notes | `.\memhub.ps1 find "auth"` |
| `node <id>` | Inspect a single node, its neighbors, and note count | `.\memhub.ps1 node concept:auth-system` |
| `add <type> <label>` | Create or upsert a typed node | `.\memhub.ps1 add decision "Use local JSON store"` |
| `link <from> <to>` | Connect two nodes (auto-creates missing endpoints) | `.\memhub.ps1 link project:memhub concept:auth -Type relates-to` |
| `notes <text>` | Save a note with optional `-Parent`, `-Model`, and `-Tags` | `.\memhub.ps1 notes "Switched to 2D cluster view" -Parent project:memhub -Tags ui` |
| `hops <id> [depth]` | Fetch a BFS neighborhood subgraph (default depth: `2`) | `.\memhub.ps1 hops project:memhub 3` |
| `backup` | Write an immediate timestamped backup of `store.json` | `.\memhub.ps1 backup` |
| `help` | Print CLI usage | `.\memhub.ps1 -Help` |

## Troubleshooting

If the server is not reachable, commands exit with:

```text
MemHub server not running at http://127.0.0.1:4777 — start it: npm start (in memhub/)
```
