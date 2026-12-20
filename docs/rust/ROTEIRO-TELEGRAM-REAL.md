# Roteiro para testar o TeleFS (Rust) com Telegram de verdade

Este roteiro é para você rodar sozinho. Até agora tudo foi testado com um Telegram de mentira (simulado). Aqui a gente confere o que só a conta real mostra: limites do Telegram, rede, reinício do PC e restauração em outro "PC".

Tempo: cerca de 1 hora. Use só arquivos que você pode perder.

## Regras de segurança (leia antes)

- **Nunca use a letra `T:`** nem outra letra de unidade. Monte sempre em uma **pasta**. A tela de nova unidade sugere a letra `T:` quando ela está livre: **não aceite**, apague a letra e digite o caminho da pasta.
- O teste usa uma pasta de dados só dele: `E:\TeleFS-Teste`.
- Se puder, use uma **conta de teste do Telegram**. Se for a sua conta, saiba que o app cria **um canal privado** por unidade e não lê nem mexe nas suas outras conversas.
- **Não cole em chat, e-mail ou GitHub**: `api_hash`, código de login, senha 2FA, número de telefone, arquivos da pasta `secrets` ou da pasta de sessão. Quando eu pedir material, é só o que está na seção "O que me mandar".

## 1. Preparar (uma vez)

1. Instale o **WinFsp** (driver que cria a pasta virtual): baixe o MSI oficial em https://winfsp.dev/rel/ e instale. O TeleFS não instala isso por você.
2. Crie a pasta de teste: `E:\TeleFS-Teste` (e dentro dela as pastas `bin`, `dados` e `montagem`; deixe `montagem` vazia).
3. Crie o seu "app" no Telegram, que dá o `api_id` e o `api_hash`: entre em https://my.telegram.org, "API development tools". Guarde os dois só com você.

## 2. Compilar e copiar os programas

No PowerShell, na pasta do repositório (`E:\Claude\Rust-TeleFS`, branch `rust/reconstrucao` atualizada):

```powershell
$env:CARGO_TARGET_DIR = 'D:\Claude\tmp\telefs\target-teste'
cargo build --release
Copy-Item "$env:CARGO_TARGET_DIR\release\telefs.exe","$env:CARGO_TARGET_DIR\release\telefs-agent.exe" E:\TeleFS-Teste\bin\
```

Os dois programas precisam ficar **na mesma pasta**: a janela (`telefs.exe`) procura o `telefs-agent.exe` ao lado dela. Depois de copiar, pode apagar `D:\Claude\tmp\telefs\target-teste`.

## 3. Guardar a chave da API

Ainda no PowerShell (esta janela vai ser a que você usa nos próximos passos, para a pasta de dados valer para tudo):

```powershell
$env:TELEFS_DATA_DIR = 'E:\TeleFS-Teste\dados'
E:\TeleFS-Teste\bin\telefs-agent.exe --set-creds
```

Digite o `api_id` (só números), Enter, depois o `api_hash`, Enter. O programa guarda protegido pelo Windows e não mostra nada na tela.

## 4. Abrir a janela e entrar (QR)

```powershell
E:\TeleFS-Teste\bin\telefs.exe
```

1. Se aparecer que o agente está fora do ar, use o botão para iniciar o agente.
2. Na tela de login, deixe o **QR** aparecer.
3. No celular: Telegram, Configurações, **Dispositivos**, **Conectar dispositivo desktop**, e leia o QR.
4. Se a conta tiver senha de duas etapas, digite quando a tela pedir.

Anote: o QR ("Scan with Telegram") apareceu em quantos segundos? Renovou sozinho se demorou? Houve mensagem de erro?

## 5. Criar a unidade (montar em pasta)

1. Aba **Drives**, botão **Add drive** (janela "Add a drive"). A tela está em inglês.
2. Nome: `Teste`. Em "mount", **apague a letra sugerida** e escolha **folder** (pasta), com o caminho completo: `E:\TeleFS-Teste\montagem`.
3. "Staging cache limit": 2 GB. Deixe desmarcado "Mount automatically when the agent starts".
4. Clique em **Create drive** e depois em **Mount**.
5. Abra `E:\TeleFS-Teste\montagem` no Explorador. Ela deve abrir como uma pasta vazia normal.

Se o programa recusar a pasta, **copie a mensagem exata** e pare por aqui: é uma informação importante para mim.

## 6. Lista de operações reais

Marque cada item e anote o que viu. Em todos, acompanhe a aba **Transfers**.

