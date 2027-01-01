import React from 'react';
import { createRoot } from 'react-dom/client';
import { MemoryRouter } from 'react-router-dom';
import '@arco-design/web-react/dist/css/arco.css';
import i18n from '@renderer/services/i18n';
import CollaborationProvider from '@renderer/pages/swarm';
import { CollaborationPage } from '@renderer/pages/swarm/native/Integration';
import { layoutKey } from '@renderer/pages/swarm/panes';

const check = (ok, message) => {
  if (!ok) throw new Error(message);
};
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function waitFor(fn, name) {
  for (let i = 0; i < 250; i++) {
    const value = await fn();
    if (value) return value;
    await delay(45);
  }
  throw new Error('Timed out waiting for ' + name + ': ' + document.body.innerText.slice(-350));
}
const button = (label, scope = document) =>
  [...scope.querySelectorAll('button')].find((b) => b.textContent.includes(label) || b.ariaLabel === label);
const log = () => document.querySelector('[data-testid="chat-log"]');
const rows = () => Array.from(log()?.querySelectorAll('article[data-seq]') ?? []);
const snapshot = async () => {
  const result = await window.swarm.request('snapshot', {});
  check(result.ok, result.error);
  return result.data;
};
const root = createRoot(document.getElementById('root'));
async function run() {
  await i18n.changeLanguage('zh-CN');
  const data = await snapshot();
  const group = data.groups.find((g) => g.name === SCENARIO);
  const session = data.sessions.find((s) => s.targetId === group.id);
  const groupId = group.id;
  const read = async (options) => {
    const result = await window.swarm.review('readHistory', { view: 'workbench', groupId, limit: 50, ...options });
    check(result.ok, result.error);
    return result.data;
  };
  const page = await read();
  const bytes = new TextEncoder().encode(JSON.stringify(data)).length;
  console.log('CHECK snapshot', SCENARIO, bytes, 'page', page.items.length, 'cursor', page.nextCursor);
  check(session.pagedHistory && !session.messages.length && bytes < 32768, 'snapshot budget');
  const dismiss = await window.swarm.collab('workbenchOnboarding', { action: 'dismiss' });
  check(dismiss.ok, dismiss.error);
  let version = 0;
  const show = async (s) => {
    localStorage.setItem(
      layoutKey,
      JSON.stringify({ panes: [{ key: 'first', tabs: [s.id], current: s.id }], focus: 'first' })
    );
    root.render(
      <MemoryRouter key={++version} initialEntries={['/workbench']}>
        <CollaborationProvider>
          <CollaborationPage />
        </CollaborationProvider>
      </MemoryRouter>
    );
    await delay(80);
    await waitFor(() => rows().some((el) => el.dataset.seq === s.latestSeq), 'current session');
  };
  const visible = (entries) => {
    const settledRuns = new Set();
    const settledSeqs = new Set();
    for (const m of entries) {
      if (m.role === 'assistant' || m.role === 'error') {
        if (m.runId) settledRuns.add(m.runId);
        if (m.seq != null && String(m.seq) !== '') settledSeqs.add(String(m.seq));
      }
    }
    return entries.filter((m) => {
      const isStatus = !m.verification && m.role === 'system' && Boolean(m.status || m.notice);
      const isStandby = m.routeMode === 'social_rollcall' && m.standbyBotIds?.length;
      const isDup =
        isStatus &&
        !m.notice &&
        !isStandby &&
        ((Boolean(m.runId) && settledRuns.has(m.runId)) ||
          (m.seq != null && String(m.seq) !== '' && settledSeqs.has(String(m.seq))));
      return !isDup;
    });
  };
  await show(session);
  const shown = visible(page.items);
  check(rows().length === shown.length, 'page length');
  const ids = (entries) => entries.map((m) => m.seq + ':' + m.role).join(',');
  check(ids(rows().map((r) => r.dataset)) === ids(shown), 'ordering and roles');
  if (SCENARIO === 'GroupA') {
    check(page.truncated && new Set(page.items.map((m) => m.seq)).size === 50, 'expected 50 rows');
    const old = await read({ beforeSeq: page.nextCursor });
    const merged = visible([...old.items, ...page.items]);
    const node = rows()[0];
    log().scrollTop = 0;
    const top = node.getBoundingClientRect().top;
    log().dispatchEvent(new Event('scroll'));
    log().dispatchEvent(new Event('scroll'));
    await waitFor(() => rows().length === merged.length, 'prepend');
    check(ids(rows().map((r) => r.dataset)) === ids(merged), 'no repeated seq/role');
    const delta = node.getBoundingClientRect().top - top;
    check(Math.abs(delta) < 2, 'scroll anchor drift ' + delta);
    const other = data.sessions.find((s) => s.targetId === data.groups.find((g) => g.name === 'GroupB').id);
    await show(other);
    check(!rows().some((r) => r.dataset.seq === node.dataset.seq), 'cross-group leak');
    await show(session);
    check(rows().length === page.items.length, 'return to first page');
    const through = page.items.find((m) => m.role === 'user');
    const fork = await window.swarm.request('copySession', {
      id: session.id,
      through: { seq: through.seq, role: through.role },
    });
    check(fork.ok, fork.error);
    const child = fork.data.sessions.find((s) => s.id === fork.createdId);
    const copy = await read({ groupId: child.targetId });
    check(copy.items.at(-1).text === through.text && copy.items[0].text === old.items[0].text, 'fork slice');
    console.log('CHECK history', page.items.length, old.items.length, delta, 'A-B-A fork', through.seq);
  } else if (SCENARIO === 'OverlayDAG') {
    const message = page.items.find((m) => m.diffs?.some((d) => d.path === 'src/ui.ts'));
    const card = log().querySelector('article[data-role="assistant"][data-seq="' + message.seq + '"]');
    const summary = button('文件变更', card);
    check(summary.ariaExpanded === 'false' && !card.innerText.includes('Myers Diff'), 'single collapsed card');
    summary.focus();
    check(summary.tagName === 'BUTTON' && document.activeElement === summary && summary.tabIndex === 0, 'focusable disclosure');
    check(card.innerText.includes('目标') && card.innerText.includes('验证结果'), 'report sections');
    summary.click();
    for (const file of message.diffs) {
      const item = await waitFor(() => button(file.path, card), file.path);
      item.click();
      await waitFor(
        () => [...card.querySelectorAll('pre')].some((p) => p.textContent === file.unifiedDiff),
        'exact diff'
      );
      item.click();
    }
    summary.click();
    await waitFor(() => !card.querySelector('pre'), 'collapse again');
    console.log('CHECK diff', message.diffs.map((d) => d.path).join(','));
  } else {
    const standby = button('2 位成员待命');
    check(standby?.ariaExpanded === 'false', 'standby folded');
    const focused = rows().find((r) => r.dataset.role === 'assistant' && button('点名其他成员补充', r));
    button('点名其他成员补充', focused).click();
    await waitFor(() => button('@arch', focused), 'focused candidates');
    check(!button('@backend', focused), 'exclude primary');
    button('点名其他成员补充', focused).click();
    await waitFor(() => !button('@arch', focused), 'close focused members');
    const draft = document.querySelector('textarea[placeholder*="@"]');
    const setDraft = (text) => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(draft, text);
      draft.dispatchEvent(new Event('input', { bubbles: true }));
    };
    setDraft('请补充验证结果。');
    await delay(50);
    const notice = standby.closest('article');
    standby.click();
    const pick = await waitFor(() => button('@arch', notice), 'standby list');
    check(button('@research', notice) && !button('@qa', notice), 'standby members');
    check(!pick.disabled && pick.isConnected, 'standby member enabled');
    pick.click();
    await delay(80);
    check(draft.value === '@arch 请补充验证结果。', 'preserve draft');
    const input = await waitFor(
      () => [...document.querySelectorAll('textarea')].find((el) => el.value.startsWith('@arch ')),
      'mention draft'
    );
    check((await read()).revision === page.revision, 'must not send on click');
    const send = () => document.querySelector('button[aria-label="发送"]').click();
    setDraft('@arch，@qa 请补充');
    await delay(40);
    send();
    await waitFor(() => document.body.innerText.includes('点名成员已变化'), 'reject punctuation conflict');
    check((await read()).revision === page.revision && draft.value === '@arch，@qa 请补充', 'keep conflicting draft');
    console.log('CHECK punctuation conflict rejected, draft retained');
    setDraft('@arch 请补充验证结果。');
    await delay(40);
    document.querySelector('button[aria-label="发送"]').click();
    await waitFor(
      () =>
        rows().at(-1)?.dataset.role === 'assistant' &&
        rows().at(-1).dataset.seq !== page.items.at(-1).seq &&
        rows().at(-1).innerText.includes('handled-by-arch'),
      'targeted reply'
    );
    const sent = await read();
    check(sent.items.at(-1).botId === 'arch', 'supplement recipient');
    check(sent.items.findLast((m) => m.role === 'user').text.startsWith('@arch '), 'explicit mention');
    const turn = sent.items.at(-1).turnId;
    const conflict = await window.swarm.request('send', {
      id: session.id,
      text: '@arch @qa 请补充',
      supplementBotId: 'arch',
      intentId: crypto.randomUUID(),
    });
    check(!conflict.ok && (await read()).revision === sent.revision, 'reject conflicting recipient');
    check(sent.items.filter((m) => m.turnId === turn && m.role === 'assistant').length === 1, 'single reply');
    console.log('CHECK standby', sent.items.at(-1).botId);
    const prepare = (paths) => window.swarm.review('prepareAttachment', { groupId, paths });
    for (const count of [1, 5]) {
      const subset = await prepare(FILES.slice(0, count));
      check(subset.ok && subset.data.attachments.length === count, 'workspace count ' + count);
    }
    const prepared = await prepare(FILES);
    check(prepared.ok && prepared.data.attachments.length === 32, prepared.error || '32 workspace files');
    check(!(await prepare([...FILES, FILES[0]])).ok, '33 rejected');
    const changed = { ...prepared.data.attachments[0], preview: 'edited' };
    const invalidSend = await window.swarm.request('send', {
      id: session.id,
      text: '@arch 请补充',
      attachments: [changed],
      intentId: crypto.randomUUID(),
    });
    check(!invalidSend.ok && (await read()).revision === sent.revision, 'reject forged preview');
    const other = data.sessions.find((s) => s.targetId === data.groups.find((g) => g.name === 'UnboundSocial').id);
    const crossGroup = await window.swarm.request('send', {
      id: other.id, text: '@arch 请补充', attachments: prepared.data.attachments, intentId: crypto.randomUUID(),
    });
    check(!crossGroup.ok && crossGroup.error.includes('附件'), 'reject foreign attachments');
    const file = await fetch('source.txt').then((res) => res.blob());
    check(file.size > 65536, 'real source spans multiple frames');
    const field = document.querySelector('[data-testid="composer-file-input"]');
    const transfer = new DataTransfer();
    transfer.items.add(new File([file], 'source.txt'));
    field.files = transfer.files;
    field.dispatchEvent(new Event('change', { bubbles: true }));
    await waitFor(() => button('添加附件') && document.body.innerText.includes('已存入附件仓'), 'local file prepared');
    const remove = document.querySelector('[data-testid="composer-attachments"] button');
    remove.click();
    await waitFor(() => !document.querySelector('[data-testid="composer-attachments"]'), 'remove draft attachment');
    const bad = await window.swarm.review('prepareLocalAttachment', {
      name: 'invalid.txt',
      bytes: new Uint8Array([255, 0]),
    });
    check(!bad.ok && bad.code === 'INVALID_ATTACHMENT', 'reject binary text');
    const invalid = await window.swarm.review('readHistory', { groupId, view: 'workbench', beforeSeq: '0' });
    check(!invalid.ok && (await read()).revision === sent.revision, 'invalid cursor leaves group unchanged');
    const sources = await Promise.all(
      FILES.map(async (name) => new File([await fetch('./samples/' + name).then((r) => r.blob())], name))
    );
    function addFiles(kind, files) {
      const list = new DataTransfer();
      for (const f of files) list.items.add(f);
      field.dispatchEvent(
        kind === 'drop'
          ? new DragEvent(kind, { bubbles: true, dataTransfer: list })
          : new ClipboardEvent(kind, { bubbles: true, clipboardData: list })
      );
    }
    const chips = () => document.querySelectorAll('[data-testid="composer-attachments"] button').length;
    addFiles('drop', sources.slice(0, 31));
    await waitFor(() => chips() === 31, '31 dropped files');
    addFiles('paste', sources.slice(31));
    await waitFor(() => chips() === 32, 'paste last file');
    const attach = () => document.querySelector('button[aria-label="添加附件"]');
    check(attach().disabled, '32 disables add');
    addFiles('paste', sources.slice(31));
    await waitFor(() => document.body.innerText.includes('最多添加 32 个附件'), 'explicit overflow feedback');
    check(chips() === 32, '33rd rejected');
    document.querySelectorAll('[data-testid="composer-attachments"] button')[31].click();
    await waitFor(() => !attach().disabled && chips() === 31, 'remove restores add');
    addFiles('paste', sources.slice(31));
    await waitFor(() => chips() === 32, 'refill');
    setDraft('@backend 请核对附件。');
    await delay(50);
    document.querySelector('button[aria-label="发送"]').click();
    const finalSession = await waitFor(
      async () =>
        (await snapshot()).sessions.find(
          (s) => s.id === session.id && s.status === 'done' && s.latestSeq !== sent.items.at(-1).seq
        ),
      'file turn'
    );
    const reread = await read();
    const user = reread.items.findLast((m) => m.role === 'user');
    check(reread.items.at(-1).botId === 'backend', 'targeted CoW worker');
    check(
      user.attachments.length === 32 &&
        user.attachments.every((a, i) => a.assetId && a.assetId === prepared.data.attachments[i].assetId),
      'asset references'
    );
    console.log(
      'CHECK attachments',
      file.size,
      'workspace',
      user.attachments.length,
      'metadata bytes',
      new TextEncoder().encode(JSON.stringify(user.attachments)).length
    );
    check(!input.value, 'sent draft cleared');
    await show(finalSession);
    check(
      rows().filter((el) => el.dataset.seq === user.seq).length === 1 && log().innerText.includes(FILES[0]),
      'attachments persisted'
    );
  }
  return true;
}
window.contract = run();
