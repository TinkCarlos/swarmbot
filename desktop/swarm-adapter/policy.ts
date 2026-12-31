import { acpAdapter, validateCliCommand } from './adapters/acp.ts';
import { antigravityAdapter } from './adapters/antigravity.ts';
import { claudeAdapter } from './adapters/claude.ts';
import { codexAdapter, parseContextTokenInt } from './adapters/codex.ts';
import { cursorAdapter } from './adapters/cursor.ts';
import { isRecord } from './adapters/interface.ts';
import { opencodeAdapter } from './adapters/opencode.ts';
import { dshAdapter } from './shared/dsh.ts';
import { piAdapter } from './adapters/pi.ts';
import {
  ADAPTER_CAPABILITY_MATRIX,
  modelProfileKey,
  PERMISSION_MODES,
  SEATBELT_PROFILES,
  type AdapterMcpBridgeSpec,
  type BotConfig,
  type BotModelProfile,
  type PermissionMode,
} from './shared/types.ts';

export class InputError extends Error {}

export const adapters = {
  pi: piAdapter,
  dsh: dshAdapter,
  cursor: cursorAdapter,
  codex: codexAdapter,
  opencode: opencodeAdapter,
  claude: claudeAdapter,
  antigravity: antigravityAdapter,
  acp: acpAdapter,
};

const META_FIELDS = ['id', 'name', 'routingPrompt', 'systemPrompt', 'avatar', 'createdAt', 'updatedAt'] as const;
const OPTION_FIELDS = ['model', 'reasoningEffort', 'speedMode', 'contextWindow'] as const;
const BOOLEAN_FIELDS = ['useAcp', 'sessionPersistence', 'warmPool'] as const;
const TOKEN_FIELDS = ['maxTotalTokens', 'tokenWarningThreshold'] as const;
const TIMEOUT_FIELDS = ['timeoutMs', 'idleTimeoutMs'] as const;
const ID_LIST_FIELDS = ['allowedPeerIds', 'fallbackBotIds'] as const;

const ALLOWED_BOT_KEYS = new Set<string>([
  ...META_FIELDS,
  ...OPTION_FIELDS,
  ...BOOLEAN_FIELDS,
  ...TOKEN_FIELDS,
  ...TIMEOUT_FIELDS,
  ...ID_LIST_FIELDS,
  'agent',
  'providerId',
  'enabled',
  'permissionMode',
  'extraModels',
  'seatbeltProfile',
  'cliCommand',
  'extraArgs',
]);

const ALLOWED_REQUEST_KEYS = new Set([
  'bot',
  'prompt',
  'sessionId',
  'mcpBridge',
  'resumeSessionId',
  'lightRequest',
  'nativeGreeting',
]);
const ALLOWED_BRIDGE_KEYS = new Set([
  'serverName',
  'url',
  'tokenEnvVar',
  'token',
  'allowedToolNames',
  'timeoutSec',
]);

const DANGEROUS_EXTRA_FLAGS = new Set([
  '--',
  '-p',
  '--print',
  '--prompt',
  '-i',
  '--prompt-interactive',
  '--output-format',
  '--input-format',
  '--json',
  '-f',
  '--format',
  '--force',
  '--mode',
  '-m',
  '--model',
  '--permission-mode',
  '--permissions',
  '-s',
  '--sandbox',
  '-a',
  '--approve',
  '--no-approve',
  '--approve-mcps',
  '--approve-for-me',
  '--ask-for-approval',
  '--full-auto',
  '--yolo',
  '--dangerously-skip-permissions',
  '--allow-dangerously-skip-permissions',
  '--dangerously-bypass-approvals-and-sandbox',
  '--dangerously-bypass-hook-trust',
  '--tools',
  '--allowedTools',
  '--allowed-tools',
  '--no-tools',
  '--no-builtin-tools',
  '--no-mcp',
  '--mcp-config',
  '--strict-mcp-config',
  '--settings',
  '--setting-sources',
  '-e',
  '--extension',
  '--no-extensions',
  '--agent-dir',
  '--plugin-dir',
  '--add-dir',
  '-C',
  '--cd',
  '--workspace',
  '--project',
  '--new-project',
  '-w',
  '--worktree',
  '--worktree-base',
  '--trust',
  '--remote',
  '--remote-agent',
  '--remote-control',
  '--remote-auth-token-env',
  '--server',
  '--attach',
  '--standalone',
  '--port',
  '--hostname',
  '--endpoint',
  '--hub',
  '--hub-port',
  '--session',
  '--session-id',
  '--session-dir',
  '-r',
  '--resume',
  '-c',
  '--continue',
  '--fork',
  '--no-session',
  '--ephemeral',
  '--export',
  '--api-key',
  '--token',
  '--secret',
  '--password',
  '--auth-token',
  '--local-agent-api-key',
]);

