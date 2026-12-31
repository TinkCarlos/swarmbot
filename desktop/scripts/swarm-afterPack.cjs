const { execFileSync, spawn, spawnSync } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs');
const path = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');
const upstreamAfterPack = require('./afterPack.js');

function resolveResourcesDir(electronPlatformName, appOutDir, appName) {
  if (electronPlatformName !== 'darwin') return path.join(appOutDir, 'resources');
  return path.join(appOutDir, `${appName}.app`, 'Contents', 'Resources');
}

function assertExists(targetPath, label) {
  if (!fs.existsSync(targetPath)) {
    throw new Error(`afterPack verification failed: missing ${label} (${targetPath})`);
  }
}

function verifyBuildInfo(resourcesDir, executableName) {
  const { SWARM_BUILD_VERSION: version, SWARM_BUILD_TIME: builtAt } = process.env;
  if (!version || !builtAt || !Number.isFinite(Date.parse(builtAt))) {
    throw new Error('Missing SwarmBot build metadata. Use bun run swarm:pack');
  }
  const contents = path.dirname(resourcesDir);
  const plist = JSON.parse(
    execFileSync('/usr/bin/plutil', ['-convert', 'json', '-o', '-', path.join(contents, 'Info.plist')], { encoding: 'utf8' })
  );
  const metadata = JSON.parse(
    execFileSync(
      path.join(contents, 'MacOS', executableName),
      ['-p', "JSON.stringify(require(require('node:path').resolve('app.asar/package.json')))"],
      { cwd: resourcesDir, env: { ELECTRON_RUN_AS_NODE: '1' }, encoding: 'utf8', timeout: 15000 }
    )
  );
  if (
    plist.CFBundleShortVersionString !== version ||
    plist.CFBundleVersion !== version ||
    plist.SwarmBotBuildTime !== builtAt ||
    metadata.version !== version ||
    metadata.builtAt !== builtAt
  ) {
    throw new Error('SwarmBot build metadata mismatch in Info.plist or app.asar');
  }
  console.log('   ✓ VERSION_OK v' + version + ' · ' + builtAt);
}

function verifyPackagedSqlite(resourcesDir, executableName) {
  const electron = path.join(resourcesDir, '..', 'MacOS', executableName);
  const started = Date.now();
  // Use the app's module resolution. better-sqlite3 loads the native binding on first open.
  const probe = `
    const Database = require(require('node:path').resolve('app.asar/node_modules/better-sqlite3'));
    const db = new Database(':memory:');
    try {
      const { version } = db.prepare('SELECT sqlite_version() AS version').get();
      if (!version || !process.versions.electron) throw new Error('Invalid SQLite or Electron runtime');
      console.log('SQLITE_OK', version, 'Electron', process.versions.electron, 'ABI', process.versions.modules, process.arch);
    } finally {
      db.close();
    }
  `;
  try {
    const result = execFileSync(electron, ['-e', probe], {
      cwd: resourcesDir,
      env: { ELECTRON_RUN_AS_NODE: '1' },
      encoding: 'utf8',
      stdio: 'pipe',
      timeout: 15000,
      killSignal: 'SIGKILL',
    }).trim();
    if (!result.startsWith('SQLITE_OK ')) throw new Error('Missing SQLite probe result');
    console.log(`   ✓ ${result} (${Date.now() - started} ms)`);
  } catch (error) {
    const detail = [error.code, error.stderr?.toString().trim() || error.message].filter(Boolean).join(' ');
    throw new Error(
      `Packaged Electron SQLite check failed. Rebuild with FORCE_NATIVE_REBUILD=true bun run swarm:pack\n${detail}`,
      { cause: error }
    );
  }
}

function signalSmokeGroup(pid, signal) {
  if (!pid) return false;
  try {
    process.kill(-pid, signal);
    return true;
  } catch (error) {
    if (error.code === 'ESRCH') return false;
    throw error;
  }
}

// AionCore is detached. Record its group while it is still a child, before the
// leader can exit and leave descendants with neither the original PPID nor profile in argv.
function trackBackend(groups, pid, binary, root) {
  const rows = execFileSync('/bin/ps', ['-axww', '-o', 'pid=,ppid=,pgid=,comm='], {
    encoding: 'utf8', timeout: 2000, maxBuffer: 8 * 1024 * 1024,
  });
  for (const line of rows.split('\n')) {
    const match = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.+)$/.exec(line);
    if (!match || match[1] !== match[3] || match[4] !== binary) continue;
    if (Number(match[2]) === pid) groups.add(Number(match[1]));
    else if (match[2] === '1' && !groups.has(Number(match[1]))) {
      // An interrupted app may exit between samples. Verify both launch arguments
      // before reclaiming a reparented backend, even if other builds use this binary.
      const args = spawnSync('/bin/ps', ['-ww', '-p', match[1], '-o', 'args='], { encoding: 'utf8', timeout: 2000 });
      if (args.error) throw args.error;
      if (args.stdout.includes(` --parent-pid ${pid} `) && args.stdout.includes(` --data-dir ${root}/`)) {
        groups.add(Number(match[1]));
      }
    }
  }
}

