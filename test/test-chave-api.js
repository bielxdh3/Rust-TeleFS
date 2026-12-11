'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { unprotect } = require('../src/headless-config');
const { gravarChaveEmbutida, lerChaveEmbutida } = require('../src/chave-api');
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'teledisco-api-'));
const file = path.join(dir, 'chave-api.dat');
const key = { apiId: '1234567', apiHash: '0123456789abcdef0123456789abcdef' };
try {
  gravarChaveEmbutida(key.apiId, key.apiHash, file);
  const stored = fs.readFileSync(file, 'utf8');
  assert.ok(stored.startsWith('dp1:'), 'API key must be protected by DPAPI');
  assert.deepEqual(JSON.parse(unprotect(Buffer.from(stored.slice(4), 'base64'))), key);
  assert.deepEqual(lerChaveEmbutida(file), key);
  assert.throws(() => gravarChaveEmbutida('bad', 'bad', file));
  assert.deepEqual(lerChaveEmbutida(file), key);
  fs.writeFileSync(file, 'invalid');
  assert.equal(lerChaveEmbutida(file), null);
  assert.equal(fs.readFileSync(file, 'utf8'), 'invalid');
  console.log('API key DPAPI test passed');
} finally { fs.rmSync(dir, { recursive: true, force: true }); }
