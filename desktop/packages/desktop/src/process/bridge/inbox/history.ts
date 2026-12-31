import { constants, lstatSync, readdirSync, realpathSync, statSync } from 'node:fs';
import { open } from 'node:fs/promises';
import { homedir } from 'node:os';
import { createHash } from 'node:crypto';
import { basename, isAbsolute, join, relative, resolve } from 'node:path';
import { createZstdDecompress } from 'node:zlib';
import { clean, cleanTitle, firstMessageText, readFailure } from './scanCommon';

export type Msg = { role: 'user' | 'assistant' | 'system' | 'error'; name: string; text: string; at: number };
export type NativeRecord = {
  agent: string;
  id: string;
  title: string;
  updatedAt: number;
  resume: boolean;
  messages: Msg[];
};
type Row = Record<string, unknown>;
type Candidate = { path: string; id?: string; title?: string; updatedAt?: number };
type Warn = (note: string) => void;
const uuid = /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i;
const row = (v: unknown): Row => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Row) : {});
const str = (v: unknown) => (typeof v === 'string' ? v : '');
function time(v: unknown) {
  const n = typeof v === 'number' ? (v < 1e11 ? v * 1000 : v) : Date.parse(str(v));
  return Number.isSafeInteger(n) && n > 0 && n <= 8640000000000000 ? n : 0;
}

function message(role: unknown, content: unknown, at: number, name: string): Msg | undefined {
  if (role !== 'user' && role !== 'assistant') return;
  const blocks = Array.isArray(content) ? content.map(row) : [];
  if (blocks.some((b) => b.type === 'tool_result')) return;
  const text = clean(
    Array.isArray(content)
      ? blocks
          .filter((b) => b.type === 'text' || b.type === 'input_text' || b.type === 'output_text')
          .map((b) => clean(b.text))
          .filter(Boolean)
          .join('\n')
      : content
  );
  if (!text) return;
  if (!at) throw Error('timestamp');
  return { role, name: role === 'user' ? '我' : name, text, at };
}

const toolNames: Record<string, string> = { pi: 'Pi', claude: 'Claude Code', codex: 'Codex' };

function record(agent: string, id: string, messages: Msg[], title = '', updatedAt = 0): NativeRecord | undefined {
  if (!messages.length) return;
  return {
    agent,
    id,
    messages,
    title: cleanTitle(title, firstMessageText(messages), toolNames[agent] ?? agent),
    updatedAt: messages.reduce((n, m) => Math.max(n, m.at), updatedAt),
    resume: true,
  };
}

// Check cwd before reading the body, and never follow links or inflate a whole rollout in memory.
async function* lines(path: string, rollout: boolean): AsyncGenerator<Row> {
  // Codex may keep the plain path in its index after moving it to Zstd.
  if (rollout && !lstatSync(path, { throwIfNoEntry: false })) path += '.zst';
  const before = lstatSync(path);
  if (!before.isFile() || realpathSync(path) !== path) throw Error('path');
  const fd = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const info = await fd.stat();
    if (!info.isFile() || info.nlink !== 1 || info.dev !== before.dev || info.ino !== before.ino) throw Error('file');
    if (!info.size) return;
    const file = fd.createReadStream({ end: info.size - 1 });
    const decoder = path.endsWith('.zst') ? createZstdDecompress() : undefined;
    if (decoder) file.on('error', (error) => decoder.destroy(error));
    const input = decoder ? file.pipe(decoder) : file;
    let parts: Buffer[] = [];
    let length = 0;
    let first = true;
    try {
      for await (const data of input as AsyncIterable<Buffer>) {
        for (let start = 0; start < data.length; ) {
          const end = data.indexOf(10, start);
          const part = data.subarray(start, end < 0 ? data.length : end);
          length += part.length;
          if (length > (first ? 1 : 32) * 1024 * 1024) throw Error('line too long');
          parts.push(part);
          if (end < 0) break;
          const line = Buffer.concat(parts, length).toString('utf8').trim();
          parts = [];
          length = 0;
          if (line) {
            first = false;
            yield row(JSON.parse(line));
          }
          start = end + 1;
        }
      }
      if (file.bytesRead !== info.size) throw Error('short read');
      const tail = Buffer.concat(parts, length).toString('utf8').trim();
      if (tail) yield row(JSON.parse(tail));
    } finally {
      input.destroy();
      file.destroy();
    }
  } finally {
    await fd.close();
  }
}

