@echo off
rem Start Strata-Win7 with the 12g VRAM profile.
cd /d "%~dp0"
start "strata-server" strata-server.exe --config profiles\strata-12g.toml
timeout /t 2 /nobreak >/dev/null
start "" "http://127.0.0.1:8080/"
