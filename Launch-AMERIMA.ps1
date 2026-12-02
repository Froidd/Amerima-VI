# AMERIMA-VI launcher: a settings window over Play-VIctory.cmd.
#
# Saves its settings in %APPDATA%\AMERIMA-VI\launcher.json, sets the
# emulator's switches from them and starts Play-VIctory.cmd with the chosen
# profile. Run it through Launch-AMERIMA.cmd (double click).
#
# Windows PowerShell 5.1 or later.

Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$SettingsDir = Join-Path $env:APPDATA 'AMERIMA-VI'
$SettingsFile = Join-Path $SettingsDir 'launcher.json'
$Exe = Join-Path $Root 'target\release\victory.exe'
$Batch = Join-Path $Root 'Play-VIctory.cmd'
$Streamline = Join-Path $Root 'nvidia-sdk\streamline\bin\x64\sl.interposer.dll'

# --- The GPU ---------------------------------------------------------------

# The first NVIDIA card's name, and its RTX series (20, 30, 40, 50; 0 when
# it is no RTX card).
function Get-Gpu {
    $name = ''
    try {
        $cards = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'NVIDIA' })
        if ($cards.Count -gt 0) { $name = [string]$cards[0].Name }
    } catch { }
    $series = 0
    if ($name -match 'RTX\s*(?:PRO\s*)?([2-9])0[0-9]{2}') { $series = [int]$Matches[1] * 10 }
    return @{ Name = $name; Series = $series }
}
$Gpu = Get-Gpu

# --- Settings --------------------------------------------------------------

$Defaults = [ordered]@{
    GameDir    = ''
    Profile    = 'rtx4060-fast'
    Console    = 'series-s'
    Upscaler   = 'performance'
    Preset     = 'default'
    FrameGen   = 0
    Streaming  = 'balanced'
    Detail     = '100'
    Cull       = 'stock'
    Vehicles   = 'stock'
    Textures   = '1024'
    TextureRam = '4096'
    Reflections = 'screen'
    Pacing     = 'quick'
    WriteLog   = $true
    Extra      = ''
}

function Load-Settings {
    $s = [ordered]@{}
    foreach ($k in $Defaults.Keys) { $s[$k] = $Defaults[$k] }
    if (Test-Path $SettingsFile) {
        try {
            $saved = Get-Content -Raw $SettingsFile | ConvertFrom-Json
            foreach ($k in $Defaults.Keys) {
                if ($saved.PSObject.Properties.Name -contains $k) { $s[$k] = $saved.$k }
            }
        } catch { }
    }
    if (-not $s.GameDir -and $env:VICTORY_GAME_DIR) { $s.GameDir = $env:VICTORY_GAME_DIR }
    return $s
}

function Save-Settings($s) {
    if (-not (Test-Path $SettingsDir)) { New-Item -ItemType Directory -Path $SettingsDir | Out-Null }
    ($s | ConvertTo-Json) | Set-Content -Encoding UTF8 $SettingsFile
}

$Settings = Load-Settings

# --- The window ------------------------------------------------------------

$form = New-Object System.Windows.Forms.Form
$form.Text = 'AMERIMA-VI Launcher'
$form.StartPosition = 'CenterScreen'
$form.FormBorderStyle = 'FixedDialog'
$form.MaximizeBox = $false
$form.ClientSize = New-Object System.Drawing.Size(560, 590)
$form.Font = New-Object System.Drawing.Font('Segoe UI', 9)

$y = 12
function Add-Label($text, $top, $bold, $to = $form) {
    $l = New-Object System.Windows.Forms.Label
    $l.Text = $text
    $l.Location = New-Object System.Drawing.Point(14, $top)
    $l.AutoSize = $true
    if ($bold) { $l.Font = New-Object System.Drawing.Font('Segoe UI', 9, [System.Drawing.FontStyle]::Bold) }
    $to.Controls.Add($l)
    return $l
}
function Add-Combo($top, $items, $width, $to = $form) {
    $c = New-Object System.Windows.Forms.ComboBox
    $c.DropDownStyle = 'DropDownList'
    $c.Location = New-Object System.Drawing.Point(180, ($top - 3))
    $c.Width = $width
    foreach ($i in $items) { [void]$c.Items.Add($i[1]) }
    $to.Controls.Add($c)
    return $c
}
function Select-Value($combo, $items, $value) {
    for ($i = 0; $i -lt $items.Count; $i++) {
        if ([string]$items[$i][0] -eq [string]$value) { $combo.SelectedIndex = $i; return }
    }
    $combo.SelectedIndex = 0
}

