'use strict';
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');

async function run() {
  const app = new EventEmitter();
  const windows = [];
  let tray, guard, external = 0, resumed = 0;
  const ipc = new Map();
  class Window extends EventEmitter {
    constructor() {
      super();
      this.webContents = Object.assign(new EventEmitter(), { send() {}, setWindowOpenHandler(fn) { this.openHandler = fn; } });
      windows.push(this);
    }
    loadFile() {}
    show() {}
    focus() {}
    isDestroyed() { return this.destroyed === true; }
    close() {
      let prevented = false;
      this.emit('close', { preventDefault() { prevented = true; } });
      if (!prevented) { this.destroyed = true; this.emit('closed'); }
    }
  }
  class Tray extends EventEmitter {
    constructor() { super(); tray = this; }
    setToolTip() {}
    setContextMenu() {}
    displayBalloon() {}
  }
  Object.assign(app, {
    requestSingleInstanceLock: () => true, getPath: () => __dirname, getVersion: () => 'test',
    isPackaged: false, whenReady: () => Promise.resolve(), setAppUserModelId() {},
    commandLine: { appendSwitch() {} }, disableHardwareAcceleration() {}, setPath() {}, getLoginItemSettings: () => ({}),
  });
  const electron = {
    app, BrowserWindow: Window, Tray, Menu: { buildFromTemplate: x => x },
    ipcMain: { handle: (name, fn) => ipc.set(name, fn) },
    safeStorage: { isEncryptionAvailable: () => true },
    nativeImage: { createFromPath: () => ({}) },
    shell: { openExternal: () => external++ },
    session: { defaultSession: { webRequest: { onBeforeRequest: fn => { guard = fn; } } } },
  };
  class Engine {
    state() { return { status: 'conectado' }; }
    refreshLetters() {}
    _limitePrevias() { return 1024; }
    _pastaCache() { return __dirname; }
    async resume() { resumed++; }
  }
  const fakeFs = { mkdirSync() {}, appendFileSync() {}, writeFileSync() {}, renameSync() {},
    statSync: () => ({ size: 0 }), readFileSync: () => '{}' };
  const file = path.join(__dirname, '..', 'main.js');
  vm.runInNewContext(fs.readFileSync(file, 'utf8'), {
    require: name => ({ electron, fs: fakeFs, './src/engine': { Engine }, './src/mount': {} })[name] || require(name),
    __dirname: path.dirname(file), process: { argv: ['electron', '.', '--oculto'], env: {} }, console,
  }, { filename: file });
  await new Promise(setImmediate);
  assert.equal(resumed, 1, 'engine still resumes');
  assert.equal(windows.length, 0, 'hidden startup must not create a renderer');
  assert.equal((await ipc.get('opcoes')()).data.miniaturas, false, 'global thumbnail preload must be opt-in');
  assert.equal(guard, undefined, 'hidden startup must not initialize the renderer network session');
  tray.emit('click');
  assert.equal(windows.length, 1);
  assert.equal(windows[0].webContents.openHandler({ url: 'https://example.com' }).action, 'deny');
  windows[0].close();
  assert.equal(windows[0].isDestroyed(), true, 'closing frees renderer');
  assert.equal(external, 0, 'no promotional navigation');
  assert.equal(ipc.has('abrirLink'), false);
  app.emit('second-instance');
  assert.equal(windows.length, 2, 'UI reopens on demand');
  assert.equal(resumed, 1, 'UI must not restart the engine');
  for (const url of ['https://example.com', 'http://localhost:8080', 'wss://example.com', 'file:///local.html', 'data:image/png;base64,AA']) {
    guard({ url }, ({ cancel }) => assert.equal(cancel, !/^(file:|data:)/.test(url), url));
  }
  console.log('OK: background, window lifecycle, external links and renderer network guard');
}
run().catch(e => { console.error(e); process.exitCode = 1; });
