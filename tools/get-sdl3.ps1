# Gets SDL3.dll (and its licence) into sdl3\ beside Play-VIctory.cmd, for
# VICTORY_GAMEPADS=sdl: every gamepad through SDL3 (PlayStation, Switch,
# Xbox, generic). The newest SDL 3 release of libsdl-org/SDL on GitHub, its
# 64-bit Windows build (SDL3-<version>-win32-x64.zip).
#
#   powershell -ExecutionPolicy Bypass -File tools\get-sdl3.ps1

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Dest = Join-Path $Root 'sdl3'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

Write-Host 'Looking for the newest SDL 3 release ...' -ForegroundColor Cyan
$releases = Invoke-RestMethod -Uri 'https://api.github.com/repos/libsdl-org/SDL/releases?per_page=30' -Headers @{ 'User-Agent' = 'AMERIMA-VI' }
$asset = $null
foreach ($r in $releases) {
    if ($r.prerelease -or $r.draft) { continue }
    $asset = $r.assets | Where-Object { $_.name -match '^SDL3-[0-9.]+-win32-x64\.zip$' } | Select-Object -First 1
    if ($asset) { break }
}
if (-not $asset) { throw 'no SDL3-<version>-win32-x64.zip in the newest releases of libsdl-org/SDL' }

$zip = Join-Path $env:TEMP $asset.name
Write-Host "Downloading $($asset.name) ..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -Headers @{ 'User-Agent' = 'AMERIMA-VI' }

$unpacked = Join-Path $env:TEMP 'AMERIMA-VI-sdl3'
if (Test-Path $unpacked) { Remove-Item -Recurse -Force $unpacked }
Expand-Archive -Path $zip -DestinationPath $unpacked
if (-not (Test-Path $Dest)) { New-Item -ItemType Directory -Path $Dest | Out-Null }
$dll = Get-ChildItem -Path $unpacked -Recurse -Filter 'SDL3.dll' | Select-Object -First 1
if (-not $dll) { throw "no SDL3.dll in $($asset.name)" }
Copy-Item $dll.FullName (Join-Path $Dest 'SDL3.dll') -Force
Get-ChildItem -Path $unpacked -Recurse -Include 'LICENSE*', 'README-SDL*' | ForEach-Object {
    Copy-Item $_.FullName (Join-Path $Dest $_.Name) -Force
}
Remove-Item -Recurse -Force $unpacked
Remove-Item -Force $zip
Write-Host "SDL3 ready: $(Join-Path $Dest 'SDL3.dll')" -ForegroundColor Green
