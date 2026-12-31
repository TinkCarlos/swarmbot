import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { EventEmitter } from 'node:events';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const { mockElectron, ipcHandlers, ipcListeners, resetElectronMock } = vi.hoisted(() => {
  const ipcHandlers = new Map<string, (event: unknown, ...args: unknown[]) => unknown>();
  const ipcListeners = new Map<string, Array<(event: unknown, ...args: unknown[]) => void>>();
  let appPath = '';
  let userDataPath = '';

  const mockElectron = {
    setPaths(nextAppPath: string, nextUserDataPath: string) {
      appPath = nextAppPath;
      userDataPath = nextUserDataPath;
    },
    app: {
      isPackaged: false,
      getAppPath: () => appPath,
      getPath: (_name: string) => userDataPath,
    },
    dialog: {
      showOpenDialog: vi.fn(async () => ({ canceled: true, filePaths: [] as string[] })),
    },
    shell: {
      showItemInFolder: vi.fn(),
    },
    utilityProcess: {
      fork: vi.fn(),
    },
    ipcMain: {
      handle: (channel: string, fn: (event: unknown, ...args: unknown[]) => unknown) => {
        ipcHandlers.set(channel, fn);
      },
      removeHandler: (channel: string) => {
        ipcHandlers.delete(channel);
      },
      on: (channel: string, fn: (event: unknown, ...args: unknown[]) => void) => {
        const list = ipcListeners.get(channel) ?? [];
        list.push(fn);
        ipcListeners.set(channel, list);
      },
      removeAllListeners: (channel: string) => {
        ipcListeners.delete(channel);
      },
    },
  };

  const resetElectronMock = () => {
    ipcHandlers.clear();
    ipcListeners.clear();
    mockElectron.dialog.showOpenDialog.mockReset();
    mockElectron.shell.showItemInFolder.mockReset();
  };

  return { mockElectron, ipcHandlers, ipcListeners, resetElectronMock };
});

vi.mock('electron', () => ({
  app: mockElectron.app,
  dialog: mockElectron.dialog,
  ipcMain: mockElectron.ipcMain,
  shell: mockElectron.shell,
  utilityProcess: mockElectron.utilityProcess,
}));

import {
  bindSwarm,
  COLLAB_OP_MAP,
  isSafeRelativePath,
  normalizeReviewResponse,
  REVIEW_OP_MAP,
  STOP_COLLAB_OPS,
  STOP_REVIEW_OPS,
  stopSwarmDaemon,
  validateCollabRequest,
  validateReviewRequest,
} from '../../../packages/desktop/src/process/bridge/swarmBridge';

type FakeWindow = EventEmitter & {
  destroyed: boolean;
  isDestroyed: () => boolean;
  webContents: EventEmitter & {
    url: string;
    mainFrame: { url: string };
    destroyed: boolean;
    sent: Array<{ channel: string; args: unknown[] }>;
    isDestroyed: () => boolean;
    getURL: () => string;
    send: (channel: string, ...args: unknown[]) => void;
  };
};

function makeWindow(htmlPath: string, hash = '#/workbench'): FakeWindow {
  const baseUrl = pathToFileURL(htmlPath).href;
  const fullUrl = `${baseUrl}${hash}`;
  const webContents = Object.assign(new EventEmitter(), {
    url: fullUrl,
    mainFrame: { url: fullUrl },
    destroyed: false,
    sent: [] as Array<{ channel: string; args: unknown[] }>,
    isDestroyed() {
      return this.destroyed;
    },
    getURL() {
      return this.url;
    },
    send(channel: string, ...args: unknown[]) {
      this.sent.push({ channel, args });
    },
  });
  const win = Object.assign(new EventEmitter(), {
    destroyed: false,
    isDestroyed() {
      return this.destroyed;
    },
    webContents,
  });
  return win;
}

function makeEvent(win: FakeWindow, overrides?: { sender?: unknown; senderFrame?: { url: string } | null }) {
  return {
    sender: overrides?.sender ?? win.webContents,
    senderFrame: overrides && 'senderFrame' in overrides ? overrides.senderFrame : win.webContents.mainFrame,
  };
}

function writeFakeDaemonScript(filePath: string, stateJsonPath: string, recordLogPath: string) {
  const script = `#!${process.execPath}
const crypto = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');

const args = process.argv.slice(2);
const dataDirIdx = args.indexOf('--data-dir');
const dataDir = args[dataDirIdx + 1];
const fdIdx = args.indexOf('--v2-handshake-fd');
const handshakeFd = Number(args[fdIdx + 1]);

const secretChunks = [];
const buf = Buffer.alloc(64);
while (true) {
  let n = 0;
  try {
    n = fs.readSync(handshakeFd, buf, 0, buf.length, null);
  } catch (e) {
    if (e.code === 'EAGAIN') continue;
    throw e;
  }
  if (n <= 0) break;
  secretChunks.push(Buffer.from(buf.subarray(0, n)));
}
const secret = Buffer.concat(secretChunks);
const bootId = 'stub-boot-' + process.pid;

function encodeFrame(obj) {
  const payload = Buffer.from(JSON.stringify(obj), 'utf8');
  const header = Buffer.allocUnsafe(4);
  header.writeUInt32BE(payload.length, 0);
  return Buffer.concat([header, payload]);
}

function mac(tag, cNonce, sNonce, role) {
  return crypto
    .createHmac('sha256', secret)
    .update(tag + ':' + cNonce + '|' + sNonce + '|' + bootId + '|2|' + role)
    .digest('hex');
}

function serve(sockPath, role) {
  try { fs.unlinkSync(sockPath); } catch {}
  const server = net.createServer((socket) => {
    socket.on('error', () => {});
    let acc = Buffer.alloc(0);
    let stage = 0;
    let cNonce = '';
    let sNonce = '';

    const handleFrame = (raw) => {
      const msg = JSON.parse(raw.toString('utf8'));
      if (stage === 0) {
        cNonce = msg.nonce;
        sNonce = crypto.randomUUID();
        stage = 1;
        socket.write(encodeFrame({
          ok: true,
          nonce: sNonce,
          bootId,
          protocolVersion: 2,
          mac: mac('S', cNonce, sNonce, role),
        }));
        return;
      }
      if (stage === 1) {
        if (msg.mac !== mac('C', cNonce, sNonce, role)) {
          socket.destroy();
          return;
        }
        stage = 2;
        return;
      }
      if (msg.op === 'WaitWorkbenchDirty') {
        setTimeout(() => {
          if (!socket.destroyed) {
            socket.write(encodeFrame({ ok: true, requestId: msg.requestId, seq: msg.body.seq || 0, dirty: false }));
          }
        }, 400);
        return;
      }
      if (msg.op === 'Shutdown') {
        socket.write(encodeFrame({ ok: true, requestId: msg.requestId }));
        setTimeout(() => process.exit(0), 10);
        return;
      }
      fs.appendFileSync(${JSON.stringify(recordLogPath)}, JSON.stringify({ role, env: msg }) + '\\n');
      if (msg.op === 'WorkbenchSnapshot') {
        const state = JSON.parse(fs.readFileSync(${JSON.stringify(stateJsonPath)}, 'utf8'));
        const delayMs = state.__snapshotDelayMs || 0;
        const reply = { ok: true, requestId: msg.requestId, data: state.state };
        if (delayMs > 0) setTimeout(() => { if (!socket.destroyed) socket.write(encodeFrame(reply)); }, delayMs);
        else socket.write(encodeFrame(reply));
        return;
      }
      if (msg.body && msg.body.cursor === '__DROP__') {
        socket.destroy();
        return;
      }
      if (msg.body && msg.body.reviewId === '__DROP__') {
        socket.destroy();
        return;
      }
      if (msg.body && (msg.body.cursor === '__DELAY__' || msg.body.before === '__DELAY__')) {
        setTimeout(() => {
          if (!socket.destroyed) {
            socket.write(encodeFrame({ ok: true, requestId: msg.requestId, data: { delayed: true } }));
          }
        }, 250);
        return;
      }
      if (msg.body && msg.body.cursor === '__OVERSIZE__') {
        const big = Buffer.alloc(600 * 1024, 0x61);
        const header = Buffer.allocUnsafe(4);
        header.writeUInt32BE(big.length, 0);
        socket.write(Buffer.concat([header, big]));
        return;
      }
      if (msg.op === 'ReadSnapshot') {
        // Return flat top-level Rust ReadSnapshotResp shape to verify bridge normalization.
        socket.write(encodeFrame({
          ok: true,
          requestId: msg.requestId,
          revision: '7',
          group: { id: msg.body.groupId, name: 'TestGroup' },
          selectedTurn: null,
        }));
        return;
      }
      socket.write(encodeFrame({
        ok: true,
        requestId: msg.requestId,
        data: {
          echoOp: msg.op,
          echoRole: role,
          echoIntentId: msg.intentId ?? null,
          echoBody: msg.body,
        },
      }));
    };

    socket.on('data', (chunk) => {
      acc = Buffer.concat([acc, chunk]);
      while (acc.length >= 4) {
        const len = acc.readUInt32BE(0);
        if (acc.length < 4 + len) break;
        const frame = acc.subarray(4, 4 + len);
        acc = acc.subarray(4 + len);
        handleFrame(frame);
      }
    });
  });
  server.listen(sockPath, () => fs.chmodSync(sockPath, 0o600));
  return server;
}

const s1 = serve(path.join(dataDir, 'runtime.sock'), 'runtime');
const s2 = serve(path.join(dataDir, 'stop.sock'), 'stop');
process.stdout.write('DAEMON_READY ' + bootId + '\\n');
process.on('SIGTERM', () => {
  s1.close();
  s2.close();
  process.exit(0);
});
`;
  fs.writeFileSync(filePath, script, { mode: 0o755 });
}

