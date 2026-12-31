import { spawn } from 'node:child_process';
import { accessSync, constants as fsConstants, lstatSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import type {
  AdapterMcpBridgeSpec,
  AgentType,
  BotConfig,
  HealthStatus,
  PermissionMode,
} from '../shared/types.ts';
import {
  appendFailureDetail,
  buildCapabilities,
  buildPrompt,
  isRecord,
  resolveBinaryPath,
  resolveExecuteStatus,
  sanitizeExtraArgs,
  StreamTailBuffer,
  type AgentAdapter,
  type CommandRunner,
  type ExecuteRequest,
  type ExecuteResult,
  type InvocationSpec,
} from './interface.ts';

const KILL_GRACE_MS = 2_000;
const MAX_ACP_BUFFER_BYTES = 4 * 1024 * 1024;
const SAFE_CLI_PATH_RE = /^\/[a-zA-Z0-9._/@+-]+$/;
const BLOCKED_SHELL_BASENAMES = new Set([
  'sh',
  'bash',
  'zsh',
  'dash',
  'ash',
  'csh',
  'tcsh',
  'ksh',
  'fish',
  'rbash',
  'cmd',
  'cmd.exe',
  'pwsh',
  'powershell',
  'powershell.exe',
  'osascript',
  'env',
  'eval',
  'exec',
]);

const ACP_COMMON_BLOCKED_FLAGS = new Set([
  '--',
  '--dangerously-skip-permissions',
  '--allow-dangerously-skip-permissions',
  '--dangerously-bypass-approvals-and-sandbox',
  '--dangerously-bypass-hook-trust',
  '--yolo',
  '--approve',
  '--approve-for-me',
  '--full-auto',
  '--permission-mode',
  '--permissions',
  '--sandbox',
  '-s',
]);

const ACP_NON_FULL_BLOCKED_FLAGS = new Set([
  ...ACP_COMMON_BLOCKED_FLAGS,
  '-f',
  '--force',
  '--approve-mcps',
  '--add-dir',
  '--plugin-dir',
  '-e',
  '--extension',
  '--mcp-config',
  '--settings',
  '-c',
  '--config',
  '--remote',
  '--server',
  '--attach',
]);

const ACP_VALUE_FLAGS = new Set([
  '--permission-mode',
  '--sandbox',
  '-s',
  '--add-dir',
  '--plugin-dir',
  '-e',
  '--extension',
  '--mcp-config',
  '--settings',
  '-c',
  '--config',
  '--remote',
  '--server',
  '--attach',
]);

const ACP_CAPABILITIES = buildCapabilities({
  chat: 'ACP stdio JSON-RPC (session/request_permission rejects all tool calls)',
  plan: 'ACP stdio JSON-RPC (session/request_permission allows read-only & whitelisted bridge only)',
  ask: 'ACP stdio JSON-RPC (session/request_permission fail-closed on mutations)',
  agent: 'ACP stdio JSON-RPC (session/request_permission authorizes workspace edits)',
  full: 'ACP stdio JSON-RPC (session/request_permission auto-approves full execution)',
});

const ACP_READ_ONLY_KINDS = new Set(['read', 'search', 'think']);
const ACP_MUTATING_KINDS = new Set(['edit', 'delete', 'move', 'execute', 'fetch', 'switch_mode', 'other']);
const ACP_DENIAL_PATTERN =
  /\[(ACP_CHAT_BLOCKED|ACP_PLAN_BLOCKED|ACP_ASK_APPROVAL_REQUIRED)\]|permission(?:\s+was)?\s+denied|approval required/i;

export function validateCliCommand(
  rawCmd: string,
  opts: { requireExecutable?: boolean } = {},
): string | null {
  if (typeof rawCmd !== 'string') return 'cliCommand 必须为字符串';
  if (!rawCmd) return 'cliCommand 不能为空';
  for (let i = 0; i < rawCmd.length; i += 1) {
    const code = rawCmd.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return 'cliCommand 包含非法控制字符';
  }
  if (rawCmd.trim() !== rawCmd) {
    return 'cliCommand 不允许包含首尾空白';
  }
  const cmd = rawCmd;
  if (!path.isAbsolute(cmd) || cmd.endsWith('/')) {
    return 'cliCommand 必须为非目录绝对路径';
  }
  if (!SAFE_CLI_PATH_RE.test(cmd)) {
    return 'cliCommand 含不安全字符或空白';
  }
  const segments = cmd.split('/').slice(1);
  if (segments.some((seg) => seg === '' || seg === '.' || seg === '..')) {
    return 'cliCommand 不允许包含空段、. 或 .. 路径段';
  }
  const base = path.posix.basename(cmd).toLowerCase();
  if (BLOCKED_SHELL_BASENAMES.has(base)) {
    return `cliCommand 禁止使用 shell 或解释器 (${base})`;
  }
  let st: ReturnType<typeof lstatSync> | undefined;
  try {
    st = lstatSync(cmd, { throwIfNoEntry: false });
  } catch {
    return 'cliCommand 路径不可访问或无效';
  }
  if (st) {
    if (st.isSymbolicLink()) return 'cliCommand 禁止使用符号链接';
    if (!st.isFile()) return 'cliCommand 必须指向常规文件';
    if (opts.requireExecutable) {
      try {
        accessSync(cmd, fsConstants.X_OK);
      } catch {
        return 'cliCommand 不可执行';
      }
    }
  } else if (opts.requireExecutable) {
    return `cliCommand 不存在: ${cmd}`;
  }
  return null;
}

function sanitizeAcpExtraArgs(
  extraArgs: readonly string[] | undefined,
  mode: PermissionMode,
): string[] {
  const blocked = mode === 'full' ? ACP_COMMON_BLOCKED_FLAGS : ACP_NON_FULL_BLOCKED_FLAGS;
  return sanitizeExtraArgs(extraArgs, blocked, ACP_VALUE_FLAGS);
}

function resolveUseAcpDefaultBinary(agent: AgentType): { cmd: string; defaultArgs: string[] } | null {
  switch (agent) {
    case 'antigravity': {
      const cmd = resolveBinaryPath(['agy'], [path.join(os.homedir(), '.local/bin/agy'), '/opt/homebrew/bin/agy', '/usr/local/bin/agy']);
      return cmd ? { cmd, defaultArgs: ['acp'] } : null;
    }
    case 'opencode': {
      const cmd = resolveBinaryPath(['opencode'], [path.join(os.homedir(), '.local/bin/opencode'), '/opt/homebrew/bin/opencode', '/usr/local/bin/opencode']);
      return cmd ? { cmd, defaultArgs: ['acp'] } : null;
    }
    case 'cursor': {
      const cmd = resolveBinaryPath(['cursor-agent'], [path.join(os.homedir(), '.local/bin/cursor-agent'), '/opt/homebrew/bin/cursor-agent', '/usr/local/bin/cursor-agent']);
      return cmd ? { cmd, defaultArgs: ['acp'] } : null;
    }
    default:
      return null;
  }
}

function resolveAcpCommand(bot: BotConfig): { cmd: string; args: string[] } {
  if (bot.cliCommand !== undefined && bot.cliCommand !== '') {
    const err = validateCliCommand(bot.cliCommand, { requireExecutable: true });
    if (err) throw new Error(err);
    return {
      cmd: bot.cliCommand,
      args: sanitizeAcpExtraArgs(bot.extraArgs, bot.permissionMode),
    };
  }
  if (bot.useAcp && bot.agent !== 'acp') {
    const resolved = resolveUseAcpDefaultBinary(bot.agent);
    if (resolved) {
      return {
        cmd: resolved.cmd,
        args: [...resolved.defaultArgs, ...sanitizeAcpExtraArgs(bot.extraArgs, bot.permissionMode)],
      };
    }
    throw new Error(`未找到支持 ACP 的 ${bot.agent} CLI`);
  }
  throw new Error('ACP 模式需要配置有效的 cliCommand');
}

function acpModePreamble(mode: PermissionMode): string | undefined {
  switch (mode) {
    case 'chat':
      return 'Chat mode: pure conversation / Q&A only. Do not invoke tools or modify files.';
    case 'plan':
      return 'Plan mode: read-only exploration and planning only. Do not modify files or execute mutating commands.';
    case 'ask':
      return 'Ask mode: read-only tools are permitted; any file write, edit, or command execution requires explicit user approval.';
    default:
      return undefined;
  }
}

export interface AcpPermissionDecision {
  allow: boolean;
  optionId?: string;
  reason?: string;
}

interface ParsedPermissionOption {
  optionId: string;
  kind: string;
}

function parsePermissionOptions(raw: unknown): ParsedPermissionOption[] {
  if (!Array.isArray(raw)) return [];
  const out: ParsedPermissionOption[] = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const optionId =
      (typeof item.optionId === 'string' && item.optionId.trim()) ||
      (typeof item.option_id === 'string' && item.option_id.trim()) ||
      '';
    const kind = typeof item.kind === 'string' ? item.kind.trim() : '';
    if (optionId) out.push({ optionId, kind });
  }
  return out;
}

