// Recebe a chave pelo stdin local, sem expor o segredo na linha de comando.
const fs = require('node:fs');
const { gravarChaveEmbutida, lerChaveEmbutida } = require('../src/chave-api');
try {
  if (process.argv.length !== 2 || process.stdin.isTTY) throw new Error();
  const { apiId, apiHash } = JSON.parse(fs.readFileSync(0, 'utf8'));
  const file = gravarChaveEmbutida(apiId, apiHash);
  const saved = lerChaveEmbutida(file);
  if (!saved || saved.apiId !== String(apiId) || saved.apiHash !== apiHash) throw new Error();
  console.log('Chave protegida pelo Windows e verificada.');
} catch {
  console.error('Nao foi possivel configurar a chave. Confira os valores e tente novamente.');
  process.exit(1);
}
