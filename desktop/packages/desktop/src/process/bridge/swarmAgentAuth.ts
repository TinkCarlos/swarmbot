import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { promisify, stripVTControlCharacters } from 'node:util';

const execFileAsync = promisify(execFile);

export const LOCAL_AGENTS = ['pi', 'claude', 'codex', 'cursor', 'opencode', 'antigravity', 'dsh'] as const;
export type LocalAgent = (typeof LOCAL_AGENTS)[number];

export interface AgentHealthResult {
  agent: LocalAgent;
  installed: boolean;
  authenticated: boolean;
  binaryPath?: string;
  version?: string;
  authDetail?: string;
}

export interface PiProviderAuthItem {
  id: string;
  name: string;
  authType: 'oauth' | 'api_key';
  configured: boolean;
  source?: string;
}

export interface AgentAuthStatus {
  agent: LocalAgent;
  installed: boolean;
  authenticated: boolean;
  version?: string;
  authDetail?: string;
  binaryPath?: string;
  supportsApiKey: boolean;
  supportsBrowserLogin: boolean;
  supportsLogout: boolean;
  providers?: PiProviderAuthItem[];
  loginHint?: string;
}

export type AgentAuthAction =
  | { action: 'status' }
  | { action: 'saveApiKey'; provider?: string; apiKey: string }
  | { action: 'logout'; provider?: string }
  | { action: 'startBrowserLogin'; loginId: string }
  | { action: 'cancelBrowserLogin'; loginId: string };

export type AgentAuthActionResult =
  | {
      ok: true;
      status: AgentAuthStatus;
      message?: string;
      loginUrl?: string;
      deviceCode?: string;
      loginRunning?: boolean;
    }
  | { ok: false; error: string };

export type AgentInfoCommand = 'status' | 'usage' | 'changelog';
export type AgentInfoResult = { ok: true; title: string; content: string } | { ok: false; error: string };

const PROVIDER_ID_RE = /^[a-z0-9][a-z0-9._-]{0,63}$/;
const PI_KNOWN_PROVIDERS: ReadonlyArray<{ id: string; name: string; authType: 'oauth' | 'api_key' }> = [
  { id: 'anthropic', name: 'Anthropic', authType: 'api_key' },
  { id: 'openai', name: 'OpenAI', authType: 'api_key' },
  { id: 'openrouter', name: 'OpenRouter', authType: 'api_key' },
  { id: 'google', name: 'Google Gemini API', authType: 'api_key' },
  { id: 'deepseek', name: 'DeepSeek', authType: 'api_key' },
  { id: 'xai', name: 'xAI', authType: 'api_key' },
  { id: 'cursor', name: 'Cursor', authType: 'api_key' },
  { id: 'kimi', name: 'Kimi For Coding', authType: 'api_key' },
  { id: 'openai-codex', name: 'OpenAI Codex (OAuth)', authType: 'oauth' },
  { id: 'github-copilot', name: 'GitHub Copilot (OAuth)', authType: 'oauth' },
  { id: 'gemini-app', name: 'Google Gemini App (OAuth)', authType: 'oauth' },
  { id: 'google-ai-ultra', name: 'Google AI Ultra (OAuth)', authType: 'oauth' },
];

const CLI_LOGOUT_ARGS: Record<Exclude<LocalAgent, 'pi' | 'dsh'>, readonly string[]> = {
  claude: ['auth', 'logout'],
  codex: ['logout'],
  opencode: ['auth', 'logout'],
  antigravity: ['logout'],
  cursor: ['logout'],
};

const CLI_BROWSER_LOGIN_ARGS: Record<Exclude<LocalAgent, 'pi' | 'dsh'>, readonly string[]> = {
  claude: ['auth', 'login'],
  codex: ['login'],
  opencode: ['auth', 'login'],
  antigravity: ['login'],
  cursor: ['login'],
};

const CLI_INFO_ARGS: Partial<Record<LocalAgent, Partial<Record<AgentInfoCommand, readonly string[]>>>> = {
  claude: { status: ['auth', 'status'] },
  codex: { status: ['login', 'status'] },
  opencode: { status: ['auth', 'list'] },
  cursor: { status: ['status'] },
  antigravity: { status: ['usage'], usage: ['usage'], changelog: ['changelog'] },
};

