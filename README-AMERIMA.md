# AMERIMA-VI

A fork of VIctory tuned for NVIDIA cards with little video memory (made on an
RTX 4060 8 GB with an i5-12400 and 32 GB of RAM). You need your own copy of
the game; none of it is in this repository.

## What you need

- Windows 11 (or 10), an NVIDIA RTX card (20, 30, 40 or 50 series).
- Rust (https://rustup.rs) and Git, to build the emulator.
- Your game dump: the folder with `game_scarlett_master.exe`.

## First time

1. Get the code: `git clone https://github.com/Froidd/Amerima-VI` then
   `cd Amerima-VI` (the `main` branch). From a package instead, skip this
   step and step 3.
2. Double click **Launch-AMERIMA.cmd**.
3. Press **Build** and wait until the window says `Finished` (the first build
   takes a while).
4. Press **Get DLSS files** (NVIDIA Streamline, about 1 GB).
5. Pick the game folder with **Browse...**.
6. Once: **Prepare shaders** translates all the game's shaders ahead of time.
   Without it the first minutes in the world run at a few FPS with parts of
   it missing, while the shaders are made.
7. Press **PLAY**.

The game takes 20-27 GB of memory: with 32 GB of RAM, let Windows manage the
page file (System > Advanced system settings > Performance > Advanced >
Virtual memory), or a small page file ends it.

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
| Graphics (**Options...**) | The game's own graphics settings (its hidden PC settings, which a console picks for itself) and three of the emulator's, in a window of their own; see below. |
| Write a log | Saves `logs\game-<date>.log`. Send it with any bug report. |
| Extra switches | Advanced: `VICTORY_...=value` lines passed to the emulator. |

### Graphics options

| Option | What it does |
|---|---|
| Draw distance | A percent from 5 to 200: how far objects keep their detail and how far the world draws (the game's LOD scale). **100**: the game's own. Lower draws less: **25** gives about a quarter fewer draws a frame, **10** about 40 % fewer (11.6 to 13.9 FPS standing at Jason's house), but plants stay plain until you walk into them. Over 100 keeps detail further out, for fewer FPS. The far city's lowest-detail models are drawn at any value. Game build 1.0.2.1 only. |
| Small objects | **Culled sooner**: small objects disappear at a shorter distance; fewer draws in busy places. |
| Far vehicles | **Simpler models sooner** for vehicles in the distance. |
| Texture size | The largest a texture stays on the card. **1024** (default): fits 8 GB cards, blurrier up close. **2048**: sharper close-ups, more video memory and RAM. |
| Texture RAM | Once the card's memory is full, textures go to the PC's memory, up to this much. **4 GB** (default). **2 GB** or **1 GB** leave that much more RAM free (the game takes 20-25 GB), but textures then sharpen slower, or stay blurry, while the card is full. |
| Reflections | **Screen-space only** (default): floors, glass and metal reflect what is on screen. **The game's**: also the sky where its rays find nothing, which shows as white grain without ray-traced structures. |
| Frame pacing | **Quick** (default): a frame is sent to the card only after the one before is out. **Smoother**: the next frame is sent while the card still runs this one, so the slowest frames come faster (about 120 -> 100 ms walking through the world), but the controls answer one frame later. |

### Controllers

Xbox controllers (and any XInput pad) and PlayStation controllers (PS4
DualShock 4, PS5 DualSense and DualSense Edge, over USB or Bluetooth, with
rumble) work with no extra software. With no controller, the keyboard drives
one. While an Xbox pad is connected, PlayStation pads are left out so that a
remapper (Steam Input, DS4Windows) does not show one pad twice: to use both
kinds at once, add `VICTORY_DUALSENSE=1` to Extra switches
(`VICTORY_DUALSENSE=0`: PlayStation pads never).

The window title shows **Real FPS** (frames the game renders) and **Shown FPS**
(frames on screen, frame generation included).

**F11** switches the game between its window and borderless fullscreen (the
whole monitor, taskbar covered), and back. `VICTORY_FULLSCREEN=1` in Extra
switches starts it fullscreen.

## Which cards

| Series | Game | DLSS | Frame generation |
|---|---|---|---|
| RTX 20 | should run | yes | no |
| RTX 30 | should run | yes | no |
| RTX 40 | runs (tested: RTX 4060, RTX 4070 Ti) | yes | 2x |
| RTX 50 | should run | yes | 2x, 3x, 4x |

The profiles are tuned for 8 GB of video memory and a six-core CPU; other PCs
may want other settings.

## Updating

Press **Build** again: it runs `git pull` and builds. After an update that
changes the shader translator, **Prepare shaders** once more (the update of
2026-12-02 does).

On 2026-12-02 `main` was replaced by this branch's history (the old one is
`main-before-overwrite-2026-12-02`): a clone from before then cannot pull. Run
`git fetch` and `git reset --hard origin/main` once (this drops local changes).
