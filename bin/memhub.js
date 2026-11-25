#!/usr/bin/env node
// memHub CLI (npm edition).
//
//   memhub serve            start the web UI + REST API (default command)
//   memhub mcp              run the MCP stdio server (what agents point at)
//   memhub setup            wire memHub MCP into Claude Desktop, Claude Code,
//                           Cursor, opencode, Codex, Gemini, Antigravity,
//                           VS Code and Copilot CLI
//   memhub setup --only claude-desktop,cursor
//   memhub backup           full JSON backup into the data dir
//   memhub import <dir>     universal folder-tree importer
//   memhub codegraph <dir>  symbol-level code importer
//   memhub data             print the resolved data dir
//
// Data dir: MEMHUB_DATA env var, else repo-local server/data when it exists
// (personal edition), else ~/.memhub-graph (public npm edition).
'use strict';

const fs = require('fs');
const path = require('path');
const os = require('os');
const { spawnSync } = require('child_process');

const ROOT = path.join(__dirname, '..');
const MCP = path.join(ROOT, 'server', 'src', 'mcp.js');
const { DATA_DIR } = require(path.join(ROOT, 'server', 'src', 'paths.js'));
const engine = require(path.join(ROOT, 'server', 'src', 'engine.js'));

// ---------- helpers ----------

function readJson(file) {
  if (!fs.existsSync(file)) return {};
  let raw = fs.readFileSync(file, 'utf8');
  // strip UTF-8 BOM: JSON.parse fails on it
  if (raw.charCodeAt(0) === 0xfeff) raw = raw.slice(1);
  if (!raw.trim()) return {};
  try {
    return JSON.parse(raw);
  } catch (err) {
    console.error(`  !! ${file} is not valid JSON (${err.message}) - skipping this tool`);
    return null;
  }
}

function writeJson(file, json) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(json, null, 2));
}

function mergeMcpEntry(file, key, entry) {
  const json = readJson(file);
  if (json === null) return false;
  json.mcpServers = json.mcpServers || {};
  json.mcpServers[key] = entry;
  writeJson(file, json);
  return true;
}

function mergeOpenCodeEntry(file, entry) {
  const json = readJson(file);
  if (json === null) return false;
  json.mcp = json.mcp || {};
  json.mcp.memhub = entry;
  writeJson(file, json);
  return true;
}

function mergeVsCodeEntry(file, entry) {
  const json = readJson(file);
  if (json === null) return false;
  json.servers = json.servers || {};
  json.servers.memhub = entry;
  writeJson(file, json);
  return true;
}

function mergeCodexToml(file, mcpPath) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  let toml = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
  // drop any previous memhub block, then append the fresh one
  toml = toml.replace(/\[mcp_servers\.memhub\][\s\S]*?(?=\r?\n\[|\s*$)/, '').trimEnd();
  const block = `[mcp_servers.memhub]\ncommand = "node"\nargs = ["${mcpPath.replace(/\\/g, '/')}"]\n`;
  toml = toml ? toml + '\n\n' + block : block;
  fs.writeFileSync(file, toml);
}

// ---------- per-tool wiring ----------

