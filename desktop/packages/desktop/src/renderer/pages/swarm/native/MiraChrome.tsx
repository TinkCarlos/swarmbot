import React, { useCallback, useContext, useEffect, useRef, useState } from 'react';
import { Button, Dropdown, Input, Menu, Message, Popover, Tooltip } from '@arco-design/web-react';
import {
  AlarmClock,
  Box,
  Branch,
  ChartHistogram,
  FileText,
  Layers,
  Peoples,
  Setting,
  SettingConfig,
  ApplicationTwo,
  Down,
  EveryUser,
  FolderOpen,
  Left,
  MessageOne,
  More,
  Refresh,
  Right,
  Robot,
} from '@icon-park/react';
import { useLocation, useNavigate } from 'react-router-dom';
import { useTranslation } from 'react-i18next';
import { useOptionalThemeContext } from '@renderer/hooks/context/ThemeContext';
import { ToolMark } from '../Avatar';
import { useBrowserLogin } from './useBrowserLogin';
import { TOOLS, type Agent, type AgentAuthStatus, type AgentHealthResult } from '../types';
import { Collaboration } from './Integration';
import { clampPct, parseLocalUsageQuota, quotaForTool, type ParsedUsageQuota } from '../inbox/quota';
import { useWords } from '../words';
import { useSettingsModal } from '@renderer/components/settings/SettingsModal/useSettingsModal';
import css from './MiraChrome.module.css';

const HEALTH_AGENTS: Array<Exclude<Agent, 'acp'>> = [
  'antigravity',
  'codex',
  'claude',
  'pi',
  'dsh',
  'opencode',
  'cursor',
];
const PRIMARY_AGENT_COUNT = 4;
const QUOTA_INTERVAL_MS = 180_000;
type UsageAgent = Exclude<Agent, 'acp'>;
type UsageReading = ParsedUsageQuota & { checkedAt: number; stale?: boolean };

function formatResetCountdown(iso?: string, zh = true): string {
  if (!iso) return '';
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return '';
  const diffMs = ts - Date.now();
  if (diffMs <= 0) return zh ? '已重置' : 'now';
  const totalMin = Math.ceil(diffMs / 60_000);
  if (totalMin < 60) return `${totalMin}m`;
  const totalHr = Math.ceil(totalMin / 60);
  if (totalHr < 48) return `${totalHr}h`;
  return `${Math.ceil(totalHr / 24)}d`;
}

function shortGroupLabel(name: string): string {
  return name.replace(/\s+models$/i, '').replace(/\s+and\s+/i, ' / ');
}