async function cleanupSmoke(root, groups, attempt = 0, forced = false) {
  for (const pid of groups) {
    if (!signalSmokeGroup(pid, 0)) groups.delete(pid);
    else if (attempt === 5 || attempt === 15) {
      forced = signalSmokeGroup(pid, attempt === 5 ? 'SIGTERM' : 'SIGKILL') || forced;
    }
  }
  if (!groups.size) {
    const check = spawnSync('/usr/bin/pgrep', ['-f', root], { stdio: 'ignore', timeout: 2000 });
    if (check.status === 1) {
      fs.rmSync(root, { recursive: true, force: true });
      if (forced) throw new Error('Packaged service required forced shutdown');
      return;
    }
    if (check.status !== 0) throw check.error ?? new Error('Could not verify packaged service shutdown');
  }
  if (attempt === 20) throw new Error(`Packaged service still running, retained isolated directory: ${root}`);
  await delay(200);
  return cleanupSmoke(root, groups, attempt + 1, forced);
}

async function verifyPackagedStartup(resourcesDir, executableName, args = ['--swarm-package-smoke']) {
  const executable = path.join(resourcesDir, '..', 'MacOS', executableName);
  const backend = path.resolve(resourcesDir, 'bundled-aioncore', 'darwin-arm64', 'aioncore');
  // A short, private path keeps both UDS endpoints inside the disposable profile.
  const root = fs.mkdtempSync('/private/tmp/swarm-smoke-');
  const started = Date.now();
  const groups = new Set();
  let result = 'missing-receipt';
  let timer;
  let monitor;
  let failure;
  let interrupt;
  let observe;
  try {
    const child = spawn(executable, args, {
      cwd: root,
      detached: true,
      stdio: ['ignore', 'pipe', 'ignore'],
      env: {
        HOME: root,
        CFFIXED_USER_HOME: root,
        TMPDIR: root,
        PATH: '/usr/bin:/bin:/usr/sbin:/sbin',
        GIT_ALLOW_PROTOCOL: 'file',
        npm_config_offline: 'true',
        AIONUI_E2E_TEST: '1',
        AIONUI_E2E_USER_DATA_DIR: path.join(root, 'profile'),
        AIONUI_DISABLE_AUTO_UPDATE: '1',
        AIONUI_DISABLE_DEVTOOLS: '1',
        AIONUI_CDP_PORT: '0',
      },
    });
    if (child.pid) groups.add(child.pid);
    createInterface({ input: child.stdout }).on('line', (line) => {
      const match = /^SWARM_SMOKE ([a-z-]+)$/.exec(line);
      if (match) result = match[1];
    });
    const watchdog = new Promise((_, reject) => {
      const abort = (error) => {
        failure ??= error;
        reject(error);
      };
      interrupt = () => abort(new Error('Packaged startup interrupted'));
      process.on('SIGINT', interrupt);
      process.on('SIGTERM', interrupt);
      timer = setTimeout(() => abort(new Error('Packaged startup timed out: ' + result)), 75000);
      observe = () => {
        try {
          if (child.pid) trackBackend(groups, child.pid, backend, root);
        } catch (error) {
          abort(error);
        }
      };
      monitor = setInterval(observe, 200);
    });
    const [code, signal] = await Promise.race([once(child, 'close'), watchdog]);
    if (code !== 0 || result !== 'ok' || groups.size < 2) {
      throw new Error(`Packaged startup failed: ${result} (exit=${code}, signal=${signal}, backendObserved=${groups.size > 1})`);
    }
  } catch (error) {
    failure ??= error;
  } finally {
    clearTimeout(timer);
  }
  // Sample immediately on interruption and keep observing through the shutdown grace period.
  observe?.();
  let cleanupFailure;
  try {
    await cleanupSmoke(root, groups);
  } catch (error) {
    cleanupFailure = error;
  } finally {
    clearInterval(monitor);
    if (interrupt) {
      process.off('SIGINT', interrupt);
      process.off('SIGTERM', interrupt);
    }
  }
  if (failure && cleanupFailure) {
    throw new AggregateError([failure, cleanupFailure], `${failure.message}; ${cleanupFailure.message}`);
  }
  if (failure) throw failure;
  if (cleanupFailure) throw cleanupFailure;
  console.log(`   ✓ STARTUP_OK renderer + AionCore /health + SwarmBot WorkbenchSnapshot + shutdown (${Date.now() - started} ms)`);
}

