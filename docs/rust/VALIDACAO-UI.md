# Validação visual da interface desktop

Validação da janela real do TeleFS (egui, crate `crates/ui`, binário `telefs`) no Windows, a partir de `origin/rust/reconstrucao` (1d180d3).

## Como foi feito

- Binário compilado em debug e aberto de verdade (janela do Windows), não só os testes de árvore.
- Sem Telegram, sem WinFsp real e sem montar nada: o agente foi trocado pelo `FakeAgent` em memória, servido no pipe do usuário pelo exemplo novo `crates/ui/examples/fake_agent.rs` (`fresh`, `demo` ou `2fa`). Nenhuma letra de unidade, nenhum dado antigo e nenhuma conta foram usados. O botão "Open in Explorer" não foi acionado.
- Capturas em `docs/rust/evidencias-ui/` (nome = tela, tamanho, tema). Prefixo `antes-` = como estava antes das correções.
- Tamanhos: 1280x800 e 800x600 (pixels físicos da janela; a janela mínima declarada é 860x620, as capturas de 800 forçam abaixo disso). Temas claro e escuro (o escuro vem de "System"). Escala: 100% e 150% (controle "Interface size" do próprio app; a escala do Windows estava em 96 DPI e não foi trocada).
- Telas alcançadas: agente indisponível, login por QR, login por telefone, Drives, Transfers, Sync & backup, Settings, Diagnostics.

## Teclado

- Tab percorre a janela na ordem: Quit, os cinco itens do menu lateral, conteúdo da página. O foco aparece com anel visível (captura `login-phone-800x600-dark.png`: Tab, Tab, Enter troca para "Use phone number" e o foco fica visível).
- Ctrl+1 a Ctrl+5 trocam de página (conferido nas cinco páginas, a cada captura).
- Clique do mouse nos itens do menu conferido na janela real depois da correção do menu lateral.

## Leitor de tela (NVDA portátil, mudo, log nível 12)

Lido o log (`Speaking ...`) ao navegar com Tab: Quit, Drives, Transfers, Sync & backup, Settings, Diagnostics, Sign out…, "Add drive", "Drive settings", "Open in Explorer", "Unmount", "Turn encryption on", "Remove", "Mount" (todos como botão); "Filter conversations" (campo de edição, com o texto de dica); "Theme" (caixa de combinação, valor Dark); "Interface size" (deslizante e botão de rotação); "Keep TeleFS in the notification area" (botão de alternância, pressionado). Todos os controles alcançados têm nome.

## Bugs encontrados e corrigidos (teste primeiro, depois a correção, no mesmo commit)

| # | Problema visto na janela real | Correção | Teste |
|---|---|---|---|
| 1 | Cartão "Agent unavailable" e cartão de login ignoravam o limite de 500/640 px e esticavam por toda a janela, com os botões colados à esquerda | `ui.scope` com `set_max_width` por fora do cartão | `offline_card_keeps_its_maximum_width_and_stays_centered`, `login_card_keeps_its_maximum_width` |
| 2 | Cartões-resumo (Drives e Transfers): o primeiro ocupava a linha toda, os outros sumiam num vazio abaixo e os cartões de drive passavam da borda direita (botão "Drive settings" e "Remove" cortados) | largura explícita (um terço) e layout com quebra alinhado ao topo | `drive_summary_cards_sit_together_without_a_gap`, `drive_card_actions_stay_inside_a_narrow_window` |
| 3 | Texto bruto do Windows no cartão: "O sistema não pode encontrar o arquivo especificado. (os error 2)" | agente ausente vira "The TeleFS agent is not running." | `a_missing_agent_pipe_is_explained_in_plain_english` |
| 4 | "Interface size" aparecia duas vezes (rótulo antes do controle e texto do próprio deslizante) | removido o rótulo duplicado | `interface_size_is_labelled_once` |
| 5 | Selo de falhas em Transfers dizia "12.0 MB bytes" (unidade repetida) | passa a dizer "12.0 MB failed" | `transfer_summary_does_not_repeat_the_byte_unit` |
| 6 | Menu lateral não rolava: com escala 150% ou janela baixa, "Sign out…" ficava fora da tela e inalcançável; o fundo do menu também parava no meio da janela | menu lateral dentro de `ScrollArea` com a altura real do painel | `sidebar_sign_out_is_reachable_in_a_short_window` (o teste existente de navegação por clique pegou uma primeira versão errada da correção) |

| 7 | Diálogos de senha de criptografia diziam "At least 8 characters", mas o núcleo (`crypto::create_key`) aceita 6 | `MIN_PASSWORD` passa a 6 e o texto sai de `forms::password_hint()` | `password_rule_matches_the_core_minimum_of_six`, `encryption_dialog_hint_states_the_real_minimum` |
| 8 | Formulário de novo drive sugeria a letra T: | sugestão padrão é a pasta `%USERPROFILE%\TeleFS` (nenhuma letra preenchida) | `a_new_drive_is_offered_a_folder_not_a_drive_letter` |
| 9 | Botões do cartão "Agent unavailable" ficavam à esquerda num cartão centralizado | botões centralizados | `offline_card_buttons_are_centered` |

Observações honestas sobre os testes: o item 2 (alinhamento ao topo dos três cartões) foi conferido à mão na janela real; o teste de layout do kittest passa também com o layout antigo, então ele cobre a largura e a ausência de vazio, não o desalinhamento vertical. Os itens 1, 2 (largura), 3, 4, 5 e 6 foram vistos falhando antes da correção. Nos itens 7 a 9 os testes de regra (7 e 8) foram vistos falhando; o de centralização (9) e o do texto do diálogo (7) não foram reexecutados sem a correção. O núcleo guarda o mínimo de 6 como literal (não exposto), por isso a UI repete o valor em `MIN_PASSWORD`.

## O que ficou como está (pequeno, não corrigido)

- O aviso azul de "Automatic catalog history" tem uma folga extra embaixo.
- O nome do item de menu da última página é "Diagnostics" (a página e o atalho Ctrl+5 funcionam; só difere do nome "About" usado no código).

## O que não foi validado

- Login e Telegram reais, WinFsp real, montagem de unidade, bandeja do sistema (ícone e menu), autostart do Windows, instância única entre dois processos.
- Escala do Windows a 150% (usado o controle "Interface size" do app como substituto); telas com dois monitores de DPI diferentes.
- Telas de diálogo (adicionar drive, desbloquear, restaurar), erro de login e senha em duas etapas (`2fa`): não capturadas.
- Leitura do estado "selecionado" dos itens do menu e dos selos pelo NVDA; navegação por setas dentro do menu.
- Janela mínima declarada (860x620) com NVDA; as capturas de 800x600 estão abaixo desse mínimo.
