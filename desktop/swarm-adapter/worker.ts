import { createHash } from 'node:crypto';
import { isAbsolute } from 'node:path';
import { createActivity, type Usage } from './activity.ts';
import { createTrace, terminalFrame, type Trace } from './trace.ts';
import { isolate } from './environment.ts';
import { completeDirect, completePiLight, DirectModelError } from './shared/direct.ts';
import { createDefaultCommandRunnerWithEnv, defaultCommandRunner, type CommandRunner } from './adapters/interface.ts';
import { resolveDataDir } from './shared/plugin-data.ts';
import { discoverCursorOptions, getCursorParamCachePath } from './adapters/cursor.ts';
import { discoverCommands } from './commands.ts';
import { adapters, InputError, parseRequest } from './policy.ts';
import { failureHeadline, failureReason } from './failure.ts';

// Only fixed diagnostics can leave a streaming run. A final line may contain private tool data.
function classifiedFailure(output: string): string {
  if (/\bMISSING_CREDENTIAL\b/.test(output)) return 'MISSING_CREDENTIAL';
  if (/\bINVALID_CREDENTIAL\b/.test(output)) return 'INVALID_CREDENTIAL';
  if (/\bAUTH\b/.test(output)) return 'AUTH · 认证失败';
  if (/\bQUOTA\b/.test(output)) return 'QUOTA · 额度不足';
  if (output === 'DSH_PROFILE_UNAVAILABLE') return 'DSH_PROFILE_UNAVAILABLE · DSH 配置校验失败，请检查安装和版本';
  if (output === 'DSH_WORKSPACE_UNAVAILABLE') return 'DSH 工作区工具未就绪，未发布补丁';
  if (output === 'DSH_MODEL_MISMATCH') return 'DSH_MODEL_MISMATCH · DSH 模型不匹配，请刷新模型目录';
  if (/unknown model|model[^\n]{0,120}not found|模型不存在/i.test(output)) return '模型不存在';
  if (/unsupported_country|providerRegion|region.*not supported/i.test(output)) return '区域限制';
  if (/invalid api key|not logged in|login required|unauthorized/i.test(output)) return '未登录或 API Key 无效';
  if (/rate.?limit|too many requests|quota exceeded/i.test(output)) return '请求速率或额度超限';
  if (/ECONNRESET|ENOTFOUND|ETIMEDOUT|ECONNREFUSED|fetch failed/i.test(output)) return '模型服务连接失败';
  const status = output.match(/\b(?:HTTP(?:\/[\d.]+)?|status(?: code)?)\s*[:=]?\s*([45]\d\d)\b/i);
  return status ? 'HTTP ' + status[1] : '';
}

async function request() {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of process.stdin) {
    size += chunk.length;
    if (size > 8 * 1024 * 1024) throw new InputError('请求超过 8 MiB');
    chunks.push(chunk);
  }
  try {
    return parseRequest(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(Buffer.concat(chunks))));
  } catch (error) {
    if (error instanceof InputError) throw error;
    throw new InputError('需要单个 UTF-8 JSON 请求');
  }
}

const stop = new AbortController();
const withActivity = process.argv.length === 3 && process.argv[2] === '--activity';
let activity: ReturnType<typeof createActivity> | undefined;
// The daemon gives sibling workers one short-lived diagnostic key. Never pass it to a CLI.
const traceKey = process.env.SWARM_TRACE_V5;
delete process.env.SWARM_TRACE_V5;
let trace: Trace | undefined;
let direct = false;
let cliStarted = false;
let disposedLightRequest = false;
let promptBytes: number | undefined;
let estimatedPromptTokens: number | undefined;
for (const signal of ['SIGINT', 'SIGTERM'] as const) process.on(signal, () => stop.abort());

