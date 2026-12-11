@echo off
cd /d "%~dp0"
powershell.exe -NoLogo -NoProfile -File "%~dp0build\configurar-api.ps1"
if errorlevel 1 (
  pause
  exit /b 1
)
echo Configuracao concluida. Abra rodar.bat para entrar no Telegram.
pause
