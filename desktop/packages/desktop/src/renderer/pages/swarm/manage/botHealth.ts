import { ipcBridge } from '@/common';
import { fetchProviders } from '@renderer/hooks/agent/useModelProviderList';
import { callCollab } from '../review/reviewApi';
import type { Bot, ToolCatalog, WorkbenchHealthData } from '../types';
import type { Labels } from './labels';

export type BotCheck = {
  updatedAt: string;
  state: 'ready' | 'unavailable' | 'unknown';
  detail: string;
};

export function hasModel(catalog: ToolCatalog, model: string) {
  return catalog.models.some((m) => m.id === model || Object.values(m.variantModelIds ?? {}).includes(model));
}

/** Check the referenced model without sending a test message or disclosing conversation content. */
export async function checkBots(bots: Bot[], hasWorkspace: boolean, t: Labels): Promise<Map<string, BotCheck>> {
  const active = bots.filter((bot) => bot.enabled);
  const agents = new Set(active.map((b) => b.agent));
  const catalogs = new Map<string, ToolCatalog>();
  const [ledger, tools, providers] = await Promise.all([
    callCollab<WorkbenchHealthData>('workbenchHealth', {}),
    window.swarm?.health?.(),
    agents.has('direct') ? fetchProviders().catch((): undefined => undefined) : [],
    ...Array.from(agents, async (agent) => {
      if (agent === 'direct' || agent === 'acp' || !window.swarm?.catalog) return;
      try {
        const list = await window.swarm.catalog(agent);
        if (list.agent === agent && !list.unavailable) catalogs.set(agent, list);
      } catch {
        // Missing catalog leaves the affected Bots unverified.
      }
    }),
  ]);
  if (ledger.ok === false) throw new Error(ledger.error);
  const history = new Map(ledger.data.health.map((r) => [r.id, r]));
  const liveModels = new Map<string, Promise<string[] | undefined>>();
  const results = new Map<string, BotCheck>();
  await Promise.all(
    active.map(async (bot) => {
      const record = history.get(bot.id);
      const mark = (state: BotCheck['state'], detail: string) =>
        results.set(bot.id, { updatedAt: bot.updatedAt, state, detail });
      if (!record || record.updatedAt !== bot.updatedAt) {
        mark('unknown', t.changed);
        return;
      }
      if (record.circuitOpen) {
        mark('unavailable', t.circuitOpen);
        return;
      }
      if (bot.agent === 'direct') {
        const provider = providers?.find((p) => p.id === bot.providerId && p.enabled !== false);
        if (!providers) mark('unknown', t.catalogFailed);
        else if (
          !provider ||
          !bot.model ||
          !provider.models?.includes(bot.model) ||
          provider.model_enabled?.[bot.model] === false
        ) {
          mark('unavailable', t.directRequired);
        } else {
          if (!liveModels.has(provider.id)) {
            liveModels.set(
              provider.id,
              ipcBridge.mode.fetchProviderModels
                .invoke({ id: provider.id, try_fix: false })
                .then((res) => res.models.map((m) => (typeof m === 'string' ? m : m.id)))
                .catch((): undefined => undefined)
            );
          }
          const models = await liveModels.get(provider.id);
          if (!models) mark('unknown', t.catalogFailed);
          else if (!models.includes(bot.model)) mark('unavailable', t.modelMissing);
          else if (record.lastStatus === 'completed') mark('ready', t.lastSucceeded);
          else mark('unknown', record.lastStatus === 'failed' ? t.lastFailed : t.configured);
        }
        return;
      }
      if (bot.cliCommand || bot.agent === 'acp' || bot.useAcp) {
        mark(record.path ? 'unknown' : 'unavailable', record.path ? t.pendingCheck : t.missingTool);
        return;
      }
      const health = tools?.find((h) => h.agent === bot.agent);
      const catalog = catalogs.get(bot.agent);
      const last = record.lastRunAt
        ? ' · ' +
          new Date(record.lastRunAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false })
        : '';
      if (!health) mark('unknown', t.probeFailed);
      else if (!health.installed) mark('unavailable', t.missingTool);
      else if (catalog && bot.model && !hasModel(catalog, bot.model)) {
        const strict = bot.agent === 'dsh' || (bot.agent === 'pi' && bot.permissionMode !== 'full');
        mark(strict ? 'unavailable' : 'unknown', strict ? t.modelMissing : t.catalogFailed);
      } else if (bot.agent === 'dsh' && !health.authenticated) {
        if (!hasWorkspace && bot.permissionMode === 'agent') mark('unavailable', t.noBinding);
        else if (catalog?.defaultModel && bot.model === catalog.defaultModel && record.lastStatus === 'completed')
          mark('ready', t.lastSucceeded + last);
        else mark('unknown', t.dshHint);
      } else if (!health.authenticated) mark('unknown', health.authDetail || t.signIn);
      else if (!hasWorkspace && (bot.permissionMode === 'agent' || bot.permissionMode === 'full'))
        mark('unavailable', t.noBinding);
      else if (!catalog || !catalog.models.length) mark('unknown', t.catalogFailed);
      else if (record.lastStatus === 'completed') mark('ready', t.lastSucceeded + last);
      else if (record.lastStatus === 'failed') mark('unknown', t.lastFailed + last);
      else mark('unknown', t.configured);
    })
  );
  return results;
}