# GPU
$gpuText = if ($Gpu.Name) { $Gpu.Name } else { 'No NVIDIA card found' }
$seriesText = if ($Gpu.Series -ge 20) { "RTX $($Gpu.Series) series" } else { 'not an RTX card: DLSS and frame generation are off' }
[void](Add-Label "GPU: $gpuText ($seriesText)" $y $true)
$y += 30

# Game folder
[void](Add-Label 'Game folder' $y $false)
$gameBox = New-Object System.Windows.Forms.TextBox
$gameBox.Location = New-Object System.Drawing.Point(180, ($y - 3))
$gameBox.Width = 280
$gameBox.Text = [string]$Settings.GameDir
$form.Controls.Add($gameBox)
$browse = New-Object System.Windows.Forms.Button
$browse.Text = 'Browse...'
$browse.Location = New-Object System.Drawing.Point(468, ($y - 4))
$browse.Width = 78
$browse.Add_Click({
    $d = New-Object System.Windows.Forms.FolderBrowserDialog
    $d.Description = 'The folder that holds game_scarlett_master.exe'
    if ($gameBox.Text -and (Test-Path $gameBox.Text)) { $d.SelectedPath = $gameBox.Text }
    if ($d.ShowDialog() -eq 'OK') { $gameBox.Text = $d.SelectedPath }
})
$form.Controls.Add($browse)
$y += 34

# Profile
$Profiles = @(
    @('rtx4060-fast', 'Fast (8 GB cards, no ray-traced light)'),
    @('rtx4060', 'Full (8 GB cards, ray-traced light, slower)')
)
[void](Add-Label 'Profile' $y $false)
$profileBox = Add-Combo $y $Profiles 366
Select-Value $profileBox $Profiles $Settings.Profile
$y += 34

# Console: the game picks its graphics settings by the Xbox it is told it runs on.
$Consoles = @(
    @('series-s', 'Series S (faster, recommended)'),
    @('series-x', 'Series X (better shadows and detail, much slower, no DLSS)')
)
[void](Add-Label 'Console' $y $false)
$consoleBox = Add-Combo $y $Consoles 366
Select-Value $consoleBox $Consoles $Settings.Console
$y += 34

# Upscaler
$Upscalers = @(
    @('off', "The game's own upscaling (no DLSS)"),
    @('dlaa', 'DLSS: DLAA (native, best picture, slowest)'),
    @('quality', 'DLSS: Quality'),
    @('balanced', 'DLSS: Balanced'),
    @('performance', 'DLSS: Performance (recommended)'),
    @('ultraperformance', 'DLSS: Ultra Performance (blurry, may smear characters)')
)
[void](Add-Label 'Upscaling' $y $false)
$upBox = Add-Combo $y $Upscalers 366
Select-Value $upBox $Upscalers $Settings.Upscaler
$y += 34

# Preset
$Presets = @(
    @('default', 'Default (the driver picks)'),
    @('j', 'J'), @('k', 'K'), @('l', 'L (made for Ultra Performance)'), @('m', 'M (made for Performance)')
)
[void](Add-Label 'DLSS model (preset)' $y $false)
$presetBox = Add-Combo $y $Presets 366
Select-Value $presetBox $Presets $Settings.Preset
$y += 34

