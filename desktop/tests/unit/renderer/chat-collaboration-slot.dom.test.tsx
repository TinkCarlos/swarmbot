import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { TChatConversation } from '@/common/config/storage';

const { acpChatMock, usePresetAssistantInfoMock } = vi.hoisted(() => ({
  acpChatMock: vi.fn(() => <div data-testid='mock-acp-chat' />),
  usePresetAssistantInfoMock: vi.fn(),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (k: string, opts?: { defaultValue?: string }) => opts?.defaultValue ?? k,
    i18n: { language: 'zh-CN' },
  }),
}));

vi.mock('react-router-dom', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('@/renderer/pages/conversation/components/ChatLayout', () => ({
  default: ({ children, headerExtra }: { children: React.ReactNode; headerExtra?: React.ReactNode }) => (
    <div data-testid='mock-chat-layout'>
      <div data-testid='mock-chat-header-extra'>{headerExtra}</div>
      {children}
    </div>
  ),
}));

vi.mock('@/renderer/pages/conversation/components/ChatSlider.tsx', () => ({
  default: () => <div data-testid='mock-chat-slider' />,
}));

vi.mock('@/renderer/pages/conversation/components/SingleChatEmptyState', () => ({
  default: () => <div data-testid='mock-empty-state' />,
}));

vi.mock('@/renderer/pages/cron', () => ({
  CronJobManager: () => <div data-testid='mock-cron' />,
}));

vi.mock('@/renderer/pages/conversation/platforms/acp/AcpChat', () => ({
  __esModule: true,
  default: (props: unknown) => acpChatMock(props),
}));

vi.mock('@/renderer/components/agent/AcpModelSelector', () => ({
  __esModule: true,
  default: () => <div data-testid='mock-acp-model-selector' />,
}));

vi.mock('@/renderer/components/agent/AcpRuntimeRestartButton', () => ({
  __esModule: true,
  default: () => <div data-testid='mock-acp-restart' />,
}));

vi.mock('@/renderer/pages/conversation/platforms/legacy/LegacyReadOnlyConversation', () => ({
  __esModule: true,
  default: () => <div data-testid='mock-legacy-conversation' />,
}));

vi.mock('@/renderer/hooks/agent/useAcpConfigOptions', () => ({
  classifyConfigSetError: () => 'failed',
  useAcpConfigOptions: () => ({
    thoughtLevel: undefined,
    setStatus: 'idle',
    setConfigOption: vi.fn(async () => ({})),
  }),
}));

vi.mock('@/renderer/pages/conversation/runtime/useConversationRuntimeView', () => ({
  useConversationRuntimeView: () => ({
    activeTurnId: undefined,
    markStopAcknowledged: vi.fn(),
  }),
}));

vi.mock('@/renderer/pages/conversation/hooks/useActiveLease', () => ({
  useActiveLease: vi.fn(),
}));

vi.mock('@/renderer/hooks/agent/usePresetAssistantInfo', () => ({
  resolveAssistantConfigId: () => undefined,
  usePresetAssistantInfo: (...args: unknown[]) => usePresetAssistantInfoMock(...args),
}));

vi.mock('@/renderer/hooks/context/LayoutContext', () => ({
  useLayoutContext: () => ({ isMobile: false }),
}));

vi.mock('@/renderer/pages/conversation/Preview', () => ({
  usePreviewContext: () => ({ openPreview: vi.fn() }),
}));

vi.mock('@/renderer/pages/team/hooks/TeamTabsContext', () => ({
  useTeamTabs: () => ({ activeSlotId: 'slot-a', switchTab: vi.fn() }),
}));

import ChatConversation from '@/renderer/pages/conversation/components/ChatConversation';
import TeamChatView from '@/renderer/pages/team/components/TeamChatView';

function makeConversation(
  id: string,
  type: TChatConversation['type'],
  extraOverrides?: Record<string, unknown>
): TChatConversation {
  return {
    id,
    user_id: 'user-1',
    name: `${type} chat ${id}`,
    type,
    model: {},
    extra: { workspace: '/tmp/ws', ...extraOverrides },
    status: 'finished',
    source: 'aionui',
    created_at: 1,
    modified_at: 1,
    pinned: false,
  } as TChatConversation;
}

describe('Native single-chat collaboration slot (DirectCollabSlot)', () => {
  let collabMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    usePresetAssistantInfoMock.mockReturnValue({ info: undefined, isLoading: false });
    acpChatMock.mockClear();

    collabMock = vi.fn(async (op: string, body: Record<string, unknown>) => {
      switch (op) {
        case 'listBots':
          return {
            ok: true as const,
            data: {
              bots: [
                {
                  id: 'bot-lead',
                  name: 'Lead',
                  agent: 'codex',
                  enabled: true,
                  routingPrompt: 'Lead',
                  permissionMode: 'agent',
                  createdAt: '2026-01-01',
                  updatedAt: '2026-01-01',
                },
                {
                  id: 'bot-peer',
                  name: 'Peer',
                  agent: 'pi',
                  enabled: true,
                  routingPrompt: 'Peer',
                  permissionMode: 'plan',
                  createdAt: '2026-01-01',
                  updatedAt: '2026-01-01',
                },
              ],
              pluginEnabled: true,
            },
          };
        case 'directHistory':
          return { ok: true as const, data: { items: [], nextCursor: null } };
        case 'enterCollaboration':
          return {
            ok: true as const,
            data: {
              active: body.active !== false,
              mode: 'delegate',
              hostRef: body.hostRef,
              rootGrantRef: 'grant-ref-1',
              grantEpoch: '1',
            },
          };
        case 'delegateSubmit':
          return {
            ok: true as const,
            data: {
              directTurnId: `d:turn-for-${String(body.hostRef)}`,
              operationId: 'op-1',
              kind: 'delegate',
              status: 'running',
              rootRunId: 'root-1',
              runId: 'run-1',
              runIds: ['run-1'],
            },
          };
        case 'directSnapshot':
          return {
            ok: true as const,
            data: {
              turn: {
                directTurnId: String(body.directTurnId),
                operationId: 'op-1',
                hostRef: 'conv-a',
                kind: 'delegate',
                projectId: '__unattributed__',
                status: 'completed',
                cancelEpoch: 0,
                revision: '2',
                startedMs: 1,
                updatedMs: 2,
              },
              dispatches: [],
              runs: [
                {
                  runId: 'run-1',
                  dispatchId: 'disp-1',
                  rootRunId: 'root-1',
                  botId: 'bot-lead',
                  status: 'completed',
                  terminalReceipt: { status: 'completed', reasonCode: 'DONE', summary: '协作完成结果' },
                },
              ],
              nodes: [],
              failureReports: [],
            },
          };
        case 'stopDirect':
          return {
            ok: true as const,
            data: { directTurnId: String(body.directTurnId), status: 'stopped', cancelEpoch: 1, revision: '3' },
          };
        default:
          return { ok: true as const, data: {} };
      }
    });

    window.swarm = {
      request: vi.fn(),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => []),
      catalog: vi.fn(async () => ({ agent: 'codex', source: 'stub', models: [], supportsReasoningEffort: false, supportsSpeedMode: false })),
      collab: collabMock as unknown as NonNullable<Window['swarm']>['collab'],
      listen: vi.fn(() => () => undefined),
    };
  });

  afterEach(() => {
    cleanup();
    delete window.swarm;
  });

  it.each(['acp', 'antigravity'] as const)(
    'renders exactly 1 collaboration trigger for normal %s single chat bound to conversation.id',
    (type) => {
      render(<ChatConversation conversation={makeConversation(`conv-${type}-1`, type)} />);
      const triggers = screen.getAllByTestId('direct-collab-trigger');
      expect(triggers).toHaveLength(1);
      expect(triggers[0].getAttribute('data-host-ref')).toBe(`conv-${type}-1`);
    }
  );

  it('does NOT render collaboration entry in TeamChatView, legacy read-only (incl. aionrs), hideSendBox, or missing window.swarm', () => {
    // 1. TeamChatView (both acp and aionrs)
    const { unmount: unmountTeamAcp } = render(
      <TeamChatView conversation={makeConversation('team-conv-1', 'acp')} team_id='team-1' slot_id='slot-1' />
    );
    expect(screen.queryByTestId('direct-collab-trigger')).toBeNull();
    unmountTeamAcp();

    const { unmount: unmountTeamAionrs } = render(
      <TeamChatView conversation={makeConversation('team-conv-2', 'aionrs')} team_id='team-1' slot_id='slot-2' />
    );
    expect(screen.queryByTestId('direct-collab-trigger')).toBeNull();
    unmountTeamAionrs();

    // 2. Legacy read-only conversation types (aionrs is now read-only legacy)
    for (const legacyType of ['aionrs', 'gemini', 'codex', 'openclaw-gateway', 'nanobot', 'remote'] as const) {
      const { unmount } = render(<ChatConversation conversation={makeConversation(`leg-${legacyType}`, legacyType)} />);
      expect(screen.queryByTestId('direct-collab-trigger'), legacyType).toBeNull();
      unmount();
    }

    // 3. hideSendBox=true suppresses trigger on acp
    const { unmount: unmountHiddenAcp } = render(
      <ChatConversation conversation={makeConversation('conv-acp-hidden', 'acp')} hideSendBox />
    );
    expect(screen.queryByTestId('direct-collab-trigger')).toBeNull();
    unmountHiddenAcp();

    // 4. window.swarm unavailable
    delete window.swarm;
    render(<ChatConversation conversation={makeConversation('conv-no-swarm', 'acp')} />);
    expect(screen.queryByTestId('direct-collab-trigger')).toBeNull();
  });

  it('binds hostRef strictly to active conversation.id, submits delegate task, drops stale responses, and cleans up lease on switch', async () => {
    let resolveSlowBots!: (value: unknown) => void;
    const baseImpl = collabMock.getMockImplementation()!;
    collabMock.mockImplementation((op: string, body: Record<string, unknown>, intentId?: string) => {
      if (op === 'directHistory' && body.hostRef === 'conv-a') {
        return new Promise((resolve) => {
          resolveSlowBots = resolve;
        });
      }
      return baseImpl(op, body, intentId);
    });

    const { rerender } = render(<ChatConversation conversation={makeConversation('conv-a', 'acp')} />);

    // Open delegation card on conv-a
    fireEvent.click(screen.getByTestId('direct-collab-trigger'));
    const cardA = await screen.findByTestId('direct-collab-card');
    expect(cardA.getAttribute('data-host-ref')).toBe('conv-a');

    await waitFor(() => expect(collabMock).toHaveBeenCalledWith('listBots', { includeDisabled: false }));

    // Enter task and submit delegation bound to conv-a
    const taskInput = screen.getByTestId('direct-collab-task');
    fireEvent.change(taskInput, { target: { value: '分析当前模块依赖' } });
    fireEvent.click(screen.getByTestId('direct-collab-submit'));

    await waitFor(() =>
      expect(collabMock).toHaveBeenCalledWith(
        'enterCollaboration',
        expect.objectContaining({ active: true, mode: 'delegate', hostRef: 'conv-a' })
      )
    );
    await waitFor(() =>
      expect(collabMock).toHaveBeenCalledWith(
        'delegateSubmit',
        expect.objectContaining({
          hostRef: 'conv-a',
          controllerRef: 'bot-lead',
          allowedBotIds: ['bot-lead', 'bot-peer'],
          task: '分析当前模块依赖',
        }),
        expect.any(String)
      )
    );
    await waitFor(() => expect(screen.getByTestId('direct-collab-status')).toBeTruthy());
    expect(screen.getByText('协作完成结果')).toBeTruthy();

    // Switch conversation from conv-a -> conv-b
    rerender(<ChatConversation conversation={makeConversation('conv-b', 'acp')} />);

    // Card closed, lease for conv-a released, new trigger strictly bound to conv-b
    expect(screen.queryByTestId('direct-collab-card')).toBeNull();
    expect(screen.getByTestId('direct-collab-trigger').getAttribute('data-host-ref')).toBe('conv-b');
    expect(collabMock).toHaveBeenCalledWith('enterCollaboration', {
      active: false,
      mode: 'delegate',
      hostRef: 'conv-a',
    });

    // Resolving stale conv-a directHistory promise must NOT leak conv-a history/card into conv-b
    resolveSlowBots({
      ok: true,
      data: {
        items: [
          {
            directTurnId: 'd:stale-from-a',
            operationId: 'op-stale',
            hostRef: 'conv-a',
            kind: 'delegate',
            projectId: '__unattributed__',
            status: 'completed',
            revision: '1',
            startedMs: 1,
            updatedMs: 2,
          },
        ],
      },
    });
    await Promise.resolve();
    expect(screen.queryByTestId('direct-collab-card')).toBeNull();
    expect(screen.queryByTestId('direct-collab-status')).toBeNull();
  });
});
