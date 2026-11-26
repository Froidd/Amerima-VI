# RTX 4060 work: decisions and what needs the owner

Machine: Windows 11, RTX 4060 8 GB (driver 621.24), i5-12400F (6 cores, 12
threads), 32 GB DDR4-2400, one 1 TB NVMe (Kingston NV2), 1080p 240 Hz monitor.
Branch `nvidia-lowmem`, started 2026-11-26 from `f4b48ad`.

## The owner's answers (2026-11-26)

| Question | Answer |
|---|---|
| Game folder | `C:\Users\Froidd\Downloads\GTAVI` (`game_scarlett_master.exe`, `shaders.rpf`) |
| Disk space | `C:` had 64 GB free; old build folders, run folders and old shader caches deleted with the owner's leave |
| Prebuilt release / cache-pareto | none; build from source |
| Starting point | free choice: from zero or a mixture with the earlier hybrid (`froidd-main-ui`) |
| Saves | `Downloads\Manual Save.zip`: Jason's house, free roam (not the prologue). Only copies are used |
| Lock screen | none; sleep and display-off are "never" (checked with `powercfg`) |
| Background-shell reaper | `CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP=1` set in the user's Claude Code settings |
| Discord streaming during runs | no |
| NVIDIA shader cache size | unknown to the owner (see "Needs the owner") |
| Install PIX / Nsight, edit launchers and docs | yes |
| Push to `froidd-best` | **not authorized yet**: the owner will decide after testing. Nothing is pushed |
| Quality-lowering options on by default | no; named options only. Runs at **1080p** |
| Agents | none |
| Report language | English |

## Defaults chosen where nothing was answered

- **Ray tracing profiles**: two, rays on (`VICTORY_BVH_BUILDER=1`) as the main
  one and rays off for speed (the prompt's default).
- **Scenes**: the boat mission and the street chase need a save there; none was
  given. Measured scenes are the ones reachable from the two data folders: the
  prologue (fresh profile) and Jason's house in free roam (the owner's save),
  plus walking outside from it with scripted keys. The two others are listed
  as not measured.
- **1080p**: the console is told of a 1920x1080 display
  (`VICTORY_DISPLAY_MODE=1920x1080`), as a console on a 1080p set; the
  owner asked for 1080p and the monitor is 1080p. Not a hidden quality cut: it
  is the owner's resolution.

## Decisions made while working

- **Black textures (asked for by the owner twice).** The house, deck and
  railings of the owner's save were black in the G-buffer's albedo: their
  textures waited for room on the card (6.2 GB of them in slots against about
  2 GB of room). Letting them go past the budget (`VICTORY_TEXTURE_SPILL=1`)
  textured them but cut the frame rate to a third. Leaving out the largest
  levels does it without that: `VICTORY_TEXTURE_DROP_MIPS=3` with
  `VICTORY_TEXTURE_DROP_MIPS_FLOOR=1024` (no level over 1,024 texels; 1.35 GB
  less on the card) textured them (run d5). That is a quality cut: textures
  are blurrier up close. It stays a named option (off in the code); **the
  4060 profiles turn it on**, because without it the same surfaces are black,
  which the acceptance rules rank worse. `-FullTextures` in `scripts\play.ps1`
  turns it off.
- **Saturated colours (owner's report).** Not the presentation: the title
  presents two R8G8B8A8_UNORM planes in color space 0 (sRGB, SDR; HDR is off),
  and the compositor converts nothing twice. What remains is the title's own
  frame: with rays off everything the sun does not hit lacks its bounce light
  (high contrast, trees orange-brown), and on Series S the title upscales with
  FSR 4, whose 8-bit network runs translated (the sky is banded).

## Needs the owner

- **RAM speed (BIOS).** Two unmatched modules run at 2,400 MT/s: a Kingston
  FURY KF3200C16D4/16GX (3,200 with XMP) and a Kingston 99U5734-036.A00G
  (2,666). The submitting thread spends 30-40 ms a frame copying title memory
  (about 117 MB a frame): 2,666 (both modules' rating) is about 11 % more
  bandwidth, 3,200 with XMP about 33 % if the 2,666 module holds it (test with
  a memory test before playing). Not changed here: a firmware setting.

- The page file is system-managed (32 GB allocated), not a fixed 48-64 GB.
  Changing it is a system setting left to the owner.
- NVIDIA Control Panel > Manage 3D settings > Shader Cache Size: set it to
  "Unlimited" (not checked; it cannot be read without touching settings).
- Push authorization (see above).
