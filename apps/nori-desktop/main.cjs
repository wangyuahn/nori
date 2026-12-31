const { app, BrowserWindow, Menu, dialog, ipcMain, shell } = require('electron');
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

const STARTUP_TIMEOUT_MS = 30000;
const MAX_START_ATTEMPTS = 3;
const STOP_GRACE_MS = 2800;
const SAFE_EXTERNAL_PROTOCOLS = new Set(['https:', 'http:', 'mailto:']);

let serverProcess = null;
let serverState = null;
let quitting = false;
let quitCleanupPromise = null;
let lastUrl = '';
let serverOrigin = '';
let mainWindow = null;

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

function serverRoot() {
  return path.resolve(process.env.NORI_HOME || path.join(os.homedir(), '.nori'));
}

function serverLogFile() {
  return path.join(serverRoot(), 'logs', 'server.log');
}

function enhancedPath() {
  const entries = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  for (const dir of [path.join(os.homedir(), '.local', 'bin'), '/usr/local/bin', '/opt/homebrew/bin']) {
    if (!entries.includes(dir)) entries.push(dir);
  }
  return entries.join(path.delimiter);
}

function isSafeExternalUrl(url) {
  if (typeof url !== 'string' || !url) return false;
  try {
    return SAFE_EXTERNAL_PROTOCOLS.has(new URL(url).protocol);
  } catch {
    return false;
  }
}

function isLocalServerUrl(url) {
  if (!serverOrigin || typeof url !== 'string') return false;
  try {
    return new URL(url).origin === serverOrigin;
  } catch {
    return false;
  }
}

function openExternalSafe(url) {
  if (!isSafeExternalUrl(url)) return;
  shell.openExternal(url).catch(err => console.error('openExternal failed:', err));
}

function exitErrorMessage(state, logFile) {
  const detail = state.error
    ? `failed to start: ${state.error.message || state.error}`
    : state.signal
      ? `exited with signal ${state.signal} (exit code ${state.code})`
      : `exited with code ${state.code}`;
  return `nori server ${detail}\nServer log: ${logFile}`;
}

function waitForServer(port, state, logs, logFile) {
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer = null;
    const finish = (error) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      state.onFailure = null;
      if (error) reject(error); else resolve();
    };
    const failWithTail = (err) => {
      const tail = logs.join('').trim();
      finish(new Error(`${err.message}${tail ? `\n${tail}` : ''}`));
    };
    state.onFailure = () => failWithTail(new Error(exitErrorMessage(state, logFile)));
    const retry = () => {
      if (settled) return;
      if (state.exited || state.error) {
        failWithTail(new Error(exitErrorMessage(state, logFile)));
        return;
      }
      if (Date.now() >= deadline) {
        finish(new Error(`nori server did not become ready in 30s (Server log: ${logFile})\n${logs.join('')}`));
        return;
      }
      timer = setTimeout(tick, 100);
    };
    const tick = () => {
      if (settled) return;
      if (state.exited || state.error) {
        failWithTail(new Error(exitErrorMessage(state, logFile)));
        return;
      }
      let retried = false;
      const retryOnce = () => {
        if (retried) return;
        retried = true;
        retry();
      };
      const req = http.get({ host: '127.0.0.1', port, path: '/api/health', timeout: 1000, agent: false }, res => {
        res.resume();
        if (res.statusCode && res.statusCode < 500) {
          finish();
          return;
        }
        retryOnce();
      });
      req.on('error', retryOnce);
      req.on('timeout', () => req.destroy());
    };
    tick();
  });
}

