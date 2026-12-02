# AMERIMA-VI

A fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer
that runs an Xbox Series title natively on Windows from files the user supplies.
This one is tuned for **NVIDIA cards with little video memory**: made and
measured on an RTX 4060 8 GB with an i5-12400 and 32 GB of RAM.

**This repository contains no game files, code or assets.** You need your own
copy of the game (build 1.0.2.1). It is not affiliated with or endorsed by the
game's developer or publisher.

## Where it stands (2026-12-02)

Measured on the RTX 4060 PC: Windows 11, the Series S profile, DLSS Performance
and frame generation 2x, 1080p.

| | |
|---|---|
| Walking through the world | 11-12 FPS rendered (84-90 ms a frame); the graphics card is the limit |
| Standing at Jason's house | 11.6 FPS at the game's draw distance, 13.9 at 10 % |
| Memory | 20-27 GB for the game: 32 GB of RAM and a page file Windows manages |
| Other cards | Runs on an RTX 4070 Ti too |

Known problems:

- **The first start after an update or a new driver** draws parts of the world
  late or not at all while shaders are made: press **Prepare shaders** first.
- **A rare freeze** (once in about 11 hours): the game's own watchdog closes it
  after 30 seconds.
- **A device loss on an RTX 4070 Ti** about 20 minutes in, after the shader
  cache was saved during play: fixed in `ea4b9f9`, not yet confirmed there.
- Plants up close stay plain at low draw distances; the far city's skyline is
  drawn at any draw distance.

## How to play

**From a package** (no Rust): unzip it, double click **Launch-AMERIMA.cmd**,
press **Get DLSS files** once, pick the game folder, press **Prepare shaders**
once, then **PLAY**.

**From this repository**: install [Rust](https://rustup.rs), Git and the MSVC
C++ build tools, then

```powershell
git clone https://github.com/Froidd/Amerima-VI
cd Amerima-VI
.\Launch-AMERIMA.cmd
```

and press **Build** in the launcher (or run
`cargo build --release --locked -p victory`).

Every launcher setting and graphics option, controllers, cards and updating:
**[README-AMERIMA.md](README-AMERIMA.md)**.

## What is different here

- **NVIDIA profiles for 8 GB cards** (`rtx4060-fast`, `rtx4060`), with
  DLSS Super Resolution and frame generation through NVIDIA Streamline in place
  of the game's FidelityFX.
- **The game's hidden PC graphics settings** from the launcher: draw distance,
  small objects, far vehicles, texture size, texture RAM, frame pacing.
- **Screen-space reflections alone** by default: the sky's white grain on floors
  and glass is gone.
- **Shaders use the card's own min, max and median instructions** where they
  give the console's results to the bit (`VICTORY_HOST_FLOAT`).
- **The shader cache is never replaced under a running game**: a save waits
  beside it until the next start.
- PlayStation 4/5 controllers, **F11** for borderless fullscreen.

Every `VICTORY_...` switch is described in a comment where it is read. The
history of the RX 7900 XTX fork this tree also carries, and its documents:
[docs/README-7900xtx.md](docs/README-7900xtx.md).

## Credits

A tree of other people's work with more on top. The history is kept, and
commits taken from elsewhere name the commit and its author.

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**,
  **[DexNom/VIctory](https://github.com/DexNom/VIctory)**,
  **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**,
  **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**,
  **[myokex/victory-amd](https://github.com/myokex/victory-amd)**, Geckomacabre
  and cxy0072019-sketch: see [docs/README-7900xtx.md](docs/README-7900xtx.md).
- **[avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)**
  and Connor W., r4tedx and Dufftwt, whose commits are in the history.
- NVIDIA work ported from
  **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)**,
  **[XANDERSGONE/VIctory-NVIDIA](https://github.com/XANDERSGONE/VIctory-NVIDIA)**,
  **[Gonzamen/VIctory-NVIDIA-8GB](https://github.com/Gonzamen/VIctory-NVIDIA-8GB)**,
  **[FrancescoGelosoEterea/VIscosity](https://github.com/FrancescoGelosoEterea/VIscosity)**,
  **[Draesia/victory-drae](https://github.com/Draesia/victory-drae)** and
  **[alimuzhiru/momsbisburi](https://github.com/alimuzhiru/momsbisburi)**.
- This fork's changes were made with [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE); the one file that is not
covered is named in [docs/asset-policy.md](docs/asset-policy.md).
