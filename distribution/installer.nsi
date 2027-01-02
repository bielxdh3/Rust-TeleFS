Unicode true
!include "LogicLib.nsh"
!include "MUI2.nsh"
!include "Sections.nsh"
!include "StrFunc.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"
!include "nsDialogs.nsh"
${StrStr}

!ifndef VERSION
  !define VERSION "1.2.1"
!endif
!ifndef OUTPUT_DIR
  !define OUTPUT_DIR "."
!endif
!ifndef PAYLOAD_DIR
  !define PAYLOAD_DIR "payload"
!endif
!ifndef WINFSP_MSI
  !error "WINFSP_MSI must point to the pinned WinFsp MSI"
!endif
!define SEE_MASK_NOCLOSEPROCESS 0x00000040
!if "${NSIS_PTR_SIZE}" > 4
  !define SHELLEXECUTEINFO_SIZE 112
!else
  !define SHELLEXECUTEINFO_SIZE 60
!endif

Name "TeleFS"
OutFile "${OUTPUT_DIR}\TeleFS-Setup-x64-${VERSION}-unsigned.exe"
InstallDir ""
RequestExecutionLevel user
BrandingText "TeleFS ${VERSION}"
VIProductVersion "${VERSION}.0"
Var UiSettingsFile
Var WriteMode
Var WriteBufferMb
Var WriteModeNextButton
Var WriteModeSaveRadio
Var WriteModeSaferRadio
Var WriteModeWarning
Var WriteModeWarningFont
Var WriteModeSafeDetails
Var WriteModeSafeDetailsFont
Var WinFspExitCode
Var WinFspInstalled

!define MUI_ABORTWARNING
!define MUI_ICON "${__FILEDIR__}\icons\telefs.ico"
!define MUI_UNICON "${__FILEDIR__}\icons\telefs.ico"
!define MUI_LANGDLL_ALWAYSSHOW
!define MUI_LANGDLL_ALLLANGUAGES
!define MUI_LANGDLL_REGISTRY_ROOT HKCU
!define MUI_LANGDLL_REGISTRY_KEY "Software\TeleFS\Installer"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Language"
!define MUI_LANGDLL_WINDOWTITLE "TeleFS Setup / Instalação do TeleFS"
!define MUI_LANGDLL_INFO "Select the installer language / Selecione o idioma do instalador:"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${__FILEDIR__}\..\LICENSE"
Page custom WriteModePageCreate WriteModePageLeave
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
; The finish page's second checkbox, ticked: NSIS calls it "show readme", here it adds the icon.
!define MUI_FINISHPAGE_SHOWREADME ""
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(FINISH_DESKTOP)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!define MUI_FINISHPAGE_RUN "$INSTDIR\telefs.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(FINISH_RUN)"
!insertmacro MUI_PAGE_FINISH
UninstPage custom un.DeleteDataPageCreate un.DeleteDataPageLeave
UninstPage uninstConfirm
UninstPage instfiles

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "PortugueseBR"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "TeleFS"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "TeleFS Setup"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "GabrielM"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "Copyright (c) 2026 GabrielM"
!insertmacro MUI_RESERVEFILE_LANGDLL

