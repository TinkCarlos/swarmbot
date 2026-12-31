/**
 * @license
 * Copyright 2025 AionUi (aionui.com)
 * SPDX-License-Identifier: Apache-2.0
 */

import { ipcBridge } from '@/common';
import { parseError } from '@/common/utils';
import {
  formatManagedAgentDiagnosticMessage,
  managedAgentSearchText,
  type ManagedAgent,
} from '@/renderer/utils/model/agentTypes';
import AionModal from '@/renderer/components/base/AionModal';
import { AionSearchInput } from '@/renderer/components/base';
import { useLayoutContext } from '@/renderer/hooks/context/LayoutContext';
import { useManagedAgents } from '@/renderer/hooks/agent/useManagedAgents';
import { Button, Message, Typography } from '@arco-design/web-react';
import TalkToButlerButton from '@/renderer/components/base/TalkToButlerButton';
import React, { useCallback, useContext, useEffect, useMemo, useState } from 'react';
import { Collaboration } from '@renderer/pages/swarm/native/Integration';
import { useLabels } from '@renderer/pages/swarm/manage/labels';
import { ToolMark } from '@renderer/pages/swarm/Avatar';
import type { AgentHealthResult } from '@renderer/pages/swarm/types';
import { useTranslation } from 'react-i18next';
import AgentCard from './AgentCard';
import { isDeprecatedRuntimeAgentType } from '@/renderer/utils/model/agentTypeSupportPolicy';
import InlineAgentEditor, { type CustomAgentDraft } from './InlineAgentEditor';
import { getBoundAssistants, useAssistantsForAgents } from './BoundAssistants';
import SettingsPageHeader from '../components/SettingsPageHeader';
import { useNavigate } from 'react-router-dom';
import {
  filterAgentsByAvailability,
  getAgentAvailabilityFilterStats,
  type AgentAvailabilityFilter,
} from './agentFilters';

