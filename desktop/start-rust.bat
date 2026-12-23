@echo off
rem ============================================================
rem  lan-projects — Rust core (desktop / PC)
rem  Starts lanp.exe (UDP discovery + encrypted TCP transfer + a
rem  localhost web UI) and opens the web UI in the default browser.
rem  Keep this window open while sharing; close it / Ctrl+C to stop.
rem ============================================================
cd /d "%~dp0"
if not exist "lanp.exe" (
    echo lanp.exe not found next to this script.
    pause
    exit /b 1
)
lanp.exe --open
pause
