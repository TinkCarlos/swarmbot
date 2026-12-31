import { describe, expect, it } from 'vitest';
import { antigravityAdapter } from '../../../swarm-adapter/adapters/antigravity.ts';
import { claudeAdapter } from '../../../swarm-adapter/adapters/claude.ts';
import { codexAdapter } from '../../../swarm-adapter/adapters/codex.ts';
import { cursorAdapter } from '../../../swarm-adapter/adapters/cursor.ts';
import {
  HEALTH_AUTH_TIMEOUT_MS,
  HEALTH_VERSION_TIMEOUT_MS,
  type CommandRunner,
  type CommandSpec,
} from '../../../swarm-adapter/adapters/interface.ts';
import { opencodeAdapter } from '../../../swarm-adapter/adapters/opencode.ts';
import { piAdapter } from '../../../swarm-adapter/adapters/pi.ts';
import {
  collectBotPreflightWarnings,
  collectPreflightWarnings,
} from '../../../swarm-adapter/shared/types.ts';

describe('useAcp preflight warnings', () => {
  it('routes useAcp bots through acp capabilities and warns on ignored options', () => {
    for (const agent of ['cursor', 'antigravity', 'opencode'] as const) {
      const warnings = collectPreflightWarnings({
        agent,
        useAcp: true,
        model: 'claude-4.5',
        contextWindow: '200k',
        reasoningEffort: 'high',
        speedMode: 'fast',
        permissionMode: 'plan',
        allowedPeerIds: ['peer-1'],
      });
      expect(warnings).toHaveLength(4);
      expect(warnings.some((w) => w.includes('model="claude-4.5"') && w.includes(`${agent} (acp)`))).toBe(true);
      expect(warnings.some((w) => w.includes('contextWindow="200k"'))).toBe(true);
      expect(warnings.some((w) => w.includes('reasoningEffort="high"'))).toBe(true);
      expect(warnings.some((w) => w.includes('speedMode="fast"'))).toBe(true);
      // ACP supports mcpBridge in plan mode, so allowedPeerIds must not warn.
      expect(warnings.some((w) => w.includes('allowedPeerIds'))).toBe(false);
    }
  });

  it('applies acp strictChatZeroTools and warns on ignored options for direct agent=acp', () => {
    const warnings = collectPreflightWarnings({
      agent: 'acp',
      model: 'custom-model',
      contextWindow: '128k',
      reasoningEffort: 'medium',
      speedMode: 'fast',
      permissionMode: 'chat',
      allowedPeerIds: ['peer-1'],
    });
    expect(warnings.some((w) => w.includes('model="custom-model"'))).toBe(true);
    expect(warnings.some((w) => w.includes('contextWindow="128k"'))).toBe(true);
    expect(warnings.some((w) => w.includes('reasoningEffort="medium"'))).toBe(true);
    expect(warnings.some((w) => w.includes('speedMode="fast"'))).toBe(true);
    expect(warnings.some((w) => w.includes('strict zero-tool'))).toBe(false);
    expect(warnings.some((w) => w.includes('allowedPeerIds'))).toBe(true);
  });

  it('preserves native cursor capabilities and pi cursor/* exemption when useAcp is off', () => {
    expect(
      collectPreflightWarnings({
        agent: 'cursor',
        model: 'claude-4.5',
        contextWindow: '200k',
        reasoningEffort: 'high',
        speedMode: 'fast',
        permissionMode: 'agent',
      }),
    ).toEqual([]);

    expect(
      collectPreflightWarnings({
        agent: 'pi',
        model: 'cursor/sonnet',
        contextWindow: '200k',
        permissionMode: 'agent',
      }),
    ).toEqual([]);

    const piAcp = collectPreflightWarnings({
      agent: 'pi',
      useAcp: true,
      model: 'cursor/sonnet',
      contextWindow: '200k',
      permissionMode: 'agent',
    });
    expect(piAcp.some((w) => w.includes('contextWindow="200k"'))).toBe(true);
    expect(piAcp.some((w) => w.includes('model="cursor/sonnet"'))).toBe(true);
  });

  it('forwards useAcp across multi-model profiles in collectBotPreflightWarnings', () => {
    const warnings = collectBotPreflightWarnings({
      agent: 'cursor',
      useAcp: true,
      model: 'claude-4.5',
      speedMode: 'fast',
      permissionMode: 'agent',
      extraModels: [{ agent: 'codex', model: 'gpt-5', contextWindow: '256k' }],
    });
    expect(warnings.some((w) => w.startsWith('[primary:') && w.includes('speedMode="fast"'))).toBe(true);
    expect(warnings.some((w) => w.startsWith('[extra#1:') && w.includes('contextWindow="256k"'))).toBe(true);
  });
});

