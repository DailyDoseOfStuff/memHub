'use strict';
// Optional Rust engine bridge.
//
// The JavaScript server stays the reference implementation. When a release
// binary exists next to this checkout, `memhub serve` and `memhub mcp` hand the
// process over to it so agents get the faster store, layout and HTTP paths.
// MEMHUB_ENGINE=node forces the JS implementation; MEMHUB_BIN points at a
// binary outside the checkout.

const fs = require('fs');
const path = require('path');
const { spawn, spawnSync } = require('child_process');

const ROOT = path.join(__dirname, '..', '..');

function rustBinary() {
  if ((process.env.MEMHUB_ENGINE || '').toLowerCase() === 'node') return null;
  const exe = process.platform === 'win32' ? 'memhubd.exe' : 'memhubd';
  const candidates = [process.env.MEMHUB_BIN, path.join(ROOT, 'rust', 'target', 'release', exe)];
  for (const file of candidates) {
    if (!file) continue;
    try {
      if (fs.statSync(file).isFile()) return file;
    } catch {
      // missing candidate: try the next one
    }
  }
  return null;
}

/// Replace this process with `memhubd <command>`. Returns false when no
/// binary is available so the caller can keep running the JS implementation.
function delegate(command, args = []) {
  const bin = rustBinary();
  if (!bin) return false;
  const child = spawn(bin, [command, ...args], { stdio: 'inherit', env: process.env });
  for (const sig of ['SIGINT', 'SIGTERM']) {
    process.on(sig, () => {
      try {
        child.kill(sig);
      } catch {
        // child already gone
      }
    });
  }
  child.on('error', (err) => {
    console.error(`[memhub] rust engine failed (${bin}): ${err.message}`);
    process.exit(1);
  });
  child.on('exit', (code, signal) => {
    if (signal) process.kill(process.pid, signal);
    else process.exit(code == null ? 0 : code);
  });
  return true;
}

/// Blocking variant for CLI dispatch. Returns null when no binary exists.
function delegateSync(command, args = []) {
  const bin = rustBinary();
  if (!bin) return null;
  return spawnSync(bin, [command, ...args], { stdio: 'inherit', env: process.env });
}

module.exports = { ROOT, rustBinary, delegate, delegateSync };
