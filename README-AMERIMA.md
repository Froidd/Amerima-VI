# AMERIMA-VI

A fork of VIctory tuned for NVIDIA cards with little video memory (made on an
RTX 4060 8 GB with an i5-12400 and 32 GB of RAM). You need your own copy of
the game; none of it is in this repository.

## What you need

- Windows 11 (or 10), an NVIDIA RTX card (20, 30, 40 or 50 series).
- Rust (https://rustup.rs) and Git, to build the emulator.
- Your game dump: the folder with `game_scarlett_master.exe`.

## First time

1. Get the code: `git clone https://github.com/froidd/Amerima-VI` then
   `cd Amerima-VI` and `git checkout nvidia-lowmem`.
2. Double click **Launch-AMERIMA.cmd**.
3. Press **Build** and wait until the window says `Finished` (the first build
   takes a while).
4. Press **Get DLSS files** (NVIDIA Streamline, about 1 GB).
5. Pick the game folder with **Browse...**.
6. Optional, once: **Prepare shaders** translates all the game's shaders ahead
   of time, so the first minutes in the world stutter less.
7. Press **PLAY**.

The launcher remembers your settings (`%APPDATA%\AMERIMA-VI\launcher.json`).

## Settings

| Setting | What it does |
|---|---|
| Profile | **Fast**: no ray-traced light, more frames. **Full**: ray-traced light, slower. Both are tuned for 8 GB cards. |
| Console | Which Xbox the game is told it runs on: it picks its graphics settings from that. **Series S**: the cheapest settings, the fastest (recommended). **Series X**: finer shadows and more detail, much slower; the game then upscales by itself, so DLSS and frame generation are off. |
| Upscaling | DLSS draws the picture smaller and NVIDIA's model brings it up to 1080p. **Performance** is the recommended one. **Ultra Performance** is faster but blurry and can smear characters. |
| DLSS model | The DLSS preset. Default lets the driver choose. |
| Frame generation | Shows generated frames between the real ones: smoother motion, the same input delay. **2x** on RTX 40 and 50, **3x and 4x** on RTX 50 only. Needs DLSS on and Windows' *Hardware-accelerated GPU scheduling* on (Settings > Display > Graphics). |
| Texture streaming | How much of each frame may go to loading textures. **Smooth**: fewest stutters, textures sharpen slowest. **Balanced** (recommended). **Fast loading**: textures arrive sooner, with stutters while many are loading. |
| World detail | The game's own view-distance settings (its hidden PC settings, which a console picks for itself). **Stock**: the game's. **Low**: lower-detail models sooner (LOD distance 1000 to 287 m), small objects and far vehicles simplified sooner: about a quarter fewer draws a frame and a little more FPS, most in busy places. **Lowest**: Low with the LOD distance at 145 m: about 40 % fewer draws, 11.6 to 13.9 FPS standing at Jason's house, with nearby plants and far objects visibly simpler. Game build 1.0.2.1 only. |
| Write a log | Saves `logs\game-<date>.log`. Send it with any bug report. |
| Extra switches | Advanced: `VICTORY_...=value` lines passed to the emulator. |

The window title shows **Real FPS** (frames the game renders) and **Shown FPS**
(frames on screen, frame generation included).

## Which cards

| Series | Game | DLSS | Frame generation |
|---|---|---|---|
| RTX 20 | should run | yes | no |
| RTX 30 | should run | yes | no |
| RTX 40 | runs (tested: RTX 4060) | yes | 2x |
| RTX 50 | should run | yes | 2x, 3x, 4x |

Only the RTX 4060 has been tested. The profiles are tuned for 8 GB of video
memory and a six-core CPU; other PCs may want other settings.

## Updating

Press **Build** again: it runs `git pull` and builds. After an update that
changes the shader translator, **Prepare shaders** once more.
