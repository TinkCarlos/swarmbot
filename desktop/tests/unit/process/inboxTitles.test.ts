import { describe, expect, it } from 'vitest';
import { cleanTitle, firstMessageText } from '../../../packages/desktop/src/process/bridge/inbox/scanCommon';
import { sanitizeSessionTitle, titleOf } from '../../../packages/desktop/src/renderer/pages/swarm/inbox/inboxModel';
import type { Session } from '../../../packages/desktop/src/renderer/pages/swarm/types';

describe('native inbox title extraction and ID stripping', () => {
  it('strips leading tool:uuid prefixes while keeping real conversation titles', () => {
    const raw =
      'codex:7bb5a48a-279b-4e1d-b0be-50fb8f15a884\n结合这个对话中的内容思考如何优化工具，我希望 lmemory 能够及时获取对话信息';
    expect(cleanTitle(raw, 'fallback prompt', 'Codex')).toBe(
      '结合这个对话中的内容思考如何优化工具，我希望 lmemory 能够及时获取对话信息'
    );
    expect(sanitizeSessionTitle(raw)).toBe(
      '结合这个对话中的内容思考如何优化工具，我希望 lmemory 能够及时获取对话信息'
    );
  });

  it('falls back from empty or ID-placeholder titles to first user message, then clean tool name', () => {
    const history = [
      { role: 'user', text: '/plan Lmemory 2.5.2 发布验收纪要\n请只读核实' },
      { role: 'assistant', text: '结论：已核实' },
    ];
    expect(cleanTitle('', firstMessageText(history), 'Antigravity')).toBe('/plan Lmemory 2.5.2 发布验收纪要 请只读核实');
    expect(cleanTitle('Antigravity 10576ac9', firstMessageText(history), 'Antigravity')).toBe(
      '/plan Lmemory 2.5.2 发布验收纪要 请只读核实'
    );
    expect(cleanTitle('7bb5a48a-279b-4e1d-b0be-50fb8f15a884', firstMessageText(history), 'Cursor')).toBe(
      '/plan Lmemory 2.5.2 发布验收纪要 请只读核实'
    );
    expect(cleanTitle('ses_abc123_XYZ', firstMessageText(history), 'OpenCode')).toBe(
      '/plan Lmemory 2.5.2 发布验收纪要 请只读核实'
    );
    expect(cleanTitle('Antigravity 10576ac9', firstMessageText([]), 'Antigravity')).toBe('Antigravity');
  });

  it('keeps normal titles containing numbers or mid-sentence UUIDs intact and preserves credential redaction', () => {
    expect(cleanTitle('Antigravity 2026 年总结', 'fallback', 'Antigravity')).toBe('Antigravity 2026 年总结');
    expect(cleanTitle('排查 7bb5a48a-279b-4e1d-b0be-50fb8f15a884 失败原因', 'fallback', 'Codex')).toBe(
      '排查 7bb5a48a-279b-4e1d-b0be-50fb8f15a884 失败原因'
    );
    expect(cleanTitle('token: sk-1234567890abcdef', 'fallback', 'Codex')).toBe('[已隐藏可能含凭据或附件的内容]');
  });

  it('resolves sidebar titles cleanly for native sessions and respects explicit user renames', () => {
    const base: Session = {
      id: 's-1',
      title: 'Antigravity 10576ac9',
      kind: 'solo',
      targetId: 'antigravity',
      workspace: '/tmp/lmemory',
      status: 'idle',
      native: { agent: 'antigravity', id: '10576ac9-7622-4ee9-81df-9f2e20f8da44', resume: true, updatedAt: 1 },
      messages: [{ role: 'user', name: '我', text: '/plan 核实 Lmemory 2.5.2', at: 1 }],
    };
    expect(titleOf(base)).toBe('/plan 核实 Lmemory 2.5.2');
    expect(titleOf({ ...base, renamed: true })).toBe('Antigravity 10576ac9');
    expect(
      titleOf({
        ...base,
        targetId: 'codex',
        native: { agent: 'codex', id: '01a2962d-2c41-7f51-8c0d-43d3c8b0acb0', resume: true, updatedAt: 2 },
        title: 'codex:7bb5a48a-279b-4e1d-b0be-50fb8f15a884 结合这个对话优化工具',
        messages: [],
      })
    ).toBe('结合这个对话优化工具');
  });
});
