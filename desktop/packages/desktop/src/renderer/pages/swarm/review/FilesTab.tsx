import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Input, Modal, Spin } from '@arco-design/web-react';
import { Down, FileText, FolderClose, FolderOpen, Refresh, Right } from '@icon-park/react';
import type {
  GroupBinding,
  ListFilesData,
  PrepareAttachmentData,
  PrepareWorkspaceScopeData,
  PreparedAttachment,
  ReviewFileEntry,
} from '../types';
import { SWARM_MAX_ATTACHMENTS } from '@/common/config/constants';
import { useWords } from '../words';
import { callReview, isDirEntry } from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  groupId: string;
  binding?: GroupBinding;
  hasWorkspace: boolean;
  viewEpoch: number;
  attachmentCount?: number;
  retainedAssetIds?: string[];
  workspaceScopeCount?: number;
  onOpenSettings: () => void;
  onOpenPreview: (entry: ReviewFileEntry, binding?: GroupBinding) => void;
  onAddAttachment?: (relativePath: string, attachment: PreparedAttachment) => void;
  onAddWorkspaceScope?: (paths: string[], totalBytes: number) => void;
};

type DirCache = {
  entries: ReviewFileEntry[];
  next?: string | null;
  complete: boolean;
  skipped: number;
};

export function FilesTab({
  groupId,
  binding,
  hasWorkspace,
  viewEpoch,
  attachmentCount = 0,
  retainedAssetIds,
  workspaceScopeCount = 0,
  onOpenSettings,
  onOpenPreview,
  onAddAttachment,
  onAddWorkspaceScope,
}: Props) {
  const t = useWords();
  const [query, setQuery] = useState('');
  const [submittedQuery, setSubmittedQuery] = useState('');
  const [activeBinding, setActiveBinding] = useState<GroupBinding | undefined>(binding);
  const [dirs, setDirs] = useState<Record<string, DirCache>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState(false);
  const [loadingDir, setLoadingDir] = useState<string | null>(null);
  const [error, setError] = useState<{ code: string; message: string } | null>(null);
  const [manualPaths, setManualPaths] = useState('');
  const [confirmAttach, setConfirmAttach] = useState<string | null>(null);
  const [confirmScope, setConfirmScope] = useState<string[] | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const [actionMsg, setActionMsg] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null);

  const epochRef = useRef(viewEpoch);
  epochRef.current = viewEpoch;
  const reqSeqRef = useRef(0);
  const bindingRef = useRef(binding);

  useEffect(() => {
    bindingRef.current = binding;
    setActiveBinding(binding);
    setDirs({});
    setExpanded({});
    setQuery('');
    setSubmittedQuery('');
    setError(null);
    setConfirmAttach(null);
    setConfirmScope(null);
    setActionMsg(null);
    reqSeqRef.current += 1;
  }, [groupId, binding?.bindingEpoch, binding?.directoryIdentity, viewEpoch]);

  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      setSubmittedQuery('');
      return;
    }
    const timer = window.setTimeout(() => {
      setSubmittedQuery(trimmed);
    }, 200);
    return () => window.clearTimeout(timer);
  }, [query]);

  const fetchDir = useCallback(
    async (parent: string, opts?: { name?: string; cursor?: string; append?: boolean; useBinding?: GroupBinding }) => {
      if (!hasWorkspace) return;
      const startEpoch = epochRef.current;
      const isRootReplace = parent === '' && !opts?.append;
      const startSeq = isRootReplace ? ++reqSeqRef.current : reqSeqRef.current;
      if (isRootReplace && opts?.name) setExpanded({});
      if (parent === '') setLoading(true);
      else setLoadingDir(parent);
      setError(null);

      try {
        const useB = opts?.useBinding ?? bindingRef.current;
        const body: Record<string, unknown> = {
          groupId,
          parent,
          ...(useB && useB.groupId === groupId ? { binding: useB } : {}),
          ...(opts?.name ? { name: opts.name } : {}),
          ...(opts?.cursor ? { cursor: opts.cursor } : {}),
          limit: 50,
        };
        const res = await callReview<ListFilesData>('listFiles', body);
        if (epochRef.current !== startEpoch || reqSeqRef.current !== startSeq) return;
        if (res.ok === false) {
          if (res.code === 'STALE' || res.code === 'UNAVAILABLE') {
            setDirs({});
            setActiveBinding(undefined);
            bindingRef.current = binding;
          }
          setError({ code: res.code, message: res.error });
          return;
        }
        setActiveBinding(res.data.binding);
        bindingRef.current = res.data.binding;
        setDirs((prev) => {
          const prior = opts?.append ? prev[parent]?.entries ?? [] : [];
          const nextBucket = {
            entries: [...prior, ...res.data.entries],
            next: res.data.next ?? null,
            complete: res.data.complete,
            skipped: res.data.skipped ?? 0,
          };
          if (isRootReplace) {
            return { '': nextBucket };
          }
          return {
            ...prev,
            [parent]: nextBucket,
          };
        });
      } finally {
        if (epochRef.current === startEpoch && reqSeqRef.current === startSeq) {
          setLoading(false);
          setLoadingDir(null);
        }
      }
    },
    [groupId, hasWorkspace]
  );

  useEffect(() => {
    if (!hasWorkspace) return;
    void fetchDir('', { name: submittedQuery || undefined, useBinding: bindingRef.current });
  }, [hasWorkspace, groupId, viewEpoch, submittedQuery, fetchDir]);

  const toggleDir = (dirPath: string) => {
    const willOpen = !expanded[dirPath];
    setExpanded((prev) => ({ ...prev, [dirPath]: willOpen }));
    if (willOpen && !dirs[dirPath]) {
      void fetchDir(dirPath);
    }
  };

  const handleConfirmAttach = async () => {
    if (!confirmAttach || actionBusy || attachmentCount >= SWARM_MAX_ATTACHMENTS) return;
    const startEpoch = epochRef.current;
    setActionBusy(true);
    setActionMsg(null);
    const res = await callReview<PrepareAttachmentData>('prepareAttachment', {
      ...(activeBinding ? { binding: activeBinding } : { groupId }),
      path: confirmAttach,
      ...(retainedAssetIds?.length ? { retainedAssetIds } : {}),
    });
    if (epochRef.current !== startEpoch) return;
    setActionBusy(false);
    if (res.ok === false) {
      setActionMsg({ kind: 'err', text: `${res.code}: ${res.error}` });
      return;
    }
    const item = res.data.attachment ?? res.data.attachments[0];
    if (item) {
      onAddAttachment?.(confirmAttach, item);
      setActionMsg({ kind: 'ok', text: `${t.attachmentsLabel}: ${confirmAttach}` });
    }
    setConfirmAttach(null);
  };

  const handleConfirmScope = async () => {
    if (!confirmScope || !confirmScope.length || actionBusy) return;
    const startEpoch = epochRef.current;
    setActionBusy(true);
    setActionMsg(null);
    const res = await callReview<PrepareWorkspaceScopeData>('prepareWorkspaceScope', {
      ...(activeBinding ? { binding: activeBinding } : { groupId }),
      paths: confirmScope,
    });
    if (epochRef.current !== startEpoch) return;
    setActionBusy(false);
    if (res.ok === false) {
      setActionMsg({ kind: 'err', text: `${res.code}: ${res.error}` });
      return;
    }
    onAddWorkspaceScope?.(res.data.paths, res.data.totalBytes);
    setManualPaths('');
    setConfirmScope(null);
    setActionMsg({ kind: 'ok', text: `${t.workspaceScopeLabel}: ${res.data.paths.length}` });
  };

  const submitManualScope = () => {
    const parsed = Array.from(
      new Set(
        manualPaths
          .split(';')
          .map((s) => s.trim())
          .filter(Boolean)
      )
    );
    if (!parsed.length) return;
    setConfirmScope(parsed.slice(0, 32));
  };

  if (!hasWorkspace || error?.code === 'NO_WORKSPACE') {
    return (
      <div className={css.empty} data-testid='files-unbound'>
        <div>{t.filesUnbound}</div>
        <Button size='small' type='primary' onClick={onOpenSettings}>
          {t.config}
        </Button>
      </div>
    );
  }

  const rootDir = dirs[''];
  const renderEntries = (parent: string, depth: number): React.ReactNode => {
    const bucket = dirs[parent];
    if (!bucket) return null;
    return (
      <>
        {bucket.entries.map((entry) => {
          const dir = isDirEntry(entry);
          const open = !!expanded[entry.relativePath];
          const leaf = entry.relativePath.split('/').pop() || entry.relativePath;
          return (
            <React.Fragment key={entry.relativePath}>
              <div className={css.treeRow} style={{ paddingInlineStart: 6 + depth * 16 }}>
                <button
                  type='button'
                  className={css.treeName}
                  title={entry.relativePath}
                  aria-expanded={dir ? open : undefined}
                  onClick={() => (dir ? toggleDir(entry.relativePath) : onOpenPreview(entry, activeBinding))}
                >
                  {dir ? (
                    <>
                      {open ? <Down size={12} /> : <Right size={12} />}
                      {open ? <FolderOpen size={15} /> : <FolderClose size={15} />}
                    </>
                  ) : (
                    <FileText size={14} />
                  )}
                  <span className={css.ellipsis}>{submittedQuery ? entry.relativePath : leaf}</span>
                </button>
                {!dir && onAddAttachment && onAddWorkspaceScope && (
                  <div className={css.rowActions}>
                    <Button
                      size='mini'
                      type='text'
                      disabled={attachmentCount >= SWARM_MAX_ATTACHMENTS}
                      onClick={() => setConfirmAttach(entry.relativePath)}
                    >
                      {t.filesAttachBtn}
                    </Button>
                    <Button
                      size='mini'
                      type='text'
                      disabled={workspaceScopeCount >= 32}
                      onClick={() => setConfirmScope([entry.relativePath])}
                    >
                      {t.filesScopeBtn}
                    </Button>
                  </div>
                )}
              </div>
              {dir && open && (
                <>
                  {loadingDir === entry.relativePath && !dirs[entry.relativePath] ? (
                    <div style={{ paddingInlineStart: 28 + depth * 16 }}>
                      <Spin size={14} />
                    </div>
                  ) : (
                    renderEntries(entry.relativePath, depth + 1)
                  )}
                </>
              )}
            </React.Fragment>
          );
        })}
        {bucket.next && (
          <div style={{ paddingInlineStart: 12 + depth * 16, marginTop: 4 }}>
            <Button
              size='mini'
              onClick={() =>
                void fetchDir(parent, {
                  name: parent === '' && submittedQuery ? submittedQuery : undefined,
                  cursor: bucket.next ?? undefined,
                  append: true,
                })
              }
            >
              {t.filesLoadMore}
            </Button>
          </div>
        )}
      </>
    );
  };

  return (
    <div className={css.body} data-testid='files-tab'>
      <div className={css.toolbar}>
        <Input
          size='small'
          allowClear
          style={{ flex: 1, minWidth: 120 }}
          aria-label={t.filesSearch}
          placeholder={t.filesSearch}
          value={query}
          onChange={(v) => {
            setQuery(v);
            if (!v.trim()) setSubmittedQuery('');
          }}
          onPressEnter={() => setSubmittedQuery(query.trim())}
        />
        <Button
          size='small'
          icon={<Refresh size={13} />}
          aria-label={t.filesRefresh}
          title={t.filesRefresh}
          loading={loading}
          onClick={() => void fetchDir('', { name: submittedQuery || undefined })}
        />
        <Button size='small' onClick={() => setExpanded({})}>
          {t.filesCollapseAll}
        </Button>
      </div>

      {actionMsg && (
        <div className={`${css.banner} ${actionMsg.kind === 'err' ? css.bannerError : css.bannerOk}`}>
          {actionMsg.text}
        </div>
      )}

      {error && (
        <div className={`${css.banner} ${css.bannerError}`} role='alert' data-testid='files-error'>
          {error.code}: {error.message}
        </div>
      )}

      {rootDir && (!rootDir.complete || rootDir.skipped > 0) && (
        <div className={`${css.banner} ${css.bannerWarn}`} data-testid='files-partial'>
          {t.filesPartial}
          {rootDir.skipped > 0 ? ` (${rootDir.skipped})` : ''}
        </div>
      )}

      {loading && !rootDir ? (
        <div className={css.empty}>
          <Spin />
        </div>
      ) : !error && rootDir && rootDir.entries.length === 0 ? (
        <div className={css.empty} data-testid='files-empty'>
          {submittedQuery ? t.filesNoMatch : t.filesEmpty}
        </div>
      ) : (
        <div className={css.treeList}>{renderEntries('', 0)}</div>
      )}

      {onAddWorkspaceScope && (
        <div className={css.manualScopeBox}>
          <small>{t.filesManualScope}</small>
          <div className={css.toolbar}>
            <Input
              size='small'
              style={{ flex: 1 }}
              aria-label={t.filesManualScope}
              placeholder='src/a.ts;src/b.ts'
              value={manualPaths}
              onChange={setManualPaths}
              onPressEnter={submitManualScope}
            />
            <Button size='small' disabled={!manualPaths.trim()} onClick={submitManualScope}>
              {t.filesScopeBtn}
            </Button>
          </div>
        </div>
      )}

      <Modal
        visible={confirmAttach !== null}
        title={t.filesConfirmAttachTitle}
        onCancel={() => setConfirmAttach(null)}
        okButtonProps={{ disabled: attachmentCount >= SWARM_MAX_ATTACHMENTS }}
        onOk={() => void handleConfirmAttach()}
        confirmLoading={actionBusy}
        unmountOnExit
      >
        <p>{t.filesConfirmAttachDesc}</p>
        <div className={`${css.pathList} ${css.mono}`}>{confirmAttach}</div>
      </Modal>

      <Modal
        visible={confirmScope !== null}
        title={t.filesConfirmScopeTitle}
        onCancel={() => setConfirmScope(null)}
        onOk={() => void handleConfirmScope()}
        confirmLoading={actionBusy}
        unmountOnExit
      >
        <p>{t.filesConfirmScopeDesc}</p>
        <div className={`${css.pathList} ${css.mono}`}>
          {(confirmScope ?? []).map((p) => (
            <div key={p}>{p}</div>
          ))}
        </div>
      </Modal>
    </div>
  );
}
