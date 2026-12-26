<p align="center">
  <img src="distribution/icons/telefs.svg" width="104" height="104" alt="Logo do Rust TeleFS">
</p>

<h1 align="center">Rust TeleFS</h1>

<p align="center">
  <a href="README.md"><img src="https://img.shields.io/badge/Read%20in-English-22E1FF?labelColor=555555" height="32" alt="Read in English"></a>
</p>

<p align="center">
  <strong>Seu Telegram como uma unidade do Windows.</strong><br>
  Abra, copie e organize arquivos pelo Explorador de Arquivos. Cada drive usa um canal privado da sua própria conta do Telegram.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/feito%20com-Rust-000000?logo=rust&logoColor=white" height="32" alt="Feito com Rust">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D6?logo=windows&logoColor=white" height="32" alt="Windows 10 e 11 x64">
  <img src="https://img.shields.io/badge/vers%C3%A3o-1.2.0-22E1FF" height="32" alt="Versão 1.2.0">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licen%C3%A7a-MIT-22E1FF" height="32" alt="Licença MIT"></a>
</p>

---

## Visão geral

O **Rust TeleFS** leva um drive conectado ao Telegram para o Explorador de Arquivos do Windows. Entre na conta, escolha ou crie um drive e use as operações de arquivo habituais enquanto o TeleFS envia e busca dados em segundo plano.

## Destaques do 1.2.0

### Mantenha um drive igual nos seus PCs

- Ligue a sincronização de um drive e os dois PCs passam a ver as alterações um do outro. Ela vem desativada e é ligada em cada drive. Ligue primeiro no PC que tem os arquivos e depois no outro; os dois precisam da versão 1.2.0 ou mais recente.
- Um arquivo novo ou alterado chega ao outro PC depois que o Telegram confirma o envio.
- Quando os dois PCs alteram o mesmo arquivo, as duas versões são mantidas, e a cópia em conflito leva o nome do PC de onde veio. Uma alteração também prevalece sobre uma exclusão, então o arquivo editado permanece.
- O cartão do drive mostra as alterações que faltam enviar, as cópias em conflito para revisar e quando não foi possível verificar as alterações de outros PCs.

### Acompanhe e controle envios

- Veja na tela Transferências o que está na fila, sendo enviado, em nova tentativa, confirmado ou com falha.
- Pause ou retome um envio ou todos os envios. O estado pausado continua após reiniciar o aplicativo, as partes confirmadas são mantidas e o arquivo local continua legível enquanto o envio está pausado.
- Envie muitos arquivos pequenos em paralelo. Listagens, consultas e exclusões continuam responsivas enquanto há uma fila grande de envios ativa.

### Organize arquivos com o Telegram

- Cada drive guarda seus dados em um canal privado da sua conta.
- Direcione os envios de uma pasta principal do drive para um canal existente do Telegram. Consulte os arquivos já existentes nesse canal em uma subpasta do Telegram somente leitura.
- Importe apenas as conversas que você escolher para pastas somente leitura. Os arquivos são agrupados por tipo e transmitidos quando abertos, sem copiar toda a conversa para o drive.

### Gerencie cache, cópias e recuperação

- Defina limites de idade e tamanho para o cache de leitura ou escolha não limitar o tamanho, mantendo uma reserva de espaço livre no disco.
- Copie arquivos dentro do drive sem enviar novamente as mesmas partes remotas. Alterações posteriores em cada cópia permanecem independentes.
- Se quiser, agrupe arquivos pequenos em um só envio. O recurso é experimental, vem desativado e vale a partir da próxima montagem do drive.
- Agende um backup diário do catálogo e restaure o catálogo salvo mais recente quando precisar.

### Verifique atualizações e continue trabalhando

- Procure atualizações quando quiser; a consulta não envia telemetria e confere o instalador pelo hash SHA-256 publicado.
- Acompanhe o estado da conexão com o Telegram durante a inicialização, para que uma conexão lenta não deixe a janela indisponível.

## Como os arquivos circulam

```mermaid
flowchart LR
    Explorer["Explorador de Arquivos"] --> TeleFS["Rust TeleFS"]
    TeleFS --> Pending["Cache local e fila de envio"]
    Pending -->|"Telegram confirma o envio"| Channel["Seu canal privado do Telegram"]
    Channel -->|"Leitura ou restauração"| TeleFS
```

Um envio fica pendente até o Telegram confirmá-lo. O agente pode continuar a transferência com a janela fechada; confira o estado em Transferências. O armazenamento temporário local não é um backup remoto.

## Primeiros passos

1. Instale o [WinFsp](https://winfsp.dev/), que fornece o drive virtual do Windows.
2. Crie seu próprio `api_id` e `api_hash` em [my.telegram.org](https://my.telegram.org), em **API development tools**.
3. Abra o TeleFS, entre por QR Code ou número de telefone e conclua a verificação em duas etapas se o Telegram solicitar.
4. Crie um drive, escolha as opções de armazenamento e criptografia e copie arquivos pelo Explorador de Arquivos.

> Use suas próprias credenciais da API do Telegram. Não use credenciais que pertençam a um aplicativo oficial do Telegram.

## Requisitos

| Item | Detalhes |
|---|---|
| Sistema | Windows 10 ou 11, 64 bits |
| Drive virtual | [WinFsp](https://winfsp.dev/) instalado |
| Conta | Uma conta do Telegram |
| Credenciais da API | Seu `api_id` e `api_hash` em [my.telegram.org](https://my.telegram.org) |

## Segurança e privacidade dos dados

- A criptografia opcional no cliente protege o conteúdo dos arquivos antes do envio.
- Você escolhe quais conversas do Telegram importar; elas aparecem somente para leitura no TeleFS.
- Os backups do catálogo permitem restaurar um drive em outro PC. São cópias pontuais do catálogo; para manter dois PCs iguais, ligue a sincronização do drive.
- O armazenamento do Telegram continua sujeito aos limites e termos da conta. O TeleFS não é um serviço de backup; mantenha outra cópia dos arquivos insubstituíveis.

## Licença e afiliação

O Rust TeleFS é disponibilizado sob a [Licença MIT](LICENSE) e não possui afiliação com o Telegram.
