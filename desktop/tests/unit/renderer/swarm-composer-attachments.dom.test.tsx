import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { LayoutContext } from '@renderer/hooks/context/LayoutContext';
import { SessionPane, resetSwarmSessionUiState } from '@renderer/pages/swarm/SessionPane';
import type { State } from '@renderer/pages/swarm/types';

import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import conversation from '@renderer/services/i18n/locales/zh-CN/conversation.json';

void i18n.use(initReactI18next).init({
  lng: 'zh-CN',
  resources: { 'zh-CN': { translation: { conversation } } },
  interpolation: { escapeValue: false },
});

const state: State = {
  projects: [{ id: 'proj-1', name: 'SwarmBot', path: '/tmp/swarmbot', identity: '1:100', pinned: false, removed: false }],
  bots: [],
  groups: [],
  sessions: [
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
      id: 'sess-native-pi',
      title: 'Pi 历史',
      kind: 'solo',
      targetId: 'pi',
      workspace: '/tmp/swarmbot',
      workspaceIdentity: '1:100',
      projectId: 'proj-1',
      status: 'idle',
      native: { agent: 'pi', id: 'native-1', resume: true, updatedAt: 1 },
      messages: [],
    },
  ],
};

function mount(
  send: ReturnType<typeof vi.fn>,
  error: ReturnType<typeof vi.fn>,
  sessionId = 'sess-solo-pi',
  onContinueNative?: ReturnType<typeof vi.fn>
) {
  window.swarm = {
    request: vi.fn(async () => ({ ok: true as const, data: state })),
    choose: vi.fn(async () => null),
    scan: vi.fn(async () => []),
    finder: vi.fn(async () => undefined),
    search: vi.fn(async () => []),
    nativeOpen: vi.fn(),
    nativeWrite: vi.fn(async () => undefined),
    nativeResize: vi.fn(),
    nativeEnd: vi.fn(),
    nativeListen: vi.fn(() => () => undefined),
    tools: vi.fn(async () => ['pi']),
    catalog: vi.fn(async () => ({ agent: 'pi', models: [] })),
    commands: vi.fn(async () => ({ agent: 'pi', supported: true, commands: [] })),
    listen: vi.fn(() => () => undefined),
  } as unknown as Window['swarm'];
  return render(
    <LayoutContext.Provider value={{ isMobile: false, siderCollapsed: false, setSiderCollapsed: vi.fn() }}>
      <SessionPane
        data={state}
        pane={{ key: 'p1', tabs: [sessionId], current: sessionId }}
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
        drafts={new Map<string, string>()}
        pending={new Set()}
        send={send}
        onContinueNative={onContinueNative}
        error={error}
        onFork={vi.fn()}
        onMove={vi.fn()}
        onCloseOthers={vi.fn()}
        onRecover={vi.fn()}
        terminalActive={false}
      />
    </LayoutContext.Provider>
  );
}

describe('composer local file attachments', () => {
  beforeEach(() => resetSwarmSessionUiState());
  afterEach(() => cleanup());

  it('attaches a text file in a solo session and forwards it as a file preview on send', async () => {
    const send = vi.fn(async () => true);
    mount(send, vi.fn());
    const file = new File(['# 说明\nhello'], 'notes.md', { type: 'text/markdown' });
    fireEvent.change(screen.getByTestId('composer-file-input'), { target: { files: [file] } });
    expect(await screen.findByTitle('notes.md')).toBeTruthy();

    fireEvent.change(screen.getByPlaceholderText('输入消息...'), { target: { value: '看下附件' } });
    fireEvent.click(screen.getByRole('button', { name: '发送' }));

    await waitFor(() => expect(send).toHaveBeenCalled());
    const extras = send.mock.calls[0][3];
    expect(extras).toEqual({
      attachments: [{ kind: 'file', name: 'notes.md', preview: '# 说明\nhello', truncated: false }],
    });
  });

  it('rejects binary files with a visible error and adds no attachment', async () => {
    const error = vi.fn();
    mount(vi.fn(async () => true), error);
    const bin = new File([new Uint8Array([0xff, 0xfe, 0x00])], 'a.bin');
    fireEvent.change(screen.getByTestId('composer-file-input'), { target: { files: [bin] } });
    await waitFor(() => expect(error).toHaveBeenCalledWith(expect.stringContaining('a.bin')));
    expect(screen.queryByTitle('a.bin')).toBeNull();
  });

  it('cuts long multi-byte text on a character boundary within 2048 bytes and flags it', async () => {
    const send = vi.fn(async () => true);
    mount(send, vi.fn());
    const long = new File(['中'.repeat(1000)], 'long.txt');
    fireEvent.change(screen.getByTestId('composer-file-input'), { target: { files: [long] } });
    expect(await screen.findByTitle('long.txt')).toBeTruthy();
    expect(screen.getByText('仅前 2KB')).toBeTruthy();
    fireEvent.change(screen.getByPlaceholderText('输入消息...'), { target: { value: '看' } });
    fireEvent.click(screen.getByRole('button', { name: '发送' }));
    await waitFor(() => expect(send).toHaveBeenCalled());
    const [item] = send.mock.calls[0][3].attachments;
    expect(new TextEncoder().encode(item.preview).length).toBeLessThanOrEqual(2048);
    expect(item.preview).toMatch(/^中+$/);
    expect(item.truncated).toBe(true);
  });

  it('carries attachments from a native history session into the continued session', async () => {
    const onContinueNative = vi.fn(async () => true);
    mount(vi.fn(), vi.fn(), 'sess-native-pi', onContinueNative);
    const file = new File(['hi'], 'n.txt');
    fireEvent.change(screen.getByTestId('composer-file-input'), { target: { files: [file] } });
    expect(await screen.findByTitle('n.txt')).toBeTruthy();
    fireEvent.change(screen.getByPlaceholderText('输入消息...'), { target: { value: '续聊' } });
    fireEvent.click(screen.getByRole('button', { name: '发送' }));
    await waitFor(() => expect(onContinueNative).toHaveBeenCalled());
    expect(onContinueNative.mock.calls[0][3]).toEqual({
      attachments: [{ kind: 'file', name: 'n.txt', preview: 'hi', truncated: false }],
    });
    await waitFor(() => expect(screen.queryByTitle('n.txt')).toBeNull());
  });
});
