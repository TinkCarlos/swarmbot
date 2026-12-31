// No Bot fixtures or model requests. Check the actual deliverables in isolation.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, rmSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { build } from 'esbuild';

const root = fileURLToPath(new URL('.', import.meta.url));
const tmp = mkdtempSync(join(root, 'check-'));
try {
  copyFileSync(join(root, 'worker.mjs'), join(tmp, 'worker.mjs'));
  const proc = spawnSync(process.execPath, ['worker.mjs'], {
    cwd:tmp, stdio:['ignore','pipe','pipe'], encoding:'utf8', timeout:5000, env:{SWARM_DATA_DIR:tmp},
  });
  assert.equal(proc.status, 0);
  assert.equal(proc.stderr, '');
  const reply = JSON.parse(proc.stdout);
  assert.equal(reply.ok, false);
  assert.match(reply.error, /JSON/);
  const invalid = spawnSync(process.execPath, ['worker.mjs'], {
    cwd:tmp, input:proc.stdout, encoding:'utf8', timeout:5000, env:{SWARM_DATA_DIR:tmp},
  });
  assert.equal(invalid.status, 0);
  assert.match(JSON.parse(invalid.stdout).error, /sessionId/);
  await build({
    absWorkingDir:root, entryPoints:['environment.ts','adapters/pi.ts','adapters/cursor.ts','adapters/interface.ts'],
    outdir:tmp, outExtension:{'.js':'.mjs'}, entryNames:'[name]', bundle:true, platform:'node', format:'esm',
  });
  const {resolvePiGuardPath, resolvePiBridgePath} = await import(join(tmp,'pi.mjs'));
  assert.throws(resolvePiGuardPath, /pi-ask-guard/);
  assert.throws(resolvePiBridgePath, /pi-bridge/);
  copyFileSync(join(root, 'pi-ask-guard.mjs'), join(tmp, 'pi-ask-guard.mjs'));
  copyFileSync(join(root, 'pi-bridge.mjs'), join(tmp, 'pi-bridge.mjs'));
  const guard = await import(join(tmp,'pi-ask-guard.mjs'));
  assert.equal(typeof guard.default, 'function');
  assert.equal(resolvePiGuardPath(), join(tmp,'pi-ask-guard.mjs'));
  const bridge = await import(join(tmp,'pi-bridge.mjs'));
  assert.equal(typeof bridge.default, 'function');
  assert.equal(resolvePiBridgePath(), join(tmp,'pi-bridge.mjs'));
  const registered = [];
  process.env.ZEROGROK_BRIDGE_URL = 'http://127.0.0.1:43123/mcp';
  process.env.ZEROGROK_BRIDGE_TOKEN = 'check-tok';
  process.env.ZEROGROK_BRIDGE_TIMEOUT_SEC = '120';
  bridge.default({ registerMcpServer: (name, cfg) => registered.push({ name, cfg }) });
  assert.equal(registered.length, 1);
  assert.equal(registered[0].name, 'zerogrok');
  assert.equal(registered[0].cfg.url, 'http://127.0.0.1:43123/mcp');
  assert.equal(registered[0].cfg.timeout, 120);
  assert.equal(process.env.ZEROGROK_BRIDGE_URL, undefined);
  assert.equal(process.env.ZEROGROK_BRIDGE_TOKEN, undefined);
  assert.equal(process.env.ZEROGROK_BRIDGE_TIMEOUT_SEC, undefined);
  bridge.default({ registerMcpServer: (name, cfg) => registered.push({ name, cfg }) });
  assert.equal(registered.length, 1);
  process.env.SWARM_DATA_DIR = tmp;
  const {getCursorParamCachePath} = await import(join(tmp,'cursor.mjs'));
  assert.equal(getCursorParamCachePath(), join(tmp,'cursor-param-cache.json'));
  const {isolate} = await import(join(tmp,'environment.mjs'));
  isolate('pi');
  assert.ok(!Object.keys(process.env).some(k => /ELECTRON|SECRET|KEY|TOKEN|PASSWORD|ZEROGROK|NODE_OPTIONS/i.test(k)));
  if (process.argv.includes('--versions')) {
    const {defaultCommandRunner, resolveBinaryPath} = await import(join(tmp, 'interface.mjs'));
    // Only hard-coded version probes, with no access to the original config directories via HOME.
    for (const name of ['pi', 'cursor-agent']) {
      const cmd = resolveBinaryPath([name]);
      assert.ok(cmd, 'Missing ' + name);
      const result = await defaultCommandRunner({
        cmd, args:['--version'], cwd:tmp, timeoutMs:10000,
        env:{HOME:tmp, PI_CODING_AGENT_DIR:tmp},
        unsetEnv:['SWARM_DATA_DIR','XDG_CONFIG_HOME','XDG_CACHE_HOME','XDG_STATE_HOME','XDG_DATA_HOME'],
      });
      assert.equal(result.exitCode, 0, name);
      assert.match(result.stdout.trim(), /^[0-9][a-zA-Z0-9.-]+$/);
      console.log(name, result.stdout.trim());
    }
  }
  console.log('OK: EOF protocol, guard, cache directory, environment');
} finally {
  rmSync(tmp, {recursive:true});
}
