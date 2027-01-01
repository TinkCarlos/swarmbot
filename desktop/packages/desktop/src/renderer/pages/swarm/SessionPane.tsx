import React, { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Button, Input, Dropdown, Menu, Message, Popover, Tooltip, Select } from '@arco-design/web-react';
import {
  ArrowDown,
  ArrowUp,
  Branch,
  Down,
  Up,
  Copy,
  More,
  PeoplePlus,
  Close,
  Column,
  Config,
  EveryUser,
  FolderOpen,
  FullScreen,
  OffScreen,
  FileText,
  Plus,
  Robot,
  Terminal,
} from '@icon-park/react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { SWARM_ATTACHMENT_BYTES, SWARM_MAX_ATTACHMENTS } from '@/common/config/constants';
import { GroupMessage, Supplement } from './GroupHistory/GroupMessage';
import { useGroupHistory } from './GroupHistory/useGroupHistory';
import { useLayoutContext } from '@renderer/hooks/context/LayoutContext';
import SlashCommandMenu, { type SlashCommandMenuItem } from '@renderer/components/chat/SlashCommandMenu';
import {
  TOOLS,
  active,
  type Agent,
  type GroupBinding,
  type Msg,
  type RunActivity,
  type PreparedAttachment,
  type Project,
  type PublishMode,
  type ReviewFileEntry,
  type ReviewTabKey,
  type SendExtras,
  type SlashCommandCatalog,
  type SlashCommandDescriptor,
  type SoloProfile,
  type Directory,
  type State,
  type Session,
  type Request,
} from './types';
import { useWords } from './words';
import type { Pane } from './panes';
import { SessionAvatar, BotAvatar, ToolMark } from './Avatar';
import { firstPrompt, sanitizeSessionTitle } from './inbox/inboxModel';
import { useTranslation } from 'react-i18next';
import { Collaboration, type ActiveTool } from './native/Integration';
import { AgentModelPopover } from './native/AgentModelPopover';
import { useToolCommandPanel } from './native/ToolCommandPanel';
import { SlashCommandDialog, type SlashDialogState } from './native/SlashCommandDialog';
import {
  NativeTerminal,
  markTerminalTabClosed,
  resetTerminalInstances,
  terminalSlotKey,
  useTerminalSlots,
} from './native/Terminal';
import { useLabels } from './manage/labels';
import { FilePreviewPane } from './review/FilePreviewPane';
import { LineDiffPane, type DiffTarget } from './review/LineDiffPane';
import { ReviewDrawer } from './review/ReviewDrawer';
import { callReview } from './review/reviewApi';
import { ModelFailure } from './inbox/ModelFailure';
import css from './Workbench.module.css';

const SESSION_TYPE = 'text/x-swarm-session';
const soloDrafts = new Map<string, SoloProfile>();

type StoredAttachment = { id: string; relativePath: string; item: PreparedAttachment };
export type InnerTab =
  | { id: string; kind: 'file'; title: string; path: string; binding?: GroupBinding; version?: string }
  | { id: string; kind: 'diff'; title: string; target: DiffTarget }
  | {
      id: string;
      kind: 'terminal';
      title: string;
      tabId: string;
      launch: { command: string; nonce: string };
    };

type NativeOpenSignal = { target: string; nonce: string };

const sessionAttachments = new Map<string, StoredAttachment[]>();
const supplementTargets = new Map<string, { id: string; inserted: boolean }>();

export function transferDraftAttachments(id: string, attachments?: PreparedAttachment[]) {
  if (attachments?.length) {
    sessionAttachments.set(id, attachments.map((item) => ({
      id: crypto.randomUUID(), relativePath: item.kind === 'file' ? item.name : item.path, item,
    })));
  } else sessionAttachments.delete(id);
}
const sessionWorkspacePaths = new Map<string, string[]>();
const sessionPublishModes = new Map<string, PublishMode>();
const sessionSelectedTurns = new Map<string, string>();
const sessionScrollPositions = new Map<string, number>();
const sessionInnerTabState = new Map<string, { tabs: InnerTab[]; activeId: string }>();
let terminalTabCounter = 0;

const projectBranchCache = new Map<string, string>();
function useProjectBranch(projectId?: string): string {
  const [branch, setBranch] = useState(() => (projectId ? (projectBranchCache.get(projectId) ?? '') : ''));
  useEffect(() => {
    if (!projectId || !window.swarm?.gitSummary) {
      setBranch('');
      return;
    }
    let cancelled = false;
    const refresh = () => {
      void window.swarm
        ?.gitSummary?.(projectId)
        .then((summary) => {
          const next = summary?.isGitRepo && summary.branch ? summary.branch : '';
          projectBranchCache.set(projectId, next);
          if (!cancelled) setBranch(next);
        })
        .catch(() => {
          if (!cancelled) setBranch('');
        });
    };
    setBranch(projectBranchCache.get(projectId) ?? '');
    refresh();
    window.addEventListener('focus', refresh);
    return () => {
      cancelled = true;
      window.removeEventListener('focus', refresh);
    };
  }, [projectId]);
  return branch;
}

/** Clears per-session UI memory maps (used by isolated DOM tests). */
export function resetSwarmSessionUiState() {
  soloDrafts.clear();
  sessionAttachments.clear();
  supplementTargets.clear();
  sessionWorkspacePaths.clear();
  sessionPublishModes.clear();
  sessionSelectedTurns.clear();
  sessionScrollPositions.clear();
  sessionInnerTabState.clear();
  projectBranchCache.clear();
  terminalTabCounter = 0;
  resetTerminalInstances();
}

const MODAL_GUARD_SELECTOR = '.arco-modal, [aria-modal="true"], .arco-drawer-wrapper:not(.arco-drawer-wrapper-hide)';

function isModalHidden(el: Element): boolean {
  if (el.closest('[hidden], .arco-drawer-wrapper-hide')) return true;
  const wrapper = el.closest('.arco-modal-wrapper, .arco-drawer-wrapper');
  if (wrapper && (wrapper as HTMLElement).style?.display === 'none') return true;
  return (el as HTMLElement).style?.display === 'none';
}

function hasActiveModal(): boolean {
  return Array.from(document.querySelectorAll(MODAL_GUARD_SELECTOR)).some((el) => !isModalHidden(el));
}

function isStandaloneWorkbenchLocation(): boolean {
  const hashPath = window.location.hash.replace(/^#/, '').split('?')[0];
  if (hashPath) return hashPath === '/workbench';
  return window.location.pathname === '/' || window.location.pathname === '/workbench';
}

// Match the mention boundary used by workbench/run.rs.
const MENTION_START = /(?:^|[^a-zA-Z0-9_])@$/;
function mentionsId(text: string, id: string) {
  for (const match of text.matchAll(/(?:^|[^a-zA-Z0-9_])@([a-zA-Z0-9_-]+)/g)) {
    if (match[1] === id) return true;
  }
  return false;
}
// Local solo slash query supporting skill:<name> (colons/dots/underscores/hyphens) without altering shared native hooks.
const SOLO_SLASH_RE = /^\/([a-zA-Z0-9_.:-]*)$/;

function isSingleToolCommand(text: string) {
  return text.length <= 4096 && ![...text].some((ch) => ch.charCodeAt(0) < 32 || ch.charCodeAt(0) === 127);
}

function applyProfileSlash(
  name: string,
  arg: string,
  profile: SoloProfile,
  open: () => void,
  change: (next: SoloProfile) => void,
  invalid: () => void
) {
  if (!['model', 'models', 'thinking'].includes(name)) return false;
  if (!arg) open();
  else if (name === 'thinking') {
    if (/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,31}$/.test(arg)) change({ ...profile, reasoningEffort: arg });
    else invalid();
  } else if (
    /^[a-zA-Z0-9][a-zA-Z0-9._:+/#@-]{0,127}$/.test(arg) &&
    !arg.split('/').some((s) => !s || s === '.' || s === '..')
  ) {
    change({ agent: profile.agent, permissionMode: profile.permissionMode, model: arg });
  } else invalid();
  return true;
}

function matchSlashIndices(name: string, query: string): number[] | null {
  const keyword = query.trim().toLowerCase();
  if (!keyword) return [];
  const idx = name.toLowerCase().indexOf(keyword);
  if (idx < 0) return null;
  return Array.from({ length: keyword.length }, (_, k) => idx + k);
}

export type LocatedHitTarget = {
  groupId: string;
  turnId: string;
  messageId?: string;
  seq?: string;
  runId?: string;
  text?: string;
  contextMessages?: Array<{
    seq: string;
    turnId: string;
    senderName: string;
    senderType: string;
    contentMd: string;
    runId?: string | null;
  }>;
  nonce: string;
};

const paneZh = {
  others: '关闭其他标签页',
  recover: '恢复关闭的标签页',
  fork: '从此消息分叉',
  copy: '复制消息',
  terminal: '打开原生终端',
  returnTerminal: '返回原生终端',
  transcript: '返回聊天记录',
  resume: '在原工具续聊',
  unsupported: '此来源不支持原生续聊，仅可查看记录',
  invite: '请先邀请成员',
  progress: '执行过程',
  mentions: '输入消息，输入 @ 选择成员',
  menu: '标签页操作',
  history: '只读历史',
  singleCmd: '请一次输入一条命令，不含换行',
  status: {
    running: '执行中…',
    completed: '已回复',
    merged: '已合并',
    passed: '未参与',
    skipped: '仅生成补丁',
    failed: '失败',
    cancelled: '已取消',
    stopped: '已停止',
    unknown: '待核实',
    conflict: '有冲突',
    gate_failed: '门禁未通过',
  } as Record<string, string>,
};
const paneEn: typeof paneZh = {
  others: 'Close other tabs',
  recover: 'Reopen closed tab',
  fork: 'Fork from this message',
  copy: 'Copy message',
  terminal: 'Open native terminal',
  returnTerminal: 'Return to terminal',
  transcript: 'Back to transcript',
  resume: 'Resume in original tool',
  unsupported: 'This source does not support resuming. History is read-only.',
  invite: 'Invite members first',
  progress: 'Activity',
  mentions: 'Message · Type @ to mention',
  menu: 'Tab actions',
  history: 'Read-only history',
  singleCmd: 'Enter a single command without line breaks',
  status: {
    running: 'Working…',
    completed: 'Replied',
    merged: 'Merged',
    passed: 'Sat out',
    skipped: 'Patch only',
    failed: 'Failed',
    cancelled: 'Cancelled',
    stopped: 'Stopped',
    unknown: 'Unverified',
    conflict: 'Conflict',
    gate_failed: 'Gate failed',
  },
};
const usePaneWords = () => (useTranslation().i18n.language?.startsWith('zh') ? paneZh : paneEn);

/** Generic marks for callers without a session. */
export function Mark({ id }: { id: string }) {
  if (id === 'group' || id === 'bot')
    return <span className={css.mark}>{id === 'group' ? <EveryUser /> : <Robot />}</span>;
  return <ToolMark id={id} size={16} />;
}
export const target = (s: Session) => (s.kind === 'solo' ? s.targetId : s.kind);
export const label = (s: Session, data: State) =>
  s.kind === 'solo'
    ? TOOLS[s.targetId as keyof typeof TOOLS] || s.title
    : (s.kind === 'bot' ? data.bots : data.groups).find((v) => v.id === s.targetId)?.name || s.title;
export const tabTitle = (s: Session, data: State) => {
  if (s.renamed && s.title.trim()) return s.title.trim();
  if (s.native) return sanitizeSessionTitle(s.title) || firstPrompt(s) || label(s, data);
  return firstPrompt(s) || label(s, data);
};
export const basename = (folder: string) => folder.split('/').findLast(Boolean) || folder;
type Start = (kind: Session['kind'], id: string, dir?: Directory) => void;
export type SessionPaneProps = {
  project?: Project;
  onFork: (id: string, through: number, message?: Msg) => void;
  onMove: (id: string, before?: string) => void;
  onCloseOthers: () => void;
  onRecover: () => void;
  onNative?: (id: string, command: string | false) => void;
  onSyncProject?: (projectId: string) => void;
  locatedHit?: LocatedHitTarget | null;
  terminal?: React.ReactNode;
  terminalActive: boolean;
  onTranscript?: () => void;
  data: State;
  pane: Pane;
  installed: string[];
  request: Request;
  current: boolean;
  onActiveTool?: (profile?: ActiveTool) => void;
  select: (id: string) => void;
  close: (id?: string) => void;
  split: () => void;
  expand: () => void;
  solo: boolean;
  canExpand: boolean;
  start: Start;
  startAndSend?: (profile: SoloProfile, text: string, dir?: Directory, extras?: SendExtras) => Promise<boolean>;
  manage: (mode: 'group' | 'bots', groupId?: string, botId?: string) => void;
  loading: boolean;
  refresh: () => void;
  drafts: Map<string, string>;
  pending: Set<string>;
  send: (session: Session, text: string, profile?: SoloProfile, extras?: SendExtras) => Promise<boolean>;
  onContinueNative?: (session: Session, text: string, profile: SoloProfile, extras?: SendExtras) => Promise<boolean>;
  error: (text: string) => void;
};

/** Shared accessible toolbar action. */
export function IconButton({
  title,
  onClick,
  children,
}: {
  title: string;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <Tooltip content={title}>
      <Button type='text' className={css.icon} aria-label={title} onClick={onClick} icon={children} />
    </Tooltip>
  );
}

function ComposerExpandIcon({ expanded }: { expanded: boolean }) {
  return (
    <svg width='15' height='15' viewBox='0 0 24 24' fill='none' aria-hidden='true'>
      <path
        d={
          expanded
            ? 'M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7'
            : 'M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7'
        }
        stroke='currentColor'
        strokeWidth='1.75'
        strokeLinecap='round'
        strokeLinejoin='round'
      />
    </svg>
  );
}

// Only standalone, legacy renderers without the desktop review channel use previews.
function legacyPreview(name: string, bytes: Uint8Array): PreparedAttachment {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  if (!text.trim() || text.includes('\0')) throw new Error('empty or binary');
  const truncated = bytes.length > 2048;
  const preview = new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(0, 2048), { stream: truncated });
  return { kind: 'file', name, preview, truncated };
}

