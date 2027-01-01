//! pt-BR translations, part 2 (settings, diagnostics, dialogs, forms, toasts, tray, first run).

pub static PT_B: &[(&str, &str)] = &[
    (
        "A release version is required.",
        "A versão da publicação é obrigatória.",
    ),
    ("Settings", "Configurações"),
    ("Agent log lines", "Linhas do log do agente"),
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
    ("Language", "Idioma"),
    ("English (US) · en-US", "English (US) · en-US"),
    ("Português (Brasil) · pt-BR", "Português (Brasil) · pt-BR"),
    ("Startup and window", "Início e janela"),
    (
        "Keep TeleFS in the notification area",
        "Manter o TeleFS na área de notificação",
    ),
    (
        "Start the agent when it is unavailable",
        "Iniciar o agente quando ele não estiver disponível",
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
    ("Download WinFsp", "Baixar o WinFsp"),
    (
        "Checking whether the required driver is installed…",
        "Verificando se o driver necessário está instalado…",
    ),
    ("Check now", "Verificar agora"),
    ("Account", "Conta"),
    ("Stop agent…", "Parar o agente…"),
    ("Diagnostics", "Diagnóstico"),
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
        "cleared is too large",
        "o hist\u{00f3}rico de limpeza \u{00e9} grande demais",
    ),
    ("No log lines loaded.", "Nenhuma linha de log carregada."),
    ("Close dialog", "Fechar a janela"),
    ("Delete from Telegram", "Apagar do Telegram"),
    ("Delete drive", "Apagar drive"),
    ("Delete drive ({})", "Apagar drive ({})"),
    (
        "Delete {}? There is no undo.",
        "Apagar {}? Não dá para desfazer.",
    ),
    (
        "This erases the drive on Telegram and for every device it is synced with.",
        "Isto apaga o drive no Telegram e em todos os aparelhos com que ele é sincronizado.",
    ),
    (
        "This erases the drive and all its files, on Telegram and on this computer.",
        "Isto apaga o drive e todos os arquivos dele, no Telegram e neste computador.",
    ),
    (
        "Files not sent yet are lost too.",
        "Os arquivos que ainda não foram enviados também se perdem.",
    ),
    (
        "The channels linked to these folders stay on Telegram: {}",
        "Os canais vinculados a estas pastas continuam no Telegram: {}",
    ),
    ("Type the drive's name", "Digite o nome do drive"),
    ("Checking the drive…", "Verificando o drive…"),
    ("deleting it", "apagá-lo"),
    ("{} was deleted.", "{} foi apagado."),
    (
        "The running TeleFS is older than this window. Restart TeleFS and try again.",
        "O TeleFS em execução é mais antigo que esta janela. Reinicie o TeleFS e tente de novo.",
    ),
    (
        "could not delete the local files of the drive: {}",
        "não foi possível apagar os arquivos locais do drive: {}",
    ),
    (
        "copy your files with the older TeleFS version, delete this folder, then delete the drive: {}",
        "copie seus arquivos com a versão anterior do TeleFS, apague esta pasta e depois apague o drive: {}",
    ),
    (
        "the drive is not upgraded yet; free disk space and restart TeleFS to delete it",
        "o drive ainda não foi atualizado; libere espaço em disco e reinicie o TeleFS para apagá-lo",
    ),
    (
        "the typed name is not the drive's name",
        "o nome digitado não é o nome do drive",
    ),
    (
        "Telegram is limiting requests right now. Nothing was deleted; try again in a few minutes.",
        "O Telegram está limitando os pedidos agora. Nada foi apagado; tente de novo em alguns minutos.",
    ),
    (
        "Could not reach Telegram. Nothing on this PC was deleted; try again.",
        "Não foi possível falar com o Telegram. Nada foi apagado neste PC; tente de novo.",
    ),
    (
        "another drive keeps folder files in this drive's channel; remove that drive from this PC first: {}",
        "outro drive guarda arquivos de pastas no canal deste drive; remova aquele drive deste PC primeiro: {}",
    ),
    (
        "The drive's channel is not in this Telegram account: it was already deleted, or it belongs to another account. Some files are only on this PC. Nothing was deleted; delete again to lose them with this PC's copy.",
        "O canal do drive não está nesta conta do Telegram: ele já foi apagado ou é de outra conta. Há arquivos que só estão neste PC. Nada foi apagado; apague de novo para perdê-los junto com a cópia deste PC.",
    ),
    (
        "Could not check whether another drive keeps folder files in this drive's channel. Nothing was deleted.",
        "Não foi possível verificar se outro drive guarda arquivos de pastas no canal deste drive. Nada foi apagado.",
    ),
    (
        "Another drive on this PC, {}, was saved by a newer version of TeleFS, so it cannot be checked. Nothing was deleted; update TeleFS on this PC and try again.",
        "Outro drive deste PC, {}, foi salvo por uma versão mais nova do TeleFS e não pode ser verificado. Nada foi apagado; atualize o TeleFS neste PC e tente de novo.",
    ),
    (
        "could not save the speed limits: {}",
        "não foi possível salvar os limites de velocidade: {}",
    ),
    (
        "Type the user name and password in their own fields.",
        "Digite o usuário e a senha nos campos próprios.",
    ),
    (
        "Type the port in its own field.",
        "Digite a porta no campo próprio.",
    ),
    (
        "Telegram did not delete the drive's channel. Nothing was deleted.",
        "O Telegram não apagou o canal do drive. Nada foi apagado.",
    ),
    (
        "The drive's channel was not in this Telegram account, so only this PC's copy was deleted.",
        "O canal do drive não estava nesta conta do Telegram, então só a cópia deste PC foi apagada.",
    ),
    (
        "Remove {} from this computer?",
        "Remover {} deste computador?",
    ),
    (
        "Only this computer is affected: the drive leaves this list and its local cache is deleted. Files on Telegram stay, and you can import the drive again.",
        "Só este computador é afetado: o drive sai da lista e o cache local dele é apagado. Os arquivos no Telegram ficam, e você pode importar o drive de novo.",
    ),
    ("Clear cache", "Limpar cache"),
    ("Clear the cache of {}?", "Limpar o cache de {}?"),
    (
        "Files already on Telegram are removed from this computer and downloaded again when opened. Files still waiting to upload are kept.",
        "Os arquivos que já estão no Telegram saem deste computador e são baixados de novo quando abertos. Os arquivos que ainda vão subir ficam guardados.",
    ),
    ("Freed {}", "Liberado {}"),
    ("Keep offline", "Manter offline"),
    ("Compress offline copies", "Comprimir cópias offline"),
    ("File or folder on the drive", "Arquivo ou pasta no drive"),
    (
        "Not enough room on the cache disk: {} more needed.",
        "Falta espaço no disco do cache: faltam {}.",
    ),
    (
        "files are still waiting to upload; mount the drive and let them finish first",
        "Ainda há arquivos esperando para subir. Monte o drive e deixe terminar primeiro.",
    ),
    (
        "the drive's latest file list is not saved on Telegram yet; mount the drive and save a snapshot first",
        "A lista mais recente de arquivos do drive ainda não está salva no Telegram. Monte o drive e salve um snapshot primeiro.",
    ),
    (
        "mount the drive first to clear its cache",
        "Monte o drive primeiro para limpar o cache dele.",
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
    ("Save cache limit", "Salvar o limite do cache"),
    ("Drive password", "Senha do drive"),
    ("Password hint: {}", "Dica de senha: {}"),
    ("Password hint (optional)", "Dica de senha (opcional)"),
    ("Not the password itself", "Não a própria senha"),
    (
        "The hint cannot contain the password.",
        "A dica não pode conter a senha.",
    ),
    ("Unlock drive", "Desbloquear o drive"),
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
        "Folder to send to another channel",
        "Pasta para enviar a outro canal",
    ),
    ("Unavailable channel {}", "Canal indisponível {}"),
    ("Drive primary channel", "Canal principal do drive"),
    ("Upload channel", "Canal de envio"),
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
    ("Drive name", "Nome do drive"),
    (
        "Sent to your Telegram app.",
        "Enviado para o seu app do Telegram.",
    ),
    ("Sent by SMS.", "Enviado por SMS."),
    ("Told in a phone call.", "Informado em uma ligação."),
    ("Call me", "Me ligar"),
    ("Send by SMS", "Enviar por SMS"),
    ("Send again", "Enviar de novo"),
    (
        "Sent to your login e-mail.",
        "Enviado para o seu e-mail de login.",
    ),
    (
        "Check your e-mail for the code.",
        "Veja o código no seu e-mail.",
    ),
    ("Login e-mail", "E-mail de login"),
    ("you@example.com", "voce@exemplo.com"),
    ("Send code", "Enviar código"),
    ("Enter a valid e-mail address.", "Digite um e-mail válido."),
    ("Same as the drive name", "Igual ao nome do drive"),
    (
        "Explorer shows the new name after the next mount.",
        "O Explorer mostra o novo nome depois da próxima montagem.",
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
        "Use an existing marked channel",
        "Usar um canal marcado já existente",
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
    ("Dismiss", "Dispensar"),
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
    ("Uploads that failed: {}", "Envios que falharam: {}"),
    (
        "Notify me when an upload fails",
        "Avisar quando um envio falhar",
    ),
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
        "This drive was saved by a newer version of TeleFS. Update TeleFS on this device",
        "Este drive foi salvo por uma versão mais nova do TeleFS. Atualize o TeleFS neste aparelho",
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
    ("Use cache", "Usar cache"),
    (
        "Without the cache, opening files, even frequent ones, is slower.",
        "Sem o cache, abrir arquivos, mesmo os usados com frequência, fica mais lento.",
    ),
    (
        "Cache for opening files (on disk)",
        "Cache para abrir arquivos (no disco)",
    ),
    (
        "Not the RAM used to copy files to the drive.",
        "Não é a memória RAM usada para copiar arquivos para o drive.",
    ),
    ("Written to SSD", "Gravado no SSD"),
    ("Hours", "Horas"),
    ("Day", "Dia"),
    ("Week", "Semana"),
    ("Days", "Dias"),
    ("Weeks", "Semanas"),
    ("Cache folder", "Pasta do cache"),
    ("Watched folder", "Pasta vigiada"),
    ("Folder on this PC", "Pasta neste PC"),
    (
        "Move: delete from this PC once it is on the drive",
        "Mover: apagar deste PC quando já estiver no drive",
    ),
    (
        "The originals are deleted from this PC.",
        "Os originais são apagados deste PC.",
    ),
    ("Stop watching", "Parar de vigiar"),
    (
        "Files go to /Backup/{} on the drive.",
        "Os arquivos vão para /Backup/{} no drive.",
    ),
    ("Watched folder: {}", "Pasta vigiada: {}"),
    (
        "Telegram does not accept this e-mail address. Use another one.",
        "O Telegram não aceita esse e-mail. Use outro.",
    ),
    (
        "Telegram has no other way to send the code. Start over to try again.",
        "O Telegram não tem outra forma de enviar o código. Recomece para tentar de novo.",
    ),
    (
        "backup before a move failed: {}",
        "falha no backup antes de mover: {}",
    ),
    ("could not make {}", "não foi possível criar {}"),
    (
        "the originals stay until the file list is backed up",
        "os originais ficam até haver backup da lista de arquivos",
    ),
    (
        "That folder holds a drive's cache.",
        "Essa pasta contém o cache de um drive.",
    ),
    (
        "Choose a cache folder away from the watched folders.",
        "Escolha uma pasta de cache fora das pastas vigiadas.",
    ),
    ("Watch this folder", "Vigiar esta pasta"),
    (
        "Choose a folder that exists, with its full path.",
        "Escolha uma pasta que exista, com o caminho completo.",
    ),
    (
        "Choose a folder, not a whole disk.",
        "Escolha uma pasta, não um disco inteiro.",
    ),
    (
        "That folder holds TeleFS's own data.",
        "Essa pasta guarda os dados do próprio TeleFS.",
    ),
    (
        "Choose a folder outside the TeleFS drives.",
        "Escolha uma pasta fora dos drives do TeleFS.",
    ),
    (
        "Show the recycle bin folder in the drive",
        "Mostrar a pasta da lixeira no drive",
    ),
    (
        "Show the earlier versions folder in the drive",
        "Mostrar a pasta das versões anteriores no drive",
    ),
    (
        "That folder is on a hard disk (HD): opening files is slower.",
        "Essa pasta está em um HD: abrir arquivos fica mais lento.",
    ),
    ("Every so often", "De tempos em tempos"),
    ("Once a day at a set time", "Uma vez por dia em um horário"),
    ("Hour", "Hora"),
    ("Minute", "Minuto"),
    ("daily at {}", "todo dia às {}"),
    (
        "the sync time must be within one day",
        "o horário da sincronização precisa estar dentro de um dia",
    ),
    ("Use a size limit", "Usar um limite de tamanho"),
    ("Don't use a size limit", "Não usar limite de tamanho"),
    (
        "Remove from cache what has not been opened in",
        "Tirar do cache o que não é aberto há",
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
        "Above 20% of this PC's memory: the computer may get slow or freeze.",
        "Acima de 20% da memória deste PC: o computador pode ficar lento ou travar.",
    ),
    ("RAM buffer for this drive", "Memória de cópia deste drive"),
    ("Automatic ({} MB)", "Automático ({} MB)"),
    ("Safer if power fails", "Mais seguro contra queda de luz"),
    ("RAM buffer limit", "Limite de memória"),
    (
        "The write-mode setting applies the next time a drive is mounted.",
        "A configuração do modo de gravação vale na próxima vez que o drive for montado.",
    ),
    (
        "Add a drive to configure its read cache, cache location and encryption key.",
        "Adicione um drive para configurar o cache de leitura, o local do cache e a chave de criptografia.",
    ),
    ("Save settings", "Salvar configurações"),
    ("Thumbnail and icon cache", "Cache de miniaturas e ícones"),
    (
        "The thumbnail cache can use at most 10 GB.",
        "O cache de miniaturas pode usar no máximo 10 GB.",
    ),
    (
        "Drive size shown by Windows",
        "Tamanho do drive exibido pelo Windows",
    ),
    (
        "The drive size must be between 1 GB and 8 PB.",
        "O tamanho do drive deve ficar entre 1 GB e 8 PB.",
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
        "the mount point {} is a link to another place; choose an empty folder",
        "o ponto de montagem {} é um atalho para outro lugar; escolha uma pasta vazia",
    ),
    (
        "cannot remove the old link in the mount folder {}",
        "não foi possível remover o atalho antigo da pasta de montagem {}",
    ),
    (
        "the mount folder {} is not empty; choose an empty folder",
        "a pasta de montagem {} não está vazia; escolha uma pasta vazia",
    ),
    (
        "the drive is not upgraded yet; free disk space and restart TeleFS to remove it",
        "o drive ainda não foi atualizado; libere espaço em disco e reinicie o TeleFS para removê-lo",
    ),
    (
        "the drive is not upgraded yet: free disk space and restart TeleFS",
        "o drive ainda não foi atualizado: libere espaço em disco e reinicie o TeleFS",
    ),
    (
        "copy your files with the older TeleFS version, delete this folder, then remove the drive: {}",
        "copie seus arquivos com a versão antiga do TeleFS, apague esta pasta e depois remova o drive: {}",
    ),
    (
        "the drive could not be upgraded, nothing was changed: {}",
        "não foi possível atualizar o drive, nada foi alterado: {}",
    ),
    (
        "an older TeleFS version added files after the upgrade; they are not shown here and stay in {}",
        "uma versão antiga do TeleFS adicionou arquivos depois da atualização; eles não aparecem aqui e continuam em {}",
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
    (
        "Showing the {} most recently deleted files.",
        "Mostrando os {} arquivos apagados mais recentemente.",
    ),
    ("The recycle bin was emptied.", "A lixeira foi esvaziada."),
    ("Accent colour", "Cor de destaque"),
    ("Blue", "Azul"),
    ("Green", "Verde"),
    ("Purple", "Roxo"),
    ("Orange", "Laranja"),
    ("Cancel all", "Cancelar tudo"),
    ("Package {} of {}", "Pacote {} de {}"),
    ("{} of {} files sent", "{} de {} arquivos enviados"),
    ("Windows is still copying", "O Windows ainda está copiando"),
    ("Sent since the start", "Enviado desde o início"),
    ("{} \u{b7} now", "{} \u{b7} agora"),
    ("{} \u{b7} {} s ago", "{} \u{b7} há {} s"),
    ("{} \u{b7} {} min {} s ago", "{} \u{b7} há {} min {} s"),
    (
        "Received from Windows: {} files · {}",
        "Recebido do Windows: {} arquivos · {}",
    ),
    ("Sent: {} files · {}", "Enviado: {} arquivos · {}"),
    ("All packages", "Todos os pacotes"),
    ("Previous package", "Pacote anterior"),
    ("Next package", "Próximo pacote"),
    ("Package {}", "Pacote {}"),
    (
        "1 package so far · Windows is still copying",
        "1 pacote até agora · o Windows ainda está copiando",
    ),
    (
        "{} packages so far · Windows is still copying",
        "{} pacotes até agora · o Windows ainda está copiando",
    ),
    (
        "{} files sent, {} waiting so far",
        "{} arquivos enviados, {} na fila até agora",
    ),
    ("Previous", "Anterior"),
    ("Cancel all uploads?", "Cancelar todos os envios?"),
    ("Cancel all uploads", "Cancelar todos os envios"),
    ("Keep uploading", "Continuar enviando"),
    ("Files to cancel: {}", "Arquivos a cancelar: {}"),
    (
        "What was not sent leaves the drive. Files already sent stay.",
        "O que não foi enviado sai do drive. Os arquivos já enviados ficam.",
    ),
    ("Copy", "Copiar"),
    (
        "The cache is full of files that are not uploaded yet. Let uploads finish, then try again.",
        "O cache está cheio de arquivos que ainda não foram enviados. Espere os envios terminarem e tente de novo.",
    ),
    (
        "This PC's disk is full. Free some space and try again.",
        "O disco deste PC está cheio. Libere espaço e tente de novo.",
    ),
    (
        "TeleFS could not read or write a file on this PC: {}",
        "O TeleFS não conseguiu ler ou gravar um arquivo neste PC: {}",
    ),
    (
        "TeleFS could not read or save the drive's file list: {}",
        "O TeleFS não conseguiu ler ou salvar a lista de arquivos do drive: {}",
    ),
    (
        "Could not reach Telegram. Check the connection and try again.",
        "Não foi possível falar com o Telegram. Verifique a conexão e tente de novo.",
    ),
    (
        "The copy of this file on this PC is damaged: {}",
        "A cópia deste arquivo neste PC está danificada: {}",
    ),
    ("Failed: {}", "Com falha: {}"),
    (
        "Telegram asked to wait {} before trying again.",
        "O Telegram pediu para esperar {} antes de tentar de novo.",
    ),
    (
        "transient storage error: flood wait of ",
        "erro temporário do Telegram: espera pedida de ",
    ),
    (
        "Telegram refused the operation: {}",
        "O Telegram recusou a operação: {}",
    ),
    // As the drive engine words them; `engine_message` explains them.
    (
        "cache is full of unconfirmed data",
        "o cache está cheio de dados não confirmados",
    ),
    ("i/o error: ", "erro de leitura ou gravação: "),
    ("database error: ", "erro no banco de dados: "),
    ("transient storage error: ", "erro temporário do Telegram: "),
    ("permanent storage error: ", "erro do Telegram: "),
    (
        "integrity check failed: ",
        "falha na verificação de integridade: ",
    ),
    ("Clear logs", "Limpar logs"),
    (
        "nothing was chosen to import",
        "nada foi escolhido para importar",
    ),
    ("What to bring", "O que trazer"),
    ("Photos", "Fotos"),
    ("Videos", "Vídeos"),
    ("Other files", "Outros arquivos"),
    ("From:", "A partir de:"),
    ("Always", "Sempre"),
    ("Last 30 days", "Últimos 30 dias"),
    ("Last year", "Último ano"),
    ("A date", "Uma data"),
    ("Date", "Data"),
    ("yyyy-mm-dd", "dd/mm/aaaa"),
    ("Drive settings saved.", "Configurações do drive salvas."),
    (
        "Delete these files and turn encryption off",
        "Apagar esses arquivos e desativar a criptografia",
    ),
    (
        "Files encrypted with this key: {}. Only this key can open them; delete them to turn encryption off.",
        "Arquivos criptografados com esta chave: {}. Só esta chave abre esses arquivos; apague-os para desativar a criptografia.",
    ),
    (
        "Uploads are still running from memory; change this after they finish.",
        "Ainda há envios saindo da memória; mude isto depois que terminarem.",
    ),
    (
        "{} files are only in memory. Wait for TeleFS to upload them.",
        "{} arquivos estão só na memória. Espere o TeleFS enviá-los.",
    ),
    (
        "{} files are only in memory and are lost if the PC shuts down. Wait for the upload to finish.",
        "{} arquivos estão só na memória e serão perdidos se o PC desligar. Espere o envio terminar.",
    ),
    ("Copy these files again", "Copie estes arquivos novamente"),
    (
        "{}: {} files were only in memory when TeleFS stopped.",
        "{}: {} arquivos estavam só na memória quando o TeleFS parou.",
    ),
    ("and {} more", "e mais {}"),
    ("ask Windows to wait", "pedir ao Windows para esperar"),
    ("Password recovery", "Recuperação da senha"),
    ("Your recovery key", "Sua chave de recuperação"),
    ("Recovery key", "Chave de recuperação"),
    ("A recovery key is set up.", "Há uma chave de recuperação."),
    ("No recovery key.", "Sem chave de recuperação."),
    ("Create recovery key", "Criar chave de recuperação"),
    ("Replace recovery key", "Trocar a chave de recuperação"),
    ("Remove recovery key", "Remover a chave de recuperação"),
    (
        "This PC can set a new password",
        "Este PC pode definir uma nova senha",
    ),
    (
        "Require the key and this PC together",
        "Exigir a chave e este PC juntos",
    ),
    ("Recovery can be lost", "A recuperação pode ser perdida"),
    (
        "If this PC or the written key is lost, a forgotten password cannot be recovered.",
        "Se este PC ou a chave anotada se perder, uma senha esquecida não poderá ser recuperada.",
    ),
    ("Require both", "Exigir os dois"),
    (
        "Password recovery updated.",
        "Recuperação da senha atualizada.",
    ),
    ("Write it down now", "Anote agora"),
    ("It is shown only this once.", "Ela aparece só desta vez."),
    ("I wrote it down", "Anotei a chave"),
    ("copy the recovery key", "copiar a chave de recuperação"),
    ("clear the clipboard", "limpar a área de transferência"),
    (
        "This PC holds half of the password recovery",
        "Este PC guarda metade da recuperação da senha",
    ),
    (
        "Removing the drive destroys it, and a forgotten password can no longer be recovered.",
        "Remover o drive apaga essa metade, e uma senha esquecida não poderá mais ser recuperada.",
    ),
    (
        "The recovery key was never confirmed as written down",
        "Ninguém confirmou que anotou a chave de recuperação",
    ),
    (
        "If you do not have it, replace it.",
        "Se você não a tem, troque-a.",
    ),
    ("Forgot the password?", "Esqueceu a senha?"),
    ("Set a new password", "Definir uma nova senha"),
    (
        "This PC sets the new password.",
        "Este PC define a nova senha.",
    ),
    (
        "Leave empty to use this PC",
        "Deixe vazio para usar este PC",
    ),
    ("14 groups of 4 characters", "14 grupos de 4 caracteres"),
    (
        "This drive also needs the PC that was set up for it.",
        "Este drive também precisa do PC que foi configurado para isso.",
    ),
    ("Enter the recovery key.", "Digite a chave de recuperação."),
    (
        "{} has its new password. Telegram gets it with the drive's next backup.",
        "{} está com a nova senha. O Telegram a recebe no próximo backup do drive.",
    ),
    (
        "files are still uploading; change this after they finish",
        "ainda há arquivos sendo enviados; mude isto depois que terminarem",
    ),
    (
        "turn off requiring both first",
        "desative primeiro a exigência dos dois",
    ),
    (
        "this PC no longer has its half of the recovery; turn the requirement off and on again",
        "este PC não tem mais a sua metade da recuperação; desative a exigência e ative de novo",
    ),
    (
        "the channel did not take the change; try again",
        "o canal não aceitou a mudança; tente de novo",
    ),
    (
        "a password needs at least 6 characters",
        "a senha precisa de pelo menos 6 caracteres",
    ),
    (
        "this is not a recovery key",
        "isto não é uma chave de recuperação",
    ),
    (
        "no recovery key is set up for this drive",
        "este drive não tem chave de recuperação",
    ),
    (
        "this PC cannot set a new password by itself",
        "este PC não pode definir uma nova senha sozinho",
    ),
    (
        "unmount the drive before setting a new password",
        "desmonte o drive antes de definir uma nova senha",
    ),
    (
        "that recovery key does not open this drive",
        "essa chave de recuperação não abre este drive",
    ),
    (
        "this drive also needs the PC that was set up for it",
        "este drive também precisa do PC que foi configurado para isso",
    ),
    (
        "the drive's recovery data is damaged",
        "os dados de recuperação do drive estão danificados",
    ),
    ("Versions", "Versões"),
    ("Earlier versions", "Versões anteriores"),
    ("Keep earlier versions", "Guardar versões anteriores"),
    (
        "The recycle bin can fill up fast with earlier versions.",
        "A lixeira pode encher rápido com as versões anteriores.",
    ),
    ("Versions per file", "Versões por arquivo"),
    ("Time between versions", "Tempo entre versões"),
    ("Keep them for", "Guardar por"),
    ("versions", "versões"),
    ("minutes", "minutos"),
    ("Include .log files", "Incluir arquivos .log"),
    (
        "Include .tmp and .temp files",
        "Incluir arquivos .tmp e .temp",
    ),
    ("Show the size difference", "Mostrar a diferença de tamanho"),
    ("No earlier versions.", "Nenhuma versão anterior."),
    ("Delete", "Excluir"),
    ("Save", "Salvar"),
    ("Saved.", "Salvo."),
    ("Newer", "Mais novas"),
    ("Older", "Mais antigas"),
    ("{}–{} of {}", "{}–{} de {}"),
    (
        "Restore this version? What the file holds now becomes a version.",
        "Restaurar esta versão? O conteúdo atual do arquivo vira uma versão.",
    ),
    (
        "Delete this version for good?",
        "Excluir esta versão de vez?",
    ),
    ("Restore {} from {}", "Restaurar {} de {}"),
    ("Delete {} from {}", "Excluir {} de {}"),
    (
        "{} more than the version before",
        "{} a mais que a versão anterior",
    ),
    (
        "{} less than the version before",
        "{} a menos que a versão anterior",
    ),
    ("The version was restored.", "A versão foi restaurada."),
    ("The version was deleted.", "A versão foi excluída."),
    (
        "The TeleFS agent that is running is older and has no earlier versions. Stop it and open TeleFS again.",
        "O agente do TeleFS em execução é mais antigo e não tem versões anteriores. Pare-o e abra o TeleFS de novo.",
    ),
    (
        "this file is still being sent; restore it after the upload ends",
        "este arquivo ainda está sendo enviado; restaure depois que o envio terminar",
    ),
    ("Close", "Fechar"),
    ("Proxy", "Proxy"),
    ("Proxy settings", "Configurações de proxy"),
    ("Use a SOCKS5 proxy", "Usar um proxy SOCKS5"),
    ("Server", "Servidor"),
    ("Port", "Porta"),
    ("User name (optional)", "Usuário (opcional)"),
    ("Password (optional)", "Senha (opcional)"),
    ("Saved", "Salva"),
    ("Test", "Testar"),
    ("Testing…", "Testando…"),
    ("Back", "Voltar"),
    ("Set up a proxy", "Configurar um proxy"),
    ("Proxy settings saved.", "Configurações de proxy salvas."),
    ("Telegram does not answer", "O Telegram não responde"),
    (
        "There is an internet connection, so this network may be blocking Telegram. A proxy may help.",
        "Há conexão com a internet, então esta rede pode estar bloqueando o Telegram. Um proxy pode ajudar.",
    ),
    (
        "The proxy works: Telegram answered.",
        "O proxy funciona: o Telegram respondeu.",
    ),
    (
        "The proxy cannot be reached. Check the server and the port.",
        "Não foi possível alcançar o proxy. Confira o servidor e a porta.",
    ),
    (
        "The proxy refused the user name or password.",
        "O proxy recusou o usuário ou a senha.",
    ),
    (
        "The proxy answers, but Telegram does not answer through it.",
        "O proxy responde, mas o Telegram não responde através dele.",
    ),
    (
        "The server, user name and password can have up to 255 characters.",
        "O servidor, o usuário e a senha podem ter até 255 caracteres.",
    ),
    (
        "Only a SOCKS5 proxy works. MTProto (tg://proxy) and HTTP proxies are not supported.",
        "Só proxy SOCKS5 funciona. Proxies MTProto (tg://proxy) e HTTP não são suportados.",
    ),
    ("Type the proxy server.", "Digite o servidor do proxy."),
    (
        "The port must be between 1 and 65535.",
        "A porta deve ficar entre 1 e 65535.",
    ),
    (
        "This connection cannot use a proxy.",
        "Esta conexão não pode usar um proxy.",
    ),
    (
        "Could not save the proxy settings.",
        "Não foi possível salvar as configurações de proxy.",
    ),
    (
        "This PC could not start the proxy. Nothing connects to Telegram until it is changed or turned off.",
        "Este PC não conseguiu iniciar o proxy. Nada se conecta ao Telegram até ele ser alterado ou desligado.",
    ),
    (
        "This PC could not start the proxy test.",
        "Este PC não conseguiu iniciar o teste do proxy.",
    ),
    ("Speed limit", "Limite de velocidade"),
    ("Limit upload speed", "Limitar a velocidade de envio"),
    ("Limit download speed", "Limitar a velocidade de download"),
    ("Upload limit", "Limite de envio"),
    ("Download limit", "Limite de download"),
    ("Type a number of MB/s.", "Digite um número em MB/s."),
    (
        "The lowest limit is 0.1 MB/s.",
        "O menor limite é 0,1 MB/s.",
    ),
    (
        "The highest limit is 10000 MB/s.",
        "O maior limite é 10000 MB/s.",
    ),
    ("Limited", "Limitado"),
    ("Limit: {} MB/s", "Limite: {} MB/s"),
    ("Remove password", "Remover a senha"),
    ("Remove password?", "Remover a senha?"),
    ("Yes, remove the password", "Sim, remover a senha"),
    (
        "Whoever can read the drive's channel will be able to read all its files, old and new. Nothing is uploaded again.",
        "Quem puder ler o canal do drive poderá ler todos os arquivos dele, antigos e novos. Nada é enviado novamente.",
    ),
    (
        "A password cannot be set on this drive again.",
        "Não será possível colocar senha neste drive de novo.",
    ),
    (
        "This drive has no password to remove. Close this window to see the drive as it is now.",
        "Este drive não tem senha para remover. Feche esta janela para ver como o drive está agora.",
    ),
    (
        "No answer came back, and {} still has its password. Wait a moment, then try again.",
        "Não veio resposta, e {} continua com a senha. Espere um pouco e tente de novo.",
    ),
    (
        "The password of {} was removed.",
        "A senha de {} foi removida.",
    ),
    (
        "The drive is not mounted. Mount it, then try again.",
        "O drive não está montado. Monte o drive e tente de novo.",
    ),
    ("Mount the drive", "Montar o drive"),
    ("Unlock the drive", "Desbloquear o drive"),
    ("the drive has no password", "o drive não tem senha"),
    (
        "this drive's password was removed and cannot be set again",
        "a senha deste drive foi removida e não pode ser definida de novo",
    ),
];
