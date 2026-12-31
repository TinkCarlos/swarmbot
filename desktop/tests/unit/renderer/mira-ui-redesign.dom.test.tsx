import React from 'react';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { Collaboration, CollaborationActions } from '@renderer/pages/swarm/native/Integration';
import { MiraNavRail, MiraStatusRail } from '@renderer/pages/swarm/native/MiraChrome';
import { AgentModelPopover } from '@renderer/pages/swarm/native/AgentModelPopover';
import { Sidebar } from '@renderer/pages/swarm/inbox/Sidebar';
import { SidebarNativeSections } from '@renderer/pages/swarm/native/Integration';
import { LayoutContext } from '@renderer/hooks/context/LayoutContext';
import { SessionPane, resetSwarmSessionUiState } from '@renderer/pages/swarm/SessionPane';
import { Manage } from '@renderer/pages/swarm/manage';
import SettingsSider from '@renderer/pages/settings/components/SettingsSider';
import type { State } from '@renderer/pages/swarm/types';

vi.mock('react-i18next', () => ({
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

function makeState(): State {
  return {
    projects: [
      { id: 'p-1', name: 'html-report-generator', path: '/tmp/html-report', identity: '1:10', pinned: false, removed: false },
    ],
    bots: [
      {
        id: 'lead',
        name: '架构主控',
        agent: 'codex',
        model: 'gpt-5',
        enabled: true,
        routingPrompt: '分工协作',
        permissionMode: 'agent',
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt: '2026-01-01T00:00:00Z',
      },
    ],
    groups: [
      { id: 'g-1', name: '核心协作群', ownerId: 'lead', memberIds: [], projectId: 'p-1' },
    ],
    sessions: [
      {
        id: 's-unread',
        title: '镜像多选优化',
        kind: 'solo',
        targetId: 'codex',
        workspace: '/tmp/html-report',
        projectId: 'p-1',
        unread: true,
        updatedAt: Date.now() - 3600_000,
        status: 'done',
        messages: [],
      },
      {
        id: 's-running',
        title: '群聊弹窗优化',
        kind: 'group',
        targetId: 'g-1',
        workspace: '/tmp/html-report',
        projectId: 'p-1',
        updatedAt: Date.now() - 10_000,
        status: 'running',
        messages: [],
      },
    ],
  };
}

describe('Mira UI Redesign & Local Capabilities', () => {
  beforeEach(() => {
    resetSwarmSessionUiState();
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    delete (window as { swarm?: unknown }).swarm;
  });

  it('renders MiraNavRail badges and MiraStatusRail real local tool health/usage popover without fake billing', async () => {
    const healthMock = vi.fn(async () => [
      { agent: 'codex' as const, installed: true, authenticated: true, version: '0.45.0', authDetail: 'Logged in using ChatGPT' },
      { agent: 'claude' as const, installed: true, authenticated: true, version: '2.1.0', authDetail: 'Logged in (oauth_token)' },
      { agent: 'pi' as const, installed: true, authenticated: true, version: '1.11.0', authDetail: 'Authenticated providers: openai, anthropic, deepseek (10 models)' },
      { agent: 'opencode' as const, installed: true, authenticated: true, version: '2.4.5', authDetail: 'OpenCode  Personal                    stored' },
    ]);
    const agentAuthMock = vi.fn(async () => ({
      ok: true as const,
      status: {
        agent: 'codex' as const,
        installed: true,
        authenticated: true,
        version: '0.45.0',
        authDetail: 'ChatGPT Plus',
        supportsApiKey: true,
        supportsBrowserLogin: true,
        supportsLogout: true,
      },
    }));
    const agentInfoMock = vi.fn(async (agent: string) => {
      if (agent === 'antigravity') {
        return {
          ok: true as const,
          title: 'Antigravity usage',
          content: [
            'Gemini Models\tWeekly Limit Remaining\t63%\t2026-12-31T12:33:44Z',
            'Gemini Models\tFive Hour Limit Remaining\t90%\t2026-12-28T15:49:35Z',
            'Claude and GPT models\tWeekly Limit Remaining\t0%\t2026-12-31T12:56:07Z',
            'Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t',
            'Bogus Models\tWeekly Limit Remaining\t500\t',
            'Ambiguous Models\tWeekly Limit\t25%\t',
          ].join('\n'),
        };
      }
      return { ok: true as const, title: 'Codex usage', content: 'Window: 12% used' };
    });

    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      health: healthMock,
      agentAuth: agentAuthMock,
      agentInfo: agentInfoMock,
    };

    const hubValue = {
      sidebar: <div />,
      stage: <div />,
      active: true,
      ready: true,
      installed: ['codex', 'pi', 'antigravity', 'claude'],
      projects: [],
      hasHistory: true,
      unreadCount: 3,
      runningCount: 1,
      botCount: 4,
      showTools: vi.fn(),
      newTool: vi.fn(),
      openBot: vi.fn(),
      newGroup: vi.fn(),
      groups: vi.fn(),
      workspaces: vi.fn(),
      startTool: vi.fn(),
    };

    render(
      <MemoryRouter initialEntries={['/workbench']}>
        <Collaboration.Provider value={hubValue}>
          <MiraNavRail />
          <MiraStatusRail />
          <CollaborationActions />
        </Collaboration.Provider>
      </MemoryRouter>
    );

    expect(screen.getByTestId('mira-nav-rail').textContent).toContain('3');
    expect(screen.getByTestId('mira-status-rail').textContent).toContain('1/4');

    fireEvent.click(screen.getByText('Bot 管理'));
    expect(hubValue.openBot).toHaveBeenCalledWith();

    fireEvent.click(screen.getByTestId('mira-status-popover-trigger'));
    const pop = await screen.findByTestId('mira-status-popover');
    await waitFor(() => expect(healthMock).toHaveBeenCalled());
    await waitFor(() => expect(agentInfoMock).toHaveBeenCalledWith('antigravity', 'usage'));

    // Mira red-box 1:1 structure checks (no fake billing / leaderboard)
    expect(pop.textContent).toContain('额度');
    expect(pop.textContent).toContain('各智能体额度与来源');
    expect(pop.textContent).toContain('去工具设置');
    expect(pop.textContent).toContain('接入账号或 API key');
    expect(pop.textContent).toContain('ChatGPT 账号');
    expect(pop.textContent).toContain('OAuth 账号');
    expect(pop.textContent).toContain('已接入 3 个服务商');
    expect(pop.textContent).toContain('本机账号');
    expect(pop.querySelector('[title="Logged in using ChatGPT"]')).toBeTruthy();
    expect(pop.querySelector('[title="Logged in (oauth_token)"]')).toBeTruthy();
    expect(pop.querySelector('[title="Authenticated providers: openai, anthropic, deepseek (10 models)"]')).toBeTruthy();
    expect(pop.textContent).toContain('5h');
    expect(pop.textContent).toContain('10%');
    expect(pop.textContent).toContain('7d');
    expect(pop.textContent).toContain('37%');
    expect(pop.textContent).not.toContain('充值');
    expect(pop.textContent).not.toContain('周榜');

    // Four primary tools, including DSH in the expanded list.
    expect(pop.textContent).not.toContain('OpenCode');
    fireEvent.click(within(pop).getByRole('button', { name: /展开其余 3 个/ }));
    expect(pop.textContent).toContain('OpenCode');
    expect(pop.textContent).toContain('DSH');
    expect(pop.textContent).toContain('本机已登录');
    expect(pop.querySelector('[title="OpenCode  Personal                    stored"]')).toBeTruthy();
    expect(pop.textContent).toContain('Cursor');

    // Detail view with real parsed quota table
    fireEvent.click(within(pop).getAllByRole('button', { name: /Antigravity/ })[0]);
    await waitFor(() => expect(agentAuthMock).toHaveBeenCalledWith('antigravity', { action: 'status' }));
    const table = await within(pop).findByTestId('mira-detail-quota-table');
    expect(document.activeElement).toBe(within(pop).getByRole('button', { name: '返回' }));
    expect(table.textContent).toContain('Gemini');
    expect(table.textContent).toContain('100%');
    expect(table.textContent).toContain('禁用');
    expect(table.textContent).not.toContain('Bogus');
    expect(table.textContent).not.toContain('Ambiguous');
    fireEvent.click(within(pop).getByRole('button', { name: '返回' }));

    expect(document.activeElement).toBe(within(pop).getAllByRole('button', { name: /Antigravity/ })[0]);

    // Detail view without parsed TSV table still supports raw usage query
    fireEvent.click(within(pop).getByRole('button', { name: 'Codex 本机账号' }));
    await waitFor(() => expect(agentAuthMock).toHaveBeenCalledWith('codex', { action: 'status' }));
    expect(within(pop).queryByTestId('mira-detail-quota-table')).toBeNull();
    fireEvent.click(await within(pop).findByRole('button', { name: /查询本机真实用量/ }));
    await waitFor(() => expect(agentInfoMock).toHaveBeenCalledWith('codex', 'usage'));
    expect(pop.textContent).toContain('Window: 12% used');
    fireEvent.click(within(pop).getByRole('button', { name: '返回' }));
    expect(pop.textContent).toContain('各智能体额度与来源');

    const restored = within(pop).getByRole('button', { name: 'Codex 本机账号' });
    expect(document.activeElement).toBe(restored);
    fireEvent.keyDown(restored, { key: 'Escape' });
    const quotaTrigger = screen.getByTestId('mira-status-popover-trigger');
    expect(quotaTrigger.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(quotaTrigger);

    const usageCalls = agentInfoMock.mock.calls.length;
    const healthCalls = healthMock.mock.calls.length;
    fireEvent.click(quotaTrigger);
    await screen.findByTestId('mira-status-popover');
    expect(agentInfoMock.mock.calls).toHaveLength(usageCalls);
    expect(healthMock.mock.calls).toHaveLength(healthCalls);
    fireEvent.click(quotaTrigger);

    const helpTrigger = screen.getByTestId('mira-help-popover-trigger');
    fireEvent.click(helpTrigger);
    const help = await screen.findByTestId('mira-help-popover');
    expect(helpTrigger.getAttribute('aria-expanded')).toBe('true');
    fireEvent.keyDown(within(help).getByRole('button'), { key: 'Escape' });
    expect(helpTrigger.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(helpTrigger);

    // Open-state trigger avoids bright primary blue fill
    const chromeCss = fs.readFileSync(
      path.resolve(process.cwd(), 'packages/desktop/src/renderer/pages/swarm/native/MiraChrome.module.css'),
      'utf8'
    );
    expect(chromeCss).toMatch(/\.statusRail\s+\.railBtn\[data-open='true'\]\s*\{[^}]*background:\s*var\(--bg-hover\)/);
  });

  it('keeps padded quota rows inside the popover with a single scroll container', () => {
    const css = fs.readFileSync(
      path.resolve(process.cwd(), 'packages/desktop/src/renderer/pages/swarm/native/MiraChrome.module.css'),
      'utf8'
    );
    expect(css).toMatch(/\.agentRow\s*\{[^}]*box-sizing:\s*border-box/);
    expect(css).not.toMatch(/\.agentList\s*\{[^}]*overflow/);
    expect(css).toMatch(/\.statusPopover\s*\{[^}]*overflow-y:\s*auto/);
  });

  it('opens 2-column AgentModelPopover and selects agent + model cleanly', async () => {
    const onChange = vi.fn();
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      catalog: vi.fn(async () => ({
        agent: 'codex',
        models: [
          { id: 'gpt-5', label: 'GPT-5', reasoningEfforts: ['medium', 'high'] },
          { id: 'o4-mini', label: 'o4-mini' },
        ],
      })),
      health: vi.fn(async () => [{ agent: 'codex', installed: true, authenticated: true, authDetail: 'Local' }]),
      agentAuth: vi.fn(async () => ({
        ok: true,
        status: { agent: 'codex', installed: true, authenticated: true, supportsApiKey: false, supportsBrowserLogin: false, supportsLogout: false },
      })),
    };

    render(
      <AgentModelPopover
        value={{ agent: 'codex', permissionMode: 'chat' }}
        installed={['codex', 'pi']}
        disabled={false}
        onChange={onChange}
      />
    );

    const trigger = screen.getByTestId('agent-model-trigger');
    // Closed trigger always renders the compact permission/user glyph
    expect(trigger.querySelector('svg[class*="triggerUser"], .i-icon-user')).toBeTruthy();

    fireEvent.click(trigger);
    const search = await screen.findByPlaceholderText('搜索模型');
    fireEvent.keyDown(search, { key: 'Escape', isComposing: true });
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    fireEvent.keyDown(search, { key: 'Escape' });
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(trigger);
    expect(onChange).not.toHaveBeenCalled();

    fireEvent.click(trigger);
    const pop = await screen.findByTestId('agent-model-popover');
    expect(within(pop).getByText('智能体')).toBeTruthy();
    const triggerContainer = pop.closest('.arco-popover') as HTMLElement | null;
    expect(triggerContainer?.style.maxWidth).toBe('none');
    await waitFor(() => expect(pop.textContent).toContain('GPT-5'));

    fireEvent.click(within(pop).getByTestId('agent-options-toggle'));
    const permGroup = within(pop).getByRole('radiogroup', { name: '权限' });
    expect(within(permGroup).getByRole('radio', { name: '只读问答' }).getAttribute('aria-checked')).toBe('true');
    const askRadio = within(permGroup).getByRole('radio', { name: '询问模式' });
    fireEvent.click(askRadio);
    expect(onChange).toHaveBeenCalledWith({ agent: 'codex', permissionMode: 'ask' });

    fireEvent.click(within(pop).getByRole('button', { name: 'GPT-5' }));
    expect(onChange).toHaveBeenCalledWith({ agent: 'codex', permissionMode: 'chat', model: 'gpt-5' });
  });

  it('switches AgentModelPopover permission mode hint and supports arrow-key navigation', async () => {
    const Wrapper = () => {
      const [val, setVal] = React.useState<{
        agent: 'pi';
        permissionMode: 'chat' | 'plan' | 'ask';
      }>({ agent: 'pi', permissionMode: 'chat' });
      return <AgentModelPopover value={val} installed={['pi']} disabled={false} onChange={(n) => setVal(n as typeof val)} />;
    };
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      catalog: vi.fn(async () => ({ agent: 'pi', models: [] })),
      health: vi.fn(async () => [{ agent: 'pi', installed: true, authenticated: false }]),
      agentAuth: vi.fn(async () => ({
        ok: true,
        status: { agent: 'pi', installed: true, authenticated: false, supportsApiKey: true, supportsBrowserLogin: false, supportsLogout: false },
      })),
    };

    render(<Wrapper />);
    fireEvent.click(screen.getByTestId('agent-model-trigger'));
    const pop = await screen.findByTestId('agent-model-popover');
    fireEvent.click(within(pop).getByTestId('agent-options-toggle'));
    expect(pop.textContent).toContain('仅问答，不修改文件');

    const permGroup = within(pop).getByRole('radiogroup', { name: '权限' });
    fireEvent.keyDown(permGroup, { key: 'ArrowLeft' });
    await waitFor(() =>
      expect(within(permGroup).getByRole('radio', { name: '询问模式' }).getAttribute('aria-checked')).toBe('true')
    );
    expect(pop.textContent).toContain('需交互授权时拒绝');
  });

  it('renders Sidebar waiting/running sections, read-only Git branch row, and opens VS Code from Git popover', async () => {
    const gitSummaryMock = vi.fn(async () => ({
      isGitRepo: true,
      branch: 'master',
      upstream: 'origin/master',
      staged: 1,
      unstaged: 2,
      untracked: 5,
      totalChanged: 8,
    }));
    const openEditorMock = vi.fn(async () => ({ ok: true, detail: 'Visual Studio Code' }));
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      gitSummary: gitSummaryMock,
      openEditor: openEditorMock,
      search: vi.fn(async () => []),
    };

    const state = makeState();
    render(
      <MemoryRouter>
        <Sidebar
          data={state}
          request={vi.fn(async () => undefined)}
          activeId=''
          projectId='p-1'
          running={new Set()}
          onNew={vi.fn()}
          onManage={vi.fn()}
          onOpen={vi.fn()}
          onAdd={vi.fn()}
          onScan={vi.fn()}
          onError={vi.fn()}
          onGroup={vi.fn()}
          onBot={vi.fn()}
          active
          onRefresh={vi.fn()}
        />
      </MemoryRouter>
    );

    expect(screen.getByTestId('mira-waiting-section').textContent).toContain('镜像多选优化');
    expect(screen.getByTestId('mira-running-section').textContent).toContain('核心协作群');

    const branchRow = await screen.findByTestId('git-branch-row-p-1');
    expect(branchRow.textContent).toContain('master');
    expect(branchRow.textContent).toContain('8 处改动');

    fireEvent.click(branchRow);
    const gitPop = await screen.findByTestId('git-popover-p-1');
    expect(gitPop.textContent).toContain('1 staged | 2 unstaged | 5 untracked');
    fireEvent.click(within(gitPop).getByRole('button', { name: /在 VS Code 打开/ }));
    await waitFor(() => expect(openEditorMock).toHaveBeenCalledWith('p-1'));
  });

  it('keeps the Launcher on the workspace and composer without a shell launcher', async () => {
    const openShellMock = vi.fn(async () => ({ ok: true, detail: '/bin/zsh' }));
    const nativeOpenMock = vi.fn(async (_id: string, _cols: number, _rows: number, tabId?: string) => `shell-key-${tabId}`);
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      openShell: openShellMock,
      nativeOpen: nativeOpenMock,
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
    };

    const state = makeState();
    render(
      <SessionPane
        data={state}
        pane={{ key: 'pane-1', tabs: [''], current: '', projectId: 'p-1' }}
        project={state.projects[0]}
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
    );

    expect(screen.queryByTestId('launcher-shell-split')).toBeNull();
    expect(screen.queryByRole('button', { name: /打开终端|选择终端 Shell/ })).toBeNull();
    expect(screen.getByTestId('launcher-composer')).toBeTruthy();
    expect(screen.getByText(/输入提示词开始新会话/)).toBeTruthy();
    expect(nativeOpenMock).not.toHaveBeenCalled();
    expect(openShellMock).not.toHaveBeenCalled();
  });

  it('does not expose a general shell in the conversation menu or launch one on tab changes', async () => {
    const nativeOpenMock = vi.fn(async (_id: string, _cols: number, _rows: number, tabId?: string) => `shell-key-${tabId}`);
    const nativeEndMock = vi.fn();
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      nativeOpen: nativeOpenMock,
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: nativeEndMock,
      nativeListen: vi.fn(() => () => undefined),
    };

    const state = makeState();
    const session = state.sessions[0];
    const baseProps = {
      data: state,
      project: state.projects[0],
      installed: ['codex'],
      request: vi.fn(async () => undefined),
      current: true,
      select: vi.fn(),
      close: vi.fn(),
      split: vi.fn(),
      expand: vi.fn(),
      solo: false,
      canExpand: false,
      start: vi.fn(),
      manage: vi.fn(),
      loading: false,
      refresh: vi.fn(),
      drafts: new Map(),
      pending: new Set(),
      send: vi.fn(async () => true),
      error: vi.fn(),
      onFork: vi.fn(),
      onMove: vi.fn(),
      onCloseOthers: vi.fn(),
      onRecover: vi.fn(),
      terminalActive: false,
    };
    const { rerender } = render(
      <SessionPane {...baseProps} pane={{ key: 'pane-2', tabs: [session.id, ''], current: session.id, projectId: 'p-1' }} />
    );

    fireEvent.click(screen.getByRole('button', { name: '标签页操作' }));
    const menu = await screen.findByRole('menu');
    expect(within(menu).queryByText('打开终端')).toBeNull();
    expect(screen.queryByTestId('inner-tab-bar')).toBeNull();
    expect(nativeOpenMock).not.toHaveBeenCalled();
    expect(nativeEndMock).not.toHaveBeenCalled();

    rerender(
      <SessionPane {...baseProps} pane={{ key: 'pane-2', tabs: [session.id, ''], current: '', projectId: 'p-1' }} />
    );
    expect(nativeOpenMock).not.toHaveBeenCalled();
    expect(screen.queryByTestId('native-terminal')).toBeNull();
  });

  it('keeps MiraNavRail avatar circular in CSS, shows clean conversation titles without IDs or 只读历史, and renders 16px tool icons', () => {
    const cssPath = path.resolve(
      __dirname,
      '../../../packages/desktop/src/renderer/pages/swarm/native/MiraChrome.module.css'
    );
    const chromeCss = fs.readFileSync(cssPath, 'utf8');
    expect(chromeCss).toMatch(/\.railBtn\s*\{[^}]*padding:\s*0;/s);
    expect(chromeCss).toMatch(/\.railAvatar\s*\{[^}]*flex:\s*none;/s);

    const state = makeState();
    state.sessions.push(
      {
        id: 's-agy-native',
        title: 'Antigravity 10576ac9',
        kind: 'solo',
        targetId: 'antigravity',
        workspace: '/tmp/html-report',
        projectId: 'p-1',
        updatedAt: Date.now() - 5000,
        status: 'idle',
        native: {
          agent: 'antigravity',
          id: '10576ac9-7622-4ee9-81df-9f2e20f8da44',
          resume: true,
          updatedAt: Date.now() - 5000,
        },
        messages: [
          { role: 'user', name: '我', text: '/plan Lmemory 2.5.2 发布验收核实', at: Date.now() - 6000 },
          { role: 'assistant', name: 'Antigravity', text: '结论：已完成核实', at: Date.now() - 5000 },
        ],
      },
      {
        id: 's-codex-prefixed',
        title: 'codex:7bb5a48a-279b-4e1d-b0be-50fb8f15a884 结合对话优化记忆工具',
        kind: 'solo',
        targetId: 'codex',
        workspace: '/tmp/html-report',
        projectId: 'p-1',
        updatedAt: Date.now() - 4000,
        status: 'idle',
        native: {
          agent: 'codex',
          id: '01a2962d-2c41-7f51-8c0d-43d3c8b0acb0',
          resume: true,
          updatedAt: Date.now() - 4000,
        },
        messages: [],
      }
    );

    const { container } = render(
      <MemoryRouter initialEntries={['/workbench']}>
        <MiraNavRail />
        <Sidebar
          data={state}
          request={vi.fn(async () => undefined)}
          activeId='s-agy-native'
          projectId='p-1'
          running={new Set()}
          onNew={vi.fn()}
          onManage={vi.fn()}
          onOpen={vi.fn()}
          onAdd={vi.fn()}
          onScan={vi.fn()}
          onError={vi.fn()}
          onGroup={vi.fn()}
          onBot={vi.fn()}
          active
          onRefresh={vi.fn()}
        />
        <SessionPane
          data={state}
          pane={{ key: 'pane-1', tabs: ['s-agy-native', 's-running'], current: 's-agy-native', projectId: 'p-1' }}
          project={state.projects[0]}
          installed={['antigravity', 'codex']}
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
      </MemoryRouter>
    );

    // 1. Sidebar & tabs never display raw session IDs.
    expect(container.textContent).not.toContain('Antigravity 10576ac9');
    expect(container.textContent).not.toContain('codex:7bb5a48a');
    expect(container.textContent).toContain('/plan Lmemory 2.5.2 发布验收核实');
    expect(container.textContent).toContain('结合对话优化记忆工具');

    // 2. Solo/native pane uses a single Mira header (no duplicate .meta bar) with 16px tool icons.
    const root = screen.getByTestId('conversation-root');
    expect(root.querySelector('[class*="meta"]')).toBeNull();
    const head = root.parentElement!.firstElementChild as HTMLElement;
    expect(head.textContent).toContain('/plan Lmemory 2.5.2 发布验收核实');
    expect(head.textContent).not.toContain('只读历史');
    const headIcon = head.querySelector('img.swarm-tool-mark');
    expect(headIcon?.getAttribute('width')).toBe('16');
    expect(headIcon?.getAttribute('height')).toBe('16');

    const msgIcons = within(screen.getByTestId('chat-log')).getAllByRole('presentation', { hidden: true });
    expect(msgIcons.length).toBeGreaterThan(0);
    expect(msgIcons[0].getAttribute('width')).toBe('16');
    expect(msgIcons[0].getAttribute('height')).toBe('16');
  });

  it('shows bots tab in SettingsSider under AI Core only when window.swarm is available', () => {
    const { rerender, container } = render(
      <MemoryRouter initialEntries={['/settings/agent']}>
        <SettingsSider />
      </MemoryRouter>
    );
    expect(container.querySelector('[data-settings-id="bots"]')).toBeNull();

    (window as { swarm?: unknown }).swarm = {};
    rerender(
      <MemoryRouter initialEntries={['/settings/bots']}>
        <SettingsSider />
      </MemoryRouter>
    );
    const items = Array.from(container.querySelectorAll('[data-settings-id]')).map((el) =>
      el.getAttribute('data-settings-id')
    );
    expect(items.slice(0, 3)).toEqual(['agent', 'bots', 'model']);
  });

  it('renders Manage inline without a modal and opens edit drawer directly via initialBotId', () => {
    const data = makeState();
    const request = vi.fn(async () => undefined);
    const onClose = vi.fn();
    const { unmount } = render(
      <Manage inline mode='bots' data={data} request={request} onClose={onClose} onStart={vi.fn()} />
    );
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.getByText('新建 Bot')).toBeTruthy();
    expect(screen.getByText('架构主控')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '编辑' }));
    expect(screen.getByLabelText('分工说明 *')).toBeTruthy();
    expect(screen.getByLabelText('系统指令')).toBeTruthy();
    unmount();

    render(
      <Manage mode='bots' initialBotId='lead' data={data} request={request} onClose={onClose} onStart={vi.fn()} />
    );
    expect((screen.getByLabelText('Bot 名称 *') as HTMLInputElement).value).toBe('架构主控');
    expect((screen.getByLabelText('分工说明 *') as HTMLTextAreaElement).value).toBe('分工协作');
  });

  it('renders 编辑 Bot action in SessionPane for bot sessions and passes targetId', () => {
    const data = makeState();
    const botSession = {
      id: 's-bot',
      title: '架构主控',
      kind: 'bot' as const,
      targetId: 'lead',
      workspace: '/tmp/html-report',
      projectId: 'p-1',
      updatedAt: Date.now(),
      status: 'idle' as const,
      messages: [],
    };
    data.sessions.push(botSession);
    const manage = vi.fn();
    render(
      <MemoryRouter>
        <SessionPane
          data={data}
          pane={{ key: 'p1', tabs: ['s-bot'], current: 's-bot', projectId: 'p-1' }}
          project={data.projects[0]}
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
          manage={manage}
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
      </MemoryRouter>
    );
    const editButtons = screen.getAllByRole('button', { name: /编辑 Bot/ });
    expect(editButtons.length).toBeGreaterThanOrEqual(2);
    fireEvent.click(editButtons[0]);
    expect(manage).toHaveBeenCalledWith('bots', undefined, 'lead');
  });

  it('enforces Mira traffic-light alignment, 66px/47px rails, 3-state pane headers, borderless composer controls, recessed search input, and charcoal settings pill', () => {
    const root = path.resolve(__dirname, '../../../packages/desktop/src');
    const mainIndex = fs.readFileSync(path.join(root, 'index.ts'), 'utf8');
    expect(mainIndex).toContain('trafficLightPosition: { x: 7, y: 17 }');

    const titlebarCss = fs.readFileSync(
      path.join(root, 'renderer/components/layout/Titlebar/titlebar.css'),
      'utf8'
    );
    expect(titlebarCss).toMatch(/\.app-titlebar--mac\s*\{[^}]*height:\s*46px;/s);

    const miraChromeCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/native/MiraChrome.module.css'),
      'utf8'
    );
    expect(miraChromeCss).toMatch(/\.navRail\s*\{[^}]*border-inline-end:\s*1px solid var\(--mira-rail-border/s);
    expect(miraChromeCss).toMatch(/\.navRail\[data-frameless='true'\]\s*\{[^}]*width:\s*66px;[^}]*padding:\s*46px 0 12px;/s);
    expect(miraChromeCss).toMatch(/\.statusRail\s*\{[^}]*width:\s*47px;[^}]*border-inline-start:\s*1px solid var\(--mira-rail-border/s);
    expect(miraChromeCss).toMatch(/\.statusBadge\s*\{[^}]*white-space:\s*nowrap;/s);

    const layoutTsx = fs.readFileSync(
      path.join(root, 'renderer/components/layout/Layout.tsx'),
      'utf8'
    );
    expect(layoutTsx).toContain('{showFramelessMira ? null : (');
    expect(layoutTsx).toContain('const showFramelessMira = miraDesktop && isMacOS();');
    expect(layoutTsx).not.toContain('h-36px shrink-0 ps-34px');

    const layoutCss = fs.readFileSync(path.join(root, 'renderer/styles/layout.css'), 'utf8');
    expect(layoutCss).toContain('.layout-sider:not(:has(+ .mira-workspace-island))');

    const sidebarCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/inbox/Sidebar.module.css'),
      'utf8'
    );
    expect(sidebarCss).toContain('background-color: var(--fill');
    expect(sidebarCss).toMatch(/\.head\s*\{[^}]*height:\s*44px;/s);

    const popoverCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/native/AgentModelPopover.module.css'),
      'utf8'
    );
    expect(popoverCss).toMatch(/\.trigger\s*\{[^}]*border:\s*0;[^}]*background:\s*transparent;/s);

    const workbenchCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/Workbench.module.css'),
      'utf8'
    );
    expect(workbenchCss).not.toContain('inset 0 0 0 1px var(--ink)');
    expect(workbenchCss).toMatch(/\.foot\s*\{[^}]*width:\s*calc\(100% - 2 \* var\(--gutter\)\);/s);
    expect(workbenchCss).toMatch(/\.pane \.command:global\(\.arco-btn\)\s*\{[^}]*background:\s*transparent;[^}]*border:\s*0;/s);
    expect(workbenchCss).toContain(":not(:disabled):not([aria-pressed='true']):hover");
    expect(workbenchCss).toContain("data-grid='2x2'");
    expect(workbenchCss).toContain("data-grid='3x2'");
    expect(workbenchCss).toContain("data-tabs='single'");
    expect(workbenchCss).toContain("data-tabs='multi'");
    expect(workbenchCss).toMatch(/\.message\[data-role='user'\] \.bubble\s*\{[^}]*border-radius:\s*12px;/s);
    expect(workbenchCss).toMatch(/\.jump\s*\{[^}]*border-radius:\s*50%;/s);
    expect(workbenchCss).toMatch(/\.app \.pane \.toolbar :global\(\.arco-btn-status-danger\)\s*\{[^}]*border-radius:\s*9px;/s);

    const sendboxCss = fs.readFileSync(
      path.join(root, 'renderer/components/chat/SendBox/sendbox.css'),
      'utf8'
    );
    expect(sendboxCss).toMatch(/\.send-button-custom--disabled\.arco-btn-disabled\s*\{[^}]*background-color:\s*var\(--bg-hover\)/s);

    const guidCss = fs.readFileSync(
      path.join(root, 'renderer/pages/guid/index.module.css'),
      'utf8'
    );
    expect(guidCss).toMatch(/\.guidInputCardWrap\s*\{[^}]*background:\s*transparent;/s);

    const reviewCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/review/ReviewDrawer.module.css'),
      'utf8'
    );
    expect(reviewCss).toMatch(/\.drawerHead\s*\{[^}]*height:\s*38px;/s);

    const themeCss = fs.readFileSync(
      path.join(root, 'renderer/styles/themes/default-color-scheme.css'),
      'utf8'
    );
    expect(themeCss).toContain('--mira-pane-header-single: #ffffff;');
    expect(themeCss).toContain('--mira-pane-header-active: #cfd6ea;');
    expect(themeCss).toContain('--mira-pane-header-inactive: #ededf0;');
    expect(themeCss).toContain('--mira-pane-header: #15161a;');
    expect(themeCss).toContain('--mira-settings-active-bg: #313132;');
  });

  it('renders collapse button in Sidebar header without a fixed footer and keeps SidebarNativeSections in the scroll list', () => {
    const setSiderCollapsed = vi.fn();
    const state = makeState();
    const { container } = render(
      <MemoryRouter>
        <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed }}>
          <SidebarNativeSections.Provider value={<div data-testid='native-conv-marker'>你好</div>}>
            <Sidebar
              data={state}
              request={vi.fn(async () => undefined)}
              activeId=''
              projectId='p-1'
              running={new Set()}
              onNew={vi.fn()}
              onManage={vi.fn()}
              onOpen={vi.fn()}
              onAdd={vi.fn()}
              onScan={vi.fn()}
              onError={vi.fn()}
              onGroup={vi.fn()}
              onBot={vi.fn()}
              active
              onRefresh={vi.fn()}
            />
          </SidebarNativeSections.Provider>
        </LayoutContext.Provider>
      </MemoryRouter>
    );

    const header = container.querySelector('header');
    expect(header).toBeTruthy();
    const collapseBtn = within(header!).getByRole('button', { name: '收起侧栏' });
    fireEvent.click(collapseBtn);
    expect(setSiderCollapsed).toHaveBeenCalledWith(true);

    const marker = screen.getByTestId('native-conv-marker');
    expect(marker).toBeTruthy();
    expect(container.querySelector('footer')).toBeNull();
  });

  it('shows 终端运行中 with running status instead of 打开原生终端 when a non-native solo terminal is active', () => {
    const state = makeState();
    const soloSession = {
      id: 's-solo-live',
      title: 'Pi',
      kind: 'solo' as const,
      targetId: 'pi',
      workspace: '/tmp/html-report',
      projectId: 'p-1',
      updatedAt: Date.now(),
      status: 'idle' as const,
      messages: [],
    };
    state.sessions.push(soloSession);

    render(
      <MemoryRouter>
        <SessionPane
          data={state}
          pane={{ key: 'p-term', tabs: ['s-solo-live'], current: 's-solo-live', projectId: 'p-1' }}
          project={state.projects[0]}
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
          send={vi.fn(async () => true)}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={true}
        />
      </MemoryRouter>
    );

    const root = screen.getByTestId('conversation-root');
    expect(root.querySelector('[class*="meta"]')).toBeNull();
    const head = root.parentElement!.firstElementChild as HTMLElement;
    expect(head.textContent).toContain('终端运行中');
    expect(head.textContent).not.toContain('打开原生终端');
    const statusEl = head.querySelector('[data-status="running"]');
    expect(statusEl).toBeTruthy();

    // Attachment button uses Mira "+" icon (no paperclip)
    const attachBtn = screen.getByRole('button', { name: '添加附件' });
    expect(attachBtn.querySelector('.i-icon-plus')).toBeTruthy();
    expect(attachBtn.querySelector('.i-icon-paperclip')).toBeNull();
  });

  it('renders arrowless workspace folders in Sidebar while keeping aria-expanded toggle and no 主目录 tag', async () => {
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      gitSummary: vi.fn(async () => ({
        isGitRepo: true,
        branch: 'master',
        upstream: 'origin/master',
        staged: 0,
        unstaged: 0,
        untracked: 0,
        totalChanged: 0,
      })),
      search: vi.fn(async () => []),
    };
    const state = makeState();
    const { container } = render(
      <MemoryRouter>
        <Sidebar
          data={state}
          request={vi.fn(async () => undefined)}
          activeId=''
          projectId='p-1'
          running={new Set()}
          onNew={vi.fn()}
          onManage={vi.fn()}
          onOpen={vi.fn()}
          onAdd={vi.fn()}
          onScan={vi.fn()}
          onError={vi.fn()}
          onGroup={vi.fn()}
          onBot={vi.fn()}
          active
          onRefresh={vi.fn()}
        />
      </MemoryRouter>
    );

    const folderBtn = container.querySelector('section button[aria-expanded]') as HTMLButtonElement;
    expect(folderBtn).toBeTruthy();
    expect(folderBtn.querySelector('.i-icon-down')).toBeNull();
    expect(folderBtn.querySelector('.i-icon-right')).toBeNull();
    expect(folderBtn.getAttribute('aria-expanded')).toBe('true');

    fireEvent.click(folderBtn);
    expect(folderBtn.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(folderBtn);
    expect(folderBtn.getAttribute('aria-expanded')).toBe('true');

    const branchRow = screen.queryByTestId('git-branch-row-p-1');
    expect(branchRow).toBeNull();
  });

  it('aligns AgentModelPopover trigger, composer right-side expand/32px send button, and placeholder with Mira', async () => {
    const root = path.resolve(__dirname, '../../../packages/desktop/src');
    const popoverCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/native/AgentModelPopover.module.css'),
      'utf8'
    );
    expect(popoverCss).toMatch(/\.trigger\s*\{[^}]*color:\s*var\(--text-secondary\);[^}]*font-weight:\s*450;/s);

    const workbenchCss = fs.readFileSync(
      path.join(root, 'renderer/pages/swarm/Workbench.module.css'),
      'utf8'
    );
    const primaryBtnMatch = workbenchCss.match(/\.app \.pane \.toolbar :global\(\.arco-btn-primary\)\s*\{[^}]*\}/s);
    expect(primaryBtnMatch).toBeTruthy();
    expect(primaryBtnMatch![0]).toContain('width: 32px;');
    expect(primaryBtnMatch![0]).toContain('height: 32px;');
    expect(primaryBtnMatch![0]).not.toContain('margin-left: auto;');
    expect(workbenchCss).toMatch(/\.command\.toolbarIcon\[aria-pressed='true'\]\s*\{[^}]*color:\s*var\(--primary\);/s);
    expect(workbenchCss).toMatch(/\.toolbarRight\s*\{[^}]*margin-left:\s*auto;/s);
    expect(popoverCss).toMatch(/\.trigger\[aria-expanded='true'\]\s*\{[^}]*color:\s*var\(--text-primary\);/s);

    // 1. AgentModelPopover omits "默认模型" when unset, shows chosen model label when set.
    const { rerender: rerenderPopover, unmount: unmountPopover } = render(
      <AgentModelPopover
        value={{ agent: 'pi', permissionMode: 'chat' }}
        installed={['pi']}
        disabled={false}
        onChange={vi.fn()}
      />
    );
    const trigger = screen.getByTestId('agent-model-trigger');
    expect(trigger.textContent).toContain('Pi');
    expect(trigger.textContent).not.toContain('默认模型');
    expect(trigger.getAttribute('title')).toContain('默认模型');

    rerenderPopover(
      <AgentModelPopover
        value={{ agent: 'pi', model: 'deepseek/deepseek-chat', permissionMode: 'chat' }}
        installed={['pi']}
        disabled={false}
        onChange={vi.fn()}
      />
    );
    expect(screen.getByTestId('agent-model-trigger').textContent).toContain('deepseek/deepseek-chat');
    unmountPopover();

    // 2. Launcher composer has "输入消息..." and working expand/collapse button.
    const state = makeState();
    const { unmount: unmountLauncher } = render(
      <MemoryRouter>
        <SessionPane
          data={state}
          pane={{ key: 'p-launch', tabs: [''], current: '', projectId: 'p-1' }}
          project={state.projects[0]}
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
          send={vi.fn(async () => true)}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </MemoryRouter>
    );
    expect(screen.getByPlaceholderText('输入消息...')).toBeTruthy();
    const launcherExpand = screen.getByTestId('composer-expand-btn');
    const launcherComposer = screen.getByTestId('launcher-composer');
    expect(launcherExpand.getAttribute('aria-label')).toBe('展开输入框');
    expect(launcherExpand.getAttribute('aria-pressed')).toBe('false');
    expect(launcherComposer.getAttribute('data-expanded')).toBeNull();
    fireEvent.click(launcherExpand);
    expect(launcherExpand.getAttribute('aria-label')).toBe('收起输入框');
    expect(launcherExpand.getAttribute('aria-pressed')).toBe('true');
    expect(launcherComposer.getAttribute('data-expanded')).toBe('true');
    fireEvent.click(launcherExpand);
    expect(launcherExpand.getAttribute('aria-pressed')).toBe('false');
    expect(launcherComposer.getAttribute('data-expanded')).toBeNull();
    unmountLauncher();

    // 3. Solo conversation keeps terminal icon after spacer on the right and toggles expand/collapse.
    const soloSession = {
      id: 's-solo-mira',
      title: 'Pi',
      kind: 'solo' as const,
      targetId: 'pi',
      workspace: '/tmp/html-report',
      projectId: 'p-1',
      updatedAt: Date.now(),
      status: 'idle' as const,
      messages: [],
    };
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      nativeOpen: vi.fn(async () => 'shell-key'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
    };
    state.sessions.push(soloSession);
    render(
      <MemoryRouter>
        <SessionPane
          data={state}
          pane={{ key: 'p-conv', tabs: ['s-solo-mira'], current: 's-solo-mira', projectId: 'p-1' }}
          project={state.projects[0]}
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
          send={vi.fn(async () => true)}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={false}
        />
      </MemoryRouter>
    );
    expect(screen.getByPlaceholderText('输入消息...')).toBeTruthy();
    expect(screen.queryByTestId('conversation-shell-split')).toBeNull();
    expect(screen.queryByRole('button', { name: '打开原生终端' })).toBeNull();
    const convExpand = screen.getByTestId('composer-expand-btn');
    const toolbarRight = convExpand.closest('div[class*="toolbarRight"]') as HTMLElement;
    expect(toolbarRight).toBeTruthy();
    const toolbar = toolbarRight.parentElement as HTMLElement;
    const spacer = toolbar.querySelector('[class*="spacer"]') as HTMLElement;
    expect(Boolean(spacer.compareDocumentPosition(convExpand) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true);
    const convComposer = toolbar.closest('[class*="composer"]') as HTMLElement;
    fireEvent.click(convExpand);
    expect(convExpand.getAttribute('aria-pressed')).toBe('true');
    expect(convComposer.getAttribute('data-expanded')).toBe('true');
    fireEvent.click(convExpand);
    expect(convExpand.getAttribute('aria-pressed')).toBe('false');
    expect(convComposer.getAttribute('data-expanded')).toBeNull();
    cleanup();

    // 4. Native history session keeps aria-label synced with active terminal state (no stale w.resume).
    const nativeSession = {
      id: 's-native-active',
      title: 'Pi History',
      kind: 'solo' as const,
      targetId: 'pi',
      workspace: '/tmp/html-report',
      projectId: 'p-1',
      updatedAt: Date.now(),
      status: 'idle' as const,
      native: { agent: 'pi' as const, id: 'native-1', resume: true, updatedAt: Date.now() },
      messages: [],
    };
    state.sessions.push(nativeSession);
    render(
      <MemoryRouter>
        <SessionPane
          data={state}
          pane={{ key: 'p-native', tabs: ['s-native-active'], current: 's-native-active', projectId: 'p-1' }}
          project={state.projects[0]}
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
          send={vi.fn(async () => true)}
          error={vi.fn()}
          onFork={vi.fn()}
          onMove={vi.fn()}
          onCloseOthers={vi.fn()}
          onRecover={vi.fn()}
          terminalActive={true}
        />
      </MemoryRouter>
    );
    const nativeTermBtn = screen.getByRole('button', { name: '返回原生终端' });
    expect(nativeTermBtn.getAttribute('aria-pressed')).toBe('true');
    expect(nativeTermBtn.getAttribute('title')).toBeNull();
  });

  it('filters SettingsSider tabs live with search input and marks active pill with data-active', () => {
    const { container } = render(
      <MemoryRouter initialEntries={['/settings/agent']}>
        <SettingsSider />
      </MemoryRouter>
    );

    const activeEl = container.querySelector('[data-settings-id="agent"]');
    expect(activeEl?.getAttribute('data-active')).toBe('true');
    expect(activeEl?.getAttribute('aria-current')).toBe('page');

    const searchInput = screen.getByTestId('settings-search-input');
    fireEvent.change(searchInput, { target: { value: 'appearance' } });
    expect(container.querySelector('[data-settings-id="appearance"]')).toBeTruthy();
    expect(container.querySelector('[data-settings-id="agent"]')).toBeNull();

    fireEvent.change(searchInput, { target: { value: 'nonexistent-xyz' } });
    expect(screen.getByTestId('settings-search-empty')).toBeTruthy();
  });

  it('selects only the settings route, independent of a skill name containing another tab ID', () => {
    const { container } = render(
      <MemoryRouter initialEntries={['/settings/skills/detail/agent-reach']}>
        <SettingsSider />
      </MemoryRouter>
    );
    const current = container.querySelectorAll('[aria-current="page"]');
    expect(current).toHaveLength(1);
    expect(current[0].getAttribute('data-settings-id')).toBe('skills');
  });

  it('exposes 我的 Bot and 归档会话 entries inside Sidebar header ViewMenu after footer removal', async () => {
    const onManage = vi.fn();
    const state = makeState();
    const { container } = render(
      <MemoryRouter>
        <Sidebar
          data={state}
          request={vi.fn(async () => undefined)}
          activeId=''
          projectId='p-1'
          running={new Set()}
          onNew={vi.fn()}
          onManage={onManage}
          onOpen={vi.fn()}
          onAdd={vi.fn()}
          onScan={vi.fn()}
          onError={vi.fn()}
          onGroup={vi.fn()}
          onBot={vi.fn()}
          active
          onRefresh={vi.fn()}
        />
      </MemoryRouter>
    );

    expect(container.querySelector('footer')).toBeNull();
    const header = container.querySelector('header')!;
    const menuTrigger = within(header).getByRole('button', { name: /筛选|View|视图|更多/ });
    fireEvent.click(menuTrigger);
    const menu = await screen.findByRole('menu');
    expect(within(menu).getByText('归档会话')).toBeTruthy();
    fireEvent.click(within(menu).getByText('我的 Bot'));
    expect(onManage).toHaveBeenCalledWith('bots', undefined, 'p-1');
  });

  it('sets data-tabs single/multi on SessionPane and shows MiraEmptyHero for 0-message solo sessions', () => {
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      nativeOpen: vi.fn(async () => 'shell-key'),
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: vi.fn(),
      nativeListen: vi.fn(() => () => undefined),
    };
    const state = makeState();
    state.sessions.push({
      id: 's-empty-solo',
      title: 'Pi',
      kind: 'solo' as const,
      targetId: 'pi',
      workspace: '/tmp/html-report',
      projectId: 'p-1',
      updatedAt: Date.now(),
      status: 'idle' as const,
      messages: [],
    });

    const baseProps = {
      data: state,
      project: state.projects[0],
      installed: ['pi'],
      request: vi.fn(async () => undefined),
      current: true,
      select: vi.fn(),
      close: vi.fn(),
      split: vi.fn(),
      expand: vi.fn(),
      solo: false,
      canExpand: false,
      start: vi.fn(),
      manage: vi.fn(),
      loading: false,
      refresh: vi.fn(),
      drafts: new Map(),
      pending: new Set(),
      send: vi.fn(async () => true),
      error: vi.fn(),
      onFork: vi.fn(),
      onMove: vi.fn(),
      onCloseOthers: vi.fn(),
      onRecover: vi.fn(),
      terminalActive: false,
    };

    const { container, rerender } = render(
      <MemoryRouter>
        <SessionPane {...baseProps} pane={{ key: 'p-single', tabs: ['s-empty-solo'], current: 's-empty-solo', projectId: 'p-1' }} />
      </MemoryRouter>
    );
    expect(container.querySelector('[data-tabs="single"]')).toBeTruthy();
    expect(screen.queryByTestId('conversation-shell-split')).toBeNull();
    expect(screen.getByText(/输入提示词开始新会话/)).toBeTruthy();
    expect(container.textContent).not.toContain('工具使用本机的登录状态');

    // Crisp Mira green online dot tokens
    const themeCss = fs.readFileSync(
      path.resolve(process.cwd(), 'packages/desktop/src/renderer/styles/themes/default-color-scheme.css'),
      'utf8'
    );
    expect(themeCss).toContain('--mira-dot-online: #34c759;');
    expect(themeCss).toContain('--mira-dot-online: #30d158;');

    // Regular solo session footer omits disclaimer and redundant permission text
    expect(container.querySelector('[class*="foot"]')?.textContent).not.toContain('只读问答');

    rerender(
      <MemoryRouter>
        <SessionPane {...baseProps} pane={{ key: 'p-multi', tabs: ['s-empty-solo', 's-unread'], current: 's-empty-solo', projectId: 'p-1' }} />
      </MemoryRouter>
    );
    expect(container.querySelector('[data-tabs="multi"]')).toBeTruthy();
  });

  it('clears unsaved API key input when switching agents in AgentModelPopover', async () => {
    const Wrapper = () => {
      const [val, setVal] = React.useState<{ agent: 'pi' | 'codex'; permissionMode: 'chat' }>({
        agent: 'pi',
        permissionMode: 'chat',
      });
      return (
        <AgentModelPopover
          value={val}
          installed={['pi', 'codex']}
          disabled={false}
          onChange={(next) => setVal({ agent: next.agent as 'pi' | 'codex', permissionMode: 'chat' })}
        />
      );
    };
    (window as unknown as { swarm: Record<string, unknown> }).swarm = {
      catalog: vi.fn(async (agent: string) => ({ agent, models: [] })),
      health: vi.fn(async () => [
        { agent: 'pi', installed: true, authenticated: false },
        { agent: 'codex', installed: true, authenticated: false },
      ]),
      agentAuth: vi.fn(async (agent: string) => ({
        ok: true,
        status: { agent, installed: true, authenticated: false, supportsApiKey: true, supportsBrowserLogin: false, supportsLogout: false },
      })),
    };

    render(<Wrapper />);
    fireEvent.click(screen.getByTestId('agent-model-trigger'));
    const pop = await screen.findByTestId('agent-model-popover');
    fireEvent.click(within(pop).getByRole('button', { name: /未认证|本机账号/ }));
    const keyInput = (await within(pop).findByPlaceholderText('输入 API Key')) as HTMLInputElement;
    fireEvent.change(keyInput, { target: { value: 'sk-secret-pi-key' } });
    expect(keyInput.value).toBe('sk-secret-pi-key');

    fireEvent.click(within(pop).getByRole('option', { name: 'Codex' }));
    await waitFor(() => expect(within(pop).queryByPlaceholderText('输入 API Key')).toBeNull());
    fireEvent.click(within(pop).getByRole('button', { name: /未认证|本机账号/ }));
    const nextKeyInput = (await within(pop).findByPlaceholderText('输入 API Key')) as HTMLInputElement;
    expect(nextKeyInput.value).toBe('');
  });
});
