'use strict';
const assert = require('assert');
const { DriveServer } = require('../src/webdav');

const logs = [];
const server = new DriveServer({ index: {}, storage: {}, log: (...args) => logs.push(args.join(' ')) });
const response = () => ({
  headersSent: false,
  writeHead(status, headers) { this.status = status; this.headers = headers; },
  end(body) { this.body = body; },
});

const internal = new Error('private internal detail');
const failedResponse = response();
server._fail(failedResponse, internal);
assert.strictEqual(failedResponse.status, 500);
assert.strictEqual(failedResponse.body, 'Erro interno');
assert.ok(logs.some((line) => line.includes(internal.message)), 'the internal detail stays in the local log');

const missing = Object.assign(new Error('Arquivo não encontrado'), { code: 'ENOENT' });
const clientResponse = response();
server._fail(clientResponse, missing);
assert.strictEqual(clientResponse.status, 404);
assert.strictEqual(clientResponse.body, missing.message);

console.log('WebDAV error response regression test passed');