LangString SEC_CORE ${LANG_ENGLISH} "TeleFS desktop, agent, and filesystem host (required)"
LangString SEC_CORE ${LANG_PORTUGUESEBR} "Aplicativo TeleFS, agente e host do sistema de arquivos (obrigatório)"
LangString FINISH_DESKTOP ${LANG_ENGLISH} "Add a desktop icon"
LangString FINISH_DESKTOP ${LANG_PORTUGUESEBR} "Adicionar ícone na área de trabalho"
LangString SEC_AUTOSTART ${LANG_ENGLISH} "Start TeleFS with Windows"
LangString SEC_AUTOSTART ${LANG_PORTUGUESEBR} "Iniciar com o Windows"
LangString SEC_ADMIN_APPS ${LANG_ENGLISH} "Show TeleFS drives to programs run as administrator"
LangString SEC_ADMIN_APPS ${LANG_PORTUGUESEBR} "Mostrar os drives do TeleFS a programas em modo administrador"
LangString MSG_ADMIN_APPS_WARNING ${LANG_ENGLISH} "This changes a WinFsp setting for the whole PC: it affects every WinFsp drive, and other Windows users will see the drive letter (not the files). It asks for administrator permission and applies the next time you mount (a restart may be needed). Turn it on?"
LangString MSG_ADMIN_APPS_WARNING ${LANG_PORTUGUESEBR} "Isto muda uma configuração do WinFsp no PC inteiro: vale para todos os drives WinFsp, e outros usuários do Windows verão a letra do drive (não os arquivos). Pede permissão de administrador e vale na próxima montagem (pode ser preciso reiniciar). Ligar?"
LangString MSG_ADMIN_APPS_FAILED ${LANG_ENGLISH} "The setting was not turned on. TeleFS was installed and works as before; run Setup again to retry."
LangString MSG_ADMIN_APPS_FAILED ${LANG_PORTUGUESEBR} "A configuração não foi ligada. O TeleFS foi instalado e funciona como antes; execute o instalador de novo para tentar outra vez."
LangString MSG_ADMIN_APPS_STILL_ON ${LANG_ENGLISH} "The drive setting for administrator programs is still on (permission was not given). To retry, run TeleFS Setup and untick it."
LangString MSG_ADMIN_APPS_STILL_ON ${LANG_PORTUGUESEBR} "A configuração dos drives para programas em modo administrador continua ligada (a permissão não foi dada). Para tentar de novo, execute o instalador do TeleFS e desmarque-a."
LangString FINISH_RUN ${LANG_ENGLISH} "Open TeleFS"
LangString FINISH_RUN ${LANG_PORTUGUESEBR} "Abrir o TeleFS"
LangString MSG_WINFSP ${LANG_ENGLISH} "WinFsp 2.1 or newer is required for TeleFS to mount a filesystem. Installation was not completed. If you declined the administrator prompt, install the official MSI from https://winfsp.dev/rel/."
LangString MSG_WINFSP ${LANG_PORTUGUESEBR} "O WinFsp 2.1 ou mais recente é necessário para o TeleFS montar um sistema de arquivos. A instalação não foi concluída. Se você recusou a solicitação de administrador, instale o MSI oficial em https://winfsp.dev/rel/."
LangString MSG_WRITE_BUFFER_READ_FAILED ${LANG_ENGLISH} "TeleFS could not read the effective write-buffer setting. Setup stopped; run it again to retry."
LangString MSG_WRITE_BUFFER_READ_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu ler o limite efetivo do buffer de gravação. A instalação foi interrompida; execute-a novamente para tentar outra vez."
LangString MSG_INSTALL_UI_STOP_FAILED ${LANG_ENGLISH} "TeleFS could not close its desktop window. Close it and retry the update; no files were replaced."
LangString MSG_INSTALL_UI_STOP_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu fechar a janela do aplicativo. Feche-a e tente atualizar novamente; nenhum arquivo foi substituído."
LangString MSG_INSTALL_AGENT_STOP_FAILED ${LANG_ENGLISH} "TeleFS could not stop its running agent. No files were replaced; close TeleFS and retry the update."
LangString MSG_INSTALL_AGENT_STOP_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu parar o agente em execução. Nenhum arquivo foi substituído; feche o TeleFS e tente atualizar novamente."
LangString MSG_PREFS_SAVE_FAILED ${LANG_ENGLISH} "TeleFS could not save the selected preferences. Setup stopped; run it again to retry."
LangString MSG_PREFS_SAVE_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu salvar as preferências selecionadas. A instalação foi interrompida; execute-a novamente para tentar outra vez."
LangString MSG_BAD_WRITE_MODE ${LANG_ENGLISH} "Choose /MODE=save_ssd or /MODE=safer_power_loss for a silent install."
LangString MSG_BAD_WRITE_MODE ${LANG_PORTUGUESEBR} "Para instalar em silêncio, escolha /MODE=save_ssd ou /MODE=safer_power_loss."
LangString WM_PAGE_TITLE ${LANG_ENGLISH} "Choose how file copies are saved"
LangString WM_PAGE_TITLE ${LANG_PORTUGUESEBR} "Escolha como as cópias de arquivos serão salvas"
LangString WM_SAVE_TITLE ${LANG_ENGLISH} "Save my SSD: your drive lasts longer."
LangString WM_SAVE_TITLE ${LANG_PORTUGUESEBR} "Poupar meu SSD: seu disco dura mais."
LangString WM_SAVE_POWER_WARNING ${LANG_ENGLISH} "If power goes out during a copy, you must copy it again."
LangString WM_SAVE_POWER_WARNING ${LANG_PORTUGUESEBR} "Se faltar luz durante uma cópia, você precisa copiá-la de novo."
LangString WM_SAVE_RAM_PREFIX ${LANG_ENGLISH} "Uses up to"
LangString WM_SAVE_RAM_PREFIX ${LANG_PORTUGUESEBR} "Usa até"
LangString WM_SAVE_RAM_SUFFIX ${LANG_ENGLISH} "MB of memory per drive (change it in the app's Settings), plus 1 MB per upload."
LangString WM_SAVE_RAM_SUFFIX ${LANG_PORTUGUESEBR} "MB de memória por drive (muda nas Configurações do app), mais 1 MB por envio."
LangString WM_SAFE_TITLE ${LANG_ENGLISH} "Safer if power fails"
LangString WM_SAFE_TITLE ${LANG_PORTUGUESEBR} "Mais seguro contra queda de luz"
LangString WM_SAFE_DETAILS ${LANG_ENGLISH} "Updates go to disk first and use more SSD. After a sudden shutdown, you may need to keep or repeat the copy."
LangString WM_SAFE_DETAILS ${LANG_PORTUGUESEBR} "As alterações vão primeiro para o disco e gastam mais o SSD. Após um desligamento repentino, talvez você precise manter ou refazer a cópia."
LangString WM_SAFE_RAM ${LANG_ENGLISH} "Uses up to 1 MB of memory per active upload."
LangString WM_SAFE_RAM ${LANG_PORTUGUESEBR} "Usa até 1 MB de memória por envio ativo."
LangString WM_APPLIES ${LANG_ENGLISH} "Takes effect the next time you mount a drive. Pending uploads keep their current mode."
LangString WM_APPLIES ${LANG_PORTUGUESEBR} "Vale quando você montar o drive novamente. Envios pendentes mantêm o modo atual."
LangString UN_PAGE_TITLE ${LANG_ENGLISH} "User data"
LangString UN_PAGE_TITLE ${LANG_PORTUGUESEBR} "Dados do usuário"
LangString UN_PAGE_SUBTITLE ${LANG_ENGLISH} "Choose whether to keep the shared TeleFS user data."
LangString UN_PAGE_SUBTITLE ${LANG_PORTUGUESEBR} "Escolha se deseja manter os dados compartilhados do TeleFS."
LangString UN_DATA_KEEP ${LANG_ENGLISH} "User data is kept by default. Select the checkbox only if you want to delete the default data directory."
LangString UN_DATA_KEEP ${LANG_PORTUGUESEBR} "Os dados do usuário são mantidos por padrão. Marque a caixa somente se quiser excluir o diretório padrão de dados."
LangString UN_DATA_OTHER_OWNER ${LANG_ENGLISH} "User data is kept. Another TeleFS installation owns the shared data, so this uninstaller cannot delete it."
LangString UN_DATA_OTHER_OWNER ${LANG_PORTUGUESEBR} "Os dados do usuário serão mantidos. Outra instalação do TeleFS é responsável pelos dados compartilhados, então este desinstalador não pode excluí-los."
LangString UN_DATA_CHECKBOX ${LANG_ENGLISH} "Also delete %APPDATA%\TeleFS user data (cannot be undone)"
LangString UN_DATA_CHECKBOX ${LANG_PORTUGUESEBR} "Também excluir os dados do usuário em %APPDATA%\TeleFS (não é possível desfazer)"
LangString MSG_UNINSTALL_UI_STOP_FAILED ${LANG_ENGLISH} "TeleFS could not close its desktop window. No files or registry entries were removed; close it and retry the uninstall."
LangString MSG_UNINSTALL_UI_STOP_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu fechar a janela do aplicativo. Nenhum arquivo ou entrada do Registro foi removido; feche-o e tente desinstalar novamente."
LangString MSG_UNINSTALL_AGENT_STOP_FAILED ${LANG_ENGLISH} "TeleFS could not stop its agent. No files or registry entries were removed; close TeleFS and retry the uninstall."
LangString MSG_UNINSTALL_AGENT_STOP_FAILED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu parar o agente. Nenhum arquivo ou entrada do Registro foi removido; feche o TeleFS e tente desinstalar novamente."
LangString MSG_UNINSTALL_FILES_LOCKED ${LANG_ENGLISH} "TeleFS could not remove one or more files. The uninstall entry and uninstaller are still available; close TeleFS and retry."
LangString MSG_UNINSTALL_FILES_LOCKED ${LANG_PORTUGUESEBR} "O TeleFS não conseguiu remover um ou mais arquivos. A entrada e o desinstalador continuam disponíveis; feche o TeleFS e tente novamente."

