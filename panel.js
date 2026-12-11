'use strict';
const { app, BrowserWindow, ipcMain, shell, dialog, session } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const { connect } = require('./src/headless-client');
const dataDir = path.resolve(process.env.TELEDISCO_DATA_DIR || path.join(__dirname, 'dados', 'headless'));
const uiDir = path.join(dataDir, 'ui');
const node = process.env.TELEDISCO_NODE_EXE;
const trayExe = path.join(__dirname, 'build', 'teledisco-tray.exe');
const loginSettings = () => ({ path: trayExe, args: [node, __dirname, dataDir] });
fs.mkdirSync(uiDir, { recursive: true });
app.setPath('userData', uiDir);
app.setPath('sessionData', uiDir);
app.commandLine.appendSwitch('disable-background-networking');
app.disableHardwareAcceleration();
let win, timer, call, lastError = 0, polling = false, loaded = false, closing = false;
if (!app.requestSingleInstanceLock()) { app.quit(); return; }
app.on('second-instance', () => { if (loaded && win && !win.isDestroyed()) { win.show(); win.focus(); } });
app.on('window-all-closed', () => app.quit());
app.on('before-quit', () => { closing = true; clearInterval(timer); });

function register(name, fn) {
  ipcMain.handle(name, async (event, ...args) => {
    if (!win || event.sender !== win.webContents || event.senderFrame !== win.webContents.mainFrame) return { ok: false, error: 'Interface não autorizada.' };
    try { return { ok: true, data: await fn(...args) }; }
    catch (e) { return { ok: false, error: e.message }; }
  });
}
const remoteMethods = ['estado', 'enviarCodigo', 'entrar', 'senha', 'qrIniciar', 'qrCancelar', 'pararReconexao',
  'limparPrevias', 'montar', 'desmontar', 'instalarWinfsp', 'letras', 'backup', 'conversas', 'salvarSync',
  'sincronizar', 'buscarMudancas', 'reativarPasta', 'sair', 'cifraLigar', 'cifraDesligar', 'cifraDesbloquear', 'cifraTrocar'];
for (const name of remoteMethods) register(name, (...args) => call(name, ...args));
register('abrirUnidade', async () => {
  const state = await call('estado');
  if (state.mounted && /^[A-Z]$/.test(state.mounted.letter)) return shell.openPath(state.mounted.letter + ':\\');
});
register('abrirDados', () => shell.openPath(dataDir));
register('opcoes', async () => ({ ...await call('opcoes'), autoStart: !!node && app.getLoginItemSettings(loginSettings()).openAtLogin }));
register('salvarOpcoes', async options => {
  if ('autoStart' in options) {
    if (!node || !fs.existsSync(trayExe)) {
      if (options.autoStart) throw new Error('Compile o componente da bandeja para iniciar com o Windows.');
    } else app.setLoginItemSettings({ ...loginSettings(), openAtLogin: !!options.autoStart });
  }
  const { autoStart, ...rest } = options;
  return call('salvarOpcoes', rest);
});
register('escolherPastaCache', async () => {
  const state = await call('estado');
  const r = await dialog.showOpenDialog(win, { title: 'Pasta do cache do TeleDisco', properties: ['openDirectory', 'createDirectory'], defaultPath: state.pastaCache });
  if (r.canceled || !r.filePaths[0]) return null;
  const p = r.filePaths[0];
  if (state.mounted && p.toUpperCase().startsWith(state.mounted.letter + ':')) throw new Error('O cache não pode ficar na unidade virtual.');
  return path.join(p, 'TeleDisco-cache');
});

async function poll() {
  if (polling || !win || win.isDestroyed()) return;
  polling = true;
  try {
    const update = await call('snapshot');
    if (!win || win.isDestroyed()) return;
    win.webContents.send('estado', update.state);
    if (update.error && update.error.id > lastError) {
      lastError = update.error.id;
      win.webContents.send('erro', update.error.message);
    }
  } catch (e) {
    clearInterval(timer);
    const detail = e && e.message ? e.message : String(e);
    try { fs.appendFileSync(path.join(dataDir, 'ui-error.log'), `[${new Date().toISOString()}] ${detail}\r\n`); } catch {}
    if (win && !win.isDestroyed()) dialog.showErrorBox('TeleDisco', `O serviço local ficou indisponível. Abra o TeleDisco novamente.\n\nDetalhe: ${detail}`);
    app.quit();
  } finally { polling = false; }
}
app.whenReady().then(async () => {
  call = connect(dataDir);
  await call('estado');
  session.defaultSession.webRequest.onBeforeRequest((details, callback) => callback({ cancel: !/^(file:|data:|blob:|about:)/i.test(details.url) }));
  win = new BrowserWindow({
    width: 1040, height: 700, minWidth: 760, minHeight: 540, backgroundColor: '#070b12',
    show: false,
    title: 'Xerife TeleDisco', icon: path.join(__dirname, 'assets', 'icon.ico'), autoHideMenuBar: true,
    webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true, nodeIntegration: false, sandbox: true, spellcheck: false },
  });
  win.on('closed', () => { closing = true; });
  win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
  win.webContents.on('will-navigate', e => e.preventDefault());
  await win.loadFile(path.join(__dirname, 'renderer', 'index.html'));
  if (closing || win.isDestroyed()) return;
  loaded = true;
  win.show();
  timer = setInterval(poll, 1000);
  poll();
}).catch(e => { if (!closing && !(win && win.isDestroyed())) dialog.showErrorBox('TeleDisco', e.message); app.quit(); });
