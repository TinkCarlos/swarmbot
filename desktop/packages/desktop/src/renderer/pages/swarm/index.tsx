import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Modal, Message } from '@arco-design/web-react';
import { Collaboration, type ActiveTool, type WorkspaceView } from './native/Integration';
import { WorkspacePanel } from './inbox/WorkspacePanel';
import { Close, EveryUser, FolderOpen, FolderPlus, Plus, Refresh, Setting } from '@icon-park/react';
import { useNavigate, useLocation } from 'react-router-dom';
import { useTranslation } from 'react-i18next';
import { initial, split, openTab, closeTab, layoutKey, restoreLayout, moveTab } from './panes';
import { Manage } from './manage';
import { Sidebar } from './inbox/Sidebar';
import { SessionPane, IconButton, transferDraftAttachments, type LocatedHitTarget } from './SessionPane';
import { useTerminals } from './native/Terminal';
import { ToolMark, SessionAvatar } from './Avatar';
import { useInboxSettings } from './native/Preferences';
import { StartupAgentScanModal, runUnifiedAgentScan, type UnifiedAgentScanSnapshot } from './StartupAgentScanModal';
import { callCollab } from './review/reviewApi';
import {
  TOOLS,
  type LocateHitData,
  type State,
  type Session,
  type Directory,
  type SoloProfile,
  type ScanResult,
  type SendExtras,
  type WorkbenchOnboardingData,
} from './types';
import { useWords } from './words';
import css from './Workbench.module.css';
import ui from './InboxShell.module.css';

// Both maps live across route changes but never leave this renderer.
const drafts = new Map<string, string>();
const sending = new Map<
  string,
  { text: string; intentId: string; profile?: SoloProfile; extras?: SendExtras }
>();
const closed: string[] = [];
const remember = (ids: string[]) => {
  closed.push(...ids.filter(Boolean));
  if (closed.length > 50) closed.splice(0, closed.length - 50);
};
const init: State = { bots: [], groups: [], sessions: [], projects: [] };
type Mode = 'bots' | 'group';

