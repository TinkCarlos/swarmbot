import { chmodSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { acpAdapter } from '../../../swarm-adapter/adapters/acp.ts';
import { antigravityAdapter, parseAgyModelsOutput } from '../../../swarm-adapter/adapters/antigravity.ts';
import { claudeAdapter } from '../../../swarm-adapter/adapters/claude.ts';
import { readCodexConfigDefaults } from '../../../swarm-adapter/adapters/codex.ts';
import { cursorAdapter, fetchCursorAcpModels } from '../../../swarm-adapter/adapters/cursor.ts';
import type { BotConfig } from '../../../swarm-adapter/shared/types.ts';

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'swarm-adapter-a-'));
  chmodSync(dir, 0o700);
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const bot = (agent: string, extra: Partial<BotConfig>): BotConfig =>
  ({ id: 'b', name: 'B', agent, enabled: true, permissionMode: 'agent', ...extra }) as BotConfig;
const req = { task: 'hi', cwd: '.' };

describe('antigravity extra args', () => {
  const build = (extraArgs: string[]) =>
    antigravityAdapter.buildInvocation(bot('antigravity', { extraArgs }), req).args.slice(0, -2);

  it('keeps the next arg when a blocked short flag carries its value inline', () => {
    expect(build(['-pfoo', '--verbose'])).toContain('--verbose');
    expect(build(['-pfoo', '--verbose'])).not.toContain('foo');
  });

  it('drops the detached value of a bare blocked short flag', () => {
    const args = build(['-p', 'secret', '--verbose']);
    expect(args).not.toContain('secret');
    expect(args).toContain('--verbose');
  });
});

describe('parseAgyModelsOutput', () => {
  it('prefers the base row over effort variants regardless of order', () => {
    const [model] = parseAgyModelsOutput('m-low  M (Low)\nm  M\nm-high  M (High)\n');
    expect(model.id).toBe('m');
    expect(model.defaultReasoningEffort).toBe('default');
    expect(model.reasoningEfforts).toEqual(['default', 'low', 'high']);
    expect(model.variantModelIds).toMatchObject({ 'low|standard': 'm-low', 'default|standard': 'm' });
  });

  it('keeps a lone base model effortless', () => {
    expect(parseAgyModelsOutput('solo  Solo Model\n')[0].reasoningEfforts).toEqual([]);
  });
});

describe('cursor extra args', () => {
  const build = (extraArgs: string[], permissionMode: BotConfig['permissionMode'] = 'agent') => {
    const args = cursorAdapter.buildInvocation(bot('cursor', { extraArgs, permissionMode }), req).args;
    return args.slice(0, args.indexOf('--'));
  };

  it('keeps the next arg when -w carries its value inline', () => {
    const args = build(['-wfoo', '--verbose']);
    expect(args).toContain('--verbose');
    expect(args).not.toContain('foo');
  });

  it('blocks -m / --model overrides, with or without a value', () => {
    for (const mode of ['agent', 'full'] as const) {
      const args = build(['-m', 'evil', '--verbose'], mode);
      expect(args).not.toContain('-m');
      expect(args).not.toContain('evil');
      expect(build(['-m'], mode)).not.toContain('-m');
      expect(build(['-mevil'], mode)).not.toContain('-mevil');
    }
  });

  it('fetchCursorAcpModels resolves immediately for an already aborted signal', async () => {
    const ctrl = new AbortController();
    ctrl.abort();
    await expect(fetchCursorAcpModels('/nonexistent/cursor-agent', 15_000, ctrl.signal)).resolves.toEqual([]);
  });
});

describe('claude extra args', () => {
  const build = (extraArgs: string[], permissionMode: BotConfig['permissionMode']) =>
    claudeAdapter.buildInvocation(bot('claude', { extraArgs, permissionMode }), req).args;

  it.each(['agent', 'full'] as const)('cannot override adapter-owned flags in %s mode', (mode) => {
    const args = build(
      ['--resume', 'sess', '--output-format', 'json', '--model', 'evil', '--append-system-prompt', 'x', '--verbose'],
      mode,
    );
    for (const bad of ['--resume', 'sess', 'json', 'evil', '--append-system-prompt', 'x']) {
      expect(args).not.toContain(bad);
    }
    expect(args.filter((a) => a === '--output-format')).toHaveLength(1);
    expect(args.filter((a) => a === '--verbose')).toHaveLength(2);
  });

  it('still passes benign flags through in full mode', () => {
    expect(build(['--add-dir', '/tmp/x'], 'full')).toEqual(expect.arrayContaining(['--add-dir', '/tmp/x']));
  });
});

describe('readCodexConfigDefaults', () => {
  it('ignores keys inside [profiles.*] tables', () => {
    const dir = makeTempDir();
    writeFileSync(
      path.join(dir, 'config.toml'),
      ['model = "gpt-top"', '', '[profiles.fast]', 'model = "gpt-profile"', 'model_reasoning_effort = "low"', ''].join('\n'),
    );
    expect(readCodexConfigDefaults(dir)).toMatchObject({ model: 'gpt-top', reasoningEffort: undefined });
  });

  it('reads top-level keys when there are no tables', () => {
    const dir = makeTempDir();
    writeFileSync(path.join(dir, 'config.toml'), 'model = "m"\nmodel_context_window = 1000\n');
    expect(readCodexConfigDefaults(dir)).toMatchObject({ model: 'm', contextWindow: 1000 });
  });
});

describe('acp adapter process handling', () => {
  // Reports its cwd, then ignores SIGTERM and stays alive to exercise SIGKILL escalation.
  const writeStubbornServer = (dir: string): string => {
    const file = path.join(dir, 'stubborn-acp');
    writeFileSync(
      file,
      `#!/usr/bin/env node
import { createInterface } from 'node:readline';
process.on('SIGTERM', () => {});
setInterval(() => {}, 1000);
const send = (m) => process.stdout.write(JSON.stringify(m) + '\\n');
createInterface({ input: process.stdin }).on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  else if (msg.method === 'session/new') send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 's1' } });
  else if (msg.method === 'session/prompt') {
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 's1', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: process.cwd() } } } });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
`,
    );
    chmodSync(file, 0o700);
    return file;
  };

  it('spawns in req.cwd and kills a child that ignores SIGTERM', async () => {
    const dir = makeTempDir();
    const result = await acpAdapter.execute(
      { id: 'a', name: 'A', agent: 'acp', enabled: true, permissionMode: 'agent', cliCommand: writeStubbornServer(dir) } as BotConfig,
      { task: 'hi', cwd: dir },
    );
    expect(result.status).toBe('completed');
    expect(result.output).toBe(realpathSync(dir));
  }, 15_000);
});
