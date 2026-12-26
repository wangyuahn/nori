// Stages Nori's default plugins into `bundled-plugins/<id>/` so electron-builder can ship them as
// extraResources (`resources/plugins`). Runs automatically as electron-builder's `beforePack` hook
// and can also be run manually (`node scripts/bundle-plugins.cjs`).
const fs = require('node:fs');
const path = require('node:path');

const repoRoot = path.resolve(__dirname, '../../..');
const outRoot = path.resolve(__dirname, '../bundled-plugins');

// Explicit allowlist: `prompts` was merged into Manager and is intentionally excluded.
const DEFAULT_PLUGINS = [
  { id: 'manager', source: path.join(repoRoot, 'plugins/manager') },
  { id: 'providers', source: path.join(repoRoot, 'plugins/providers') },
  { id: 'markdown', source: path.join(repoRoot, 'plugins/markdown/package') },
  { id: 'mcp', source: path.join(repoRoot, 'plugins/mcp') },
  { id: 'search', source: path.join(repoRoot, 'plugins/search') },
  { id: 'changes', source: path.join(repoRoot, 'plugins/changes') },
];

const SKIP_NAMES = new Set(['__pycache__', 'node_modules', '.git', '.DS_Store', '.pytest_cache', 'src', 'scripts']);

function shouldSkip(name) {
  return SKIP_NAMES.has(name) || name.startsWith('test') || name.endsWith('.pyc');
}

function copyFiltered(src, dst) {
  const stat = fs.statSync(src);
  if (stat.isDirectory()) {
    fs.mkdirSync(dst, { recursive: true });
    for (const name of fs.readdirSync(src)) {
      if (shouldSkip(name)) continue;
      copyFiltered(path.join(src, name), path.join(dst, name));
    }
    return;
  }
  fs.mkdirSync(path.dirname(dst), { recursive: true });
  fs.copyFileSync(src, dst);
}

function stagePlugins() {
  fs.rmSync(outRoot, { recursive: true, force: true });
  fs.mkdirSync(outRoot, { recursive: true });
  for (const { id, source } of DEFAULT_PLUGINS) {
    if (!fs.existsSync(path.join(source, 'plugin.toml'))) {
      throw new Error(`Default plugin manifest missing: ${path.join(source, 'plugin.toml')}`);
    }
    const dest = path.join(outRoot, id);
    copyFiltered(source, dest);
    const manifest = fs.readFileSync(path.join(dest, 'plugin.toml'), 'utf8');
    if (/^\[ui\]/m.test(manifest)) {
      const moduleMatch = manifest.match(/^module\s*=\s*"([^"]+)"/m);
      const relUi = moduleMatch ? moduleMatch[1] : 'ui/index.js';
      if (!fs.existsSync(path.join(dest, relUi))) {
        throw new Error(`Default plugin ${id} UI bundle missing: ${relUi} (build it before packaging)`);
      }
    }
  }
  return outRoot;
}

module.exports = async function beforePack() {
  const dir = stagePlugins();
  console.log(`  • staged default plugins for desktop bundle  dir=${dir}`);
};

module.exports.default = module.exports;
module.exports.stagePlugins = stagePlugins;

if (require.main === module) {
  stagePlugins();
}
