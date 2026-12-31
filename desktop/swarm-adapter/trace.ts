import { createHmac } from 'node:crypto';
import { isRecord } from './adapters/interface.ts';
import type { Usage } from './activity.ts';

type Id = number | string;
type Tool = {
  after: number;
  kind: 'read' | 'search' | 'edit' | 'shell' | 'other';
  startMs?: number;
  endMs?: number;
  failed?: boolean;
  request?: string;
  result?: string;
  resultSource?: 'message' | 'execution';
  textBytes?: number;
  repeatedTextBytes?: number;
};
type Response = { atMs: number; usage?: Usage; failed?: boolean };

// A trace is diagnostic only. Never export tool IDs, arguments, content or provider messages.
export function createTrace(key: string, task: string, granularity: 'response' | 'step' | 'aggregate') {
  const clock = () => Math.round(performance.now());
  const digest = (domain: string, value: string) =>
    createHmac('sha256', key).update(domain).update('\0').update(value).digest('hex').slice(0, 32);
  const responses: Response[] = [];
  const tools = new Map<Id, Tool>();
  const seen = new Set<string>();
  let partial = false;
  let cliSpawnMs: number | undefined;
  let firstEventMs: number | undefined;
  let lastEventMs: number | undefined;
  let adapterPromptBytes: number | undefined;
  let promptRepeatBytes: number | undefined;
  let firstRequestMs: number | undefined;
  let responseCount = 0;

  // Count exact non-trivial lines once per repeated occurrence. These are bytes,
  // not a tokenizer, a cache hit or proof that a read could have been skipped.
  function repeated(text: string) {
    let bytes = 0;
    for (const match of text.matchAll(/[^\r\n]+/g)) {
      const n = Buffer.byteLength(match[0]);
      if (n < 32) continue;
      const hash = digest('line', match[0]);
      if (seen.has(hash)) bytes += n;
      else if (seen.size < 8192) seen.add(hash);
      else partial = true;
    }
    return bytes;
  }

  function fingerprint(name: string, args: unknown) {
    if (args === undefined) return;
    try {
      const encoded = JSON.stringify(args, (_, value) =>
        isRecord(value) ? Object.fromEntries(Object.keys(value).sort().map(k => [k, value[k]])) : value
      );
      if (encoded === undefined) return;
      return digest('request', JSON.stringify([name, encoded]));
    } catch {
      // Unusually deep provider data may exceed JSON's recursion limit.
      partial = true;
      return;
    }
  }

  return {
    incomplete() { partial = true; },
    event() {
      lastEventMs = clock();
      firstEventMs ??= lastEventMs;
    },
    spawn(prompt?: string) {
      if (cliSpawnMs !== undefined) partial = true;
      cliSpawnMs ??= clock();
      if (prompt !== undefined) {
        adapterPromptBytes = Buffer.byteLength(prompt);
        promptRepeatBytes = repeated(prompt);
      }
    },
    request() {
      if (firstRequestMs !== undefined) partial = true;
      firstRequestMs ??= clock();
    },
    response(usage: Usage | undefined, failed = false) {
      if (granularity === 'aggregate') return;
      responseCount++;
      if (!usage || !usage.totalTokens || usage.partial || usage.inputTokens === undefined || usage.outputTokens === undefined) partial = true;
      if (responses.length < 32) responses.push({ atMs: clock(), usage, failed });
      else partial = true;
    },
    tool(id: Id, name: unknown, done: boolean, failed: boolean, args?: unknown, content?: unknown,
         source: 'message' | 'execution' | 'update' = 'message') {
      const label = typeof name === 'string' ? name : '';
      let item = tools.get(id);
      if (!item) {
        if (tools.size >= 32) { partial = true; return; }
        const kind = label === 'read' ? 'read'
          : ['grep', 'find', 'ls'].includes(label) ? 'search'
          : ['write', 'edit', 'file_change'].includes(label) ? 'edit'
          : ['bash', 'command_execution'].includes(label) ? 'shell' : 'other';
        item = { kind, after: responseCount };
        tools.set(id, item);
      }
      if (!done && source !== 'update' && item.endMs === undefined) item.startMs ??= clock();
      if (label && args !== undefined && !item.request) item.request = fingerprint(label, args);
      if (done) {
        item.endMs ??= clock();
        item.failed = item.failed === true || failed;
      }
      // Execution events can precede the model-facing toolResult message. Only
      // the latter establishes that text was actually put into the conversation.
      if ((!item.result || (item.resultSource === 'execution' && source === 'message')) &&
          source !== 'update' && Array.isArray(content) && content.length &&
          content.every(block => isRecord(block) && block.type === 'text' && typeof block.text === 'string')) {
        const text = content.map(block => block.text).join('\n');
        item.result = digest('text', text);
        item.textBytes = Buffer.byteLength(text);
        item.resultSource = source;
        if (source === 'message') item.repeatedTextBytes = repeated(text);
      }
    },
    finish(incomplete = false) {
      const calls = [...tools.values()];
      return {
        granularity, cliSpawnMs, firstEventMs, lastEventMs, firstRequestMs, elapsedMs: clock(),
        hostPromptBytes: Buffer.byteLength(task), adapterPromptBytes, promptRepeatBytes,
        responses, calls,
        partial: incomplete || partial || calls.some(c => c.endMs === undefined || c.request === undefined ||
          (granularity === 'response' && (c.startMs === undefined || c.resultSource !== 'message'))),
      };
    },
  };
}

export type Trace = ReturnType<typeof createTrace>;

// Measurement must not displace a valid routing reply (64 KiB) or compete with
// up to 256 KiB of live snapshots on the normal 8 MiB pipe.
export function terminalFrame(reply: object, trace?: Trace, direct = false): string {
  const plain = JSON.stringify(reply);
  if (!trace || !('telemetry' in reply) || !isRecord(reply.telemetry)) return plain;
  const telemetry = { ...reply.telemetry, traceV5: trace.finish(!('ok' in reply) || reply.ok !== true) };
  const extended = JSON.stringify({ ...reply, telemetry });
  return Buffer.byteLength(extended) < (direct ? 64 * 1024 : 8 * 1024 * 1024 - 256 * 1024) ? extended : plain;
}
