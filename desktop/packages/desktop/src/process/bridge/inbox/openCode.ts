import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { clean, cleanTitle, firstMessageText } from './scanCommon';
import { addText, readDb, source, type NativeRecord, type Scan } from './extra';

export function openCode(root: string, scan: Scan) {
  const dir = process.env.XDG_DATA_HOME || join(homedir(), '.local/share');
  const name = process.env.OPENCODE_DB ?? 'opencode.db';
  if (name === ':memory:') {
    scan.notes.add('OpenCode 使用内存库，没有本地历史文件');
    return;
  }
  source(scan, 'OpenCode 数据库', () => {
    const records = readDb(resolve(dir, 'opencode', name), (db) => {
      const modern = !!db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_v2'").get();
      const sessions = db
        .prepare(
          `SELECT id,title,time_updated FROM ${modern ? 'session_v2' : 'session'} WHERE directory COLLATE BINARY=?`
        )
        .all(root);
      const messages = db.prepare(
        modern
          ? `SELECT id,type role,time_created,json_extract(data,'$.text') text,json_extract(data,'$.content') content
         FROM session_message WHERE session_id=? AND type IN ('user','assistant') ORDER BY seq`
          : `SELECT id,json_extract(data,'$.role') role,time_created,NULL text,NULL content
         FROM message WHERE session_id=? ORDER BY time_created,id`
      );
      const parts = db.prepare(`SELECT json_extract(data,'$.text') text FROM ${modern ? 'session_part' : 'part'}
         WHERE session_id=? AND message_id=? AND ${modern ? 'type' : "json_extract(data,'$.type')"}='text'
         AND NOT coalesce(json_extract(data,'$.ignored'),0) AND NOT coalesce(json_extract(data,'$.synthetic'),0)
         ORDER BY ${modern ? 'ordinal' : 'time_created,id'}`);
      const result: NativeRecord[] = [];
      for (const s of sessions)
        source(scan, 'OpenCode 会话', () => {
          const id = String(s.id),
            updatedAt = Number(s.time_updated);
          if (!/^ses_[a-zA-Z0-9_-]+$/.test(id) || !Number.isSafeInteger(updatedAt) || updatedAt <= 0)
            throw Error('Invalid session');
          const history: NativeRecord['messages'] = [];
          for (const m of messages.iterate(id)) {
            const texts = parts
              .all(id, m.id)
              .map((p) => p.text)
              .filter((t) => typeof t === 'string');
            if (!texts.length && typeof m.content === 'string' && m.content.startsWith('[')) {
              for (const part of JSON.parse(m.content))
                if (part?.type === 'text' && typeof part.text === 'string' && !part.synthetic && !part.ignored)
                  texts.push(part.text);
            }
            const body = m.text || texts.map(clean).filter(Boolean).join('\n');
            addText(history, 'OpenCode', m.role, body, m.time_created);
          }
          if (!history.length) scan.notes.add('部分 OpenCode 会话没有可展示的文本');
          result.push({
            agent: 'opencode',
            id,
            title: cleanTitle(s.title, firstMessageText(history), 'OpenCode'),
            updatedAt,
            resume: true,
            messages: history,
          });
        });
      return result;
    });
    scan.records.push(...records);
  });
}