# Frame generation: 2x on RTX 40 and 50, 3x and 4x on RTX 50 only.
$FrameGens = @(, @(0, 'Off'))
if ($Gpu.Series -ge 40) { $FrameGens += , @(2, '2x (one generated frame per real one)') }
if ($Gpu.Series -ge 50) {
    $FrameGens += , @(3, '3x (RTX 50 Multi Frame Generation)')
    $FrameGens += , @(4, '4x (RTX 50 Multi Frame Generation)')
}
[void](Add-Label 'Frame generation' $y $false)
$fgBox = Add-Combo $y $FrameGens 366
Select-Value $fgBox $FrameGens $Settings.FrameGen
$fgNote = if ($Gpu.Series -ge 40) { 'Needs DLSS on, and Hardware-accelerated GPU scheduling on in Windows.' } else { 'Frame generation needs an RTX 40 or 50 card.' }
$y += 26
$fgLabel = Add-Label $fgNote $y $false
$fgLabel.ForeColor = [System.Drawing.Color]::DimGray
$y += 30

# Texture streaming: how much of a frame the texture pass may take.
$Streamings = @(
    @('smooth', 'Smooth (fewest stutters, textures load slowest)'),
    @('balanced', 'Balanced (recommended)'),
    @('fast', 'Fast loading (textures sooner, more stutters)')
)
[void](Add-Label 'Texture streaming' $y $false)
$streamBox = Add-Combo $y $Streamings 366
Select-Value $streamBox $Streamings $Settings.Streaming
$y += 34

