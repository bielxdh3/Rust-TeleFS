# Decisoes tecnicas — Stage 0 (spikes)

Data: 2026-12-11. Escopo: tres provas de conceito em `spikes/` (crates isoladas, fora do workspace). Nada foi testado com conta real do Telegram. Fonte das regras de API: paginas oficiais `core.telegram.org/api/files`, `/api/errors`, `/api/qr-login`, `/api/config` (lidas em 2026-12-11) e o codigo das crates no cache do cargo.

## 1. Telegram MTProto — `spikes/telegram`

**Escolha:** `grammers-client` / `-session` / `-mtsender` / `-tl-types` **0.12.0** (08/11/2026), licenca **MIT OR Apache-2.0** (todas as 6 crates do grupo). Repositorio em codeberg.org/Lonami/grammers. Atividade: 0.9 (fev), 0.10 (jul), 0.11 (out), 0.12 (nov/2026); ~340 mil downloads. Pre-1.0: cada minor pode quebrar API (fixar `=0.12.0`). `invoke` cru e declarado fora da garantia de semver.

**Verificado compilando (`cargo build/test`, sem rede):**

| Requisito | Resultado |
|---|---|
| Telefone + codigo + 2FA | Embutido: `request_login_code`, `sign_in`, `check_password` (SRP feito pela crate). `SignInError::PasswordRequired` leva ao 2FA. |
| QR login | **Nao embutido.** Feito por `invoke` cru: `auth.ExportLoginToken{api_id, api_hash, except_ids}` -> `LoginToken::Token` (URL `tg://login?token=<base64url>`, renovar a cada ~30 s), `MigrateTo{dc_id, token}` -> `invoke_in_dc(dc, ImportLoginToken)`, `Success`. O gatilho `updateLoginToken` chega por `SenderPool.updates` (`UpdatesLike::Updates` contendo `Update::LoginToken`); helper `is_login_token_update`. Tudo em `api.rs`. |
| Sessao sob nosso controle | **Sim.** `Session` e um trait; a feature `sqlite-storage` (libsql, C) pode ficar desligada (`default-features=false`). Implementamos `MemSession` sobre `SessionData` e, com a feature `serde`, serializamos em bytes (JSON, ~550 B) -> DPAPI (`CryptProtectData`, entropia propria) -> arquivo nosso. Teste real no spike: round-trip OK, entropia errada falha. Chaves de auth nunca vao a disco em claro. |
| Criar canal privado / achar mensagem | `channels.CreateChannel{broadcast:true}` por `invoke` cru (nao ha wrapper); `PeerRef` montado de `Channel.id + access_hash`. Mensagem: `get_messages_by_id(peer, ids)` (canal usa `channels.getMessages`). |
| Upload em partes e envio como documento | `upload_stream`: partes de **512 KiB**, 4 workers, `saveFilePart` ate 10 MiB (com MD5) e `saveBigFilePart` acima. `InputMessage::new().file(up)` envia como documento. **Sem checagem de limite** na crate: validamos antes (`ranges::upload_plan`). |
| Download por faixa | `iter_download` so avanca em sequencia (chunk 4 KiB..512 KiB, multiplo de 4 KiB) e **sem opcao `precise`**. Para leitura aleatoria usamos `upload.GetFile` cru (`api::get_cell`) em celulas fixas de 512 KiB (`ranges::plan_fetches`). |
| FILE_MIGRATE | Tratado na crate no `iter_download`; no nosso `get_cell` tambem (re-invoca em `invoke_in_dc`). `AUTH_KEY_UNREGISTERED` em outro DC: a crate usa `copy_auth_to_dc` (privada); no nosso caminho cru basta `auth.exportAuthorization` + `importAuthorization` por `invoke`. |
| CDN | `cdn_supported:false` sempre; o servidor so redireciona se aceitarmos. A crate da `panic!` se vier `CdnRedirect`; tratamos como erro. Nao implementar CDN. |
| FILE_REFERENCE_EXPIRED / _INVALID | **Nao tratado** pela crate (TODO no codigo). Workaround: `classify()` devolve `RefreshFileReference`; o transfer layer refaz `fetch_message(canal, msg_id)` e repete com o `file_reference` novo. Guardar sempre (canal, msg_id) junto da referencia. A crate remove numeros do nome do erro, entao `FILE_REFERENCE_%d_INVALID` cai no mesmo caso. |
| FLOOD_WAIT | `FLOOD_WAIT_X` e `FLOOD_PREMIUM_WAIT_X` viram `RpcError{code:420,name,value:Some(X)}`. Politica padrao `AutoSleep` (1 tentativa, ate 60 s, I/O como flood de 1 s) fica em `ConnectionParams.retry_policy`; vamos usar politica propria (esperas maiores com fila pausada e UI informada). |
| Reconexao | Conexoes sao criadas sob demanda por DC; ao cair, a tarefa termina, e a proxima requisicao reconecta. Pedidos em voo falham com `Io` (retry imediato e valido); o evento `UpdatesLike::ConnectionClosed` avisa o agent. Sem keepalive/backoff proprio: o agent deve ter backoff exponencial. Proxy SOCKS5 opcional (feature `proxy`). |

