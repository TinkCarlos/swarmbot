import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button } from '@arco-design/web-react';
import { Close, Left } from '@icon-park/react';
import type {
  Bot,
  DirectSnapshotData,
  Group,
  GroupBinding,
  PreparedAttachment,
  ReadSnapshotData,
  ReviewFileEntry,
  ReviewTabKey,
  Session,
  TurnSummary,
} from '../types';
import { useWords } from '../words';
import { ChangesTab } from './ChangesTab';
import { FilesTab } from './FilesTab';
import type { DiffTarget } from './LineDiffPane';
import { ReceiptsTab } from './ReceiptsTab';
import { TopologyTab } from './TopologyTab';
import { callCollab, callReview } from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  session: Session;
  group?: Group;
  bots: Bot[];
  tab: ReviewTabKey;
  onTabChange: (tab: ReviewTabKey) => void;
  compact: boolean;
  onClose: () => void;
  selectedTurnId?: string;
  onSelectTurn: (turnId: string) => void;
  highlightedRunId?: string;
  viewEpoch: number;
  attachmentCount: number;
  retainedAssetIds?: string[];
  workspaceScopeCount: number;
  onOpenSettings: () => void;
  onOpenFilePreview: (entry: ReviewFileEntry, binding?: GroupBinding) => void;
  onOpenDiff: (target: DiffTarget, title: string) => void;
  onAddAttachment: (relativePath: string, attachment: PreparedAttachment) => void;
  onAddWorkspaceScope: (paths: string[], totalBytes: number) => void;
  onLocateMessage: (runId: string) => void;
  onFocusRunInTopology: (runId: string) => void;
  onFocusRunInChanges: (runId: string) => void;
  onRefreshSession?: () => void;
};

