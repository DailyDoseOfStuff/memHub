# memHub Benchmark Suite

Reproducible benchmarks comparing the **Node.js reference server** (`server/src/index.js`) and the **Rust engine** (`rust/target/release/memhubd`) on the same deterministic dataset, plus a live token-savings harness for budgeted recall.

Requires **Node.js 22+** (zero external dependencies).

## Files

| File | Purpose |
|---|---|
| `bench/seed.mjs` | Deterministic synthetic store generator (graphs, nodes, notes, edges, 384-d vectors) |
| `bench/run.mjs` | Latency, cold-start, payload size, and RSS benchmark runner |
| `bench/tokens.mjs` | 20-query token-savings projection vs. full node context and file re-reads |
| `bench/tasks.json` | 20 representative coding-agent recall queries |
| `bench/RESULTS.md` | Committed Node vs. Rust latency and memory comparison |
| `bench/RESULTS-tokens.md` | Committed token-savings projection report |

## 1. Seed a Deterministic Store

Defaults to 3 project graphs (1,200 nodes, 3,600 notes, 2,700 edges, ~95% 384-d embeddings) written to `bench/.data/seed/store.json`:

```bash
node bench/seed.mjs
```

Custom sizes:

```bash
node bench/seed.mjs --graphs 3 --nodes 400 --notes 1200 --edges 900 --dim 384 --out bench/.data/seed --force
```

## 2. Benchmark Node vs. Rust Latency & RSS

Run the Node baseline on a dedicated port:

```bash
node bench/run.mjs --data-dir bench/.data/seed --port 4781 --label node --no-embed
```

Build and benchmark the Rust binary on a fresh copy of the seed so layout and token-ledger writes stay isolated:

```bash
cargo build --release --manifest-path rust/Cargo.toml
cp -r bench/.data/seed bench/.data/seed-rust
node bench/run.mjs --cmd "rust/target/release/memhubd" --data-dir bench/.data/seed-rust --port 4782 --label rust --no-embed --env MEMHUB_GRAPH=default
```

> On Windows PowerShell, use `Copy-Item -Recurse bench/.data/seed bench/.data/seed-rust -Force` and `rust/target/release/memhubd.exe`.

Reports are written to `bench/results/<label>.md` and `bench/results/<label>.json`.

## 3. Verify Token Savings

Start a server against a seeded (or real) data directory and run `bench/tokens.mjs`:

```bash
# Terminal 1
MEMHUB_DATA=bench/.data/seed MEMHUB_PORT=4781 MEMHUB_NO_EMBED=1 node server/src/index.js

# Terminal 2
node bench/tokens.mjs --base-url http://127.0.0.1:4781 --budget 1200 --limit 10
```

### Methodology

1. **Token estimation**: `ceil(raw JSON bytes / 4)`, matching the server's engine-agnostic estimator.
2. **Full node context baseline**: Because HTTP `/api/recall` without `&budget=` returns ranked hit headers only, the harness sums `GET /api/node/:id` across the top hits (equivalent to what an agent fetches without budget mode). Override with `--baseline recall` or `--baseline nodes`.
3. **Candidate file re-read baseline**: Estimates `1,500 tokens` per cited file node opened by an agent.
4. **Live server ledger**: Every budgeted recall also records full-vs-shipped tokens in `GET /api/tokens`.

## Fairness Checklist

- Use a fresh copy of the seeded store per engine so cached layouts and ledger rows do not skew subsequent runs.
- Keep `--no-embed`, `--iterations`, `--warmup`, and loopback port settings identical across comparisons.
- Compare both cold layout wait time and cached `/api/layout` p50 when contrasting Node's async worker with synchronous layout computation.
