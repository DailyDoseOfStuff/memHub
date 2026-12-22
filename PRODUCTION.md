# Production readiness

State of `master` at `2.2.0`. Ordered by priority.

## P0: blockers

- [x] Harden the HTTP API in both servers (`rust/src/http.rs`, `server/src/`): require a per-install auth token on `/api/*`, validate `Host` and `Origin`, drop the wildcard CORS header, and require `Content-Type: application/json` on writes.
- [x] Make command execution over HTTP opt-in and off by default (`MEMHUB_ALLOW_EXEC=1`).
- [x] Add tests that prove unauthenticated and cross-origin requests are rejected (see `test.js` security tests).
- [x] Auth-token, Host, Origin, and exec-opt-in hardening landed in `2.2.0`; do not expose port `4777`.
- [ ] Merge the lost-writes fix (PR 1) or close it with proof the bug is gone. Add a restart-and-reload persistence test.
- [ ] Protect `master`: pull request required, no force pushes, required checks.

## P1: before a public release

- [ ] CI on a self-hosted runner (none is registered): `npm test`, `cargo test --release`, `npm run test:ui`, `node tools/parity.js`, `node tests/ui-100k.js`.
- [ ] Do not run fork pull requests on the self-hosted runner: the repository is public.
- [x] Fix `npm audit` findings (5 high, 1 moderate), including `sharp` through `@xenova/transformers` (`overrides` in `package.json`, audit now 0 vulnerabilities).
- [x] Auto-update merged into `master` (2.2.0): git checkouts fast-forward hourly, Claude marketplace auto-update is enabled by setup/install.
- [ ] Fix the flaky test "MCP: one-shot save_note flushes to disk".
- [x] Version bumped to 2.2.0 with CHANGELOG and README entries for analysis, export, exec, compaction, activity feed, and auto-update.
- `tests/ui-100k.js` stays out of `npm test` because it needs a built `rust/target/release/memhubd`; run it after `cargo build --release`.
- [x] UI roles settled: `/` is the neural view (WebAssembly brain/galaxy), `/classic.html` keeps the 2D/3D Three.js graph.

## P2: hardening

- [ ] Test install and run on macOS and Linux.
- [ ] Run `install.ps1` end to end on a clean Windows machine.
- [ ] Build and smoke-test the Docker image, including with `MEMHUB_BIND=0.0.0.0`.
- [ ] Publish the npm package and prebuilt `memhubd` binaries, or remove the publish configuration.
- [ ] Document backup, restore and upgrade steps for the data folder.
- [ ] Document what command logs keep on disk, how long, and how to delete them.
- [ ] Add `SECURITY.md` with a private reporting channel.
- [x] `.serena/` and `.freebuff/` added to `.gitignore`.
