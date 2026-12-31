import React, { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { LayoutContext } from '@renderer/hooks/context/LayoutContext';
import CollaborationProvider from '@renderer/pages/swarm';
import { SessionPane, resetSwarmSessionUiState } from '@renderer/pages/swarm/SessionPane';
import { SoloOptions } from '@renderer/pages/swarm/native/SoloOptions';
import { CollaborationActions, QuickTools, Collaboration } from '@renderer/pages/swarm/native/Integration';
import {
  StartupAgentScanModal,
  selectNativeAgentsToProbe,
  type UnifiedAgentScanSnapshot,
} from '@renderer/pages/swarm/StartupAgentScanModal';
import { Manage } from '@renderer/pages/swarm/manage';
import { validate, type Draft } from '@renderer/pages/swarm/manage/botConfig';
import { useLabels } from '@renderer/pages/swarm/manage/labels';
import type {
  Agent,
  CollabOp,
  CollabReply,
  ReviewOp,
  ReviewReply,
  SlashCommandCatalog,
  State,
} from '@renderer/pages/swarm/types';

vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (k: string) => k, i18n: { language: 'zh-CN' } }),
}));

vi.mock('@xterm/xterm', () => {
  class MockXTerm {
    cols = 80;
    rows = 24;
    open(host: HTMLElement) {
      const box = document.createElement('div');
      box.className = 'xterm';
      host.appendChild(box);
    }
    loadAddon() {}
    write(_chunk: Uint8Array, cb?: () => void) {
      cb?.();
    }
    writeln() {}
    onData() {
      return { dispose() {} };
    }
    onResize() {
      return { dispose() {} };
    }
    focus() {}
    dispose() {}
  }
  return { Terminal: MockXTerm };
});

vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class MockFitAddon {
    fit() {}
  },
}));

const SHA_A = 'a'.repeat(64);
const SHA_B = 'b'.repeat(64);

function makeState(): State {
  return {
    projects: [
      { id: 'proj-1', name: 'SwarmBot', path: '/tmp/swarmbot', identity: '1:100', pinned: false, removed: false },
    ],
    bots: [
      {
        id: 'lead',
        name: '群主',
        agent: 'codex',
        model: 'gpt-5',
        enabled: true,
        routingPrompt: '统筹',
        permissionMode: 'agent',
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt: '2026-01-01T00:00:00Z',
      },
      {
        id: 'coder',
        name: '后端开发',
        agent: 'acp',
        model: 'acp-default',
        enabled: true,
        routingPrompt: '直派开发',
        permissionMode: 'full',
        cliCommand: '/usr/local/bin/acp-agent',
        useAcp: true,
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt: '2026-01-01T00:00:00Z',
      },
    ],
    groups: [
      {
        id: 'grp-1',
        name: '核心群',
        ownerId: 'lead',
        memberIds: ['coder'],
        projectId: 'proj-1',
        activeTurnId: 'turn-1',
        binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
      },
      {
        id: 'grp-2',
        name: '档案群',
        ownerId: 'lead',
        memberIds: ['coder'],
        projectId: 'proj-1',
        binding: { groupId: 'grp-2', bindingEpoch: 'ep-2', directoryIdentity: 'dev-ino:v1:1:100' },
      },
    ],
    sessions: [
      {
        id: 'sess-grp-1',
        title: '核心群',
        kind: 'group',
        targetId: 'grp-1',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'done',
        messages: [
          { role: 'user', name: '我', text: '检查构建', at: 1700000000000, turnId: 'turn-1', seq: '1' },
        ],
      },
      {
        id: 'sess-grp-2',
        title: '档案群',
        kind: 'group',
        targetId: 'grp-2',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        unread: true,
        status: 'done',
        messages: [
          {
            role: 'assistant',
            name: '后端开发',
            text: '定位目标：Cargo.toml 依赖已核对',
            at: 1700000005000,
            turnId: 'turn-2',
            seq: '22',
            runId: 'run-g2',
          },
        ],
      },
      {
        id: 'sess-bot-1',
        title: '后端开发直派',
        kind: 'bot',
        targetId: 'coder',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'done',
        messages: [
          { role: 'user', name: '我', text: '修改 README.md', at: 1700000010000, turnId: 'd:turn-1' },
          {
            role: 'assistant',
            name: '后端开发',
            text: '直派完成',
            at: 1700000015000,
            turnId: 'd:turn-1',
            runId: 'd-run-1',
            rootRunId: 'd-run-1',
            patchId: 'd-run-1',
            status: 'completed',
            counts: { added: 2, removed: 1 },
            changedPaths: ['README.md'],
          },
        ],
      },
      {
        id: 'sess-solo-pi',
        title: 'Pi 工具',
        kind: 'solo',
        targetId: 'pi',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'idle',
        messages: [],
      },
      {
        id: 'sess-solo-unsupported',
        title: 'ACP 工具',
        kind: 'solo',
        targetId: 'acp',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'idle',
        messages: [],
      },
    ],
  };
}

