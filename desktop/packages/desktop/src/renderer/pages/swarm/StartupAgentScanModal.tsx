import React, { useMemo, useState } from 'react';
import { Button, Modal, Spin, Tag, Typography } from '@arco-design/web-react';
import { Check, Refresh, Setting } from '@icon-park/react';
import { useTranslation } from 'react-i18next';
import { ipcBridge } from '@/common';
import { refreshManagedAgentCatalogAndAssistants } from '@/renderer/hooks/agent/useManagedAgents';
import { isDeprecatedRuntimeAgentType } from '@/renderer/utils/model/agentTypeSupportPolicy';
import type { ManagedAgent } from '@/renderer/utils/model/agentTypes';
import { ToolMark } from './Avatar';
import { AgentAuthModal, type LocalAgentId } from './native/SlashCommandDialog';
import { callCollab } from './review/reviewApi';
import { TOOLS, type WorkbenchOnboardingData } from './types';

export type OnboardingToolStatus = WorkbenchOnboardingData['onboarding']['tools'][number];

export type UnifiedAgentScanSnapshot = {
  scanning: boolean;
  swarmDone: boolean;
  nativeDone: boolean;
  swarmError?: string;
  nativeError?: string;
  swarmTools: OnboardingToolStatus[];
  nativeAgents: ManagedAgent[];
  nativeProbedCount: number;
  nativeTotalToProbe: number;
};

const NATIVE_PROBE_CONCURRENCY = 3;
const NATIVE_PROBE_TIMEOUT_MS = 15_000;

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T | null> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), ms);
    promise.then(
      (val) => {
        clearTimeout(timer);
        resolve(val);
      },
      () => {
        clearTimeout(timer);
        resolve(null);
      }
    );
  });
}

export function selectNativeAgentsToProbe(
  agents: readonly ManagedAgent[],
  installedLocalTools: ReadonlySet<string>
): ManagedAgent[] {
  return agents.filter((agent) => {
    if (agent.enabled === false) return false;
    if (isDeprecatedRuntimeAgentType(agent.agent_type)) return false;
    if (agent.status !== 'unchecked') return false;
    const backend = (agent.backend || '').toLowerCase();
    // Skip generic npx-backed agents unless their local CLI is actually installed.
    if (agent.command === 'npx') {
      return Boolean(backend && installedLocalTools.has(backend));
    }
    return agent.installed === true || Boolean(backend && installedLocalTools.has(backend));
  });
}

export async function runUnifiedAgentScan(opts: {
  installedTools?: string[];
  onUpdate: (patch: Partial<UnifiedAgentScanSnapshot>) => void;
  onSwarmComplete?: () => void;
}): Promise<void> {
  const { onUpdate, onSwarmComplete } = opts;
  const localSet = new Set((opts.installedTools ?? []).map((x) => x.toLowerCase()));

  const swarmTask = (async () => {
    try {
      const res = await callCollab<WorkbenchOnboardingData>('workbenchOnboarding', {
        action: 'detect',
        autoWire: true,
      });
      if (res.ok === false) {
        onUpdate({ swarmDone: true, swarmError: res.error });
        return;
      }
      const tools = res.data.onboarding.tools ?? [];
      for (const tool of tools) {
        if (tool.installed) localSet.add(tool.tool.toLowerCase());
      }
      onUpdate({ swarmDone: true, swarmTools: tools });
      onSwarmComplete?.();
    } catch (err) {
      onUpdate({ swarmDone: true, swarmError: err instanceof Error ? err.message : String(err) });
    }
  })();

  const nativeTask = (async () => {
    if (!ipcBridge?.acpConversation?.getManagedAgents?.invoke) {
      onUpdate({ nativeDone: true });
      return;
    }
    try {
      let managed = await ipcBridge.acpConversation.getManagedAgents.invoke();
      if ((!Array.isArray(managed) || managed.length === 0) && ipcBridge.acpConversation.refreshCustomAgents?.invoke) {
        await withTimeout(ipcBridge.acpConversation.refreshCustomAgents.invoke(), 8_000);
        managed = await ipcBridge.acpConversation.getManagedAgents.invoke();
      }
      const list = Array.isArray(managed)
        ? managed.filter((a) => !isDeprecatedRuntimeAgentType(a.agent_type))
        : [];
      // Wait briefly for local tool list if not already populated so we know local CLIs.
      if (localSet.size === 0 && window.swarm?.tools) {
        const detected = await withTimeout(window.swarm.tools(), 3_000);
        for (const id of detected ?? []) localSet.add(id.toLowerCase());
      }
      const targets = selectNativeAgentsToProbe(list, localSet);
      onUpdate({ nativeAgents: list, nativeTotalToProbe: targets.length, nativeProbedCount: 0 });

      if (targets.length > 0 && ipcBridge.acpConversation.checkManagedAgentHealthById?.invoke) {
        const updatedMap = new Map(list.map((a) => [a.id, a]));
        let cursor = 0;
        let doneCount = 0;
        const worker = async () => {
          while (cursor < targets.length) {
            const idx = cursor;
            cursor += 1;
            const target = targets[idx];
            const result = await withTimeout(
              ipcBridge.acpConversation.checkManagedAgentHealthById.invoke({ id: target.id }),
              NATIVE_PROBE_TIMEOUT_MS
            );
            if (result && typeof result === 'object' && 'id' in result) {
              updatedMap.set(result.id, result);
            }
            doneCount += 1;
            onUpdate({
              nativeAgents: [...updatedMap.values()],
              nativeProbedCount: doneCount,
            });
          }
        };
        await Promise.all(
          Array.from({ length: Math.min(NATIVE_PROBE_CONCURRENCY, targets.length) }, () => worker())
        );
        await withTimeout(refreshManagedAgentCatalogAndAssistants(), 5_000);
      }
      onUpdate({ nativeDone: true });
    } catch (err) {
      onUpdate({ nativeDone: true, nativeError: err instanceof Error ? err.message : String(err) });
    }
  })();

  await Promise.all([swarmTask, nativeTask]);
  onUpdate({ scanning: false });
}

