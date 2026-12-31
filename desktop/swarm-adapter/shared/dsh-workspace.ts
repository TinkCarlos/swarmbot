import { execFile, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { resolveDataDir } from './plugin-data.ts';
import type { ExecuteRequest } from '../adapters/interface.ts';

// Rust opens the CoW directory before spawning the worker. Never accept a cwd from the model.
function workDirectory() {
  const root = realpathSync(resolveDataDir());
  const work = process.cwd();
  const dir = statSync('.');
  const target = statSync(work);
  if (
    process.platform !== 'darwin' ||
    dir.dev !== target.dev ||
    dir.ino !== target.ino ||
    !/^sandboxes\/[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}\/work$/.test(relative(root, work))
  ) {
    throw new Error('DSH requires an active SwarmBot CoW workspace');
  }
  return work;
}

// Run as a sibling of DSH. Neither its credential service nor its environment is available to commands.
const policy = `(version 1)
(deny default)
(import "dyld-support.sb")
(allow process-fork process-exec sysctl-read)
(allow file-read-metadata)
(allow file-read* (subpath "/System/Library") (subpath "/usr/bin") (subpath "/usr/lib")
  (subpath "/usr/share") (subpath "/bin") (subpath "/opt/homebrew/Cellar")
  (subpath "/opt/homebrew/bin") (subpath "/opt/homebrew/opt") (subpath "/opt/homebrew/lib")
  (subpath "/Library/Developer/CommandLineTools") (subpath "/private/var/db/timezone")
  (literal "/dev/random") (literal "/dev/urandom") (literal "/dev/zero"))
(allow file-read* file-write* (literal "/dev/null") (subpath (param "WORK")) (subpath (param "TEMP")))
(deny file-read-data file-write* (regex #"/([.](git|dsh|ssh|env[^/]*|npmrc|netrc)|[.]?credentials[.]ya?ml)(/|$)"))`;

// Keep commands in the worker group so Rust can reap them even if the worker
// is killed. Any surviving child invalidates the entire turn, including its patch.
function members() {
  const ps = spawnSync('/bin/ps', ['-axo', 'pid=,pgid='], { encoding: 'utf8', timeout: 2000 });
  if (ps.status !== 0) throw new Error('Cannot verify DSH command exit');
  const rows = ps.stdout
    .trim()
    .split('\n')
    .map((row) => row.trim().split(/\s+/).map(Number));
  const group = rows.find(([pid]) => pid === process.pid)?.[1];
  if (!group) throw new Error('Missing worker process group');
  return new Set(rows.filter(([pid, pgid]) => pgid === group && pid !== ps.pid).map(([pid]) => pid));
}

function runWorkspaceCommand(command: string, signal: AbortSignal) {
  const work = workDirectory();
  const temp = realpathSync(mkdtempSync(join(tmpdir(), 'swarm-command-')));
  const args = [
    '-D',
    'WORK=' + work,
    '-D',
    'TEMP=' + temp,
    '-p',
    policy,
    '/bin/bash',
    '--noprofile',
    '--norc',
    '-c',
    command,
  ];
  return new Promise<{ output: string; failed: boolean }>((resolve) => {
    const child = execFile(
      '/usr/bin/sandbox-exec',
      args,
      {
        env: { HOME: temp, TMPDIR: temp, PATH: '/usr/bin:/bin:/opt/homebrew/bin', LANG: 'en_US.UTF-8' },
        timeout: 30000,
        killSignal: 'SIGKILL',
        maxBuffer: 64 * 1024,
        signal,
      },
      (error, stdout, stderr) => {
        const status = error ? String(error.code ?? error.signal ?? 'failed') : '0';
        resolve({ output: ('exit=' + status + '\n' + stdout + stderr).slice(0, 24000), failed: !!error });
      }
    );
    child.stdin?.end();
  }).finally(() => rmSync(temp, { recursive: true, force: true }));
}

export const workspaceTool = 'mcp__swarm__workspace';

// DSH's native file tools also read outside the workspace. Expose just one per-run,
// authenticated MCP tool instead. No model-controlled executable path, cwd or environment.
export async function openWorkspace(signal?: AbortSignal, onTool?: ExecuteRequest['onTool']) {
  workDirectory();
  const auth = 'Bearer ' + randomBytes(32).toString('hex');
  const stop = new AbortController();
  const cancelled = signal ? AbortSignal.any([signal, stop.signal]) : stop.signal;
  let calls = 0;
  let listed = false;
  let busy = false;
  const http = createServer(async (req, res) => {
    if (req.headers.authorization !== auth || req.url !== '/mcp' || req.headers.origin || cancelled.aborted) {
      res.writeHead(403).end();
      return;
    }
    if (req.method !== 'POST') {
      res.writeHead(405).end();
      return;
    }
    const server = new Server({ name: 'swarm', version: '1' }, { capabilities: { tools: {} } });
    server.setRequestHandler(ListToolsRequestSchema, () => {
      listed = true;
      return {
        tools: [
          {
            name: 'workspace',
            description:
              'Run a short offline bash command in the isolated project copy. Read, edit and run tests here. Each call starts at the project root. No network, credentials or Git. Timeout 30 s.',
            inputSchema: {
              type: 'object',
              properties: { command: { type: 'string', maxLength: 16000 } },
              required: ['command'],
              additionalProperties: false,
            },
          },
        ],
      };
    });
    server.setRequestHandler(CallToolRequestSchema, async ({ params }) => {
      const command = params.arguments?.command;
      if (
        params.name !== 'workspace' ||
        typeof command !== 'string' ||
        !command.trim() ||
        command.length > 16000 ||
        command.includes('\0') ||
        busy ||
        cancelled.aborted
      ) {
        throw new Error('Invalid workspace command or inactive workspace');
      }
      busy = true;
      const id = ++calls;
      onTool?.(id, workspaceTool, false);
      let failed = true;
      const deadline = setTimeout(() => stop.abort(), 31000);
      try {
        const before = members();
        const result = await runWorkspaceCommand(command, cancelled);
        if ([...members()].some((pid) => !before.has(pid))) throw new Error('Background task still active');
        failed = result.failed;
        return { isError: result.failed, content: [{ type: 'text', text: result.output }] };
      } catch (error) {
        stop.abort();
        throw error;
      } finally {
        clearTimeout(deadline);
        busy = false;
        onTool?.(id, workspaceTool, true, failed);
      }
    });
    try {
      const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined, enableJsonResponse: true });
      await server.connect(transport);
      await transport.handleRequest(req, res);
    } catch {
      if (!res.headersSent) res.writeHead(500);
      res.end();
    } finally {
      await server.close();
    }
  });
  http.listen(0, '127.0.0.1');
  await once(http, 'listening');
  const address = http.address();
  if (!address || typeof address === 'string') throw new Error('No DSH workspace listener');
  const config = {
    transport: 'streamable-http',
    serverName: 'swarm',
    url: 'http://127.0.0.1:' + address.port + '/mcp',
    headers: { Authorization: auth },
    failOnStartupError: true,
    toolCallTimeoutMs: 35000,
  };
  return {
    config,
    signal: cancelled,
    get ready() {
      return listed && !busy && !cancelled.aborted;
    },
    get listed() {
      return listed;
    },
    patch(dir: string) {
      const file = join(dir, 'workspace.yml');
      writeFileSync(
        file,
        JSON.stringify([
          { id: 'tool-registry-native', config: { allow: [workspaceTool] } },
          { insert: [{ id: 'swarm-workspace', name: '@deepseek-ai/dsh-mcp-client', config }] },
        ]),
        { mode: 0o600, flag: 'wx' }
      );
      return file;
    },
    close() {
      stop.abort();
      http.close();
      http.closeAllConnections();
    },
  };
}
