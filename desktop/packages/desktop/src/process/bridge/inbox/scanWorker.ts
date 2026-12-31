import { scanHistory } from './history';
import { scanExtra } from './extra';

// The parent supplies a freshly verified project root. Do not open tools or execute chat records.
process.parentPort.once('message', async ({ data }: { data: { root: string; agents: string[] } }) => {
  const { agents, root } = data;
  for (const agent of agents) {
    try {
      const result = await (['pi', 'codex', 'claude'].includes(agent) ? scanHistory : scanExtra)(agent, root);
      process.parentPort.postMessage({ agent, records: result.records, note: result.note });
    } catch {
      process.parentPort.postMessage({ agent, records: [], note: '该工具的本地记录暂时不可读' });
    }
  }
  process.parentPort.postMessage({ finished: true });
});