function writeFakeTerminalScript(filePath: string, pidLogPath: string) {
  const script = `#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
fs.appendFileSync(${JSON.stringify(pidLogPath)}, String(process.pid) + '\\n');
let ignoreSigterm = false;
process.on('SIGTERM', () => {
  if (!ignoreSigterm) process.exit(0);
});
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.input === '__IGNORE_SIGTERM__') {
    ignoreSigterm = true;
    process.stdout.write('ARMED:' + process.pid + '\\n');
    return;
  }
  if (msg.agent) {
    process.stdout.write('STARTED:' + process.pid + ':' + msg.agent + ':' + msg.cols + 'x' + msg.rows + '\\n');
  } else if (msg.input !== undefined) {
    process.stdout.write('INPUT:' + process.pid + ':' + msg.input + '\\n');
  } else if (msg.cols !== undefined) {
    process.stdout.write('RESIZE:' + process.pid + ':' + msg.cols + 'x' + msg.rows + '\\n');
  }
});
`;
  fs.writeFileSync(filePath, script, { mode: 0o755 });
}

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function waitFor(predicate: () => boolean, timeoutMs = 3_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  const poll = (): Promise<void> => {
    if (predicate()) return Promise.resolve();
    if (Date.now() > deadline) return Promise.reject(new Error('Timed out waiting for condition'));
    return new Promise((r) => setTimeout(r, 20)).then(poll);
  };
  return poll();
}

const VALID_SHA = 'a'.repeat(64);

