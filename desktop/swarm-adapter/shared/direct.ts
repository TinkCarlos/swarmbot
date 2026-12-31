import { readFileSync, realpathSync, statSync } from 'node:fs';
import { userInfo } from 'node:os';
import { dirname, join, sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import { normalizeUsage, type Usage } from '../activity.ts';
import type { IProvider } from '../../packages/desktop/src/common/config/storage';
import type { parseRequest } from '../policy.ts';
import { isRecord, resolveBinaryPath, splitSharedPrefix } from '../adapters/interface.ts';

export class DirectModelError extends Error {
  constructor(message: string, readonly outcomeUnknown = false) {
    super(message);
  }
}
type Request = Extract<ReturnType<typeof parseRequest>, { transport: 'direct' }>;

export function completeUsage(usage: Usage | undefined): usage is Usage {
  return (
    !!usage &&
    !usage.partial &&
    usage.totalTokens > 0 &&
    usage.inputTokens !== undefined &&
    usage.outputTokens !== undefined &&
    usage.inputTokens + usage.outputTokens === usage.totalTokens
  );
}

async function readJson(response: Response, inspectError = false): Promise<unknown> {
  if (!response.ok && !inspectError) {
    await response.body?.cancel();
    throw new DirectModelError('模型服务返回 HTTP ' + response.status);
  }
  if (!response.body) throw new DirectModelError('模型服务未返回内容', inspectError);
  const chunks: Uint8Array[] = [];
  let size = 0;
  await response.body.pipeTo(
    new WritableStream<Uint8Array>({
      write(chunk) {
        size += chunk.byteLength;
        if (size > 4 * 1024 * 1024) throw new DirectModelError('模型响应超过 4 MiB', inspectError);
        chunks.push(chunk);
      },
    })
  );
  return JSON.parse(Buffer.concat(chunks).toString('utf8'));
}

function responseText(data: unknown): string {
  if (!isRecord(data)) return '';
  const choice = Array.isArray(data.choices) && data.choices[0];
  if (isRecord(choice) && isRecord(choice.message) && typeof choice.message.content === 'string') {
    return choice.message.content;
  }
  const candidate = Array.isArray(data.candidates) && data.candidates[0];
  const blocks: unknown =
    isRecord(candidate) && isRecord(candidate.content)
      ? candidate.content.parts
      : Array.isArray(data.output)
        ? data.output.flatMap((item: unknown) => (isRecord(item) && item.type === 'message' ? item.content : []))
        : data.content;
  if (!Array.isArray(blocks)) return '';
  return blocks
    .filter(isRecord)
    .filter((b) => !b.thought && (!b.type || b.type === 'text' || b.type === 'output_text'))
    .map((b) => (typeof b.text === 'string' ? b.text : ''))
    .join('\n');
}

function terminalStatus(data: unknown): boolean | undefined {
  if (!isRecord(data)) return;
  if (Array.isArray(data.choices)) return data.choices[0]?.finish_reason === 'stop';
  if (Array.isArray(data.candidates)) return data.candidates[0]?.finishReason === 'STOP';
  if (data.status !== undefined || data.stop_reason !== undefined)
    return data.status === 'completed' || data.stop_reason === 'end_turn';
}

/** Read the desktop provider at execution time. A Bot never supplies a host, key or headers. */
export async function completeDirect(
  req: Request,
  port: number,
  stop: AbortSignal,
  report?: (usage: Usage) => void,
  trace?: Pick<import('../trace.ts').Trace, 'request' | 'response' | 'incomplete'>
) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new DirectModelError('本机模型服务未就绪');
  const signal = AbortSignal.any([stop, AbortSignal.timeout(req.timeoutMs || 120_000)]);
  const raw = await readJson(await fetch('http://127.0.0.1:' + port + '/api/providers', { signal, redirect: 'error' }));
  const list = isRecord(raw) ? raw.data : raw;
  const provider: IProvider | undefined = Array.isArray(list)
    ? list.find((p) => isRecord(p) && p.id === req.providerId)
    : undefined;
  const { model, task, system } = req;
  if (
    !provider ||
    provider.enabled === false ||
    !Array.isArray(provider.models) ||
    !provider.models.includes(model) ||
    provider.model_enabled?.[model] === false
  ) {
    throw new DirectModelError('直连模型不存在或已停用，请重新选择供应商和模型');
  }
  const key = provider.api_key
    ?.split(/[,\r\n]+/)
    .map((k) => k.trim())
    .find(Boolean);
  if (!key || /\*{3,}/.test(key)) throw new DirectModelError('供应商未提供可用的 API Key');
  const url = new URL(provider.base_url);
  const loopback = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (
    url.username ||
    url.password ||
    url.hash ||
    (url.protocol !== 'https:' && !(loopback && url.protocol === 'http:'))
  ) {
    throw new DirectModelError('直连仅允许 HTTPS 或本机服务地址');
  }
  const platform = provider.platform === 'new-api' ? provider.model_protocols?.[model] || 'openai' : provider.platform;
  const { sharedPrefix, dynamicSuffix } = splitSharedPrefix(task);
  const cleanSystem = system?.trim() || '';
  const suffixWithPersona =
    sharedPrefix && cleanSystem ? `[System Instructions]\n${cleanSystem}\n\n${dynamicSuffix}` : dynamicSuffix;
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  let path: string;
  let body: unknown;
  let fallbackBody: unknown;
  const root = url.pathname.replace(/\/+$/, '');
  if (platform === 'anthropic') {
    headers['x-api-key'] = key;
    headers['anthropic-version'] = '2023-06-01';
    path = root.replace(/\/v1$/, '') + '/v1/messages';
    fallbackBody = {
      model,
      ...(cleanSystem ? { system: cleanSystem } : {}),
      messages: [{ role: 'user', content: sharedPrefix ? `${sharedPrefix}\n\n${dynamicSuffix}` : task }],
      max_tokens: req.greeting ? 96 : 4096,
    };
    if (sharedPrefix) {
      // Place shared Epoch-aligned prefix in Block 1 with ephemeral cache_control BEFORE per-bot persona
      // so all Bots in the same group hit the exact same Prefix KV-Cache from token 0.
      body = {
        model,
        messages: [
          {
            role: 'user',
            content: [
              { type: 'text', text: sharedPrefix, cache_control: { type: 'ephemeral' } },
              { type: 'text', text: suffixWithPersona || ' ' },
            ],
          },
        ],
        max_tokens: req.greeting ? 96 : 4096,
      };
    } else if (cleanSystem) {
      body = {
        model,
        system: [{ type: 'text', text: cleanSystem, cache_control: { type: 'ephemeral' } }],
        messages: [{ role: 'user', content: task }],
        max_tokens: req.greeting ? 96 : 4096,
      };
    } else {
      body = fallbackBody;
      fallbackBody = undefined;
    }
  } else if (platform === 'gemini') {
    headers['x-goog-api-key'] = key;
    path =
      root.replace(/\/v1(?:beta)?$/, '') +
      '/v1beta/models/' +
      encodeURIComponent(model.replace(/^models\//, '')) +
      ':generateContent';
    body = sharedPrefix
      ? {
          contents: [
            {
              role: 'user',
              parts: [{ text: sharedPrefix }, { text: suffixWithPersona || ' ' }],
            },
          ],
        }
      : {
          contents: [{ role: 'user', parts: [{ text: task }] }],
          ...(cleanSystem && { systemInstruction: { parts: [{ text: cleanSystem }] } }),
        };
  } else if (['custom', 'openai', 'openai-compatible'].includes(platform)) {
    headers.Authorization = 'Bearer ' + key;
    const responses = provider.model_settings?.[model]?.openai_api_mode === 'responses';
    const prefix = provider.platform === 'new-api' ? root.replace(/\/v1$/, '') + '/v1' : root;
    path = prefix + (responses ? '/responses' : '/chat/completions');
    const messages = sharedPrefix
      ? [
          { role: 'user', content: sharedPrefix },
          ...(cleanSystem ? [{ role: 'system', content: cleanSystem }] : []),
          { role: 'user', content: dynamicSuffix || ' ' },
        ]
      : [
          ...(cleanSystem ? [{ role: 'system', content: cleanSystem }] : []),
          { role: 'user', content: task },
        ];
    body = responses ? { model, input: messages } : { model, messages, stream: false };
  } else {
    throw new DirectModelError('该模型协议暂不支持直连');
  }
  if (req.greeting && isRecord(body)) {
    if (platform === 'gemini') body.generationConfig = { maxOutputTokens: 96 };
    else if (platform !== 'anthropic') {
      if (Array.isArray(body.input)) body.max_output_tokens = 96;
      else body.max_completion_tokens = 96;
    }
  }
  if (!provider.is_full_url) url.pathname = path;
  trace?.request();
  let reply = await fetch(url, { method: 'POST', signal, redirect: 'error', headers, body: JSON.stringify(body) });
  async function readModel(response: Response) {
    let data: unknown;
    try {
      data = await readJson(response, true);
    } catch (err) {
      if (response.ok || (!(err instanceof SyntaxError) && response.body)) throw err;
      // Older gateways return empty or non-JSON HTTP 400 responses.
    }
    const usage = isRecord(data)
      ? normalizeUsage(data.usage ?? data.usageMetadata, platform === 'anthropic' ? 'claude' : 'codex')
      : undefined;
    if (trace) {
      const status = terminalStatus(data);
      if (status === undefined) trace.incomplete();
      trace.response(usage, !response.ok || status === false || !responseText(data).trim() ||
        (req.lightweight === true && (!isRecord(data) || (data.model !== model && data.modelVersion !== model))));
    }
    if (usage) report?.(usage);
    return { data, usage };
  }
  let result = await readModel(reply);
  if (!req.lightweight && reply.status === 400 && fallbackBody !== undefined && !result.usage) {
    trace?.request();
    reply = await fetch(url, {
      method: 'POST',
      signal,
      redirect: 'error',
      headers,
      body: JSON.stringify(fallbackBody),
    });
    result = await readModel(reply);
  }
  if (!reply.ok) throw new DirectModelError('模型服务返回 HTTP ' + reply.status);
  if (req.requireUsage && result.usage?.totalTokens === undefined) {
    throw new DirectModelError('供应商未返回用量，无法核对 Token 预算', true);
  }
  if (req.lightweight && !completeUsage(result.usage)) {
    throw new DirectModelError('供应商未返回完整用量', true);
  }
  if (req.lightweight) {
    const data = result.data;
    if (!isRecord(data) || (data.model !== model && data.modelVersion !== model)) {
      throw new DirectModelError('直连模型身份无法确认', true);
    }
    if (!terminalStatus(data)) throw new DirectModelError('直连回复截断或没有正常结束', true);
  }
  const text = responseText(result.data).trim();
  const tokensUsed = result.usage?.totalTokens;
  if (!text) throw new DirectModelError('模型没有返回可识别的文本', true);
  return { text, tokensUsed };
}

// Pi is an optional, user-installed engine. Never import from project node_modules,
// the Bot's custom command, or a path supplied in a message.
function piSdkEntry() {
  const binary = resolveBinaryPath(['pi']);
  if (!binary) throw new DirectModelError('未找到 Pi 安装');
  const cli = realpathSync(binary);
  const suffix = '/lib/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js';
  const home = userInfo().homedir;
  const prefix = cli.slice(0, -suffix.length);
  const system = ['/usr/local', '/opt/homebrew', '/usr'].includes(prefix);
  const managed =
    home &&
    ['.local/share/fnm/node-versions', '.nvm/versions/node', '.volta/tools/image/node'].some((dir) =>
      prefix.startsWith(join(home, dir) + sep)
    );
  if (!cli.endsWith(suffix) || !(system || managed)) throw new DirectModelError('不支持此 Pi 安装位置');
  const root = dirname(dirname(dirname(cli)));
  // Import the model runtime alone; loading Pi's TUI and agent entry on each
  // short answer adds startup cost and brings in unrelated interactive code.
  const entry = join(root, 'dist/core/model-runtime.js');
  if (realpathSync(entry) !== entry) throw new DirectModelError('Pi 运行库路径异常');
  for (let p = entry; p !== dirname(p); p = dirname(p)) {
    const st = statSync(p);
    if ((st.uid !== 0 && st.uid !== process.getuid?.()) || st.mode & 0o022) {
      throw new DirectModelError('Pi 运行库权限异常');
    }
    if (p === prefix) break;
  }
  const pkg: unknown = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
  if (!isRecord(pkg) || pkg.name !== '@earendil-works/pi-coding-agent' || !String(pkg.version).startsWith('1.')) {
    throw new DirectModelError('Pi 运行库版本不受支持');
  }
  return pathToFileURL(entry).href;
}

type PiRuntime = {
  getModel(provider: string, model: string): unknown;
  completeSimple(model: unknown, context: unknown, options: unknown): Promise<unknown>;
  dispose(): Promise<void>;
};

/** Invoke the member's own Pi model with no coding agent, extensions, session or tools. */
export async function completePiLight(
  req: Extract<ReturnType<typeof parseRequest>, { transport: 'cli' }>,
  stop: AbortSignal,
  report: (usage: Usage | undefined) => void,
  onRequest: () => void
) {
  const { bot, task, lightRequest } = req;
  const [provider, ...parts] = (bot.model ?? '').split('/');
  const id = parts.join('/');
  if (
    !lightRequest ||
    bot.agent !== 'pi' ||
    !provider ||
    !id ||
    bot.permissionMode !== 'chat' ||
    req.mcpBridge ||
    req.resumeSessionId
  )
    throw new DirectModelError('轻量请求授权无效');
  const signal = AbortSignal.any([stop, AbortSignal.timeout(bot.timeoutMs || 120_000)]);
  const started = performance.now();
  let runtime: PiRuntime;
  try {
    const sdk: { ModelRuntime: { create(options: unknown): Promise<PiRuntime> } } = await import(piSdkEntry());
    runtime = await sdk.ModelRuntime.create({
      modelsPath: null,
      allowModelNetwork: false,
      refreshOnCreate: false,
      signal,
    });
  } catch (error) {
    if (error instanceof DirectModelError) throw error;
    throw new DirectModelError('本机 Pi SDK 不可用，请检查安装或选择原生模式');
  }
  try {
    const model = runtime.getModel(provider, id);
    if (!isRecord(model) || model.id !== id || model.provider !== provider) {
      throw new DirectModelError('Pi 内置目录没有指定的供应商或模型');
    }
    const ready = performance.now();
    onRequest();
    const answer = await runtime.completeSimple(
      model,
      {
        systemPrompt: bot.systemPrompt ?? '',
        messages: [{ role: 'user', content: task, timestamp: Date.now() }],
        tools: [],
      },
      {
        signal,
        maxRetries: 0,
        // One-shot requests have no continuation. Avoid a WebSocket handshake,
        // fallback request and socket shutdown in the short-lived worker.
        ...(provider === 'openai-codex' ? { transport: 'sse', cacheRetention: 'none' } : {}),
        reasoning: bot.reasoningEffort,
        maxTokens: lightRequest === 'greeting' ? 96 : lightRequest === 'answer' ? 2048 : 4096,
      }
    );
    const finished = performance.now();
    if (!isRecord(answer)) throw new DirectModelError('轻量模型缺少终态', true);
    const usage = normalizeUsage(answer.usage, 'pi');
    report(usage);
    if (
      completeUsage(usage) &&
      answer.provider === provider &&
      answer.model === id &&
      answer.stopReason === 'length'
    ) {
      throw new DirectModelError('轻量回复超出输出长度上限', false);
    }
    if (
      !completeUsage(usage) ||
      answer.provider !== provider ||
      answer.model !== id ||
      answer.stopReason !== 'stop' ||
      !Array.isArray(answer.content) ||
      !answer.content.every((b: unknown) => isRecord(b) && (b.type === 'thinking' || b.type === 'text'))
    ) {
      throw new DirectModelError('轻量模型终态、身份或用量未确认', true);
    }
    const text = answer.content
      .filter((b) => b.type === 'text' && typeof b.text === 'string')
      .map((b) => b.text)
      .join('\n')
      .trim();
    if (!text || Buffer.byteLength(text) > 48 * 1024) throw new DirectModelError('轻量回复为空或过长');
    return {
      text,
      tokensUsed: usage.totalTokens,
      sdkSetupMs: Math.round(ready - started),
      providerCallMs: Math.round(finished - ready),
    };
  } finally {
    await runtime.dispose();
  }
}