type Entry = { key: string; parent: string; msg?: Msg; target?: string; replacement?: unknown; title?: string };
function branch(nodes: Map<string, Entry>, leaf: string) {
  const path: Entry[] = [];
  while (leaf) {
    const node = nodes.get(leaf);
    if (!node) throw Error('branch');
    nodes.delete(leaf);
    path.push(node);
    leaf = node.parent;
  }
  return path.reverse();
}

async function pi(rows: AsyncGenerator<Row>, root: string, seen: Set<string>, ambiguous: Set<string>) {
  const header = row((await rows.next()).value);
  if (header.type !== 'session') throw Error('header');
  // Pi's default-directory lookup compares only the header ID. Encoded cwd names can collide.
  const id = str(header.id);
  if (seen.has(id)) ambiguous.add(id);
  seen.add(id);
  if (!header.cwd) throw Error('cwd');
  if (header.cwd !== root || header.isSidechain || header.subagent || header.isSubagent || header.agentId) return;
  if (!uuid.test(id)) throw Error('id');
  const nodes = new Map<string, Entry>();
  let leaf = '';
  for await (const r of rows) {
    const m = row(r.message);
    const key = str(r.id);
    if (!key || nodes.has(key)) throw Error('entry');
    const node: Entry = { key, parent: str(r.parentId) };
    if (r.type === 'message') node.msg = message(m.role, m.content, time(m.timestamp) || time(r.timestamp), 'Pi');
    if (r.type === 'session_info') node.title = str(r.name);
    if (r.type === 'context_edit') {
      node.target = str(r.targetId);
      node.replacement = r.replacement;
    }
    nodes.set(key, node);
    leaf = key;
  }
  const edits = new Map<string, unknown>();
  const active = branch(nodes, leaf);
  let title = '';
  for (const n of active) {
    if (n.target) edits.set(n.target, n.replacement);
    if (n.title !== undefined) title = n.title;
  }
  const messages: Msg[] = [];
  for (const n of active) {
    if (!n.msg) continue;
    if (!edits.has(n.key)) {
      messages.push(n.msg);
      continue;
    }
    const edited = message(n.msg.role, row(edits.get(n.key)).content, n.msg.at, 'Pi');
    if (edited) messages.push(edited);
  }
  return record('pi', id, messages, title);
}

async function claude(rows: AsyncGenerator<Row>, root: string, file: Candidate) {
  const id = basename(file.path, '.jsonl');
  if (!uuid.test(id)) return;
  const nodes = new Map<string, Entry>();
  let leaf = '',
    title = '',
    verified = false;
  for await (const r of rows) {
    if (r.isSidechain || r.agentId || r.isSubagent) return;
    if (r.sessionId && r.sessionId !== id) throw Error('session');
    if (r.cwd !== undefined) {
      if (r.cwd !== root) return;
      verified = true;
    }
    if (!verified && (r.type === 'user' || r.type === 'assistant')) throw Error('cwd');
    if (r.type === 'custom-title') title = str(r.customTitle);
    if (r.type === 'ai-title' && !title) title = str(r.aiTitle);
    const key = str(r.uuid);
    if (!key) continue;
    const node: Entry = {
      key,
      parent: str(r.parentUuid) || (r.subtype === 'compact_boundary' ? str(r.logicalParentUuid) : ''),
    };
    if (r.type === 'user' || r.type === 'assistant') {
      if (r.sessionId !== id) throw Error('metadata');
      const m = row(r.message);
      if (!r.isMeta && !r.isApiErrorMessage && !r.isCompactSummary && m.role === r.type)
        node.msg = message(m.role, m.content, time(r.timestamp), 'Claude Code');
      leaf = key;
    }
    nodes.set(key, node);
  }
  if (!verified) throw Error('cwd');
  const messages = branch(nodes, leaf).flatMap((n) => (n.msg ? [n.msg] : []));
  return record('claude', id, messages, title);
}

