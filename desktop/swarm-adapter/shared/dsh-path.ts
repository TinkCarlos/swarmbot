import { accessSync, constants, realpathSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

// A workspace or an earlier PATH entry must not select the process receiving credentials.
export function officialDshCli(): string | undefined {
  for (const root of ['/', homedir()]) {
    const file = join(root, 'Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh');
    try {
      if (realpathSync(file) !== file || !statSync(file).isFile()) continue;
      accessSync(file, constants.X_OK);
      return file;
    } catch {
      continue;
    }
  }
}
