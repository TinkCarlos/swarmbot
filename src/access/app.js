'use strict';

const $ = (id) => document.getElementById(id);
const drafts = new Map();
const labels = new Map();
const chats = new Map();
const truncated = '…[truncated]';
const el = (tag, text = '') => {
  const node = document.createElement(tag);
  node.textContent = text;
  return node;
};
const statusNames = { pending: '待启动', planning: '群主规划中', running: '运行中', verifying: '核验中', recovering: '恢复中', stopping: '正在停止', stopped: '已停止', completed: '已完成', failed: '失败', partial: '部分完成', waiting_user: '等待用户' };
const statusName = (status) => statusNames[status] ?? status ?? '未知';
let group = '';
let turn = '';
let generation = 0;
let groupEpoch = 0;
let revision = -1n;
let chat;
let selectedTurn;
let needGroups = true;
let polling = false;
let authenticated = false;
let sessionEpoch = 0;
let nextPoll = 0;
let lastGroups = 0;
let stoppedRequest = false;

function indicate(text) { $('connection').textContent = text; }
function draftFor(id) {
  if (!drafts.has(id)) drafts.set(id, { text: '', pending: null, busy: false, notice: '' });
  return drafts.get(id);
}

async function api(path, body) {
  const headers = { 'X-Swarm-UI': '1' };
  const options = { credentials: 'same-origin', cache: 'no-store', redirect: 'error', headers, signal: AbortSignal.timeout(8000) };
  if (body !== undefined) {
    options.method = 'POST';
    options.body = JSON.stringify(body);
    headers['Content-Type'] = 'application/json';
  }
  const response = await fetch(`/api/swarm${path}`, options);
  const result = await response.json();
  if (!response.ok || !result.ok) throw Object.assign(new Error('request failed'), { status: response.status, code: result.code });
  return result;
}

function setSession(active) {
  authenticated = active;
  $('login').hidden = active;
  $('logout').hidden = !active;
  $('workspace').hidden = !active;
  if (!active) {
    sessionEpoch += 1;
    switchGroup('');
    chats.clear();
    drafts.clear();
    labels.clear();
    $('groups').replaceChildren();
    needGroups = true;
  }
}

function fail(error) {
  if (error.status === 401) {
    setSession(false);
    indicate('未登录或会话已到期。请从桌面端取得一次性登录码。');
  } else if (error.status === 429) {
    nextPoll = Date.now() + 60_000;
    indicate('请求较多，约 60 秒后再读回。本机任务不受影响。');
  } else {
    indicate('连接或读取暂不可用。本机任务不受影响；恢复后网页只读取状态，不会重发。');
  }
}

function sendFailure(error) {
  if (error.code === 'IDEMPOTENCY_CONFLICT') return '编号冲突；原内容没有再次受理，请先读回历史。';
  if (error.code === 'EXECUTION_DISABLED') return '主机执行能力未放行。';
  if (error.status === 422) return '内容未通过校验，请修改后再发。';
  return '回执未确认。请先读回历史；网页不会自动重发。如需重试请保留原请求编号。';
}

function composer() {
  const draft = draftFor(group);
  $('receipt').textContent = draft.notice;
  $('draft').disabled = !group || draft.busy;
  $('send').disabled = !group || draft.busy || !draft.text.trim();
  $('send').textContent = draft.pending?.text === draft.text ? '使用原请求编号重试' : '发送';
}

function switchGroup(id) {
  group = id;
  turn = '';
  generation += 1;
  groupEpoch += 1;
  revision = -1n;
  if (id && !chats.has(id)) chats.set(id, { messages: new Map(), through: null, gap: null, hasOlder: true });
  chat = chats.get(id);
  selectedTurn = null;
  $('messages').replaceChildren();
  $('topology').replaceChildren();
  $('turns').replaceChildren();
  $('roster').replaceChildren();
  $('older').hidden = true;
  $('older').disabled = false;
  if (chat) showMessages();
  $('stop').disabled = true;
  $('draft').value = draftFor(id).text;
  composer();
}