**Regras exatas de alinhamento (api/files, conferidas):**
- **Upload:** todas as partes com o mesmo tamanho; `part_size % 1024 == 0` e `524288 % part_size == 0`; so a ultima pode ser menor. Maximo 512 KiB por parte. Partes: `upload_max_fileparts_default = 4000`, `_premium = 8000` (appConfig) => arquivo maximo **2.097.152.000 B (~1,95 GiB)** e **~3,9 GiB** premium (nao 2/4 GiB redondos). `saveBigFilePart` quando o arquivo passa de 10 MB. Erros: `FILE_PARTS_INVALID`, `FILE_PART_INVALID`, `FILE_PART_TOO_BIG`, `FILE_PART_EMPTY`, `FILE_PART_SIZE_INVALID`, `FILE_PART_SIZE_CHANGED`, `FILE_PART_X_MISSING` (repetir a parte), `FLOOD_PREMIUM_WAIT_X`.
- **Download sem `precise`:** `offset % 4096 == 0`, `limit % 4096 == 0`, `1 MiB % limit == 0`. **Com `precise`:** offset e limit multiplos de 1024 e `limit <= 1 MiB`. Em qualquer caso a requisicao nao pode cruzar fronteira de 1 MiB (`offset/1MiB == (offset+limit-1)/1MiB`). Paralelismo: ate `small_queue_max_active_operations_count = 5` (arquivos < 20 MB) e `large_queue... = 2` por DC. Integridade opcional: `upload.getFileHashes` (SHA-256 por faixa).
- Testes unitarios no spike (`cargo test`, 5 testes OK) cobrem: limites de upload, regras de `GetFile` (validas e invalidas), cobertura exata do plano de leitura para varios offsets, classificacao de erros e base64url.

**Riscos:** (1) API pre-1.0 instavel; (2) QR/canal/ref expirada dependem de TL cru (acompanhar o layer, fixar versao); (3) `panic!` na crate em respostas inesperadas (CDN, mensagens) -> isolar numa tarefa/`catch_unwind`; (4) regras de uso da API: `api_id/api_hash` proprios (my.telegram.org), respeitar FLOOD_WAIT e os termos; (5) nao validado com conta real nem com timeouts de rede reais.

## 2. WinFsp sem a crate GPL — `spikes/winfsp`

**Escolha:** binding proprio, **zero dependencias** (so `std` + externs Win32 declarados a mao: `LoadLibraryW`, `GetProcAddress`, `RegGetValueW`, SDDL). `ffi.rs` declara `FSP_FSCTL_VOLUME_PARAMS` (504 B), `VOLUME_INFO` (88), `FILE_INFO` (72), `DIR_INFO` (104) e `FSP_FILE_SYSTEM_INTERFACE` (64 ponteiros, ordem do cabecalho) com `const assert` de tamanho; carrega `winfsp-x64.dll` em tempo de execucao a partir de `HKLM\SOFTWARE\WOW6432Node\WinFsp\InstallDir` (sem dependencia de link: o app abre e pode explicar "instale o WinFsp"). WinFsp instalado: 2.2 (`FspVersion`). A crate `winfsp` (GPL-3.0, sem a excecao) fica descartada.

