import React, { useState } from 'react';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { LayoutContext } from '@renderer/hooks/context/LayoutContext';
import { Collaboration } from '@renderer/pages/swarm/native/Integration';
import {
  SessionPane,
  resetSwarmSessionUiState,
  type SessionPaneProps,
} from '@renderer/pages/swarm/SessionPane';
import type { ReviewOp, ReviewReply, Session, State } from '@renderer/pages/swarm/types';

const { xtermDisposeSpy } = vi.hoisted(() => ({ xtermDisposeSpy: vi.fn() }));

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
    dispose() {
      xtermDisposeSpy();
    }
  }
  return { Terminal: MockXTerm };
});

vi.mock('@xterm/addon-fit', () => ({
  FitAddon: class MockFitAddon {
    fit() {}
  },
}));

const SHA_A = 'a'.repeat(64);

function makeState(overrides?: Partial<State>): State {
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
        agent: 'codex',
        model: 'gpt-5-codex',
        enabled: true,
        routingPrompt: '写代码',
        permissionMode: 'agent',
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt: '2026-01-01T00:00:00Z',
      },
    ],
    groups: [
      {
        id: 'grp-1',
        name: '审阅群 A',
        ownerId: 'lead',
        memberIds: ['coder'],
        projectId: 'proj-1',
        activeTurnId: 'turn-1',
        binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
      },
      {
        id: 'grp-2',
        name: '审阅群 B',
        ownerId: 'lead',
        memberIds: ['coder'],
        projectId: 'proj-1',
        binding: { groupId: 'grp-2', bindingEpoch: 'ep-2', directoryIdentity: 'dev-ino:v1:1:200' },
      },
    ],
    sessions: [
      {
        id: 'sess-grp-1',
        title: '审阅群 A',
        kind: 'group',
        targetId: 'grp-1',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'done',
        messages: [
          { role: 'user', name: '我', text: '请修改 note.txt', at: 1700000000000, turnId: 'turn-1' },
          {
            role: 'assistant',
            name: '后端开发',
            text: '已生成候选补丁',
            at: 1700000005000,
            turnId: 'turn-1',
            runId: 'run-1',
            rootRunId: 'run-1',
            patchId: 'run-1',
            status: 'skipped',
            counts: { added: 1, removed: 0 },
            changedPaths: ['note.txt', 'src/app.ts'],
          },
        ],
      },
      {
        id: 'sess-grp-2',
        title: '审阅群 B',
        kind: 'group',
        targetId: 'grp-2',
        workspace: '/tmp/other',
        workspaceIdentity: '1:200',
        projectId: 'proj-1',
        status: 'idle',
        messages: [],
      },
      {
        id: 'sess-solo-1',
        title: 'Codex 直聊',
        kind: 'solo',
        targetId: 'codex',
        workspace: '/tmp/swarmbot',
        workspaceIdentity: '1:100',
        projectId: 'proj-1',
        status: 'idle',
        messages: [],
      },
    ],
    ...overrides,
  };
}

