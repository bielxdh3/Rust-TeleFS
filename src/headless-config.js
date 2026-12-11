'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

// Use Windows CurrentUser DPAPI without passing secrets in the command line.
function dpapi(bytes, operation) {
  if (process.platform !== 'win32') throw new Error('DPAPI exige Windows.');
  const script = `$ErrorActionPreference='Stop'; Add-Type -AssemblyName System.Security; $b=[Convert]::FromBase64String([Console]::In.ReadToEnd()); $r=[Security.Cryptography.ProtectedData]::${operation}($b,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser); [Console]::Out.Write([Convert]::ToBase64String($r))`;
  const executable = path.join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const r = spawnSync(executable, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', script], {
    input: Buffer.from(bytes).toString('base64'), encoding: 'utf8', windowsHide: true, timeout: 15000,
  });
  if (r.error || r.status !== 0 || !r.stdout) throw new Error('Falha na proteção DPAPI do Windows.');
  return Buffer.from(r.stdout.trim(), 'base64');
}
const protect = bytes => dpapi(bytes, 'Protect');
const unprotect = bytes => dpapi(bytes, 'Unprotect');
const secretKeys = ['session', 'apiHash', 'chaveCifra'];

function configStore(dir) {
  const file = path.join(dir, 'config.json');
  const cached = new Map();
  function load() {
    let raw;
    for (const candidate of [file, file + '.bak']) {
      try { raw = JSON.parse(fs.readFileSync(candidate, 'utf8')); break; }
      catch (e) { if (e.code !== 'ENOENT' && candidate.endsWith('.bak')) throw e; }
    }
    if (!raw) {
      if (fs.existsSync(file)) throw new Error('Configuração ilegível; arquivo preservado.');
      return {};
    }
    for (const k of secretKeys) {
      if (!raw[k + 'Enc']) continue;
      const encoded = raw[k + 'Enc'];
      if (!encoded.startsWith('dp1:')) throw new Error('Formato legado de segredo; abra o perfil original, sem sobrescrevê-lo.');
      raw[k] = unprotect(Buffer.from(encoded.slice(4), 'base64')).toString('utf8');
      cached.set(k, [raw[k], encoded]);
      delete raw[k + 'Enc'];
    }
    return raw;
  }
  function save(config) {
    const out = { ...config };
    for (const k of secretKeys) {
      if (out[k]) {
        let entry = cached.get(k);
        if (!entry || entry[0] !== out[k]) {
          entry = [out[k], 'dp1:' + protect(Buffer.from(out[k], 'utf8')).toString('base64')];
          cached.set(k, entry);
        }
        out[k + 'Enc'] = entry[1];
      } else {
        delete out[k + 'Enc'];
        cached.delete(k);
      }
      delete out[k];
    }
    const json = JSON.stringify(out, null, 2);
    fs.writeFileSync(file + '.tmp', json);
    fs.renameSync(file + '.tmp', file);
    try { fs.writeFileSync(file + '.bak', json); } catch {}
  }
  return { load, save };
}

module.exports = { protect, unprotect, configStore };