export function StartupAgentScanModal({
  visible,
  snapshot,
  onRescan,
  onClose,
  onStartTool,
  onOpenNativeRepair,
  onOpenNativeChat,
}: {
  visible: boolean;
  snapshot: UnifiedAgentScanSnapshot;
  onRescan: () => void;
  onClose: () => void;
  onStartTool: (agent: LocalAgentId) => void;
  onOpenNativeRepair: (agentId: string) => void;
  onOpenNativeChat: () => void;
}) {
  const zh = !useTranslation().i18n.language || useTranslation().i18n.language.startsWith('zh');
  const tr = (cn: string, en: string) => (zh ? cn : en);
  const [authAgent, setAuthAgent] = useState<LocalAgentId | null>(null);
  const [showMissing, setShowMissing] = useState(false);

  const grouped = useMemo(() => {
    const swarmByBackend = new Map(snapshot.swarmTools.map((t) => [t.tool.toLowerCase(), t]));
    const readySwarm = snapshot.swarmTools.filter((t) => t.installed && t.authenticated);
    const needsAuthSwarm = snapshot.swarmTools.filter((t) => t.installed && !t.authenticated);
    const missingSwarm = snapshot.swarmTools.filter((t) => !t.installed);

    const extraNativeReady = snapshot.nativeAgents.filter(
      (a) => a.status === 'online' && !swarmByBackend.has((a.backend || '').toLowerCase())
    );
    const extraNativeNeedsAuth = snapshot.nativeAgents.filter(
      (a) =>
        a.installed &&
        (a.status === 'offline' || a.last_check_error_code === 'auth_required') &&
        !swarmByBackend.has((a.backend || '').toLowerCase())
    );
    const nativeStatusByBackend = new Map<string, ManagedAgent>();
    for (const a of snapshot.nativeAgents) {
      if (a.backend) nativeStatusByBackend.set(a.backend.toLowerCase(), a);
    }

    return {
      readySwarm,
      needsAuthSwarm,
      missingSwarm,
      extraNativeReady,
      extraNativeNeedsAuth,
      nativeStatusByBackend,
    };
  }, [snapshot.nativeAgents, snapshot.swarmTools]);

  const readyCount = grouped.readySwarm.length + grouped.extraNativeReady.length;
  const needsAuthCount = grouped.needsAuthSwarm.length + grouped.extraNativeNeedsAuth.length;

  return (
    <>
      <Modal
        visible={visible}
        focusLock
        onCancel={onClose}
        style={{ width: 620, maxWidth: 'calc(100vw - 32px)' }}
        title={tr('本机可用 Agent 自动检测结果', 'Local Agent Auto-Detection')}
        footer={
          <div className='flex items-center justify-between gap-8px'>
            <Button
              size='small'
              icon={<Refresh size={13} />}
              loading={snapshot.scanning}
              onClick={onRescan}
            >
              {tr('重新扫描', 'Rescan')}
            </Button>
            <Button type='primary' size='small' onClick={onClose}>
              {tr('开始使用', 'Get started')}
            </Button>
          </div>
        }
      >
        <div className='flex flex-col gap-16px' data-testid='startup-agent-scan-modal'>
          {snapshot.scanning ? (
            <div
              className='flex items-center gap-10px rounded-8px border border-border-2 bg-fill-1 px-12px py-10px text-13px'
              data-testid='startup-scan-progress'
            >
              <Spin size={16} />
              <span>
                {tr(
                  `正在检测本机所有可连接的 Agent（协作引擎 ${snapshot.swarmDone ? '已完成' : '探测中'} · 原生引擎 ${snapshot.nativeDone ? '已完成' : `${snapshot.nativeProbedCount}/${snapshot.nativeTotalToProbe || '…'}`}）`,
                  `Scanning local connectable agents (Collab ${snapshot.swarmDone ? 'done' : 'probing'} · Native ${snapshot.nativeDone ? 'done' : `${snapshot.nativeProbedCount}/${snapshot.nativeTotalToProbe || '…'}`})`
                )}
              </span>
            </div>
          ) : (
            <div className='flex flex-wrap items-center gap-8px text-12px text-t-secondary'>
              <Tag color='green' size='small'>
                {tr(`已连接就绪 ${readyCount}`, `Ready ${readyCount}`)}
              </Tag>
              <Tag color='gold' size='small'>
                {tr(`已安装需登录 ${needsAuthCount}`, `Needs sign-in ${needsAuthCount}`)}
              </Tag>
              <Tag color='gray' size='small'>
                {tr(`未安装 ${grouped.missingSwarm.length}`, `Missing ${grouped.missingSwarm.length}`)}
              </Tag>
            </div>
          )}

          {(snapshot.swarmError || snapshot.nativeError) && (
            <div role='alert' className='rounded-6px bg-danger-1 px-10px py-8px text-12px text-danger-6'>
              {[snapshot.swarmError, snapshot.nativeError].filter(Boolean).join(' · ')}
            </div>
          )}

          {/* Ready section */}
          <div className='flex flex-col gap-6px'>
            <strong className='text-14px font-500'>{tr('已连接就绪', 'Connected & Ready')}</strong>
            {readyCount === 0 && !snapshot.scanning ? (
              <Typography.Text type='secondary' className='text-12px'>
                {tr('暂未发现已登录且可直接连接的本地 Agent，请先在下方登录已安装的工具。', 'No signed-in local agents found yet. Sign in to an installed tool below.')}
              </Typography.Text>
            ) : (
              <div className='flex flex-col gap-6px'>
                {grouped.readySwarm.map((tool) => {
                  const native = grouped.nativeStatusByBackend.get(tool.tool.toLowerCase());
                  return (
                    <div
                      key={`swarm-${tool.tool}`}
                      data-testid={`scan-ready-${tool.tool}`}
                      className='flex items-center justify-between gap-12px rounded-8px bg-base px-8px py-8px hover:bg-1'
                    >
                      <div className='flex min-w-0 flex-1 items-center gap-10px'>
                        <ToolMark id={tool.tool} size={24} />
                        <div className='min-w-0 flex-1'>
                          <div className='flex flex-wrap items-center gap-6px'>
                            <strong className='text-14px font-500'>{tool.label || TOOLS[tool.tool as LocalAgentId] || tool.tool}</strong>
                            {tool.version && <span className='text-11px text-t-tertiary'>{tool.version}</span>}
                            <Tag size='small' color='green' icon={<Check size={11} />}>
                              {tool.botId ? tr('已自动配置 Bot', 'Bot ready') : tr('已连接', 'Connected')}
                            </Tag>
                            {native?.status === 'online' && (
                              <Tag size='small' color='arcoblue'>
                                {tr('原生在线', 'Native online')}
                              </Tag>
                            )}
                          </div>
                          {tool.authDetail && (
                            <div className='mt-2px truncate text-12px text-t-secondary' title={tool.authDetail}>
                              {tool.authDetail}
                            </div>
                          )}
                        </div>
                      </div>
                      <Button
                        size='small'
                        type='outline'
                        onClick={() => {
                          onClose();
                          onStartTool(tool.tool as LocalAgentId);
                        }}
                      >
                        {tr('开始对话', 'Start chat')}
                      </Button>
                    </div>
                  );
                })}
                {grouped.extraNativeReady.map((agent) => (
                  <div
                    key={`native-${agent.id}`}
                    data-testid={`scan-native-ready-${agent.id}`}
                    className='flex items-center justify-between gap-12px rounded-8px bg-base px-8px py-8px hover:bg-1'
                  >
                    <div className='min-w-0 flex-1'>
                      <div className='flex items-center gap-6px'>
                        <strong className='text-14px font-500'>{agent.name}</strong>
                        <Tag size='small' color='arcoblue'>
                          {tr('原生在线', 'Native online')}
                        </Tag>
                      </div>
                    </div>
                    <Button
                      size='small'
                      type='outline'
                      onClick={() => {
                        onClose();
                        onOpenNativeChat();
                      }}
                    >
                      {tr('前往新会话', 'Open chat')}
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>

          {/* Installed but needs auth section */}
          {needsAuthCount > 0 && (
            <div className='flex flex-col gap-6px'>
              <strong className='text-14px font-500'>{tr('已安装 · 需登录或配置', 'Installed · Needs Sign-In')}</strong>
              <div className='flex flex-col gap-6px'>
                {grouped.needsAuthSwarm.map((tool) => (
                  <div
                    key={`auth-${tool.tool}`}
                    data-testid={`scan-needs-auth-${tool.tool}`}
                    className='flex items-center justify-between gap-12px rounded-8px bg-base px-8px py-8px hover:bg-1'
                  >
                    <div className='flex min-w-0 flex-1 items-center gap-10px'>
                      <ToolMark id={tool.tool} size={22} />
                      <div className='min-w-0 flex-1'>
                        <div className='flex items-center gap-6px'>
                          <strong className='text-14px font-500'>{tool.label || tool.tool}</strong>
                          <Tag size='small' color='gold'>
                            {tr('需登录', 'Needs sign-in')}
                          </Tag>
                        </div>
                        {tool.authDetail && (
                          <div className='mt-2px truncate text-12px text-t-secondary' title={tool.authDetail}>
                            {tool.authDetail}
                          </div>
                        )}
                      </div>
                    </div>
                    <Button
                      size='small'
                      type='outline'
                      onClick={() => setAuthAgent(tool.tool as LocalAgentId)}
                    >
                      {tr('应用内登录', 'Sign in')}
                    </Button>
                  </div>
                ))}
                {grouped.extraNativeNeedsAuth.map((agent) => (
                  <div
                    key={`native-auth-${agent.id}`}
                    className='flex items-center justify-between gap-12px rounded-8px bg-base px-8px py-8px hover:bg-1'
                  >
                    <div className='min-w-0 flex-1'>
                      <div className='flex items-center gap-6px'>
                        <strong className='text-14px font-500'>{agent.name}</strong>
                        <Tag size='small' color='gold'>
                          {tr('需配置/登录', 'Needs setup')}
                        </Tag>
                      </div>
                    </div>
                    <Button
                      size='small'
                      type='outline'
                      icon={<Setting size={12} />}
                      onClick={() => {
                        onClose();
                        onOpenNativeRepair(agent.id);
                      }}
                    >
                      {tr('去配置', 'Configure')}
                    </Button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Missing section */}
          {grouped.missingSwarm.length > 0 && (
            <div className='flex flex-col gap-6px'>
              <div className='flex items-center justify-between'>
                <Typography.Text type='secondary' className='text-12px'>
                  {tr(`未在本机检测到 (${grouped.missingSwarm.length})`, `Not installed locally (${grouped.missingSwarm.length})`)}
                </Typography.Text>
                <Button size='mini' type='text' onClick={() => setShowMissing((v) => !v)}>
                  {showMissing ? tr('收起', 'Hide') : tr('展开', 'Show')}
                </Button>
              </div>
              {showMissing && (
                <div className='flex flex-wrap gap-6px'>
                  {grouped.missingSwarm.map((tool) => (
                    <Tag key={tool.tool} size='small' color='gray'>
                      {tool.label} ({tool.cliName})
                    </Tag>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      </Modal>

      {authAgent && (
        <AgentAuthModal
          visible
          agent={authAgent}
          mode='login'
          onClose={() => setAuthAgent(null)}
          onAuthChanged={onRescan}
        />
      )}
    </>
  );
}