# Graphics options: the game's own graphics settings (its settings code in game_scarlett_master.exe 1.0.2.1,
# CSettingsManager::ApplySettings, after ToLIManl/VIctory-Hydra's engine.rs), patched as <rva>:<bytes
# there>:<bytes written>, each compared before anything is written (VICTORY_TITLE_PATCH).
# - Draw distance: lodScale (+0xd4 -> +0xa15e200), which scales every object's own LOD distances and the
#   world's view distance (1000 m at 100 %, 287 m at 25 %). The tunables loader (+0x5bfd96a) sets it back to 1
#   when the world loads, after the settings are applied: its call goes through 18 bytes of padding between
#   two functions (+0x55e6b20) that call the same initializer and write lodScale again. Measured standing in
#   the owner's save, one run switching every minute: 25 % with the two below against stock (abl1) draws
#   -28 %, 13.7 -> 14.0 fps; 10 % against stock (fix1) draws 6,200 -> 3,700, 11.6 -> 13.9 fps, but a bush
#   takes its detailed model only once Jason walks into it. Any whole percent from 5 to 200 (150 and 200 ran
#   live in draw2 without trouble); the far city's lowest-detail models stay drawn at any value.
# - Small objects: smallCullThreshold 1 -> 4.5; far vehicles: vehicleLodBias 0 -> 1.5 (8 and 2 added
#   nothing, lowest1). Tree quality (+0x178) changed neither the near trees' look nor the draws (trees1).
# - Texture size: the largest side a texture keeps on the card (VICTORY_TEXTURE_DROP_MIPS_FLOOR;
#   Play-VIctory.cmd drops up to 4 larger levels, 1024 by default so 8 GB cards have room).
# - Reflections: screen-space alone leaves out the miss program's sky (VICTORY_RAYMISS_KEEP=1 keeps it).
# - Frame pacing: smoother sends the next frame while the card runs this one (VICTORY_SUBMIT_FRAMES=2): walking
#   through the world, the slowest frames (p90) were faster in 26 of 29 phase pairs (120 -> 98-108 ms), the median
#   2-5 ms slower, and input answers a frame later (same-run A/B, run sf1, 2026-12-02).
$DrawMin, $DrawMax = 5, 200
# The saved draw distance as a whole percent in range, or 100 (the game's own).
function Draw-Percent($v) {
    $n = 0
    if ([int]::TryParse([string]$v, [ref]$n) -and $n -ge $DrawMin -and $n -le $DrawMax) { return $n }
    return 100
}
$Culls = @(
    @('stock', "The game's"),
    @('sooner', 'Culled sooner (fewer draws in busy places)')
)
$VehicleDetails = @(
    @('stock', "The game's"),
    @('simpler', 'Simpler models sooner')
)
$TextureSizes = @(
    @('1024', '1024 (fits 8 GB cards; blurrier up close)'),
    @('2048', '2048 (sharper close-ups; more video memory and RAM)')
)
# Texture RAM: the most textures kept in the PC's memory once the card has no room (VICTORY_TEXTURE_RAM_MB;
# VICTORY_TEXTURE_RAM=1, Play-VIctory.cmd). It sat full at 4096 MB in the owner's save (run sf2).
$TextureRams = @(
    @('4096', '4 GB (default)'),
    @('2048', '2 GB (2 GB less RAM; textures sharpen slower once the card is full)'),
    @('1024', '1 GB (3 GB less RAM; more blurry or late textures)')
)
$ReflectionKinds = @(
    @('screen', 'Screen-space only (clean floors and glass)'),
    @('game', "The game's (sky where rays find nothing: white grain)")
)
$FramePacings = @(
    @('quick', 'Quick (less input lag)'),
    @('smooth', 'Smoother (fewer slow frames; input a frame later)')
)
$Graphics = [ordered]@{}
foreach ($k in 'Detail', 'Cull', 'Vehicles', 'Textures', 'TextureRam', 'Reflections', 'Pacing') { $Graphics[$k] = [string]$Settings[$k] }
function Graphics-Summary {
    $rf = if ($Graphics.Reflections -eq 'game') { ", game's reflections" } else { '' }
    $pc = if ($Graphics.Pacing -eq 'smooth') { ', smoother pacing' } else { '' }
    "Draw distance $(Draw-Percent $Graphics.Detail)%, textures $($Graphics.Textures)$rf$pc"
}
function Show-Options {
    $d = New-Object System.Windows.Forms.Form
    $d.Text = 'Graphics options'
    $d.StartPosition = 'CenterParent'
    $d.FormBorderStyle = 'FixedDialog'
    $d.MaximizeBox = $false
    $d.MinimizeBox = $false
    $d.ClientSize = New-Object System.Drawing.Size(520, 290)
    $d.Font = $form.Font
    [void](Add-Label 'Draw distance (%)' 16 $false $d)
    $draw = New-Object System.Windows.Forms.NumericUpDown
    $draw.Location = New-Object System.Drawing.Point(180, 13)
    $draw.Width = 64
    $draw.Minimum = $DrawMin
    $draw.Maximum = $DrawMax
    $draw.Increment = 5
    $draw.Value = Draw-Percent $Graphics.Detail
    $d.Controls.Add($draw)
    $hint = New-Object System.Windows.Forms.Label
    $hint.Text = "100 = the game's; lower = more FPS"
    $hint.Location = New-Object System.Drawing.Point(252, 16)
    $hint.AutoSize = $true
    $hint.ForeColor = [System.Drawing.Color]::DimGray
    $d.Controls.Add($hint)
    $rows = @(
        @('Small objects', $Culls, 'Cull'),
        @('Far vehicles', $VehicleDetails, 'Vehicles'),
        @('Texture size', $TextureSizes, 'Textures'),
        @('Texture RAM', $TextureRams, 'TextureRam'),
        @('Reflections', $ReflectionKinds, 'Reflections'),
        @('Frame pacing', $FramePacings, 'Pacing')
    )
    $top = 50
    $boxes = @()
    foreach ($r in $rows) {
        [void](Add-Label $r[0] $top $false $d)
        $c = Add-Combo $top $r[1] 326 $d
        Select-Value $c $r[1] $Graphics[$r[2]]
        $boxes += $c
        $top += 34
    }
    $ok = New-Object System.Windows.Forms.Button
    $ok.Text = 'OK'
    $ok.DialogResult = 'OK'
    $ok.Location = New-Object System.Drawing.Point(338, ($top + 4))
    $ok.Width = 80
    $cancel = New-Object System.Windows.Forms.Button
    $cancel.Text = 'Cancel'
    $cancel.DialogResult = 'Cancel'
    $cancel.Location = New-Object System.Drawing.Point(426, ($top + 4))
    $cancel.Width = 80
    $d.Controls.Add($ok)
    $d.Controls.Add($cancel)
    $d.AcceptButton = $ok
    $d.CancelButton = $cancel
    if ($d.ShowDialog($form) -eq 'OK') {
        $Graphics.Detail = [string][int]$draw.Value
        for ($i = 0; $i -lt $rows.Count; $i++) { $Graphics[$rows[$i][2]] = [string]$rows[$i][1][$boxes[$i].SelectedIndex][0] }
        $graphicsLabel.Text = Graphics-Summary
    }
}
[void](Add-Label 'Graphics' $y $false)
$graphicsLabel = New-Object System.Windows.Forms.Label
$graphicsLabel.Location = New-Object System.Drawing.Point(180, $y)
$graphicsLabel.AutoSize = $true
$graphicsLabel.ForeColor = [System.Drawing.Color]::DimGray
$graphicsLabel.Text = Graphics-Summary
$form.Controls.Add($graphicsLabel)
$optionsButton = New-Object System.Windows.Forms.Button
$optionsButton.Text = 'Options...'
$optionsButton.Location = New-Object System.Drawing.Point(468, ($y - 4))
$optionsButton.Width = 78
$optionsButton.Add_Click({ Show-Options })
$form.Controls.Add($optionsButton)
$y += 34

