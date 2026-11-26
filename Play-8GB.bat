@echo off
rem Amerima-VI launcher tuned for: RTX 4060 8 GB, i5-12400F (6C/12T), 32 GB RAM.
rem
rem   Play-8GB.bat            build if needed, then run
rem   Play-8GB.bat rebuild    force a rebuild first (run after every git pull)
rem   Play-8GB.bat safe       leave the newer speed switches out (try first if something breaks)
rem
rem Set VICTORY_GAME_DIR to the folder holding game_scarlett_master.exe (your own
rem dump), or edit the default below. Every switch can be overridden by setting
rem it in the console before running this file.
setlocal EnableExtensions DisableDelayedExpansion
cd /d "%~dp0"

if not defined VICTORY_GAME_DIR set "VICTORY_GAME_DIR=%USERPROFILE%\Downloads\GTA\GTA6.Xbox.v1.0.2.1"
if not exist "%VICTORY_GAME_DIR%\game_scarlett_master.exe" (
  echo Set VICTORY_GAME_DIR to the folder containing game_scarlett_master.exe 1>&2
  echo Currently: %VICTORY_GAME_DIR% 1>&2
  pause & exit /b 2
)

set "runner=%~dp0target\release\victory.exe"
if /i "%~1"=="rebuild" if exist "%runner%" del "%runner%"
if not exist "%runner%" (
  where cargo >nul 2>&1 || ( echo Rust is not installed: get it from https://rustup.rs 1>&2 & pause & exit /b 2 )
  echo Building release ^(first time takes several minutes^)...
  cargo build --release --locked -p victory || ( echo Build failed. 1>&2 & pause & exit /b 1 )
)

rem Leftover crash reports in the title's temp folder make every later boot crash
rem or hang on loading; move them aside (nothing is deleted).
set "T=%LOCALAPPDATA%\victory\data\7952987A\temp"
if exist "%T%\*.*" (
  set "DEST=%~dp0..\victory-crash-reports"
  mkdir "%DEST%" >nul 2>&1
  move /y "%T%\*.*" "%DEST%\" >nul 2>&1
)

if /i "%~1"=="safe" goto :launch

rem --- speed: the fastest measured set (ROADMAP.md section 5) ---
if not defined VICTORY_LATE_WAIT          set "VICTORY_LATE_WAIT=3"
if not defined VICTORY_WIDE_BACK          set "VICTORY_WIDE_BACK=1"
if not defined VICTORY_CARD_FETCH_INFLIGHT set "VICTORY_CARD_FETCH_INFLIGHT=1"
rem 6 performance cores' worth of parallel texture checks
if not defined VICTORY_WIDE_TEXTURES      set "VICTORY_WIDE_TEXTURES=1"

rem --- 8 GB VRAM: keep card-resident buffers to 1 GB so textures have room ---
if not defined VICTORY_CARD_BUFFERS_MIN_MB set "VICTORY_CARD_BUFFERS_MIN_MB=1"
if not defined VICTORY_CARD_BUFFERS_MB     set "VICTORY_CARD_BUFFERS_MB=1024"
rem (automatic on cards under 8.5 GiB budget; set here too so it is explicit)
rem drop each big texture's largest mip: ~210 ms/frame instead of ~430 on a 4060 Ti 8 GB
if not defined VICTORY_TEXTURE_DROP_MIPS   set "VICTORY_TEXTURE_DROP_MIPS=1"
rem texture levels the title does not hold are not allocated (saved ~3 GB of card)
if not defined VICTORY_LEVELS_ON_DEMAND    set "VICTORY_LEVELS_ON_DEMAND=1"

:launch
if not defined VICTORY_LOG if not defined RUST_LOG set "VICTORY_LOG=warn"
rem Series X: on 8 GB NVIDIA cards series-s was reported to lose head/skin meshes.
"%runner%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --console series-x --execute
set "rc=%errorlevel%"
if not "%rc%"=="0" pause
exit /b %rc%
