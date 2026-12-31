import { afterEach, describe, expect, it } from 'vitest';
import { spawn, spawnSync } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import {
  callUdsV2,
  constantTimeEqualHex,
  encodeFrame,
  handshakeMac,
} from '../../../packages/desktop/src/process/bridge/swarmUdsClient';
import {
  readPiAuthProviders,
  removePiAuthProvider,
  savePiApiKey,
} from '../../../packages/desktop/src/process/bridge/swarmAgentAuth';
import { discoverCommands } from '../../../swarm-adapter/commands';

const REPO_ROOT = path.resolve(__dirname, '../../../..');
const SWARMBOT_BIN = path.join(REPO_ROOT, 'target/release/swarmbot');
const BRIDGE_SRC = path.join(REPO_ROOT, 'desktop/packages/desktop/src/process/bridge/swarmBridge.ts');
const PRELOAD_SRC = path.join(REPO_ROOT, 'desktop/packages/desktop/src/preload/main.ts');

const tempDirs: string[] = [];

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe('swarmUdsClient and single Rust convergence', () => {
  it('encodes frames and verifies HMAC-SHA256 handshakes consistently', () => {
    const payload = Buffer.from(JSON.stringify({ hello: 'world' }), 'utf8');
    const framed = encodeFrame(payload);
    expect(framed.readUInt32BE(0)).toBe(payload.length);
    expect(framed.subarray(4).equals(payload)).toBe(true);

    const secret = Buffer.alloc(32, 0x2a);
    const macA = handshakeMac(secret, 'S', 'c1', 's1', 'boot1', 2, 'runtime');
    const macB = handshakeMac(secret, 'S', 'c1', 's1', 'boot1', 2, 'runtime');
    const macOther = handshakeMac(secret, 'C', 'c1', 's1', 'boot1', 2, 'runtime');
    expect(constantTimeEqualHex(macA, macB)).toBe(true);
    expect(constantTimeEqualHex(macA, macOther)).toBe(false);
  });

  it('removes all legacy swarm-workbench spawn references, keeps importHistory out of renderer OPS, and exposes guarded review/keyed-terminal contracts', () => {
    const source = fs.readFileSync(BRIDGE_SRC, 'utf8');
    const preload = fs.readFileSync(PRELOAD_SRC, 'utf8');
    expect(source).not.toContain('swarm-workbench');
    expect(source).toContain('--v2-handshake-fd');
    expect(source).toContain('--parent-pid');
    expect(source).toContain('WRITER_LOCK_HELD');
    expect(source).toContain('stop.sock');
    const opMapBlock = source.match(/const OP_MAP[\s\S]*?const OPS =/)?.[0] ?? '';
    expect(opMapBlock).not.toContain('importHistory');
    expect(source).toContain('INTERNAL_OPS');
    expect(source).toContain('REVIEW_OP_MAP');
    expect(source).toContain('COLLAB_OP_MAP');
    expect(source).toContain('searchHistory');
    expect(source).toContain('locateHit');
    expect(source).toContain('readHitBlock');
    expect(source).toContain("'swarm:review'");
    expect(source).toContain("'swarm:collab'");
    expect(source).toContain("'swarm:commands'");
    expect(source).toContain("'swarm:health'");
    expect(source).toContain("'swarm:agentAuth'");
    expect(source).toContain("'swarm:agentInfo'");
    expect(source).toContain("'probes'");
    expect(source).toContain('navigationEpoch');
    expect(preload).toContain("process.isMainFrame && location.protocol === 'file:'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:review'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:collab'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:commands'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:health'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:agentAuth'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:agentInfo'");
    expect(preload).toContain("ipcRenderer.invoke('swarm:open'");
  });

  it('handshakes over inherited pipe fd 3 with release swarmbot, blocks wrong secret/stop.sock misuse, and uses swarm.db without workbench.sqlite3', async () => {
    expect(fs.existsSync(SWARMBOT_BIN)).toBe(true);
    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'swarmbot-bridge-v2-'));
    fs.chmodSync(dataDir, 0o700);
    tempDirs.push(dataDir);

    const secret = randomBytes(32);
    const child = spawn(SWARMBOT_BIN, ['daemon', '--data-dir', dataDir, '--v2-handshake-fd', '3'], {
      cwd: dataDir,
      stdio: ['ignore', 'pipe', 'pipe', 'pipe'],
    });
    const secretPipe = child.stdio[3] as NodeJS.WritableStream;
    secretPipe.end(secret);

    try {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('swarmbot daemon startup timed out')), 5_000);
        const lines = createInterface({ input: child.stdout });
        lines.on('line', (line) => {
          if (line.startsWith('DAEMON_READY ')) {
            clearTimeout(timer);
            lines.close();
            resolve();
          }
        });
        child.once('exit', (code) => {
          clearTimeout(timer);
          reject(new Error(`swarmbot exited early with ${code}`));
        });
      });

      const runtimeSock = path.join(dataDir, 'runtime.sock');
      const stopSock = path.join(dataDir, 'stop.sock');
      expect(fs.existsSync(runtimeSock)).toBe(true);
      expect(fs.existsSync(stopSock)).toBe(true);

      // 1. Wrong secret rejected at handshake.
      await expect(
        callUdsV2({
          socketPath: runtimeSock,
          secret: Buffer.alloc(32, 0x01),
          role: 'runtime',
          op: 'WorkbenchSnapshot',
          body: {},
        })
      ).rejects.toThrow(/HMAC|rejected|denied|closed/i);

      // 2. Downgrade v:1 envelope rejected after v2 handshake.
      const downgrade = await new Promise<Record<string, unknown>>((resolve, reject) => {
        const socket = net.createConnection({ path: runtimeSock });
        let buf = Buffer.alloc(0);
        let stage = 0;
        const nonce = randomUUID();
        const readNext = (): Buffer | null => {
          if (buf.length < 4) return null;
          const len = buf.readUInt32BE(0);
          if (buf.length < 4 + len) return null;
          const out = buf.subarray(4, 4 + len);
          buf = buf.subarray(4 + len);
          return out;
        };
        socket.on('error', reject);
        socket.on('data', (chunk) => {
          buf = Buffer.concat([buf, chunk]);
          const frame = readNext();
          if (!frame) return;
          const msg = JSON.parse(frame.toString('utf8')) as Record<string, unknown>;
          if (stage === 0) {
            stage = 1;
            const mac = handshakeMac(
              secret,
              'C',
              nonce,
              String(msg.nonce),
              String(msg.bootId),
              2,
              'runtime'
            );
            socket.write(encodeFrame(Buffer.from(JSON.stringify({ mac }), 'utf8')));
            socket.write(
              encodeFrame(
                Buffer.from(JSON.stringify({ v: 1, requestId: randomUUID(), op: 'Ping', body: {} }), 'utf8')
              )
            );
          } else {
            socket.destroy();
            resolve(msg);
          }
        });
        socket.once('connect', () => {
          socket.write(encodeFrame(Buffer.from(JSON.stringify({ nonce, role: 'runtime' }), 'utf8')));
        });
      });
      expect(downgrade.ok).toBe(false);
      expect(downgrade.code).toBe('UNSUPPORTED_PROTOCOL_VERSION');

      // 3. Valid WorkbenchSnapshot + WorkbenchCreateBot + WorkbenchCreateGroup round-trip.
      const snap1 = await callUdsV2({
        socketPath: runtimeSock,
        secret,
        role: 'runtime',
        op: 'WorkbenchSnapshot',
        body: {},
      });
      expect(snap1.ok).toBe(true);
      expect(fs.existsSync(path.join(dataDir, 'workbench.sqlite3'))).toBe(false);
      expect(fs.existsSync(path.join(dataDir, 'swarm.db'))).toBe(true);

      const botRes = await callUdsV2({
        socketPath: runtimeSock,
        secret,
        role: 'runtime',
        op: 'WorkbenchCreateBot',
        body: {
          bot: {
            id: 'test-coder',
            name: '测试员',
            agent: 'codex',
            enabled: true,
            routingPrompt: '测试路由',
            permissionMode: 'plan',
          },
        },
      });
      expect(botRes.ok).toBe(true);
      expect(botRes.createdId).toBe('test-coder');

      // 4. stop.sock forbids non-stop ops, but accepts StopTurn over v2 stop role.
      const stopMisuse = await callUdsV2({
        socketPath: stopSock,
        secret,
        role: 'stop',
        op: 'WorkbenchSnapshot',
        body: {},
      });
      expect(stopMisuse.ok).toBe(false);
      expect(stopMisuse.code).toBe('FORBIDDEN');

      const stopTurn = await callUdsV2({
        socketPath: stopSock,
        secret,
        role: 'stop',
        op: 'StopTurn',
        body: { groupId: randomUUID(), turnId: randomUUID() },
      });
      expect(stopTurn.ok).toBe(false);
      expect(stopTurn.code).toBe('NOT_FOUND');

      // 5. Existing review ops preserve missing-group errors over runtime.sock.
      const missingSnap = await callUdsV2({
        socketPath: runtimeSock,
        secret,
        role: 'runtime',
        op: 'ReadSnapshot',
        body: { groupId: randomUUID() },
      });
      expect(missingSnap.ok).toBe(false);
      expect(missingSnap.code).toBe('NOT_FOUND');

      const missingHist = await callUdsV2({
        socketPath: runtimeSock,
        secret,
        role: 'runtime',
        op: 'ReadHistory',
        body: { groupId: randomUUID(), limit: 20 },
      });
      expect(missingHist.ok).toBe(false);
      expect(missingHist.code).toBe('NOT_FOUND');

      // 6. Clean Shutdown.
      const shut = await callUdsV2({
        socketPath: runtimeSock,
        secret,
        role: 'runtime',
        op: 'Shutdown',
        body: {},
      });
      expect(shut.ok).toBe(true);
    } finally {
      child.kill('SIGTERM');
    }
  });

  it('reads and reviews a real release daemon APFS patch without writing the project', async () => {
    const root = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'sb-review-'));
    tempDirs.push(root);
    const data = path.join(root, 'data');
    const project = path.join(root, 'project');
    fs.mkdirSync(data, { mode: 0o700 });
    fs.mkdirSync(project);
    expect(spawnSync('/usr/bin/git', ['init', '-q', project]).status).toBe(0);
    const worker = path.join(root, 'worker.sh');
    fs.writeFileSync(worker, `#!/bin/sh\ninput=$(/bin/cat)\ncase "$input" in *'"seatbeltProfile"'*) exit 9;; esac\nprintf 'before\\nafter\\n' > note.txt\nprintf '%s\\n' '{"ok":true,"text":"isolated patch"}'\n`);
    const note = path.join(project, 'note.txt');
    fs.writeFileSync(note, 'before\n');
    const secret = randomBytes(32);
    const child = spawn(
      SWARMBOT_BIN,
      ['daemon', '--data-dir', data, '--v2-handshake-fd', '3', '--node', '/bin/sh', '--worker', worker],
      { cwd: data, stdio: ['ignore', 'pipe', 'pipe', 'pipe'] }
    );
    (child.stdio[3] as NodeJS.WritableStream).end(secret);
    const exited = new Promise<void>((resolve) => child.once('exit', () => resolve()));
    try {
      await new Promise<void>((resolve, reject) => {
        const lines = createInterface({ input: child.stdout });
        const timer = setTimeout(() => reject(new Error('release daemon did not start')), 5_000);
        lines.on('line', (line) => {
          if (line.startsWith('DAEMON_READY ')) {
            clearTimeout(timer);
            lines.close();
            resolve();
          }
        });
        child.once('exit', (code) => {
          clearTimeout(timer);
          reject(new Error(`release daemon exited with ${code}`));
        });
      });
      const call = async (op: string, body: Record<string, unknown>) => {
        const reply = await callUdsV2({ socketPath: path.join(data, 'runtime.sock'), secret, role: 'runtime', op, body, intentId: randomUUID() });
        expect(reply.ok, `${op}: ${JSON.stringify(reply)}`).toBe(true);
        return reply;
      };
      await call('WorkbenchCreateBot', {
        bot: { id: 'writer', name: 'Writer', agent: 'codex', enabled: true, routingPrompt: 'Edit files', permissionMode: 'agent', seatbeltProfile: 'workspace_write' },
      });
      const stat = fs.statSync(project, { bigint: true });
      const p = await call('WorkbenchAddProject', { workspace: project, workspaceIdentity: `${stat.dev}:${stat.ino}` });
      const g = await call('WorkbenchCreateGroup', { group: { name: 'Review', ownerId: 'writer', memberIds: [], projectId: p.createdId } });
      const groupId = g.createdId;
      const files = await call('ListFiles', { groupId, limit: 1 });
      expect(files.entries).toMatchObject([{ relativePath: 'note.txt', kind: 'file' }]);
      expect((await call('GitChanges', { groupId })).entries).toMatchObject([{ path: 'note.txt', section: 'untracked' }]);
      const session = await call('WorkbenchCreateSession', { kind: 'group', targetId: groupId });
      await call('WorkbenchSend', { id: session.createdId, text: 'Append a line', publishMode: 'patch_only', workspacePaths: ['note.txt'] });
      type SessionView = { id: string; status: string; messages: { turnId?: string; runId?: string }[] };
      let receipt: SessionView['messages'][number] | undefined;
      await expect.poll(async () => {
        const snap = await call('WorkbenchSnapshot', {});
        const s = (snap.data as { sessions: SessionView[] }).sessions.find((row) => row.id === session.createdId);
        receipt = s?.messages.at(-1);
        return s?.status;
      }, { timeout: 5_000 }).toBe('done');
      const key = { groupId, turnId: receipt?.turnId, runId: receipt?.runId };
      expect(key.runId).toBeTruthy();
      const changes = await call('Changes', { groupId, turnId: key.turnId, runIds: [key.runId] });
      const [item] = changes.items as { revision: string; availability: string; files: unknown[] }[];
      expect(item).toMatchObject({ availability: 'available', files: [{ counts: { added: 1, removed: 0 } }] });
      const read = await call('ReadChange', { runKey: key, revision: item.revision, mode: 'raw', limit: 1000 });
      expect(read.text).toContain('+after');
      const ticket = await call('WorkspacePatch', { action: 'prepare', ...key, revision: item.revision });
      expect(ticket).toMatchObject({ canApply: true, expiresInMs: 300000 });
      const discarded = await call('WorkspacePatch', { action: 'discard', ...key, reviewId: ticket.reviewId });
      expect(discarded.discarded).toBe(true);
      expect((await call('ReadDiagnostics', { limit: 3 })).records).toHaveLength(3);
      expect(fs.readFileSync(note, 'utf8')).toBe('before\n');
      await call('Shutdown', {});
      await exited;
    } finally {
      child.kill('SIGTERM');
      await exited;
    }
  }, 15_000);

  it('writes Pi auth.json atomically with 0600 mode, never leaks raw keys, rejects symlinks, and discovers CLI commands strictly from real --help', async () => {
    const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), 'swarm-auth-test-'));
    tempDirs.push(tmpHome);
    const piDir = path.join(tmpHome, '.pi', 'agent');
    savePiApiKey('openrouter', 'sk-secret-do-not-leak', tmpHome, {});
    const authFile = path.join(piDir, 'auth.json');
    expect(fs.statSync(authFile).mode & 0o777).toBe(0o600);
    const providers = readPiAuthProviders(tmpHome, {});
    const openrouter = providers.find((p) => p.id === 'openrouter');
    expect(openrouter).toMatchObject({ id: 'openrouter', configured: true, authType: 'api_key' });
    expect(JSON.stringify(providers)).not.toContain('sk-secret-do-not-leak');

    expect(removePiAuthProvider('openrouter', tmpHome, {})).toBe(true);
    expect(readPiAuthProviders(tmpHome, {}).find((p) => p.id === 'openrouter')?.configured).toBe(false);

    // Reject symlinked auth.json
    const outside = path.join(tmpHome, 'outside.json');
    fs.writeFileSync(outside, '{}');
    fs.unlinkSync(authFile);
    fs.symlinkSync(outside, authFile);
    expect(() => savePiApiKey('openai', 'sk-123', tmpHome, {})).toThrow(/符号链接/);

    // Real --help parsing for non-Pi CLIs: surfaces only genuinely present subcommands, never fake commands.
    const claudeCatalog = await discoverCommands('claude', {
      homeDir: tmpHome,
      resolveBinary: () => '/usr/local/bin/claude',
      readCliHelp: (_bin, args) =>
        args[0] === 'auth' ? 'Commands:\n  login  Sign in\n  logout  Sign out\n  status  Show status\n' : 'Options:\n  --model <m>\n',
    });
    expect(claudeCatalog.supported).toBe(true);
    expect(claudeCatalog.commands.map((c) => c.name)).toEqual(['login', 'logout', 'status', 'model']);

    const emptyHelpCatalog = await discoverCommands('codex', {
      homeDir: tmpHome,
      resolveBinary: () => '/usr/local/bin/codex',
      readCliHelp: () => 'Usage: codex\n',
    });
    expect(emptyHelpCatalog.supported).toBe(false);
    expect(emptyHelpCatalog.commands).toEqual([]);
  });

  it('exits daemon and releases writer.lock promptly when --parent-pid dies', async () => {
    expect(fs.existsSync(SWARMBOT_BIN)).toBe(true);
    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'sb-pw-'));
    fs.chmodSync(dataDir, 0o700);
    tempDirs.push(dataDir);

    const dummy = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 30000)'], { stdio: 'ignore' });
    const dummyPid = dummy.pid!;
    const spawnDaemon = (extraArgs: string[] = []) => {
      const secret = randomBytes(32);
      const child = spawn(SWARMBOT_BIN, ['daemon', '--data-dir', dataDir, '--v2-handshake-fd', '3', ...extraArgs], {
        cwd: dataDir,
        stdio: ['ignore', 'pipe', 'pipe', 'pipe'],
      });
      (child.stdio[3] as NodeJS.WritableStream).end(secret);
      const ready = new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('daemon ready timeout')), 5_000);
        const lines = createInterface({ input: child.stdout });
        lines.on('line', (line) => {
          if (line.startsWith('DAEMON_READY ')) {
            clearTimeout(timer);
            lines.close();
            resolve();
          }
        });
        child.once('exit', (code) => {
          clearTimeout(timer);
          lines.close();
          reject(new Error(`daemon exited early: ${code}`));
        });
      });
      const exited = new Promise<number | null>((resolve) => child.once('exit', resolve));
      return { child, secret, ready, exited };
    };

    const first = spawnDaemon(['--parent-pid', String(dummyPid)]);
    let second: ReturnType<typeof spawnDaemon> | undefined;
    try {
      await first.ready;
      dummy.kill('SIGKILL');
      const exitCode = await Promise.race([
        first.exited,
        new Promise<never>((_, reject) => setTimeout(() => reject(new Error('daemon did not exit on parent death')), 3_000)),
      ]);
      expect(exitCode).toBe(0);

      second = spawnDaemon();
      await second.ready;
      await callUdsV2({
        socketPath: path.join(dataDir, 'runtime.sock'),
        secret: second.secret,
        role: 'runtime',
        op: 'Shutdown',
        body: {},
        timeoutMs: 3_000,
      });
      await second.exited;
    } finally {
      try { dummy.kill('SIGKILL'); } catch {}
      try { first.child.kill('SIGTERM'); } catch {}
      try { second?.child.kill('SIGTERM'); } catch {}
    }
  }, 15_000);
});
