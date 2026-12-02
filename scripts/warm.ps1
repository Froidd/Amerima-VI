# Fills the caches a first start would otherwise fill behind a black screen, with
# progress (docs/README-7900xtx.md, "Before the first run"). Both steps can be stopped and go on later.
#   scripts\warm.ps1 [-GameDir <dump folder>] [-Build release|diag] [-Jobs 4]
# 1. `victory shaders`: every shader of the dump translated into the cache (25,756 in
#    6.3 min on an i5-12400F with 4 workers).
# 2. `victory warm --used`: the host pipelines earlier runs drew with, made so that the
#    driver's own cache has them (1,776 in 4 min on an RTX 4060). Needs a run with
#    VICTORY_PIPELINE_BOOK=1 before (the book stays in the cache folder).
# Run it again after: a change to crates/victory-shader or to a switch the translator
# reads (the translation hash changes: step 1), and a GPU driver update (step 2).
param(
    [string]$GameDir = $env:VICTORY_GAME_DIR,
    [ValidateSet('release', 'diag')][string]$Build = 'release',
    [int]$Jobs = 4
)
$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path $victory)) { Write-Host "No $victory. Build it first (docs/README-7900xtx.md)."; return }
if (-not $GameDir -or -not (Test-Path (Join-Path $GameDir 'game_scarlett_master.exe'))) {
    Write-Host 'Give -GameDir or set VICTORY_GAME_DIR to the folder with game_scarlett_master.exe.'; return
}
if (-not $env:VICTORY_CACHE_DIR) { $env:VICTORY_CACHE_DIR = Join-Path $env:LOCALAPPDATA 'VIctory\cache-4060' }
Write-Host "Cache: $env:VICTORY_CACHE_DIR"
foreach ($step in @(
        @{ Name = 'shaders (translation)'; Args = @('shaders', $GameDir, '--jobs', $Jobs) },
        @{ Name = 'pipelines (driver cache)'; Args = @('warm', '--used', '--jobs', $Jobs) })) {
    Write-Host "== $($step.Name)"
    $started = Get-Date
    # Below the desktop's priority: the PC stays usable meanwhile.
    $process = Start-Process -FilePath $victory -ArgumentList $step.Args -NoNewWindow -PassThru
    try { $process.PriorityClass = 'BelowNormal' } catch {}
    $process.WaitForExit()
    Write-Host ("== $($step.Name): {0:N0} s, exit {1}" -f ((Get-Date) - $started).TotalSeconds, $process.ExitCode)
}