Var DeleteUserData
Var DeleteDataCheckbox
Var IsInstallOwner
Var IsExistingInstall

Section -InstallWinFsp
  Call WinFspVersionSufficient
  StrCmp $WinFspInstalled 1 winfsp_install_done
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=winfsp.msi "${WINFSP_MSI}"
  Call InstallWinFspElevated
  StrCmp $WinFspExitCode 0 winfsp_recheck
  StrCmp $WinFspExitCode 3010 winfsp_recheck
  StrCmp $WinFspExitCode 1223 winfsp_install_failed
  Goto winfsp_install_failed
winfsp_recheck:
  Call WinFspVersionSufficient
  StrCmp $WinFspInstalled 1 winfsp_install_done winfsp_install_failed
winfsp_install_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_WINFSP)" /SD IDOK
  Abort
winfsp_install_done:
SectionEnd

Section "$(SEC_CORE)" SecCore
  SectionIn RO
  SetShellVarContext current
  SetRegView 64
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"

  StrCpy $5 "$INSTDIR\telefs.exe"
  StrCmp $3 "" install_ui_check_current
  IfFileExists "$3\telefs.exe" 0 install_ui_check_current
  StrCpy $5 "$3\telefs.exe"
  Goto install_stop_ui
install_ui_check_current:
  IfFileExists "$INSTDIR\telefs.exe" 0 install_ui_stopped
install_stop_ui:
  ClearErrors
  ExecWait '"$5" --shutdown' $0
  IfErrors install_ui_stop_failed
  StrCmp $0 0 install_ui_stopped install_ui_stop_failed
install_ui_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_INSTALL_UI_STOP_FAILED)"
  Abort
install_ui_stopped:
  StrCmp $3 "" install_check_current_agent
  IfFileExists "$3\telefs-agent.exe" 0 install_check_current_agent
  StrCpy $4 "$3\telefs-agent.exe"
  Goto install_stop_agent
install_check_current_agent:
  IfFileExists "$INSTDIR\telefs-agent.exe" 0 install_agent_stopped
  StrCpy $4 "$INSTDIR\telefs-agent.exe"
install_stop_agent:
  nsExec::ExecToStack '"$4" --shutdown'
  Pop $0
  Pop $R9
  StrCmp $0 0 install_agent_stopped install_stop_failed
install_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_INSTALL_AGENT_STOP_FAILED)$\r$\n$\r$\n$R9"
  Abort
install_agent_stopped:
  SetOutPath "$INSTDIR"
  File "${PAYLOAD_DIR}\telefs.exe"
  File "${PAYLOAD_DIR}\telefs-agent.exe"
  File "${PAYLOAD_DIR}\telefs-fs-host.exe"
  File "${PAYLOAD_DIR}\README.txt"
  File "${PAYLOAD_DIR}\LICENSE-winfsp.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "DisplayName" "TeleFS"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "DisplayIcon" '"$INSTDIR\telefs.exe",0'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "Publisher" "GabrielM"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "URLInfoAbout" "https://github.com/bielxdh3/Rust-TeleFS"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "EstimatedSize" $0
  SetShellVarContext current
  CreateShortCut "$SMPROGRAMS\TeleFS.lnk" "$INSTDIR\telefs.exe"
SectionEnd


