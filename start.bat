@echo off
rem Start the Strata-Win7 server and open the chat page.
cd /d "%~dp0"
start "strata-server" strata-server.exe
timeout /t 2 /nobreak >/dev/null
start "" "http://127.0.0.1:8080/"
