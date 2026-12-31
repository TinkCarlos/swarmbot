import { describe, expect, it } from 'vitest';

import type { Assistant } from '@/common/types/agent/assistantTypes';
import {
  pickDefaultAssistantSelectionKey,
  resolveAssistantSelectionKey,
} from '@/renderer/pages/guid/hooks/useGuidAssistantSelection';
import { selectableAssistants } from '@/renderer/utils/model/assistantSelection';
import { isBlockedAionBrandAsset, resolveAssistantAvatar } from '@/renderer/utils/model/assistantAvatar';

describe('guid assistant selection helpers', () => {
  const assistants: Assistant[] = [
    assistant({ id: 'builtin-writer', source: 'builtin', runtimeKey: 'claude', sort_order: 20 }),
    assistant({ id: 'bare-aionrs', source: 'generated', runtimeKey: 'aionrs', sort_order: 10 }),
    assistant({ id: 'user-research', source: 'user', runtimeKey: 'gemini', sort_order: 30 }),
  ];

  it('prefers explicit custom assistant keys when the assistant exists', () => {
    expect(resolveAssistantSelectionKey('custom:user-research', assistants)).toBe('user-research');
  });

  it('does not accept legacy backend keys as assistant selection ids', () => {
    expect(resolveAssistantSelectionKey('claude', assistants)).toBeUndefined();
    expect(resolveAssistantSelectionKey('aionrs', assistants)).toBeUndefined();
  });

  it('skips removed aionrs assistants and picks the first available CLI assistant', () => {
    expect(pickDefaultAssistantSelectionKey(assistants)).toBe('builtin-writer');
    expect(resolveAssistantSelectionKey('bare-aionrs', assistants)).toBeUndefined();
    expect(resolveAssistantSelectionKey('custom:bare-aionrs', assistants)).toBeUndefined();
    expect(selectableAssistants(assistants).map((a) => a.id)).not.toContain('bare-aionrs');
  });

  it('blocks backend Aion brand assets and falls back cleanly', () => {
    expect(isBlockedAionBrandAsset('/api/assets/logos/brand/aion.svg')).toBe(true);
    expect(isBlockedAionBrandAsset('/api/assistants/aionui-assistant/avatar')).toBe(true);
    expect(isBlockedAionBrandAsset('/api/assistants/builtin-aionui-assistant/avatar')).toBe(true);
    expect(resolveAssistantAvatar('/api/assets/logos/brand/aion.svg')).toEqual({ kind: 'fallback' });
  });

  it('returns null when no assistants are available', () => {
    expect(pickDefaultAssistantSelectionKey([])).toBeNull();
  });
});

function assistant(
  overrides: Partial<Assistant> & { id: string; source: Assistant['source']; runtimeKey: string }
): Assistant {
  const agentId = `agent-${overrides.runtimeKey}`;
  const isAionrs = overrides.runtimeKey === 'aionrs';
  return {
    id: overrides.id,
    source: overrides.source,
    name: overrides.id,
    name_i18n: {},
    description_i18n: {},
    enabled: true,
    sort_order: overrides.sort_order ?? 0,
    agent_id: agentId,
    agent: isAionrs
      ? { type: 'aionrs', source: 'internal' }
      : { type: 'acp', source: 'builtin', acp_backend: overrides.runtimeKey },
    enabled_skills: [],
    custom_skill_names: [],
    disabled_builtin_skills: [],
    context_i18n: {},
    prompts: [],
    prompts_i18n: {},
    models: [],
    agent_status: 'online',
    team_selectable: true,
    deletable: overrides.source === 'user',
    ...overrides,
  };
}
