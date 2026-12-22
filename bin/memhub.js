#!/usr/bin/env node
// memHub CLI (npm edition).
//
//   memhub serve            start the web UI + REST API (default command)
//   memhub mcp              run the MCP stdio server (what agents point at)
//   memhub setup            wire memHub MCP into Claude Desktop, Claude Code,
//                           Cursor, opencode, Codex, Gemini, Antigravity,
//                           VS Code, Copilot CLI and Freebuff Desktop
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

function mcpLaunchSpec() {
  const rustBin = engine.rustBinary();
  if (rustBin) return { command: rustBin, args: ['mcp'], engine: 'rust' };
  return { command: 'node', args: [MCP], engine: 'node' };
}

function mergeCodexToml(file, spec) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  let toml = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
  // drop any previous memhub block, then append the fresh one
  toml = toml.replace(/\[mcp_servers\.memhub\][\s\S]*?(?=\r?\n\[|\s*$)/, '').trimEnd();
  const cmd = spec.command.replace(/\\/g, '/');
  const args = spec.args.map((a) => `"${a.replace(/\\/g, '/')}"`).join(', ');
  const dataDir = DATA_DIR.replace(/\\/g, '/');
  const block = `[mcp_servers.memhub]\ncommand = "${cmd}"\nargs = [${args}]\nenv = { MEMHUB_AGENT = "codex", MEMHUB_DATA = "${dataDir}" }\n`;
  toml = toml ? toml + '\n\n' + block : block;
  fs.writeFileSync(file, toml);
}

// ---------- per-tool wiring ----------

function mcpEntry(agent) {
  const spec = mcpLaunchSpec();
  return {
    command: spec.command,
    args: spec.args,
    env: { MEMHUB_AGENT: agent, MEMHUB_DATA: DATA_DIR },
  };
}

