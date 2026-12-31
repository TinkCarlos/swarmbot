import { spawnSync } from 'node:child_process';
import {
  constants as fsConstants,
  closeSync,
  fstatSync,
  lstatSync,
  openSync,
  readdirSync,
  readSync,
  realpathSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { resolveBinaryPath, stripAnsi } from './adapters/interface.ts';
import type {
  AgentType,
  SlashCommandCatalog,
  SlashCommandDescriptor,
} from './shared/types.ts';

const MAX_COMMAND_FILE_BYTES = 64 * 1024;

const AGENT_BINARIES: Record<AgentType, { candidates: readonly string[]; fallbacks: readonly string[] }> = {
  pi: {
    candidates: ['pi'],
    fallbacks: ['/opt/homebrew/bin/pi', '/usr/local/bin/pi', path.join(os.homedir(), '.local/bin/pi')],
  },
  codex: {
    candidates: ['codex'],
    fallbacks: ['/opt/homebrew/bin/codex', '/usr/local/bin/codex', path.join(os.homedir(), '.local/bin/codex')],
  },
  claude: {
    candidates: ['claude'],
    fallbacks: [
      path.join(os.homedir(), '.local/bin/claude'),
      '/opt/homebrew/bin/claude',
      '/usr/local/bin/claude',
      path.join(os.homedir(), '.claude/local/claude'),
    ],
  },
  opencode: {
    candidates: ['opencode'],
    fallbacks: [
      path.join(os.homedir(), '.local/bin/opencode'),
      '/Applications/OpenCode.app/Contents/Resources/opencode-cli',
      '/opt/homebrew/bin/opencode',
      '/usr/local/bin/opencode',
    ],
  },
  cursor: {
    candidates: ['cursor-agent'],
    fallbacks: [
      path.join(os.homedir(), '.local/bin/cursor-agent'),
      '/opt/homebrew/bin/cursor-agent',
      '/usr/local/bin/cursor-agent',
    ],
  },
  antigravity: {
    candidates: ['agy'],
    fallbacks: [path.join(os.homedir(), '.local/bin/agy'), '/opt/homebrew/bin/agy', '/usr/local/bin/agy'],
  },
  dsh: { candidates: ['dsh'], fallbacks: [path.join(os.homedir(), '.local/bin/dsh')] },
  acp: {
    candidates: [],
    fallbacks: [],
  },
};

export interface DiscoverCommandsOptions {
  cwd?: string;
  homeDir?: string;
  env?: NodeJS.ProcessEnv;
  piPackageDir?: string;
  resolveBinary?: (agent: AgentType) => string | null;
  readCliHelp?: (binaryPath: string, args: readonly string[]) => string | null;
}

const CLI_HELP_SUBCOMMANDS: Record<
  Exclude<AgentType, 'pi' | 'acp' | 'dsh'>,
  readonly {
    args: readonly string[];
    map: Readonly<Record<string, { name: string; description: string; hint?: string }>>;
  }[]
> = {
  claude: [
    {
      args: ['auth', '--help'],
      map: {
        login: { name: 'login', description: '登录 Anthropic / Claude 账号' },
        logout: { name: 'logout', description: '退出当前 Claude 登录状态' },
        status: { name: 'status', description: '查看 Claude 认证与版本状态' },
      },
    },
    {
      args: ['--help'],
      map: {
        '--model': { name: 'model', description: '切换当前会话模型与模式', hint: '<model>' },
      },
    },
  ],
  codex: [
    {
      args: ['login', '--help'],
      map: {
        status: { name: 'status', description: '查看 Codex 登录与账号状态' },
        '--with-api-key': { name: 'login', description: '配置 Codex 登录（浏览器或 API Key）' },
      },
    },
    {
      args: ['--help'],
      map: {
        logout: { name: 'logout', description: '退出 Codex 登录状态' },
        '--model': { name: 'model', description: '切换当前会话模型与思考强度', hint: '<model>' },
      },
    },
  ],
  opencode: [
    {
      args: ['auth', '--help'],
      map: {
        login: { name: 'login', description: '连接或登录 OpenCode 服务集成' },
        logout: { name: 'logout', description: '退出已保存的 OpenCode 账号' },
        list: { name: 'status', description: '查看 OpenCode 已配置的集成与凭据' },
      },
    },
    {
      args: ['--help'],
      map: {
        models: { name: 'model', description: '选择 OpenCode 会话模型', hint: '<model>' },
      },
    },
  ],
  cursor: [
    {
      args: ['--help'],
      map: {
        login: { name: 'login', description: '登录 Cursor Agent 账号' },
        logout: { name: 'logout', description: '退出 Cursor Agent 登录' },
        status: { name: 'status', description: '查看 Cursor Agent 认证与状态' },
        '--model': { name: 'model', description: '切换 Cursor 会话模型与上下文档位', hint: '<model>' },
      },
    },
  ],
  antigravity: [
    {
      args: ['--help'],
      map: {
        login: { name: 'login', description: '登录 Antigravity 账号' },
        logout: { name: 'logout', description: '退出 Antigravity 并清除凭据' },
        models: { name: 'model', description: '切换 Antigravity 模型与思考强度', hint: '<model>' },
        usage: { name: 'usage', description: '查看 Antigravity 账号额度与用量' },
        changelog: { name: 'changelog', description: '查看 Antigravity 更新日志' },
      },
    },
  ],
};

function defaultReadCliHelp(binaryPath: string, args: readonly string[]): string | null {
  try {
    const res = spawnSync(binaryPath, [...args], {
      encoding: 'utf8',
      timeout: 3_000,
      maxBuffer: 256 * 1024,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const out = `${typeof res.stdout === 'string' ? res.stdout : ''}\n${typeof res.stderr === 'string' ? res.stderr : ''}`.trim();
    return out || null;
  } catch {
    return null;
  }
}

export function discoverCliHelpCommands(
  agent: Exclude<AgentType, 'pi' | 'acp' | 'dsh'>,
  binaryPath: string,
  readHelp: (bin: string, args: readonly string[]) => string | null = defaultReadCliHelp
): SlashCommandDescriptor[] {
  const specs = CLI_HELP_SUBCOMMANDS[agent];
  const out: SlashCommandDescriptor[] = [];
  for (const spec of specs) {
    const raw = readHelp(binaryPath, spec.args);
    if (!raw) continue;
    const cleaned = stripAnsi(raw);
    for (const [token, desc] of Object.entries(spec.map)) {
      const escaped = token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      const pattern = token.startsWith('--')
        ? new RegExp(`(?:^|[\\s,])${escaped}(?:[\\s,=]|$)`, 'm')
        : new RegExp(`^\\s{1,8}${escaped}(?:\\s|$)`, 'm');
      if (!pattern.test(cleaned)) continue;
      out.push({
        name: desc.name,
        description: desc.description,
        source: 'native',
        kind: 'execute',
        ...(desc.hint ? { hint: desc.hint } : {}),
      });
    }
  }
  return out;
}

function lstatSafe(targetPath: string) {
  try {
    return lstatSync(targetPath, { throwIfNoEntry: false });
  } catch {
    return undefined;
  }
}

/**
 * D-17 symlink-safe file reader: checks lstat and opens with O_NOFOLLOW so
 * personal symlinks (e.g. ego-browser, ponytail) are never traversed or read.
 */
export function readRegularFileNoFollow(filePath: string, maxBytes = MAX_COMMAND_FILE_BYTES): string | undefined {
  const st = lstatSafe(filePath);
  if (!st || st.isSymbolicLink() || !st.isFile()) return undefined;
  const noFollowFlag = fsConstants.O_NOFOLLOW ?? 0;
  let fd: number | undefined;
  try {
    fd = openSync(filePath, fsConstants.O_RDONLY | noFollowFlag);
    const fdStat = fstatSync(fd);
    if (!fdStat.isFile()) return undefined;
    const size = Math.min(fdStat.size, maxBytes);
    if (size <= 0) return '';
    const buf = Buffer.allocUnsafe(size);
    let offset = 0;
    while (offset < size) {
      const n = readSync(fd, buf, offset, size - offset, offset);
      if (n <= 0) break;
      offset += n;
    }
    return buf.subarray(0, offset).toString('utf8');
  } catch {
    return undefined;
  } finally {
    if (fd !== undefined) {
      try {
        closeSync(fd);
      } catch {
        // Ignore close errors on read-only fd.
      }
    }
  }
}

function unquoteYamlScalar(raw: string): string {
  const trimmed = raw.trim();
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) ||
    (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2)
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

function parseMarkdownFrontmatter(raw: string): {
  name?: string;
  description?: string;
  argumentHint?: string;
  body: string;
} {
  const normalized = raw.replace(/\r\n/g, '\n');
  if (!normalized.startsWith('---\n')) {
    return { body: normalized };
  }
  const endIdx = normalized.indexOf('\n---', 4);
  if (endIdx < 0) {
    return { body: normalized };
  }
  const header = normalized.slice(4, endIdx);
  const bodyStart = normalized.indexOf('\n', endIdx + 4);
  const body = bodyStart >= 0 ? normalized.slice(bodyStart + 1) : '';
  let name: string | undefined;
  let description: string | undefined;
  let argumentHint: string | undefined;

  for (const line of header.split('\n')) {
    const match = /^([a-zA-Z0-9_-]+)\s*:\s*(.*)$/.exec(line);
    if (!match) continue;
    const key = match[1].toLowerCase();
    const val = unquoteYamlScalar(match[2]);
    if (!val) continue;
    if (key === 'name') name = val;
    else if (key === 'description') description = val;
    else if (key === 'argument-hint' || key === 'argumenthint') argumentHint = val;
  }

  return { name, description, argumentHint, body };
}

function fallbackDescriptionFromBody(body: string, fallback: string): string {
  for (const rawLine of body.split('\n')) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#') || line.startsWith('```')) continue;
    return line.slice(0, 140);
  }
  return fallback;
}

export function scanSkillsDirectory(
  skillsDir: string,
  namePrefix = '',
): SlashCommandDescriptor[] {
  const rootStat = lstatSafe(skillsDir);
  if (!rootStat || rootStat.isSymbolicLink() || !rootStat.isDirectory()) return [];

  let entries;
  try {
    entries = readdirSync(skillsDir, { withFileTypes: true });
  } catch {
    return [];
  }

  const out: SlashCommandDescriptor[] = [];
  for (const entry of entries) {
    if (entry.isSymbolicLink()) continue;
    const entryDir = path.join(skillsDir, entry.name);
    const entryStat = lstatSafe(entryDir);
    if (!entryStat || entryStat.isSymbolicLink() || !entryStat.isDirectory()) continue;

    const skillFile = path.join(entryDir, 'SKILL.md');
    const content = readRegularFileNoFollow(skillFile);
    if (content === undefined) continue;

    const parsed = parseMarkdownFrontmatter(content);
    const rawName = (parsed.name || entry.name).trim();
    if (!rawName || /[\s/\\]/.test(rawName)) continue;
    const description =
      parsed.description || fallbackDescriptionFromBody(parsed.body, `Skill ${rawName}`);

    out.push({
      name: `${namePrefix}${rawName}`,
      description,
      source: 'skill',
      kind: 'insert',
      ...(parsed.argumentHint ? { hint: parsed.argumentHint } : {}),
    });
  }

  return out;
}

export function scanMarkdownCommandsDirectory(
  commandsDir: string,
  namePrefix = '',
  depth = 0,
): SlashCommandDescriptor[] {
  if (depth > 2) return [];
  const rootStat = lstatSafe(commandsDir);
  if (!rootStat || rootStat.isSymbolicLink() || !rootStat.isDirectory()) return [];

  let entries;
  try {
    entries = readdirSync(commandsDir, { withFileTypes: true });
  } catch {
    return [];
  }

  const out: SlashCommandDescriptor[] = [];
  for (const entry of entries) {
    if (entry.isSymbolicLink()) continue;
    const fullPath = path.join(commandsDir, entry.name);
    const st = lstatSafe(fullPath);
    if (!st || st.isSymbolicLink()) continue;

    if (st.isDirectory()) {
      const subPrefix = `${namePrefix}${entry.name}:`;
      out.push(...scanMarkdownCommandsDirectory(fullPath, subPrefix, depth + 1));
      continue;
    }

    if (!st.isFile() || !entry.name.toLowerCase().endsWith('.md')) continue;
    const stem = entry.name.slice(0, -3).trim();
    if (!stem || /[\s/\\]/.test(stem)) continue;
    const content = readRegularFileNoFollow(fullPath);
    if (content === undefined) continue;

    const parsed = parseMarkdownFrontmatter(content);
    const description =
      parsed.description || fallbackDescriptionFromBody(parsed.body, `/${namePrefix}${stem}`);
    out.push({
      name: `${namePrefix}${stem}`,
      description,
      source: 'extension',
      kind: 'insert',
      ...(parsed.argumentHint ? { hint: parsed.argumentHint } : {}),
    });
  }

  return out;
}

function unescapeJsLiteral(raw: string, appName: string): string {
  const quote = raw[0];
  let body = raw.slice(1, -1);
  if (quote === '`') {
    body = body.replace(/\$\{\s*APP_NAME\s*\}/g, appName);
  }
  return body.replace(/\\(['"`\\])/g, '$1').replace(/\\n/g, ' ').trim();
}

export function parsePiSlashCommandsJs(
  sourceText: string,
  appName = 'pi',
): SlashCommandDescriptor[] {
  const blockMatch = /BUILTIN_SLASH_COMMANDS\s*=\s*\[([\s\S]*?)\];/.exec(sourceText);
  if (!blockMatch) return [];

  const body = blockMatch[1];
  const out: SlashCommandDescriptor[] = [];
  const objRegex = /\{((?:[^{}]|\$\{[^{}]*\})+)\}/g;
  const fieldRegex =
    /(name|description|argumentHint)\s*:\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)/g;

  for (const objMatch of body.matchAll(objRegex)) {
    const fields = objMatch[1];
    let name: string | undefined;
    let description: string | undefined;
    let hint: string | undefined;
    for (const f of fields.matchAll(fieldRegex)) {
      const key = f[1];
      const val = unescapeJsLiteral(f[2], appName);
      if (key === 'name') name = val;
      else if (key === 'description') description = val;
      else if (key === 'argumentHint') hint = val;
    }
    if (!name || /[\s/]/.test(name)) continue;
    out.push({
      name,
      description: description || `/${name}`,
      source: 'native',
      kind: 'execute',
      ...(hint ? { hint } : {}),
    });
  }

  return out;
}

function findPiSlashCommandsJs(binaryPath: string | null, overridePkgDir?: string): string | undefined {
  const candidates: string[] = [];
  if (overridePkgDir) {
    candidates.push(
      path.join(overridePkgDir, 'dist', 'core', 'slash-commands.js'),
      path.join(overridePkgDir, 'core', 'slash-commands.js'),
    );
  }
  if (binaryPath) {
    let resolved = binaryPath;
    try {
      resolved = realpathSync(binaryPath);
    } catch {
      // Keep original binary path if realpath fails.
    }
    let dir = path.dirname(resolved);
    for (let i = 0; i < 4; i += 1) {
      candidates.push(
        path.join(dir, 'dist', 'core', 'slash-commands.js'),
        path.join(dir, 'core', 'slash-commands.js'),
      );
      const parent = path.dirname(dir);
      if (parent === dir) break;
      dir = parent;
    }
  }
  for (const file of candidates) {
    const text = readRegularFileNoFollow(file, 256 * 1024);
    if (text && text.includes('BUILTIN_SLASH_COMMANDS')) return file;
  }
  return undefined;
}

function readPiAppName(slashCommandsPath: string): string {
  const configPath = path.resolve(path.dirname(slashCommandsPath), '..', 'config.js');
  const configText = readRegularFileNoFollow(configPath, 64 * 1024);
  if (!configText) return 'pi';
  const m = /export\s+const\s+APP_NAME\s*=\s*["']([^"']+)["']/.exec(configText);
  return m?.[1]?.trim() || 'pi';
}

function dedupeCommands(items: readonly SlashCommandDescriptor[]): SlashCommandDescriptor[] {
  const out: SlashCommandDescriptor[] = [];
  const seen = new Set<string>();
  for (const item of items) {
    if (seen.has(item.name)) continue;
    seen.add(item.name);
    out.push(item);
  }
  return out;
}

function resolveAgentBinary(agent: AgentType, opts: DiscoverCommandsOptions): string | null {
  if (opts.resolveBinary) return opts.resolveBinary(agent);
  const spec = AGENT_BINARIES[agent];
  if (!spec || spec.candidates.length === 0) return null;
  return resolveBinaryPath(spec.candidates, spec.fallbacks);
}

function isReadableDirectory(dirPath: string | undefined): dirPath is string {
  if (!dirPath?.trim()) return false;
  const st = lstatSafe(dirPath);
  // Allow cwd itself if it's a directory (lstat on leaf; OS temp dirs on macOS have /var symlink ancestor).
  return Boolean(st && !st.isSymbolicLink() && st.isDirectory());
}

export async function discoverCommands(
  agent: AgentType,
  opts: DiscoverCommandsOptions = {},
): Promise<SlashCommandCatalog> {
  const env = opts.env ?? process.env;
  const homeDir = opts.homeDir?.trim() || env.HOME?.trim() || os.homedir();
  const cwd = isReadableDirectory(opts.cwd) ? opts.cwd : undefined;
  const binaryPath = resolveAgentBinary(agent, opts);

  if (agent === 'acp') {
    return {
      agent,
      supported: false,
      reason: 'ACP 工具需在配置 cliCommand 并启动会话后由协议动态下发可用命令',
      commands: [],
    };
  }

  if (agent === 'pi') {
    const slashJsPath = findPiSlashCommandsJs(binaryPath, opts.piPackageDir);
    if (!binaryPath && !slashJsPath) {
      return {
        agent,
        supported: false,
        reason: '未检测到已安装的 pi CLI',
        commands: [],
      };
    }

    const nativeCommands = (() => {
      if (!slashJsPath) return [];
      const raw = readRegularFileNoFollow(slashJsPath, 256 * 1024);
      if (!raw) return [];
      return parsePiSlashCommandsJs(raw, readPiAppName(slashJsPath));
    })();

    const piAgentDir = env.PI_CODING_AGENT_DIR?.trim() || path.join(homeDir, '.pi', 'agent');
    const skills: SlashCommandDescriptor[] = [
      ...scanSkillsDirectory(path.join(piAgentDir, 'skills'), 'skill:'),
      ...(cwd ? scanSkillsDirectory(path.join(cwd, '.pi', 'skills'), 'skill:') : []),
    ];
    const prompts: SlashCommandDescriptor[] = [
      ...scanMarkdownCommandsDirectory(path.join(piAgentDir, 'prompts')),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.pi', 'prompts')) : []),
    ];

    const commands = dedupeCommands([...nativeCommands, ...skills, ...prompts]);
    if (commands.length === 0) {
      return {
        agent,
        supported: false,
        reason: '未能从已安装的 pi 包或本地非符号链接目录读取到可用斜杠命令',
        commands: [],
      };
    }
    return { agent, supported: true, commands };
  }

  if (!binaryPath) {
    return {
      agent,
      supported: false,
      reason: `未检测到已安装的 ${agent} CLI`,
      commands: [],
    };
  }

  const collected: SlashCommandDescriptor[] = [];
  if (agent === 'claude' || agent === 'codex' || agent === 'opencode' || agent === 'cursor' || agent === 'antigravity') {
    // Only surface commands verified against the installed CLI's real --help output; never inject hardcoded generic commands.
    collected.push(...discoverCliHelpCommands(agent, binaryPath, opts.readCliHelp ?? defaultReadCliHelp));
  }

  if (agent === 'claude') {
    const claudeDir = env.CLAUDE_CONFIG_DIR?.trim() || path.join(homeDir, '.claude');
    collected.push(
      ...scanMarkdownCommandsDirectory(path.join(claudeDir, 'commands')),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.claude', 'commands')) : []),
      ...scanSkillsDirectory(path.join(claudeDir, 'skills')),
      ...(cwd ? scanSkillsDirectory(path.join(cwd, '.claude', 'skills')) : []),
    );
  } else if (agent === 'codex') {
    const codexHome = env.CODEX_HOME?.trim() || path.join(homeDir, '.codex');
    collected.push(
      ...scanMarkdownCommandsDirectory(path.join(codexHome, 'prompts'), 'prompts:'),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.codex', 'prompts'), 'prompts:') : []),
      ...scanSkillsDirectory(path.join(codexHome, 'skills'), 'skill:'),
      ...(cwd ? scanSkillsDirectory(path.join(cwd, '.codex', 'skills'), 'skill:') : []),
    );
  } else if (agent === 'opencode') {
    const xdgConfig = env.XDG_CONFIG_HOME?.trim() || path.join(homeDir, '.config');
    const opencodeDir = path.join(xdgConfig, 'opencode');
    collected.push(
      ...scanMarkdownCommandsDirectory(path.join(opencodeDir, 'commands')),
      ...scanMarkdownCommandsDirectory(path.join(opencodeDir, 'command')),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.opencode', 'commands')) : []),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.opencode', 'command')) : []),
      ...scanSkillsDirectory(path.join(opencodeDir, 'skills'), 'skill:'),
      ...(cwd ? scanSkillsDirectory(path.join(cwd, '.opencode', 'skills'), 'skill:') : []),
    );
  } else if (agent === 'cursor') {
    const cursorDir = env.CURSOR_CONFIG_DIR?.trim() || path.join(homeDir, '.cursor');
    collected.push(
      ...scanMarkdownCommandsDirectory(path.join(cursorDir, 'commands')),
      ...(cwd ? scanMarkdownCommandsDirectory(path.join(cwd, '.cursor', 'commands')) : []),
      ...scanSkillsDirectory(path.join(cursorDir, 'skills'), 'skill:'),
      ...(cwd ? scanSkillsDirectory(path.join(cwd, '.cursor', 'skills'), 'skill:') : []),
    );
  } else if (agent === 'antigravity') {
    // Only inspect standard workspace .agent workflows/skills; never touch ZeroGrok plugin directories.
    if (cwd) {
      collected.push(
        ...scanMarkdownCommandsDirectory(path.join(cwd, '.agent', 'workflows')),
        ...scanSkillsDirectory(path.join(cwd, '.agent', 'skills'), 'skill:'),
      );
    }
  }

  const commands = dedupeCommands(collected);
  if (commands.length === 0) {
    return {
      agent,
      supported: false,
      reason: `${agent} CLI 未提供免模型调用的内置斜杠命令清单，且当前未发现本地非符号链接命令或技能`,
      commands: [],
    };
  }

  return { agent, supported: true, commands };
}