Function CreateDesktopShortcut
  SetShellVarContext current
  CreateShortCut "$DESKTOP\TeleFS.lnk" "$INSTDIR\telefs.exe"
FunctionEnd

; A silent install has no finish page to ask on.
Section -SilentDesktopShortcut
  ${If} ${Silent}
    Call CreateDesktopShortcut
  ${EndIf}
SectionEnd

; Off by default: it is a WinFsp setting of the whole PC.
Section /o "$(SEC_ADMIN_APPS)" SecAdminApps
  Call ReadMountManagerValue
  StrCmp $0 1 admin_apps_done
  ; Remember what was there, so turning it off puts it back.
  StrCpy $2 ""
  SetRegView 32
  ClearErrors
  ReadRegDWORD $1 HKLM "SOFTWARE\WinFsp" "MountUseMountmgrFromFSD"
  ${IfNot} ${Errors}
    StrCpy $2 $1
  ${EndIf}
  SetRegView 64
  MessageBox MB_ICONEXCLAMATION|MB_YESNO "$(MSG_ADMIN_APPS_WARNING)" /SD IDNO IDNO admin_apps_done
  ExecShellWait "runas" "$SYSDIR\reg.exe" "add HKLM\SOFTWARE\WinFsp /v MountUseMountmgrFromFSD /t REG_DWORD /d 1 /f /reg:32" SW_HIDE
  Call ReadMountManagerValue
  StrCmp $0 1 0 admin_apps_failed
  WriteRegDWORD HKCU "Software\TeleFS\Installer" "MountManagerSetByTeleFS" 1
  DeleteRegValue HKCU "Software\TeleFS\Installer" "MountManagerPrevious"
  ${If} $2 != ""
    WriteRegDWORD HKCU "Software\TeleFS\Installer" "MountManagerPrevious" $2
  ${EndIf}
  Goto admin_apps_done
admin_apps_failed:
  MessageBox MB_ICONEXCLAMATION|MB_OK "$(MSG_ADMIN_APPS_FAILED)" /SD IDOK
admin_apps_done:
SectionEnd

Function ReadMountManagerValue
  SetRegView 32
  ReadRegDWORD $0 HKLM "SOFTWARE\WinFsp" "MountUseMountmgrFromFSD"
  SetRegView 64
FunctionEnd

; Undoes the option only if TeleFS turned it on; the mark stays until the value is really off.
!macro RestoreMountManagerValue un
Function ${un}RestoreMountManagerValue
  ReadRegDWORD $1 HKCU "Software\TeleFS\Installer" "MountManagerSetByTeleFS"
  StrCmp $1 1 0 restore_done
  SetRegView 32
  ReadRegDWORD $0 HKLM "SOFTWARE\WinFsp" "MountUseMountmgrFromFSD"
  SetRegView 64
  StrCmp $0 1 0 restore_forget
  ClearErrors
  ReadRegDWORD $2 HKCU "Software\TeleFS\Installer" "MountManagerPrevious"
  IfErrors restore_delete
  ExecShellWait "runas" "$SYSDIR\reg.exe" "add HKLM\SOFTWARE\WinFsp /v MountUseMountmgrFromFSD /t REG_DWORD /d $2 /f /reg:32" SW_HIDE
  Goto restore_check
restore_delete:
  ExecShellWait "runas" "$SYSDIR\reg.exe" "delete HKLM\SOFTWARE\WinFsp /v MountUseMountmgrFromFSD /f /reg:32" SW_HIDE
restore_check:
  SetRegView 32
  ReadRegDWORD $0 HKLM "SOFTWARE\WinFsp" "MountUseMountmgrFromFSD"
  SetRegView 64
  StrCmp $0 1 restore_failed
restore_forget:
  DeleteRegValue HKCU "Software\TeleFS\Installer" "MountManagerSetByTeleFS"
  DeleteRegValue HKCU "Software\TeleFS\Installer" "MountManagerPrevious"
  Goto restore_done
restore_failed:
  MessageBox MB_ICONEXCLAMATION|MB_OK "$(MSG_ADMIN_APPS_STILL_ON)" /SD IDOK
restore_done:
FunctionEnd
!macroend
!insertmacro RestoreMountManagerValue ""
!insertmacro RestoreMountManagerValue "un."

Section -ApplyPreferences
  SetShellVarContext current
  Call SaveInstallerPreferences
SectionEnd

Section "$(SEC_AUTOSTART)" SecAutostart
  SetRegView 64
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS" '"$INSTDIR\telefs.exe" --background'
SectionEnd

Function SaveInstallerPreferences
  SectionGetFlags ${SecAutostart} $0
  IntOp $0 $0 & ${SF_SELECTED}
  StrCpy $2 "false"
  ${If} $0 != 0
    StrCpy $2 "true"
  ${EndIf}
  StrCpy $1 "en-US"
  ${If} $LANGUAGE == ${LANG_PORTUGUESEBR}
    StrCpy $1 "pt-BR"
  ${EndIf}
  ClearErrors
  ExecWait '"$INSTDIR\telefs.exe" --set-installer-preferences "$1" "$2" "$WriteMode"' $3
  IfErrors installer_preferences_failed
  StrCmp $3 0 installer_preferences_saved installer_preferences_failed
installer_preferences_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_PREFS_SAVE_FAILED)"
  Abort
installer_preferences_saved:
FunctionEnd

