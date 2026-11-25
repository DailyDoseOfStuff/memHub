// Single source of truth for where the memory lives.
//
// Resolution order:
//   1. MEMHUB_DATA env var (explicit override; docker-compose sets /data)
//   2. repo-local server/data when it already has a store.json
//      (personal/pre-provisioned edition: the existing graph keeps working
//       with no env var and no migration)
//   3. ~/.memhub-graph (public npm edition: every install gets its own
//      user-owned data dir; store.json is NOT shipped in the npm package)
const fs = require('fs');
const path = require('path');
const os = require('os');

function resolveDataDir() {
  if (process.env.MEMHUB_DATA) return path.resolve(process.env.MEMHUB_DATA);
  const repoData = path.join(__dirname, '..', 'data');
  if (fs.existsSync(path.join(repoData, 'store.json'))) return repoData;
  return path.join(os.homedir(), '.memhub-graph');
}

const DATA_DIR = resolveDataDir();
const STORE_FILE = path.join(DATA_DIR, 'store.json');

module.exports = { DATA_DIR, STORE_FILE };
