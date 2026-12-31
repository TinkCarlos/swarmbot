import { build } from 'esbuild';
import { builtinModules } from 'node:module';
import { fileURLToPath } from 'node:url';
import { readFileSync } from 'node:fs';

const result = await build({
  absWorkingDir: fileURLToPath(new URL('.', import.meta.url)),
  entryPoints: {worker: 'worker.ts', 'pi-ask-guard': 'adapters/pi-ask-guard.ts', 'pi-bridge': 'adapters/pi-bridge.ts'},
  bundle: true, platform: 'node', target: 'node20', format: 'esm',
  outdir: '.', outExtension: {'.js': '.mjs'}, metafile: true,
  banner: {js: '/*\n' + readFileSync(new URL('ZeroGrok.LICENSE', import.meta.url), 'utf8') + '\n*/'},
});
for (const file of Object.values(result.metafile.outputs)) {
  for (const dep of file.imports) {
    if (!builtinModules.includes(dep.path.replace(/^node:/, ''))) throw new Error(dep.path);
  }
}
