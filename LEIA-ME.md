# Xerife TeleDisco — notas de desenvolvimento (v0.10.0 beta)

Visão geral, download, prints e como compilar: veja o [README.md](README.md).

## Regras importantes de código

- Nunca use `fs.*Sync` em letras de unidade no processo principal: ele mesmo serve os arquivos da
  unidade e uma chamada síncrona trava tudo (deadlock). Use `fs.promises`.
- A chave do app (`src/chave-api.dat`) é de cada build e **não vai para o repositório**. Gravar com
  `configurar-api.bat` (DPAPI do usuário atual). Nunca usar chaves de apps oficiais do Telegram.
- Nenhum dado pessoal no app publicado: exemplos de telefone sempre `+55 00 00000-0000`.
- `vendor/rclone.exe` e `vendor/winfsp.msi` vão embutidos no .exe, mas não ficam no git.
- Dados do app: instalado → `%APPDATA%\xerife-teledisco\dados`; portátil → `TeleDisco-dados` ao lado do .exe
  (`registro.log` ali ajuda no diagnóstico).

## Comandos

- `rodar.bat` — modo desenvolvimento
- `npm test` — testes (sync, pastas, login/cache, ícones e unidade real com armazenamento falso; esse último precisa do WinFsp)
- `build.bat` — gera `dist\Xerife-TeleDisco-<versão>-instalador.exe` e `-portatil.exe`
- `publicar-github.ps1` — envia código + Release com os dois .exe (nomes fixos para o link "latest")

## Histórico

