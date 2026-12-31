import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Button, Checkbox, Dropdown, Input, Menu, Message, Modal, Popover, Select } from '@arco-design/web-react';
import type { RefInputType } from '@arco-design/web-react/es/Input';
import {
  Branch,
  Code,
  Copy,
  Delete,
  Edit,
  EveryUser,
  FolderClose,
  FolderOpen,
  Inbox,
  List,
  Mail,
  Plus,
  PreviewClose,
  Pushpin,
  Refresh,
  Right,
  Search,
  Setting,
  Split,
  Star,
  Time,
} from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { ProjectShortcuts, ProjectRows, SidebarNativeSections } from '../native/Integration';
import { useLayoutContext } from '@renderer/hooks/context/LayoutContext';
import { SessionAvatar } from '../Avatar';
import type {
  LocateHitData,
  Project,
  ProjectGitSummary,
  Request,
  SearchHistoryData,
  SearchHistoryHit,
  Session,
  State,
} from '../types';
import { Actions, ViewMenu, tabs, views, type Action } from './Actions';
import { buildInbox, firstPrompt, isRunning, timestamp, titleOf, toolName, type View } from './inboxModel';
import { completeHistory } from '../GroupHistory/useGroupHistory';
import { useInboxWords } from './useInboxWords';
import css from './Sidebar.module.css';

type Props = {
  data: State;
  request: Request;
  activeId: string;
  projectId?: string;
  onNew: (projectId?: string) => void;
  onManage: (mode: 'bots' | 'group', groupId?: string, projectId?: string, botId?: string) => void;
  onOpen: (id: string, where: 'current' | 'tab' | 'right') => void;
  onAdd: () => void;
  onScan: (id: string) => void;
  onError: (message: string) => void;
  onGroup: (id: string) => void;
  onBot: (id: string) => void;
  onLocateHit?: (located: LocateHitData) => void;
  active: boolean;
  onRefresh: () => void;
  running: Set<string>;
};
type Change = 'pin' | 'unpin' | 'favorite' | 'unfavorite' | 'archive' | 'restore' | 'hide' | 'delete' | 'read';
type Dialog =
  | { kind: 'rename'; session: Session }
  | { kind: 'project' | 'remove'; project: Project }
  | { kind: 'fork'; session: Session }
  | { kind: 'hide' | 'delete' | 'archive'; ids: string[] };
const PAGE = 6;
const LOAD_STEP = 24;
const SidebarCollapseIcon: React.FC<{ size?: number; strokeWidth?: number }> = ({ size = 16, strokeWidth = 2.5 }) => (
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
const ToggleFoldersIcon: React.FC<{ collapsed: boolean; size?: number }> = ({ collapsed, size = 13 }) => (
  <svg
    width={size}
    height={size}
    viewBox='0 0 16 16'
    fill='none'
    stroke='currentColor'
    strokeWidth='1.4'
    strokeLinecap='round'
    strokeLinejoin='round'
    aria-hidden='true'
    focusable='false'
  >
    {collapsed ? (
      <>
        <polyline points='4.5 6 8 2.5 11.5 6' />
        <polyline points='4.5 10 8 13.5 11.5 10' />
      </>
    ) : (
      <>
        <polyline points='4.5 3.5 8 7 11.5 3.5' />
        <polyline points='4.5 12.5 8 9 11.5 12.5' />
      </>
    )}
  </svg>
);
const displayTime = (at: number) => {
  if (!at) return '';
  const diffSec = Math.max(0, Math.floor((Date.now() - at) / 1000));
  if (diffSec < 60) return 'now';
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay < 30) return `${diffDay}d`;
  const date = new Date(at);
  return date.toLocaleDateString([], { month: 'numeric', day: 'numeric' });
};