async function codex(rows: AsyncGenerator<Row>, root: string, file: Candidate) {
  const header = row((await rows.next()).value);
  const meta = row(header.payload);
  if (header.type !== 'session_meta' || meta.cwd !== root || meta.id !== file.id || !file.id) throw Error('metadata');
  if (
    row(meta.source).subagent ||
    /subagent/i.test(str(meta.source)) ||
    meta.agent_role ||
    meta.agent_nickname ||
    (meta.agent_path && meta.agent_path !== '/root')
  )
    return;
  const messages: Msg[] = [];
  // Pair each event with at most one response in this turn. Positive counts
  // are unmatched events, negative counts are unmatched response items.
  const pending = new Map<string, number>();
  let turn = '';
  for await (const r of rows) {
    const p = row(r.payload);
    if (r.type === 'session_meta' && (p.cwd !== root || (p.id !== file.id && p.id !== meta.forked_from_id)))
      throw Error('metadata');
    const event = r.type === 'event_msg';
    const id = str(p.turn_id);
    const boundary = event && (p.type === 'task_started' || p.type === 'task_complete' || p.type === 'turn_aborted');
    if (r.type === 'session_meta' || boundary || (id && id !== turn)) {
      pending.clear();
      turn = id;
    }
    if (event && p.type === 'thread_rolled_back') {
      let left = Number(p.num_turns);
      if (!Number.isSafeInteger(left) || left < 1) throw Error('rollback');
      while (messages.length && left) if (messages.pop()?.role === 'user') left--;
      pending.clear();
      turn = '';
      continue;
    }
    let m: Msg | undefined;
    if (event && (p.type === 'user_message' || p.type === 'agent_message'))
      m = message(p.type === 'user_message' ? 'user' : 'assistant', p.message, time(r.timestamp), 'Codex');
    else if (r.type === 'response_item' && p.type === 'message')
      m = message(p.role, p.content, time(r.timestamp), 'Codex');
    if (!m) continue;
    // Without turn IDs only pair adjacent matching visible messages.
    const previous = messages[messages.length - 1];
    if (!turn && (previous?.role !== m.role || previous.text !== m.text)) pending.clear();
    // Match original text, not the shared redaction marker. Never persist this digest.
    const plain = event
      ? str(p.message)
      : Array.isArray(p.content)
        ? p.content
            .map(row)
            .filter((v) => ['text', 'input_text', 'output_text'].includes(str(v.type)))
            .map((v) => str(v.text))
            .join('\n')
        : str(p.content);
    const key = m.role + ':' + createHash('sha256').update(plain.trim()).digest('hex');
    const count = pending.get(key) ?? 0;
    const delta = event ? 1 : -1;
    pending.set(key, count + delta);
    if (count * delta >= 0) messages.push(m);
  }
  return record('codex', file.id, messages, file.title, file.updatedAt);
}

// session_index.jsonl lacks cwd. Restrict discovery to the project index before opening rollouts.
async function codexFiles(root: string, warn: Warn): Promise<Candidate[]> {
  const dir = resolve(process.env.CODEX_HOME || join(homedir(), '.codex'));
  if (realpathSync(dir) !== dir) throw Error('directory');
  const entries = readdirSync(dir);
  const index = entries
    .filter((n) => /^state_\d+\.sqlite$/.test(n))
    .sort((a, b) => Number(b.slice(6, -7)) - Number(a.slice(6, -7)))[0];
  if (!index) {
    warn('未找到 Codex 项目索引，已跳过跨项目扫描。');
    return [];
  }
  const dbPath = join(dir, index);
  const { readDb } = await import('./extra');
  return readDb(dbPath, (db) => {
    const columns = new Set(
      db
        .prepare('PRAGMA table_info(threads)')
        .all()
        .map((r) => r.name)
    );
    if (!['cwd', 'archived', 'id', 'rollout_path'].every((key) => columns.has(key))) throw Error('Unsupported version');
    const fields = [
      'id',
      'rollout_path',
      'updated_at',
      'updated_at_ms',
      'name',
      'title',
      'agent_role',
      'agent_nickname',
      'attached_thread_parent_id',
      'source',
    ].filter((k) => columns.has(k));
    const files: Candidate[] = [];
    for (const r of db
      .prepare('SELECT ' + fields.join(',') + ' FROM threads WHERE cwd = ? COLLATE BINARY AND archived = 0')
      .all(root)) {
      if (r.agent_role || r.agent_nickname || r.attached_thread_parent_id || /subagent/i.test(str(r.source))) continue;
      const id = str(r.id),
        path = str(r.rollout_path),
        plain = path.replace(/\.zst$/, '');
      if (
        !uuid.test(id) ||
        resolve(path) !== path ||
        !/^\d{4}\/\d\d\/\d\d\/rollout-[^/]+\.jsonl$/.test(relative(join(dir, 'sessions'), plain)) ||
        !plain.endsWith('-' + id + '.jsonl')
      ) {
        warn('Codex 部分索引路径或 ID 无法核实，已跳过。');
        continue;
      }
      files.push({
        id,
        path: plain,
        title: str(r.name) || str(r.title),
        updatedAt: time(r.updated_at_ms) || time(Number(r.updated_at)),
      });
    }
    return files;
  });
}