async function main() {
  try {
    resolveDataDir();
  } catch {
    throw new InputError('SWARM_DATA_DIR 必须是当前用户的私有绝对目录 (0700)');
  }
  if (process.argv[2] === '--health') {
    const agent = process.argv[3] as keyof typeof adapters;
    if (process.argv.length !== 4 || !Object.hasOwn(adapters, agent)) throw new InputError('不支持该工具');
    isolate(agent);
    delete process.env.SWARM_DATA_DIR;
    const runner = createDefaultCommandRunnerWithEnv({}, stop.signal);
    const health = await adapters[agent].checkHealth(runner);
    return { ok: true, health };
  }
  if (process.argv[2] === '--options') {
    const agent = process.argv[3] as keyof typeof adapters;
    if (process.argv.length !== 4 || !Object.hasOwn(adapters, agent)) throw new InputError('不支持该工具');
    const discover = adapters[agent].discoverOptions;
    if (!discover) throw new InputError('该工具没有模型目录');
    isolate(agent);
    const cursorCache = agent === 'cursor' ? getCursorParamCachePath() : undefined;
    delete process.env.SWARM_DATA_DIR;
    const runner = createDefaultCommandRunnerWithEnv({}, stop.signal);
    const { error, ...catalog } = await (cursorCache
      ? discoverCursorOptions(runner, { cachePath: cursorCache, signal: stop.signal })
      : discover(runner));
    return { ok: true, catalog: { ...catalog, unavailable: !!error } };
  }
  if (process.argv[2] === '--commands') {
    const agent = process.argv[3] as keyof typeof adapters;
    if ((process.argv.length !== 4 && process.argv.length !== 5) || !Object.hasOwn(adapters, agent)) {
      throw new InputError('不支持该工具');
    }
    const cwd = process.argv[4];
    if (cwd !== undefined && (!cwd.trim() || cwd.includes('\0'))) {
      throw new InputError('无效工作目录');
    }
    isolate(agent);
    delete process.env.SWARM_DATA_DIR;
    const adapter = adapters[agent];
    const runner = createDefaultCommandRunnerWithEnv({}, stop.signal);
    const commands = adapter.discoverCommands
      ? await adapter.discoverCommands({ cwd: cwd?.trim() }, runner)
      : await discoverCommands(agent, { cwd: cwd?.trim() });
    return { ok: true, commands };
  }

  const req = await request();
  if (withActivity && traceKey && /^[0-9a-f]{64}$/.test(traceKey)) {
    const unit = req.transport === 'direct' || req.lightRequest || (req.bot.agent === 'pi' && !req.bot.useAcp)
      ? 'response' : req.bot.agent === 'opencode' && !req.bot.useAcp ? 'step' : 'aggregate';
    trace = createTrace(traceKey, req.task, unit);
  }
  if (req.transport === 'direct') {
    direct = true;
    const port = Number(process.env.SWARM_PROVIDER_PORT);
    for (const key of Object.keys(process.env)) delete process.env[key];
    let usage: Usage | undefined;
    try {
      const result = await completeDirect(req, port, stop.signal, (u) => { usage = u; }, trace);
      if (!withActivity) return { ok: true, ...result };
      return {
        ok: true,
        ...result,
        telemetry: { usage, totalToolCalls: 0, steps: { value: 1, unit: 'call' } },
      };
    } catch (err) {
      const error = err instanceof DirectModelError ? err.message : '直连模型请求失败，请检查网络与供应商设置';
      if (withActivity) {
        const uncertain = !(err instanceof DirectModelError) || err.outcomeUnknown || usage !== undefined;
        return { ok: false, error, outcomeUnknown: uncertain, telemetry: { usage } };
      }
      throw new InputError(error);
    }
  }
  const { bot, task, mcpBridge, resumeSessionId } = req;
  isolate(bot.agent);
  if (req.lightRequest) {
    let usage: Usage | undefined;
    let requested = false;
    let received = false;
    const telemetry = () => ({
      usage,
      promptBytes: Buffer.byteLength(task),
      totalToolCalls: 0,
      steps: { value: requested ? 1 : 0, unit: 'call' },
    });
    try {
      const { text, tokensUsed, sdkSetupMs, providerCallMs } = await completePiLight(
        req,
        stop.signal,
        (u) => {
          usage = u;
          received = true;
        },
        () => {
          trace?.request();
          requested = true;
        }
      );
      // completePiLight has awaited runtime.dispose(), including credential writes.
      disposedLightRequest = true;
      trace?.response(usage);
      return {
        ok: true,
        text,
        tokensUsed,
        telemetry: { ...telemetry(), sdkSetupMs, providerCallMs },
      };
    } catch (err) {
      if (received) trace?.response(usage, true);
      const known = err instanceof DirectModelError;
      return {
        ok: false,
        error: known ? err.message : '轻量模型请求未确认',
        outcomeUnknown: !known || err.outcomeUnknown,
        telemetry: telemetry(),
      };
    }
  }
  if (withActivity && !bot.useAcp && bot.agent !== 'acp' && (bot.agent !== 'dsh' || bot.permissionMode === 'agent')) {
    activity = createActivity(bot.agent, trace);
  }
  let lastOutput = '';
  let refreshToolIdle: (() => void) | undefined;
  const run: CommandRunner = async (spec) => {
    if (!isAbsolute(spec.cmd)) throw new InputError('未找到已安装的 ' + bot.agent + ' CLI，请检查 PATH');
    const stream = spec.args.includes('--dump-config') ? undefined : activity;
    const idle = new AbortController();
    let timer: NodeJS.Timeout | undefined;
    const refresh = () => {
      if (bot.idleTimeoutMs) {
        if (timer) timer.refresh();
        else timer = setTimeout(() => idle.abort(), bot.idleTimeoutMs);
      }
    };
    refreshToolIdle = refresh;
    refresh();
    try {
      const result = await defaultCommandRunner({
        ...spec,
        unsetEnv: [...(spec.unsetEnv ?? []), 'SWARM_DATA_DIR', 'ELECTRON_RUN_AS_NODE'],
        onSpawn(pid) {
          cliStarted = true;
          if (stream && !bot.useAcp) {
            const message = spec.stdin ?? (['pi', 'opencode', 'cursor', 'antigravity'].includes(bot.agent)
              ? spec.args.at(-1) : undefined);
            trace?.spawn(message);
            if (message !== undefined) {
              const bytes = Buffer.from(message);
              promptBytes = bytes.length;
              let ascii = 0;
              for (const byte of bytes) if (byte < 128) ascii++;
              estimatedPromptTokens = Math.ceil(ascii / 3) + Math.ceil((promptBytes - ascii) / 2);
            }
          }
          spec.onSpawn?.(pid);
        },
        signal: AbortSignal.any([spec.signal ?? stop.signal, idle.signal]),
        onStdout(chunk) {
          refresh();
          spec.onStdout?.(chunk);
          stream?.push(chunk);
        },
        onStderr(chunk) {
          refresh();
          spec.onStderr?.(chunk);
        },
      });
      if (idle.signal.aborted) throw new InputError(bot.agent + ' 等待输出超时');
      if (result.stdoutTruncated) throw new InputError(bot.agent + ' 输出超过 4 MiB，无法确认完整回答');
      if (result.exitCode !== 0 && !spec.args.includes('--dump-config') && !spec.args.includes('--dump-default-config')) {
        lastOutput = result.stderr.slice(-2000) + '\n' + result.stdout.slice(-2000);
      }
      return result;
    } finally {
      refreshToolIdle = undefined;
      clearTimeout(timer);
    }
  };
  const activeAdapter = bot.agent === 'acp' || bot.useAcp ? adapters.acp : adapters[bot.agent];
  const result = await activeAdapter.execute(
    bot,
    {
      task,
      cwd: '.',
      ...(req.nativeGreeting ? { nativeGreeting: true } : {}),
      onTool(id, name, done, failed) {
        refreshToolIdle?.();
        activity?.tool(id, name, done, failed);
      },
      signal: stop.signal,
      ...(mcpBridge ? { mcpBridge } : {}),
      ...(resumeSessionId ? { resumeSessionId } : {}),
    },
    run
  );
  const nativeSession = result.nativeSessionId
    ? { id: result.nativeSessionId, resumed: result.nativeSessionId === resumeSessionId }
    : undefined;
  if (result.status !== 'completed' || result.exitCode !== 0) {
    const rawOutput = lastOutput || result.output;
    const reason = withActivity || bot.agent === 'dsh' ? classifiedFailure(rawOutput) : failureReason(rawOutput);
    const headline = `${bot.agent} ${failureHeadline(result.status, rawOutput)} (exit=${result.exitCode})`;
    const error = reason ? `${headline}。原因：${reason}` : headline;
    if (withActivity) {
      // Similar user-facing labels must not group distinct causes in the circuit breaker.
      const code = rawOutput.match(/\b(?:ECONNRESET|ENOTFOUND|ETIMEDOUT|ECONNREFUSED)\b/i)?.[0].toUpperCase();
      const failureKey = createHash('sha256').update(code ?? failureReason(rawOutput)).digest('hex');
      const uncertain = result.outcomeUnknown || result.status === 'timeout' || result.exitCode === null ||
        /ECONNRESET|ETIMEDOUT|stream disconnected|connection (?:lost|closed)|broken pipe/i.test(rawOutput);
      return { ok: false, error, outcomeUnknown: uncertain, failureKey, nativeSession };
    }
    throw new InputError(error);
  }
  if (!result.output.trim()) return { ok: false, error: bot.agent + ' 没有返回可识别的回答', outcomeUnknown: true, ...(withActivity ? { nativeSession } : {}) };
  return { ok: true, text: result.output, ...(withActivity && nativeSession ? { nativeSession } : {}) };
}

const reply = await main().catch((error) => ({
  ok: false,
  error: error instanceof InputError ? error.message : '适配器执行异常，请检查安装和权限守卫',
  ...(withActivity && cliStarted ? { outcomeUnknown: true } : {}),
}));
const terminal = activity ? { ...reply, telemetry: { ...activity.finish(), promptBytes, estimatedPromptTokens } } : reply;
const frame = terminalFrame(terminal, trace, direct);
process.stdout.write(frame + '\n', (err) => {
  // A one-shot worker has no next request to reuse idle provider sockets.
  if (disposedLightRequest) process.exit(err ? 1 : 0);
});
