'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { protect, unprotect, configStore } = require('../src/headless-config');
const { serve, request, address } = require('../src/headless-ipc');

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'td-headless-'));
  let server;
  try {
    const key = crypto.randomBytes(32);
    assert.deepEqual(unprotect(protect(key)), key, 'Windows DPAPI roundtrip');
    const store = configStore(dir);
    store.save({ session: 'fake-session', apiHash: 'fake-hash', chaveCifra: 'fake-key', letter: 'T' });
    const raw = fs.readFileSync(path.join(dir, 'config.json'), 'utf8');
    assert.ok(!raw.includes('fake-session') && !raw.includes('fake-hash') && !raw.includes('fake-key'));
    assert.equal(store.load().session, 'fake-session');
    const legacy = path.join(dir, 'legacy');
    fs.mkdirSync(legacy);
    fs.writeFileSync(path.join(legacy, 'config.json'), JSON.stringify({ sessionEnc: 'legacy-format' }));
    assert.throws(() => configStore(legacy).load(), /legad|DPAPI/i);
    let calls = 0;
    server = await serve(address(dir), key, async (method, args) => {
      calls++;
      if (method !== 'echo') throw new Error('unknown method');
      return args;
    });
    assert.deepEqual(await request(address(dir), key, 'echo', ['test']), ['test']);
    await assert.rejects(request(address(dir), crypto.randomBytes(32), 'echo', ['secret']));
    assert.equal(calls, 1, 'invalid authentication never reaches controller');
    await assert.rejects(serve(address(dir), key, async () => null), /EADDRINUSE|EACCES/);
    await assert.rejects(request(address(dir), key, 'unknown', []), /unknown method/);
    assert.equal(calls, 2);
    console.log('OK: DPAPI, protected configuration, authenticated IPC, singleton');
  } finally {
    if (server) await new Promise(resolve => server.close(resolve));
    fs.rmSync(dir, { recursive: true, force: true });
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
