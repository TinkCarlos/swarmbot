import type {
  ChangeFileEntry,
  CollabOp,
  CollabReply,
  DiffCounts,
  DiffMappingRow,
  ReadChangeLinesData,
  ReviewFileEntry,
  ReviewOp,
  ReviewReply,
  RunKey,
} from '../types';

export async function callReview<T = Record<string, unknown>>(
  op: ReviewOp,
  body: Record<string, unknown>,
  intentId?: string
): Promise<ReviewReply<T>> {
  const fn = window.swarm?.review;
  if (!fn) {
    return { ok: false, code: 'UNAVAILABLE', error: '审阅通道不可用' };
  }
  try {
    return intentId !== undefined ? await fn<T>(op, body, intentId) : await fn<T>(op, body);
  } catch (err) {
    return {
      ok: false,
      code: 'TRANSPORT_ERROR',
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export async function callCollab<T = Record<string, unknown>>(
  op: CollabOp,
  body: Record<string, unknown>,
  intentId?: string
): Promise<CollabReply<T>> {
  const fn = window.swarm?.collab;
  if (!fn) {
    return { ok: false, code: 'UNAVAILABLE', error: '协作通道不可用' };
  }
  try {
    return intentId !== undefined ? await fn<T>(op, body, intentId) : await fn<T>(op, body);
  } catch (err) {
    return {
      ok: false,
      code: 'TRANSPORT_ERROR',
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export const isDirEntry = (entry: Pick<ReviewFileEntry, 'kind'>) =>
  entry.kind === 'dir' || entry.kind === 'directory';

export const changeFilePath = (file: ChangeFileEntry) => file.relativePath ?? file.path ?? '';

export const changeFileUncountable = (file: ChangeFileEntry) => file.uncountableReason ?? file.reason;

export const runKeyIdentity = (runKey: RunKey, slotEpoch?: string | number | null) =>
  `${runKey.runId}::${slotEpoch ?? ''}`;

export type UnifiedDiffLine = {
  op: 'equal' | 'delete' | 'insert';
  oldLine: number | null;
  newLine: number | null;
  text: string;
  rawText: string;
};

export type SplitDiffRow = {
  left: UnifiedDiffLine | null;
  right: UnifiedDiffLine | null;
};

export type ParsedDiffModel = {
  oldExists: boolean;
  newExists: boolean;
  oldLength: number;
  newLength: number;
  counts?: DiffCounts;
  eolChange: boolean;
  eolOnly: boolean;
  emptyFile: boolean;
  uncountableReason?: string;
  unified: UnifiedDiffLine[];
  split: SplitDiffRow[];
};

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8');

function stripEol(line: string): string {
  return line.endsWith('\r\n') ? line.slice(0, -2) : line.endsWith('\n') ? line.slice(0, -1) : line;
}

function decodeByteSlice(bytes: Uint8Array, start: number, end: number): string {
  const safeStart = Math.max(0, Math.min(bytes.length, start));
  const safeEnd = Math.max(safeStart, Math.min(bytes.length, end));
  return decoder.decode(bytes.subarray(safeStart, safeEnd));
}

function normalizeRow(
  row: DiffMappingRow,
  sideBytes: Uint8Array,
  sideBaseOffset: number
): UnifiedDiffLine {
  if (Array.isArray(row)) {
    const [op, oldLine, newLine, byteStart, byteEnd] = row;
    const rawText = decodeByteSlice(sideBytes, byteStart - sideBaseOffset, byteEnd - sideBaseOffset);
    return { op, oldLine, newLine, text: stripEol(rawText), rawText };
  }
  const rawText =
    typeof row.text === 'string'
      ? row.text
      : typeof row.start === 'number' && typeof row.end === 'number'
        ? decodeByteSlice(sideBytes, row.start - sideBaseOffset, row.end - sideBaseOffset)
        : '';
  return {
    op: row.op,
    oldLine: row.oldLine ?? null,
    newLine: row.newLine ?? null,
    text: stripEol(rawText),
    rawText,
  };
}

export function buildSplitRows(unified: readonly UnifiedDiffLine[]): SplitDiffRow[] {
  const rows: SplitDiffRow[] = [];
  let i = 0;
  while (i < unified.length) {
    const cur = unified[i];
    if (cur.op === 'equal') {
      rows.push({ left: cur, right: cur });
      i += 1;
      continue;
    }
    const dels: UnifiedDiffLine[] = [];
    const ins: UnifiedDiffLine[] = [];
    while (i < unified.length && unified[i].op !== 'equal') {
      if (unified[i].op === 'delete') dels.push(unified[i]);
      else ins.push(unified[i]);
      i += 1;
    }
    const n = Math.max(dels.length, ins.length);
    for (let k = 0; k < n; k += 1) {
      rows.push({ left: dels[k] ?? null, right: ins[k] ?? null });
    }
  }
  return rows;
}

export function parseSideBlocks(pages: readonly ReadChangeLinesData[]): ParsedDiffModel {
  const first = pages[0];
  if (!first) {
    return {
      oldExists: false,
      newExists: false,
      oldLength: 0,
      newLength: 0,
      eolChange: false,
      eolOnly: false,
      emptyFile: true,
      unified: [],
      split: [],
    };
  }
  const reason = pages.find((p) => p.mapping?.reason)?.mapping.reason;
  const counts = pages.find((p) => p.mapping?.counts)?.mapping.counts;
  const eolChange = pages.some((p) => p.mapping?.eolChange);
  const oldExists = first.oldExists;
  const newExists = first.newExists;
  const oldLength = first.oldLength;
  const newLength = first.newLength;

  if (reason) {
    return {
      oldExists,
      newExists,
      oldLength,
      newLength,
      counts,
      eolChange,
      eolOnly: false,
      emptyFile: oldLength === 0 && newLength === 0,
      uncountableReason: reason,
      unified: [],
      split: [],
    };
  }

  // Single-page pre-merged object rows (convenient for mocks and direct tests).
  const singlePageRows = first.mapping?.rows ?? [];
  if (
    pages.length === 1 &&
    singlePageRows.length > 0 &&
    singlePageRows.every((r) => !Array.isArray(r) && typeof r.text === 'string')
  ) {
    const unified = singlePageRows.map((r) => normalizeRow(r, new Uint8Array(0), 0));
    return finalizeDiffModel({ oldExists, newExists, oldLength, newLength, counts, eolChange, unified });
  }

  const oldPages = pages.filter((p) => p.side === 'old').sort((a, b) => a.offset - b.offset);
  const newPages = pages.filter((p) => p.side === 'new').sort((a, b) => a.offset - b.offset);

  const oldFullBytes = encoder.encode(oldPages.map((p) => p.text).join(''));
  const newFullBytes = encoder.encode(newPages.map((p) => p.text).join(''));
  const oldOrigin = oldPages[0]?.offset ?? 0;
  const newOrigin = newPages[0]?.offset ?? 0;

  const oldRows: UnifiedDiffLine[] = [];
  const newRows: UnifiedDiffLine[] = [];
  for (const p of oldPages) {
    for (const r of p.mapping?.rows ?? []) {
      oldRows.push(normalizeRow(r, oldFullBytes, oldOrigin));
    }
  }
  for (const p of newPages) {
    for (const r of p.mapping?.rows ?? []) {
      newRows.push(normalizeRow(r, newFullBytes, newOrigin));
    }
  }

  const unified: UnifiedDiffLine[] = [];
  let oi = 0;
  let ni = 0;
  while (oi < oldRows.length || ni < newRows.length) {
    let progressed = false;
    while (oi < oldRows.length && oldRows[oi].op === 'delete') {
      unified.push(oldRows[oi++]);
      progressed = true;
    }
    while (ni < newRows.length && newRows[ni].op === 'insert') {
      unified.push(newRows[ni++]);
      progressed = true;
    }
    if (oi < oldRows.length && ni < newRows.length && oldRows[oi].op === 'equal' && newRows[ni].op === 'equal') {
      unified.push(oldRows[oi]);
      oi += 1;
      ni += 1;
      progressed = true;
    } else if (oi < oldRows.length && oldRows[oi].op === 'equal') {
      unified.push(oldRows[oi++]);
      progressed = true;
    } else if (ni < newRows.length && newRows[ni].op === 'equal') {
      unified.push(newRows[ni++]);
      progressed = true;
    }
    if (!progressed) {
      if (oi < oldRows.length) unified.push(oldRows[oi++]);
      else if (ni < newRows.length) unified.push(newRows[ni++]);
    }
  }

  return finalizeDiffModel({ oldExists, newExists, oldLength, newLength, counts, eolChange, unified });
}

function finalizeDiffModel(input: {
  oldExists: boolean;
  newExists: boolean;
  oldLength: number;
  newLength: number;
  counts?: DiffCounts;
  eolChange: boolean;
  unified: UnifiedDiffLine[];
}): ParsedDiffModel {
  const { oldExists, newExists, oldLength, newLength, counts, eolChange, unified } = input;
  const emptyFile =
    (oldLength === 0 && newLength === 0) ||
    (!oldExists && newExists && newLength === 0) ||
    (oldExists && !newExists && oldLength === 0);
  let eolOnly = false;
  if (eolChange && oldExists && newExists) {
    const dels = unified.filter((r) => r.op === 'delete');
    const ins = unified.filter((r) => r.op === 'insert');
    eolOnly = dels.length === ins.length && dels.every((d, idx) => d.text === ins[idx].text);
  }
  return {
    oldExists,
    newExists,
    oldLength,
    newLength,
    counts,
    eolChange,
    eolOnly,
    emptyFile,
    unified,
    split: buildSplitRows(unified),
  };
}

export async function fetchAllDiffPages(
  fetchPage: (offset: number) => Promise<ReviewReply<ReadChangeLinesData>>,
  isStale: () => boolean,
  maxPages = 24
): Promise<{ ok: true; model: ParsedDiffModel; truncated: boolean } | { ok: false; code: string; error: string }> {
  const pages: ReadChangeLinesData[] = [];
  let offset = 0;
  let truncated = false;
  const seenOffsets = new Set<number>();

  for (let i = 0; i < maxPages; i += 1) {
    if (isStale()) return { ok: false, code: 'STALE_VIEW', error: '视图已切换' };
    if (seenOffsets.has(offset)) break;
    seenOffsets.add(offset);

    const res = await fetchPage(offset);
    if (isStale()) return { ok: false, code: 'STALE_VIEW', error: '视图已切换' };
    if (res.ok === false) return { ok: false, code: res.code, error: res.error };

    pages.push(res.data);
    if (res.data.mapping?.reason) break;
    if (res.data.next === null || res.data.next === undefined) break;
    offset = res.data.next;
    if (i === maxPages - 1) truncated = true;
  }

  return { ok: true, model: parseSideBlocks(pages), truncated };
}
