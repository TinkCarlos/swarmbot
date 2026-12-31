import React, { useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { Button, Popconfirm } from '@arco-design/web-react';
import { Terminal as XTerm } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { useTranslation } from 'react-i18next';
import { TOOLS, type PiDialogName } from '../types';
import { ToolMark } from '../Avatar';
import css from './Terminal.module.css';

type Instance = {
  slotKey: string;
  sessionId: string;
  tabId?: string;
  host: HTMLDivElement;
  fit: FitAddon;
  term: XTerm;
  key: string;
  nonce: string;
  initial: string;
  piDialog?: PiDialogName;
  ready: boolean;
  firstOutput?: number;
  timer?: ReturnType<typeof setTimeout>;
  queued: string;
  writing: boolean;
  closed?: string;
  tabClosed?: boolean;
};

type BufferedFrame = { data: Uint8Array | null; reason?: string };

const instances = new Map<string, Instance>();
const byBridgeKey = new Map<string, Instance>();
const earlyFrames = new Map<string, BufferedFrame[]>();
const watchers = new Set<() => void>();
let activeSessions = new Set<string>();
let activeSlots = new Set<string>();
let globalOff: (() => void) | null = null;

export const terminalSlotKey = (id: string, tabId?: string) => (tabId ? `${id}:${tabId}` : id);

function notify() {
  const sessions = new Set<string>();
  const slots = new Set<string>();
  for (const [slotKey, inst] of instances.entries()) {
    if (inst.closed === undefined) {
      if (!inst.piDialog) sessions.add(inst.sessionId);
      slots.add(slotKey);
    }
  }
  activeSessions = sessions;
  activeSlots = slots;
  watchers.forEach((fn) => fn());
}

const subscribe = (fn: () => void) => {
  watchers.add(fn);
  return () => {
    watchers.delete(fn);
  };
};

export const useTerminals = () => useSyncExternalStore(subscribe, () => activeSessions);
export const useTerminalSlots = () => useSyncExternalStore(subscribe, () => activeSlots);

export function markTerminalTabClosed(slotKey: string) {
  const item = instances.get(slotKey);
  if (!item) return;
  item.tabClosed = true;
  if (item.closed !== undefined) {
    dispose(slotKey);
  }
}

export function closeAndDisposeTerminalSlot(slotKey: string) {
  const item = instances.get(slotKey);
  if (item?.key && item.closed === undefined) {
    window.swarm?.nativeEnd(item.sessionId, item.key);
  }
  dispose(slotKey);
}

export function resetTerminalInstances() {
  for (const key of instances.keys()) dispose(key);
}

function deliverFrame(item: Instance, chunk: Uint8Array | null, reason?: string) {
  if (instances.get(item.slotKey) !== item) return;
  if (chunk === null) {
    if (item.tabClosed) {
      dispose(item.slotKey);
      return;
    }
    clearTimeout(item.timer);
    item.closed = reason || item.closed || '';
    if (item.key) byBridgeKey.delete(item.key);
    notify();
    return;
  }
  item.term.write(new Uint8Array(chunk), () => {
    // Wait through the CLI's screen setup and initial input flush.
    if (!item.ready && !item.piDialog) {
      item.firstOutput ??= performance.now();
      clearTimeout(item.timer);
      const flush = () => {
        if (instances.get(item.slotKey) !== item || item.closed !== undefined || item.ready) return;
        item.ready = true;
        item.queued = item.initial + item.queued;
        item.initial = '';
        send(item.slotKey, '');
      };
      const left = 1200 - (performance.now() - item.firstOutput);
      if (left <= 0) flush();
      else item.timer = setTimeout(flush, Math.min(320, left));
    }
  });
}

function ensureGlobalListener() {
  if (globalOff || !window.swarm?.nativeListen) return;
  globalOff = window.swarm.nativeListen((sid, key, chunk, reason) => {
    const bound = byBridgeKey.get(key);
    if (bound && bound.sessionId === sid) {
      deliverFrame(bound, chunk, reason);
      return;
    }
    // Buffer early frames until nativeOpen resolves with the exact instance key.
    const pending = [...instances.values()].filter((inst) => inst.sessionId === sid && !inst.key && inst.closed === undefined);
    if (!pending.length) return;
    const bufKey = `${sid}:${key}`;
    const list = earlyFrames.get(bufKey) ?? [];
    if (list.length < 512) {
      list.push({ data: chunk, reason });
      earlyFrames.set(bufKey, list);
    }
  });
}

function maybeReleaseListener() {
  if (instances.size === 0 && globalOff) {
    globalOff();
    globalOff = null;
    earlyFrames.clear();
  }
}

function dispose(slotKey: string) {
  const item = instances.get(slotKey);
  if (!item) return;
  instances.delete(slotKey);
  if (item.key) byBridgeKey.delete(item.key);
  clearTimeout(item.timer);
  item.term.dispose();
  maybeReleaseListener();
  notify();
}

function send(slotKey: string, value: string) {
  const s = instances.get(slotKey);
  if (!s || s.closed !== undefined) return;
  if (s.queued.length + value.length > 256 * 1024) {
    s.term.writeln('\r\n输入过长或终端繁忙，未发送本次输入');
    return;
  }
  s.queued += value;
  if (!s.key || s.writing || !s.ready || !s.queued) return;
  let end = Math.min(s.queued.length, 8192);
  if (/[\uD800-\uDBFF]/.test(s.queued[end - 1])) end--;
  if (!end) return;
  const part = s.queued.slice(0, end);
  s.queued = s.queued.slice(end);
  s.writing = true;
  void window
    .swarm!.nativeWrite(s.sessionId, s.key, part)
    .then(() => {
      s.writing = false;
      if (instances.get(slotKey) === s) send(slotKey, '');
    })
    .catch((err) => {
      s.writing = false;
      s.term.writeln('\r\n' + String(err));
    });
}

const SHELL_TAB_RE = /^shell-(zsh|bash|sh)-\d+$/;

function shellKindFromTabId(tabId?: string): 'zsh' | 'bash' | 'sh' | undefined {
  if (!tabId) return undefined;
  return SHELL_TAB_RE.exec(tabId)?.[1] as 'zsh' | 'bash' | 'sh' | undefined;
}

function open(
  id: string,
  tabId: string | undefined,
  launch: { command: string; nonce: string },
  piDialog?: PiDialogName
) {
  const bridge = window.swarm!;
  const slotKey = terminalSlotKey(id, tabId);
  const isShell = Boolean(shellKindFromTabId(tabId));
  const term = new XTerm({
    fontFamily: 'Menlo, monospace',
    fontSize: 13,
    scrollback: 3000,
    cursorBlink: isShell,
    disableStdin: Boolean(piDialog),
    minimumContrastRatio: piDialog ? 4.5 : 1,
    allowProposedApi: false,
    theme: { background: '#15161a', foreground: '#f0f1f5', cursor: '#739ef8', selectionBackground: '#1e2a45' },
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  const host = document.createElement('div');
  host.className = css.viewport;
  const item: Instance = {
    slotKey,
    sessionId: id,
    tabId,
    term,
    fit,
    host,
    key: '',
    nonce: launch.nonce,
    initial: piDialog ? '' : launch.command,
    piDialog,
    ready: isShell && !launch.command,
    queued: '',
    writing: false,
  };
  instances.set(slotKey, item);
  ensureGlobalListener();
  if (piDialog) {
    // No input may reach an ordinary Pi prompt if the packaged selector failed to load.
    term.parser.registerOscHandler(9751, (data) => {
      if (data === 'swarm-pi-failed') {
        clearTimeout(item.timer);
        item.closed = 'Pi 命令未能完成，请核对本机工具版本及配置。';
        term.options.disableStdin = true;
        notify();
        return true;
      }
      if (data !== 'swarm-pi-dialog' || item.closed !== undefined) return false;
      clearTimeout(item.timer);
      item.ready = true;
      term.options.disableStdin = false;
      return true;
    });
  }
  term.onData((input) => {
    if (piDialog && !item.ready) return;
    if (!item.ready && item.key && input.startsWith('\x1b[') && input.endsWith('R')) {
      void bridge.nativeWrite(id, item.key, input).catch((err) => console.error('terminal response', err));
      return;
    }
    send(slotKey, input);
  });
  term.onResize(({ cols, rows }) => {
    if (item.key && item.closed === undefined) bridge.nativeResize(id, item.key, cols, rows);
  });
  return item;
}

export function NativeTerminal({
  id,
  tabId,
  agent,
  workspaceLabel,
  launch,
  resume,
  piDialog,
  onReturn,
}: {
  id: string;
  tabId?: string;
  agent: string;
  workspaceLabel?: string;
  launch: { command: string; nonce: string };
  resume: boolean;
  piDialog?: PiDialogName;
  onReturn: (focus: boolean) => void;
}) {
  const frame = useRef<HTMLDivElement>(null);
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const runningSlots = useTerminalSlots();
  const [attempt, retry] = useState(0);
  const slotKey = terminalSlotKey(id, tabId);
  const item = instances.get(slotKey);
  const ended = item?.closed !== undefined && !runningSlots.has(slotKey);
  const shellKind = shellKindFromTabId(tabId);
  const isShell = Boolean(shellKind);
  useLayoutEffect(() => {
    const el = frame.current!;
    if (instances.get(slotKey)?.closed !== undefined && instances.get(slotKey)?.nonce !== launch.nonce) {
      dispose(slotKey);
    }
    let session = instances.get(slotKey);
    const fresh = !session;
    session ??= open(id, tabId, attempt ? { command: '', nonce: launch.nonce } : launch, piDialog);
    const entry = session;
    entry.tabClosed = false;
    el.append(entry.host);
    if (fresh) entry.term.open(entry.host);
    const fit = () => {
      if (entry.host.clientWidth > 80 && entry.host.clientHeight > 60) entry.fit.fit();
    };
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(el);
    if (fresh) {
      notify();
      const openPromise = piDialog
        ? window.swarm!.nativeOpen(id, entry.term.cols, entry.term.rows, tabId, piDialog)
        : tabId !== undefined
          ? window.swarm!.nativeOpen(id, entry.term.cols, entry.term.rows, tabId)
          : window.swarm!.nativeOpen(id, entry.term.cols, entry.term.rows);
      void openPromise
        .then((key) => {
          entry.key = key;
          if (instances.get(slotKey) !== entry) {
            window.swarm?.nativeEnd(id, key);
            return;
          }
          byBridgeKey.set(key, entry);
          if (piDialog) {
            entry.timer = setTimeout(() => {
              if (instances.get(slotKey) !== entry || entry.ready || entry.closed !== undefined) return;
              entry.closed = zh ? 'Pi 交互界面启动超时，请检查本机版本。' : 'Pi selector timed out. Check your installed version.';
              window.swarm?.nativeEnd(id, key);
              notify();
            }, 15000);
          }
          const bufKey = `${id}:${key}`;
          const buffered = earlyFrames.get(bufKey);
          if (buffered) {
            earlyFrames.delete(bufKey);
            for (const f of buffered) deliverFrame(entry, f.data, f.reason);
          }
          if (instances.get(slotKey) !== entry) return;
          window.swarm?.nativeResize(id, key, entry.term.cols, entry.term.rows);
          send(slotKey, '');
        })
        .catch((e) => {
          if (instances.get(slotKey) !== entry) return;
          if (entry.tabClosed) {
            dispose(slotKey);
            return;
          }
          entry.closed = (e instanceof Error ? e.message : String(e)).replace(
            /^(?:Error: )?Error invoking remote method 'swarm:open': (?:Error: )?/,
            ''
          );
          notify();
        });
    } else if (!piDialog && launch.nonce !== entry.nonce) {
      entry.nonce = launch.nonce;
      send(slotKey, launch.command);
    }
    entry.term.focus();
    return () => {
      observer.disconnect();
      entry.host.remove();
      if (piDialog) {
        queueMicrotask(() => {
          if (!entry.host.isConnected && instances.get(slotKey) === entry) closeAndDisposeTerminalSlot(slotKey);
        });
      }
    };
  }, [id, tabId, slotKey, attempt, launch, piDialog, zh]);

  useLayoutEffect(() => {
    if (piDialog && ended && item?.ready && item.closed === '') onReturn(item.host.contains(document.activeElement));
  }, [ended, item, piDialog, onReturn]);

  if (piDialog) {
    const tool = TOOLS[agent as keyof typeof TOOLS];
    return (
      <section
        className={css.dialog}
        data-command={piDialog}
        data-testid='inline-tool-command'
        aria-label={tool + ' /' + piDialog}
      >
        <div className={css.dialogHead}>
          <ToolMark id={agent} size={14} />
          <strong>{tool}</strong>
          <code>/{piDialog}</code>
          <Button type='text' size='mini' onClick={() => onReturn(true)}>
            {zh ? '返回对话' : 'Back to chat'}
          </Button>
        </div>
        <div className={css.frame} ref={frame} hidden={ended} />
        {ended && (
          <div className={css.exit} role='status'>
            {item?.closed || (zh ? '操作已结束' : 'Command finished')}
          </div>
        )}
      </section>
    );
  }

  return (
    <div className={css.shell} data-testid='native-terminal' data-tab-id={tabId ?? 'default'}>
      <div className={css.top}>
        <span>
          {shellKind
            ? `${shellKind}${workspaceLabel ? ` · ${workspaceLabel}` : ''} · ${zh ? '应用内终端' : 'In-app terminal'}`
            : `${TOOLS[agent as keyof typeof TOOLS]}${tabId ? ` · ${tabId}` : ''} · ${
                resume
                  ? zh
                    ? '原生续聊'
                    : 'Resume'
                  : zh
                    ? '独立终端 · 按工具自身权限运行'
                    : 'New terminal · native permissions'
              }`}
        </span>
        {!isShell && (
          <Button
            type='text'
            size='mini'
            onClick={() => {
              send(slotKey, '/');
              item?.term.focus();
            }}
            disabled={ended}
          >
            {zh ? '/ 命令' : '/ Commands'}
          </Button>
        )}
        {ended ? (
          <Button
            type='text'
            size='mini'
            onClick={() => {
              dispose(slotKey);
              retry((n) => n + 1);
            }}
          >
            {isShell
              ? zh
                ? '重新打开'
                : 'Reopen'
              : resume
                ? zh
                  ? '恢复原会话'
                  : 'Resume'
                : zh
                  ? '新建终端'
                  : 'New terminal'}
          </Button>
        ) : (
          <Popconfirm
            title={
              isShell
                ? zh
                  ? '结束此终端进程？'
                  : 'End this terminal process?'
                : zh
                  ? '结束此工具进程？未保存的输入将丢失。'
                  : 'End this process? Unsaved input will be lost.'
            }
            onOk={() => {
              if (item?.key) window.swarm?.nativeEnd(id, item.key);
            }}
          >
            <Button type='text' size='mini'>
              {zh ? '结束' : 'End'}
            </Button>
          </Popconfirm>
        )}
      </div>
      <div className={css.frame} ref={frame} />
      {ended && (
        <div className={css.exit}>
          {item?.closed || (isShell ? (zh ? '终端已退出' : 'Terminal exited') : zh ? '原生工具已退出' : 'Process exited')}
          <Button
            size='mini'
            type='text'
            onClick={() => {
              dispose(slotKey);
              onReturn(true);
            }}
          >
            {isShell ? (zh ? '返回' : 'Back') : zh ? '返回记录' : 'Back'}
          </Button>
        </div>
      )}
    </div>
  );
}

export function InlinePiDialog({ id, name, onReturn }: { id: string; name: PiDialogName; onReturn: (focus: boolean) => void }) {
  const [launch] = useState(() => ({ command: '', nonce: crypto.randomUUID() }));
  return (
    <NativeTerminal
      id={id}
      tabId={`dialog-${launch.nonce}`}
      agent='pi'
      launch={launch}
      piDialog={name}
      resume={false}
      onReturn={onReturn}
    />
  );
}
