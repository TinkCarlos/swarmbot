// macOS only. Exercise the real sandbox and MCP transport without sending a model request.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const root = fileURLToPath(new URL('.', import.meta.url));
const dir = realpathSync(mkdtempSync(join(tmpdir(), 'swarm-dsh-check-')));
const cwd = process.cwd();
process.env.SWARM_DATA_DIR = dir;
try {
  await build({
    absWorkingDir: root,
    entryPoints: ['shared/dsh-workspace.ts', 'shared/dsh.ts', 'shared/dsh-path.ts', 'adapters/interface.ts'],
    bundle: true,
    platform: 'node',
    format: 'esm',
    outdir: dir,
    entryNames: '[name]',
    outExtension: { '.js': '.mjs' },
  });
  const { openWorkspace } = await import(join(dir, 'dsh-workspace.mjs'));
  const { officialDshCli } = await import(join(dir, 'dsh-path.mjs'));
  const { readDshModel } = await import(join(dir, 'dsh.mjs'));
  const { defaultCommandRunner } = await import(join(dir, 'interface.mjs'));
  await assert.rejects(openWorkspace(), /CoW workspace/);
  const run = join(dir, 'sandboxes', randomUUID());
  mkdirSync(run, { recursive: true, mode: 0o700 });
  const work = join(run, 'work');
  execFileSync('/bin/cp', ['-cR', join(root, 'shared'), work]);
  process.chdir(work);
  const workspace = await openWorkspace();
  const client = new Client({ name: 'swarm-check', version: '1' });
  try {
    const cli = officialDshCli();
    assert.ok(cli);
    const base = ['--profile', 'headless', '--patch', join(root, 'dsh-chat.yml')];
    const localArgs = [...base, '--patch', join(root, 'dsh-credentials.yml')];
    await Promise.all(
      [true, false].map(async (local) => {
        const model = await readDshModel(
          { cmd: cli, args: local ? localArgs : base, local, workspace },
          defaultCommandRunner
        );
        assert.ok(model, 'DSH agent profile validation failed');
      })
    );
    const args = [...base, '--patch', workspace.patch(dir)];
    const opt = {
      cwd: dir,
      timeout: 12500,
      env: { HOME: dir, DSH_HOME: dir, DSH_PERMISSION_MODE: 'read-only', PATH: '/bin:/usr/bin' },
    };
    const boot = promisify(execFile)(
      cli,
      [...args, '--permission-mode', 'read-only', '--approval-policy', 'never', '-'],
      opt
    );
    boot.child.stdin.end();
    await assert.rejects(boot, (error) => {
      if (error.code === 1 && /a task is required/.test(error.stderr)) return true;
      throw new Error(error.stderr.replace(/Bearer \S+/g, '[redacted]').slice(0, 700));
    });
    assert.ok(workspace.listed, 'DSH did not discover the workspace tool');
    console.log('PASS official DSH headless discovers workspace tool without a prompt');
    const { url, headers } = workspace.config;
    assert.equal((await fetch(url)).status, 403);
    await client.connect(new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers } }));
    assert.deepEqual(
      (await client.listTools()).tools.map((t) => t.name),
      ['workspace']
    );
    async function runCommand(command, denied = false) {
      const r = await client.callTool({ name: 'workspace', arguments: { command } });
      const output = r.content[0].text;
      assert.equal(Boolean(r.isError), denied, output.slice(0, 260));
      return output;
    }
    assert.match(await runCommand('pwd && wc -l dsh.ts'), /dsh.ts/);
    assert.match(await runCommand('cp dsh.ts copy.ts && cmp dsh.ts copy.ts'), /^exit=0/);
    assert.deepEqual(readFileSync('copy.ts'), readFileSync(join(root, 'shared/dsh.ts')));
    await runCommand('cp dsh.ts ../outside.ts', true);
    assert.ok(!existsSync(join(run, 'outside.ts')));
    await runCommand('cat ../../../dsh-workspace.mjs >/dev/null', true);
    await runCommand('cat ' + JSON.stringify(join(root, 'shared/dsh.ts')) + ' >/dev/null', true);
    await runCommand('cp dsh.ts .env', true);
    assert.ok(!existsSync('.env'));
    await runCommand('cp dsh.ts credentials.yaml', true);
    assert.ok(!existsSync('credentials.yaml'));
    assert.doesNotMatch(await runCommand('env'), /^[^=\n]*(KEY|TOKEN|DSH|SWARM|ELECTRON|AUTHORIZATION)[^=\n]*=/im);
    await runCommand('curl -sS --max-time 2 ' + url, true);
    assert.match(await runCommand('node --version'), /v\d+/);
    assert.ok(workspace.ready);
    await assert.rejects(
      client.callTool({
        name: 'workspace',
        arguments: { command: 'sleep 0.6 </dev/null >/dev/null 2>&1 &' },
      }),
      /Background task still active/
    );
    assert.ok(workspace.signal.aborted && !workspace.ready);
    assert.equal((await fetch(url, { headers })).status, 403);
    console.log('PASS a surviving command invalidates the whole turn');
    console.log(
      'PASS workspace command, CoW boundary, protected files, process environment, network and authentication'
    );
  } finally {
    await client.close();
    workspace.close();
  }
} finally {
  process.chdir(cwd);
  rmSync(dir, { recursive: true, force: true });
}