function pickOption(
  options: readonly ParsedPermissionOption[],
  preferredKinds: readonly string[],
): ParsedPermissionOption | undefined {
  for (const kind of preferredKinds) {
    const hit = options.find((opt) => opt.kind === kind);
    if (hit) return hit;
  }
  return undefined;
}

function isWhitelistedBridgeCall(
  toolCall: Record<string, unknown>,
  mcpBridge?: AdapterMcpBridgeSpec,
): boolean {
  if (!mcpBridge || mcpBridge.allowedToolNames.length === 0) return false;
  const kind = typeof toolCall.kind === 'string' ? toolCall.kind.trim().toLowerCase() : '';
  if (kind && ACP_MUTATING_KINDS.has(kind) && kind !== 'other') return false;

  const rawInput = isRecord(toolCall.rawInput)
    ? toolCall.rawInput
    : isRecord(toolCall.raw_input)
      ? toolCall.raw_input
      : undefined;
  const candidates = [
    typeof toolCall.title === 'string' ? toolCall.title.trim() : '',
    rawInput && typeof rawInput.name === 'string' ? rawInput.name.trim() : '',
    rawInput && typeof rawInput.toolName === 'string' ? rawInput.toolName.trim() : '',
    rawInput && typeof rawInput.tool === 'string' ? rawInput.tool.trim() : '',
  ].filter(Boolean);

  const server = mcpBridge.serverName || 'zerogrok';
  return candidates.some((candidate) =>
    mcpBridge.allowedToolNames.some(
      (allowed) =>
        candidate === allowed ||
        candidate === `mcp__${server}__${allowed}` ||
        candidate === `${server}_${allowed}` ||
        candidate === `${server}.${allowed}`,
    ),
  );
}

