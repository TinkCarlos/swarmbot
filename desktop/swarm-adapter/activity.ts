import { isRecord, splitJsonLines } from './adapters/interface.ts';
import type { Trace } from './trace.ts';
import type { AgentType, RunStepCount, RunToolUsage } from './shared/types.ts';

type Phase = 'thinking' | 'tool' | 'working';
type Event = Record<string, unknown>;
type Id = string | number;

function count(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function validId(value: unknown): value is Id {
  return count(value) || (typeof value === 'string' && value.length > 0 && value.length <= 1024);
}

function sum(...parts: unknown[]) {
  if (!parts.every(count)) return;
  const total = parts.reduce((a, b) => a + b, 0);
  return count(total) ? total : undefined;
}

export type Usage = {
  totalTokens: number;
  partial?: boolean;
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  thinkingTokens?: number;
};

function breakdown(input: unknown, output: unknown, read: unknown, write: unknown, thinking: unknown, total: unknown): Usage | undefined {
  const computed = sum(input, output);
  const totalTokens = count(total) ? total : computed;
  if (totalTokens === undefined) return;
  const usage: Usage = { totalTokens };
  if (computed !== undefined && computed !== totalTokens) return { totalTokens, partial: true };
  if (!count(input) || !count(output)) return usage;
  usage.inputTokens = input;
  usage.outputTokens = output;
  if (count(read) && read <= input) usage.cacheReadTokens = read;
  if (count(write) && write <= input - (usage.cacheReadTokens ?? 0)) usage.cacheWriteTokens = write;
  if (count(thinking) && thinking <= output) usage.thinkingTokens = thinking;
  return usage;
}

// One convention across providers: input includes cache reads/writes, output includes reasoning.
export function normalizeUsage(usage: unknown, agent: AgentType): Usage | undefined {
  if (!isRecord(usage)) return;
  const total = usage.totalTokens ?? usage.total_tokens;
  if (agent === 'pi' || agent === 'claude' || agent === 'opencode') {
    const cache = isRecord(usage.cache) ? usage.cache : undefined;
    const read = agent === 'pi' ? usage.cacheRead : agent === 'claude' ? usage.cache_read_input_tokens : cache?.read;
    const write = agent === 'pi' ? usage.cacheWrite : agent === 'claude' ? usage.cache_creation_input_tokens : cache?.write;
    const input = sum(agent === 'claude' ? usage.input_tokens : usage.input, read ?? 0, write ?? 0);
    const output = agent === 'opencode' ? sum(usage.output, usage.reasoning ?? 0) :
      agent === 'claude' ? usage.output_tokens : usage.output;
    return breakdown(input, output, read, write, usage.reasoning, total ?? (agent === 'opencode' ? usage.total : undefined));
  }
  const details = isRecord(usage.prompt_tokens_details) ? usage.prompt_tokens_details : isRecord(usage.input_tokens_details) ? usage.input_tokens_details : undefined;
  const completion = isRecord(usage.completion_tokens_details) ? usage.completion_tokens_details : isRecord(usage.output_tokens_details) ? usage.output_tokens_details : undefined;
  if (count(usage.totalTokenCount)) {
    const output = sum(usage.candidatesTokenCount, usage.thoughtsTokenCount ?? 0);
    return breakdown(usage.promptTokenCount, output, usage.cachedContentTokenCount, undefined, usage.thoughtsTokenCount, usage.totalTokenCount);
  }
  return breakdown(usage.input_tokens ?? usage.inputTokens ?? usage.prompt_tokens,
    usage.output_tokens ?? usage.outputTokens ?? usage.completion_tokens,
    usage.cached_input_tokens ?? details?.cached_tokens, usage.cache_write_input_tokens,
    usage.reasoning_output_tokens ?? completion?.reasoning_tokens, total);
}

export function addUsage(a?: Usage, b?: Usage): Usage | undefined {
  if (!a || !b) {
    const known = a ?? b;
    return known && { ...known, partial: true };
  }
  const usage = breakdown(sum(a.inputTokens, b.inputTokens), sum(a.outputTokens, b.outputTokens),
    sum(a.cacheReadTokens, b.cacheReadTokens), sum(a.cacheWriteTokens, b.cacheWriteTokens),
    sum(a.thinkingTokens, b.thinkingTokens), sum(a.totalTokens, b.totalTokens));
  if (usage && (a.partial || b.partial)) usage.partial = true;
  return usage;
}

/** Observe one CLI invocation. Only phases, validated tool names and counters cross stdout. */
export function createActivity(agent: Exclude<AgentType, 'acp'>, trace?: Trace) {
  const tools = new Map<string, RunToolUsage>();
  const running = new Map<Id, RunToolUsage | undefined>();
  const ended = new Set<Id>();
  const completedSteps = new Set<Id>();
  const assistantUsage = new Map<Id, Usage>();
  let incompleteTools = false;
  let steps: RunStepCount | undefined;
  let usage: Usage | undefined;
  let codexTurn = 0;
  let piStarted = false;
  let piResponse = 0;
  let phase: Phase | undefined;
  let timer: NodeJS.Timeout | undefined;
  let nextWrite = 0;
  let remainingLines = 256;
  let remainingBytes = 256 * 1024;

  function toolStats() {
    const totalToolCalls = running.size + ended.size;
    if (incompleteTools || (!totalToolCalls && !steps)) return {};
    return { tools: [...tools.values()], totalToolCalls };
  }

  function write() {
    timer = undefined;
    if (process.stdout.writableNeedDrain) return;
    const line = JSON.stringify({ activity: { phase, ...toolStats() } }) + '\n';
    // Snapshots are ASCII. Keep their budget separate from the terminal reply.
    remainingBytes -= line.length;
    if (remainingBytes < 0) return;
    remainingLines--;
    nextWrite = performance.now() + 150;
    process.stdout.write(line);
  }

  function update(next: Phase, changed = false) {
    if (running.size) next = 'tool';
    if (next === phase && !changed) return;
    phase = next;
    if (timer || !remainingLines || remainingBytes <= 0) return;
    const delay = nextWrite - performance.now();
    if (delay <= 0) write();
    else timer = setTimeout(write, delay).unref();
  }

  function tool(
    rawId: unknown, name: unknown, done: boolean, failed = false, args?: unknown, content?: unknown,
    source: 'execution' | 'message' | 'update' = 'message'
  ) {
    if (!validId(rawId)) {
      incompleteTools = true;
      return update(done ? 'working' : 'tool');
    }
    // Pi's tool_execution_* and toolResult share an ID within a response.
    // A later response can legitimately issue the same ID again.
    const id = agent === 'pi' ? JSON.stringify([piResponse, rawId]) : rawId;
    trace?.tool(id, name, done, failed, args, content, source);
    if (ended.has(id) || (!done && running.has(id))) return;
    let stat = running.get(id);
    if (!running.has(id)) {
      if (running.size + ended.size >= 4096) {
        incompleteTools = true;
        return;
      }
      if (typeof name === 'string' && /^[A-Za-z0-9_][A-Za-z0-9_.:/-]{0,95}$/.test(name) && !name.includes('://')) {
        stat = tools.get(name);
        if (!stat && tools.size < 24) {
          stat = { name, count: 0, running: 0, errors: 0 };
          tools.set(name, stat);
        }
        if (stat) stat.count++;
      }
    }
    if (done) {
      if (running.delete(id) && stat) stat.running--;
      ended.add(id);
      if (failed && stat) stat.errors++;
    } else {
      running.set(id, stat);
      if (stat) stat.running++;
    }
    update('working', true);
  }

  function step(id: unknown, raw: unknown, failed = false) {
    if (validId(id)) {
      if (completedSteps.has(id)) return false;
      completedSteps.add(id);
    }
    const used = normalizeUsage(raw, agent);
    trace?.response(used, failed);
    // Codex reports a thread-wide snapshot. Rust owns the previous acknowledged counters.
    usage = steps && agent !== 'codex' ? addUsage(usage, used) : used;
    steps = { value: (steps?.value ?? 0) + 1, unit: agent === 'opencode' ? 'step' : 'turn' };
    update('working');
    return true;
  }

  function pi(e: Event) {
    if (e.type === 'message_start' && isRecord(e.message) && e.message.role === 'assistant') {
      if (piStarted) trace?.incomplete();
      piStarted = true;
    }
    if (e.type === 'agent_start' || e.type === 'turn_start') update('working');
    if (e.type === 'message_update' && isRecord(e.assistantMessageEvent)) {
      const kind = e.assistantMessageEvent.type;
      update(kind === 'thinking_start' || kind === 'thinking_delta' ? 'thinking' : 'working');
    }
    // Ignore cumulative deltas and the copies in turn_end / agent_end.
    if (e.type === 'message_end' && isRecord(e.message)) {
      const m = e.message;
      if (m.role === 'assistant') {
        const strong = validId(m.responseId);
        const fallback = validId(m.timestamp) ? JSON.stringify(['timestamp', m.timestamp]) : undefined;
        let id = strong ? JSON.stringify(['response', m.responseId]) : fallback;
        if (!strong && (!id || completedSteps.has(id))) {
          trace?.incomplete();
          // A distinct message_start is evidence of a second response even if timestamps collide.
          if (piStarted) id = JSON.stringify(['sequence', piResponse]);
        }
        const failed = m.stopReason === 'error' || m.stopReason === 'aborted' || m.stopReason === 'length';
        if (step(id, m.usage, failed)) piResponse++;
        else if (piStarted) trace?.incomplete();
        piStarted = false;
      }
      if (m.role === 'toolResult') tool(m.toolCallId, m.toolName, true, m.isError === true, undefined, m.content);
    }
    if (e.type === 'tool_execution_start' || e.type === 'tool_execution_update' || e.type === 'tool_execution_end') {
      tool(e.toolCallId, e.toolName, e.type === 'tool_execution_end', e.isError === true,
        e.type === 'tool_execution_start' ? e.args : undefined,
        e.type === 'tool_execution_end' && isRecord(e.result) ? e.result.content : undefined,
        e.type === 'tool_execution_update' ? 'update' : 'execution');
    }
  }

  function codex(e: Event) {
    if (e.type === 'turn.started') {
      codexTurn++;
      update('working');
    }
    if (e.type === 'turn.completed') step(e.turn_id ?? codexTurn, e.usage);
    if (e.type !== 'item.started' && e.type !== 'item.updated' && e.type !== 'item.completed') return;
    const item = e.item;
    if (!isRecord(item)) return;
    const kind = item.type;
    if (kind === 'reasoning') return update(e.type === 'item.completed' ? 'working' : 'thinking');
    if (kind === 'agent_message') return update('working');
    if (
      kind !== 'command_execution' &&
      kind !== 'file_change' &&
      kind !== 'web_search' &&
      kind !== 'mcp_tool_call' &&
      kind !== 'collab_tool_call' &&
      kind !== 'dynamic_tool_call'
    )
      return;
    const name =
      kind === 'mcp_tool_call' || kind === 'collab_tool_call' || kind === 'dynamic_tool_call' ? item.tool : kind;
    const failed =
      item.status === 'failed' ||
      item.status === 'declined' ||
      !!item.error ||
      (typeof item.exit_code === 'number' && item.exit_code !== 0) ||
      (isRecord(item.result) && item.result.isError === true);
    const args = item.arguments ?? item.command ?? item.query;
    tool(item.id, name, e.type === 'item.completed', failed,
      args === undefined ? undefined : { kind, server: item.server, args });
  }

  function opencode(e: Event) {
    if (e.type === 'step_start' || e.type === 'text') update('working');
    if (e.type === 'reasoning') update('thinking');
    const part = e.part;
    if (!isRecord(part)) return;
    if (e.type === 'step_finish') step(part.id ?? part.messageID, part.tokens);
    if (e.type === 'tool_use' && isRecord(part.state)) {
      const status = part.state.status;
      tool(part.callID ?? part.id, part.tool, status === 'completed' || status === 'error', status === 'error', part.state.input);
    }
  }

  function streamJson(e: Event) {
    // On interrupted Claude runs only assistant messages may have reported usage.
    if (agent === 'claude' && e.type === 'assistant' && isRecord(e.message) && validId(e.message.id)) {
      const counts = normalizeUsage(e.message.usage, agent);
      if (counts) assistantUsage.set(e.message.id, counts);
    }
    if (e.type === 'result') {
      usage = normalizeUsage(e.usage, agent);
      if (count(e.num_turns)) steps = { value: e.num_turns, unit: 'turn' };
      update('working');
    }
    if (e.type === 'thinking') update(e.subtype === 'completed' || e.subtype === 'end' ? 'working' : 'thinking');
    if (e.type === 'assistant' || e.type === 'user') {
      if (!isRecord(e.message) || !Array.isArray(e.message.content)) return;
      for (const block of e.message.content) {
        if (!isRecord(block)) continue;
        if (e.type === 'assistant' && block.type === 'thinking') update('thinking');
        if (e.type === 'assistant' && block.type === 'text') update('working');
        if (agent !== 'claude') continue;
        if (e.type === 'assistant' && block.type === 'tool_use') tool(block.id, block.name, false);
        if (e.type === 'user' && block.type === 'tool_result')
          tool(block.tool_use_id, undefined, true, block.is_error === true);
      }
    }
    if (agent === 'cursor' && e.type === 'tool_call' && isRecord(e.tool_call)) {
      const call = e.tool_call;
      const key = Object.keys(call).find((k) => /^[a-zA-Z][a-zA-Z0-9]*ToolCall$/.test(k));
      const detail = key && call[key];
      const result = isRecord(detail) && isRecord(detail.result) ? detail.result : undefined;
      tool(e.call_id, key?.slice(0, -8), e.subtype === 'completed', !!(call.error || result?.error || result?.failure));
    }
  }

  function antigravity(e: Event) {
    if (e.event !== 'step_update' || !isRecord(e.step_update)) return;
    const s = e.step_update;
    if (s.step_type === 'agent_response') update('working');
    if (s.step_type === 'thinking') update(s.status === 'COMPLETED' ? 'working' : 'thinking');
    if (s.step_type !== 'tool') return;
    const info = isRecord(s.tool_info) ? s.tool_info : undefined;
    const failed = !!info?.error;
    tool(s.step_id ?? s.step_index ?? info?.id, s.tool_name ?? info?.name, failed || s.status === 'COMPLETED', failed);
  }

  const accept = { pi, codex, opencode, claude: streamJson, cursor: streamJson, antigravity, dsh: undefined }[agent];
  function read(lines: string) {
    if (!accept) return;
    const decoded = splitJsonLines(lines);
    if (decoded.parseErrors) trace?.incomplete();
    for (const event of decoded.events) {
      trace?.event();
      accept(event);
    }
  }

  let pending = '';
  let inputLeft = 4 * 1024 * 1024;
  return {
    tool,
    push(chunk: string) {
      if (!accept) return;
      // The runner already decodes UTF-8 across chunks and rejects stdout above 4 MiB.
      if (inputLeft < 0) return;
      inputLeft -= Buffer.byteLength(chunk);
      if (inputLeft < 0) {
        clearTimeout(timer);
        pending = '';
        return;
      }
      const end = chunk.lastIndexOf('\n');
      if (end < 0) {
        pending += chunk;
        return;
      }
      const lines = pending + chunk.slice(0, end);
      pending = chunk.slice(end + 1);
      read(lines);
    },
    finish() {
      const partial = inputLeft < 0;
      inputLeft = -1;
      if (pending) read(pending);
      if (partial || incompleteTools || piStarted) trace?.incomplete();
      clearTimeout(timer);
      for (const stat of tools.values()) stat.running = 0;
      if (!usage && assistantUsage.size) {
        for (const part of assistantUsage.values()) usage = addUsage(usage, part);
      }
      if (partial) {
        if (usage) usage.partial = true;
        if (steps) steps.partial = true;
        return { usage, steps };
      }
      return { usage, steps, ...toolStats() };
    },
  };
}