const activeLoginProcs = new Map<LocalAgent, { child: ChildProcess; timer: ReturnType<typeof setTimeout>; loginId: string }>();

export function isLocalAgent(value: unknown): value is LocalAgent {
  return typeof value === 'string' && (LOCAL_AGENTS as readonly string[]).includes(value);
}

export function stripAnsiText(raw: string): string {
  return stripVTControlCharacters(raw);
}

function hasControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

function resolvePiAgentDir(home = homedir(), env: NodeJS.ProcessEnv = process.env): string {
  const override = env.PI_CODING_AGENT_DIR?.trim();
  if (override && path.isAbsolute(override)) return override;
  return path.join(home, '.pi', 'agent');
}

function assertNotSymlink(targetPath: string): void {
  if (!existsSync(targetPath)) return;
  const st = lstatSync(targetPath);
  if (st.isSymbolicLink()) {
    throw new Error(`拒绝访问符号链接路径：${path.basename(targetPath)}`);
  }
}

function readJsonRegularFile(filePath: string): Record<string, unknown> {
  if (!existsSync(filePath)) return {};
  const st = lstatSync(filePath);
  if (st.isSymbolicLink() || !st.isFile()) {
    throw new Error(`目标文件无效或为符号链接：${path.basename(filePath)}`);
  }
  const raw = readFileSync(filePath, 'utf8').trim();
  if (!raw) return {};
  const parsed = JSON.parse(raw) as unknown;
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error(`${path.basename(filePath)} 格式无效`);
  }
  return parsed as Record<string, unknown>;
}

