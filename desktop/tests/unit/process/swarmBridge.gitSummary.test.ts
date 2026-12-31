import { describe, expect, it, vi } from 'vitest';

vi.mock('electron', () => ({
  app: { isPackaged: false, getAppPath: () => '/tmp', getPath: () => '/tmp' },
  dialog: { showOpenDialog: vi.fn() },
  ipcMain: { handle: vi.fn(), removeHandler: vi.fn(), on: vi.fn(), removeAllListeners: vi.fn() },
  shell: { showItemInFolder: vi.fn() },
  utilityProcess: { fork: vi.fn() },
}));

import { parseGitPorcelainSummary } from '../../../packages/desktop/src/process/bridge/swarmBridge';

describe('parseGitPorcelainSummary', () => {
  it('parses branch, upstream, ahead/behind, staged, unstaged, untracked, and skips ignored lines', () => {
    const out = [
      '## master...origin/master [ahead 2, behind 1]',
      'M  src/a.ts',
      ' M src/b.ts',
      'MM src/c.ts',
      '?? new-file.md',
      '?? another.txt',
      '!! ignored.log',
    ].join('\n');

    expect(parseGitPorcelainSummary(out)).toEqual({
      isGitRepo: true,
      branch: 'master',
      upstream: 'origin/master',
      ahead: 2,
      behind: 1,
      staged: 2,
      unstaged: 2,
      untracked: 2,
      totalChanged: 5,
    });
  });

  it('handles initial unborn branch and detached HEAD cleanly', () => {
    expect(parseGitPorcelainSummary('## No commits yet on main\n?? README.md\n')).toEqual({
      isGitRepo: true,
      branch: 'main',
      upstream: undefined,
      ahead: undefined,
      behind: undefined,
      staged: 0,
      unstaged: 0,
      untracked: 1,
      totalChanged: 1,
    });

    expect(parseGitPorcelainSummary('## HEAD (no branch)\n')).toEqual({
      isGitRepo: true,
      branch: 'HEAD',
      upstream: undefined,
      ahead: undefined,
      behind: undefined,
      staged: 0,
      unstaged: 0,
      untracked: 0,
      totalChanged: 0,
    });
  });
});
