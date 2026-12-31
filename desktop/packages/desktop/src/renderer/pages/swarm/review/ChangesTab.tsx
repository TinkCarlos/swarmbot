import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button, Modal, Select, Spin } from '@arco-design/web-react';
import { Refresh } from '@icon-park/react';
import type {
  Bot,
  ChangeRunItem,
  ChangesData,
  GitChangeEntry,
  GitChangesData,
  GitSection,
  GroupBinding,
  TurnSummary,
  WorkbenchDeliveryData,
  WorkspacePatchConfirmData,
  WorkspacePatchDiscardData,
  WorkspacePatchPrepareData,
} from '../types';
import { useWords } from '../words';
import type { DiffTarget } from './LineDiffPane';
import {
  callCollab,
  callReview,
  changeFilePath,
  changeFileUncountable,
  runKeyIdentity,
} from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  groupId?: string;
  directTurnId?: string;
  binding?: GroupBinding;
  bots: Bot[];
  turns: TurnSummary[];
  selectedTurnId?: string;
  onSelectTurn: (turnId: string) => void;
  highlightedRunId?: string;
  viewEpoch: number;
  onOpenDiff: (target: DiffTarget, title: string) => void;
  onLocateRun?: (runId: string) => void;
  readOnlyView?: 'git' | 'turn';
  onPublished?: () => void;
};

type ApprovalSession = {
  item: ChangeRunItem;
  ticket: WorkspacePatchPrepareData;
  issuedAt: number;
  confirmIntentId: string;
  state: 'ready' | 'confirming' | 'applied' | 'unknown' | 'error';
  result?: WorkspacePatchConfirmData;
  errorText?: string;
};

const GIT_SECTION_ORDER: GitSection[] = ['staged', 'unstaged', 'untracked', 'conflict'];

function availabilityText(code: string): string {
  switch (code) {
    case 'available':
      return '可审阅';
    case 'running':
      return '运行中';
    case 'no_changes':
      return '无改动';
    case 'no_artifact':
      return '无补丁工件';
    case 'gc_cleaned':
      return '工件已清理 (GC)';
    case 'unavailable':
      return '工件不可用';
    case 'corrupt':
      return '工件校验异常';
    case 'unknown':
      return '状态待核实';
    default:
      return code;
  }
}

function isUnknownOutcomeCode(code: string): boolean {
  return (
    code === 'OUTCOME_UNKNOWN' ||
    code === 'WORKSPACE_UNKNOWN' ||
    code === 'TRANSPORT_ERROR' ||
    code === 'TIMEOUT' ||
    code === 'STORAGE_BUSY'
  );
}

