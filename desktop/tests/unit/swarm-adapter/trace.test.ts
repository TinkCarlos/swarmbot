import { randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { createActivity } from '../../../swarm-adapter/activity.ts';
import { createTrace, terminalFrame } from '../../../swarm-adapter/trace.ts';

const source = new URL('../../../swarm-adapter/trace.ts', import.meta.url);

describe('opt-in execution measurements', () => {
  it('correlates repeated physical reads without exporting their inputs, file names or text', () => {
    const key = randomBytes(32).toString('hex');
    const observe = (secret: string) => {
      const trace = createTrace(secret, '', 'response');
      for (const id of [1, 2, 3]) {
        const path = source.pathname;
        const offset = id === 3 ? 1 : 0;
        const args = id === 2 ? { offset, path } : { path, offset };
        trace.tool(id, 'read', false, false, args);
        trace.tool(id, 'read', false, false, args);
        const text = readFileSync(source, 'utf8').split('\n').slice(offset, offset + 4).join('\n');
        trace.tool(id, 'read', true, false);
        trace.tool(id, 'read', true, false, undefined, [{ type: 'text', text }]);
      }
      return trace.finish();
    };
    const report = observe(key);
    expect(report.partial).toBe(false);
    expect(report.calls).toHaveLength(3);
    const [a, b, c] = report.calls;
    expect(a.request).toMatch(/^[a-f0-9]{32}$/);
    expect(a.request).toBe(b.request);
    expect(a.request).not.toBe(c.request);
    expect(a.result).toBe(b.result);
    expect(a.result).not.toBe(c.result);
    expect(a.repeatedTextBytes).toBe(0);
    expect(b.repeatedTextBytes).toBeGreaterThan(0);
    expect(observe(randomBytes(32).toString('hex')).calls[0].request).not.toBe(a.request);
    for (const raw of [key, source.pathname, 'node:crypto', 'createHmac']) expect(JSON.stringify(report)).not.toContain(raw);
  });

  it('bounds detail and reports missing usage without turning it into a zero-token response', () => {
    const trace = createTrace(randomBytes(32).toString('hex'), '', 'response');
    for (let i = 0; i < 33; i++) {
      trace.response(undefined, true);
      trace.tool(i, 'read', false, false, { path: source.pathname });
    }
    const report = trace.finish();
    expect(report.responses).toHaveLength(32);
    expect(report.calls).toHaveLength(32);
    expect(report.partial).toBe(true);
    expect(report.responses.every(x => x.usage === undefined)).toBe(true);
  });

  it('never presents an aggregate counter as an individual response', () => {
    const trace = createTrace(randomBytes(32).toString('hex'), '', 'aggregate');
    trace.response(undefined);
    expect(trace.finish().responses).toEqual([]);
    expect(createActivity('codex').finish().usage).toBeUndefined();
  });

  it('preserves a bounded business frame when diagnostics would displace the routing result', () => {
    const trace = createTrace(randomBytes(32).toString('hex'), '', 'response');
    const sourceText = readFileSync(source, 'utf8').replace(/[^a-zA-Z]/g, '');
    const reply = { ok: true, text: '', telemetry: { totalToolCalls: 0 } };
    const n = 65535 - Buffer.byteLength(JSON.stringify(reply));
    reply.text = sourceText.repeat(Math.ceil(n / sourceText.length)).slice(0, n);
    const plain = terminalFrame(reply, undefined, true);
    expect(Buffer.byteLength(plain)).toBe(65535);
    expect(terminalFrame(reply, trace, true)).toBe(plain);
    const large = JSON.parse(terminalFrame(reply, trace));
    expect(large.telemetry.traceV5.granularity).toBe('response');
  });

  it('distinguishes a returned result from an observed context message and keeps known usage on interruption', () => {
    const trace = createTrace(randomBytes(32).toString('hex'), '', 'response');
    const args = { path: source.pathname };
    const content = [{ type: 'text', text: readFileSync(source, 'utf8') }];
    // First open1single response from the TodoNotch run.
    trace.response({ totalTokens: 2637, inputTokens: 2603, outputTokens: 34 });
    trace.tool(1, 'read', false, false, args);
    trace.tool(1, 'read', true, false, undefined, content, 'execution');
    const result = trace.finish();
    expect(result.partial).toBe(true);
    expect(result.calls[0].resultSource).toBe('execution');
    expect(result.calls[0].repeatedTextBytes).toBeUndefined();
    trace.tool(1, 'read', true, false, undefined, content, 'message');
    const complete = trace.finish();
    expect(complete.calls[0].resultSource).toBe('message');
    expect(complete.partial).toBe(false);
    const interrupted = JSON.parse(terminalFrame({ ok: false, outcomeUnknown: true, telemetry: {} }, trace));
    expect(interrupted.telemetry.traceV5.partial).toBe(true);
    expect(interrupted.telemetry.traceV5.responses[0].usage.totalTokens).toBe(2637);
  });
});
