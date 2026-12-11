'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { unprotect } = require('./headless-config');
const { address, request } = require('./headless-ipc');

function connect(dataDir, timeout) {
  const key = unprotect(fs.readFileSync(path.join(dataDir, 'control.dpapi')));
  return (method, ...args) => request(address(dataDir), key, method, args, timeout);
}
module.exports = { connect };
