#!/usr/bin/env node
// Bundles a UI plugin into one ES module that renders with the host's React.
//
//   node scripts/build-ui-plugin.mjs <entry> <outfile>
//
// The plugin's `import ... from 'react'` is replaced by the core's React instance, which the core
// publishes as `globalThis.__NORI__.react` before it loads any plugin.
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';

const [entry, outfile] = process.argv.slice(2);
if (!entry || !outfile) {
  console.error('usage: build-ui-plugin.mjs ENTRY OUTFILE');
  process.exit(1);
}

const reactExports = Object.keys(createRequire(import.meta.url)('react'));

await build({
  entryPoints: [resolve(entry)],
  outfile: resolve(outfile),
  bundle: true,
  nodePaths: [fileURLToPath(new URL('../node_modules', import.meta.url))],
  format: 'esm',
  target: 'es2022',
  jsx: 'transform',
  jsxFactory: 'React.createElement',
  jsxFragment: 'React.Fragment',
  plugins: [{
    name: 'host-react',
    setup(builder) {
      builder.onResolve({ filter: /^react$/ }, () => ({ path: 'react', namespace: 'host-react' }));
      builder.onLoad({ filter: /.*/, namespace: 'host-react' }, () => ({
        contents: `const R = globalThis.__NORI__.react;\nexport default R;\nexport const { ${reactExports.join(', ')} } = R;\n`,
        loader: 'js',
      }));
    },
  }],
});
