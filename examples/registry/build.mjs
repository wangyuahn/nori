#!/usr/bin/env node
// Packs every directory in examples/plugins into a local registry:
// examples/registry/dist/<id>-<version>.tar.gz and examples/registry/index.json.
//
//   node examples/registry/build.mjs
//   nori pkg registry add examples examples/registry
//   nori pkg install hello-ui
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const plugins = join(here, '..', 'plugins');
const dist = join(here, 'dist');
mkdirSync(dist, { recursive: true });

function readManifest(dir) {
  const text = readFileSync(join(dir, 'plugin.toml'), 'utf8');
  const field = name => text.match(new RegExp(`^${name} = "(.*)"`, 'm'))?.[1] ?? '';
  const dependencies = {};
  const section = text.split(/^\[dependencies\]\s*$/m)[1]?.split(/^\[/m)[0] ?? '';
  for (const [, id, requirement] of section.matchAll(/^([a-z0-9_-]+) = "(.*)"$/gm)) dependencies[id] = requirement;
  return { id: field('id'), version: field('version'), description: field('description'), dependencies };
}

const packages = {};
for (const name of readdirSync(plugins)) {
  const dir = join(plugins, name);
  if (!existsSync(join(dir, 'plugin.toml'))) continue;
  if (existsSync(join(dir, 'src', 'index.jsx'))) {
    execFileSync('node', [
      join(here, '..', '..', 'apps', 'nori-ui', 'scripts', 'build-ui-plugin.mjs'),
      join(dir, 'src', 'index.jsx'),
      join(dir, 'ui', 'index.js'),
    ], { stdio: 'inherit' });
  }
  const manifest = readManifest(dir);
  const archive = `${manifest.id}-${manifest.version}.tar.gz`;
  execFileSync('tar', ['-czf', join(dist, archive), '-C', dir, '.']);
  const sha256 = createHash('sha256').update(readFileSync(join(dist, archive))).digest('hex');
  packages[manifest.id] = {
    description: manifest.description,
    versions: { [manifest.version]: { archive: `dist/${archive}`, sha256, dependencies: manifest.dependencies } },
  };
}

writeFileSync(join(here, 'index.json'), `${JSON.stringify({ packages }, null, 2)}\n`);
console.log(`Packed ${Object.keys(packages).length} package(s) into ${dist}`);
