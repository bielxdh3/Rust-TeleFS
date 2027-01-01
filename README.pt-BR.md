<p align="center">
  <img src="distribution/icons/telefs.svg" width="128" height="128" alt="TeleFS">
</p>

<h1 align="center">Rust TeleFS</h1>

<p align="center">
  <a href="README.md"><img src="https://img.shields.io/badge/Read%20in-English-22E1FF?labelColor=555555" height="36" alt="Read in English"></a>
</p>

<p align="center">
  <b>Uma unidade do Windows guardada no seu Telegram.</b><br>
  Seus arquivos aparecem no Explorador de Arquivos como um disco e ficam em um canal privado da sua própria conta.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/feito%20em-Rust-000000?logo=rust&logoColor=white" height="36" alt="Rust">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D6?logo=windows&logoColor=white" height="36" alt="Windows 10 e 11 x64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licen%C3%A7a-MIT-22E1FF" height="36" alt="Licença MIT"></a>
  <img src="https://img.shields.io/badge/vers%C3%A3o-1.0-22E1FF" height="36" alt="Versão 1.0">
</p>

---

## O que é

O **Rust TeleFS** monta o seu Telegram como uma unidade no Windows. Depois do login, a unidade aparece no Explorador de Arquivos e você copia, abre, renomeia e apaga arquivos como em qualquer disco. Por trás, os dados são guardados em um canal privado da sua conta do Telegram.

É uma reconstrução independente, escrita inteiramente em Rust, inclusive a interface nativa.

## Recursos

| Recurso | O que o aplicativo faz |
|---|---|
| **Login** | Entrada por QR Code ou por número de telefone, com suporte a verificação em duas etapas. |
| **Unidade no Explorador** | Letra de unidade configurável, montada automaticamente, com as operações de arquivo comuns. |
| **Canal privado** | Os dados ficam em um canal privado que você escolhe ou cria. Nada é público. |
| **Arquivos grandes** | Arquivos maiores são divididos em partes, respeitando o limite do Telegram. Vão em pedaços de 32 MB: se a conexão cair, só os pedaços em andamento (até 4) são enviados de novo (no modo que grava no SSD, vale também se o app fechar). |
| **Cache local** | Pasta e tamanho máximo configuráveis, para acesso mais rápido. |
| **Criptografia opcional** | Conteúdo cifrado e autenticado antes do envio, com a chave protegida pelo Windows. |
| **Sincronização** | Traz para a unidade apenas as conversas escolhidas e mantém o catálogo igual entre computadores. |
| **Agente em segundo plano** | Mantém as transferências e a unidade funcionando mesmo com a janela fechada. |

## Por que Rust

- **Leve:** nenhum navegador embutido, nenhum Electron, nenhum runtime de JavaScript ou Node.js.
- **Nativo:** o programa é compilado para Windows e a interface é desenhada em Rust, sem WebView.
- **Seguro:** o compilador do Rust elimina boa parte dos erros de memória. O código que usa `unsafe` fica restrito ao mínimo necessário.
- **Responsivo:** operações de rede não rodam na thread da interface, para o Explorador de Arquivos não travar.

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

## Como funciona

```text
Explorador de Arquivos
        |
      WinFsp
        |
  Agente em Rust ---- Cache local
        |
Telegram (canal privado)
```

- O **WinFsp** é o driver de código aberto que cria a unidade virtual no Windows e encaminha as operações do Explorador.
- O **agente** mantém o catálogo de pastas e arquivos, o cache e a fila de envio, e conversa com o Telegram pelo protocolo oficial MTProto.
- Cada arquivo é gravado como uma ou mais partes no canal privado. O catálogo também é salvo no canal, para restaurar a unidade em outro computador.
- A confirmação do envio só vale depois que o Telegram confirma a gravação. Até lá, o arquivo fica pendente no cache.

## Requisitos

| Item | Detalhe |
|---|---|
| Sistema | Windows 10 ou 11, 64 bits |
| Driver | [WinFsp](https://winfsp.dev/); instale antes do TeleFS (o instalador da 1.0.1 pode travar sem ele) |
| Conta | Uma conta do Telegram |
| Chave da API | Já vem no instalador oficial. Quem compila o código usa a própria, de [my.telegram.org](https://my.telegram.org) |

> [!NOTE]
> Cada pessoa entra com a própria conta. Quem compila o código não deve usar chaves de aplicativos oficiais do Telegram: isso vai contra os termos do serviço e pode levar ao bloqueio da conta.

## Velocidade medida

| Arquivo | Tamanho | Internet (upload) | Buffer de escrita | Tempo até confirmar no Telegram | Média |
|---|---|---|---|---|---|
| ISO do Windows 11 x64 | 8,7 GB | 120 Mbps | RAM, 1024 MB | 15 min 11 s | 9,6 MB/s (~77 Mbps) |
| ISO do Windows 10 x64 | 4,7 GB | 143 Mbps | RAM, 1024 MB | 15 min 39 s | 5,0 MB/s (~40 Mbps) |

O tempo conta do início da cópia até todas as partes serem confirmadas no Telegram.

## Armazenamento e limites

> [!IMPORTANT]
> O espaço usado é o da sua conta no Telegram, sujeito aos limites e aos termos de uso do Telegram. O Rust TeleFS não é um serviço de backup e não garante a preservação dos seus arquivos. Mantenha cópia do que for insubstituível em outro lugar.

## Status

Versão 1.0.1.

O Rust TeleFS não é afiliado ao Telegram.

## Licença

- Rust: MIT ([LICENSE](LICENSE)).