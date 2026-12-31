import { accessSync, constants, lstatSync, realpathSync, statSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { pathToFileURL } from 'node:url';
import { clean, readFailure } from './scanCommon';
import { agy } from './agy';
import { cursor } from './cursor';
import { openCode } from './openCode';

type Msg = { role: 'user' | 'assistant'; name: string; text: string; at: number };
export type NativeRecord = {
  agent: string;
  id: string;
  title: string;
  updatedAt: number;
  resume: boolean;
  partial?: boolean;
  messages: Msg[];
};
export type Scan = { records: NativeRecord[]; notes: Set<string> };

export function addText(messages: Msg[], name: string, role: unknown, text: unknown, at: unknown) {
  if (role !== 'user' && role !== 'assistant') return;
  const body = clean(text);
  if (!body) return;
  const time = typeof at === 'string' ? Date.parse(at) : Number(at);
  if (!Number.isSafeInteger(time) || time <= 0) throw Error('Invalid timestamp');
  messages.push({ role, name: role === 'user' ? '我' : name, text: body, at: time });
}

export function source(scan: Scan, label: string, read: () => void) {
  try {
    read();
  } catch (err) {
    scan.notes.add(label + readFailure(err));
  }
}

export function checked(path: string) {
  if (realpathSync.native(path) !== path) throw Error('Unexpected path');
  return path;
}

function sidecar(path: string) {
  const s = lstatSync(path, { throwIfNoEntry: false });
  if (s && !s.isFile()) throw Error('Invalid SQLite sidecar');
  return s;
}

// A normal SQLite read-only open can create missing WAL sidecars. Use immutable
// only for a stable checkpoint, and never ignore a nonempty WAL.
export function readDb<T>(path: string, read: (db: DatabaseSync) => T): T {
  const file = statSync(checked(path));
  if (!file.isFile() || sidecar(path + '-journal')?.size) throw Error('Unsafe database');
  const wal = sidecar(path + '-wal');
  const shm = sidecar(path + '-shm');
  if (wal?.size && (!shm || shm.size < 32768)) throw Error('Missing WAL index');
  // SQLite can collapse permission failures into SQLITE_CANTOPEN.
  accessSync(path, constants.R_OK);
  if (wal?.size) {
    accessSync(path + '-wal', constants.R_OK);
    accessSync(path + '-shm', constants.R_OK);
  }
  const url = pathToFileURL(path);
  url.search = wal?.size ? 'mode=ro' : 'mode=ro&immutable=1';
  const db = new DatabaseSync(url.href, { readOnly: true });
  try {
    db.exec('PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN');
    const value = read(db);
    const after = statSync(path);
    if (after.dev !== file.dev || after.ino !== file.ino) throw Error('Replaced database');
    if (
      !wal?.size &&
      (sidecar(path + '-wal')?.size || sidecar(path + '-journal')?.size || after.ctimeMs !== file.ctimeMs)
    )
      throw Error('Changed database');
    return value;
  } finally {
    db.close();
  }
}

export async function scanExtra(agent: string, root: string): Promise<{ records: NativeRecord[]; note?: string }> {
  const scan: Scan = { records: [], notes: new Set() };
  source(scan, '项目目录', () => {
    if (!isAbsolute(root) || !statSync(checked(root)).isDirectory()) throw Error('Invalid root');
    if (agent === 'cursor') cursor(root, scan);
    else if (agent === 'antigravity') agy(root, scan);
    else if (agent === 'opencode') openCode(root, scan);
    else scan.notes.add('不支持此工具');
  });
  if (!scan.records.length && !scan.notes.size) scan.notes.add('没有匹配原始工作目录的可导入会话。');
  return { records: scan.records, ...(scan.notes.size ? { note: [...scan.notes].join('；') } : {}) };
}
