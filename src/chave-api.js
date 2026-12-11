'use strict';
// Chave do app no Telegram (api_id/api_hash de my.telegram.org), embutida no build.
// Assim o usuário final só faz login (QR Code ou telefone), igual ao TeleDrive.
// Para definir/trocar: configurar-api.bat (Windows, usuário atual).
const fs = require('fs');
const path = require('path');
const { protect, unprotect } = require('./headless-config');

const ARQ = path.join(__dirname, 'chave-api.dat');

function lerChaveEmbutida(arquivo = ARQ) {
  if (arquivo === ARQ && process.env.TELEDISCO_API_ID && process.env.TELEDISCO_API_HASH) {
    return { apiId: String(process.env.TELEDISCO_API_ID), apiHash: String(process.env.TELEDISCO_API_HASH) };
  }
  try {
    const stored = fs.readFileSync(arquivo, 'utf8').trim();
    if (!stored.startsWith('dp1:')) return null;
    const j = JSON.parse(unprotect(Buffer.from(stored.slice(4), 'base64')).toString('utf8'));
    if (/^\d+$/.test(String(j.apiId)) && /^[a-f0-9]{32}$/i.test(j.apiHash)) return { apiId: String(j.apiId), apiHash: j.apiHash };
  } catch {}
  return null;
}

function gravarChaveEmbutida(apiId, apiHash, destino = ARQ) {
  if (!/^\d{3,12}$/.test(String(apiId)) || !/^[a-f0-9]{32}$/i.test(String(apiHash))) throw new Error('API ID ou API Hash inválido.');
  const encrypted = 'dp1:' + protect(Buffer.from(JSON.stringify({ apiId: String(apiId), apiHash: String(apiHash) }))).toString('base64');
  fs.writeFileSync(destino + '.tmp', encrypted);
  fs.renameSync(destino + '.tmp', destino);
  return destino;
}

module.exports = { lerChaveEmbutida, gravarChaveEmbutida };
