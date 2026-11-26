@echo off
rem Amerima-VI launcher tuned for: RTX 4060 8 GB, i5-12400F (6C/12T), 32 GB RAM.
rem
rem   Play-8GB.bat            build if needed, then run
rem   Play-8GB.bat rebuild    force a rebuild first (run after every git pull)
rem   Play-8GB.bat safe       leave the newer speed switches out (try first if something breaks)
rem
rem Every switch can be overridden by setting it in the console before running this file.
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"

if not defined VICTORY_GAME_DIR set "VICTORY_GAME_DIR=C:\Users\Froidd\Downloads\GTAVI"
if not exist "%VICTORY_GAME_DIR%\game_scarlett_master.exe" (
  echo Cannot find %VICTORY_GAME_DIR%\game_scarlett_master.exe
  echo Set VICTORY_GAME_DIR to the folder containing game_scarlett_master.exe
  pause
  exit /b 2
)

set "runner=%~dp0target\release\victory.exe"
if /i "%~1"=="rebuild" if exist "%runner%" del "%runner%"
if exist "%runner%" goto :built
where cargo >nul 2>&1
if errorlevel 1 (
  echo Rust is not installed: get it from https://rustup.rs
  pause
  exit /b 2
)
echo Building release - the first time takes several minutes...
cargo build --release --locked -p victory
if errorlevel 1 (
  echo Build failed.
  pause
  exit /b 1
)
:built

rem Leftover crash reports in the title's temp folder make every later boot crash
rem or hang on loading; move them aside (nothing is deleted).
set "T=%LOCALAPPDATA%\victory\data\7952987A\temp"
set "DEST=%~dp0..\victory-crash-reports"
if exist "%T%\*.*" call :aside

if /i "%~1"=="safe" goto :launch

rem --- speed: the fastest measured set (ROADMAP.md section 5) ---
if not defined VICTORY_LATE_WAIT           set "VICTORY_LATE_WAIT=3"
if not defined VICTORY_WIDE_BACK           set "VICTORY_WIDE_BACK=1"
if not defined VICTORY_CARD_FETCH_INFLIGHT set "VICTORY_CARD_FETCH_INFLIGHT=1"
if not defined VICTORY_WIDE_TEXTURES       set "VICTORY_WIDE_TEXTURES=1"

rem --- 8 GB VRAM: keep card-resident buffers to 1 GB so textures have room ---
if not defined VICTORY_CARD_BUFFERS_MIN_MB set "VICTORY_CARD_BUFFERS_MIN_MB=1"
if not defined VICTORY_CARD_BUFFERS_MB     set "VICTORY_CARD_BUFFERS_MB=1024"
rem drop each big texture's largest mip: ~210 ms/frame instead of ~430 on a 4060 Ti 8 GB
if not defined VICTORY_TEXTURE_DROP_MIPS   set "VICTORY_TEXTURE_DROP_MIPS=1"
rem texture levels the title does not hold are not allocated (saved ~3 GB of card)
if not defined VICTORY_LEVELS_ON_DEMAND    set "VICTORY_LEVELS_ON_DEMAND=1"

:launch
rem info level: includes the per-frame timing lines I need to tune speed
if not defined VICTORY_LOG if not defined RUST_LOG set "VICTORY_LOG=info"
set "LOGDIR=%~dp0..\victory-logs"
mkdir "%LOGDIR%" >nul 2>&1
set "LOGFILE=%LOGDIR%\last-run.log"
echo.
echo Game  : %VICTORY_GAME_DIR%\game_scarlett_master.exe
echo Runner: %runner%
echo Log   : %LOGFILE%
echo Starting - close the game window to quit.
rem Series X: on 8 GB NVIDIA cards series-s was reported to lose head/skin meshes.
"%runner%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --console series-x --execute 2>&1 | powershell -NoProfile -Command "$input | Tee-Object -FilePath $env:LOGFILE"
set "rc=%errorlevel%"
echo.
echo Game exited. Log saved to %LOGFILE%
pause
exit /b %rc%

:aside
mkdir "%DEST%" >nul 2>&1
move /y "%T%\*.*" "%DEST%\" >nul 2>&1
exit /b 0