**Licenca (leitura de `C:\Program Files (x86)\WinFsp\License.txt`):** GPLv3 **com excecao FLOSS**: permite *linkar* com `winfsp-*.dll` e redistribuir o instalador oficial sem alteracao, **desde que** o nosso software (1) seja distribuido sob licenca que satisfaca a Open Source Definition/Free Software Definition, (2) mostre na interface e na documentacao o aviso "WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos" com link do repositorio, (3) nao seja linkado nem distribuido junto de software proprietario. Carregar a DLL dinamicamente continua sendo "linkar" para esse fim, e o driver instalado a parte nao muda isso. **Consequencia para o projeto:** Rust-TeleFS precisa de licenca OSI (MIT/Apache-2.0/GPL...) para usar a excecao; o `LICENCA.txt` do legado e restritivo e **nao** serve de base. Sem licenca OSI, so com licenca comercial do autor do WinFsp. Decisao pendente do dono: escolher a licenca do Rust-TeleFS antes de distribuir. Os layouts vieram dos cabecalhos publicos (`winfsp.h`, `fsctl.h`); nao ha codigo do WinFsp nem da crate GPL copiado. O driver segue em uso pelo legado (T:); o spike nunca tocou nele.

**Observado manualmente (uma execucao de `cargo run --release`, usuario comum, sem admin; sem log salvo. A prova reproduzivel e a suite `crates/fs/tests/mount.rs`, que so roda de verdade onde o WinFsp esta instalado):** cria o volume, monta em letra livre escolhida pelo proprio WinFsp (`"*:"` -> Y:/Z:; **nao** `"*"`, que da `STATUS_OBJECT_NAME_INVALID`), lista e le `hello.txt` (42 bytes) por `std::fs` e por `cmd /c dir` + `type`, desmonta (`StopDispatcher` + `Delete`) e sai com codigo 0 em ~0,6 s. Saida real: `std::fs list Y:\ -> ["hello.txt"]`, `read -> "Hello from the Rust-TeleFS WinFsp spike!"`, `unmounted; exists=false`. Em uma execucao anterior (antes da correcao acima) o PowerShell (`Get-ChildItem` + `ReadAllText`) tambem listou e leu o arquivo (`hello.txt 42 ReadOnly`). Binario release do spike: 270 KB.

**Achados (importantes para o Stage 3):**
1. `FspFileSystemOpCreate` (fsop.c) responde `STATUS_INVALID_DEVICE_REQUEST` a **todo** open se `Create`/`CreateEx`, `Open` e `Overwrite`/`OverwriteEx` nao estiverem todos preenchidos, mesmo em volume somente leitura (descoberto por log de depuracao `FspDebugLogSetHandle` + `FspFileSystemSetDebugLogF`). Stubs devolvendo `STATUS_MEDIA_WRITE_PROTECTED` resolvem.
2. `PostCleanup`/Close: sem `FlushAndPurgeOnCleanup` (bit 14 de `VolumeParams`) o Close do arquivo lido ficava pendente na cache do kernel no momento do `Delete`; com a flag, abre/fecha ficam balanceados (5/5 no log).
3. Diretorio: `FspFileSystemAcquire/Fill/Release/ReadDirectoryBuffer` com `Marker == NULL` => reset; registro `DIR_INFO` de tamanho variavel alinhado em 8.
4. **Causa raiz do travamento/heap corruption (resolvido):** o spike devolvia um `Handle` novo por `Open` sem ligar `UmFileContextIsUserContext2` (bit 16 de `VolumeParams.Flags0`). No contrato do WinFsp (winfsp.h, `FSP_FILE_SYSTEM`) o `FileContext` padrao e o *no do arquivo*: abrir o mesmo nome deve devolver o mesmo ponteiro enquanto o arquivo estiver aberto; so com a flag o ponteiro vira descritor por abertura. Com aberturas sobrepostas do mesmo nome, `Close` liberava um ponteiro que o kernel tratava como compartilhado (double free / uso apos liberar). Nao era problema do PowerShell em si: ele so abre arquivo e diretorio de forma sobreposta. Evidencia (estresse em-processo, hoje proibido pela secao 7): 8 threads x 40 aberturas duplas do mesmo arquivo + `read_dir`, sem a flag: travou (processo preso, mesmo padrao dos zumbis anteriores) e, no crate `telefs-fs`, saiu com `0xC0000374` (STATUS_HEAP_CORRUPTION); com a flag: 5 execucoes seguidas `rc=0` e desmonta limpo (`SPIKE_STRESS=1`). Obs.: neste ambiente o `powershell.exe` filho nem inicia (trava ate com `'hello'`, sem volume montado), entao o cliente PowerShell nao pode ser exercitado aqui; a corrida e reproduzida com threads do `std::fs`.
5. Interface completa a implementar depois: `Cleanup` (delete-on-close), `Write`, `SetFileSize`, `Rename`, `SetBasicInfo`, `Flush`, `GetSecurity`, `CanDelete`, reparse points opcionais; SD de verdade em vez do fixo SDDL somente leitura.