# Log
$logBox = New-Object System.Windows.Forms.CheckBox
$logBox.Text = 'Write a log (logs\game-<date>.log), for reporting problems'
$logBox.Location = New-Object System.Drawing.Point(14, $y)
$logBox.AutoSize = $true
$logBox.Checked = [bool]$Settings.WriteLog
$form.Controls.Add($logBox)
$y += 30

# Extra switches
[void](Add-Label 'Extra switches (NAME=value, one a line)' $y $false)
$y += 20
$extraBox = New-Object System.Windows.Forms.TextBox
$extraBox.Multiline = $true
$extraBox.ScrollBars = 'Vertical'
$extraBox.Location = New-Object System.Drawing.Point(14, $y)
$extraBox.Size = New-Object System.Drawing.Size(532, 70)
$extraBox.Text = ([string]$Settings.Extra) -replace "`r?`n", "`r`n"
$form.Controls.Add($extraBox)
$y += 82

# Status
$status = Add-Label '' $y $false
$status.ForeColor = [System.Drawing.Color]::DarkRed
$status.MaximumSize = New-Object System.Drawing.Size(532, 0)
$y += 36

# DLSS on or off follows the upscaler; the DLSS rows only matter with it.
function Update-Enabled {
    $nvidia = $Gpu.Series -ge 20
    # Series X takes its own upscaling path (DLSS takes the Series S one).
    $seriesX = $Consoles[$consoleBox.SelectedIndex][0] -eq 'series-x'
    $dlss = $nvidia -and -not $seriesX -and $upBox.SelectedIndex -gt 0
    $upBox.Enabled = $nvidia -and -not $seriesX
    $presetBox.Enabled = $dlss
    $fgBox.Enabled = $dlss -and $Gpu.Series -ge 40
    if (-not $fgBox.Enabled) { $fgBox.SelectedIndex = 0 }
    $msgs = @()
    if (-not (Test-Path $Exe)) { $msgs += 'victory.exe is not built yet: press Build first (needs Rust).' }
    if ($dlss -and -not (Test-Path $Streamline)) { $msgs += 'DLSS files are missing: press Get DLSS files.' }
    $status.Text = ($msgs -join "`n")
}
if ($Gpu.Series -lt 20) { $upBox.SelectedIndex = 0 }
$upBox.Add_SelectedIndexChanged({ Update-Enabled })
$consoleBox.Add_SelectedIndexChanged({ Update-Enabled })

