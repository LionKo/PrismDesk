@echo off
setlocal
set "EXE_REL=%~dp0target\x86_64-pc-windows-gnullvm\release\prismdesk.exe"
set "EXE_DBG=%~dp0target\x86_64-pc-windows-gnullvm\debug\prismdesk.exe"
if exist "%EXE_REL%" (
    start "" "%EXE_REL%" %*
    exit /b 0
)
if exist "%EXE_DBG%" (
    start "" "%EXE_DBG%" %*
    exit /b 0
)
echo PrismDesk executable not found. Run:
echo   . .\scripts\dev-env.ps1 ^&^& npm run tauri build -- --debug --no-bundle
pause
exit /b 1
