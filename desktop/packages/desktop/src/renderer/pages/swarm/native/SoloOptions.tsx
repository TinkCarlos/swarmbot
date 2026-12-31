import React, { useId, useState } from 'react';
import { Button, Modal, Radio, Select } from '@arco-design/web-react';
import { Setting } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { useLabels } from '../manage/labels';
import type { SoloProfile, ToolCatalog } from '../types';
import css from './Integration.module.css';

const optionsContainer = (node: HTMLElement) => node.closest(`.${css.soloOptions}`) ?? document.body;

export function SoloOptions({
  value,
  change,
  disabled,
  open: controlledOpen,
  onOpenChange,
}: {
  value: SoloProfile;
  change: (value: SoloProfile) => void;
  disabled: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const t = useLabels();
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const idPrefix = useId();
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = (next: boolean) => {
    setInternalOpen(next);
    onOpenChange?.(next);
  };
  const [catalog, setCatalog] = useState<ToolCatalog>();
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const title = zh ? '模型与模式' : 'Model & mode';
  async function load() {
    if (loading) return;
    setLoading(true);
    setFailed(false);
    try {
      const result = await window.swarm!.catalog(value.agent);
      setCatalog(result);
    } catch {
      setFailed(true);
    } finally {
      setLoading(false);
    }
  }
  React.useEffect(() => {
    if (open && !catalog && !loading) void load();
  }, [open]);
  const selected = catalog?.models.find((model) => model.id === (value.model || catalog.defaultModel));
  const contexts = selected?.contextWindows ?? (!value.model ? catalog?.defaultContextWindows : undefined) ?? [];
  const efforts = selected?.reasoningEfforts ?? catalog?.defaultReasoningEfforts ?? [];
  const speeds = selected?.speedModes ?? (!value.model ? catalog?.defaultSpeedModes : undefined) ?? [];
  const system = { value: '', label: zh ? '工具默认' : 'Tool default' };
  const choices = (
    key: 'reasoningEffort' | 'contextWindow' | 'speedMode',
    rows: { value: string; label: string }[]
  ) => {
    const labelId = `${idPrefix}-${key}`;
    return (
      <div className={css.option}>
        <span id={labelId}>{t[key]}</span>
        {rows.length ? (
          <Select
            size='small'
            aria-labelledby={labelId}
            getPopupContainer={optionsContainer}
            value={value[key] ?? ''}
            options={[system, ...rows]}
            onChange={(next: string) => change({ ...value, [key]: next || undefined })}
          />
        ) : (
          <small>
            {key === 'contextWindow' && selected?.contextWindow ? selected.contextWindow : system.label}
            {key === 'contextWindow' &&
              catalog &&
              !catalog.supportsContextWindow &&
              (zh ? '（该工具没有独立档位）' : ' (not independently configurable)')}
          </small>
        )}
      </div>
    );
  };
  return (
    <>
      <Button
        className={css.optionButton}
        type='text'
        size='small'
        disabled={disabled}
        icon={<Setting />}
        aria-label={title}
        aria-haspopup='dialog'
        aria-expanded={open}
        onClick={() => {
          setOpen(true);
          if (!catalog && !loading) void load();
        }}
      >
        <span title={value.model}>{value.model || title}</span>
      </Button>
      {open && (
        <Modal
          title={title}
          visible
          focusLock
          style={{ width: 440, maxWidth: 'calc(100vw - 32px)' }}
          onCancel={() => setOpen(false)}
          footer={
            <Button size='small' onClick={() => setOpen(false)}>
              {t.close}
            </Button>
          }
        >
          <div className={css.soloOptions}>
            <div className={css.optionHeader}>
              <small>{zh ? '本机模型目录' : 'Local model catalog'}</small>
              <Button type='text' size='mini' loading={loading} onClick={() => void load()}>
                {zh ? '刷新目录' : 'Refresh catalog'}
              </Button>
            </div>
            {(failed || (!loading && catalog && !catalog.models.length)) && (
              <small role='status'>
                {zh
                  ? '本机未返回模型目录。可保留工具默认值，或输入已知模型 ID。'
                  : 'No local catalog returned. Keep the tool default or enter a known model ID.'}
              </small>
            )}
            <div className={css.option}>
              <span id={`${idPrefix}-model`}>{t.model}</span>
              <Select
                size='small'
                allowCreate
                showSearch
                aria-labelledby={`${idPrefix}-model`}
                getPopupContainer={optionsContainer}
                loading={loading}
                value={value.model ?? ''}
                options={[system, ...(catalog?.models ?? []).map((model) => ({ value: model.id, label: model.label }))]}
                onChange={(model: string) =>
                  change({ agent: value.agent, permissionMode: value.permissionMode, model: model || undefined })
                }
              />
            </div>
            {choices(
              'reasoningEffort',
              efforts.map((effort) => ({ value: effort, label: effort }))
            )}
            {choices('contextWindow', contexts)}
            {(speeds.length > 0 || value.speedMode) && choices('speedMode', speeds)}
            <div className={css.option}>
              {t.permission}
              <Radio.Group
                size='small'
                type='button'
                aria-label={t.permission}
                value={value.permissionMode ?? 'chat'}
                options={[
                  { value: 'chat', label: t.chat },
                  { value: 'plan', label: t.plan },
                  { value: 'ask', label: t.ask },
                ]}
                onChange={(permissionMode: SoloProfile['permissionMode']) => change({ ...value, permissionMode })}
              />
            </div>
            <small>
              {zh
                ? '模型列表来自本机全局配置。项目专用设置和交互式写入请使用原生终端。'
                : 'The catalog uses local global settings. Use the native terminal for project-specific settings or interactive write approvals.'}
            </small>
          </div>
        </Modal>
      )}
    </>
  );
}
