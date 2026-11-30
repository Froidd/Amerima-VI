# Lists the DLLs of a folder and the functions each exports (read from the
# PE export table; nothing is loaded or run). For the DLSS work: finding the
# title's FidelityFX upscaler DLL and its entry points.
#
#   powershell -ExecutionPolicy Bypass -File tools\dll-exports.ps1 C:\path\to\game > dlls.txt
param([Parameter(Mandatory = $true)][string]$Dir)

function Read-Exports([string]$Path) {
    $b = [IO.File]::ReadAllBytes($Path)
    if ($b.Length -lt 0x40 -or $b[0] -ne 0x4d -or $b[1] -ne 0x5a) { return @('(not a PE file)') }
    $pe = [BitConverter]::ToInt32($b, 0x3c)
    $nsec = [BitConverter]::ToUInt16($b, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($b, $pe + 20)
    $opt = $pe + 24
    $magic = [BitConverter]::ToUInt16($b, $opt)
    $dd = if ($magic -eq 0x20b) { $opt + 112 } else { $opt + 96 }
    $sec = $opt + $optSize
    $toOffset = {
        param([uint32]$rva)
        for ($i = 0; $i -lt $nsec; $i++) {
            $s = $sec + 40 * $i
            $vsize = [BitConverter]::ToUInt32($b, $s + 8)
            $va = [BitConverter]::ToUInt32($b, $s + 12)
            $rawSize = [BitConverter]::ToUInt32($b, $s + 16)
            $raw = [BitConverter]::ToUInt32($b, $s + 20)
            $size = [Math]::Max($vsize, $rawSize)
            if ($rva -ge $va -and $rva -lt $va + $size) { return [int]($rva - $va + $raw) }
        }
        return -1
    }
    $expRva = [BitConverter]::ToUInt32($b, $dd)
    if ($expRva -eq 0) { return @('(no exports)') }
    $e = & $toOffset $expRva
    if ($e -lt 0) { return @('(export table not found)') }
    $count = [BitConverter]::ToUInt32($b, $e + 24)
    $names = & $toOffset ([BitConverter]::ToUInt32($b, $e + 32))
    $out = @()
    for ($i = 0; $i -lt $count; $i++) {
        $o = & $toOffset ([BitConverter]::ToUInt32($b, $names + 4 * $i))
        if ($o -lt 0) { continue }
        $end = $o
        while ($end -lt $b.Length -and $b[$end] -ne 0) { $end++ }
        $out += [Text.Encoding]::ASCII.GetString($b, $o, $end - $o)
    }
    return $out
}

Get-ChildItem -Path $Dir -Recurse -Filter *.dll | Sort-Object FullName | ForEach-Object {
    "== $($_.FullName.Substring($Dir.TrimEnd('\').Length + 1))  ($([Math]::Round($_.Length / 1KB)) KB)"
    try { Read-Exports $_.FullName | ForEach-Object { "    $_" } } catch { "    (error: $_)" }
}