function sortedMessages() {
  return [...chat.messages.values()].sort((a, b) => {
    const d = BigInt(a.seq) - BigInt(b.seq);
    return d > 0n ? 1 : d < 0n ? -1 : 0;
  });
}

function mergeMessages(items, sourceRevision, full = false) {
  const observed = BigInt(sourceRevision);
  let changed = false;
  for (const item of items) {
    const previous = chat.messages.get(item.seq);
    if (previous && previous.observed > observed) continue;
    if (previous?.full && !full && (previous.observed === observed || item.msgKind !== 'progress')) {
      previous.observed = observed;
      continue;
    }
    changed ||= !previous || previous.contentMd !== item.contentMd || previous.full !== full;
    chat.messages.set(item.seq, { ...item, observed, full });
  }
  return changed;
}

function showMessages(prepend = false) {
  const list = $('messages');
  const oldHeight = list.scrollHeight;
  const oldTop = list.scrollTop;
  const atBottom = oldHeight - oldTop - list.clientHeight < 32;
  const rows = sortedMessages();
  list.replaceChildren(...rows.map((message) => {
    const row = el('li');
    row.append(el('strong', message.senderName), el('p', message.contentMd));
    const focus = el('button', '查看轮次拓扑');
    focus.type = 'button';
    focus.addEventListener('click', () => selectTurn(message.turnId));
    row.append(focus);
    if (!message.full && message.contentMd.endsWith(truncated)) {
      const full = el('button', '读取全文');
      full.type = 'button';
      full.addEventListener('click', async () => {
        const viewed = groupEpoch;
        full.disabled = true;
        try {
          const data = await api(`/groups/${group}/messages?seq=${message.seq}`);
          if (viewed === groupEpoch && mergeMessages(data.items, data.revision, true)) showMessages();
        } catch (error) { if (viewed === groupEpoch) fail(error); }
        finally { full.disabled = false; }
      });
      row.append(full);
    }
    return row;
  }));
  if (prepend) list.scrollTop = oldTop + list.scrollHeight - oldHeight;
  else if (atBottom) list.scrollTop = list.scrollHeight;
  else list.scrollTop = oldTop;
  $('older').hidden = rows.length === 0 || rows[0].seq === '1' || !chat.hasOlder;
}

function showTurns(snapshot) {
  const all = new Map();
  for (const item of [...snapshot.activeTurns, ...snapshot.recentTurns]) all.set(item.id, item);
  if (snapshot.selectedTurn) all.set(snapshot.selectedTurn.turn.id, snapshot.selectedTurn.turn);
  $('turns').replaceChildren(new Option('选择轮次', ''), ...[...all.values()].map((item) =>
    new Option(`#${item.userMessageSeq} · ${statusName(item.status)}`, item.id)));
  $('turns').value = turn;
  selectedTurn = snapshot.selectedTurn?.turn;
  const dispatches = snapshot.selectedTurn?.dispatches ?? [];
  const runs = snapshot.selectedTurn?.runs ?? [];
  $('topology').replaceChildren(...dispatches.map((dispatch) => {
    const row = el('li', `${labels.get(dispatch.rootBotId) ?? dispatch.rootBotId} · ${dispatch.phase} · ${statusName(dispatch.dispatchState)}`);
    const children = runs.filter((run) => run.dispatchId === dispatch.id);
    if (children.length) {
      const details = el('ul');
      for (const run of children) details.append(el('li', `${labels.get(run.botId) ?? run.botId} · ${statusName(run.status ?? run.stage)} · ep.${run.epoch}`));
      row.append(details);
    }
    return row;
  }));
  $('stop').disabled = stoppedRequest || selectedTurn?.id !== turn || !selectedTurn ||
    !['pending', 'planning', 'running', 'verifying', 'recovering', 'waiting_user'].includes(selectedTurn.status);
}

function selectTurn(id) {
  turn = id;
  generation += 1;
  revision = -1n;
  selectedTurn = null;
  $('stop').disabled = true;
  void readback();
}

