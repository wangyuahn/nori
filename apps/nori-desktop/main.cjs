const { app, BrowserWindow, dialog, ipcMain } = require('electron');
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

const STARTUP_TIMEOUT_MS = 30000;

let serverProcess = null;
let quitting = false;
let lastUrl = '';

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function serverPaths() {
  const exe = process.platform === 'win32' ? 'nori.exe' : 'nori';
  const serverBin = process.env.NORI_SERVER_BIN || (app.isPackaged
    ? path.join(process.resourcesPath, 'server', exe)
    : path.resolve(__dirname, '../../target/debug', exe));
  const uiDir = process.env.NORI_UI_DIR || (app.isPackaged
    ? path.join(process.resourcesPath, 'ui')
    : path.resolve(__dirname, '../nori-ui/dist'));
  const pluginsDir = process.env.NORI_BUNDLED_PLUGINS || (app.isPackaged
    ? path.join(process.resourcesPath, 'plugins')
    : path.resolve(__dirname, 'bundled-plugins'));
  return { serverBin, uiDir, pluginsDir };
}

function waitForServer(port, child, logs) {
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  return new Promise((resolve, reject) => {
    const tick = () => {
      if (child.exitCode !== null) {
        reject(new Error(`nori server exited with code ${child.exitCode}\n${logs.join('')}`));
        return;
      }
      const req = http.get({ host: '127.0.0.1', port, path: '/api/health', timeout: 1000 }, res => {
        res.resume();
        if (res.statusCode && res.statusCode < 500) {
          resolve();
          return;
        }
        retry();
      });
      req.on('error', retry);
      req.on('timeout', () => { req.destroy(); retry(); });
    };
    const retry = () => {
      if (Date.now() >= deadline) {
        reject(new Error(`nori server did not become ready in 30s\n${logs.join('')}`));
        return;
      }
      setTimeout(tick, 100);
    };
    tick();
  });
}

async function startServer() {
  const port = await freePort();
  const { serverBin, uiDir, pluginsDir } = serverPaths();
  const root = process.env.NORI_HOME || path.join(os.homedir(), '.nori');
  const workspace = process.env.NORI_WORKSPACE || os.homedir();
  const logs = [];
  const logDir = path.join(root, 'logs');
  try { fs.mkdirSync(logDir, { recursive: true }); } catch {}
  const logFile = path.join(logDir, 'server.log');
  try { if (fs.existsSync(logFile) && fs.statSync(logFile).size > 5 * 1024 * 1024) fs.renameSync(logFile, logFile + '.1'); } catch {}
  const logStream = fs.createWriteStream(logFile, { flags: 'a' });
  logStream.write(`\n=== Nori server starting at ${new Date().toISOString()} ===\n`);
  const child = spawn(serverBin, [
    'serve', '--root', root, '--workspace', workspace, '--static', uiDir, '--port', String(port),
  ], {
    env: { ...process.env, NORI_HOME: root, NORI_WORKSPACE: workspace, ...(fs.existsSync(pluginsDir) ? { NORI_BUNDLED_PLUGINS: pluginsDir } : {}) },
    detached: process.platform !== 'win32',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  serverProcess = child;
  const capture = chunk => {
    const text = chunk.toString();
    logs.push(text);
    if (logs.length > 80) logs.shift();
    logStream.write(chunk);
    process.stdout.write(chunk);
  };
  child.on('exit', () => { try { logStream.end(); } catch {} });
  child.stdout.on('data', capture);
  child.stderr.on('data', capture);
  child.on('exit', code => {
    if (serverProcess === child) serverProcess = null;
    if (!quitting) console.error(`nori server exited (${code})`);
  });
  await waitForServer(port, child, logs);
  return `http://127.0.0.1:${port}/`;
}

function stopServer() {
  const child = serverProcess;
  serverProcess = null;
  if (!child || child.exitCode !== null) return;
  if (process.platform === 'win32') {
    try { execFileSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' }); } catch {}
    return;
  }
  // Child is a process-group leader: this stops the server and its Python plugin children together.
  try { process.kill(-child.pid, 'SIGTERM'); } catch {
    try { child.kill('SIGTERM'); } catch {}
  }
}

function createWindow(url) {
  const win = new BrowserWindow({
    width: 1200,
    height: 800,
    minWidth: 720,
    minHeight: 480,
    frame: false,
    title: 'Nori',
    icon: path.join(__dirname, 'icons/icon.png'),
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  win.loadURL(url);
}

ipcMain.handle('nori-window:minimize', event => BrowserWindow.fromWebContents(event.sender)?.minimize());
ipcMain.handle('nori-window:toggle-maximize', event => {
  const win = BrowserWindow.fromWebContents(event.sender);
  if (!win) return;
  if (win.isMaximized()) win.unmaximize(); else win.maximize();
});
ipcMain.handle('nori-window:close', event => BrowserWindow.fromWebContents(event.sender)?.close());
ipcMain.handle('nori-dialog:open', async (_event, options) => {
  const result = await dialog.showOpenDialog({
    title: options?.title,
    defaultPath: options?.defaultPath,
    properties: options?.directory ? ['openDirectory'] : ['openFile'],
  });
  return result.canceled ? null : (result.filePaths[0] ?? null);
});

app.on('before-quit', () => { quitting = true; stopServer(); });
process.on('exit', stopServer);
process.on('SIGINT', () => { quitting = true; stopServer(); process.exit(0); });
process.on('SIGTERM', () => { quitting = true; stopServer(); process.exit(0); });
app.on('window-all-closed', () => { app.quit(); });
app.on('activate', () => {
  if (BrowserWindow.getAllWindows().length === 0 && lastUrl) createWindow(lastUrl);
});

app.whenReady().then(async () => {
  try {
    lastUrl = await startServer();
    createWindow(lastUrl);
  } catch (error) {
    dialog.showErrorBox('Nori failed to start', String(error?.message || error));
    app.quit();
  }
});
