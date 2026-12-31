import { readFileSync } from 'node:fs';
import semver from 'semver';

// The installed app is the counter. A failed update or a preview never advances it.
export function swarmBuildInfo(installedVersion) {
  const { version: base } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
  if (!semver.valid(base) || (installedVersion !== undefined && !semver.valid(installedVersion))) {
    throw new Error('Invalid source or installed SwarmBot version');
  }
  const version = installedVersion && semver.gte(installedVersion, base) ? semver.inc(installedVersion, 'patch') : base;
  if (!semver.valid(version) || (installedVersion && !semver.gt(version, installedVersion))) {
    throw new Error('Cannot advance the installed SwarmBot version');
  }
  return { version, builtAt: new Date().toISOString() };
}
