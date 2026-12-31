/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

// Hook Sentry IPC so the renderer SDK uses ipcRenderer.send instead of falling
// back to fetch('sentry-ipc://...'), which floods the DevTools Network panel.
// Bundled into this preload via `externalizeDepsPlugin({ exclude: [...] })` so
// Electron's sandbox-mode preload doesn't try to resolve it from node_modules.
import '@sentry/electron/preload';
import { contextBridge, ipcRenderer, webUtils } from 'electron';
import { ADAPTER_BRIDGE_EVENT_KEY } from '../common/adapter/constant';
import type { CollabOp, CollabReply, ReviewOp, ReviewReply } from '../process/bridge/swarmBridge';

/**
 * @description 注入到renderer进程中, 用于与main进程通信
 * */
if (process.isMainFrame && location.protocol === 'file:') {
  contextBridge.exposeInMainWorld('swarm', {
    request: (op: string, body: Record<string, unknown>) => ipcRenderer.invoke('swarm:request', op, body),
    review: (op: ReviewOp, body: Record<string, unknown>, intentId?: string): Promise<ReviewReply> =>
      intentId !== undefined
        ? ipcRenderer.invoke('swarm:review', op, body, intentId)
        : ipcRenderer.invoke('swarm:review', op, body),
    choose: () => ipcRenderer.invoke('swarm:choose'),
    scan: (id: string) => ipcRenderer.invoke('swarm:scan', id),
    finder: (id: string) => ipcRenderer.invoke('swarm:finder', id),
    gitSummary: (id: string) => ipcRenderer.invoke('swarm:gitSummary', id),
    openEditor: (id: string) => ipcRenderer.invoke('swarm:openEditor', id),
    openShell: (projectId?: string, shellName?: string) => ipcRenderer.invoke('swarm:openShell', projectId, shellName),
    nativeOpen: (id: string, cols: number, rows: number, tabId?: string, piDialog?: string) =>
      piDialog !== undefined
        ? ipcRenderer.invoke('swarm:open', id, cols, rows, tabId, piDialog)
        : tabId !== undefined
          ? ipcRenderer.invoke('swarm:open', id, cols, rows, tabId)
          : ipcRenderer.invoke('swarm:open', id, cols, rows),
    search: (text: string) => ipcRenderer.invoke('swarm:search', text),
    nativeWrite: (id: string, key: string, input: string) => ipcRenderer.invoke('swarm:input', id, key, input),
    nativeResize: (id: string, key: string, cols: number, rows: number) =>
      ipcRenderer.send('swarm:tty', id, key, { cols, rows }),
    nativeEnd: (id: string, key: string) => ipcRenderer.send('swarm:tty', id, key, { close: true }),
    nativeListen: (fn: (id: string, key: string, data: Uint8Array | null, reason?: string) => void) => {
      const handle = (
        _e: Electron.IpcRendererEvent,
        id: string,
        key: string,
        data: Uint8Array | null,
        reason?: string
      ) => fn(id, key, data, reason);
      ipcRenderer.on('swarm:output', handle);
      return () => {
        ipcRenderer.off('swarm:output', handle);
      };
    },
    tools: () => ipcRenderer.invoke('swarm:tools'),
    health: (agent?: string) =>
      agent !== undefined ? ipcRenderer.invoke('swarm:health', agent) : ipcRenderer.invoke('swarm:health'),
    toolUpdates: () => ipcRenderer.invoke('swarm:toolUpdates'),
    upgradeTool: (agent: string) => ipcRenderer.invoke('swarm:upgradeTool', agent),
    agentAuth: (agent: string, action: Record<string, unknown>) => ipcRenderer.invoke('swarm:agentAuth', agent, action),
    agentInfo: (agent: string, command: string) => ipcRenderer.invoke('swarm:agentInfo', agent, command),
    catalog: (agent: string) => ipcRenderer.invoke('swarm:catalog', agent),
    commands: (agent: string, cwd?: string) =>
      cwd !== undefined
        ? ipcRenderer.invoke('swarm:commands', agent, cwd)
        : ipcRenderer.invoke('swarm:commands', agent),
    collab: (op: CollabOp, body: Record<string, unknown>, intentId?: string): Promise<CollabReply> =>
      intentId !== undefined
        ? ipcRenderer.invoke('swarm:collab', op, body, intentId)
        : ipcRenderer.invoke('swarm:collab', op, body),
    listen: (fn: (status: string) => void) => {
      const handler = (_event: Electron.IpcRendererEvent, status: string) => fn(status);
      ipcRenderer.on('swarm:changed', handler);
      return () => ipcRenderer.off('swarm:changed', handler);
    },
  });
}

