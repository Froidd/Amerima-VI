# The water's light on NVIDIA (water-shaders)

The water's two tiled light programs (`water_shading:CS_TransmissionVolumetrics_Tiled`
5dc3b25986622949 and `_Tiled_LocalLights` 6f225b641c5b0708) are wave64 programs our
translator has no 32-lane form for, so on NVIDIA their draws are dropped (the log says
"no wave32 lowering for this wave64 program") and the water has none of that light.

fxceless/victory-fork's paired wave64 form (#1397, and #1419 for these two) runs one
console wave as one host wave. Here, as in Ace's private build: that fork translates
just these two programs once, and our build uses its translation for these two hashes
only while the bindings are exactly what our translator gives them (otherwise the log
says why it refused, and nothing changes).

## Once, on your PC

```powershell
cd C:\Users\Froidd\Documents\GitHub
git clone https://github.com/ByFxbian/victory-fork fxceless-water
cd fxceless-water
git checkout 8d1162e31491ca8c462356e921b31f39ee99d58d
git apply ..\Amerima-VI\tools\fxceless-water-export.patch
cargo build --release --locked -p victory

# This PC's facts, as AMERIMA-VI's log says them ("host wave lanes min=32 max=32",
# "host view heaps hold 1000000 views"), and #1419's switches for the two programs.
$env:VICTORY_HOST_WAVE = '32'
$env:VICTORY_VIEW_LIMIT = '1000000'
$env:VICTORY_WAVE_PAIRS = '0'
$env:VICTORY_WAVE_PAIRS_ONLY = '5dc3b25986622949,6f225b641c5b0708'
$env:VICTORY_WAVE_PAIRS_FP32 = 'non-ieee-rne-ftz'
$env:VICTORY_GROUP_SYNC = '2'
$env:VICTORY_SHADER_OPT = '127'
$env:VICTORY_SHADER_EXPORT = 'C:\Users\Froidd\Documents\GitHub\Amerima-VI\water-shaders'
'5dc3b25986622949 6f225b641c5b0708' | Set-Content water.txt
.\target\release\victory.exe translate --warm water.txt C:\Users\Froidd\Downloads\GTAVI
```

It should print two `exported ... .vsh` lines, and `Amerima-VI\water-shaders` then holds
`5dc3b25986622949.vsh` and `6f225b641c5b0708.vsh`.

## Then

Play as usual. `Play-VIctory.cmd` uses the folder by itself (`VICTORY_SHADER_IMPORT`).
The log says, for each of the two, either `imported shader used` or why it was refused.

These files are made from the game's own shaders: keep them on your PC, do not share
them or commit them (`water-shaders/` is in `.gitignore`).