Function WriteModePageCreate
  StrCpy $WriteMode ""
  !insertmacro MUI_HEADER_TEXT "$(WM_PAGE_TITLE)" " "
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0u 0u 100% 16u "$(WM_PAGE_TITLE)"
  Pop $0
  ${NSD_CreateFirstRadioButton} 0u 17u 100% 16u "$(WM_SAVE_TITLE)"
  Pop $WriteModeSaveRadio
  ${NSD_Uncheck} $WriteModeSaveRadio
  ${NSD_OnClick} $WriteModeSaveRadio WriteModeSelectSaveSsd
  ${NSD_CreateLabel} 18u 33u 96% 26u "$(WM_SAVE_RAM_PREFIX) $WriteBufferMb $(WM_SAVE_RAM_SUFFIX)"
  Pop $0
  ${NSD_CreateLabel} 18u 60u 96% 18u "$(WM_SAVE_POWER_WARNING)"
  Pop $WriteModeWarning
  SetCtlColors $WriteModeWarning "B83228" "transparent"
  CreateFont $WriteModeWarningFont "Segoe UI" 9 700
  SendMessage $WriteModeWarning ${WM_SETFONT} $WriteModeWarningFont 1

  ${NSD_CreateAdditionalRadioButton} 0u 79u 100% 16u "$(WM_SAFE_TITLE)"
  Pop $WriteModeSaferRadio
  ${NSD_Uncheck} $WriteModeSaferRadio
  ${NSD_OnClick} $WriteModeSaferRadio WriteModeSelectSafer
  ${NSD_CreateLabel} 18u 96u 96% 22u "$(WM_SAFE_DETAILS)"
  Pop $WriteModeSafeDetails
  SetCtlColors $WriteModeSafeDetails "B83228" "transparent"
  CreateFont $WriteModeSafeDetailsFont "Segoe UI" 9 700
  SendMessage $WriteModeSafeDetails ${WM_SETFONT} $WriteModeSafeDetailsFont 1
  ${NSD_CreateLabel} 18u 119u 96% 11u "$(WM_SAFE_RAM)"
  Pop $0
  ${NSD_CreateLabel} 0u 130u 100% 10u "$(WM_APPLIES)"
  Pop $0

  GetDlgItem $WriteModeNextButton $HWNDPARENT 1
  EnableWindow $WriteModeNextButton 0
  ${NSD_SetFocus} $WriteModeSaveRadio
  GetFunctionAddress $0 WriteModeNextTimer
  nsDialogs::CreateTimer $0 1
  nsDialogs::Show
FunctionEnd

Function WriteModeNextTimer
  GetFunctionAddress $0 WriteModeNextTimer
  nsDialogs::KillTimer $0
  Call WriteModeRecheckNext
FunctionEnd

; Next follows the radio buttons Windows shows, never a stale variable.
Function WriteModeRecheckNext
  ${NSD_GetState} $WriteModeSaveRadio $1
  ${NSD_GetState} $WriteModeSaferRadio $2
  ${If} $1 == ${BST_CHECKED}
  ${OrIf} $2 == ${BST_CHECKED}
    EnableWindow $WriteModeNextButton 1
  ${Else}
    EnableWindow $WriteModeNextButton 0
  ${EndIf}
FunctionEnd

Function WriteModePageLeave
  ${NSD_GetState} $WriteModeSaveRadio $1
  ${NSD_GetState} $WriteModeSaferRadio $2
  ${If} $1 == ${BST_CHECKED}
    StrCpy $WriteMode "save_ssd"
  ${ElseIf} $2 == ${BST_CHECKED}
    StrCpy $WriteMode "safer_power_loss"
  ${Else}
    StrCpy $WriteMode ""
    Call WriteModeRecheckNext
    Abort
  ${EndIf}
FunctionEnd

Function WriteModeSelectSaveSsd
  Pop $0
  StrCpy $WriteMode "save_ssd"
  Call WriteModeRecheckNext
FunctionEnd

Function WriteModeSelectSafer
  Pop $0
  StrCpy $WriteMode "safer_power_loss"
  Call WriteModeRecheckNext
FunctionEnd

Section -ClearAdminAppsIfUnchecked
  SectionGetFlags ${SecAdminApps} $0
  IntOp $0 $0 & ${SF_SELECTED}
  ${If} $0 != 0
    Return
  ${EndIf}
  Call RestoreMountManagerValue
SectionEnd

Section -ClearAutostartIfUnchecked
  SetShellVarContext current
  SetRegView 64
  SectionGetFlags ${SecAutostart} $0
  IntOp $0 $0 & ${SF_SELECTED}
  ${If} $0 == 0
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
  ${EndIf}
SectionEnd

Function .onInit
  SetShellVarContext current
  ; Shown ticked while it is on, whoever turned it on.
  SetRegView 32
  ReadRegDWORD $0 HKLM "SOFTWARE\WinFsp" "MountUseMountmgrFromFSD"
  SetRegView 64
  ${If} $0 == 1
    SectionGetFlags ${SecAdminApps} $1
    IntOp $1 $1 | ${SF_SELECTED}
    SectionSetFlags ${SecAdminApps} $1
  ${EndIf}
  ReadEnvStr $UiSettingsFile "TELEFS_DATA_DIR"
  StrCmp $UiSettingsFile "" read_ui_settings_appdata
  StrCpy $UiSettingsFile "$UiSettingsFile\ui-settings.json"
  Goto ui_settings_path_ready
read_ui_settings_appdata:
  StrCpy $UiSettingsFile "$APPDATA\TeleFS\ui-settings.json"