function makeReviewMock(
  overrides?: Partial<Record<ReviewOp, (body: Record<string, unknown>, intentId?: string) => Promise<ReviewReply> | ReviewReply>>
) {
  const calls: Array<{ op: ReviewOp; body: Record<string, unknown>; intentId?: string }> = [];
  const fn = vi.fn(async (op: ReviewOp, body: Record<string, unknown>, intentId?: string): Promise<ReviewReply> => {
    calls.push({ op, body, intentId });
    const handler = overrides?.[op];
    if (handler) return await handler(body, intentId);
    switch (op) {
      case 'readSnapshot':
        return {
          ok: true,
          data: {
            group: { id: String(body.groupId), name: '审阅群 A' },
            revision: '1',
            lastReadSeq: '1',
            latestSeq: '2',
            activeTurns: [],
            recentTurns: [{ id: 'turn-1', groupId: String(body.groupId), status: 'completed' }],
            selectedTurn: {
              turn: { id: 'turn-1', groupId: String(body.groupId), status: 'completed' },
              dispatches: [
                {
                  id: 'disp-1',
                  turnId: 'turn-1',
                  planOrder: 0,
                  phase: 'member',
                  modelKey: 'gpt-5-codex',
                  rootBotId: 'coder',
                  dispatchState: 'settled',
                },
              ],
              runs: [
                {
                  runId: 'run-1',
                  turnId: 'turn-1',
                  dispatchId: 'disp-1',
                  rootRunId: 'run-1',
                  slotEpoch: 1,
                  botId: 'coder',
                  senderModel: 'gpt-5-codex-actual',
                  terminalReceipt: { status: 'completed', reasonCode: 'WORKBENCH_DONE' },
                  drainReceipt: { verdict: 'tree_exited' },
                },
              ],
            },
            recentMessages: [],
          },
        };
      case 'listFiles':
        return {
          ok: true,
          data: {
            binding: { groupId: String(body.groupId), bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
            entries: [
              { relativePath: 'note.txt', kind: 'file', version: 'v1' },
              { relativePath: 'docs', kind: 'directory', version: 'v2' },
            ],
            next: null,
            complete: true,
            skipped: 0,
          },
        };
      case 'readFile':
        return {
          ok: true,
          data: {
            kind: 'text',
            version: 'v1',
            sha256: SHA_A,
            text: 'hello readonly preview\n',
            next: null,
            truncated: false,
          },
        };
      case 'prepareAttachment':
        return {
          ok: true,
          data: {
            binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
            attachments: [{ kind: 'file', name: 'note.txt', preview: 'hello', truncated: false }],
            attachment: { kind: 'file', name: 'note.txt', preview: 'hello', truncated: false },
          },
        };
      case 'prepareWorkspaceScope':
        return {
          ok: true,
          data: {
            binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
            paths: (body.paths as string[]) ?? ['note.txt'],
            totalBytes: 24,
          },
        };
      case 'changes':
        return {
          ok: true,
          data: {
            items: [
              {
                runKey: { groupId: 'grp-1', turnId: 'turn-1', runId: 'run-1' },
                dispatchId: 'disp-1',
                botId: 'coder',
                slotEpoch: '1',
                modelKey: 'gpt-5-codex',
                senderModel: 'gpt-5-codex',
                originalStatus: 'skipped',
                publication: 'notRecorded',
                availability: 'available',
                revision: 'rev-1',
                files: [
                  {
                    relativePath: 'note.txt',
                    oldExists: true,
                    newExists: true,
                    kind: 'modified',
                    counts: { added: 1, removed: 0 },
                  },
                ],
              },
              {
                runKey: { groupId: 'grp-1', turnId: 'turn-1', runId: 'run-2' },
                dispatchId: 'disp-2',
                botId: 'coder',
                slotEpoch: '2',
                modelKey: 'gpt-5-codex',
                senderModel: 'gpt-5-codex',
                originalStatus: 'skipped',
                publication: 'notRecorded',
                availability: 'available',
                revision: 'rev-1',
                files: [
                  {
                    relativePath: 'note.txt',
                    oldExists: true,
                    newExists: true,
                    kind: 'modified',
                    counts: { added: 1, removed: 0 },
                  },
                ],
              },
            ],
            next: null,
            complete: true,
          },
        };
      case 'readChange':
        if (body.mode === 'raw') {
          return {
            ok: true,
            data: {
              mode: 'raw',
              text: '--- a/note.txt\n+++ b/note.txt\n@@ -1 +1,2 @@\n before\n+after\n',
              next: null,
              length: 55,
              revision: 'rev-1',
              sha256: SHA_A,
            },
          };
        }
        if ((body.offset ?? 0) === 0) {
          return {
            ok: true,
            data: {
              mode: 'lines',
              revision: 'rev-1',
              oldExists: true,
              newExists: true,
              oldLength: 7,
              newLength: 13,
              side: 'old',
              offset: 0,
              text: 'before\n',
              next: 7,
              mapping: {
                counts: { added: 1, removed: 0 },
                eolChange: false,
                rows: [['equal', 1, 1, 0, 7]],
              },
            },
          };
        }
        return {
          ok: true,
          data: {
            mode: 'lines',
            revision: 'rev-1',
            oldExists: true,
            newExists: true,
            oldLength: 7,
            newLength: 13,
            side: 'new',
            offset: 0,
            text: 'before\nafter\n',
            next: null,
            mapping: {
              counts: { added: 1, removed: 0 },
              eolChange: false,
              rows: [
                ['equal', 1, 1, 0, 7],
                ['insert', null, 2, 7, 13],
              ],
            },
          },
        };
      case 'gitChanges':
        return {
          ok: true,
          data: {
            binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
            snapshot: 'snap-1',
            entries: [
              {
                entryId: 'g-1',
                section: 'staged',
                path: 'shared.ts',
                status: 'modified',
                sides: { oldExists: true, newExists: true },
                comparable: true,
              },
              {
                entryId: 'g-2',
                section: 'unstaged',
                path: 'shared.ts',
                status: 'modified',
                sides: { oldExists: true, newExists: true },
                comparable: true,
              },
              {
                entryId: 'g-3',
                section: 'untracked',
                path: 'scratch.txt',
                status: 'added',
                sides: { oldExists: false, newExists: true },
                comparable: true,
              },
              {
                entryId: 'g-4',
                section: 'conflict',
                path: 'merge.ts',
                status: 'conflict',
                sides: { oldExists: false, newExists: false, conflictStages: [true, true, true] },
                comparable: false,
                reason: 'unmerged_index',
              },
            ],
            next: null,
            complete: true,
            limited: false,
          },
        };
      case 'gitSides':
        return {
          ok: true,
          data: {
            oldExists: true,
            newExists: true,
            oldLength: 4,
            newLength: 4,
            side: 'new',
            offset: 0,
            text: 'new\n',
            next: null,
            mapping: {
              counts: { added: 1, removed: 1 },
              rows: [
                { op: 'delete', oldLine: 1, newLine: null, text: 'old' },
                { op: 'insert', oldLine: null, newLine: 1, text: 'new' },
              ],
            },
          },
        };
      case 'workspacePatch':
        if (body.action === 'prepare') {
          return {
            ok: true,
            data: {
              runId: String(body.runId),
              patchId: String(body.runId),
              revision: String(body.revision),
              sha256: SHA_A,
              changedPaths: ['note.txt', 'src/app.ts'],
              originalStatus: 'skipped',
              canApply: true,
              reviewId: 'rev-ticket-1',
              expiresInMs: 300000,
              applySeq: '1',
            },
          };
        }
        if (body.action === 'confirm') {
          return {
            ok: true,
            data: {
              runId: String(body.runId),
              patchId: String(body.patchId),
              publication: 'applied',
              applySeq: String(body.applySeq),
              deduplicated: false,
            },
          };
        }
        if (body.action === 'discard') {
          return { ok: true, data: { runId: String(body.runId), discarded: true } };
        }
        return {
          ok: true,
          data: {
            runId: String(body.runId),
            patchId: String(body.patchId),
            publication: 'applied',
            applySeq: String(body.applySeq ?? '1'),
            deduplicated: true,
          },
        };
      case 'runEvents':
        return {
          ok: true,
          data: {
            rootRunId: 'run-1',
            groupId: 'grp-1',
            turnId: 'turn-1',
            nodes: [
              {
                runId: 'run-1',
                parentRunId: null,
                slotId: 'slot-1',
                slotEpoch: 1,
                botId: 'coder',
                status: 'failed',
                handoff: { status: 'failed', summary: '测试失败需要替换' },
                telemetry: {
                  usage: { totalTokens: 1500 },
                  steps: { value: 3, unit: 'step' },
                  tools: [{ name: 'bash', count: 2, running: 0, errors: 1 }],
                },
              },
            ],
            streams: [{ runId: 'run-1', events: [], nextSeq: 2, earliestSeq: 1, hasMore: false }],
          },
        };
      case 'readFailureReports':
        return {
          ok: true,
          data: {
            reports: [
              {
                runId: 'run-1',
                dispatchId: 'disp-1',
                botId: 'coder',
                slotEpoch: 1,
                classification: 'recoverable',
                reason: 'WORKBENCH_FAILED',
                replacementCandidates: ['coder'],
              },
            ],
          },
        };
      case 'replaceRun':
        return {
          ok: true,
          data: {
            turnId: String(body.turnId),
            dispatchId: 'disp-1',
            slotId: 'slot-1',
            slotEpoch: 2,
            runId: 'run-1-retry',
            rootRunId: 'run-1',
          },
        };
      default:
        return { ok: true, data: {} };
    }
  });
  return { fn, calls };
}

function Harness({
  initialSessionId = 'sess-grp-1',
  state = makeState(),
  sendMock = vi.fn(async () => true),
  isMobile = false,
  current = true,
  hubActive,
}: {
  initialSessionId?: string;
  state?: State;
  sendMock?: SessionPaneProps['send'];
  isMobile?: boolean;
  current?: boolean;
  hubActive?: boolean;
}) {
  const [currentId, setCurrentId] = useState(initialSessionId);
  const [siderCollapsed, setSiderCollapsed] = useState(false);
  const drafts = React.useMemo(() => new Map<string, string>(), []);
  const content = (
    <LayoutContext.Provider value={{ isMobile, siderCollapsed, setSiderCollapsed }}>
      <div data-testid='sider-state'>{siderCollapsed ? 'collapsed' : 'expanded'}</div>
      <button type='button' onClick={() => setSiderCollapsed(false)}>
        manual-expand-sider
      </button>
      <SessionPane
        data={state}
        pane={{ key: 'first', tabs: state.sessions.map((s) => s.id), current: currentId }}
        installed={['codex']}
        request={vi.fn(async () => undefined)}
        current={current}
        select={(id) => setCurrentId(id)}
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
        error={vi.fn()}
        onFork={vi.fn()}
        onMove={vi.fn()}
        onCloseOthers={vi.fn()}
        onRecover={vi.fn()}
        terminalActive={false}
      />
    </LayoutContext.Provider>
  );
  if (hubActive === undefined) return content;
  return (
    <Collaboration.Provider
      value={{
        sidebar: <div />,
        stage: null,
        active: hubActive,
        ready: true,
        installed: ['codex'],
        projects: state.projects,
        hasHistory: true,
        showTools: vi.fn(),
        newTool: vi.fn(),
        openBot: vi.fn(),
        newGroup: vi.fn(),
        groups: vi.fn(),
        workspaces: vi.fn(),
        startTool: vi.fn(),
      }}
    >
      {content}
    </Collaboration.Provider>
  );
}

async function openGroupView(name: string) {
  const more = screen.getByTestId('review-drawer-triggers');
  expect(more).toHaveAttribute('aria-haspopup', 'menu');
  fireEvent.click(more);
  fireEvent.click(await screen.findByRole('menuitem', { name }));
}

describe('SwarmBot v1.4 review drawer, multi-tab terminal/preview, diff, approval & git', () => {
  let nativeOpen: ReturnType<typeof vi.fn>;
  let nativeEnd: ReturnType<typeof vi.fn>;
  let nativeListener: ((sid: string, key: string, chunk: Uint8Array | null, reason?: string) => void) | null;

  beforeEach(() => {
    resetSwarmSessionUiState();
    xtermDisposeSpy.mockClear();
    nativeListener = null;
    nativeOpen = vi.fn(async (_id: string, _cols: number, _rows: number, tabId?: string) => `key-${tabId ?? 'default'}`);
    nativeEnd = vi.fn();
    const { fn } = makeReviewMock();
    window.swarm = {
      request: vi.fn(async () => ({ ok: true as const, data: makeState() })),
      review: fn as unknown as NonNullable<Window['swarm']>['review'],
      choose: vi.fn(async () => null),
      scan: vi.fn(async () => []),
      finder: vi.fn(async () => undefined),
      search: vi.fn(async () => []),
      nativeOpen: nativeOpen as unknown as NonNullable<Window['swarm']>['nativeOpen'],
      nativeWrite: vi.fn(async () => undefined),
      nativeResize: vi.fn(),
      nativeEnd: nativeEnd as unknown as NonNullable<Window['swarm']>['nativeEnd'],
      nativeListen: vi.fn((cb: (sid: string, key: string, chunk: Uint8Array | null, reason?: string) => void) => {
        nativeListener = cb;
        return () => {
          if (nativeListener === cb) nativeListener = null;
        };
      }),
      tools: vi.fn(async () => ['codex']),
      catalog: vi.fn(async () => ({ agent: 'codex', models: [] })),
      listen: vi.fn(() => () => undefined),
    };
  });

  afterEach(() => {
    cleanup();
  });

  it('defaults drawer collapsed on groups, hides triggers on solo, temporarily narrows sidebar, and supports F6/F7/F8 with IME/dialog guards', async () => {
    render(<Harness initialSessionId='sess-grp-1' />);

    // Default collapsed
    expect(screen.queryByTestId('review-drawer')).toBeNull();
    expect(screen.getByTestId('review-drawer-triggers')).toHaveAccessibleName('群聊与标签页操作');
    expect(screen.queryByRole('button', { name: '协作拓扑' })).toBeNull();
    expect(screen.getByTestId('sider-state').textContent).toBe('expanded');

    const root = screen.getByTestId('conversation-root');

    // IME composing must NOT trigger F6
    fireEvent.keyDown(root, { key: 'F6', keyCode: 229 });
    expect(screen.queryByTestId('review-drawer')).toBeNull();

    // Open drawer with F6 -> topology tab + sidebar temporarily collapsed
    fireEvent.keyDown(root, { key: 'F6' });
    const drawer = await screen.findByTestId('review-drawer');
    expect(within(drawer).getByRole('tab', { name: '协作拓扑' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('sider-state').textContent).toBe('collapsed');

    // F7 toggles topology <-> receipts
    fireEvent.keyDown(root, { key: 'F7' });
    expect(within(drawer).getByRole('tab', { name: '运行收据' })).toHaveAttribute('aria-selected', 'true');
    fireEvent.keyDown(root, { key: 'F7' });
    expect(within(drawer).getByRole('tab', { name: '协作拓扑' })).toHaveAttribute('aria-selected', 'true');

    // F8 focuses chat composer
    fireEvent.keyDown(root, { key: 'F8' });
    const textarea = screen.getByPlaceholderText('输入消息，输入 @ 选择成员');
    await waitFor(() => expect(document.activeElement).toBe(textarea));

    // When a real modal (aria-modal="true") is open, F6 must not close drawer
    const fakeModal = document.createElement('div');
    fakeModal.setAttribute('role', 'dialog');
    fakeModal.setAttribute('aria-modal', 'true');
    document.body.appendChild(fakeModal);
    fireEvent.keyDown(root, { key: 'F6' });
    expect(screen.getByTestId('review-drawer')).toBeTruthy();
    fakeModal.remove();

    // Manual sidebar expand is respected when closing drawer
    fireEvent.click(screen.getByText('manual-expand-sider'));
    expect(screen.getByTestId('sider-state').textContent).toBe('expanded');
    fireEvent.keyDown(root, { key: 'F6' });
    expect(screen.queryByTestId('review-drawer')).toBeNull();
    expect(screen.getByTestId('sider-state').textContent).toBe('expanded');

    // Solo session has no review drawer triggers
    fireEvent.click(screen.getByRole('button', { name: 'Codex' }));
    expect(screen.queryByTestId('review-drawer-triggers')).toBeNull();
  });

  it('supports multiple concurrent native terminal tabs with distinct tabIds, preserves chat draft, and closing tab does not end process', async () => {
    render(<Harness initialSessionId='sess-solo-1' />);

    const input = screen.getByPlaceholderText('输入消息...');
    fireEvent.change(input, { target: { value: '保留草稿内容' } });

    fireEvent.click(screen.getByRole('button', { name: '标签页操作' }));
    const menu1 = await screen.findByRole('menu');
    fireEvent.click(within(menu1).getByText('打开原生终端'));
    await waitFor(() => expect(nativeOpen).toHaveBeenCalledTimes(1));
    const firstTabId = nativeOpen.mock.calls[0][3];
    expect(firstTabId).toMatch(/^term-\d+$/);

    // Open second concurrent terminal tab via + button on inner tab bar
    fireEvent.click(within(screen.getByTestId('inner-tab-bar')).getByRole('button', { name: '新建原生终端' }));
    await waitFor(() => expect(nativeOpen).toHaveBeenCalledTimes(2));
    const secondTabId = nativeOpen.mock.calls[1][3];
    expect(secondTabId).toMatch(/^term-\d+$/);
    expect(secondTabId).not.toBe(firstTabId);

    // Switch back to chat -> draft preserved
    fireEvent.click(screen.getByRole('tab', { name: '聊天' }));
    expect((screen.getByPlaceholderText('输入消息...') as HTMLTextAreaElement).value).toBe('保留草稿内容');

    // Close a terminal tab -> does NOT call nativeEnd
    const closeBtns = within(screen.getByTestId('inner-tab-bar')).getAllByRole('button', {
      name: /关掉标签不会停止任务|关闭标签页/,
    });
    fireEvent.click(closeBtns[0]);
    expect(nativeEnd).not.toHaveBeenCalled();
  });

  it('browsing files never triggers attachment/scope; explicit confirm adds to separate composer lists and sends with publishMode', async () => {
    const mock = makeReviewMock();
    window.swarm!.review = mock.fn as unknown as NonNullable<Window['swarm']>['review'];
    const sendMock = vi.fn(async () => true);

    render(<Harness initialSessionId='sess-grp-1' sendMock={sendMock} />);
    await openGroupView('文件');

    const fileBtn = await screen.findByRole('button', { name: 'note.txt' });
    fireEvent.click(fileBtn);

    await screen.findByTestId('file-preview-pane');
    expect(screen.getByText(/hello readonly preview/)).toBeTruthy();

    // Pure browse/preview must NEVER call prepareAttachment or prepareWorkspaceScope
    expect(mock.calls.some((c) => c.op === 'prepareAttachment' || c.op === 'prepareWorkspaceScope')).toBe(false);

    // Explicit confirm: add to message attachments
    fireEvent.click(screen.getByRole('button', { name: '加入消息附件' }));
    const confirmAttachBtn = await screen.findByRole('button', { name: /确\s*定|OK/i });
    fireEvent.click(confirmAttachBtn);
    await waitFor(() => expect(mock.calls.some((c) => c.op === 'prepareAttachment')).toBe(true));

    // Explicit confirm: add to turn write scope
    fireEvent.click(screen.getAllByRole('button', { name: '选入本轮授权' })[0]);
    const confirmScopeBtn = await screen.findByRole('button', { name: /确\s*定|OK/i });
    fireEvent.click(confirmScopeBtn);
    await waitFor(() => expect(mock.calls.some((c) => c.op === 'prepareWorkspaceScope')).toBe(true));

    // Return to chat tab to inspect separate composer buckets and send
    fireEvent.click(screen.getByRole('tab', { name: '聊天' }));
    expect(screen.getByTestId('composer-attachments')).toBeTruthy();
    expect(screen.getByTestId('composer-workspace-scope')).toBeTruthy();

    const textarea = screen.getByPlaceholderText('输入消息，输入 @ 选择成员');
    fireEvent.change(textarea, { target: { value: '请修改 note.txt' } });
    fireEvent.click(screen.getByRole('button', { name: '发送' }));

    await waitFor(() => expect(sendMock).toHaveBeenCalledTimes(1));
    const extras = sendMock.mock.calls[0][3];
    expect(extras?.publishMode).toBe('auto');
    expect(extras?.attachments).toHaveLength(1);
    expect(extras?.workspacePaths).toEqual(['note.txt']);
  });

  it('drops stale late listFiles responses and clears preview tabs when switching groups or binding changes', async () => {
    let resolveSlow!: (value: ReviewReply) => void;
    const mock = makeReviewMock({
      listFiles: (body) => {
        if (body.groupId === 'grp-1') {
          return new Promise<ReviewReply>((resolve) => {
            resolveSlow = resolve;
          });
        }
        return {
          ok: true,
          data: {
            binding: { groupId: 'grp-2', bindingEpoch: 'ep-2', directoryIdentity: 'dev-ino:v1:1:200' },
            entries: [{ relativePath: 'group-b-only.ts', kind: 'file', version: 'vb' }],
            next: null,
            complete: true,
            skipped: 0,
          },
        };
      },
    });
    window.swarm!.review = mock.fn as unknown as NonNullable<Window['swarm']>['review'];

    render(<Harness initialSessionId='sess-grp-1' />);
    await openGroupView('文件');

    // Switch to Group B before Group A responds
    fireEvent.click(screen.getByRole('button', { name: '审阅群 B' }));
    await openGroupView('文件');
    await screen.findByRole('button', { name: 'group-b-only.ts' });

    // Resolve slow Group A response now -> must be discarded!
    resolveSlow({
      ok: true,
      data: {
        binding: { groupId: 'grp-1', bindingEpoch: 'ep-1', directoryIdentity: 'dev-ino:v1:1:100' },
        entries: [{ relativePath: 'stale-group-a.ts', kind: 'file', version: 'va' }],
        next: null,
        complete: true,
        skipped: 0,
      },
    });

    await new Promise((r) => setTimeout(r, 30));
    expect(screen.queryByText('stale-group-a.ts')).toBeNull();
    expect(screen.getByRole('button', { name: 'group-b-only.ts' })).toBeTruthy();
  });

  it('lists S-06 identical-SHA runs separately, renders unified/split/raw diff from shared mapping, and handles whole-patch confirm & batch reject', async () => {
    const mock = makeReviewMock();
    window.swarm!.review = mock.fn as unknown as NonNullable<Window['swarm']>['review'];

    render(<Harness initialSessionId='sess-grp-1' />);
    await openGroupView('变更');

    // S-06: Two separate run cards for identical SHA/revision
    const runCards = await screen.findAllByTestId('change-run-card');
    expect(runCards).toHaveLength(2);
    expect(runCards[0].getAttribute('data-run-key')).toBe('run-1::1');
    expect(runCards[1].getAttribute('data-run-key')).toBe('run-2::2');

    // Clicking file ONLY opens read-only diff tab, never prepares patch
    fireEvent.click(within(runCards[0]).getByRole('button', { name: /note\.txt/ }));
    await screen.findByTestId('diff-unified-table');
    expect(screen.getByText('任务开始时 → 成员提议')).toBeTruthy();
    expect(within(screen.getByTestId('diff-unified-table')).getByText('+')).toBeTruthy();
    expect(within(screen.getByTestId('diff-unified-table')).getByText('after')).toBeTruthy();
    expect(mock.calls.some((c) => c.op === 'workspacePatch')).toBe(false);

    // Switch unified -> split shares the SAME mapping without re-calling readChange
    const readCallsBeforeSplit = mock.calls.filter((c) => c.op === 'readChange').length;
    fireEvent.click(screen.getByRole('tab', { name: '左右并排' }));
    const splitTable = await screen.findByTestId('diff-split-table');
    expect(splitTable.querySelector('[data-spacer="true"]')).toBeTruthy();
    expect(mock.calls.filter((c) => c.op === 'readChange').length).toBe(readCallsBeforeSplit);

    // Switch to raw patch
    fireEvent.click(screen.getByRole('tab', { name: '原始补丁' }));
    await screen.findByTestId('diff-raw-view');
    expect(screen.getByText(/\+after/)).toBeTruthy();

    // Whole-patch prepare -> modal lists ALL changedPaths -> confirm publish
    fireEvent.click(within(runCards[0]).getByRole('button', { name: '应用整份补丁' }));
    const modal = await screen.findByTestId('patch-approval-modal');
    expect(within(modal).getByTestId('patch-all-paths').textContent).toContain('note.txt');
    expect(within(modal).getByTestId('patch-all-paths').textContent).toContain('src/app.ts');

    fireEvent.click(within(modal).getByRole('button', { name: '确认发布整份补丁' }));
    await screen.findByTestId('patch-applied-banner');
    const confirmCall = mock.calls.find((c) => c.op === 'workspacePatch' && c.body.action === 'confirm');
    expect(confirmCall?.body).toMatchObject({
      action: 'confirm',
      runId: 'run-1',
      patchId: 'run-1',
      sha256: SHA_A,
      reviewId: 'rev-ticket-1',
      applySeq: '1',
      confirm: true,
    });
    expect(confirmCall?.intentId).toBeTruthy();

    // Close first modal, test batch reject on second run card
    fireEvent.click(within(modal).getByRole('button', { name: '关闭标签页' }));
    fireEvent.click(within(runCards[1]).getByRole('button', { name: '应用整份补丁' }));
    const modal2 = await screen.findByTestId('patch-approval-modal');
    fireEvent.click(within(modal2).getByRole('button', { name: '整批退回 .patch' }));
    await waitFor(() =>
      expect(
        mock.calls.some((c) => c.op === 'workspacePatch' && c.body.action === 'discard' && c.body.rejectBatch === true)
      ).toBe(true)
    );
  });

  it('renders Workspace Git strictly read-only with dual staged/unstaged entries and zero mutation buttons', async () => {
    render(<Harness initialSessionId='sess-grp-1' />);
    await openGroupView('变更');
    fireEvent.click(screen.getByRole('button', { name: '工作区 Git' }));

    const gitView = await screen.findByTestId('workspace-git-view');
    expect(within(gitView).getByTestId('git-readonly-banner').textContent).toContain('可能含本人或其他工具的修改');
    expect(within(gitView).getByTestId('git-section-staged').textContent).toContain('shared.ts');
    expect(within(gitView).getByTestId('git-section-unstaged').textContent).toContain('shared.ts');
    expect(within(gitView).getByTestId('git-section-untracked').textContent).toContain('scratch.txt');
    expect(within(gitView).getByTestId('git-section-conflict').textContent).toContain('merge.ts');

    // Zero apply / stage / revert / commit / send buttons
    expect(within(gitView).queryByRole('button', { name: /应用|暂存|还原|提交|发送/ })).toBeNull();

    // Clicking comparable entry opens read-only gitSides diff
    fireEvent.click(within(within(gitView).getByTestId('git-section-staged')).getByRole('button', { name: /shared\.ts/ }));
    await screen.findByTestId('diff-unified-table');
    expect(within(screen.getByTestId('line-diff-pane')).getByText('HEAD → stage 0')).toBeTruthy();
  });

  it('supports bidirectional message <-> topology jump and replaceRun without privilege escalation, and new messages never steal drawer focus', async () => {
    const mock = makeReviewMock();
    window.swarm!.review = mock.fn as unknown as NonNullable<Window['swarm']>['review'];
    const baseState = makeState();

    const { rerender } = render(<Harness initialSessionId='sess-grp-1' state={baseState} />);

    // Message card with file changes keeps +1 -0 and View changes, without status badge or inline topology jump
    const metaBar = screen.getByTestId('message-review-meta');
    expect(metaBar.textContent).toContain('+1');
    expect(metaBar.textContent).toContain('-0');
    expect(within(metaBar).queryByRole('button', { name: '定位到拓扑节点' })).toBeNull();
    expect(within(metaBar).queryByText('仅生成补丁')).toBeNull();
    expect(within(metaBar).queryByText('已回复')).toBeNull();

    // Jump to topology node from the change run card inside the review drawer
    fireEvent.click(within(metaBar).getByRole('button', { name: '查看变更' }));
    const runCards = await screen.findAllByTestId('change-run-card');
    const runCard = runCards.find((el) => el.getAttribute('data-run-key')?.includes('run-1')) ?? runCards[0];
    expect(runCard.getAttribute('data-run-key')).toContain('run-1');
    fireEvent.click(within(runCard).getByRole('button', { name: '定位到拓扑节点' }));
    const node = await screen.findByTestId('topology-node');
    expect(node.getAttribute('data-highlighted')).toBe('true');

    // Open node popover via keyboard Enter
    node.focus();
    fireEvent.keyDown(node, { key: 'Enter' });
    const popover = await screen.findByTestId('topology-node-popover');
    expect(popover.textContent).toContain('1.5k');
    expect(popover.textContent).toContain('3 步');

    // New message arrives while user is focused in drawer -> focus must NOT be stolen
    const locateMsgBtn = within(popover).getByRole('button', { name: '定位到消息' });
    locateMsgBtn.focus();
    const updatedState = makeState({
      sessions: baseState.sessions.map((s) =>
        s.id === 'sess-grp-1'
          ? { ...s, messages: [...s.messages, { role: 'assistant', name: '群主', text: '新消息到达', at: 1700000010000 }] }
          : s
      ),
    });
    rerender(<Harness initialSessionId='sess-grp-1' state={updatedState} />);
    expect(document.activeElement).toBe(locateMsgBtn);

    // Open in-place replaceRun form and submit without any privilege fields
    fireEvent.click(within(popover).getByRole('button', { name: '替换重新跑' }));
    const taskBox = within(popover).getByLabelText('调整任务说明（可选）');
    fireEvent.change(taskBox, { target: { value: '请缩小改动范围重新执行' } });
    fireEvent.click(within(popover).getByRole('button', { name: '发起替换运行' }));

    await waitFor(() => expect(mock.calls.some((c) => c.op === 'replaceRun')).toBe(true));
    const replaceCall = mock.calls.find((c) => c.op === 'replaceRun')!;
    expect(replaceCall.body).toMatchObject({
      groupId: 'grp-1',
      turnId: 'turn-1',
      runId: 'run-1',
      expectedSlotEpoch: 1,
      revisedTask: '请缩小改动范围重新执行',
    });
    expect(replaceCall.body).not.toHaveProperty('permissionMode');
    expect(replaceCall.body).not.toHaveProperty('seatbeltProfile');
    expect(replaceCall.body).not.toHaveProperty('maxTotalTokens');

    // Bidirectional jump back to message highlights the message article
    fireEvent.click(locateMsgBtn);
    const msgArticle = screen.getByText('已生成候选补丁').closest('article');
    expect(msgArticle?.getAttribute('data-highlighted')).toBe('true');
  });

  it('handles OUTCOME_UNKNOWN confirm with same-key status check (deduplicated notice), modal cancel discard, and receipts model comparison + failure reports', async () => {
    const mock = makeReviewMock({
      workspacePatch: (body) => {
        if (body.action === 'prepare') {
          return {
            ok: true,
            data: {
              runId: String(body.runId),
              patchId: String(body.runId),
              revision: String(body.revision),
              sha256: SHA_A,
              changedPaths: ['note.txt'],
              originalStatus: 'skipped',
              canApply: true,
              reviewId: 'rev-ticket-unknown',
              expiresInMs: 300000,
              applySeq: '3',
            },
          };
        }
        if (body.action === 'confirm') {
          return { ok: false, code: 'OUTCOME_UNKNOWN', error: '操作结果待核实' };
        }
        if (body.action === 'status') {
          return {
            ok: true,
            data: {
              runId: String(body.runId),
              patchId: String(body.patchId),
              publication: 'applied',
              applySeq: String(body.applySeq),
              deduplicated: true,
            },
          };
        }
        return { ok: true, data: { runId: String(body.runId), discarded: true } };
      },
    });
    window.swarm!.review = mock.fn as unknown as NonNullable<Window['swarm']>['review'];

    render(<Harness initialSessionId='sess-grp-1' />);

    // Receipts tab: target model vs actual senderModel + failure report
    await openGroupView('运行收据');
    const receipts = await screen.findByTestId('receipts-tab');
    await waitFor(() => expect(receipts.textContent).toContain('gpt-5-codex-actual'));
    expect(receipts.textContent).toContain('WORKBENCH_FAILED');

    // Switch to changes -> prepare -> confirm -> OUTCOME_UNKNOWN -> check status -> deduplicated notice
    fireEvent.click(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '变更' }));
    const runCards = await screen.findAllByTestId('change-run-card');
    fireEvent.click(within(runCards[0]).getByRole('button', { name: '应用整份补丁' }));
    const modal = await screen.findByTestId('patch-approval-modal');
    fireEvent.click(within(modal).getByRole('button', { name: '确认发布整份补丁' }));

    const statusBtn = await within(modal).findByRole('button', { name: '查询发布状态' });
    fireEvent.click(statusBtn);
    const applied = await within(modal).findByTestId('patch-applied-banner');
    expect(applied.textContent).toContain('本次未重写');
    const statusCall = mock.calls.find((c) => c.op === 'workspacePatch' && c.body.action === 'status');
    expect(statusCall?.body).toMatchObject({
      patchId: 'run-1',
      sha256: SHA_A,
      applySeq: '3',
    });

    // Close modal, prepare on second run, cancel modal -> calls discard with reviewId
    fireEvent.click(within(modal).getByRole('button', { name: '关闭标签页' }));
    fireEvent.click(within(runCards[1]).getByRole('button', { name: '应用整份补丁' }));
    const modal2 = await screen.findByTestId('patch-approval-modal');
    fireEvent.click(within(modal2).getByRole('button', { name: '关闭标签页' }));
    await waitFor(() =>
      expect(
        mock.calls.some(
          (c) =>
            c.op === 'workspacePatch' &&
            c.body.action === 'discard' &&
            c.body.reviewId === 'rev-ticket-unknown' &&
            !c.body.rejectBatch
        )
      ).toBe(true)
    );
  });

  it('handles window-level F6/F7/F8 when focus falls back to document.body, when topology node popover is open, and ignores real modals / IME / non-workbench routes', async () => {
    const { rerender } = render(<Harness initialSessionId='sess-grp-1' hubActive />);

    // 1) Focus on document.body after switching group or clicking drawer close ×
    (document.activeElement as HTMLElement | null)?.blur?.();
    fireEvent.keyDown(document.body, { key: 'F6' });
    let drawer = await screen.findByTestId('review-drawer');
    expect(within(drawer).getByRole('tab', { name: '协作拓扑' })).toHaveAttribute('aria-selected', 'true');

    // Click drawer close × button -> button unmounts, focus returns to document.body
    fireEvent.click(within(drawer).getByRole('button', { name: '收起审阅面板' }));
    expect(screen.queryByTestId('review-drawer')).toBeNull();
    expect(document.activeElement).toBe(document.body);

    // F7 from document.body reopens drawer to topology and toggles to receipts
    fireEvent.keyDown(document.body, { key: 'F7' });
    drawer = await screen.findByTestId('review-drawer');
    expect(within(drawer).getByRole('tab', { name: '协作拓扑' })).toHaveAttribute('aria-selected', 'true');
    fireEvent.keyDown(document.body, { key: 'F7' });
    expect(within(drawer).getByRole('tab', { name: '运行收据' })).toHaveAttribute('aria-selected', 'true');

    // F8 from document.body focuses chat composer
    fireEvent.keyDown(document.body, { key: 'F8' });
    const textareaA = screen.getByPlaceholderText('输入消息，输入 @ 选择成员');
    await waitFor(() => expect(document.activeElement).toBe(textareaA));

    // Switch to Group B, blur focus to document.body -> F6 opens drawer on Group B
    fireEvent.click(screen.getByRole('button', { name: '审阅群 B' }));
    (document.activeElement as HTMLElement | null)?.blur?.();
    expect(document.activeElement).toBe(document.body);
    fireEvent.keyDown(document.body, { key: 'F6' });
    expect(await screen.findByTestId('review-drawer')).toBeTruthy();
    fireEvent.keyDown(document.body, { key: 'F6' });
    expect(screen.queryByTestId('review-drawer')).toBeNull();

    // Switch back to Group A (tab title comes from its first user message) for topology popover checks
    fireEvent.click(screen.getByRole('button', { name: '请修改 note.txt' }));
    fireEvent.keyDown(document.body, { key: 'F6' });
    const node = await screen.findByTestId('topology-node');
    node.focus();
    fireEvent.keyDown(node, { key: 'Enter' });

    // 2) Topology node detail popover uses role="region" (non-modal), Escape restores focus, and F6/F7/F8 keep working
    const popover = await screen.findByTestId('topology-node-popover');
    expect(popover.getAttribute('role')).toBe('region');
    expect(popover.getAttribute('aria-label')).toContain('后端开发');

    // Escape closes popover and restores focus to trigger node
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByTestId('topology-node-popover')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(node));

    // Reopen popover -> F8 focuses composer, F7 switches to receipts, F6 closes drawer
    fireEvent.click(node);
    const reopenedPopover = await screen.findByTestId('topology-node-popover');
    fireEvent.keyDown(reopenedPopover, { key: 'F8' });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByPlaceholderText('输入消息，输入 @ 选择成员')));

    fireEvent.keyDown(reopenedPopover, { key: 'F7' });
    expect(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '运行收据' })).toHaveAttribute(
      'aria-selected',
      'true'
    );

    fireEvent.keyDown(document.body, { key: 'F7' });
    const nodeAgain = await screen.findByTestId('topology-node');
    fireEvent.click(nodeAgain);
    await screen.findByTestId('topology-node-popover');
    fireEvent.keyDown(document.body, { key: 'F6' });
    expect(screen.queryByTestId('review-drawer')).toBeNull();

    // 3) Real confirmation modal (aria-modal="true") & IME composition ignore F6/F7/F8
    await openGroupView('文件');
    await screen.findByRole('button', { name: 'note.txt' });
    fireEvent.click(screen.getByRole('button', { name: '加入消息附件' }));
    const realModal = await waitFor(() => {
      const el = document.querySelector('[aria-modal="true"]');
      expect(el).toBeTruthy();
      return el as HTMLElement;
    });

    fireEvent.keyDown(realModal, { key: 'F6' });
    fireEvent.keyDown(document.body, { key: 'F7' });
    fireEvent.keyDown(document.body, { key: 'F8' });
    expect(screen.getByTestId('review-drawer')).toBeTruthy();
    expect(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '文件' })).toHaveAttribute(
      'aria-selected',
      'true'
    );

    // Close real modal, verify IME (isComposing and keyCode 229) ignores F6/F7/F8
    fireEvent.click(screen.getByRole('button', { name: /取\s*消|Cancel/i }));
    await waitFor(() => expect(document.querySelector('[aria-modal="true"]')).toBeNull());

    fireEvent.keyDown(document.body, { key: 'F6', isComposing: true });
    fireEvent.keyDown(document.body, { key: 'F7', keyCode: 229 });
    fireEvent.keyDown(document.body, { key: 'F8', isComposing: true });
    expect(screen.getByTestId('review-drawer')).toBeTruthy();
    expect(within(screen.getByTestId('review-drawer')).getByRole('tab', { name: '文件' })).toHaveAttribute(
      'aria-selected',
      'true'
    );

    // Non-/workbench route (hubActive=false) ignores F6/F7/F8
    rerender(<Harness initialSessionId='sess-grp-1' hubActive={false} />);
    fireEvent.keyDown(document.body, { key: 'F6' });
    expect(screen.getByTestId('review-drawer')).toBeTruthy();

    // Inactive pane (current=false) ignores F6/F7/F8
    rerender(<Harness initialSessionId='sess-grp-1' hubActive current={false} />);
    fireEvent.keyDown(document.body, { key: 'F6' });
    expect(screen.getByTestId('review-drawer')).toBeTruthy();
  });

  it('clears topology canvas drag state on window pointerup, pointercancel, and zero-buttons pointermove', async () => {
    render(<Harness initialSessionId='sess-grp-1' />);
    fireEvent.keyDown(document.body, { key: 'F6' });
    await screen.findByTestId('topology-node');

    const stage = screen.getByTestId('topology-stage');
    const viewport = stage.firstElementChild as HTMLElement;

    // Pan stage then release outside on window -> subsequent move must not keep panning
    fireEvent.pointerDown(stage, { button: 0, buttons: 1, clientX: 100, clientY: 100 });
    fireEvent.pointerMove(stage, { buttons: 1, clientX: 140, clientY: 120 });
    expect(viewport.style.transform).toContain('translate(40px, 20px)');

    fireEvent.pointerUp(window);
    fireEvent.pointerMove(stage, { buttons: 1, clientX: 220, clientY: 200 });
    expect(viewport.style.transform).toContain('translate(40px, 20px)');

    // Pointer cancel also clears drag
    fireEvent.pointerDown(stage, { button: 0, buttons: 1, clientX: 100, clientY: 100 });
    fireEvent.pointerCancel(stage);
    fireEvent.pointerMove(stage, { buttons: 1, clientX: 180, clientY: 160 });
    expect(viewport.style.transform).toContain('translate(40px, 20px)');

    // Zero buttons during pointermove clears stuck drag state
    fireEvent.pointerDown(stage, { button: 0, buttons: 1, clientX: 100, clientY: 100 });
    fireEvent.pointerMove(stage, { buttons: 0, clientX: 190, clientY: 170 });
    expect(viewport.style.transform).toContain('translate(40px, 20px)');
    fireEvent.pointerMove(stage, { buttons: 1, clientX: 230, clientY: 210 });
    expect(viewport.style.transform).toContain('translate(40px, 20px)');
  });

  it('disposes XTerm instance when a closed inner terminal tab exits later or is already exited on close', async () => {
    render(<Harness initialSessionId='sess-solo-1' />);

    // Open two terminal tabs
    fireEvent.click(screen.getByRole('button', { name: '标签页操作' }));
    const menu2 = await screen.findByRole('menu');
    fireEvent.click(within(menu2).getByText('打开原生终端'));
    await waitFor(() => expect(nativeOpen).toHaveBeenCalledTimes(1));
    const tab1Key = `key-${nativeOpen.mock.calls[0][3]}`;

    fireEvent.click(within(screen.getByTestId('inner-tab-bar')).getByRole('button', { name: '新建原生终端' }));
    await waitFor(() => expect(nativeOpen).toHaveBeenCalledTimes(2));
    const tab2Key = `key-${nativeOpen.mock.calls[1][3]}`;

    // Case A: Close tab 1 while running -> no nativeEnd and no dispose yet; then background exits -> disposes XTerm
    const closeBtns = within(screen.getByTestId('inner-tab-bar')).getAllByRole('button', {
      name: /关掉标签不会停止任务|关闭标签页/,
    });
    fireEvent.click(closeBtns[0]);
    expect(nativeEnd).not.toHaveBeenCalled();
    expect(xtermDisposeSpy).toHaveBeenCalledTimes(0);

    act(() => {
      nativeListener?.('sess-solo-1', tab1Key, null, 'exited');
    });
    expect(xtermDisposeSpy).toHaveBeenCalledTimes(1);

    // Case B: Tab 2 exits while open -> stays alive for exit banner; closing tab 2 immediately disposes XTerm
    act(() => {
      nativeListener?.('sess-solo-1', tab2Key, null, 'exited');
    });
    expect(xtermDisposeSpy).toHaveBeenCalledTimes(1);

    const remainingClose = within(screen.getByTestId('inner-tab-bar')).getByRole('button', {
      name: /关掉标签不会停止任务|关闭标签页/,
    });
    fireEvent.click(remainingClose);
    expect(xtermDisposeSpy).toHaveBeenCalledTimes(2);
  });

  it('renders NO_REPOSITORY as a calm empty state while keeping reload and real Git errors visible', async () => {
    const noRepoMock = makeReviewMock({
      gitChanges: () => ({
        ok: false,
        code: 'NO_REPOSITORY',
        error: '授权根内未发现仓库，未搜索上级',
      }),
    });
    window.swarm!.review = noRepoMock.fn as unknown as NonNullable<Window['swarm']>['review'];

    const { unmount } = render(<Harness initialSessionId='sess-grp-1' />);
    await openGroupView('变更');
    fireEvent.click(screen.getByRole('button', { name: '工作区 Git' }));

    const emptyRepo = await screen.findByTestId('git-empty-repo');
    expect(emptyRepo.textContent).toContain('当前目录未初始化 Git 仓库');
    expect(screen.queryByTestId('git-error')).toBeNull();
    expect(screen.queryByTestId('git-readonly-banner')).toBeNull();

    const gitCallsBeforeReload = noRepoMock.calls.filter((c) => c.op === 'gitChanges').length;
    fireEvent.click(within(screen.getByTestId('changes-tab')).getByRole('button', { name: '重新读取' }));
    await waitFor(() =>
      expect(noRepoMock.calls.filter((c) => c.op === 'gitChanges').length).toBeGreaterThan(gitCallsBeforeReload)
    );
    unmount();

    const outsideMock = makeReviewMock({
      gitChanges: () => ({
        ok: false,
        code: 'OUTSIDE_BINDING',
        error: 'Git 元数据不在授权根内',
      }),
    });
    window.swarm!.review = outsideMock.fn as unknown as NonNullable<Window['swarm']>['review'];

    render(<Harness initialSessionId='sess-grp-1' />);
    await openGroupView('变更');
    fireEvent.click(screen.getByRole('button', { name: '工作区 Git' }));

    const errBanner = await screen.findByTestId('git-error');
    expect(errBanner.textContent).toContain('OUTSIDE_BINDING');
    expect(screen.getByTestId('git-readonly-banner')).toBeTruthy();
  });

  it('renders group chat cleanly without duplicate settled status rows, status badges, or inline topology jump buttons', () => {
    const baseState = makeState();
    const qaBot = {
      id: 'qa',
      name: '测试专家',
      agent: 'codex' as const,
      model: 'gpt-5',
      enabled: true,
      routingPrompt: '测试',
      permissionMode: 'agent' as const,
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-01T00:00:00Z',
    };
    const opsBot = {
      id: 'ops',
      name: '运维专家',
      agent: 'codex' as const,
      model: 'gpt-5',
      enabled: true,
      routingPrompt: '运维',
      permissionMode: 'agent' as const,
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-01T00:00:00Z',
    };
    const cleanState = makeState({
      bots: [...baseState.bots, qaBot, opsBot],
      groups: baseState.groups.map((g) => (g.id === 'grp-1' ? { ...g, memberIds: ['coder', 'qa', 'ops'] } : g)),
      sessions: baseState.sessions.map((s) =>
        s.id === 'sess-grp-1'
          ? {
              ...s,
              status: 'running',
              liveActivity: {
                'run-live': {
                  phase: 'thinking',
                  startedAt: Date.now() - 13000,
                  name: '群主',
                  status: 'running',
                },
              },
              messages: [
                { role: 'user', name: '我', text: '大家好', at: 1700000000000, turnId: 'turn-1', seq: '1' },
                {
                  seq: '2',
                  role: 'system',
                  name: '群主',
                  text: '正在执行',
                  at: 1700000001000,
                  turnId: 'turn-1',
                  runId: 'run-live',
                  status: 'running',
                },
                {
                  seq: '3',
                  role: 'system',
                  name: '后端开发',
                  text: '正在执行',
                  at: 1700000002000,
                  turnId: 'turn-1',
                  runId: 'run-ok',
                  status: 'completed',
                  activity: { totalToolCalls: 2 } as unknown as NonNullable<Session['messages'][number]['activity']>,
                },
                {
                  seq: '3',
                  role: 'assistant',
                  name: '后端开发',
                  botId: 'coder',
                  text: '大家好，已就位！',
                  at: 1700000003000,
                  turnId: 'turn-1',
                  runId: 'run-ok',
                  status: 'completed',
                },
                {
                  seq: '4',
                  role: 'system',
                  name: '测试专家',
                  text: '正在执行',
                  at: 1700000004000,
                  turnId: 'turn-1',
                  runId: 'run-fail',
                  status: 'failed',
                },
                {
                  seq: '4',
                  role: 'error',
                  name: '测试专家',
                  botId: 'qa',
                  text: '原因：未找到已安装的 codex CLI',
                  at: 1700000005000,
                  turnId: 'turn-1',
                  runId: 'run-fail',
                  status: 'failed',
                },
                {
                  seq: '5',
                  role: 'system',
                  name: '运维专家',
                  text: '未参与：判断这条消息不需要我回复',
                  at: 1700000006000,
                  turnId: 'turn-1',
                  runId: 'run-pass',
                  status: 'passed',
                },
              ],
            }
          : s
      ),
    });

    const { container } = render(<Harness initialSessionId='sess-grp-1' state={cleanState} />);
    const log = screen.getByTestId('chat-log');

    expect(within(log).getAllByText('群主').length).toBe(1);
    expect(log.querySelectorAll('article[data-run-id="run-live"]').length).toBe(1);
    expect(log.querySelectorAll('article[data-run-id="run-ok"]').length).toBe(1);
    expect(log.querySelectorAll('article[data-run-id="run-fail"]').length).toBe(1);
    expect(log.querySelectorAll('article[data-run-id="run-pass"]').length).toBe(1);

    const okArticle = log.querySelector('article[data-run-id="run-ok"]')!;
    expect(okArticle.getAttribute('data-role')).toBe('assistant');
    expect(okArticle.textContent).toContain('大家好，已就位！');
    expect(okArticle.textContent).toContain('用了 2 次工具');
    expect(okArticle.textContent).not.toContain('已回复');

    const failArticle = log.querySelector('article[data-run-id="run-fail"]')!;
    expect(failArticle.getAttribute('data-role')).toBe('error');
    expect(failArticle.textContent).toContain('未找到已安装的 codex CLI');
    expect(within(failArticle as HTMLElement).queryByText('失败')).toBeNull();

    const passArticle = log.querySelector('article[data-run-id="run-pass"]')!;
    expect(passArticle.textContent).toContain('未参与：判断这条消息不需要我回复');

    expect(within(log).queryByRole('button', { name: '定位到拓扑节点' })).toBeNull();
    expect(within(log).queryByTestId('message-review-meta')).toBeNull();

    const headerFaces = container.querySelector('[class*="faces"]');
    expect(headerFaces?.querySelector('[data-status="running"]')).toBeTruthy();
    expect(headerFaces?.querySelector('[data-status="completed"]')).toBeTruthy();
    expect(headerFaces?.querySelector('[data-status="failed"]')).toBeTruthy();
  });

  it('uses Mira charcoal primary buttons with white text and forced-colors border fallback', () => {
    const root = path.resolve(process.cwd(), 'packages/desktop/src/renderer');
    const workbenchCss = fs.readFileSync(path.join(root, 'pages/swarm/Workbench.module.css'), 'utf8');
    const arcoOverrideCss = fs.readFileSync(path.join(root, 'styles/arco-override.css'), 'utf8');

    expect(workbenchCss).toMatch(/\.app \.pane :global\(\.arco-btn:not\(\.arco-btn-primary\)\)\s*\{[^}]*color:\s*inherit;/s);
    expect(workbenchCss).toMatch(
      /\.app \.pane :global\(\.arco-btn-primary:not\(\[class\*='arco-btn-status-'\], \.arco-btn-disabled, :disabled\)\)\s*\{[^}]*color:\s*#ffffff;/s
    );
    expect(arcoOverrideCss).toContain('--mira-btn-primary-bg: var(--mira-settings-active-bg, #313132);');
    expect(arcoOverrideCss).toContain('--mira-btn-primary-bg: #3c414f;');
    expect(arcoOverrideCss).toMatch(
      /\.arco-btn\.arco-btn-primary:not\(\[class\*='arco-btn-status-'\], \.arco-btn-disabled, :disabled, \.send-button-custom, \.arco-btn-shape-circle\)\s*\{[^}]*color:\s*#ffffff;/s
    );
    expect(arcoOverrideCss).toMatch(/@media\s*\(forced-colors:\s*active\)[\s\S]*\.arco-btn\.arco-btn-primary\s*\{[^}]*border:\s*1px solid ButtonText;/s);
  });
});