const assetIds = (files: StoredAttachment[]) =>
  files.flatMap(({ item }) => item.kind === 'file' && item.assetId ? [item.assetId] : []);

function useAttachments(error: (message: string) => void, session?: Session) {
  const sessionId = session?.id;
  const intent = session?.lastIntent;
  const { t } = useTranslation();
  const [attachments, setAttachments] = useState<StoredAttachment[]>(() =>
    sessionId ? sessionAttachments.get(sessionId) ?? [] : []
  );
  const items = useRef(attachments);
  useEffect(() => {
    if (sessionId && !sessionAttachments.has(sessionId) && items.current.length) {
      items.current = [];
      setAttachments([]);
    }
  }, [sessionId, intent]);
  const pending = useRef(false);
  const [preparing, setPreparing] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const updateAttachments = (next: StoredAttachment[]) => {
    items.current = next;
    if (sessionId) sessionAttachments.set(sessionId, next);
    setAttachments(next);
  };
  const limit = () => error(t('conversation.swarmGroup.limit', { n: SWARM_MAX_ATTACHMENTS }));
  const add = (relativePath: string, item: PreparedAttachment) => {
    if (items.current.length >= SWARM_MAX_ATTACHMENTS) {
      limit();
      return false;
    }
    updateAttachments([...items.current, { id: crypto.randomUUID(), relativePath, item }]);
    return true;
  };
  const addLocalFiles = async (files: File[]) => {
    if (!files.length) return;
    if (pending.current) return error(t('common.loading'));
    if (files.length + items.current.length > SWARM_MAX_ATTACHMENTS) return limit();
    pending.current = true;
    setPreparing(true);
    try {
      // Process one file at a time so a 32-file selection never buffers 512 MiB.
      for (const file of files) {
        try {
          if (!file.size || file.size > SWARM_ATTACHMENT_BYTES) throw new Error('size');
          const bytes = new Uint8Array(await file.arrayBuffer());
          if (!mounted.current) return;
          if (!window.swarm?.review) {
            add(file.name, legacyPreview(file.name, bytes));
            continue;
          }
          const result = await callReview<{ attachment: PreparedAttachment }>('prepareLocalAttachment', {
            name: file.name, bytes, retainedAssetIds: assetIds(items.current), ...(session?.kind === 'group' ? { groupId: session.targetId } : {}),
          });
          if (!mounted.current) return;
          if (result.ok === false) {
            error(`${file.name} · ${result.error}`);
            continue;
          }
          add(file.name, result.data.attachment);
        } catch {
          if (mounted.current) error(t('conversation.swarmGroup.invalid', { name: file.name }));
        }
      }
    } finally {
      pending.current = false;
      if (mounted.current) setPreparing(false);
    }
  };
  return { attachments, updateAttachments, add, addLocalFiles, preparing };
}

function MiraEmptyHero({
  workspaceNode,
  tr,
}: {
  workspaceNode: React.ReactNode;
  tr: (cn: string, en: string) => string;
}) {
  return (
    <>
      <div className={css.miraHeroMark} aria-hidden='true'>
        <svg width='32' height='32' viewBox='0 0 32 32' fill='none'>
          <path
            d='M6 22.5V12.2C6 9.9 7.8 8.2 10 8.2C12 8.2 13.7 9.6 14 11.6L16 20.5L18 11.6C18.3 9.6 20 8.2 22 8.2C24.2 8.2 26 9.9 26 12.2V22.5'
            stroke='currentColor'
            strokeWidth='3.2'
            strokeLinecap='round'
            strokeLinejoin='round'
          />
        </svg>
      </div>
      <p className={css.launchPrompt}>
        {tr('输入提示词开始新会话，也可粘贴或拖入图片与文件', 'Enter a prompt to start a new session, or paste/drop images and files')}
      </p>
      <div className={css.folder}>{workspaceNode}</div>
    </>
  );
}