contextBridge.exposeInMainWorld('electronAPI', {
  emit: (name: string, data: unknown) => {
    return ipcRenderer
      .invoke(
        ADAPTER_BRIDGE_EVENT_KEY,
        JSON.stringify({
          name: name,
          data: data,
        })
      )
      .catch((error) => {
        console.error('IPC invoke error:', error);
        throw error;
      });
  },
  on: (callback: (payload: { event: unknown; value: unknown }) => void) => {
    const handler = (event: unknown, value: unknown) => {
      callback({ event, value });
    };
    ipcRenderer.on(ADAPTER_BRIDGE_EVENT_KEY, handler);
    return () => {
      ipcRenderer.off(ADAPTER_BRIDGE_EVENT_KEY, handler);
    };
  },
  // 获取拖拽文件/目录的绝对路径 / Get absolute path for dragged file/directory
  getPathForFile: (file: File) => webUtils.getPathForFile(file),
  // Feedback: collect and compress recent log files
  collectFeedbackLogs: () => ipcRenderer.invoke('feedback:collect-logs'),
  // Feedback: capture a screenshot of the current window
  captureFeedbackScreenshot: () => ipcRenderer.invoke('feedback:capture-screenshot'),
  // Feedback: forward diagnostics logs to the main process console
  logFeedbackEvent: (payload: { details?: unknown; level: 'info' | 'warn' | 'error'; message: string }) =>
    ipcRenderer.send('feedback:renderer-log', payload),
  recoverCorruptedDatabase: () => ipcRenderer.invoke('backend:recover-corrupted-database'),
});

// Synchronously fetch the aioncore port and expose it to the renderer
// via contextBridge (direct window assignment is invisible under contextIsolation).
const backendPort = ipcRenderer.sendSync('get-backend-port') as number;
const initialLanguage = ipcRenderer.sendSync('get-initial-language') as string | null;
const backendStartupFailed = ipcRenderer.sendSync('get-backend-startup-failed') as boolean;
const backendStartupFailure = ipcRenderer.sendSync('get-backend-startup-failure') as unknown;
contextBridge.exposeInMainWorld('__backendPort', backendPort > 0 ? backendPort : 0);
contextBridge.exposeInMainWorld('__initialLanguage', initialLanguage ?? null);
contextBridge.exposeInMainWorld('__aionuiE2ETest', process.env.AIONUI_E2E_TEST === '1');
contextBridge.exposeInMainWorld('__backendStartupFailed', backendStartupFailed === true);
contextBridge.exposeInMainWorld('__backendStartupFailure', backendStartupFailure ?? null);

// Backend startup state bridge: `getState` re-reads the current failure info on
// mount (resolves the "READY arrived before the renderer subscribed" race), and
// `subscribe` receives subsequent ready/exit pushes on the backend-startup-state
// channel. All communication stays behind the preload contextBridge.
contextBridge.exposeInMainWorld('__backendStartupBridge', {
  getState: () => ipcRenderer.sendSync('get-backend-startup-failure'),
  subscribe: (callback: (state: unknown) => void) => {
    const handler = (_event: unknown, value: unknown) => callback(value);
    ipcRenderer.on('backend-startup-state', handler);
    return () => {
      ipcRenderer.off('backend-startup-state', handler);
    };
  },
});

// 托盘事件监听 - 将 IPC 事件转换为 DOM 事件
// Tray event listeners - convert IPC events to DOM events
const trayEvents = [
  'tray:navigate-to-guid',
  'tray:navigate-to-conversation',
  'tray:open-about',
  'tray:pause-all-tasks',
  'tray:check-update',
];

for (const channel of trayEvents) {
  ipcRenderer.on(channel, (_event, ...args) => {
    window.dispatchEvent(new CustomEvent(channel, { detail: args[0] }));
  });
}