describe('concurrent health probes with bounded timeouts', () => {
  const cases = [
    {
      name: 'antigravity',
      adapter: antigravityAdapter,
      authOutput: 'gemini-3  Gemini 3\n',
    },
    {
      name: 'cursor',
      adapter: cursorAdapter,
      authOutput: 'Logged in as test@example.com\n',
    },
    {
      name: 'claude',
      adapter: claudeAdapter,
      authOutput: '{"loggedIn":true,"authMethod":"oauth"}\n',
    },
    {
      name: 'codex',
      adapter: codexAdapter,
      authOutput: 'Logged in using ChatGPT\n',
    },
    {
      name: 'opencode',
      adapter: opencodeAdapter,
      authOutput: 'Stored credentials: openai (api)\n',
    },
    {
      name: 'pi',
      adapter: piAdapter,
      authOutput: 'provider model context\nopenai gpt-5 200k\n',
    },
  ] as const;

  it.each(cases)('$name runs --version and auth probe concurrently within 12s bridge budget', async ({ adapter, authOutput }) => {
    const specs: CommandSpec[] = [];
    let releaseVersion!: () => void;
    let bothStarted!: () => void;
    const bothStartedPromise = new Promise<void>((resolve) => {
      bothStarted = resolve;
    });

    const runner: CommandRunner = async (spec) => {
      specs.push(spec);
      if (specs.length === 2) bothStarted();
      if (spec.args[0] === '--version') {
        await new Promise<void>((resolve) => {
          releaseVersion = resolve;
        });
        return { exitCode: 0, stdout: '1.2.3\n', stderr: '' };
      }
      // Wait until both probes have started; sequential execution would deadlock here.
      await bothStartedPromise;
      releaseVersion();
      return { exitCode: 0, stdout: authOutput, stderr: '' };
    };

    const health = await adapter.checkHealth(runner);
    expect(health.installed).toBe(true);
    expect(health.authenticated).toBe(true);
    expect(health.version).toBe('1.2.3');
    expect(specs).toHaveLength(2);
    expect(specs[0].timeoutMs).toBe(HEALTH_VERSION_TIMEOUT_MS);
    expect(specs[1].timeoutMs).toBe(HEALTH_AUTH_TIMEOUT_MS);
    expect(Math.max(HEALTH_VERSION_TIMEOUT_MS, HEALTH_AUTH_TIMEOUT_MS)).toBeLessThanOrEqual(9_000);
  });

  it('aborts the sibling auth probe immediately when --version fails', async () => {
    let authSignal: AbortSignal | undefined;
    const runner: CommandRunner = async (spec) => {
      if (spec.args[0] === '--version') {
        return { exitCode: 1, stdout: '', stderr: 'broken binary' };
      }
      authSignal = spec.signal;
      await new Promise<void>((resolve) => {
        if (spec.signal?.aborted) resolve();
        else spec.signal?.addEventListener('abort', () => resolve(), { once: true });
      });
      return { exitCode: null, stdout: '', stderr: 'aborted' };
    };

    const health = await antigravityAdapter.checkHealth(runner);
    expect(health.installed).toBe(false);
    expect(health.authenticated).toBe(false);
    expect(health.authDetail).toBe('broken binary');
    expect(authSignal?.aborted).toBe(true);
  });
});