const LocalAgents: React.FC = () => {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const layout = useLayoutContext();
  const isMobile = layout?.isMobile ?? false;
  const [testingAgentId, setTestingAgentId] = useState<string | null>(null);
  const [agentFilter, setAgentFilter] = useState<AgentAvailabilityFilter>('all');
  const [searchQuery, setSearchQuery] = useState('');
  const { assistants } = useAssistantsForAgents();
  const hub = useContext(Collaboration);
  const labels = useLabels();
  const [dsh, setDsh] = useState<AgentHealthResult>();
  const [checkingDsh, setCheckingDsh] = useState(false);
  const dshInstalled = !!hub?.installed.includes('dsh');
  const checkDsh = useCallback(async () => {
    if (!window.swarm?.health) return;
    setCheckingDsh(true);
    try {
      const results = await window.swarm.health('dsh');
      setDsh(results.find((item) => item.agent === 'dsh'));
    } catch (err) {
      setDsh(undefined);
      Message.error(parseError(err));
    } finally {
      setCheckingDsh(false);
    }
  }, []);
  useEffect(() => {
    if (dshInstalled) void checkDsh();
    else setDsh(undefined);
  }, [dshInstalled, checkDsh]);

  // Management view: includes user-disabled custom agents so they stay
  // listed (greyed) with a working re-enable toggle. `refreshCatalog`
  // also refreshes assistant list caches because generated-assistant availability
  // can change after health checks or custom-agent mutations.
  const { agents: allAgents, isRefreshing, refreshCatalog } = useManagedAgents();

  // Hide deprecated runtime backends (nanobot / openclaw-gateway / remote / gemini)
  // — they are no longer offered as agents and shouldn't appear on the detection page.
  const officialAgents = allAgents.filter(
    (a) => a.agent_source !== 'custom' && !isDeprecatedRuntimeAgentType(a.agent_type)
  );

  const customAgents: ManagedAgent[] = allAgents.filter((a) => a.agent_source === 'custom');

  const [editorVisible, setEditorVisible] = useState(false);
  const [editingAgent, setEditingAgent] = useState<ManagedAgent | null>(null);

  const handleSaveCustomAgent = useCallback(
    async (draft: CustomAgentDraft) => {
      const body = {
        name: draft.name,
        command: draft.command,
        icon: draft.icon,
        args: draft.args,
        env: draft.env,
        advanced: draft.advanced,
      };
      try {
        if (editingAgent) {
          await ipcBridge.acpConversation.updateCustomAgent.invoke({ id: editingAgent.id, ...body });
        } else {
          await ipcBridge.acpConversation.createCustomAgent.invoke(body);
        }
        await refreshCatalog();
        setEditorVisible(false);
        setEditingAgent(null);
      } catch (err) {
        console.error('save custom agent failed:', err);
        Message.error(parseError(err));
      }
    },
    [editingAgent, refreshCatalog]
  );

  const handleDeleteCustomAgent = useCallback(
    async (agentId: string) => {
      try {
        await ipcBridge.acpConversation.deleteCustomAgent.invoke({ id: agentId });
        await refreshCatalog();
      } catch (err) {
        console.error('delete custom agent failed:', err);
        Message.error(parseError(err));
      }
    },
    [refreshCatalog]
  );

  const handleToggleCustomAgent = useCallback(
    async (agentId: string, enabled: boolean) => {
      try {
        await ipcBridge.acpConversation.setAgentEnabled.invoke({ id: agentId, enabled });
        await refreshCatalog();
      } catch (err) {
        console.error('toggle custom agent failed:', err);
        Message.error(parseError(err));
      }
    },
    [refreshCatalog]
  );

  const normalizedSearchQuery = searchQuery.trim().toLowerCase();
  const matchesAgentSearch = useCallback(
    (agent: ManagedAgent) => {
      if (!normalizedSearchQuery) return true;
      return managedAgentSearchText(agent, i18n.language).includes(normalizedSearchQuery);
    },
    [i18n.language, normalizedSearchQuery]
  );

  const sortedOfficialAgents = useMemo(
    () =>
      officialAgents.toSorted((left, right) => {
        // Strategic partner: pin Kimi at the top.
        const leftIsKimi = left.backend === 'kimi';
        const rightIsKimi = right.backend === 'kimi';
        if (leftIsKimi !== rightIsKimi) {
          return leftIsKimi ? -1 : 1;
        }
        return left.name.localeCompare(right.name);
      }),
    [officialAgents]
  );
  const officialFilterStats = getAgentAvailabilityFilterStats(sortedOfficialAgents);
  const hasDsh = Boolean(hub && dshInstalled && !allAgents.some((a) => a.command === 'dsh' || a.backend === 'dsh'));
  const dshReady = Boolean(dsh?.installed && dsh.authenticated);
  const showDsh =
    hasDsh &&
    'deepseek harness dsh'.includes(normalizedSearchQuery) &&
    (agentFilter === 'all' || (agentFilter === 'available') === dshReady);
  const visibleOfficialAgents = filterAgentsByAvailability(
    sortedOfficialAgents.filter(matchesAgentSearch),
    agentFilter
  );
  const visibleCustomAgents = customAgents.filter(matchesAgentSearch);

  const openCustomAgentEditor = useCallback(() => {
    setEditingAgent(null);
    setEditorVisible(true);
  }, []);

  const openAgentConfig = useCallback(
    (agentId: string) => {
      navigate(`/settings/agent/${agentId}/repair`);
    },
    [navigate]
  );

  // Manual "test connection": runs the live ACP probe (initialize +
  // session/new) and refreshes the catalog so the card reflects the new
  // status immediately (F2-02: three states stay clickable, in-progress
  // feedback, recover-on-success).
  const handleTestConnection = useCallback(
    async (agentId: string) => {
      try {
        setTestingAgentId(agentId);
        const result = await ipcBridge.acpConversation.checkManagedAgentHealthById.invoke({ id: agentId });
        await refreshCatalog();
        switch (result.status) {
          case 'online':
            Message.success(t('settings.agentManagement.testConnectionOnline', { name: result.name }));
            break;
          case 'missing':
            Message.warning(t('settings.agentManagement.testConnectionMissing', { name: result.name }));
            break;
          case 'offline':
            // auth_required is offline-with-a-reason: surface the diagnostic
            // (which carries the "needs sign-in" guidance) when present.
            Message.warning(
              formatManagedAgentDiagnosticMessage(t, result) ||
                (result.last_check_error_code === 'auth_required'
                  ? t('settings.agentManagement.testConnectionAuth', { name: result.name })
                  : t('settings.agentManagement.testConnectionOffline', { name: result.name }))
            );
            break;
          default:
            break;
        }
      } catch (error) {
        console.error('test managed agent failed:', error);
        Message.error(t('settings.agentManagement.testConnectionError'));
      } finally {
        setTestingAgentId(null);
      }
    },
    [refreshCatalog, t]
  );

  return (
    <div data-testid='agent-management-page' className='flex flex-col gap-16px'>
      <SettingsPageHeader
        data-testid='agent-management-header'
        title={t('settings.agents', { defaultValue: 'Agents' })}
        description={<span>{t('settings.agentManagement.localAgentsDescription')}</span>}
        actions={
          <>
            {!isMobile && (
              <AionSearchInput
                className='w-200px max-w-full hidden md:flex'
                data-testid='input-search-agents'
                placeholder={t('settings.agentManagement.searchPlaceholder', { defaultValue: 'Search agents...' })}
                value={searchQuery}
                onChange={setSearchQuery}
              />
            )}
            <TalkToButlerButton
              label={t('settings.agentManagement.addCustomAgent', { defaultValue: 'Add custom Agent' })}
              chatLabel={t('settings.talkToButler.addViaChat', { defaultValue: 'Add via chat' })}
              onManual={openCustomAgentEditor}
              manualLabel={t('settings.talkToButler.addManually', { defaultValue: 'Add manually' })}
              prompt={t('settings.talkToButler.prompt.addCustomAgent', {
                defaultValue: 'Help me add a custom Agent.',
              })}
              data-testid='btn-add-custom-agent'
            />
          </>
        }
        tabs={[
          {
            key: 'all',
            label: t('settings.agentManagement.filterAll', { defaultValue: 'All' }),
            count: officialFilterStats.all + Number(hasDsh),
          },
          {
            key: 'available',
            label: t('settings.agentManagement.filterAvailable', { defaultValue: 'Available' }),
            count: officialFilterStats.available + Number(hasDsh && dshReady),
          },
          {
            key: 'unavailable',
            label: t('settings.agentManagement.filterUnavailable', { defaultValue: 'Unavailable' }),
            count: officialFilterStats.unavailable + Number(hasDsh && !dshReady),
          },
        ]}
        activeTab={agentFilter}
        onTabChange={(key) => setAgentFilter(key as AgentAvailabilityFilter)}
      />

      {isRefreshing ? (
        <div className='text-11px text-t-tertiary'>{t('settings.agentManagement.refreshingStatuses')}</div>
      ) : null}

      {/* Detected Agents section */}
      <div data-testid='agent-management-official-section'>
        <div className='settings-agent-list'>
          {showDsh && (
            <div className='flex gap-12px items-center flex-wrap p-12px' data-testid='dsh-agent'>
              <ToolMark id='dsh' size={26} />
              <div className='flex-1 min-w-0'>
                <strong className='text-14px font-500'>DeepSeek Harness · DSH</strong>
                <div className='text-12px text-t-secondary mt-4px'>
                  {[
                    dsh?.version && 'v' + dsh.version,
                    dsh?.authDetail?.split(' · ')[0],
                    dsh?.installed && !dsh.authenticated && labels.dshHint,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </div>
              </div>
              <Button size='small' loading={checkingDsh} onClick={() => void checkDsh()}>
                {t('common.refresh')}
              </Button>
              <Button size='small' type='outline' disabled={!dsh?.installed} onClick={() => hub?.startTool('dsh')}>
                {t('settings.openToolSession')}
              </Button>
            </div>
          )}
          {visibleOfficialAgents.map((agent) => (
            <AgentCard
              key={agent.id}
              type='official'
              agent={agent}
              boundAssistants={getBoundAssistants(agent, assistants)}
              onTestConnection={() => void handleTestConnection(agent.id)}
              onConfigure={() => openAgentConfig(agent.id)}
              isTesting={testingAgentId === agent.id}
            />
          ))}
          {!showDsh && visibleOfficialAgents.length === 0 && (
            <Typography.Text type='secondary' className='block py-16px text-center text-12px'>
              {normalizedSearchQuery
                ? t('settings.agentManagement.noSearchResults', { defaultValue: 'No matching agents.' })
                : t('settings.agentManagement.localAgentsEmpty')}
            </Typography.Text>
          )}
        </div>
      </div>

      {/* Custom Agents section */}
      <div data-testid='agent-management-custom-header' className='flex flex-col gap-2px'>
        <Typography.Text className='text-13px font-medium text-t-secondary block'>
          {t('settings.agentManagement.customAgents', { defaultValue: 'Custom Agents' })}
        </Typography.Text>
        <Typography.Text className='block text-12px text-t-tertiary'>
          {t('settings.agentManagement.customEmptyDescription')}
        </Typography.Text>
      </div>

      <AionModal
        variant='standard'
        className='settings-agent-editor'
        visible={editorVisible}
        onCancel={() => {
          setEditorVisible(false);
          setEditingAgent(null);
        }}
        header={{
          title: editingAgent
            ? t('settings.agentManagement.editCustomAgent')
            : t('settings.agentManagement.detectCustomAgent'),
          showClose: true,
        }}
        footer={null}
        contentStyle={{ padding: 0 }}
      >
        {/* Conditional mount + key unmounts the editor on close so the
            next `创建自定义 Agent` click always starts from a blank form.
            The inner useEffect([agent]) only resets when the `agent`
            reference changes; two consecutive `null` values would not
            retrigger it. */}
        {editorVisible && (
          <InlineAgentEditor
            key={editingAgent?.id ?? 'new'}
            agent={editingAgent}
            onSave={(agent) => void handleSaveCustomAgent(agent)}
            onCancel={() => {
              setEditorVisible(false);
              setEditingAgent(null);
            }}
          />
        )}
      </AionModal>

      <div data-testid='agent-management-custom-section'>
        <div className='settings-agent-list'>
          {visibleCustomAgents?.map((agent) => (
            <AgentCard
              key={agent.id}
              type='custom'
              agent={agent}
              boundAssistants={getBoundAssistants(agent, assistants)}
              onTestConnection={() => void handleTestConnection(agent.id)}
              onConfigure={() => openAgentConfig(agent.id)}
              isTesting={testingAgentId === agent.id}
              onEdit={() => {
                setEditingAgent(agent);
                setEditorVisible(true);
              }}
              onDelete={() => void handleDeleteCustomAgent(agent.id)}
              onToggle={(enabled) => void handleToggleCustomAgent(agent.id, enabled)}
            />
          ))}
          {visibleCustomAgents.length === 0 ? (
            <Typography.Text type='secondary' className='block py-12px text-center text-12px'>
              {normalizedSearchQuery
                ? t('settings.agentManagement.noSearchResults', { defaultValue: 'No matching agents.' })
                : t('settings.agentManagement.customEmpty')}
            </Typography.Text>
          ) : null}
        </div>
      </div>
    </div>
  );
};

export default LocalAgents;