- **0.10.0 beta** (06/12/2026) — **envio direto**: rclone com `--vfs-cache-mode=off` (testado: Explorador, copy, robocopy, Copy-Item e CopyFileEx funcionam; "minimal" grava tudo no disco porque o Windows abre para leitura+escrita) e o servidor manda o PUT em fluxo para o Telegram (`novoEnvio` em `telegram.js`: SaveFilePart/SaveBigFilePart de 512 KB, 6 em paralelo, sem arquivo temporário; sem Content-Length usa `-1` até o último pedaço). Opção "Com cache no disco" (modo antigo, full) com tamanho e **pasta do cache** escolhíveis; cache de carregamento com tamanho escolhível (0 a 10 GB). **Criptografia opcional** (`src/cifra.js`): AES-256-CTR por arquivo, chave-mestra embrulhada pela senha (scrypt + GCM) em `meta.cifra` do índice, chave guardada no PC via DPAPI (`chaveCifra`); nome no Telegram aleatório `.tdc` e legenda `🔒`. **Agenda da sincronização**: intervalo (5 min a 24 h) ou horário fixo diário. Login salvo mais robusto: segredo que falha ao decifrar é preservado no arquivo, `config.json.bak`, e cifra local AES-GCM se o DPAPI faltar. Aviso de versão de testes no app, README e release. Teste novo `test-envio-cifra.js`.
- **0.9.3** (04/12/2026) — lista "Pastas = canais privados" com nome e status alinhados (CSS `.conv` em `div`). Publicação no GitHub: README com prints, LICENCA.txt, licença do rclone em `vendor/`.
- **0.2.4** (27/11/2026) — lê a chave no layout novo do my.telegram.org; se o app já existe não tenta criar de novo (só 1 por conta); a janela lê o texto da página e fecha sozinha; salva dadosmytg-pagina.txt se não achar a chave (diagnóstico).
- **0.3.0** (28/11/2026) — chave do app embutida em src/chave-api.dat (não vai para o repositório): o app abre direto no login por QR Code/telefone, sem tela de ativação; leitor da página /apps também lê data-value.
- **0.4.0** (28/11/2026) — **Sincronizar**: traz os arquivos de Mensagens Salvas, grupos e canais escolhidos para `\Telegram\<conversa>\<Fotos|Vídeos|Músicas|Documentos|Programas|Compactados|Outros>` sem reenviar nada (a parte guarda `chat` + `msgId`; apagar na unidade nunca apaga a mensagem original). Incremental por `lastId` por conversa, automático a cada 15 min. **Vários computadores**: o índice do canal é mesclado (3 vias, base em `dados\indice-base.json`) a cada 1 min e antes de cada backup; a escolha de conversas vai junto no índice (`meta.sync`). Testes: `test/test-sync.js`.
- **0.5.0** (28/11/2026) — versão para publicar: só login por QR Code ou telefone (sem tela de ativação; removidos my-telegram.js e a janela da página oficial). Exemplos de telefone genéricos (+55 00 00000-0000), prévia do número no login por telefone, sem nenhum dado pessoal no app. Cada pessoa usa a própria conta: canal, índice e sessão ficam só no computador/conta dela.
- **0.6.0** (28/11/2026) — WinFsp 2.2 embutido (`vendor/winfsp.msi`, assinado pela Navimatics; licença em `vendor/LICENSE-winfsp.txt`). O instalador instala o WinFsp se faltar (`build/installer.nsh`); o app (inclusive o portátil) instala sozinho na primeira montagem e tem o botão "Instalar WinFsp", remontando no modo completo.
- **0.7.0** (28/11/2026) — **Pastas = canais privados** (`src/pastas.js`, `meta.pastas` no índice): cada pasta da raiz (menos \Telegram) ganha um canal privado e os arquivos dela vão para ele (subpastas também; parte com `chat` + `dono: true`). Canais privados seus (broadcast, criador, sem @) viram pastas, inclusive os criados pelo celular; envios no canal aparecem na pasta (legenda "📁 /caminho" = enviado pela unidade: só é importado depois de 10 min, no caminho original), apagados no canal saem da pasta, renomear pasta <-> renomear canal, mover arquivo para a pasta encaminha para o canal dela (sem reenviar). Apagar a pasta inteira só desliga (canal fica); "Trazer de volta" na aba Sincronizar. Pastas que já existiam ganham canal na 1ª vez (`meta.pastasMigradas`). Ciclo a cada 2 min; conferência de apagados na sincronização completa (15 min). Teste: `test/test-pastas.js`.
- **0.8.0** (28/11/2026) — **Login salvo de verdade**: o app abre em "reconectando" (status novo) e a tela não inicia o QR nesse meio tempo (antes o QR derrubava a reconexão); QR/telefone usam cliente com sessão vazia sem apagar a salva; sem internet ao ligar, tenta de novo sozinho (5s, 10s… até 30s); só pede login se o Telegram disser que a sessão acabou (`sessaoValida`). Botão "Entrar com outra conta". **Cache de carregamento** (`src/previas.js`, `dados\previas`, máx. 1 GB, apaga os mais antigos): guarda o 1º trecho de 1 MB de cada arquivo e o último dos vídeos; ao listar uma pasta (PROPFIND) busca em lote os dados das mensagens e baixa em segundo plano as prévias de fotos/vídeos/músicas/PDF/Office/exe (3 ao mesmo tempo, pasta aberta primeiro). Botão "Limpar cache de carregamento" em Opções. Teste: `test/test-login-cache.js`.
- **0.9.0** (28/11/2026) — **Ícones e miniaturas rápidos**. Causa da lentidão: o Windows lê ~64 KB de cada arquivo para desenhar o ícone, mas o rclone pedia 16 MB adiantados (`--buffer-size`) e o servidor baixava 4 pedaços em paralelo por arquivo — numa pasta com 30 arquivos, ~120 pedidos ao Telegram ao mesmo tempo. Agora `--buffer-size=1M` e `readRange` começa com 1 pedaço e só acelera para 4 quando a leitura é contínua (cópia/vídeo). `.exe/.dll`: lê o cabeçalho PE e guarda também o pedaço com os ícones (seção de recursos, que em exe grande fica no fim). PDF/Office/EPUB/ZIP guardam o fim. **Pré-carregador** (`src/miniaturas.js`): processo PowerShell separado, prioridade baixa, pede ao Windows (IShellItemImageFactory) as miniaturas/ícones de toda a unidade, 1 por vez; ficam no thumbcache/iconcache do Windows. Pasta aberta passa na frente; progresso em `dados\miniaturas.json`. Opção para desligar em Opções. Teste: `test/test-icones.js`.
- **0.9.1** (28/11/2026) — Downloads do cache de carregamento e do pré-carregador de miniaturas ficam ocultos na tela (só aparece download acima de 8 MB, ou seja, cópia/arquivo aberto de verdade). `Engine._atividadeVisivel`.
- **0.9.2** (28/11/2026) — Ao entrar, `me()` e `ensureChannel()` têm tempo limite (30 s / 60 s): se o Telegram não responder, reconecta e tenta de novo em vez de ficar parado em "Entrando...".

- **0.2.3** (27/11/2026) — criação do app no my.telegram.org igual a um navegador (referer /apps, nomes sem "Tele"), registra a resposta no Registro e, se o Telegram recusar, abre a página oficial dentro do app já logada e preenchida (1 clique em Create application); código não precisa ser digitado de novo.

- **0.2.2** (26/11/2026) — remove o 0 antes do DDD (+55 0 92...), mostra prévia do número antes de enviar, valida número incompleto sem gastar tentativa no Telegram.

- **0.2.1** (26/11/2026) — telefone aceito em qualquer formato (sem DDI assume +55), erro aparece na própria tela e no Registro.

- **0.2.0** (26/11/2026) — login por QR Code (padrão) ou telefone, chave do app embutida,
  montagem automática logo após o login, escolha automática de letra livre.

- **0.1.0** (26/11/2026) — primeira versão: login, canal privado, unidade montada, partes > 2 GB,
  backup do índice no canal, bandeja, instalador + portátil.