function formatConciseAuthSub(detail: string | undefined, zh: boolean): string {
  const raw = detail?.replace(/\s+/g, ' ').trim() ?? '';
  if (!raw) return zh ? '已认证' : 'Authenticated';
  if (/^logged in using chatgpt/i.test(raw)) return zh ? 'ChatGPT 账号' : 'ChatGPT account';
  if (/^logged in\s*\(oauth/i.test(raw)) return zh ? 'OAuth 账号' : 'OAuth account';
  const providersMatch = /^authenticated providers:\s*([^(]+)/i.exec(raw);
  if (providersMatch) {
    const count = providersMatch[1]
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean).length;
    if (count > 0) return zh ? `已接入 ${count} 个服务商` : `${count} ${count === 1 ? 'provider' : 'providers'}`;
  }
  if (/^opencode\s+personal\s+stored/i.test(raw)) return zh ? '本机已登录' : 'Signed in locally';
  const modelsMatch = /^authenticated\s*\((\d+)\s+models?\s+available\)/i.exec(raw);
  if (modelsMatch) {
    const n = Number(modelsMatch[1]);
    return zh ? `已认证 · ${n} 个模型` : `${n} ${n === 1 ? 'model' : 'models'}`;
  }
  if (/^authenticated via /i.test(raw) && /(?:^|[^a-z0-9])api[_\s-]?key(?:$|[^a-z0-9])/i.test(raw) && !/oauth/i.test(raw)) {
    return 'API key';
  }
  return raw;
}

const QuotaPie: React.FC<{ pct?: number; size?: number }> = ({ pct, size = 12 }) => {
  const safe = clampPct(pct ?? 0);
  const r = 4.5;
  const c = 2 * Math.PI * r;
  const dash = (safe / 100) * c;
  const color = safe >= 95 ? 'var(--danger)' : safe >= 80 ? 'var(--warning)' : 'var(--text-secondary)';
  return (
    <svg width={size} height={size} viewBox='0 0 12 12' className={css.quotaPie} aria-hidden='true'>
      <circle
        cx='6'
        cy='6'
        r={r}
        fill='none'
        strokeOpacity={pct === undefined ? 0.62 : 1}
        stroke={pct === undefined ? 'var(--text-secondary)' : 'var(--mira-pie-track, var(--border-base))'}
        strokeWidth='2'
        strokeDasharray={pct === undefined ? '3 2' : undefined}
      />
      {safe > 0 && (
        <circle
          cx='6'
          cy='6'
          r={r}
          fill='none'
          stroke={color}
          strokeWidth='2'
          strokeDasharray={`${dash} ${c}`}
          strokeLinecap={safe >= 99 ? 'butt' : 'round'}
          transform='rotate(-90 6 6)'
        />
      )}
    </svg>
  );
};

const KEYBOARD_SHORTCUTS: Array<{ keys: string; zh: string; en: string }> = [
  { keys: '⌘K', zh: '搜索会话与工具', en: 'Search chats & tools' },
  { keys: '⌘N', zh: '新建对话', en: 'New chat' },
  { keys: '⌘T', zh: '新建标签页', en: 'New tab' },
  { keys: '⌘⇧T', zh: '恢复已关闭标签', en: 'Reopen closed tab' },
  { keys: '/', zh: '命令与技能菜单', en: 'Commands & skills' },
  { keys: '@', zh: '引用文件或 Bot', en: 'Mention file or Bot' },
  { keys: 'F6 / F7 / F8', zh: '切换工作区栏位焦点', en: 'Cycle pane focus' },
];

const SidebarToggleIcon: React.FC<{ size?: number; strokeWidth?: number }> = ({ size = 17, strokeWidth = 2.5 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 48 48'
    fill='none'
    stroke='currentColor'
    strokeWidth={strokeWidth}
    strokeLinecap='round'
    strokeLinejoin='round'
    aria-hidden='true'
    focusable='false'
  >
    <rect x='6' y='10' width='36' height='28' rx='5' />
    <line x1='18' y1='10' x2='18' y2='38' />
  </svg>
);

/** Crisp workspace/monitor icon for the top slot above the left rail divider. */
const WorkspaceMonitorIcon: React.FC<{ size?: number }> = ({ size = 18 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 24 24'
    fill='none'
    stroke='currentColor'
    strokeWidth='1.7'
    strokeLinecap='round'
    strokeLinejoin='round'
    aria-hidden='true'
    focusable='false'
  >
    <rect x='3' y='4' width='18' height='12.5' rx='2.5' />
    <line x1='9.5' y1='20' x2='14.5' y2='20' />
    <line x1='12' y1='16.5' x2='12' y2='20' />
  </svg>
);

/** Mira-style layered session windows icon replacing the split-pane column glyph. */
const SessionsStackIcon: React.FC<{ size?: number }> = ({ size = 18 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 24 24'
    fill='none'
    stroke='currentColor'
    strokeWidth='1.7'
    strokeLinecap='round'
    strokeLinejoin='round'
    aria-hidden='true'
    focusable='false'
  >
    <path d='M7 5.5A2 2 0 0 1 9 3.5h9a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2' />
    <rect x='4' y='7.5' width='13' height='12' rx='2.5' />
    <line x1='7.5' y1='11.8' x2='13.5' y2='11.8' />
    <line x1='7.5' y1='15.2' x2='11.5' y2='15.2' />
  </svg>
);

/** Half-filled circle contrast glyph matching Mira's right-rail theme toggle. */
const ThemeHalfCircleIcon: React.FC<{ size?: number; dark?: boolean }> = ({ size = 16, dark = false }) => (
  <svg width={size} height={size} viewBox='0 0 24 24' fill='none' aria-hidden='true' focusable='false'>
    <circle cx='12' cy='12' r='8.25' stroke='currentColor' strokeWidth='1.7' />
    {dark ? (
      <path d='M12 3.75a8.25 8.25 0 0 1 0 16.5Z' fill='currentColor' />
    ) : (
      <path d='M12 3.75a8.25 8.25 0 0 0 0 16.5Z' fill='currentColor' />
    )}
  </svg>
);

/** Circular question-mark icon for shortcuts & help popover. */
const HelpCircleIcon: React.FC<{ size?: number }> = ({ size = 16 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 24 24'
    fill='none'
    stroke='currentColor'
    strokeWidth='1.7'
    strokeLinecap='round'
    strokeLinejoin='round'
    aria-hidden='true'
    focusable='false'
  >
    <circle cx='12' cy='12' r='8.25' />
    <path d='M9.8 9.6a2.35 2.35 0 0 1 4.55.8c0 1.4-2.1 1.95-2.1 3.15' />
    <circle cx='12.25' cy='16.35' r='0.8' fill='currentColor' stroke='none' />
  </svg>
);

export interface MiraNavRailProps {
  framelessMac?: boolean;
  siderCollapsed?: boolean;
  onToggleSider?: () => void;
}

/** Far-left Mira-style icon navigation rail mapped strictly to unified AionUi + SwarmBot routes. */
export const MiraNavRail: React.FC<MiraNavRailProps> = ({ framelessMac, siderCollapsed, onToggleSider }) => {
  const location = useLocation();
  const navigate = useNavigate();
  const hub = useContext(Collaboration);
  const zh = (useTranslation().i18n.language || 'zh').startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const { pathname } = location;
  const words = useWords();
  const { openSettings, settingsModal, visible } = useSettingsModal();

  const isWorkbench = pathname === '/workbench';
  const isChat = pathname === '/guid' || pathname.startsWith('/conversation/') || pathname.startsWith('/team/');
  const isAssistants = pathname.startsWith('/assistants');
  const isScheduled = pathname.startsWith('/scheduled');
  const isSkills = pathname.startsWith('/settings/skills') || pathname.startsWith('/settings/tools');
  const isSettings = pathname.startsWith('/settings') && !isSkills;

  const unread = hub?.unreadCount ?? 0;

  return (
    <nav
      className={css.navRail}
      data-frameless={framelessMac ? 'true' : undefined}
      aria-label={tr('主导航', 'Primary navigation')}
      data-testid='mira-nav-rail'
    >
      <div className={css.railGroup}>
        {framelessMac && siderCollapsed && onToggleSider ? (
          <Tooltip content={tr('展开侧栏', 'Expand sidebar')} position='right'>
            <button
              type='button'
              className={css.railBtn}
              aria-label={tr('展开侧栏', 'Expand sidebar')}
              onClick={onToggleSider}
            >
              <SidebarToggleIcon size={17} strokeWidth={2.5} />
            </button>
          </Tooltip>
        ) : (
          <Tooltip content={tr('工作区与空间', 'Workspaces')} position='right'>
            <button
              type='button'
              className={css.railBtn}
              aria-label={tr('工作区与空间', 'Workspaces')}
              onClick={() => (hub ? hub.workspaces() : void navigate('/guid'))}
            >
              <WorkspaceMonitorIcon size={18} />
            </button>
          </Tooltip>
        )}

        <span className={css.railDivider} aria-hidden='true' />

        <Tooltip content={tr('对话', 'Chats')} position='right'>
          <button
            type='button'
            className={css.railBtn}
            data-active={isChat}
            aria-label={tr('对话', 'Chats')}
            aria-current={isChat ? 'page' : undefined}
            onClick={() => void navigate('/guid')}
          >
            <MessageOne size={18} strokeWidth={2.5} />
          </button>
        </Tooltip>

        {hub && (
          <Tooltip content={tr('会话工作台', 'Session workbench')} position='right'>
            <button
              type='button'
              className={css.railBtn}
              data-active={isWorkbench}
              aria-label={tr('会话工作台', 'Session workbench')}
              aria-current={isWorkbench ? 'page' : undefined}
              onClick={() => hub.showTools()}
            >
              <SessionsStackIcon size={18} />
              {unread > 0 && <span className={css.railBadge}>{unread > 99 ? '99+' : unread}</span>}
            </button>
          </Tooltip>
        )}

        <Tooltip content={tr('助手', 'Assistants')} position='right'>
          <button
            type='button'
            className={css.railBtn}
            data-active={isAssistants}
            aria-label={tr('助手', 'Assistants')}
            aria-current={isAssistants ? 'page' : undefined}
            onClick={() => void navigate('/assistants')}
          >
            <Peoples size={18} strokeWidth={2.5} />
          </button>
        </Tooltip>

        {hub && (
          <Tooltip content={tr('多 Bot 协作群聊', 'Multi-Bot groups')} position='right'>
            <button
              type='button'
              className={css.railBtn}
              aria-label={tr('多 Bot 协作群聊', 'Multi-Bot groups')}
              onClick={() => hub.groups()}
            >
              <EveryUser size={18} strokeWidth={2.5} />
            </button>
          </Tooltip>
        )}

        <Tooltip content={tr('定时任务', 'Scheduled tasks')} position='right'>
          <button
            type='button'
            className={css.railBtn}
            data-active={isScheduled}
            aria-label={tr('定时任务', 'Scheduled tasks')}
            aria-current={isScheduled ? 'page' : undefined}
            onClick={() => void navigate('/scheduled')}
          >
            <AlarmClock size={18} strokeWidth={2.5} />
          </button>
        </Tooltip>

        <Tooltip content={tr('技能与工具', 'Skills & tools')} position='right'>
          <button
            type='button'
            className={css.railBtn}
            data-active={isSkills}
            aria-label={tr('技能与工具', 'Skills & tools')}
            aria-current={isSkills ? 'page' : undefined}
            onClick={() => void navigate('/settings/skills')}
          >
            <ApplicationTwo size={18} strokeWidth={2.5} />
          </button>
        </Tooltip>
      </div>

      <div className={css.railGroup}>
        <Tooltip content={tr('管理 Bot 与协作', 'Manage Bots')} position='right'>
          <button
            type='button'
            className={css.railGiftBtn}
            aria-label={tr('管理 Bot 与协作', 'Manage Bots')}
            onClick={() => (hub ? hub.openBot() : void navigate('/settings/agent'))}
          >
            <Robot size={17} strokeWidth={2.5} />
          </button>
        </Tooltip>

        <Dropdown
          trigger='click'
          position='tl'
          droplist={
            <Menu
              className={css.quickMenu}
              selectable={false}
              onClickMenuItem={(key) => {
                if (key === 'usage') hub?.showQuota?.(true);
                else if (key === 'model' || key === 'about') openSettings(key);
                else void navigate('/settings/' + key);
              }}
            >
              <Menu.Item key='agent'>
                <Robot />
                {words.agents}
              </Menu.Item>
              <Menu.Item key='model'>
                <Layers />
                {words.model}
              </Menu.Item>
              {hub?.showQuota && (
                <Menu.Item key='usage'>
                  <ChartHistogram />
                  {words.usage}
                </Menu.Item>
              )}
              <Menu.Item key='appearance'>
                <SettingConfig />
                {words.appearance}
              </Menu.Item>
              <Menu.Item key='about'>
                <Setting />
                {words.system}
              </Menu.Item>
              <Menu.Item key='system'>
                <ApplicationTwo />
                {words.settings}
              </Menu.Item>
            </Menu>
          }
        >
          <Button
            type='text'
            className={css.railBtn}
            data-active={isSettings}
            aria-label={tr('设置 · SwarmBot', 'Settings · SwarmBot')}
            aria-haspopup='menu'
          >
            <span className={css.railAvatar} data-active={isSettings ? 'true' : undefined} aria-hidden='true'>
              S
            </span>
          </Button>
        </Dropdown>
        {visible && settingsModal}
      </div>
    </nav>
  );
};

/** Right-edge Mira-style utility rail with real local tool health, auth, CLI usage popover, theme toggle, and shortcuts. */
export const MiraStatusRail: React.FC = () => {
  const hub = useContext(Collaboration);
  const navigate = useNavigate();
  const themeCtx = useOptionalThemeContext();
  const theme = themeCtx?.theme ?? 'light';
  const setTheme = themeCtx?.setTheme;
  const zh = (useTranslation().i18n.language || 'zh').startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);

  const words = useWords();
  const [localOpen, setLocalOpen] = useState(false);
  const popOpen = hub?.quotaOpen ?? localOpen;
  const setPopOpen = hub?.showQuota ?? setLocalOpen;
  const [helpOpen, setHelpOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [healthList, setHealthList] = useState<AgentHealthResult[]>([]);
  const [quotaOrigin, setQuotaOrigin] = useState<string>();
  const [selectedAgent, setSelectedAgent] = useState<Exclude<Agent, 'acp'> | null>(null);
  const [authStatus, setAuthStatus] = useState<AgentAuthStatus | null>(null);
  const [authError, setAuthError] = useState<string>('');
  const [usageText, setUsageText] = useState<string>('');
  const [usageLoading, setUsageLoading] = useState(false);
  const [apiKeyInput, setApiKeyInput] = useState('');
  const [providerInput, setProviderInput] = useState('openrouter');
  const [authBusy, setAuthBusy] = useState(false);
  const { toggle: toggleLogin, running: loginRunning } = useBrowserLogin();
  const [showAllAgents, setShowAllAgents] = useState(false);
  const [usageQuotaMap, setUsageQuotaMap] = useState<Partial<Record<UsageAgent, UsageReading>>>({});
  const detailGenRef = useRef(0);
  const healthGenRef = useRef(0);
  const usageFetchGenRef = useRef<Partial<Record<Exclude<Agent, 'acp'>, number>>>({});

  const loadHealth = useCallback(async () => {
    if (!window.swarm?.health) return;
    const gen = ++healthGenRef.current;
    setLoading(true);
    try {
      const list = await window.swarm.health();
      if (healthGenRef.current === gen) {
        setHealthList(Array.isArray(list) ? list : []);
      }
    } catch {
      if (healthGenRef.current === gen) Message.warning(words.healthFailed);
    } finally {
      if (healthGenRef.current === gen) setLoading(false);
    }
  }, [words.healthFailed]);

  const fetchUsage = useCallback(async (agent: UsageAgent) => {
    if (!window.swarm?.agentInfo) return;
    const gen = (usageFetchGenRef.current[agent] ?? 0) + 1;
    usageFetchGenRef.current[agent] = gen;
    const res = await window.swarm.agentInfo(agent, 'usage').catch((e: unknown) => ({
      ok: false as const,
      error: e instanceof Error ? e.message : String(e),
    }));
    if (usageFetchGenRef.current[agent] !== gen) return;
    const parsed = res.ok === true ? parseLocalUsageQuota(res.content) : undefined;
    if (parsed?.groups.length) {
      const reading = { ...parsed, checkedAt: Date.now() };
      setUsageQuotaMap((prev) => ({ ...prev, [agent]: reading }));
    } else {
      setUsageQuotaMap((prev) => (prev[agent] ? { ...prev, [agent]: { ...prev[agent], stale: true } } : prev));
    }
    return res.ok === true ? res.content : res.error;
  }, []);

  const refreshQuotas = useCallback(() => {
    void loadHealth();
    void fetchUsage('antigravity');
    void fetchUsage('codex');
  }, [fetchUsage, loadHealth]);

  const connected = !!hub;
  useEffect(() => {
    if (!connected) return;
    refreshQuotas();
    const timer = window.setInterval(refreshQuotas, QUOTA_INTERVAL_MS);
    const usage = usageFetchGenRef.current;
    return () => {
      window.clearInterval(timer);
      healthGenRef.current++;
      for (const agent of HEALTH_AGENTS) usage[agent] = (usage[agent] ?? 0) + 1;
    };
  }, [connected, refreshQuotas]);

  useEffect(() => {
    if (popOpen) return;
    detailGenRef.current++;
    setSelectedAgent(null);
    setQuotaOrigin(undefined);
    setUsageText('');
    setAuthStatus(null);
    setAuthError('');
    setApiKeyInput('');
    setProviderInput('openrouter');
    setAuthBusy(false);
    setUsageLoading(false);
    setShowAllAgents(false);
  }, [popOpen]);

  const closeAgentDetail = useCallback(() => {
    detailGenRef.current += 1;
    setSelectedAgent(null);
    setUsageText('');
    setAuthStatus(null);
    setAuthError('');
    setApiKeyInput('');
    setAuthBusy(false);
    setUsageLoading(false);
  }, []);

  const openToolSettings = useCallback(() => {
    setPopOpen(false);
    void navigate('/settings/agent');
  }, [navigate]);

  const openAgentDetail = useCallback(async (agent: Exclude<Agent, 'acp'>, origin?: 'tool' | 'source') => {
    if (origin) setQuotaOrigin(`${origin}-${agent}`);
    const gen = ++detailGenRef.current;
    setSelectedAgent(agent);
    setUsageText('');
    setAuthStatus(null);
    setAuthError('');
    setApiKeyInput('');
    setProviderInput('openrouter');
    setAuthBusy(false);
    setUsageLoading(false);
    if (!window.swarm?.agentAuth) return;
    try {
      const res = await window.swarm.agentAuth(agent, { action: 'status' });
      if (detailGenRef.current !== gen) return;
      if (res.ok === true) {
        setAuthStatus(res.status);
      } else {
        setAuthError(res.error);
      }
    } catch (err) {
      if (detailGenRef.current === gen) {
        setAuthError(err instanceof Error ? err.message : String(err));
      }
    }
  }, []);

  const fetchRealUsage = async (agent: UsageAgent) => {
    const gen = detailGenRef.current;
    setUsageLoading(true);
    const value = await fetchUsage(agent);
    if (detailGenRef.current === gen) {
      setUsageText(value ?? words.noQuota);
      setUsageLoading(false);
    }
  };

  const handleSaveApiKey = useCallback(async () => {
    if (!selectedAgent || !apiKeyInput.trim() || !window.swarm?.agentAuth) return;
    const gen = detailGenRef.current;
    setAuthBusy(true);
    try {
      const res = await window.swarm.agentAuth(selectedAgent, {
        action: 'saveApiKey',
        ...(selectedAgent === 'pi' ? { provider: providerInput.trim() || 'openrouter' } : {}),
        apiKey: apiKeyInput.trim(),
      });
      if (detailGenRef.current !== gen) return;
      if (res.ok === true) {
        setAuthStatus(res.status);
        setAuthError('');
        setApiKeyInput('');
        Message.success(res.message || tr('凭据已更新', 'Credentials saved'));
        void loadHealth();
      } else {
        Message.error(res.error);
      }
    } catch (err) {
      if (detailGenRef.current === gen) {
        Message.error(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (detailGenRef.current === gen) {
        setAuthBusy(false);
      }
    }
  }, [apiKeyInput, loadHealth, providerInput, selectedAgent, tr]);

  const handleBrowserLogin = async () => {
    if (!selectedAgent || !window.swarm?.agentAuth) return;
    const gen = detailGenRef.current;
    setAuthBusy(true);
    try {
      const cancelling = loginRunning(selectedAgent);
      const res = await toggleLogin(selectedAgent);
      if (!res) return;
      if (detailGenRef.current !== gen) return;
      if (res.ok === true) {
        setAuthStatus(res.status);
        setAuthError('');
        if (!cancelling) Message.info(res.message || tr('已拉起浏览器登录', 'Browser login started'));
      } else {
        Message.error(res.error);
      }
    } catch (err) {
      if (detailGenRef.current === gen) {
        Message.error(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (detailGenRef.current === gen) {
        setAuthBusy(false);
      }
    }
  };

  if (!hub) return null;

  const installedCount = healthList.length ? healthList.filter((h) => h.installed).length : hub.installed.length;
  const authCount = healthList.filter((h) => h.installed && h.authenticated).length;
  const visibleAgents = showAllAgents ? HEALTH_AGENTS : HEALTH_AGENTS.slice(0, PRIMARY_AGENT_COUNT);
  const hiddenCount = Math.max(0, HEALTH_AGENTS.length - PRIMARY_AGENT_COUNT);
  const selectedQuota = selectedAgent ? usageQuotaMap[selectedAgent] : undefined;

  const tool = hub.activeTool;
  const focusedAgent = HEALTH_AGENTS.find((a) => a === tool?.agent);
  const focusedReading = focusedAgent ? usageQuotaMap[focusedAgent] : undefined;
  const current = tool ? quotaForTool(tool, focusedReading) : undefined;
  const used = current?.primary5h ?? current?.primary7d;
  const windowLabel = current?.primary5h !== undefined ? '5h' : '7d';
  const triggerHint = tool
    ? [
        tool.label || tool.model || (focusedAgent && TOOLS[focusedAgent]) || tool.agent,
        used === undefined ? words.noQuota : windowLabel + ' · ' + used + '% ' + words.used,
        focusedReading?.stale && words.previousReading,
      ]
        .filter(Boolean)
        .join(' · ')
    : tr('本机工具认证与真实用量', 'Local tools auth & usage');

  const popoverContent = (
    <div
      className={css.statusPopover}
      role='dialog'
      aria-label={tr('额度', 'Quotas')}
      data-testid='mira-status-popover'
    >
      {selectedAgent ? (
        <div className={css.detailWrap}>
          <div className={css.popHead}>
            <Button
              size='mini'
              type='text'
              className={css.popIconBtn}
              icon={<Left size={13} />}
              aria-label={tr('返回', 'Back')}
              autoFocus
              onClick={closeAgentDetail}
            />
            <ToolMark id={selectedAgent} size={16} />
            <strong>{TOOLS[selectedAgent]}</strong>
            <span className={css.spacer} />
            <Button
              size='mini'
              type='text'
              className={css.popIconBtn}
              icon={<Refresh size={13} />}
              aria-label={tr('刷新状态', 'Refresh')}
              onClick={() => void openAgentDetail(selectedAgent)}
            />
            <Button
              size='mini'
              type='text'
              className={css.popIconBtn}
              icon={<More size={14} />}
              aria-label={tr('更多设置', 'More settings')}
              onClick={openToolSettings}
            />
          </div>

          {selectedQuota && selectedQuota.groups.length > 0 && (
            <div className={css.quotaTable} data-testid='mira-detail-quota-table'>
              <div className={css.quotaTableHead}>
                <span>{tr('已用 / 距重置', 'Used / reset')}</span>
                <span>5h</span>
                <span>7d</span>
              </div>
              {selectedQuota.groups.map((grp) => (
                <div key={grp.name} className={css.quotaTableRow}>
                  <span className={css.quotaGroupName} title={grp.name}>
                    {shortGroupLabel(grp.name)}
                  </span>
                  <span className={css.quotaCell}>
                    {grp.w5h ? (
                      grp.w5h.disabled ? (
                        <span className={css.quotaMuted}>{tr('禁用', 'Off')}</span>
                      ) : (
                        <>
                          <QuotaPie pct={grp.w5h.usedPct} size={11} />
                          <span className={grp.w5h.usedPct >= 95 ? css.quotaDanger : undefined}>
                            {grp.w5h.usedPct}%
                          </span>
                          {grp.w5h.resetAt && formatResetCountdown(grp.w5h.resetAt, zh) && (
                            <span className={css.quotaMuted}>{formatResetCountdown(grp.w5h.resetAt, zh)}</span>
                          )}
                        </>
                      )
                    ) : (
                      <span className={css.quotaMuted}>—</span>
                    )}
                  </span>
                  <span className={css.quotaCell}>
                    {grp.w7d ? (
                      grp.w7d.disabled ? (
                        <span className={css.quotaMuted}>{tr('禁用', 'Off')}</span>
                      ) : (
                        <>
                          <QuotaPie pct={grp.w7d.usedPct} size={11} />
                          <span className={grp.w7d.usedPct >= 95 ? css.quotaDanger : undefined}>
                            {grp.w7d.usedPct}%
                          </span>
                          {grp.w7d.resetAt && formatResetCountdown(grp.w7d.resetAt, zh) && (
                            <span className={css.quotaMuted}>{formatResetCountdown(grp.w7d.resetAt, zh)}</span>
                          )}
                        </>
                      )
                    ) : (
                      <span className={css.quotaMuted}>—</span>
                    )}
                  </span>
                </div>
              ))}
            </div>
          )}

          <div className={css.detailCardActive}>
            <div className={css.detailRow}>
              <span className={css.detailLabel}>{tr('本机状态', 'Status')}</span>
              <span className={css.detailValue}>
                {authError
                  ? tr(`状态查询失败：${authError}`, `Status check failed: ${authError}`)
                  : !authStatus
                    ? tr('读取中…', 'Loading…')
                    : authStatus.installed
                      ? authStatus.authenticated
                        ? `${tr('已认证', 'Authenticated')}${authStatus.version ? ` · v${authStatus.version}` : ''}`
                        : tr('已安装，未登录/未配 Key', 'Installed, not signed in')
                      : tr('未检测到 CLI', 'CLI not detected')}
              </span>
            </div>
            {authStatus?.authDetail && (
              <div className={css.detailRow}>
                <span className={css.detailLabel}>{tr('认证来源', 'Source')}</span>
                <span className={css.detailValueClamp} title={authStatus.authDetail}>
                  {authStatus.authDetail}
                </span>
              </div>
            )}
            {authStatus?.binaryPath && (
              <div className={css.detailRow}>
                <span className={css.detailLabel}>{tr('路径', 'Binary')}</span>
                <span className={css.detailValueMono} title={authStatus.binaryPath}>
                  {authStatus.binaryPath}
                </span>
              </div>
            )}
          </div>

          {authStatus?.supportsBrowserLogin && (
            <Button size='small' className={css.detailActionBtn} loading={authBusy} onClick={() => void handleBrowserLogin()}>
              {loginRunning(selectedAgent) ? tr('取消登录', 'Cancel sign-in') : tr('使用本机浏览器登录', 'Sign in via browser')}
            </Button>
          )}

          {authStatus?.supportsApiKey && (
            <div className={css.detailWrap}>
              {selectedAgent === 'pi' && (
                <Input
                  size='small'
                  placeholder={tr('服务商 ID（如 openrouter / deepseek）', 'Provider ID (e.g. openrouter)')}
                  value={providerInput}
                  onChange={(value) => {
                    setApiKeyInput('');
                    setProviderInput(value);
                  }}
                />
              )}
              <div className={css.keyRow}>
                <Input.Password
                  size='small'
                  placeholder={tr('输入 API Key（仅存本机）', 'Enter local API key')}
                  value={apiKeyInput}
                  onChange={setApiKeyInput}
                />
                <Button
                  size='small'
                  type='primary'
                  loading={authBusy}
                  disabled={!apiKeyInput.trim()}
                  onClick={() => void handleSaveApiKey()}
                >
                  {tr('保存', 'Save')}
                </Button>
              </div>
            </div>
          )}

          {selectedAgent === 'codex' || selectedAgent === 'antigravity' ? (
            <Button
              size='small'
              className={css.detailActionBtn}
              loading={usageLoading}
              onClick={() => void fetchRealUsage(selectedAgent)}
            >
              {tr('查询本机真实用量（usage）', 'Fetch real local usage')}
            </Button>
          ) : (
            <div className={css.quotaMuted}>{words.noQuota}</div>
          )}
          {usageText && <pre className={css.usageOutput}>{usageText}</pre>}
        </div>
      ) : (
        <>
          <div className={css.popHead}>
            <strong>{tr('额度', 'Quotas')}</strong>
            <span className={css.spacer} />
            <button
              type='button'
              className={css.headActionLink}
              disabled={loading}
              aria-label={tr('刷新本机工具状态', 'Refresh local tools')}
              onClick={refreshQuotas}
            >
              <span>{tr('刷新状态', 'Refresh')}</span>
              <Refresh size={12} className={loading ? css.spin : undefined} />
            </button>
          </div>

          <div className={css.summaryStrip}>
            <button type='button' className={css.summaryBox} onClick={openToolSettings}>
              <span className={css.summaryText}>
                <span className={css.summaryLabel}>{tr('已安装工具', 'Installed')}</span>
                <span className={css.summaryVal}>
                  {installedCount} / {HEALTH_AGENTS.length}
                </span>
              </span>
              <Right size={12} className={css.rowChevron} />
            </button>
            <button type='button' className={css.summaryBox} onClick={refreshQuotas}>
              <span className={css.summaryText}>
                <span className={css.summaryLabel}>{tr('已认证可用', 'Authenticated')}</span>
                <span className={css.summaryVal}>
                  {healthList.length ? `${authCount} / ${installedCount}` : tr('检测中…', 'Checking…')}
                </span>
              </span>
            </button>
          </div>

          <div className={css.sectionToolbar}>
            <span className={css.sectionToolbarTitle}>
              {tr('各智能体额度与来源', 'Agent quotas & sources')}
              <Tooltip
                content={tr(
                  '展示本机真实 CLI 登录态与本地 usage 命令返回的窗口用量',
                  'Shows real local CLI authentication and usage window metrics'
                )}
                position='top'
              >
                <span className={css.sectionHelpDot} aria-hidden='true'>
                  ?
                </span>
              </Tooltip>
            </span>
            {hub.rescanAgents && (
              <button
                type='button'
                className={css.scanPill}
                onClick={() => {
                  setPopOpen(false);
                  hub.rescanAgents?.();
                }}
              >
                {tr('全面扫描', 'Scan all')}
              </button>
            )}
          </div>

          <div className={css.agentList}>
            {visibleAgents.map((agent) => {
              const item = healthList.find((h) => h.agent === agent);
              const isInstalled = item ? item.installed : hub.installed.includes(agent);
              const reading = usageQuotaMap[agent];
              const quota = agent === tool?.agent ? current : reading;
              const isApiSource = Boolean(
                item?.authenticated &&
                item.authDetail &&
                /(?:^|[^a-z0-9])api[_\s-]?key(?:$|[^a-z0-9])/i.test(item.authDetail) &&
                !/oauth/i.test(item.authDetail)
              );
              const sourceLabel = !isInstalled
                ? tr('未安装', 'Missing')
                : !item
                  ? tr('检测中', 'Checking')
                  : !item.authenticated
                    ? tr('待认证', 'Sign in')
                    : isApiSource
                      ? 'API key'
                      : tr('本机账号', 'Local');
              const fallbackSub =
                agent === tool?.agent && reading && !current
                  ? words.noQuota
                  : !isInstalled
                    ? tr('未安装', 'Not installed')
                    : item?.authenticated
                      ? formatConciseAuthSub(item.authDetail, zh)
                      : item?.authDetail
                        ? item.authDetail
                        : item
                          ? tr('待认证', 'Auth needed')
                          : tr('检测中…', 'Checking…');
              const subTitle = item?.authDetail?.trim() || fallbackSub;
              const hasQuota = Boolean(quota && (quota.primary5h !== undefined || quota.primary7d !== undefined));
              return (
                <div key={agent} className={css.agentRow}>
                  <button
                    type='button'
                    className={css.agentRowMain}
                    autoFocus={popOpen && quotaOrigin === `tool-${agent}`}
                    onClick={() => void openAgentDetail(agent, 'tool')}
                  >
                    <ToolMark id={agent} size={18} />
                    <span className={css.agentMeta}>
                      <span className={css.agentName}>{TOOLS[agent]}</span>
                      <span
                        className={css.agentSub}
                        title={hasQuota && reading ? new Date(reading.checkedAt).toLocaleTimeString() : subTitle}
                      >
                        {hasQuota ? (
                          <span className={css.quotaInline}>
                            {reading?.stale && <span>{words.previousReading}</span>}
                            {quota?.primary5h !== undefined && (
                              <span className={css.quotaChip}>
                                <span className={css.quotaWindow}>5h</span>
                                <QuotaPie pct={quota.primary5h} size={11} />
                                <span className={quota.primary5h >= 95 ? css.quotaDanger : undefined}>
                                  {quota.primary5h}%
                                </span>
                              </span>
                            )}
                            {quota?.primary7d !== undefined && (
                              <span className={css.quotaChip}>
                                <span className={css.quotaWindow}>7d</span>
                                <QuotaPie pct={quota.primary7d} size={11} />
                                <span className={quota.primary7d >= 95 ? css.quotaDanger : undefined}>
                                  {quota.primary7d}%
                                </span>
                              </span>
                            )}
                          </span>
                        ) : (
                          fallbackSub
                        )}
                      </span>
                    </span>
                    <Right size={12} className={css.rowChevron} />
                  </button>
                  <button
                    type='button'
                    className={css.sourcePill}
                    data-muted={!isInstalled ? 'true' : undefined}
                    aria-label={`${TOOLS[agent]} ${sourceLabel}`}
                    autoFocus={popOpen && quotaOrigin === `source-${agent}`}
                    onClick={() => void openAgentDetail(agent, 'source')}
                  >
                    <span className={css.sourcePillText}>{sourceLabel}</span>
                  </button>
                </div>
              );
            })}
          </div>

          <div className={css.collapseFootRow}>
            {hiddenCount > 0 ? (
              <button
                type='button'
                className={css.subtleLink}
                onClick={() => setShowAllAgents((v) => !v)}
              >
                <span>
                  {showAllAgents
                    ? tr('收起', 'Collapse')
                    : tr(`展开其余 ${hiddenCount} 个`, `Show ${hiddenCount} more`)}
                </span>
                <Down size={11} className={showAllAgents ? css.chevronUp : undefined} />
              </button>
            ) : (
              <span />
            )}
            <button type='button' className={css.subtleLink} onClick={openToolSettings}>
              <span>{tr('去工具设置', 'Tool settings')}</span>
              <Right size={12} />
            </button>
          </div>

          <button
            type='button'
            className={css.connectRow}
            onClick={() => {
              setPopOpen(false);
              void navigate('/settings/model');
            }}
          >
            <span>{tr('接入账号或 API key', 'Connect account or API key')}</span>
            <Right size={12} className={css.rowChevron} />
          </button>
        </>
      )}
    </div>
  );

  const helpContent = (
    <div className={css.helpPopover} role='dialog' aria-label={tr('快捷键与帮助', 'Shortcuts & Help')} data-testid='mira-help-popover'>
      <div className={css.popHead}>
        <strong>{tr('快捷键与帮助', 'Shortcuts & Help')}</strong>
      </div>
      <div className={css.shortcutList}>
        {KEYBOARD_SHORTCUTS.map((sc) => (
          <div key={sc.keys} className={css.shortcutRow}>
            <span className={css.shortcutDesc}>{tr(sc.zh, sc.en)}</span>
            <kbd className={css.kbd}>{sc.keys}</kbd>
          </div>
        ))}
      </div>
      <div className={css.popFoot}>
        <Button
          size='mini'
          type='text'
          onClick={() => {
            setHelpOpen(false);
            void navigate('/settings/system');
          }}
        >
          {tr('系统设置与诊断', 'System settings')}
        </Button>
      </div>
    </div>
  );

  return (
    <aside
      className={css.statusRail}
      aria-label={tr('工作区快捷状态', 'Workspace status rail')}
      data-testid='mira-status-rail'
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing || !(popOpen || helpOpen)) return;
        event.stopPropagation();
        event.currentTarget.querySelector<HTMLButtonElement>('[data-open="true"]')?.focus();
        setPopOpen(false);
        setHelpOpen(false);
      }}
    >
      <div className={css.railGroup}>
        <Dropdown
          trigger='click'
          position='br'
          droplist={
            <Menu
              className={css.quickMenu}
              selectable={false}
              onClickMenuItem={(key) => {
                if (key === 'files' || key === 'git' || key === 'artifacts') hub.openWorkspace?.(key);
                else hub.workspaces();
              }}
            >
              <Menu.Item key='files'>
                <FileText />
                {words.reviewFiles}
              </Menu.Item>
              <Menu.Item key='git'>
                <Branch />
                Git
              </Menu.Item>
              <Menu.Item key='artifacts'>
                <Box />
                {words.artifacts}
              </Menu.Item>
              <Menu.Item key='projects'>
                <FolderOpen />
                {words.projects}
              </Menu.Item>
            </Menu>
          }
        >
          <Button type='text' className={css.railBtn} aria-label={words.workspaceMenu} aria-haspopup='menu'>
            <FolderOpen size={15} strokeWidth={2.5} />
          </Button>
        </Dropdown>
        <Tooltip content={tr('Bot 管理', 'Manage Bots')} position='left'>
          <button
            type='button'
            className={css.railBtn}
            aria-label={tr('Bot 管理', 'Manage Bots')}
            onClick={() => hub.openBot()}
          >
            <Robot size={15} strokeWidth={2.5} />
          </button>
        </Tooltip>
        <span className={css.railDividerShort} aria-hidden='true' />
        <Tooltip
          content={tr(
            `活跃会话 ${hub.runningCount ?? 0} · 已配 Bot ${hub.botCount ?? 0}`,
            `Active ${hub.runningCount ?? 0} · Bots ${hub.botCount ?? 0}`
          )}
          position='left'
        >
          <button
            type='button'
            className={`${css.railBtn} ${css.statusBadgedBtn}`}
            aria-label={tr('多 Bot 协作群聊', 'Multi-Bot groups')}
            onClick={() => hub.groups()}
          >
            <EveryUser size={16} strokeWidth={2.5} />
            <span className={css.statusBadge}>
              {hub.runningCount ?? 0}/{hub.botCount ?? 0}
            </span>
          </button>
        </Tooltip>
      </div>

      <div className={css.railGroup}>
        <Popover
          className={css.statusPopoverShell}
          style={{ maxWidth: 'none' }}
          trigger='click'
          position='lb'
          triggerProps={{
            showArrow: false,
            autoFitPosition: true,
            popupAlign: { left: 10 },
            boundaryDistance: { top: 16, bottom: 16 },
          }}
          popupVisible={popOpen}
          onVisibleChange={setPopOpen}
          content={popoverContent}
        >
          <Tooltip content={triggerHint} position='left' popupVisible={popOpen ? false : undefined}>
            <button
              type='button'
              className={css.railBtn}
              data-open={popOpen ? 'true' : undefined}
              aria-expanded={popOpen}
              aria-haspopup='dialog'
              data-testid='mira-status-popover-trigger'
              title={triggerHint}
              aria-description={triggerHint}
              data-model={tool?.model}
              data-used-percent={used}
              aria-label={tr('本机工具认证与真实用量', 'Local tools auth & usage')}
            >
              <QuotaPie pct={used} size={18} />
            </button>
          </Tooltip>
        </Popover>

        {setTheme && (
          <Tooltip content={theme === 'dark' ? tr('切换浅色', 'Light theme') : tr('切换深色', 'Dark theme')} position='left'>
            <button
              type='button'
              className={css.railBtn}
              data-testid='mira-theme-toggle'
              aria-label={theme === 'dark' ? tr('切换浅色', 'Light theme') : tr('切换深色', 'Dark theme')}
              onClick={() => void setTheme(theme === 'dark' ? 'light' : 'dark')}
            >
              <ThemeHalfCircleIcon size={16} dark={theme === 'dark'} />
            </button>
          </Tooltip>
        )}

        <Popover
          className={css.statusPopoverShell}
          style={{ maxWidth: 'none' }}
          trigger='click'
          position='lb'
          triggerProps={{
            showArrow: false,
            autoFitPosition: true,
            popupAlign: { left: 10 },
            boundaryDistance: { top: 16, bottom: 16 },
          }}
          popupVisible={helpOpen}
          onVisibleChange={setHelpOpen}
          content={helpContent}
        >
          <Tooltip
            content={tr('快捷键与帮助', 'Shortcuts & help')}
            position='left'
            popupVisible={helpOpen ? false : undefined}
          >
            <button
              type='button'
              className={css.railBtn}
              data-open={helpOpen ? 'true' : undefined}
              aria-expanded={helpOpen}
              aria-haspopup='dialog'
              data-testid='mira-help-popover-trigger'
              aria-label={tr('快捷键与帮助', 'Shortcuts & help')}
            >
              <HelpCircleIcon size={16} />
            </button>
          </Tooltip>
        </Popover>
      </div>
    </aside>
  );
};
