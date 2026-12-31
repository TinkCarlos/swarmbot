import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { sanitizeOpencodeExtraArgs } from '../../../swarm-adapter/adapters/opencode.ts';
import { discoverCommands } from '../../../swarm-adapter/commands.ts';
import { InputError, parseRequest } from '../../../swarm-adapter/policy.ts';

const baseBot = { id: 'b1', name: 'B1', agent: 'opencode', enabled: true, permissionMode: 'agent' };
const parse = (bot: Record<string, unknown>) => parseRequest({ bot: { ...baseBot, ...bot }, prompt: 'hi', sessionId: 's1' });

describe('policy bot.id / -c', () => {
  it('rejects path-like bot ids', () => {
    for (const id of ['../x', 'a/b', 'a\\b', '..', '.']) {
      expect(() => parse({ id })).toThrow(InputError);
    }
    expect(() => parse({ id: 'bot-1.v2' })).not.toThrow();
  });

  it('rejects -c (continue) for every agent', () => {
    for (const agent of ['opencode', 'claude', 'codex']) {
      expect(() => parse({ agent, extraArgs: ['-c'] })).toThrow(InputError);
    }
  });
});

describe('sanitizeOpencodeExtraArgs', () => {
  it('does not swallow the next arg when the value is attached inline', () => {
    expect(sanitizeOpencodeExtraArgs(['-fjson', '--verbose'], false)).toEqual(['--verbose']);
    expect(sanitizeOpencodeExtraArgs(['-fjson', 'keep'], false)).toEqual(['keep']);
  });

  it('still drops the detached value of a blocked short option', () => {
    expect(sanitizeOpencodeExtraArgs(['-m', 'model', 'keep'], false)).toEqual(['keep']);
  });
});

describe('discoverCommands homeDir', () => {
  it('falls back to os.homedir when HOME is blank instead of scanning the cwd', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'swarm-home-'));
    fs.mkdirSync(path.join(dir, '.claude', 'commands'), { recursive: true });
    fs.writeFileSync(path.join(dir, '.claude', 'commands', 'leakcheck.md'), 'x');
    const prev = process.cwd();
    process.chdir(dir);
    try {
      const catalog = await discoverCommands('claude', { env: { HOME: '  ' }, homeDir: '' });
      expect(JSON.stringify(catalog.commands)).not.toContain('leakcheck');
    } finally {
      process.chdir(prev);
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
