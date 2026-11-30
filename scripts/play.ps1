# Starts the title with the settings this fork is played with (README.md, "How to run it").
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Rtx4060      8 GB cards: Series S at 1080p, textures no larger than 1,024 texels and those past
#               the card's memory in the PC's (on 8 GB they were black otherwise), the 4060's warm cache
# -FullTextures with -Rtx4060: every texture level (sharper, but black surfaces on 8 GB)
# -NoHeatHaze  leaves out the title's heat-haze / in-scattering pass: about 5.6 ms of the card a
#              frame, and it smears blocks of pixels (water included). A quality option, off here
# -Build        target\diag (the default, the build all measurements are of) or target\release
# -More         other settings: -More @{VICTORY_PANEL='1'}
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Safe,
    [switch]$RayTracing,
    [switch]$Rtx4060,
    [switch]$FullTextures,
    [switch]$NoHeatHaze,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{}
)
$settings = @{
    VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_RELAY = '2'; VICTORY_WIDE_BACK = '1'; VICTORY_CARD_REHASH_RUNS = '1'
    VICTORY_JOIN_COPIES = '1'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_RELAY_COPY = '1'; VICTORY_CARD_STEPS = '2'
    VICTORY_INDIRECT_BATCH = '2'; VICTORY_MAP_THREADS = '1'; VICTORY_TITLE_PRIORITIES = '0'; VICTORY_CARD_AWAKE = '1'
    VICTORY_SHOW_AFTER = '1'; VICTORY_AMBIENT = '0.8'; VICTORY_D3D12_DRED = 'light'; VICTORY_SKIP_PIPELINES = 'none'
    # The decal heap's CS_DefragHeap_ComputeRelocations: this fork refuses it anyway ("no wave32
    # lowering for this wave64 program", docs/nvidia-plan.md goal 4), so naming it here only saves
    # the translator the attempt and makes the gap deliberate. Where it does translate,
    # readmet3xt-lab/foxhound measured it at 11.85 ms of the card a frame.
    VICTORY_LEAVE_OUT = '02384a60fda6f2d0'
}
if ($Safe) {
    $settings.VICTORY_UNDER_WIDE = '0'; $settings.VICTORY_LAND_ECHO = '0'
} else {
    $settings.VICTORY_THIN = '1'; $settings.VICTORY_JOIN_PARTS = '8'; $settings.VICTORY_UPLOAD_AHEAD = '1'
}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
# The heat-haze / in-scattering pass, which does run here.
if ($NoHeatHaze) { $settings.VICTORY_LEAVE_OUT = $settings.VICTORY_LEAVE_OUT + ',731a39171b568298' }
$console = @()
if ($Rtx4060) {
    $console = @('--console', 'series-s')
    $settings.VICTORY_DISPLAY_MODE = '1920x1080'; $settings.VICTORY_LEVELS_ON_DEMAND = '1'
    $settings.VICTORY_AMBIENT_AIR = '1.5'; $settings.VICTORY_CARD_BUFFERS_MIN_KB = '64'
    $settings.VICTORY_THIN_THREADS = '5'; $settings.VICTORY_JOIN_PARTS = '4'
    $settings.VICTORY_TEXTURE_RAM = '1'
    $settings.VICTORY_LEARNED_WRITES = '1'
    if (-not $FullTextures) { $settings.VICTORY_TEXTURE_DROP_MIPS = '3'; $settings.VICTORY_TEXTURE_DROP_MIPS_FLOOR = '1024' }
    if (-not $env:VICTORY_CACHE_DIR) { $env:VICTORY_CACHE_DIR = Join-Path $env:LOCALAPPDATA 'VIctory\cache-4060' }
}
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path $victory)) { Write-Host "No $victory. Build it first (README.md)."; return }
if (-not (Test-Path $Exe)) { Write-Host "No $Exe."; return }
# (Other settings left over in this window go; where your files are stays.)
$paths = 'VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR'
Get-ChildItem Env:VICTORY_* | Where-Object { $_.Name -notin $paths } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$Exe = (Resolve-Path $Exe).Path
Push-Location (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
try { & $victory run $Exe @console --execute } finally { Pop-Location }
