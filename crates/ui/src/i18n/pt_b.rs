//! pt-BR translations, part 2 (settings, diagnostics, dialogs, forms, toasts, tray, first run).

pub static PT_B: &[(&str, &str)] = &[
    ("Settings", "Ajustes"),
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
    (
        "Windows display scaling is applied automatically; this slider adjusts the interface on top of it.",
        "A escala de tela do Windows é aplicada sozinha; este controle ajusta a interface por cima dela.",
    ),
    ("Language", "Idioma"),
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
        "The current agent controls cache size and usage. Cache location, direct upload mode, and preview generation are not exposed in this protocol version.",
        "O agente atual controla o tamanho e o uso do cache. Local do cache, envio direto e geração de miniaturas não existem nesta versão do protocolo.",
    ),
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
    ("{} of {} drives", "{} de {} drives"),
    ("{} · protocol {}", "{} · protocolo {}"),
    ("WinFsp", "WinFsp"),
    ("Installed", "Instalado"),
    ("Missing", "Ausente"),
    ("Not checked", "Não verificado"),
    ("Refresh system checks", "Atualizar as verificações"),
    (
        "Open WinFsp download page",
        "Abrir a página de download do WinFsp",
    ),
    ("Recent agent log", "Log recente do agente"),
    ("Loading…", "Carregando…"),
    ("Refresh", "Atualizar"),
    ("Copy log", "Copiar o log"),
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
        "Only the local drive registration is removed. Cached or unconfirmed files are preserved, and remote Telegram messages are not deleted.",
        "Só o registro local do drive é removido. Arquivos em cache ou não confirmados são preservados e as mensagens remotas do Telegram não são apagadas.",
    ),
    ("Remove drive", "Remover o drive"),
    (
        "Choose the maximum local staging cache for this drive.",
        "Escolha o tamanho máximo do cache local deste drive.",
    ),
    ("Staging cache limit", "Limite do cache de envio"),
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
        "O agente não consegue recuperar uma senha de criptografia. Os blocos já enviados não são convertidos por este ajuste.",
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
        "Restore the newest remote catalog snapshot into {}?",
        "Restaurar em {} o instantâneo de catálogo remoto mais recente?",
    ),
    (
        "The drive must be stopped. This replaces the local catalog state; unconfirmed local files are preserved for recovery.",
        "O drive precisa estar parado. Isto substitui o estado local do catálogo; arquivos locais não confirmados ficam guardados para recuperação.",
    ),
    ("Retry restore", "Tentar restaurar de novo"),
    ("Restore catalog", "Restaurar o catálogo"),
    (
        "Route files inside one top-level folder to a Telegram channel you can access.",
        "Direcione os arquivos de uma pasta de primeiro nível para um canal do Telegram que você acessa.",
    ),
    (
        "Top-level folder path",
        "Caminho da pasta de primeiro nível",
    ),
    ("Unavailable channel {}", "Canal indisponível {}"),
    ("Drive primary channel", "Canal principal do drive"),
    ("Upload channel", "Canal de envio"),
    (
        "Only broadcast channels are accepted. Choosing the primary channel removes this extra route.",
        "Só canais de transmissão são aceitos. Escolher o canal principal remove esta rota extra.",
    ),
    ("Save route", "Salvar a rota"),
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
    ("Staging cache", "Cache de envio"),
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
        "Route a folder to a channel",
        "Direcionar uma pasta para um canal",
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
        "Você pode mudar isso depois em Ajustes.",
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
        "Log into Telegram before changing folder routes.",
        "Entre no Telegram antes de mudar as rotas de pastas.",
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
        "Catalog of {} saved to Telegram ({}).",
        "Catálogo de {} salvo no Telegram ({}).",
    ),
    (
        "{} was restored from its latest snapshot.",
        "{} foi restaurado a partir do último instantâneo.",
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
    (
        "Cache limit saved. It applies the next time the drive is mounted.",
        "Limite do cache salvo. Vale na próxima vez que o drive for montado.",
    ),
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
];