async function startServerOnce(port) {
  const { serverBin, uiDir, pluginsDir } = serverPaths();
  const root = serverRoot();
  const workspace = process.env.NORI_WORKSPACE || os.homedir();
  const logs = [];
  const logDir = path.join(root, 'logs');
  try { fs.mkdirSync(logDir, { recursive: true }); } catch {}
  const logFile = path.join(logDir, 'server.log');
  try { if (fs.existsSync(logFile) && fs.statSync(logFile).size > 5 * 1024 * 1024) fs.renameSync(logFile, logFile + '.1'); } catch {}
  let logStream = fs.createWriteStream(logFile, { flags: 'a' });
  let logBroken = false;
  logStream.on('error', err => {
    logBroken = true;
    console.error(`nori server log write error: ${err.message}`);
  });
  const closeLog = () => {
    if (logStream && !logBroken) {
      try { logStream.end(); } catch {}
    }
  };
  const writeLog = chunk => {
    if (logStream && !logBroken) {
      try { logStream.write(chunk); } catch { logBroken = true; }
    }
  };
  writeLog(`\n=== Nori server starting at ${new Date().toISOString()} ===\n`);

  const state = {
    exited: false,
    code: null,
    signal: null,
    error: null,
    onFailure: null,
  };
  state.exitPromise = new Promise(resolve => { state.resolveExit = resolve; });

  const child = spawn(serverBin, [
    'serve', '--root', root, '--workspace', workspace, '--static', uiDir, '--port', String(port),
  ], {
    windowsHide: true,
    env: {
      ...process.env,
      PATH: enhancedPath(),
      NORI_HOME: root,
      NORI_WORKSPACE: workspace,
      NORI_PARENT_PID: String(process.pid),
      ...(fs.existsSync(pluginsDir) ? { NORI_BUNDLED_PLUGINS: pluginsDir } : {}),
    },
    detached: process.platform !== 'win32',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  serverProcess = child;
  serverState = state;
  child.state = state;

  const capture = chunk => {
    const text = chunk.toString();
    logs.push(text);
    if (logs.length > 80) logs.shift();
    writeLog(chunk);
    process.stdout.write(chunk);
  };
  child.stdout.on('data', capture);
  child.stderr.on('data', capture);
  child.on('error', err => {
    state.error = err;
    state.exited = true;
    if (serverProcess === child) serverProcess = null;
    closeLog();
    state.resolveExit();
    if (state.onFailure) state.onFailure(err);
  });
  child.on('exit', (code, signal) => {
    state.exited = true;
    state.code = code;
    state.signal = signal;
    if (serverProcess === child) serverProcess = null;
    if (serverState === state) serverState = null;
    closeLog();
    state.resolveExit();
    if (!quitting) console.error(`nori server exited (code=${code}, signal=${signal})`);
    if (state.onFailure) state.onFailure();
  });

  await waitForServer(port, state, logs, logFile);
  return `http://127.0.0.1:${port}/`;
}

async function startServer() {
  let lastError = null;
  for (let attempt = 1; attempt <= MAX_START_ATTEMPTS; attempt++) {
    if (quitting) return null;
    const port = await freePort();
    try {
      const url = await startServerOnce(port);
      serverOrigin = new URL(url).origin;
      return url;
    } catch (error) {
      lastError = error;
      console.error(`nori server attempt ${attempt}/${MAX_START_ATTEMPTS} failed: ${error?.message || error}`);
      await stopServer();
      if (quitting) return null;
    }
  }
  throw lastError || new Error('nori server failed to start');
}

async function stopServer() {
  const child = serverProcess;
  const state = child && (child.state || serverState);
  if (!child || child.exitCode !== null || child.signalCode !== null || (state && state.exited)) return;
  const exited = () => child.exitCode !== null || child.signalCode !== null || Boolean(state?.exited);
  const waitExit = timeoutMs => {
    if (exited()) return Promise.resolve();
    return new Promise(resolve => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        child.removeListener('exit', finish);
        resolve();
      };
      const timer = setTimeout(finish, timeoutMs);
      child.once('exit', finish);
      if (state) state.exitPromise.then(finish, finish);
    });
  };

  if (process.platform === 'win32') {
    try {
      execFileSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    } catch {
      try { child.kill('SIGKILL'); } catch {}
    }
    await waitExit(4000);
    return;
  }

  // Child leads a process group: group signals stop the server and its Python plugins together.
  try { process.kill(-child.pid, 'SIGTERM'); } catch {
    try { child.kill('SIGTERM'); } catch {}
  }
  await waitExit(STOP_GRACE_MS);
  if (!exited()) {
    try { process.kill(-child.pid, 'SIGKILL'); } catch {
      try { child.kill('SIGKILL'); } catch {}
    }
    await waitExit(2000);
  }
}

function killServerSync() {
  const child = serverProcess;
  if (!child || child.exitCode !== null || child.signalCode !== null || !child.pid) return;
  try {
    if (process.platform === 'win32') {
      execFileSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    } else {
      try { process.kill(-child.pid, 'SIGKILL'); } catch { child.kill('SIGKILL'); }
    }
  } catch {}
}

function buildAppMenu() {
  const template = [];
  if (process.platform === 'darwin') {
    template.push({ role: 'appMenu' });
  } else {
    template.push({ label: 'File', submenu: [{ role: 'quit' }] });
  }
  template.push({ role: 'editMenu' });
  const viewSubmenu = [
    { role: 'resetZoom' },
    { role: 'zoomIn' },
    { role: 'zoomOut' },
    { type: 'separator' },
    { role: 'togglefullscreen' },
  ];
  if (!app.isPackaged) {
    viewSubmenu.unshift(
      { role: 'reload' },
      { role: 'forceReload' },
      { role: 'toggleDevTools' },
      { type: 'separator' },
    );
  }
  template.push({ role: 'viewMenu', submenu: viewSubmenu });
  template.push({ role: 'windowMenu' });
  Menu.setApplicationMenu(Menu.buildFromTemplate(template));
}