export function ReviewDrawer({
  session,
  group,
  bots,
  tab,
  onTabChange,
  compact,
  onClose,
  selectedTurnId,
  onSelectTurn,
  highlightedRunId,
  viewEpoch,
  attachmentCount,
  retainedAssetIds,
  workspaceScopeCount,
  onOpenSettings,
  onOpenFilePreview,
  onOpenDiff,
  onAddAttachment,
  onAddWorkspaceScope,
  onLocateMessage,
  onFocusRunInTopology,
  onFocusRunInChanges,
  onRefreshSession,
}: Props) {
  const t = useWords();
  const isDirect = session.kind === 'bot';
  const groupId = isDirect ? undefined : group?.id || session.targetId;
  const binding = isDirect ? undefined : group?.binding;
  const hasWorkspace = Boolean(binding || group?.projectId || session.workspace);
  const [snapshot, setSnapshot] = useState<ReadSnapshotData | null>(null);
  const [directSnapshot, setDirectSnapshot] = useState<DirectSnapshotData | null>(null);
  const epochRef = useRef(viewEpoch);
  const snapshotRead = useRef<{ key: string } | null>(null);
  epochRef.current = viewEpoch;
  const lastDirectTurn = isDirect ? session.messages.findLast((m) => m.turnId)?.turnId : undefined;

  useEffect(() => {
    setSnapshot(null);
    setDirectSnapshot(null);
    return () => { snapshotRead.current = null; };
  }, [groupId, isDirect, session.id, binding?.bindingEpoch, binding?.directoryIdentity, viewEpoch]);

  const loadSnapshot = useCallback(
    async (turnOverride?: string) => {
      const startEpoch = epochRef.current;
      const turn = turnOverride ?? selectedTurnId ?? (isDirect ? lastDirectTurn : group?.activeTurnId);
      if (isDirect ? !turn : !groupId) return;
      // Coalesce slow polls, but allow a final-state read to supersede a running snapshot.
      const key = JSON.stringify([startEpoch, groupId, turn, session.status, session.messages.length]);
      if (snapshotRead.current?.key === key) return;
      const request = { key };
      snapshotRead.current = request;
      try {
        if (isDirect) {
          const res = await callCollab<DirectSnapshotData>('directSnapshot', { directTurnId: turn });
          if (snapshotRead.current !== request || !res.ok || res.data.turn.directTurnId !== turn) return;
          setDirectSnapshot(res.data);
          if (!selectedTurnId) onSelectTurn(res.data.turn.directTurnId);
          return;
        }
        const res = await callReview<ReadSnapshotData>('readSnapshot', {
          groupId,
          ...(turn ? { turnId: turn } : {}),
          limit: 50,
        });
        if (snapshotRead.current !== request || !res.ok) return;
        setSnapshot(res.data);
        if (!selectedTurnId) {
          const autoTurn = res.data.selectedTurn?.turn.id || res.data.activeTurns[0]?.id || res.data.recentTurns[0]?.id;
          if (autoTurn) onSelectTurn(autoTurn);
        }
      } finally {
        if (snapshotRead.current === request) snapshotRead.current = null;
      }
    },
    [lastDirectTurn, group?.activeTurnId, groupId, isDirect, onSelectTurn, selectedTurnId, session.status, session.messages.length]
  );

  useEffect(() => {
    void loadSnapshot();
  }, [loadSnapshot, viewEpoch, session.messages.length, session.status]);

  const turns = useMemo<TurnSummary[]>(() => {
    if (isDirect) {
      const byId = new Map<string, TurnSummary>();
      if (directSnapshot?.turn) {
        byId.set(directSnapshot.turn.directTurnId, {
          id: directSnapshot.turn.directTurnId,
          groupId: '',
          status: directSnapshot.turn.status,
          cancelEpoch: directSnapshot.turn.cancelEpoch,
          stopId: directSnapshot.turn.stopId,
        });
      }
      for (const m of session.messages) {
        if (m.turnId && !byId.has(m.turnId)) {
          byId.set(m.turnId, { id: m.turnId, groupId: '', status: m.status || session.status });
        }
      }
      return Array.from(byId.values());
    }
    const byId = new Map<string, TurnSummary>();
    for (const item of snapshot?.activeTurns ?? []) byId.set(item.id, item);
    for (const item of snapshot?.recentTurns ?? []) if (!byId.has(item.id)) byId.set(item.id, item);
    if (snapshot?.selectedTurn?.turn && !byId.has(snapshot.selectedTurn.turn.id)) {
      byId.set(snapshot.selectedTurn.turn.id, snapshot.selectedTurn.turn);
    }
    for (const m of session.messages) {
      if (m.turnId && !byId.has(m.turnId)) {
        byId.set(m.turnId, { id: m.turnId, groupId: groupId || '', status: m.status || session.status });
      }
    }
    return Array.from(byId.values());
  }, [directSnapshot?.turn, groupId, isDirect, session.messages, session.status, snapshot]);

  const activeTurnId = selectedTurnId || (isDirect ? turns[0]?.id : group?.activeTurnId || turns[0]?.id);
  const activeDirectTurnId = isDirect ? activeTurnId : undefined;

  const rootRunId = useMemo(() => {
    if (isDirect) {
      const snapRoot = directSnapshot?.turn.directTurnId === activeTurnId && directSnapshot?.runs[0]?.rootRunId;
      if (snapRoot) return snapRoot;
    } else {
      const snapRoot = snapshot?.selectedTurn?.turn.id === activeTurnId && snapshot?.selectedTurn?.runs[0]?.rootRunId;
      if (snapRoot) return snapRoot;
    }
    const msgMatch = session.messages.findLast((m) => (!activeTurnId || m.turnId === activeTurnId) && (m.rootRunId || m.runId));
    return msgMatch?.rootRunId || msgMatch?.runId;
  }, [activeTurnId, directSnapshot, isDirect, session.messages, snapshot?.selectedTurn]);

  const tabItems: Array<{ key: ReviewTabKey; label: string }> = isDirect
    ? [
        { key: 'changes', label: t.reviewChanges },
        { key: 'topology', label: t.reviewTopology },
        { key: 'receipts', label: t.reviewReceipts },
      ]
    : [
        { key: 'files', label: t.reviewFiles },
        { key: 'changes', label: t.reviewChanges },
        { key: 'topology', label: t.reviewTopology },
        { key: 'receipts', label: t.reviewReceipts },
      ];
  const activeTab: ReviewTabKey = isDirect && tab === 'files' ? 'changes' : tab;

  return (
    <aside
      className={css.drawer}
      data-compact={compact}
      data-testid='review-drawer'
      aria-label={t.reviewPanel}
    >
      <div className={css.drawerHead}>
        {compact && (
          <Button size='mini' type='text' icon={<Left size={14} />} onClick={onClose}>
            {t.backToChat}
          </Button>
        )}
        <div className={css.tabBar} role='tablist' aria-label={t.reviewPanel}>
          {tabItems.map((item) => (
            <Button
              key={item.key}
              type='text'
              role='tab'
              className={css.tabBtn}
              aria-selected={activeTab === item.key}
              onClick={() => onTabChange(item.key)}
            >
              {item.label}
            </Button>
          ))}
        </div>
        <Button
          size='mini'
          type='text'
          aria-label={t.closeDrawer}
          title={t.closeDrawer}
          icon={<Close size={14} />}
          onClick={onClose}
        />
      </div>

      {activeTab === 'files' && !isDirect && groupId && (
        <FilesTab
          groupId={groupId}
          binding={binding}
          hasWorkspace={hasWorkspace}
          viewEpoch={viewEpoch}
          attachmentCount={attachmentCount}
          retainedAssetIds={retainedAssetIds}
          workspaceScopeCount={workspaceScopeCount}
          onOpenSettings={onOpenSettings}
          onOpenPreview={onOpenFilePreview}
          onAddAttachment={onAddAttachment}
          onAddWorkspaceScope={onAddWorkspaceScope}
        />
      )}

      {activeTab === 'changes' && (
        <ChangesTab
          groupId={groupId}
          directTurnId={activeDirectTurnId}
          binding={binding}
          bots={bots}
          turns={turns}
          selectedTurnId={activeTurnId}
          onSelectTurn={(id) => {
            onSelectTurn(id);
            void loadSnapshot(id);
          }}
          highlightedRunId={highlightedRunId}
          viewEpoch={viewEpoch}
          onOpenDiff={onOpenDiff}
          onLocateRun={onFocusRunInTopology}
          onPublished={() => {
            void loadSnapshot(activeTurnId);
            onRefreshSession?.();
          }}
        />
      )}

      {activeTab === 'topology' && (
        <div className={css.bodyFlush}>
          <TopologyTab
            group={isDirect ? undefined : group}
            directTurnId={activeDirectTurnId}
            directSnapshot={isDirect ? directSnapshot : null}
            onRefreshDirect={() => void loadSnapshot(activeTurnId)}
            bots={bots}
            turnId={activeTurnId}
            rootRunId={rootRunId}
            running={session.status === 'running' || session.status === 'stopping'}
            highlightedRunId={highlightedRunId}
            viewEpoch={viewEpoch}
            onLocateMessage={onLocateMessage}
            onInspectChanges={onFocusRunInChanges}
            onReplaced={() => {
              void loadSnapshot(activeTurnId);
              onRefreshSession?.();
            }}
          />
        </div>
      )}

      {activeTab === 'receipts' && (
        <ReceiptsTab
          groupId={groupId}
          directTurnId={activeDirectTurnId}
          bots={bots}
          snapshot={snapshot}
          directSnapshot={isDirect ? directSnapshot : null}
          turns={turns}
          selectedTurnId={activeTurnId}
          onSelectTurn={(id) => {
            onSelectTurn(id);
            void loadSnapshot(id);
          }}
          viewEpoch={viewEpoch}
          onRefreshSnapshot={() => void loadSnapshot(activeTurnId)}
          onLocateMessage={onLocateMessage}
          onLocateNode={onFocusRunInTopology}
          onInspectChanges={onFocusRunInChanges}
        />
      )}
    </aside>
  );
}
