import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Spin } from '@arco-design/web-react';
import type {
  GitSection,
  GroupBinding,
  ReadChangeLinesData,
  ReadChangeRawData,
  RunKey,
} from '../types';
import { useWords } from '../words';
import { callReview, fetchAllDiffPages, type ParsedDiffModel } from './reviewApi';
import css from './ReviewDrawer.module.css';

export type DiffTarget =
  | {
      source: 'run';
      runKey: RunKey;
      revision: string;
      path?: string;
      initialMode?: 'unified' | 'split' | 'raw';
    }
  | {
      source: 'git';
      groupId: string;
      binding?: GroupBinding;
      snapshot: string;
      section: GitSection;
      entryId: string;
      path: string;
    };

type Props = {
  target: DiffTarget;
  viewEpoch: number;
};

export function LineDiffPane({ target, viewEpoch }: Props) {
  const t = useWords();
  const supportsRaw = target.source === 'run';
  const [mode, setMode] = useState<'unified' | 'split' | 'raw'>(
    target.source === 'run' && target.initialMode ? target.initialMode : 'unified'
  );
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [model, setModel] = useState<ParsedDiffModel | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [rawText, setRawText] = useState('');
  const [rawSha, setRawSha] = useState('');
  const [rawNext, setRawNext] = useState<number | null>(null);
  const [loadingMoreRaw, setLoadingMoreRaw] = useState(false);
  const reqSeq = useRef(0);

  const linesLoaded = useRef(false);
  const rawLoaded = useRef(false);

  useEffect(() => () => {
    reqSeq.current += 1;
  }, []);

  const loadLines = useCallback(async () => {
    const token = ++reqSeq.current;
    setLoading(true);
    setError('');
    const attemptFetch = async (attempt: number): ReturnType<typeof fetchAllDiffPages> => {
      const result = await fetchAllDiffPages(
        (offset) => {
          if (target.source === 'run') {
            return callReview<ReadChangeLinesData>('readChange', {
              runKey: target.runKey,
              revision: target.revision,
              ...(target.path ? { path: target.path } : {}),
              mode: 'lines',
              ...(offset > 0 ? { offset } : {}),
            });
          }
          return callReview<ReadChangeLinesData>('gitSides', {
            ...(target.binding ? { binding: target.binding } : { groupId: target.groupId }),
            snapshot: target.snapshot,
            section: target.section,
            entryId: target.entryId,
            ...(offset > 0 ? { offset } : {}),
          });
        },
        () => reqSeq.current !== token
      );
      if (
        result.ok === false &&
        result.code === 'BUSY' &&
        target.source === 'git' &&
        attempt < 2 &&
        reqSeq.current === token
      ) {
        await new Promise((r) => setTimeout(r, 300));
        if (reqSeq.current !== token) return result;
        return attemptFetch(attempt + 1);
      }
      return result;
    };
    const result = await attemptFetch(0);
    if (reqSeq.current !== token) return;
    setLoading(false);
    if (result.ok === false) {
      if (result.code !== 'STALE_VIEW') setError(`${result.code}: ${result.error}`);
      return;
    }
    setModel(result.model);
    setTruncated(result.truncated);
  }, [target]);

  const loadRaw = useCallback(
    async (offset = 0, append = false) => {
      if (target.source !== 'run') return;
      const token = ++reqSeq.current;
      if (append) setLoadingMoreRaw(true);
      else {
        setLoading(true);
        setError('');
      }
      const res = await callReview<ReadChangeRawData>('readChange', {
        runKey: target.runKey,
        revision: target.revision,
        mode: 'raw',
        ...(offset > 0 ? { offset } : {}),
        limit: 1000,
      });
      if (reqSeq.current !== token) return;
      setLoading(false);
      setLoadingMoreRaw(false);
      if (res.ok === false) {
        setError(`${res.code}: ${res.error}`);
        return;
      }
      setRawText((prev) => (append ? prev + res.data.text : res.data.text));
      setRawSha(res.data.sha256 ?? '');
      setRawNext(res.data.next ?? null);
    },
    [target]
  );

  useEffect(() => {
    linesLoaded.current = false;
    rawLoaded.current = false;
    setModel(null);
    setRawText('');
    setRawSha('');
    setRawNext(null);
    setError('');
    const initial = target.source === 'run' ? (target.initialMode ?? (target.path ? 'unified' : 'raw')) : 'unified';
    setMode(initial);
    if (initial === 'raw' && supportsRaw) {
      rawLoaded.current = true;
      void loadRaw(0, false);
    } else {
      linesLoaded.current = true;
      void loadLines();
    }
  }, [loadLines, loadRaw, supportsRaw, target, viewEpoch]);

  const switchMode = (nextMode: 'unified' | 'split' | 'raw') => {
    setMode(nextMode);
    if (nextMode === 'raw' && supportsRaw && !rawLoaded.current) {
      rawLoaded.current = true;
      void loadRaw(0, false);
    } else if (nextMode !== 'raw' && !linesLoaded.current) {
      linesLoaded.current = true;
      void loadLines();
    }
  };

  const headerBaseline =
    target.source === 'run'
      ? t.diffStartToProposal
      : target.section === 'staged'
        ? t.gitBaseStaged
        : target.section === 'unstaged'
          ? t.gitBaseUnstaged
          : target.section === 'untracked'
            ? t.gitBaseUntracked
            : t.gitBaseConflict;

  const titlePath = target.source === 'run' ? target.path || 'changes.patch' : target.path;

  return (
    <div className={css.previewWrap} data-testid='line-diff-pane'>
      <div className={css.previewHead}>
        <strong className={`${css.mono} ${css.ellipsis}`} title={titlePath}>
          {titlePath}
        </strong>
        <span className={css.pill}>{headerBaseline}</span>
        {model && !model.oldExists && model.newExists && (
          <span className={`${css.pill} ${css.pillAdd}`}>{t.diffNewFile}</span>
        )}
        {model && model.oldExists && !model.newExists && (
          <span className={`${css.pill} ${css.pillDel}`}>{t.diffDeletedFile}</span>
        )}
        {model?.emptyFile && <span className={`${css.pill} ${css.pillMuted}`}>{t.diffEmptyFile}</span>}
        {model?.eolOnly && <span className={`${css.pill} ${css.pillWarn}`}>{t.diffEolOnly}</span>}
        {model?.counts && (
          <span className={css.mono} data-testid='diff-counts'>
            <span className={`${css.pill} ${css.pillAdd}`}>+{model.counts.added}</span>{' '}
            <span className={`${css.pill} ${css.pillDel}`}>-{model.counts.removed}</span>
          </span>
        )}
        {model?.uncountableReason && (
          <span className={`${css.pill} ${css.pillWarn}`}>
            {t.diffUncountable}: {model.uncountableReason}
          </span>
        )}
        <span className={css.spacer} />
        <div role='tablist' aria-label='diff-mode' className={css.rowActions}>
          {(target.source === 'git' || Boolean(target.path)) && (
            <>
              <Button
                size='mini'
                type={mode === 'unified' ? 'primary' : 'text'}
                role='tab'
                aria-selected={mode === 'unified'}
                onClick={() => switchMode('unified')}
              >
                {t.diffModeUnified}
              </Button>
              <Button
                size='mini'
                type={mode === 'split' ? 'primary' : 'text'}
                role='tab'
                aria-selected={mode === 'split'}
                onClick={() => switchMode('split')}
              >
                {t.diffModeSplit}
              </Button>
            </>
          )}
          {supportsRaw && (
            <Button
              size='mini'
              type={mode === 'raw' ? 'primary' : 'text'}
              role='tab'
              aria-selected={mode === 'raw'}
              onClick={() => switchMode('raw')}
            >
              {t.diffModeRaw}
            </Button>
          )}
        </div>
      </div>

      {target.source === 'git' && (
        <div className={`${css.banner} ${css.bannerWarn}`} style={{ margin: '8px 12px 0' }}>
          {t.gitReadOnlyNotice}
        </div>
      )}

      {loading ? (
        <div className={css.empty}>
          <Spin />
        </div>
      ) : error ? (
        <div className={css.previewBody}>
          <div className={`${css.banner} ${css.bannerError}`} role='alert'>
            {error}
          </div>
        </div>
      ) : mode === 'raw' ? (
        <div className={css.previewBody} data-testid='diff-raw-view'>
          {rawSha && <div className={css.banner}>SHA-256: {rawSha}</div>}
          <pre className={css.codeBlock}>{rawText}</pre>
          {rawNext !== null && (
            <Button size='mini' loading={loadingMoreRaw} onClick={() => void loadRaw(rawNext, true)}>
              {t.filesLoadMore}
            </Button>
          )}
        </div>
      ) : model?.uncountableReason ? (
        <div className={css.previewBody}>
          <div className={`${css.banner} ${css.bannerWarn}`}>
            {t.diffUncountable} ({model.uncountableReason})
          </div>
        </div>
      ) : model?.emptyFile && model.unified.length === 0 ? (
        <div className={css.empty}>{t.diffEmptyFile}</div>
      ) : (
        <div className={css.diffScroll}>
          {truncated && <div className={`${css.banner} ${css.bannerWarn}`}>{t.previewTruncated}</div>}
          {mode === 'unified' ? (
            <table className={css.diffTable} data-testid='diff-unified-table'>
              <tbody>
                {(model?.unified ?? []).map((line, idx) => {
                  const cls =
                    line.op === 'insert' ? css.diffLineAdd : line.op === 'delete' ? css.diffLineDel : undefined;
                  const mark = line.op === 'insert' ? '+' : line.op === 'delete' ? '-' : ' ';
                  return (
                    <tr key={idx} className={cls} data-op={line.op}>
                      <td className={css.diffNo}>{line.oldLine ?? ''}</td>
                      <td className={css.diffNo}>{line.newLine ?? ''}</td>
                      <td className={css.diffMark} aria-label={line.op}>
                        {mark}
                      </td>
                      <td>{line.text}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          ) : (
            <table className={css.diffTable} data-testid='diff-split-table'>
              <tbody>
                {(model?.split ?? []).map((pair, idx) => {
                  const l = pair.left;
                  const r = pair.right;
                  const leftCls = !l ? css.diffSpacer : l.op === 'delete' ? css.diffLineDel : undefined;
                  const rightCls = !r ? css.diffSpacer : r.op === 'insert' ? css.diffLineAdd : undefined;
                  return (
                    <tr key={idx}>
                      <td className={`${css.diffNo} ${leftCls ?? ''}`} data-spacer={!l ? 'true' : undefined}>
                        {l ? (l.oldLine ?? '') : ''}
                      </td>
                      <td className={`${css.diffMark} ${leftCls ?? ''}`} data-spacer={!l ? 'true' : undefined}>
                        {l ? (l.op === 'delete' ? '-' : ' ') : ''}
                      </td>
                      <td className={leftCls} data-spacer={!l ? 'true' : undefined}>
                        {l ? l.text : ''}
                      </td>
                      <td
                        className={`${css.diffNo} ${css.splitDivider} ${rightCls ?? ''}`}
                        data-spacer={!r ? 'true' : undefined}
                      >
                        {r ? (r.newLine ?? '') : ''}
                      </td>
                      <td className={`${css.diffMark} ${rightCls ?? ''}`} data-spacer={!r ? 'true' : undefined}>
                        {r ? (r.op === 'insert' ? '+' : ' ') : ''}
                      </td>
                      <td className={rightCls} data-spacer={!r ? 'true' : undefined}>
                        {r ? r.text : ''}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      )}
    </div>
  );
}
