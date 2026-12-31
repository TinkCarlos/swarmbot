const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { resolve } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const script = readFileSync(process.env.WEBWATCH_SCRIPT ?? resolve(__dirname, '../src/access/app.js'), 'utf8');
const message = (seq, contentMd = `消息 ${seq}`, msgKind = 'summary') => ({ seq: String(seq), contentMd, msgKind });

async function web() {
  const nodes = new Map();
  const node = () => ({ children: [], addEventListener(type, fn) { this[type] = fn; },
    replaceChildren(...children) { this.children = children; }, append(...children) { this.children.push(...children); } });
  const element = (id) => {
    if (!nodes.has(id)) nodes.set(id, node());
    return nodes.get(id);
  };
  const requests = [];
  const context = {
    document: { getElementById: element, createElement: node },
    Option: function () {}, window: { addEventListener() {} }, setInterval() {}, AbortSignal,
    fetch(url, options) { return new Promise((resolve) => requests.push({ url: url.replace('/api/swarm', ''), options, resolve })); },
  };
  runInNewContext(`${script}\nObject.assign(globalThis, { readback, switchGroup });`, context);
  const answer = async (url, data, status = 200) => {
    const request = requests.shift();
    assert.equal(request?.url, url);
    assert.equal(request.options.method, undefined, '恢复只允许读取');
    request.resolve({ ok: status === 200, status, json: async () => ({ ok: status === 200, ...data }) });
    await new Promise(setImmediate);
  };
  const snapshot = (id, revision, items) => ({ group: { name: id, memberBotIds: [] }, revision: String(revision),
    latestSeq: items.at(-1)?.seq ?? '0', recentMessages: items, activeTurns: [], recentTurns: [] });
  const texts = () => Array.from(element('messages').children, (row) => row.children[1].textContent);
  await answer('/groups', { items: [{ id: 'A', name: 'A' }, { id: 'B', name: 'B' }], bots: [] });
  return { answer, context, element, snapshot, texts, requests };
}

// Global seqs skip other groups' rows. The old progress changes in place, not by appending a new row.
test('recovers a 65-message burst, retries the failed page, and refreshes an old progress card', async () => {
  const { answer, context, snapshot, texts, requests } = await web();
  const old = message(2, '执行中', 'progress');
  const done = message(2, '已完成', 'progress');
  const burst = Array.from({ length: 65 }, (_, i) => message(4 + i * 2));
  const latest = snapshot('A', 2, burst.slice(-30));
  await answer('/groups/A/snapshot', snapshot('A', 1, [old]));
  assert.deepEqual(texts(), ['执行中']);
  void context.readback();
  await answer('/groups/A/snapshot', latest);
  await answer('/groups/A/messages?beforeSeq=74', { revision: '2', items: burst.slice(5, 35), nextCursor: '14' });
  await answer('/groups/A/messages?beforeSeq=14', {}, 503);
  assert.equal(texts().length, 61);
  void context.readback();
  await answer('/groups/A/snapshot', latest);
  await answer('/groups/A/messages?beforeSeq=14', { revision: '2', items: [done, ...burst.slice(0, 5)] });
  assert.deepEqual(texts(), ['已完成', ...burst.map((item) => item.contentMd)]);
  const newer = Array.from({ length: 30 }, (_, i) => message(140 + 2 * i));
  void context.readback();
  const newest = snapshot('A', 3, [...burst.slice(-29), newer[0]]);
  await answer('/groups/A/snapshot', newest);
  await answer('/groups/A/snapshot?watchSeqs=2', { revision: '3', watchedMessages: [message(2, '已停止', 'progress')] });
  assert.deepEqual(texts(), ['已停止', ...burst.map((item) => item.contentMd), newer[0].contentMd]);
  assert.equal(requests.length, 0);
});

test('ignores a late history error after A → B → A and preserves the A timeline', async () => {
  const { answer, context, element, snapshot, texts } = await web();
  await answer('/groups/A/snapshot', snapshot('A', 1, [message(42, 'A 的消息', 'progress')]));
  void element('older').click();
  context.switchGroup('B');
  context.switchGroup('A');
  await answer('/groups/A/messages?beforeSeq=42', {}, 401);
  assert.deepEqual(texts(), ['A 的消息']);
  assert.equal(element('login').hidden, true);
});

test('keeps the workspace open when a pre-login poll fails with 401 after the one-time code is spent', async () => {
  const { context, element, snapshot, requests } = await web();
  void context.readback();
  const [stale] = requests.splice(0);
  assert.match(stale.url, /\/snapshot$/);
  element('login-code').value = ' code ';
  void element('login-form').submit({ preventDefault() {}, submitter: {} });
  await new Promise(setImmediate);
  const [login] = requests.splice(0);
  assert.equal(login.url, '/login');
  login.resolve({ ok: true, status: 200, json: async () => ({ ok: true }) });
  await new Promise(setImmediate);
  stale.resolve({ ok: false, status: 401, json: async () => ({ ok: false }) });
  await new Promise(setImmediate);
  assert.equal(element('login').hidden, true);
  assert.equal(element('workspace').hidden, false);
});