export default function CollaborationProvider({ children }: React.PropsWithChildren) {
  const { pathname } = useLocation();
  const active = pathname === '/workbench';
  function showTools() {
    if (!active) void navigate('/workbench');
  }
  useInboxSettings();
  const t = useWords(),
    navigate = useNavigate();
  const zh = useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const [data, update] = useState<State>(init);
  const [ready, setReady] = useState(false);
  const [installed, setInstalled] = useState<string[]>([]);
  const [layout, setLayout] = useState(initial);
  const [workspaceView, setWorkspaceView] = useState<WorkspaceView>();
  const [quotaOpen, showQuota] = useState(false);
  const [activeTool, setActiveTool] = useState<ActiveTool>();
  const [expanded, expand] = useState('');
  const [error, report] = useState('');
  const [modal, manage] = useState<{ mode: Mode; groupId?: string; projectId?: string; botId?: string }>();
  const [panel, present] = useState<'' | 'projects' | 'teams'>('');
  const [scan, setScan] = useState<{ name: string; results?: ScanResult[]; error?: string }>();
  const [pending, setPending] = useState(new Set<string>());
  const running = useTerminals();
  const starting = useRef(new Set<string>()),
    initialized = useRef(false);
  const seq = useRef(0),
    applied = useRef(0);
  const scanSeq = useRef(0);
  const [details, setDetails] = useState<Record<string, Session>>({});
  const [locatedHit, setLocatedHit] = useState<LocatedHitTarget | null>(null);
  const preserveUnreadRef = useRef<Set<string>>(new Set());
  const loading = useRef(new Set<string>());
  const autoScanCheckedRef = useRef(false);
  const scanRunIdRef = useRef(0);
  const [agentScanVisible, setAgentScanVisible] = useState(false);
  const [agentScanSnapshot, setAgentScanSnapshot] = useState<UnifiedAgentScanSnapshot>({
    scanning: false,
    swarmDone: false,
    nativeDone: false,
    swarmTools: [],
    nativeAgents: [],
    nativeProbedCount: 0,
    nativeTotalToProbe: 0,
  });
  const request = useCallback(async (op: string, body: Record<string, unknown>) => {
    const token = ++seq.current;
    const requestBody = op === 'snapshot' && initialized.current ? { ...body, includeDetails: true } : body;
    let result = await window.swarm!.request(op, requestBody);
    if (result.ok === false) throw new Error(result.error);
    if (result.partial || result.accepted) {
      if (result.partial && token >= applied.current && !initialized.current) {
        update(result.data);
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      }
      const accepted = result.accepted;
      try {
        result = await window.swarm!.request('snapshot', { includeDetails: true });
        if (result.ok === false || result.partial) throw new Error(result.ok === false ? result.error : 'Incomplete snapshot');
      } catch (e) {
        if (!accepted) throw e;
        report(String(e));
        return;
      }
    }
    if (token >= applied.current) {
      applied.current = token;
      const next = result.data;
      for (const session of next.sessions) {
        const item = sending.get(session.id);
        if (!item) continue;
        if (session.lastIntent === item.intentId) {
          if (drafts.get(session.id) === item.text) {
            drafts.delete(session.id);
            transferDraftAttachments(session.id);
          }
          sending.delete(session.id);
        } else if (op === 'snapshot' && !starting.current.has(session.id)) sending.delete(session.id);
      }
      const visible = new Set(next.sessions.filter((s) => !s.archived).map((s) => s.id));
      update(next);
      if (!initialized.current) {
        initialized.current = true;
        setLayout(restoreLayout(visible, localStorage.getItem(layoutKey)));
        setReady(true);
      } else if (
        op === 'removeProject' ||
        (op === 'updateSessions' && ['archive', 'hide', 'delete'].includes(String(body.action)))
      ) {
        setLayout((l) => restoreLayout(visible, JSON.stringify(l)));
      }
      if (op === 'removeProject' || (op === 'updateSessions' && ['hide', 'delete'].includes(String(body.action)))) {
        setDetails({});
        for (const id of drafts.keys()) if (!next.sessions.some((s) => s.id === id)) drafts.delete(id);
      }
    }
    return result.createdId;
  }, []);
  const reload = useCallback(() => {
    report('');
    void window
      .swarm!.tools()
      .then(setInstalled)
      .catch((e) => report(String(e)));
    void request('snapshot', {}).catch((e) => report(String(e)));
  }, [request]);
  useEffect(() => {
    const remove = window.swarm!.listen((status) => {
      if (status === 'offline') {
        report(t.offline);
        return;
      }
      void request('snapshot', {}).catch((e) => report(String(e)));
    });
    reload();
    return remove;
  }, [reload, request, t.offline]);
  const triggerAgentScan = useCallback(
    (openModal = true) => {
      const runId = ++scanRunIdRef.current;
      if (openModal) setAgentScanVisible(true);
      setAgentScanSnapshot((prev) => ({
        ...prev,
        scanning: true,
        swarmDone: false,
        nativeDone: false,
        swarmError: undefined,
        nativeError: undefined,
        nativeProbedCount: 0,
        nativeTotalToProbe: 0,
      }));
      void runUnifiedAgentScan({
        installedTools: installed,
        onUpdate: (patch) => {
          if (scanRunIdRef.current !== runId) return;
          setAgentScanSnapshot((prev) => ({ ...prev, ...patch }));
        },
        onSwarmComplete: () => {
          if (scanRunIdRef.current === runId) reload();
        },
      });
    },
    [installed, reload]
  );
  useEffect(() => {
    if (!ready || autoScanCheckedRef.current || !window.swarm?.collab) return;
    autoScanCheckedRef.current = true;
    void callCollab<WorkbenchOnboardingData>('workbenchOnboarding', { action: 'status' })
      .then((res) => {
        if (res.ok && res.data.onboarding.firstRunPending && !res.data.onboarding.dismissed) {
          triggerAgentScan(true);
        }
      })
      .catch((err) => {
        console.warn('[SwarmBot] onboarding status check failed:', err);
      });
  }, [ready, triggerAgentScan]);
  const closeAgentScanModal = useCallback(() => {
    setAgentScanVisible(false);
    if (window.swarm?.collab) {
      void callCollab<WorkbenchOnboardingData>('workbenchOnboarding', {
        action: 'dismiss',
        dismissed: true,
      }).catch((err) => {
        console.warn('[SwarmBot] onboarding dismiss failed:', err);
      });
    }
  }, []);
  useEffect(() => {
    if (ready) localStorage.setItem(layoutKey, JSON.stringify(layout));
  }, [ready, layout]);
  useEffect(() => {
    if (expanded && !layout.panes.some((p) => p.key === expanded)) expand('');
  }, [layout, expanded]);
  const projectList = data.projects.filter((p) => !p.removed);
  const pane = layout.panes.find((p) => p.key === layout.focus) || layout.panes[0];
  const focused = data.sessions.find((s) => s.id === pane.current);
  const pid = active ? (focused ? focused.projectId : pane.projectId) : undefined;
  const activeProject = projectList.find((p) => p.id === pid);
  const ids = new Set(layout.panes.map((p) => p.current));
  useEffect(() => {
    if (!ready || !active) return;
    for (const s of data.sessions) {
      if (!ids.has(s.id)) continue;
      if (
        s.id === layout.panes.find((p) => p.key === layout.focus)?.current &&
        s.unread &&
        document.hasFocus() &&
        !preserveUnreadRef.current.has(s.id)
      ) {
        void request('updateSessions', { ids: [s.id], action: 'read' }).catch((e) => report(String(e)));
      }
      if (!s.native || details[s.id]?.native?.updatedAt === s.native.updatedAt || loading.current.has(s.id)) continue;
      loading.current.add(s.id);
      void window
        .swarm!.request('readHistory', { id: s.id })
        .then((r) => {
          if (r.ok === false) throw new Error(r.error);
          const loaded = r.data.sessions.find((v) => v.id === s.id);
          if (loaded) setDetails((prev) => ({ ...prev, [s.id]: loaded }));
        })
        .catch((e) => report(String(e)))
        .finally(() => loading.current.delete(s.id));
    }
  }, [ready, data, layout, details, request, active]);
  const visibleData = {
    ...data,
    sessions: data.sessions.map((s) =>
      s.native && details[s.id]?.native?.updatedAt === s.native.updatedAt
        ? { ...s, messages: details[s.id].messages }
        : s
    ),
  };
  function select(id: string, key = layout.focus, where: 'current' | 'tab' | 'right' = 'tab') {
    expand('');
    setLayout((prev) => {
      if (where === 'right') {
        const next = crypto.randomUUID();
        return moveTab(split(prev, key, next), next, id);
      }
      const opened = openTab(prev, key, id);
      if (where !== 'current' || opened.focus !== key || prev.panes.some((p) => p.tabs.includes(id))) return opened;
      const prior = prev.panes.find((p) => p.key === key)?.current;
      return prior ? closeTab(opened, key, prior) : opened;
    });
    showTools();
  }
  function newChat(projectId?: string, key = layout.focus) {
    select('', key);
    setLayout((l) => ({ ...l, panes: l.panes.map((p) => (p.key === key ? { ...p, projectId } : p)) }));
  }
  function addPane(key = layout.focus) {
    const next = crypto.randomUUID();
    expand('');
    setLayout((l) => split(l, key, next));
    newChat(activeProject?.id, next);
  }
  const start = async (kind: Session['kind'], id: string, key = layout.focus, dir?: Directory, projectId?: string) => {
    if (starting.current.has(key)) return;
    showTools();
    starting.current.add(key);
    try {
      report('');
      const created = await request('createSession', {
        kind,
        targetId: id,
        ...(projectId ? { projectId } : dir ? { directory: dir.ref } : {}),
      });
      if (created) setLayout((l) => ({ ...openTab(l, key, created), focus: l.focus }));
    } catch (e) {
      report(String(e));
    } finally {
      starting.current.delete(key);
    }
  };
  const startAndSend = async (
    profile: SoloProfile,
    text: string,
    key = layout.focus,
    dir?: Directory,
    projectId?: string,
    extras?: SendExtras
  ) => {
    if (starting.current.has(key) || !text.trim()) return false;
    showTools();
    starting.current.add(key);
    try {
      report('');
      const created = await request('createSession', {
        kind: 'solo',
        targetId: profile.agent,
        profile,
        ...(projectId ? { projectId } : dir ? { directory: dir.ref } : {}),
      });
      if (!created) return false;
      setLayout((l) => ({ ...openTab(l, key, created), focus: key }));
      const stub: Session = {
        id: created,
        title: text.trim().slice(0, 48),
        kind: 'solo',
        targetId: profile.agent,
        workspace: dir?.label || projectList.find((p) => p.id === projectId)?.path || '',
        projectId,
        soloProfile: profile,
        status: 'idle',
        messages: [],
      };
      drafts.set(created, text);
      transferDraftAttachments(created, extras?.attachments);
      return await send(stub, text, profile, extras);
    } catch (e) {
      report(String(e));
      return false;
    } finally {
      starting.current.delete(key);
    }
  };
  const send = async (s: Session, text: string, profile?: SoloProfile, extras?: SendExtras) => {
    if (starting.current.has(s.id) || s.native) return false;
    const prev = sending.get(s.id);
    if (
      prev &&
      (prev.text !== text ||
        JSON.stringify(prev.profile) !== JSON.stringify(profile) ||
        JSON.stringify(prev.extras) !== JSON.stringify(extras))
    ) {
      report(t.offline);
      return false;
    }
    const item =
      prev || {
        text,
        intentId: crypto.randomUUID(),
        ...(profile ? { profile } : {}),
        ...(extras ? { extras } : {}),
      };
    sending.set(s.id, item);
    starting.current.add(s.id);
    setPending((set) => new Set(set).add(s.id));
    try {
      report('');
      await request('send', {
        id: s.id,
        text: item.text,
        intentId: item.intentId,
        ...(item.profile ? { profile: item.profile } : {}),
        ...(item.extras?.supplementBotId ? { supplementBotId: item.extras.supplementBotId } : {}),
        ...(item.extras?.publishMode ? { publishMode: item.extras.publishMode } : {}),
        ...(item.extras?.attachments?.length ? { attachments: item.extras.attachments } : {}),
        ...(item.extras?.taskPlan ? { taskPlan: item.extras.taskPlan } : {}),
        ...(item.extras?.workspacePaths?.length ? { workspacePaths: item.extras.workspacePaths } : {}),
      });
      sending.delete(s.id);
      return true;
    } catch (e) {
      const msg = String(e);
      // Rejecting a retry says nothing about the original submission.
      if (!prev && !msg.includes('未自动重发') && !msg.includes('invoking remote method')) sending.delete(s.id);
      report(msg);
      return false;
    } finally {
      starting.current.delete(s.id);
      setPending((set) => {
        const next = new Set(set);
        next.delete(s.id);
        return next;
      });
    }
  };
  const continueNative = async (source: Session, text: string, profile: SoloProfile, key: string, extras?: SendExtras) => {
    if (starting.current.has(source.id) || !source.native) return false;
    starting.current.add(source.id);
    setPending((set) => new Set(set).add(source.id));
    try {
      report('');
      const created = await request('copySession', { id: source.id, targetAgent: profile.agent });
      if (!created) return false;
      drafts.delete(source.id);
      drafts.set(created, text);
      transferDraftAttachments(created, extras?.attachments);
      select(created, key, 'current');
      return await send(
        {
          ...source,
          id: created,
          targetId: profile.agent,
          native: undefined,
          soloProfile: profile,
          status: 'idle',
        },
        text,
        profile,
        extras
      );
    } catch (e) {
      report(String(e));
      return false;
    } finally {
      starting.current.delete(source.id);
      setPending((set) => {
        const next = new Set(set);
        next.delete(source.id);
        return next;
      });
    }
  };
  function entry(mode: Mode, groupId?: string, projectId?: string, botId?: string) {
    present('');
    const project = groupId ? data.groups.find((g) => g.id === groupId)?.projectId : projectId;
    manage({ mode, groupId, projectId: project, botId });
  }
  const enterGroup = (id: string) => {
    present('');
    const s = data.sessions.find((session) => session.kind === 'group' && session.targetId === id && !session.archived);
    if (s) select(s.id);
    else void start('group', id, layout.focus, undefined, data.groups.find((g) => g.id === id)?.projectId);
  };
  const handleLocateHit = useCallback(
    (located: LocateHitData) => {
      const target: LocatedHitTarget = {
        groupId: located.group.id,
        turnId: located.selectedTurn.turn.id,
        messageId: located.anchor.id,
        seq: located.anchor.seq,
        runId: located.anchor.runId ?? undefined,
        text: located.anchor.contentMd,
        contextMessages: [...located.beforeContext, located.anchor, ...located.afterContext].map((m) => ({
          seq: m.seq,
          turnId: m.turnId,
          senderName: m.senderName,
          senderType: m.senderType,
          contentMd: m.contentMd,
          runId: m.runId,
        })),
        nonce: crypto.randomUUID(),
      };
      setLocatedHit(target);
      const existing = data.sessions.find(
        (session) => session.kind === 'group' && session.targetId === located.group.id && !session.archived
      );
      if (existing) {
        if (existing.unread) preserveUnreadRef.current.add(existing.id);
        select(existing.id, layout.focus, 'current');
      } else {
        void start(
          'group',
          located.group.id,
          layout.focus,
          undefined,
          data.groups.find((g) => g.id === located.group.id)?.projectId
        );
      }
    },
    [data.groups, data.sessions, layout.focus]
  );
  const recover = () => {
    while (closed.length) {
      const id = closed.pop()!;
      if (data.sessions.some((s) => s.id === id && !s.archived)) {
        select(id);
        return;
      }
    }
    report(tr('没有可以恢复的标签页', 'No recently closed tabs'));
  };
  useEffect(() => {
    if (!active && error) {
      Message.error(error);
      report('');
    }
  }, [active, error]);
  useEffect(() => {
    if (!active) return;
    const key = (e: KeyboardEvent) => {
      if (
        !modal &&
        !panel &&
        !e.isComposing &&
        !e.defaultPrevented &&
        e.ctrlKey &&
        !e.metaKey &&
        e.key === 'Tab' &&
        !(e.target as HTMLElement)?.closest?.('.xterm, [role="dialog"]')
      ) {
        e.preventDefault();
        const step = e.shiftKey ? -1 : 1;
        select(pane.tabs[(pane.tabs.indexOf(pane.current) + step + pane.tabs.length) % pane.tabs.length], pane.key);
        return;
      }
      if (
        (!e.metaKey && !(e.ctrlKey && e.key.toLowerCase() === 'n')) ||
        !ready ||
        e.altKey ||
        modal ||
        panel ||
        e.isComposing ||
        e.defaultPrevented ||
        (e.target as HTMLElement)?.closest?.('.xterm, [role="dialog"]')
      )
        return;
      if (e.key.toLowerCase() === 'n' && !e.shiftKey) {
        e.preventDefault();
        newChat(activeProject?.id);
      } else if (e.shiftKey && e.key.toLowerCase() === 't') {
        e.preventDefault();
        recover();
      } else if (e.key === 't') {
        e.preventDefault();
        newChat(activeProject?.id);
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });
  async function sync(id: string, label?: string) {
    const token = ++scanSeq.current;
    const name = label || projectList.find((p) => p.id === id)?.name || '';
    setScan({ name });
    try {
      const results = await window.swarm!.scan(id);
      if (scanSeq.current === token) setScan({ name, results });
      setDetails({});
      await request('snapshot', {});
    } catch (e) {
      if (scanSeq.current === token) setScan({ name, error: String(e) });
      else report(name + ' · ' + String(e));
    }
  }
  async function add() {
    try {
      const dir = await window.swarm!.choose();
      if (!dir) return;
      const id = await request('addProject', { directory: dir.ref });
      if (id) {
        present('');
        newChat(id);
        await sync(id, dir.label.split('/').pop());
      }
    } catch (e) {
      report(String(e));
    }
  }
  const fork = (id: string, index: number, key: string, message?: Session['messages'][number]) => {
    const through = message?.seq ? { seq: message.seq, role: message.role } : index;
    void request('copySession', { id, through })
      .then((created) => {
        if (created) select(created, key);
      })
      .catch((e) => report(String(e)));
  };
  const sidebar = (
    <Sidebar
      data={visibleData}
      request={request}
      activeId={active ? pane.current : ''}
      projectId={activeProject?.id}
      running={running}
      onNew={(id) => newChat(id)}
      onManage={entry}
      onOpen={(id, where) => select(id, layout.focus, where)}
      onAdd={() => void add()}
      onScan={(id) => void sync(id)}
      onError={report}
      onGroup={enterGroup}
      onBot={(id) => void start('bot', id, layout.focus, undefined, activeProject?.id)}
      onLocateHit={handleLocateHit}
      active={active}
      onRefresh={reload}
    />
  );
  const stage = (
    <main className={css.app + ' ' + ui.app}>
      <section className={ui.stage}>
        {error && (
          <div role='alert' className={ui.error}>
            <span className={ui.push}>{error}</span>
            <IconButton title={t.reload} onClick={reload}>
              <Refresh />
            </IconButton>
            <IconButton title={tr('关闭', 'Close')} onClick={() => report('')}>
              <Close />
            </IconButton>
          </div>
        )}
        <div
          className={css.columns}
          data-grid={expanded ? '1' : layout.panes.length >= 5 ? '3x2' : layout.panes.length === 4 ? '2x2' : 'row'}
        >
          {layout.panes.map((p) => {
            const session = data.sessions.find((s) => s.id === p.current);
            const project = projectList.find((q) => q.id === (session ? session.projectId : p.projectId));
            const move = (id: string, before?: string) => {
              if (data.sessions.some((s) => s.id === id && !s.archived))
                setLayout((l) => moveTab(l, p.key, id, before));
            };
            return (
              <div
                key={p.key}
                className={css.slot}
                hidden={!!expanded && expanded !== p.key}
                onMouseDown={() => setLayout((l) => (l.focus === p.key ? l : { ...l, focus: p.key }))}
                onFocus={() => setLayout((l) => (l.focus === p.key ? l : { ...l, focus: p.key }))}
                onDragOver={(e) => {
                  if (e.dataTransfer.types.includes('text/x-swarm-session')) e.preventDefault();
                }}
                onDrop={(e) => {
                  const id = e.dataTransfer.getData('text/x-swarm-session');
                  if (id) {
                    e.preventDefault();
                    move(id);
                  }
                }}
              >
                <SessionPane
                  data={visibleData}
                  pane={p}
                  project={project}
                  installed={installed}
                  request={request}
                  current={p.key === layout.focus}
                  onActiveTool={active && p.key === layout.focus ? setActiveTool : undefined}
                  select={(id) => (id ? select(id, p.key) : newChat(project?.id, p.key))}
                  close={(id) => {
                    remember(id === undefined ? p.tabs : [id]);
                    expand('');
                    setLayout((l) => closeTab(l, p.key, id));
                  }}
                  split={() => addPane(p.key)}
                  expand={() => expand(expanded ? '' : p.key)}
                  solo={expanded === p.key}
                  canExpand={layout.panes.length > 1}
                  start={(kind, id, dir) => void start(kind, id, p.key, dir, project?.id)}
                  startAndSend={(profile, text, dir, extras) => startAndSend(profile, text, p.key, dir, project?.id, extras)}
                  manage={(mode, id, botId) => entry(mode, id, project?.id, botId)}
                  loading={!ready}
                  refresh={reload}
                  error={report}
                  drafts={drafts}
                  send={send}
                  onContinueNative={(s, text, profile, extras) => continueNative(s, text, profile, p.key, extras)}
                  pending={pending}
                  onFork={(id, n, m) => fork(id, n, p.key, m)}
                  onMove={move}
                  onRecover={recover}
                  onCloseOthers={() => {
                    remember(p.tabs.filter((id) => id !== p.current));
                    setLayout((l) => ({
                      ...l,
                      panes: l.panes.map((x) => (x.key === p.key ? { ...x, tabs: [x.current] } : x)),
                    }));
                  }}
                  onSyncProject={(projectId) => void sync(projectId)}
                  locatedHit={locatedHit}
                  terminalActive={running.has(p.current)}
                />
              </div>
            );
          })}
        </div>
      </section>
    </main>
  );
  const unreadCount = data.sessions.filter((s) => !s.archived && !s.hidden && s.unread).length;
  const runningCount = data.sessions.filter(
    (s) => !s.archived && !s.hidden && (running.has(s.id) || s.status === 'running' || s.status === 'stopping')
  ).length;
  return (
    <Collaboration.Provider
      value={{
        stage,
        openWorkspace: setWorkspaceView,
        quotaOpen,
        showQuota,
        activeTool: active ? activeTool : undefined,
        sidebar,
        active,
        ready,
        installed,
        projects: projectList,
        hasHistory: !!(data.sessions.length || data.groups.length || data.bots.length || projectList.length),
        unreadCount,
        runningCount,
        botCount: data.bots.filter((b) => b.enabled).length,
        rescanAgents: () => triggerAgentScan(true),
        showTools,
        newTool: (projectId) => newChat(projectId),
        openBot: (botId) => entry('bots', undefined, activeProject?.id, botId),
        renderBotsPage: () => (
          <Manage
            inline
            mode='bots'
            projectId={activeProject?.id}
            data={data}
            request={request}
            onRefresh={reload}
            onClose={() => {}}
            onStart={(kind, id) => {
              void start(kind, id, layout.focus, undefined, activeProject?.id);
              void navigate('/workbench');
            }}
          />
        ),
        newGroup: () => entry('group', undefined, activeProject?.id),
        groups: () => (data.groups.length > 0 ? present('teams') : entry('group', undefined, activeProject?.id)),
        workspaces: () => present('projects'),
        startTool: (agent, projectId) => void start('solo', agent, layout.focus, undefined, projectId),
      }}
    >
      {children}
      {workspaceView && (
        <WorkspacePanel
          key={[
            workspaceView,
            pathname,
            pane.key,
            pane.current,
            activeProject?.identity,
            focused?.workspaceIdentity,
          ].join(':')}
          view={workspaceView}
          session={active ? visibleData.sessions.find((s) => s.id === pane.current) : undefined}
          project={activeProject}
          data={data}
          onClose={() => setWorkspaceView(undefined)}
          onProjects={() => {
            setWorkspaceView(undefined);
            present('projects');
          }}
        />
      )}
      {modal && (
        <Manage
          {...modal}
          initialBotId={modal.botId}
          data={data}
          request={request}
          onRefresh={reload}
          onClose={() => manage(undefined)}
          onStart={(kind, id) => {
            manage(undefined);
            void start(kind, id, layout.focus, undefined, modal.projectId);
          }}
        />
      )}
      <StartupAgentScanModal
        visible={agentScanVisible}
        snapshot={agentScanSnapshot}
        onRescan={() => triggerAgentScan(true)}
        onClose={closeAgentScanModal}
        onStartTool={(agent) => void start('solo', agent, layout.focus, undefined, activeProject?.id)}
        onOpenNativeRepair={(agentId) => void navigate(`/settings/agent/${agentId}/repair`)}
        onOpenNativeChat={() => void navigate('/guid')}
      />
      {panel === 'projects' && (
        <Modal
          visible
          focusLock
          className={ui.projectDialog}
          title={
            <span className={ui.title}>
              <FolderOpen />
              {tr('工作区', 'Projects')}
            </span>
          }
          footer={
            <Button type='primary' size='small' icon={<FolderPlus />} onClick={() => void add()}>
              {tr('添加文件夹', 'Add folder')}
            </Button>
          }
          onCancel={() => present('')}
          style={{ width: 490, maxWidth: 'calc(100vw - 32px)' }}
        >
          <div className={ui.stack}>
            <div className={projectList.length ? ui.help : ui.projectEmpty}>
              {!projectList.length && <strong>{tr('还没有项目', 'No projects yet')}</strong>}
              <span>
                {tr(
                  '添加一个本地文件夹后，会在左侧项目下归集该目录的工具会话。',
                  'Add a local folder to see its tool conversations under Projects in the sidebar.'
                )}
              </span>
            </div>
            {projectList.length > 0 && (
              <div className={ui.card}>
                {projectList.map((p) => (
                  <div className={ui.scanRow} key={p.id}>
                    <FolderOpen />
                    <div>
                      <strong>{p.name}</strong>
                      <small className={ui.cut} title={p.path}>
                        {p.path}
                      </small>
                    </div>
                    <IconButton title={t.reload} onClick={() => void sync(p.id)}>
                      <Refresh />
                    </IconButton>
                    <Button
                      size='small'
                      onClick={() => {
                        present('');
                        newChat(p.id);
                      }}
                    >
                      {t.newChat}
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </Modal>
      )}
      {panel === 'teams' && (
        <Modal
          visible
          focusLock
          className={ui.projectDialog}
          title={
            <span className={ui.title}>
              <EveryUser fill='currentColor' />
              {t.groups}
            </span>
          }
          footer={
            <div className={ui.actions}>
              <Button size='small' onClick={() => present('')}>
                {tr('关闭', 'Close')}
              </Button>
              <Button
                type='primary'
                size='small'
                icon={<Plus fill='currentColor' />}
                onClick={() => entry('group', undefined, activeProject?.id)}
              >
                {t.group}
              </Button>
            </div>
          }
          onCancel={() => present('')}
          style={{ width: 540, maxWidth: 'calc(100vw - 32px)' }}
        >
          <div className={ui.stack}>
            <div className={data.groups.length ? ui.help : ui.projectEmpty}>
              {!data.groups.length && <strong>{tr('还没有群聊', 'No groups yet')}</strong>}
              <span>
                {tr(
                  '创建一个群聊并邀请 Bot 成员，群里每个成员都能看到消息，按职责在同一工作区协作。',
                  'Create a group of bots. Every member sees each message and collaborates in one workspace.'
                )}
              </span>
            </div>
            {data.groups.length > 0 && (
              <div className={ui.card}>
                {data.groups.map((g) => (
                  <div className={ui.scanRow} key={g.id}>
                    <SessionAvatar session={{ kind: 'group', targetId: g.id } as Session} data={data} />
                    <div>
                      <strong>{g.name}</strong>
                      <small>{projectList.find((p) => p.id === g.projectId)?.name || t.private}</small>
                    </div>
                    <IconButton title={t.config} onClick={() => entry('group', g.id, g.projectId)}>
                      <Setting />
                    </IconButton>
                    <Button size='small' type='primary' onClick={() => enterGroup(g.id)}>
                      {t.startGroup}
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </Modal>
      )}
      {scan && (
        <Modal
          visible
          title={tr('项目会话', 'Project sessions') + ' · ' + scan.name}
          footer={null}
          onCancel={() => {
            scanSeq.current++;
            setScan(undefined);
          }}
          style={{ width: 528, maxWidth: '94vw' }}
        >
          <div className={ui.stack}>
            <div>
              {scan.error ||
                (scan.results
                  ? tr('本次匹配的原生会话', 'Matching native sessions')
                  : tr('正在扫描本机工具…', 'Scanning local tools…'))}
            </div>
            <div className={ui.card}>
              {(scan.results || installed.map((agent) => ({ agent, count: 0, note: '' }))).map((s) => (
                <div key={s.agent} className={ui.scanRow}>
                  <ToolMark id={s.agent} size={19} />
                  <div>
                    {TOOLS[s.agent as keyof typeof TOOLS]}
                    {s.note && <small>{s.note}</small>}
                  </div>
                  <span className={ui.value}>{scan.results ? s.count : '…'}</span>
                </div>
              ))}
            </div>
            <div className={ui.actions}>
              <Button
                type='primary'
                onClick={() => {
                  scanSeq.current++;
                  setScan(undefined);
                }}
              >
                {scan.results || scan.error ? tr('完成', 'Done') : tr('后台继续', 'Continue in background')}
              </Button>
            </div>
          </div>
        </Modal>
      )}
    </Collaboration.Provider>
  );
}