**Riscos:** driver de terceiros GPL (licenca do projeto); instabilidade do item 4; WinFsp 2.x muda `FSP_FILE_SYSTEM_INTERFACE` so por adicao (Reserved[31]), mas manter os `assert` de tamanho nos testes.

## 3. UI — `spikes/ui`

**Escolha:** `eframe`/`egui` **0.38.0** (01/12/2026), **MIT OR Apache-2.0**; `tray-icon` **0.28.0** (MIT OR Apache-2.0, tauri-apps, usa `muda`); `windows-sys` **0.101** (MIT OR Apache-2.0).

**Resultados (release, `opt-level=s`, lto, strip, panic=abort, esta maquina, DPI 100%):**

| | glow (OpenGL) | wgpu |
|---|---|---|
| Binario | **4,15 MB** | 7,33 MB |
| CPU em janela ociosa de 3 s | 31 ms (~1%) | 93 ms |
| Abre/fecha sozinho (`--selftest`) | ok, 4,4 s total com 3 s de medicao | ok |

- Repaint reativo: egui so redesenha com entrada ou `request_repaint*`; na janela ociosa os 7-8 quadros vieram do nosso proprio timer de 500 ms de teste (um app real sem timer fica em ~0).
- DPI: `pixels_per_point` = 1,00 aqui (monitor a 100%); egui acompanha o fator do winit (nao validado com escala 150%/200% nesta maquina). Tema: `ctx.theme()` = Dark (segue o tema do sistema). AccessKit: ligado por padrao (`accesskit` + `accesskit_winit` na arvore); leitor de tela nao foi testado.
- Bandeja: `TrayIconBuilder` com icone RGBA criado no callback do eframe (thread principal) -> ok. Menu/eventos exigem tratar `MenuEvent` no loop; nao feito (fora do spike).
- Instancia unica: mutex nomeado `Local\...` via `CreateMutexW` + `ERROR_ALREADY_EXISTS` -> segunda tentativa bloqueada (testado no mesmo processo). Falta o aviso a instancia existente (named pipe do IPC do agent).
- Autostart: `RegSetKeyValueW`/`RegGetValueW`/`RegDeleteKeyValueW` em `HKCU\...\Run` com valor de teste `TeleFSSpikeAutostartTest`: gravou, leu e apagou (conferido, chave limpa). Opt-in no produto.
- **Recomendacao:** glow (menor e mais leve); wgpu fica como alternativa se OpenGL falhar em algum PC (RDP/VM). API 0.38: `App::ui(&mut Ui, &mut Frame)` (nao mais `update`).

**Riscos:** egui desenha seus proprios controles (nao Win32); revisar UX/acessibilidade com leitor de tela real no Stage 6; OpenGL depende do driver de video.

## 4. Lista final recomendada de dependencias (Stage 0)

| Uso | Crate | Versao | Licenca |
|---|---|---|---|
| MTProto | grammers-client, -session (`default-features=false`, `serde`), -mtsender, -tl-types | =0.12.0 | MIT OR Apache-2.0 |
| Async | tokio | 1.x | MIT |
| Serializacao da sessao | serde, serde_json | 1.x | MIT OR Apache-2.0 |
| Win32 (DPAPI, registro, mutex, tempos) | windows-sys | 0.101 | MIT OR Apache-2.0 |
| UI | eframe (glow + accesskit) | =0.38.0 | MIT OR Apache-2.0 |
| Bandeja | tray-icon | =0.28.0 | MIT OR Apache-2.0 |
| WinFsp | binding proprio (`ffi.rs`), DLL carregada em runtime | WinFsp 2.x instalado a parte | GPLv3 + excecao FLOSS (exige licenca OSI no projeto) |
| Evitar | crate `winfsp`, `winfsp-sys` | — | GPL-3.0 |
| Evitar | grammers `sqlite-storage` (libsql) | — | trazer C desnecessario |

`cargo deny`/`cargo audit` nao foram rodados (nao instalados; sem instalar aplicativos). Rodar no Stage 1 sobre o workspace.

## 5. Bloqueios e pendencias

