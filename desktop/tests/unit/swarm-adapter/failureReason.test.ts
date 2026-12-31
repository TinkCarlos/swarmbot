import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { isolate } from '../../../swarm-adapter/environment.ts';
import { failureHeadline, failureReason } from '../../../swarm-adapter/failure.ts';

describe('failureReason', () => {
  it('extracts codex usage-limit text from stderr', () => {
    const out = "ERROR: You’ve hit your usage limit. Visit https://chatgpt.com/settings/usage to purchase more credits or try again at Dec 27th, 2026 11:50 AM.";
    expect(failureReason(out)).toContain('usage limit');
    expect(failureReason(out)).toContain('Dec 27th');
  });
  it('extracts opencode free-limit error from escaped JSON stdout', () => {
    const out = String.raw`{"type":"error","message":"{\"error\":{\"type\":\"FreeUsageLimitError\",\"message\":\"Free usage limit reached. Free models work in OpenCode\"}}"}`;
    expect(failureReason(out)).toMatch(/usage limit reached/i);
  });
  it('falls back to the last output line, never echoing token-like strings', () => {
    expect(failureReason('start\nfatal: cannot reach host')).toBe('fatal: cannot reach host');
    expect(failureReason('boom ' + 'a'.repeat(40))).not.toContain('aaaa');
    expect(failureReason('401 Bearer abc.def-123')).not.toContain('abc.def');
    expect(failureReason('')).toBe('');
  });
  it('never exceeds 200 chars', () => {
    expect(failureReason('quota ' + 'x '.repeat(300)).length).toBeLessThanOrEqual(200);
  });
});

describe('failureHeadline', () => {
  it('identifies opencode free usage limit errors', () => {
    const out = 'AI.Error: Free usage limit reached. Free models work in OpenCode (https://opencode.ai)';
    expect(failureHeadline('failed', out)).toBe('免费额度已用尽，请切换模型或配置自有 Provider');
    expect(failureHeadline('failed', '{"type":"provider.free-limit"}')).toBe('免费额度已用尽，请切换模型或配置自有 Provider');
    expect(failureHeadline('failed', String.raw`{"error":{"type":"FreeUsageLimitError"}}`)).toBe('免费额度已用尽，请切换模型或配置自有 Provider');
  });

  it('identifies generic quota and usage limit errors', () => {
    expect(failureHeadline('failed', 'AI.Error.QuotaExceeded: limit')).toBe('额度已用尽，请切换模型或检查账号配额');
    expect(failureHeadline('failed', "You've hit your usage limit.")).toBe('额度已用尽，请切换模型或检查账号配额');
  });

  it('keeps default headlines for non-quota failures, empty output, and non-failed statuses', () => {
    expect(failureHeadline('failed', 'fatal: network unreachable')).toBe('执行失败，请检查 CLI 登录、工作区信任和模型参数');
    expect(failureHeadline('failed', '')).toBe('执行失败，请检查 CLI 登录、工作区信任和模型参数');
    expect(failureHeadline('timeout', 'Free usage limit reached')).toBe('执行超时');
    expect(failureHeadline('denied', 'Free usage limit reached')).toBe('权限被拒绝');
    expect(failureHeadline('cancelled', 'QuotaExceeded')).toBe('执行已取消');
    expect(failureHeadline('completed', 'QuotaExceeded')).toBe('退出异常');
  });
});

describe('isolate PATH priority', () => {
  it('places ~/.opencode/bin ahead of ~/.local/bin when PATH lacks both', () => {
    if (process.platform === 'win32') return;
    const prevEnv = { ...process.env };
    try {
      process.env.PATH = '/usr/bin:/bin';
      isolate('opencode');
      const dirs = (process.env.PATH ?? '').split(path.delimiter);
      const opencodeIdx = dirs.indexOf(path.join(os.homedir(), '.opencode/bin'));
      const localIdx = dirs.indexOf(path.join(os.homedir(), '.local/bin'));
      expect(opencodeIdx).toBeGreaterThan(-1);
      expect(localIdx).toBeGreaterThan(-1);
      expect(opencodeIdx).toBeLessThan(localIdx);
    } finally {
      for (const key of Object.keys(process.env)) {
        if (!(key in prevEnv)) delete process.env[key];
      }
      Object.assign(process.env, prevEnv);
    }
  });

  it('places ~/.opencode/bin ahead of ~/.local/bin even when inherited PATH has ~/.local/bin first, while preserving custom prefixes', () => {
    if (process.platform === 'win32') return;
    const prevEnv = { ...process.env };
    try {
      const opencodeBin = path.join(os.homedir(), '.opencode/bin');
      const localBin = path.join(os.homedir(), '.local/bin');
      process.env.PATH = ['/custom/bin', localBin, opencodeBin, '/usr/bin'].join(path.delimiter);
      isolate('opencode');
      const dirs = (process.env.PATH ?? '').split(path.delimiter);
      expect(dirs.indexOf('/custom/bin')).toBe(0);
      expect(dirs.indexOf(opencodeBin)).toBeLessThan(dirs.indexOf(localBin));
    } finally {
      for (const key of Object.keys(process.env)) {
        if (!(key in prevEnv)) delete process.env[key];
      }
      Object.assign(process.env, prevEnv);
    }
  });
});
