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
  <img src="https://img.shields.io/badge/vers%C3%A3o-1.2.1-22E1FF" height="32" alt="Versão 1.2.1">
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
- Arquivos grandes vão em pedaços de 32 MB: se a conexão cair, só os pedaços em andamento são enviados de novo (no modo que guarda no SSD, isso vale também se o app fechar).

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

## Por que o TeleFS

**Um drive de verdade no Explorador: leve, sem anúncios e que poupa seu SSD ao enviar.**

| | **TeleFS** | [Tele2Drive](https://github.com/dimzfrantic/Tele2Drive) | [Telegram Drive](https://github.com/caamer20/Telegram-Drive) |
|---|---|---|---|
| **Anúncios** | **Nenhum** | Nenhum encontrado | **Sim:** anúncios de patrocinador na versão gratuita; uma licença de US$ 5 os remove |
| Poupa o SSD (TBW) ao enviar | **Sim, por padrão:** a cópia vai para a RAM. É rápida enquanto o arquivo cabe no buffer (1 GB, menos em PCs com pouca RAM); acima disso, anda na velocidade do envio. Até o Telegram confirmar, deixe o PC ligado | Envio direto, sem disco, mas a cópia é mais lenta; a cópia rápida usa cache em disco | Envia a partir dos arquivos originais; sem unidade no Explorador (WebDAV opcional) |
| Download do instalador | **cerca de 13 MB** | cerca de 138 MB | cerca de 35 MB |
| RAM parado (coluna "Memória" do Gerenciador de Tarefas, antes do login) | **cerca de 14 MB** | cerca de 32 MB | cerca de 43 MB |
| Feito com | Rust, interface nativa | JavaScript, Electron, rclone | Rust e Tauri (interface web) |
| Criptografia opcional | XChaCha20-Poly1305: arquivo adulterado é detectado | AES-256-CTR: o conteúdo não é autenticado | XChaCha20-Poly1305 (beta, sem auditoria) |
| Unidade no Explorador de Arquivos | **Sim** | Sim | Não (janela própria; WebDAV opcional) |
| Chave de API do Telegram | Dispensada no instalador oficial | Você cria e informa | Você cria e informa |

Com base nas páginas e no código públicos de cada projeto em 31 de dezembro de 2026. A velocidade não foi comparada. RAM: mediana de 3 execuções numa máquina Windows do GitHub, TeleFS 1.0.1, Tele2Drive 0.11.3, Telegram Drive 4.7.2. No mesmo teste, a memória privada comprometida (Private Bytes), que não é o mesmo que RAM em uso, foi maior no TeleFS: 302 MB, contra 139 MB do Tele2Drive e 123 MB do Telegram Drive.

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
2. Abra o TeleFS, entre por QR Code ou número de telefone e conclua a verificação em duas etapas se o Telegram solicitar.
3. Crie um drive, escolha as opções de armazenamento e criptografia e copie arquivos pelo Explorador de Arquivos.

> O instalador oficial já vem com a chave da API: é só entrar com a sua conta do Telegram. Se compilar do código, use o seu próprio `api_id` e `api_hash` de [my.telegram.org](https://my.telegram.org), nunca os de um app oficial do Telegram.

## Requisitos

| Item | Detalhes |
|---|---|
| Sistema | Windows 10 ou 11, 64 bits |
| Drive virtual | [WinFsp](https://winfsp.dev/); instale antes do TeleFS |
| Conta | Uma conta do Telegram |

## Segurança e privacidade dos dados

- A criptografia opcional no cliente protege o conteúdo dos arquivos antes do envio.
- Você escolhe quais conversas do Telegram importar; elas aparecem somente para leitura no TeleFS.
- Os backups do catálogo permitem restaurar um drive em outro PC. São cópias pontuais do catálogo; para manter dois PCs iguais, ligue a sincronização do drive.
- O armazenamento do Telegram continua sujeito aos limites e termos da conta. O TeleFS não é um serviço de backup; mantenha outra cópia dos arquivos insubstituíveis.

## Licença e afiliação

O Rust TeleFS é disponibilizado sob a [Licença MIT](LICENSE) e não possui afiliação com o Telegram.