ui_settings_path_ready:
  Push $UiSettingsFile
  Call ReadLanguagePreference
  !insertmacro MUI_LANGDLL_DISPLAY
  SetRegView 64

  StrCpy $IsExistingInstall 0
  StrCmp $INSTDIR "" 0 install_dir_done
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "" install_dir_default
  IfFileExists "$3\Uninstall.exe" 0 install_dir_default
  StrCpy $INSTDIR $3
  StrCpy $IsExistingInstall 1
  Goto install_dir_done
install_dir_default:
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\TeleFS"
install_dir_done:
  StrCmp $IsExistingInstall 1 install_path_ready
  IfFileExists "$INSTDIR\Uninstall.exe" 0 install_path_ready
  StrCpy $IsExistingInstall 1
install_path_ready:
  ReadRegStr $1 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
  Push $UiSettingsFile
  Call ReadStartupPreference
  Pop $4
  ${If} $4 == "false"
    Goto autostart_disable
  ${ElseIf} $4 == "true"
    Goto autostart_enable
  ${ElseIf} $1 != ""
    Goto autostart_enable
  ${ElseIf} $IsExistingInstall == 1
    Goto autostart_disable
  ${EndIf}
  Goto autostart_done
autostart_enable:
  SectionGetFlags ${SecAutostart} $2
  IntOp $2 $2 | ${SF_SELECTED}
  SectionSetFlags ${SecAutostart} $2
  Goto autostart_done
autostart_disable:
  SectionGetFlags ${SecAutostart} $2
  IntOp $9 $2 & ${SF_SELECTED}
  ${If} $9 != 0
    IntOp $2 $2 ^ ${SF_SELECTED}
    SectionSetFlags ${SecAutostart} $2
  ${EndIf}
autostart_done:
  SetOutPath "$PLUGINSDIR"
  File /oname=telefs-preferences.exe "${PAYLOAD_DIR}\telefs.exe"
  Call ReadEffectiveWriteBuffer
  IfSilent silent_write_mode_setup interactive_write_mode_setup
interactive_write_mode_setup:
  StrCpy $WriteMode ""
  Goto write_mode_init_done
silent_write_mode_setup:
  StrCpy $WriteMode ""
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/MODE=" $WriteMode
  IfErrors write_mode_from_preferences
  StrCmp $WriteMode "save_ssd" write_mode_ready
  StrCmp $WriteMode "safer_power_loss" write_mode_ready
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_BAD_WRITE_MODE)"
  Abort
write_mode_from_preferences:
  Push $UiSettingsFile
  Call ReadWriteModePreference
  Pop $WriteMode
  StrCmp $WriteMode "" write_mode_default
  Goto write_mode_ready
write_mode_default:
  StrCpy $WriteMode "save_ssd"
  Goto write_mode_ready
write_mode_ready:
write_mode_init_done:
FunctionEnd

Function ReadLanguagePreference
  Pop $R0
  IfFileExists "$R0" 0 read_ui_language_done
  ClearErrors
  FileOpen $R1 "$R0" r
  IfErrors read_ui_language_done
  StrCpy $R4 "$\"language$\": $\"pt-BR$\""
  StrCpy $R5 "$\"language$\":$\"pt-BR$\""
  StrCpy $R6 "$\"language$\": $\"en-US$\""
  StrCpy $R7 "$\"language$\":$\"en-US$\""
read_ui_language_loop:
  ClearErrors
  FileRead $R1 $R2
  IfErrors read_ui_language_close
  ${StrStr} $R8 $R2 $R4
  StrCmp $R8 "" read_ui_language_pt_compact
  WriteRegStr HKCU "${MUI_LANGDLL_REGISTRY_KEY}" "${MUI_LANGDLL_REGISTRY_VALUENAME}" "${LANG_PORTUGUESEBR}"
  Goto read_ui_language_close
read_ui_language_pt_compact:
  ${StrStr} $R8 $R2 $R5
  StrCmp $R8 "" read_ui_language_en
  WriteRegStr HKCU "${MUI_LANGDLL_REGISTRY_KEY}" "${MUI_LANGDLL_REGISTRY_VALUENAME}" "${LANG_PORTUGUESEBR}"
  Goto read_ui_language_close
read_ui_language_en:
  ${StrStr} $R8 $R2 $R6
  StrCmp $R8 "" read_ui_language_en_compact
  WriteRegStr HKCU "${MUI_LANGDLL_REGISTRY_KEY}" "${MUI_LANGDLL_REGISTRY_VALUENAME}" "${LANG_ENGLISH}"
  Goto read_ui_language_close
read_ui_language_en_compact:
  ${StrStr} $R8 $R2 $R7
  StrCmp $R8 "" read_ui_language_loop
  WriteRegStr HKCU "${MUI_LANGDLL_REGISTRY_KEY}" "${MUI_LANGDLL_REGISTRY_VALUENAME}" "${LANG_ENGLISH}"
read_ui_language_close:
  FileClose $R1
read_ui_language_done:
FunctionEnd

Function ReadStartupPreference
  Pop $R0
  StrCpy $R1 ""
  IfFileExists "$R0" 0 read_startup_preference_done
  ClearErrors
  FileOpen $R2 "$R0" r
  IfErrors read_startup_preference_done
  StrCpy $R5 "$\"start_with_windows$\": false"
  StrCpy $R6 "$\"start_with_windows$\":false"
  StrCpy $R7 "$\"start_with_windows$\": true"
  StrCpy $R8 "$\"start_with_windows$\":true"
read_startup_preference_loop:
  ClearErrors
  FileRead $R2 $R3
  IfErrors read_startup_preference_close
  ${StrStr} $R4 $R3 $R5
  StrCmp $R4 "" read_startup_preference_false_compact
  StrCpy $R1 "false"
  Goto read_startup_preference_close