describe('M5 Workbench Features (Slash Menu, Cross-Group Locate, Direct Review, F-14 & OpsPanels)', () => {
  beforeEach(() => {
    resetSwarmSessionUiState();
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('discovers real / commands and skill:<name> in solo sessions, executes them via in-app GUI without PTY hijack, and blocks plain-text slash leaks', async () => {
    const state = makeState();
    const sendMock = vi.fn(async () => true);
    const errorMock = vi.fn();
    const startMock = vi.fn();
    const nativeOpenMock = vi.fn(async () => 'term-key-1');
    const agentAuthMock = vi.fn(async (agent: Agent, action: { action: string; provider?: string; apiKey?: string }) => {
      if (action.action === 'saveApiKey') {
        return {
          ok: true as const,
          message: '凭据已保存并刷新状态',
          status: {
            agent: 'pi' as const,
            installed: true,
            authenticated: true,
            version: '1.11.0',
            authDetail: '1 provider configured',
            supportsApiKey: true,
            supportsBrowserLogin: false,
            supportsLogout: true,
            providers: [{ id: action.provider || 'openrouter', name: 'OpenRouter', authType: 'api_key' as const, configured: true, source: 'API Key' }],
          },
        };
      }
      return {
        ok: true as const,
        status: {
          agent: 'pi' as const,
          installed: true,
          authenticated: false,
          version: '1.11.0',
          authDetail: 'No models available',
          supportsApiKey: true,
          supportsBrowserLogin: false,
          supportsLogout: true,
          providers: [{ id: 'openrouter', name: 'OpenRouter', authType: 'api_key' as const, configured: false }],
        },
      };
    });
    const commandsMock = vi.fn(async (agent: Agent): Promise<SlashCommandCatalog> => {
      if (agent === 'pi') {
        return {
          agent: 'pi',
          supported: true,
          commands: [
            { name: 'login', description: 'Configure provider authentication', source: 'native', kind: 'execute' },
            { name: 'new', description: 'Start a new Pi session', source: 'native', kind: 'execute' },
            { name: 'model', description: 'Switch Pi model', source: 'native', kind: 'execute' },
            { name: 'skill:ponytail', description: 'Minimal code skill', source: 'skill', kind: 'insert', hint: '<task>' },
          ],
        };
      }
      return {
        agent,
        supported: false,
        reason: 'ACP 未启动协议命令清单',
        commands: [],
      };
    });

    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: state })),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: nativeOpenMock as unknown as NonNullable<Window['swarm']>['nativeOpen'],
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['pi', 'acp']),
      catalog: vi.fn(async () => ({ agent: 'pi', models: [] })),
      commands: commandsMock,
      agentAuth: agentAuthMock as unknown as NonNullable<Window['swarm']>['agentAuth'],
      listen: vi.fn(() => () => undefined),
    };

    const drafts = new Map<string, string>();
    const { rerender } = render(
      <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
        <SessionPane
          data={state}
          pane={{ key: 'p1', tabs: ['sess-solo-pi', 'sess-solo-unsupported'], current: 'sess-solo-pi' }}
          installed={['pi', 'acp']}
          request={vi.fn(async () => undefined)}
          current
          select={vi.fn()}
          close={vi.fn()}
          split={vi.fn()}
          expand={vi.fn()}
          solo={false}
          canExpand={false}
          start={startMock}
          manage={vi.fn()}
          loading={false}
          refresh={vi.fn()}
          drafts={drafts}
          pending={new Set()}
          send={sendMock}
          error={errorMock}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </LayoutContext.Provider>
    );

    await waitFor(() => expect(commandsMock).toHaveBeenCalledWith('pi', '/tmp/swarmbot'));

    const input = screen.getByPlaceholderText('输入消息...') as HTMLTextAreaElement;

    // Pasting /new must NOT immediately open PTY
    fireEvent.paste(input, { clipboardData: { getData: () => '/new' } });
    expect(nativeOpenMock).not.toHaveBeenCalled();

    // Typing / opens real SlashCommandMenu and supports skill:<name> filtering with colon
    fireEvent.change(input, { target: { value: '/skill:pony' } });
    const menu = await screen.findByTestId('solo-slash-menu');
    expect(menu.textContent).toContain('/skill:ponytail');
    expect(nativeOpenMock).not.toHaveBeenCalled();

    // Pressing Tab on insert command puts "/skill:ponytail " into draft without sending or opening PTY
    fireEvent.keyDown(input, { key: 'Tab' });
    expect(input.value).toBe('/skill:ponytail ');
    expect(sendMock).not.toHaveBeenCalled();
    expect(nativeOpenMock).not.toHaveBeenCalled();

    // A provider argument keeps explicit configuration inline. Bare /login uses Pi's selector.
    fireEvent.change(input, { target: { value: '/login openrouter' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    const authModal = await screen.findByTestId('agent-auth-modal');
    await waitFor(() => expect(authModal.textContent).toContain('OpenRouter'));
    expect(nativeOpenMock).not.toHaveBeenCalled();
    expect(sendMock).not.toHaveBeenCalled();

    // Save API key directly inside graphical modal
    fireEvent.change(within(authModal).getByLabelText('API Key'), { target: { value: 'sk-test-key' } });
    fireEvent.click(within(authModal).getByRole('button', { name: '保存' }));
    await waitFor(() =>
      expect(agentAuthMock).toHaveBeenCalledWith('pi', { action: 'saveApiKey', provider: 'openrouter', apiKey: 'sk-test-key' })
    );
    fireEvent.click(screen.getByRole('button', { name: '完成' }));

    // Typing /new opens a fresh in-app session tab via start(), never PTY or model message
    fireEvent.change(input, { target: { value: '/new' } });
    await screen.findByTestId('solo-slash-menu');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(startMock).toHaveBeenCalledWith('solo', 'pi');
    expect(nativeOpenMock).not.toHaveBeenCalled();
    expect(sendMock).not.toHaveBeenCalled();

    // Unknown /does-not-exist command -> blocked from sending to model
    fireEvent.change(input, { target: { value: '/does-not-exist' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(sendMock).not.toHaveBeenCalled();
    expect(errorMock).toHaveBeenCalled();

    // Unsupported tool session: typing / shows unavailability and never sends /help as chat message
    errorMock.mockClear();
    rerender(
      <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
        <SessionPane
          data={state}
          pane={{ key: 'p1', tabs: ['sess-solo-pi', 'sess-solo-unsupported'], current: 'sess-solo-unsupported' }}
          installed={['pi', 'acp']}
          request={vi.fn(async () => undefined)}
          current
          select={vi.fn()}
          close={vi.fn()}
          split={vi.fn()}
          expand={vi.fn()}
          solo={false}
          canExpand={false}
          start={vi.fn()}
          manage={vi.fn()}
          loading={false}
          refresh={vi.fn()}
          drafts={drafts}
          pending={new Set()}
          send={sendMock}
          error={errorMock}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </LayoutContext.Provider>
    );
    await waitFor(() => expect(commandsMock).toHaveBeenCalledWith('acp', '/tmp/swarmbot'));
    const acpInput = screen.getByPlaceholderText('输入消息...') as HTMLTextAreaElement;
    fireEvent.change(acpInput, { target: { value: '/help' } });
    await screen.findByTestId('solo-slash-menu');
    expect(screen.getByTestId('solo-slash-menu').textContent).toContain('ACP 未启动协议命令清单');
    fireEvent.keyDown(acpInput, { key: 'Enter' });
    expect(sendMock).not.toHaveBeenCalled();
    expect(errorMock).toHaveBeenCalled();
  });

  it('paginates cross-group search until complete, handles HIT_GONE safely, and locates + highlights target group turn without altering drafts/unread', async () => {
    const state = makeState();
    const requestMock = vi.fn(async (op: string) => ({ ok: true as const, data: state, createdId: op === 'createSession' ? 'new-1' : undefined }));
    const reviewCalls: Array<{ op: ReviewOp; body: Record<string, unknown> }> = [];
    let locateMode: 'gone' | 'ok' = 'gone';

    const reviewMock = vi.fn(async (op: ReviewOp, body: Record<string, unknown>): Promise<ReviewReply> => {
      reviewCalls.push({ op, body });
      if (op === 'searchHistory') {
        if (!body.cursor) {
          return {
            ok: true,
            data: {
              items: [],
              next: 'cur-page-2',
              complete: false,
            },
          };
        }
        return {
          ok: true,
          data: {
            items: [
              {
                key: { groupId: 'grp-2', turnId: 'turn-2', messageId: 'msg-22', seq: '22' },
                groupName: '档案群',
                senderName: '后端开发',
                createdAtMs: 1700000005000,
                runId: 'run-g2',
                snippet: '定位目标：Cargo.toml 依赖已核对',
                hitRange: [5, 15],
                bodySha: SHA_B,
              },
            ],
            next: null,
            complete: true,
          },
        };
      }
      if (op === 'locateHit') {
        if (locateMode === 'gone') {
          return { ok: false, code: 'HIT_GONE', error: '原命中消息已不可用' };
        }
        return {
          ok: true,
          data: {
            group: { id: 'grp-2', name: '档案群' },
            selectedTurn: {
              turn: { id: 'turn-2', groupId: 'grp-2', status: 'completed' },
              dispatches: [],
              runs: [],
            },
            anchor: {
              seq: '22',
              id: 'msg-22',
              turnId: 'turn-2',
              senderType: 'bot',
              senderName: '后端开发',
              msgKind: 'text',
              contentMd: '定位目标：Cargo.toml 依赖已核对',
              runId: 'run-g2',
            },
            beforeContext: [],
            afterContext: [],
            hitBlock: { offset: 0, text: '定位目标：Cargo.toml 依赖已核对', next: null, length: 30, bodySha: SHA_B },
          },
        };
      }
      return { ok: true, data: {} };
    });

    window.swarm = {
      request: requestMock as unknown as NonNullable<Window['swarm']>['request'],
      review: reviewMock as unknown as NonNullable<Window['swarm']>['review'],
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['codex']),
      catalog: vi.fn(async () => ({ agent: 'codex', models: [] })),
      listen: vi.fn(() => () => undefined),
    };

    localStorage.setItem(
      'swarm.workbench.v1',
      JSON.stringify({ focus: 'first', panes: [{ key: 'first', tabs: ['sess-grp-1'], current: 'sess-grp-1' }] })
    );

    const { Collaboration } = await import('@renderer/pages/swarm/native/Integration');
    const Host = () => {
      const ctx = React.useContext(Collaboration);
      return (
        <div>
          {ctx?.sidebar}
          {ctx?.stage}
        </div>
      );
    };

    render(
      <MemoryRouter initialEntries={['/workbench']}>
        <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
          <CollaborationProvider>
            <Host />
          </CollaborationProvider>
        </LayoutContext.Provider>
      </MemoryRouter>
    );

    await screen.findByPlaceholderText('输入消息，输入 @ 选择成员');
    const composer = screen.getByPlaceholderText('输入消息，输入 @ 选择成员') as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: '未发送草稿保留' } });

    const searchInput = screen.getByPlaceholderText('搜索会话和工作区');
    fireEvent.change(searchInput, { target: { value: 'Cargo.toml' } });

    // Page 1 returns empty with complete=false & cursor -> must show load more and NOT "无匹配消息"
    const loadMoreBtn = await screen.findByTestId('cross-group-load-more');
    expect(screen.queryByText('跨群历史中无匹配消息')).toBeNull();

    // Load page 2 -> shows cross-group hit
    fireEvent.click(loadMoreBtn);
    const hitBtn = await screen.findByTestId('cross-group-hit');
    expect(hitBtn.textContent).toContain('档案群');
    expect(hitBtn.textContent).toContain('Cargo.toml');

    // First click returns HIT_GONE -> removes hit, shows notice, stays on 核心群 with draft intact
    fireEvent.click(hitBtn);
    await waitFor(() => expect(screen.queryByTestId('cross-group-hit')).toBeNull());
    expect(screen.getByRole('alert').textContent).toContain('无法定位');
    expect((screen.getByPlaceholderText('输入消息，输入 @ 选择成员') as HTMLTextAreaElement).value).toBe('未发送草稿保留');

    // Trigger search again with locateMode = 'ok' -> switches to 档案群, highlights message, preserves unread
    locateMode = 'ok';
    fireEvent.change(searchInput, { target: { value: 'Cargo.toml ' } });
    fireEvent.change(searchInput, { target: { value: 'Cargo.toml' } });
    const loadMore2 = await screen.findByTestId('cross-group-load-more');
    fireEvent.click(loadMore2);
    const hitBtn2 = await screen.findByTestId('cross-group-hit');
    fireEvent.click(hitBtn2);

    await waitFor(() => {
      const highlighted = document.querySelector('article[data-highlighted="true"]');
      expect(highlighted).toBeTruthy();
      expect(highlighted?.textContent).toContain('Cargo.toml 依赖已核对');
    });
    expect(requestMock.mock.calls.some((c) => c[0] === 'updateSessions')).toBe(false);
  });

  it('opens ReviewDrawer in direct bot mode without groupId, supports direct patch & Markdown delivery export', async () => {
    const state = makeState();
    const reviewCalls: Array<{ op: ReviewOp; body: Record<string, unknown> }> = [];
    const collabCalls: Array<{ op: CollabOp; body: Record<string, unknown> }> = [];

    const reviewMock = vi.fn(async (op: ReviewOp, body: Record<string, unknown>): Promise<ReviewReply> => {
      reviewCalls.push({ op, body });
      if (op === 'changes') {
        return {
          ok: true,
          data: {
            items: [
              {
                runKey: { directTurnId: 'd:turn-1', runId: 'd-run-1' },
                dispatchId: 'd-disp-1',
                botId: 'coder',
                slotEpoch: 1,
                originalStatus: 'completed',
                publication: 'notRecorded',
                availability: 'available',
                revision: 'rev-direct-1',
                files: [{ relativePath: 'README.md', oldExists: true, newExists: true, kind: 'modified', counts: { added: 2, removed: 1 } }],
              },
            ],
            next: null,
            complete: true,
          },
        };
      }
      if (op === 'workspacePatch') {
        if (body.action === 'prepare') {
          return {
            ok: true,
            data: {
              runId: 'd-run-1',
              patchId: 'd-run-1',
              revision: 'rev-direct-1',
              sha256: SHA_A,
              changedPaths: ['README.md'],
              originalStatus: 'completed',
              canApply: true,
              reviewId: 'direct-rev-1',
              expiresInMs: 300000,
              applySeq: '1',
            },
          };
        }
        return {
          ok: true,
          data: { runId: 'd-run-1', patchId: 'd-run-1', publication: 'applied', applySeq: '1', deduplicated: false },
        };
      }
      throw new Error(`Unexpected group-only review op ${op} in direct mode`);
    });

    const collabMock = vi.fn(async (op: CollabOp, body: Record<string, unknown>): Promise<CollabReply> => {
      collabCalls.push({ op, body });
      if (op === 'directSnapshot') {
        return {
          ok: true,
          data: {
            turn: {
              directTurnId: 'd:turn-1',
              operationId: 'op-1',
              kind: 'direct',
              projectId: 'proj-1',
              status: 'completed',
              cancelEpoch: 0,
              revision: '1',
              startedMs: 1700000010000,
              updatedMs: 1700000015000,
            },
            dispatches: [
              { id: 'd-disp-1', turnId: 'd:turn-1', planOrder: 0, phase: 'member', modelKey: 'acp-default', rootBotId: 'coder', dispatchState: 'settled' },
            ],
            runs: [
              {
                runId: 'd-run-1',
                dispatchId: 'd-disp-1',
                rootRunId: 'd-run-1',
                botId: 'coder',
                status: 'completed',
                terminalReceipt: { status: 'completed', reasonCode: 'WORKBENCH_DONE', summary: '直派已完成' },
                drainReceipt: { verdict: 'tree_exited' },
                handoff: { status: 'done', summary: 'README.md 已修改' },
              },
            ],
            nodes: [
              { runId: 'd-run-1', parentRunId: null, botId: 'coder', status: 'completed', current: true },
            ],
            failureReports: [],
          },
        };
      }
      if (op === 'workbenchDelivery') {
        if (body.action === 'preview') {
          return {
            ok: true,
            data: {
              directTurnId: 'd:turn-1',
              patchId: 'deliv-1',
              sha256: SHA_B,
              path: '/tmp/swarmbot/SwarmBot-direct-dturn1.md',
              patch: '# SwarmBot 直派交付\n+直派已完成',
            },
          };
        }
        return {
          ok: true,
          data: { path: '/tmp/swarmbot/SwarmBot-direct-dturn1.md', deduplicated: false },
        };
      }
      return { ok: true, data: {} };
    });

    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: state })),
      review: reviewMock as unknown as NonNullable<Window['swarm']>['review'],
      collab: collabMock as unknown as NonNullable<Window['swarm']>['collab'],
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['codex']),
      catalog: vi.fn(async () => ({ agent: 'codex', models: [] })),
      listen: vi.fn(() => () => undefined),
    };

    render(
      <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
        <SessionPane
          data={state}
          pane={{ key: 'p1', tabs: ['sess-bot-1'], current: 'sess-bot-1' }}
          installed={['codex']}
          request={vi.fn(async () => undefined)}
          current
          select={vi.fn()}
          close={vi.fn()}
          split={vi.fn()}
          expand={vi.fn()}
          solo={false}
          canExpand={false}
          start={vi.fn()}
          manage={vi.fn()}
          loading={false}
          refresh={vi.fn()}
          drafts={new Map()}
          pending={new Set()}
          send={vi.fn(async () => true)}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </LayoutContext.Provider>
    );

    const triggers = screen.getByTestId('review-drawer-triggers');
    expect(within(triggers).queryByRole('button', { name: '文件' })).toBeNull();
    expect(within(triggers).getByRole('button', { name: '变更' })).toBeTruthy();
    expect(within(triggers).getByRole('button', { name: '协作拓扑' })).toBeTruthy();
    expect(within(triggers).getByRole('button', { name: '运行收据' })).toBeTruthy();
    expect(screen.getByTestId('message-review-meta')).toBeTruthy();

    // Open Changes tab in direct mode -> calls changes({ directTurnId }) & directSnapshot({ directTurnId }), NO groupId
    fireEvent.click(within(triggers).getByRole('button', { name: '变更' }));
    const runCard = await screen.findByTestId('change-run-card');
    expect(reviewCalls.some((c) => c.op === 'changes' && c.body.directTurnId === 'd:turn-1' && !('groupId' in c.body))).toBe(true);
    expect(collabCalls.some((c) => c.op === 'directSnapshot' && c.body.directTurnId === 'd:turn-1')).toBe(true);
    expect(reviewCalls.some((c) => c.op === 'readSnapshot' || c.op === 'readFailureReports' || c.op === 'runEvents')).toBe(false);

    // Prepare & confirm direct patch
    fireEvent.click(within(runCard).getByRole('button', { name: '应用整份补丁' }));
    const patchModal = await screen.findByTestId('patch-approval-modal');
    fireEvent.click(within(patchModal).getByRole('button', { name: '确认发布整份补丁' }));
    await screen.findByTestId('patch-applied-banner');
    expect(
      reviewCalls.some(
        (c) =>
          c.op === 'workspacePatch' &&
          c.body.action === 'confirm' &&
          c.body.directTurnId === 'd:turn-1' &&
          !('groupId' in c.body)
      )
    ).toBe(true);
    fireEvent.click(within(patchModal).getByRole('button', { name: '关闭标签页' }));

    // Export Markdown (Delivery)
    fireEvent.click(screen.getByTestId('export-markdown-btn'));
    const delivModal = await screen.findByTestId('delivery-export-modal');
    fireEvent.click(within(delivModal).getByRole('button', { name: '确认写入交付文件' }));
    await screen.findByTestId('delivery-export-success');
    expect(
      collabCalls.some(
        (c) => c.op === 'workbenchDelivery' && c.body.action === 'confirm' && c.body.directTurnId === 'd:turn-1'
      )
    ).toBe(true);
    fireEvent.click(within(delivModal).getByRole('button', { name: '关闭标签页' }));

    // Topology & Receipts tabs render DirectSnapshot data without calling group-only ops
    fireEvent.click(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '协作拓扑' }));
    await screen.findByTestId('topology-node');
    fireEvent.click(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '运行收据' }));
    const receipts = await screen.findByTestId('receipts-tab');
    expect(receipts.textContent).toContain('WORKBENCH_DONE');
    expect(reviewCalls.some((c) => c.op === 'readSnapshot' || c.op === 'readFailureReports' || c.op === 'runEvents')).toBe(false);
  });

  it('validates all F-14 Bot fields and exercises OpsPanels (health, settings/GC, import, onboarding, access, update, stopSelection)', async () => {
    const state = makeState();
    const requestMock = vi.fn(async () => undefined);
    const collabCalls: Array<{ op: CollabOp; body: Record<string, unknown> }> = [];
    const collabMock = vi.fn(async (op: CollabOp, body: Record<string, unknown>): Promise<CollabReply> => {
      collabCalls.push({ op, body });
      switch (op) {
        case 'workbenchHealth':
          return {
            ok: true,
            data: {
              health: [{ id: 'coder', name: '后端开发', agent: 'acp', enabled: true, path: '/usr/local/bin/acp-agent', pathStatus: '找到可执行文件', loginStatus: '已配置', permissionMode: 'full' }],
            },
          };
        case 'workbenchAgentOptions':
          return {
            ok: true,
            data: {
              agents: [{ agent: 'acp', supportsContextWindow: false, supportsReasoningEffort: true, supportsSpeedMode: false, supportsMcpBridge: true }],
              permissionModes: ['chat', 'plan', 'ask', 'agent', 'full'],
              seatbeltProfiles: ['off', 'read_only', 'workspace_write'],
            },
          };
        case 'workbenchUpdateSettings':
          return {
            ok: true,
            data: {
              settings: { pluginEnabled: true, locale: 'zh', theme: 'system', autoUpdate: false, maxConcurrentGlobal: 20, maxConcurrentPerEngine: 6, maxConcurrentPerBot: 5, maxRunsRetained: 500, revision: '4' },
              affectedBotsCount: 0,
              cancelledRunIds: [],
            },
          };
        case 'workbenchDiagnose':
          if (body.runGc === false) {
            return {
              ok: true,
              data: {
                dryRun: true,
                diagnostics: { sqliteVersion: '3.45.0', journalMode: 'wal', synchronous: 1, foreignKeys: false, activeTrees: 0, totalTrees: 3, retention: 500 },
                gcPreview: { eligibleTrees: 2, protectedTrees: 1, eligibleRuns: 2, eligibleAssets: 1, token: 'gc-tok-1', fingerprint: SHA_A },
              },
            };
          }
          return { ok: true, data: { dryRun: false, gcResult: { collectedTrees: 2, protectedTrees: 1, removedPrivateDirs: 2 } } };
        case 'workbenchImportPreview':
          return {
            ok: true,
            data: {
              found: true,
              batchId: 'imp-1',
              sourceSha: SHA_A,
              localRev: '2',
              rows: [{ number: 1, id: 'agy-bot', name: 'AgyBot', agent: 'codex', permissionMode: 'agent', status: 'ready' }],
            },
          };
        case 'workbenchImportApply':
          return {
            ok: true,
            data: {
              batchId: 'imp-1',
              status: 'applied',
              importedCount: 1,
              skippedConflictCount: 0,
              skippedInvalidCount: 0,
              rows: [{ number: 1, id: 'agy-bot', name: 'AgyBot', status: 'imported' }],
            },
          };
        case 'workbenchAccess':
          return {
            ok: true,
            data: body.action === 'open'
              ? { enabled: true, imEnabled: false, origin: 'https://swarm.local', proxySeen: false, loginCode: '654321', expiresInSeconds: 120 }
              : { enabled: false, imEnabled: false },
          };
        case 'workbenchUpdate':
          return { ok: false, code: 'UNAVAILABLE', error: '未配置独立更新源，保留当前版本 swarmbot-v5' };
        case 'stopSelection':
          if (body.confirm === false) {
            return { ok: true, data: { confirmed: false, selectionDigest: 'digest-123456', kind: 'all', roots: ['r1'], nodeCount: 2, activeCount: 1 } };
          }
          return { ok: true, data: { confirmed: true, selectionDigest: 'digest-123456', stopId: 'stop-1', cancelledRunIds: ['r1'] } };
        default:
          return { ok: true, data: {} };
      }
    });

    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: state })),
      collab: collabMock as unknown as NonNullable<Window['swarm']>['collab'],
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['codex']),
      catalog: vi.fn(async () => ({ agent: 'codex', models: [] })),
      listen: vi.fn(() => () => undefined),
    };

    // Unit check validate() with F-14 fields
    const LabelProbe = () => {
      const t = useLabels();
      const base: Draft = {
        name: 'ACP Full Bot',
        agent: 'acp',
        enabled: true,
        routingPrompt: '任务路由',
        permissionMode: 'full',
        cliCommand: '/usr/local/bin/acp',
        extraArgs: ['--model', 'claude-4'],
        useAcp: true,
        fallbackBotIds: ['lead'],
        maxTotalTokens: 100000,
        tokenWarningThreshold: 80000,
        seatbeltProfile: 'workspace_write',
        sessionPersistence: true,
        warmPool: false,
      };
      const okMsg = validate(base, t, true);
      const unconfirmedMsg = validate(base, t, false);
      const badCmdMsg = validate({ ...base, cliCommand: 'relative/cmd && rm -rf /' }, t, true);
      const badArgsMsg = validate({ ...base, extraArgs: ['--yolo'] }, t, true);
      return (
        <div data-testid='validate-probe'>
          {JSON.stringify({ ok: okMsg ?? null, unconfirmed: Boolean(unconfirmedMsg), badCmd: Boolean(badCmdMsg), badArgs: Boolean(badArgsMsg) })}
        </div>
      );
    };

    render(
      <>
        <LabelProbe />
        <Manage mode='bots' data={state} onClose={vi.fn()} onRefresh={vi.fn()} request={requestMock} onStart={vi.fn()} />
      </>
    );

    expect(screen.getByTestId('validate-probe').textContent).toBe(
      JSON.stringify({ ok: null, unconfirmed: true, badCmd: true, badArgs: true })
    );

    // ACP + full bot is enabled & ready (no legacy "不支持" lock)
    expect(screen.getByText('后端开发')).toBeTruthy();

    // Open New Bot drawer -> verify full permission confirmation requirement & F-14 fields
    fireEvent.click(screen.getByRole('button', { name: '新建 Bot' }));
    fireEvent.change(screen.getByLabelText('Bot 名称 *'), { target: { value: 'New ACP' } });
    fireEvent.change(screen.getByLabelText('分工说明 *'), { target: { value: 'Execute ACP tasks' } });

    // Switch to Model & permissions tab
    fireEvent.click(screen.getByRole('tab', { name: '模型与权限' }));
    fireEvent.change(screen.getByLabelText('自定义命令路径（绝对路径）'), {
      target: { value: '/usr/local/bin/my-acp' },
    });
    fireEvent.change(screen.getByLabelText('额外参数（每行一个）'), {
      target: { value: '--strict\n--json' },
    });
    fireEvent.click(screen.getByLabelText('启用 ACP 协议桥接'));

    // Switch to Advanced tab -> verify fallback/budget/seatbelt/persistence/warmPool are unlocked
    fireEvent.click(screen.getByRole('tab', { name: '高级设置' }));
    const maxTokInput = screen.getByLabelText('Token 上限') as HTMLInputElement;
    expect(maxTokInput.disabled).toBe(false);
    fireEvent.change(maxTokInput, { target: { value: '50000' } });

    // Save bot
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => expect(requestMock).toHaveBeenCalledWith('createBot', expect.anything()));
    const savedPayload = requestMock.mock.calls[0][1] as { bot: Record<string, unknown> };
    expect(savedPayload.bot).toMatchObject({
      name: 'New ACP',
      cliCommand: '/usr/local/bin/my-acp',
      extraArgs: ['--strict', '--json'],
      useAcp: true,
      maxTotalTokens: 50000,
    });

    // Switch to OpsPanels tab inside Manage
    fireEvent.click(screen.getByText('运维与管理'));
    await screen.findByTestId('ops-panels');

    // Health & Agent Options
    fireEvent.click(screen.getByRole('button', { name: '检查 Bot 健康' }));
    await screen.findByTestId('ops-health-list');
    fireEvent.click(screen.getByRole('button', { name: '刷新引擎能力' }));
    await screen.findByTestId('ops-agent-options');

    // Settings & GC
    fireEvent.click(screen.getByRole('tab', { name: '设置与诊断 GC' }));
    fireEvent.click(screen.getByTestId('ops-execution-v5-switch'));
    fireEvent.click(screen.getByRole('button', { name: '保存全局设置' }));
    await screen.findByTestId('ops-settings-result');
    expect(
      collabCalls.some(
        (c) =>
          c.op === 'workbenchUpdateSettings' &&
          c.body.executionV5 === true &&
          c.body.groupEngineV2 === true &&
          c.body.dispatchV4 === true &&
          c.body.executionV4 === true &&
          !('pluginEnabled' in c.body) &&
          !('maxConcurrentGlobal' in c.body)
      )
    ).toBe(true);
    // Turning executionV5 OFF must NOT send groupEngineV2/dispatchV4/executionV4 overrides
    fireEvent.click(screen.getByTestId('ops-execution-v5-switch'));
    fireEvent.click(screen.getByRole('button', { name: '保存全局设置' }));
    await waitFor(() =>
      expect(
        collabCalls.some(
          (c) =>
            c.op === 'workbenchUpdateSettings' &&
            c.body.executionV5 === false &&
            !('groupEngineV2' in c.body) &&
            !('dispatchV4' in c.body) &&
            !('executionV4' in c.body)
        )
      ).toBe(true)
    );
    fireEvent.click(screen.getByRole('button', { name: '诊断预览 (Dry Run)' }));
    await screen.findByTestId('ops-diagnose-result');
    fireEvent.click(screen.getByRole('button', { name: '确认执行 GC 清理' }));
    await waitFor(() => expect(collabCalls.some((c) => c.op === 'workbenchDiagnose' && c.body.runGc === true)).toBe(true));

    // Import & Onboarding
    fireEvent.click(screen.getByRole('tab', { name: '导入与引导' }));
    fireEvent.click(screen.getByRole('button', { name: '预览 Antigravity 配置' }));
    await screen.findByTestId('ops-import-result');
    fireEvent.click(screen.getByRole('button', { name: '确认导入选中项' }));
    await waitFor(() => expect(collabCalls.some((c) => c.op === 'workbenchImportApply' && c.body.confirm === true)).toBe(true));

    // Access & Two-step StopSelection
    fireEvent.click(screen.getByRole('tab', { name: 'WebUI · 更新 · 批停' }));
    fireEvent.click(screen.getByRole('button', { name: '开启并签发一次码' }));
    const codeBadge = await screen.findByTestId('ops-access-code');
    expect(codeBadge.textContent).toContain('654321');

    fireEvent.click(screen.getByRole('button', { name: '第 1 步：预览停止清单' }));
    await screen.findByTestId('ops-stop-preview');
    fireEvent.click(screen.getByRole('button', { name: '第 2 步：确认批停' }));
    await waitFor(() =>
      expect(
        collabCalls.some(
          (c) => c.op === 'stopSelection' && c.body.confirm === true && c.body.selectionDigest === 'digest-123456'
        )
      ).toBe(true)
    );
  });

  it('keeps non-searchable SoloOptions Select popups open on mouse click (ISS-02) and degrades on empty/error catalog', async () => {
    const user = userEvent.setup();
    const changeSpy = vi.fn();
    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: makeState() })),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['pi']),
      catalog: vi.fn(async () => ({
        agent: 'pi',
        models: [{ id: 'openai-codex/gpt-6.2-sol', label: 'openai-codex/gpt-6.2-sol' }],
        supportsContextWindow: true,
        defaultReasoningEfforts: ['low', 'medium', 'high'],
        defaultContextWindows: [
          { value: '128k', label: '128K' },
          { value: '256k', label: '256K' },
        ],
        defaultSpeedModes: [{ value: 'fast', label: 'Fast' }],
      })),
      listen: vi.fn(() => () => undefined),
    };

    const Harness = () => {
      const [profile, setProfile] = useState({ agent: 'pi' as const, permissionMode: 'chat' as const });
      return (
        <SoloOptions
          value={profile}
          disabled={false}
          change={(next) => {
            changeSpy(next);
            setProfile(next);
          }}
        />
      );
    };

    render(<Harness />);
    await user.click(screen.getByRole('button', { name: '模型与模式' }));

    const effortCombo = await screen.findByRole('combobox', { name: '推理强度' });
    const effortValue = effortCombo.querySelector('.arco-select-view-value') ?? effortCombo;
    await user.click(effortValue);
    expect(effortCombo.getAttribute('aria-expanded')).toBe('true');
    const soloContainer = document.querySelector('[class*="soloOptions"]');
    expect(soloContainer?.querySelector('.arco-select-popup')).toBeTruthy();
    const lowOption = await screen.findByRole('option', { name: 'low' });
    // Arco Select popup plays an enter transition in jsdom; fireEvent selects without pointer-events-none flake
    fireEvent.click(lowOption);
    expect(changeSpy).toHaveBeenCalledWith(expect.objectContaining({ reasoningEffort: 'low' }));

    const contextCombo = screen.getByRole('combobox', { name: '上下文窗口' });
    await user.click(contextCombo.querySelector('.arco-select-view-value') ?? contextCombo);
    expect(contextCombo.getAttribute('aria-expanded')).toBe('true');
    expect(soloContainer?.querySelector('.arco-select-popup')).toBeTruthy();
    fireEvent.click(await screen.findByRole('option', { name: '128K' }));
    expect(changeSpy).toHaveBeenCalledWith(expect.objectContaining({ contextWindow: '128k' }));

    const speedCombo = screen.getByRole('combobox', { name: '速度模式' });
    await user.click(speedCombo.querySelector('.arco-select-view-value') ?? speedCombo);
    expect(speedCombo.getAttribute('aria-expanded')).toBe('true');
    expect(soloContainer?.querySelector('.arco-select-popup')).toBeTruthy();
    fireEvent.click(await screen.findByRole('option', { name: 'Fast' }));
    expect(changeSpy).toHaveBeenCalledWith(expect.objectContaining({ speedMode: 'fast' }));

    // Searchable model Select stays open on mouse click and mounts popup inside .soloOptions
    const modelCombo = screen.getByRole('combobox', { name: '模型' });
    await user.click(modelCombo);
    expect(modelCombo.getAttribute('aria-expanded')).toBe('true');
    expect(soloContainer?.querySelector('.arco-select-popup')).toBeTruthy();
    fireEvent.click(await screen.findByRole('option', { name: 'openai-codex/gpt-6.2-sol' }));
    expect(changeSpy).toHaveBeenCalledWith(expect.objectContaining({ model: 'openai-codex/gpt-6.2-sol' }));

    cleanup();

    // Nearest negative case: catalog throws or returns empty list without contextWindow tiers
    window.swarm.catalog = vi.fn(async () => ({
      agent: 'antigravity',
      models: [],
      supportsContextWindow: false,
    }));
    render(<SoloOptions value={{ agent: 'antigravity', permissionMode: 'chat' }} disabled={false} change={vi.fn()} />);
    await user.click(screen.getByRole('button', { name: '模型与模式' }));
    expect((await screen.findByRole('status')).textContent).toContain('本机未返回模型目录');
    expect(screen.getByText(/该工具没有独立档位/)).toBeTruthy();

    window.swarm.catalog = vi.fn(async () => {
      throw new Error('boom');
    });
    await user.click(screen.getByRole('button', { name: '刷新目录' }));
    expect((await screen.findByRole('status')).textContent).toContain('本机未返回模型目录');
  });

  it('filters native unchecked agents safely, renders StartupAgentScanModal 3-state results, and displays all installed tools in QuickTools', async () => {
    const candidates = selectNativeAgentsToProbe(
      [
        { id: '1', name: 'Claude Code', backend: 'claude', agent_type: 'acp', agent_source: 'builtin', enabled: true, installed: true, status: 'unchecked' },
        { id: '2', name: 'Pi', backend: 'pi', agent_type: 'acp', agent_source: 'builtin', enabled: true, installed: true, command: 'npx', status: 'unchecked' },
        { id: '3', name: 'DimCode', backend: 'dimcode', agent_type: 'acp', agent_source: 'builtin', enabled: true, installed: true, command: 'npx', status: 'unchecked' },
        { id: '4', name: 'Legacy', backend: 'nanobot', agent_type: 'nanobot', agent_source: 'builtin', enabled: true, installed: true, status: 'unchecked' },
      ],
      new Set(['pi', 'claude'])
    );
    expect(candidates.map((c) => c.id)).toEqual(['1', '2']);

    const snap: UnifiedAgentScanSnapshot = {
      scanning: false,
      swarmDone: true,
      nativeDone: true,
      nativeProbedCount: 2,
      nativeTotalToProbe: 2,
      swarmTools: [
        { tool: 'pi', label: 'Pi', cliName: 'pi', installed: true, authenticated: true, version: '1.11.0', authDetail: '3 models', botId: 'auto-pi', botCreated: true, installPhase: 'installed' },
        { tool: 'antigravity', label: 'Antigravity', cliName: 'agy', installed: true, authenticated: false, authDetail: 'needs login', installPhase: 'installed' },
        { tool: 'cursor', label: 'Cursor', cliName: 'cursor-agent', installed: false, authenticated: false, installPhase: 'idle' },
      ],
      nativeAgents: [
        { id: 'n1', name: 'Pi', backend: 'pi', agent_type: 'acp', agent_source: 'builtin', enabled: true, installed: true, status: 'online' },
        { id: 'n2', name: 'Gemini CLI', backend: 'gemini', agent_type: 'acp', agent_source: 'builtin', enabled: true, installed: true, status: 'online' },
      ],
    };
    const startTool = vi.fn();
    const closeScan = vi.fn();
    render(
      <StartupAgentScanModal
        visible
        snapshot={snap}
        onRescan={vi.fn()}
        onClose={closeScan}
        onStartTool={startTool}
        onOpenNativeRepair={vi.fn()}
        onOpenNativeChat={vi.fn()}
      />
    );
    expect(screen.getByTestId('scan-ready-pi').textContent).toContain('已自动配置 Bot');
    expect(screen.getByTestId('scan-ready-pi').textContent).toContain('原生在线');
    expect(screen.getByTestId('scan-native-ready-n2').textContent).toContain('Gemini CLI');
    expect(screen.getByTestId('scan-needs-auth-antigravity').textContent).toContain('应用内登录');

    fireEvent.click(within(screen.getByTestId('scan-ready-pi')).getByRole('button', { name: '开始对话' }));
    expect(closeScan).toHaveBeenCalledTimes(1);
    expect(startTool).toHaveBeenCalledWith('pi');

    cleanup();

    // QuickTools shows ALL installed local tools (not hardcoded 3)
    render(
      <Collaboration.Provider
        value={{
          sidebar: <div />,
          stage: null,
          active: false,
          ready: true,
          installed: ['pi', 'claude', 'codex', 'opencode', 'antigravity'],
          projects: [],
          hasHistory: false,
          showTools: vi.fn(),
          newTool: vi.fn(),
          openBot: vi.fn(),
          newGroup: vi.fn(),
          groups: vi.fn(),
          workspaces: vi.fn(),
          startTool: vi.fn(),
        }}
      >
        <QuickTools />
      </Collaboration.Provider>
    );
    expect(screen.getByText('Pi')).toBeTruthy();
    expect(screen.getByText('Claude Code')).toBeTruthy();
    expect(screen.getByText('OpenCode')).toBeTruthy();
    expect(screen.getByText('Antigravity')).toBeTruthy();
  });

  it('supports cross-agent continuation on read-only native history (Antigravity -> Pi) without leaking slash commands and mid-session agent switching on solo chat', async () => {
    const state = makeState();
    state.sessions.push({
      id: 'sess-native-agy',
      kind: 'solo',
      targetId: 'antigravity',
      title: 'Antigravity 历史记录',
      workspace: '/tmp/swarmbot',
      status: 'idle',
      native: { id: 'agy-1', agent: 'antigravity', resume: false, updatedAt: Date.now() },
      messages: [
        { role: 'user', name: '我', text: '旧 Antigravity 问题', at: Date.now() - 2000 },
        { role: 'assistant', name: 'antigravity', text: '旧 Antigravity 回答', at: Date.now() - 1000 },
      ],
    });
    const sendMock = vi.fn(async () => true);
    const continueNativeMock = vi.fn(async () => true);
    const errorMock = vi.fn();
    const commandsMock = vi.fn(async (agent: Agent): Promise<SlashCommandCatalog> => ({
      agent,
      supported: true,
      commands:
        agent === 'pi'
          ? [{ name: 'login', description: 'Pi login', source: 'native', kind: 'execute' }]
          : [{ name: 'usage', description: 'Agy usage', source: 'native', kind: 'execute' }],
    }));

    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: state })),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1') as unknown as NonNullable<Window['swarm']>['nativeOpen'],
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['pi', 'antigravity']),
      catalog: vi.fn(async (a: Agent) => ({ agent: a, models: [] })),
      commands: commandsMock,
      agentAuth: vi.fn(async () => ({
        ok: true as const,
        status: {
          agent: 'pi' as const,
          installed: true,
          authenticated: true,
          supportsApiKey: true,
          supportsBrowserLogin: false,
          supportsLogout: true,
          providers: [],
        },
      })),
      listen: vi.fn(() => () => undefined),
    };

    const drafts = new Map<string, string>();
    render(
      <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
        <SessionPane
          data={state}
          pane={{ key: 'p1', tabs: ['sess-native-agy'], current: 'sess-native-agy' }}
          installed={['pi', 'antigravity']}
          request={vi.fn(async () => undefined)}
          current
          select={vi.fn()}
          close={vi.fn()}
          split={vi.fn()}
          expand={vi.fn()}
          solo={false}
          canExpand={false}
          start={vi.fn()}
          manage={vi.fn()}
          loading={false}
          refresh={vi.fn()}
          drafts={drafts}
          pending={new Set()}
          send={sendMock}
          onContinueNative={continueNativeMock}
          error={errorMock}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </LayoutContext.Provider>
    );

    await waitFor(() => expect(commandsMock).toHaveBeenCalledWith('antigravity', '/tmp/swarmbot'));
    // Switch agent on read-only Antigravity history to Pi
    const agentSelect = screen.getByRole('combobox', { name: '选择接力 Agent' });
    fireEvent.click(agentSelect);
    fireEvent.click(await screen.findByRole('option', { name: 'Pi' }));
    await waitFor(() => expect(commandsMock).toHaveBeenCalledWith('pi', '/tmp/swarmbot'));
    expect(screen.getByText(/用 Pi 接力此历史/)).toBeTruthy();

    const input = screen.getByPlaceholderText('输入消息...') as HTMLTextAreaElement;
    // Unknown slash command on native history must NOT trigger onContinueNative
    fireEvent.change(input, { target: { value: '/unknown-cmd' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(continueNativeMock).not.toHaveBeenCalled();
    expect(errorMock).toHaveBeenCalled();

    // Provider configuration uses the selected tool without continuing the imported conversation.
    fireEvent.change(input, { target: { value: '/login openrouter' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await screen.findByTestId('agent-auth-modal');
    expect(continueNativeMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: '完成' }));

    // Plain message sends via onContinueNative targeting Pi
    fireEvent.change(input, { target: { value: '请用 Pi 继续分析上面的内容' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() =>
      expect(continueNativeMock).toHaveBeenCalledWith(
        expect.objectContaining({ id: 'sess-native-agy' }),
        '请用 Pi 继续分析上面的内容',
        expect.objectContaining({ agent: 'pi', permissionMode: 'chat' }),
        undefined
      )
    );
    expect(sendMock).not.toHaveBeenCalled();
  });

  it('renames 协作群聊 to 群聊, opens 新建群聊 directly when no groups exist, and shows polished 群聊 dialog when groups exist', async () => {
    const emptyState: State = { ...makeState(), groups: [], sessions: [] };
    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: emptyState })),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1') as unknown as NonNullable<Window['swarm']>['nativeOpen'],
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['pi']),
      catalog: vi.fn(async (a: Agent) => ({ agent: a, models: [] })),
      listen: vi.fn(() => () => undefined),
    };

    render(
      <MemoryRouter>
        <CollaborationProvider>
          <CollaborationActions />
        </CollaborationProvider>
      </MemoryRouter>
    );

    await waitFor(() => expect(screen.getByRole('button', { name: '群聊' })).toBeTruthy());
    expect(screen.queryByText('协作群聊')).toBeNull();

    // Clicking 群聊 with zero groups goes straight to 新建群聊 modal (Manage mode='group')
    fireEvent.click(screen.getByRole('button', { name: '群聊' }));
    expect(await screen.findByLabelText('群名称')).toBeTruthy();
    expect(screen.getByRole('button', { name: '保存并进入群聊' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '取消' }));

    // Clicking '+' button also opens 新建群聊 modal
    fireEvent.click(screen.getByRole('button', { name: '新建群聊' }));
    expect(await screen.findByLabelText('群名称')).toBeTruthy();

    cleanup();

    // With existing groups, clicking 群聊 opens the 群聊 management dialog with list and footer action
    const withGroup: State = {
      ...makeState(),
      groups: [{ id: 'g-1', name: '核心研发群', ownerId: 'lead', memberIds: [], projectId: 'proj-1' }],
      sessions: [],
    };
    window.swarm.request = vi.fn(async () => ({ ok: true as const, data: withGroup }));

    render(
      <MemoryRouter>
        <CollaborationProvider>
          <CollaborationActions />
        </CollaborationProvider>
      </MemoryRouter>
    );

    await waitFor(() => expect(window.swarm!.request).toHaveBeenCalledWith('snapshot', {}));
    fireEvent.click(screen.getByRole('button', { name: '群聊' }));
    expect(await screen.findByText('核心研发群')).toBeTruthy();
    expect(screen.getByRole('button', { name: '进入群聊' })).toBeTruthy();
    expect(screen.getByRole('button', { name: '关闭' })).toBeTruthy();

    // Clicking footer 新建群聊 transitions to 新建群聊 modal
    const modal = screen.getByRole('dialog');
    fireEvent.click(within(modal).getByRole('button', { name: '新建群聊' }));
    expect(await screen.findByLabelText('群名称')).toBeTruthy();
  });

  it('links Pi controlledEditsV4 with lightweightV4 and never renders NaNmNaNs on historical trace', async () => {
    const requestMock = vi.fn(async () => undefined);
    const piBot: Bot = {
      id: 'dev-pi',
      name: 'Pi 后端',
      agent: 'pi',
      model: 'deepseek/deepseek-flash',
      enabled: true,
      routingPrompt: 'Swift 开发',
      permissionMode: 'agent',
      seatbeltProfile: 'workspace_write',
      createdAt: '2026-12-31T00:00:00Z',
      updatedAt: '2026-12-31T00:00:00Z',
    };
    const state: State = {
      ...makeState(),
      bots: [piBot],
      groups: [{ id: 'g-nan', name: '历史耗时回归群', ownerId: 'dev-pi', memberIds: [], projectId: 'proj-1' }],
      sessions: [
        {
          id: 'sess-nan',
          title: '历史耗时回归群',
          kind: 'group',
          targetId: 'g-nan',
          workspace: '/tmp/swarmbot',
          projectId: 'proj-1',
          status: 'done',
          messages: [
            { role: 'user', name: '我', text: '测试历史耗时', at: 1000 },
            {
              seq: '2',
              role: 'system',
              name: 'Pi 后端',
              text: '正在执行',
              at: 1000,
              status: 'completed',
              activity: { totalToolCalls: 3 } as unknown as NonNullable<Session['messages'][number]['activity']>,
            },
          ],
        },
      ],
    };
    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: state })),
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: vi.fn(async () => 'k1'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
      tools: vi.fn(async () => ['pi']),
      catalog: vi.fn(async () => ({
        agent: 'pi',
        models: [{ id: 'deepseek/deepseek-flash', label: 'deepseek/deepseek-flash' }],
      })),
      listen: vi.fn(() => () => undefined),
    };

    const { unmount } = render(
      <Manage mode='bots' initialBotId='dev-pi' data={state} onClose={vi.fn()} onRefresh={vi.fn()} request={requestMock} onStart={vi.fn()} />
    );
    fireEvent.click(screen.getByRole('tab', { name: '模型与权限' }));
    fireEvent.click(await screen.findByTestId('bot-controlled-edits-v4-switch'));
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => expect(requestMock).toHaveBeenCalledWith('updateBot', expect.anything()));
    expect(requestMock.mock.calls[0][1]).toMatchObject({
      bot: { id: 'dev-pi', lightweightV4: true, controlledEditsV4: true },
    });
    unmount();

    const { container } = render(
      <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
        <SessionPane
          data={state}
          pane={{ key: 'p-nan', tabs: ['sess-nan'], current: 'sess-nan' }}
          installed={['pi']}
          request={vi.fn(async () => undefined)}
          current
          select={vi.fn()}
          close={vi.fn()}
          split={vi.fn()}
          expand={vi.fn()}
          solo={false}
          canExpand={false}
          start={vi.fn()}
          manage={vi.fn()}
          loading={false}
          refresh={vi.fn()}
          drafts={new Map()}
          pending={new Set()}
          send={vi.fn()}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </LayoutContext.Provider>
    );
    expect(container.textContent).toContain('用了 3 次工具');
    expect(container.textContent).not.toContain('NaN');
    const publishSelect = container.querySelector('[data-testid="publish-mode-select"]') as HTMLElement | null;
    expect(publishSelect?.style.width).toBe('108px');
    const ValidateV4Probe = () => {
      const t = useLabels();
      const base: Draft = {
        name: 'PiL2',
        agent: 'pi',
        model: 'deepseek/deepseek-flash',
        enabled: true,
        routingPrompt: 'r',
        permissionMode: 'agent',
        lightweightV4: true,
        controlledEditsV4: true,
      };
      return (
        <div data-testid='v4-validate-probe'>
          {JSON.stringify({
            ok: validate(base, t, true) ?? null,
            emptyArgs: Boolean(validate({ ...base, extraArgs: [] }, t, true)),
            badSlashLead: Boolean(validate({ ...base, model: '/foo' }, t, true)),
            badSlashTrail: Boolean(validate({ ...base, model: 'foo/' }, t, true)),
            badDotSeg: Boolean(validate({ ...base, model: 'a/../b' }, t, true)),
            readOnlySeatbelt: Boolean(validate({ ...base, seatbeltProfile: 'read_only' }, t, true)),
          })}
        </div>
      );
    };
    const { getByTestId } = render(<ValidateV4Probe />);
    expect(getByTestId('v4-validate-probe').textContent).toBe(
      JSON.stringify({
        ok: null,
        emptyArgs: true,
        badSlashLead: true,
        badSlashTrail: true,
        badDotSeg: true,
        readOnlySeatbelt: true,
      })
    );
  });
});

// Unused dummy reference removed cleanly via act check
void act;
