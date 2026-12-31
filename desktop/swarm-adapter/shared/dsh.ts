import { existsSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { officialDshCli } from './dsh-path.ts';
import { openWorkspace, workspaceTool } from './dsh-workspace.ts';
import { JSON_SCHEMA, Type, load } from 'js-yaml';
import {
  buildCapabilities,
  buildPrompt,
  defaultCommandRunner,
  isRecord,
  resolveExecuteStatus,
  runAdapterInvocation,
  type AgentAdapter,
  type CommandRunner,
} from '../adapters/interface.ts';

const guard = fileURLToPath(new URL('./dsh-chat.yml', import.meta.url));
const credentials = fileURLToPath(new URL('./dsh-credentials.yml', import.meta.url));
const capabilities = buildCapabilities(
  {
    chat: 'DSH headless, no tools',
    plan: 'DSH headless, no tools',
    ask: 'DSH headless, no tools',
    agent: 'DSH isolated workspace commands, patch only',
    full: 'Unsupported',
  },
  { agent: true, full: false }
);

type Workspace = Awaited<ReturnType<typeof openWorkspace>>;

function installation(workspace?: Workspace) {
  const cmd = officialDshCli();
  if (!cmd) return;
  // The managed store wins over environment keys in DSH. Preserve explicit launch keys.
  const local = !process.env.DEEPSEEK_API_KEY?.trim() && process.env.SWARM_DSH_CREDENTIALS !== 'launch';
  const args = ['--profile', 'headless', '--patch', guard];
  if (local) args.push('--patch', credentials);
  return { cmd, local, args, workspace };
}

type Installation = NonNullable<ReturnType<typeof installation>>;

// DSH writes its profile root even for config dumps and loads .env from cwd.
// The generic runner intentionally inherits cwd, so change it only in the DSH child.
function profile(dsh: Installation, isProbe: boolean) {
  const source = (dsh.local && process.env.DSH_HOME) || join(homedir(), '.dsh');
  if (!isAbsolute(source)) throw new Error('DSH_HOME must be absolute');
  const original = existsSync(source) ? realpathSync(source) : source;
  const dir = mkdtempSync(join(tmpdir(), 'swarm-dsh-'));
  let overlay: string[] = [];
  try {
    if (dsh.workspace) overlay = ['--patch', dsh.workspace.patch(dir)];
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    throw error;
  }
  return {
    cmd: '/usr/bin/env',
    args: [
      '-C',
      dir,
      '/usr/bin/sandbox-exec',
      '-D',
      'SOURCE=' + original,
      '-p',
      '(version 1)(allow default)(deny file-write* (subpath (param "SOURCE")))',
      dsh.cmd,
      ...dsh.args,
      ...overlay,
    ],
    cwd: dir,
    env: {
      HOME: dir,
      PWD: dir,
      DSH_HOME: dir,
      DSH_PERMISSION_MODE: 'read-only',
      PATH: '/usr/bin:/bin:/usr/sbin:/sbin',
      ...(dsh.local && !isProbe && { SWARM_DSH_SOURCE_HOME: original }),
    },
    unsetEnv: [
      'SWARM_DSH_CREDENTIALS',
      'SWARM_DATA_DIR',
      'ELECTRON_RUN_AS_NODE',
      ...(isProbe || dsh.local ? ['DEEPSEEK_API_KEY'] : []),
    ],
    cleanup: async () => {
      try {
        rmSync(dir, { recursive: true, force: true });
      } catch {
        // The Rust supervisor also reclaims this private tree if the worker is killed.
        console.warn('DSH temporary profile cleanup failed');
      }
    },
  };
}

async function probe(dsh: Installation, runner: CommandRunner, args: string[], timeoutMs: number) {
  const base = profile(dsh, true);
  try {
    return await runner({ ...base, args: [...base.args, ...args], timeoutMs });
  } finally {
    await base.cleanup();
  }
}

// DSH serializes built-in expressions with !!js. Treat them as data, never evaluate them.
const schema = JSON_SCHEMA.extend(
  new Type('tag:yaml.org,2002:js', {
    kind: 'scalar',
    construct: (expression: string) => ({ expression }),
  })
);

function configuredModel(text: string, { local, workspace }: Installation) {
  const doc: unknown = load(text, { schema });
  if (!Array.isArray(doc)) return;
  const entries = new Map<string, Record<string, unknown>>();
  for (const entry of doc) {
    if (
      !isRecord(entry) ||
      typeof entry.id !== 'string' ||
      entries.has(entry.id) ||
      typeof entry.name !== 'string' ||
      !/^@deepseek-ai\/(dsh-[\w-]+(?:\/[\w-]+)?|cordis-plugin-timer)$/.test(entry.name)
    )
      return;
    entries.set(entry.id, entry);
  }
  const selection = entries.get('agent-default-model')?.config;
  const permission = entries.get('permission')?.config;
  const store = entries.get('credentials');
  const provider = entries.get('llm-deepseek');
  const bridge = entries.get('swarm-workspace');
  if (
    !isRecord(selection) ||
    selection.provider !== 'deepseek-official' ||
    typeof selection.model !== 'string' ||
    !/^[a-zA-Z0-9][a-zA-Z0-9._:/+-]*$/.test(selection.model) ||
    provider?.name !== '@deepseek-ai/dsh-llm-deepseek-api-key' ||
    !isDeepStrictEqual(provider.config, {
      baseURL: 'https://api.deepseek.com/anthropic',
      apiKeyEnv: 'DEEPSEEK_API_KEY',
    }) ||
    store?.name !== '@deepseek-ai/dsh-credentials-local' ||
    store.disabled !== !local ||
    (local &&
      !isDeepStrictEqual(store.config, {
        dshHome: { expression: 'process.env.SWARM_DSH_SOURCE_HOME' },
        watch: false,
      })) ||
    !isDeepStrictEqual(entries.get('tool-registry-native')?.config, { allow: workspace ? [workspaceTool] : [] }) ||
    (workspace
      ? bridge?.name !== '@deepseek-ai/dsh-mcp-client' ||
        bridge.disabled === true ||
        !isDeepStrictEqual(bridge.config, workspace.config)
      : !!bridge) ||
    !isDeepStrictEqual(entries.get('session-log-deepseek')?.config, { enabled: false }) ||
    ![
      'authorization',
      'deepseek-account',
      'tool-registry-ptc',
      'agent-instructions',
      'mcp-resources',
      'skill-filesystem',
      'tool-skill',
      'session-title-llm',
    ].every((id) => entries.get(id)?.disabled === true) ||
    !isRecord(permission) ||
    permission.defaultPreset !== 'read-only' ||
    !isDeepStrictEqual(permission.presets, { 'read-only': { sandbox: 'read-only', approval: 'never' } })
  )
    return;
  return selection.model;
}

export async function readDshModel(dsh: Installation, runner: CommandRunner) {
  const res = await probe(dsh, runner, ['--dump-config'], 7500);
  if (res.exitCode !== 0 || res.timedOut || res.stdoutTruncated) return;
  try {
    return configuredModel(res.stdout, dsh);
  } catch {
    // YAML diagnostics may contain configuration excerpts.
    return;
  }
}

function invocation(
  dsh: Installation,
  bot: Parameters<AgentAdapter['buildInvocation']>[0],
  req: Parameters<AgentAdapter['buildInvocation']>[1]
) {
  if (
    !existsSync(guard) ||
    bot.useAcp ||
    bot.cliCommand ||
    bot.extraArgs?.length ||
    (bot.permissionMode === 'agent') !== !!dsh.workspace ||
    bot.permissionMode === 'full' ||
    req.mcpBridge
  ) {
    throw new Error('DSH requires a verified headless profile');
  }
  const base = profile(dsh, false);
  return {
    ...base,
    args: [...base.args, '--permission-mode', 'read-only', '--approval-policy', 'never', '-'],
    stdin: buildPrompt(
      req.task,
      bot.systemPrompt,
      req.context,
      dsh.workspace
        ? '工作区工具 mcp__swarm__workspace 可用 bash 在当前项目隔离副本中查看、修改文件并执行本地验证。请自行判断任务是否符合职责，符合时直接使用该工具实际完成，超出职责时说明原因并停止。只生成待审补丁，不得宣称已经合入。'
        : undefined
    ),
    enforcementNote: dsh.workspace
      ? 'DSH CoW workspace tool, patch only'
      : 'DSH headless, read-only, empty native tool allowlist',
  };
}

export const dshAdapter: AgentAdapter = {
  agent: 'dsh',
  async checkHealth(runner = defaultCommandRunner) {
    const spec = installation();
    if (!spec)
      return {
        agent: 'dsh',
        installed: false,
        authenticated: false,
        authDetail: 'Official DSH CLI not found',
        capabilities,
      };
    const version = await probe({ ...spec, args: [] }, runner, ['--version'], 4000);
    const model = version.exitCode === 0 && (await readDshModel(spec, runner));
    return {
      agent: 'dsh' as const,
      installed: version.exitCode === 0,
      binaryPath: spec.cmd,
      version: version.stdout.trim().match(/^v?([0-9][\w.-]*)$/)?.[1],
      capabilities,
      authenticated: false,
      authDetail: !model
        ? 'DSH headless profile unavailable'
        : model + (spec.local ? ' · DSH local credentials, unverified' : ' · DSH launch credentials, unverified'),
    };
  },
  async discoverOptions(runner = defaultCommandRunner) {
    const spec = installation();
    const model = spec && (await readDshModel(spec, runner));
    return {
      agent: 'dsh',
      source: 'dsh headless --dump-config',
      supportsReasoningEffort: false,
      supportsSpeedMode: false,
      models: model ? [{ id: model, label: model }] : [],
      ...(model ? { defaultModel: model } : { error: 'DSH headless profile unavailable' }),
    };
  },
  buildInvocation(bot, req) {
    const spec = installation();
    if (!spec) throw new Error('Official DSH CLI not found');
    return invocation(spec, bot, req);
  },
  async execute(bot, req, runner = defaultCommandRunner) {
    const workspace = bot.permissionMode === 'agent' ? await openWorkspace(req.signal, req.onTool) : undefined;
    try {
      return await executeDSH(bot, workspace ? { ...req, signal: workspace.signal } : req, runner, workspace);
    } finally {
      workspace?.close();
    }
  },
};

async function executeDSH(
  bot: Parameters<AgentAdapter['execute']>[0],
  req: Parameters<AgentAdapter['execute']>[1],
  runner: CommandRunner,
  workspace?: Workspace
) {
  const spec = installation(workspace);
  if (!spec) throw new Error('Official DSH CLI not found');
  const model = await readDshModel(spec, runner);
  if (!model || (bot.model && model !== bot.model)) {
    return {
      status: 'failed' as const,
      output: model ? 'DSH_MODEL_MISMATCH' : 'DSH_PROFILE_UNAVAILABLE',
      stderr: '',
      exitCode: null,
      commandPreview: 'dsh headless',
      enforcementNote: 'profile rejected',
    };
  }
  const { inv, commandPreview, res } = await runAdapterInvocation(
    { buildInvocation: () => invocation(spec, bot, req) },
    bot,
    req,
    runner
  );
  const missingTool = workspace && !workspace.ready && res.exitCode === 0;
  return {
    commandPreview,
    enforcementNote: inv.enforcementNote,
    status: resolveExecuteStatus({
      timedOut: res.timedOut,
      aborted: req.signal?.aborted,
      failed: !!missingTool || res.exitCode !== 0 || !res.stdout.trim(),
    }),
    output: missingTool ? 'DSH_WORKSPACE_UNAVAILABLE' : res.stdout.trim(),
    stderr: res.stderr,
    exitCode: res.exitCode,
  };
}
