import React, { useEffect, useRef, useState } from 'react';
import { Button, Checkbox, Input, InputNumber, Radio, Select, Switch, Tabs } from '@arco-design/web-react';
import { Plus } from '@icon-park/react';
import { BotAvatar } from '../Avatar';
import { useProvidersQuery } from '@renderer/hooks/agent/useModelProviderList';
import { useSettingsModal } from '@renderer/components/settings/SettingsModal/useSettingsModal';
import { TOOLS, type Agent, type Bot, type ToolCatalog } from '../types';
import type { Draft, Profile } from './botConfig';
import { useLabels } from './labels';
import { hasModel } from './botHealth';
import styles from './Manage.module.css';

const avatars = Array.from({ length: 14 }, (_, index) => String(index));
const tools = Object.entries(TOOLS).map(([value, label]) => ({ value, label }));
const options = ['model', 'reasoningEffort', 'contextWindow', 'speedMode'] as const;

function ModelFields({
  value,
  change,
  extra = false,
}: {
  value: Profile;
  change: (patch: Partial<Profile>) => void;
  extra?: boolean;
}) {
  const t = useLabels();
  const [catalog, setCatalog] = useState<ToolCatalog>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let cancelled = false;
    setFailed(false);
    setCatalog(undefined);
    if (value.agent !== 'acp' && window.swarm?.catalog) {
      void window.swarm
        .catalog(value.agent)
        .then((list) => {
          if (!cancelled && list.agent === value.agent) {
            setCatalog(list);
            setFailed(Boolean(list.unavailable));
          }
        })
        .catch(() => {
          if (!cancelled) setFailed(true);
        });
    }
    return () => {
      cancelled = true;
    };
  }, [value.agent]);
  const unknown = value.model && catalog?.models.length && !hasModel(catalog, value.model);
  return (
    <>
      <div>
        {t.agent}
        <Select
          aria-label={t.agent}
          value={value.agent}
          onChange={(agent: Agent) =>
            change({
              agent,
              model: undefined,
              reasoningEffort: undefined,
              speedMode: undefined,
              contextWindow: undefined,
            })
          }
          options={[...tools.filter((tool) => !extra || tool.value !== 'dsh'), { value: 'acp', label: t.acp }]}
        />
      </div>
      {options
        .filter((key) => value.agent !== 'dsh' || key === 'model')
        .map((key) =>
          key === 'model' && value.agent !== 'acp' ? (
            <div key={key}>
              {t.model}
              <Select
                showSearch
                allowClear
                allowCreate={value.agent !== 'dsh' && value.agent !== 'pi'}
                value={value.model || undefined}
                aria-label={t.model}
                placeholder={catalog?.defaultModel || t.default}
                options={catalog?.models.map((m) => ({ value: m.id, label: m.label })) ?? []}
                onChange={(model) => change({ model: model || undefined })}
              />
              {failed ? (
                <div className={styles.hint}>{t.catalogFailed}</div>
              ) : (
                !!unknown && (
                  <div className={styles.hint} role='alert'>
                    {t.modelMissing}
                  </div>
                )
              )}
            </div>
          ) : (
            <div key={key}>
              {t[key]}
              <Input
                aria-label={t[key]}
                value={value[key] ?? ''}
                placeholder={t.default}
                onChange={(text) => change({ [key]: text || undefined })}
              />
            </div>
          )
        )}
    </>
  );
}

