// Local macOS build only. No upstream release, installer, signing or update hooks.
const fs = require('node:fs');
const path = require('node:path');
const config = require('js-yaml').load(fs.readFileSync(path.resolve(__dirname, '../packages/desktop/electron-builder.yml'), 'utf8'));
const name = 'SwarmBot Fusion';
const key = 'swarmbot-fusion';
const version = process.env.SWARM_BUILD_VERSION || require('../package.json').version;
const builtAt = process.env.SWARM_BUILD_TIME;
module.exports = {
  ...config,
  appId: 'com.swarmbot.fusion',
  productName: name,
  executableName: name,
  extraMetadata: { name: key, productName: name, version, ...(builtAt && { builtAt }) },
  buildVersion: version,
  protocols: [],
  mac: {
    ...config.mac,
    identity: null,
    icon: '../macos/SwarmBot.icns',
    hardenedRuntime: false,
    extendInfo: { ...config.mac.extendInfo, ...(builtAt && { SwarmBotBuildTime: builtAt }) },
  },
  afterSign: null,
  afterPack: 'scripts/swarm-afterPack.cjs',
  publish: null,
  asarUnpack: (config.asarUnpack || []).filter((item) => item !== 'out/main/team-mcp-stdio.js'),
  directories: { ...config.directories, output: process.env.SWARM_PACKAGE_OUT || 'dist-swarm' },
  electronDist: path.resolve(__dirname, '../node_modules/electron/dist'),
  extraResources: [
    ...config.extraResources,
    { from: 'resources/swarm', to: 'swarm' },
    { from: 'LICENSE', to: 'LICENSE-AionUi.txt' },
    { from: 'SWARM-NOTICE.md', to: 'SWARM-NOTICE.md' },
  ],
};