async function refreshMessages(snapshot, viewed, path) {
  if (mergeMessages(snapshot.recentMessages, snapshot.revision)) showMessages();
  const latest = BigInt(snapshot.latestSeq);
  const first = snapshot.recentMessages[0]?.seq;
  if (!chat.gap) {
    if (chat.through === null || !first || BigInt(first) <= chat.through) chat.through = latest;
    else chat.gap = { before: first, latest };
  }

  // Keep the cursor on a fixed window across failed or slow polls; seqs are global, not dense per group.
  for (let page = 0; chat.gap && page < 4; page += 1) {
    const gap = chat.gap;
    const data = await api(`${path}/messages?beforeSeq=${gap.before}`);
    if (viewed !== generation) return;
    const items = data.items.filter((item) => BigInt(item.seq) > chat.through || chat.messages.has(item.seq));
    const changed = mergeMessages(items, data.revision);
    if (!data.nextCursor || BigInt(data.nextCursor) <= chat.through) {
      if (!data.nextCursor && chat.through === 0n) chat.hasOlder = false;
      chat.through = gap.latest;
      chat.gap = null;
    } else gap.before = data.nextCursor;
    if (changed) showMessages();
  }

  // Old mutable cards can change without a new seq. Refresh the least recently observed first.
  const observed = BigInt(snapshot.revision);
  const watched = sortedMessages().reverse().filter((item) => item.msgKind === 'progress' && item.observed < observed)
    .sort((a, b) => a.observed < b.observed ? -1 : a.observed > b.observed ? 1 : 0).slice(0, 30);
  if (watched.length) {
    const data = await api(`${path}/snapshot?watchSeqs=${watched.map((item) => item.seq).join(',')}`);
    if (viewed !== generation) return;
    const changed = mergeMessages(data.watchedMessages, data.revision);
    // Removed rows remain visible as history, but must not starve other watched cards.
    for (const item of watched) {
      if (item.observed < observed) item.observed = observed;
    }
    if (changed) showMessages();
  }
}

async function readback() {
  if (polling || Date.now() < nextPoll) return;
  polling = true;
  const session = sessionEpoch;
  let viewed;
  let awaitingSnapshot = false;
  try {
    if (needGroups || Date.now() - lastGroups > 20_000) {
      const data = await api('/groups');
      if (session !== sessionEpoch) return;
      for (const bot of data.bots) labels.set(bot.id, bot.name);
      $('groups').replaceChildren(...data.items.map((item) => new Option(item.name, item.id)));
      if (!data.items.some((item) => item.id === group)) switchGroup(data.items[0]?.id ?? '');
      $('groups').value = group;
      needGroups = false;
      lastGroups = Date.now();
      setSession(true);
    }
    if (group) {
      viewed = generation;
      const path = `/groups/${group}`;
      awaitingSnapshot = true;
      const snapshot = await api(`${path}/snapshot${turn ? `?turnId=${turn}` : ''}`);
      awaitingSnapshot = false;
      if (viewed !== generation) return;
      const next = BigInt(snapshot.revision);
      if (next > revision) {
        revision = next;
        showTurns(snapshot);
        const groupInfo = snapshot.group;
        $('chat-title').textContent = groupInfo.name;
        $('roster').replaceChildren(el('li', `群主 · ${labels.get(groupInfo.coordinatorBotId) ?? groupInfo.coordinatorBotId}`),
          ...groupInfo.memberBotIds.map((id) => el('li', `成员 · ${labels.get(id) ?? id}`)));
      }
      await refreshMessages(snapshot, viewed, path);
      if (viewed !== generation) return;
    } else $('chat-title').textContent = '暂无群组，请在桌面端创建';
    indicate('已连接 · 状态从主机读回');
  } catch (error) {
    if (session !== sessionEpoch || (viewed !== undefined && viewed !== generation)) return;
    if (awaitingSnapshot && error.status === 404 && turn) {
      turn = '';
      revision = -1n;
    } else if (awaitingSnapshot && error.status === 404 && group) {
      switchGroup('');
      viewed = generation;
      needGroups = true;
    }
    fail(error);
  } finally {
    polling = false;
    if (session === sessionEpoch && viewed !== undefined && viewed !== generation) void readback();
  }
}