const TOOLS = {
  'claude-desktop'() {
    const file = path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'Claude', 'claude_desktop_config.json');
    const ok = mergeMcpEntry(file, 'memhub', {
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'claude-desktop' },
    });
    console.log(`=> Claude Desktop: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  'claude-code'() {
    console.log('=> Claude Code: claude mcp add memHub (user scope)');
    const res = spawnSync('claude', ['mcp', 'add', 'memHub', '-s', 'user', '--', 'node', MCP], {
      stdio: 'inherit',
      shell: process.platform === 'win32',
    });
    if (res.error || res.status !== 0) {
      console.error('   claude CLI not found or failed - wire manually:');
      console.error(`   claude mcp add memHub -s user -- node "${MCP}"`);
      return false;
    }
    return true;
  },
  cursor() {
    const file = path.join(os.homedir(), '.cursor', 'mcp.json');
    const ok = mergeMcpEntry(file, 'memhub', {
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'cursor' },
    });
    console.log(`=> Cursor: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  opencode() {
    const file = path.join(os.homedir(), '.config', 'opencode', 'opencode.json');
    const ok = mergeOpenCodeEntry(file, {
      type: 'local',
      enabled: true,
      command: { command: 'node', args: [MCP] },
    });
    console.log(`=> opencode: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  codex() {
    const file = path.join(os.homedir(), '.codex', 'config.toml');
    mergeCodexToml(file, MCP);
    console.log(`=> Codex CLI: ${file}`);
    return true;
  },
  gemini() {
    const file = path.join(os.homedir(), '.gemini', 'settings.json');
    const ok = mergeMcpEntry(file, 'memhub', {
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'gemini-cli' },
    });
    console.log(`=> Gemini CLI: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  antigravity() {
    const file = path.join(os.homedir(), '.gemini', 'antigravity-ide', 'mcp_config.json');
    const ok = mergeMcpEntry(file, 'memhub', {
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'antigravity' },
    });
    console.log(`=> Antigravity IDE: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  vscode() {
    const file = path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'Code', 'User', 'mcp.json');
    const ok = mergeVsCodeEntry(file, {
      transport: 'stdio',
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'vscode' },
    });
    console.log(`=> VS Code (Copilot): ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  copilot() {
    const file = path.join(os.homedir(), '.copilot', 'config.json');
    const ok = mergeMcpEntry(file, 'memhub', {
      command: 'node',
      args: [MCP],
      env: { MEMHUB_AGENT: 'copilot-cli' },
    });
    console.log(`=> Copilot CLI: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
};

function runSetup(argv) {
  let only = null;
  let dryRun = false;
  for (const a of argv) {
    if (a === '--dry-run') dryRun = true;
    else if (a === '--only') only = [];
    else if (Array.isArray(only)) only.push(...a.replace(/^--?/, '').split(',').map((s) => s.trim()).filter(Boolean));
  }
  const names = only ? only.filter((n) => TOOLS[n]) : Object.keys(TOOLS);
  if (dryRun) {
    console.log(`(dry-run) would wire: ${names.join(', ')}\n   mcp path: ${MCP}\n   data dir: ${DATA_DIR}`);
    return;
  }
  let ok = 0;
  for (const n of names) {
    if (TOOLS[n]()) ok++;
  }
  console.log(`\nDone (${ok}/${names.length} wired). All tools share: ${DATA_DIR}`);
  console.log('Start the universe UI:  memhub serve   ->  http://127.0.0.1:4777');
}

// ---------- dispatch ----------

const [cmd, ...rest] = process.argv.slice(2);

switch (cmd || 'serve') {
  case 'serve':
  case 'start':
  case 'web':
    if (engine.delegateSync('serve', rest)) break;
    require(path.join(ROOT, 'server', 'src', 'index.js'));
    break;
  case 'mcp':
    if (engine.delegateSync('mcp', rest)) break;
    require(MCP);
    break;
  case 'setup':
    runSetup(rest);
    break;
  case 'backup': {
    const graph = require(path.join(ROOT, 'server', 'src', 'graph.js'));
    const res = graph.makeBackupFile();
    console.log(res.ok ? `Backup written: ${res.file}` : 'Backup failed');
    break;
  }
  case 'import': {
    if (!rest[0]) { console.error('usage: memhub import <dir>'); process.exitCode = 1; break; }
    const res = spawnSync(process.execPath, [path.join(ROOT, 'tools', 'import.js'), ...rest], { stdio: 'inherit' });
    process.exitCode = res.status || 0;
    break;
  }
  case 'codegraph': {
    if (!rest[0]) { console.error('usage: memhub codegraph <dir>'); process.exitCode = 1; break; }
    const res = spawnSync(process.execPath, [path.join(ROOT, 'tools', 'codegraph.js'), ...rest], { stdio: 'inherit' });
    process.exitCode = res.status || 0;
    break;
  }
  case 'data':
    console.log(DATA_DIR);
    break;
  case 'graphs': {
    const res = engine.delegateSync('graphs', rest);
    if (!res) console.log('graphs require the Rust engine (rust/target/release/memhubd)');
    break;
  }
  case 'recompute-layout': {
    const res = engine.delegateSync('recompute-layout', rest);
    if (!res) console.log('recompute-layout requires the Rust engine (rust/target/release/memhubd)');
    break;
  }
  case 'help':
  case '--help':
  case '-h':
    console.log(fs.readFileSync(path.join(ROOT, 'README.md'), 'utf8').split('\n').slice(0, 0) && [
      'memHub - cross-model memory and knowledge-graph hub',
      '',
      '  memhub serve            web UI + REST API on http://127.0.0.1:4777',
      '  memhub mcp              MCP stdio server (what agents run)',
      '  memhub graphs           list isolated per-project graphs',
      '  memhub recompute-layout force a deterministic layout rebuild',
      '  memhub setup            wire MCP into Claude Desktop/Code, Cursor,',
      '                          opencode, Codex, Gemini, Antigravity, VS Code, Copilot',
      '  memhub backup           full JSON backup into the data dir',
      '  memhub import <dir>     folder-tree importer',
      '  memhub codegraph <dir>  symbol-level code importer',
      '  memhub data             print the resolved data dir',
    ].join('\n'));
    break;
  default:
    console.error(`unknown command: ${cmd} (try: memhub help)`);
    process.exitCode = 1;
}
