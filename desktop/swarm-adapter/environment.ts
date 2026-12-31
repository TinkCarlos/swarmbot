import { isAbsolute, delimiter, join, resolve } from 'node:path';
import { homedir } from 'node:os';
import type { adapters } from './policy.ts';

// Only the selected tool can receive its own configuration.
export function isolate(agent: keyof typeof adapters) {
  const config = {
    pi: ['PI_CODING_AGENT_DIR', 'PI_CODING_AGENT_SESSION_DIR'],
    codex: ['CODEX_HOME'],
    claude: ['CLAUDE_CONFIG_DIR'],
    cursor: ['CURSOR_CONFIG_DIR'],
    opencode: ['OPENCODE_DB'],
    antigravity: [],
    dsh: ['DSH_HOME', 'DEEPSEEK_API_KEY', 'SWARM_DSH_CREDENTIALS'],
    acp: [],
  };
  const keep = new Set([
    'HOME',
    'USER',
    'LOGNAME',
    'LANG',
    'LC_ALL',
    'LC_CTYPE',
    'TZ',
    'TMPDIR',
    'PATH',
    'XDG_CONFIG_HOME',
    'XDG_DATA_HOME',
    'XDG_CACHE_HOME',
    'XDG_STATE_HOME',
    'SystemRoot',
    'USERPROFILE',
    'LOCALAPPDATA',
    'APPDATA',
    'TEMP',
    'TMP',
    'SWARM_DATA_DIR',
    ...config[agent],
  ]);
  for (const key of Object.keys(process.env)) {
    if (!keep.has(key)) delete process.env[key];
  }
  const dirs = (process.env.PATH ?? '')
    .split(delimiter)
    .filter((dir) => isAbsolute(dir) && resolve(dir) !== process.cwd());
  if (process.platform !== 'win32') {
    const opencodeBin = join(homedir(), '.opencode/bin');
    const localBin = join(homedir(), '.local/bin');
    const localIdx = dirs.indexOf(localBin);
    const opencodeIdx = dirs.indexOf(opencodeBin);
    if (localIdx !== -1 && (opencodeIdx === -1 || opencodeIdx > localIdx)) {
      dirs.splice(localIdx, 0, opencodeBin);
    }
    dirs.push(
      opencodeBin,
      localBin,
      join(homedir(), '.local/share/fnm/aliases/default/bin'),
      join(homedir(), '.volta/bin'),
      join(homedir(), '.npm-global/bin'),
      join(homedir(), '.bun/bin'),
      join(homedir(), '.cargo/bin'),
      '/Applications/OpenCode.app/Contents/Resources',
      '/opt/homebrew/bin',
      '/usr/local/bin',
      '/usr/bin',
      '/bin',
    );
  }
  process.env.PATH = [...new Set(dirs)].join(delimiter);
}

