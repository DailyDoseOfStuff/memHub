# memHub token-savings projection

- Generated: 2026-11-23T20:37:34.771Z
- Server: http://127.0.0.1:4786
- Queries: 20 (20 ok, 0 failed)
- Budget: 1200 tokens, limit 10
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
| 1 | locate | where is auth token refresh implemented | 17344 | 370 | 1303 | 16041 | 92.5% | 5 | 7500 | 6197 | 82.6% |
| 2 | architecture | which file defines graph layout | 13929 | 352 | 1307 | 12622 | 90.6% | 5 | 7500 | 6193 | 82.6% |
| 3 | decision | decision about sqlite vs json | 15135 | 399 | 1346 | 13789 | 91.1% | 6 | 9000 | 7654 | 85% |
| 4 | architecture | how does hybrid recall combine token and semantic search | 16199 | 369 | 1284 | 14915 | 92.1% | 5 | 7500 | 6216 | 82.9% |
| 5 | bug | bug in refreshAccessToken rotates refresh token twice | 14668 | 360 | 1287 | 13381 | 91.2% | 5 | 7500 | 6213 | 82.8% |
| 6 | bug | rate limit middleware returns 429 too early | 14267 | 363 | 1287 | 12980 | 91% | 6 | 9000 | 7713 | 85.7% |
| 7 | debug | webhook retry backoff capped at five attempts | 12351 | 361 | 1214 | 11137 | 90.2% | 3 | 4500 | 3286 | 73% |
| 8 | debug | cache invalidation misses nested keys | 13825 | 379 | 1202 | 12623 | 91.3% | 3 | 4500 | 3298 | 73.3% |
| 9 | review | review note about atomic json store writes | 14487 | 381 | 1295 | 13192 | 91.1% | 9 | 13500 | 12205 | 90.4% |
| 10 | locate | where are database migrations applied | 17339 | 389 | 1300 | 16039 | 92.5% | 8 | 12000 | 10700 | 89.2% |
| 11 | feature | feature flag for incremental layout computation | 11454 | 341 | 1240 | 10214 | 89.2% | 3 | 4500 | 3260 | 72.4% |
| 12 | locate | startSpan telemetry trace propagation | 14947 | 357 | 1312 | 13635 | 91.2% | 6 | 9000 | 7688 | 85.4% |
| 13 | bug | ledger entry double posted on retry | 12384 | 375 | 1207 | 11177 | 90.3% | 3 | 4500 | 3293 | 73.2% |
| 14 | decision | api decision pagination cursor versus offset | 14270 | 440 | 1302 | 12968 | 90.9% | 0 | 0 | -1302 | 0% |
| 15 | review | session store cookie rotation security review | 14891 | 345 | 1311 | 13580 | 91.2% | 7 | 10500 | 9189 | 87.5% |
| 16 | architecture | search ranking exact label outranks embedding | 18017 | 362 | 1330 | 16687 | 92.6% | 7 | 10500 | 9170 | 87.3% |
| 17 | performance | performance regression in force layout worker | 14619 | 418 | 1343 | 13276 | 90.8% | 4 | 6000 | 4657 | 77.6% |
| 18 | testing | unit test coverage for token refresh expiry | 15365 | 367 | 1244 | 14121 | 91.9% | 5 | 7500 | 6256 | 83.4% |
| 19 | architecture | how are notes attached to file nodes | 13798 | 367 | 1199 | 12599 | 91.3% | 6 | 9000 | 7801 | 86.7% |
| 20 | locate | where is the token savings ledger recorded | 15255 | 350 | 1267 | 13988 | 91.7% | 5 | 7500 | 6233 | 83.1% |

## Aggregate

| Metric | Tokens |
| --- | ---: |
| Baseline (full node context) | 294544 |
| Legacy `/api/recall` response only | 7445 |
| Budgeted recall (1200 budget) | 25580 |
| Saved vs baseline | 268964 |
| Saved vs baseline (%) | 91.3% |
| Agent re-read baseline (1500/file) | 151500 |
| Saved vs re-read | 125920 |
| Saved vs re-read (%) | 83.1% |

Caveats: `chars / 4` is a dependency-free estimate, not a tokenizer count. The legacy HTTP response in this build is thinner than the MCP legacy payload; the node fan-out baseline is the fair comparison for context cost. Re-read cost depends on file size and agent chunking.