/** Renders a pane with independently selectable session tabs. */
export function SessionPane(props: SessionPaneProps) {
  const { data, pane, select, close } = props;
  const t = useWords();
  const w = usePaneWords();
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const [nativeOpenSignal, setNativeOpenSignal] = useState<NativeOpenSignal | null>(null);
  const clearNativeOpenSignal = useCallback((nonce: string) => {
    setNativeOpenSignal((prev) => (prev?.nonce === nonce ? null : prev));
  }, []);
  const tab = useRef<HTMLDivElement>(null);
  const s = data.sessions.find((v) => v.id === pane.current);
  const openReview = useRef<((key: ReviewTabKey) => void) | null>(null);
  const groupMenu = s?.kind === 'group';
  const menuLabel = groupMenu ? tr('群聊与标签页操作', 'Group and tab actions') : w.menu;
  const actions = (
    <Menu
      selectable={false}
      className={css.tabMenu}
      onClickMenuItem={(key) => {
        if (groupMenu && (key === 'files' || key === 'changes' || key === 'topology' || key === 'receipts')) {
          openReview.current?.(key);
        } else if (groupMenu && key === 'bots') props.manage('bots');
        else if (groupMenu && key === 'members') props.manage('group', s.targetId);
        else if (key === 'newTab') select('');
        else if (key === 'split') props.split();
        else if (key === 'openNative') {
          setNativeOpenSignal({ target: pane.current, nonce: crypto.randomUUID() });
        } else if (key === 'others') props.onCloseOthers();
        else if (key === 'recover') props.onRecover();
      }}
    >
      {groupMenu && <Menu.Item key='files'>{t.reviewFiles}</Menu.Item>}
      {groupMenu && <Menu.Item key='changes'>{t.reviewChanges}</Menu.Item>}
      {groupMenu && <Menu.Item key='topology'>{t.reviewTopology}</Menu.Item>}
      {groupMenu && <Menu.Item key='receipts'>{t.reviewReceipts}</Menu.Item>}
      {groupMenu && <Menu.Item key='bots'>{t.bots}</Menu.Item>}
      {groupMenu && <Menu.Item key='members'><PeoplePlus size={14} /> {tr('添加成员', 'Add members')}</Menu.Item>}
      {s?.kind === 'solo' && s.targetId !== 'dsh' && (!s.native || s.native.resume) && (
        <Menu.Item key='openNative'>{w.terminal}</Menu.Item>
      )}
      <Menu.Item key='newTab' className={groupMenu ? css.menuSeparator : undefined}>{t.add}</Menu.Item>
      <Menu.Item key='split'>{t.split}</Menu.Item>
      <Menu.Item key='others' disabled={pane.tabs.length < 2}>
        {w.others}
      </Menu.Item>
      <Menu.Item key='recover'>{w.recover}</Menu.Item>
    </Menu>
  );
  useEffect(() => {
    if (props.current) tab.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [pane.current, props.current]);
  return (
    <div
      className={css.pane}
      data-current={props.current}
      data-tabs={pane.tabs.length > 1 ? 'multi' : 'single'}
      data-multi-pane={props.canExpand ? 'true' : undefined}
    >
      <div className={css.head}>
        {s && (active(s) || props.terminalActive) && (
          <span className={css.headLivePill} data-status='running'>
            {props.terminalActive
              ? tr('终端运行中', 'Terminal active')
              : s.status === 'stopping'
                ? tr('停止中', 'Stopping')
                : tr('运行中', 'Running')}
          </span>
        )}
        <div className={css.tabs}>
          {pane.tabs.map((id) => {
            const chat = data.sessions.find((v) => v.id === id);
            const name = chat ? tabTitle(chat, data) : t.newChat;
            return (
              <Dropdown key={id} trigger='contextMenu' droplist={actions}>
                <div
                  draggable={!!chat}
                  onContextMenu={() => {
                    if (pane.current !== id) select(id);
                  }}
                  onDragStart={(event) => {
                    if (!chat) return;
                    event.dataTransfer.setData(SESSION_TYPE, id);
                    event.dataTransfer.effectAllowed = 'move';
                  }}
                  onDragOver={(event) => {
                    if (!event.dataTransfer.types.includes(SESSION_TYPE)) return;
                    event.preventDefault();
                    event.stopPropagation();
                    event.dataTransfer.dropEffect = 'move';
                  }}
                  onDrop={(event) => {
                    const source = event.dataTransfer.getData(SESSION_TYPE);
                    if (!source) return;
                    event.preventDefault();
                    event.stopPropagation();
                    if (source !== id) props.onMove(source, id || undefined);
                  }}
                  ref={pane.current === id ? tab : null}
                  className={css.tab}
                  data-selected={id === pane.current}
                >
                  <Button type='text' title={name} aria-pressed={id === pane.current} onClick={() => select(id)}>
                    {chat?.kind === 'solo' && <ToolMark id={chat.targetId} size={16} />}
                    <span className={css.ellipsis}>{name}</span>
                    {chat && active(chat) && <span className={css.live} />}
                  </Button>
                  {(pane.tabs.length > 1 || !!id) && (
                    <IconButton title={chat && active(chat) ? t.runningHint : t.close} onClick={() => close(id)}>
                      <Close size={12} />
                    </IconButton>
                  )}
                </div>
              </Dropdown>
            );
          })}
        </div>
        <IconButton title={t.add} onClick={() => select('')}>
          <Plus size={14} strokeWidth={2.5} />
        </IconButton>
        <div className={css.spacer} />
        <IconButton title={t.split} onClick={props.split}>
          <Column size={14} strokeWidth={2.5} />
        </IconButton>
        {props.canExpand && (
          <IconButton title={props.solo ? t.restore : t.expand} onClick={props.expand}>
            {props.solo ? <OffScreen size={14} strokeWidth={2.5} /> : <FullScreen size={14} strokeWidth={2.5} />}
          </IconButton>
        )}
        <Dropdown key={pane.current} trigger='click' position='br' droplist={actions}>
          <Button
            type='text'
            className={css.icon}
            data-testid={groupMenu ? 'review-drawer-triggers' : undefined}
            aria-label={menuLabel}
            aria-haspopup='menu'
            title={menuLabel}
            icon={<More size={14} strokeWidth={2.5} />}
          />
        </Dropdown>
        {props.canExpand && (
          <IconButton title={t.closePane} onClick={() => close()}>
            <Close size={14} strokeWidth={2.5} />
          </IconButton>
        )}
      </div>
      {s ? (
        <Conversation
          key={s.id}
          {...props}
          session={s}
          openReview={openReview}
          nativeOpenSignal={nativeOpenSignal}
          onConsumeNativeSignal={clearNativeOpenSignal}
        />
      ) : (
        <Launcher key={props.project?.id} {...props} />
      )}
    </div>
  );
}

function Launcher({
  pane,
  onActiveTool,
  project,
  start,
  startAndSend,
  installed,
  loading,
  error,
  refresh,
}: SessionPaneProps) {
  const t = useWords();
  const w = usePaneWords();
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const projectBranch = useProjectBranch(project?.id);
  const [dir, setDir] = useState<Directory>();
  const launcherKey = `${pane.key}:${project?.id ?? ''}`;
  const [text, setText] = useState('');
  const { t: translate } = useTranslation();
  const { attachments, updateAttachments, addLocalFiles: addLauncherFiles, preparing } = useAttachments(error);
  const [dragging, setDragging] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const [composerExpanded, setComposerExpanded] = useState(false);
  const launcherInput = useRef<React.ComponentRef<typeof Input.TextArea>>(null);
  const [submitting, setSubmitting] = useState(false);
  const [cmdCatalog, setCmdCatalog] = useState<SlashCommandCatalog | null>(null);
  const [cmdLoading, setCmdLoading] = useState(false);
  const [cmdError, setCmdError] = useState('');
  const [slashActiveIndex, setSlashActiveIndex] = useState(0);
  const [slashDismissed, setSlashDismissed] = useState(false);
  const cmdGenRef = useRef(0);
  const defaultAgent = (installed[0] || 'codex') as SoloProfile['agent'];
  const [solo, updateSolo] = useState<SoloProfile>(
    () => soloDrafts.get(launcherKey) ?? { agent: defaultAgent, permissionMode: 'chat' }
  );
  const setSolo = useCallback(
    (profile: SoloProfile) => {
      soloDrafts.set(launcherKey, profile);
      updateSolo(profile);
    },
    [launcherKey]
  );
  useEffect(() => {
    if (installed.length && !installed.includes(solo.agent)) {
      setSolo({ agent: installed[0] as SoloProfile['agent'], permissionMode: solo.permissionMode });
    }
  }, [installed, solo.agent, solo.permissionMode, setSolo]);
  const [modelOpen, setModelOpen] = useState(false);
  const labels = useLabels();
  const activeWorkspace = project?.path || dir?.label;
  const [commandRevision, setCommandRevision] = useState(0);
  const toolPanel = useToolCommandPanel(solo.agent, project?.id ?? dir?.ref ?? 'home', cmdCatalog, error, (focus) => {
    setCommandRevision((n) => n + 1);
    refresh();
    if (focus) launcherInput.current?.focus();
  });
  useEffect(() => {
    const gen = ++cmdGenRef.current;
    if (!window.swarm?.commands) {
      setCmdCatalog({ agent: solo.agent, supported: false, reason: t.slashUnsupported, commands: [] });
      setCmdLoading(false);
      setCmdError('');
      return;
    }
    setCmdLoading(true);
    setCmdError('');
    setCmdCatalog(null);
    void window.swarm
      .commands(solo.agent, activeWorkspace || undefined)
      .then((catalog) => {
        if (cmdGenRef.current !== gen) return;
        setCmdCatalog(catalog.agent === solo.agent ? catalog : null);
        setCmdLoading(false);
      })
      .catch((err) => {
        if (cmdGenRef.current !== gen) return;
        setCmdCatalog({
          agent: solo.agent,
          supported: false,
          reason: err instanceof Error ? err.message : String(err),
          commands: [],
        });
        setCmdError(err instanceof Error ? err.message : String(err));
        setCmdLoading(false);
      });
  }, [solo.agent, activeWorkspace, t.slashUnsupported, commandRevision]);
  const slashQuery = useMemo(() => {
    const match = SOLO_SLASH_RE.exec(text);
    return match ? match[1] : null;
  }, [text]);
  useEffect(() => {
    setSlashActiveIndex(0);
    setSlashDismissed(false);
  }, [slashQuery]);
  const matchedSlash = useMemo<Array<{ cmd: SlashCommandDescriptor; item: SlashCommandMenuItem }>>(() => {
    if (slashQuery === null || !cmdCatalog?.commands?.length) return [];
    const out: Array<{ cmd: SlashCommandDescriptor; item: SlashCommandMenuItem }> = [];
    for (const cmd of cmdCatalog.commands) {
      const indices = matchSlashIndices(cmd.name, slashQuery);
      if (indices === null) continue;
      out.push({
        cmd,
        item: {
          key: cmd.name,
          label: `/${cmd.name}${cmd.hint ? ` ${cmd.hint}` : ''}`,
          description: cmd.description,
          badge: cmd.source === 'skill' ? 'Skill' : cmd.kind === 'execute' ? t.slashExecBadge : t.slashInsertBadge,
          highlightIndices: indices.map((i) => i + 1),
        },
      });
    }
    return out;
  }, [cmdCatalog?.commands, slashQuery, t.slashExecBadge, t.slashInsertBadge]);
  const slashMenuOpen =
    slashQuery !== null &&
    !slashDismissed &&
    (cmdLoading || matchedSlash.length > 0 || cmdCatalog?.supported === false || Boolean(cmdError));
  const launcherSlashBlocked = useMemo(() => {
    const trimmed = text.trimStart();
    if (!trimmed.startsWith('/')) return false;
    if (trimmed === '/') return true;
    const match = /^\/([a-zA-Z0-9_.:-]+)(?:\s+([\s\S]*))?$/.exec(trimmed);
    if (!match) return true;
    if (cmdLoading || !cmdCatalog?.supported || cmdCatalog.agent !== solo.agent) return true;
    const found = cmdCatalog.commands.find((c) => c.name === match[1]);
    return !found;
  }, [text, cmdLoading, cmdCatalog, solo.agent]);
  const applyLauncherSlash = (cmd: SlashCommandDescriptor, arg = '') => {
    setSlashDismissed(true);
    if (cmd.kind === 'insert') {
      setText(`/${cmd.name} `);
      return;
    }
    error('');
    if (toolPanel.open(cmd, arg)) {
      setText('');
      return;
    }
    const name = cmd.name.toLowerCase();
    if (name === 'new') {
      setText('');
      start('solo', solo.agent, project ? undefined : dir);
      return;
    }
    const update = (next: SoloProfile) => {
      setSolo(next);
      setText('');
    };
    if (
      applyProfileSlash(
        name,
        arg,
        solo,
        () => {
          setText('');
          setModelOpen(true);
        },
        update,
        () => error(labels.unsafeModel)
      )
    )
      return;
    error(t.sessionRequired);
  };
  const choose = async () => {
    try {
      const folder = await window.swarm?.choose();
      if (folder) setDir(folder);
    } catch (e) {
      error(String(e));
    }
  };
  const submitFirst = async () => {
    const prompt = text.trim();
    if (!prompt || submitting || loading || preparing) return;
    if (prompt.startsWith('/')) {
      if (cmdLoading) {
        error(t.slashLoading);
        return;
      }
      if (!cmdCatalog?.supported || cmdCatalog.agent !== solo.agent) {
        error(cmdCatalog?.reason || cmdError || t.slashUnsupported);
        return;
      }
      const match = /^\/([a-zA-Z0-9_.:-]+)(?:\s+([\s\S]*))?$/.exec(prompt);
      const found = match ? cmdCatalog.commands.find((c) => c.name === match[1]) : undefined;
      if (!found) {
        error(t.slashUnknown);
        return;
      }
      if (found.kind === 'execute' && !isSingleToolCommand(prompt)) {
        error(w.singleCmd);
        return;
      }
      if (found.kind === 'execute') {
        applyLauncherSlash(found, match?.[2]?.trim());
        return;
      }
    }
    toolPanel.clear();
    if (!startAndSend) {
      start('solo', solo.agent, project ? undefined : dir);
      return;
    }
    setSubmitting(true);
    try {
      const extras: SendExtras | undefined = attachments.length
        ? { attachments: attachments.map((a) => a.item) }
        : undefined;
      const ok = await startAndSend(solo, prompt, project ? undefined : dir, extras);
      if (ok) {
        setText('');
        updateAttachments([]);
      }
    } finally {
      setSubmitting(false);
    }
  };
  const folderLabel = project?.name || (dir ? basename(dir.label) : t.private);
  return (
    <div className={css.launcher}>
      {toolPanel.view ?? (
        <div className={css.launchCenter}>
          <div className={css.launchBody}>
            <MiraEmptyHero
              workspaceNode={
                project ? (
                  <span title={project.path} className={css.path}>
                    {project.path}
                  </span>
                ) : (
                  <>
                    <Button
                      type='text'
                      title={dir?.label || t.chooseWork}
                      onClick={() => void choose()}
                      icon={<FolderOpen size={13} />}
                    >
                      {dir ? dir.label : t.open}
                    </Button>
                    {dir && (
                      <IconButton title={t.clear} onClick={() => setDir(undefined)}>
                        <Close size={12} />
                      </IconButton>
                    )}
                  </>
                )
              }
              tr={tr}
            />
          </div>
        </div>
      )}

      <div
        className={css.composer}
        data-testid='launcher-composer'
        data-dragging={dragging}
        data-expanded={composerExpanded || undefined}
        onDragOver={(e) => {
          if (!e.dataTransfer?.types?.includes('Files')) return;
          e.preventDefault();
          e.stopPropagation();
          setDragging(true);
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
        }}
        onDrop={(e) => {
          if (!e.dataTransfer?.files?.length) return;
          e.preventDefault();
          e.stopPropagation();
          setDragging(false);
          void addLauncherFiles(Array.from(e.dataTransfer.files));
        }}
        onPaste={(e) => {
          if (!e.clipboardData?.files?.length) return;
          e.preventDefault();
          void addLauncherFiles(Array.from(e.clipboardData.files));
        }}
      >
        {attachments.length > 0 && (
          <div className={css.composerLists}>
            <div className={css.composerBucket} data-testid='launcher-attachments'>
              <span className={css.composerBucketTitle}>
                {t.attachmentsLabel} ({attachments.length}/{SWARM_MAX_ATTACHMENTS})
              </span>
              {attachments.map((att) => (
                <span key={att.id} className={`${css.composerTag} ${css.composerFile}`}>
                  <FileText size={14} />
                  <span className={css.ellipsis} title={att.relativePath}>
                    {att.relativePath}
                  </span>
                  {att.item.kind === 'file' && att.item.truncated && (
                    <em className={css.composerTagNote}>{att.item.assetId ? translate('conversation.swarmGroup.stored') : tr('仅前 2KB', 'first 2KB')}</em>
                  )}
                  <Button
                    size='mini'
                    type='text'
                    aria-label={`${t.clearItem} ${att.relativePath}`}
                    icon={<Close size={10} />}
                    onClick={() => updateAttachments(attachments.filter((x) => x.id !== att.id))}
                  />
                </span>
              ))}
            </div>
          </div>
        )}
        {slashMenuOpen && (
          <div className='relative mb-6px' data-testid='launcher-slash-menu'>
            <SlashCommandMenu
              title={t.slashMenuTitle}
              hint={t.slashMenuHint}
              items={matchedSlash.map((m) => m.item)}
              activeIndex={Math.min(slashActiveIndex, Math.max(0, matchedSlash.length - 1))}
              loading={cmdLoading}
              loadingText={t.slashLoading}
              emptyText={
                cmdCatalog?.supported === false ? cmdCatalog.reason || t.slashUnsupported : cmdError || t.slashEmpty
              }
              onHoverItem={setSlashActiveIndex}
              onSelectItem={(item) => {
                const found = matchedSlash.find((m) => m.cmd.name === item.key);
                if (found) applyLauncherSlash(found.cmd);
              }}
            />
          </div>
        )}
        <Input.TextArea
          ref={launcherInput}
          value={text}
          disabled={loading || submitting}
          placeholder={tr('输入消息...', 'Message...')}
          aria-label={tr('新建会话输入', 'New session message')}
          autoSize={composerExpanded ? { minRows: 8, maxRows: 16 } : { minRows: 2, maxRows: 6 }}
          onChange={setText}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (slashMenuOpen) {
              if (e.key === 'Escape') {
                e.preventDefault();
                setSlashDismissed(true);
                return;
              }
              if (matchedSlash.length > 0 && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
                e.preventDefault();
                setSlashActiveIndex(
                  (idx) => (idx + (e.key === 'ArrowDown' ? 1 : -1) + matchedSlash.length) % matchedSlash.length
                );
                return;
              }
              if (
                matchedSlash.length > 0 &&
                ((e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey) || e.key === 'Tab')
              ) {
                e.preventDefault();
                const picked = matchedSlash[Math.min(slashActiveIndex, matchedSlash.length - 1)];
                if (picked) applyLauncherSlash(picked.cmd);
                return;
              }
            }
            if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
              e.preventDefault();
              void submitFirst();
            }
          }}
        />
        <div className={css.toolbar}>
          <input
            ref={fileInput}
            type='file'
            multiple
            hidden
            data-testid='launcher-file-input'
            onChange={(e) => {
              void addLauncherFiles(Array.from(e.target.files ?? []));
              e.target.value = '';
            }}
          />
          <Tooltip
            content={translate('conversation.swarmGroup.attach', { n: SWARM_MAX_ATTACHMENTS })}
          >
            <Button
              type='text'
              className={css.attach}
              aria-label={tr('添加附件', 'Attach files')}
              disabled={loading || submitting || preparing || attachments.length >= SWARM_MAX_ATTACHMENTS}
              icon={<Plus size={16} strokeWidth={2.5} />}
              onClick={() => fileInput.current?.click()}
            />
          </Tooltip>
          <AgentModelPopover
            key={commandRevision}
            value={solo}
            installed={installed}
            open={modelOpen}
            onOpenChange={setModelOpen}
            disabled={loading || submitting}
            onChange={setSolo}
            onActiveTool={onActiveTool}
          />
          <div className={css.spacer} />
          <div className={css.toolbarRight}>
            <Tooltip content={composerExpanded ? tr('收起输入框', 'Collapse input') : tr('展开输入框', 'Expand input')}>
              <Button
                type='text'
                className={css.toolbarIcon}
                data-testid='composer-expand-btn'
                aria-label={composerExpanded ? tr('收起输入框', 'Collapse input') : tr('展开输入框', 'Expand input')}
                aria-pressed={composerExpanded}
                icon={<ComposerExpandIcon expanded={composerExpanded} />}
                onClick={() => {
                  setComposerExpanded((v) => !v);
                  setTimeout(() => launcherInput.current?.focus(), 0);
                }}
              />
            </Tooltip>
            <Button
              shape='circle'
              type='primary'
              title={t.send}
              aria-label={t.send}
              loading={submitting}
              disabled={loading || preparing || !text.trim() || launcherSlashBlocked}
              icon={<ArrowUp size={15} strokeWidth={2.5} />}
              onClick={() => void submitFirst()}
            />
          </div>
        </div>
      </div>
      <div className={css.foot} title={project?.path || dir?.label || t.private}>
        <FolderOpen size={13} />
        <span className={css.ellipsis}>{folderLabel}</span>
        {projectBranch && (
          <>
            <span className={css.footSep} aria-hidden='true'>
              ›
            </span>
            <span className={css.footBranch} title={projectBranch}>
              <Branch size={12} />
              <span className={css.ellipsis}>{projectBranch}</span>
            </span>
          </>
        )}
        <div className={css.spacer} />
      </div>
    </div>
  );
}