function Current-Settings {
    $s = [ordered]@{}
    $s.GameDir = $gameBox.Text.Trim()
    $s.Profile = $Profiles[$profileBox.SelectedIndex][0]
    $s.Console = $Consoles[$consoleBox.SelectedIndex][0]
    $s.Upscaler = $Upscalers[$upBox.SelectedIndex][0]
    $s.Preset = $Presets[$presetBox.SelectedIndex][0]
    $s.FrameGen = [int]$FrameGens[$fgBox.SelectedIndex][0]
    $s.Streaming = $Streamings[$streamBox.SelectedIndex][0]
    foreach ($k in $Graphics.Keys) { $s[$k] = $Graphics[$k] }
    $s.WriteLog = $logBox.Checked
    $s.Extra = $extraBox.Text
    return $s
}

# The game's settings code patched for the graphics options (see Graphics options above); '' for the game's own.
function Title-Patch($s) {
    $f32 = { param($v) ([BitConverter]::GetBytes([single]$v) | ForEach-Object { $_.ToString('x2') }) -join '' }
    $parts = @()
    $detail = Draw-Percent $s.Detail
    $scaled = $detail -ne 100
    if ($scaled) {
        $scale = & $f32 ($detail / 100)
        $parts += "224360a:c5fa1086d4000000c5fa1105e6abf107:b8${scale}8905ebabf107c5f96ec090"
    }
    if ($s.Cull -eq 'sooner') { $parts += '2243651:c5fa10860c010000c5fa1105eb616004:c705f161600400009040909090909090' }
    if ($s.Vehicles -eq 'simpler') { $parts += '2243720:c5fa108684010000e813bcca03:c70526d1d9060000c03f909090' }
    if ($scaled) {
        $parts += '5bfd96a:e8d1761ffc:e8b1919eff'
        $parts += "55e6b20:cccccccccccccccccccccccccccccccccccc:51e81ae580fcc705d076b704${scale}59c3"
    }
    return ($parts -join ',')
}

# The switches for these settings, into this process's environment (the
# game's window inherits them).
function Set-Switches($s) {
    foreach ($n in 'VICTORY_FFX', 'VICTORY_DLSS', 'VICTORY_DLSS_MODE', 'VICTORY_DLSS_PRESET', 'VICTORY_FRAMEGEN', 'VICTORY_FRAMEGEN_X', 'VICTORY_TEXTURE_CATCHUP', 'VICTORY_TEXTURE_STAGE_MS', 'VICTORY_TEXTURE_STAGE_MB', 'VICTORY_TITLE_PATCH', 'VICTORY_TEXTURE_DROP_MIPS_FLOOR', 'VICTORY_RAYMISS_KEEP', 'VICTORY_TEXTURE_RAM_MB', 'VICTORY_SUBMIT_FRAMES') {
        Remove-Item "Env:$n" -ErrorAction SilentlyContinue
    }
    $env:VICTORY_GAME_DIR = $s.GameDir
    $env:VICTORY_CONSOLE = $s.Console
    $patch = Title-Patch $s
    if ($patch) { $env:VICTORY_TITLE_PATCH = $patch }
    if ($s.Textures -eq '2048') { $env:VICTORY_TEXTURE_DROP_MIPS_FLOOR = '2048' }
    if ($s.Reflections -eq 'game') { $env:VICTORY_RAYMISS_KEEP = '1' }
    if ($s.TextureRam -in '2048', '1024') { $env:VICTORY_TEXTURE_RAM_MB = $s.TextureRam }
    if ($s.Pacing -eq 'smooth') { $env:VICTORY_SUBMIT_FRAMES = '2' }
    # The texture pass's share of a frame (crate::draw::heap_textures: 192 MB and
    # 250 ms a frame on 8 GB cards, three times that while a backlog waits).
    switch ($s.Streaming) {
        'smooth' { $env:VICTORY_TEXTURE_CATCHUP = '0'; $env:VICTORY_TEXTURE_STAGE_MS = '30'; $env:VICTORY_TEXTURE_STAGE_MB = '64' }
        'balanced' { $env:VICTORY_TEXTURE_CATCHUP = '0'; $env:VICTORY_TEXTURE_STAGE_MS = '60'; $env:VICTORY_TEXTURE_STAGE_MB = '128' }
        default { }
    }
    if (-not $env:VICTORY_LOG) { $env:VICTORY_LOG = 'info' }
    if ($s.Upscaler -ne 'off' -and $Gpu.Series -ge 20 -and $s.Console -ne 'series-x') {
        $env:VICTORY_FFX = '1'
        $env:VICTORY_DLSS = '1'
        $env:VICTORY_DLSS_MODE = $s.Upscaler
        if ($s.Preset -ne 'default') { $env:VICTORY_DLSS_PRESET = $s.Preset }
        if ($s.FrameGen -ge 2 -and $Gpu.Series -ge 40) {
            $env:VICTORY_FRAMEGEN = '1'
            $env:VICTORY_FRAMEGEN_X = [string]$s.FrameGen
        }
    }
    foreach ($line in ($s.Extra -split "`r?`n")) {
        $line = $line.Trim()
        if ($line -match '^([A-Za-z_][A-Za-z0-9_]*)=(.*)$') {
            Set-Item -Path "Env:$($Matches[1])" -Value $Matches[2]
        }
    }
}