/** Reads Pi provider configuration status without ever returning raw secrets. */
export function readPiAuthProviders(home = homedir(), env: NodeJS.ProcessEnv = process.env): PiProviderAuthItem[] {
  const dir = resolvePiAgentDir(home, env);
  const authPath = path.join(dir, 'auth.json');
  const modelsStorePath = path.join(dir, 'models-store.json');

  let stored: Record<string, unknown> = {};
  try {
    stored = readJsonRegularFile(authPath);
  } catch {
    stored = {};
  }

  let storeKeys: string[] = [];
  try {
    storeKeys = Object.keys(readJsonRegularFile(modelsStorePath));
  } catch {
    storeKeys = [];
  }

  const byId = new Map<string, PiProviderAuthItem>();
  for (const item of PI_KNOWN_PROVIDERS) {
    byId.set(item.id, {
      id: item.id,
      name: item.name,
      authType: item.authType,
      configured: false,
    });
  }

  for (const key of storeKeys) {
    if (!PROVIDER_ID_RE.test(key) || byId.has(key)) continue;
    byId.set(key, { id: key, name: key, authType: 'api_key', configured: false });
  }

  for (const [key, val] of Object.entries(stored)) {
    if (!PROVIDER_ID_RE.test(key) || !val || typeof val !== 'object') continue;
    const rec = val as Record<string, unknown>;
    const authType: 'oauth' | 'api_key' = rec.type === 'oauth' ? 'oauth' : 'api_key';
    const existing = byId.get(key);
    byId.set(key, {
      id: key,
      name: existing?.name ?? key,
      authType,
      configured: true,
      source: authType === 'oauth' ? 'OAuth' : 'API Key',
    });
  }

  return [...byId.values()].sort((a, b) => {
    if (a.configured !== b.configured) return a.configured ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
}

function atomicWritePiAuthJson(authPath: string, data: Record<string, unknown>): void {
  const dir = path.dirname(authPath);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  assertNotSymlink(dir);
  assertNotSymlink(authPath);
  const tmpPath = `${authPath}.tmp.${process.pid}.${randomBytes(6).toString('hex')}`;
  writeFileSync(tmpPath, JSON.stringify(data, null, 2) + '\n', { encoding: 'utf8', mode: 0o600 });
  try {
    renameSync(tmpPath, authPath);
  } catch (err) {
    try {
      unlinkSync(tmpPath);
    } catch {
      // ignore cleanup error
    }
    throw err;
  }
}

export function savePiApiKey(
  provider: string,
  apiKey: string,
  home = homedir(),
  env: NodeJS.ProcessEnv = process.env
): void {
  const normalized = provider.trim().toLowerCase();
  if (!PROVIDER_ID_RE.test(normalized)) {
    throw new Error('Provider 标识格式无效，仅允许小写字母、数字及 . _ -');
  }
  const trimmedKey = apiKey.trim();
  if (!trimmedKey || trimmedKey.length > 4096 || hasControl(trimmedKey)) {
    throw new Error('API Key 不能为空且不能包含换行或控制字符');
  }
  const authPath = path.join(resolvePiAgentDir(home, env), 'auth.json');
  const current = readJsonRegularFile(authPath);
  const existing = current[normalized];
  if (
    PI_KNOWN_PROVIDERS.some((p) => p.id === normalized && p.authType === 'oauth') ||
    (Object.hasOwn(current, normalized) &&
      (!existing || typeof existing !== 'object' || !('type' in existing) || existing.type !== 'api_key'))
  ) {
    throw new Error('此服务商已有非 API Key 凭据或仅支持 OAuth，不能覆盖。');
  }
  current[normalized] = { type: 'api_key', key: trimmedKey };
  atomicWritePiAuthJson(authPath, current);
}

export function removePiAuthProvider(
  provider: string,
  home = homedir(),
  env: NodeJS.ProcessEnv = process.env
): boolean {
  const normalized = provider.trim().toLowerCase();
  if (!PROVIDER_ID_RE.test(normalized)) {
    throw new Error('Provider 标识格式无效');
  }
  const authPath = path.join(resolvePiAgentDir(home, env), 'auth.json');
  const current = readJsonRegularFile(authPath);
  if (!Object.prototype.hasOwnProperty.call(current, normalized)) {
    return false;
  }
  delete current[normalized];
  atomicWritePiAuthJson(authPath, current);
  return true;
}

export function buildAgentAuthStatus(
  health: AgentHealthResult,
  home = homedir(),
  env: NodeJS.ProcessEnv = process.env
): AgentAuthStatus {
  const agent = health.agent;
  if (agent === 'dsh') {
    return {
      ...health,
      supportsApiKey: false,
      supportsBrowserLogin: false,
      supportsLogout: false,
      loginHint: env.SWARM_DSH_CREDENTIALS === 'launch' || env.DEEPSEEK_API_KEY?.trim()
        ? '当前只使用启动时的 DEEPSEEK_API_KEY。检测不发信。'
        : '由官方 DSH 读取本机保存的 API Key。检测不发信。',
    };
  }
  if (agent === 'pi') {
    return {
      agent,
      installed: health.installed,
      authenticated: health.authenticated,
      version: health.version,
      authDetail: health.authDetail,
      binaryPath: health.binaryPath,
      supportsApiKey: true,
      supportsBrowserLogin: false,
      supportsLogout: true,
      providers: readPiAuthProviders(home, env),
      loginHint: '选择或输入 Provider 即可在应用内保存 API Key 或退出登录；OAuth 订阅可在本机授权后刷新状态。',
    };
  }
  return {
    agent,
    installed: health.installed,
    authenticated: health.authenticated,
    version: health.version,
    authDetail: health.authDetail,
    binaryPath: health.binaryPath,
    supportsApiKey: agent === 'codex',
    supportsBrowserLogin: true,
    supportsLogout: true,
    loginHint:
      agent === 'codex'
        ? '支持浏览器登录（codex login）或直接通过标准输入保存 OpenAI API Key。'
        : `点击「浏览器登录」将调用官方 ${agent} 登录流程并自动检测状态。`,
  };
}

export async function runCodexApiKeyLogin(
  binaryPath: string,
  apiKey: string,
  env: NodeJS.ProcessEnv
): Promise<void> {
  const trimmed = apiKey.trim();
  if (!trimmed || trimmed.length > 4096 || hasControl(trimmed)) {
    throw new Error('API Key 无效');
  }
  await new Promise<void>((resolve, reject) => {
    const child = spawn(binaryPath, ['login', '--with-api-key'], {
      stdio: ['pipe', 'pipe', 'pipe'],
      env,
    });
    let stderr = '';
    const timer = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error('Codex 登录超时'));
    }, 15_000);
    child.stderr.on('data', (chunk) => {
      stderr = (stderr + chunk.toString('utf8')).slice(-600);
    });
    child.on('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.once('close', (code) => {
      clearTimeout(timer);
      if (code === 0) resolve();
      else reject(new Error(stripAnsiText(stderr).trim() || `Codex 登录退出码 ${code}`));
    });
    child.stdin.end(trimmed + '\n');
  });
}