/** Project inbox for the horizontally split workbench. */
export function Sidebar(props: Props) {
  const { data, request, activeId, projectId, running, onNew, onOpen, onManage, onError } = props;
  const t = useInboxWords();
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const layout = useLayoutContext();
  const shared = React.useContext(ProjectRows);
  const nativeSections = React.useContext(SidebarNativeSections);
  const [gitMap, setGitMap] = useState<Record<string, ProjectGitSummary>>({});
  const fetchedGitRef = useRef<Set<string>>(new Set());

  const refreshGit = useCallback(async (pid: string) => {
    if (!window.swarm?.gitSummary) return;
    try {
      const summary = await window.swarm.gitSummary(pid);
      setGitMap((prev) => ({ ...prev, [pid]: summary }));
    } catch {
      // ignore non-git or transient read errors
    }
  }, []);

  const openInVsCode = useCallback(
    async (pid: string) => {
      if (!window.swarm?.openEditor) return;
      try {
        const res = await window.swarm.openEditor(pid);
        if (!res.ok) Message.warning(res.error || tr('无法打开 VS Code', 'Could not open VS Code'));
      } catch (err) {
        Message.warning(err instanceof Error ? err.message : String(err));
      }
    },
    [zh]
  );
  const [view, setView] = useState<View>('all');
  const [tool, setTool] = useState('');
  const [search, setSearch] = useState('');
  const [selected, select] = useState<Set<string> | null>(null);
  const [dialog, setDialog] = useState<Dialog>();
  const forkRequest = useRef(0);
  const show = (next?: Dialog) => {
    forkRequest.current++;
    setDialog(next);
  };
  useEffect(() => () => { forkRequest.current++; }, [activeId]);
  const [value, setValue] = useState('');
  const [through, setThrough] = useState(0);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const input = useRef<RefInputType>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const positions = useRef(new Map<string, number>());
  const [limits, setLimits] = useState<Record<string, number>>({});
  const [expanded, expand] = useState<Record<string, boolean>>({});
  const [showTools, setShowTools] = useState(false);
  const [hits, setHits] = useState(new Set<string>());
  const [crossHits, setCrossHits] = useState<SearchHistoryHit[]>([]);
  const [crossCursor, setCrossCursor] = useState<string | null>(null);
  const [crossComplete, setCrossComplete] = useState(true);
  const [crossLoading, setCrossLoading] = useState(false);
  const searchGenRef = useRef(0);
  const locateGenRef = useRef(0);

  useEffect(() => {
    const gen = ++searchGenRef.current;
    setHits(new Set());
    setCrossHits([]);
    setCrossCursor(null);
    const needle = search.trim();
    if (!needle) {
      setCrossComplete(true);
      setCrossLoading(false);
      return;
    }
    setCrossComplete(false);
    const timer = setTimeout(() => {
      void window
        .swarm!.search(needle)
        .then((ids) => {
          if (searchGenRef.current === gen) setHits(new Set(ids));
        })
        .catch((e) => {
          if (searchGenRef.current === gen) onError(String(e));
        });
      if (window.swarm?.review) {
        setCrossLoading(true);
        void window.swarm
          .review<SearchHistoryData>('searchHistory', { needle, limit: 50 })
          .then((res) => {
            if (searchGenRef.current !== gen) return;
            setCrossLoading(false);
            if (res.ok === false) {
              onError(res.error);
              setCrossComplete(true);
              return;
            }
            setCrossHits(res.data.items ?? []);
            setCrossCursor(res.data.next ?? null);
            setCrossComplete(Boolean(res.data.complete));
          })
          .catch((e) => {
            if (searchGenRef.current !== gen) return;
            setCrossLoading(false);
            setCrossComplete(true);
            onError(String(e));
          });
      } else {
        setCrossComplete(true);
      }
    }, 230);
    return () => {
      searchGenRef.current += 1;
      clearTimeout(timer);
    };
  }, [search, onError, data.sessions.length]);

  const loadMoreCrossHits = () => {
    const needle = search.trim();
    if (!needle || !crossCursor || crossLoading || !window.swarm?.review) return;
    const gen = searchGenRef.current;
    setCrossLoading(true);
    void window.swarm
      .review<SearchHistoryData>('searchHistory', { needle, cursor: crossCursor, limit: 50 })
      .then((res) => {
        if (searchGenRef.current !== gen) return;
        setCrossLoading(false);
        if (res.ok === false) {
          onError(res.error);
          return;
        }
        setCrossHits((prev) => [...prev, ...(res.data.items ?? [])]);
        setCrossCursor(res.data.next ?? null);
        setCrossComplete(Boolean(res.data.complete));
      })
      .catch((e) => {
        if (searchGenRef.current !== gen) return;
        setCrossLoading(false);
        onError(String(e));
      });
  };

  const handleClickHit = (hit: SearchHistoryHit) => {
    const needle = search.trim();
    if (!needle || !window.swarm?.review) return;
    const gen = ++locateGenRef.current;
    void window.swarm
      .review<LocateHitData>('locateHit', {
        key: hit.key,
        needle,
        bodySha: hit.bodySha,
        hitRange: hit.hitRange,
      })
      .then((res) => {
        if (locateGenRef.current !== gen) return;
        if (res.ok === false) {
          if (res.code === 'HIT_GONE') {
            setCrossHits((prev) =>
              prev.filter(
                (item) =>
                  !(
                    item.key.groupId === hit.key.groupId &&
                    item.key.messageId === hit.key.messageId &&
                    item.key.seq === hit.key.seq
                  )
              )
            );
            onError(t.crossGroupHitGone);
          } else {
            onError(res.error);
          }
          return;
        }
        props.onLocateHit?.(res.data);
      })
      .catch((e) => {
        if (locateGenRef.current === gen) onError(String(e));
      });
  };

  const renderSnippet = (snippet: string) => {
    const needle = search.trim();
    if (!needle) return snippet;
    const idx = snippet.indexOf(needle);
    if (idx < 0) return snippet;
    return (
      <>
        {snippet.slice(0, idx)}
        <mark style={{ background: 'var(--tint)', color: 'var(--accent-blue)', borderRadius: 3, padding: '0 2px' }}>
          {snippet.slice(idx, idx + needle.length)}
        </mark>
        {snippet.slice(idx + needle.length)}
      </>
    );
  };
  const inbox = useMemo(
    () => buildInbox(data, running, view, search, tool, hits),
    [data, running, view, search, tool, hits]
  );
  const { visible, tree, source, filtered } = inbox;
  const unreadSessions = useMemo(
    () => data.sessions.filter((s) => !s.archived && !s.hidden && s.unread).sort((a, b) => timestamp(b) - timestamp(a)),
    [data.sessions]
  );
  const runningSessions = useMemo(
    () =>
      data.sessions
        .filter((s) => !s.archived && !s.hidden && isRunning(s, running))
        .sort((a, b) => timestamp(b) - timestamp(a)),
    [data.sessions, running]
  );

  useEffect(() => {
    if (!window.swarm?.gitSummary) return;
    const activeIds = new Set(data.projects.filter((p) => !p.removed).map((p) => p.id));
    for (const id of activeIds) {
      if (!fetchedGitRef.current.has(id)) {
        fetchedGitRef.current.add(id);
        void refreshGit(id);
      }
    }
  }, [data.projects, refreshGit]);
  const picked = selected ? visible.filter((s) => selected.has(s.id)) : [];
  const scope = JSON.stringify([view, tool, search.trim()]);
  const current = data.sessions.find((s) => s.id === activeId);
  const focus = projectId ?? current?.projectId ?? tree[0]?.project?.id;
  const folderProjects = useMemo(() => {
    const seen = new Set<string>();
    const out: Project[] = [];
    for (const { project: p } of tree) {
      if (p && !seen.has(p.id)) {
        seen.add(p.id);
        out.push(p);
      }
    }
    for (const p of data.projects) {
      if (!p.removed && shared.has(p.path) && !seen.has(p.id)) {
        seen.add(p.id);
        out.push(p);
      }
    }
    return out;
  }, [tree, data.projects, shared]);
  const anySectionOpen = folderProjects.some((p) => {
    const key = JSON.stringify([view, filtered, p.id]);
    const native = shared.get(p.path);
    return native?.expanded ?? expanded[key] ?? (filtered || p.id === focus);
  });
  function toggleAllSections() {
    const target = !anySectionOpen;
    const next: Record<string, boolean> = { ...expanded };
    for (const p of folderProjects) {
      const native = shared.get(p.path);
      if (native && native.expanded !== target) native.toggle();
      next[JSON.stringify([view, filtered, p.id])] = target;
    }
    expand(next);
  }
  const affected = new Set(dialog && 'ids' in dialog ? dialog.ids : []);
  const targets = affected.size ? data.sessions.filter((s) => affected.has(s.id)) : [];
  const forkChanged =
    dialog?.kind === 'fork' &&
    (dialog.session.pagedHistory
      ? !data.sessions.some((s) => s.id === dialog.session.id && s.latestSeq === dialog.session.latestSeq)
      : data.sessions.find((s) => s.id === dialog.session.id)?.messages[through]?.at !== dialog.session.messages[through]?.at);
  const invalid =
    forkChanged ||
    targets.length !== affected.size ||
    targets.some((s) => isRunning(s, running) || (dialog?.kind === 'delete' && s.native));
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el) return;
    el.scrollTop = positions.current.get(scope) ?? 0;
    const saved = positions.current;
    if (saved.size >= 40) saved.delete(saved.keys().next().value ?? '');
    const remember = () => saved.set(scope, el.scrollTop);
    el.addEventListener('scroll', remember);
    return () => el.removeEventListener('scroll', remember);
  }, [scope]);
  function changeView(next: View) {
    select(null);
    setView(next);
  }
  function toggle(id: string) {
    const next = new Set(selected);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    select(next);
  }
  function rename(session: Session) {
    setValue(titleOf(session));
    show({ kind: 'rename', session });
  }
  function open(s: Session, where: 'current' | 'tab' | 'right') {
    onOpen(s.id, where);
    if (layout?.isMobile) layout.setSiderCollapsed(true);
    if (s.unread) void request('updateSessions', { action: 'read', ids: [s.id] }).catch(report);
  }
  function report(error: unknown) {
    onError(error instanceof Error ? error.message : String(error));
  }
  async function perform(work: () => Promise<unknown>) {
    if (pending.current) {
      onError(t.pending);
      return;
    }
    pending.current = true;
    setBusy(true);
    try {
      await work();
      show(undefined);
      select(null);
    } catch (error) {
      report(error);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  const update = (ids: string[], action: Change) => request('updateSessions', { ids, action });
  async function duplicate(id: string, index?: number | { seq: string; role: string }) {
    const created = await request('copySession', index === undefined ? { id } : { id, through: index });
    if (created) onOpen(created, 'tab');
  }
  function confirm() {
    if (!dialog || invalid) return;
    const d = dialog;
    switch (d.kind) {
      case 'project':
        if (value.trim()) void perform(() => request('updateProject', { id: d.project.id, name: value.trim() }));
        break;
      case 'remove':
        void perform(() => request('removeProject', { id: d.project.id }));
        break;
      case 'rename':
        if (value.trim())
          void perform(() => request('updateSessions', { ids: [d.session.id], action: 'rename', title: value.trim() }));
        break;
      case 'fork':
        void perform(() => {
          const message = d.session.messages[through];
          return duplicate(d.session.id, d.session.pagedHistory && message.seq ? { seq: message.seq, role: message.role } : through);
        });
        break;
      default:
        void perform(() => update(d.ids, d.kind));
    }
  }
  useEffect(() => {
    if (!props.active) return;
    function key(e: KeyboardEvent) {
      if (
        e.defaultPrevented ||
        (e.target as HTMLElement)?.closest?.('.xterm') ||
        e.isComposing ||
        e.repeat ||
        dialog ||
        Array.from(document.querySelectorAll('[role="dialog"]')).some((el) => el.getClientRects().length)
      )
        return;
      const mod = e.metaKey || e.ctrlKey;
      const key = e.key.toLowerCase();
      if (e.altKey || e.shiftKey) return;
      if (mod && key === 'k') {
        input.current?.focus();
        input.current?.dom?.select();
      } else if ((e.target as HTMLElement)?.closest?.('input,textarea,[contenteditable=true]')) return;
      else if (key === 'escape' && selected) select(null);
      else if (key === 'f2' && current) rename(current);
      else if (mod && key === 'a' && selected) select(new Set(visible.map((s) => s.id)));
      else return;
      e.preventDefault();
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });
  function changes(rows: Session[]): Action[] {
    const ids = rows.map((s) => s.id);
    const locked = rows.some((s) => isRunning(s, running)) ? t.busy : undefined;
    const native = rows.some((s) => s.native);
    const pinned = rows.every((s) => s.pinned);
    const starred = rows.every((s) => s.favorite);
    const archived = rows.every((s) => s.archived);
    function apply(action: Change) {
      if (action === 'delete' || action === 'hide' || action === 'archive') show({ kind: action, ids });
      else void perform(() => update(ids, action));
    }
    return [
      { label: pinned ? t.unpin : t.pinned, icon: <Pushpin />, run: () => apply(pinned ? 'unpin' : 'pin') },
      {
        label: starred ? t.unfavorite : t.favorite,
        icon: <Star />,
        run: () => apply(starred ? 'unfavorite' : 'favorite'),
      },
      { label: t.read, icon: <Mail />, disabled: !rows.some((s) => s.unread), run: () => apply('read') },
      {
        label: archived ? t.restoreChat : t.archive,
        icon: <Inbox />,
        reason: archived ? undefined : locked,
        run: () => apply(archived ? 'restore' : 'archive'),
      },
      { label: t.hide, icon: <PreviewClose />, reason: locked, run: () => apply('hide') },
      {
        label: t.delete,
        icon: <Delete />,
        danger: true,
        reason: native ? t.nativeLock : locked,
        run: () => apply('delete'),
      },
    ];
  }
  function sessionActions(s: Session): Action[] {
    const lifecycle = changes([s]);
    return [
      { label: t.newChat, icon: <Edit />, hint: '⌘ N', run: () => onNew(s.projectId) },
      { label: t.tab, icon: <Plus />, hint: '⌘ T', run: () => open(s, 'tab') },
      { label: t.right, icon: <Split />, run: () => open(s, 'right') },
      ...(s.kind === 'group'
        ? [
            {
              label: tr('群设置', 'Group settings'),
              icon: <Setting />,
              run: () => onManage('group', s.targetId, s.projectId),
            },
          ]
        : []),
      ...lifecycle.slice(0, 2),
      { label: t.rename, icon: <Edit />, hint: 'F2', run: () => rename(s) },
      { label: t.copy, icon: <Copy />, run: () => void perform(() => duplicate(s.id)) },
      {
        label: t.fork,
        icon: <Branch />,
        disabled: !s.messages.length && !s.latestSeq,
        run: () => {
          const requestId = ++forkRequest.current;
          const isCurrent = () => forkRequest.current === requestId;
          void completeHistory(s, isCurrent).then((messages) => {
            if (!isCurrent()) return;
            setThrough(messages.length - 1);
            show({ kind: 'fork', session: { ...s, messages } });
          }).catch((e) => { if (isCurrent()) report(e); });
        },
      },
      { label: t.multi, icon: <List />, run: () => toggle(s.id) },
      ...lifecycle.slice(2),
    ];
  }
  function projectActions(p: Project): Action[] {
    return [
      { label: t.newChat, icon: <Plus />, run: () => onNew(p.id) },
      { label: t.group, icon: <EveryUser />, run: () => onManage('group', undefined, p.id) },
      { label: t.scan, icon: <Refresh />, run: () => props.onScan(p.id) },
      ...(window.swarm?.openEditor
        ? [
            {
              label: tr('在 VS Code 打开', 'Open in VS Code'),
              icon: <Code />,
              run: (): void => {
                void openInVsCode(p.id);
              },
            },
          ]
        : []),
      {
        label: t.finder,
        icon: <FolderOpen />,
        run: () =>
          void perform(async () => {
            if (!window.swarm) throw new Error(t.offline);
            await window.swarm.finder(p.id);
          }),
      },
      {
        label: p.pinned ? t.unpin : t.pinned,
        icon: <Pushpin />,
        run: () => void perform(() => request('updateProject', { id: p.id, pinned: !p.pinned })),
      },
      {
        label: t.rename,
        icon: <Edit />,
        run: () => {
          setValue(p.name);
          show({ kind: 'project', project: p });
        },
      },
      { label: t.remove, icon: <PreviewClose />, run: () => show({ kind: 'remove', project: p }) },
    ];
  }
  function sessionTitle(s: Session): string {
    return s.kind === 'group' ? data.groups.find((g) => g.id === s.targetId)?.name || titleOf(s) : titleOf(s);
  }
  function sessionRow(s: Session) {
    const agent = source(s);
    const toolLabel = agent ? toolName(agent) : '';
    const last = s.messages.at(-1) ?? s.lastPreview;
    const title = sessionTitle(s);
    const status = isRunning(s, running) ? t.running : s.status === 'failed' ? t.failed : '';
    const origin = s.native ? [t.history, s.native.resume ? t.resume : t.nonResumable].join(' · ') : t.local;
    const preview = [
      toolLabel,
      last?.text
        .trim()
        .slice(0, 120)
        .replace(/\*\*|\x60|^#+\s/g, '')
        .replace(/\s+/g, ' ') || t.newMsg,
    ]
      .filter(Boolean)
      .join(' · ');
    const avatar = <SessionAvatar session={s} data={data} size={20} />;
    const runningNow = isRunning(s, running);
    return (
      <Actions
        key={s.id}
        label={t.more}
        items={() => sessionActions(s)}
        heading={
          <>
            {avatar}
            <b>{title}</b>
          </>
        }
      >
        {selected && <Checkbox aria-label={title} checked={selected.has(s.id)} onChange={() => toggle(s.id)} />}
        <Button
          type='text'
          className={css.chat}
          data-unread={s.unread ? 'true' : undefined}
          draggable
          onDragStart={(e) => {
            e.dataTransfer.setData('text/x-swarm-session', s.id);
            e.dataTransfer.effectAllowed = 'copyMove';
          }}
          aria-pressed={s.id === activeId}
          title={[title, s.workspace, toolLabel, origin, status, preview].filter(Boolean).join('\n')}
          onClick={(e) =>
            selected || ('metaKey' in e && e.metaKey) || ('ctrlKey' in e && e.ctrlKey)
              ? toggle(s.id)
              : open(s, 'current')
          }
        >
          {(runningNow || s.unread || s.kind === 'group') && (
            <span className={css.rowMark} aria-hidden='true'>
              {runningNow ? (
                <span className={css.dotGreen} />
              ) : s.unread ? (
                <span className={css.dotBlue} />
              ) : (
                <EveryUser size={13} />
              )}
            </span>
          )}
          <span className={css.chatTitle}>{title}</span>
          {s.pinned && <Pushpin size={11} title={t.pinned} />}
          {s.favorite && <Star size={11} title={t.favorite} />}
          <small className={css.time}>{displayTime(timestamp(s))}</small>
        </Button>
      </Actions>
    );
  }
  function page(rows: Session[], key: string) {
    const limit = limits[key] ?? PAGE;
    const remaining = rows.length - limit;
    return (
      <>
        {rows.slice(0, limit).map(sessionRow)}
        {remaining > 0 && (
          <Button type='text' className={css.load} onClick={() => setLimits({ ...limits, [key]: limit + LOAD_STEP })}>
            + {tr(`还有 ${remaining} 个`, `${remaining} more`)}
          </Button>
        )}
      </>
    );
  }
  function section({ project: p, groups, sessions }: (typeof tree)[number]) {
    const id = p?.id ?? '';
    const key = JSON.stringify([view, filtered, id]);
    const native = p ? shared.get(p.path) : undefined;
    const isOpen = native?.expanded ?? expanded[key] ?? (filtered || !p || id === focus);
    const git = p ? gitMap[p.id] : undefined;
    function choose() {
      if (native) {
        native.toggle();
        return;
      }
      expand({ ...expanded, [key]: !isOpen });
      if (!isOpen && p) void refreshGit(p.id);
    }
    const folder = (
      <Button type='text' className={css.folder} aria-expanded={isOpen} title={p?.path} onClick={choose}>
        {isOpen ? <FolderOpen size={15} /> : <FolderClose size={15} />}
        <b>{p?.name ?? t.other}</b>
        {p?.pinned && <Pushpin />}
      </Button>
    );
    return (
      <section key={id} className={css.section}>
        {p ? (
          <Actions
            label={t.more}
            items={() => projectActions(p)}
            heading={
              <div>
                <b>{p.name}</b>
                <div style={{ fontSize: 11, color: 'var(--muted)', fontWeight: 400, lineHeight: 1.4 }}>
                  {tr(`${sessions.length} 个会话`, `${sessions.length} sessions`)}
                  {git?.isGitRepo && git.branch ? ` · ↳ ${git.branch}` : ''}
                </div>
              </div>
            }
          >
            {folder}
            <Button
              type='text'
              className={css.plus}
              title={t.newChat}
              aria-label={t.newChat}
              icon={<Plus />}
              onClick={() => onNew(p.id)}
            />
          </Actions>
        ) : (
          folder
        )}
        {isOpen && (
          <>
            {p && git?.isGitRepo && git.totalChanged > 0 && (
              <Popover
                trigger='click'
                position='rt'
                content={
                  <div className={css.gitPopover} data-testid={`git-popover-${p.id}`}>
                    <div className={css.gitPopTitle}>
                      <span className={css.onlineDot} />
                      <span>{git.branch || 'HEAD'}</span>
                    </div>
                    {git.upstream && (
                      <div className={css.gitPopSub}>
                        → {git.upstream}
                        {git.ahead ? ` ↑${git.ahead}` : ''}
                        {git.behind ? ` ↓${git.behind}` : ''}
                      </div>
                    )}
                    <div className={css.gitPopSub}>{p.path}</div>
                    <div className={css.gitPopCounts}>
                      <span className={css.gitChangedNum}>
                        {tr(`${git.totalChanged} 处改动`, `${git.totalChanged} changed`)}
                      </span>
                      <span className={css.gitBreakdown}>
                        {git.staged} staged | {git.unstaged} unstaged | {git.untracked} untracked
                      </span>
                    </div>
                    <div className={css.gitPopActions}>
                      {window.swarm?.openEditor && (
                        <Button
                          size='mini'
                          type='text'
                          icon={<Code size={13} />}
                          onClick={() => void openInVsCode(p.id)}
                        >
                          {tr('在 VS Code 打开', 'Open in VS Code')}
                        </Button>
                      )}
                      <Button
                        size='mini'
                        type='text'
                        icon={<Refresh size={12} />}
                        onClick={() => void refreshGit(p.id)}
                      >
                        {tr('刷新', 'Refresh')}
                      </Button>
                    </div>
                  </div>
                }
              >
                <button type='button' className={css.branchRow} data-testid={`git-branch-row-${p.id}`} title={p.path}>
                  <Branch size={12} />
                  <span className={css.branchName}>{git.branch || 'HEAD'}</span>
                  <span className={css.branchDirty}>
                    <span className={css.branchDirtyDot} />
                    {tr(`${git.totalChanged} 处改动`, `${git.totalChanged}`)}
                  </span>
                </button>
              </Popover>
            )}
            {p && <ProjectShortcuts folder={p.path} />}

            {(() => {
              const groupSessionIds = new Set(sessions.filter((s) => s.kind === 'group').map((s) => s.targetId));
              return groups
                .filter((g) => !groupSessionIds.has(g.id))
                .map((g) => (
                  <div key={g.id} className={css.group}>
                    <Button type='text' title={g.name} onClick={() => props.onGroup(g.id)}>
                      <EveryUser size={18} />
                      <b>{g.name}</b>
                    </Button>
                    <Button
                      type='text'
                      aria-label={t.config}
                      title={t.config}
                      icon={<Setting />}
                      onClick={() => onManage('group', g.id, g.projectId)}
                    />
                  </div>
                ));
            })()}
            {page(sessions, key)}
          </>
        )}
      </section>
    );
  }
  const editing = dialog?.kind === 'rename' || dialog?.kind === 'project';
  const dialogTitle = dialog?.kind === 'project' ? t.rename : dialog ? t[dialog.kind] : '';
  const allSelected = !!visible.length && visible.length === picked.length;
  const titlePrompt = dialog?.kind === 'rename' ? firstPrompt(dialog.session) : undefined;
  return (
    <aside className={css.sidebar} aria-label={t.title}>
      <header className={css.head}>
        <h2>{t.inboxTitle}</h2>
        <ViewMenu
          view={view}
          changeView={changeView}
          tools={() => setShowTools(!showTools)}
          multi={() => select(new Set())}
          refresh={props.onRefresh}
          onBots={() => props.onManage('bots', undefined, props.projectId)}
        />
        <Button
          type='text'
          title={t.newChat}
          aria-label={t.newChat}
          icon={<Plus size={15} />}
          onClick={() => onNew(projectId)}
        />
        {!layout?.isMobile && layout?.setSiderCollapsed && (
          <Button
            type='text'
            title={tr('收起侧栏', 'Collapse sidebar')}
            aria-label={tr('收起侧栏', 'Collapse sidebar')}
            icon={<SidebarCollapseIcon size={16} strokeWidth={2.5} />}
            onClick={() => layout.setSiderCollapsed(true)}
          />
        )}
      </header>
      <div className={css.statusLine}>
        <span className={css.onlineDot} aria-hidden='true' />
        <span>{tr('本机', 'Local')}</span>
      </div>
      <Input
        ref={input}
        className={css.search}
        id='swarm-search'
        placeholder={t.search}
        aria-label={t.search}
        prefix={<Search />}
        allowClear
        value={search}
        onChange={(v) => {
          setSearch(v);
          select(null);
        }}
        onPressEnter={(e) => {
          const first = view === 'recent' ? visible[0] : tree.find((section) => section.sessions.length)?.sessions[0];
          if (!e.nativeEvent.isComposing && first) open(first, 'current');
        }}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            setSearch('');
            input.current?.blur();
          }
        }}
      />
      {(view !== 'all' || showTools) && (
        <div className={css.tabs}>
          {tabs.map((v) => (
            <Button key={v} type='text' aria-pressed={view === v} onClick={() => changeView(v)}>
              {t[v]}
            </Button>
          ))}
        </div>
      )}
      {(filtered || selected || showTools) && (
        <div className={css.filters}>
          <Select size='small' aria-label={t.filter} value={view} onChange={changeView}>
            {views.map((v) => (
              <Select.Option key={v} value={v}>
                {t[v]}
              </Select.Option>
            ))}
          </Select>
          <Select
            size='small'
            aria-label={t.source}
            placeholder={t.any}
            allowClear
            value={tool || undefined}
            onChange={(v) => {
              setTool(v ?? '');
              setShowTools(false);
              select(null);
            }}
          >
            {inbox.sources.map((id) => (
              <Select.Option key={id} value={id}>
                {toolName(id)}
              </Select.Option>
            ))}
          </Select>
        </div>
      )}
      {selected && (
        <div className={css.batch}>
          <Checkbox
            title={allSelected ? t.clearAll : t.selectAll}
            checked={allSelected}
            indeterminate={!!picked.length && !allSelected}
            onChange={() => select(new Set(allSelected ? [] : visible.map((s) => s.id)))}
          >
            {picked.length}
          </Checkbox>
          {picked.length > 0 && <Actions label={t.actions} caption={t.actions} items={() => changes(picked)} />}
          <Button type='text' onClick={() => select(null)}>
            {t.cancel}
          </Button>
        </div>
      )}
      {view === 'all' && !search.trim() && unreadSessions.length > 0 && (
        <div className={css.quickBlock} data-testid='mira-waiting-section'>
          <div className={css.sectionHead}>
            <span>{tr('等你处理', 'Waiting')}</span>
            <span className={css.countBadge}>{unreadSessions.length}</span>
          </div>
          {unreadSessions.slice(0, 5).map((s) => {
            const projName = s.projectId ? data.projects.find((p) => p.id === s.projectId)?.name : undefined;
            return (
              <button
                key={`wait-${s.id}`}
                type='button'
                className={css.quickRow}
                data-active={s.id === activeId}
                title={sessionTitle(s)}
                onClick={() => open(s, 'current')}
              >
                <span className={css.dotBlue} aria-hidden='true' />
                <span className={css.quickText}>
                  <span className={css.quickTitle}>{sessionTitle(s)}</span>
                  {projName && <span className={css.quickMeta}>{projName}</span>}
                </span>
                <span className={css.quickTime}>{displayTime(timestamp(s))}</span>
              </button>
            );
          })}
        </div>
      )}
      {view === 'all' && !search.trim() && runningSessions.length > 0 && (
        <div className={css.quickBlock} data-testid='mira-running-section'>
          <div className={css.sectionHead}>
            <span>{tr('运行中', 'Running')}</span>
          </div>
          {runningSessions.slice(0, 5).map((s) => (
            <button
              key={`run-${s.id}`}
              type='button'
              className={css.quickRow}
              data-active={s.id === activeId}
              title={sessionTitle(s)}
              onClick={() => open(s, 'current')}
            >
              <span className={css.dotGreen} aria-hidden='true' />
              <span className={css.quickTitle}>{sessionTitle(s)}</span>
              <span className={css.quickTime}>{displayTime(timestamp(s))}</span>
            </button>
          ))}
        </div>
      )}
      {!search.trim() && (
        <button
          type='button'
          className={css.recentLink}
          onClick={() => changeView(view === 'recent' ? 'all' : 'recent')}
        >
          <span>{view === 'recent' ? tr('返回工作区', 'Back to workspaces') : tr('最近', 'Recent')}</span>
          <Right size={11} />
        </button>
      )}
      <div className={css.projects}>
        <b>{view === 'all' ? t.projects : t[view]}</b>
        <span className={css.projectsActions}>
          {folderProjects.length > 0 && view !== 'recent' && (
            <Button
              type='text'
              size='mini'
              data-testid='toggle-all-workspaces'
              icon={<ToggleFoldersIcon collapsed={!anySectionOpen} size={13} />}
              aria-label={anySectionOpen ? tr('折叠全部工作区', 'Collapse all workspaces') : tr('展开全部工作区', 'Expand all workspaces')}
              title={anySectionOpen ? tr('折叠全部工作区', 'Collapse all workspaces') : tr('展开全部工作区', 'Expand all workspaces')}
              onClick={toggleAllSections}
            />
          )}
          <Dropdown
            trigger='click'
            droplist={
              <Menu className={css.menu} selectable={false}>
                <Menu.Item key='folder' onClick={props.onAdd}>
                  <span className={css.command}>
                    <FolderOpen size={14} />
                    {tr('选择文件夹', 'Choose folder')}
                  </span>
                </Menu.Item>
                {focus && (
                  <Menu.Item key='scan' onClick={() => props.onScan(focus)}>
                    <span className={css.command}>
                      <Refresh size={14} />
                      {tr('从本机工具导入会话', 'Import sessions from local tools')}
                    </span>
                  </Menu.Item>
                )}
                <Menu.Item key='group' onClick={() => onManage('group', undefined, focus)}>
                  <span className={css.command}>
                    <EveryUser size={14} />
                    {tr('新建协作群聊', 'New collaboration group')}
                  </span>
                </Menu.Item>
              </Menu>
            }
          >
            <Button type='text' size='mini' icon={<Plus size={13} />} aria-label={t.addProject} title={t.addProject} />
          </Dropdown>
        </span>
      </div>
      <div className={css.list} ref={scroll}>
        {view === 'recent' ? page(visible, 'recent') : tree.map(section)}
        {!tree.length && <p className={css.empty}>{filtered ? t.none : t.blank}</p>}
        {data.projects
          .filter((p) => shared.has(p.path) && (view === 'recent' || !tree.some((v) => v.project?.id === p.id)))
          .map((project) => section({ project, sessions: [], groups: [] }))}
        {search.trim() && (crossHits.length > 0 || crossLoading || !crossComplete || Boolean(window.swarm?.review)) && (
          <section className={css.section} data-testid='cross-group-hits'>
            <div className={css.projects} style={{ marginBottom: 4 }}>
              <b>{t.crossGroupHits}</b>
            </div>
            {crossHits.map((hit) => (
              <Button
                key={`${hit.key.groupId}:${hit.key.messageId}:${hit.key.seq}`}
                type='text'
                className={css.chat}
                data-testid='cross-group-hit'
                onClick={() => handleClickHit(hit)}
              >
                <span className={css.summary}>
                  <span className={css.line}>
                    <b>{hit.groupName}</b>
                    <small style={{ color: 'var(--secondary)' }}>· {hit.senderName}</small>
                  </span>
                  <span className={css.preview}>{renderSnippet(hit.snippet)}</span>
                </span>
                <small className={css.time}>{displayTime(hit.createdAtMs)}</small>
              </Button>
            ))}
            {crossLoading && <p className={css.empty}>{t.crossGroupSearching}</p>}
            {!crossLoading && !crossComplete && crossCursor && (
              <Button type='text' className={css.load} data-testid='cross-group-load-more' onClick={loadMoreCrossHits}>
                {t.crossGroupLoadMore}
              </Button>
            )}
            {!crossLoading && !crossComplete && !crossCursor && crossHits.length === 0 && (
              <p className={css.empty}>{t.crossGroupIncomplete}</p>
            )}
            {!crossLoading && crossComplete && crossHits.length === 0 && (
              <p className={css.empty}>{t.crossGroupNone}</p>
            )}
          </section>
        )}
        {nativeSections && <div className={css.nativeSections}>{nativeSections}</div>}
      </div>
      <Modal
        visible={!!dialog}
        title={dialogTitle}
        onCancel={() => {
          if (!busy) show(undefined);
        }}
        onOk={confirm}
        confirmLoading={busy}
        okButtonProps={{
          disabled: (editing && !value.trim()) || !!invalid,
          status: dialog?.kind === 'delete' ? 'danger' : undefined,
        }}
        okText={t.confirm}
        cancelText={t.cancel}
        unmountOnExit
      >
        {editing && (
          <>
            <Input
              autoFocus
              value={value}
              onChange={setValue}
              aria-label={t.rename}
              onPressEnter={(e) => {
                if (!e.nativeEvent.isComposing) confirm();
              }}
            />
            {titlePrompt && (
              <Button type='text' onClick={() => setValue(titlePrompt)}>
                {t.automatic}
              </Button>
            )}
          </>
        )}
        {dialog?.kind === 'remove' && (
          <>
            <b>{dialog.project.name}</b>
            <p>{dialog.project.path}</p>
            {t.removeHint}
          </>
        )}
        {dialog?.kind === 'fork' && (
          <>
            <p>{forkChanged ? t.changed : t.through}</p>
            <Select value={through} onChange={setThrough} showSearch>
              {dialog.session.messages.map((m, i) => (
                <Select.Option key={i} value={i}>
                  {i + 1} · {m.name} · {m.text.slice(0, 100)}
                </Select.Option>
              ))}
            </Select>
          </>
        )}
        {!!affected.size && (
          <>
            <b>
              {t.selected} {affected.size}
            </b>
            <div className={css.targets}>
              {targets.map((s) => (
                <div key={s.id}>{titleOf(s)}</div>
              ))}
            </div>
            {dialog?.kind === 'delete' ? t.deleteHint : dialog?.kind === 'hide' ? t.hideHint : t.archived}
          </>
        )}
      </Modal>
    </aside>
  );
}