function Check-Game($s) {
    if (-not $s.GameDir -or -not (Test-Path (Join-Path $s.GameDir 'game_scarlett_master.exe'))) {
        [System.Windows.Forms.MessageBox]::Show('Pick the game folder: the one that holds game_scarlett_master.exe.', 'AMERIMA-VI') | Out-Null
        return $false
    }
    if (-not (Test-Path $Exe)) {
        [System.Windows.Forms.MessageBox]::Show('victory.exe is not built yet. Press Build first.', 'AMERIMA-VI') | Out-Null
        return $false
    }
    return $true
}

# A console window that runs `command` in the launcher's folder and stays
# open when it ends, for the build and the downloads.
function Start-Console($title, $command) {
    Start-Process -FilePath 'cmd.exe' -WorkingDirectory $Root -ArgumentList '/k', "title $title & $command"
}

# --- Buttons ---------------------------------------------------------------

$x = 14
function Add-Button($text, $width, $onClick) {
    $b = New-Object System.Windows.Forms.Button
    $b.Text = $text
    $b.Location = New-Object System.Drawing.Point($script:x, $script:y)
    $b.Size = New-Object System.Drawing.Size($width, 32)
    $b.Add_Click($onClick)
    $form.Controls.Add($b)
    $script:x += $width + 8
    return $b
}

[void](Add-Button 'Build' 80 {
    Start-Console 'AMERIMA-VI build' 'git pull & cargo build --release --locked -p victory & echo. & echo Close this window when it says Finished.'
})
[void](Add-Button 'Get DLSS files' 110 {
    Start-Console 'AMERIMA-VI DLSS files' 'powershell -NoProfile -ExecutionPolicy Bypass -File tools\get-streamline.ps1'
})
[void](Add-Button 'Prepare shaders' 116 {
    $s = Current-Settings
    Save-Settings $s
    if (-not (Check-Game $s)) { return }
    Set-Switches $s
    Start-Console 'AMERIMA-VI shaders' "`"$Batch`" $($s.Profile) shaders"
})
$play = Add-Button 'PLAY' 202 {
    $s = Current-Settings
    Save-Settings $s
    if (-not (Check-Game $s)) { return }
    Set-Switches $s
    $run = "`"$Batch`" $($s.Profile)"
    if ($s.WriteLog) {
        $logs = Join-Path $Root 'logs'
        if (-not (Test-Path $logs)) { New-Item -ItemType Directory -Path $logs | Out-Null }
        $log = Join-Path $logs ('game-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
        $run = "$run 2> `"$log`""
    }
    Start-Process -FilePath 'cmd.exe' -WorkingDirectory $Root -ArgumentList '/c', "`"$run`""
    $form.Close()
}
$play.Font = New-Object System.Drawing.Font('Segoe UI', 10, [System.Drawing.FontStyle]::Bold)
$form.AcceptButton = $play

# Saved whenever the window closes, PLAY or not.
$form.Add_FormClosing({ try { Save-Settings (Current-Settings) } catch { } })

Update-Enabled
[void]$form.ShowDialog()
