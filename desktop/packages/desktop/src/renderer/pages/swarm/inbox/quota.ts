import type { ActiveTool } from '../native/Integration';

type UsageWindowSlot = { usedPct: number; resetAt?: string; disabled?: boolean };
type UsageQuotaGroup = { name: string; w5h?: UsageWindowSlot; w7d?: UsageWindowSlot };
export type ParsedUsageQuota = { primary5h?: number; primary7d?: number; groups: UsageQuotaGroup[] };

export function clampPct(n: number): number {
  return Math.max(0, Math.min(100, Math.round(n)));
}

/** Parses real CLI TSV usage output (e.g. `agy usage`) into used-% quota windows. */
export function parseLocalUsageQuota(raw: string): ParsedUsageQuota {
  const groupMap = new Map<string, UsageQuotaGroup>();
  for (const line of raw.split(/\r?\n/)) {
    const parts = line.split('\t').map((s) => s.trim());
    if (parts.length < 3) continue;
    const [rawName, metric, val, resetAt] = parts;
    if (!rawName || !metric) continue;
    const is5h = /five\s*hour|5\s*h/i.test(metric);
    const is7d = /weekly|seven\s*day|7\s*d/i.test(metric);
    if (!is5h && !is7d) continue;
    const isRemaining = /remaining/i.test(metric);
    const isUsed = /\bused\b/i.test(metric);
    let slot: UsageWindowSlot | null = null;
    if (/^disabled$/i.test(val)) {
      slot = { usedPct: 0, disabled: true };
    } else if (isRemaining || isUsed) {
      const m = /^(\d+(?:\.\d+)?)\s*%$/.exec(val);
      if (m) {
        const num = Number(m[1]);
        if (!Number.isFinite(num) || num > 100) continue;
        slot = {
          usedPct: clampPct(isRemaining ? 100 - num : num),
          ...(resetAt ? { resetAt } : {}),
        };
      }
    }
    if (!slot) continue;
    const key = rawName.toLowerCase();
    const entry = groupMap.get(key) ?? { name: rawName };
    if (is5h && !entry.w5h) entry.w5h = slot;
    if (is7d && !entry.w7d) entry.w7d = slot;
    groupMap.set(key, entry);
  }
  const groups = [...groupMap.values()];
  const first = groups.find((g) => (g.w5h && !g.w5h.disabled) || (g.w7d && !g.w7d.disabled));
  return { groups, ...summary(first) };
}

function summary(group?: UsageQuotaGroup) {
  return {
    primary5h: group?.w5h?.disabled ? undefined : group?.w5h?.usedPct,
    primary7d: group?.w7d?.disabled ? undefined : group?.w7d?.usedPct,
  };
}

/** Match only windows reported by this tool. A Pi provider can have a different login. */
export function quotaForTool(tool: ActiveTool, quota?: ParsedUsageQuota) {
  if (!quota) return undefined;
  const id = tool.model?.toLowerCase();
  let group = quota.groups.find((g) => g.name.toLowerCase() === id);
  if (!group && tool.agent === 'codex') group = quota.groups.find((g) => g.name === 'Codex');
  if (!group && tool.agent === 'antigravity') {
    const family = ((id ?? '') + ' ' + (tool.label ?? '')).toLowerCase().match(/\b(gemini|claude|gpt)\b/)?.[1];
    if (family) group = quota.groups.find((g) => g.name.toLowerCase().split(/\W+/).includes(family));
  }
  return group && { ...summary(group), name: group.name };
}