read_startup_preference_false_compact:
  ${StrStr} $R4 $R3 $R6
  StrCmp $R4 "" read_startup_preference_true
  StrCpy $R1 "false"
  Goto read_startup_preference_close
read_startup_preference_true:
  ${StrStr} $R4 $R3 $R7
  StrCmp $R4 "" read_startup_preference_true_compact
  StrCpy $R1 "true"
  Goto read_startup_preference_close
read_startup_preference_true_compact:
  ${StrStr} $R4 $R3 $R8
  StrCmp $R4 "" read_startup_preference_loop
  StrCpy $R1 "true"
  Goto read_startup_preference_close
read_startup_preference_close:
  FileClose $R2
read_startup_preference_done:
  Push $R1
FunctionEnd

Function ReadEffectiveWriteBuffer
  StrCpy $WriteBufferMb ""
  Delete "$PLUGINSDIR\write-buffer-mb.txt"
  ClearErrors
  ExecWait '"$PLUGINSDIR\telefs-preferences.exe" --get-effective-write-buffer-mb "$PLUGINSDIR\write-buffer-mb.txt"' $R0
  IfErrors read_effective_write_buffer_failed
  StrCmp $R0 0 0 read_effective_write_buffer_failed
  ClearErrors
  FileOpen $R1 "$PLUGINSDIR\write-buffer-mb.txt" r
  IfErrors read_effective_write_buffer_failed
  FileRead $R1 $WriteBufferMb
  FileClose $R1
  Delete "$PLUGINSDIR\write-buffer-mb.txt"
  StrCmp $WriteBufferMb "" read_effective_write_buffer_failed
  Return
read_effective_write_buffer_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_WRITE_BUFFER_READ_FAILED)"
  Abort
FunctionEnd

Function WinFspVersionSufficient
  Push $0
  Push $R0
  Push $R1
  StrCpy $WinFspInstalled 0
  SetRegView 32
  ReadRegStr $0 HKLM "SOFTWARE\WinFsp" "InstallDir"
  SetRegView 64
  StrCmp $0 "" winfsp_version_done
  IfFileExists "$0\bin\winfsp-x64.dll" 0 winfsp_version_done
  GetDLLVersion "$0\bin\winfsp-x64.dll" $R0 $R1
  IntCmpU $R0 0x00020001 winfsp_version_compare_minor winfsp_version_done winfsp_version_sufficient
winfsp_version_compare_minor:
  IntCmpU $R1 0x62440000 winfsp_version_sufficient winfsp_version_done winfsp_version_sufficient
winfsp_version_sufficient:
  StrCpy $WinFspInstalled 1
winfsp_version_done:
  Pop $R1
  Pop $R0
  Pop $0
FunctionEnd

Function InstallWinFspElevated
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  StrCpy $WinFspExitCode -1
  System::Store S
  System::Call '*(&i${SHELLEXECUTEINFO_SIZE})p .r0'
  StrCmp $0 0 winfsp_elevated_done
  System::Call '*$0(i ${SHELLEXECUTEINFO_SIZE}, i ${SEE_MASK_NOCLOSEPROCESS}, p $HWNDPARENT, t "runas", t "$SYSDIR\msiexec.exe", t $\'/i "$PLUGINSDIR\winfsp.msi" /qn /norestart$\', t "$PLUGINSDIR", i 0, p 0, p 0, p 0, p 0, i 0, p 0, p 0)'
  System::Call 'shell32::ShellExecuteEx(t)(p r0)i .r1 ?e'
  Pop $2 ; ?e pushed GetLastError
  ${If} $1 == 0
    StrCpy $WinFspExitCode $2
  ${Else}
    System::Call '*$0(i, i, p, p, p, p, p, i, p, p, p, p, i, p, p .r3)'
    StrCmp $3 0 winfsp_elevated_free
    System::Call 'kernel32::WaitForSingleObject(p r3, i -1) i .r2'
    ${If} $2 == 0
      System::Call 'kernel32::GetExitCodeProcess(p r3, *i .r4) i .r5'
      ${If} $5 != 0
        StrCpy $WinFspExitCode $4
      ${EndIf}
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r3)'
  ${EndIf}
winfsp_elevated_free:
  System::Free $0
winfsp_elevated_done:
  System::Store L
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

Function ReadWriteModePreference
  Pop $R0
  StrCpy $R1 ""
  IfFileExists "$R0" 0 read_write_mode_done
  FileOpen $R2 "$R0" r
  IfErrors read_write_mode_done
read_write_mode_loop:
  ClearErrors
  FileRead $R2 $R3
  IfErrors read_write_mode_close
  StrCpy $R4 "$\"write_mode$\": $\"save_ssd$\""
  ${StrStr} $R5 $R3 $R4
  StrCmp $R5 "" read_write_mode_save_compact
  StrCpy $R1 "save_ssd"
  Goto read_write_mode_close
read_write_mode_save_compact:
  StrCpy $R4 "$\"write_mode$\":$\"save_ssd$\""
  ${StrStr} $R5 $R3 $R4
  StrCmp $R5 "" read_write_mode_safe
  StrCpy $R1 "save_ssd"
  Goto read_write_mode_close
read_write_mode_safe:
  StrCpy $R4 "$\"write_mode$\": $\"safer_power_loss$\""
  ${StrStr} $R5 $R3 $R4
  StrCmp $R5 "" read_write_mode_safe_compact
  StrCpy $R1 "safer_power_loss"
  Goto read_write_mode_close
