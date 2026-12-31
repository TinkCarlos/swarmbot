import React, { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Button, Input, Message, Popover, Select } from '@arco-design/web-react';
import { Check, Down, Refresh, Right, Search, User } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { ToolMark } from '../Avatar';
import { useBrowserLogin } from './useBrowserLogin';
import { useLabels } from '../manage/labels';
import {
  TOOLS,
  type Agent,
  type AgentAuthStatus,
  type AgentHealthResult,
  type SoloProfile,
  type ToolCatalog,
} from '../types';
import type { ActiveTool } from './Integration';
import css from './AgentModelPopover.module.css';

const AGENT_IDS = Object.keys(TOOLS) as Array<Exclude<Agent, 'acp'>>;

export interface AgentModelPopoverProps {
  value: SoloProfile;
  installed: string[];
  disabled: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  onChange: (next: SoloProfile) => void;
  onActiveTool?: (profile?: ActiveTool) => void;
}

/** Mira-style 2-column inline Agent + Model + real local Auth selector popover. */
export const AgentModelPopover: React.FC<AgentModelPopoverProps> = ({
  value,
  installed,
  disabled,
  open: controlledOpen,
  onOpenChange,
  onChange,
  onActiveTool,
}) => {
  const t = useLabels();
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const popoverId = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const permLabelId = useId();

  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = (next: boolean) => {
    setInternalOpen(next);
    onOpenChange?.(next);
  };

  const [query, setQuery] = useState('');
  const [catalogMap, setCatalogMap] = useState<Record<string, ToolCatalog>>({});
  const loadedCatalogRef = useRef<Set<string>>(new Set());
  const reqGenRef = useRef(0);
  const healthLoadedRef = useRef(false);
  const [loadingCat, setLoadingCat] = useState(false);
  const [catalogFailed, setCatalogFailed] = useState(false);
  const [healthList, setHealthList] = useState<AgentHealthResult[]>([]);
  const [authOpen, setAuthOpen] = useState(false);
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [authStatus, setAuthStatus] = useState<AgentAuthStatus | null>(null);
  const [apiKey, setApiKey] = useState('');
  const [provider, setProvider] = useState('openrouter');
  const [authBusy, setAuthBusy] = useState(false);
  const { toggle: toggleLogin, running: loginRunning } = useBrowserLogin();

  const activeAgent = value.agent;
  const catalog = catalogMap[activeAgent];

  const loadCatalog = useCallback(async (agent: Agent, force = false, gen?: number) => {
    if (!window.swarm?.catalog) return;
    setCatalogFailed(false);
    if (!force && loadedCatalogRef.current.has(agent)) {
      setLoadingCat(false);
      return;
    }
    const expectedGen = gen ?? reqGenRef.current;
    setLoadingCat(true);
    try {
      const res = await window.swarm.catalog(agent);
      if (reqGenRef.current === expectedGen) {
        setCatalogFailed(Boolean(res.unavailable));
        if (!res.unavailable) loadedCatalogRef.current.add(agent);
        setCatalogMap((prev) => ({ ...prev, [agent]: res }));
      }
    } catch {
      if (reqGenRef.current === expectedGen) setCatalogFailed(true);
    } finally {
      if (reqGenRef.current === expectedGen) {
        setLoadingCat(false);
      }
    }
  }, []);

  const loadHealthAndAuth = useCallback(async (agent: Agent, expectedGen: number, forceHealth = false) => {
    if (window.swarm?.health && (forceHealth || !healthLoadedRef.current)) {
      try {
        const list = await window.swarm.health();
        if (reqGenRef.current === expectedGen && Array.isArray(list)) {
          healthLoadedRef.current = true;
          setHealthList(list);
        }
      } catch {
        if (reqGenRef.current === expectedGen) setHealthList([]);
      }
    }
    if (window.swarm?.agentAuth && agent !== 'acp') {
      try {
        const res = await window.swarm.agentAuth(agent, { action: 'status' });
        if (reqGenRef.current === expectedGen) {
          setAuthStatus(res.ok ? res.status : null);
        }
      } catch {
        if (reqGenRef.current === expectedGen) setAuthStatus(null);
      }
    } else if (reqGenRef.current === expectedGen) {
      setAuthStatus(null);
    }
  }, []);

  // Load real default model and auth status once for the compact trigger summary.
  useEffect(() => {
    const gen = ++reqGenRef.current;
    setApiKey('');
    setProvider('openrouter');
    setAuthBusy(false);
    void loadCatalog(activeAgent, false, gen);
    if (open) {
      setAuthStatus(null);
      void loadHealthAndAuth(activeAgent, gen, true);
    } else {
      setAuthOpen(false);
      setOptionsOpen(false);
      setQuery('');
      void loadHealthAndAuth(activeAgent, gen, false);
    }
    return () => {
      reqGenRef.current += 1;
    };
  }, [open, activeAgent, loadCatalog, loadHealthAndAuth]);

  const filteredModels = useMemo(() => {
    const models = catalog?.models ?? [];
    const q = query.trim().toLowerCase();
    if (!q) return models;
    return models.filter((m) => m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q));
  }, [catalog?.models, query]);

  const selectedModel = catalog?.models.find((m) => m.id === (value.model || catalog.defaultModel));
  const displayName = selectedModel?.label.split(' — ').at(-1);
  const triggerModelLabel =
    (activeAgent === 'pi' ? selectedModel?.id : displayName) || value.model || catalog?.defaultModel || t.default;
  const model = value.model || catalog?.defaultModel;
  useLayoutEffect(() => {
    if (!onActiveTool) return;
    onActiveTool({ agent: activeAgent, model, label: selectedModel?.label });
    return () => onActiveTool(undefined);
  }, [onActiveTool, activeAgent, model, selectedModel?.label]);
  const efforts = selectedModel?.reasoningEfforts ?? catalog?.defaultReasoningEfforts ?? [];
  const contexts = selectedModel?.contextWindows ?? (!value.model ? catalog?.defaultContextWindows : undefined) ?? [];

  const handleSaveKey = async () => {
    if (!apiKey.trim() || !window.swarm?.agentAuth || activeAgent === 'acp') return;
    const gen = reqGenRef.current;
    setAuthBusy(true);
    try {
      const res = await window.swarm.agentAuth(activeAgent, {
        action: 'saveApiKey',
        ...(activeAgent === 'pi' ? { provider: provider.trim() || 'openrouter' } : {}),
        apiKey: apiKey.trim(),
      });
      if (reqGenRef.current !== gen) return;
      if (res.ok === true) {
        setAuthStatus(res.status);
        setApiKey('');
        setAuthOpen(false);
        Message.success(res.message || tr('凭据已保存', 'Saved'));
        void loadHealthAndAuth(activeAgent, gen, true);
        void loadCatalog(activeAgent, true, gen);
      } else {
        Message.error(res.error);
      }
    } catch (err) {
      if (reqGenRef.current === gen) {
        Message.error(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqGenRef.current === gen) {
        setAuthBusy(false);
      }
    }
  };

  const handleBrowserLogin = async () => {
    if (!window.swarm?.agentAuth || activeAgent === 'acp') return;
    const gen = reqGenRef.current;
    setAuthBusy(true);
    try {
      const cancelling = loginRunning(activeAgent);
      const res = await toggleLogin(activeAgent);
      if (!res) return;
      if (reqGenRef.current !== gen) return;
      if (res.ok === true) {
        setAuthStatus(res.status);
        if (!cancelling) Message.info(res.message || tr('已打开登录流程', 'Login started'));
      } else {
        Message.error(res.error);
      }
    } catch (err) {
      if (reqGenRef.current === gen) {
        Message.error(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (reqGenRef.current === gen) {
        setAuthBusy(false);
      }
    }
  };

  const agentLabel = TOOLS[activeAgent as keyof typeof TOOLS] || activeAgent;
  const activeHealth = healthList.find((h) => h.agent === activeAgent);
  const auth = authStatus?.agent === activeAgent ? authStatus : activeHealth;
  const isAuthed = auth?.authenticated;
  const authDetail = auth?.authDetail || '';
  const activePerm: NonNullable<SoloProfile['permissionMode']> =
    value.permissionMode === 'plan' || value.permissionMode === 'ask' ? value.permissionMode : 'chat';
  const permOptions: Array<{
    value: 'chat' | 'plan' | 'ask';
    label: string;
    title: string;
    hint: string;
  }> = [
    {
      value: 'chat',
      label: t.chat,
      title: t.chat,
      hint: tr('仅问答，不修改文件', 'Read-only Q&A'),
    },
    {
      value: 'plan',
      label: t.plan,
      title: t.plan,
      hint: tr('先输出规划方案', 'Plan before acting'),
    },
    {
      value: 'ask',
      label: tr('询问模式', 'Ask'),
      title: t.ask,
      hint: tr('需交互授权时拒绝', 'Rejects interactive prompts'),
    },
  ];
  const activePermMeta = permOptions.find((item) => item.value === activePerm) ?? permOptions[0];

  const handlePermKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight' && e.key !== 'ArrowUp' && e.key !== 'ArrowDown') return;
    e.preventDefault();
    const idx = permOptions.findIndex((item) => item.value === activePerm);
    const delta = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : -1;
    const nextIdx = (idx + delta + permOptions.length) % permOptions.length;
    const next = permOptions[nextIdx];
    onChange({ ...value, permissionMode: next.value });
    const container = e.currentTarget;
    requestAnimationFrame(() => {
      const target = container.querySelector<HTMLButtonElement>(`[data-perm='${next.value}']`);
      target?.focus();
    });
  };

  const accountTitle =
    activeAgent === 'dsh'
      ? t.dshCredentials
      : isAuthed
        ? authDetail
          ? `${tr('本机账号', 'Local account')} · ${authDetail}`
          : tr('本机账号', 'Local account')
        : tr('未认证 · 点击配置', 'Not signed in · Configure');
  const accountSub =
    activeAgent === 'dsh'
      ? tr('API Key · 检测不发信', 'API key · no test request')
      : isAuthed
        ? authDetail
          ? `${agentLabel} · ${tr('本机已认证', 'Authenticated locally')}`
          : tr('沿用本机 CLI 登录态', 'Uses local CLI session')
        : tr('点击配置 API Key 或浏览器登录', 'Configure API Key or browser sign-in');

  const content = (
    <div
      id={popoverId}
      className={css.popover}
      data-testid='agent-model-popover'
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing) return;
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }}
    >
      <div className={css.leftCol} role='listbox' aria-label={tr('智能体', 'Agents')}>
        <div className={css.colHeader}>{tr('智能体', 'Agents')}</div>
        {AGENT_IDS.map((id) => {
          const h = healthList.find((item) => item.agent === id);
          const available = installed.length === 0 || installed.includes(id) || id === activeAgent;
          const sub = !available
            ? tr('未安装', 'Missing')
            : h?.authenticated
              ? h.authDetail &&
                /(?:^|[^a-z0-9])api[_\s-]?key(?:$|[^a-z0-9])/i.test(h.authDetail) &&
                !/oauth/i.test(h.authDetail)
                ? 'API key'
                : tr('本机账号', 'Local')
              : h
                ? id === 'dsh'
                  ? t.pendingCheck
                  : tr('待认证', 'Sign in')
                : '';
          return (
            <button
              key={id}
              type='button'
              role='option'
              aria-label={TOOLS[id]}
              aria-selected={id === activeAgent}
              className={css.agentItem}
              data-active={id === activeAgent}
              disabled={!available}
              onClick={() => {
                setAuthOpen(false);
                onChange({ agent: id, permissionMode: value.permissionMode ?? 'chat' });
              }}
            >
              <ToolMark id={id} size={16} />
              <span className={css.agentLabel}>{TOOLS[id]}</span>
              {sub && <span className={css.agentAuth}>{sub}</span>}
            </button>
          );
        })}
      </div>

      <div className={css.rightCol}>
        <button
          type='button'
          className={css.accountCard}
          onClick={() => setAuthOpen((v) => !v)}
          aria-expanded={authOpen}
          title={authDetail || tr('本机认证 / API Key 设置', 'Local auth / API Key')}
        >
          <span className={css.accountMeta}>
            <span className={css.accountTitle}>{accountTitle}</span>
            <span className={css.accountSub}>{accountSub}</span>
          </span>
          <Right size={13} className={css.cardChevron} data-open={authOpen} />
        </button>

        {authOpen && (
          <div className={css.authPanel}>
            {authDetail && <div className={css.authHint}>{authDetail}</div>}
            {authStatus?.supportsBrowserLogin && (
              <Button size='mini' loading={authBusy} onClick={() => void handleBrowserLogin()}>
                {loginRunning(activeAgent) ? tr('取消登录', 'Cancel sign-in') : tr('本机浏览器登录', 'Browser sign-in')}
              </Button>
            )}
            {authStatus?.supportsApiKey && (
              <>
                {activeAgent === 'pi' && (
                  <Input
                    size='mini'
                    placeholder={tr('服务商（如 openrouter / deepseek）', 'Provider ID')}
                    value={provider}
                    onChange={(nextProvider) => {
                      setApiKey('');
                      setProvider(nextProvider);
                    }}
                  />
                )}
                <div className={css.authRow}>
                  <Input.Password
                    size='mini'
                    placeholder={tr('输入 API Key', 'Enter API Key')}
                    value={apiKey}
                    onChange={setApiKey}
                  />
                  <Button
                    size='mini'
                    type='primary'
                    loading={authBusy}
                    disabled={!apiKey.trim()}
                    onClick={() => void handleSaveKey()}
                  >
                    {tr('保存', 'Save')}
                  </Button>
                </div>
              </>
            )}
            {!authStatus?.supportsApiKey && !authStatus?.supportsBrowserLogin && (
              <div className={css.authHint}>
                {activeAgent === 'dsh'
                  ? (zh && authStatus?.agent === 'dsh' && authStatus.loginHint) || t.dshHint
                  : authStatus?.loginHint || tr('该工具沿用本机 CLI 登录态。', 'Uses local CLI login state.')}
              </div>
            )}
          </div>
        )}

        <Input
          size='small'
          autoFocus
          allowClear
          className={css.searchInput}
          prefix={<Search size={13} />}
          placeholder={tr('搜索模型', 'Search models')}
          value={query}
          onChange={setQuery}
          onPressEnter={() => {
            const custom = query.trim();
            if (activeAgent !== 'dsh' && custom && !filteredModels.length) {
              onChange({ ...value, model: custom });
              setOpen(false);
            }
          }}
        />

        <div className={css.modelList} role='group' aria-label={tr('模型列表', 'Models')}>
          <button
            type='button'
            className={css.modelItem}
            data-selected={!value.model}
            onClick={() => {
              onChange({ ...value, model: undefined });
              setOpen(false);
            }}
          >
            <span className={css.modelName}>{tr('工具默认模型', 'Tool default model')}</span>
            {!value.model && <Check size={13} className={css.checkIcon} />}
          </button>
          {filteredModels.map((m) => {
            const isSelected = value.model === m.id;
            return (
              <button
                key={m.id}
                type='button'
                className={css.modelItem}
                data-selected={isSelected}
                onClick={() => {
                  onChange({ ...value, model: m.id });
                  setOpen(false);
                }}
              >
                <span className={css.modelName} title={m.id}>
                  {m.label}
                </span>
                {isSelected && <Check size={13} className={css.checkIcon} />}
              </button>
            );
          })}
          {catalogFailed && (
            <div role='alert' className={css.catalogHint}>
              {t.catalogFailed}
            </div>
          )}
          {activeAgent !== 'dsh' && !catalogFailed && !loadingCat && filteredModels.length === 0 && !query.trim() && (
            <div className={css.catalogHint}>
              {tr('可在上方输入自定义模型 ID，或点击下方刷新列表', 'Enter a custom model ID above or refresh below')}
            </div>
          )}
          {activeAgent !== 'dsh' && query.trim() && !filteredModels.some((m) => m.id === query.trim()) && (
            <button
              type='button'
              className={css.modelItem}
              onClick={() => {
                onChange({ ...value, model: query.trim() });
                setOpen(false);
              }}
            >
              <span className={css.modelName}>
                {tr(`使用自定义模型: ${query.trim()}`, `Use custom model: ${query.trim()}`)}
              </span>
            </button>
          )}
        </div>

        <div className={css.optionsSection}>
          <button
            type='button'
            className={css.optionsToggle}
            data-testid='agent-options-toggle'
            aria-expanded={optionsOpen}
            onClick={() => setOptionsOpen((v) => !v)}
          >
            <span className={css.optionsSummary}>
              {activeAgent === 'dsh'
                ? activePermMeta.label
                : tr(
                    `推理 ${value.reasoningEffort || '默认'} · 权限 ${activePermMeta.label}`,
                    `Effort ${value.reasoningEffort || 'Default'} · ${activePermMeta.label}`
                  )}
            </span>
            <Right size={13} className={css.cardChevron} data-open={optionsOpen} />
          </button>

          {optionsOpen && (
            <div className={css.optionsBar}>
              {efforts.length > 0 && (
                <div className={css.optionRow}>
                  <span>{t.reasoningEffort}</span>
                  <Select
                    size='mini'
                    className={css.optionSelect}
                    value={value.reasoningEffort ?? ''}
                    onChange={(v: string) => onChange({ ...value, reasoningEffort: v || undefined })}
                    options={[
                      { value: '', label: tr('默认', 'Default') },
                      ...efforts.map((e) => ({ value: e, label: e })),
                    ]}
                  />
                </div>
              )}
              {contexts.length > 0 && (
                <div className={css.optionRow}>
                  <span>{t.contextWindow}</span>
                  <Select
                    size='mini'
                    className={css.optionSelect}
                    value={value.contextWindow ?? ''}
                    onChange={(v: string) => onChange({ ...value, contextWindow: v || undefined })}
                    options={[{ value: '', label: tr('默认', 'Default') }, ...contexts]}
                  />
                </div>
              )}
              <div className={css.permBlock}>
                <div className={css.permHeader}>
                  <span id={permLabelId} className={css.permLabel}>
                    {t.permission}
                  </span>
                  <span className={css.permHint}>{activePermMeta.hint}</span>
                </div>
                <div
                  className={css.permSegment}
                  role='radiogroup'
                  aria-labelledby={permLabelId}
                  onKeyDown={handlePermKeyDown}
                >
                  {permOptions.map((item) => {
                    const isActive = item.value === activePerm;
                    return (
                      <button
                        key={item.value}
                        type='button'
                        role='radio'
                        data-perm={item.value}
                        aria-checked={isActive}
                        data-active={isActive}
                        title={item.title}
                        tabIndex={isActive ? 0 : -1}
                        className={css.permBtn}
                        onClick={() => onChange({ ...value, permissionMode: item.value })}
                      >
                        {item.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
          )}
        </div>

        <div className={css.footer}>
          <Button
            size='mini'
            type='text'
            className={css.footerBtn}
            loading={loadingCat}
            icon={<Refresh size={12} />}
            onClick={() => void loadCatalog(activeAgent, true)}
          >
            {tr('刷新模型列表', 'Refresh models')}
          </Button>
        </div>
      </div>
    </div>
  );

  return (
    <Popover
      className={css.popoverShell}
      style={{ maxWidth: 'none' }}
      trigger='click'
      position='tl'
      triggerProps={{
        showArrow: false,
        escToClose: true,
        autoFitPosition: true,
        popupAlign: { top: 62, bottom: 10 },
        boundaryDistance: { top: 16, right: 44, bottom: 16 },
      }}
      popupVisible={open}
      onVisibleChange={(visible) => {
        if (!disabled) setOpen(visible);
      }}
      content={content}
    >
      <button
        type='button'
        ref={triggerRef}
        role='combobox'
        aria-haspopup='listbox'
        aria-controls={open ? popoverId : undefined}
        className={css.trigger}
        disabled={disabled}
        data-testid='agent-model-trigger'
        aria-label={tr('选择接力 Agent', 'Select Agent & Model')}
        aria-expanded={open}
        title={[agentLabel, triggerModelLabel, auth && accountTitle].filter(Boolean).join(' · ')}
        aria-description={[triggerModelLabel, auth && accountTitle].filter(Boolean).join(' · ')}
      >
        <ToolMark id={activeAgent} size={15} />
        <span className={css.triggerAgent}>{agentLabel}</span>
        <span className={css.triggerModel} title={value.model || catalog?.defaultModel}>
          {triggerModelLabel}
        </span>
        <span
          className={css.triggerUser}
          data-auth={auth ? (isAuthed ? 'yes' : 'no') : undefined}
          title={auth && accountTitle}
        >
          <User size={11} aria-hidden='true' />
        </span>
        <Down size={11} strokeWidth={2.5} className={css.triggerChevron} />
      </button>
    </Popover>
  );
};
