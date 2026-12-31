import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { ToolUpdates } from '@renderer/pages/swarm/inbox/ToolUpdates';
import type { ToolUpdate, ToolUpdatesResult } from '@renderer/pages/swarm/types';

const message = vi.hoisted(() => ({ success: vi.fn(), warning: vi.fn(), error: vi.fn() }));
vi.mock('@arco-design/web-react', async (orig) => ({
  ...(await orig<typeof import('@arco-design/web-react')>()),
  Message: message,
}));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (k: string) => k, i18n: { language: 'zh-CN' } }),
}));

const tool = (patch: Partial<ToolUpdate>): ToolUpdate => ({
  agent: 'codex',
  name: 'Codex',
  current: '0.179.0',
  latest: '0.180.0',
  canUpgrade: true,
  status: '可升级',
  ...patch,
});

describe('ToolUpdates', () => {
  const toolUpdates = vi.fn<() => Promise<ToolUpdatesResult>>();
  const upgradeTool = vi.fn<(agent: string) => Promise<ToolUpdatesResult>>();

  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    toolUpdates.mockReset();
    Object.values(message).forEach((fn) => fn.mockReset());
    upgradeTool.mockReset();
    (window as unknown as { swarm: unknown }).swarm = { toolUpdates, upgradeTool };
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    delete (window as unknown as { swarm?: unknown }).swarm;
  });

  it('renders nothing when every tool is current', async () => {
    toolUpdates.mockResolvedValue({ ok: true, tools: [tool({ canUpgrade: false, latest: '0.179.0' })] });
    render(<ToolUpdates agent='codex' />);
    await waitFor(() => expect(toolUpdates).toHaveBeenCalledTimes(1));
    expect(screen.queryByTestId('tool-update-codex')).toBeNull();
  });

  it('shares one check between rows mounted together', async () => {
    toolUpdates.mockResolvedValue({ ok: true, tools: [tool({})] });
    render(
      <>
        <ToolUpdates agent='codex' />
        <ToolUpdates agent='pi' />
      </>
    );
    await screen.findByTestId('tool-update-codex');
    expect(toolUpdates).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('tool-update-pi')).toBeNull();
  });

  it('checks once on mount and then every hour', async () => {
    toolUpdates.mockResolvedValue({ ok: true, tools: [] });
    render(<ToolUpdates agent='codex' />);
    await waitFor(() => expect(toolUpdates).toHaveBeenCalledTimes(1));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(59 * 60 * 1000);
    });
    expect(toolUpdates).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60 * 1000);
    });
    expect(toolUpdates).toHaveBeenCalledTimes(2);
  });

  it('shows an upgrade button only for its own upgradable tool and refreshes after upgrading', async () => {
    toolUpdates.mockResolvedValue({
      ok: true,
      tools: [tool({}), tool({ agent: 'pi', name: 'Pi', canUpgrade: false })],
    });
    upgradeTool.mockResolvedValue({
      ok: true,
      done: true,
      message: '升级完成',
      tools: [tool({ canUpgrade: false, current: '0.180.0' })],
    });
    render(<ToolUpdates agent='codex' />);
    const panel = await screen.findByTestId('tool-update-codex');
    expect(panel.textContent).toContain('0.179.0 → 0.180.0');

    fireEvent.click(screen.getByRole('button', { name: /升级/ }));
    await waitFor(() => expect(upgradeTool).toHaveBeenCalledWith('codex'));
    await waitFor(() => expect(screen.queryByTestId('tool-update-codex')).toBeNull());
    expect(message.success).toHaveBeenCalledWith('升级完成');
  });

  it('keeps the button when the upgrade fails', async () => {
    toolUpdates.mockResolvedValue({ ok: true, tools: [tool({})] });
    upgradeTool.mockResolvedValue({ ok: false, error: '升级失败' });
    render(<ToolUpdates agent='codex' />);
    fireEvent.click(await screen.findByRole('button', { name: /升级/ }));
    await waitFor(() => expect(upgradeTool).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: /升级/ }).className).not.toContain('arco-btn-loading')
    );
    expect(message.error).toHaveBeenCalledWith('升级失败');
    expect(screen.getByTestId('tool-update-codex')).toBeTruthy();
  });

  it('resets after upgradeTool rejects and skips checks while upgrading', async () => {
    toolUpdates.mockResolvedValue({ ok: true, tools: [tool({})] });
    let reject!: (e: Error) => void;
    upgradeTool.mockReturnValue(new Promise<ToolUpdatesResult>((_, r) => (reject = r)));
    render(<ToolUpdates agent='codex' />);
    fireEvent.click(await screen.findByRole('button', { name: /升级/ }));
    await waitFor(() => expect(upgradeTool).toHaveBeenCalledTimes(1));
    expect(screen.getByRole('button', { name: /升级/ }).className).toContain('arco-btn-loading');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60 * 60 * 1000);
    });
    expect(toolUpdates).toHaveBeenCalledTimes(1);
    await act(async () => reject(new Error('boom')));
    await waitFor(() => expect(message.error).toHaveBeenCalledWith('boom'));
    expect(screen.getByRole('button', { name: /升级/ }).className).not.toContain('arco-btn-loading');
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60 * 60 * 1000);
    });
    expect(toolUpdates).toHaveBeenCalledTimes(2);
  });
});
