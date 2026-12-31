import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button, Modal, Select, Spin } from '@arco-design/web-react';
import { Refresh } from '@icon-park/react';
import type {
  Bot,
  ChangeRunItem,
  ChangesData,
  DirectSnapshotData,
  FailureReportItem,
  ReadFailureReportsData,
  ReadSnapshotData,
  TurnSummary,
  WorkbenchDeliveryData,
} from '../types';
import { useWords } from '../words';
import { callCollab, callReview } from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  groupId?: string;
  directTurnId?: string;
  bots: Bot[];
  snapshot: ReadSnapshotData | null;
  directSnapshot?: DirectSnapshotData | null;
  turns: TurnSummary[];
  selectedTurnId?: string;
  onSelectTurn: (turnId: string) => void;
  viewEpoch: number;
  onRefreshSnapshot: () => void;
  onLocateMessage: (runId: string) => void;
  onLocateNode: (runId: string) => void;
  onInspectChanges: (runId: string) => void;
};

export function ReceiptsTab({
  groupId,
  directTurnId,
  bots,
  snapshot,
  directSnapshot,
  turns,
  selectedTurnId,
  onSelectTurn,
  viewEpoch,
  onRefreshSnapshot,
  onLocateMessage,
  onLocateNode,
  onInspectChanges,
}: Props) {
  const t = useWords();
  const isDirect = Boolean(directTurnId);
  const [loading, setLoading] = useState(false);
  const [reports, setReports] = useState<FailureReportItem[]>([]);
  const [changeRuns, setChangeRuns] = useState<ChangeRunItem[]>([]);
  const [error, setError] = useState('');
  const [deliveryModal, setDeliveryModal] = useState<{
    loading: boolean;
    confirmBusy: boolean;
    preview?: WorkbenchDeliveryData;
    donePath?: string;
    deduplicated?: boolean;
    error?: string;
  } | null>(null);
  const epochRef = useRef(viewEpoch);
  epochRef.current = viewEpoch;

  const botMap = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);

  const loadTurnDetails = useCallback(async () => {
    const targetDirectId = directTurnId || (isDirect ? selectedTurnId : undefined);
    if (!targetDirectId && (!groupId || !selectedTurnId)) {
      setReports([]);
      setChangeRuns([]);
      return;
    }
    const startEpoch = epochRef.current;
    setLoading(true);
    setError('');
    if (targetDirectId) {
      const chgRes = await callReview<ChangesData>('changes', {
        directTurnId: targetDirectId,
        limit: 20,
      });
      if (epochRef.current !== startEpoch) return;
      setLoading(false);
      setReports(directSnapshot?.failureReports ?? []);
      if (chgRes.ok === true) setChangeRuns(chgRes.data.items ?? []);
      else if (chgRes.code !== 'NOT_FOUND') setError(`${chgRes.code}: ${chgRes.error}`);
      return;
    }
    const [failRes, chgRes] = await Promise.all([
      callReview<ReadFailureReportsData>('readFailureReports', { groupId, turnId: selectedTurnId }),
      callReview<ChangesData>('changes', { groupId, turnId: selectedTurnId, limit: 20 }),
    ]);
    if (epochRef.current !== startEpoch) return;
    setLoading(false);
    if (failRes.ok === true) setReports(failRes.data.reports ?? []);
    else if (failRes.code !== 'NOT_FOUND') setError(`${failRes.code}: ${failRes.error}`);
    if (chgRes.ok === true) setChangeRuns(chgRes.data.items ?? []);
  }, [directSnapshot?.failureReports, directTurnId, groupId, isDirect, selectedTurnId]);

  useEffect(() => {
    void loadTurnDetails();
  }, [loadTurnDetails, viewEpoch]);

  const selectedTurn = snapshot?.selectedTurn;
  const effectiveRuns = useMemo(() => {
    if (isDirect) {
      return (directSnapshot?.runs ?? []).map((r) => ({
        runId: r.runId,
        dispatchId: r.dispatchId,
        botId: r.botId,
        slotEpoch: r.slotEpoch,
        senderModel: undefined as string | undefined,
        terminalReceipt: r.terminalReceipt,
        drainReceipt: r.drainReceipt,
      }));
    }
    return selectedTurn?.runs ?? [];
  }, [directSnapshot?.runs, isDirect, selectedTurn?.runs]);

  const effectiveReports = isDirect ? (directSnapshot?.failureReports ?? reports) : reports;

  const dispatchesById = useMemo(
    () =>
      new Map(
        (isDirect ? (directSnapshot?.dispatches ?? []) : (selectedTurn?.dispatches ?? [])).map((d) => [d.id, d])
      ),
    [directSnapshot?.dispatches, isDirect, selectedTurn?.dispatches]
  );
  const changesByRun = useMemo(
    () => new Map(changeRuns.map((c) => [c.runKey.runId, c])),
    [changeRuns]
  );

  const startDeliveryPreview = async () => {
    const scopeBody: Record<string, unknown> = directTurnId
      ? { directTurnId }
      : groupId && selectedTurnId
        ? { groupId, turnId: selectedTurnId }
        : {};
    if (!Object.keys(scopeBody).length) return;
    const startEpoch = epochRef.current;
    setDeliveryModal({ loading: true, confirmBusy: false });
    const res = await callCollab<WorkbenchDeliveryData>('workbenchDelivery', {
      action: 'preview',
      ...scopeBody,
    });
    if (epochRef.current !== startEpoch) return;
    if (res.ok === false) {
      setDeliveryModal({ loading: false, confirmBusy: false, error: `${res.code}: ${res.error}` });
      return;
    }
    setDeliveryModal({ loading: false, confirmBusy: false, preview: res.data });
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
    const { preview } = deliveryModal;
    setDeliveryModal((prev) => (prev ? { ...prev, confirmBusy: true, error: undefined } : prev));
    const res = await callCollab<WorkbenchDeliveryData>(
      'workbenchDelivery',
      {
        action: 'confirm',
        ...scopeBody,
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
    <div className={css.body} data-testid='receipts-tab'>
      <div className={css.toolbar}>
        {turns.length > 0 && (
          <Select
            size='small'
            style={{ flex: 1 }}
            aria-label={t.turnSelect}
            value={selectedTurnId}
            onChange={onSelectTurn}
            options={turns.map((turn, idx) => ({
              label: `#${turns.length - idx} · ${turn.id.slice(0, 8)} (${turn.status})`,
              value: turn.id,
            }))}
          />
        )}
        {(directTurnId || (groupId && selectedTurnId)) && (
          <Button size='small' data-testid='receipts-export-markdown-btn' onClick={() => void startDeliveryPreview()}>
            {t.exportMarkdown}
          </Button>
        )}
        <Button
          size='small'
          icon={<Refresh size={13} />}
          aria-label={t.reload}
          onClick={() => {
            onRefreshSnapshot();
            void loadTurnDetails();
          }}
        />
      </div>

      {selectedTurn?.turn.errorCode && (
        <div className={`${css.banner} ${css.bannerWarn}`}>
          {selectedTurn.turn.errorCode}
          {selectedTurn.turn.errorMessage ? `: ${selectedTurn.turn.errorMessage}` : ''}
        </div>
      )}

      {error && (
        <div className={`${css.banner} ${css.bannerError}`} role='alert'>
          {error}
        </div>
      )}

      {loading && !effectiveRuns.length ? (
        <div className={css.empty}>
          <Spin />
        </div>
      ) : !effectiveRuns.length ? (
        <div className={css.empty}>{t.receiptsEmpty}</div>
      ) : (
        effectiveRuns.map((run) => {
          const dispatch = dispatchesById.get(run.dispatchId);
          const change = changesByRun.get(run.runId);
          const botName = botMap.get(run.botId)?.name || run.botId;
          const pub = change?.publication ?? 'notRecorded';
          const isUnknownPub = pub === 'unknown' || pub === 'WORKSPACE_UNKNOWN' || pub === 'OUTCOME_UNKNOWN';
          return (
            <section key={run.runId} className={css.card} data-testid='receipt-run-card'>
              <div className={css.cardHead}>
                <strong>{botName}</strong>
                {dispatch?.phase && <span className={`${css.pill} ${css.pillMuted}`}>{dispatch.phase}</span>}
                {run.slotEpoch ? <span className={`${css.pill} ${css.pillMuted}`}>epoch {run.slotEpoch}</span> : null}
                <span className={css.pill}>{run.terminalReceipt?.status || dispatch?.dispatchState || 'running'}</span>
              </div>

              <div className={css.toolbar}>
                <small>
                  {t.receiptsTargetModel}: {dispatch?.modelKey || change?.modelKey || '—'}
                </small>
                <small>
                  {t.receiptsActualModel}: {run.senderModel || change?.senderModel || '—'}
                </small>
              </div>

              <div className={css.toolbar}>
                {run.terminalReceipt && (
                  <small className={css.mono}>
                    terminal: {run.terminalReceipt.status} ({run.terminalReceipt.reasonCode})
                  </small>
                )}
                {run.drainReceipt && <small className={css.mono}>drain: {run.drainReceipt.verdict}</small>}
              </div>

              <div className={css.toolbar}>
                <span className={`${css.pill} ${isUnknownPub ? css.pillWarn : pub === 'applied' ? css.pillAdd : css.pillMuted}`}>
                  {t.receiptsPublication}: {pub}
                </span>
                <span className={css.spacer} />
                <Button size='mini' type='text' onClick={() => onLocateMessage(run.runId)}>
                  {t.locateMessage}
                </Button>
                <Button size='mini' type='text' onClick={() => onLocateNode(run.runId)}>
                  {t.locateNode}
                </Button>
                <Button size='mini' type='text' onClick={() => onInspectChanges(run.runId)}>
                  {t.viewChanges}
                </Button>
              </div>
            </section>
          );
        })
      )}

      {effectiveReports.length > 0 && (
        <div className={css.sectionGroup} data-testid='receipts-failure-reports'>
          <div className={css.sectionHeader}>
            <span>
              {t.receiptsFailures} ({effectiveReports.length})
            </span>
          </div>
          {effectiveReports.map((rep) => (
            <div key={`${rep.runId}:${rep.slotEpoch ?? ''}`} className={css.card}>
              <div className={css.cardHead}>
                <strong>{botMap.get(rep.botId)?.name || rep.botId}</strong>
                <span className={`${css.pill} ${css.pillDel}`}>{rep.classification}</span>
                {rep.slotEpoch ? <span className={`${css.pill} ${css.pillMuted}`}>epoch {rep.slotEpoch}</span> : null}
              </div>
              <div className={`${css.banner} ${css.bannerError}`}>{rep.reason}</div>
              {rep.suggestedAction && <small>{rep.suggestedAction}</small>}
              {rep.replacementCandidates && rep.replacementCandidates.length > 0 && (
                <small>candidates: {rep.replacementCandidates.join(', ')}</small>
              )}
              <div className={css.toolbar}>
                <Button size='mini' type='text' onClick={() => onLocateNode(rep.runId)}>
                  {t.locateNode}
                </Button>
                <Button size='mini' type='text' onClick={() => onLocateMessage(rep.runId)}>
                  {t.locateMessage}
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}

      <Modal
        visible={deliveryModal !== null}
        title={t.exportModalTitle}
        onCancel={() => setDeliveryModal(null)}
        footer={null}
        unmountOnExit
      >
        {deliveryModal && (
          <div className={css.sectionGroup} data-testid='receipts-delivery-export-modal'>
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
                  <div className={`${css.banner} ${css.bannerOk}`}>
                    {deliveryModal.deduplicated ? `${t.deduplicatedNotice}: ` : `${t.exportSuccess}: `}
                    <span className={css.mono}>{deliveryModal.donePath}</span>
                  </div>
                )}
                {deliveryModal.preview && (
                  <>
                    {deliveryModal.preview.path && <div className={css.mono}>{deliveryModal.preview.path}</div>}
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
