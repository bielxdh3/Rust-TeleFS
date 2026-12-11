'use strict';
const path = require('node:path');
const fs = require('node:fs');
const { spawn } = require('node:child_process');
const { Engine } = require('./engine');
const { winfspInstalled } = require('./mount');
const { configStore } = require('./headless-config');

function createController({ dataDir, vendorDir, onStop, EngineClass = Engine }) {
  const store = configStore(dataDir);
  const config = store.load();
  let lastError = null, errorId = 0, mounting, installing, stopping = false;
  function log(line) {
    const file = path.join(dataDir, 'registro.log');
    try { if (fs.statSync(file).size > 1024 * 1024) fs.renameSync(file, file + '.1'); } catch {}
    try { fs.appendFileSync(file, line + '\r\n'); } catch {}
  }
  const engine = new EngineClass({ dataDir, rclonePath: path.join(vendorDir, 'rclone.exe'),
    config, saveConfig: c => store.save(c), log });
  const report = e => { lastError = { id: ++errorId, message: e.message || String(e) }; engine.log('Erro:', lastError.message); };
  let resume;
  async function installWinfsp() {
    if (winfspInstalled()) return true;
    const msi = path.join(vendorDir, 'winfsp.msi');
    if (!fs.existsSync(msi)) return false;
    if (!installing) installing = new Promise(resolve => {
      const proc = spawn(path.join(process.env.SystemRoot, 'System32', 'msiexec.exe'), ['/i', msi, '/passive', '/norestart'], { windowsHide: false });
      proc.once('error', () => resolve(false)); proc.once('exit', () => resolve(winfspInstalled()));
    }).finally(() => { installing = null; });
    return installing;
  }
  async function mount(letter) {
    if (mounting) return mounting;
    if (engine.mounter.letter) return engine.state();
    mounting = (async () => {
      if (!winfspInstalled() && !config.winfspPerguntado) {
        config.winfspPerguntado = true; store.save(config); await installWinfsp();
      }
      return engine.mount(letter);
    })().finally(() => { mounting = null; });
    return mounting;
  }
  const busy = () => !!(engine.server && [...engine.server.active.values()].some(a => a.type === 'enviando' || a.type === 'recebendo'));
  const methods = new Map([
    ['estado', () => engine.state()],
    ['snapshot', () => ({ state: engine.state(), error: lastError })],
    ['enviarCodigo', phone => engine.sendCode(phone)],
    ['entrar', code => engine.signIn(code)],
    ['senha', pw => engine.checkPassword(pw)],
    ['qrIniciar', () => { engine.startQr().catch(report); return true; }],
    ['qrCancelar', () => engine.cancelQr()],
    ['pararReconexao', () => engine.pararReconexao()],
    ['limparPrevias', () => engine.limparPrevias()],
    ['montar', letter => mount(letter)],
    ['desmontar', async () => { if (mounting) await mounting; return engine.unmount(); }],
    ['instalarWinfsp', async () => {
      if (!await installWinfsp()) throw new Error('WinFsp não instalado.');
      if (engine.mounter.letter && engine.mounter.mode !== 'rclone') {
        const letter = engine.mounter.letter; await engine.unmount(); await mount(letter);
      }
      return true;
    }],
    ['letras', () => engine.refreshLetters()],
    ['backup', () => engine.backupNow()],
    ['conversas', () => engine.listarConversas()],
    ['salvarSync', options => engine.salvarSync(options)],
    ['sincronizar', () => { engine.sincronizar().catch(report); return true; }],
    ['buscarMudancas', () => engine.buscarMudancas()],
    ['reativarPasta', key => engine.reativarPasta(key)],
    ['sair', async () => { if (mounting) await mounting; return engine.logout(); }],
    ['opcoes', () => ({
      autoMount: config.autoMount !== false, cacheSizeGB: config.cacheSizeGB || 10,
      miniaturas: config.miniaturas === true, modoEnvio: config.modoEnvio === 'cache' ? 'cache' : 'direto',
      cachePreviasMB: engine._limitePrevias(), pastaCache: engine._pastaCache(), pastaCachePadrao: !config.pastaCache, portable: true,
    })],
    ['salvarOpcoes', async o => {
      if ('autoMount' in o) config.autoMount = !!o.autoMount;
      if ('cacheSizeGB' in o) engine.setCacheSize(o.cacheSizeGB);
      if ('miniaturas' in o) engine.setMiniaturas(o.miniaturas);
      store.save(config);
      const remount = engine.setOpcoesCache({ modoEnvio: o.modoEnvio, cachePreviasMB: o.cachePreviasMB, pastaCache: o.pastaCache });
      if (remount) {
        if (busy()) return { remontar: 'depois' };
        const letter = engine.mounter.letter; await engine.unmount(); await mount(letter);
        return { remontar: 'feito' };
      }
      return true;
    }],
    ['cifraLigar', pw => engine.ligarCifra(pw)],
    ['cifraDesligar', () => engine.desligarCifra()],
    ['cifraDesbloquear', pw => engine.desbloquearCifra(pw)],
    ['cifraTrocar', (old, next) => engine.trocarSenhaCifra(old, next)],
    ['stop', async force => {
      if (!force && busy()) return false;
      stopping = true;
      engine.cancelQr();
      engine.pararReconexao();
      if (resume) await resume;
      if (mounting) await mounting.catch(() => {});
      await engine.shutdown();
      if (engine.tg) await engine.tg.disconnect();
      onStop();
      return true;
    }],
  ]);
  return {
    start() {
      engine.onLoggedIn = () => { if (!stopping && config.autoMount !== false) mount().then(() => engine.refreshLetters()).catch(report); };
      engine.refreshLetters().catch(report);
      resume = engine.resume().catch(report);
    },
    async dispatch(method, args) {
      if (stopping || !methods.has(method)) throw new Error('Operação não disponível.');
      return methods.get(method)(...args);
    },
  };
}
module.exports = { createController };