function DirectFields({ bot, change }: Pick<Props, 'bot' | 'change'>) {
  const t = useLabels();
  const { data, error, isLoading } = useProvidersQuery();
  const { openSettings, settingsModal, visible } = useSettingsModal();
  const providers = (data ?? []).filter(
    (p) =>
      p.enabled !== false &&
      ['custom', 'new-api', 'openai', 'openai-compatible', 'anthropic', 'gemini'].includes(p.platform)
  );
  const selected = providers.find((p) => p.id === bot.providerId);
  const models = selected?.models?.filter((m) => selected.model_enabled?.[m] !== false) ?? [];
  return (
    <>
      <div className={styles.grid}>
        <div>
          {t.provider}
          <Select
            aria-label={t.provider}
            loading={isLoading}
            placeholder={t.provider}
            options={providers.map((p) => ({ value: p.id, label: p.name }))}
            value={bot.providerId}
            onChange={(providerId: string) => change({ providerId, model: undefined })}
          />
        </div>
        <div>
          {t.model}
          <Select
            aria-label={t.model}
            showSearch
            disabled={!selected}
            options={models.map((model) => ({ value: model, label: model }))}
            value={bot.model}
            placeholder={t.model}
            onChange={(model: string) => change({ model })}
          />
        </div>
      </div>
      <div className={styles.hint}>
        {error
          ? t.catalogFailed
          : !isLoading && (!providers.length || (selected && !models.length))
            ? t.noProvider
            : t.directHelp}
        <Button type='text' size='small' icon={<Plus />} onClick={() => openSettings('model')}>
          {t.newProvider}
        </Button>
      </div>
      {visible && settingsModal}
    </>
  );
}

type Props = {
  bot: Draft;
  bots: Bot[];
  editing: boolean;
  fullConfirmed?: boolean;
  onFullConfirmChange?: (checked: boolean) => void;
  change: (patch: Partial<Draft>) => void;
};

