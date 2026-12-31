import { useCallback, useEffect, useRef, useState } from 'react';
import { Message } from '@arco-design/web-react';
import type { Agent, AgentAuthActionResult } from '../types';

/** The browser may take focus and dismiss a popup. Keep its cancel handle until the CLI deadline. */
export function useBrowserLogin() {
  const owners = useRef(new Map<Agent, string>());
  const [, update] = useState(0);

  useEffect(() => {
    const active = owners.current;
    return () => {
      for (const [agent, loginId] of active) {
        void window.swarm?.agentAuth?.(agent, { action: 'cancelBrowserLogin', loginId }).catch(() => {
          Message.warning('取消登录失败');
        });
      }
      active.clear();
    };
  }, []);

  const toggle = useCallback(async (agent: Agent): Promise<AgentAuthActionResult | undefined> => {
    const invoke = window.swarm?.agentAuth;
    if (!invoke || agent === 'acp') return;
    const active = owners.current;
    const previous = active.get(agent);
    const loginId = previous ?? crypto.randomUUID();
    const release = () => {
      if (active.get(agent) !== loginId) return;
      active.delete(agent);
      update((n) => n + 1);
    };
    active.set(agent, loginId);
    try {
      const res = await invoke(agent, { action: previous ? 'cancelBrowserLogin' : 'startBrowserLogin', loginId });
      if (active.get(agent) !== loginId) return;
      if (res.ok === true && res.loginRunning) {
        update((n) => n + 1);
        setTimeout(release, 120_000);
      } else release();
      return res;
    } catch (err) {
      release();
      throw err;
    }
  }, []);

  return { toggle, running: (agent: Agent) => owners.current.has(agent) };
}
