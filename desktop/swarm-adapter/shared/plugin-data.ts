import { lstatSync } from 'node:fs';
import { isAbsolute } from 'node:path';

export function resolveDataDir(): string {
  const root = process.env.SWARM_DATA_DIR;
  if (!root || !isAbsolute(root)) throw new Error('SWARM_DATA_DIR');
  const info = lstatSync(root);
  if (!info.isDirectory() || (process.platform !== 'win32' &&
      ((info.mode & 0o777) !== 0o700 || info.uid !== process.getuid?.()))) {
    throw new Error('SWARM_DATA_DIR');
  }
  return root;
}