/** Edit the full F-14 bot configuration without changing store metadata. */
export function BotFields({
  bot,
  bots,
  editing,
  fullConfirmed = true,
  onFullConfirmChange,
  change,
}: Props): React.ReactElement {
  const t = useLabels();
  const [argsText, setArgsText] = useState(() => (bot.extraArgs ?? []).join('\n'));
  useEffect(() => {
    const joined = (bot.extraArgs ?? []).join('\n');
    setArgsText((prev) => {
      const normalizedPrev = prev
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean)
        .join('\n');
      return normalizedPrev === joined ? prev : joined;
    });
  }, [bot.extraArgs]);

  const extra = bot.extraModels ?? [];
  const direct = bot.agent === 'direct';
  const previousTool = useRef<Partial<Draft>>({ agent: 'pi', permissionMode: 'chat' });
  const previousDirect = useRef<Pick<Draft, 'providerId' | 'model'>>({});
  const switchConnection = (value: string) => {
    if (direct === (value === 'direct')) return;
    if (direct) {
      previousDirect.current = { providerId: bot.providerId, model: bot.model };
      change({ providerId: undefined, model: undefined, ...previousTool.current });
    } else {
      const {
        agent,
        model,
        permissionMode,
        contextWindow,
        reasoningEffort,
        speedMode,
        cliCommand,
        extraArgs,
        useAcp,
        seatbeltProfile,
        warmPool,
        sessionPersistence,
        allowedPeerIds,
        fallbackBotIds,
        extraModels,
        lightweightV4,
        controlledEditsV4,
      } = bot;
      previousTool.current = {
        agent,
        model,
        permissionMode,
        contextWindow,
        reasoningEffort,
        speedMode,
        cliCommand,
        extraArgs,
        useAcp,
        seatbeltProfile,
        warmPool,
        sessionPersistence,
        allowedPeerIds,
        fallbackBotIds,
        extraModels,
        lightweightV4,
        controlledEditsV4,
      };
      change({
        agent: 'direct',
        model: undefined,
        ...previousDirect.current,
        permissionMode: 'chat',
        contextWindow: undefined,
        reasoningEffort: undefined,
        speedMode: undefined,
        cliCommand: undefined,
        extraArgs: undefined,
        useAcp: undefined,
        seatbeltProfile: undefined,
        warmPool: undefined,
        sessionPersistence: undefined,
        allowedPeerIds: undefined,
        fallbackBotIds: undefined,
        extraModels: undefined,
        lightweightV4: undefined,
        controlledEditsV4: undefined,
      });
    }
    onFullConfirmChange?.(false);
  };
  const peers = bots
    .filter((b) => b.id !== bot.id)
    .map((b) => ({
      value: b.id,
      label: [b.name, b.id, !b.enabled && t.disabled].filter(Boolean).join(' · '),
    }));
  const permissions = [
    { value: 'chat', label: t.chat },
    { value: 'plan', label: t.plan },
    { value: 'ask', label: t.ask },
    { value: 'agent', label: t.agentMode },
    { value: 'full', label: t.full },
  ];
  return (
    <Tabs className={styles.tabs} destroyOnHide>
      <Tabs.TabPane title={t.basic} key='basic'>
        <div className={styles.stack}>
          <div className={styles.row}>
            <strong className={styles.info}>{t.connection}</strong>
            <Radio.Group type='button' value={direct ? 'direct' : 'local'} onChange={switchConnection}>
              <Radio value='local'>{t.localAgent}</Radio>
              <Radio value='direct'>{t.direct}</Radio>
            </Radio.Group>
          </div>
          {direct && <DirectFields bot={bot} change={change} />}
          <div className={styles.grid}>
            <div>
              {t.name}
              <Input
                aria-label={t.name}
                autoFocus
                maxLength={100}
                value={bot.name}
                onChange={(name) => change({ name })}
              />
            </div>
            <div>
              {t.id}
              <Input
                aria-label={t.id}
                disabled={editing}
                maxLength={64}
                placeholder={t.auto}
                value={bot.id ?? ''}
                onChange={(id) => change({ id: id || undefined })}
              />
            </div>
          </div>
          <div>
            <div className={styles.row}>
              <strong className={styles.info}>{t.avatar}</strong>
              <Button
                size='small'
                type={bot.avatar == null ? 'primary' : 'secondary'}
                aria-pressed={bot.avatar == null}
                onClick={() => change({ avatar: undefined })}
              >
                {t.automatic}
              </Button>
            </div>
            <div className={styles.avatars}>
              {avatars.map((avatar) => (
                <Button
                  key={avatar}
                  type='text'
                  className={styles.avatar}
                  aria-label={t.avatar + ' ' + avatar}
                  aria-pressed={bot.avatar === avatar}
                  onClick={() => change({ avatar })}
                >
                  <BotAvatar bot={{ ...bot, avatar }} size={32} />
                </Button>
              ))}
            </div>
          </div>
          <div>
            {t.routing}
            <Input.TextArea
              aria-label={t.routing}
              maxLength={10000}
              rows={2}
              placeholder={t.routingHint}
              value={bot.routingPrompt}
              onChange={(routingPrompt) => change({ routingPrompt })}
            />
          </div>
          <div>
            {t.system}
            <Input.TextArea
              aria-label={t.system}
              rows={3}
              value={bot.systemPrompt ?? ''}
              onChange={(text) => change({ systemPrompt: text || undefined })}
            />
          </div>
          <div className={styles.row}>
            <strong className={styles.info}>{t.enabled}</strong>
            <Switch aria-label={t.enabled} checked={bot.enabled} onChange={(enabled) => change({ enabled })} />
          </div>
        </div>
      </Tabs.TabPane>
      {bot.agent !== 'direct' && (
        <Tabs.TabPane title={t.access} key='access'>
          <div className={styles.stack}>
            <div className={styles.grid}>
              <ModelFields
                value={{ ...bot, agent: bot.agent }}
                change={(patch) => {
                  if (patch.agent === 'dsh')
                    change({
                      ...patch,
                      permissionMode: 'chat',
                      cliCommand: undefined,
                      extraArgs: undefined,
                      extraModels: undefined,
                      contextWindow: undefined,
                      useAcp: undefined,
                      allowedPeerIds: undefined,
                      fallbackBotIds: undefined,
                      seatbeltProfile: undefined,
                      sessionPersistence: undefined,
                      warmPool: undefined,
                      lightweightV4: undefined,
                      controlledEditsV4: undefined,
                    });
                  else if (patch.agent && patch.agent !== 'pi')
                    change({
                      ...patch,
                      lightweightV4: undefined,
                      controlledEditsV4: undefined,
                    });
                  else change(patch);
                }}
              />
              <div>
                {t.permission}
                <Select
                  aria-label={t.permission}
                  value={bot.permissionMode}
                  options={bot.agent === 'dsh' ? permissions.filter((mode) => mode.value !== 'full') : permissions}
                  onChange={(permissionMode) => {
                    const next = permissionMode as Bot['permissionMode'];
                    if (next === 'full' && bot.permissionMode !== 'full') {
                      onFullConfirmChange?.(false);
                    }
                    const writable = next === 'agent' || next === 'full';
                    change({
                      permissionMode: next,
                      ...(!writable ? { controlledEditsV4: undefined } : {}),
                    });
                  }}
                />
              </div>
              {bot.agent !== 'dsh' && (
                <div>
                  {t.command}
                  <Input
                    aria-label={t.command}
                    value={bot.cliCommand ?? ''}
                    placeholder={t.commandPlaceholder}
                    onChange={(text) => change({ cliCommand: text.trim() ? text : undefined })}
                  />
                </div>
              )}
            </div>
            {bot.agent !== 'dsh' && (
              <>
                <div className={styles.row}>
                  <strong className={styles.info}>{t.useAcp}</strong>
                  <Switch
                    aria-label={t.useAcp}
                    checked={Boolean(bot.useAcp)}
                    onChange={(checked) =>
                      change({
                        useAcp: checked || undefined,
                        ...(checked ? { lightweightV4: undefined, controlledEditsV4: undefined } : {}),
                      })
                    }
                  />
                </div>
                {bot.agent === 'pi' && (
                  <>
                    <div className={styles.row}>
                      <strong className={styles.info}>{t.lightweightV4}</strong>
                      <Switch
                        aria-label={t.lightweightV4}
                        data-testid='bot-lightweight-v4-switch'
                        checked={Boolean(bot.lightweightV4)}
                        onChange={(checked) =>
                          change(
                            checked
                              ? { lightweightV4: true, useAcp: undefined }
                              : { lightweightV4: undefined, controlledEditsV4: undefined }
                          )
                        }
                      />
                    </div>
                    <div className={styles.row}>
                      <strong className={styles.info}>{t.controlledEditsV4}</strong>
                      <Switch
                        aria-label={t.controlledEditsV4}
                        data-testid='bot-controlled-edits-v4-switch'
                        disabled={
                          (bot.permissionMode !== 'agent' && bot.permissionMode !== 'full') ||
                          bot.seatbeltProfile === 'read_only'
                        }
                        checked={Boolean(bot.controlledEditsV4)}
                        onChange={(checked) =>
                          change(
                            checked
                              ? { lightweightV4: true, controlledEditsV4: true, useAcp: undefined }
                              : { controlledEditsV4: undefined }
                          )
                        }
                      />
                    </div>
                    <div className={styles.hint}>{t.v4LightHint}</div>
                  </>
                )}
                {bot.permissionMode === 'full' && (
                  <div className={styles.warning} data-testid='full-permission-confirm-box'>
                    <div>{t.fullConfirmHint}</div>
                    {onFullConfirmChange && (
                      <Checkbox checked={fullConfirmed} onChange={onFullConfirmChange}>
                        {t.fullAcknowledge}
                      </Checkbox>
                    )}
                  </div>
                )}
                <div>
                  {t.args}
                  <Input.TextArea
                    aria-label={t.args}
                    rows={2}
                    placeholder={t.argsPlaceholder}
                    value={argsText}
                    onChange={(text) => {
                      setArgsText(text);
                      const lines = text
                        .split(/\r?\n/)
                        .map((s) => s.trim())
                        .filter(Boolean);
                      change({ extraArgs: lines.length ? lines : undefined });
                    }}
                  />
                </div>
              </>
            )}
            <div className={styles.hint}>
              {bot.agent !== 'dsh' ? t.safety : bot.permissionMode === 'agent' ? t.dshAgentHint : t.dshHint}
            </div>
          </div>
        </Tabs.TabPane>
      )}
      {!direct && bot.agent !== 'dsh' && (
        <Tabs.TabPane title={t.advanced} key='advanced'>
          <div className={styles.stack}>
            <Checkbox
              checked={bot.allowedPeerIds != null}
              onChange={(checked) => change({ allowedPeerIds: checked ? [] : undefined })}
            >
              {t.limit}
            </Checkbox>
            {bot.allowedPeerIds != null && (
              <div>
                {t.peers}
                <Select
                  aria-label={t.peers}
                  mode='multiple'
                  showSearch
                  options={peers}
                  value={bot.allowedPeerIds}
                  onChange={(allowedPeerIds) => change({ allowedPeerIds })}
                />
              </div>
            )}
            <div>
              {t.fallback}
              <Select
                aria-label={t.fallback}
                mode='multiple'
                showSearch
                options={peers}
                value={bot.fallbackBotIds ?? []}
                onChange={(fallbackBotIds) =>
                  change({ fallbackBotIds: fallbackBotIds.length ? fallbackBotIds : undefined })
                }
              />
            </div>
            <div className={styles.grid}>
              {(['timeoutMs', 'idleTimeoutMs', 'maxTotalTokens', 'tokenWarningThreshold'] as const).map((key) => (
                <div key={key}>
                  {t[key]}
                  <InputNumber
                    aria-label={t[key]}
                    style={{ width: '100%' }}
                    hideControl
                    placeholder={t.default}
                    value={bot[key] ?? undefined}
                    onChange={(n) => change({ [key]: n ?? undefined })}
                  />
                </div>
              ))}
              <div>
                {t.seatbelt}
                <Select
                  aria-label={t.seatbelt}
                  value={bot.seatbeltProfile ?? ''}
                  onChange={(v) =>
                    change({
                      seatbeltProfile: (v || undefined) as Bot['seatbeltProfile'],
                      ...(v === 'read_only' ? { controlledEditsV4: undefined } : {}),
                    })
                  }
                  options={[
                    { value: '', label: t.default },
                    { value: 'off', label: t.off },
                    { value: 'read_only', label: t.readOnly },
                    { value: 'workspace_write', label: t.write },
                  ]}
                />
              </div>
              {(['sessionPersistence', 'warmPool'] as const).map((key) => (
                <div key={key}>
                  {t[key]}
                  <Select
                    aria-label={t[key]}
                    value={String(bot[key] ?? '')}
                    onChange={(v) => change({ [key]: v === '' ? undefined : v === 'true' })}
                    options={[
                      { value: '', label: t.default },
                      { value: 'true', label: t.enabled },
                      { value: 'false', label: t.off },
                    ]}
                  />
                </div>
              ))}
            </div>
            <div className={styles.hint}>{t.timeout}</div>
            <strong>
              {t.extra} · {extra.length}/4
            </strong>
            {extra.map((item, i) => (
              <div className={styles.grid} key={i}>
                <ModelFields
                  extra
                  value={item}
                  change={(patch) =>
                    change({
                      extraModels: extra.map((p, j) => (i === j ? { ...p, ...patch } : p)),
                    })
                  }
                />
                <Button onClick={() => change({ extraModels: extra.filter((_, j) => i !== j) })}>{t.drop}</Button>
              </div>
            ))}
            <Button
              icon={<Plus />}
              disabled={extra.length >= 4}
              onClick={() => bot.agent !== 'direct' && change({ extraModels: [...extra, { agent: bot.agent }] })}
            >
              {t.add}
            </Button>
          </div>
        </Tabs.TabPane>
      )}
    </Tabs>
  );
}
