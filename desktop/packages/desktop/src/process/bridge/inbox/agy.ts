import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { cleanTitle, firstMessageText } from './scanCommon';
import { addText, readDb, source, type NativeRecord, type Scan } from './extra';

// Read only the requested protobuf field. In particular, planner field 3
// contains internal reasoning, not the visible response (field 1).
function field(data: Uint8Array, wanted: number, wire: 0 | 2) {
  let pos = 0;
  function integer() {
    let value = 0;
    for (let n = 0; n < 10 && pos < data.length; n++) {
      const b = data[pos++];
      value += (b & 127) * 2 ** (7 * n);
      if (b < 128) return value;
    }
    throw Error('Invalid varint');
  }
  while (pos < data.length) {
    const tag = integer(),
      type = tag % 8;
    const match = Math.floor(tag / 8) === wanted && type === wire;
    if (type === 0) {
      const value = integer();
      if (match) return value;
    } else {
      const size = type === 2 ? integer() : type === 1 ? 8 : type === 5 ? 4 : -1;
      if (size < 0 || pos + size > data.length) throw Error('Invalid field');
      if (match) return data.subarray(pos, pos + size);
      pos += size;
    }
  }
}
function bytes(data: Uint8Array, key: number) {
  const b = field(data, key, 2);
  if (!(b instanceof Uint8Array)) throw Error('Missing message');
  return b;
}
function messages(path: string, id: string) {
  return readDb(path, (db) => {
    if (!db.prepare('SELECT 1 FROM trajectory_meta WHERE cascade_id=? AND source=17 AND trajectory_type=4').get(id))
      throw Error('Not CLI');
    const result: NativeRecord['messages'] = [];
    for (const step of db
      .prepare('SELECT step_type,step_format,step_payload FROM steps WHERE step_type IN (14,15) ORDER BY idx')
      .iterate()) {
      if (step.step_format !== 0 || !(step.step_payload instanceof Uint8Array)) throw Error('Unknown format');
      const user = step.step_type === 14;
      const content = field(bytes(step.step_payload, user ? 19 : 20), user ? 2 : 1, 2);
      if (!(content instanceof Uint8Array)) continue;
      const stamp = bytes(bytes(step.step_payload, 5), 1);
      const at = Number(field(stamp, 1, 0)) * 1000 + Math.floor(Number(field(stamp, 2, 0) ?? 0) / 1e6);
      addText(
        result,
        'Antigravity',
        user ? 'user' : 'assistant',
        new TextDecoder('utf8', { fatal: true }).decode(content),
        at
      );
    }
    return result;
  });
}

export function agy(root: string, scan: Scan) {
  const dir = join(homedir(), '.gemini/antigravity-cli');
  source(scan, 'Antigravity CLI 索引', () => {
    const rows = readDb(join(dir, 'conversation_summaries.db'), (db) =>
      db
        .prepare(`
      SELECT conversation_id,title,last_modified_time,parent_conversation_id,nesting_depth,step_count
      FROM conversation_summaries WHERE app_data_dir='antigravity-cli'
      AND json_valid(workspace_uris) AND json_array_length(workspace_uris)=1
      AND json_extract(workspace_uris,'$[0]')=?`)
        .all(pathToFileURL(root).href)
    );
    for (const row of rows)
      source(scan, 'Antigravity 会话文件', () => {
        // Empty CLI placeholders use Go's zero time. Date.parse can read it as 2001.
        if (row.step_count === 0) {
          scan.notes.add('已跳过 Antigravity 零步骤记录');
          return;
        }
        const id = String(row.conversation_id);
        const updatedAt = Date.parse(String(row.last_modified_time).replace(' ', 'T'));
        if (!/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(id) || !(updatedAt > 0))
          throw Error('Invalid metadata');
        const resume = !row.parent_conversation_id && row.nesting_depth === 0;
        const history = messages(join(dir, 'conversations', id + '.db'), id);
        if (!resume) scan.notes.add('Antigravity 子会话仅供查看');
        if (!history.length) scan.notes.add('部分 Antigravity 会话没有可展示的文本');
        scan.records.push({
          agent: 'antigravity',
          id,
          title: cleanTitle(row.title, firstMessageText(history), 'Antigravity'),
          updatedAt,
          resume,
          messages: history,
        });
      });
  });
}
