import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Spin } from '@arco-design/web-react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import type { GroupBinding, ReadFileData } from '../types';
import { useWords } from '../words';
import { callReview } from './reviewApi';
import css from './ReviewDrawer.module.css';

type Props = {
  groupId: string;
  binding?: GroupBinding;
  path: string;
  version?: string;
  viewEpoch: number;
};

const MD_EXT = /\.(?:md|markdown|mdx)$/i;

export function FilePreviewPane({ groupId, binding, path, version, viewEpoch }: Props) {
  const t = useWords();
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState('');
  const [meta, setMeta] = useState<ReadFileData | null>(null);
  const [text, setText] = useState('');
  const reqSeq = useRef(0);

  const load = useCallback(
    async (offset = 0, append = false) => {
      const token = ++reqSeq.current;
      if (append) setLoadingMore(true);
      else {
        setLoading(true);
        setError('');
      }
      const res = await callReview<ReadFileData>('readFile', {
        ...(binding ? { binding } : { groupId }),
        path,
        ...(version ? { version } : {}),
        ...(offset > 0 ? { offset } : {}),
      });
      if (reqSeq.current !== token) return;
      setLoading(false);
      setLoadingMore(false);
      if (res.ok === false) {
        setError(`${res.code}: ${res.error}`);
        return;
      }
      setMeta(res.data);
      setText((prev) => (append ? prev + (res.data.text ?? '') : (res.data.text ?? '')));
    },
    [binding, groupId, path, version]
  );

  useEffect(() => {
    setMeta(null);
    setText('');
    void load(0, false);
  }, [load, viewEpoch]);

  const isMarkdown = meta?.kind === 'markdown' || (meta?.kind === 'text' && MD_EXT.test(path));
  const isOffice = meta?.kind === 'office' || Boolean(meta?.incomplete);

  return (
    <div className={css.previewWrap} data-testid='file-preview-pane'>
      <div className={css.previewHead}>
        <strong className={`${css.mono} ${css.ellipsis}`} title={path}>
          {path}
        </strong>
        {meta?.kind && <span className={`${css.pill} ${css.pillMuted}`}>{isMarkdown ? 'markdown' : meta.kind}</span>}
        {meta?.sha256 && <span className={css.mono}>{meta.sha256.slice(0, 10)}</span>}
        <span className={css.spacer} />
        <Button size='mini' type='text' onClick={() => void load(0, false)}>
          {t.filesRefresh}
        </Button>
      </div>
      <div className={css.previewBody}>
        {loading ? (
          <div className={css.empty}>
            <Spin />
          </div>
        ) : error ? (
          <div className={`${css.banner} ${css.bannerError}`} role='alert'>
            {error}
          </div>
        ) : meta?.kind === 'unsupported' ? (
          <div className={`${css.banner} ${css.bannerWarn}`}>
            {t.previewUnsupported}
            {meta.reason ? ` · ${meta.reason}` : ''}
          </div>
        ) : (
          <>
            {isOffice && <div className={`${css.banner} ${css.bannerWarn}`}>{t.previewOfficeNotice}</div>}
            {meta?.truncated && (
              <div className={css.banner}>
                <span>{t.previewTruncated}</span>
                {meta.next !== null && meta.next !== undefined && (
                  <Button size='mini' loading={loadingMore} onClick={() => void load(meta.next!, true)}>
                    {t.filesLoadMore}
                  </Button>
                )}
              </div>
            )}
            {isMarkdown ? (
              <div data-testid='markdown-preview'>
                <ReactMarkdown
                  skipHtml
                  remarkPlugins={[remarkGfm]}
                  disallowedElements={['script', 'iframe', 'object', 'embed', 'style', 'img', 'a', 'input']}
                  unwrapDisallowed
                >
                  {text}
                </ReactMarkdown>
              </div>
            ) : (
              <pre className={css.codeBlock}>{text}</pre>
            )}
          </>
        )}
      </div>
    </div>
  );
}
