Unicode true
!include "LogicLib.nsh"
!include "MUI2.nsh"
!include "Sections.nsh"
!include "nsDialogs.nsh"

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef OUTPUT_DIR
  !define OUTPUT_DIR "."
!endif
!ifndef PAYLOAD_DIR
  !define PAYLOAD_DIR "payload"
!endif

Name "TeleFS"
OutFile "${OUTPUT_DIR}\TeleFS-Setup-x64-${VERSION}-unsigned.exe"
InstallDir ""
RequestExecutionLevel user

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
UninstPage custom un.DeleteDataPageCreate un.DeleteDataPageLeave
UninstPage uninstConfirm
UninstPage instfiles

Var DeleteUserData
Var DeleteDataCheckbox
Var IsInstallOwner

Section "TeleFS agent and filesystem host (required)" SecCore
  SectionIn RO
  SetShellVarContext current
  SetRegView 64
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "" install_check_current_agent
  IfFileExists "$3\telefs-agent.exe" 0 install_check_current_agent
  StrCpy $4 "$3\telefs-agent.exe"
  Goto install_stop_agent
install_check_current_agent:
  IfFileExists "$INSTDIR\telefs-agent.exe" 0 install_agent_stopped
  StrCpy $4 "$INSTDIR\telefs-agent.exe"
install_stop_agent:
  ClearErrors
  ExecWait '"$4" --shutdown' $0
  IfErrors install_stop_failed
  StrCmp $0 0 install_agent_stopped install_stop_failed
install_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "TeleFS could not stop its running agent. No files were replaced; close TeleFS and retry the update."
  Abort
install_agent_stopped:
  SetOutPath "$INSTDIR"
  File "${PAYLOAD_DIR}\telefs-agent.exe"
  File "${PAYLOAD_DIR}\telefs-fs-host.exe"
  File "${PAYLOAD_DIR}\README.txt"
  File "${PAYLOAD_DIR}\LICENSE-winfsp.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "DisplayName" "TeleFS"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd

Section /o "Start the TeleFS agent when I sign in (optional)" SecAutostart
  SetRegView 64
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS" '"$INSTDIR\telefs-agent.exe"'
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
  SetRegView 32
  ReadRegStr $0 HKLM "SOFTWARE\WinFsp" "InstallDir"
  SetRegView 64
  StrCmp $INSTDIR "" 0 install_dir_done
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "" install_dir_default
  IfFileExists "$3\Uninstall.exe" 0 install_dir_default
  StrCpy $INSTDIR $3
  Goto install_dir_done
install_dir_default:
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\TeleFS"
install_dir_done:
  StrCmp $0 "" winfsp_missing
  IfFileExists "$0\bin\winfsp-x64.dll" winfsp_done winfsp_missing
winfsp_missing:
  MessageBox MB_ICONINFORMATION|MB_OK "WinFsp is required to mount a filesystem. Install the official MSI from https://winfsp.dev/rel/. TeleFS does not bundle or install WinFsp."
winfsp_done:
  ReadRegStr $1 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
  ${If} $1 != ""
    SectionGetFlags ${SecAutostart} $2
    IntOp $2 $2 | ${SF_SELECTED}
    SectionSetFlags ${SecAutostart} $2
  ${EndIf}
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
  ${If} $4 == 1
    ${NSD_CreateLabel} 0 0 100% 28u "User data is kept by default. Select the checkbox only if you want to delete the default data directory."
  ${Else}
    ${NSD_CreateLabel} 0 0 100% 28u "User data is kept. Another TeleFS installation is registered as the owner of the shared data, so this uninstaller cannot delete it."
  ${EndIf}
  Pop $0
  ${NSD_CreateCheckbox} 0 36u 100% 18u "Also delete %APPDATA%\TeleFS user data (cannot be undone)"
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

  ; Shutdown uses the user's shared pipe, so only the registered install may request it.
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "" un_current_install_owner
  StrCmp $3 "$INSTDIR" un_current_install_owner un_agent_stopped

un_current_install_owner:
  StrCpy $IsInstallOwner 1
  IfFileExists "$INSTDIR\telefs-agent.exe" 0 un_agent_stopped
  ClearErrors
  ExecWait '"$INSTDIR\telefs-agent.exe" --shutdown' $0
  IfErrors un_stop_failed
  StrCmp $0 0 un_agent_stopped un_stop_failed

un_agent_stopped:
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
  Delete "$INSTDIR\Uninstall.exe"
  IfErrors un_files_locked
  IfFileExists "$INSTDIR\Uninstall.exe" un_files_locked
  Goto un_files_removed

un_stop_failed:
  MessageBox MB_ICONSTOP|MB_OK "TeleFS could not stop its agent. No files or registry entries were removed; close TeleFS and retry the uninstall."
  Abort

un_files_locked:
  MessageBox MB_ICONSTOP|MB_OK "TeleFS could not remove one or more files. The uninstall entry and uninstaller are still available; close TeleFS and retry."
  Abort

un_files_removed:
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
  StrCmp $3 '"$INSTDIR\telefs-agent.exe"' un_remove_run_entry un_check_install_owner
un_remove_run_entry:
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS"
un_check_install_owner:
  ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation"
  StrCmp $3 "$INSTDIR" un_remove_uninstall_entry un_registry_entries_preserved
un_remove_uninstall_entry:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS"
un_registry_entries_preserved:
  RMDir "$INSTDIR"
SectionEnd
