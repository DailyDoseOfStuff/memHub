#!/usr/bin/env node
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawn, spawnSync } = require('child_process');

const ROOT = path.resolve(__dirname, '..');
const PACKAGE = require('../package.json').name;
const INTERVAL_MS = 60 * 60 * 1000;
const STALE_LOCK_MS = 30 * 60 * 1000;
const EXE = process.platform === 'win32' ? 'memhubd.exe' : 'memhubd';
const MARKETPLACE = 'memhub-marketplace';

function run(command, args, timeout) {
  return spawnSync(command, args, {
    encoding: 'utf8',
    timeout,
    windowsHide: true,
    env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
  });
}

function git(dir, ...args) {
  const res = run('git', ['-C', dir, ...args], 120000);
  if (res.status === 0) return res.stdout.trim();
  const err = (res.error ? res.error.message : res.stderr || '').trim().split(/\r?\n/)[0];
  git.lastError = err || `exit ${res.status}`;
  return null;
}

// Copy-installed plugin dirs and git clones that other harnesses run memHub from.
const SCAN_DIRS = [
  ['.gemini', 'extensions'],
  ['.gemini', 'config', 'plugins'],
  ['.gemini', 'antigravity', 'plugins'],
  ['.gemini', 'antigravity-cli', 'plugins'],
  ['.claude', 'plugins', 'marketplaces'],
];

function readJson(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  } catch {
    return null;
  }
}

function installs() {
  const found = [ROOT];
  for (const parent of SCAN_DIRS) {
    const base = path.join(os.homedir(), ...parent);
    let names = [];
    try {
      names = fs.readdirSync(base);
    } catch {
      continue;
    }
    for (const name of names) {
      const dir = path.join(base, name);
      const pkg = readJson(path.join(dir, 'package.json'));
      if (pkg && pkg.name === PACKAGE) found.push(dir);
    }
  }
  return [...new Set(found.map((dir) => fs.realpathSync(dir)))];
}

function rebuild(dir, state) {
  const bin = path.join(dir, 'rust', 'target', 'release', EXE);
  const tree = git(dir, 'rev-parse', 'HEAD:rust');
  if (!fs.existsSync(bin) || !tree || state.built === tree) return '';
  const target = path.join(dir, 'rust', 'target', 'auto-update');
  const manifest = path.join(dir, 'rust', 'Cargo.toml');
  const res = run('cargo', ['build', '--release', '--locked', '--manifest-path', manifest, '--target-dir', target], 20 * 60 * 1000);
  if (res.status !== 0) return ', engine rebuild failed (old binary kept)';
  for (const name of fs.readdirSync(path.dirname(bin))) {
    if (!name.startsWith(`${EXE}.old-`)) continue;
    try {
      fs.unlinkSync(path.join(path.dirname(bin), name));
    } catch {}
  }
  const old = `${bin}.old-${Date.now()}`;
  fs.renameSync(bin, old);
  try {
    fs.copyFileSync(path.join(target, 'release', EXE), bin);
    fs.chmodSync(bin, 0o755);
  } catch {
    fs.renameSync(old, bin);
    return ', engine swap failed (old binary kept)';
  }
  state.built = tree;
  return ', engine rebuilt';
}

function pull(dir, state) {
  const head = git(dir, 'rev-parse', '--abbrev-ref', 'HEAD');
  const remoteHead = git(dir, 'symbolic-ref', '--short', 'refs/remotes/origin/HEAD');
  const main = remoteHead ? remoteHead.replace(/^origin\//, '') : ['main', 'master'].find((name) => name === head);
  if (!main || head !== main) return 'skipped: not on the default branch';
  if (git(dir, 'status', '--porcelain', '--untracked-files=no') !== '') return `skipped: local changes${git.lastError ? ` (${git.lastError})` : ''}`;
  if (git(dir, 'fetch', '--quiet', 'origin', main) === null) return `skipped: fetch failed (${git.lastError})`;
  const before = git(dir, 'rev-parse', 'HEAD');
  if (state.built === undefined) state.built = git(dir, 'rev-parse', 'HEAD:rust');
  if (git(dir, 'merge', '--ff-only', '--quiet', `origin/${main}`) === null) return `skipped: cannot fast-forward (${git.lastError})`;
  const after = git(dir, 'rev-parse', 'HEAD');
  const version = (readJson(path.join(dir, 'package.json')) || {}).version;
  const change = before === after ? 'current' : 'updated';
  return `${change}: ${version}${rebuild(dir, state)}`;
}

function update(dir, force) {
  if (!fs.existsSync(path.join(dir, '.git'))) return 'skipped: not a git clone';
  const gitDir = git(dir, 'rev-parse', '--absolute-git-dir');
  if (!gitDir) return `skipped: git unavailable (${git.lastError})`;
  const stateFile = path.join(gitDir, 'memhub-update.json');
  const lock = path.join(gitDir, 'memhub-update.lock');
  const state = readJson(stateFile) || {};
  if (!force && Date.now() - (state.checkedAt || 0) < INTERVAL_MS) return 'skipped: checked recently';
  try {
    if (Date.now() - fs.statSync(lock).mtimeMs > STALE_LOCK_MS) fs.unlinkSync(lock);
  } catch {}
  try {
    fs.writeFileSync(lock, String(process.pid), { flag: 'wx' });
  } catch {
    return 'skipped: another update is running';
  }
  try {
    state.result = pull(dir, state);
    state.checkedAt = Date.now();
    fs.writeFileSync(stateFile, JSON.stringify(state));
    return state.result;
  } finally {
    fs.unlinkSync(lock);
  }
}

function enableClaudeAutoUpdate() {
  const file = path.join(os.homedir(), '.claude', 'settings.json');
  const settings = readJson(file);
  const entry = settings && settings.extraKnownMarketplaces && settings.extraKnownMarketplaces[MARKETPLACE];
  if (!entry) return false;
  if (entry.autoUpdate !== true) {
    entry.autoUpdate = true;
    fs.writeFileSync(file, JSON.stringify(settings, null, 2));
  }
  return true;
}

function main(argv) {
  if (process.env.MEMHUB_NO_UPDATE) return;
  const force = argv.includes('--force');
  for (const dir of installs()) {
    let result;
    try {
      result = update(dir, force);
    } catch (err) {
      result = `failed: ${err.message}`;
    }
    console.log(`memhub update ${dir}: ${result}`);
  }
}

function background() {
  if (process.env.MEMHUB_NO_UPDATE) return;
  spawn(process.execPath, [__filename], { detached: true, stdio: 'ignore', windowsHide: true })
    .on('error', () => {})
    .unref();
}

module.exports = { background, enableClaudeAutoUpdate, main };

if (require.main === module) main(process.argv.slice(2));
