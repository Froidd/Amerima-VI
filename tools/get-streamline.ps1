# Downloads NVIDIA Streamline SDK 2.14.16 (DLSS Super Resolution through
# Streamline) from NVIDIA's own GitHub release and keeps only what the
# emulator loads: bin\x64 (sl.interposer.dll, sl.common.dll, sl.dlss.dll,
# nvngx_dlss.dll and the rest) and the licence, under nvidia-sdk\streamline
# in this repository (ignored by git: NVIDIA's files under NVIDIA's licence).
# Play-VIctory.cmd points VICTORY_STREAMLINE_DIR there when it finds it.
#
#   powershell -ExecutionPolicy Bypass -File tools\get-streamline.ps1
$ErrorActionPreference = 'Stop'
$url = 'https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip'
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root 'nvidia-sdk\streamline'
$zip = Join-Path $env:TEMP 'streamline-sdk-v2.14.16.zip'
if (-not (Test-Path $zip) -or (Get-Item $zip).Length -lt 200MB) {
    Write-Host "Downloading $url (about 270 MB)..."
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
try {
    $taken = 0
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName -replace '/', '\'
        $keep = ($name -match '(^|\\)bin\\x64\\[^\\]+$') -or ($name -match '(^|\\)(license|LICENSE)[^\\]*$')
        if (-not $keep -or $entry.Name -eq '') { continue }
        $rel = $name -replace '^.*?(bin\\x64\\)', 'bin\x64\'
        if ($rel -notmatch '^bin\\x64\\') { $rel = $entry.Name }
        $out = Join-Path $dest $rel
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $out) | Out-Null
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $out, $true)
        $taken++
    }
} finally {
    $archive.Dispose()
}
$bin = Join-Path $dest 'bin\x64'
$missing = @('sl.interposer.dll', 'sl.common.dll', 'sl.dlss.dll', 'nvngx_dlss.dll') | Where-Object { -not (Test-Path (Join-Path $bin $_)) }
Write-Host "$taken files in $dest"
if ($missing) {
    Write-Host "MISSING in ${bin}: $($missing -join ', ')" -ForegroundColor Red
    exit 1
}
$fg = @('sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlssg.dll') | Where-Object { -not (Test-Path (Join-Path $bin $_)) }
if ($fg) { Write-Host "Frame generation (VICTORY_FRAMEGEN=1) needs, missing: $($fg -join ', ')" -ForegroundColor Yellow } else { Write-Host "DLSS Frame Generation files present" -ForegroundColor Green }
Write-Host "Streamline ready: $bin" -ForegroundColor Green
