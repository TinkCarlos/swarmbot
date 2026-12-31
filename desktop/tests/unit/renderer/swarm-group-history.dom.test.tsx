import { readFileSync } from 'node:fs';
import { fireEvent, render, within } from '@testing-library/react';
import i18next from 'i18next';
import React from 'react';
import { I18nextProvider } from 'react-i18next';
import { expect, it } from 'vitest';
import { GroupMessage } from '../../../packages/desktop/src/renderer/pages/swarm/GroupHistory/GroupMessage';
import type { Msg } from '../../../packages/desktop/src/renderer/pages/swarm/types';

// Supply a local ReadHistory capture with the real read, review and merged edit messages.
const capture = process.env.SWARM_GROUP_HISTORY_CAPTURE;
it.skipIf(!capture)('labels host actions without losing the answer or expandable diff', async () => {
  if (!capture) throw new Error('Missing ReadHistory capture');
  const { group, items }: { group: string; items: Msg[] } = JSON.parse(readFileSync(capture, 'utf8'));
  const actions = ['read', 'review', 'modify'] as const;
  for (const language of ['zh-CN', 'en']) {
    const i18n = i18next.createInstance();
    await i18n.init({ lng: language, fallbackLng: false });
    const labels = language === 'en' ? ['Read', 'Review', 'Edit'] : ['读取', '审查', '修改'];
    for (const [index, action] of actions.entries()) {
      const message = items.find((m) => m.role === 'assistant' && m.action === action);
      if (!message) throw new Error('Missing ' + action);
      const view = render(
        <I18nextProvider i18n={i18n}>
          <GroupMessage message={message} groupId={group} />
        </I18nextProvider>
      );
      const root = within(view.container);
      expect(root.getByText(labels[index]).getAttribute('data-action')).toBe(action);
      expect(view.container.querySelector('p, li, pre')?.textContent?.trim().length).toBeGreaterThan(0);
      if (action === 'modify') {
        const file = message.diffs?.[0];
        if (!file?.unifiedDiff) throw new Error('Expected inline diff');
        const toggle = root.getByRole('button');
        expect(toggle.getAttribute('aria-expanded')).toBe('false');
        fireEvent.click(toggle);
        const fileBtn = root.getAllByRole('button')[1];
        expect(fileBtn.textContent).toContain(file.path);
        fireEvent.click(fileBtn);
        expect(view.container.querySelector('pre')?.textContent).toContain(file.unifiedDiff.split('\n')[0]);
        fireEvent.click(toggle);
        expect(view.container.querySelector('pre')).toBeNull();
      }
      view.unmount();
    }
    const verifyCaptured = items.find((m) => m.action === 'verify' && m.verification?.acceptance?.length);
    if (verifyCaptured) {
      const view = render(
        <I18nextProvider i18n={i18n}>
          <GroupMessage message={verifyCaptured} groupId={group} />
        </I18nextProvider>
      );
      expect(view.container.querySelector('[data-action="verify"]')).not.toBeNull();
      expect(view.container.querySelectorAll('[data-acceptance="true"] li').length).toBeGreaterThanOrEqual(3);
      view.unmount();
    }
  }
});

it('renders host verification acceptance items, test counts and receipt reuse in zh-CN and en', async () => {
  const verifyMsg: Msg = {
    role: 'system',
    name: '宿主验证',
    action: 'verify',
    text: '宿主隔离 Swift 行为测试通过（复用收据），1 个文件，实跑 8 项用例，退出码 0。',
    at: 1,
    verification: {
      command: 'swift-test:DesktopNavigationTests',
      args: ['test', '--filter', 'DesktopNavigationTests|SwarmHostAcceptanceV5Tests'],
      key: 'k1',
      version: 'v1',
      inputs: { 'Sources/TodoNotchCore/DesktopNavigationRules.swift': 'sha1' },
      environment: 'env1',
      status: 'passed',
      exitCode: 0,
      durationMs: 12,
      diagnostic: null,
      reusedFrom: 'turn-origin-1',
      executedTests: 8,
      acceptance: [
        { id: 'AC-P0-EDIT', priority: 'P0', check: '授权目标文件必须产生非空有效修改', passed: true },
        { id: 'AC-P3-BOUNDARY', priority: 'P3', check: '隔离克隆确定性边界测试', passed: true },
      ],
    },
  };
  for (const [lng, badge, reuseWord] of [
    ['zh-CN', '验证', '已复用验证收据'],
    ['en', 'Verify', 'Reused verified receipt'],
  ] as const) {
    const i18n = i18next.createInstance();
    await i18n.init({ lng, fallbackLng: false });
    const view = render(
      <I18nextProvider i18n={i18n}>
        <GroupMessage message={verifyMsg} groupId='g1' />
      </I18nextProvider>
    );
    const root = within(view.container);
    expect(root.getByText(badge).getAttribute('data-action')).toBe('verify');
    expect(view.container.querySelector('[data-executed-tests="8"]')?.textContent).toContain('8');
    expect(view.container.querySelector('[data-reused-from="turn-origin-1"]')?.textContent).toContain(reuseWord);
    expect(view.container.querySelectorAll('[data-acceptance="true"] li').length).toBe(2);
    view.unmount();

    const failedVerifyMsg: Msg = {
      ...verifyMsg,
      role: 'error',
      notice: true,
      text: '宿主隔离 Swift 行为测试失败，1 个文件，退出码 1。',
      verification: {
        ...verifyMsg.verification!,
        status: 'failed',
        exitCode: 1,
        reusedFrom: null,
        boundaryDigest: 'bd-1',
        acceptance: [
          { id: 'AC-P0-EDIT', priority: 'P0', check: '授权目标文件必须产生非空有效修改', passed: true },
          { id: 'AC-P3-BOUNDARY', priority: 'P3', check: '隔离克隆确定性边界测试', passed: false },
        ],
      },
    };
    const failedView = render(
      <I18nextProvider i18n={i18n}>
        <GroupMessage message={failedVerifyMsg} groupId='g1' />
      </I18nextProvider>
    );
    expect(failedView.container.querySelector('[data-action="failed"]')?.textContent).toBe(
      lng === 'en' ? 'Failed' : '未通过'
    );
    expect(failedView.container.querySelector('[data-criterion="AC-P3-BOUNDARY"]')?.getAttribute('data-passed')).toBe(
      'false'
    );
    failedView.unmount();
  }
});