module.exports = async function swarmAfterPack(context) {
  const { electronPlatformName, appOutDir, packager } = context;
  const appName = packager?.appInfo?.productFilename || 'SwarmBot Fusion';
  const resourcesDir = resolveResourcesDir(electronPlatformName, appOutDir, appName);
  const mac = electronPlatformName === 'darwin';
  const executableName = packager?.config?.executableName || appName;
  if (mac) verifyBuildInfo(resourcesDir, executableName);
  let forceRebuild = process.env.FORCE_NATIVE_REBUILD === 'true';
  let sqliteVerified = false;
  // Same CPU architecture does not imply a compatible Electron ABI.
  if (mac && process.arch === 'arm64' && process.env.FORCE_NATIVE_REBUILD === undefined) {
    try {
      verifyPackagedSqlite(resourcesDir, executableName);
      sqliteVerified = true;
    } catch (error) {
      if (!error.cause?.stderr?.toString().includes('NODE_MODULE_VERSION')) throw error;
      console.log('   SQLite ABI mismatch, rebuilding the packaged module for Electron');
      forceRebuild = true;
    }
  }
  await upstreamAfterPack(context, { forceRebuild, prebuildOnly: mac });
  if (mac && !sqliteVerified) verifyPackagedSqlite(resourcesDir, executableName);
  const unpackedMainDir = path.join(resourcesDir, 'app.asar.unpacked', 'out', 'main');

  // 1. Verify builtin MCP scripts are unpacked and syntactically valid under standalone Node.
  for (const script of ['builtin-mcp-image-gen.js', 'builtin-mcp-browser.js']) {
    const scriptPath = path.join(unpackedMainDir, script);
    assertExists(scriptPath, `unpacked MCP script ${script}`);
    if (fs.statSync(scriptPath).size === 0) {
      throw new Error(`afterPack verification failed: empty MCP script ${scriptPath}`);
    }
    execFileSync('node', ['--check', scriptPath], { stdio: 'pipe' });
    console.log(`   ✓ Verified unpacked MCP script (${script}) via node --check`);
  }

  console.log(
    '   ℹ Note: out/main/team-mcp-stdio.js has no source in AionUi 6744099b and is intentionally not fabricated; native Team MCP is provided by bundled-aioncore.'
  );

  // 2. Verify adapter scripts, single Rust core + PTY helper, and absence of legacy swarm-workbench / Iced UI.
  const swarmDir = path.join(resourcesDir, 'swarm');
  for (const file of ['worker.mjs', 'pi-ask-guard.mjs', 'pi-bridge.mjs', 'pi-dialog.mjs', 'dsh-chat.yml', 'dsh-credentials.yml', 'ZeroGrok.LICENSE']) {
    const filePath = path.join(swarmDir, file);
    assertExists(filePath, `swarm adapter asset ${file}`);
    if (fs.statSync(filePath).size === 0) {
      throw new Error(`afterPack verification failed: empty swarm adapter asset ${filePath}`);
    }
    if (file.endsWith('.mjs')) {
      execFileSync('node', ['--check', filePath], { stdio: 'pipe' });
      console.log(`   ✓ Verified swarm adapter script (${file}) via node --check`);
    }
  }
  for (const bin of ['swarmbot', 'swarm-terminal']) {
    const binPath = path.join(swarmDir, bin);
    assertExists(binPath, `Rust binary ${bin}`);
    const mode = fs.statSync(binPath).mode;
    if ((mode & 0o111) === 0) {
      throw new Error(`afterPack verification failed: ${bin} is not executable`);
    }
    if (electronPlatformName === 'darwin') {
      const fileOut = execFileSync('file', ['-b', binPath], { encoding: 'utf8' });
      if (!fileOut.startsWith('Mach-O 64-bit executable arm64')) {
        throw new Error(`afterPack verification failed: ${bin} is not arm64 Mach-O (${fileOut.trim()})`);
      }
    }
    console.log(`   ✓ Verified Rust binary ${bin} (arm64 executable)`);
  }

  for (const forbidden of ['swarm-workbench', 'swarmbot-ui']) {
    if (fs.existsSync(path.join(swarmDir, forbidden))) {
      throw new Error(`afterPack verification failed: forbidden legacy binary ${forbidden} found in resources/swarm`);
    }
  }

  // 3. D-17 compliance: no preinstalled ego-browser, ego-lite, or ponytail assets.
  const skillRoots = [resourcesDir, swarmDir].flatMap((root) => ['Skills', 'skills'].map((dir) => path.join(root, dir)));
  for (const forbiddenDir of [
    ...skillRoots.flatMap((root) => ['ego-browser', 'ponytail'].map((name) => path.join(root, name))),
    path.join(resourcesDir, 'ego lite.app'),
    path.join(resourcesDir, 'ego-lite'),
  ]) {
    if (fs.existsSync(forbiddenDir)) {
      throw new Error(`afterPack verification failed (D-17): unexpected preinstalled asset ${forbiddenDir}`);
    }
  }
  console.log('   ✓ D-17 compliance verified: zero preinstalled ego-browser / ego-lite / ponytail assets');
  if (mac) await verifyPackagedStartup(resourcesDir, executableName);
};

module.exports.verifyPackagedStartup = verifyPackagedStartup;
