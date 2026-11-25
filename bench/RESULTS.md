# Node vs Rust engine - measured results

Generated from `bench/results/node.json`, `bench/results/rust.json` and
`bench/RESULTS-tokens.md`. Same synthetic store for both engines: 1,200 nodes,
2,700 edges, 3,600 notes, 1,137 stored 384-d vectors, `MEMHUB_NO_EMBED=1`,
20 measured iterations after 5 warmups, loopback ports.

| Endpoint | Node p50 | Rust p50 | Rust delta |
| --- | ---: | ---: | ---: |
| Cold start (spawn -> health 200) | 188.31 ms | 145.14 ms | -23% |
| `GET /api/health` | 1.52 ms | 0.71 ms | -53% |
| `GET /api/search?q=...` | 7.71 ms | 4.72 ms | -39% |
| `GET /api/recall?q=...&budget=1200` | 21.92 ms | 5.74 ms | -74% |
| `GET /api/query/:id?hops=2` | 2.86 ms | 3.00 ms | +5% |
| `GET /api/graph` cold | 24.77 ms | 50.27 ms | +103% |
| `GET /api/graph?rev=<rev>` unchanged | 1.32 ms | 0.56 ms | -58% |
| `GET /api/layout` cold | 23.82 ms, `stale` | 775.24 ms, `ready` | ready without a second poll |
| Layout ready wait | 5,703 ms | 0 ms (ready on first call) | -100% |
| `GET /api/layout` cached p50 | 6.76 ms | 6.11 ms | -10% |
| RSS median | 119,648 KB | 25,744 KB | -78% |
| Response body, `/api/graph` gzip | n/a | 293,247 B vs 2,538,026 B plain | -88% |

Notes:

- `GET /api/graph` cold is slower in Rust because it serialises the full graph
  on the first request; the steady-state client path is the unchanged poll,
  which is 2.4x faster. Gzip cuts the first payload by 88% when requested.
- Layout on 1,200 nodes is synchronous in Rust (775 ms) and returns `ready`.
  Node answers immediately with `status: stale` and needs 5.7 s of polling
  before the map is ready.
- On the real 9,866-node graph the Rust layout recompute takes about 60 s on a
  4-core/8-thread i7-1065G7 with all cores busy. It runs off-thread: HTTP and
  MCP stay responsive and `/api/layout` serves the previous map with
  `status: "stale"` until the new one is stored. Parallel repulsion keeps the
  per-node summation order, so positions stay bit-identical to the sequential
  and JS implementations (covered by a unit test).

## Token savings (Rust engine, 20 coding queries)

| Baseline | Tokens | Budgeted | Saved |
| --- | ---: | ---: | ---: |
| Full node fan-out | 294,544 | 25,580 | 268,964 (91.3%) |
| Agent file re-reads (1,500 tokens/cited file) | 151,500 | 25,580 | 125,920 (83.1%) |

Per-query table: `bench/RESULTS-tokens.md`. Raw data:
`bench/results/tokens-rust.json`.

Reproduce:

```powershell
node bench/seed.mjs
node bench/run.mjs --data-dir bench/.data/seed --port 4784 --label node --no-embed
Copy-Item -Recurse bench/.data/seed bench/.data/seed-rust -Force
node bench/run.mjs --cmd "rust/target/release/memhubd.exe" --data-dir bench/.data/seed-rust --port 4785 --label rust --no-embed --env MEMHUB_GRAPH=default
```
