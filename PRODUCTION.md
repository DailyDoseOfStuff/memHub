# Production readiness

State of `master` at `26e77ed`. Ordered by priority.

## P0: blockers

- [ ] Harden the HTTP API in both servers (`rust/src/http.rs`, `server/src/`): require a per-install auth token on `/api/*`, validate `Host` and `Origin`, drop the wildcard CORS header, and require `Content-Type: application/json` on writes.
- [ ] Make command execution over HTTP opt-in and off by default.
- [x] Add tests that prove unauthenticated and cross-origin requests are rejected (`rust/tests/integration.rs`, `test.js`). Branch `claude/secure-http-api`: `/api/exec` needs the install token, foreign origins get 403, wildcard CORS removed in both servers. Still open: token on all of `/api/*`, `Host` validation, JSON-only writes.
- [ ] Do not run `memhubd serve` or `npm start` on a machine used for web browsing until the items above are done.
- [ ] Merge the lost-writes fix (PR 1) or close it with proof the bug is gone. Add a restart-and-reload persistence test.
- [ ] Protect `master`: pull request required, no force pushes, required checks.

## P1: before a public release

- [ ] CI on a self-hosted runner (none is registered): `npm test`, `cargo test --release`, `npm run test:ui`, `node tools/parity.js`, `node tests/ui-100k.js`.
- [ ] Do not run fork pull requests on the self-hosted runner: the repository is public.
- [ ] Fix `npm audit` findings (5 high, 1 moderate), including `sharp` through `@xenova/transformers`.
- [ ] Rebase and merge auto-update (PR 4). It conflicts with `master`. Decide on signed tags or releases so installs do not run every push.
- [ ] Fix the flaky test "MCP: one-shot save_note flushes to disk".
- [ ] Bump the version (still 2.1.0) and add CHANGELOG and README entries for analysis, export, exec and token compaction.
- [ ] Add `tests/ui-100k.js` to `npm test`.
- [ ] Decide which UI is primary: `/` (brain and galaxy) or `/classic.html`, which holds the newest 2D and 3D work.

## P2: hardening

- [ ] Test install and run on macOS and Linux.
- [ ] Run `install.ps1` end to end on a clean Windows machine.
- [ ] Build and smoke-test the Docker image, including with `MEMHUB_BIND=0.0.0.0`.
- [ ] Publish the npm package and prebuilt `memhubd` binaries, or remove the publish configuration.
- [ ] Document backup, restore and upgrade steps for the data folder.
- [ ] Document what command logs keep on disk, how long, and how to delete them.
- [ ] Add `SECURITY.md` with a private reporting channel.
- [ ] Add `.serena/` to `.gitignore`.