function ExecutionTrace({ data, stopping, showName }: { data: RunActivity; stopping: boolean; showName?: boolean }) {
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const [now, setNow] = useState(Date.now);
  const live = Boolean(data.phase);
  const ticking = live && data.durationMs == null;
  useEffect(() => {
    if (!ticking) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [ticking]);
  const tools = data.tools ?? [];
  const activeTools = live ? tools.filter((tool) => tool.running > 0) : [];
  const count = data.totalToolCalls;
  const rawMs = data.durationMs ?? (typeof data.startedAt === 'number' ? now - data.startedAt : undefined);
  const seconds = typeof rawMs === 'number' && Number.isFinite(rawMs) ? Math.max(0, Math.floor(rawMs / 1000)) : null;
  const elapsed =
    seconds == null
      ? null
      : seconds < 60
        ? seconds + 's'
        : Math.floor(seconds / 60) + 'm' + String(seconds % 60).padStart(2, '0') + 's';
  const calls = count == null ? '' : zh ? `用了 ${count} 次工具` : `${count} tool call${count === 1 ? '' : 's'}`;
  let traceLabel = calls;
  if (live) {
    if (stopping) traceLabel = zh ? '正在停止' : 'Stopping';
    else if (data.phase === 'finishing') traceLabel = zh ? '正在收尾' : 'Finishing';
    else if (activeTools.length) traceLabel = activeTools.map((tool) => tool.name).join(' · ');
    else if (data.phase === 'thinking') traceLabel = zh ? '正在思考' : 'Thinking';
    else if (data.phase === 'tool') traceLabel = zh ? '正在调用工具' : 'Using a tool';
    else traceLabel = zh ? '正在处理' : 'Working';
  }
  if (!live && !count) return null;
  const summary = (
    <>
      <span className={css.traceDot} aria-hidden />
      <span className={css.ellipsis} title={traceLabel}>{showName && data.name ? data.name + ' · ' : ''}{traceLabel}</span>
      {live && calls && <span>{calls}</span>}
      {elapsed != null && <span>{elapsed}</span>}
    </>
  );
  return tools.length ? (
    <details className={css.trace} data-live={live}>
      <summary>{summary}</summary>
      {tools.map((tool) => (
        <div key={tool.name}>
          <span>{tool.name}</span>
          <span>×{tool.count}</span>
          {live && tool.running > 0 && <span>{zh ? '执行中' : 'Running'} {tool.running}</span>}
          {tool.errors > 0 && <span className={css.toolErrors}>{zh ? '失败' : 'Failed'} {tool.errors}</span>}
        </div>
      ))}
    </details>
  ) : (
    <div className={css.trace} data-live={live}>{summary}</div>
  );
}

function Activity({ title, text }: { title: string; text: string }) {
  const [open, setOpen] = useState(true);
  return (
    <>
      <Button type='text' className={css.progress} aria-expanded={open} onClick={() => setOpen(!open)}>
        <Branch />
        {title}
        <span className={css.spacer} />
        {open ? <Up /> : <Down />}
      </Button>
      {open && <div>{text}</div>}
    </>
  );
}

function Conversation({
  session: meta,
  openReview,
  project,
  current,
  onActiveTool,
  onNative,
  onSyncProject,
  locatedHit,
  terminal,
  terminalActive,
  onTranscript,
  onFork,
  data,
  installed,
  manage,
  request,
  refresh,
  start,
  select,
  close,
  send,
  onContinueNative,
  pending,
  drafts,
  error,
  nativeOpenSignal,
  onConsumeNativeSignal,
}: SessionPaneProps & {
  session: Session;
  openReview: React.Ref<(key: ReviewTabKey) => void>;
  nativeOpenSignal?: NativeOpenSignal | null;
  onConsumeNativeSignal?: (nonce: string) => void;
}) {
  const t = useWords();
  const w = usePaneWords();
  const lang = useTranslation().i18n.language;
  const tr = (cn: string, en: string) => (!lang || lang.startsWith('zh') ? cn : en);
  const layoutCtx = useLayoutContext();
  const history = useGroupHistory(meta, data.groups.find((g) => g.id === meta.targetId)?.revision);
  const s = useMemo(() => meta.pagedHistory ? { ...meta, messages: history.messages } : meta, [meta, history.messages]);
  const runningSlots = useTerminalSlots();
  const projectBranch = useProjectBranch(s.projectId ?? project?.id);
  const fileInput = useRef<HTMLInputElement>(null);
  const [dragging, setDragging] = useState(false);

  const [mentioning, setMentioning] = useState(false);
  const [memberIndex, setMemberIndex] = useState(0);
  const highlighted = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (mentioning) highlighted.current?.scrollIntoView({ block: 'nearest' });
  }, [mentioning, memberIndex]);

  const [value, setValue] = useState(drafts.get(s.id) || '');
  const [composerExpanded, setComposerExpanded] = useState(false);
  useEffect(() => {
    setValue(drafts.get(s.id) || '');
  }, [drafts, s.id, s.lastIntent]);

  const { t: translate } = useTranslation();
  const { attachments, updateAttachments, add: handleAddAttachment, addLocalFiles, preparing } = useAttachments(error, s);
  const [workspacePaths, setWorkspacePaths] = useState<string[]>(() => sessionWorkspacePaths.get(s.id) ?? []);
  const [publishMode, setPublishMode] = useState<PublishMode>(() => sessionPublishModes.get(s.id) ?? 'auto');
  const [selectedTurnId, setSelectedTurnId] = useState<string | undefined>(() => sessionSelectedTurns.get(s.id));
  const [highlightedRunId, setHighlightedRunId] = useState<string | undefined>();
  const [highlightedTarget, setHighlightedTarget] = useState<LocatedHitTarget | null>(null);

  const [cmdCatalog, setCmdCatalog] = useState<SlashCommandCatalog | null>(null);
  const [cmdLoading, setCmdLoading] = useState(false);
  const [cmdError, setCmdError] = useState('');
  const [cmdReloadSeq, setCmdReloadSeq] = useState(0);
  const [slashActiveIndex, setSlashActiveIndex] = useState(0);
  const [slashDismissed, setSlashDismissed] = useState(false);
  const [slashDialog, setSlashDialog] = useState<SlashDialogState | null>(null);
  const [soloOptionsOpen, setSoloOptionsOpen] = useState(false);
  const [messageApi, messageContext] = Message.useMessage();
  const cmdGenRef = useRef(0);

  const [drawerOpen, setDrawerOpen] = useState(false);
  const [drawerTab, setDrawerTab] = useState<ReviewTabKey>('files');
  const [paneWidth, setPaneWidth] = useState(960);

  const savedInner = sessionInnerTabState.get(s.id);
  const [innerTabs, setInnerTabs] = useState<InnerTab[]>(() => savedInner?.tabs ?? []);
  const [activeInnerTab, setActiveInnerTab] = useState<string>(() => savedInner?.activeId ?? 'chat');

  useEffect(() => {
    sessionInnerTabState.set(s.id, { tabs: innerTabs, activeId: activeInnerTab });
  }, [activeInnerTab, innerTabs, s.id]);

  const group = s.kind === 'group' ? data.groups.find((g) => g.id === s.targetId) : undefined;
  const bindingKey = `${group?.id ?? s.targetId}|${group?.binding?.bindingEpoch ?? ''}|${group?.binding?.directoryIdentity ?? ''}|${s.workspaceIdentity ?? ''}|${s.workspace}`;
  const prevBindingRef = useRef(bindingKey);
  const [viewEpoch, setViewEpoch] = useState(1);

  useEffect(() => {
    if (prevBindingRef.current === bindingKey) return;
    prevBindingRef.current = bindingKey;
    setViewEpoch((v) => v + 1);
    // Drop stale workspace file/diff preview tabs immediately when group/binding changes or revokes.
    setInnerTabs((prev) => {
      const kept = prev.filter((tab) => tab.kind === 'terminal');
      setActiveInnerTab((cur) => (cur === 'chat' || kept.some((tab) => tab.id === cur) ? cur : 'chat'));
      return kept;
    });
  }, [bindingKey]);

  const splitRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = splitRef.current;
    if (!el) return;
    const measure = () => {
      const width = el.getBoundingClientRect().width;
      if (width > 0) setPaneWidth(width);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const compactDrawer = Boolean(layoutCtx?.isMobile) || paneWidth < 760;

  // Temporarily narrow the left sidebar when opening the review drawer; never fight manual re-expansion.
  const autoCollapsedSidebar = useRef(false);
  const layoutCtxRef = useRef(layoutCtx);
  layoutCtxRef.current = layoutCtx;
  useEffect(() => {
    const ctx = layoutCtxRef.current;
    if (!ctx || ctx.isMobile) return;
    if (drawerOpen) {
      if (!ctx.siderCollapsed) {
        autoCollapsedSidebar.current = true;
        ctx.setSiderCollapsed(true);
      }
    } else if (autoCollapsedSidebar.current) {
      autoCollapsedSidebar.current = false;
      if (ctx.siderCollapsed) ctx.setSiderCollapsed(false);
    }
  }, [drawerOpen]);

  useEffect(() => {
    if (drawerOpen && autoCollapsedSidebar.current && layoutCtx && !layoutCtx.siderCollapsed) {
      autoCollapsedSidebar.current = false;
    }
  }, [drawerOpen, layoutCtx]);

  useEffect(
    () => () => {
      const ctx = layoutCtxRef.current;
      if (autoCollapsedSidebar.current && ctx && !ctx.isMobile && ctx.siderCollapsed) {
        ctx.setSiderCollapsed(false);
      }
      autoCollapsedSidebar.current = false;
    },
    []
  );

  const log = useRef<HTMLDivElement>(null);
  const input = useRef<React.ComponentRef<typeof Input.TextArea>>(null);
  const scrollTop = useRef(sessionScrollPositions.get(s.id) ?? 0);
  const atEnd = useRef(true);
  const anchor = useRef<{ node: HTMLElement; top: number } | undefined>(undefined);
  const loadEarlier = () => {
    if (anchor.current) return;
    const node = log.current?.querySelector<HTMLElement>('article[data-seq]');
    if (node) anchor.current = { node, top: node.getBoundingClientRect().top };
    void history.load();
  };
  const [behind, setBehind] = useState(false);

  const inLegacyTerminal = terminal != null;
  const activeTabObj = useMemo(
    () => (activeInnerTab === 'chat' ? null : (innerTabs.find((tab) => tab.id === activeInnerTab) ?? null)),
    [activeInnerTab, innerTabs]
  );
  const hasActiveAgentTerminalTab = innerTabs.some((tab) => tab.kind === 'terminal');
  const terminalLabel = terminalActive || hasActiveAgentTerminalTab ? w.returnTerminal : w.terminal;
  const nativeBtnLabel = s.native
    ? terminalActive || hasActiveAgentTerminalTab
      ? w.returnTerminal
      : w.resume
    : terminalLabel;
  const running = active(s);
  const busy = pending.has(s.id);

  const members = group
    ? Array.from(new Set([group.ownerId, ...group.memberIds].filter(Boolean))).flatMap((id) =>
        data.bots.filter((b) => b.id === id)
      )
    : [];
  const authors = new Map<string, (typeof members)[number] | undefined>();
  for (const member of members) authors.set(member.name, authors.has(member.name) ? undefined : member);
  // Per-member state of the latest group turn, shown on the header avatars.
  const memberState = new Map<string, string>();
  const lastUserIndex = s.messages.findLastIndex((m) => m.role === 'user');
  const lastUser = s.messages[lastUserIndex];
  const live = running ? Object.entries(s.liveActivity ?? {}) : [];
  const lastTurn = group ? lastUser?.turnId : undefined;
  const currentActivity = (m: Msg) =>
    m.role === 'system' && m.runId && m.status === 'running' && running ? s.liveActivity?.[m.runId] : undefined;
  if (lastTurn)
    for (const m of s.messages)
      if (m.turnId === lastTurn && m.role === 'system' && m.status) memberState.set(m.name, currentActivity(m)?.status ?? m.status);
  const { settledRunIds, settledSeqs, settledActivityByRunId, settledActivityBySeq } = useMemo(() => {
    const runIds = new Set<string>();
    const seqs = new Set<string>();
    const actByRunId = new Map<string, RunActivity>();
    const actBySeq = new Map<string, RunActivity>();
    if (!group) {
      return {
        settledRunIds: runIds,
        settledSeqs: seqs,
        settledActivityByRunId: actByRunId,
        settledActivityBySeq: actBySeq,
      };
    }
    for (const msg of s.messages) {
      const seqKey = msg.seq != null && String(msg.seq) !== '' ? String(msg.seq) : '';
      if (msg.role === 'assistant' || msg.role === 'error') {
        if (msg.runId) runIds.add(msg.runId);
        if (seqKey) seqs.add(seqKey);
      } else if (!msg.verification && msg.role === 'system' && !msg.notice && msg.status && msg.activity) {
        if (msg.runId) actByRunId.set(msg.runId, msg.activity);
        if (seqKey) actBySeq.set(seqKey, msg.activity);
      }
    }
    return {
      settledRunIds: runIds,
      settledSeqs: seqs,
      settledActivityByRunId: actByRunId,
      settledActivityBySeq: actBySeq,
    };
  }, [group, s.messages]);
  const name = label(s, data);
  const bot = s.kind === 'bot' ? data.bots.find((v) => v.id === s.targetId) : undefined;
  const [modelKey, chooseModel] = useState('');
  const profile = bot?.extraModels?.find((p) => JSON.stringify(p) === modelKey);
  const defaultSoloAgent = ((): SoloProfile['agent'] => {
    if (!s.native) return (s.soloProfile?.agent ?? s.targetId) as SoloProfile['agent'];
    if (installed.includes(s.targetId)) return s.targetId as SoloProfile['agent'];
    return (installed[0] ?? s.targetId) as SoloProfile['agent'];
  })();
  const [soloDraft, setSoloDraft] = useState(() => soloDrafts.get(s.id));
  const setSolo = useCallback(
    (next: SoloProfile) => {
      soloDrafts.set(s.id, next);
      setSoloDraft(next);
    },
    [s.id]
  );
  const solo = useMemo<SoloProfile | undefined>(
    () =>
      s.kind === 'solo'
        ? (soloDraft ?? s.soloProfile ?? { agent: defaultSoloAgent, permissionMode: 'chat' })
        : undefined,
    [s.kind, s.soloProfile, defaultSoloAgent, soloDraft]
  );
  const selectedBot = profile || bot;
  useLayoutEffect(() => {
    if (!onActiveTool || !selectedBot) return;
    onActiveTool({ agent: selectedBot.agent, model: selectedBot.model });
    return () => onActiveTool(undefined);
  }, [onActiveTool, selectedBot?.agent, selectedBot?.model]);
  const activeAgent: Agent = s.kind === 'solo' ? ((solo?.agent ?? s.targetId) as Agent) : (s.targetId as Agent);
  const activeAgentLabel = TOOLS[activeAgent as keyof typeof TOOLS] || activeAgent;
  const modes = useLabels();
  const permission = modes[solo?.permissionMode ?? 'chat'];
  const storedAgent = s.soloProfile?.agent ?? s.targetId;
  const commandScope = activeAgent === 'pi' && storedAgent !== activeAgent ? 'draft:' + storedAgent + ':' + s.id : s.id;
  const { view: commandPanel, open: openToolCommand, clear: closeCommandPanel } = useToolCommandPanel(
    activeAgent,
    commandScope,
    cmdCatalog,
    error,
    (focus) => {
      setCmdReloadSeq((n) => n + 1);
      refresh();
      if (focus) input.current?.focus();
    }
  );
  const unconfigured = s.kind === 'group' && !members.length;

  useEffect(() => {
    if (s.kind !== 'solo' || !window.swarm?.commands) {
      setCmdCatalog(null);
      setCmdLoading(false);
      setCmdError('');
      return;
    }
    const gen = ++cmdGenRef.current;
    setCmdCatalog(null);
    setCmdLoading(true);
    setCmdError('');
    void window.swarm
      .commands(activeAgent, s.workspace || undefined)
      .then((catalog) => {
        if (cmdGenRef.current !== gen) return;
        setCmdCatalog(catalog.agent === activeAgent ? catalog : null);
        setCmdLoading(false);
      })
      .catch((err) => {
        if (cmdGenRef.current !== gen) return;
        setCmdCatalog({
          agent: activeAgent,
          supported: false,
          reason: err instanceof Error ? err.message : String(err),
          commands: [],
        });
        setCmdError(err instanceof Error ? err.message : String(err));
        setCmdLoading(false);
      });
  }, [s.id, s.kind, activeAgent, s.workspace, cmdReloadSeq]);

  const slashQuery = useMemo(() => {
    if (s.kind !== 'solo') return null;
    const match = SOLO_SLASH_RE.exec(value);
    return match ? match[1] : null;
  }, [s.kind, value]);

  useEffect(() => {
    setSlashActiveIndex(0);
    setSlashDismissed(false);
  }, [slashQuery]);

  const matchedSlash = useMemo<Array<{ cmd: SlashCommandDescriptor; item: SlashCommandMenuItem }>>(() => {
    if (slashQuery === null || !cmdCatalog?.commands?.length) return [];
    const out: Array<{ cmd: SlashCommandDescriptor; item: SlashCommandMenuItem }> = [];
    for (const cmd of cmdCatalog.commands) {
      const indices = matchSlashIndices(cmd.name, slashQuery);
      if (indices === null) continue;
      out.push({
        cmd,
        item: {
          key: cmd.name,
          label: `/${cmd.name}${cmd.hint ? ` ${cmd.hint}` : ''}`,
          description: cmd.description,
          badge: cmd.source === 'skill' ? 'Skill' : cmd.kind === 'execute' ? t.slashExecBadge : t.slashInsertBadge,
          highlightIndices: indices.map((i) => i + 1),
        },
      });
    }
    return out;
  }, [cmdCatalog?.commands, slashQuery, t.slashExecBadge, t.slashInsertBadge]);

  const slashMenuOpen =
    s.kind === 'solo' &&
    slashQuery !== null &&
    !slashDismissed &&
    (cmdLoading || matchedSlash.length > 0 || cmdCatalog?.supported === false || Boolean(cmdError));

  const directTurns = useMemo(() => {
    if (s.kind !== 'bot') return [];
    const seen = new Set<string>();
    const list: string[] = [];
    for (let i = s.messages.length - 1; i >= 0; i -= 1) {
      const tid = s.messages[i].turnId;
      if (tid && !seen.has(tid)) {
        seen.add(tid);
        list.push(tid);
      }
    }
    return list;
  }, [s.kind, s.messages]);
  const canReviewDirect = s.kind === 'bot' && directTurns.length > 0;
  const canReview = s.kind === 'group' || canReviewDirect;

  const bottom = () => {
    const el = log.current;
    if (el) el.scrollTop = el.scrollHeight;
    setBehind(false);
    atEnd.current = true;
  };

  const jumpToLatest = behind && (
    <Button
      shape='circle'
      className={css.jump}
      aria-label={t.returnTo}
      title={t.returnTo}
      icon={<ArrowDown size={15} strokeWidth={2.5} />}
      onClick={bottom}
    />
  );

  useLayoutEffect(() => {
    if (!log.current || activeInnerTab !== 'chat' || inLegacyTerminal) return;
    if (anchor.current && !history.loading) {
      const { node, top } = anchor.current;
      anchor.current = undefined;
      if (node.isConnected) {
        log.current.scrollTop += node.getBoundingClientRect().top - top;
        scrollTop.current = log.current.scrollTop;
        return;
      }
    }
    if (atEnd.current) bottom();
    else {
      log.current.scrollTop = scrollTop.current;
      setBehind(true);
    }
  }, [s.messages.length, s.status, activeInnerTab, inLegacyTerminal, live.length, history.loading]);

  const openNativeTab = useCallback(
    (createNew = false) => {
      onNative?.(s.id, false);
      const nonce = crypto.randomUUID();
      if (!createNew) {
        const existing = innerTabs.find((tab) => tab.kind === 'terminal');
        if (existing && existing.kind === 'terminal') {
          setActiveInnerTab(existing.id);
          return;
        }
      }
      terminalTabCounter += 1;
      const tabId = `term-${terminalTabCounter}`;
      const id = `inner-term-${tabId}`;
      const num = innerTabs.filter((tab) => tab.kind === 'terminal').length + 1;
      const newTab: InnerTab = {
        id,
        kind: 'terminal',
        title: `${TOOLS[s.targetId as keyof typeof TOOLS] || s.targetId} #${num}`,
        tabId,
        launch: { command: '', nonce },
      };
      setInnerTabs((prev) => [...prev, newTab]);
      setActiveInnerTab(id);
    },
    [innerTabs, onNative, s.id, s.targetId]
  );

  const consumedNativeNonceRef = useRef('');
  useEffect(() => {
    if (!nativeOpenSignal || nativeOpenSignal.target !== s.id || nativeOpenSignal.nonce === consumedNativeNonceRef.current)
      return;
    consumedNativeNonceRef.current = nativeOpenSignal.nonce;
    openNativeTab();
    onConsumeNativeSignal?.(nativeOpenSignal.nonce);
  }, [onConsumeNativeSignal, openNativeTab, s.id, nativeOpenSignal]);

  const openFilePreviewTab = useCallback((entry: ReviewFileEntry, binding?: GroupBinding) => {
    const id = `file:${entry.relativePath}`;
    const leaf = entry.relativePath.split('/').pop() || entry.relativePath;
    setInnerTabs((prev) => {
      const nextTab: InnerTab = {
        id,
        kind: 'file',
        title: leaf,
        path: entry.relativePath,
        binding,
        version: entry.version,
      };
      const exists = prev.some((tab) => tab.id === id);
      return exists ? prev.map((tab) => (tab.id === id ? nextTab : tab)) : [...prev, nextTab];
    });
    setActiveInnerTab(id);
  }, []);

  const openDiffTab = useCallback((diffTarget: DiffTarget, title: string) => {
    const id =
      diffTarget.source === 'run'
        ? `diff:run:${diffTarget.runKey.runId}:${diffTarget.path ?? 'raw'}:${diffTarget.initialMode ?? 'unified'}`
        : `diff:git:${diffTarget.section}:${diffTarget.entryId}`;
    setInnerTabs((prev) => {
      const nextTab: InnerTab = { id, kind: 'diff', title, target: diffTarget };
      const exists = prev.some((tab) => tab.id === id);
      return exists ? prev.map((tab) => (tab.id === id ? nextTab : tab)) : [...prev, nextTab];
    });
    setActiveInnerTab(id);
  }, []);

  const closeInnerTab = (tabIdToClose: string) => {
    const closing = innerTabs.find((tab) => tab.id === tabIdToClose);
    if (closing?.kind === 'terminal') {
      const slot = terminalSlotKey(s.id, closing.tabId);
      markTerminalTabClosed(slot);
    }
    setInnerTabs((prev) => {
      const idx = prev.findIndex((tab) => tab.id === tabIdToClose);
      const next = prev.filter((tab) => tab.id !== tabIdToClose);
      if (activeInnerTab === tabIdToClose) {
        const neighbor = next[Math.max(0, idx - 1)];
        setActiveInnerTab(neighbor ? neighbor.id : 'chat');
      }
      return next;
    });
  };

  const closeOtherInnerTabs = () => {
    for (const tab of innerTabs) {
      if (tab.kind === 'terminal' && (activeInnerTab === 'chat' || tab.id !== activeInnerTab)) {
        const slot = terminalSlotKey(s.id, tab.tabId);
        markTerminalTabClosed(slot);
      }
    }
    setInnerTabs((prev) => {
      if (activeInnerTab === 'chat') return [];
      return prev.filter((tab) => tab.id === activeInnerTab);
    });
  };



  const updateWorkspacePaths = (next: string[]) => {
    sessionWorkspacePaths.set(s.id, next);
    setWorkspacePaths(next);
  };

  const updatePublishMode = (next: PublishMode) => {
    sessionPublishModes.set(s.id, next);
    setPublishMode(next);
  };

  const updateSelectedTurn = useCallback(
    (turnId: string) => {
      sessionSelectedTurns.set(s.id, turnId);
      setSelectedTurnId(turnId);
    },
    [s.id]
  );

  const handleAddWorkspaceScope = useCallback(
    (paths: string[]) => {
      setWorkspacePaths((prev) => {
        const merged = Array.from(new Set([...prev, ...paths])).slice(0, 32);
        sessionWorkspacePaths.set(s.id, merged);
        return merged;
      });
    },
    [s.id]
  );

  const [seekRun, setSeekRun] = useState<string>();
  useEffect(() => {
    if (!seekRun || history.loading || history.error) return;
    const runRow = Array.from(log.current?.querySelectorAll<HTMLElement>('[data-run-id]') ?? [])
      .find((row) => row.dataset.runId === seekRun);
    if (!runRow && history.hasMore) {
      void history.load();
      return;
    }
    runRow?.scrollIntoView({ block: 'center' });
    setSeekRun(undefined);
  }, [seekRun, history.loading, history.error, history.hasMore, history.load, s.messages]);

  const locateMessageByRun = useCallback(
    (runId: string) => {
      setHighlightedRunId(runId);
      setActiveInnerTab('chat');
      if (compactDrawer) setDrawerOpen(false);
      setSeekRun(runId);
    },
    [compactDrawer]
  );

  const focusRunInDrawer = useCallback(
    (targetTab: ReviewTabKey, runId?: string, turnId?: string) => {
      if (turnId) updateSelectedTurn(turnId);
      if (runId) setHighlightedRunId(runId);
      setDrawerTab(s.kind === 'bot' && targetTab === 'files' ? 'changes' : targetTab);
      setDrawerOpen(true);
    },
    [s.kind, updateSelectedTurn]
  );

  const openGroupView = useCallback((key: ReviewTabKey) => {
    // Start at the latest turn when reopening. Explicit history navigation stays pinned while open.
    if (!drawerOpen) setHighlightedRunId(undefined);
    focusRunInDrawer(key, undefined, drawerOpen ? undefined : lastTurn);
  }, [drawerOpen, focusRunInDrawer, lastTurn]);
  React.useImperativeHandle(openReview, () => openGroupView, [openGroupView]);

  useEffect(() => {
    if (!locatedHit || s.kind !== 'group' || locatedHit.groupId !== s.targetId) return;
    updateSelectedTurn(locatedHit.turnId);
    setHighlightedTarget(locatedHit);
    setHighlightedRunId(locatedHit.runId);
    setActiveInnerTab('chat');
    setTimeout(() => {
      const targetEl = log.current?.querySelector<HTMLElement>('[data-highlighted="true"]');
      targetEl?.scrollIntoView({ block: 'center' });
    }, 0);
  }, [locatedHit, s.kind, s.targetId, updateSelectedTurn]);

  const change = (next: string) => {
    setMemberIndex(0);
    setMentioning(!!members.length && MENTION_START.test(next));
    const recipient = supplementTargets.get(s.id);
    if (recipient && !mentionsId(next, recipient.id)) supplementTargets.delete(s.id);
    drafts.set(s.id, next);
    setValue(next);
  };

  const executeGraphicalSlash = useCallback(
    (cmd: SlashCommandDescriptor, rawArg = '') => {
      const arg = rawArg.trim();
      const nameLower = cmd.name.toLowerCase();
      drafts.set(s.id, '');
      setValue('');

      if (cmd.kind === 'insert') {
        setSlashDialog({ kind: 'skill', cmd, initialArg: arg });
        return;
      }

      error('');
      if (openToolCommand(cmd, arg)) return;

      if (
        solo &&
        applyProfileSlash(
          nameLower,
          arg,
          solo,
          () => setSoloOptionsOpen(true),
          setSolo,
          () => error(modes.unsafeModel)
        )
      )
        return;

      if (nameLower === 'new') {
        start('solo', activeAgent);
        messageApi.success?.(`已开启新的 ${activeAgentLabel} 会话`);
        return;
      }

      if (nameLower === 'name') {
        if (arg) {
          void request('updateSessions', { ids: [s.id], action: 'rename', title: arg })
            .then(() => messageApi.success?.(`会话已重命名为「${arg}」`))
            .catch((err) => error(String(err)));
        } else {
          setSlashDialog({ kind: 'rename', initialTitle: tabTitle(s, data) });
        }
        return;
      }

      if (nameLower === 'copy') {
        const lastAssistant = s.messages.findLast((m) => m.role === 'assistant');
        if (!lastAssistant) {
          messageApi.info?.('当前会话暂无可复制的助手回复');
          return;
        }
        void navigator.clipboard
          .writeText(lastAssistant.text)
          .then(() => messageApi.success?.('已复制最新一条助手回复'))
          .catch((err) => error(String(err)));
        return;
      }

      if (nameLower === 'fork') {
        if (!s.messages.length) {
          messageApi.info?.('当前会话暂无消息可分叉');
          return;
        }
        onFork(s.id, s.messages.length - 1, s.pagedHistory ? s.messages.at(-1) : undefined);
        return;
      }

      if (nameLower === 'clone') {
        void request('copySession', { id: s.id })
          .then((created) => {
            if (created) select(created);
            messageApi.success?.('已克隆当前会话');
          })
          .catch((err) => error(String(err)));
        return;
      }

      if (nameLower === 'reload') {
        setCmdReloadSeq((n) => n + 1);
        refresh();
        messageApi.success?.('已刷新工具命令与目录');
        return;
      }

      if (nameLower === 'quit') {
        close(s.id);
        return;
      }

      if (nameLower === 'export') {
        const md = s.messages.map((m) => `### ${m.name} (${m.role})\n\n${m.text}`).join('\n\n---\n\n');
        const blob = new Blob([md || `# ${name}\n`], { type: 'text/markdown;charset=utf-8' });
        const url = URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = url;
        link.download = `${s.targetId}-${s.id.slice(0, 8)}.md`;
        link.click();
        URL.revokeObjectURL(url);
        messageApi.success?.('已导出当前会话 Markdown');
        return;
      }

      if (nameLower === 'session' || nameLower === 'hotkeys') {
        const info =
          nameLower === 'hotkeys'
            ? [
                '⌘N / Ctrl+N：新建工具会话',
                '⌘T：新建标签页',
                '⌘⇧T：恢复刚关闭的标签页',
                'Ctrl+Tab / Ctrl+Shift+Tab：切换当前分栏标签',
                '⌘K：搜索工具会话与跨群历史',
                '/ ：打开应用内图形化命令与技能菜单',
              ].join('\n')
            : [
                `工具：${activeAgentLabel} (${activeAgent})`,
                `模型：${solo?.model || '工具默认'}`,
                `思考深度：${solo?.reasoningEffort || '默认'}`,
                `权限模式：${permission}`,
                `工作区：${s.workspace || '独立工作区'}`,
                `消息数：${s.messages.length}`,
              ].join('\n');
        setSlashDialog({ kind: 'info', title: `${activeAgentLabel} · /${cmd.name}`, content: info });
        return;
      }

      // No raw PTY fallback. A locally listed command can still require native session state.
      setSlashDialog({ kind: 'info', title: activeAgentLabel + ' · /' + cmd.name, content: t.slashUnavailableHere });
    },
    [
      activeAgent,
      activeAgentLabel,
      openToolCommand,
      t.slashUnavailableHere,
      close,
      data,
      drafts,
      error,
      messageApi,
      name,
      onFork,
      permission,
      modes.unsafeModel,
      setSolo,
      refresh,
      request,
      s,
      select,
      solo,
      start,
    ]
  );

  const applySlashCommand = useCallback(
    (cmd: SlashCommandDescriptor, preferInsert = false) => {
      setSlashDismissed(true);
      if (cmd.kind === 'insert' && preferInsert) {
        const nextVal = `/${cmd.name} `;
        drafts.set(s.id, nextVal);
        setValue(nextVal);
        setTimeout(() => input.current?.focus(), 0);
        return;
      }
      executeGraphicalSlash(cmd);
    },
    [drafts, executeGraphicalSlash, s.id]
  );

  const mention = (id: string) => {
    change(MENTION_START.test(value) ? value + id + ' ' : '@' + id + ' ' + value);
    setMentioning(false);
    input.current?.focus();
  };

  const supplement = (id: string) => {
    const prefix = '@' + id;
    const prior = supplementTargets.get(s.id);
    const text = prior?.inserted && value.startsWith('@' + prior.id + ' ') ? value.slice(prior.id.length + 2) : value;
    const draft = text.trim() ? text : translate('conversation.swarmGroup.prompt');
    const inserted = !mentionsId(draft, id);
    supplementTargets.set(s.id, { id, inserted });
    change(inserted ? prefix + ' ' + draft : draft);
    setMentioning(false);
    input.current?.focus();
  };

  const submit = async () => {
    if (!value.trim() || preparing || running || busy || unconfigured) return;
    const trimmed = value.trimStart();
    if (s.kind !== 'solo' && trimmed.startsWith('/')) {
      error(s.kind === 'group' ? tr('群聊暂不支持斜杠命令，请使用 @ 指定成员', 'Use @ to select a member in a group.') : t.slashUnavailableHere);
      return;
    }
    if (s.kind === 'solo' && trimmed.startsWith('/')) {
      if (cmdLoading) {
        error(t.slashLoading);
        return;
      }
      if (!cmdCatalog?.supported || cmdCatalog.agent !== activeAgent) {
        error(cmdCatalog?.reason || cmdError || t.slashUnsupported);
        return;
      }
      const match = /^\/([a-zA-Z0-9_.:-]+)(?:\s+([\s\S]*))?$/.exec(trimmed);
      const found = match ? cmdCatalog.commands.find((c) => c.name === match[1]) : undefined;
      if (!found) {
        error(t.slashUnknown);
        return;
      }
      const rawArg = match?.[2]?.trim() ?? '';
      if (found.kind === 'execute' && !isSingleToolCommand(trimmed)) {
        error(w.singleCmd);
        return;
      }
      if (found.kind === 'execute') {
        executeGraphicalSlash(found, rawArg);
        return;
      }
      if (!rawArg) {
        executeGraphicalSlash(found);
        return;
      }
    }
    closeCommandPanel();
    if (s.native) {
      if (!onContinueNative) return;
      const targetProfile: SoloProfile = solo ?? { agent: activeAgent as SoloProfile['agent'], permissionMode: 'chat' };
      if (installed.length > 0 && !installed.includes(targetProfile.agent)) {
        error(t.noCli);
        return;
      }
      const extras = attachments.length ? { attachments: attachments.map((a) => a.item) } : undefined;
      if (await onContinueNative(s, value, targetProfile, extras)) {
        change('');
        updateAttachments([]);
      }
      return;
    }
    if (modelKey && !profile) {
      error(t.modelChanged);
      return;
    }
    const extras: SendExtras | undefined = group
      ? {
          publishMode,
          supplementBotId: supplementTargets.get(s.id)?.id,
          ...(attachments.length ? { attachments: attachments.map((a) => a.item) } : {}),
          ...(workspacePaths.length ? { workspacePaths: [...workspacePaths] } : {}),
        }
      : attachments.length
        ? { attachments: attachments.map((a) => a.item) }
        : undefined;
    if ((await send(s, value, solo ?? profile, extras)) && (!drafts.has(s.id) || drafts.get(s.id) === value)) {
      change('');
      updateAttachments([]);
      if (group) updateWorkspacePaths([]);
      bottom();
    }
  };

  const retryFailure = (m: Msg, index: number, authorId?: string) => {
    if (running || busy || terminalActive || s.native || !lastUser || index <= lastUserIndex) return;
    if (group) {
      if (!m.turnId || m.turnId !== lastTurn || !m.runId || !authorId) return;
      return async () => {
        const res = await callReview(
          'replaceRun',
          {
            groupId: group.id,
            turnId: m.turnId,
            runId: m.runId,
            botId: authorId,
          },
          crypto.randomUUID()
        );
        if (res.ok === false) {
          error(res.error);
          return false;
        }
        refresh();
        return true;
      };
    }
    if (s.status !== 'failed' || lastUser.text.trimStart().startsWith('/')) return;
    return async () => {
      const original = lastUser.selectedProfile;
      if (
        s.kind === 'bot' &&
        (!bot ||
          bot.id !== m.botId ||
          bot.updatedAt !== m.botUpdatedAt ||
          (original && !bot.extraModels?.some((p) => JSON.stringify(p) === JSON.stringify(original))))
      ) {
        error(t.modelChanged);
        return false;
      }
      return send(
        s,
        lastUser.text,
        s.kind === 'bot' ? original : solo,
        lastUser.attachments?.length ? { attachments: lastUser.attachments } : undefined
      );
    };
  };

  const hub = useContext(Collaboration);
  const hasHub = hub !== null;
  const hubActive = hub ? hub.active : true;
  const hasGroup = Boolean(group);

  useEffect(() => {
    if (!current || !hasGroup || !hubActive) return;
    const onGroupShortcutKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'F6' && e.key !== 'F7' && e.key !== 'F8') return;
      if (!hasHub && !isStandaloneWorkbenchLocation()) return;
      if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      if (e.isComposing || e.keyCode === 229) return;
      const targetEl = e.target instanceof Element ? e.target : null;
      const activeEl = document.activeElement instanceof Element ? document.activeElement : null;
      if (
        targetEl?.closest('.xterm, .arco-modal, .arco-modal-wrapper, .arco-drawer-wrapper, [aria-modal="true"]') ||
        activeEl?.closest('.xterm')
      ) {
        return;
      }
      if (hasActiveModal()) return;

      if (e.key === 'F6') {
        e.preventDefault();
        if (drawerOpen) {
          setDrawerOpen(false);
        } else {
          openGroupView('topology');
        }
      } else if (e.key === 'F7') {
        e.preventDefault();
        if (!drawerOpen) {
          openGroupView('topology');
        } else {
          setDrawerTab((cur) => (cur === 'topology' ? 'receipts' : 'topology'));
        }
      } else if (e.key === 'F8') {
        e.preventDefault();
        setActiveInnerTab('chat');
        if (compactDrawer && drawerOpen) setDrawerOpen(false);
        setTimeout(() => input.current?.focus(), 0);
      }
    };
    window.addEventListener('keydown', onGroupShortcutKeyDown);
    return () => window.removeEventListener('keydown', onGroupShortcutKeyDown);
  }, [compactDrawer, current, drawerOpen, hasGroup, hasHub, hubActive, openGroupView]);

  const drawerTriggers: Array<{ key: ReviewTabKey; label: string }> = [
    { key: 'changes', label: t.reviewChanges },
    { key: 'topology', label: t.reviewTopology },
    { key: 'receipts', label: t.reviewReceipts },
  ];
  const effectiveDrawerTab: ReviewTabKey = s.kind === 'bot' && drawerTab === 'files' ? 'changes' : drawerTab;

  const showInnerBar = innerTabs.length > 0;

  return (
    <div
      style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0, minWidth: 0 }}
      tabIndex={-1}
      data-testid='conversation-root'
    >
      {s.kind !== 'solo' && (
        <div className={css.meta}>
          <SessionAvatar session={s} data={data} size={22} />
          <div className={css.identity}>
            <strong className={css.ellipsis} title={name}>
              {name}
            </strong>
            <small className={css.ellipsis} style={{ minWidth: 96 }}>
              {group
                ? unconfigured
                  ? w.invite
                  : [members.length, t.person].join(' ')
                : terminalActive || hasActiveAgentTerminalTab
                  ? t.running
                  : bot?.model || (bot ? bot.id : permission)}
            </small>
          </div>
          {group && (
            <div className={css.faces}>
              {members.slice(0, 5).map((b) => {
                const state = memberState.get(b.name);
                return (
                  <span key={b.id} data-status={state} title={state ? `${b.name} · ${w.status[state] ?? state}` : b.name}>
                    <BotAvatar bot={b} size={21} />
                  </span>
                );
              })}
            </div>
          )}
          <span
            className={css.status}
            data-status={terminalActive || hasActiveAgentTerminalTab ? 'running' : s.status}
          >
            {terminalActive || hasActiveAgentTerminalTab
              ? tr('终端运行中', 'Terminal active')
              : busy
                ? t.pending
                : t[s.status]}
          </span>
          {canReviewDirect && (
            <div className={css.drawerTriggers} data-testid='review-drawer-triggers' aria-label={t.reviewPanel}>
              {drawerTriggers.map((item) => {
                const pressed = drawerOpen && effectiveDrawerTab === item.key;
                return (
                  <Button
                    key={item.key}
                    size='mini'
                    type='text'
                    aria-pressed={pressed}
                    onClick={() => {
                      if (pressed) {
                        setDrawerOpen(false);
                      } else {
                        setDrawerTab(item.key);
                        setDrawerOpen(true);
                      }
                    }}
                  >
                    {item.label}
                  </Button>
                );
              })}
            </div>
          )}
          {s.kind === 'bot' && (
            <Button size='mini' type='text' icon={<Config />} onClick={() => manage('bots', undefined, s.targetId)}>
              {t.editBot}
            </Button>
          )}
        </div>
      )}

      <div className={css.sessionSplit} ref={splitRef}>
        <div className={css.sessionMain}>
          {showInnerBar && !inLegacyTerminal && (
            <div className={css.innerTabBar} role='tablist' aria-label={w.menu} data-testid='inner-tab-bar'>
              <div className={css.innerTab} data-selected={activeInnerTab === 'chat'}>
                <Button
                  type='text'
                  role='tab'
                  aria-selected={activeInnerTab === 'chat'}
                  onClick={() => setActiveInnerTab('chat')}
                >
                  {t.chatTab}
                </Button>
              </div>
              {innerTabs.map((tab) => {
                const selected = activeInnerTab === tab.id;
                const isLiveTerm = tab.kind === 'terminal' && runningSlots.has(terminalSlotKey(s.id, tab.tabId));
                return (
                  <div key={tab.id} className={css.innerTab} data-selected={selected} data-inner-kind={tab.kind}>
                    <Button
                      type='text'
                      role='tab'
                      title={tab.title}
                      aria-selected={selected}
                      onClick={() => setActiveInnerTab(tab.id)}
                    >
                      <span className={css.ellipsis}>{tab.title}</span>
                      {isLiveTerm && <span className={css.live} />}
                    </Button>
                    <IconButton title={isLiveTerm ? t.runningHint : t.close} onClick={() => closeInnerTab(tab.id)}>
                      <Close size={11} />
                    </IconButton>
                  </div>
                );
              })}
              {s.kind === 'solo' && s.targetId !== 'dsh' && (!s.native || s.native.resume) && (
                <IconButton title={t.newTerminalTab} onClick={() => openNativeTab(true)}>
                  <Plus size={12} />
                </IconButton>
              )}
              <span className={css.spacer} />
              {innerTabs.length > 0 && (
                <Button type='text' size='mini' onClick={closeOtherInnerTabs}>
                  {t.closeOtherInnerTabs}
                </Button>
              )}
            </div>
          )}

          {inLegacyTerminal ? (
            <div className={css.terminal}>
              <Button type='text' onClick={() => onTranscript?.()}>
                {w.transcript}
              </Button>
              <div className={css.screen}>{terminal}</div>
            </div>
          ) : (
            <>
              <div className={`${css.chatPanel} ${activeInnerTab !== 'chat' ? css.hiddenTab : ''}`}>
                <div
                  ref={log}
                  className={css.log}
                  data-testid='chat-log'
                  onScroll={(e) => {
                    const el = e.currentTarget;
                    scrollTop.current = el.scrollTop;
                    sessionScrollPositions.set(s.id, el.scrollTop);
                    atEnd.current = el.scrollHeight - el.clientHeight - el.scrollTop < 48;
                    setBehind(!atEnd.current);
                    if (el.scrollTop <= 1 && history.hasMore && !history.error) loadEarlier();
                  }}
                >
                  {(history.hasMore || history.error || (history.loading && !s.messages.length)) && (
                    <div>
                      {history.error && <span role='alert'>{history.error}</span>}
                      <Button type='text' size='small' loading={history.loading} disabled={history.loading} onClick={loadEarlier}>
                        {history.error ? translate('common.retry') : translate('conversation.swarmGroup.older')}
                      </Button>
                    </div>
                  )}
                  {!commandPanel && !history.loading && !history.error && !s.messages.length &&
                    (s.kind === 'solo' && !s.native ? (
                      <div className={css.empty}>
                        <MiraEmptyHero
                          workspaceNode={
                            <span title={s.workspace || project?.path || t.private} className={css.path}>
                              {s.workspace || project?.path || t.private}
                            </span>
                          }
                          tr={tr}
                        />
                      </div>
                    ) : (
                      <div className={css.empty}>
                        <SessionAvatar session={s} data={data} size={48} />
                        <h2>{name}</h2>
                        <p>{s.native ? w.history : unconfigured ? w.invite : group ? t.lead : t.newMsg}</p>
                        {!s.native && !!members.length && (
                          <div className={css.members}>
                            {members.map((b) => (
                              <Button key={b.id} type='outline' onClick={() => mention(b.id)}>
                                <BotAvatar bot={b} size={20} />
                                {b.name}
                              </Button>
                            ))}
                          </div>
                        )}
                      </div>
                    ))}
                  {(() => {
                    const hasHitInMessages =
                      Boolean(highlightedTarget && s.kind === 'group' && highlightedTarget.groupId === s.targetId) &&
                      s.messages.some(
                        (m) =>
                          (highlightedTarget!.seq && m.seq === highlightedTarget!.seq) ||
                          (m.turnId === highlightedTarget!.turnId &&
                            (!highlightedTarget!.runId || m.runId === highlightedTarget!.runId) &&
                            (!highlightedTarget!.text || m.text === highlightedTarget!.text))
                      );
                    if (
                      highlightedTarget &&
                      s.kind === 'group' &&
                      highlightedTarget.groupId === s.targetId &&
                      !hasHitInMessages &&
                      highlightedTarget.contextMessages?.length
                    ) {
                      return highlightedTarget.contextMessages.filter((cm) => !s.messages.some((m) => m.seq === cm.seq)).map((cm) => {
                        const isAnchor =
                          (highlightedTarget.seq && cm.seq === highlightedTarget.seq) ||
                          (cm.turnId === highlightedTarget.turnId &&
                            (!highlightedTarget.text || cm.contentMd === highlightedTarget.text));
                        return (
                          <article
                            key={`ctx-${cm.seq}`}
                            className={css.message}
                            data-role={cm.senderType === 'user' ? 'user' : 'assistant'}
                            data-run-id={cm.runId ?? undefined}
                            data-seq={cm.seq}
                            data-turn-id={cm.turnId}
                            data-highlighted={isAnchor ? 'true' : undefined}
                          >
                            {cm.senderType !== 'user' && (
                              <header>
                                <Mark id='group' />
                                <strong className={css.ellipsis}>{cm.senderName}</strong>
                              </header>
                            )}
                            <div className={css.bubble}>
                              <div>{cm.contentMd}</div>
                            </div>
                          </article>
                        );
                      });
                    }
                    return null;
                  })()}
                  {s.messages.map((m, i) => {
                    const author = group
                      ? m.botId
                        ? members.find((b) => b.id === m.botId)
                        : authors.get(m.name)
                      : bot?.name === m.name || m.role === 'assistant'
                        ? bot
                        : undefined;
                    const isHitHighlighted = Boolean(
                      highlightedTarget &&
                      s.kind === 'group' &&
                      highlightedTarget.groupId === s.targetId &&
                      ((highlightedTarget.seq && m.seq === highlightedTarget.seq) ||
                        (m.turnId === highlightedTarget.turnId &&
                          (!highlightedTarget.runId || m.runId === highlightedTarget.runId) &&
                          (!highlightedTarget.text || m.text === highlightedTarget.text)))
                    );
                    const isRunHighlighted = Boolean(highlightedRunId && m.runId === highlightedRunId);
                    // Group chat omits settled duplicate status rows; standalone status rows never render review meta.
                    const isStatusLine = group && !m.verification && m.role === 'system' && Boolean(m.status || m.notice);
                    const seqKey = m.seq != null && String(m.seq) !== '' ? String(m.seq) : '';
                    const isSettledDuplicateStatus =
                      isStatusLine &&
                      !m.notice &&
                      !(m.routeMode === 'social_rollcall' && m.standbyBotIds?.length) &&
                      ((Boolean(m.runId) && settledRunIds.has(m.runId!)) ||
                        (Boolean(seqKey) && settledSeqs.has(seqKey)));
                    if (isSettledDuplicateStatus) return null;
                    const trace = isStatusLine ? currentActivity(m) : undefined;
                    const progressStatus = trace?.status ?? m.status;
                    const inheritedActivity =
                      group && (m.role === 'assistant' || m.role === 'error')
                        ? ((m.runId ? settledActivityByRunId.get(m.runId) : undefined) ??
                          (seqKey ? settledActivityBySeq.get(seqKey) : undefined))
                        : undefined;
                    const activity = trace ?? m.activity ?? inheritedActivity;
                    const hasChanges = Boolean(m.patchId || m.counts || m.changedPaths?.length);
                    const showGroupMeta = s.kind === 'group' && !isStatusLine && hasChanges;
                    const showDirectMeta =
                      s.kind === 'bot' &&
                      Boolean(m.turnId || directTurns.length > 0) &&
                      Boolean(m.runId || m.patchId || m.counts);
                    const metaBar = (showGroupMeta || showDirectMeta) && (
                      <div className={css.msgMetaBar} data-testid='message-review-meta'>
                        {showDirectMeta && m.status && (
                          <span className={css.badge}>{w.status[m.status] ?? m.status}</span>
                        )}
                        {m.counts && (
                          <span>
                            <span className={css.msgCountAdd}>+{m.counts.added}</span>{' '}
                            <span className={css.msgCountDel}>-{m.counts.removed}</span>
                          </span>
                        )}
                        {m.changedPaths && m.changedPaths.length > 0 && <small>{m.changedPaths.length} files</small>}
                        {hasChanges && (
                          <Button
                            size='mini'
                            type='text'
                            onClick={() => focusRunInDrawer('changes', m.runId, m.turnId)}
                          >
                            {t.viewChanges}
                          </Button>
                        )}
                        {showDirectMeta && m.runId && (
                          <Button
                            size='mini'
                            type='text'
                            onClick={() => focusRunInDrawer('topology', m.runId, m.turnId)}
                          >
                            {t.locateNode}
                          </Button>
                        )}
                      </div>
                    );
                    return (
                      <article
                        key={m.seq ? `${m.seq}:${m.role}` : i}
                        className={css.message}
                        data-role={m.role}
                        data-group-msg={group && m.role !== 'user' ? 'true' : undefined}
                        data-run-id={m.runId}
                        data-seq={m.seq}
                        data-turn-id={m.turnId}
                        data-highlighted={isHitHighlighted || isRunHighlighted ? 'true' : undefined}
                      >
                        {m.role !== 'user' &&
                          (() => {
                            const msgToolKey =
                              m.name && Object.hasOwn(TOOLS, m.name.toLowerCase()) ? m.name.toLowerCase() : s.targetId;
                            const soloMsgName =
                              m.name && Object.hasOwn(TOOLS, m.name.toLowerCase())
                                ? TOOLS[m.name.toLowerCase() as keyof typeof TOOLS]
                                : m.name || name;
                            return (
                              <header>
                                {author ? (
                                  <BotAvatar bot={author} size={24} />
                                ) : s.kind === 'solo' && m.role === 'assistant' ? (
                                  <ToolMark id={msgToolKey} size={16} />
                                ) : (
                                  <Mark id={s.kind === 'group' ? 'group' : 'bot'} />
                                )}
                                <strong className={css.ellipsis}>
                                  {s.kind === 'solo' && m.role === 'assistant' ? soloMsgName : m.name}
                                </strong>
                                <time>
                                  {new Date(m.at).toLocaleTimeString([], {
                                    hour: '2-digit',
                                    minute: '2-digit',
                                  })}
                                </time>
                              </header>
                            );
                          })()}
                        <div className={css.bubble}>
                          {activity && (
                            <ExecutionTrace data={activity} stopping={s.status === 'stopping'} />
                          )}
                          {group && m.verification ? (
                            <GroupMessage message={m} groupId={group.id} />
                          ) : m.role === 'error' ? (
                            <ModelFailure
                              message={m}
                              agent={m.agent ?? author?.agent ?? bot?.agent ?? s.soloProfile?.agent}
                              model={
                                m.model ??
                                author?.model ??
                                bot?.model ??
                                (i > lastUserIndex ? s.soloProfile?.model : undefined)
                              }
                              onSelect={
                                s.kind === 'solo'
                                  ? () => setSoloOptionsOpen(true)
                                  : author || bot
                                    ? () => manage('bots', undefined, (author || bot)?.id)
                                    : undefined
                              }
                              onRetry={retryFailure(m, i, author?.id)}
                            />
                          ) : group && m.routeMode === 'social_rollcall' && m.standbyBotIds?.length ? (
                            <Supplement message={m} members={members} disabled={running || busy || unconfigured} onMention={supplement} />
                          ) : isStatusLine ? (
                            !trace?.phase && (
                              <div className={css.statusLine} data-status={m.notice ? 'notice' : progressStatus}>
                                {m.notice || progressStatus === 'passed' ? m.text : (w.status[progressStatus!] ?? m.text)}
                              </div>
                            )
                          ) : m.role === 'system' ? (
                            <Activity title={w.progress} text={m.text} />
                          ) : group && m.role === 'assistant' ? (
                            <GroupMessage message={m} groupId={group.id} />
                          ) : m.role === 'assistant' ? (
                            <ReactMarkdown
                              skipHtml
                              remarkPlugins={[remarkGfm]}
                              disallowedElements={['img', 'a', 'input']}
                              unwrapDisallowed
                            >
                              {m.text}
                            </ReactMarkdown>
                          ) : (
                            <div>{m.text}</div>
                          )}
                          {m.role === 'user' && m.attachments?.map((a, index) => (
                            <span key={index} className={css.composerTag}><FileText size={14} /> {a.kind === 'file' ? a.name : a.path}</span>
                          ))}
                          {!isStatusLine && metaBar}
                          {group && m.role === 'assistant' && m.routeMode === 'focused_task' && m.botId && (
                            <Supplement message={m} members={members} disabled={running || busy || unconfigured} onMention={supplement} />
                          )}
                        </div>
                        {!isStatusLine && (
                          <div className={css.messageActions}>
                            <IconButton
                              title={w.copy}
                              onClick={async () => {
                                try {
                                  await navigator.clipboard.writeText(m.text);
                                } catch (e) {
                                  error(String(e));
                                }
                              }}
                            >
                              <Copy size={14} />
                            </IconButton>
                            <IconButton title={w.fork} onClick={() => onFork(s.id, i, s.pagedHistory ? m : undefined)}>
                              <Branch size={14} />
                            </IconButton>
                          </div>
                        )}
                      </article>
                    );
                  })}
                  {s.kind !== 'group' && live.map(([id, trace]) => (
                    <ExecutionTrace key={id} data={trace} stopping={s.status === 'stopping'} showName={live.length > 1} />
                  ))}
                </div>
                {commandPanel}
                {unconfigured && !running ? (
                  <div className={css.resume}>
                    {jumpToLatest}
                    <Button type='primary' onClick={() => manage('group', s.targetId)} icon={<PeoplePlus />}>
                      {w.invite}
                    </Button>
                  </div>
                ) : (
                  <div
                    className={css.composer}
                    data-dragging={dragging}
                    data-expanded={composerExpanded || undefined}
                    onDragOver={(e) => {
                      if (s.native || unconfigured || !e.dataTransfer?.types?.includes('Files')) return;
                      e.preventDefault();
                      e.stopPropagation();
                      setDragging(true);
                    }}
                    onDragLeave={(e) => {
                      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
                    }}
                    onDrop={(e) => {
                      if (unconfigured || !e.dataTransfer?.files?.length) return;
                      e.preventDefault();
                      e.stopPropagation();
                      setDragging(false);
                      void addLocalFiles(Array.from(e.dataTransfer.files));
                    }}
                    onPaste={(e) => {
                      if (unconfigured || !e.clipboardData?.files?.length) return;
                      e.preventDefault();
                      void addLocalFiles(Array.from(e.clipboardData.files));
                    }}
                  >
                    {(attachments.length > 0 || (group && workspacePaths.length > 0)) && (
                      <div className={css.composerLists}>
                        {attachments.length > 0 && (
                          <div className={css.composerBucket} data-testid='composer-attachments'>
                            <span className={css.composerBucketTitle}>
                              {t.attachmentsLabel} ({attachments.length}/{SWARM_MAX_ATTACHMENTS})
                            </span>
                            {attachments.map((att) => (
                              <span key={att.id} className={`${css.composerTag} ${css.composerFile}`}>
                                <FileText size={14} />
                                <span className={css.ellipsis} title={att.relativePath}>
                                  {att.relativePath}
                                </span>
                                {att.item.kind === 'file' && att.item.truncated && (
                                  <em className={css.composerTagNote}>{att.item.assetId ? translate('conversation.swarmGroup.stored') : tr('仅前 2KB', 'first 2KB')}</em>
                                )}
                                <Button
                                  size='mini'
                                  type='text'
                                  aria-label={`${t.clearItem} ${att.relativePath}`}
                                  icon={<Close size={10} />}
                                  onClick={() => updateAttachments(attachments.filter((x) => x.id !== att.id))}
                                />
                              </span>
                            ))}
                          </div>
                        )}
                        {workspacePaths.length > 0 && (
                          <div className={css.composerBucket} data-testid='composer-workspace-scope'>
                            <span className={css.composerBucketTitle}>
                              {t.workspaceScopeLabel} ({workspacePaths.length}/32)
                            </span>
                            {workspacePaths.map((p) => (
                              <span key={p} className={css.composerTag}>
                                <span className={css.ellipsis} title={p}>
                                  {p}
                                </span>
                                <Button
                                  size='mini'
                                  type='text'
                                  aria-label={`${t.clearItem} ${p}`}
                                  icon={<Close size={10} />}
                                  onClick={() => updateWorkspacePaths(workspacePaths.filter((x) => x !== p))}
                                />
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                    {s.kind === 'group' && value.trimStart().startsWith('/') && (
                      <div
                        className='mb-6px px-10px py-6px rounded-6px text-12px'
                        data-testid='group-slash-notice'
                        role='status'
                        style={{
                          background: 'var(--color-warning-light-1, #fff7e8)',
                          color: 'var(--color-warning-6, #d25f00)',
                          border: '1px solid var(--color-warning-light-3, #ffd591)',
                        }}
                      >
                        群聊暂不支持斜杠命令，请使用 @ 指定成员
                      </div>
                    )}
                    {slashMenuOpen && (
                      <div className='relative mb-6px' data-testid='solo-slash-menu'>
                        <SlashCommandMenu
                          title={t.slashMenuTitle}
                          hint={t.slashMenuHint}
                          items={matchedSlash.map((m) => m.item)}
                          activeIndex={Math.min(slashActiveIndex, Math.max(0, matchedSlash.length - 1))}
                          loading={cmdLoading}
                          loadingText={t.slashLoading}
                          emptyText={
                            cmdCatalog?.supported === false
                              ? cmdCatalog.reason || t.slashUnsupported
                              : cmdError || t.slashEmpty
                          }
                          onHoverItem={setSlashActiveIndex}
                          onSelectItem={(item) => {
                            const found = matchedSlash.find((m) => m.cmd.name === item.key);
                            if (found) applySlashCommand(found.cmd);
                          }}
                        />
                      </div>
                    )}
                    <Input.TextArea
                      ref={input}
                      disabled={unconfigured}
                      value={value}
                      placeholder={group ? w.mentions : t.prompt}
                      aria-label={name + ' · ' + t.prompt}
                      autoSize={composerExpanded ? { minRows: 8, maxRows: 16 } : { minRows: 2, maxRows: 7 }}
                      onChange={change}
                      onKeyDown={(e) => {
                        if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                        if (slashMenuOpen) {
                          if (e.key === 'Escape') {
                            e.preventDefault();
                            setSlashDismissed(true);
                            return;
                          }
                          if (matchedSlash.length > 0 && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
                            e.preventDefault();
                            setSlashActiveIndex(
                              (idx) =>
                                (idx + (e.key === 'ArrowDown' ? 1 : -1) + matchedSlash.length) % matchedSlash.length
                            );
                            return;
                          }
                          if (
                            matchedSlash.length > 0 &&
                            ((e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey) || e.key === 'Tab')
                          ) {
                            e.preventDefault();
                            const picked = matchedSlash[Math.min(slashActiveIndex, matchedSlash.length - 1)];
                            if (picked) applySlashCommand(picked.cmd, e.key === 'Tab');
                            return;
                          }
                        }
                        if (mentioning && members.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
                          e.preventDefault();
                          setMemberIndex(
                            (index) => (index + (e.key === 'ArrowDown' ? 1 : -1) + members.length) % members.length
                          );
                          return;
                        }
                        if (mentioning && e.key === 'Escape') {
                          e.preventDefault();
                          setMentioning(false);
                          return;
                        }
                        if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
                          e.preventDefault();
                          if (mentioning && members[memberIndex]) mention(members[memberIndex].id);
                          else void submit();
                        }
                      }}
                    />
                    <div className={css.toolbar}>
                      <>
                        <input
                          ref={fileInput}
                          type='file'
                          multiple
                          hidden
                          data-testid='composer-file-input'
                          onChange={(e) => {
                            void addLocalFiles(Array.from(e.target.files ?? []));
                            e.target.value = '';
                          }}
                        />
                        <Tooltip
                          content={translate('conversation.swarmGroup.attach', { n: SWARM_MAX_ATTACHMENTS })}
                        >
                          <Button
                            type='text'
                            className={css.attach}
                            aria-label={tr('添加附件', 'Attach files')}
                            disabled={unconfigured || preparing || attachments.length >= SWARM_MAX_ATTACHMENTS}
                            icon={<Plus size={16} strokeWidth={2.5} />}
                            onClick={() => fileInput.current?.click()}
                          />
                        </Tooltip>
                      </>
                      {!!members.length && (
                        <Popover
                          popupVisible={mentioning}
                          onVisibleChange={(visible) => {
                            setMemberIndex(0);
                            setMentioning(visible);
                          }}
                          trigger='click'
                          position='top'
                          content={
                            <div className={css.mentions}>
                              {members.map((b, index) => (
                                <Button
                                  type='text'
                                  key={b.id}
                                  ref={memberIndex === index ? highlighted : undefined}
                                  data-highlighted={memberIndex === index}
                                  onClick={() => mention(b.id)}
                                >
                                  <BotAvatar bot={b} size={20} />
                                  {b.name} · @{b.id}
                                </Button>
                              ))}
                            </div>
                          }
                        >
                          <Button type='text' title={t.choose} aria-label={t.choose}>
                            @ {t.choose}
                          </Button>
                        </Popover>
                      )}
                      {group && (
                        <Select
                          size='mini'
                          data-testid='publish-mode-select'
                          aria-label={publishMode === 'patch_only' ? t.publishPatchOnly : t.publishAuto}
                          style={{ width: publishMode === 'patch_only' ? 146 : 108 }}
                          value={publishMode}
                          onChange={(v) => updatePublishMode(v as PublishMode)}
                          options={[
                            { label: t.publishAuto, value: 'auto' },
                            { label: t.publishPatchOnly, value: 'patch_only' },
                          ]}
                        />
                      )}
                      {bot?.extraModels?.length || modelKey ? (
                        <Select
                          size='small'
                          aria-label={t.model}
                          style={{ maxWidth: 210 }}
                          value={modelKey}
                          onChange={chooseModel}
                          options={[
                            { label: bot?.model || bot?.agent || name, value: '' },
                            ...(bot?.extraModels || []).map((p) => ({
                              label: [p.agent, p.model, p.reasoningEffort, p.contextWindow, p.speedMode]
                                .filter(Boolean)
                                .join(' · '),
                              value: JSON.stringify(p),
                            })),
                          ]}
                        />
                      ) : s.kind === 'solo' && solo ? (
                        <AgentModelPopover
                          key={cmdReloadSeq}
                          value={solo}
                          installed={installed}
                          open={soloOptionsOpen}
                          onOpenChange={setSoloOptionsOpen}
                          disabled={busy || running || terminalActive}
                          onChange={setSolo}
                          onActiveTool={onActiveTool}
                        />
                      ) : (
                        !group && (
                          <span className={css.chip}>
                            <SessionAvatar session={s} data={data} size={17} />
                            <span className={css.ellipsis}>{name}</span>
                          </span>
                        )
                      )}
                      <div className={css.spacer} />
                      <div className={css.toolbarRight}>
                        {jumpToLatest}
                        {s.kind === 'solo' &&
                          s.targetId !== 'dsh' &&
                          (!s.native || s.native.resume) &&
                          (hasActiveAgentTerminalTab || terminalActive) && (
                            <>
                              <Tooltip content={nativeBtnLabel}>
                                <Button
                                  type='text'
                                  className={`${css.command} ${css.toolbarIcon}`}
                                  aria-label={nativeBtnLabel}
                                  aria-pressed={terminalActive || hasActiveAgentTerminalTab}
                                  icon={<Terminal size={15} strokeWidth={2.5} />}
                                  onClick={() => openNativeTab()}
                                />
                              </Tooltip>
                              {!s.native && hasActiveAgentTerminalTab && (
                                <Tooltip content={t.newTerminalTab}>
                                  <Button
                                    type='text'
                                    className={`${css.command} ${css.toolbarIcon}`}
                                    aria-label={t.newTerminalTab}
                                    icon={<Plus size={14} strokeWidth={2.5} />}
                                    onClick={() => openNativeTab(true)}
                                  />
                                </Tooltip>
                              )}
                            </>
                          )}
                        <Tooltip
                          content={
                            composerExpanded ? tr('收起输入框', 'Collapse input') : tr('展开输入框', 'Expand input')
                          }
                        >
                          <Button
                            type='text'
                            className={css.toolbarIcon}
                            data-testid='composer-expand-btn'
                            aria-label={
                              composerExpanded ? tr('收起输入框', 'Collapse input') : tr('展开输入框', 'Expand input')
                            }
                            aria-pressed={composerExpanded}
                            icon={<ComposerExpandIcon expanded={composerExpanded} />}
                            onClick={() => {
                              setComposerExpanded((v) => !v);
                              setTimeout(() => input.current?.focus(), 0);
                            }}
                          />
                        </Tooltip>
                        {running ? (
                          <Button
                            shape='circle'
                            type='primary'
                            status='danger'
                            aria-label={t.stop}
                            title={t.stop}
                            disabled={s.status === 'stopping'}
                            icon={<span className={css.stop} />}
                            onClick={() =>
                              void request('stop', { id: s.id, intentId: s.lastIntent }).catch((e) => error(String(e)))
                            }
                          />
                        ) : (
                          <Button
                            shape='circle'
                            type='primary'
                            title={t.send}
                            aria-label={t.send}
                            disabled={busy || preparing || !value.trim() || (s.kind === 'group' && value.trimStart().startsWith('/'))}
                            icon={<ArrowUp size={15} strokeWidth={2.5} />}
                            onClick={() => void submit()}
                          />
                        )}
                      </div>
                    </div>
                  </div>
                )}
                <div className={css.foot} title={s.workspace || t.private}>
                  <FolderOpen size={14} />
                  <span className={css.ellipsis}>{s.workspace ? basename(s.workspace) : t.private}</span>
                  {projectBranch && (
                    <>
                      <span className={css.footSep} aria-hidden='true'>
                        ›
                      </span>
                      <span className={css.footBranch} title={projectBranch}>
                        <Branch size={12} />
                        <span className={css.ellipsis}>{projectBranch}</span>
                      </span>
                    </>
                  )}
                  <div className={css.spacer} />
                  {group ? (
                    <>
                      <Button type='text' size='mini' icon={<Robot />} onClick={() => manage('bots')}>
                        {t.bots}
                      </Button>
                      <Button type='text' size='mini' icon={<EveryUser />} onClick={() => manage('group', group.id)}>
                        {t.config}
                      </Button>
                    </>
                  ) : s.kind === 'bot' ? (
                    <Button
                      type='text'
                      size='mini'
                      icon={<Config />}
                      onClick={() => manage('bots', undefined, s.targetId)}
                    >
                      {t.editBot}
                    </Button>
                  ) : (
                    s.kind === 'solo' &&
                    s.native && <small>{`用 ${activeAgentLabel} 接力此历史（不改原记录）`}</small>
                  )}
                </div>
              </div>

              {activeTabObj?.kind === 'file' && (
                <FilePreviewPane
                  key={activeTabObj.id}
                  groupId={group?.id || s.targetId}
                  binding={activeTabObj.binding ?? group?.binding}
                  path={activeTabObj.path}
                  version={activeTabObj.version}
                  viewEpoch={viewEpoch}
                />
              )}

              {activeTabObj?.kind === 'diff' && (
                <LineDiffPane key={activeTabObj.id} target={activeTabObj.target} viewEpoch={viewEpoch} />
              )}

              {activeTabObj?.kind === 'terminal' && (
                <div className={css.terminal}>
                  <div className={css.screen}>
                    <NativeTerminal
                      key={`${s.id}:${activeTabObj.tabId}`}
                      id={s.id}
                      tabId={activeTabObj.tabId}
                      agent={s.targetId}
                      workspaceLabel={s.workspace || project?.path}
                      launch={activeTabObj.launch}
                      resume={!!s.native}
                      onReturn={() => {
                        setActiveInnerTab('chat');
                        if (s.projectId && !terminalActive) onSyncProject?.(s.projectId);
                      }}
                    />
                  </div>
                </div>
              )}
            </>
          )}
        </div>

        {canReview && drawerOpen && (
          <ReviewDrawer
            session={s}
            group={group}
            bots={data.bots}
            tab={effectiveDrawerTab}
            onTabChange={setDrawerTab}
            compact={compactDrawer}
            onClose={() => setDrawerOpen(false)}
            selectedTurnId={selectedTurnId}
            onSelectTurn={updateSelectedTurn}
            highlightedRunId={highlightedRunId}
            viewEpoch={viewEpoch}
            retainedAssetIds={assetIds(attachments)}
            attachmentCount={preparing ? SWARM_MAX_ATTACHMENTS : attachments.length}
            workspaceScopeCount={workspacePaths.length}
            onOpenSettings={() => manage('group', group?.id)}
            onOpenFilePreview={openFilePreviewTab}
            onOpenDiff={openDiffTab}
            onAddAttachment={handleAddAttachment}
            onAddWorkspaceScope={handleAddWorkspaceScope}
            onLocateMessage={locateMessageByRun}
            onFocusRunInTopology={(runId) => focusRunInDrawer('topology', runId)}
            onFocusRunInChanges={(runId) => focusRunInDrawer('changes', runId)}
            onRefreshSession={refresh}
          />
        )}
      </div>

      {messageContext}
      {s.kind === 'solo' && (
        <SlashCommandDialog
          state={slashDialog}
          onClose={() => setSlashDialog(null)}
          onRename={async (nextTitle) => {
            await request('updateSessions', { ids: [s.id], action: 'rename', title: nextTitle });
            messageApi.success?.(`会话已重命名为「${nextTitle}」`);
          }}
          onSubmitSkill={async (text) => {
            const targetProfile = solo ?? {
              agent: activeAgent as SoloProfile['agent'],
              permissionMode: 'chat' as const,
            };
            const ok = s.native
              ? Boolean(onContinueNative && (await onContinueNative(s, text, targetProfile)))
              : await send(s, text, targetProfile);
            if (ok) {
              change('');
              if (!s.native) bottom();
            }
          }}
          onInsertDraft={(text) => {
            change(text);
            setTimeout(() => input.current?.focus(), 0);
          }}
        />
      )}
    </div>
  );
}