describe('Task §5 review protocol validation and normalization', () => {
  it('maps all desktop review ops to PascalCase UDS names and routes only stopTurn to stop.sock', () => {
    expect(REVIEW_OP_MAP).toEqual({
      listFiles: 'ListFiles',
      readFile: 'ReadFile',
      prepareAttachment: 'PrepareAttachment',
      prepareLocalAttachment: 'PrepareLocalAttachment',
      prepareWorkspaceScope: 'PrepareWorkspaceScope',
      changes: 'Changes',
      readChange: 'ReadChange',
      gitChanges: 'GitChanges',
      gitSides: 'GitSides',
      workspacePatch: 'WorkspacePatch',
      readSnapshot: 'ReadSnapshot',
      readHistory: 'ReadHistory',
      readFailureReports: 'ReadFailureReports',
      replaceRun: 'ReplaceRun',
      stopTurn: 'StopTurn',
      runEvents: 'RunEvents',
      readDiagnostics: 'ReadDiagnostics',
      searchHistory: 'SearchHistory',
      locateHit: 'LocateHit',
      readHitBlock: 'ReadHitBlock',
    });
    expect([...STOP_REVIEW_OPS]).toEqual(['stopTurn']);
    expect([...STOP_COLLAB_OPS]).toEqual(['stopDirect', 'stopSelection', 'cancelBotRun']);
    expect(COLLAB_OP_MAP.directSnapshot).toBe('DirectSnapshot');
    expect(COLLAB_OP_MAP.workbenchDelivery).toBe('WorkbenchDelivery');
  });

  it('validates safe relative paths and rejects absolute, traversal, encoded, and .git paths', () => {
    expect(isSafeRelativePath('', true)).toBe(true);
    expect(isSafeRelativePath('', false)).toBe(false);
    expect(isSafeRelativePath('src/main.rs')).toBe(true);
    expect(isSafeRelativePath('.github/workflows/ci.yml')).toBe(true);
    for (const bad of [
      '/etc/passwd',
      '~/secret',
      'C:\\Windows\\win.ini',
      '../Cargo.toml',
      'src/../../etc/passwd',
      'src/./a.ts',
      'src//a.ts',
      'src\\a.ts',
      '.git/config',
      'sub/.GIT/HEAD',
      'a/%2e%2e/b',
      'a%2fb',
      'bad\x00file',
      'a'.repeat(513),
    ]) {
      expect(isSafeRelativePath(bad, false), bad).toBe(false);
    }
  });

  it('accepts valid payloads for all review ops and strips intentId from body to outer envelope', () => {
    const validCases: Array<[string, Record<string, unknown>, string?, boolean?, boolean?]> = [
      ['listFiles', { groupId: 'g1', parent: '', name: 'Cargo', limit: 50 }, undefined, false, false],
      ['readFile', { binding: { groupId: 'g1', bindingEpoch: 'e1' }, path: 'src/lib.rs', offset: 0 }, undefined, false, false],
      ['prepareAttachment', { groupId: 'g1', paths: ['Cargo.toml', 'src/lib.rs'] }, undefined, false, true],
      ['prepareAttachment', { groupId: 'g1', paths: ['a.ts', 'b.ts', 'c.ts', 'd.ts', 'e.ts'] }, undefined, false, true],
      ['prepareAttachment', { groupId: 'g1', paths: Array.from({ length: 32 }, (_, i) => i + '.ts') }, undefined, false, true],
      ['readHistory', { groupId: 'g1', view: 'workbench', limit: 50 }, undefined, false, false],
      ['prepareWorkspaceScope', { groupId: 'g1', paths: ['src/lib.rs'] }, undefined, false, false],
      ['changes', { groupId: 'g1', turnId: 't1', runIds: ['r1'] }, undefined, false, false],
      ['changes', { directTurnId: 'd:1' }, undefined, false, false],
      ['readChange', { runKey: { groupId: 'g1', turnId: 't1', runId: 'r1' }, revision: 'rev1', path: 'Cargo.toml', mode: 'lines', offset: 0 }, undefined, false, false],
      ['readChange', { directTurnId: 'd:1', runId: 'r1', revision: 'rev1', mode: 'raw' }, undefined, false, false],
      ['gitChanges', { groupId: 'g1', limit: 50 }, undefined, false, false],
      ['gitSides', { groupId: 'g1', snapshot: 'snap-1', section: 'unstaged', entryId: 'entry-1', offset: 0 }, undefined, false, false],
      ['workspacePatch', { action: 'prepare', groupId: 'g1', turnId: 't1', runId: 'r1', revision: 'rev1', intentId: 'int-1' }, undefined, false, true],
      ['workspacePatch', { action: 'discard', groupId: 'g1', turnId: 't1', runId: 'r1', reviewId: 'rv-1', rejectBatch: true }, 'int-2', false, true],
      ['workspacePatch', { action: 'confirm', directTurnId: 'd:1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv-1', applySeq: '0', confirm: true }, 'int-3', false, true],
      ['workspacePatch', { action: 'status', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, applySeq: '1' }, undefined, false, false],
      ['readSnapshot', { groupId: 'g1', turnId: 't1', watchSeqs: ['1', '42'], limit: 50 }, undefined, false, false],
      ['readHistory', { groupId: 'g1', beforeSeq: '42', limit: 50 }, undefined, false, false],
      ['readFailureReports', { groupId: 'g1', turnId: 't1' }, undefined, false, false],
      ['replaceRun', { groupId: 'g1', turnId: 't1', runId: 'r1', botId: 'coder-2' }, 'int-4', false, true],
      ['stopTurn', { groupId: 'g1', turnId: 't1' }, 'int-5', true, true],
      ['runEvents', { rootRunId: 'r1', groupId: 'g1', afterSeqByRun: { r1: 12 }, limit: 120 }, undefined, false, false],
      ['readDiagnostics', { limit: 128 }, undefined, false, false],
      ['searchHistory', { needle: 'Cargo.toml', limit: 20 }, undefined, false, false],
      ['locateHit', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '42' }, needle: 'Cargo', bodySha: VALID_SHA, hitRange: [0, 5] }, undefined, false, false],
      ['readHitBlock', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '42' }, bodySha: VALID_SHA, offset: 0, limit: 32768 }, undefined, false, false],
    ];

    for (const [op, body, intentArg, expectedStop, expectedMutating] of validCases) {
      const res = validateReviewRequest(op, body, intentArg);
      expect(res.ok, `${op} failed: ${!res.ok ? res.error : ''}`).toBe(true);
      if (res.ok) {
        expect(res.udsOp).toBe(REVIEW_OP_MAP[op as keyof typeof REVIEW_OP_MAP]);
        expect(res.useStop).toBe(expectedStop);
        expect(res.mutating).toBe(expectedMutating);
        expect('intentId' in res.body).toBe(false);
        if (intentArg || body.intentId) {
          expect(res.intentId).toBe(intentArg ?? body.intentId);
        }
      }
    }
  });

  it('blocks forbidden paths, patch body writeback, subset paths, privilege escalation, and scope mixing', () => {
    const invalidCases: Array<[string, Record<string, unknown>, string?]> = [
      ['importHistory', { groupId: 'g1' }],
      ['listFiles', { groupId: 'g1', parent: '/Users/example' }],
      ['listFiles', { groupId: 'g1', parent: '../outside' }],
      ['listFiles', { groupId: 'g1', path: 'src/a.ts' }],
      ['readFile', { groupId: 'g1', path: '/etc/passwd' }],
      ['readFile', { groupId: 'g1', path: '.git/HEAD' }],
      ['readFile', { groupId: 'g1', binding: { groupId: 'g2' }, path: 'a.ts' }],
      ['readFile', { groupId: 'g1', binding: { groupId: 'g1', root: '/tmp' }, path: 'a.ts' }],
      ['prepareAttachment', { groupId: 'g1', path: 'a.ts', preview: 'fake text' }],
      ['prepareAttachment', { groupId: 'g1', path: '.env' }],
      ['prepareAttachment', { groupId: 'g1', paths: [] }],
      ['prepareAttachment', { groupId: 'g1', paths: ['a.ts', 'a.ts'] }],
      ['prepareAttachment', { groupId: 'g1', paths: Array.from({ length: 33 }, (_, i) => i + '.ts') }],
      ['prepareLocalAttachment', { name: '../a.txt', bytes: new Uint8Array(1) }],
      ['prepareLocalAttachment', { name: 'a.txt', bytes: new Uint8Array(1), path: 'a.txt' }],
      ['prepareLocalAttachment', { name: 'a.txt', bytes: new Uint8Array(1), retainedAssetIds: ['invalid'] }],
      ['prepareAttachment', { groupId: 'g1', path: 'a.txt', retainedAssetIds: Array(32).fill('att:' + VALID_SHA) }],
      ['prepareLocalAttachment', { name: 'a.txt', bytes: new Uint8Array(0) }],
      ['prepareLocalAttachment', { name: 'a.txt', bytes: new Uint8Array(16 * 1024 * 1024 + 1) }],
      ['prepareWorkspaceScope', { groupId: 'g1', paths: ['a.ts', 'a.ts'] }],
      ['gitSides', { groupId: 'g1', snapshot: 's1', section: 'staged', entryId: 'e1', path: 'src/lib.rs' }],
      ['gitSides', { groupId: 'g1', snapshot: 's1', section: 'staged', entryId: 'e1', oid: 'deadbeef' }],
      ['gitSides', { groupId: 'g1', snapshot: 's1', section: 'staged', entryId: 'e1', ref: 'HEAD' }],
      ['gitSides', { groupId: 'g1', snapshot: 's1', section: 'invalid', entryId: 'e1' }],
      // WorkspacePatch strict boundaries (API-23 + P2-BRIDGE-PRELOAD)
      ['workspacePatch', { action: 'preview', groupId: 'g1', turnId: 't1', runId: 'r1' }],
      ['workspacePatch', { action: 'prepare', groupId: 'g1', turnId: 't1', directTurnId: 'd:1', runId: 'r1', revision: 'rev1' }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv1', applySeq: '1', confirm: false }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv1', applySeq: '1', confirm: true, patch: '--- a\n+++ b' }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv1', applySeq: '1', confirm: true, patchText: 'raw' }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv1', applySeq: '1', confirm: true, changedPaths: ['a.ts'] }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: VALID_SHA, reviewId: 'rv1', applySeq: '1', confirm: true, workspace: '/tmp' }],
      ['workspacePatch', { action: 'confirm', groupId: 'g1', turnId: 't1', runId: 'r1', patchId: 'p1', sha256: 'not-hex', reviewId: 'rv1', applySeq: '1', confirm: true }],
      ['workspacePatch', { action: 'discard', groupId: 'g1', turnId: 't1', runId: 'r1' }],
      ['replaceRun', { groupId: 'g1', turnId: 't1', runId: 'r1', botId: 'b1', permissionMode: 'full' }],
      ['replaceRun', { groupId: 'g1', turnId: 't1', runId: 'r1', botId: 'b1', cwdOverride: '/etc' }],
      ['readHistory', { groupId: 'g1', beforeSeq: '10', afterSeq: '20' }],
      ['readChange', { runKey: { groupId: 'g1', turnId: 't1', directTurnId: 'd:1', runId: 'r1' }, revision: 'v1', mode: 'lines' }],
      ['workspacePatch', { action: 'prepare', groupId: 'g1', turnId: 't1', runId: 'r1', revision: 'rev1', intentId: 'a' }, 'b'],
      ['searchHistory', { needle: '   ' }],
      ['searchHistory', { needle: 'x'.repeat(513) }],
      ['locateHit', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '0' }, needle: 'a', bodySha: VALID_SHA, hitRange: [0, 1] }],
      ['locateHit', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '1' }, needle: 'a', bodySha: 'bad-sha', hitRange: [0, 1] }],
      ['locateHit', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '1' }, needle: 'a', bodySha: VALID_SHA, hitRange: [5, 5] }],
      ['readHitBlock', { key: { groupId: 'g1', turnId: 't1', messageId: 'm1', seq: '1' }, bodySha: VALID_SHA, offset: -1 }],
    ];

    for (const [op, body, intentArg] of invalidCases) {
      const res = validateReviewRequest(op, body, intentArg);
      expect(res.ok, `Expected ${op} ${JSON.stringify(body)} to be rejected`).toBe(false);
    }
  });

  it('validates collab requests with strict prototype/path/escalation guards and stop.sock routing', () => {
    const validCollab: Array<[string, Record<string, unknown>, string?, boolean?, boolean?]> = [
      ['enterCollaboration', { active: true, mode: 'delegate', hostRef: 'conv-1', title: 'Test' }, undefined, false, true],
      ['directSubmit', { botId: 'coder', task: 'Do work', directory: 'grant-1' }, 'int-d1', false, true],
      ['delegateSubmit', { hostRef: 'conv-1', controllerRef: 'lead', allowedBotIds: ['coder'], task: 'Delegate' }, 'int-d2', false, true],
      ['directHistory', { hostRef: 'conv-1', limit: 10 }, undefined, false, false],
      ['directSnapshot', { directTurnId: 'd:123' }, undefined, false, false],
      ['stopDirect', { directTurnId: 'd:123' }, 'int-sd', true, true],
      ['stopSelection', { kind: 'project', ref: 'p-1' }, undefined, true, false],
      ['stopSelection', { kind: 'project', ref: 'p-1', selectionDigest: 'dig-1', confirm: true }, undefined, true, true],
      ['listBots', { includeDisabled: false }, undefined, false, false],
      ['getBotRuns', { botId: 'coder', limit: 20 }, undefined, false, false],
      ['hotSwapSlot', { slotId: 'slot-1', newBotId: 'coder-2', expectedEpoch: 1 }, undefined, false, true],
      ['cancelBotRun', { runId: 'run-1', cascade: true }, undefined, true, true],
      ['openBotManager', { view: 'bots' }, undefined, false, false],
      ['workbenchHealth', { agent: 'codex' }, undefined, false, false],
      ['workbenchAgentOptions', {}, undefined, false, false],
      ['workbenchUpdateSettings', { maxConcurrentGlobal: 12, locale: 'zh' }, undefined, false, true],
      ['workbenchUpdateSettings', { executionV4: true, greetingStrategy: 'light' }, undefined, false, true],
      ['workbenchUpdateSettings', { executionV5: true }, undefined, false, true],
      ['workbenchUpdateSettings', { dispatchV4: true, maxConcurrentPerAccount: 2, maxAccountTokens: 50000 }, undefined, false, true],
      ['workbenchUpdateSettings', { nativeSessionV4: false, contextV4: true }, undefined, false, true],
      ['workbenchOnboarding', { action: 'detect', autoWire: true }, undefined, false, true],
      ['workbenchDiagnose', { runGc: false }, undefined, false, false],
      ['workbenchDiagnose', { runGc: true, previewToken: 'tok-1' }, undefined, false, true],
      ['workbenchImportPreview', {}, undefined, false, false],
      ['workbenchImportApply', { batchId: 'b-1', sourceSha: VALID_SHA, localRev: '1', confirm: true }, undefined, false, true],
      ['workbenchAccess', { action: 'open' }, undefined, false, true],
      ['workbenchDelivery', { action: 'preview', directTurnId: 'd:1' }, undefined, false, false],
      ['workbenchDelivery', { action: 'confirm', groupId: 'g1', turnId: 't1', patchId: 'p1', sha256: VALID_SHA, confirm: true }, undefined, false, true],
      ['workbenchUpdate', { action: 'checkUpdate' }, undefined, false, false],
    ];
    for (const [op, body, intentArg, expectedStop, expectedMutating] of validCollab) {
      const res = validateCollabRequest(op, body, intentArg);
      expect(res.ok, `${op} failed: ${!res.ok ? res.error : ''}`).toBe(true);
      if (res.ok) {
        expect(res.useStop).toBe(expectedStop);
        expect(res.mutating).toBe(expectedMutating);
        expect('intentId' in res.body).toBe(false);
      }
    }

    const protoPayload = JSON.parse('{"botId":"b1","task":"hi","__proto__":{"polluted":true}}') as Record<string, unknown>;
    const invalidCollab: Array<[string, Record<string, unknown>, string?]> = [
      ['unknownOp', {}],
      ['directSubmit', protoPayload],
      ['directSubmit', { botId: 'b1', task: 'hi', workspace: '/tmp/hack' }],
      ['directSubmit', { botId: 'b1', task: 'hi', cwdOverride: '/etc' }],
      ['directSubmit', { botId: 'b1', task: 'hi', permissionMode: 'full' }],
      ['enterCollaboration', { mode: 'delegate' }],
      ['delegateSubmit', { hostRef: 'c1', controllerRef: 'b1', allowedBotIds: [], task: 'hi' }],
      ['stopSelection', { kind: 'project' }],
      ['stopSelection', { kind: 'all', confirm: true }],
      ['cancelBotRun', { all: true, runId: 'r1' }],
      ['workbenchHealth', { searchDirs: ['/tmp'] }],
      ['workbenchUpdateSettings', { maxConcurrentGlobal: 99 }],
      ['workbenchUpdateSettings', { executionV4: 'true' }],
      ['workbenchUpdateSettings', { executionV5: 'true' }],
      ['workbenchUpdateSettings', { executionV5: null }],
      ['workbenchUpdateSettings', { greetingStrategy: 'broadcast' }],
      ['workbenchUpdateSettings', { greetingStrategy: ['light'] }],
      ['workbenchUpdateSettings', { dispatchV4: 'true' }],
      ['workbenchUpdateSettings', { maxConcurrentPerAccount: 0 }],
      ['workbenchUpdateSettings', { maxAccountTokens: -1 }],
      ['workbenchUpdateSettings', { contextV4: 'true' }],
      ['workbenchDiagnose', { runGc: true }],
      ['workbenchImportPreview', { sourceRef: '/etc/passwd' }],
      ['workbenchAccess', { action: 'im' }],
      ['workbenchDelivery', { action: 'preview', groupId: 'g1', turnId: 't1', directTurnId: 'd:1' }],
      ['workbenchUpdate', { action: 'checkUpdate', remoteUrl: 'https://evil.example' }],
      ['directSnapshot', { directTurnId: 'd:1', nested: { a: { b: { c: { d: { e: { f: { g: { h: { i: 1 } } } } } } } } } }],
      ['directSnapshot', { directTurnId: 'd:1', intentId: 'a' }, 'b'],
    ];
    for (const [op, body, intentArg] of invalidCollab) {
      const res = validateCollabRequest(op, body, intentArg);
      expect(res.ok, `Expected collab ${op} ${JSON.stringify(body)} to be rejected`).toBe(false);
    }
  });

  it('normalizes both wrapped API-26 data envelopes and flat Rust responses', () => {
    expect(normalizeReviewResponse({ ok: true, requestId: 'q1', data: { items: [1] } })).toEqual({
      ok: true,
      requestId: 'q1',
      data: { items: [1] },
    });
    expect(normalizeReviewResponse({ ok: true, requestId: 'q2', revision: '5', group: { id: 'g1' } })).toEqual({
      ok: true,
      requestId: 'q2',
      data: { revision: '5', group: { id: 'g1' } },
    });
    expect(
      normalizeReviewResponse({ ok: false, requestId: 'q3', code: 'STALE', error: 'changed', fields: { revision: 'stale' } })
    ).toEqual({
      ok: false,
      requestId: 'q3',
      code: 'STALE',
      error: 'changed',
      fields: { revision: 'stale' },
    });
  });
});

