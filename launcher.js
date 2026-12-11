'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { connect } = require('./src/headless-client');

const root = __dirname;
const dataDir = path.resolve(process.env.TELEDISCO_DATA_DIR || path.join(root, 'dados', 'headless'));
const temp = path.join(dataDir, 'tmp');
fs.mkdirSync(temp, { recursive: true });
process.env.TEMP = process.env.TMP = temp;
const env = { ...process.env, TELEDISCO_DATA_DIR: dataDir, TELEDISCO_NODE_EXE: process.execPath, TEMP: temp, TMP: temp };
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

async function existing(strict = false) {
  try {
    const call = connect(dataDir, 2000);
    await call('estado');
    return connect(dataDir);
  } catch (e) {
    if (strict && !['ENOENT', 'ECONNREFUSED'].includes(e.code)) throw e;
    return null;
  }
}
function startProcess(executable, args, options = {}) {
  const p = spawn(executable, args, { cwd: root, env, detached: true, windowsHide: true, stdio: 'ignore', ...options });
  return new Promise((resolve, reject) => {
    p.once('error', reject);
    p.once('spawn', () => { p.unref(); resolve(); });
  });
}
async function ensureService() {
  let call = await existing();
  if (call) return call;
  fs.mkdirSync(temp, { recursive: true });
  const fd = fs.openSync(path.join(dataDir, 'startup.log'), 'a');
  try {
    await startProcess(process.execPath, [path.join(root, 'headless.js')], { stdio: ['ignore', fd, fd] });
  } finally { fs.closeSync(fd); }
  const deadline = Date.now() + 60000;
  while (Date.now() < deadline) {
    await sleep(250);
    if ((call = await existing())) return call;
  }
  throw new Error('Serviço indisponível. Consulte startup.log na pasta de dados.');
}

async function main() {
  const args = new Set(process.argv.slice(2));
  if (args.has('--stop') || args.has('--force-stop')) {
    const call = await existing(true);
    if (call && !await call('stop', args.has('--force-stop'))) process.exitCode = 2;
    return;
  }
  if (args.has('--status') || args.has('--mount') || args.has('--unmount') || args.has('--open-drive')) {
    const call = await existing(true);
    if (!call) throw new Error('O TeleDisco não está em execução.');
    if (args.has('--status')) console.log(JSON.stringify(await call('estado')));
    else if (args.has('--mount')) await call('montar');
    else if (args.has('--unmount')) await call('desmontar');
    else {
      const state = await call('estado');
      if (!state.mounted || !/^[A-Z]$/.test(state.mounted.letter)) throw new Error('Unidade desmontada.');
      await startProcess(path.join(process.env.SystemRoot, 'explorer.exe'), [state.mounted.letter + ':\\'], { windowsHide: false });
    }
    return;
  }
  let electron;
  if (!args.has('--oculto')) {
    const bundled = path.join(root, 'vendor', 'electron', 'electron.exe');
    electron = fs.existsSync(bundled) ? bundled : require('electron');
  }
  await ensureService();
  const tray = path.join(root, 'build', 'teledisco-tray.exe');
  if (!args.has('--no-tray') && fs.existsSync(tray)) await startProcess(tray, [process.execPath, root, dataDir]);
  if (electron) await startProcess(electron, [path.join(root, 'panel.js')], { windowsHide: false });
}
main().catch(e => { console.error(e.message); process.exitCode = 1; });
