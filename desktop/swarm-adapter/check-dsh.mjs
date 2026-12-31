// macOS integration check for an existing official DSH installation. No model request or credential read.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readdirSync, rmSync, statSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = process.argv[2] ? resolve(process.argv[2]) : fileURLToPath(new URL('.', import.meta.url));
const home = process.env.DSH_HOME || join(homedir(), '.dsh');
const metadata = () =>
  ['.credentials.yaml', 'profiles/headless/cordis.yml', 'profiles/headless/cordis.patch.yml'].map((name) => {
    const stat = statSync(join(home, name), { throwIfNoEntry: false });
    return stat && [stat.ino, stat.size, stat.mtimeMs];
  });
const before = metadata();
const dir = mkdtempSync(join(tmpdir(), 'swarm-check-dsh-'));
const environment = { ...process.env, TMPDIR: dir, SWARM_DATA_DIR: dir };
delete environment.DEEPSEEK_API_KEY;
delete environment.SWARM_DSH_CREDENTIALS;

function check(option, mode) {
  const env = mode === 'launch' ? { ...environment, SWARM_DSH_CREDENTIALS: mode } : environment;
  const result = spawnSync(process.execPath, [join(root, 'worker.mjs'), option, 'dsh'], {
    cwd: dir,
    env,
    encoding: 'utf8',
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  assert.equal(result.status, 0);
  assert.equal(result.stderr.length, 0);
  const reply = JSON.parse(result.stdout);
  assert.equal(reply.ok, true);
  assert.equal(readdirSync(dir).length, 0);
  return reply;
}

try {
  for (const mode of ['local', 'launch']) {
    const { health } = check('--health', mode);
    const { catalog } = check('--options', mode);
    assert.equal(health.installed, true);
    assert.equal(health.authenticated, false);
    assert.equal(health.capabilities.agent.supported, true);
    assert.equal(health.capabilities.full.supported, false);
    for (const permission of ['chat', 'plan', 'ask']) {
      assert.equal(health.capabilities[permission].enforcement, 'DSH headless, no tools');
    }
    assert.equal(catalog.unavailable, false);
    assert.equal(catalog.models.length, 1);
    assert.ok(health.authDetail === catalog.defaultModel + ' · DSH ' + mode + ' credentials, unverified');
    assert.equal(catalog.models[0].id, catalog.defaultModel);
    console.log(mode, health.version, catalog.defaultModel, 'unverified, no temporary profile left');
  }
  assert.deepEqual(metadata(), before);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
