'use strict';

const assert = require('assert/strict');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawn, spawnSync } = require('child_process');

const REPO = path.resolve(__dirname, '..');
const RUST = process.env.MEMHUB_TEST_RUST === '1';
const TMP = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'memhub-update-')));
const HOME = path.join(TMP, 'home');
const SOURCE = path.join(TMP, 'source');
const ORIGIN = path.join(TMP, 'origin.git');
const INSTALL = path.join(TMP, 'install');
const PLUGIN = path.join(HOME, '.gemini', 'config', 'plugins', 'memhub');
const CLONES = {
  install: INSTALL,
  geminiPlugin: PLUGIN,
  geminiExtension: path.join(HOME, '.gemini', 'extensions', 'memhub'),
  antigravityPlugin: path.join(HOME, '.gemini', 'antigravity', 'plugins', 'memhub'),
  antigravityCliPlugin: path.join(HOME, '.gemini', 'antigravity-cli', 'plugins', 'memhub'),
  claudeMarketplace: path.join(HOME, '.claude', 'plugins', 'marketplaces', 'memhub-marketplace'),
};
const EXE = process.platform === 'win32' ? 'memhubd.exe' : 'memhubd';
const BIN = path.join(INSTALL, 'rust', 'target', 'release', EXE);
const ENV = { RUSTUP_HOME: path.join(os.homedir(), '.rustup'), CARGO_HOME: path.join(os.homedir(), '.cargo'), ...process.env, HOME, USERPROFILE: HOME, MEMHUB_DATA: path.join(TMP, 'data'), MEMHUB_NO_EMBED: '1' };
delete ENV.MEMHUB_NO_UPDATE;

const PROVIDERS = (home) => {
  const appData = path.join(home, 'AppData', 'Roaming');
  return [
    ['Codex CLI', path.join(home, '.codex', 'config.toml')],
    ['Cursor', path.join(home, '.cursor', 'mcp.json')],
    ['opencode', path.join(home, '.config', 'opencode', 'opencode.json')],
    ['Gemini CLI', path.join(home, '.gemini', 'settings.json')],
    ['Antigravity', path.join(home, '.gemini', 'config', 'mcp_config.json')],
    ['Antigravity legacy', path.join(home, '.gemini', 'antigravity-ide', 'mcp_config.json')],
    ['Claude Desktop', path.join(appData, 'Claude', 'claude_desktop_config.json')],
    ['VS Code', path.join(appData, 'Code', 'User', 'mcp.json')],
    ['Copilot CLI', path.join(home, '.copilot', 'config.json')],
    ['Freebuff Desktop', path.join(home, '.agents', 'mcp.json')],
  ];
};

function copyRepo(dest) {
  fs.mkdirSync(dest, { recursive: true });
  const files = sh('git', ['ls-files', '-co', '--exclude-standard'], REPO).split('\n');
  for (const file of files) {
    if (!fs.existsSync(path.join(REPO, file))) continue;
    fs.mkdirSync(path.dirname(path.join(dest, file)), { recursive: true });
    fs.copyFileSync(path.join(REPO, file), path.join(dest, file));
  }
}

function sh(command, args, cwd) {
  const res = spawnSync(command, args, { cwd, encoding: 'utf8', env: ENV });
  assert.equal(res.status, 0, `${command} ${args.join(' ')}\n${res.stderr}`);
  return res.stdout.trim();
}

