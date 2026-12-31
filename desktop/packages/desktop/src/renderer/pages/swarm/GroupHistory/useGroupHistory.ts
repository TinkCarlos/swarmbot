import { useCallback, useEffect, useRef, useState } from 'react';
import type { Msg, Session } from '../types';
import { callReview } from '../review/reviewApi';

type Page = { items: Msg[]; nextCursor?: string | null; revision: string; truncated: boolean };

async function page(groupId: string, beforeSeq?: string): Promise<Page> {
  const result = await callReview<Page>('readHistory', {
    groupId,
    view: 'workbench',
    limit: 50,
    ...(beforeSeq ? { beforeSeq } : {}),
  });
  if (result.ok === false) throw new Error(result.error);
  const data = result.data;
  if (data.truncated && (!data.nextCursor || data.nextCursor === beforeSeq)) {
    throw new Error('ReadHistory: invalid nextCursor');
  }
  return data;
}

export async function completeHistory(s: Session, current = () => true) {
  if (!s.pagedHistory) return s.messages;
  const pages = [];
  let cursor;
  do {
    const next: Page = await page(s.targetId, cursor);
    pages.push(next.items);
    cursor = next.nextCursor;
  } while (cursor && current());
  return pages.toReversed().flat();
}

// A turn can settle earlier stages in place. Refetch to its first loaded row.
// Use cursor identity, since migrated messages can have later seq but earlier dates.
async function refresh(id: string, old: Page | undefined, current: () => boolean) {
  const last = old?.items.at(-1);
  const anchor =
    old?.items.find((m) => m.status === 'running' || (last?.turnId && m.turnId === last.turnId))?.seq ?? last?.seq;
  let next = await page(id);
  if (!old || !anchor) return next;
  while (current() && next.nextCursor && !next.items.some((m) => m.seq === anchor)) {
    const older = await page(id, next.nextCursor);
    next = { ...older, items: [...older.items, ...next.items] };
  }
  if (!next.nextCursor) return next;
  const overlap = old.items.findIndex((m) => m.seq === next.nextCursor);
  if (overlap < 0) return next;
  return {
    ...next,
    nextCursor: old.nextCursor,
    truncated: old.truncated,
    items: [...old.items.slice(0, overlap), ...next.items],
  };
}

// Conversation is keyed by session ID. Ignore completions after a switch or a newer revision.
export function useGroupHistory(session: Session, revision?: string) {
  const groupId = session.pagedHistory ? session.targetId : undefined;
  const [history, setHistory] = useState<Page>();
  const latest = useRef<Page | undefined>(undefined);
  const [loading, setLoading] = useState(false);
  const [failure, setFailure] = useState<{ older: boolean; error: string }>();
  const [retry, setRetry] = useState(0);
  const pending = useRef(false);
  const requestedOlder = useRef(false);
  const generation = useRef(0);

  useEffect(() => {
    if (!groupId) return;
    const token = ++generation.current;
    const current = () => token === generation.current;
    pending.current = true;
    setLoading(true);
    setFailure(undefined);
    void refresh(groupId, latest.current, current)
      .then(async (next) => {
        if (!current()) return;
        if (requestedOlder.current && next.nextCursor) {
          const older = await page(groupId, next.nextCursor);
          if (!current()) return;
          next = { ...older, items: [...older.items, ...next.items] };
        }
        requestedOlder.current = false;
        latest.current = next;
        setHistory(next);
      })
      .catch((e) => {
        if (current()) setFailure({ older: false, error: String(e) });
      })
      .finally(() => {
        if (current()) {
          pending.current = false;
          setLoading(false);
        }
      });
    return () => {
      generation.current++;
    };
  }, [groupId, revision, session.latestSeq, session.status, session.lastIntent, retry]);

  const older = useCallback(async () => {
    const prev = latest.current;
    if (!groupId || !prev?.nextCursor) return;
    requestedOlder.current = true;
    if (pending.current) return;
    const token = generation.current;
    pending.current = true;
    setLoading(true);
    setFailure(undefined);
    try {
      const data = await page(groupId, prev.nextCursor);
      if (token !== generation.current) return;
      requestedOlder.current = false;
      const next = { ...data, items: [...data.items, ...prev.items] };
      latest.current = next;
      setHistory(next);
    } catch (e) {
      if (token === generation.current) setFailure({ older: true, error: String(e) });
    } finally {
      if (token === generation.current) {
        pending.current = false;
        setLoading(false);
      }
    }
  }, [groupId]);

  return {
    messages: history?.items ?? session.messages,
    hasMore: Boolean(history?.nextCursor),
    loading: loading || Boolean(groupId && !history && !failure),
    error: failure?.error,
    load: failure && !failure.older ? () => setRetry((n) => n + 1) : older,
  };
}
