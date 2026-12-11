'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { connect } = require('../src/headless-client');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'td-service-'));
  const root = path.join(__dirname, '..');
  const proc = spawn(process.execPath, [path.join(root, 'headless.js')], {
    env: { ...process.env, TELEDISCO_DATA_DIR: dir, TEMP: dir, TMP: dir },
    stdio: 'inherit', windowsHide: true,
  });
  const exit = once(proc, 'exit');
  try {
    const keyPath = path.join(dir, 'control.dpapi');
    const deadline = Date.now() + 60000;
    while (Date.now() < deadline && !fs.existsSync(keyPath) && proc.exitCode === null) await pause(250);
    assert.ok(fs.existsSync(keyPath), 'service starts without Electron or an account');
    const client = connect(dir, 10000);
    const state = await client('estado');
    assert.equal(state.status, 'desconectado');
    assert.equal((await client('opcoes')).miniaturas, false);
    assert.equal((await client('snapshot')).state.status, 'desconectado');
    await assert.rejects(client('not-a-method'), /não disponível/);
    assert.equal(await client('stop', false), true);
    assert.deepEqual(await exit, [0, null]);
    console.log('OK: real Node-only process, state, options, allowlist, graceful shutdown');
  } finally {
    if (proc.exitCode === null && proc.signalCode === null) { proc.kill(); await exit.catch(() => {}); }
    fs.rmSync(dir, { recursive: true, force: true });
  }
})().catch(e => { console.error(e); process.exitCode = 1; });