function createWindow(url) {
  const win = new BrowserWindow({
    width: 1200,
    height: 800,
    minWidth: 720,
    minHeight: 480,
    ...(process.platform === 'darwin'
      ? { frame: true, titleBarStyle: 'hiddenInset', trafficLightPosition: { x: 14, y: 21 } }
      : { frame: false }),
    title: 'Nori',
    icon: path.join(__dirname, 'icons/icon.png'),
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  mainWindow = win;
  win.on('close', event => {
    if (process.platform === 'darwin' && !quitting) {
      event.preventDefault();
      win.hide();
    }
  });
  win.on('maximize', () => {
    if (!win.isDestroyed()) win.webContents.send('nori-window:maximized-changed', win.isMaximized());
  });
  win.on('unmaximize', () => {
    if (!win.isDestroyed()) win.webContents.send('nori-window:maximized-changed', win.isMaximized());
  });
  win.on('closed', () => {
    if (mainWindow === win) mainWindow = null;
  });
  win.webContents.on('before-input-event', (event, input) => {
    if (!app.isPackaged || input.type !== 'keyDown') return;
    if (input.key === 'F5' || ((input.control || input.meta) && String(input.key).toLowerCase() === 'r')) {
      event.preventDefault();
    }
  });
  win.webContents.on('context-menu', (_event, params) => {
    if (!params.isEditable) return;
    const menu = Menu.buildFromTemplate([
      { role: 'undo' },
      { role: 'redo' },
      { type: 'separator' },
      { role: 'cut' },
      { role: 'copy' },
      { role: 'paste' },
      { type: 'separator' },
      { role: 'selectAll' },
    ]);
    menu.popup({ window: win });
  });
  win.loadURL(url);
  return win;
}

function focusExistingWindow() {
  const windows = BrowserWindow.getAllWindows().filter(win => !win.isDestroyed());
  const win = (mainWindow && !mainWindow.isDestroyed() && mainWindow) || windows[0];
  if (win) {
    if (win.isMinimized()) win.restore();
    win.show();
    win.focus();
    return true;
  }
  return false;
}

ipcMain.handle('nori-window:minimize', event => BrowserWindow.fromWebContents(event.sender)?.minimize());
ipcMain.handle('nori-window:toggle-maximize', event => {
  const win = BrowserWindow.fromWebContents(event.sender);
  if (!win) return false;
  if (win.isMaximized()) win.unmaximize(); else win.maximize();
  return win.isMaximized();
});
ipcMain.handle('nori-window:is-maximized', event => {
  const win = BrowserWindow.fromWebContents(event.sender);
  return win ? win.isMaximized() : false;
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

const hasSingleInstanceLock = app.requestSingleInstanceLock();
if (!hasSingleInstanceLock) {
  app.quit();
} else {
  app.on('second-instance', () => {
    if (!focusExistingWindow() && lastUrl) createWindow(lastUrl);
  });
  app.on('before-quit', event => {
    quitting = true;
    event.preventDefault();
    if (!quitCleanupPromise) {
      quitCleanupPromise = stopServer().then(() => app.exit(0), () => app.exit(0));
    }
  });
  app.on('window-all-closed', () => {
    if (process.platform !== 'darwin') app.quit();
  });
  app.on('activate', () => {
    if (focusExistingWindow()) return;
    if (lastUrl) createWindow(lastUrl);
  });
  app.on('web-contents-created', (_event, contents) => {
    contents.setWindowOpenHandler(({ url }) => {
      openExternalSafe(url);
      return { action: 'deny' };
    });
    contents.on('will-navigate', (event, url) => {
      if (isLocalServerUrl(url)) return;
      event.preventDefault();
      openExternalSafe(url);
    });
  });
  app.whenReady().then(async () => {
    buildAppMenu();
    try {
      lastUrl = await startServer();
      if (quitting || !lastUrl) return;
      createWindow(lastUrl);
    } catch (error) {
      const logFile = serverLogFile();
      dialog.showErrorBox('Nori failed to start', `${String(error?.message || error)}\n\nServer log: ${logFile}`);
      app.quit();
    }
  });
}

process.on('exit', killServerSync);
process.on('SIGINT', () => {
  quitting = true;
  stopServer().finally(() => process.exit(0));
});
process.on('SIGTERM', () => {
  quitting = true;
  stopServer().finally(() => process.exit(0));
});