describe('swarmBridge trusted IPC, UDS v2 review channel, and keyed terminal lifecycle', () => {
  let rootDir = '';
  let appDir = '';
  let userDataDir = '';
  let htmlPath = '';
  let workspaceDir = '';
  let stateJsonPath = '';
  let recordLogPath = '';
  let termPidLogPath = '';
  let origPath = '';
  const sessionId = randomUUID();
  const projectId = 'proj-1';

  beforeEach(() => {
    resetElectronMock();
    origPath = process.env.PATH || '';
    rootDir = fs.mkdtempSync('/tmp/sb-ipc-');
    appDir = path.join(rootDir, 'app');
    userDataDir = path.join(rootDir, 'ud');
    workspaceDir = path.join(rootDir, 'ws');
    const swarmRes = path.join(appDir, 'resources', 'swarm');
    const binDir = path.join(rootDir, 'bin');
    fs.mkdirSync(swarmRes, { recursive: true });
    fs.mkdirSync(userDataDir, { recursive: true, mode: 0o700 });
    fs.mkdirSync(workspaceDir, { recursive: true });
    fs.mkdirSync(binDir, { recursive: true });

    // Deterministic fake CLI binary in PATH so installed() detects 'pi'.
    fs.writeFileSync(path.join(binDir, 'pi'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
    process.env.PATH = `${binDir}${path.delimiter}${origPath}`;

    htmlPath = path.join(rootDir, 'index.html');
    fs.writeFileSync(htmlPath, '<!doctype html>');

    const realWs = fs.realpathSync(workspaceDir);
    const wsStat = fs.lstatSync(realWs, { bigint: true });
    const identity = `${wsStat.dev}:${wsStat.ino}`;

    stateJsonPath = path.join(rootDir, 'state.json');
    recordLogPath = path.join(rootDir, 'uds-records.jsonl');
    termPidLogPath = path.join(rootDir, 'term-pids.log');
    fs.writeFileSync(recordLogPath, '');
    fs.writeFileSync(termPidLogPath, '');
    fs.writeFileSync(
      stateJsonPath,
      JSON.stringify({
        __snapshotDelayMs: 0,
        state: {
          bots: [],
          groups: [],
          projects: [{ id: projectId, name: 'Demo', path: realWs, identity, pinned: false, removed: false }],
          sessions: [
            {
              id: sessionId,
              title: 'Solo Pi',
              kind: 'solo',
              targetId: 'pi',
              workspace: realWs,
              workspaceIdentity: identity,
              projectId,
              status: 'idle',
              messages: [],
            },
          ],
        },
      })
    );

    writeFakeDaemonScript(path.join(swarmRes, 'swarmbot'), stateJsonPath, recordLogPath);
    writeFakeTerminalScript(path.join(swarmRes, 'swarm-terminal'), termPidLogPath);
    mockElectron.setPaths(appDir, userDataDir);
  });

  afterEach(async () => {
    await stopSwarmDaemon();
    process.env.PATH = origPath;
    if (rootDir) fs.rmSync(rootDir, { recursive: true, force: true });
  });

  it('enforces trusted main-frame file URL and routes review ops & stopTurn over real UDS v2 sockets', async () => {
    const win = makeWindow(htmlPath);
    bindSwarm(win as never, htmlPath);
    const review = ipcHandlers.get('swarm:review')!;
    expect(review).toBeTypeOf('function');

    // Untrusted callers must all fail with DENIED without launching daemon.
    const subframeRes = await review(
      makeEvent(win, { senderFrame: { url: win.webContents.url } }),
      'listFiles',
      { groupId: 'g1', parent: '' }
    );
    expect(subframeRes).toEqual({ ok: false, code: 'DENIED', error: '当前来源不可用' });

    const httpsWin = makeWindow(htmlPath);
    httpsWin.webContents.mainFrame.url = 'https://evil.example/index.html';
    const httpsRes = await review(makeEvent(win, { senderFrame: httpsWin.webContents.mainFrame }), 'listFiles', {
      groupId: 'g1',
      parent: '',
    });
    expect(httpsRes).toEqual({ ok: false, code: 'DENIED', error: '当前来源不可用' });

    const queryFrame = { url: `${pathToFileURL(htmlPath).href}?x=1#/workbench` };
    win.webContents.mainFrame = queryFrame;
    const queryRes = await review(makeEvent(win), 'listFiles', { groupId: 'g1', parent: '' });
    expect(queryRes).toEqual({ ok: false, code: 'DENIED', error: '当前来源不可用' });

    // Restore valid packaged file:// mainFrame URL.
    win.webContents.mainFrame = { url: win.webContents.url };

    // Valid runtime.sock review call + intentId lifted out of body.
    const patchConfirm = (await review(
      makeEvent(win),
      'workspacePatch',
      {
        action: 'confirm',
        groupId: 'g1',
        turnId: 't1',
        runId: 'r1',
        patchId: 'p1',
        sha256: VALID_SHA,
        reviewId: 'rv-1',
        applySeq: '1',
        confirm: true,
        intentId: 'intent-confirm-1',
      }
    )) as { ok: true; data: Record<string, unknown> };
    expect(patchConfirm.ok).toBe(true);
    expect(patchConfirm.data).toMatchObject({
      echoOp: 'WorkspacePatch',
      echoRole: 'runtime',
      echoIntentId: 'intent-confirm-1',
    });
    expect('intentId' in (patchConfirm.data.echoBody as Record<string, unknown>)).toBe(false);

    // Flat ReadSnapshot response is normalized into data.
    const snapRes = (await review(makeEvent(win), 'readSnapshot', { groupId: 'g1' })) as {
      ok: true;
      data: Record<string, unknown>;
    };
    expect(snapRes.ok).toBe(true);
    expect(snapRes.data).toMatchObject({ revision: '7', group: { id: 'g1', name: 'TestGroup' } });

    // stopTurn routes to stop.sock (role === 'stop').
    const stopRes = (await review(makeEvent(win), 'stopTurn', { groupId: 'g1', turnId: 't1' }, 'intent-stop-1')) as {
      ok: true;
      data: Record<string, unknown>;
    };
    expect(stopRes.ok).toBe(true);
    expect(stopRes.data).toMatchObject({
      echoOp: 'StopTurn',
      echoRole: 'stop',
      echoIntentId: 'intent-stop-1',
    });

    // Oversized request (>64 KiB) fails before hitting daemon.
    const bigTask = 'x'.repeat(70 * 1024);
    const tooLarge = await review(makeEvent(win), 'listFiles', { groupId: 'g1', cursor: 'c1', extra: bigTask });
    expect(tooLarge).toMatchObject({ ok: false, code: 'TOO_LARGE' });

    // Oversized response frame (>512 KiB) maps to RESPONSE_TOO_LARGE.
    const respTooLarge = await review(makeEvent(win), 'listFiles', { groupId: 'g1', cursor: '__OVERSIZE__' });
    expect(respTooLarge).toMatchObject({ ok: false, code: 'RESPONSE_TOO_LARGE' });

    // Disconnect during read-only op returns UNAVAILABLE; during mutating op returns OUTCOME_UNKNOWN.
    const readDrop = await review(makeEvent(win), 'listFiles', { groupId: 'g1', cursor: '__DROP__' });
    expect(readDrop).toMatchObject({ ok: false, code: 'UNAVAILABLE' });

    const writeDrop = await review(makeEvent(win), 'workspacePatch', {
      action: 'discard',
      groupId: 'g1',
      turnId: 't1',
      runId: 'r1',
      reviewId: '__DROP__',
      rejectBatch: true,
    });
    expect(writeDrop).toMatchObject({ ok: false, code: 'OUTCOME_UNKNOWN' });

    // Navigation mid-flight invalidates navigationEpoch and returns CANCELLED.
    const pendingNav = review(makeEvent(win), 'listFiles', { groupId: 'g1', cursor: '__DELAY__' });
    await new Promise((r) => setTimeout(r, 40));
    win.webContents.emit('did-start-navigation', {}, win.webContents.url, false, true);
    expect(await pendingNav).toMatchObject({ ok: false, code: 'CANCELLED' });

    // Destroyed window is rejected.
    win.destroyed = true;
    const destroyedRes = await review(makeEvent(win), 'listFiles', { groupId: 'g1', parent: '' });
    expect(destroyedRes).toEqual({ ok: false, code: 'DENIED', error: '当前来源不可用' });
  });

  it('supports keyed multi-tab terminal instances, blocks conflicting ops, and cleans up on end/navigation/shutdown', async () => {
    const win = makeWindow(htmlPath);
    bindSwarm(win as never, htmlPath);
    const open = ipcHandlers.get('swarm:open')!;
    const input = ipcHandlers.get('swarm:input')!;
    const request = ipcHandlers.get('swarm:request')!;
    const ttyListeners = ipcListeners.get('swarm:tty')!;
    expect(ttyListeners).toHaveLength(1);
    const sendTty = (id: string, key: string, body: Record<string, unknown>) =>
      ttyListeners[0](makeEvent(win), id, key, body);

    // Invalid tabId rejected.
    await expect(open(makeEvent(win), sessionId, 80, 24, '../bad')).rejects.toThrow('无效的终端标签标识');

    // Open two distinct keyed tabs for the same solo session.
    const keyA = (await open(makeEvent(win), sessionId, 80, 24, 'tab-a')) as string;
    const keyB = (await open(makeEvent(win), sessionId, 100, 30, 'tab-b')) as string;
    expect(keyA).not.toBe(keyB);

    // Duplicate open on the same tabId is rejected.
    await expect(open(makeEvent(win), sessionId, 80, 24, 'tab-a')).rejects.toThrow('该会话已有终端');

    const outputsFor = (key: string) =>
      win.webContents.sent
        .filter((e) => e.channel === 'swarm:output' && e.args[1] === key && e.args[2] !== null)
        .map((e) => Buffer.from(e.args[2] as Buffer).toString('utf8'))
        .join('');

    await waitFor(() => outputsFor(keyA).includes('STARTED:') && outputsFor(keyB).includes('STARTED:'));

    // Independent input & resize routing by (id, key).
    await input(makeEvent(win), sessionId, keyA, 'ping-A');
    await input(makeEvent(win), sessionId, keyB, 'ping-B');
    sendTty(sessionId, keyA, { cols: 120, rows: 40 });
    await waitFor(
      () =>
        outputsFor(keyA).includes('INPUT:') &&
        outputsFor(keyA).includes('ping-A') &&
        outputsFor(keyA).includes('RESIZE:') &&
        outputsFor(keyB).includes('ping-B')
    );
    expect(outputsFor(keyA)).not.toContain('ping-B');
    expect(outputsFor(keyB)).not.toContain('ping-A');
    expect(outputsFor(keyB)).not.toContain('RESIZE:');

    // Wrong session/key pairing rejected.
    expect(() => input(makeEvent(win), randomUUID(), keyA, 'nope')).toThrow('终端已关闭或输入过长');

    // Conflicting workbench ops are blocked while any keyed terminal is alive.
    expect(await request(makeEvent(win), 'send', { id: sessionId, text: 'hi' })).toEqual({
      ok: false,
      error: '请先退出原生工具',
    });
    expect(await request(makeEvent(win), 'removeProject', { id: projectId })).toEqual({
      ok: false,
      error: '请先结束项目内的终端或原生工具',
    });

    const pidA = Number(outputsFor(keyA).match(/STARTED:(\d+):/)?.[1]);
    const pidB = Number(outputsFor(keyB).match(/STARTED:(\d+):/)?.[1]);
    expect(pidA).toBeGreaterThan(0);
    expect(pidB).toBeGreaterThan(0);
    expect(pidA).not.toBe(pidB);

    // Closing keyA terminates ONLY terminal A; terminal B stays alive and usable.
    sendTty(sessionId, keyA, { close: true });
    await waitFor(() => !isPidAlive(pidA));
    expect(isPidAlive(pidB)).toBe(true);
    expect(() => input(makeEvent(win), sessionId, keyA, 'after-close')).toThrow('终端已关闭或输入过长');
    await input(makeEvent(win), sessionId, keyB, 'still-alive');
    await waitFor(() => outputsFor(keyB).includes('still-alive'));

    // Arm terminal B to ignore SIGTERM so stopSwarmDaemon must escalate to SIGKILL.
    await input(makeEvent(win), sessionId, keyB, '__IGNORE_SIGTERM__');
    await waitFor(() => outputsFor(keyB).includes('ARMED:'));

    await stopSwarmDaemon();
    await waitFor(() => !isPidAlive(pidB), 3_000);
  });

  it('opens in-app shell PTY via swarm:open shell-* tab without locking session send and disables external openShell', async () => {
    const win = makeWindow(htmlPath);
    bindSwarm(win as never, htmlPath);
    const open = ipcHandlers.get('swarm:open')!;
    const openShell = ipcHandlers.get('swarm:openShell')!;
    const input = ipcHandlers.get('swarm:input')!;
    const request = ipcHandlers.get('swarm:request')!;
    const ttyListeners = ipcListeners.get('swarm:tty')!;
    const sendTty = (id: string, key: string, body: Record<string, unknown>) =>
      ttyListeners[0](makeEvent(win), id, key, body);

    // Legacy external Terminal.app launcher is disabled; unsupported shell-* prefix is rejected.
    const legacyRes = await openShell(makeEvent(win), projectId, 'zsh');
    expect(legacyRes).toEqual({ ok: false, error: '已改为在应用当前对话内打开终端' });
    await expect(open(makeEvent(win), sessionId, 80, 24, 'shell-fish-1')).rejects.toThrow('不支持的终端 Shell 类型');

    // Open in-app shell attached to an existing session.
    const shellKey = (await open(makeEvent(win), sessionId, 80, 24, 'shell-zsh-1')) as string;
    const outputsFor = (key: string) =>
      win.webContents.sent
        .filter((e) => e.channel === 'swarm:output' && e.args[1] === key && e.args[2] !== null)
        .map((e) => Buffer.from(e.args[2] as Buffer).toString('utf8'))
        .join('');

    await waitFor(() => outputsFor(shellKey).includes('STARTED:'));
    expect(outputsFor(shellKey)).toMatch(/^STARTED:\d+:zsh:80x24\n/);

    // Input/resize still route cleanly to the in-app shell PTY.
    await input(makeEvent(win), sessionId, shellKey, 'pwd');
    sendTty(sessionId, shellKey, { cols: 100, rows: 30 });
    await waitFor(() => outputsFor(shellKey).includes('pwd') && outputsFor(shellKey).includes('RESIZE:'));

    // Shell tab does NOT lock chat send on the same session, but DOES protect removeProject.
    const sendRes = await request(makeEvent(win), 'send', { id: sessionId, text: 'hello' });
    expect(sendRes).not.toEqual({ ok: false, error: '请先退出原生工具' });
    expect(await request(makeEvent(win), 'removeProject', { id: projectId })).toEqual({
      ok: false,
      error: '请先结束项目内的终端或原生工具',
    });

    const pid = Number(outputsFor(shellKey).match(/STARTED:(\d+):/)?.[1]);
    expect(pid).toBeGreaterThan(0);
    sendTty(sessionId, shellKey, { close: true });
    await waitFor(() => !isPidAlive(pid));
  });

  it('cancels in-flight swarm:open on navigation without spawning orphan terminals and cleans up on render-process-gone', async () => {
    const win = makeWindow(htmlPath);
    bindSwarm(win as never, htmlPath);
    const open = ipcHandlers.get('swarm:open')!;

    // Slow down WorkbenchSnapshot so navigation fires while swarm:open is in-flight.
    const cfg = JSON.parse(fs.readFileSync(stateJsonPath, 'utf8'));
    cfg.__snapshotDelayMs = 200;
    fs.writeFileSync(stateJsonPath, JSON.stringify(cfg));

    const openingPromise = open(makeEvent(win), sessionId, 80, 24, 'race-tab');
    await new Promise((r) => setTimeout(r, 40));
    win.webContents.emit('did-start-navigation', {}, win.webContents.url, false, true);
    await expect(openingPromise).rejects.toThrow('该会话的原生工具已启动或窗口已切换');
    expect(fs.readFileSync(termPidLogPath, 'utf8').trim()).toBe('');

    // Now restore fast snapshot, open legacy 3-arg terminal, and verify render-process-gone cleans it up.
    cfg.__snapshotDelayMs = 0;
    fs.writeFileSync(stateJsonPath, JSON.stringify(cfg));
    const key = (await open(makeEvent(win), sessionId, 80, 24)) as string;
    await waitFor(() => fs.readFileSync(termPidLogPath, 'utf8').trim().length > 0);
    const pid = Number(fs.readFileSync(termPidLogPath, 'utf8').trim());
    expect(isPidAlive(pid)).toBe(true);

    const sentBeforeCrash = win.webContents.sent.length;
    win.webContents.emit('render-process-gone', {}, { reason: 'crashed' });
    await waitFor(() => !isPidAlive(pid));
    // Stale close event from previous navigationEpoch must not leak to the new page.
    const postCrashOutput = win.webContents.sent
      .slice(sentBeforeCrash)
      .filter((e) => e.channel === 'swarm:output' && e.args[1] === key);
    expect(postCrashOutput).toHaveLength(0);

    // Re-opening after close and cleaning up on window 'closed' / bindSwarm rebind leaves no leaked listeners or PIDs.
    const key2 = (await open(makeEvent(win), sessionId, 80, 24, 'tab-close')) as string;
    const outputs2 = () =>
      win.webContents.sent
        .filter((e) => e.channel === 'swarm:output' && e.args[1] === key2 && e.args[2] !== null)
        .map((e) => Buffer.from(e.args[2] as Buffer).toString('utf8'))
        .join('');
    await waitFor(() => outputs2().includes('STARTED:'));
    const pid2 = Number(outputs2().match(/STARTED:(\d+):/)?.[1]);
    expect(isPidAlive(pid2)).toBe(true);

    const win2 = makeWindow(htmlPath);
    bindSwarm(win2 as never, htmlPath);
    await waitFor(() => !isPidAlive(pid2));
    expect(win.webContents.listenerCount('did-start-navigation')).toBe(0);
    expect(win.webContents.listenerCount('render-process-gone')).toBe(0);
    expect(win.listenerCount('closed')).toBe(0);
  });

  it('exposes guarded swarm:commands (isolated env) and swarm:collab (stop.sock routing, single-use grants, navigationEpoch)', async () => {
    const workerScriptPath = path.join(appDir, 'resources', 'swarm', 'worker.mjs');
    fs.writeFileSync(
      workerScriptPath,
      `
const payload = {
  argv: process.argv.slice(2),
  hasSecretEnv: Boolean(process.env.OPENAI_API_KEY || process.env.AIONUI_SECRET || process.env.NODE_OPTIONS),
  hasSwarmDataDir: Boolean(process.env.SWARM_DATA_DIR),
};
process.stdout.write(JSON.stringify({
  ok: true,
  commands: {
    agent: process.argv[3],
    supported: true,
    commands: [{ name: 'new', description: JSON.stringify(payload), source: 'native', kind: 'execute' }],
  },
}) + '\\n');
`,
      { mode: 0o644 }
    );

    const prevApiKey = process.env.OPENAI_API_KEY;
    const prevAion = process.env.AIONUI_SECRET;
    process.env.OPENAI_API_KEY = 'sk-host-secret-must-not-leak';
    process.env.AIONUI_SECRET = 'host-secret';

    const win = makeWindow(htmlPath);
    bindSwarm(win as never, htmlPath);
    const commands = ipcHandlers.get('swarm:commands')!;
    const collab = ipcHandlers.get('swarm:collab')!;
    const choose = ipcHandlers.get('swarm:choose')!;

    try {
      // Untrusted subframe rejected
      await expect(
        commands(makeEvent(win, { senderFrame: { url: win.webContents.url } }), 'pi')
      ).rejects.toThrow('仅限主窗口');
      expect(
        await collab(makeEvent(win, { senderFrame: { url: win.webContents.url } }), 'listBots', {})
      ).toEqual({ ok: false, code: 'DENIED', error: '当前来源不可用' });

      // Forbidden/symlink/relative cwd rejected
      await expect(commands(makeEvent(win), 'pi', 'relative/path')).rejects.toThrow('无效工作目录');
      const linkDir = path.join(rootDir, 'ws-link');
      fs.symlinkSync(workspaceDir, linkDir);
      await expect(commands(makeEvent(win), 'pi', linkDir)).rejects.toThrow('非符号链接目录');

      // Valid commands call runs worker.mjs --commands pi <cwd> in isolated env
      const catalog = (await commands(makeEvent(win), 'pi', workspaceDir)) as {
        agent: string;
        supported: boolean;
        commands: Array<{ name: string; description: string }>;
      };
      expect(catalog.agent).toBe('pi');
      expect(catalog.supported).toBe(true);
      const parsed = JSON.parse(catalog.commands[0].description) as {
        argv: string[];
        hasSecretEnv: boolean;
        hasSwarmDataDir: boolean;
      };
      expect(parsed.argv).toEqual(['--commands', 'pi', path.resolve(workspaceDir)]);
      expect(parsed.hasSecretEnv).toBe(false);
      expect(parsed.hasSwarmDataDir).toBe(true);

      // Single-use directory grant consumed once for enterCollaboration
      mockElectron.dialog.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [workspaceDir] });
      const chosen = (await choose(makeEvent(win))) as { ref: string; label: string };
      expect(chosen.ref).toBeTruthy();

      const entered = (await collab(makeEvent(win), 'enterCollaboration', {
        active: true,
        mode: 'delegate',
        hostRef: 'conv-1',
        directory: chosen.ref,
      })) as { ok: true; data: Record<string, unknown> };
      expect(entered.ok).toBe(true);
      expect(entered.data).toMatchObject({
        echoOp: 'EnterCollaboration',
        echoRole: 'runtime',
      });
      expect((entered.data.echoBody as Record<string, unknown>).workspace).toBe(fs.realpathSync(workspaceDir));
      expect('directory' in (entered.data.echoBody as Record<string, unknown>)).toBe(false);

      // Reusing same grant ref is rejected (single-use)
      const reused = await collab(makeEvent(win), 'directSubmit', {
        botId: 'coder',
        task: 'reuse',
        directory: chosen.ref,
      });
      expect(reused).toMatchObject({ ok: false, code: 'POLICY_REVOKED' });

      // Stop ops route strictly through stop.sock
      const stopDirect = (await collab(makeEvent(win), 'stopDirect', { directTurnId: 'd:1' }, 'int-stop-d')) as {
        ok: true;
        data: Record<string, unknown>;
      };
      expect(stopDirect.ok).toBe(true);
      expect(stopDirect.data).toMatchObject({
        echoOp: 'StopDirect',
        echoRole: 'stop',
        echoIntentId: 'int-stop-d',
      });

      const stopSel = (await collab(makeEvent(win), 'stopSelection', { kind: 'all' })) as {
        ok: true;
        data: Record<string, unknown>;
      };
      expect(stopSel.data).toMatchObject({ echoOp: 'StopSelection', echoRole: 'stop' });

      const cancelRun = (await collab(makeEvent(win), 'cancelBotRun', { runId: 'r1' })) as {
        ok: true;
        data: Record<string, unknown>;
      };
      expect(cancelRun.data).toMatchObject({ echoOp: 'CancelBotRun', echoRole: 'stop' });

      // Navigation mid-flight cancels collab response
      const delayed = collab(makeEvent(win), 'directHistory', { hostRef: 'conv-1', before: '__DELAY__' });
      await new Promise((r) => setTimeout(r, 40));
      win.webContents.emit('did-start-navigation', {}, win.webContents.url, false, true);
      expect(await delayed).toMatchObject({ ok: false, code: 'CANCELLED' });
    } finally {
      if (prevApiKey === undefined) delete process.env.OPENAI_API_KEY;
      else process.env.OPENAI_API_KEY = prevApiKey;
      if (prevAion === undefined) delete process.env.AIONUI_SECRET;
      else process.env.AIONUI_SECRET = prevAion;
    }
  });
});