| # | Operação | O que deve acontecer |
|---|---|---|
| 1 | Copiar um arquivo pequeno (um .txt de 10 KB) para a pasta | Aparece na hora; em poucos segundos some de "pendente" e vira "confirmado". |
| 2 | Abrir esse arquivo | Abre com o mesmo conteúdo. |
| 3 | Copiar um arquivo médio (50 a 100 MB) | A cópia no Explorador termina rápido (vai para o cache); depois o envio acontece em segundo plano. Anote o tempo do envio. |
| 4 | Copiar um arquivo grande (1 a 2 GB, se tiver espaço) | Não trava o Explorador nem a janela. Anote o uso de memória do `telefs-agent.exe` no Gerenciador de Tarefas durante o envio. |
| 5 | Editar o .txt (mudar o texto, salvar) | Salva sem erro; o envio novo conclui. |
| 6 | Renomear o arquivo e depois mover para uma subpasta nova | Acontece na hora e sem reenviar o arquivo (veja se "em envio" não sobe). |
| 7 | Apagar um arquivo | Some da pasta. No Telegram a mensagem pode continuar por um tempo (o app espera antes de apagar). |
| 8 | Ler um pedaço de vídeo (abrir um .mp4 grande e pular para o meio) | Abre sem baixar o arquivo inteiro; anote a demora. |
| 9 | Criar uma pasta, copiar 20 arquivos pequenos de uma vez | Todos aparecem; nenhum fica "falho". |
| 10 | Aba **Sync & backup**: **Create snapshot now** | Mostra o tamanho do snapshot publicado. |
| 11 | **Unmount**, **Mount** de novo | Os arquivos continuam lá. |
| 12 | **Sem internet:** desligue o Wi-Fi/cabo, copie um arquivo de 5 MB, espere 1 minuto, religue | O arquivo fica "pendente" (não some, não dá erro destrutivo); ao religar a rede, o envio termina sozinho. |
| 13 | **Reinício do PC:** copie um arquivo de 200 MB e **reinicie o Windows logo em seguida** (antes de terminar o envio) | Depois de abrir, entre na janela e veja em **Transfers** se o arquivo aparece como "sem verificação" para você decidir. Anote o que aparece e o que você escolheu. |
| 14 | **Restaurar o snapshot em "outro PC":** veja a seção 7 | A lista de arquivos volta igual. |
| 15 | Limite de velocidade: copie 5 arquivos de 100 MB seguidos | Se o Telegram mandar esperar (FLOOD_WAIT), o app deve esperar e continuar; anote se aparecer aviso de espera. |

## 7. Restaurar em "outro PC" (item 14)

Isso simula um PC novo com uma pasta de dados vazia.

1. Em **Sync & backup**, faça **Create snapshot now** e confirme que concluiu. Abra `E:\TeleFS-Teste\dados\drives.json` no Bloco de Notas e anote o número de `channel_id` (não é segredo, mas não precisa mandar para ninguém). **Unmount** a unidade e feche a janela (pela bandeja, **Quit**, aguardando o fim dos envios).
2. No PowerShell novo: `$env:TELEFS_DATA_DIR = 'E:\TeleFS-Teste\dados2'`, repita o passo 3 (chave da API) e o passo 4 (entrar com QR).
3. **Add drive**, marque **Advanced: use an existing marked channel**, digite o número do `channel_id` que você anotou e use outra pasta de montagem: `E:\TeleFS-Teste\montagem2` (vazia). A caixa mostra o exemplo `-100…`; tente primeiro o número exatamente como está no `drives.json`. Se aparecer "that channel is not a TeleFS volume of this account", tente de novo com `-100` na frente e **me mande as duas mensagens**.
4. **Mount**. Confira se os arquivos e pastas do passo 6 aparecem e abrem.

## 8. O que olhar nos registros

- Na janela: aba **Diagnostics**, botão **Copy log**. Já vem com números de telefone e chaves escondidos.
- Em disco: `E:\TeleFS-Teste\dados\logs\agent.log.<data>`.

Procure estas linhas:

- `drive ... mounted`: montou.
- `snapshot N of ... published`: snapshot publicado.
- `catalog of drive ... restored from the remote snapshot`: restauração funcionou.
- Qualquer linha `WARN` ou `ERROR`. As mais importantes: `uploads on`, `snapshot ... failed`, `remote snapshot check`, `session check failed`, `auto-mount ... failed`, `needs recovery`.
- Pedidos de espera do Telegram aparecem como `FLOOD_WAIT`.

## 9. O que me mandar de volta

Pode mandar:

1. A tabela da seção 6 preenchida (feito / não feito, o que viu, tempos).
2. O texto copiado de **Diagnostics** (já sem dados pessoais), de antes e de depois do item 13 (reinício).
3. Qualquer mensagem de erro **exatamente como apareceu**, e um print da tela se ajudar (sem mostrar seu número nem códigos).
4. Respostas curtas: o QR renovou sozinho? O Explorador travou em algum momento? Quanto de memória o `telefs-agent.exe` usou no envio grande?

**Não mande:** `api_hash`, código de login, senha, número de telefone, nada da pasta `secrets` nem de `drives` em `E:\TeleFS-Teste\dados`.

## 10. Limpeza no fim

1. Na janela: **Unmount** e **Remove drive** (remove só o cadastro local).
2. No Telegram, apague manualmente o canal `Teste` se não quiser guardar (a unidade adotada usa o mesmo canal).
3. No celular, em **Dispositivos**, encerre a sessão do desktop de teste.
4. Apague `E:\TeleFS-Teste` quando eu disser que já tenho tudo.
5. Feche `telefs.exe` e `telefs-agent.exe` (**Quit** pela bandeja) e confirme no Gerenciador de Tarefas que não sobrou nenhum.