export function evaluateAcpPermission(
  mode: PermissionMode,
  params: unknown,
  mcpBridge?: AdapterMcpBridgeSpec,
): AcpPermissionDecision {
  const rec = isRecord(params) ? params : {};
  const options = parsePermissionOptions(rec.options);
  const toolCall = isRecord(rec.toolCall)
    ? rec.toolCall
    : isRecord(rec.tool_call)
      ? rec.tool_call
      : {};
  const kind = typeof toolCall.kind === 'string' ? toolCall.kind.trim().toLowerCase() : '';
  const title = typeof toolCall.title === 'string' && toolCall.title.trim() ? toolCall.title.trim() : kind || 'tool';

  if (mode === 'chat') {
    const rejectOpt = pickOption(options, ['reject_always', 'reject_once']);
    return {
      allow: false,
      ...(rejectOpt ? { optionId: rejectOpt.optionId } : {}),
      reason: `[ACP_CHAT_BLOCKED] Tool "${title}" denied in chat mode.`,
    };
  }

  if (mode === 'plan' || mode === 'ask') {
    const allowedReadOnly =
      ACP_READ_ONLY_KINDS.has(kind) || isWhitelistedBridgeCall(toolCall, mcpBridge);
    if (allowedReadOnly) {
      const allowOpt = pickOption(options, ['allow_once', 'allow_always']);
      if (allowOpt) return { allow: true, optionId: allowOpt.optionId };
      return {
        allow: false,
        reason: `[ACP_NO_ALLOW_OPTION] No allow option provided for read-only tool "${title}".`,
      };
    }
    const rejectOpt = pickOption(options, ['reject_once', 'reject_always']);
    return {
      allow: false,
      ...(rejectOpt ? { optionId: rejectOpt.optionId } : {}),
      reason:
        mode === 'plan'
          ? `[ACP_PLAN_BLOCKED] Tool "${title}" (${kind || 'unknown'}) is blocked in plan mode.`
          : `[ACP_ASK_APPROVAL_REQUIRED] Tool "${title}" (${kind || 'unknown'}) requires explicit approval in ask mode.`,
    };
  }

  // 'agent' authorizes in-session workspace edits/tools; 'full' authorizes full execution.
  const allowOpt = pickOption(options, ['allow_always', 'allow_once']);
  if (allowOpt) {
    return { allow: true, optionId: allowOpt.optionId };
  }
  const rejectOpt = pickOption(options, ['reject_once', 'reject_always']);
  return {
    allow: false,
    ...(rejectOpt ? { optionId: rejectOpt.optionId } : {}),
    reason: `[ACP_NO_ALLOW_OPTION] No allow option provided for "${title}".`,
  };
}