export async function scanHistory(agent: string, root: string): Promise<{ records: NativeRecord[]; note?: string }> {
  const notes = new Set<string>();
  const warn = (note: string) => {
    notes.add(note);
  };
  const records = new Map<string, NativeRecord>();
  try {
    if (!isAbsolute(root) || realpathSync(root) !== root || !statSync(root).isDirectory())
      return { records: [], note: '需要已验证的项目真实目录。' };
    let files: Candidate[];
    if (agent === 'codex') files = await codexFiles(root, warn);
    else if (agent === 'pi' || agent === 'claude') {
      const dir =
        agent === 'pi'
          ? process.env.PI_CODING_AGENT_SESSION_DIR
            ? resolve(root, process.env.PI_CODING_AGENT_SESSION_DIR)
            : join(
                process.env.PI_CODING_AGENT_DIR || join(homedir(), '.pi', 'agent'),
                'sessions',
                '--' + root.replace(/^[/\\]/, '').replace(/[/\\:]/g, '-') + '--'
              )
          : join(
              process.env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude'),
              'projects',
              root.replace(/[^a-zA-Z0-9]/g, '-')
            );
      if (realpathSync(dir) !== dir) throw Error('directory');
      files = readdirSync(dir, { withFileTypes: true })
        .filter((f) => f.isFile() && f.name.endsWith('.jsonl'))
        .map((f) => ({ path: join(dir, f.name) }));
    } else return { records: [], note: '不支持该来源。' };
    const seen = new Set<string>();
    const ambiguous = new Set<string>();
    let skipped = 0;
    for (const file of files) {
      const rows = lines(file.path, agent === 'codex');
      try {
        const item = await (agent === 'pi'
          ? pi(rows, root, seen, ambiguous)
          : agent === 'claude'
            ? claude(rows, root, file)
            : codex(rows, root, file));
        if (item) {
          const previous = records.get(item.id);
          if (previous) ambiguous.add(item.id);
          if (!previous || previous.updatedAt < item.updatedAt) records.set(item.id, item);
        }
      } catch (error) {
        warn('部分历史文件' + readFailure(error) + '。');
        skipped++;
      } finally {
        await rows.return(undefined);
      }
    }
    for (const id of ambiguous) {
      const item = records.get(id);
      if (!item) continue;
      item.resume = false;
      warn('重复的原生 ID 无法唯一定位，已禁用对应续聊。');
    }
    if (skipped) warn('有 ' + skipped + ' 个文件无法完整读取或验证，已跳过。');
  } catch (error) {
    const reason = readFailure(error);
    if (agent === 'codex') warn('Codex 项目目录或索引' + reason + '，扫描结果不完整。');
    else warn('项目或原生历史目录' + reason + '。');
  }
  if (records.size && agent === 'pi') warn('在此项目中打开 Pi，继续原来的对话。');
  if (!records.size && !notes.size) warn('没有匹配原始工作目录的可导入会话。');
  const result = { records: [...records.values()].sort((a, b) => b.updatedAt - a.updatedAt) };
  return notes.size ? { ...result, note: [...notes].join(' ') } : result;
}
