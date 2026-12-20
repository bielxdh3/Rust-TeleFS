# Armazenamento em fluxo: fila de escrita limitada, leitura sem hidratar, importação direta

Estado: projeto + implementação em `rust/w-storage`. Escopo: `crates/core` (volume, cache, fila), agent e IPC (campos de diagnóstico e importação). Nada aqui foi validado com conta real do Telegram.

## 1. Como era (análise do código)

- `Volume::write` e `truncate` chamavam `prepare_dirty`: o conteúdo **inteiro** do arquivo virava um arquivo local sujo (`cache/<nó>.dat`). Se o arquivo publicado ainda não estava todo no cache, `hydrate()` baixava **todas** as partes antes de aceitar 1 byte.
- A contabilidade do cache (`cache_entries.bytes`) contava o tamanho **lógico** do arquivo sujo. Dado sujo nunca é expulso; passou do `cache_limit`, a escrita falha com `NoSpace`. Logo um cache de 1 GB bloqueava um arquivo de 5 GB ou 100 GB, e editar 1 byte de um arquivo remoto gravava o arquivo todo no SSD.
- O envio (`upload`) só começava depois do `close`/`flush`, lia o arquivo local inteiro e publicava a versão N+1 de uma vez (atômico). Não havia progresso parcial nem liberação de espaço antes do fim.
- `direct_mode` só desligava o cache limpo e recusava escrita aleatória (`NeedsStaging`); os dados pendentes continuavam sendo gravados por inteiro no disco.
- Arquivos "esparsos" no NTFS reservam clusters para o vazio se o arquivo não for marcado como esparso (`FSCTL_SET_SPARSE`); `set_len(100 GB)` reservava 100 GB.

## 2. Desenho escolhido (o mais simples que cumpre os requisitos)

Uma ideia só atende A, B e C: **o arquivo sujo passa a guardar apenas os blocos "residentes"**. O resto do conteúdo mora no remoto (partes já publicadas ou partes já enviadas desta publicação) e é lido de lá quando preciso.

1. **Residência por bloco.** Tabela `dirty_blocks(node, blk)` (bloco = `block_size` da configuração, gravado na entrada). Bloco residente = o arquivo local é a fonte da verdade. Bloco não residente = fonte é, nesta ordem: parte *staged* desta publicação, parte publicada (`live`) dentro de `base_len`, ou zeros. O arquivo local é esparso (marcado no NTFS); vazios leem como zero e custam 0 byte de disco.
2. **Escrita sem hidratar (cópia por parte).** Escrever num arquivo remoto baixa só o(s) bloco(s) tocado(s) quando a escrita não cobre o bloco inteiro; blocos novos (além do conteúdo publicado) não baixam nada. Reutilizar bloco já cacheado: o cache limpo é descartado ao virar sujo (relê só o necessário).
3. **Envio por parte, reaproveitando o que não mudou.** Na publicação, cada parte pode estar: (a) já enviada e solta do disco (reaproveita a linha *staged*); (b) intacta e com a mesma geometria da publicada: **reaproveita o mesmo `remote_ref`** (linha nova em `parts` com `seal_version`, para a criptografia continuar abrindo); (c) tocada: a parte inteira é enviada **compondo o fluxo** (blocos residentes lidos do arquivo local, os demais baixados e verificados do remoto enquanto sobem), sem reconstruir a parte no disco, então editar 1 byte não grava a parte no SSD. O remoto só apaga parte sem nenhuma linha viva ou staged apontando para ela (`process_deletions` já checa referências compartilhadas: é o contador de referências).
4. **Fila de escrita limitada e durável (A).** `staging_limit` limita os bytes residentes sujos, separado do cache de leitura. Quando uma escrita passaria do limite, o próprio `write` (a) solta do disco o que as partes já confirmadas cobrem, (b) senão envia a parte completa mais antiga já residente, (c) grava a linha `staged` em `parts` e apaga a residência na **mesma transação durável**, e só depois libera o espaço (`FSCTL_SET_ZERO_DATA`). Se a rede atrasa, o escritor **espera** (backpressure, backoff até `stall_timeout`); falha permanente do remoto falha a escrita (nunca sucesso falso); sem nada que possa liberar espaço, `NoSpace` na hora. Tamanho efetivo da parte = `min(part_size, staging_limit / 2)` alinhado ao bloco. Dado não confirmado nunca é descartado: o bloco só sai do disco depois de remoto confirmado **e** registro durável. A publicação (versão N+1) continua atômica e só acontece depois que todas as partes estão confirmadas.
5. **Escrita em parte já enviada.** Se uma escrita cai numa parte *staged* (já solta do disco), a parte inteira volta ao disco (baixada da própria parte staged) e a linha staged vira obsoleta antes de a escrita valer. Truncar abaixo de parte staged faz o mesmo.
6. **Importação direta (B).** `Volume::import_file` lê o arquivo de origem e envia partes direto dele (`PartReader` sobre o arquivo original, 0 byte de cópia no SSD). Antes e depois de cada parte confere tamanho + mtime + identidade do arquivo e refaz o hash da faixa; qualquer divergência reenvia a parte (até 3 vezes) ou falha com `SourceChanged`. Falha/cancelamento marcam as partes staged como obsoletas (nada publicado). A cópia pelo Explorer usa o caminho de escrita progressiva do item 4 (não presume o caminho de origem).
7. **Cache de leitura (B).** `read_cache_enabled=false` desliga totalmente; `cache_dir` configurável; `put_clean_block` já ignora bloco existente; buffers de RAM por requisição (até 16 blocos).
8. **Diagnóstico (C).** `VolumeStats` ganha: `read_cache_bytes`, `upload_queue_bytes` (sujo residente), `pending_confirmation_bytes` (partes em voo), `staged_remote_bytes` (parte confirmada, versão ainda não publicada), `confirmed_bytes`, e os contadores persistentes `local_write_read_cache_bytes` / `local_write_staging_bytes`, rotulados "estimativa do app, não é desgaste NAND".
9. **Agent e IPC.** O agent abre cada volume com `staging_limit = cache/2` (4 MiB a 2 GiB) e arquivos esparsos (`telefs-sparse`, a parte específica de Windows fica fora do core). `TransferInfo` ganhou os campos de diagnóstico; `ImportPath`/`ImportStatus`/`CancelImport` iniciam, acompanham e cancelam importações diretas.
10. **`direct_mode`.** Passa a significar "sem cache de leitura": os pendentes agora também são limitados e enviados progressivamente, e escrita aleatória deixa de ser recusada (a cópia por parte resolve).

## 3. Limites conhecidos

- Escritas espalhadas que nunca completam uma parte (um bloco em cada parte) enchem a fila sem nada para subir: `NoSpace` claro, sem esperar.
- A conferência de origem da importação é por parte (tamanho, data e hash relido); um programa que altera um trecho já enviado e restaura a data não é detectado depois que a parte passou.
- `import_file` cria o arquivo vazio no início e o publica só no fim; se o processo morre no meio, sobra um arquivo vazio (use `replace`) e as partes soltas são reconciliadas e apagadas pelo diário.
- Editar 1 byte reenvia a parte inteira (a parte é a unidade do Telegram).
- Contadores de bytes gravados são estimativas em nível de aplicativo; podem perder o último trecho em queda de energia.
- O volume só libera espaço de verdade (zero-data) no NTFS; em outros sistemas a contabilidade libera mas o disco só encolhe ao fim.