const SENSITIVE_CONFIG_PATTERN =
  /^(?:approval_policy|approvals_reviewer|sandbox|dangerously_bypass|mcp_servers|features|tools|shell_environment_policy|profiles?|developer_instructions)/i;
const SHELL_INJECTION_RE = /(?:[;&|`\r\n]|\$\()/;
const MODEL_VALUE_RE = /^[a-zA-Z0-9][a-zA-Z0-9._:+/#@-]{0,127}$/;
const OPTION_VALUE_RE = /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,31}$/;
const BRIDGE_TOOL_NAME_RE = /^[a-zA-Z0-9_.-]{1,64}$/;

function check(valid: unknown, message: string): asserts valid {
  if (!valid) throw new InputError(message);
}

function nonempty(value: unknown): value is string {
  return typeof value === 'string' && !!value.trim() && !value.includes('\0');
}

function validateModelOptions(profile: {
  agent: keyof typeof adapters;
  model?: string;
  reasoningEffort?: string;
  speedMode?: string;
  contextWindow?: string;
}) {
  const { agent, model, reasoningEffort: effort, speedMode: speed, contextWindow: ctx } = profile;
  const caps = ADAPTER_CAPABILITY_MATRIX[agent];
  if (speed) {
    check(
      caps.supportsSpeedMode &&
        (agent === 'cursor' ? ['fast', 'standard'] : ['default', 'priority', 'ultrafast']).includes(speed),
      '不支持该 speedMode',
    );
  }
  if (ctx) {
    check(
      (caps.supportsContextWindow || (agent === 'pi' && model?.startsWith('cursor/'))) &&
        parseContextTokenInt(ctx) !== null,
      '不支持该 contextWindow',
    );
  }
  if (effort) {
    if (agent === 'codex') check(['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].includes(effort), 'Codex 推理等级无效');
    if (agent === 'claude' || agent === 'antigravity') check(['low', 'medium', 'high', 'xhigh', 'max'].includes(effort), '不支持该推理等级');
    if (agent === 'pi') check(['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].includes(effort) && !model?.includes(':'), 'Pi 推理等级无效或重复');
    if (agent === 'opencode') check(model && !model.includes('#'), 'OpenCode 推理等级需要无变体的模型名');
  }
  if (agent === 'cursor' && (ctx || effort || speed)) {
    check(model, 'Cursor 参数需要指定模型');
    check(!effort || ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].includes(effort), 'Cursor 推理等级无效');
    if (ctx || effort) {
      check(!/-(none|minimal|low|medium|high|xhigh|extra-high|max|thinking)(-fast)?$/.test(model), '请使用不含推理后缀的 Cursor 基础模型');
    }
    check(!ctx || !model.endsWith('-fast'), '请单独指定 Cursor speedMode');
  }
}

function validateExtraModels(raw: unknown, primary: BotModelProfile): void {
  check(Array.isArray(raw) && raw.length <= 4, 'extraModels 最多包含 4 项');
  const seen = new Set<string>([modelProfileKey(primary)]);
  for (const item of raw) {
    check(isRecord(item), 'extraModels 项必须为对象');
    for (const k of Object.keys(item)) {
      check(k === 'agent' || (OPTION_FIELDS as readonly string[]).includes(k), 'extraModels 含未知字段 ' + k);
    }
    check(typeof item.agent === 'string' && Object.hasOwn(adapters, item.agent), 'extraModels 不支持该工具');
    for (const key of OPTION_FIELDS) {
      const v = item[key];
      if (v === undefined || v === '') continue;
      const pattern = key === 'model' ? MODEL_VALUE_RE : OPTION_VALUE_RE;
      check(typeof v === 'string' && pattern.test(v), 'extraModels 无效选项 ' + key);
    }
    const profile: BotModelProfile = {
      agent: item.agent as keyof typeof adapters,
      ...(typeof item.model === 'string' && item.model ? { model: item.model } : {}),
      ...(typeof item.contextWindow === 'string' && item.contextWindow ? { contextWindow: item.contextWindow } : {}),
      ...(typeof item.reasoningEffort === 'string' && item.reasoningEffort ? { reasoningEffort: item.reasoningEffort } : {}),
      ...(typeof item.speedMode === 'string' && item.speedMode ? { speedMode: item.speedMode } : {}),
    };
    validateModelOptions(profile as BotModelProfile & { agent: keyof typeof adapters });
    const key = modelProfileKey(profile);
    check(!seen.has(key), 'extraModels 存在重复模型配置');
    seen.add(key);
  }
}

function validateExtraArgs(raw: unknown): void {
  check(Array.isArray(raw) && raw.length <= 64, 'extraArgs 必须为最多 64 项的数组');
  for (let i = 0; i < raw.length; i += 1) {
    const arg = raw[i];
    check(
      typeof arg === 'string' && arg.length > 0 && arg.length <= 1024 && !arg.includes('\0') && !/[\r\n]/.test(arg),
      'extraArgs 包含无效参数',
    );
    check(!SHELL_INJECTION_RE.test(arg), 'extraArgs 包含禁止的 shell 元字符');

    const eqIdx = arg.indexOf('=');
    const flagName = eqIdx > 0 ? arg.slice(0, eqIdx) : arg;
    check(!DANGEROUS_EXTRA_FLAGS.has(flagName), 'extraArgs 禁止危险参数 ' + flagName);

    if (flagName === '--config' || flagName === '-c') {
      const val = eqIdx > 0 ? arg.slice(eqIdx + 1) : raw[i + 1];
      check(typeof val === 'string' && !SENSITIVE_CONFIG_PATTERN.test(val.trim().replace(/^['"]/, '')),
        'extraArgs 禁止覆盖敏感配置');
    } else if (/^-c.+/.test(arg)) {
      check(!SENSITIVE_CONFIG_PATTERN.test(arg.slice(2).trim().replace(/^['"]/, '')), 'extraArgs 禁止覆盖敏感配置');
    } else if (/^-(?:p|f|s|a|e|m|C|w|r)(?:=.*|.+)$/.test(arg)) {
      check(false, 'extraArgs 禁止危险短参数 ' + arg);
    }
  }
}

function validateIdList(raw: unknown, field: string, selfId: string): void {
  check(Array.isArray(raw) && raw.length <= 64, `${field} 最多包含 64 项`);
  const seen = new Set<string>();
  for (const item of raw) {
    check(nonempty(item) && item.length <= 128, `${field} 包含无效 Bot ID`);
    check(item !== selfId, `${field} 不能包含自身 ID`);
    check(!seen.has(item), `${field} 存在重复 Bot ID`);
    seen.add(item);
  }
}

function parseMcpBridge(raw: unknown, mode: PermissionMode): AdapterMcpBridgeSpec {
  check(mode !== 'chat', 'chat 模式不允许使用 mcpBridge');
  check(isRecord(raw), 'mcpBridge 必须为对象');
  for (const k of Object.keys(raw)) {
    check(ALLOWED_BRIDGE_KEYS.has(k), 'mcpBridge 含未知字段 ' + k);
  }
  check(raw.serverName === 'zerogrok', 'mcpBridge.serverName 必须为 zerogrok');
  check(raw.tokenEnvVar === 'ZEROGROK_BRIDGE_TOKEN', 'mcpBridge.tokenEnvVar 无效');
  check(nonempty(raw.token) && raw.token.length <= 1024, 'mcpBridge.token 无效');
  check(typeof raw.url === 'string' && raw.url.length <= 512 && !raw.url.includes('\0'), 'mcpBridge.url 无效');

  let parsedUrl: URL;
  try {
    parsedUrl = new URL(raw.url);
  } catch {
    throw new InputError('mcpBridge.url 格式无效');
  }
  const host = parsedUrl.hostname.toLowerCase();
  check(
    parsedUrl.protocol === 'http:' &&
      (host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1'),
    'mcpBridge.url 仅允许本机回环 HTTP 地址'
  );
  check(
    Array.isArray(raw.allowedToolNames) && raw.allowedToolNames.length >= 1 && raw.allowedToolNames.length <= 32,
    'mcpBridge.allowedToolNames 需为 1..32 项'
  );
  for (const name of raw.allowedToolNames) {
    check(typeof name === 'string' && BRIDGE_TOOL_NAME_RE.test(name), 'mcpBridge.allowedToolNames 包含非法工具名');
  }
  check(
    typeof raw.timeoutSec === 'number' &&
      Number.isInteger(raw.timeoutSec) &&
      raw.timeoutSec >= 1 &&
      raw.timeoutSec <= 3600,
    'mcpBridge.timeoutSec 需为 1..3600 整数'
  );
  return raw as unknown as AdapterMcpBridgeSpec;
}

export function parseRequest(input: unknown) {
  check(
    isRecord(input) && isRecord(input.bot) && nonempty(input.prompt) && nonempty(input.sessionId),
    '请求需要 bot、prompt、sessionId'
  );
  for (const k of Object.keys(input)) {
    check(ALLOWED_REQUEST_KEYS.has(k), '请求含未知字段 ' + k);
  }

  const b = input.bot;
  for (const key of Object.keys(b)) {
    check(ALLOWED_BOT_KEYS.has(key), 'Bot 含未知字段 ' + key);
  }
  check(
    typeof b.agent === 'string' && (b.agent === 'direct' || Object.hasOwn(adapters, b.agent)),
    '不支持该工具或自定义命令'
  );
  if (b.agent !== 'direct') check(b.providerId === undefined, '工具 Bot 不接受供应商引用');
  check(b.enabled === true && nonempty(b.id) && b.id.length <= 128, 'Bot 未启用或缺少 id');
  check(!/[/\\]/.test(b.id) && b.id !== '.' && b.id !== '..', 'Bot id 不能包含路径分隔符');
  check(
    typeof b.permissionMode === 'string' && (PERMISSION_MODES as readonly string[]).includes(b.permissionMode),
    '无效权限模式 permissionMode'
  );

  for (const key of META_FIELDS) {
    if (key in b && b[key] !== undefined) {
      check(typeof b[key] === 'string' && !b[key].includes('\0'), '无效字段 ' + key);
    }
  }
  for (const key of TIMEOUT_FIELDS) {
    const n = b[key];
    check(n === undefined || (typeof n === 'number' && Number.isInteger(n) && (n === 0 || (n >= 1000 && n <= 3600000))),
      '无效超时 ' + key);
  }
  for (const key of TOKEN_FIELDS) {
    const n = b[key];
    check(n === undefined || (typeof n === 'number' && Number.isInteger(n) && n >= 1 && n <= 1_000_000_000),
      '无效令牌预算 ' + key);
  }
  for (const key of BOOLEAN_FIELDS) {
    const v = b[key];
    check(v === undefined || typeof v === 'boolean', '无效布尔参数 ' + key);
  }
  if (b.seatbeltProfile !== undefined) {
    check(
      typeof b.seatbeltProfile === 'string' && (SEATBELT_PROFILES as readonly string[]).includes(b.seatbeltProfile),
      '无效 seatbeltProfile',
    );
  }
  for (const key of ID_LIST_FIELDS) {
    if (b[key] !== undefined) {
      validateIdList(b[key], key, b.id);
    }
  }
  if (b.cliCommand !== undefined && b.cliCommand !== '') {
    check(typeof b.cliCommand === 'string', 'cliCommand 必须为字符串');
    const cliErr = validateCliCommand(b.cliCommand, { requireExecutable: false });
    check(!cliErr, cliErr || '非法 cliCommand');
  }
  if (b.extraArgs !== undefined) {
    validateExtraArgs(b.extraArgs);
  }

  for (const key of OPTION_FIELDS) {
    const v = b[key];
    if (v === undefined || v === '') continue;
    const pattern = key === 'model' ? MODEL_VALUE_RE : OPTION_VALUE_RE;
    check(typeof v === 'string' && pattern.test(v), '无效选项 ' + key);
  }

  if (input.nativeGreeting !== undefined) {
    check(
      input.nativeGreeting === true &&
        b.permissionMode === 'chat' &&
        b.agent !== 'direct' &&
        !b.sessionPersistence &&
        !b.extraArgs &&
        !b.cliCommand &&
        !b.useAcp &&
        b.agent !== 'acp' &&
        input.mcpBridge === undefined &&
        input.resumeSessionId === undefined &&
        input.lightRequest === undefined,
      '原生问候禁止使用会话、外部工具或自定义命令'
    );
  }
  if (input.lightRequest !== undefined) {
    check(
      (input.lightRequest === 'greeting' ||
        input.lightRequest === 'answer' ||
        input.lightRequest === 'review' ||
        input.lightRequest === 'proposal') &&
        (b.agent === 'pi' || (b.agent === 'direct' && input.lightRequest !== 'proposal')) &&
        b.permissionMode === 'chat' &&
        nonempty(b.model) &&
        input.mcpBridge === undefined &&
        input.resumeSessionId === undefined &&
        !b.sessionPersistence &&
        !b.allowedPeerIds &&
        !b.fallbackBotIds &&
        !b.useAcp &&
        !b.cliCommand &&
        !b.extraArgs &&
        !b.contextWindow &&
        !b.speedMode,
      '轻量请求限已授权的无工具、无会话模型'
    );
  }
  if (b.agent === 'direct') {
    check(
      nonempty(b.providerId) &&
        b.providerId.length <= 128 &&
        !/[\r\n]/.test(b.providerId) &&
        nonempty(b.model) &&
        b.permissionMode === 'chat' &&
        input.mcpBridge === undefined &&
        input.resumeSessionId === undefined &&
        [
          'cliCommand',
          'extraArgs',
          'extraModels',
          'useAcp',
          'reasoningEffort',
          'speedMode',
          'contextWindow',
          'seatbeltProfile',
          'allowedPeerIds',
          'fallbackBotIds',
          'warmPool',
          'sessionPersistence',
        ].every((key) => b[key] === undefined),
      '直连 Bot 须选择供应商和模型，且不能使用工具参数'
    );
    return {
      transport: 'direct' as const,
      providerId: b.providerId,
      model: b.model,
      system: typeof b.systemPrompt === 'string' ? b.systemPrompt : '',
      task: input.prompt,
      requireUsage:
        input.lightRequest !== undefined || b.maxTotalTokens !== undefined || b.tokenWarningThreshold !== undefined,
      ...(input.lightRequest !== undefined ? { lightweight: true, greeting: input.lightRequest === 'greeting' } : {}),
      timeoutMs: typeof b.timeoutMs === 'number' ? b.timeoutMs : undefined,
      sessionId: input.sessionId,
    };
  }
  const bot = b as unknown as BotConfig & { agent: keyof typeof adapters };
  if (bot.agent === 'dsh') {
    check(
      !bot.useAcp &&
        !bot.cliCommand &&
        !bot.extraArgs?.length &&
        !bot.reasoningEffort &&
        !bot.fallbackBotIds &&
        !bot.allowedPeerIds &&
        !bot.seatbeltProfile &&
        !bot.warmPool &&
        !bot.sessionPersistence &&
        !input.mcpBridge &&
        !input.resumeSessionId &&
        !bot.extraModels &&
        bot.permissionMode !== 'full',
      'DSH 仅支持受限的 headless 会话'
    );
  }
  validateModelOptions(bot);
  if (b.extraModels !== undefined) {
    validateExtraModels(b.extraModels, {
      agent: bot.agent,
      ...(bot.model ? { model: bot.model } : {}),
      ...(bot.contextWindow ? { contextWindow: bot.contextWindow } : {}),
      ...(bot.reasoningEffort ? { reasoningEffort: bot.reasoningEffort } : {}),
      ...(bot.speedMode ? { speedMode: bot.speedMode } : {}),
    });
  }

  const mcpBridge = input.mcpBridge !== undefined ? parseMcpBridge(input.mcpBridge, bot.permissionMode) : undefined;
  let resumeSessionId: string | undefined;
  if (input.resumeSessionId !== undefined) {
    check(nonempty(input.resumeSessionId) && input.resumeSessionId.length <= 256, '无效 resumeSessionId');
    resumeSessionId = input.resumeSessionId.trim();
  }

  return {
    transport: 'cli' as const,
    ...(input.nativeGreeting === true ? { nativeGreeting: true } : {}),
    ...(input.lightRequest !== undefined
      ? { lightRequest: input.lightRequest as 'greeting' | 'answer' | 'review' | 'proposal' }
      : {}),
    bot,
    task: input.prompt,
    sessionId: input.sessionId,
    ...(mcpBridge ? { mcpBridge } : {}),
    ...(resumeSessionId ? { resumeSessionId } : {}),
  };
}
