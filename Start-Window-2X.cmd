@echo off
setlocal
cd /d "%~dp0"
if not exist "ally_fg.exe" (
    echo Place this launcher next to ally_fg.exe and the runtime files.
    pause
    exit /b 1
)
if defined ALLY_FG_VITIS_EP (
    for %%F in ("%ALLY_FG_VITIS_EP%") do set "PATH=%%~dpF;%PATH%"
)
start "" "%~dp0ally_fg.exe" --capture window --mode 0 --log "%~dp0ally-window.log"
