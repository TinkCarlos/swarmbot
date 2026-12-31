import React, { useRef, useState } from 'react';
import { Button, Message } from '@arco-design/web-react';
import { Attention, Close, Down, Up } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { isApiKeyError, isQuotaErrorMessage } from '@renderer/utils/model/errorDetection';
import FeedbackReportModal from '@renderer/components/settings/SettingsModal/contents/FeedbackReportModal';
import { TOOLS, type Bot, type Msg } from '../types';
import { useLabels } from '../manage/labels';
import css from '../Workbench.module.css';

type Props = {
  message: Msg;
  agent?: Bot['agent'];
  model?: string;
  onRetry?: () => Promise<boolean>;
  onSelect?: () => void;
};

export function ModelFailure({ message, agent, model, onRetry, onSelect }: Props) {
  const { t } = useTranslation();
  const labels = useLabels();
  const [details, showDetails] = useState(false);
  const [feedback, showFeedback] = useState(false);
  const [dismissed, dismiss] = useState(false);
  const [pending, setPending] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const locked = useRef(false);
  const text = message.text
    .replace(/(?:Bearer\s+|sk-|ghp_|xox[a-z]-)[A-Za-z0-9._\-+/=]+/gi, '…')
    .replace(/((?:api[_-]?key|access_token|password|authorization)\s*[:=]\s*)[^\s,]+/gi, '$1…');
  const code = text.match(/\b(?:[A-Z][A-Z_]+_[A-Z_]+|[A-Z]\d{2,4})\b/)?.[0];
  const status = text.match(/(?:\bHTTP(?:\/[\d.]+)?|\bstatus(?: code)?|\bcode)\s*[:=]?\s*([45]\d\d)\b/i)?.[1];
  const exit = text.match(/\bexit=-?\d+/)?.[0];
  const workspace = /^(UNSAFE_PATH|FILE_LIMIT|STALE|POLICY_REVOKED|ZEROGROKD_REQUIRED)\b/.test(text);
  const missing = /model[^\n]{0,120}not found|unknown model|模型不存在|模型或只读配置不匹配/i.test(text);
  const summary =
    agent === 'dsh' && (code === 'MISSING_CREDENTIAL' || code === 'INVALID_CREDENTIAL')
      ? labels.dshMissing
      : workspace
        ? text.replace(/^[A-Z_]+[:：]\s*/, '').slice(0, 170) || labels.workspaceIssue
        : /unsupported_country|providerRegion|region.*not supported|地区|区域限制/i.test(text)
          ? labels.region
          : missing
            ? labels.modelMissing
            : status === '429' || isQuotaErrorMessage(text)
              ? labels.quotaLimit
              : status === '401' || isApiKeyError(text)
                ? labels.signIn
                : text.split('原因：').at(-1)?.trim().slice(0, 170) || labels.failure;
  const provider = agent === 'pi' && model?.includes('/') ? model.split('/')[0] : undefined;
  const source =
    agent === 'direct'
      ? 'API Key'
      : provider
        ? provider + ' · ' + labels.local
        : agent
          ? agent === 'dsh'
            ? 'DSH headless'
            : labels.local
          : undefined;
  const tool = agent === 'direct' ? labels.direct : agent === 'acp' ? labels.acp : agent && TOOLS[agent];
  const retry = async () => {
    if (!onRetry || locked.current) return;
    locked.current = true;
    setPending(true);
    try {
      const ok = await onRetry();
      setSubmitted(ok);
      locked.current = ok;
    } catch (err) {
      locked.current = false;
      Message.error(err instanceof Error ? err.message : labels.failure);
    } finally {
      setPending(false);
    }
  };
  if (dismissed) {
    return (
      <Button type='text' size='mini' onClick={() => dismiss(false)}>
        {t('common.error_details')}
      </Button>
    );
  }
  return (
    <div className={css.failureCard} role='alert' data-testid='model-failure'>
      <Attention size={16} />
      <div className={css.failureBody}>
        <strong>{summary}</strong>
        <div className={css.failureMeta}>
          {[
            code,
            status && 'HTTP ' + status,
            exit,
            tool,
            !workspace && provider ? model?.slice(provider.length + 1) : model,
            !workspace && source,
          ]
            .filter(Boolean)
            .join(' · ')}
        </div>
        {details && <pre>{text}</pre>}
        <div className={css.failureActions}>
          {onRetry && (
            <Button size='small' type='primary' loading={pending} disabled={submitted} onClick={() => void retry()}>
              {submitted ? labels.retrying : t('common.retry')}
            </Button>
          )}
          {onSelect && !workspace && (
            <Button size='small' type='text' onClick={onSelect}>
              {labels.selectOther}
            </Button>
          )}
          <Button size='small' type='text' onClick={() => showFeedback(true)}>
            {labels.feedback}
          </Button>
          <Button
            size='small'
            type='text'
            className={css.failureDetail}
            aria-expanded={details}
            onClick={() => showDetails(!details)}
          >
            {labels.details}
            {details ? <Up size={11} /> : <Down size={11} />}
          </Button>
        </div>
      </div>
      <Button
        type='text'
        size='mini'
        aria-label={t('common.close')}
        icon={<Close size={13} />}
        onClick={() => dismiss(true)}
      />
      {feedback && <FeedbackReportModal visible onCancel={() => showFeedback(false)} />}
    </div>
  );
}
