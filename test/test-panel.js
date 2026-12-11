'use strict';
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

async function scenario(closeDuringLoad, pollFailure = false) {
  let window, resolveLoad, rejectLoad, timerCallback, shown = 0, errors = 0, quits = 0, errorMessage = '';
  const app = Object.assign(new EventEmitter(), {
    setPath() {}, commandLine: { appendSwitch() {} }, disableHardwareAcceleration() {},
    requestSingleInstanceLock: () => true, whenReady: () => Promise.resolve(), quit() { quits++; },
  });
  class Window extends EventEmitter {
    constructor(options) {
      super(); window = this; this.options = options; this.destroyed = false;
      this.webContents = Object.assign(new EventEmitter(), { setWindowOpenHandler() {}, send() {} });
    }
    show() { shown++; }
    focus() {}
    isDestroyed() { return this.destroyed; }
    loadFile() { return new Promise((resolve, reject) => { resolveLoad = resolve; rejectLoad = reject; }); }
  }
  const electron = { app, BrowserWindow: Window, ipcMain: { handle() {} }, shell: {},
    dialog: { showErrorBox(_title, message) { errors++; errorMessage = message; } },
    session: { defaultSession: { webRequest: { onBeforeRequest() {} } } } };
  const file = path.join(__dirname, '..', 'panel.js');
  vm.runInNewContext('(function(){' + fs.readFileSync(file, 'utf8') + '\n})()', {
    require: name => ({ electron, 'node:fs': { mkdirSync() {} },
      './src/headless-client': { connect: () => async method => {
        if (pollFailure && method === 'snapshot') throw new Error('IPC_UNAVAILABLE');
        return {};
      } } })[name] || require(name),
    process: { env: {} }, __dirname: path.dirname(file), setInterval: fn => { timerCallback = fn; return 1; }, clearInterval() {},
  });
  await new Promise(setImmediate);
  assert.equal(window.options.show, false, 'panel must not become visible before loading');
  app.emit('second-instance');
  assert.equal(shown, 0, 'second launch must not reveal unfinished panel');
  if (closeDuringLoad) {
    window.destroyed = true;
    window.emit('closed');
    app.emit('window-all-closed');
    rejectLoad(new Error('ERR_FAILED (-2) loading file'));
    await new Promise(setImmediate);
    assert.equal(errors, 0, 'closing during initial load must not show a false error dialog');
    assert.ok(quits);
  } else {
    resolveLoad();
    await new Promise(setImmediate);
    assert.equal(shown, 1, 'panel shows after successful loading');
    assert.equal(errors, pollFailure ? 1 : 0);
    if (pollFailure) {
      assert.match(errorMessage, /IPC_UNAVAILABLE/, 'service error should expose the actual IPC failure');
    }
  }
}

(async () => {
  await scenario(false);
  await scenario(true);
  await scenario(false, true);
  console.log('OK: panel readiness and close during loading');
})().catch(e => { console.error(e); process.exitCode = 1; });
