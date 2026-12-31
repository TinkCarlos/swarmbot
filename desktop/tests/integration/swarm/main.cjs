const { app, BrowserWindow, ipcMain } = require('electron');
const path = require('node:path');
const { bindSwarm, stopSwarmDaemon } = require('../../../packages/desktop/src/process/bridge/swarmBridge');

app.setPath('userData', path.join(__dirname, 'profile'));
app.setActivationPolicy('prohibited');
app.disableHardwareAcceleration();
// No AionCore instance in this isolated SwarmBot window.
for (const name of [
  'get-backend-port',
  'get-initial-language',
  'get-backend-startup-failed',
  'get-backend-startup-failure',
]) {
  ipcMain.on(name, (event) => {
    event.returnValue = name === 'get-initial-language' ? 'zh-CN' : null;
  });
}
process.on('uncaughtException', (err) => {
  console.error(err);
  app.exit(1);
});
app.whenReady().then(async () => {
  const html = path.join(__dirname, 'index.html');
  const win = new BrowserWindow({
    show: false,
    width: 1080,
    height: 760,
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      contextIsolation: true,
      backgroundThrottling: false,
    },
  });
  bindSwarm(win, html);
  win.webContents.on('console-message', (details) => {
    if (details.level === 'error' || details.message.startsWith('CHECK')) console.log(details.message.slice(0, 400));
  });
  try {
    await win.loadFile(html, { hash: '/workbench' });
    const result = await win.webContents.executeJavaScript('window.contract');
    if (result !== true) throw new Error('Desktop checks did not complete');
    await stopSwarmDaemon();
    app.exit(0);
  } catch (err) {
    console.error(err);
    await stopSwarmDaemon();
    app.exit(1);
  }
});