export async function runCliLogout(
  agent: Exclude<LocalAgent, 'pi' | 'dsh'>,
  binaryPath: string,
  env: NodeJS.ProcessEnv
): Promise<string> {
  const args = CLI_LOGOUT_ARGS[agent];
  const { stdout, stderr } = await execFileAsync(binaryPath, [...args], {
    env,
    timeout: 15_000,
    maxBuffer: 256 * 1024,
  });
  return stripAnsiText(`${stdout}\n${stderr}`).trim();
}

export function cancelActiveBrowserLogin(agent?: LocalAgent, loginId?: string): void {
  const targets = agent ? [agent] : [...activeLoginProcs.keys()];
  for (const key of targets) {
    const entry = activeLoginProcs.get(key);
    if (!entry || (agent && entry.loginId !== loginId)) continue;
    clearTimeout(entry.timer);
    activeLoginProcs.delete(key);
    try {
      entry.child.kill('SIGTERM');
    } catch {
      // already exited
    }
  }
}

export async function startCliBrowserLogin(
  agent: Exclude<LocalAgent, 'pi' | 'dsh'>,
  binaryPath: string,
  env: NodeJS.ProcessEnv,
  loginId: string
): Promise<{ loginUrl?: string; deviceCode?: string; loginRunning: boolean; message: string }> {
  if (activeLoginProcs.has(agent)) throw new Error('此工具已有登录流程，请先完成或取消。');
  const args = CLI_BROWSER_LOGIN_ARGS[agent];
  const child = spawn(binaryPath, [...args], {
    stdio: ['ignore', 'pipe', 'pipe'],
    env,
  });

  const killTimer = setTimeout(() => {
    if (activeLoginProcs.get(agent)?.child === child) cancelActiveBrowserLogin(agent, loginId);
  }, 120_000);
  killTimer.unref?.();
  activeLoginProcs.set(agent, { child, timer: killTimer, loginId });

  return await new Promise((resolve) => {
    let buffer = '';
    let settled = false;

    const extract = () => {
      const clean = stripAnsiText(buffer);
      const urlMatch = /https:\/\/[^\s"'<>)\]]+/i.exec(clean);
      const codeMatch = /\b([A-Z0-9]{4}-[A-Z0-9]{4,5})\b/.exec(clean);
      return {
        loginUrl: urlMatch?.[0],
        deviceCode: codeMatch?.[1],
        clean: clean.trim(),
      };
    };

    const finish = (running: boolean, fallbackMsg: string) => {
      if (settled) return;
      settled = true;
      clearTimeout(sniffTimer);
      const { loginUrl, deviceCode, clean } = extract();
      resolve({
        loginUrl,
        deviceCode,
        loginRunning: running,
        message: clean.slice(-400) || fallbackMsg,
      });
    };

    const onChunk = (chunk: Buffer) => {
      buffer = (buffer + chunk.toString('utf8')).slice(-4096);
      const { loginUrl } = extract();
      if (loginUrl) {
        finish(true, '已启动浏览器授权，请在浏览器中完成登录。');
      }
    };

    child.stdout.on('data', onChunk);
    child.stderr.on('data', onChunk);
    child.once('error', (err) => {
      if (activeLoginProcs.get(agent)?.child === child) cancelActiveBrowserLogin(agent, loginId);
      finish(false, err.message || '无法启动登录进程');
    });
    child.once('close', (code) => {
      if (activeLoginProcs.get(agent)?.child === child) {
        clearTimeout(killTimer);
        activeLoginProcs.delete(agent);
      }
      finish(false, code === 0 ? '登录流程已完成，正在刷新状态。' : `登录进程退出 (${code ?? 'unknown'})`);
    });

    const sniffTimer = setTimeout(() => {
      finish(true, '已启动登录流程，如浏览器已打开请完成授权后点击刷新状态。');
    }, 3_500);
  });
}

type CodexWindow = { usedPercent?: number; windowDurationMins?: number; resetsAt?: number };
type CodexLimit = { limitId?: string; normalModelSlug?: string; primary?: CodexWindow; secondary?: CodexWindow };

function codexUsage(result: { rateLimits?: CodexLimit; rateLimitsByLimitId?: Record<string, CodexLimit> }): string {
  const limits = new Map<string, CodexLimit>();
  if (result.rateLimits) limits.set('Codex', result.rateLimits);
  for (const limit of Object.values(result.rateLimitsByLimitId ?? {})) {
    if (limit.normalModelSlug) limits.set(limit.normalModelSlug, limit);
    else if (limit.limitId === 'codex') limits.set('Codex', limit);
  }
  const lines: string[] = [];
  for (const [name, limit] of limits) {
    if (/[\t\r\n]/.test(name)) continue;
    for (const slot of [limit.primary, limit.secondary]) {
      const duration = slot?.windowDurationMins;
      const pct = slot?.usedPercent;
      if (
        (duration !== 300 && duration !== 10080) ||
        typeof pct !== 'number' ||
        !Number.isFinite(pct) ||
        pct < 0 ||
        pct > 100
      )
        continue;
      const reset = new Date((slot?.resetsAt ?? 0) * 1000);
      lines.push(
        [
          name,
          duration === 300 ? '5h used' : '7d used',
          pct + '%',
          reset.getTime() > 0 ? reset.toISOString() : '',
        ].join('\t')
      );
    }
  }
  return lines.join('\n');
}

// A fresh stdio connection reads the current account. Never send a login or start a thread.
async function readCodexUsage(binaryPath: string, env: NodeJS.ProcessEnv): Promise<AgentInfoResult> {
  const child = spawn(binaryPath, ['app-server'], { env, cwd: homedir(), stdio: ['pipe', 'pipe', 'ignore'] });
  const failed: AgentInfoResult = { ok: false, error: 'Codex 未返回可用的额度窗口' };
  return new Promise<AgentInfoResult>((resolve) => {
    let pending = true;
    const finish = (value: AgentInfoResult) => {
      if (!pending) return;
      pending = false;
      clearTimeout(timer);
      child.stdin.destroy();
      if (child.exitCode === null) child.kill();
      resolve(value);
    };
    const timer = setTimeout(() => finish(failed), 12_000);
    child.once('error', () => finish(failed));
    child.once('close', () => finish(failed));
    child.stdin.once('error', () => finish(failed));
    child.stdout.once('error', () => finish(failed));
    let buffer = '';
    let received = 0;
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk: string) => {
      received += chunk.length;
      if (received > 256 * 1024) return finish(failed);
      buffer += chunk;
      while (buffer.includes('\n')) {
        if (!pending) return;
        const end = buffer.indexOf('\n');
        const line = buffer.slice(0, end);
        buffer = buffer.slice(end + 1);
        try {
          const packet = JSON.parse(line);
          if (packet.method || packet.id == null) continue;
          if (!packet.result) return finish(failed);
          if (packet.id === 1) {
            child.stdin.write('{"method":"initialized"}\n{"id":2,"method":"account/rateLimits/read","params":null}\n');
          } else if (packet.id === 2) {
            const content = codexUsage(packet.result);
            finish(content ? { ok: true, title: 'Codex · /usage', content } : failed);
          }
        } catch {
          return finish(failed);
        }
      }
    });
    child.stdin.write('{"method":"initialize","id":1,"params":{"clientInfo":{"name":"swarmbot","version":"0.8.0"}}}\n');
  });
}

export async function runAgentInfoCommand(
  agent: LocalAgent,
  command: AgentInfoCommand,
  binaryPath: string,
  env: NodeJS.ProcessEnv
): Promise<AgentInfoResult> {
  if (agent === 'codex' && command === 'usage') return readCodexUsage(binaryPath, env);
  const args = CLI_INFO_ARGS[agent]?.[command];
  if (!args) {
    return { ok: false, error: `${agent} 不支持直接查询 /${command}` };
  }
  try {
    const { stdout, stderr } = await execFileAsync(binaryPath, [...args], {
      env,
      timeout: 10_000,
      maxBuffer: 256 * 1024,
    });
    const text = stripAnsiText(stdout || stderr).trim();
    return {
      ok: true,
      title: `${agent} · /${command}`,
      content: text.slice(0, 32_768) || '命令执行成功，无输出内容。',
    };
  } catch (err) {
    const e = err as { stdout?: unknown; stderr?: unknown; message?: string };
    const combined = stripAnsiText(
      `${typeof e.stdout === 'string' ? e.stdout : ''}\n${typeof e.stderr === 'string' ? e.stderr : ''}`
    ).trim();
    return { ok: false, error: combined.slice(0, 1000) || e.message || `无法执行 /${command}` };
  }
}