read_write_mode_safe_compact:
  StrCpy $R4 "$\"write_mode$\":$\"safer_power_loss$\""
  ${StrStr} $R5 $R3 $R4
  StrCmp $R5 "" read_write_mode_loop
  StrCpy $R1 "safer_power_loss"
  Goto read_write_mode_close
read_write_mode_close:
  FileClose $R2
read_write_mode_done:
  Push $R1
FunctionEnd

Function un.onInit
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Function un.DeleteDataPageCreate
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ; Only the registered install may delete the shared data; the removal step checks this too.
  SetShellVarContext current
  SetRegView 64
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCpy $4 1
  StrCmp $3 "" delete_page_owner
  StrCmp $3 "$INSTDIR" delete_page_owner 0
  StrCpy $4 0
delete_page_owner:
  ${NSD_CreateLabel} 0 0 100% 18u "$(UN_PAGE_TITLE)"
  Pop $0
  ${NSD_CreateLabel} 0 22u 100% 18u "$(UN_PAGE_SUBTITLE)"
  Pop $0
  ${If} $4 == 1
    ${NSD_CreateLabel} 0 44u 100% 28u "$(UN_DATA_KEEP)"
  ${Else}
    ${NSD_CreateLabel} 0 44u 100% 28u "$(UN_DATA_OTHER_OWNER)"
  ${EndIf}
  Pop $0
  ${NSD_CreateCheckbox} 0 78u 100% 18u "$(UN_DATA_CHECKBOX)"
  Pop $DeleteDataCheckbox
  ${NSD_SetState} $DeleteDataCheckbox 0
  ${If} $4 == 0
    EnableWindow $DeleteDataCheckbox 0
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function un.DeleteDataPageLeave
  ${NSD_GetState} $DeleteDataCheckbox $DeleteUserData
FunctionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  StrCpy $IsInstallOwner 0

  ; Close the window before file removal; its shutdown command never stops the agent.
  IfFileExists "$INSTDIR\telefs.exe" 0 un_ui_stopped
  ClearErrors
  ExecWait '"$INSTDIR\telefs.exe" --shutdown' $0
  IfErrors un_ui_stop_failed
  StrCmp $0 0 un_ui_stopped un_ui_stop_failed
un_ui_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_UNINSTALL_UI_STOP_FAILED)"
  Abort

un_ui_stopped:
  ; Shutdown uses the user's shared pipe, so only the registered install may request it.
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "" un_current_install_owner
  StrCmp $3 "$INSTDIR" un_current_install_owner un_agent_stopped

un_current_install_owner:
  StrCpy $IsInstallOwner 1
  IfFileExists "$INSTDIR\telefs-agent.exe" 0 un_agent_stopped
  nsExec::ExecToStack '"$INSTDIR\telefs-agent.exe" --shutdown'
  Pop $0
  Pop $R9
  StrCmp $0 0 un_agent_stopped un_stop_failed

un_agent_stopped:
  IfFileExists "$INSTDIR\telefs.exe" 0 un_desktop_removed
  ClearErrors
  Delete "$INSTDIR\telefs.exe"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\telefs.exe" un_files_locked
un_desktop_removed:
  ClearErrors
  Delete "$INSTDIR\telefs-fs-host.exe"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\telefs-fs-host.exe" un_files_locked

  ClearErrors
  Delete "$INSTDIR\telefs-agent.exe"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\telefs-agent.exe" un_files_locked

  ClearErrors
  Delete "$INSTDIR\README.txt"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\README.txt" un_files_locked

  IfFileExists "$INSTDIR\LICENSE-winfsp.txt" 0 un_license_removed
  ClearErrors
  Delete "$INSTDIR\LICENSE-winfsp.txt"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\LICENSE-winfsp.txt" un_files_locked
un_license_removed:

  ${If} $DeleteUserData == 1
    StrCmp $IsInstallOwner 1 0 un_data_removed
    IfFileExists "$APPDATA\TeleFS" 0 un_data_removed
    ClearErrors
    RMDir /r "$APPDATA\TeleFS"
    IfErrors un_files_locked
    IfFileExists "$APPDATA\TeleFS" un_files_locked
un_data_removed:
  ${EndIf}

  ClearErrors
  Delete "$SMPROGRAMS\TeleFS.lnk"
  Delete "$DESKTOP\TeleFS.lnk"
  Delete "$INSTDIR\Uninstall.exe"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\Uninstall.exe" un_files_locked
  Goto un_files_removed

un_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_UNINSTALL_AGENT_STOP_FAILED)$\r$\n$\r$\n$R9"
  Abort

un_files_locked:
  MessageBox MB_ICONSTOP|MB_OK "$(MSG_UNINSTALL_FILES_LOCKED)"
  Abort

un_files_removed:
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
  StrCmp $3 '"$INSTDIR\telefs.exe"' un_remove_run_entry un_check_legacy_run
un_check_legacy_run:
  StrCmp $3 '"$INSTDIR\telefs-agent.exe"' un_remove_run_entry un_check_install_owner
un_remove_run_entry:
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
un_check_install_owner:
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "$INSTDIR" un_remove_uninstall_entry un_registry_entries_preserved
un_remove_uninstall_entry:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS"
  ; A mark that could not be undone stays, so a later Setup can still turn the option off.
  Call un.RestoreMountManagerValue
  DeleteRegValue HKCU "Software\TeleFS\Installer" "Language"
  DeleteRegKey /ifempty HKCU "Software\TeleFS\Installer"
un_registry_entries_preserved:
  RMDir "$INSTDIR"
SectionEnd
