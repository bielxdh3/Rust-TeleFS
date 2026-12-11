'use strict';
const net = require('node:net');
const crypto = require('node:crypto');
const path = require('node:path');

const MAX = 16 * 1024 * 1024;
function address(dir) {
  const id = crypto.createHash('sha256').update(path.resolve(dir).toLowerCase()).digest('hex').slice(0, 32);
  return '\\\\.\\pipe\\teledisco-' + id;
}
function seal(key, context, value) {
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv('aes-256-gcm', key, iv);
  cipher.setAAD(Buffer.from(context));
  return Buffer.concat([iv, cipher.update(JSON.stringify(value), 'utf8'), cipher.final(), cipher.getAuthTag()]).toString('base64');
}
function open(key, context, line) {
  const b = Buffer.from(line, 'base64');
  if (b.length < 28) throw new Error('Mensagem inválida');
  const cipher = crypto.createDecipheriv('aes-256-gcm', key, b.subarray(0, 12));
  cipher.setAAD(Buffer.from(context));
  cipher.setAuthTag(b.subarray(-16));
  return JSON.parse(Buffer.concat([cipher.update(b.subarray(12, -16)), cipher.final()]).toString('utf8'));
}
function readLine(socket) {
  return new Promise((resolve, reject) => {
    let data = '';
    function cleanup() { socket.off('data', onData); socket.off('close', onClose); socket.off('error', onError); }
    function fail(e) { cleanup(); reject(e); }
    function onClose() { fail(new Error('Conexão local encerrada')); }
    function onError(e) { fail(e); }
    function onData(chunk) {
      data += chunk.toString('ascii');
      if (data.length > MAX) { fail(new Error('Mensagem local excede limite')); return; }
      const i = data.indexOf('\n');
      if (i < 0) return;
      if (i !== data.length - 1) { fail(new Error('Mensagem local inválida')); return; }
      cleanup(); resolve(data.slice(0, i));
    }
    socket.on('data', onData); socket.once('close', onClose); socket.once('error', onError);
  });
}

function serve(pipe, key, dispatch) {
  const server = net.createServer(socket => {
    socket.on('error', () => {});
    socket.setTimeout(10000, () => socket.destroy());
    const challenge = crypto.randomBytes(32).toString('hex');
    (async () => {
      const incoming = readLine(socket);
      socket.write(challenge + '\n');
      const msg = open(key, challenge + ':request', await incoming);
      if (!msg || typeof msg.method !== 'string' || !Array.isArray(msg.args)) throw new Error('Mensagem inválida');
      socket.setTimeout(300000);
      let result;
      try { result = { ok: true, data: await dispatch(msg.method, msg.args) }; }
      catch (e) { result = { ok: false, error: e.message || String(e) }; }
      socket.end(seal(key, challenge + ':response', result) + '\n');
    })().catch(() => socket.destroy());
  });
  server.maxConnections = 32;
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(pipe, () => { server.removeListener('error', reject); resolve(server); });
  });
}

async function request(pipe, key, method, args = [], timeout = 300000) {
  const socket = net.createConnection(pipe);
  socket.on('error', () => {});
  socket.setTimeout(timeout, () => socket.destroy());
  try {
    const challenge = await readLine(socket);
    if (!/^[a-f0-9]{64}$/.test(challenge)) throw new Error('Desafio local inválido');
    const incoming = readLine(socket);
    socket.write(seal(key, challenge + ':request', { method, args }) + '\n');
    const r = open(key, challenge + ':response', await incoming);
    if (!r.ok) throw new Error(r.error);
    return r.data;
  } finally { socket.destroy(); }
}

module.exports = { address, serve, request };
