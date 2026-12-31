import React, { useState } from 'react';
import { Button } from '@arco-design/web-react';
import { Down, Right } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { callReview } from '../review/reviewApi';
import type { Bot, Msg } from '../types';
import { useWords } from '../words';
import css from './GroupMessage.module.css';

type FileDiff = NonNullable<Msg['diffs']>[number];

// Older clients need the host's Markdown copy. Never interpret arbitrary HTML as a card.
function reportText(m: Msg) {
  if (!m.diffs?.length) return m.text;
  const start = m.text.lastIndexOf('\n\n<details><summary>具体修改内容（宿主 0-Token Myers Diff · ');
  const end = m.text.lastIndexOf('```\n</details>');
  return start >= 0 && end > start ? m.text.slice(0, start) + m.text.slice(end + '```\n</details>'.length) : m.text;
}

function DiffFile({ groupId, seq, file, index }: { groupId: string; seq?: string; file: FileDiff; index: number }) {
  const [open, setOpen] = useState(false);
  const [loaded, setLoaded] = useState<string>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const t = useWords();
  const diff = file.unifiedDiff ?? loaded;
  const toggle = async () => {
    setOpen(!open);
    if (open || diff !== undefined || loading) return;
    setLoading(true);
    setError('');
    const res = await callReview<{ diff: FileDiff }>('readHistory', {
      groupId,
      view: 'workbench',
      seq,
      diffIndex: index,
    });
    setLoading(false);
    if (res.ok === false) setError(res.error);
    else if (res.data.diff.path === file.path && typeof res.data.diff.unifiedDiff === 'string')
      setLoaded(res.data.diff.unifiedDiff);
    else setError(t.unavailable);
  };
  return (
    <div className={css.file}>
      <Button
        type='text'
        size='small'
        className={css.toggle}
        aria-expanded={open}
        loading={loading}
        onClick={() => void toggle()}
      >
        {open ? <Down /> : <Right />} <span className={css.path}>{file.path}</span>
        {diff?.split('\n', 3)[2]?.startsWith('@@ uncountable (') ? (
          t.diffUncountable
        ) : (
          <span dir='ltr'>
            <span className={css.add}>+{file.added}</span> <span className={css.remove}>−{file.removed}</span>
          </span>
        )}
      </Button>
      {open && error && <span role='alert'>{error}</span>}
      {open && diff !== undefined && (
        <pre tabIndex={0} className={css.code} dir='ltr'>
          {diff.split('\n').map((line, i) => (
            <span
              key={i}
              className={
                i > 1 && line.startsWith('+') ? css.add : i > 1 && line.startsWith('-') ? css.remove : undefined
              }
            >
              {i > 0 && '\n'}
              {line}
            </span>
          ))}
        </pre>
      )}
    </div>
  );
}

export function GroupMessage({ message, groupId }: { message: Msg; groupId: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const files = message.diffs;
  const words = useWords();
  const verify = message.verification;
  const action = verify && verify.status !== 'passed' ? 'failed' : message.action;
  return (
    <section className={css.report}>
      {(action === 'read' ||
        action === 'review' ||
        action === 'modify' ||
        action === 'verify' ||
        action === 'reuse' ||
        action === 'failed') && <strong data-action={action}>{words.groupAction[action]}</strong>}
      <ReactMarkdown skipHtml remarkPlugins={[remarkGfm]} disallowedElements={['img', 'a', 'input']} unwrapDisallowed>
        {reportText(message)}
      </ReactMarkdown>
      {verify && (
        <div data-verification={verify.command} data-verification-status={verify.status}>
          {typeof verify.executedTests === 'number' && (
            <span data-executed-tests={verify.executedTests}>
              {words.verifyTests}: {verify.executedTests}
            </span>
          )}
          {verify.reusedFrom && (
            <span data-reused-from={verify.reusedFrom}>
              {' · '}
              {words.verifyReused}
            </span>
          )}
          {!!verify.acceptance?.length && (
            <ul data-acceptance='true'>
              {verify.acceptance.map((item) => (
                <li key={item.id} data-criterion={item.id} data-passed={String(item.passed)}>
                  {item.passed ? '✓' : '✗'} [{item.priority}] {item.check}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {!!files?.length && (
        <div className={css.diffs}>
          <Button type='text' size='small' className={css.toggle} aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? <Down /> : <Right />} {t('conversation.swarmGroup.files', { n: files.length })}
          </Button>
          {open &&
            files.map((file, index) => (
              <DiffFile key={file.path} groupId={groupId} seq={message.seq} file={file} index={index} />
            ))}
        </div>
      )}
    </section>
  );
}

export function Supplement({
  message,
  members,
  disabled,
  onMention,
}: {
  message: Msg;
  members: Bot[];
  disabled: boolean;
  onMention: (id: string) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const standby = message.routeMode === 'social_rollcall';
  const eligible = members.filter(
    (b) => b.enabled && (standby ? message.standbyBotIds?.includes(b.id) : b.id !== message.botId)
  );
  if (!eligible.length) return standby ? <span>{message.text}</span> : null;
  return (
    <div className={css.supplement}>
      <Button type='text' size='mini' aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? <Down /> : <Right />}
        {standby && t('conversation.swarmGroup.standby', { n: eligible.length }) + ' · '}
        {t('conversation.swarmGroup.supplement')}
      </Button>
      {open &&
        eligible.map((bot) => (
          <Button
            key={bot.id}
            size='mini'
            type='outline'
            disabled={disabled}
            onClick={() => {
              setOpen(false);
              onMention(bot.id);
            }}
          >
            {bot.name} @{bot.id}
          </Button>
        ))}
    </div>
  );
}