export function ChangesTab({
  groupId,
  directTurnId,
  binding,
  bots,
  turns,
  selectedTurnId,
  onSelectTurn,
  highlightedRunId,
  viewEpoch,
  onOpenDiff,
  onLocateRun,
  readOnlyView,
  onPublished,
}: Props) {
  const t = useWords();
  const isDirect = Boolean(directTurnId);
  const [view, setView] = useState<'turn' | 'git'>(readOnlyView ?? 'turn');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<{ code: string; message: string } | null>(null);
  const [items, setItems] = useState<ChangeRunItem[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);

  const [gitLoading, setGitLoading] = useState(false);
  const [gitError, setGitError] = useState<{ code: string; message: string } | null>(null);
  type GitRow = GitChangeEntry & { pageSnapshot: string };
  const [gitData, setGitData] = useState<(Omit<GitChangesData, 'entries'> & { entries: GitRow[] }) | null>(null);

  const [preparingKey, setPreparingKey] = useState<string | null>(null);
  const [approval, setApproval] = useState<ApprovalSession | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [actionBusy, setActionBusy] = useState(false);
  const [deliveryModal, setDeliveryModal] = useState<{
    loading: boolean;
    confirmBusy: boolean;
    runId?: string;
    preview?: WorkbenchDeliveryData;
    donePath?: string;
    deduplicated?: boolean;
    error?: string;
  } | null>(null);

  const epochRef = useRef(viewEpoch);
  epochRef.current = viewEpoch;
  const bindingRef = useRef(binding);
  bindingRef.current = binding;
  const gitReqSeqRef = useRef(0);
  const turnReqSeqRef = useRef(0);
  const botMap = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);

  useEffect(() => {
    if (isDirect && view === 'git') setView('turn');
  }, [isDirect, view]);

  useEffect(() => {
    setItems([]);
    setNextCursor(null);
    setError(null);
    setGitData(null);
    setGitError(null);
    setApproval(null);
    setDeliveryModal(null);
  }, [groupId, directTurnId, selectedTurnId, binding?.bindingEpoch, binding?.directoryIdentity, viewEpoch]);

  useEffect(() => {
    if (!approval || approval.state === 'applied') return;
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [approval]);

  const loadTurnChanges = useCallback(
    async (cursor?: string, append = false) => {
      const seq = ++turnReqSeqRef.current;
      const targetDirectId = directTurnId || (isDirect ? selectedTurnId : undefined);
      if (!targetDirectId && (!groupId || !selectedTurnId)) {
        setItems([]);
        setNextCursor(null);
        return;
      }
      const startEpoch = epochRef.current;
      setLoading(true);
      setError(null);
      const body: Record<string, unknown> = targetDirectId
        ? { directTurnId: targetDirectId, ...(cursor ? { cursor } : {}), limit: 20 }
        : { groupId, turnId: selectedTurnId, ...(cursor ? { cursor } : {}), limit: 20 };
      const res = await callReview<ChangesData>('changes', body);
      if (seq !== turnReqSeqRef.current) return;
      if (epochRef.current !== startEpoch) return;
      setLoading(false);
      if (res.ok === false) {
        setError({ code: res.code, message: res.error });
        return;
      }
      setItems((prev) => (append ? [...prev, ...res.data.items] : res.data.items));
      setNextCursor(res.data.next ?? null);
    },
    [directTurnId, groupId, isDirect, selectedTurnId]
  );

  const loadGit = useCallback(
    async (cursor?: string, append = false) => {
      if (isDirect || !groupId) return;
      const seq = ++gitReqSeqRef.current;
      const startEpoch = epochRef.current;
      setGitLoading(true);
      setGitError(null);
      try {
        const currentBinding = bindingRef.current;
        const res = await callReview<GitChangesData>('gitChanges', {
          groupId,
          ...(currentBinding && currentBinding.groupId === groupId ? { binding: currentBinding } : {}),
          ...(cursor ? { cursor } : {}),
          limit: 50,
        });
        if (epochRef.current !== startEpoch || gitReqSeqRef.current !== seq) return;
        if (res.ok === false) {
          setGitData(null);
          setGitError({ code: res.code, message: res.error });
          return;
        }
        // A Git snapshot owns only the entries returned on its page.
        const page = res.data.entries.map((entry) => ({ ...entry, pageSnapshot: res.data.snapshot }));
        setGitData((prev) => ({ ...res.data, entries: append && prev ? [...prev.entries, ...page] : page }));
      } finally {
        if (epochRef.current === startEpoch && gitReqSeqRef.current === seq) {
          setGitLoading(false);
        }
      }
    },
    [binding?.groupId, binding?.bindingEpoch, binding?.directoryIdentity, groupId, isDirect]
  );

  useEffect(() => {
    if (view === 'turn' || isDirect) void loadTurnChanges();
    else void loadGit();
  }, [isDirect, loadGit, loadTurnChanges, view, viewEpoch]);

  const scopeFields = (item: ChangeRunItem) =>
    'directTurnId' in item.runKey
      ? { directTurnId: item.runKey.directTurnId, runId: item.runKey.runId }
      : { groupId: item.runKey.groupId, turnId: item.runKey.turnId, runId: item.runKey.runId };

  const startPrepare = async (item: ChangeRunItem) => {
    if (!item.revision || preparingKey) return;
    const key = runKeyIdentity(item.runKey, item.slotEpoch);
    const startEpoch = epochRef.current;
    setPreparingKey(key);
    setError(null);
    const res = await callReview<WorkspacePatchPrepareData>('workspacePatch', {
      action: 'prepare',
      ...scopeFields(item),
      revision: item.revision,
    });
    if (epochRef.current !== startEpoch) return;
    setPreparingKey(null);
    if (res.ok === false) {
      setError({ code: res.code, message: res.error });
      return;
    }
    setApproval({
      item,
      ticket: res.data,
      issuedAt: Date.now(),
      confirmIntentId: crypto.randomUUID(),
      state: 'ready',
    });
  };

  const handleConfirmPublish = async () => {
    if (!approval || actionBusy) return;
    const { item, ticket, confirmIntentId } = approval;
    const startEpoch = epochRef.current;
    setActionBusy(true);
    setApproval((prev) => (prev ? { ...prev, state: 'confirming', errorText: undefined } : prev));
    const res = await callReview<WorkspacePatchConfirmData>(
      'workspacePatch',
      {
        action: 'confirm',
        ...scopeFields(item),
        patchId: ticket.patchId,
        sha256: ticket.sha256,
        reviewId: ticket.reviewId,
        applySeq: ticket.applySeq,
        confirm: true,
      },
      confirmIntentId
    );
    if (epochRef.current !== startEpoch) return;
    setActionBusy(false);
    if (res.ok === false) {
      setApproval((prev) =>
        prev
          ? {
              ...prev,
              state: isUnknownOutcomeCode(res.code) ? 'unknown' : 'error',
              errorText: `${res.code}: ${res.error}`,
            }
          : prev
      );
      return;
    }
    setApproval((prev) => (prev ? { ...prev, state: 'applied', result: res.data } : prev));
    onPublished?.();
    void loadTurnChanges();
  };

  const handleCheckStatus = async () => {
    if (!approval || actionBusy) return;
    const { item, ticket } = approval;
    const startEpoch = epochRef.current;
    setActionBusy(true);
    const res = await callReview<WorkspacePatchConfirmData>('workspacePatch', {
      action: 'status',
      ...scopeFields(item),
      patchId: ticket.patchId,
      sha256: ticket.sha256,
      applySeq: ticket.applySeq,
    });
    if (epochRef.current !== startEpoch) return;
    setActionBusy(false);
    if (res.ok === false) {
      setApproval((prev) => (prev ? { ...prev, errorText: `${res.code}: ${res.error}` } : prev));
      return;
    }
    setApproval((prev) =>
      prev
        ? {
            ...prev,
            state: res.data.publication === 'applied' ? 'applied' : 'unknown',
            result: res.data,
            errorText: undefined,
          }
        : prev
    );
    if (res.data.publication === 'applied') {
      onPublished?.();
      void loadTurnChanges();
    }
  };

  const handleRejectBatch = async () => {
    if (!approval || actionBusy) return;
    const { item, ticket } = approval;
    const startEpoch = epochRef.current;
    setActionBusy(true);
    const expired = Date.now() - approval.issuedAt >= ticket.expiresInMs;
    const res = await callReview<WorkspacePatchDiscardData>('workspacePatch', {
      action: 'discard',
      ...scopeFields(item),
      ...(expired ? { patchId: ticket.patchId } : { reviewId: ticket.reviewId }),
      rejectBatch: true,
    });
    if (epochRef.current !== startEpoch) return;
    setActionBusy(false);
    if (res.ok === false) {
      setApproval((prev) => (prev ? { ...prev, errorText: `${res.code}: ${res.error}` } : prev));
      return;
    }
    setApproval(null);
    void loadTurnChanges();
  };

  const handleCancelApproval = async () => {
    if (!approval) return;
    const current = approval;
    setApproval(null);
    if (current.state === 'ready' || current.state === 'error') {
      await callReview<WorkspacePatchDiscardData>('workspacePatch', {
        action: 'discard',
        ...scopeFields(current.item),
        reviewId: current.ticket.reviewId,
      });
    }
  };

  const remainingMs = approval ? Math.max(0, approval.ticket.expiresInMs - (nowMs - approval.issuedAt)) : 0;
  const remainingSec = Math.ceil(remainingMs / 1000);
  const ticketExpired = Boolean(approval && remainingMs <= 0 && approval.state === 'ready');

  const groupedGit = useMemo(() => {
    const map: Record<GitSection, GitRow[]> = {
      staged: [],
      unstaged: [],
      untracked: [],
      conflict: [],
    };
    for (const entry of gitData?.entries ?? []) {
      map[entry.section]?.push(entry);
    }
    return map;
  }, [gitData]);

  const gitSectionMeta = (section: GitSection) => {
    switch (section) {
      case 'staged':
        return { label: t.gitStaged, base: t.gitBaseStaged };
      case 'unstaged':
        return { label: t.gitUnstaged, base: t.gitBaseUnstaged };
      case 'untracked':
        return { label: t.gitUntracked, base: t.gitBaseUntracked };
      case 'conflict':
        return { label: t.gitConflict, base: t.gitBaseConflict };
    }
  };

  const startDeliveryPreview = async (runId?: string) => {
    const scopeBody: Record<string, unknown> = directTurnId
      ? { directTurnId }
      : groupId && selectedTurnId
        ? { groupId, turnId: selectedTurnId }
        : {};
    if (!Object.keys(scopeBody).length) return;
    const startEpoch = epochRef.current;
    setDeliveryModal({ loading: true, confirmBusy: false, runId });
    const res = await callCollab<WorkbenchDeliveryData>('workbenchDelivery', {
      action: 'preview',
      ...scopeBody,
      ...(runId ? { runId } : {}),
    });
    if (epochRef.current !== startEpoch) return;
    if (res.ok === false) {
      setDeliveryModal({ loading: false, confirmBusy: false, runId, error: `${res.code}: ${res.error}` });
      return;
    }
    setDeliveryModal({ loading: false, confirmBusy: false, runId, preview: res.data });
  };

  const confirmDeliveryExport = async () => {
    if (!deliveryModal?.preview?.patchId || !deliveryModal.preview.sha256 || deliveryModal.confirmBusy) return;
    const scopeBody: Record<string, unknown> = directTurnId
      ? { directTurnId }
      : groupId && selectedTurnId
        ? { groupId, turnId: selectedTurnId }
        : {};
    if (!Object.keys(scopeBody).length) return;
    const startEpoch = epochRef.current;
    const { preview, runId } = deliveryModal;
    setDeliveryModal((prev) => (prev ? { ...prev, confirmBusy: true, error: undefined } : prev));
    const res = await callCollab<WorkbenchDeliveryData>(
      'workbenchDelivery',
      {
        action: 'confirm',
        ...scopeBody,
        ...(runId ? { runId } : {}),
        patchId: preview.patchId,
        sha256: preview.sha256,
        confirm: true,
      },
      crypto.randomUUID()
    );
    if (epochRef.current !== startEpoch) return;
    if (res.ok === false) {
      setDeliveryModal((prev) =>
        prev ? { ...prev, confirmBusy: false, error: `${res.code}: ${res.error}` } : prev
      );
      return;
    }
    setDeliveryModal((prev) =>
      prev
        ? {
            ...prev,
            confirmBusy: false,
            donePath: res.data.path || preview.path,
            deduplicated: res.data.deduplicated,
          }
        : prev
    );
  };

  return (
    <div className={css.body} data-testid='changes-tab'>
      <div className={css.toolbar}>
        {!readOnlyView && (
          <Button
            size='small'
            type={view === 'turn' ? 'primary' : 'secondary'}
            aria-pressed={view === 'turn'}
            onClick={() => setView('turn')}
          >
            {t.changesTurnTab}
          </Button>
        )}
        {!readOnlyView && !isDirect && (
          <Button
            size='small'
            type={view === 'git' ? 'primary' : 'secondary'}
            aria-pressed={view === 'git'}
            onClick={() => setView('git')}
          >
            {t.changesGitTab}
          </Button>
        )}
        <span className={css.spacer} />
        {!readOnlyView && view === 'turn' && (directTurnId || (groupId && selectedTurnId)) && (
          <Button size='small' data-testid='export-markdown-btn' onClick={() => void startDeliveryPreview()}>
            {t.exportMarkdown}
          </Button>
        )}
        <Button
          size='small'
          icon={<Refresh size={13} />}
          aria-label={t.reload}
          onClick={() => (view === 'turn' || isDirect ? void loadTurnChanges() : void loadGit())}
        />
      </div>

      {view === 'turn' ? (
        <>
          {turns.length > 0 && (
            <Select
              size='small'
              aria-label={t.turnSelect}
              value={selectedTurnId}
              onChange={onSelectTurn}
              options={turns.map((turn, idx) => ({
                label:
                  `#${turns.length - idx} · ${turn.id.slice(0, 8)}` + (turn.status ? ' (' + turn.status + ')' : ''),
                value: turn.id,
              }))}
            />
          )}

          {error && (
            <div className={`${css.banner} ${css.bannerError}`} role='alert'>
              {error.code}: {error.message}
            </div>
          )}

          {loading && !items.length ? (
            <div className={css.empty}>
              <Spin />
            </div>
          ) : !items.length ? (
            <div className={css.empty}>{selectedTurnId ? availabilityText('no_changes') : t.receiptsEmpty}</div>
          ) : (
            items.map((item) => {
              const key = runKeyIdentity(item.runKey, item.slotEpoch);
              const botName = botMap.get(item.botId)?.name || item.botId;
              const isHighlighted = highlightedRunId === item.runKey.runId;
              const canPrepare =
                item.availability === 'available' &&
                Boolean(item.revision) &&
                item.publication !== 'applied';

              return (
                <section
                  key={key}
                  className={css.card}
                  data-testid='change-run-card'
                  data-run-key={key}
                  style={isHighlighted ? { borderColor: 'var(--ink, var(--accent))' } : undefined}
                >
                  <div className={css.cardHead}>
                    <strong>{botName}</strong>
                    {item.slotEpoch !== undefined && item.slotEpoch !== null && (
                      <span className={`${css.pill} ${css.pillMuted}`}>epoch {item.slotEpoch}</span>
                    )}
                    <span className={css.pill}>{availabilityText(item.availability)}</span>
                    {item.publication && (
                      <span className={`${css.pill} ${item.publication === 'applied' ? css.pillAdd : css.pillMuted}`}>
                        {item.publication}
                      </span>
                    )}
                    <span className={css.spacer} />
                    {onLocateRun && (
                      <Button size='mini' type='text' onClick={() => onLocateRun(item.runKey.runId)}>
                        {t.locateNode}
                      </Button>
                    )}
                  </div>

                  <div className={css.toolbar}>
                    <small className={css.mono}>run {item.runKey.runId.slice(0, 8)}</small>
                    {(item.senderModel || item.modelKey) && <small>{item.senderModel || item.modelKey}</small>}
                    {item.originalStatus && <small>{item.originalStatus}</small>}
                  </div>

                  {item.files.length > 0 && (
                    <div className={css.sectionGroup}>
                      {item.files.map((file) => {
                        const rel = changeFilePath(file);
                        const reason = changeFileUncountable(file);
                        return (
                          <button
                            key={`${key}:${rel}`}
                            type='button'
                            className={css.fileRow}
                            disabled={!item.revision}
                            onClick={() => {
                              if (!item.revision) return;
                              onOpenDiff(
                                {
                                  source: 'run',
                                  runKey: item.runKey,
                                  revision: item.revision,
                                  path: rel,
                                  initialMode: 'unified',
                                },
                                `${botName} · ${rel}`
                              );
                            }}
                          >
                            <span className={`${css.mono} ${css.ellipsis}`} style={{ flex: 1 }} title={rel}>
                              {rel}
                            </span>
                            <span className={`${css.pill} ${css.pillMuted}`}>{file.kind}</span>
                            {file.counts ? (
                              <span className={css.mono}>
                                <span className={`${css.pill} ${css.pillAdd}`}>+{file.counts.added}</span>{' '}
                                <span className={`${css.pill} ${css.pillDel}`}>-{file.counts.removed}</span>
                              </span>
                            ) : (
                              <span className={`${css.pill} ${css.pillWarn}`}>
                                {reason || t.diffUncountable}
                              </span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}

                  <div className={css.toolbar}>
                    {item.availability === 'available' && item.revision && (
                      <Button
                        size='mini'
                        onClick={() =>
                          onOpenDiff(
                            {
                              source: 'run',
                              runKey: item.runKey,
                              revision: item.revision!,
                              initialMode: 'raw',
                            },
                            `${botName} · .patch`
                          )
                        }
                      >
                        {t.diffModeRaw}
                      </Button>
                    )}
                    <span className={css.spacer} />
                    {!readOnlyView && canPrepare && (
                      <Button
                        size='mini'
                        type='primary'
                        loading={preparingKey === key}
                        onClick={() => void startPrepare(item)}
                      >
                        {t.applyWholePatch}
                      </Button>
                    )}
                  </div>
                </section>
              );
            })
          )}

          {nextCursor && (
            <Button size='small' loading={loading} onClick={() => void loadTurnChanges(nextCursor, true)}>
              {t.filesLoadMore}
            </Button>
          )}
        </>
      ) : (() => {
        const isNoRepo = gitError?.code === 'NO_REPOSITORY';
        return (
          <div className={css.sectionGroup} data-testid='workspace-git-view'>
            {!isNoRepo && (
              <div className={`${css.banner} ${css.bannerWarn}`} data-testid='git-readonly-banner'>
                {t.gitReadOnlyNotice}
              </div>
            )}

            {isNoRepo ? (
              <div className={css.empty} data-testid='git-empty-repo'>
                <strong>{t.gitNoRepositoryTitle}</strong>
                <small>{t.gitNoRepositoryHint}</small>
              </div>
            ) : (
              gitError && (
                <div className={`${css.banner} ${css.bannerError}`} role='alert' data-testid='git-error'>
                  {gitError.code}: {gitError.message}
                </div>
              )
            )}

          {gitData?.limited && (
            <div className={`${css.banner} ${css.bannerWarn}`}>
              {gitData.stagedAvailable === false ? t.gitStagedUnavailable : t.filesPartial}
            </div>
          )}

          {gitLoading && !gitData ? (
            <div className={css.empty}>
              <Spin />
            </div>
          ) : !gitError && gitData && gitData.entries.length === 0 ? (
            <div className={css.empty}>{gitData.limited ? t.filesPartial : availabilityText('no_changes')}</div>
          ) : (
            gitData &&
            GIT_SECTION_ORDER.map((section) => {
              const rows = groupedGit[section];
              if (!rows.length) return null;
              const meta = gitSectionMeta(section);
              return (
                <div key={section} className={css.sectionGroup} data-testid={`git-section-${section}`}>
                  <div className={css.sectionHeader}>
                    <span>
                      {meta.label} ({rows.length})
                    </span>
                    <small>{meta.base}</small>
                  </div>
                  {rows.map((entry) => {
                    const conflictInfo = entry.sides?.conflictStages
                      ? `base:${entry.sides.conflictStages[0] ? '1' : '0'} ours:${entry.sides.conflictStages[1] ? '1' : '0'} theirs:${entry.sides.conflictStages[2] ? '1' : '0'}`
                      : undefined;
                    return (
                      <button
                        key={`${entry.section}:${entry.entryId}`}
                        type='button'
                        className={css.fileRow}
                        disabled={!entry.comparable}
                        onClick={() => {
                          if (!entry.comparable || !groupId) return;
                          onOpenDiff(
                            {
                              source: 'git',
                              groupId,
                              binding: gitData.binding,
                              snapshot: entry.pageSnapshot,
                              section: entry.section,
                              entryId: entry.entryId,
                              path: entry.path,
                            },
                            `Git ${meta.label} · ${entry.path}`
                          );
                        }}
                      >
                        <span className={`${css.mono} ${css.ellipsis}`} style={{ flex: 1 }} title={entry.path}>
                          {entry.path}
                        </span>
                        <span className={`${css.pill} ${css.pillMuted}`}>{entry.status}</span>
                        {conflictInfo && <span className={`${css.pill} ${css.pillDel}`}>{conflictInfo}</span>}
                        {!entry.comparable && entry.reason && (
                          <span className={`${css.pill} ${css.pillWarn}`}>{entry.reason}</span>
                        )}
                      </button>
                    );
                  })}
                </div>
              );
            })
          )}

          {gitData?.next && (
            <Button size='small' loading={gitLoading} onClick={() => void loadGit(gitData.next ?? undefined, true)}>
              {t.filesLoadMore}
            </Button>
          )}
          </div>
        );
      })()}

      <Modal
        visible={approval !== null}
        title={t.patchModalTitle}
        onCancel={() => void handleCancelApproval()}
        footer={null}
        unmountOnExit
      >
        {approval && (
          <div className={css.sectionGroup} data-testid='patch-approval-modal'>
            <div className={css.toolbar}>
              <span className={css.mono}>patch: {approval.ticket.patchId.slice(0, 12)}</span>
              <span className={css.mono} title={approval.ticket.sha256}>
                sha: {approval.ticket.sha256.slice(0, 12)}
              </span>
              <span className={`${css.pill} ${css.pillMuted}`}>{approval.ticket.originalStatus}</span>
              <span className={`${css.pill} ${approval.ticket.canApply ? css.pillAdd : css.pillDel}`}>
                {approval.ticket.canApply ? 'canApply' : t.patchCannotApply}
              </span>
            </div>

            {approval.state !== 'applied' && (
              <div className={`${css.banner} ${ticketExpired ? css.bannerError : ''}`}>
                {ticketExpired
                  ? t.patchExpired
                  : `${t.patchExpiresIn}: ${Math.floor(remainingSec / 60)}:${String(remainingSec % 60).padStart(2, '0')}`}
              </div>
            )}

            <div>
              <strong>
                {t.patchAllPaths} ({approval.ticket.changedPaths.length})
              </strong>
              <div className={`${css.pathList} ${css.mono}`} data-testid='patch-all-paths'>
                {approval.ticket.changedPaths.map((p) => (
                  <div key={p}>{p}</div>
                ))}
              </div>
            </div>

            {approval.errorText && (
              <div className={`${css.banner} ${css.bannerError}`} role='alert'>
                {approval.errorText}
              </div>
            )}

            {approval.state === 'applied' && approval.result && (
              <div className={`${css.banner} ${css.bannerOk}`} data-testid='patch-applied-banner'>
                {approval.result.deduplicated
                  ? t.deduplicatedNotice
                  : `${approval.result.publication} (applySeq: ${approval.result.applySeq ?? '-'})`}
              </div>
            )}

            <div className={css.toolbar} style={{ justifyContent: 'flex-end', marginTop: 6 }}>
              {approval.state === 'unknown' ? (
                <Button type='primary' loading={actionBusy} onClick={() => void handleCheckStatus()}>
                  {t.checkPublishStatus}
                </Button>
              ) : approval.state !== 'applied' ? (
                <>
                  <Button
                    status='danger'
                    loading={actionBusy}
                    onClick={() => void handleRejectBatch()}
                  >
                    {t.rejectWholeBatch}
                  </Button>
                  <Button
                    type='primary'
                    loading={actionBusy}
                    disabled={!approval.ticket.canApply || ticketExpired}
                    onClick={() => void handleConfirmPublish()}
                  >
                    {t.confirmPublishPatch}
                  </Button>
                </>
              ) : null}
              <Button onClick={() => void handleCancelApproval()}>{t.close}</Button>
            </div>
          </div>
        )}
      </Modal>

      <Modal
        visible={deliveryModal !== null}
        title={t.exportModalTitle}
        onCancel={() => setDeliveryModal(null)}
        footer={null}
        unmountOnExit
      >
        {deliveryModal && (
          <div className={css.sectionGroup} data-testid='delivery-export-modal'>
            {deliveryModal.loading ? (
              <div className={css.empty}>
                <Spin />
              </div>
            ) : (
              <>
                {deliveryModal.error && (
                  <div className={`${css.banner} ${css.bannerError}`} role='alert'>
                    {deliveryModal.error}
                  </div>
                )}
                {deliveryModal.donePath && (
                  <div className={`${css.banner} ${css.bannerOk}`} data-testid='delivery-export-success'>
                    {deliveryModal.deduplicated ? `${t.deduplicatedNotice}: ` : `${t.exportSuccess}: `}
                    <span className={css.mono}>{deliveryModal.donePath}</span>
                  </div>
                )}
                {deliveryModal.preview && (
                  <>
                    {deliveryModal.preview.path && (
                      <div className={css.mono}>{deliveryModal.preview.path}</div>
                    )}
                    {deliveryModal.preview.patch && (
                      <pre className={css.codeBlock} style={{ maxHeight: 220 }}>
                        {deliveryModal.preview.patch}
                      </pre>
                    )}
                  </>
                )}
                <div className={css.toolbar} style={{ justifyContent: 'flex-end' }}>
                  {deliveryModal.preview && !deliveryModal.donePath && (
                    <Button
                      type='primary'
                      loading={deliveryModal.confirmBusy}
                      onClick={() => void confirmDeliveryExport()}
                    >
                      {t.exportConfirm}
                    </Button>
                  )}
                  <Button onClick={() => setDeliveryModal(null)}>{t.close}</Button>
                </div>
              </>
            )}
          </div>
        )}
      </Modal>
    </div>
  );
}