1. ~~Licenca do Rust-TeleFS~~ **Decidido (dono, 11/12/2026): MIT.** Ver secao 8.
2. Processos `spike-winfsp.exe` presos (PIDs 17992, 38592) ficam como zumbis ate reiniciar o Windows; causa raiz do travamento descrita no item 2.4.
3. Nao validado: login real (QR/2FA), upload/download reais, FLOOD_WAIT real, escala de DPI > 100%, leitor de tela, montagem em diretorio.

## 6. Limitacoes conhecidas do adaptador WinFsp (Stage 3)

- **Datas e atributos:** `SetBasicInfo` aceita e ignora (devolve os valores reais); copiadores que preservam data de modificacao nao a preservam. Depende de `set_times` no core.
- **Seguranca:** o volume tem um descritor fixo (dono = usuario atual; acesso total para ele, SYSTEM e Administradores) e `VP_PERSISTENT_ACLS` ligado para o WinFsp **impor** esse descritor; `SetSecurity` nao existe, entao alterar permissoes (aba Seguranca, `icacls`) nao e suportado: nada e persistido e o resultado depende do cliente (falha para usuario comum, ficou sem efeito no runner elevado do CI). A flag fica ligada de proposito: desligar liberaria o acesso a outros usuarios locais.
- **Diretorios abertos:** a enumeracao e por caminho; se outro handle renomear um diretorio aberto, `ReadDirectory`/`GetFileInfo` desse handle falham ate reabrir. Depende de listar/consultar por `NodeId` no core.
- **Spikes (`spikes/`)** ficam fora do workspace e do CI de proposito (codigo de prova de conceito, dependencias pesadas); nada deles e distribuido.
- **Compatibilidade WinFsp:** os layouts seguem o `winfsp.h` do WinFsp 2.x (instalado: 2.2). O slot 32 da interface (`DispatcherStopped`) so existe a partir do 2.0; o adaptador nunca o preenche, entao em versoes antigas o slot seria apenas `Reserved` (zero).

## 7. Regras obrigatorias para montar volumes (spikes e testes)

Origem: processos presos de testes antigos deixaram letras de unidade mortas na maquina do dono.

1. **Nunca montar em letra de unidade** (`X:`, `*:`): so em diretorio dentro do `target` do worktree. O spike e o host de testes recusam letras.
2. **O processo que serve o volume nunca faz I/O no proprio volume.** Se o dispatcher parar, a thread cliente fica presa no kernel esperando uma requisicao que o servidor morto nunca responde, e o processo vira impossivel de matar (TerminateProcess nao conclui). Por isso o spike agora so monta e espera; quem lista e le e um cliente externo (cmd, PowerShell, Explorer). Os testes de `telefs-fs` rodam o volume em um processo filho (`telefs-fs-host`) e fazem a parte de cliente no processo de teste.
3. **Watchdog de 30 s** em todo processo que monta: desmonta e sai; se o desmonte nao terminar em 10 s, `TerminateProcess` em si mesmo. O pai mata o filho no timeout.
4. **`IrpTimeout` minimo (60 s)** nos volumes de teste, para o driver desistir de um servidor morto.
5. O stress de aberturas sobrepostas (`SPIKE_STRESS`) saiu do spike (era I/O no proprio volume); a regressao equivalente esta em `crates/fs/tests/mount.rs`, rodando contra o processo filho.

## 8. Licenca do projeto (decidido)

O dono confirmou em 11/12/2026 que o Rust-TeleFS e licenciado sob **MIT** (`license = "MIT"` no workspace). Isso fecha a pendencia da secao 5 (item 1) e o finding ESC-07 da revisao do PR #4.

- MIT e uma licenca OSI/FSF-livre, entao a primeira condicao da excecao FLOSS do WinFsp (secao 2) esta atendida: podemos carregar `winfsp-x64.dll` e redistribuir o instalador oficial sem alteracao.
- **Ainda obrigatorio (etapa de distribuicao):** mostrar na interface e na documentacao para o usuario o aviso "WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos" com o link do repositorio do WinFsp (<https://github.com/winfsp/winfsp>), e nao distribuir junto de software proprietario.
- O `LICENSE` (MIT) da raiz ja existe em `main` (entrou pelo PR #1); este branch e anterior a ele e o recebe quando `rust/reconstrucao` sincronizar com `main`. Nao adicionar um segundo arquivo. O `LICENCA.txt` legado nao vale para o codigo novo.
