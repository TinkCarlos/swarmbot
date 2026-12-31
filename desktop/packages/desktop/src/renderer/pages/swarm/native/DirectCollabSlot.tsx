import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Button, Checkbox, Input, Select, Tag } from '@arco-design/web-react';
import { Close, EveryUser, FolderOpen } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import type {
  Bot,
  DirectHistoryItem,
  DirectSnapshotData,
  DirectSubmitData,
  Directory,
  EnterCollaborationData,
  ListBotsData,
} from '../types';

export interface DirectCollabSlotProps {
  conversationId: string;
  title?: string;
  workspace?: string;
  projectId?: string;
  hideSendBox?: boolean;
  isLegacyReadOnly?: boolean;
}

const TERMINAL_STATUSES = new Set(['completed', 'partial', 'failed', 'stopped']);

export const DirectCollabSlot: React.FC<DirectCollabSlotProps> = ({
  conversationId,
  title,
  projectId,
  hideSendBox,
  isLegacyReadOnly,
}) => {
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const tr = useCallback((cn: string, en: string) => (zh ? cn : en), [zh]);
  const triggerRef = useRef<HTMLDivElement>(null);

  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [bots, setBots] = useState<Bot[]>([]);
  const [selectedBotId, setSelectedBotId] = useState('');
  const [allowedBotIds, setAllowedBotIds] = useState<string[]>([]);
  const selectedAgent = bots.find(b => b.id === selectedBotId)?.agent;
  const singleRecipient = selectedAgent === 'direct' || selectedAgent === 'dsh';
  const [task, setTask] = useState('');
  const [dirGrant, setDirGrant] = useState<Directory | null>(null);
  const [activeTurn, setActiveTurn] = useState<DirectSubmitData | null>(null);
  const [snapshot, setSnapshot] = useState<DirectSnapshotData | null>(null);
  const [history, setHistory] = useState<DirectHistoryItem[]>([]);
  const [error, setError] = useState('');
  const [anchorRect, setAnchorRect] = useState<{ top: number; right: number } | null>(null);

  const hostRefRef = useRef(conversationId);
  hostRefRef.current = conversationId;
  const genRef = useRef(0);
  const enteredLeaseRef = useRef<string | null>(null);
  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearPollTimer = useCallback(() => {
    if (pollTimerRef.current) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const isCurrentHost = useCallback(
    (expectedHost: string, expectedGen: number) =>
      genRef.current === expectedGen && hostRefRef.current === expectedHost,
    []
  );

  // Strict hostRef lease lifecycle: switching conversationId or unmounting
  // invalidates in-flight results and releases the previous host lease.
  useEffect(() => {
    genRef.current += 1;
    clearPollTimer();
    setOpen(false);
    setLoading(false);
    setSubmitting(false);
    setStopping(false);
    setBots([]);
    setSelectedBotId('');
    setAllowedBotIds([]);
    setTask('');
    setDirGrant(null);
    setActiveTurn(null);
    setSnapshot(null);
    setHistory([]);
    setError('');

    const hostAtMount = conversationId;
    return () => {
      genRef.current += 1;
      clearPollTimer();
      const leased = enteredLeaseRef.current;
      if (leased && leased === hostAtMount) {
        enteredLeaseRef.current = null;
        void window.swarm?.collab?.('enterCollaboration', {
          active: false,
          mode: 'delegate',
          hostRef: leased,
        }).catch((): void => undefined);
      }
    };
  }, [conversationId, clearPollTimer]);

  const pollSnapshot = useCallback(
    async (directTurnId: string, expectedHost: string, expectedGen: number) => {
      const collab = window.swarm?.collab;
      if (!collab || !isCurrentHost(expectedHost, expectedGen)) return;
      const res = await collab<DirectSnapshotData>('directSnapshot', { directTurnId });
      if (!isCurrentHost(expectedHost, expectedGen)) return;
      if (res.ok === false) {
        setError(res.error);
        return;
      }
      setSnapshot(res.data);
      if (!TERMINAL_STATUSES.has(res.data.turn.status)) {
        clearPollTimer();
        pollTimerRef.current = setTimeout(() => {
          void pollSnapshot(directTurnId, expectedHost, expectedGen);
        }, 800);
      }
    },
    [clearPollTimer, isCurrentHost]
  );

  const loadPanelData = useCallback(async () => {
    const collab = window.swarm?.collab;
    if (!collab) return;
    const targetHost = conversationId;
    const targetGen = genRef.current;
    setLoading(true);
    setError('');
    const histPromise = collab<{ items: DirectHistoryItem[] }>('directHistory', {
      hostRef: targetHost,
      limit: 5,
    })
      .then((histRes) => {
        if (!isCurrentHost(targetHost, targetGen)) return;
        if (histRes.ok) {
          const items = histRes.data.items ?? [];
          setHistory(items);
          if (items.length > 0 && !activeTurn) {
            void pollSnapshot(items[0].directTurnId, targetHost, targetGen);
          }
        }
      })
      .catch((): void => undefined);

    try {
      const botsRes = await collab<ListBotsData>('listBots', { includeDisabled: false });
      if (!isCurrentHost(targetHost, targetGen)) return;
      if (botsRes.ok === false) {
        setError(botsRes.error);
        return;
      }
      const availableBots = botsRes.data.bots ?? [];
      setBots(availableBots);
      if (availableBots.length > 0) {
        setSelectedBotId((prev) =>
          prev && availableBots.some((b) => b.id === prev) ? prev : availableBots[0].id
        );
        setAllowedBotIds((prev) => {
          const valid = prev.filter((id) => availableBots.some((b) => b.id === id));
          return valid.length > 0 ? valid : availableBots.map((b) => b.id);
        });
      }
    } finally {
      if (isCurrentHost(targetHost, targetGen)) {
        setLoading(false);
      }
    }
    void histPromise;
  }, [activeTurn, conversationId, isCurrentHost, pollSnapshot]);

  const toggleOpen = useCallback(() => {
    setOpen((prev) => {
      const next = !prev;
      if (next) {
        const rect = triggerRef.current?.getBoundingClientRect();
        if (rect) {
          setAnchorRect({
            top: Math.max(44, rect.bottom + 8),
            right: Math.max(12, window.innerWidth - rect.right),
          });
        } else {
          setAnchorRect({ top: 52, right: 16 });
        }
        void loadPanelData();
      }
      return next;
    });
  }, [loadPanelData]);

  const handleChooseDir = useCallback(async () => {
    if (!window.swarm?.choose) return;
    const targetHost = conversationId;
    const targetGen = genRef.current;
    const chosen = await window.swarm.choose();
    if (!isCurrentHost(targetHost, targetGen)) return;
    if (chosen) setDirGrant(chosen);
  }, [conversationId, isCurrentHost]);

  const handleSubmit = useCallback(async () => {
    const collab = window.swarm?.collab;
    if (!collab || submitting) return;
    const trimmed = task.trim();
    if (!trimmed) {
      setError(tr('请输入协作委派任务内容', 'Please enter a delegation task'));
      return;
    }
    if (!selectedBotId) {
      setError(tr('请先选择主控 Bot', 'Please select a controller bot'));
      return;
    }
    const members = !singleRecipient && allowedBotIds.length > 0 ? allowedBotIds : [selectedBotId];
    const targetHost = conversationId;
    const targetGen = genRef.current;

    setSubmitting(true);
    setError('');
    try {
      const enterBody: Record<string, unknown> = {
        active: true,
        mode: 'delegate',
        hostRef: targetHost,
        ...(title?.trim() ? { title: title.trim() } : {}),
        ...(projectId ? { projectRef: projectId } : {}),
        ...(dirGrant ? { directory: dirGrant.ref } : {}),
      };
      const enterRes = await collab<EnterCollaborationData>('enterCollaboration', enterBody);
      if (!isCurrentHost(targetHost, targetGen)) return;
      if (enterRes.ok === false) {
        setError(enterRes.error);
        return;
      }
      enteredLeaseRef.current = targetHost;
      setDirGrant(null);

      const submitBody: Record<string, unknown> = {
        hostRef: targetHost,
        controllerRef: selectedBotId,
        allowedBotIds: members,
        task: trimmed,
        ...(projectId ? { projectId } : {}),
        ...(enterRes.data.rootGrantRef ? { rootGrantRef: enterRes.data.rootGrantRef } : {}),
        ...(enterRes.data.grantEpoch ? { grantEpoch: enterRes.data.grantEpoch } : {}),
      };
      const intentId = crypto.randomUUID();
      const submitRes = await collab<DirectSubmitData>('delegateSubmit', submitBody, intentId);
      if (!isCurrentHost(targetHost, targetGen)) return;
      if (submitRes.ok === false) {
        setError(submitRes.error);
        return;
      }
      setActiveTurn(submitRes.data);
      setTask('');
      void pollSnapshot(submitRes.data.directTurnId, targetHost, targetGen);
    } finally {
      if (isCurrentHost(targetHost, targetGen)) {
        setSubmitting(false);
      }
    }
  }, [allowedBotIds, conversationId, dirGrant, isCurrentHost, pollSnapshot, projectId, selectedBotId, singleRecipient, submitting, task, title, tr]);

  const handleStop = useCallback(async () => {
    const collab = window.swarm?.collab;
    const directTurnId = snapshot?.turn.directTurnId ?? activeTurn?.directTurnId;
    if (!collab || !directTurnId || stopping) return;
    const targetHost = conversationId;
    const targetGen = genRef.current;
    setStopping(true);
    try {
      const stopRes = await collab('stopDirect', { directTurnId }, crypto.randomUUID());
      if (!isCurrentHost(targetHost, targetGen)) return;
      if (stopRes.ok === false) {
        setError(stopRes.error);
        return;
      }
      void pollSnapshot(directTurnId, targetHost, targetGen);
    } finally {
      if (isCurrentHost(targetHost, targetGen)) {
        setStopping(false);
      }
    }
  }, [activeTurn?.directTurnId, conversationId, isCurrentHost, pollSnapshot, snapshot?.turn.directTurnId, stopping]);

  const currentStatus = snapshot?.turn.status ?? activeTurn?.status;
  const isRunning = currentStatus === 'running' || currentStatus === 'stopping';
  const latestRunSummary = useMemo(() => {
    if (!snapshot?.runs?.length) return '';
    return snapshot.runs
      .map((r) => r.handoff?.summary || r.terminalReceipt?.summary)
      .filter((s): s is string => Boolean(s && s.trim()))
      .join('\n\n');
  }, [snapshot]);

  if (typeof window === 'undefined' || !window.swarm?.collab || !conversationId || hideSendBox || isLegacyReadOnly) {
    return null;
  }

  return (
    <div ref={triggerRef} className='shrink-0 inline-flex items-center'>
      <Button
        size='mini'
        type='outline'
        data-testid='direct-collab-trigger'
        data-host-ref={conversationId}
        aria-expanded={open}
        icon={<EveryUser theme='outline' size='14' />}
        onClick={toggleOpen}
      >
        {tr('协作委派', 'Collaborate')}
      </Button>

      {open &&
        createPortal(
          <div
            data-testid='direct-collab-card'
            data-host-ref={conversationId}
            role='dialog'
            aria-label={tr('单聊协作委派', 'Single-chat collaboration delegation')}
            className='fixed z-1000 w-376px max-w-[calc(100vw-24px)] rounded-12px border border-solid border-[var(--border-base)] bg-[var(--bg-base)] p-14px text-13px text-[var(--text-primary)]'
            style={{
              top: `${anchorRect?.top ?? 52}px`,
              right: `${anchorRect?.right ?? 16}px`,
              boxShadow: 'var(--mira-shadow-pop, 0 10px 28px rgba(15, 23, 42, 0.12))',
            }}
          >
            <div className='flex items-center justify-between gap-8px pb-10px mb-10px border-b border-solid border-[var(--border-light)] border-t-0 border-x-0'>
              <div className='flex items-center gap-8px font-semibold text-13.5px'>
                <span className='size-24px rd-6px bg-[var(--bg-active)] text-[var(--primary)] inline-flex items-center justify-center'>
                  <EveryUser theme='outline' size='14' />
                </span>
                <span>{tr('多 Bot 协作委派', 'Multi-Bot Delegation')}</span>
                <Tag size='small' data-testid='direct-collab-host-tag'>
                  {conversationId.slice(0, 8)}
                </Tag>
              </div>
              <Button
                size='mini'
                type='text'
                aria-label={tr('关闭', 'Close')}
                icon={<Close size='14' />}
                onClick={() => setOpen(false)}
              />
            </div>

            {error && (
              <div
                role='alert'
                data-testid='direct-collab-error'
                className='mb-8px rounded-8px bg-[var(--danger-1)] px-8px py-6px text-12px text-[var(--danger-6)]'
              >
                {error}
              </div>
            )}

            <div className='flex flex-col gap-8px'>
              <div>
                <div className='text-12px text-[var(--text-secondary)] mb-4px'>
                  {tr('主控 Bot', 'Controller Bot')}
                </div>
                <Select
                  size='small'
                  data-testid='direct-collab-controller'
                  placeholder={loading ? tr('加载中…', 'Loading…') : tr('选择 Bot', 'Select Bot')}
                  value={selectedBotId || undefined}
                  onChange={(val) => setSelectedBotId(String(val))}
                  options={bots.map((b) => ({ label: `${b.name} (${b.agent})`, value: b.id }))}
                  className='w-full'
                />
              </div>

              {singleRecipient ? (
                <div className='text-12px text-t-secondary'>
                  {tr('此 Bot 仅接收当前任务，不调用其他成员。', 'This Bot handles the task without calling other members.')}
                </div>
              ) : bots.length > 0 && (
                <div>
                  <div className='text-12px text-[var(--text-secondary)] mb-4px'>
                    {tr('允许协作成员', 'Allowed Peers')}
                  </div>
                  <Checkbox.Group
                    value={allowedBotIds}
                    onChange={(vals) => setAllowedBotIds(vals.map(String))}
                    className='flex flex-wrap gap-6px'
                  >
                    {bots.map((b) => (
                      <Checkbox key={b.id} value={b.id}>
                        <span className='text-12px'>{b.name}</span>
                      </Checkbox>
                    ))}
                  </Checkbox.Group>
                </div>
              )}

              <div>
                <div className='text-12px text-[var(--text-secondary)] mb-4px'>
                  {tr('委派任务', 'Delegation Task')}
                </div>
                <Input.TextArea
                  data-testid='direct-collab-task'
                  value={task}
                  onChange={setTask}
                  autoSize={{ minRows: 2, maxRows: 4 }}
                  placeholder={tr('输入需要协作完成的任务目标…', 'Describe the task to delegate…')}
                />
              </div>

              <div className='flex items-center justify-between gap-8px'>
                <Button
                  size='mini'
                  type='text'
                  icon={<FolderOpen size='14' />}
                  onClick={() => void handleChooseDir()}
                >
                  {dirGrant ? dirGrant.label : tr('授权工作目录（可选）', 'Grant workspace (optional)')}
                </Button>
                <div className='flex items-center gap-6px'>
                  {isRunning && (
                    <Button
                      size='mini'
                      status='danger'
                      data-testid='direct-collab-stop'
                      loading={stopping}
                      onClick={() => void handleStop()}
                    >
                      {tr('停止', 'Stop')}
                    </Button>
                  )}
                  <Button
                    size='mini'
                    type='primary'
                    data-testid='direct-collab-submit'
                    loading={submitting}
                    disabled={loading || bots.length === 0 || !task.trim()}
                    onClick={() => void handleSubmit()}
                  >
                    {tr('发起委派', 'Delegate')}
                  </Button>
                </div>
              </div>

              {(snapshot || activeTurn) && (
                <div
                  data-testid='direct-collab-status'
                  className='mt-4px rounded-8px border border-solid border-[var(--border-base)] bg-[var(--bg-1)] p-8px text-12px'
                >
                  <div className='flex items-center justify-between gap-6px'>
                    <span className='font-medium'>
                      {tr('当前委派', 'Active Delegation')}
                    </span>
                    <Tag size='small' color={currentStatus === 'completed' ? 'green' : currentStatus === 'failed' ? 'red' : 'arcoblue'}>
                      {currentStatus}
                    </Tag>
                  </div>
                  {snapshot && (
                    <div className='mt-4px text-[var(--text-secondary)]'>
                      {tr(`运行数: ${snapshot.runs.length}`, `Runs: ${snapshot.runs.length}`)}
                    </div>
                  )}
                  {latestRunSummary && (
                    <div className='mt-6px whitespace-pre-wrap break-words max-h-140px overflow-y-auto'>
                      {latestRunSummary}
                    </div>
                  )}
                </div>
              )}

              {!snapshot && history.length > 0 && (
                <div className='mt-4px text-12px text-[var(--text-secondary)]'>
                  {tr(`最近委派 ${history.length} 条`, `${history.length} recent delegations`)}
                </div>
              )}
            </div>
          </div>,
          document.body
        )}
    </div>
  );
};

export default DirectCollabSlot;
