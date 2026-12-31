import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Message } from '@arco-design/web-react';
import { useTranslation } from 'react-i18next';
import type { ToolUpdate, ToolUpdatesResult } from '../types';
import css from './ToolUpdates.module.css';

const CHECK_INTERVAL_MS = 60 * 60 * 1000;

// The main process serves one check at a time, so rows mounted together must share one request.
let inflight: Promise<ToolUpdatesResult> | null = null;
const fetchTools = (api: { toolUpdates: () => Promise<ToolUpdatesResult> }) =>
  (inflight ??= api.toolUpdates().finally(() => (inflight = null)));

/** Hourly version check for one agent CLI; shows its version bump and upgrade button only when a newer release exists. */
export function ToolUpdates({ agent }: { agent: ToolUpdate['agent'] }) {
  const zh = useTranslation().i18n.language?.startsWith('zh');
  const [tools, setTools] = useState<ToolUpdate[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const busyRef = useRef(false);

  const check = useCallback(async () => {
    const api = window.swarm;
    if (!api?.toolUpdates || busyRef.current) return;
    try {
      const res = await fetchTools({ toolUpdates: api.toolUpdates });
      if (res.ok === true) setTools(res.tools);
      else console.warn('[SwarmBot] tool update check failed:', res.error);
    } catch (err) {
      console.warn('[SwarmBot] tool update check failed:', err);
    }
  }, []);

  useEffect(() => {
    void check();
    const timer = setInterval(() => void check(), CHECK_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [check]);

  const upgrade = async (tool: ToolUpdate) => {
    const api = window.swarm;
    if (!api?.upgradeTool || busyRef.current) return;
    busyRef.current = true;
    setBusy(tool.agent);
    try {
      const res = await api.upgradeTool(tool.agent);
      if (res.ok === false) {
        Message.error(res.error);
        return;
      }
      setTools(res.tools);
      const show = res.done ? Message.success : Message.warning;
      show(res.message ?? '');
    } catch (err) {
      Message.error(err instanceof Error ? err.message : String(err));
    } finally {
      busyRef.current = false;
      setBusy(null);
    }
  };

  const tool = tools.find((t) => t.agent === agent && t.canUpgrade);
  if (!tool) return null;
  return (
    <span className={css.row} aria-label={zh ? '工具更新' : 'Tool updates'} data-testid={`tool-update-${agent}`}>
      <span className={css.version}>
        {tool.current} → {tool.latest}
      </span>
      <Button
        size='mini'
        type='primary'
        loading={busy === tool.agent}
        title={zh ? '升级前请先结束该工具正在执行的任务' : 'Finish this tool’s running tasks before upgrading'}
        onClick={() => void upgrade(tool)}
      >
        {zh ? '升级' : 'Upgrade'}
      </Button>
    </span>
  );
}
