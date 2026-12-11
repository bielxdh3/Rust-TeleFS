# Rust TeleFS — plano de reconstrução independente em Rust

Data: 2026-12-11 | Estado: planejamento, não implementação
Base de requisitos: checkout local, HEAD 0c70b44 (TeleDisco 0.10.0). Destino: fork bielxdh3/Rust-TeleFS, branch main.
Plataforma inicial: Windows 11 x64; manter Windows 10 como alvo de compatibilidade a verificar.

## 1. Mandato e limites

Criar um novo aplicativo de armazenamento virtual via Telegram, implementado independentemente, com toda a lógica própria e toda a interface escritas em Rust. Sem Electron, Node.js, JavaScript, HTML/CSS, Tauri, WebView, PowerShell, helper C# ou rclone na arquitetura final. Dependências nativas do sistema e o driver WinFsp são permitidos: não se pretende reescrever Windows, driver, criptografia ou MTProto. Sem servidor próprio, telemetria ou serviços externos além do Telegram.
Não converter linha a linha nem copiar módulos, testes, assets ou textos protegidos para a nova implementação. Registrar os requisitos de comportamento e implementar a partir de especificações públicas e testes novos. Manter a fork própria com histórico e autoria originais intactos. Não remover nem alterar o legado, dados reais ou unidade T: durante o planejamento.
O arquivo LICENCA.txt do legado contém copyright e permissões restritas, apesar de package.json declarar MIT. Não presumir licença permissiva. O presente plano não concede direitos sobre o código anterior. Verificar licenças das dependências e autorização para qualquer eventual reutilização antes de distribuir. Commits com coautoria real; push para a main da fork própria e para o espelho local, nunca para o upstream. Não publicar binários derivados sem esclarecer as permissões.

## 2. Inventário funcional do checkout

| Área | Evidência no checkout | Requisito independente |
|---|---|---|
| Sessão | engine.js, telegram.js, chave-api.js, headless-config.js | QR, telefone/código, 2FA, sessão persistente, reconexão e logout |
| Unidade | mount.js, webdav.js, engine.js | letra configurável, montagem automática, listar/criar/ler/escrever/mover/copiar/renomear/excluir, leitura por intervalo |
| Armazenamento | telegram.js, index-store.js | canal privado escolhido/criado explicitamente, partes para arquivos grandes, catálogo local/remoto, restauração |
| Transferências | webdav.js, telegram.js, mount.js | streaming, modo direto e modo cache, progresso, cancelamento, retomada de operações recuperáveis |
| Cache | mount.js, previas.js, miniaturas.js | pasta e limite configuráveis, padrão proposto 10 GB em E: nesta máquina; prévias opcionais/desligadas por padrão |
| Sincronização | sync.js, pastas.js, engine.js | importar apenas conversas escolhidas, agenda, categorização, mapeamento opcional de pastas/canais, múltiplos PCs e conflitos |
| Criptografia | cifra.js, engine.js | proteção local de sessão e opção de criptografar conteúdo antes do upload; recuperação mediante senha |
| Operação | launcher.js, headless.js, headless-*, panel.js, build/tray.cs | serviço por usuário independente da janela, bandeja, autostart opt-in, painel de estado e logs |
| Empacotamento | package.json, build/installer.nsh | instalador e modo portátil, diagnóstico de driver, desinstalação sem apagar conteúdo |

O legado usa canal privado e índice JSON fixado remotamente; o sistema novo não precisa repetir esse formato. A documentação legada promete espaço ilimitado, mas o novo produto deve explicar limites do Telegram, rede, políticas e ausência de garantia de backup. Não criar canais de toda a conta, importar conversas ou remover mensagens sem ação explícita.

## 3. Arquitetura proposta

