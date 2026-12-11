'use strict';
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { protect } = require('./src/headless-config');
const { address, serve } = require('./src/headless-ipc');
const { createController } = require('./src/headless-controller');

async function main() {
  const dataDir = path.resolve(process.env.TELEDISCO_DATA_DIR || path.join(__dirname, 'dados', 'headless'));
  fs.mkdirSync(dataDir, { recursive: true });
  const key = crypto.randomBytes(32);
  const protectedKey = protect(key);
  let controller;
  const server = await serve(address(dataDir), key, (method, args) => {
    if (!controller) throw new Error('Serviço iniciando.');
    return controller.dispatch(method, args);
  });
  try {
    controller = createController({ dataDir, vendorDir: path.join(__dirname, 'vendor'), onStop: () => {
      server.close(() => process.exit(0));
    } });
    const file = path.join(dataDir, 'control.dpapi');
    fs.writeFileSync(file + '.tmp', protectedKey);
    fs.renameSync(file + '.tmp', file);
    controller.start();
  } catch (e) {
    server.close(); throw e;
  }
}
main().catch(e => { console.error(e.message); process.exitCode = 1; });