$('login-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const button = event.submitter;
  button.disabled = true;
  const code = $('login-code').value.trim();
  $('login-code').value = '';
  try {
    await api('/login', { code });
    // The one-time code is spent and the cookie is set: show the workspace now and drop any pre-login poll,
    // so a stale 401 or a transient /groups failure cannot strand the user on a consumed login form.
    sessionEpoch += 1;
    setSession(true);
    nextPoll = 0;
    needGroups = true;
    await readback();
  } catch (error) { fail(error); }
  finally { button.disabled = false; }
});
$('logout').addEventListener('click', async () => {
  try {
    await api('/logout', {});
    setSession(false);
    indicate('已退出网页，本机任务不受影响。');
  } catch (error) { fail(error); }
});
$('reload').addEventListener('click', () => { needGroups = true; void readback(); });
$('groups').addEventListener('change', () => { switchGroup($('groups').value); void readback(); });
$('turns').addEventListener('change', () => selectTurn($('turns').value));
$('draft').addEventListener('input', () => { draftFor(group).text = $('draft').value; composer(); });

$('send-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const id = group;
  const draft = draftFor(id);
  if (!id || draft.busy || !draft.text.trim()) return;
  if (draft.pending && draft.pending.text !== draft.text && !window.confirm('上一条请求回执未确认。先从历史读回核对，再确认是否把当前内容作为新任务发送。')) return;
  if (draft.pending?.text !== draft.text) draft.pending = { clientMessageId: crypto.randomUUID(), text: draft.text };
  draft.busy = true;
  draft.notice = '正在发送…';
  composer();
  try {
    const receipt = await api(`/groups/${id}/turns`, draft.pending);
    draft.pending = null;
    draft.text = '';
    draft.notice = receipt.deduplicated ? '已读回原受理记录，没有重复执行。' : '主机已受理。运行结果以读回的轮次状态为准。';
    if (group === id) { $('draft').value = ''; selectTurn(receipt.turnId); }
  } catch (error) {
    if (error.status === 422 || error.code === 'EXECUTION_DISABLED') draft.pending = null;
    draft.notice = sendFailure(error);
    if (![403, 409, 422].includes(error.status)) fail(error);
  } finally { draft.busy = false; if (id === group) composer(); }
});

$('stop').addEventListener('click', async () => {
  if (!group || !turn || selectedTurn?.id !== turn || stoppedRequest) return;
  const id = group;
  const target = turn;
  stoppedRequest = true;
  $('stop').disabled = true;
  try {
    const receipt = await api(`/groups/${id}/turns/${target}/stop`, {});
    draftFor(id).notice = `轮次状态：${statusName(receipt.status)}。继续读回确认。`;
  } catch (error) {
    draftFor(id).notice = '未确认停止。请读回同一轮次，必要时在桌面端停止。';
    fail(error);
  } finally {
    stoppedRequest = false;
    if (id === group) { revision = -1n; composer(); }
    void readback();
  }
});

$('older').addEventListener('click', async () => {
  if (!chat?.messages.size || $('older').disabled) return;
  const viewed = groupEpoch;
  const first = sortedMessages()[0].seq;
  $('older').disabled = true;
  try {
    const result = await api(`/groups/${group}/messages?beforeSeq=${first}`);
    if (viewed !== groupEpoch) return;
    mergeMessages(result.items, result.revision);
    chat.hasOlder = !!result.nextCursor;
    showMessages(true);
  } catch (error) { if (viewed === groupEpoch) fail(error); }
  finally { if (viewed === groupEpoch) $('older').disabled = false; }
});

window.addEventListener('online', () => { needGroups = true; void readback(); });
window.addEventListener('offline', () => indicate('连接已断开。本机任务继续；恢复后只读回，不会重发。'));
setInterval(() => { if ((authenticated || $('login').hidden) && !document.hidden) void readback(); }, 4000);
void readback();
