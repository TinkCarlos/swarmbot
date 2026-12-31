import { createHash } from 'node:crypto';
import { lstatSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { clean, cleanTitle, firstMessageText } from './scanCommon';
import { addText, checked, readDb, source, type NativeRecord, type Scan } from './extra';

const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
function textFile(path: string) {
  if (!statSync(checked(path)).isFile()) throw Error('Invalid file');
  return readFileSync(path, 'utf8');
}
function time(value: unknown) {
  const ms = typeof value === 'number' ? value : Date.parse(String(value));
  if (!Number.isSafeInteger(ms) || ms <= 0) throw Error('Invalid time');
  return ms;
}

function transcript(root: string, project: string, id: string, at: number, scan: Scan) {
  // Project slugs collide. Only open a transcript after its id was bound to
  // this exact workspace by the native store.
  const base = join(project, 'agent-transcripts');
  const nested = join(base, id, id + '.jsonl');
  const path = lstatSync(nested, { throwIfNoEntry: false }) ? nested : join(base, id + '.jsonl');
  const messages: NativeRecord['messages'] = [];
  for (const line of textFile(path).split('\n')) {
    if (!line.trim()) continue;
    const row = JSON.parse(line);
    if (row.cwd != null && row.cwd !== root) throw Error('Transcript workspace mismatch');
    if (row.role !== 'user' && row.role !== 'assistant') continue;
    const content = row.message?.content;
    const text = Array.isArray(content)
      ? content
          .filter((p) => p?.type === 'text')
          .map((p) => clean(p.text))
          .filter(Boolean)
          .join('\n')
      : content;
    if (!row.timestamp && text) scan.notes.add('Cursor 缺少逐条时间时使用会话时间');
    addText(messages, 'Cursor', row.role, text, row.timestamp ?? at);
  }
  return messages;
}

function cli(root: string, project: string, scan: Scan) {
  // cursor-agent keys chats by md5(resolve(cwd)), not the lossy project slug.
  const hash = createHash('md5').update(root).digest('hex');
  const dir = join(homedir(), '.cursor/chats', hash);
  const ids = readdirSync(checked(dir), { withFileTypes: true })
    .filter((e) => e.isDirectory())
    .map((e) => e.name);
  if (ids.some((id) => !uuid.test(id))) scan.notes.add('部分 Cursor CLI 会话标识不受支持');
  for (const id of ids.filter((x) => uuid.test(x)))
    source(scan, 'Cursor CLI 会话', () => {
      const file = join(dir, id, 'store.db');
      const meta = readDb(file, (db) =>
        db
          .prepare(`
      SELECT json_extract(doc,'$.agentId') id,json_extract(doc,'$.name') title,
        json_extract(doc,'$.createdAt') created,EXISTS(SELECT 1 FROM blobs WHERE id=json_extract(doc,'$.latestRootBlobId') AND length(data)>0) blob,
        json_extract(doc,'$.cwd') cwd
      FROM (SELECT cast(unhex(value) AS TEXT) doc FROM meta WHERE key='0')`)
          .get()
      );
      if (!meta || meta.id !== id || (meta.cwd != null && meta.cwd !== root)) throw Error('Invalid metadata');
      const created = time(meta.created);
      const updatedAt = Math.max(
        created,
        Math.floor(statSync(file).mtimeMs),
        Math.floor(lstatSync(file + '-wal', { throwIfNoEntry: false })?.mtimeMs ?? 0)
      );
      const record: NativeRecord = {
        agent: 'cursor',
        id,
        title: cleanTitle(meta.title, 'Cursor'),
        updatedAt,
        resume: !!meta.blob,
        messages: [],
      };
      source(scan, 'Cursor CLI 文本记录', () => {
        record.messages = transcript(root, project, id, created, scan);
      });
      record.title = cleanTitle(meta.title, firstMessageText(record.messages), 'Cursor');
      if (!record.resume) scan.notes.add('部分 Cursor CLI 会话缺少恢复点');
      if (!record.messages.length) scan.notes.add('部分 Cursor CLI 会话仅有索引');
      scan.records.push(record);
    });
}

function sdk(root: string, project: string, scan: Scan) {
  const path = join(project, 'sdk-agent-store', createHash('sha256').update(root).digest('hex'), 'index.db');
  const records = readDb(path, (db) => {
    const agents = db
      .prepare('SELECT agent_id,name,updated_at FROM agents WHERE workspace_ref COLLATE BINARY=?')
      .all(root);
    const events = db.prepare(`SELECT json_extract(payload_json,'$.message.type') role,
        json_extract(payload_json,'$.message.message.content') content,e.created_at
        FROM runs r JOIN run_events e ON r.run_id=e.run_id WHERE r.agent_id=? AND e.event_type='run_stream_event'
        ORDER BY r.turn_number,e.seq`);
    const result: NativeRecord[] = [];
    for (const agent of agents)
      source(scan, 'Cursor SDK 记录', () => {
        const messages: NativeRecord['messages'] = [];
        for (const e of events.iterate(agent.agent_id)) {
          const parts = typeof e.content === 'string' && e.content.startsWith('[') ? JSON.parse(e.content) : e.content;
          const text = Array.isArray(parts)
            ? parts
                .filter((p) => p?.type === 'text')
                .map((p) => clean(p.text))
                .filter(Boolean)
                .join('\n')
            : parts;
          addText(messages, 'Cursor', e.role, text, e.created_at);
        }
        result.push({
          agent: 'cursor',
          id: 'sdk:' + agent.agent_id,
          title: cleanTitle(agent.name, firstMessageText(messages), 'Cursor'),
          updatedAt: time(agent.updated_at),
          resume: false,
          messages,
        });
      });
    return result;
  });
  if (records.length) scan.notes.add('Cursor SDK 记录不能用 CLI 续聊');
  if (records.some((r) => !r.messages.length)) scan.notes.add('部分 Cursor SDK 记录仅有索引');
  scan.records.push(...records);
}

function ide(root: string, project: string, scan: Scan) {
  const user = join(homedir(), 'Library/Application Support/Cursor/User');
  const storage = join(user, 'workspaceStorage');
  const workspaces: string[] = [];
  for (const entry of readdirSync(checked(storage), { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const file = join(storage, entry.name, 'workspace.json');
    if (!lstatSync(file, { throwIfNoEntry: false })) continue;
    source(scan, 'Cursor IDE 工作区映射', () => {
      if (JSON.parse(textFile(file)).folder === pathToFileURL(root).href) workspaces.push(entry.name);
    });
  }
  if (!workspaces.length) {
    scan.notes.add('Cursor IDE 未找到对应工作区');
    return;
  }
  const records = readDb(join(user, 'globalStorage/state.vscdb'), (db) => {
    const headers = db.prepare('SELECT composerId,createdAt,lastUpdatedAt FROM composerHeaders WHERE workspaceId=?');
    const data = db.prepare('SELECT value FROM cursorDiskKV WHERE key=?');
    const result: NativeRecord[] = [];
    for (const workspace of workspaces)
      for (const row of headers.all(workspace))
        source(scan, 'Cursor IDE 对话', () => {
          const id = String(row.composerId);
          if (!uuid.test(id)) throw Error('Invalid composer');
          const load = (key: string) => {
            const v = data.get(key)?.value;
            return v == null ? undefined : JSON.parse(v instanceof Uint8Array ? Buffer.from(v).toString() : String(v));
          };
          const doc = load('composerData:' + id);
          if (
            (doc?.composerId && doc.composerId !== id) ||
            (doc?.workspaceId && doc.workspaceId !== workspace) ||
            (doc?.cwd != null && doc.cwd !== root)
          )
            throw Error('Invalid composer');
          const updatedAt = time(row.lastUpdatedAt || row.createdAt);
          let messages: NativeRecord['messages'] = [];
          let partial = false;
          for (const ref of doc?.fullConversationHeadersOnly ?? doc?.conversation ?? []) {
            const bubble = ref.text ? ref : load('bubbleId:' + id + ':' + ref.bubbleId);
            if (!bubble) {
              partial = true;
              scan.notes.add('部分 Cursor IDE 消息缺失');
              continue;
            }
            const type = bubble.type ?? ref.type;
            addText(
              messages,
              'Cursor',
              type === 1 ? 'user' : type === 2 ? 'assistant' : null,
              bubble.text,
              bubble.createdAt || row.createdAt || updatedAt
            );
          }
          if (!messages.length)
            source(scan, 'Cursor IDE 文本记录', () => {
              messages = transcript(root, project, id, updatedAt, scan);
            });
          if (!messages.length) scan.notes.add('部分 Cursor IDE 记录仅有索引');
          result.push({
            agent: 'cursor',
            id: 'ide:' + id,
            partial,
            title: cleanTitle(doc?.name, firstMessageText(messages), 'Cursor'),
            updatedAt,
            resume: false,
            messages,
          });
        });
    return result;
  });
  if (records.length) scan.notes.add('Cursor IDE 记录不能用 CLI 续聊');
  scan.records.push(...records);
}

export function cursor(root: string, scan: Scan) {
  const project = join(homedir(), '.cursor/projects', root.replace(/[^a-zA-Z0-9]+/g, '-').replace(/^-|-$/g, ''));
  source(scan, 'Cursor CLI 项目目录', () => cli(root, project, scan));
  source(scan, 'Cursor IDE 历史', () => ide(root, project, scan));
  source(scan, 'Cursor SDK 索引', () => sdk(root, project, scan));
}