describe('preload/main.ts window.swarm exposure gate', () => {
  afterEach(() => {
    vi.resetModules();
    vi.doUnmock('electron');
    vi.doUnmock('@sentry/electron/preload');
    delete (globalThis as Record<string, unknown>).location;
    delete (globalThis as Record<string, unknown>).window;
    delete (process as unknown as Record<string, unknown>).isMainFrame;
  });

  async function loadPreload(isMainFrame: boolean, protocol: string) {
    vi.resetModules();
    const exposed = new Map<string, unknown>();
    const invoke = vi.fn(async () => ({ ok: true }));
    const send = vi.fn();
    const sendSync = vi.fn(() => 0);
    const on = vi.fn();
    const off = vi.fn();

    vi.doMock('@sentry/electron/preload', () => ({}));
    vi.doMock('electron', () => ({
      contextBridge: {
        exposeInMainWorld: (name: string, api: unknown) => exposed.set(name, api),
      },
      ipcRenderer: { invoke, send, sendSync, on, off },
      webUtils: { getPathForFile: vi.fn() },
    }));

    (process as unknown as Record<string, unknown>).isMainFrame = isMainFrame;
    (globalThis as Record<string, unknown>).location = { protocol };
    (globalThis as Record<string, unknown>).window = { dispatchEvent: vi.fn() };

    await import('../../../packages/desktop/src/preload/main');
    return { exposed, invoke, send };
  }

  it('exposes window.swarm.review, commands, collab, and keyed nativeOpen only for file: main frame', async () => {
    const { exposed, invoke } = await loadPreload(true, 'file:');
    const swarm = exposed.get('swarm') as Record<string, (...args: unknown[]) => unknown>;
    expect(swarm).toBeDefined();
    expect(typeof swarm.review).toBe('function');
    expect(typeof swarm.commands).toBe('function');
    expect(typeof swarm.collab).toBe('function');
    expect(typeof swarm.nativeOpen).toBe('function');

    await swarm.review('listFiles', { groupId: 'g1', parent: '' });
    expect(invoke).toHaveBeenCalledWith('swarm:review', 'listFiles', { groupId: 'g1', parent: '' });

    await swarm.review('stopTurn', { groupId: 'g1', turnId: 't1' }, 'intent-1');
    expect(invoke).toHaveBeenCalledWith('swarm:review', 'stopTurn', { groupId: 'g1', turnId: 't1' }, 'intent-1');

    await swarm.commands('pi');
    expect(invoke).toHaveBeenCalledWith('swarm:commands', 'pi');

    await swarm.commands('pi', '/tmp/ws');
    expect(invoke).toHaveBeenCalledWith('swarm:commands', 'pi', '/tmp/ws');

    await swarm.collab('directSnapshot', { directTurnId: 'd:1' });
    expect(invoke).toHaveBeenCalledWith('swarm:collab', 'directSnapshot', { directTurnId: 'd:1' });

    await swarm.collab('stopDirect', { directTurnId: 'd:1' }, 'intent-2');
    expect(invoke).toHaveBeenCalledWith('swarm:collab', 'stopDirect', { directTurnId: 'd:1' }, 'intent-2');

    await swarm.nativeOpen('sid-1', 80, 24);
    expect(invoke).toHaveBeenCalledWith('swarm:open', 'sid-1', 80, 24);

    await swarm.nativeOpen('sid-1', 80, 24, 'tab-2');
    expect(invoke).toHaveBeenCalledWith('swarm:open', 'sid-1', 80, 24, 'tab-2');
  });

  it('refuses to expose window.swarm on subframes or non-file protocols', async () => {
    const sub = await loadPreload(false, 'file:');
    expect(sub.exposed.has('swarm')).toBe(false);

    const remote = await loadPreload(true, 'https:');
    expect(remote.exposed.has('swarm')).toBe(false);
  });
});
