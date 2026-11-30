# memHub token-savings projection

- Generated: 2026-11-30T05:30:59.443Z
- Server: http://127.0.0.1:4777
- Queries: 10 (10 ok, 0 failed)
- Budget: 400 tokens, limit 10
- Baseline mode: auto (node fan-out unless /api/recall returns full blocks)

Method:

1. Token estimates are `ceil(raw JSON response chars / 4)`, computed on the response bodies returned by the server.
2. Legacy response = `GET /api/recall?q=...&limit=...`. Budgeted response = the same URL plus `&budget=N`.
3. In this build the legacy HTTP response is a ranked hit list only. The baseline therefore sums one `GET /api/node/:id` response per hit, i.e. the full context an agent had to read before budget mode. If a build returns full node blocks from `/api/recall`, the harness uses that raw response directly.
4. Agent re-read baseline = 1500 tokens per file node cited by either ranking (a rough cost of opening every candidate file). File hits are counted per query, so a file cited by two queries counts twice.
5. Saved = baseline − budgeted. Negative values are possible on tiny contexts and are not clamped.

## Per query

| # | Category | Query | Baseline tokens | Legacy recall tokens | Budgeted tokens | Saved | Saved % | Files | Re-read tokens | vs re-read saved | vs re-read % |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | bug | refresh token rejected on second call after rotation | 8618 | 379 | 445 | 8173 | 94.8% | 2 | 3000 | 2555 | 85.2% |
| 2 | locate | which file writes sessions to disk | 7842 | 362 | 387 | 7455 | 95.1% | 1 | 1500 | 1113 | 74.2% |
| 3 | decision | decision json file store versus sqlite | 12532 | 329 | 429 | 12103 | 96.6% | 4 | 6000 | 5571 | 92.9% |
| 4 | bug | rate limiter keeps client blocked after 429 | 12558 | 325 | 462 | 12096 | 96.3% | 3 | 4500 | 4038 | 89.7% |
| 5 | bug | task due exactly at midnight missing from due list | 8337 | 369 | 411 | 7926 | 95.1% | 2 | 3000 | 2589 | 86.3% |
| 6 | decision | webhook retry attempt cap and backoff | 18301 | 322 | 376 | 17925 | 97.9% | 6 | 9000 | 8624 | 95.8% |
| 7 | task | make store writes atomic temp file rename | 11069 | 333 | 429 | 10640 | 96.1% | 3 | 4500 | 4071 | 90.5% |
| 8 | bug | malformed POST body returns 500 instead of 400 | 14849 | 314 | 381 | 14468 | 97.4% | 5 | 7500 | 7119 | 94.9% |
| 9 | architecture | entry point and module layout of taskboard | 17705 | 305 | 422 | 17283 | 97.6% | 5 | 7500 | 7078 | 94.4% |
| 10 | decision | why tokens are stored as sha256 hashes | 10029 | 364 | 414 | 9615 | 95.9% | 2 | 3000 | 2586 | 86.2% |

## Aggregate

| Metric | Tokens |
| --- | ---: |
| Baseline (full node context) | 121840 |
| Legacy `/api/recall` response only | 3402 |
| Budgeted recall (400 budget) | 4156 |
| Saved vs baseline | 117684 |
| Saved vs baseline (%) | 96.6% |
| Agent re-read baseline (1500/file) | 49500 |
| Saved vs re-read | 45344 |
| Saved vs re-read (%) | 91.6% |

Caveats: `chars / 4` is a dependency-free estimate, not a tokenizer count. The legacy HTTP response in this build is thinner than the MCP legacy payload; the node fan-out baseline is the fair comparison for context cost. Re-read cost depends on file size and agent chunking.

Scale caveat: the whole dummy project source is ~10,023 chars / ~2,506 tokens, so an agent could read every file for less than the 4,156-token budgeted total. The fan-out baseline (10 node reads) is the realistic cost of answering without the graph, but the 96.6% figure overstates savings against "just read the repo" for a project this small. Savings grow with project size, since baseline scales with candidate files and the budget stays fixed.