const TOOLS = {
  'claude-desktop'() {
    const file = path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'Claude', 'claude_desktop_config.json');
    const ok = mergeMcpEntry(file, 'memhub', mcpEntry('claude-desktop'));
    console.log(`=> Claude Desktop: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  'claude-code'() {
    const file = path.join(os.homedir(), '.claude.json');
    const ok = mergeMcpEntry(file, 'memhub', { type: 'stdio', ...mcpEntry('claude-code') });
    console.log(`=> Claude Code: ${file}${ok ? '' : ' (skipped)'}`);
    if (require(path.join(ROOT, 'tools', 'update.js')).enableClaudeAutoUpdate()) console.log('   plugin marketplace auto-update enabled');
    return ok;
  },
  cursor() {
    const file = path.join(os.homedir(), '.cursor', 'mcp.json');
    const ok = mergeMcpEntry(file, 'memhub', mcpEntry('cursor'));
    console.log(`=> Cursor: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  opencode() {
    const file = path.join(os.homedir(), '.config', 'opencode', 'opencode.json');
    const spec = mcpLaunchSpec();
    const ok = mergeOpenCodeEntry(file, {
      type: 'local',
      enabled: true,
      command: [spec.command, ...spec.args],
      environment: { MEMHUB_AGENT: 'opencode', MEMHUB_DATA: DATA_DIR },
    });
    console.log(`=> opencode: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  codex() {
    const file = path.join(os.homedir(), '.codex', 'config.toml');
    mergeCodexToml(file, mcpLaunchSpec());
    console.log(`=> Codex CLI: ${file}`);
    return true;
  },
  gemini() {
    const file = path.join(os.homedir(), '.gemini', 'settings.json');
    const ok = mergeMcpEntry(file, 'memhub', mcpEntry('gemini-cli'));
    console.log(`=> Gemini CLI: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  antigravity() {
    const files = [
      path.join(os.homedir(), '.gemini', 'config', 'mcp_config.json'),
      path.join(os.homedir(), '.gemini', 'antigravity-ide', 'mcp_config.json'),
    ];
    let okAll = true;
    for (const file of files) {
      const ok = mergeMcpEntry(file, 'memhub', mcpEntry('antigravity'));
      console.log(`=> Antigravity: ${file}${ok ? '' : ' (skipped)'}`);
      okAll = okAll && ok;
    }
    return okAll;
  },
  vscode() {
    const file = path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'Code', 'User', 'mcp.json');
    const ok = mergeVsCodeEntry(file, {
      transport: 'stdio',
      ...mcpEntry('vscode'),
    });
    console.log(`=> VS Code (Copilot): ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  copilot() {
    const file = path.join(os.homedir(), '.copilot', 'config.json');
    const ok = mergeMcpEntry(file, 'memhub', mcpEntry('copilot-cli'));
    console.log(`=> Copilot CLI: ${file}${ok ? '' : ' (skipped)'}`);
    return ok;
  },
  freebuff() {
    const file = path.join(os.homedir(), '.agents', 'mcp.json');
    const ok = mergeMcpEntry(file, 'memhub', mcpEntry('freebuff'));
    console.log(`=> Freebuff Desktop: ${file}${ok ? '' : ' (skipped)'} (enable under Settings > Connectors)`);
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
    const spec = mcpLaunchSpec();
    console.log(`(dry-run) would wire: ${names.join(', ')}\n   engine: ${spec.engine}\n   command: ${spec.command} ${spec.args.join(' ')}\n   data dir: ${DATA_DIR}`);
    return;
  }
  let ok = 0;
  for (const n of names) {
    if (TOOLS[n]()) ok++;
  }
  console.log(`\nDone (${ok}/${names.length} wired). All tools share: ${DATA_DIR}`);
  console.log('Start the universe UI:  memhub serve   ->  http://127.0.0.1:4777');
}

// ---------- graph intelligence (CLI, reads the local store directly) ----------

function localStore() {
  const store = require(path.join(ROOT, 'server', 'src', 'store.js'));
  store.load();
  return store;
}

function optValue(args, name, fallback) {
  const i = args.indexOf(name);
  if (i >= 0 && args[i + 1] != null) return args[i + 1];
  return fallback;
}

function graphTools(args, fn) {
  const store = localStore();
  const analyze = require(path.join(ROOT, 'server', 'src', 'analyze.js'));
  try {
    const out = fn(store.getStore(), analyze);
    if (out !== undefined) console.log(typeof out === 'string' ? out : JSON.stringify(out, null, 2));
  } finally {
    try { store.closeForExit(); } catch { /* best effort */ }
  }
}

function runExport(args) {
  const store = localStore();
  const analyze = require(path.join(ROOT, 'server', 'src', 'analyze.js'));
  const exporter = require(path.join(ROOT, 'server', 'src', 'export.js'));
  const format = optValue(args, '--format', args[0] && !args[0].startsWith('--') ? args[0] : 'json');
  const outFile = optValue(args, '--out', null);
  try {
    const s = store.getStore();
    if (format === 'wiki' || format === 'obsidian') {
      const dir = outFile || path.join(process.cwd(), `memhub-${format}`);
      const files = exporter.markdownFiles(s, analyze, { format });
      fs.mkdirSync(dir, { recursive: true });
      for (const [name, body] of Object.entries(files)) fs.writeFileSync(path.join(dir, name), body);
      console.log(`Wrote ${Object.keys(files).length} markdown files to ${dir}`);
      return;
    }
    const out = exporter.render(s, analyze, format);
    if (outFile) {
      fs.mkdirSync(path.dirname(path.resolve(outFile)), { recursive: true });
      fs.writeFileSync(outFile, out.body);
      console.log(`Wrote ${format} export to ${outFile}`);
    } else {
      process.stdout.write(out.body + (out.body.endsWith('\n') ? '' : '\n'));
    }
  } finally {
    try { store.closeForExit(); } catch { /* best effort */ }
  }
}

function delegateRust(command, args) {
  const res = engine.delegateSync(command, args);
  if (!res) return false;
  process.exitCode = res.status == null ? 0 : res.status;
  return true;
}

// ---------- dispatch ----------

const [cmd, ...rest] = process.argv.slice(2);

switch (cmd || 'serve') {
  case 'serve':
  case 'start':
  case 'web':
    if (delegateRust('serve', rest)) break;
    require(path.join(ROOT, 'server', 'src', 'index.js'));
    break;
  case 'mcp':
    if (delegateRust('mcp', rest)) break;
    require(MCP);
    break;
  case 'update':
    require(path.join(ROOT, 'tools', 'update.js')).main(['--force']);
    break;
  case 'run':
  case 'exec':
    if (!delegateRust('run', rest)) {
      console.error('run/exec requires the Rust engine (rust/target/release/memhubd)');
      process.exitCode = 1;
    }
    break;
  case 'compact':
    if (!delegateRust('compact', rest)) {
      console.error('compact requires the Rust engine (rust/target/release/memhubd)');
      process.exitCode = 1;
    }
    break;
  case 'tokens':
    if (!delegateRust('tokens', rest)) {
      console.error('tokens requires the Rust engine (rust/target/release/memhubd)');
      process.exitCode = 1;
    }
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
  case 'analyze':
    if (delegateRust('analyze', rest)) break;
    graphTools(rest, (s, a) => a.summary(s, {
      god: optValue(rest, '--god', 10),
      communities: optValue(rest, '--communities', 20),
      cycles: optValue(rest, '--cycles', 10),
      surprising: optValue(rest, '--surprising', 10),
    }));
    break;
  case 'god':
  case 'hubs':
    if (delegateRust('god', rest)) break;
    graphTools(rest, (s, a) => a.godNodes(s, optValue(rest, '--limit', 20)));
    break;
  case 'communities':
    if (delegateRust('communities', rest)) break;
    graphTools(rest, (s, a) => a.communities(s, optValue(rest, '--limit', 50)));
    break;
  case 'path': {
    if (delegateRust('path', rest)) break;
    if (rest.length < 2) { console.error('usage: memhub path <from> <to>'); process.exitCode = 1; break; }
    graphTools(rest, (s, a) => a.shortestPath(s, rest[0], rest[1]));
    break;
  }
  case 'explain': {
    if (delegateRust('explain', rest)) break;
    if (!rest[0]) { console.error('usage: memhub explain <id-or-label>'); process.exitCode = 1; break; }
    graphTools(rest, (s, a) => a.explain(s, rest[0]));
    break;
  }
  case 'scope':
  case 'query': {
    if (delegateRust('query', rest)) break;
    const positional = [];
    for (let i = 0; i < rest.length; i++) {
      if (rest[i] === '--limit' || rest[i] === '--hops') { i++; continue; }
      positional.push(rest[i]);
    }
    const q = positional.join(' ').trim();
    if (!q) { console.error('usage: memhub query "<question>" [--limit 5] [--hops 1]'); process.exitCode = 1; break; }
    graphTools(rest, (s, a) => {
      const graph = require(path.join(ROOT, 'server', 'src', 'graph.js'));
      const hits = graph.search(q, Number(optValue(rest, '--limit', 5)) || 5);
      return { hits, ...a.scope(s, hits, { hops: Number(optValue(rest, '--hops', 1)), limit: 60 }) };
    });
    break;
  }
  case 'export':
    if (delegateRust('export', rest)) break;
    runExport(rest);
    break;
  case 'graphs': {
    if (!delegateRust('graphs', rest)) console.log('graphs require the Rust engine (rust/target/release/memhubd)');
    break;
  }
  case 'recompute-layout': {
    if (!delegateRust('recompute-layout', rest)) console.log('recompute-layout requires the Rust engine (rust/target/release/memhubd)');
    break;
  }
  case 'help':
  case '--help':
  case '-h':
    console.log(fs.readFileSync(path.join(ROOT, 'README.md'), 'utf8').split('\n').slice(0, 0) && [
      'memHub - cross-model memory and knowledge-graph hub',
      '',
      '  memhub serve            web UI + REST API on http://127.0.0.1:4777',
      '  memhub mcp              MCP stdio server (Rust-backed; JS fallback)',
      '  memhub run <cmd...>     run terminal command with Rust output compaction',
      '  memhub compact          compact stdin terminal output with Rust compactor',
      '  memhub tokens           show global token savings (recall + terminal)',
      '  memhub graphs           list isolated per-project graphs',
      '  memhub recompute-layout force a deterministic layout rebuild',
      '  memhub setup            wire MCP into Claude Desktop/Code, Cursor,',
      '                          opencode, Codex, Gemini, Antigravity, VS Code, Copilot,',
      '                          Freebuff Desktop',
      '  memhub backup           full JSON backup into the data dir',
      '  memhub import <dir>     folder-tree importer',
      '  memhub codegraph <dir>  symbol-level code importer',
      '  memhub data             print the resolved data dir',
      '  memhub analyze          hubs, communities, cycles, surprising links',
      '  memhub god [--limit N]  most-connected nodes',
      '  memhub communities      deterministic subsystems',
      '  memhub path <from> <to> shortest connection, weakest-hop confidence',
      '  memhub explain <id>     node community, degree and neighbours',
      '  memhub query <text>     scoped subgraph for a question',
      '  memhub export [format]  json|html|svg|graphml|cypher|wiki|obsidian',
      '                          (--format F --out FILE; wiki/obsidian write a dir)',
    ].join('\n'));
    break;
  default:
    console.error(`unknown command: ${cmd} (try: memhub help)`);
    process.exitCode = 1;
}
