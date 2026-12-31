import type { Bot } from '../types';
import type { Labels } from './labels';

export type Draft = Omit<Bot, 'id' | 'createdAt' | 'updatedAt'> & { id?: string };
export type Profile = NonNullable<Bot['extraModels']>[number];

const DANGEROUS_EXTRA_ARGS = new Set([
  '--dangerously-skip-permissions',
  '--yolo',
  '--allow-all',
  '--no-sandbox',
  '--disable-sandbox',
  '--shell',
]);

/** Keep every configuration field, excluding store-owned timestamps. */
export function editable({ createdAt: _created, updatedAt: _updated, ...config }: Bot): Draft {
  return config;
}

/** Check whether a bot uses fields once restricted in older versions (all F-14 fields are now supported). */
export function unsupported(_bot: Draft): boolean {
  return false;
}

export function isValidCliCommand(raw: string): boolean {
  const s = raw.trim();
  if (!s) return true;
  if (s.length > 512) return false;
  for (let i = 0; i < s.length; i += 1) {
    const code = s.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return false;
  }
  if (/[ \t;|&$`><]/.test(s)) return false;
  if (!s.startsWith('/')) return false;
  if (/(?:^|\/)\.\.?(?:\/|$)/.test(s)) return false;
  return true;
}

export function isValidExtraArgs(args: readonly string[]): boolean {
  if (args.length > 64) return false;
  for (const item of args) {
    const s = item.trim();
    if (!s || s.length > 512) return false;
    for (let i = 0; i < s.length; i += 1) {
      const code = s.charCodeAt(i);
      if (code < 0x20 || code === 0x7f) return false;
    }
    if (DANGEROUS_EXTRA_ARGS.has(s)) return false;
  }
  return true;
}

/** Check the ZeroGrok F-14 limits before sending a full replacement. */
export function validate(bot: Draft, t: Labels, fullConfirmed = true): string | undefined {
  if (bot.agent === 'direct' && (!bot.providerId || !bot.model || bot.permissionMode !== 'chat'))
    return t.directRequired;
  if (!bot.name.trim() || !bot.routingPrompt.trim()) return t.required;
  if (bot.id && (bot.id.length > 64 || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(bot.id))) return t.invalidId;
  if (bot.permissionMode === 'full' && !fullConfirmed) return t.fullConfirmRequired;
  if (
    bot.lightweightV4 === true &&
    (bot.agent !== 'pi' ||
      bot.useAcp === true ||
      !bot.model ||
      !bot.model.includes('/') ||
      bot.model.split('/').some((seg) => !seg || seg === '.' || seg === '..') ||
      bot.cliCommand !== undefined ||
      bot.extraArgs !== undefined ||
      bot.contextWindow !== undefined ||
      bot.speedMode !== undefined)
  )
    return t.lightweightInvalid;
  if (
    bot.controlledEditsV4 === true &&
    (bot.lightweightV4 !== true ||
      (bot.permissionMode !== 'agent' && bot.permissionMode !== 'full') ||
      bot.seatbeltProfile === 'read_only')
  )
    return t.controlledInvalid;
  if (bot.cliCommand && !isValidCliCommand(bot.cliCommand)) return t.invalidCliCommand;
  if (bot.extraArgs && !isValidExtraArgs(bot.extraArgs)) return t.invalidExtraArgs;
  for (const ids of [bot.allowedPeerIds, bot.fallbackBotIds]) {
    if (ids && (ids.length > 64 || (bot.id && ids.includes(bot.id)))) return t.tooMany;
  }
  for (const n of [bot.timeoutMs, bot.idleTimeoutMs]) {
    if (n != null && n !== 0 && (!Number.isInteger(n) || n < 1000 || n > 3600000)) return t.timeout;
  }
  for (const n of [bot.maxTotalTokens, bot.tokenWarningThreshold]) {
    if (n != null && (!Number.isInteger(n) || n < 1 || n > 1000000000)) return t.budget;
  }
  const profiles = [bot, ...(bot.extraModels ?? [])];
  const keys = new Set<string>();
  for (const p of profiles) {
    if (p.model && (/^\s*-/.test(p.model) || /[\r\n]/.test(p.model))) return t.unsafeModel;
    const options = [p.contextWindow, p.reasoningEffort, p.speedMode].map((v) => v?.trim() || '');
    if (options.some((v) => v && !/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,31}$/.test(v))) return t.options;
    keys.add(JSON.stringify([p.agent, p.model?.trim() || 'default', ...options]));
  }
  if (keys.size !== profiles.length || profiles.length > 5) return t.duplicate;
  return undefined;
}