Um workspace Cargo, dois executáveis Rust (teledisco.exe UI/bandeja e teledisco-agent.exe motor por usuário), três crates/módulos inicialmente: core, agent, desktop. Manter componentes como módulos antes de criar crates adicionais.
Explorer -> WinFsp (driver de terceiros) -> adaptador filesystem Rust -> core (catálogo/cache/fila) -> adaptador MTProto Rust -> Telegram.
UI Rust -> IPC local autenticado pelo usuário -> agent. Fechar UI não interrompe transferências; encerrar agente com flush e desmontagem coordenados.
- Rust stable, Cargo.lock, target x86_64-pc-windows-msvc; Tokio para I/O e tarefas limitadas. Sem polling agressivo ou chamadas de rede na thread visual.
- Interface: eframe/egui em modo desktop nativo, sem WebView e sem DSL externa; windows-rs para integração Win32, tray, autostart, DPI e DPAPI. Egui desenha os próprios controles, não é toolkit Win32; se revisão UX exigir controles genuínos do Windows, avaliar windows-rs sem mudar o core. Claude fará o desenho/implementação visual em Rust, não o motor.
- Filesystem: WinFsp diretamente com binding Rust; a crate winfsp é GPL-3.0 e precisa de decisão de compatibilidade antes da adoção. Avaliar licenciamento do driver/binding e alternativas legalmente compatíveis; não presumir MIT. Não escrever driver de kernel próprio. Validar operações em filesystem local simulado antes de Telegram.
- Telegram: grammers-client como candidato MTProto nativo Rust; confirmar versão, manutenção, licença e cobertura de QR/2FA, downloads por faixa, upload em partes, referência de arquivo expirada e reconexão. QR pode exigir chamadas públicas MTProto não encapsuladas. Não usar chave de app de terceiros nem implementar criptografia de transporte. Respeitar FLOOD_WAIT, limites e termos.
- Persistência: SQLite (rusqlite) para índice, fila, versão, transações e referências de partes; formato remoto novo, versionado, independente do legado; snapshots verificáveis e recuperação de falhas. SQLite é biblioteca nativa externa, não código de aplicação em outra linguagem. Usar IDs estáveis; nomes Windows validados, comparação case-insensitive, caminhos normalizados, sem traversal.
- Segurança: DPAPI direto via windows-rs, vinculado ao usuário, sem shell. IPC named pipe restrito ao SID do usuário, sem portas abertas e com mensagens versionadas/limitadas. Sem segredos em logs, argumentos, Git ou relatórios; app_id próprio. Minimizar unsafe a FFI revisada.
- Criptografia opcional: AEAD por bloco (ex. AES-GCM ou XChaCha20-Poly1305 com biblioteca auditada), nonces únicos e metadados autenticados; chave-mestra aleatória, Argon2id para derivação da senha e encapsulamento autenticado, DPAPI para segredo local. Leitura por faixa verifica os blocos antes de retornar. Não reproduzir o esquema CTR sem autenticação do legado.

## 4. Contratos essenciais

Filesystem: open/create/read(offset,len)/write(offset,bytes)/flush/close/list/rename/delete/stat/truncate; suporte a sobrescrita, handles simultâneos, nomes reservados, colisão de caixa, arquivos grandes e semântica de exclusão. Mapear erros reais para NTSTATUS. Chamadas demoradas não bloqueiam interface nem seguram lock global; cancelar e limitar concorrência.
Cache: staging persistente, journal transacional e estados staged/queued/uploading/remote-confirmed/failed. A confirmação local não significa persistência remota. Nunca expulsar dados sujos; bloquear novas gravações com erro claro ao faltar espaço. Limite configurável, LRU apenas para dados limpos, recuperação após reinício. Modo direto sem cache persistente só para operações suportadas; não prometer escrita aleatória sem staging. Modo padrão com cache. Mostrar pendências, velocidade, retries e bytes confirmados.
Telegram: segmentos abaixo do limite aplicável à conta, streaming sem manter arquivo inteiro na RAM; hashes e tamanhos validados; confirmar mensagem antes de publicar catálogo. Repetições não duplicam registros visíveis; reconciliar uploads incompletos. Exclusão lógica primeiro, remoção remota só quando segura, sem apagar mensagens compartilhadas ou de conversas importadas.
Sincronização: catálogo remoto versionado, restauração read-only antes de escrita; conflitos de dois PCs mantêm ambas versões quando necessário. Tombstones e referências compartilhadas protegidas; tolerar rede intermitente, snapshot inválido, referências expiradas e remoção externa. Não tratar Telegram como armazenamento transacional forte: testar concorrência e documentar limitações.
Migração: nova sessão e canal novo por padrão; importar dados antigos somente por exportação explícita ou API documentada, com cópia de segurança, verificação de hash e prévia. Nunca copiar chaves, sessão, canal ou índice automaticamente; jamais excluir dados legados. Se necessário, criar importador separado após auditoria de formato/licença e autorização.

## 5. Entrega em etapas, com dependências e gates

