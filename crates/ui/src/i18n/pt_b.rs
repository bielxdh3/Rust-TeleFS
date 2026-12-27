//! pt-BR translations, part 2 (settings, diagnostics, dialogs, forms, toasts, tray, first run).

pub static PT_B: &[(&str, &str)] = &[
    (
        "A release version is required.",
        "A versão da publicação é obrigatória.",
    ),
    ("Settings", "Configurações"),
    ("Agent log lines", "Linhas do log do agente"),
    (
        "Choose how TeleFS starts and how the window looks and behaves.",
        "Escolha como o TeleFS inicia e como a janela se parece e se comporta.",
    ),
    ("Appearance", "Aparência"),
    ("Theme", "Tema"),
    ("System", "Sistema"),
    ("Light", "Claro"),
    ("Dark", "Escuro"),
    ("Interface size", "Tamanho da interface"),
    ("Software updates", "Atualizações do TeleFS"),
    (
        "Check for updates manually. TeleFS does not check in the background.",
        "Verifique atualizações quando quiser. O TeleFS não procura em segundo plano.",
    ),
    ("Check for updates", "Verificar atualizações"),
    ("Checking for updates…", "Verificando atualizações…"),
    ("Current version: {}", "Versão atual: {}"),
    (
        "You're using the latest version.",
        "Você está usando a versão mais recente.",
    ),
    ("Version {} is available.", "A versão {} está disponível."),
    ("Release notes", "Notas da versão"),
    ("Download and install", "Baixar e instalar"),
    (
        "Downloading and verifying the installer…",
        "Baixando e verificando o instalador…",
    ),
    (
        "Could not check for updates. Check your connection and try again.",
        "Não foi possível verificar atualizações. Confira a conexão e tente de novo.",
    ),
    (
        "Could not verify or download this installer. Check your connection and try again.",
        "Não foi possível baixar ou verificar o instalador. Confira a conexão e tente de novo.",
    ),
    (
        "The agent returned an update response that this window cannot use.",
        "O agente enviou uma resposta de atualização que esta janela não reconhece.",
    ),
    (
        "The prepared installer did not match the checked release.",
        "O instalador preparado não corresponde à versão verificada.",
    ),
    (
        "The agent returned an installer response that this window cannot use.",
        "O agente enviou uma resposta de instalador que esta janela não reconhece.",
    ),
    (
        "Windows display scaling is applied automatically; this slider adjusts the interface on top of it.",
        "A escala de tela do Windows é aplicada sozinha; este controle ajusta a interface por cima dela.",
    ),
    ("Language", "Idioma"),
    ("English (US) · en-US", "English (US) · en-US"),
    ("Português (Brasil) · pt-BR", "Português (Brasil) · pt-BR"),
    ("Startup and window", "Início e janela"),
    (
        "Keep TeleFS in the notification area",
        "Manter o TeleFS na área de notificação",
    ),
    (
        "Closing the window hides it while transfers and mounts continue.",
        "Fechar a janela só a esconde; as transferências e os drives montados continuam.",
    ),
    (
        "Start the agent when it is unavailable",
        "Iniciar o agente quando ele não estiver disponível",
    ),
    (
        "The agent runs in the background and is not stopped when this window closes.",
        "O agente roda em segundo plano e não para quando esta janela fecha.",
    ),
    (
        "Start TeleFS when I sign in to Windows",
        "Iniciar o TeleFS quando eu entrar no Windows",
    ),
    (
        "On by default. Turning it off removes every startup entry TeleFS uses.",
        "Ligado por padrão. Ao desligar, o TeleFS remove todas as entradas de inicialização que usa.",
    ),
    (
        "On by default. Choose whether TeleFS starts for this Windows user at sign-in; turning it off removes every startup entry TeleFS uses.",
        "Ativado por padrão. Escolha se o TeleFS deve iniciar quando este usuário do Windows entrar; desativar essa opção remove todas as entradas de inicialização do TeleFS.",
    ),
    (
        "Drive cache and encryption",
        "Cache e criptografia dos drives",
    ),
    (
        "Set a staging-cache limit and encryption separately for each drive from the Drives page.",
        "Defina o limite do cache e a criptografia de cada drive separadamente, na página Drives.",
    ),
    (
        "Add a drive to configure its cache limit and encryption key.",
        "Adicione um drive para configurar o limite de cache e a chave de criptografia dele.",
    ),
    ("Not encrypted", "Sem criptografia"),
    ("Configure cache", "Configurar o cache"),
    (
        "Windows file-system driver",
        "Driver de sistema de arquivos do Windows",
    ),
    ("WinFsp ready", "WinFsp pronto"),
    ("WinFsp not found", "WinFsp não encontrado"),
    (
        "Install the required driver before mounting a drive.",
        "Instale o driver necessário antes de montar um drive.",
    ),
    ("Download WinFsp", "Baixar o WinFsp"),
    (
        "Checking whether the required driver is installed…",
        "Verificando se o driver necessário está instalado…",
    ),
    ("Check now", "Verificar agora"),
    ("Account", "Conta"),
    (
        "Sign out removes this agent's authenticated Telegram session. It does not remove drive contents or remote messages.",
        "Sair da conta remove a sessão do Telegram deste agente. Não apaga o conteúdo dos drives nem as mensagens remotas.",
    ),
    ("Stop agent…", "Parar o agente…"),
    ("Diagnostics", "Diagnóstico"),
    (
        "Check local components and copy a redacted agent log when you need support.",
        "Confira os componentes locais e copie um log do agente, sem segredos, quando precisar de suporte.",
    ),
    ("System status", "Estado do sistema"),
    ("Waiting for agent", "Esperando o agente"),
    ("Agent", "Agente"),
    ("Uptime", "Tempo ligado"),
    ("Mounts", "Montagens"),
    (
        "Written to disk (estimate)",
        "Gravado no disco (estimativa)",
    ),
    (
        "Written for the read cache (estimate)",
        "Gravado para o cache de leitura (estimativa)",
    ),
    (
        "An estimate of what TeleFS asked Windows to write for uploads and the read cache. It does not measure real SSD wear.",
        "Estimativa do que o TeleFS pediu ao Windows para gravar nos envios e no cache de leitura. Não mede o desgaste real do SSD.",
    ),
    ("{} of {} drives", "{} de {} drives"),
    ("{} · protocol {}", "{} · protocolo {}"),
    ("WinFsp", "WinFsp"),
    ("Installed", "Instalado"),
    ("Missing", "Ausente"),
    ("Not checked", "Não verificado"),
    (
        "Open WinFsp download page",
        "Abrir a página de download do WinFsp",
    ),
    ("Recent agent log", "Log recente do agente"),
    ("Loading…", "Carregando…"),
    ("Refresh", "Atualizar"),
    ("Copy log", "Copiar o log"),
    ("Copied", "Copiado"),
    (
        "There is no active window for the clipboard operation",
        "N\u{00e3}o h\u{00e1} uma janela ativa para acessar a \u{00e1}rea de transfer\u{00ea}ncia",
    ),
    (
        "Windows clipboard operation failed (error {})",
        "Falha na opera\u{00e7}\u{00e3}o da \u{00e1}rea de transfer\u{00ea}ncia do Windows (erro {})",
    ),
    (
        "Clipboard text is too large",
        "O texto \u{00e9} grande demais para a \u{00e1}rea de transfer\u{00ea}ncia",
    ),
    (
        "The clipboard does not contain Unicode text",
        "A \u{00e1}rea de transfer\u{00ea}ncia n\u{00e3}o cont\u{00e9}m texto Unicode",
    ),
    (
        "Clipboard text is not NUL-terminated",
        "O texto da \u{00e1}rea de transfer\u{00ea}ncia n\u{00e3}o termina com NUL",
    ),
    (
        "Clipboard text is not valid Unicode",
        "O texto da \u{00e1}rea de transfer\u{00ea}ncia n\u{00e3}o \u{00e9} Unicode v\u{00e1}lido",
    ),
    (
        "The agent returns at most 200 recent lines. Secrets are redacted by the agent before they reach this window.",
        "O agente devolve no máximo 200 linhas recentes. Os segredos são ocultados pelo agente antes de chegarem a esta janela.",
    ),
    (
        "No log lines loaded. Select Refresh to request diagnostics from the agent.",
        "Nenhuma linha de log carregada. Use Atualizar para pedir o diagnóstico ao agente.",
    ),
    ("Close dialog", "Fechar a janela"),
    (
        "Remove {} from this computer?",
        "Remover {} deste computador?",
    ),
    (
        "Only this computer is affected: the drive leaves this list and its local cache is deleted. Files on Telegram stay, and you can import the drive again.",
        "Só este computador é afetado: o disco sai da lista e o cache local dele é apagado. Os arquivos no Telegram ficam, e você pode importar o disco de novo.",
    ),
    ("Clear cache", "Limpar cache"),
    ("Clear the cache of {}?", "Limpar o cache de {}?"),
    (
        "Files already on Telegram are removed from this computer and downloaded again when opened. Files still waiting to upload are kept.",
        "Os arquivos que já estão no Telegram saem deste computador e são baixados de novo quando abertos. Os arquivos que ainda vão subir ficam guardados.",
    ),
    (
        "Frees the files kept for reading. Files still waiting to upload are kept.",
        "Libera os arquivos guardados para leitura. Os arquivos que ainda vão subir ficam guardados.",
    ),
    ("Freed {}", "Liberado {}"),
    (
        "files are still waiting to upload; mount the drive and let them finish first",
        "Ainda há arquivos esperando para subir. Monte o disco e deixe terminar primeiro.",
    ),
    (
        "the drive's latest file list is not saved on Telegram yet; mount the drive and save a snapshot first",
        "A lista mais recente de arquivos do disco ainda não está salva no Telegram. Monte o disco e salve um snapshot primeiro.",
    ),
    (
        "mount the drive first to clear its cache",
        "Monte o disco primeiro para limpar o cache dele.",
    ),
    (
        "Mount {} before clearing its cache.",
        "Monte {} antes de limpar o cache dele.",
    ),
    ("Remove drive", "Remover o drive"),
    (
        "Choose the maximum local staging cache for this drive.",
        "Escolha o tamanho máximo do cache local deste drive.",
    ),
    (
        "Dirty data waiting for remote confirmation is never evicted silently.",
        "Dados que aguardam confirmação remota nunca são descartados em silêncio.",
    ),
    ("Save cache limit", "Salvar o limite do cache"),
    (
        "Enter the password for this drive's encryption key.",
        "Digite a senha da chave de criptografia deste drive.",
    ),
    ("Drive password", "Senha do drive"),
    ("Unlock drive", "Desbloquear o drive"),
    (
        "Protect new uploaded blocks with an encryption key derived from your password.",
        "Proteja os novos blocos enviados com uma chave de criptografia derivada da sua senha.",
    ),
    ("Keep this password safe", "Guarde bem esta senha"),
    (
        "The agent cannot recover an encryption password. Existing uploaded blocks will not be converted by this setting.",
        "O agente não consegue recuperar uma senha de criptografia. Os blocos já enviados não são convertidos por esta opção.",
    ),
    ("New encryption password", "Nova senha de criptografia"),
    ("Confirm password", "Confirmar a senha"),
    ("Enter it again", "Digite de novo"),
    (
        "I understand that losing this password can make encrypted files unreadable.",
        "Entendo que perder esta senha pode tornar os arquivos criptografados ilegíveis.",
    ),
    ("Enable encryption", "Ativar a criptografia"),
    (
        "New uploads will no longer be encrypted. Existing encrypted blocks remain encrypted and are not rewritten.",
        "Os novos envios deixam de ser criptografados. Os blocos já criptografados continuam assim e não são reescritos.",
    ),
    (
        "Change the password that unlocks this drive's encryption key.",
        "Troque a senha que desbloqueia a chave de criptografia deste drive.",
    ),
    ("Current password", "Senha atual"),
    ("New password", "Nova senha"),
    ("Confirm new password", "Confirmar a nova senha"),
    (
        "Restore the latest backup of {}?",
        "Restaurar o backup mais recente de {}?",
    ),
    (
        "This replaces the saved file list on this PC. Files waiting to upload are kept for recovery.",
        "Isto substitui a lista de arquivos salva neste PC. Os arquivos que ainda vão ser enviados ficam guardados para recuperação.",
    ),
    ("Retry restore", "Tentar restaurar de novo"),
    ("Restore backup", "Restaurar o backup"),
    ("Restore from a backup?", "Restaurar de um backup?"),
    (
        "To restore the latest backup, {} must be unmounted first.",
        "Para restaurar o backup mais recente, {} precisa ser desmontado primeiro.",
    ),
    (
        "TeleFS will unmount the drive, then show the restore confirmation.",
        "O TeleFS vai desmontar o drive e depois mostrar a confirmação da restauração.",
    ),
    ("Unmount before restore?", "Desmontar antes de restaurar?"),
    ("Unmount drive", "Desmontar drive"),
    (
        "{} is unmounted. Review the restore details to continue.",
        "{} está desmontado. Confira os detalhes da restauração para continuar.",
    ),
    (
        "Unlock {} before restoring its backup.",
        "Desbloqueie {} antes de restaurar o backup.",
    ),
    (
        "Fix the issue with {} before restoring its backup.",
        "Resolva o problema de {} antes de restaurar o backup.",
    ),
    (
        "Choose a folder whose files should go to another Telegram channel, for example /Archive.",
        "Escolha uma pasta cujos arquivos devem ir para outro canal do Telegram, por exemplo /Fotos.",
    ),
    (
        "Folder to send to another channel",
        "Pasta para enviar a outro canal",
    ),
    ("Unavailable channel {}", "Canal indisponível {}"),
    ("Drive primary channel", "Canal principal do drive"),
    ("Upload channel", "Canal de envio"),
    (
        "Only broadcast channels are available. Choose the drive's main channel to send this folder there.",
        "Só canais de transmissão estão disponíveis. Escolha o canal principal do drive para enviar esta pasta para lá.",
    ),
    ("Save destination", "Salvar destino"),
    (
        "Sign out of Telegram on this agent? You will need to authenticate again before mounting drives.",
        "Sair do Telegram neste agente? Você precisará entrar de novo antes de montar drives.",
    ),
    (
        "This does not delete drive contents or remote messages.",
        "Isto não apaga o conteúdo dos drives nem as mensagens remotas.",
    ),
    ("Sign out", "Sair da conta"),
    (
        "Stop the background agent? The desktop window will close after the request completes.",
        "Parar o agente em segundo plano? A janela vai fechar quando o pedido terminar.",
    ),
    ("Uploads are still pending", "Ainda há envios pendentes"),
    (
        "{} files · {} not yet confirmed",
        "{} arquivos · {} ainda sem confirmação",
    ),
    ("Stop agent", "Parar o agente"),
    (
        "Closing this window keeps TeleFS in the notification area. Your agent and transfers will continue.",
        "Fechar esta janela mantém o TeleFS na área de notificação. O agente e as transferências continuam.",
    ),
    ("Hide window", "Esconder a janela"),
    (
        "Create a new volume with its own private Telegram storage channel.",
        "Crie um novo volume com seu próprio canal privado de armazenamento no Telegram.",
    ),
    ("Drive name", "Nome do drive"),
    (
        "Drive names may use up to {} UTF-8 bytes.",
        "Nomes de drive podem ter até {} bytes em UTF-8.",
    ),
    ("Explorer label", "Nome no Explorer"),
    ("Mount location", "Onde montar"),
    ("Drive letter", "Letra de unidade"),
    ("Empty folder", "Pasta vazia"),
    ("Available drive letter", "Letra de unidade livre"),
    (
        "No unused drive letters were found. Choose an empty folder instead.",
        "Nenhuma letra de unidade livre foi encontrada. Escolha uma pasta vazia.",
    ),
    (
        "Letters currently in use are excluded from this list.",
        "As letras em uso ficam fora desta lista.",
    ),
    (
        "{}: is already in use by another drive or device, so {}: is suggested instead.",
        "{}: já está em uso por outro drive ou dispositivo, então sugerimos {}:.",
    ),
    (
        "Automatic mounting is off",
        "A montagem automática está desligada",
    ),
    ("{} drive{}", "{} drive{}"),
    ("Empty folder path", "Caminho da pasta vazia"),
    ("Choose...", "Escolher..."),
    ("choose the mount folder", "escolher a pasta de montagem"),
    (
        "Reconnect from another PC or after reinstall with channel_id from drives.json.",
        "Reconecte de outro PC ou após reinstalar com o channel_id do drives.json.",
    ),
    (
        "Could not prepare an empty mount folder here.",
        "Não foi possível preparar uma pasta vazia para a montagem aqui.",
    ),
    (
        "Choose a folder to mount the drive in.",
        "Escolha a pasta onde o drive será montado.",
    ),
    (
        "Windows could not read the selected folder.",
        "O Windows não conseguiu ler a pasta selecionada.",
    ),
    (
        "Choosing a mount folder is supported on Windows only.",
        "A escolha de uma pasta de montagem só está disponível no Windows.",
    ),
    (
        "Mount automatically when the agent starts",
        "Montar automaticamente quando o agente iniciar",
    ),
    (
        "Automatic mounting is off. After every restart your drive stays disconnected until you mount it by hand.",
        "A montagem automática está desligada. Depois de cada reinício o drive fica desconectado até você montá-lo na mão.",
    ),
    (
        "Advanced: use an existing marked channel",
        "Avançado: usar um canal marcado já existente",
    ),
    ("Channel ID", "ID do canal"),
    ("Create drive", "Criar o drive"),
    ("Turn encryption off?", "Desligar a criptografia?"),
    (
        "Change encryption password",
        "Trocar a senha da criptografia",
    ),
    ("Restore catalog?", "Restaurar o catálogo?"),
    (
        "Choose a channel for a folder",
        "Escolher um canal para uma pasta",
    ),
    ("Sign out?", "Sair da conta?"),
    ("Stop the agent?", "Parar o agente?"),
    (
        "Keep running in the notification area",
        "Continuar rodando na área de notificação",
    ),
    ("Cancel", "Cancelar"),
    ("Working…", "Trabalhando…"),
    ("Dismiss notification", "Dispensar o aviso"),
    ("{} pending", "{} pendentes"),
    (
        "{} pending · {} dirty cache data",
        "{} pendentes · {} de cache aguardando confirmação",
    ),
    ("Remote files", "Arquivos remotos"),
    // first run
    ("Welcome to TeleFS", "Bem-vindo ao TeleFS"),
    ("Choose your language", "Escolha o idioma"),
    (
        "You can change this later in Settings.",
        "Você pode mudar isso depois em Configurações.",
    ),
    (
        "TeleFS starts with Windows by default, so your drives are ready when you sign in.",
        "O TeleFS inicia com o Windows por padrão, para seus drives estarem prontos quando você entrar.",
    ),
    (
        "Don't start with Windows",
        "Não quero iniciar com o Windows",
    ),
    ("Start with Windows", "Iniciar com o Windows"),
    ("Sign in to Telegram", "Entre no Telegram"),
    ("Step {} of 4: {} · {}", "Etapa {} de 4: {} · {}"),
    ("Completed", "Concluída"),
    ("Next", "Próxima"),
    (
        "TeleFS will start with Windows.",
        "O TeleFS vai iniciar com o Windows.",
    ),
    (
        "TeleFS will not start with Windows. Every startup entry it used was removed.",
        "O TeleFS não vai iniciar com o Windows. Todas as entradas de inicialização que ele usava foram removidas.",
    ),
    (
        "Starting with Windows is still on: {}",
        "A inicialização com o Windows continua ligada: {}",
    ),
    (
        "Starting with Windows is off. TeleFS will not turn it on again by itself.",
        "A inicialização com o Windows está desligada. O TeleFS não vai ligá-la de novo sozinho.",
    ),
    ("Get started", "Começar"),
    (
        "If you forget this password, encrypted files cannot be recovered. Tick the box to confirm.",
        "Se você esquecer esta senha, os arquivos criptografados não poderão ser recuperados. Marque a caixa para confirmar.",
    ),
    (
        "a startup entry is still present",
        "ainda existe uma entrada de inicialização",
    ),
    (
        "turn off starting with Windows",
        "desligar a inicialização com o Windows",
    ),
    ("Use this language", "Usar este idioma"),
    // forms
    ("New drive", "Novo drive"),
    ("Give the drive a name.", "Dê um nome ao drive."),
    (
        "The name can use at most {} UTF-8 bytes.",
        "O nome pode ter no máximo {} bytes em UTF-8.",
    ),
    (
        "The volume label can have at most {} characters.",
        "O nome do volume pode ter no máximo {} caracteres.",
    ),
    ("Pick a drive letter.", "Escolha uma letra de unidade."),
    (
        "Pick an empty folder to show the drive in.",
        "Escolha uma pasta vazia para mostrar o drive.",
    ),
    (
        "Use the folder's full path, like D:\\TeleFS.",
        "Use o caminho completo da pasta, como D:\\TeleFS.",
    ),
    (
        "The channel id is a number, like -1001234567890.",
        "O id do canal é um número, como -1001234567890.",
    ),
    (
        "The local cache must be between {} and {} GB.",
        "O cache local precisa ficar entre {} e {} GB.",
    ),
    ("At least {} characters", "Pelo menos {} caracteres"),
    (
        "Use at least {} characters for the password.",
        "Use pelo menos {} caracteres na senha.",
    ),
    ("That password is too long.", "Essa senha é longa demais."),
    (
        "The two passwords do not match.",
        "As duas senhas não são iguais.",
    ),
    ("Enter your phone number.", "Digite seu número de telefone."),
    (
        "Use digits only (spaces, dashes and brackets are fine).",
        "Use só dígitos (espaços, traços e parênteses podem).",
    ),
    (
        "That number is too short. Include the area code.",
        "Esse número é curto demais. Inclua o DDD.",
    ),
    ("That number is too long.", "Esse número é longo demais."),
    ("phone ending in {}", "telefone terminado em {}"),
    ("your phone", "seu telefone"),
    // tray and toasts
    ("Open TeleFS", "Abrir o TeleFS"),
    ("Open {} ({})", "Abrir {} ({})"),
    ("Unmount {}", "Desmontar {}"),
    ("Mount {}", "Montar {}"),
    ("Unlock {}\u{2026}", "Desbloquear {}\u{2026}"),
    (
        "Remember the password on this PC",
        "Lembrar a senha neste PC",
    ),
    (
        "Anyone using this Windows account can then open the drive. It is saved the next time you unlock it.",
        "Quem usar esta conta do Windows poderá abrir o drive. A senha é salva na próxima vez que você desbloquear.",
    ),
    ("Quit TeleFS", "Sair do TeleFS"),
    (
        "Enter the code Telegram sent you.",
        "Digite o código que o Telegram enviou.",
    ),
    (
        "Enter your two-step verification password.",
        "Digite a senha da verificação em duas etapas.",
    ),
    ("Mount {} before opening it.", "Monte {} antes de abri-lo."),
    ("Enter the drive's password.", "Digite a senha do drive."),
    ("Enter the current password.", "Digite a senha atual."),
    (
        "Log into Telegram before importing chats.",
        "Entre no Telegram antes de importar conversas.",
    ),
    (
        "Log into Telegram before importing a chat.",
        "Entre no Telegram antes de importar uma conversa.",
    ),
    (
        "Snapshot intervals must be between 5 minutes and 24 hours.",
        "O intervalo dos instantâneos precisa ficar entre 5 minutos e 24 horas.",
    ),
    (
        "Log into Telegram before changing folder destinations.",
        "Entre no Telegram antes de mudar os destinos de pastas.",
    ),
    ("Could not {}: {}", "Não foi possível {}: {}"),
    (
        "update the notification-area menu",
        "atualizar o menu da área de notificação",
    ),
    ("Unmount {} before {}.", "Desmonte {} antes de {}."),
    ("removing it", "removê-lo"),
    ("changing encryption", "mudar a criptografia"),
    ("restoring its catalog", "restaurar o catálogo"),
    (
        "{} is ready. Mount it to use it.",
        "{} está pronto. Monte-o para usar.",
    ),
    ("{} will be uploaded.", "{} será enviado."),
    (
        "{} went back to its last uploaded version.",
        "{} voltou à última versão enviada.",
    ),
    (
        "Snapshot schedule set to {}.",
        "Agenda dos instantâneos definida para {}.",
    ),
    (
        "Automatic backup frequency set to {}.",
        "Frequência do backup automático definida para {}.",
    ),
    (
        "{} was restored from its latest backup.",
        "{} foi restaurado a partir do último backup.",
    ),
    (
        "The result of restoring {} is unknown. Check the drive before trying again.",
        "O resultado da restauração de {} é desconhecido. Confira o drive antes de tentar de novo.",
    ),
    ("The agent did not answer: {}", "O agente não respondeu: {}"),
    ("{}: {}", "{}: {}"),
    ("{} is mounted at {}.", "{} está montado em {}."),
    ("{} is mounted.", "{} está montado."),
    ("{} was unmounted.", "{} foi desmontado."),
    ("{} was removed from this PC.", "{} foi removido deste PC."),
    ("{} is unlocked.", "{} está desbloqueado."),
    (
        "New files on {} will be encrypted.",
        "Os novos arquivos de {} serão criptografados.",
    ),
    (
        "New files on {} will not be encrypted. Encrypted files stay readable.",
        "Os novos arquivos de {} não serão criptografados. Os arquivos já criptografados continuam legíveis.",
    ),
    (
        "The password of {} was changed.",
        "A senha de {} foi trocada.",
    ),
    ("Wrong password. Try again.", "Senha errada. Tente de novo."),
    (
        "That password does not open this drive's key.",
        "Essa senha não abre a chave deste drive.",
    ),
    (
        "The current password is not right.",
        "A senha atual não está certa.",
    ),
    (
        "That code is not right. Use the latest code Telegram sent.",
        "Esse código não está certo. Use o último código que o Telegram enviou.",
    ),
    (
        "That code expired. Start over to get a new one.",
        "Esse código expirou. Recomece para receber um novo.",
    ),
    (
        "Telegram does not accept that phone number.",
        "O Telegram não aceita esse número de telefone.",
    ),
    (
        "Telegram has banned this phone number.",
        "O Telegram baniu este número de telefone.",
    ),
    (
        "No Telegram account uses this number. Create one in the Telegram app first.",
        "Nenhuma conta do Telegram usa este número. Crie uma no app do Telegram primeiro.",
    ),
    (
        "Too many attempts. Wait a while before trying again.",
        "Tentativas demais. Espere um pouco antes de tentar de novo.",
    ),
    (
        "This copy of TeleFS has no valid Telegram API key.",
        "Esta cópia do TeleFS não tem uma chave de API do Telegram válida.",
    ),
    (
        "Windows could not open {}",
        "O Windows não conseguiu abrir {}",
    ),
    (
        "Windows registry error {}",
        "Erro do registro do Windows {}",
    ),
    (
        "Windows sign-in startup is supported on Windows",
        "A inicialização com o Windows só funciona no Windows",
    ),
    (
        "Windows could not create the desktop instance lock ({})",
        "O Windows não conseguiu criar o bloqueio de instância única ({})",
    ),
    (
        "Windows could not create the desktop shutdown signal ({})",
        "O Windows não conseguiu criar o sinal de encerramento da janela do TeleFS ({})",
    ),
    (
        "Windows could not inspect the TeleFS desktop lock ({code})",
        "O Windows não conseguiu verificar o bloqueio da janela do TeleFS ({code})",
    ),
    (
        "The running TeleFS desktop must be closed manually before updating.",
        "Feche manualmente a janela do TeleFS em execução antes de atualizar.",
    ),
    (
        "Windows could not close the TeleFS desktop ({code})",
        "O Windows não conseguiu fechar a janela do TeleFS ({code})",
    ),
    (
        "The TeleFS desktop did not close in time; close it and retry.",
        "A janela do TeleFS não fechou a tempo; feche-a e tente novamente.",
    ),
    ("TeleFS logo", "Logo do TeleFS"),
    ("Run entry {}", "Entrada de inicialização {}"),
    ("Startup shortcut {}", "Atalho na pasta Inicializar {}"),
    ("scheduled task {}", "tarefa agendada {}"),
    (
        "could not delete the scheduled task {}",
        "não foi possível apagar a tarefa agendada {}",
    ),
    ("{}  ·  {}", "{}  ·  {}"),
    ("{} → {}", "{} → {}"),
    ("{} ({})", "{} ({})"),
    ("e.g. Archive", "Ex.: Arquivo"),
    ("open the selected path", "abrir o caminho selecionado"),
    ("open the link", "abrir o link"),
    ("copy the diagnostics", "copiar os diagnósticos"),
    (
        "change Windows sign-in startup",
        "alterar a inicialização com o Windows",
    ),
    ("save window settings", "salvar as configurações da janela"),
    (
        "start the background agent",
        "iniciar o agente em segundo plano",
    ),
    ("reconnect to the agent", "reconectar ao agente"),
    (
        "check Windows components",
        "verificar os componentes do Windows",
    ),
    ("hide the window", "ocultar a janela"),
    ("show the window", "mostrar a janela"),
    ("close TeleFS", "fechar o TeleFS"),
    (
        "turn off start with Windows",
        "desativar a inicialização com o Windows",
    ),
    ("saved messages", "mensagens salvas"),
    ("group", "grupo"),
    ("channel", "canal"),
    (
        "The per-user settings directory is unavailable",
        "A pasta de configurações do usuário não está disponível",
    ),
    (
        "The application directory is unavailable",
        "A pasta do aplicativo não está disponível",
    ),
    (
        "Agent executable was not found at {}",
        "O executável do agente não foi encontrado em {}",
    ),
    (
        "Starting the agent is supported on Windows",
        "Iniciar o agente só é compatível com o Windows",
    ),
    (
        "Opening {} is supported on Windows",
        "Abrir {} só é compatível com o Windows",
    ),
    (
        "The agent request timed out.",
        "A solicitação ao agente excedeu o tempo limite.",
    ),
    (
        "The Windows Startup folder is unavailable.",
        "A pasta Inicializar do Windows não está disponível.",
    ),
    (
        "Could not read the Windows Startup folder.",
        "Não foi possível ler a pasta Inicializar do Windows.",
    ),
    (
        "Could not query the scheduled task {}",
        "Não foi possível consultar a tarefa agendada {}",
    ),
    ("Backup failed: {}", "Falha no backup: {}"),
    ("QR sign-in failed: {}", "Falha no login por QR: {}"),
    (
        "Remote snapshot head {} changed; the local catalog was kept as a conflict copy at {}",
        "O cabeçalho remoto do instantâneo {} mudou; o catálogo local foi preservado como cópia de conflito em {}",
    ),
    (
        "{} events were dropped because this client was too slow",
        "{} eventos foram descartados porque este cliente estava lento",
    ),
    ("no such drive", "Esse drive não existe"),
    (
        "selected chat is not accessible",
        "O chat selecionado não está acessível",
    ),
    (
        "import the chat before listing its documents",
        "Importe o chat antes de listar os documentos",
    ),
    (
        "snapshot interval is outside allowed bounds",
        "O intervalo do instantâneo está fora dos limites permitidos",
    ),
    (
        "another drive already uses that mount point",
        "Outro drive já usa esse ponto de montagem",
    ),
    (
        "another drive already uses that Telegram channel",
        "Outro drive já usa esse canal do Telegram",
    ),
    (
        "that Telegram channel is being created by another request",
        "Esse canal do Telegram está sendo criado por outra solicitação",
    ),
    (
        "folder must be a top-level directory",
        "A pasta precisa ser um diretório de primeiro nível",
    ),
    (
        "mount the drive before mapping a folder",
        "Monte o drive antes de associar uma pasta",
    ),
    (
        "folder must be an existing top-level directory",
        "A pasta precisa ser um diretório de primeiro nível existente",
    ),
    (
        "selected channel is not accessible",
        "O canal selecionado não está acessível",
    ),
    (
        "folder mappings require an existing Telegram channel",
        "O mapeamento de pastas exige um canal existente do Telegram",
    ),
    (
        "selected channel has no usable access reference",
        "O canal selecionado não tem uma referência de acesso válida",
    ),
    ("log in to Telegram first", "Entre no Telegram primeiro"),
    (
        "the previous unmount is still in progress; unmount again to wait for it",
        "A desmontagem anterior ainda está em andamento; solicite outra desmontagem e aguarde",
    ),
    (
        "unlock the drive with its password first",
        "Desbloqueie o drive com a senha antes de continuar",
    ),
    (
        "an interrupted catalog restore must be recovered before mounting; restart the agent",
        "Uma restauração de catálogo interrompida precisa ser recuperada antes da montagem; reinicie o agente",
    ),
    (
        "the local volume has incomplete state; it was kept untouched",
        "O volume local está incompleto e foi mantido sem alterações",
    ),
    (
        "that channel is not a TeleFS volume of this account",
        "Esse canal não é um volume TeleFS desta conta",
    ),
    (
        "that volume was written by a newer version",
        "Esse volume foi gravado por uma versão mais recente",
    ),
    ("unmount the drive first", "Desmonte o drive primeiro"),
    (
        "pending writes are still in memory; save them to disk before removing the drive",
        "Ainda há gravações na memória; salve-as no disco antes de remover o drive",
    ),
    (
        "Pending writes remain in memory after an unsuccessful unmount. Keep TeleFS open and retry unmount before mounting again.",
        "As gravações pendentes continuam na memória após uma desmontagem sem sucesso. Mantenha o TeleFS aberto e tente desmontar novamente antes de montar o drive.",
    ),
    (
        "save pending writes to disk before changing encryption",
        "Salve as gravações pendentes no disco antes de alterar a criptografia",
    ),
    ("the drive is not mounted", "O drive não está montado"),
    (
        "unmount the drive before changing encryption",
        "Desmonte o drive antes de alterar a criptografia",
    ),
    ("a password is required", "É necessária uma senha"),
    (
        "the encrypted snapshot has no recoverable master key; use the original device to publish a recovery envelope",
        "O instantâneo criptografado não tem uma chave mestra recuperável; use o dispositivo original para publicar um envelope de recuperação",
    ),
    (
        "the drive already holds encrypted data that only its key can read; encryption cannot be turned off",
        "O drive já contém dados criptografados que só a chave dele pode abrir; não é possível desativar a criptografia",
    ),
    (
        "unmount the drive before restoring",
        "Desmonte o drive antes de restaurar",
    ),
    (
        "save pending writes to disk before restoring the catalog",
        "Salve as gravações pendentes no disco antes de restaurar o catálogo",
    ),
    ("unlock the drive first", "Desbloqueie o drive primeiro"),
    (
        "an interrupted catalog restore must be recovered by restarting the agent",
        "Uma restauração de catálogo interrompida precisa ser recuperada reiniciando o agente",
    ),
    (
        "the drive has changes that were not uploaded yet; let them finish first",
        "O drive tem alterações que ainda não foram enviadas; aguarde o envio antes de continuar",
    ),
    (
        "that is not a Telegram channel id; use the number or the -100... form",
        "Esse não é um ID de canal do Telegram; use o número ou o formato -100...",
    ),
    ("agent is shutting down", "O agente está sendo encerrado"),
    (
        "the drive is partly unmounted; unmount again, mount it, then turn sync on",
        "O drive está parcialmente desmontado; desmonte novamente, monte-o e então ative a sincronização",
    ),
    ("Partly unmounted", "Parcialmente desmontado"),
    (
        "Everything is uploaded. Unmount this drive again to finish.",
        "Tudo foi enviado. Desmonte este drive novamente para concluir.",
    ),
    (
        "Syncing and backups are stopped. Unmount this drive again to finish, then mount it.",
        "Sincronização e backups estão parados. Desmonte este drive novamente para concluir e depois monte-o.",
    ),
    (
        "a drive is still unmounting; retry shutdown after it finishes",
        "Um drive ainda está sendo desmontado; tente encerrar novamente depois que terminar",
    ),
    (
        "the unmount is still in progress (files may be open); unmount again to wait for it",
        "A desmontagem ainda está em andamento (talvez haja arquivos abertos); solicite outra desmontagem e aguarde",
    ),
    (
        "Could not save pending RAM writes to disk. The edits remain only in memory; keep TeleFS open, fix the disk problem, and retry unmount.",
        "Não foi possível salvar no disco as gravações pendentes da memória. As alterações continuam apenas na memória; mantenha o TeleFS aberto, resolva o problema no disco e tente desmontar novamente.",
    ),
    (
        "the drive is not encrypted",
        "O drive não está criptografado",
    ),
    ("invalid drive id", "O ID do drive é inválido"),
    ("name is empty", "O nome está vazio"),
    ("mount_point is empty", "O ponto de montagem está vazio"),
    ("chat_id is zero", "O ID do chat não pode ser zero"),
    (
        "folder must be one top-level directory outside /Telegram",
        "A pasta deve ser um único diretório de primeiro nível fora de /Telegram",
    ),
    (
        "response exceeds the IPC frame limit; request less data",
        "A resposta excede o limite do canal IPC; solicite menos dados",
    ),
    (
        "too many imports are running",
        "Muitas importações estão em andamento",
    ),
    ("no such import", "Essa importação não existe"),
    (
        "an import needs a source path and a destination starting with /",
        "A importação precisa de um caminho de origem e um destino iniciado por /",
    ),
    ("Enable read cache", "Ativar cache de leitura"),
    ("Local cache size", "Tamanho do cache local"),
    (
        "The cache keeps the files you have already opened on this disk, so opening them again does not download them. It only grows as you open files, up to this size. It writes to the disk: to spare an SSD, choose a folder on a hard drive or turn the read cache off in the drive's cache settings.",
        "O cache guarda no disco os arquivos que você já abriu, para não baixar de novo. Ele só cresce conforme você abre arquivos, até esse tamanho. Ele grava no disco: para poupar um SSD, escolha uma pasta num HD ou desligue o cache de leitura em \"Configurar o cache\" do disco.",
    ),
    ("Cache folder", "Pasta do cache"),
    ("Every so often", "De tempos em tempos"),
    ("Once a day at a set time", "Uma vez por dia em um horário"),
    (
        "If the PC is off at that time, it syncs at the next start.",
        "Se o PC estiver desligado nesse horário, sincroniza na próxima inicialização.",
    ),
    ("Hour", "Hora"),
    ("Minute", "Minuto"),
    ("Apply time", "Aplicar horário"),
    ("daily at {}", "todo dia às {}"),
    (
        "the sync time must be within one day",
        "o horário da sincronização precisa estar dentro de um dia",
    ),
    ("Use a size limit", "Usar um limite de tamanho"),
    ("Don't use a size limit", "Não usar limite de tamanho"),
    (
        "Without a size limit the cache still leaves 10% of the disk free.",
        "Sem limite de tamanho, o cache ainda deixa 10% do disco livre.",
    ),
    (
        "Delete what hasn't been opened in",
        "Apagar o que não é aberto há",
    ),
    ("days", "dias"),
    ("weeks", "semanas"),
    ("months", "meses"),
    ("{} used, no size limit", "{} em uso, sem limite de tamanho"),
    ("English (US)", "English (US)"),
    ("Português (Brasil)", "Português (Brasil)"),
    (
        "Cache limit must be between 1 and 500 GB.",
        "O limite do cache deve ficar entre 1 e 500 GB.",
    ),
    (
        "How file copies are saved",
        "Como as cópias de arquivos são salvas",
    ),
    (
        "Save my SSD: your drive lasts longer.",
        "Poupar meu SSD: seu disco dura mais.",
    ),
    (
        "If power goes out during a copy, you must copy it again.",
        "Se faltar luz durante uma cópia, você precisa copiá-la de novo.",
    ),
    (
        "Uses up to {} MB of memory per drive for the copy buffer, plus 1 MB per active upload.",
        "Usa até {} MB de memória por drive para a cópia, mais 1 MB por envio ativo.",
    ),
    (
        "Above 20% of this PC's memory: the computer may get slow or freeze.",
        "Acima de 20% da memória deste PC: o computador pode ficar lento ou travar.",
    ),
    ("RAM buffer for this drive", "Memória de cópia deste drive"),
    ("Automatic ({} MB)", "Automático ({} MB)"),
    ("Safer if power fails", "Mais seguro contra queda de luz"),
    (
        "Updates go to disk first and use more SSD. After a sudden shutdown, you may need to keep or repeat the copy.",
        "As alterações vão primeiro para o disco e gastam mais o SSD. Após um desligamento repentino, talvez você precise manter ou refazer a cópia.",
    ),
    (
        "Uses up to 1 MB of memory per active upload.",
        "Usa até 1 MB de memória por envio ativo.",
    ),
    (
        "Takes effect the next time you mount a drive. Pending uploads keep their current mode.",
        "Vale quando você montar o drive novamente. Envios pendentes mantêm o modo atual.",
    ),
    ("RAM buffer limit", "Limite de memória"),
    (
        "This uses {} GB of memory. If the computer gets slow, pick a smaller limit.",
        "Isso usa {} GB de memória. Se o computador ficar lento, escolha um limite menor.",
    ),
    (
        "People with a hard disk can use this: it does not wear out the disk, the only possible downside is slower copies :)",
        "Usuários com HD podem usar: não gasta a vida útil do disco, o único problema possível seria a lentidão :)",
    ),
    (
        "The write-mode setting applies the next time a drive is mounted.",
        "A configuração do modo de gravação vale na próxima vez que o drive for montado.",
    ),
    (
        "Set each drive's read-cache behavior, size and location, and encryption from Drive settings.",
        "Defina o cache de leitura, o tamanho e o local de cada drive, além da criptografia, nas configurações do drive.",
    ),
    (
        "Add a drive to configure its read cache, cache location and encryption key.",
        "Adicione um drive para configurar o cache de leitura, o local do cache e a chave de criptografia.",
    ),
    (
        "Choose the maximum local cache size for this drive.",
        "Escolha o tamanho máximo do cache local deste drive.",
    ),
    ("Save settings", "Salvar configurações"),
    ("Thumbnail and icon cache", "Cache de miniaturas e ícones"),
    (
        "The thumbnail cache can use at most 10 GB.",
        "O cache de miniaturas pode usar no máximo 10 GB.",
    ),
    (
        "Downloads the start of photos, videos and documents and the icons of programs in the background, so Explorer draws them quickly. 0 GB turns it off.",
        "Baixa em segundo plano o começo de fotos, vídeos e documentos e os ícones de programas, para o Explorador desenhá-los rápido. 0 GB desliga.",
    ),
    (
        "The cache settings apply the next time the drive is mounted.",
        "As configurações do cache serão aplicadas quando o drive for montado novamente.",
    ),
    (
        "Drive size shown by Windows",
        "Tamanho do drive exibido pelo Windows",
    ),
    (
        "This is only what Windows shows: your storage has no total limit.",
        "Isso é só o que o Windows exibe: o armazenamento não tem limite total.",
    ),
    (
        "The drive size must be between 1 GB and 8 PB.",
        "O tamanho do drive deve ficar entre 1 GB e 8 PB.",
    ),
    (
        "Each drive keeps its cache in a separate subfolder here.",
        "Cada drive guarda o próprio cache em uma subpasta separada deste local.",
    ),
    (
        "Leave blank to use this drive's default cache folder.",
        "Deixe em branco para usar a pasta de cache padrão deste drive.",
    ),
    (
        "The drive must be unmounted before changing read-cache settings.",
        "Desmonte o drive antes de alterar as configurações do cache de leitura.",
    ),
    (
        "The drive settings apply the next time the drive is mounted.",
        "As configurações do drive serão aplicadas quando ele for montado novamente.",
    ),
    (
        "Use a full path for the cache folder.",
        "Informe o caminho completo da pasta do cache.",
    ),
    (
        "The cache location must be a folder.",
        "O local do cache precisa ser uma pasta.",
    ),
    (
        "Unmount the drive before changing read-cache settings.",
        "Desmonte o drive antes de alterar as configurações do cache de leitura.",
    ),
    (
        "The cache has unconfirmed data. Let uploads finish before changing its location.",
        "O cache contém dados sem confirmação remota. Aguarde o envio terminar antes de mudar o local.",
    ),
    ("cache folder is empty", "a pasta do cache está vazia"),
    (
        "The sync setting of this drive is damaged. Turn sync off here, then you can turn it on again.",
        "A configuração de sincronização deste drive está danificada. Desligue a sincronização aqui; depois você pode ligá-la de novo.",
    ),
    (
        "Keep this drive in step with my other PCs",
        "Manter este drive em sincronia com meus outros PCs",
    ),
    (
        "Turn it on here first, then on the other PC.",
        "Ligue primeiro aqui e depois no outro PC.",
    ),
    ("Up to date", "Em dia"),
    ("Uploads are paused", "Os envios estão pausados"),
    (
        "Checking for changes from other PCs…",
        "Verificando alterações de outros PCs…",
    ),
    (
        "Could not check changes from other PCs",
        "Não foi possível verificar alterações de outros PCs",
    ),
    ("Changes still to send: {}", "Alterações a enviar: {}"),
    (
        "Files waiting to upload: {}",
        "Arquivos aguardando envio: {}",
    ),
    (
        "Conflicting copies to review: {}",
        "Cópias em conflito para revisar: {}",
    ),
    (
        "Their names say which PC they came from.",
        "O nome de cada uma diz de qual PC veio.",
    ),
    ("Remove {}", "Remover {}"),
    ("Remove {} for good", "Remover {} de vez"),
    ("Keep it", "Manter"),
    (
        "Only for a PC that will not come back: files it has not caught up with may stop opening there.",
        "Só para um PC que não vai voltar: arquivos que ele ainda não recebeu podem parar de abrir lá.",
    ),
    (
        "Telegram did not finish listing this chat; the previous folder was kept",
        "O Telegram não terminou de listar esta conversa; a pasta anterior foi mantida",
    ),
    (
        "the wait for Telegram was cancelled",
        "a espera pelo Telegram foi cancelada",
    ),
    (
        "the drive is busy sending files; try again later",
        "o drive está ocupado enviando arquivos; tente novamente mais tarde",
    ),
    (
        "remote snapshot changed during publication",
        "o instantâneo remoto mudou durante a publicação",
    ),
    (
        "backup postponed until this PC's changes are uploaded and sent to the other PCs; check Uploads for paused or failed files",
        "backup adiado até as alterações deste PC serem enviadas e informadas aos outros PCs; confira em Envios se há arquivos pausados ou com falha",
    ),
    (
        "published snapshot head is missing",
        "o cabeçalho do instantâneo publicado não foi encontrado",
    ),
    (
        "Edits that are not uploaded yet exist only in memory. Keep TeleFS open until they are uploaded, then retry unmount.",
        "As alterações ainda não enviadas existem somente na memória. Mantenha o TeleFS aberto até o envio terminar e tente desmontar de novo.",
    ),
    (
        "authentication request cancelled by logout or shutdown",
        "a autenticação foi cancelada pela saída da conta ou pelo encerramento",
    ),
    (
        "TeleFS is signing out or closing",
        "O TeleFS está saindo da conta ou encerrando",
    ),
    (
        "this chat is not imported",
        "esta conversa não está importada",
    ),
    (
        "a sync message is still being sent; try disabling sync again",
        "uma mensagem de sincronização ainda está sendo enviada; tente desativar a sincronização de novo",
    ),
    (
        "Paused or failed uploads exist only in memory. Resume or cancel the paused ones and copy failed files elsewhere, then retry unmount.",
        "Há envios pausados ou com falha que existem somente na memória. Retome ou cancele os pausados, copie os arquivos com falha para outro lugar e tente desmontar de novo.",
    ),
    (
        "the local drive data is incomplete; its registration and files were kept",
        "os dados locais do drive estão incompletos; o cadastro e os arquivos foram mantidos",
    ),
    (
        "Checking for updates took too long. Try again.",
        "A verificação de atualizações demorou demais. Tente novamente.",
    ),
    (
        "Preparing the update took too long. Try again.",
        "A preparação da atualização demorou demais. Tente novamente.",
    ),
    (
        "The selected upload has changed; refresh the upload list before cancelling.",
        "O envio selecionado mudou; atualize a lista de envios antes de cancelar.",
    ),
    (
        "The selected upload has changed or finished; refresh the upload list.",
        "O envio selecionado mudou ou terminou; atualize a lista de envios.",
    ),
    (
        "mount the drive before turning this on",
        "monte o drive antes de ligar esta opção",
    ),
    (
        "no free folder name for the channel",
        "não há nome de pasta livre para o canal",
    ),
    (
        "the drive has an invalid folder name",
        "o drive tem um nome de pasta inválido",
    ),
    (
        "the cache folder is not a safe place to delete from",
        "não é seguro apagar arquivos da pasta do cache",
    ),
    ("mount failed: {}", "Falha ao montar: {}"),
    (
        "cannot inspect the mount folder {}",
        "não foi possível examinar a pasta de montagem {}",
    ),
    (
        "the mount point {} is a file, not a folder",
        "o ponto de montagem {} é um arquivo, não uma pasta",
    ),
    (
        "the mount folder {} is not empty; choose an empty folder",
        "a pasta de montagem {} não está vazia; escolha uma pasta vazia",
    ),
    (
        "catalog restore needs recovery before mounting: {}",
        "A restauração do catálogo precisa ser recuperada antes de montar: {}",
    ),
    (
        "could not install the remote catalog: {}",
        "Não foi possível instalar o catálogo remoto: {}",
    ),
    (
        "could not install the restored catalog (the current one is kept): {}",
        "Não foi possível instalar o catálogo restaurado (o atual foi mantido): {}",
    ),
    (
        "Could not refresh imported chat {}",
        "Não foi possível atualizar a conversa importada {}",
    ),
    (
        "a drive is still unmounting; retry sign-out after it finishes",
        "Um drive ainda está sendo desmontado; tente sair da conta de novo quando terminar",
    ),
    (
        "could not delete the local files of the removed drive: {}",
        "Não foi possível apagar os arquivos locais do drive removido: {}",
    ),
    ("Recycle bin", "Lixeira"),
    ("The recycle bin is empty.", "A lixeira está vazia."),
    ("Restore", "Restaurar"),
    ("{} · deleted {} days ago", "{} · excluído há {} dias"),
    ("Empty recycle bin", "Esvaziar a lixeira"),
    ("Delete for good", "Apagar de vez"),
    (
        "Everything in the recycle bin is deleted for good. This cannot be undone.",
        "Tudo o que está na lixeira será apagado de vez. Não dá para desfazer.",
    ),
    ("The file was restored.", "O arquivo foi restaurado."),
    ("The recycle bin was emptied.", "A lixeira foi esvaziada."),
    ("Accent colour", "Cor de destaque"),
    ("Blue", "Azul"),
    ("Green", "Verde"),
    ("Purple", "Roxo"),
    ("Orange", "Laranja"),
];
