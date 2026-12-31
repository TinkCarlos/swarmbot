// Called only by the opt-in Rust contracts after they release the database.
import { build } from 'esbuild';
import electron from 'electron';
import { spawnSync } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';
import { copyFileSync, mkdirSync, readFileSync, readdirSync, realpathSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const [, , data, scenario, binary] = process.argv;
const root = path.dirname(realpathSync(data));
assert.match(root, /^\/private\/tmp\/sb-(?:grp-p3|cow-p3ovl|cow-phase2-mcp-epoch)-[a-f0-9]{8}$/);
assert.equal(path.basename(data), 'data');
const dir = path.join(root, 'electron');
mkdirSync(dir, { mode: 0o700 });
const resources = path.join(dir, 'resources/swarm');
mkdirSync(resources, { recursive: true });
symlinkSync(realpathSync(binary), path.join(resources, 'swarmbot'));
// Reuse the Rust scenario's worker, including its local-only execution policy.
const driver = path.join(root, scenario === 'GroupA' ? 'phase2-worker.sh' : 'worker.sh');
writeFileSync(
  path.join(resources, 'worker.mjs'),
  `import {spawnSync} from 'node:child_process';
process.env.PYTHONDONTWRITEBYTECODE = '1';
process.exit(spawnSync('/bin/sh',[${JSON.stringify(driver)}],{stdio:'inherit'}).status ?? 1);`
);
const home = path.join(dir, 'profile');
const dbDir = path.join(home, 'collaboration');
mkdirSync(dbDir, { recursive: true, mode: 0o700 });
const db = new DatabaseSync(path.join(data, 'swarm.db'), { readOnly: true });
db.prepare('VACUUM INTO ?').run(path.join(dbDir, 'swarm.db'));
db.close();
copyFileSync('packages/desktop/src/renderer/pages/swarm/SessionPane.tsx', path.join(dir, 'source.txt'));
const files = [];
if (scenario === 'BoundV3') {
  mkdirSync(path.join(dir, 'samples'));
  const docs = 'packages/desktop/src/renderer/services/i18n/locales/en-US';
  const swarm = 'packages/desktop/src/renderer/pages/swarm';
  for (const folder of [docs, swarm, swarm + '/review', swarm + '/inbox', swarm + '/manage', swarm + '/native']) {
    for (const name of readdirSync(folder).toSorted()) {
      if (files.length === 32 || !/\.(?:tsx?|json)$/.test(name) || name === 'settings.json') continue;
      const src = path.join(folder, name);
      if (readFileSync(src).length < 4096 || files.includes(name)) continue;
      copyFileSync(src, path.join(root, 'proj', name));
      copyFileSync(src, path.join(dir, 'samples', name));
      files.push(name);
    }
  }
  assert.equal(files.length, 32);
}
const base = {
  bundle: true,
  logLevel: 'error',
  tsconfig: 'tsconfig.json',
  define: { 'process.env.NODE_ENV': '"production"' },
};
const main = { ...base, platform: 'node', external: ['electron'], format: 'cjs' };
const entry = 'tests/integration/swarm/';
await build({ ...main, entryPoints: [entry + 'main.cjs'], outfile: path.join(dir, 'main.cjs') });
await build({ ...main, entryPoints: ['packages/desktop/src/preload/main.ts'], outfile: path.join(dir, 'preload.cjs') });
await build({
  ...base,
  entryPoints: [entry + 'renderer.jsx'],
  loader: {
    '.module.css': 'local-css',
    '.svg': 'dataurl',
    '.png': 'dataurl',
    '.woff2': 'dataurl',
    '.woff': 'dataurl',
    '.ttf': 'dataurl',
    '.webp': 'dataurl',
  },
  define: { ...base.define, SCENARIO: JSON.stringify(scenario), FILES: JSON.stringify(files) },
  outfile: path.join(dir, 'renderer.js'),
});
writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ main: 'main.cjs', name: 'swarm-group-contract' }));
writeFileSync(
  path.join(dir, 'index.html'),
  '<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="renderer.css"><style>html,body,#root{height:100%;margin:0}</style><div id="root"></div><script src="renderer.js"></script>'
);
const result = spawnSync(electron, [dir], {
  timeout: 45000,
  stdio: 'inherit',
  env: { PATH: process.env.PATH, HOME: home, TMPDIR: root, LANG: 'zh_CN.UTF-8' },
});
assert.equal(result.status, 0, result.error?.message || scenario);
const settled = new DatabaseSync(path.join(dbDir, 'swarm.db'), { readOnly: true });
assert.equal(settled.prepare('PRAGMA integrity_check').get().integrity_check, 'ok');
assert.equal(
  settled
    .prepare("SELECT count(*) AS n FROM sqlite_schema s, pragma_foreign_key_list(s.name) WHERE s.type='table'")
    .get().n,
  0
);
if (scenario === 'BoundV3') {
  const latest = settled
    .prepare("SELECT attachments_json FROM swarm_group_messages WHERE sender_type='user' ORDER BY seq DESC LIMIT 1")
    .get();
  const items = JSON.parse(latest.attachments_json);
  assert.equal(items.length, 32);
  for (const item of items) {
    const sha = item.assetId.slice(4);
    const chunks = path.join(dbDir, 'assets/attachments', sha);
    const text = readdirSync(chunks)
      .toSorted()
      .map((file) => readFileSync(path.join(chunks, file), 'utf8'))
      .join('');
    assert.ok(text.startsWith(item.preview));
    assert.equal(readFileSync(path.join(dbDir, 'assets/context_ro', 'att-' + sha + '.txt'), 'utf8'), text);
  }
  console.log('CHECK CoW full text', items.length);
}
const plan = settled
  .prepare(
    'EXPLAIN QUERY PLAN SELECT seq FROM swarm_group_messages WHERE group_id=? AND seq<? ORDER BY seq DESC LIMIT 51'
  )
  .all(scenario, 100);
assert.ok(plan.some((row) => row.detail.includes('idx_messages_group_seq')));
console.log('desktop', scenario, 'integrity=ok fk=0', plan[0].detail);
settled.close();