0. Especificação e fundação: congelar baseline local, preparar workspace Rust na fork própria, AGENTS, Cargo workspace, decisão de licenças e prova mínima de build. Validar grammers QR/2FA e WinFsp em adaptadores mínimos sem dados reais; resolver bloqueios de licença antes de congelar escolhas.
1. Core local: contratos storage/filesystem, mock storage, SQLite, caminhos, journal, cache, fila, hashes. Gate: CRUD e invariantes, limites, rollback, crash recovery e concorrência em testes.
2. Telegram: autenticação, sessão protegida, descoberta explícita do canal, upload/download segmentados, backoff, cancelamento, snapshot remoto. Gate: testes com mock, erros e retry; QR/2FA e autenticação real só quando o usuário optar por conta/canal de teste.
3. Unidade Windows: integração WinFsp direta, montagem configurável, read/write, rename/copy/delete, truncate/flush, desmontagem e erros Windows. Gate: integração automatizada com backend simulado, sem mexer na T: ativa; eventual teste local em letra livre é opcional e controlado.
4. Cache e integridade: gravação assíncrona durável, modo direto, edição aleatória, retomada, reconciliação, leitura por range, criptografia autenticada. Gate: falha no meio de upload, queda de rede, encerramento abrupto, disco cheio, corrupção, cancelamento e troca de senha; nenhum dado pendente descartado silenciosamente.
5. Sincronização: catálogo remoto e restauração, importação selecionada, agenda, pastas/canais, conflitos multi-PC. Gate: dois clientes simulados, operações repetidas, renomeação simultânea, exclusão e recuperação. Nenhuma varredura invasiva de conversas.
6. Agent e desktop: IPC, autostart opt-in, tray, sessão persistente, estado do serviço e eventos. Claude desenha UI original em Rust: tela de unidades (estado/letra/montar/desmontar), transferências, sincronização, opções de cache/criptografia, conta e diagnóstico. QR/telefone/2FA com estados claros; teclado, foco, contraste, DPI, tema claro/escuro, progresso sem congelar; sem copiar visual/ativos antigos. Fechar janela não derruba agent.
7. Distribuição: binários release x64, instalador e portátil, verificação de WinFsp, atualização/rollback e desinstalação sem excluir dados. Não empacotar segredos; avisos de licenças de terceiros e dependências auditadas. Não prometer portable sem driver instalado.
8. Paridade e transição: matriz funcional completa, baseline comparativa com legado, review independente e findings tratados; migração opcional depois de evidência suficiente. Manter legado como rollback até aceite; não desligar nem substituir a unidade do usuário por conta própria. Publicação de releases permanece fora de escopo.

## 6. Qualidade e desempenho

Medir baseline real antes de estabelecer números definitivos: RAM total do agent+UI, CPU em repouso, inicialização a frio, latência de listar/abrir, tempo para primeira resposta, taxa de cópia local e taxa de upload remoto separadas, espaço usado pelo cache, memória máxima em transferência grande. Comparar mesmo PC, cache e rede; não inventar ganhos. Meta proposta: eliminar processos Node/Electron/PowerShell/rclone, minimizar memória/CPU ociosa, não travar Explorer nem UI e limitar consumo por tamanho de buffer, não tamanho do arquivo.
Testes Rust novos: unitários, integração com mocks, property tests para nomes/intervalos, falhas injetadas na fila e catálogo, testes de segurança de IPC/segredos, testes de autenticação simulada, recovery e concorrência. Usar cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings, cargo test --workspace e cargo build --release; auditoria de dependências/licenças (cargo audit/deny) conforme aplicável. Gates não são substituídos por prints. Bugs: RED -> GREEN. Sem staging ou VM obrigatória. Review de arquitetura, filesystem e dados, segurança, UX/acessibilidade; tratar findings antes de aceite.
As 11 suítes JS existentes são apenas um mapa de comportamento (chave-api, background, panel, headless, headless-service, envio-cifra, sync, pastas, login-cache, icones, drive); reescrever cenários, não copiar código. Transferência real e operação com conta Telegram não foram validadas nesta tarefa e não são pré-condição para concluir o planejamento.

## 7. Referências e decisões pendentes

- WinFsp bindings/API: https://docs.rs/winfsp/latest/winfsp/ ; licença do binding: https://docs.rs/crate/winfsp/latest
- Grammers: https://docs.rs/grammers-client/latest/grammers_client/ ; API: https://core.telegram.org/api
- Telegram API terms: https://core.telegram.org/api/terms ; errors: https://core.telegram.org/api/errors
- GUI Rust: https://docs.rs/egui/latest/egui/
- DPAPI: https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata
- Escolhas propostas pelo planejador (não decisões já aprovadas pelo usuário): egui/eframe, SQLite, dois executáveis, formato novo, cache padrão e dependências candidatas. Confirmar compatibilidade de licença, QR/2FA e capacidade do filesystem antes da implementação.
- Não há licença final escolhida, versão final de dependências fixada, benchmarks medidos ou auditoria jurídica concluída. Este arquivo é um plano executável, não certificação de independência nem implementação concluída.
