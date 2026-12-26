@echo off
rem Python UTF-8 mode: read/write files as UTF-8 even on Korean Windows (cp949) - avoids cp949 decode errors
set PYTHONUTF8=1
rem TraderOS server launcher.
rem NOTE: keep this file ASCII-only. cmd.exe misreads batch files that contain
rem multi-byte (Korean) text after a long-running command, so messages are English.
setlocal
cd /d "%~dp0"
title TraderOS server

rem Already running? (port 8000 in use) -> just open the admin page, do not start a second server
netstat -an | findstr /c:":8000 " | findstr /c:"LISTENING" >nul 2>&1
if not errorlevel 1 (
    echo  TraderOS is already running. Opening the admin page.
    start "" "http://127.0.0.1:8100/"
    timeout /t 3 >nul
    exit /b 0
)

rem Always run as administrator (MT5 terminals are controlled from here).
rem Set TRADEROS_NO_ADMIN=1 before running to skip this.
if defined TRADEROS_NO_ADMIN goto admin_ok
fltmc >nul 2>&1 && goto admin_ok

rem Registered in Task Scheduler (first run did it) -> start through it, no UAC prompt
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0util\win_task.ps1" -Mode run -Bat "%~f0" >nul 2>&1
if not errorlevel 1 (
    echo  Starting TraderOS as administrator - a new window opens.
    timeout /t 2 >nul
    exit /b 0
)

rem First time: ask once (UAC). The elevated run registers the task for next time.
echo  Requesting administrator rights - click "Yes" in the Windows prompt.
echo  This is asked only once; later starts go through Task Scheduler without the prompt.
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath '%~f0' -WorkingDirectory '%~dp0' -Verb RunAs" >nul 2>&1
if errorlevel 1 (
    echo.
    echo  [!] Administrator rights were not granted. TraderOS was not started.
    echo      Run start.bat again and click "Yes", or right-click it - Run as administrator.
    pause
)
exit /b
:admin_ok

rem Register (or update, if this folder moved) the Task Scheduler entry. Set TRADEROS_NO_TASK=1 to skip.
if not defined TRADEROS_NO_ADMIN if not defined TRADEROS_NO_TASK (
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0util\win_task.ps1" -Mode register -Bat "%~f0"
)

rem start.bat itself was replaced by an update -> swap in the new file and re-run it
if exist "start.bat.new" (move /y "start.bat.new" "start.bat" >nul & call "%~f0" & exit /b)

if not exist "venv\Scripts\python.exe" (
    echo  First run - installing first.
    call install.bat || exit /b 1
)

rem First install: allow outside access only via Tailscale (change it in the admin page, Access tab)
if not defined TRADEROS_ACCESS_DEFAULT set "TRADEROS_ACCESS_DEFAULT=tailscale"

:run
echo.
echo  Starting TraderOS server. Closing this window stops the server.
echo    Admin page : http://127.0.0.1:8100/   (opens automatically)
echo    Web app    : http://127.0.0.1:8000/app/
echo.
rem Rust front door: the Rust server (native\traderos_server.exe) takes port 8000 (EA, nginx, web, app)
rem and passes everything to Python on 127.0.0.1:8001. Without it (or with data\rust_front.off) Python takes 8000 as before.
set "TRADEROS_PY_PORT=8000"
set "TRADEROS_PY_HOST=0.0.0.0"
if exist "native\traderos_server.exe" if not exist "data\rust_front.off" (
    set "TRADEROS_PY_PORT=8001"
    set "TRADEROS_PY_HOST=127.0.0.1"
)
rem Supervisor: the Rust exe starts and watches the Rust server, Python and the account workers
rem (restarts them if they crash; workers keep running while Python restarts). Logs: logs\supervisor.log
rem Turn off with data\rust_supervise.off. If the supervisor fails, Python is started directly as before.
if "%TRADEROS_PY_PORT%"=="8001" if not exist "data\rust_supervise.off" if not defined TRADEROS_SV_FAILED goto run_sv
goto run_py

:run_sv
"native\traderos_server.exe" --supervise --python "venv\Scripts\python.exe" --data "data"
if exist "data\update\apply.flag" goto update
if not errorlevel 1 goto stopped
echo.
echo  [!] Supervisor stopped with an error - starting Python directly (as before).
set "TRADEROS_SV_FAILED=1"

:run_py
"venv\Scripts\python.exe" -m uvicorn main:app --host %TRADEROS_PY_HOST% --port %TRADEROS_PY_PORT%

rem [Update] in the admin page downloads the new version and stops the server -> apply it and restart
if exist "data\update\apply.flag" goto update

:stopped
echo.
echo  Server stopped.
pause
exit /b 0

:update
echo.
echo  ===== Applying update - do not close this window =====
rem Rust applies the update (src/apply.rs) from a copy of the exe - a running exe cannot replace itself.
rem Only if the exe knows how (marker text inside it): an older exe would start a server instead.
rem If it fails (or with data\rust_apply.off), Python util\apply_update.py does it as before. Log: logs\update_apply.log
if not exist "data\rust_apply.off" if exist "native\traderos_server.exe" (
    findstr /m /c:"TRADEROS_APPLY_UPDATE_V1" "native\traderos_server.exe" >nul 2>&1 && (
        copy /y "native\traderos_server.exe" "data\update\apply_rs.exe" >nul 2>&1 && "data\update\apply_rs.exe" --apply-update --root "."
    )
)
if exist "data\update\apply.flag" "venv\Scripts\python.exe" util\apply_update.py
rem the admin page is already open, so do not open another browser tab
set "TRADEROS_OPEN_BROWSER=0"
if exist "start.bat.new" (move /y "start.bat.new" "start.bat" >nul & call "%~f0" & exit /b)
goto run