const git = (dir, ...args) => sh('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'core.autocrlf=false', ...args], dir);
const version = (dir) => JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')).version;
const state = (dir) => {
  try {
    return JSON.parse(fs.readFileSync(path.join(dir, '.git', 'memhub-update.json'), 'utf8'));
  } catch {
    return null;
  }
};

function release(next) {
  const files = ['package.json'];
  if (RUST) files.push('rust/Cargo.toml', 'rust/Cargo.lock');
  const current = version(SOURCE);
  for (const file of files) {
    const full = path.join(SOURCE, file);
    const text = fs.readFileSync(full, 'utf8');
    const from = file.endsWith('lock') ? new RegExp(`(name = "memhub"\\r?\\nversion = ")${current}`) : new RegExp(`((?:"version": |^version = )")${current}`, 'm');
    fs.writeFileSync(full, text.replace(from, `$1${next}`));
  }
  git(SOURCE, 'commit', '-qam', next);
  git(SOURCE, 'push', '-q', ORIGIN, 'HEAD:master');
}

function update() {
  return sh(process.execPath, [path.join(INSTALL, 'tools', 'update.js'), '--force']);
}

function startMcp(command, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { env: ENV });
    let out = '';
    child.stdout.on('data', (chunk) => {
      out += chunk;
      if (out.includes('\n')) child.stdin.end();
    });
    const timer = setTimeout(() => reject(new Error('MCP server did not close its pipes')), 20000);
    child.on('error', reject);
    child.on('close', () => {
      clearTimeout(timer);
      try {
        const lines = out.split('\n').filter(Boolean).map((line) => JSON.parse(line));
        resolve(lines[0].result.serverInfo.version);
      } catch (err) {
        reject(new Error(`bad MCP stdout: ${out} ${err.message}`));
      }
    });
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: {} })}\n`);
  });
}

async function until(check, ms) {
  const end = Date.now() + ms;
  while (!check()) {
    assert.ok(Date.now() < end, 'timed out waiting for the background update');
    await new Promise((r) => setTimeout(r, 200));
  }
}

async function main() {
  fs.mkdirSync(HOME, { recursive: true });
  copyRepo(SOURCE);
  git(SOURCE, 'init', '-q', '-b', 'master');
  git(SOURCE, 'add', '-A');
  git(SOURCE, 'commit', '-qm', 'base');
  git(TMP, 'init', '-q', '--bare', '-b', 'master', ORIGIN);
  git(SOURCE, 'push', '-q', ORIGIN, 'HEAD:master');
  git(TMP, 'clone', '-q', ORIGIN, INSTALL);
  for (const dir of Object.values(CLONES).slice(1)) git(TMP, 'clone', '-q', ORIGIN, dir);

  const base = version(INSTALL);
  let command = process.execPath;
  let args = [path.join(INSTALL, 'server', 'src', 'mcp.js')];
  if (RUST) {
    sh('cargo', ['build', '--release', '--locked', '--manifest-path', path.join(INSTALL, 'rust', 'Cargo.toml')]);
    command = BIN;
    args = ['mcp'];
  }

  release('9.0.0');
  assert.equal(await startMcp(command, args), base);
  await until(() => Object.values(CLONES).every(state), 20 * 60 * 1000);
  for (const [name, dir] of Object.entries(CLONES)) assert.equal(version(dir), '9.0.0', `${name} clone was not updated`);
  if (RUST) assert.match(state(INSTALL).result, /engine rebuilt/);
  assert.equal(await startMcp(command, args), '9.0.0');
  console.log(`PASS MCP start updates the install and every harness clone (${RUST ? 'rust' : 'node'} engine)`);

  release('9.0.1');
  await startMcp(command, args);
  await new Promise((r) => setTimeout(r, 2000));
  assert.equal(version(INSTALL), '9.0.0');
  console.log('PASS no second check within the hour');

  fs.appendFileSync(path.join(INSTALL, 'README.md'), 'local edit');
  assert.match(update(), /local changes/);
  assert.equal(version(INSTALL), '9.0.0');
  git(INSTALL, 'checkout', '-q', 'README.md');
  console.log('PASS local changes are left alone');

  git(INSTALL, 'checkout', '-qb', 'work');
  assert.match(update(), /not on the default branch/);
  git(INSTALL, 'checkout', '-q', 'master');
  console.log('PASS other branches are left alone');

  git(INSTALL, 'remote', 'set-url', 'origin', path.join(TMP, 'missing.git'));
  assert.match(update(), /fetch failed/);
  git(INSTALL, 'remote', 'set-url', 'origin', ORIGIN);
  console.log('PASS unreachable remote is a no-op');

  assert.match(update(), /9\.0\.1/);
  assert.equal(version(INSTALL), '9.0.1');
  console.log('PASS manual update applies the next version');

  const settings = path.join(HOME, '.claude', 'settings.json');
  fs.mkdirSync(path.dirname(settings), { recursive: true });
  fs.writeFileSync(settings, JSON.stringify({ model: 'x', extraKnownMarketplaces: { 'memhub-marketplace': { source: {} } } }));
  sh(process.execPath, ['-e', 'require(process.argv[1]).enableClaudeAutoUpdate()', path.join(INSTALL, 'tools', 'update.js')]);
  const saved = JSON.parse(fs.readFileSync(settings, 'utf8'));
  assert.equal(saved.extraKnownMarketplaces['memhub-marketplace'].autoUpdate, true);
  assert.equal(saved.model, 'x');
  console.log('PASS Claude marketplace auto-update is enabled without touching other settings');

  if (process.platform === 'win32') {
    const appData = path.join(HOME, 'AppData', 'Roaming');
    fs.mkdirSync(appData, { recursive: true });
    const res = spawnSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(INSTALL, 'install.ps1'), '-SkipClaude'], { encoding: 'utf8', env: { ...ENV, APPDATA: appData } });
    assert.equal(res.status, 0, `install.ps1 failed\n${res.stdout}\n${res.stderr}`);
    const target = (RUST ? BIN : path.join(INSTALL, 'server', 'src', 'mcp.js')).replace(/\\/g, '/');
    for (const [name, file] of PROVIDERS(HOME)) {
      const text = fs.readFileSync(file, 'utf8').replace(/\\\\/g, '/').replace(/\\/g, '/');
      assert.ok(text.includes(target), `${name} config does not launch the updated install (${target})`);
    }
    console.log('PASS install.ps1 wires every provider to the auto-updated install');
  }

  const CACHE = path.join(TMP, 'plugin-cache-copy');
  copyRepo(CACHE);
  release('9.0.2');
  const cacheRun = sh(process.execPath, [path.join(CACHE, 'tools', 'update.js'), '--force']);
  assert.match(cacheRun, /not a git clone/);
  assert.equal(version(CLONES.claudeMarketplace), '9.0.2');
  console.log('PASS a copied Claude plugin updates the marketplace clone');

  const versions = [
    version(REPO),
    JSON.parse(fs.readFileSync(path.join(REPO, '.claude-plugin', 'plugin.json'), 'utf8')).version,
    JSON.parse(fs.readFileSync(path.join(REPO, '.claude-plugin', 'marketplace.json'), 'utf8')).plugins[0].version,
    fs.readFileSync(path.join(REPO, 'rust', 'Cargo.toml'), 'utf8').match(/^version = "([^"]+)"/m)[1],
  ];
  assert.deepEqual(new Set(versions).size, 1, `version mismatch: ${versions.join(', ')}`);
  assert.ok(fs.readFileSync(path.join(REPO, 'web', 'index.html'), 'utf8').includes(`<em>v${versions[0].replace(/\.\d+$/, '')}</em>`), 'web header version is stale');
  console.log('PASS every manifest carries the same version');
}

main()
  .catch((err) => {
    console.error(`FAIL ${err.message}`);
    process.exitCode = 1;
  })
  .finally(() => {
    try {
      fs.rmSync(TMP, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
    } catch {}
  });