function extractChunkText(content: unknown): string {
  if (typeof content === 'string') return content;
  if (isRecord(content)) {
    if (content.type === 'text' && typeof content.text === 'string') return content.text;
    return '';
  }
  if (!Array.isArray(content)) return '';
  let out = '';
  for (const item of content) {
    if (isRecord(item) && item.type === 'text' && typeof item.text === 'string') {
      out += item.text;
    }
  }
  return out;
}

function formatAcpEnforcementNote(mode: PermissionMode, hasBridge: boolean): string {
  const base = `acp:${mode}`;
  return hasBridge ? `${base} + zerogrok-mcp` : base;
}

export const acpAdapter: AgentAdapter = {
  agent: 'acp',
  mcpBridgeModes: ['plan', 'ask', 'agent', 'full'],

  async checkHealth(_runner?: CommandRunner): Promise<HealthStatus> {
    return {
      agent: 'acp',
      installed: false,
      authenticated: false,
      authDetail: 'ACP adapter runs per-bot configured cliCommand over stdio JSON-RPC',
      capabilities: ACP_CAPABILITIES,
    };
  },

  buildInvocation(
    bot: BotConfig,
    req: { task: string; cwd: string; context?: string; mcpBridge?: AdapterMcpBridgeSpec },
  ): InvocationSpec {
    const { cmd, args } = resolveAcpCommand(bot);
    const bridge = bot.permissionMode !== 'chat' ? req.mcpBridge : undefined;
    return {
      cmd,
      args,
      cwd: req.cwd,
      env: { ZEROGROK_CHILD_RUN: '1' },
      unsetEnv: ['SWARM_DATA_DIR', 'ELECTRON_RUN_AS_NODE'],
      enforcementNote: formatAcpEnforcementNote(bot.permissionMode, Boolean(bridge)),
    };
  },

  buildResumeInvocation(
    bot: BotConfig,
    req: { task: string; cwd: string; context?: string; sessionId: string; mcpBridge?: AdapterMcpBridgeSpec },
  ): InvocationSpec {
    return this.buildInvocation(bot, req);
  },

  async execute(bot: BotConfig, req: ExecuteRequest): Promise<ExecuteResult> {
    let inv: InvocationSpec;
    try {
      inv = this.buildInvocation(bot, req);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return {
        status: 'failed',
        output: msg,
        stderr: msg,
        exitCode: null,
        commandPreview: '',
        enforcementNote: formatAcpEnforcementNote(bot.permissionMode, false),
      };
    }

    const commandPreview = [inv.cmd, ...inv.args].join(' ');
    if (req.signal?.aborted) {
      return {
        status: 'cancelled',
        output: '',
        stderr: 'Command aborted before launch',
        exitCode: null,
        commandPreview,
        enforcementNote: inv.enforcementNote,
      };
    }

    const spawnEnv: NodeJS.ProcessEnv = { ...process.env, ...(inv.env ?? {}) };
    for (const key of inv.unsetEnv ?? []) {
      delete spawnEnv[key];
    }

    const child = spawn(inv.cmd, inv.args, {
      cwd: inv.cwd,
      env: spawnEnv,
      stdio: ['pipe', 'pipe', 'pipe'],
      shell: false,
      detached: false,
    });

    const stderrTail = new StreamTailBuffer(4 * 1024 * 1024);
    const stdoutDecoder = new StringDecoder('utf8');
    const stderrDecoder = new StringDecoder('utf8');
    const messageChunks: string[] = [];
    const toolErrors: string[] = [];
    let eventsCount = 0;
    let deniedReason: string | undefined;
    let activeSessionId: string | undefined;
    let timedOut = false;
    let aborted = false;
    let closingGracefully = false;
    let shutdownSignalled = false;
    let nextId = 1;
    let stdoutBuf = '';
    let overflow: string | undefined;
    let messageBytes = 0;
    let wallTimer: NodeJS.Timeout | undefined;
    let idleTimer: NodeJS.Timeout | undefined;
    let killTimer: NodeJS.Timeout | undefined;

    const pending = new Map<
      number,
      { resolve: (result: unknown) => void; reject: (err: Error) => void }
    >();

    const writeLine = (payload: Record<string, unknown>) => {
      if (!child.stdin || child.stdin.destroyed || !child.stdin.writable) return;
      try {
        child.stdin.write(`${JSON.stringify(payload)}\n`);
      } catch {
        // Process exit/close will reject pending requests.
      }
    };

    const sendRequest = (method: string, params: Record<string, unknown>): Promise<unknown> => {
      const id = nextId;
      nextId += 1;
      return new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject });
        writeLine({ jsonrpc: '2.0', id, method, params });
      });
    };

    const terminateWithEscalation = () => {
      try {
        child.kill('SIGTERM');
      } catch {
        // Ignore already exited child.
      }
      if (!killTimer) {
        killTimer = setTimeout(() => {
          try {
            child.kill('SIGKILL');
          } catch {
            // Ignore already exited child.
          }
          child.stdin?.destroy();
          child.stdout?.destroy();
          child.stderr?.destroy();
        }, KILL_GRACE_MS);
        killTimer.unref();
      }
    };

    const sendCancelAndTerminate = () => {
      if (activeSessionId) {
        writeLine({
          jsonrpc: '2.0',
          method: 'session/cancel',
          params: { sessionId: activeSessionId },
        });
      }
      terminateWithEscalation();
    };

    const failOverflow = (what: string) => {
      if (overflow) return;
      overflow = `ACP ${what}超过 ${MAX_ACP_BUFFER_BYTES / 1024 / 1024} MiB，已终止`;
      sendCancelAndTerminate();
    };

    const refreshIdle = () => {
      if (!bot.idleTimeoutMs || bot.idleTimeoutMs <= 0) return;
      if (idleTimer) {
        idleTimer.refresh();
      } else {
        idleTimer = setTimeout(() => {
          timedOut = true;
          sendCancelAndTerminate();
        }, bot.idleTimeoutMs);
        idleTimer.unref();
      }
    };

    if (bot.timeoutMs && bot.timeoutMs > 0) {
      wallTimer = setTimeout(() => {
        timedOut = true;
        sendCancelAndTerminate();
      }, bot.timeoutMs);
      wallTimer.unref();
    }
    refreshIdle();

    const onAbort = () => {
      aborted = true;
      sendCancelAndTerminate();
    };
    req.signal?.addEventListener('abort', onAbort, { once: true });

    const rejectAllPending = (err: Error) => {
      for (const [, waiter] of pending) {
        waiter.reject(err);
      }
      pending.clear();
    };

    const handleLine = (rawLine: string) => {
      const line = rawLine.endsWith('\r') ? rawLine.slice(0, -1).trim() : rawLine.trim();
      if (!line) return;
      let msg: unknown;
      try {
        msg = JSON.parse(line);
      } catch {
        return;
      }
      if (!isRecord(msg)) return;
      eventsCount += 1;

      if (typeof msg.method === 'string') {
        if (msg.method === 'session/update' && isRecord(msg.params)) {
          const update = msg.params.update;
          if (isRecord(update)) {
            if (update.sessionUpdate === 'agent_message_chunk') {
              const text = extractChunkText(update.content);
              if (text) {
                messageBytes += Buffer.byteLength(text);
                if (messageBytes > MAX_ACP_BUFFER_BYTES) failOverflow('回答');
                else messageChunks.push(text);
              }
            } else if (
              (update.sessionUpdate === 'tool_call' || update.sessionUpdate === 'tool_call_update') &&
              update.status === 'failed'
            ) {
              const rawOut = isRecord(update.rawOutput)
                ? update.rawOutput
                : isRecord(update.raw_output)
                  ? update.raw_output
                  : undefined;
              const errMsg =
                (rawOut && typeof rawOut.error === 'string' && rawOut.error.trim()) ||
                (typeof update.title === 'string' && `${update.title} failed`) ||
                '';
              if (errMsg) toolErrors.push(errMsg);
            }
          }
          return;
        }

        if (msg.method === 'session/request_permission' && (typeof msg.id === 'number' || typeof msg.id === 'string')) {
          const decision = evaluateAcpPermission(
            bot.permissionMode,
            msg.params,
            bot.permissionMode !== 'chat' ? req.mcpBridge : undefined,
          );
          if (!decision.allow && decision.reason && !deniedReason) {
            deniedReason = decision.reason;
          }
          writeLine({
            jsonrpc: '2.0',
            id: msg.id,
            result: {
              outcome: decision.optionId
                ? { outcome: 'selected', optionId: decision.optionId }
                : { outcome: 'cancelled' },
            },
          });
          return;
        }

        if (typeof msg.id === 'number' || typeof msg.id === 'string') {
          if (
            (bot.permissionMode === 'chat' || bot.permissionMode === 'plan' || bot.permissionMode === 'ask') &&
            /^(?:fs\/write|terminal\/)/i.test(msg.method)
          ) {
            deniedReason = deniedReason ?? `[ACP_UNSUPPORTED_METHOD] Blocked ${msg.method} in ${bot.permissionMode} mode.`;
          }
          writeLine({
            jsonrpc: '2.0',
            id: msg.id,
            error: {
              code: -32601,
              message: `Method ${msg.method} is not supported by SwarmBot ACP client`,
            },
          });
        }
        return;
      }

      if (typeof msg.id === 'number' && pending.has(msg.id)) {
        const waiter = pending.get(msg.id)!;
        pending.delete(msg.id);
        if (isRecord(msg.error)) {
          const errText =
            typeof msg.error.message === 'string' && msg.error.message.trim()
              ? msg.error.message.trim()
              : 'ACP JSON-RPC error';
          waiter.reject(new Error(errText));
        } else {
          waiter.resolve(msg.result);
        }
      }
    };

    const closePromise = new Promise<{ exitCode: number | null; spawnError?: string }>((resolve) => {
      let resolved = false;
      const done = (exitCode: number | null, spawnError?: string) => {
        if (resolved) return;
        resolved = true;
        resolve({ exitCode, spawnError });
      };
      child.on('error', (err) => {
        rejectAllPending(err);
        done(null, err.message);
      });
      child.on('close', (code) => {
        if (stdoutBuf.trim()) {
          handleLine(stdoutBuf);
          stdoutBuf = '';
        }
        if (!closingGracefully) {
          rejectAllPending(new Error(`ACP 进程提前退出 (code=${code ?? 'null'})`));
        }
        done(code);
      });
    });

    child.stdout?.on('data', (chunk: Buffer) => {
      refreshIdle();
      stdoutBuf += stdoutDecoder.write(chunk);
      let nlIdx = stdoutBuf.indexOf('\n');
      while (nlIdx !== -1) {
        const line = stdoutBuf.slice(0, nlIdx);
        stdoutBuf = stdoutBuf.slice(nlIdx + 1);
        handleLine(line);
        nlIdx = stdoutBuf.indexOf('\n');
      }
      if (stdoutBuf.length > MAX_ACP_BUFFER_BYTES) {
        stdoutBuf = '';
        failOverflow('单行输出');
      }
    });

    child.stderr?.on('data', (chunk: Buffer) => {
      refreshIdle();
      stderrTail.push(chunk);
      stderrDecoder.write(chunk);
    });

    child.stdin?.on('error', () => {
      // Handled via process close/pending rejection.
    });

    let rpcFailure: string | undefined;
    let promptStopReason: string | undefined;

    try {
      const initResult = await sendRequest('initialize', {
        protocolVersion: 1,
        clientCapabilities: {
          fs: { readTextFile: false, writeTextFile: false },
          terminal: false,
        },
        clientInfo: {
          name: 'swarmbot-fusion',
          version: '0.8.0',
        },
      });

      const initRec = isRecord(initResult) ? initResult : {};
      const agentCaps = isRecord(initRec.agentCapabilities) ? initRec.agentCapabilities : {};
      const mcpCaps = isRecord(agentCaps.mcpCapabilities) ? agentCaps.mcpCapabilities : undefined;
      const canLoadSession = agentCaps.loadSession === true;
      const bridge = bot.permissionMode !== 'chat' ? req.mcpBridge : undefined;
      const mcpServers =
        bridge && (!mcpCaps || mcpCaps.http !== false)
          ? [
              {
                type: 'http',
                name: bridge.serverName || 'zerogrok',
                url: bridge.url,
                headers: [{ name: 'Authorization', value: `Bearer ${bridge.token}` }],
              },
            ]
          : [];

      const effectiveCwd = req.cwd === '.' ? process.cwd() : req.cwd;
      const resumeId = req.resumeSessionId?.trim();

      if (resumeId && canLoadSession) {
        await sendRequest('session/load', {
          sessionId: resumeId,
          cwd: effectiveCwd,
          mcpServers,
        });
        activeSessionId = resumeId;
      } else {
        const sessResult = await sendRequest('session/new', {
          cwd: effectiveCwd,
          mcpServers,
        });
        const sessRec = isRecord(sessResult) ? sessResult : {};
        if (typeof sessRec.sessionId !== 'string' || !sessRec.sessionId.trim()) {
          throw new Error('ACP session/new 未返回有效 sessionId');
        }
        activeSessionId = sessRec.sessionId.trim();
      }

      const promptText = buildPrompt(
        req.task,
        bot.systemPrompt,
        req.context,
        acpModePreamble(bot.permissionMode),
      );

      const promptResult = await sendRequest('session/prompt', {
        sessionId: activeSessionId,
        prompt: [{ type: 'text', text: promptText }],
      });

      if (isRecord(promptResult) && typeof promptResult.stopReason === 'string') {
        promptStopReason = promptResult.stopReason.trim();
      }
    } catch (err) {
      rpcFailure = err instanceof Error ? err.message : String(err);
    } finally {
      closingGracefully = true;
      if (wallTimer) clearTimeout(wallTimer);
      if (idleTimer) clearTimeout(idleTimer);
      try {
        child.stdin?.end();
      } catch {
        // Ignore stdin close error.
      }
    }

    // abort listener stays armed until the child is gone so a hung shutdown can still be escalated.
    const shutdownTimer = setTimeout(() => {
      shutdownSignalled = true;
      terminateWithEscalation();
    }, 300);
    shutdownTimer.unref();
    const { exitCode, spawnError } = await closePromise;
    clearTimeout(shutdownTimer);
    if (killTimer) clearTimeout(killTimer);
    req.signal?.removeEventListener('abort', onAbort);

    const trailingOut = stdoutDecoder.end();
    if (trailingOut) {
      stdoutBuf += trailingOut;
      if (stdoutBuf.trim()) handleLine(stdoutBuf);
    }
    stderrDecoder.end();
    const stderr = stderrTail.decode();
    if (overflow) rpcFailure = overflow;
    else if (spawnError && !rpcFailure) rpcFailure = spawnError;

    const isGuarded =
      bot.permissionMode === 'chat' ||
      bot.permissionMode === 'plan' ||
      bot.permissionMode === 'ask';

    if (!deniedReason && isGuarded) {
      const denialCorpus = [rpcFailure, ...toolErrors, stderr].filter(Boolean).join('\n');
      if (promptStopReason === 'refusal' || ACP_DENIAL_PATTERN.test(denialCorpus)) {
        deniedReason = denialCorpus || 'ACP request refused by permission guard';
      }
    }

    const hasError =
      Boolean(rpcFailure) ||
      (exitCode !== null && exitCode !== 0 && !aborted && !timedOut && !shutdownSignalled) ||
      promptStopReason === 'refusal';

    const effectiveExitCode =
      !hasError && !aborted && !timedOut && shutdownSignalled && exitCode === null ? 0 : exitCode;

    const status = resolveExecuteStatus({
      timedOut,
      aborted: aborted || Boolean(req.signal?.aborted),
      denied: Boolean(deniedReason),
      failed: hasError,
    });

    const bodyText = messageChunks.join('');
    const failureDetail = [deniedReason, rpcFailure, ...toolErrors, stderr.trim()]
      .filter(Boolean)
      .join('\n');
    const output =
      status === 'failed' || status === 'denied'
        ? appendFailureDetail(bodyText, failureDetail)
        : bodyText;

    return {
      status,
      output: output.trim(),
      stderr,
      exitCode: effectiveExitCode,
      commandPreview,
      enforcementNote: inv.enforcementNote,
      eventsCount,
    };
  },
};
