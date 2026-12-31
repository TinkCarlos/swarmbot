import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { swarmBuildInfo } from './swarm-build-info.mjs';

const scriptsDir = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(scriptsDir, '..');
const repoRoot = path.resolve(desktopRoot, '..');
const { version, builtAt } = swarmBuildInfo(process.env.SWARM_INSTALLED_VERSION);
const buildEnv = { SWARM_BUILD_VERSION: version, SWARM_BUILD_TIME: builtAt };
console.log('SwarmBot Fusion v' + version + ' · ' + builtAt);

function run(cmd, args, cwd, extraEnv = {}) {
  console.log(`\n▶ ${cmd} ${args.join(' ')}`);
  execFileSync(cmd, args, {
    cwd,
    stdio: 'inherit',
    env: { ...process.env, ...extraEnv },
  });
}

function assertNonEmptyFile(filePath) {
  if (!fs.existsSync(filePath)) {
    throw new Error(`Missing required build output: ${filePath}`);
  }
  const stat = fs.statSync(filePath);
  if (!stat.isFile() || stat.size === 0) {
    throw new Error(`Invalid or empty build output: ${filePath}`);
  }
}

// 1. Build Electron main / preload / renderer bundles.
run('bunx', ['electron-vite', 'build', '--config', 'packages/desktop/electron.vite.config.ts'], desktopRoot, {
  ...buildEnv,
  ELECTRON_BUILDER_ARCH: 'arm64',
});

// 2. Bundle self-contained builtin MCP server scripts for app.asar.unpacked.
run('node', ['scripts/build-mcp-servers.js'], desktopRoot);
assertNonEmptyFile(path.join(desktopRoot, 'out/main/builtin-mcp-image-gen.js'));
assertNonEmptyFile(path.join(desktopRoot, 'out/main/builtin-mcp-browser.js'));

// 3. Build ZeroGrok transition adapter bundle and stage into resources/swarm/.
run('node', ['swarm-adapter/build.mjs'], desktopRoot);
const swarmResourcesDir = path.join(desktopRoot, 'resources/swarm');
fs.mkdirSync(swarmResourcesDir, { recursive: true });
for (const file of ['worker.mjs', 'pi-ask-guard.mjs', 'pi-bridge.mjs', 'pi-dialog.mjs', 'dsh-chat.yml', 'dsh-credentials.yml', 'ZeroGrok.LICENSE']) {
  const src = path.join(desktopRoot, 'swarm-adapter', file);
  assertNonEmptyFile(src);
  fs.copyFileSync(src, path.join(swarmResourcesDir, file));
}

// 4. Build single Rust core + PTY helper (release, offline, locked) and retire swarm-workbench.
// Explicit triple: independent of host arch and CARGO_BUILD_TARGET; artifacts land in target/<triple>/release.
const rustTarget = 'aarch64-apple-darwin';
run('cargo', ['build', '--release', '--offline', '--locked', '--target', rustTarget, '--bin', 'swarmbot', '--bin', 'swarm-terminal'], repoRoot);
for (const bin of ['swarmbot', 'swarm-terminal']) {
  const src = path.join(repoRoot, 'target', rustTarget, 'release', bin);
  const dst = path.join(swarmResourcesDir, bin);
  assertNonEmptyFile(src);
  fs.copyFileSync(src, dst);
  fs.chmodSync(dst, 0o755);
}
for (const legacy of ['swarm-workbench', 'swarmbot-ui']) {
  const stale = path.join(swarmResourcesDir, legacy);
  if (fs.existsSync(stale)) {
    fs.rmSync(stale, { force: true });
    console.log(`✓ Removed legacy resources/swarm/${legacy}`);
  }
}

// 5. Verify required AionUi native resources exist before packaging.
assertNonEmptyFile(path.join(desktopRoot, 'resources/bundled-aioncore/darwin-arm64/aioncore'));
if (!fs.existsSync(path.join(desktopRoot, 'resources/hub'))) {
  throw new Error('Missing resources/hub directory');
}

// 6. Package macOS arm64 directory bundle via swarm-package.cjs + swarm-afterPack.cjs.
run(
  'bunx',
  ['electron-builder', '--mac', '--arm64', '--dir', '--config', 'scripts/swarm-package.cjs', '--publish=never'],
  desktopRoot,
  {
    ...buildEnv,
    CSC_IDENTITY_AUTO_DISCOVERY: 'false',
  }
);

console.log('\n✅ SwarmBot Fusion production pack completed cleanly.');
