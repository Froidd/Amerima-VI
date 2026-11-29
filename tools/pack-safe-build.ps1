# Packs the newest safe build (the safe-build branch) of AMERIMA-VI into a zip to send to someone.
#
#   powershell -ExecutionPolicy Bypass -File tools\pack-safe-build.ps1
#   powershell -ExecutionPolicy Bypass -File tools\pack-safe-build.ps1 -Branch nvidia-lowmem
#
# -Branch: which branch of origin to pack (safe-build unless given). Another
# branch than safe-build is built in ..\Amerima-VI-pack and zipped as
# AMERIMA-VI-<branch>.zip, so the safe folder and zip are left as they are.
#
# Builds the `safe-build` branch in a folder of its own beside this checkout
# (..\Amerima-VI-safe, a git worktree; this checkout is not touched), then
# puts into AMERIMA-VI-safe-build.zip, at the top of this checkout:
#   target\release\victory.exe, Play-VIctory.cmd, Launch-AMERIMA.cmd/.ps1,
#   README-AMERIMA.md, tools\get-streamline.ps1, LICENSE, SOURCE.txt
# The folder layout is the one Play-VIctory.cmd expects. No game files and
# no NVIDIA files go in: the receiver gets Streamline with "Get DLSS files".

param([string]$Branch = 'safe-build')

$ErrorActionPreference = 'Stop'
$Here = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Tag = "origin/$Branch"
$Safe = $Branch -eq 'safe-build'
$Tree = Join-Path (Split-Path -Parent $Here) $(if ($Safe) { 'Amerima-VI-safe' } else { 'Amerima-VI-pack' })
$Stage = Join-Path $env:TEMP "AMERIMA-VI-$Branch"
$Zip = Join-Path $Here "AMERIMA-VI-$Branch.zip"

Push-Location $Here
try {
    git fetch origin
    if (-not (Test-Path $Tree)) {
        Write-Host "Making $Tree at $Tag ..." -ForegroundColor Cyan
        git worktree add --detach $Tree $Tag
    } else {
        Push-Location $Tree
        git checkout --detach $Tag
        Pop-Location
    }
    $commit = (git rev-parse --short "$Tag^{commit}").Trim()
} finally {
    Pop-Location
}

Write-Host "Building $Tag ($commit) in $Tree ... (the first build takes a while)" -ForegroundColor Cyan
Push-Location $Tree
try {
    cargo build --release --locked -p victory
    if ($LASTEXITCODE -ne 0) { throw "the build failed (exit code $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$exe = Join-Path $Tree 'target\release\victory.exe'
if (-not (Test-Path $exe)) { throw "no $exe after the build" }

Write-Host 'Packing ...' -ForegroundColor Cyan
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Path (Join-Path $Stage 'target\release') | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Stage 'tools') | Out-Null
Copy-Item $exe (Join-Path $Stage 'target\release\victory.exe')
# The emulator's own files from the tag; the launcher and its guide from
# this checkout (they only set switches and start Play-VIctory.cmd).
Copy-Item (Join-Path $Tree 'Play-VIctory.cmd') $Stage
Copy-Item (Join-Path $Tree 'LICENSE') $Stage
Copy-Item (Join-Path $Tree 'tools\get-streamline.ps1') (Join-Path $Stage 'tools')
foreach ($f in 'Launch-AMERIMA.cmd', 'Launch-AMERIMA.ps1', 'README-AMERIMA.md') {
    Copy-Item (Join-Path $Here $f) $Stage
}
# SDL3 for the launcher's Controllers setting: its download script, and SDL3.dll
# with its licence (zlib) when this checkout has them.
if (Test-Path (Join-Path $Here 'tools\get-sdl3.ps1')) {
    Copy-Item (Join-Path $Here 'tools\get-sdl3.ps1') (Join-Path $Stage 'tools')
}
if (Test-Path (Join-Path $Here 'sdl3\SDL3.dll')) {
    Copy-Item -Recurse (Join-Path $Here 'sdl3') (Join-Path $Stage 'sdl3')
}
@"
AMERIMA-VI $Branch ($commit)

Source code (GPL-3.0): https://github.com/froidd/Amerima-VI/tree/$commit

To play: double click Launch-AMERIMA.cmd, press "Get DLSS files" once,
pick the game folder (the one with game_scarlett_master.exe), press PLAY.
The Build button is for a git checkout with Rust; this package needs neither.
See README-AMERIMA.md.
"@ | Set-Content -Encoding ASCII (Join-Path $Stage 'SOURCE.txt')

if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $Zip
Remove-Item -Recurse -Force $Stage
$mb = [math]::Round((Get-Item $Zip).Length / 1MB, 1)
Write-Host "Done: $Zip ($mb MB)" -ForegroundColor Green
