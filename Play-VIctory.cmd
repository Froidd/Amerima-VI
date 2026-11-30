@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem Play-VIctory.cmd [pareto-residency | rtx4060 | rtx4060-fast] [shaders]
rem   shaders           (second argument) translate every shader of the game into the
rem                     profile's cache with the profile's switches, then make the pipelines
rem                     earlier runs drew with (victory warm --used), instead of playing:
rem                     a few minutes once, again after each change of the translator
rem   pareto-residency  the RTX-tested residency settings (default)
rem   rtx4060           8 GB cards (RTX 4060): 1080p, ray-traced light on, textures
rem                     no larger than 1,024 texels and the ones past the card's memory in
rem                     the PC's (they were black on 8 GB otherwise)
rem   rtx4060-fast      the same without ray-traced light: faster, darker in the shade
set "profile=%~1"
if "%profile%"=="" set "profile=pareto-residency"
if /i not "%profile%"=="pareto-residency" if /i not "%profile%"=="rtx4060" if /i not "%profile%"=="rtx4060-fast" (
  echo Usage: Play-VIctory.cmd [pareto-residency ^| rtx4060 ^| rtx4060-fast] 1>&2
  exit /b 2
)
if not defined VICTORY_GAME_DIR set "VICTORY_GAME_DIR=%~dp0..\GTA6.Xbox.v1.0.2.1"
if not exist "%VICTORY_GAME_DIR%\game_scarlett_master.exe" (
  echo Set VICTORY_GAME_DIR to your own dump folder containing game_scarlett_master.exe. 1>&2
  exit /b 2
)
set "runner=%~dp0victory-3d-rtx-pareto-residency.exe"
if /i not "%profile%"=="pareto-residency" set "runner=%~dp0target\release\victory.exe"
if not exist "%runner%" set "runner=%~dp0target\release\victory.exe"
rem VICTORY_RUNNER=<path to victory.exe>: another build with the same profile (e.g. target\diag\victory.exe).
if defined VICTORY_RUNNER set "runner=%VICTORY_RUNNER%"
if not exist "%runner%" (
  echo Extract the Windows release or run cargo build --release --locked -p victory. 1>&2
  exit /b 2
)
if /i "%profile%"=="pareto-residency" goto switches
if not defined VICTORY_CACHE_DIR set "VICTORY_CACHE_DIR=%LOCALAPPDATA%\VIctory\cache-4060"
if not defined VICTORY_DISPLAY_MODE set "VICTORY_DISPLAY_MODE=1920x1080"
if not defined VICTORY_TEXTURE_DROP_MIPS set "VICTORY_TEXTURE_DROP_MIPS=4"
if not defined VICTORY_TEXTURE_DROP_MIPS_FLOOR set "VICTORY_TEXTURE_DROP_MIPS_FLOOR=1024"
rem A CPU read waits for the card only where shaders wrote lately (+20 % in light scenes).
if not defined VICTORY_LEARNED_WRITES set "VICTORY_LEARNED_WRITES=1"
rem The decal heap's CS_DefragHeap_ComputeRelocations (02384a60fda6f2d0): this fork refuses it anyway
rem ("no wave32 lowering for this wave64 program"), so naming it only saves the translator the attempt
rem and makes the gap deliberate. Add ,731a39171b568298 to leave out the heat-haze / in-scattering
rem pass as well: about 5.6 ms of the card a frame, and it smears blocks of pixels (water included).
if not defined VICTORY_LEAVE_OUT set "VICTORY_LEAVE_OUT=02384a60fda6f2d0"
rem The memory manager (docs\artificial-uma.md): card memory held under its budget, no residency waits
rem for private memory, and windows in private memory read by the card in place, not copied.
if not defined VICTORY_UMA set "VICTORY_UMA=1"
if not defined VICTORY_INPLACE set "VICTORY_INPLACE=1"
rem Float colour outputs held to the range 16-bit targets hold: the brightest parts (sky, sun) went black on NVIDIA.
if not defined VICTORY_COLOR_CLAMP set "VICTORY_COLOR_CLAMP=1"
rem The card copies the title's changed pages itself (docs\artificial-uma.md stage 3): rays on, run O against N,
rem the frame 167 -> 126 ms (p90 397 -> 187), the CPU's copies 37 -> 22 ms. VICTORY_UMA_DMA=0 turns it off.
if not defined VICTORY_UMA_DMA set "VICTORY_UMA_DMA=1"
if not defined VICTORY_UMA_DMA_WRITTEN set "VICTORY_UMA_DMA_WRITTEN=1"
rem The descriptor records the title writes are mirrored by their own thread every 2 ms (4 by default): the
rem submitting thread waited 14-17 ms a frame for them in runs M and P, 3.4 ms in run N. VICTORY_HEAP_SYNC_EARLY=4: as before.
if not defined VICTORY_HEAP_SYNC_EARLY set "VICTORY_HEAP_SYNC_EARLY=2"
if not defined VICTORY_TEXTURE_RAM set "VICTORY_TEXTURE_RAM=1"
rem Six cores, twelve threads: fewer threads of ours than the 8 and 8 tuned on 8+8 cores
rem (the frame 158 -> 120 ms in the owner's save, 1% low 0.9 -> 2.1 fps).
if not defined VICTORY_THIN_THREADS set "VICTORY_THIN_THREADS=5"
if not defined VICTORY_JOIN_PARTS set "VICTORY_JOIN_PARTS=4"
rem A frame more in the submission line: the title's threads waited 40-60 ms a frame at presents for the
rem frame before to be sent (rtx4060-fast, 2026-11-30); with 2 they make the next one meanwhile, one frame
rem later on screen. VICTORY_SUBMIT_FRAMES=1: as before.
if not defined VICTORY_SUBMIT_FRAMES set "VICTORY_SUBMIT_FRAMES=2"
if /i "%profile%"=="rtx4060" if not defined VICTORY_BVH_BUILDER set "VICTORY_BVH_BUILDER=1"
rem Rays off: the screen probes' BVH ray tracing (f22a76fcb967ee59) walks structures nothing built; the owner found it
rem behind NPCs' stretched vertices and black flicker in shops. VICTORY_SKIP_PIPELINES=none runs it again.
if /i "%profile%"=="rtx4060-fast" if not defined VICTORY_SKIP_PIPELINES set "VICTORY_SKIP_PIPELINES=f22a76fcb967ee59"
:switches
if not defined VICTORY_AMBIENT_AIR set "VICTORY_AMBIENT_AIR=1.5"
if not defined VICTORY_CACHE_DIR set "VICTORY_CACHE_DIR=%LOCALAPPDATA%\VIctory\cache-pareto"
if not defined VICTORY_TEXTURE_NO_WAIT set "VICTORY_TEXTURE_NO_WAIT=1"
if not defined VICTORY_RELAY set "VICTORY_RELAY=2"
if not defined VICTORY_WIDE_BACK set "VICTORY_WIDE_BACK=1"
if not defined VICTORY_CARD_REHASH_RUNS set "VICTORY_CARD_REHASH_RUNS=1"
if not defined VICTORY_JOIN_COPIES set "VICTORY_JOIN_COPIES=1"
if not defined VICTORY_INDIRECT_WINDOW set "VICTORY_INDIRECT_WINDOW=1"
if not defined VICTORY_RELAY_COPY set "VICTORY_RELAY_COPY=1"
if not defined VICTORY_CARD_STEPS set "VICTORY_CARD_STEPS=2"
if not defined VICTORY_INDIRECT_BATCH set "VICTORY_INDIRECT_BATCH=2"
if not defined VICTORY_MAP_THREADS set "VICTORY_MAP_THREADS=1"
if not defined VICTORY_CARD_AWAKE set "VICTORY_CARD_AWAKE=1"
if not defined VICTORY_SHOW_AFTER set "VICTORY_SHOW_AFTER=1"
if not defined VICTORY_AMBIENT set "VICTORY_AMBIENT=0.8"
rem Probe rays against empty structures: no probe keeps stale memory (violet foliage, purple patches). From ZJOU-VICTORY (Fox T).
if not defined VICTORY_PROBE_RAYS set "VICTORY_PROBE_RAYS=1"
rem New buffers made resident without a wait; textures and their blocks still wait (Gonzamen/insenzaboor, Belobug #346:
rem 212,000 waits, 60.8 s down to 0.7 s). Run RXlgIN: 1.1-3.9 s of waits every 10 s. VICTORY_WAIT_RESIDENT=1: all wait.
if not defined VICTORY_WAIT_RESIDENT set "VICTORY_WAIT_RESIDENT=textures"
rem New textures go to the card while it is under 94 % of its budget (90 by default): run taYHHC held 2.4 GB of textures on
rem the card and 4.9 GB in the PC's memory at 87 %, under the memory manager's own 96 % target.
if not defined VICTORY_TEXTURE_ROOM_PERCENT set "VICTORY_TEXTURE_ROOM_PERCENT=94"
rem Host copies only shaders use stay on the card (not fetched back after each flight): adanaport's list for this title on
rem Series S, 22.7 -> 26.1 fps and 63 -> 17.7 MB a frame fetched there (RTX 4070 SUPER). Run iygzCf: 22 ms, 13 MB a frame.
if not defined VICTORY_LAND_NOT set "VICTORY_LAND_NOT=1412200,2d00000,5265c0,1cc000,3200000,c00000,2a3000"
rem DLSS (VICTORY_DLSS=1 with VICTORY_FFX=1): Streamline where tools\get-streamline.ps1 puts it.
if not defined VICTORY_STREAMLINE_DIR if exist "%~dp0nvidia-sdk\streamline\bin\x64\sl.interposer.dll" set "VICTORY_STREAMLINE_DIR=%~dp0nvidia-sdk\streamline\bin\x64"
rem SDL3 for VICTORY_GAMEPADS=sdl (every gamepad through SDL3): sdl3\SDL3.dll beside this, from tools\get-sdl3.ps1.
if not defined VICTORY_SDL_DIR if exist "%~dp0sdl3\SDL3.dll" set "VICTORY_SDL_DIR=%~dp0sdl3"
rem The screen probes' light goes through CS_RaytracingResolve: left out, they kept stale memory, purple at night (Neptune-fork 362f600 bisect).
if not defined VICTORY_RT_RESOLVE set "VICTORY_RT_RESOLVE=1"
if not defined VICTORY_ACTIVATE_RAYS set "VICTORY_ACTIVATE_RAYS=1"
if not defined VICTORY_THIN set "VICTORY_THIN=1"
if not defined VICTORY_JOIN_PARTS set "VICTORY_JOIN_PARTS=8"
if not defined VICTORY_UPLOAD_AHEAD set "VICTORY_UPLOAD_AHEAD=1"
if not defined VICTORY_LEVELS_ON_DEMAND set "VICTORY_LEVELS_ON_DEMAND=1"
if not defined VICTORY_CARD_BUFFERS_MIN_KB set "VICTORY_CARD_BUFFERS_MIN_KB=64"
if not defined VICTORY_LOG if not defined RUST_LOG set "VICTORY_LOG=warn"
rem After a crash the title leaves a minidump in its temp folder, and the next
rem boots crash or hang on the loading screen (Ace-Jay/mandy-help- handoff):
rem moved aside first.
set "data=%VICTORY_DATA_DIR%"
if not defined data set "data=%LOCALAPPDATA%\VIctory\data"
if exist "%data%\7952987A\temp\" (
  if not exist "%data%\crash-reports\" mkdir "%data%\crash-reports"
  move /y "%data%\7952987A\temp" "%data%\crash-reports\temp-%RANDOM%%RANDOM%" >nul
)
rem The console the title is told it runs on (VICTORY_CONSOLE): series-s, its cheapest settings (the default),
rem or series-x: finer shadows and detail, much slower; the title then upscales by itself (no DLSS).
if not defined VICTORY_CONSOLE set "VICTORY_CONSOLE=series-s"
if /i "%~2"=="shaders" (
  "%runner%" shaders "%VICTORY_GAME_DIR%" || exit /b
  rem Then the pipelines earlier runs drew with, into the driver's cache, with this profile's switches:
  rem a warm without them (VICTORY_COLOR_CLAMP, VICTORY_PROBE_RAYS are in the key) makes other pipelines.
  "%runner%" warm --used
  exit /b
)
"%runner%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --console %VICTORY_CONSOLE% --execute
exit /b %errorlevel%
