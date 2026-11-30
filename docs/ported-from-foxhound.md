# Ported into `nvidia-lowmem` from the NVIDIA line (2026-11-30)

Where this fork stood: `nvidia-lowmem` descends from
[avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX), the
AMD line. In the meantime [readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound)
grew out of the same tree and put the NVIDIA work on top of it;
[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)
moved onto it on 2026-11-26 after measuring close to twice the frame rate at a
higher resolution on the same PC. `docs/findings.md`'s RX 7900 XTX section is in
both trees, so they are siblings, not strangers.

The switch surface says the rest: foxhound reads 495 `VICTORY_*` switches, this
tree 410, and only 54 of ours are not in it — nearly all of them this fork's own
(`VICTORY_UMA_*`, `VICTORY_TEXTURE_RAM`, `VICTORY_TEXTURE_DROP_MIPS`, the SDL3
and DualSense pads, `VICTORY_MISSING_TEXTURES`, `VICTORY_TITLE_PATCH*`). **The
standing recommendation is still to merge foxhound and re-apply this fork's own
work on top**, rather than to carry 137 switches across one at a time. What
follows is the part that was worth doing first.

Everything below is GPL-3.0-or-later, as this tree. Each port names its source.

## Ported

| What | Switch | Files | Measured, and by whom |
|---|---|---|---|
| **Float forms for NVIDIA.** The translator had none: only `set_host_rdna` / `VICTORY_RDNA_FLOAT` existed, and those forms are never written for another vendor, so on a GeForce every max/min/med3/legacy-product of the console was spelled out in operations every host agrees on | `VICTORY_HOST_FLOAT` | `victory-shader/src/emit/mod.rs`, `emit/lower.rs`, `victory-gpu/src/host.rs`, `indirect.rs`, `apps/victory/src/{translate,replay}.rs` | foxhound, RTX 4070 SUPER, replay 2 GB over the card's budget (**as an 8 GB card runs**): the title's pipelines 50.7 -> 40.3 and 44.4 -> 36.5 ms in two of four replays; the volumetric light pass 5.0 -> 1.2 ms, the tiled lighting 4.1 -> 0.2 ms. In the other two the old forms ran fast too |
| **Descriptor slots on NVIDIA.** `dynamic_slots()` returned 2^18 flat on the capped-heap path and **read no switch there**, so the count could not be changed from outside on the one host where it is scarce. The switch works now; **the default is unchanged** (see the warning below) | `VICTORY_DYNAMIC_SLOTS` (now honoured) | `victory-gpu/src/descriptor/host.rs` | VIctory-NVIDIA d7c2d8a7: **up to 1,900 draws dropped in five seconds** at 262,144, **none** at 393,216, on a recorded walk where no title slot past 475,711 was asked for. Matches this fork's own `n=13` "no free dynamic descriptor slots" warnings — but see below |
| **Unchanged CPU-written planes not uploaded again.** Every single-level linear R8 texture was filled into an upload buffer by every list that used it, every frame, changed or not. `VICTORY_TEXTURE_SAME` does not cover this path: it asks about the levels of *tiled* textures | `VICTORY_PLANE_SAME` | `victory-gpu/src/texture.rs` | foxhound, a world cutscene with **no video playing**: a fifth of the submitting thread's samples were `fill_plane`; 21 % -> 2 %, the cutscene's frames 48-69 -> 33-43 ms |
| **Plane uploads off the runtime's mapping lock**, read without it first | `VICTORY_PLANE_PIN` | `victory-gpu/src/texture.rs` | foxhound: 19 waits and 4.9 ms a frame of the submitting thread while a scene streams in |
| **Retired objects dropped by a thread of their own**, not by the thread that lands flights and tells the title the card is done | `VICTORY_BURY_ASIDE` | `victory-gpu/src/host.rs` | foxhound, 60 frames of a scene's start: that stage 533 ms with twelve stalls of 10-27 ms -> about 100 ms with none or one |
| **The water's tile lists, a slot per lane on 32-lane hosts.** The console reserved list slots for a whole wave at once; across two host waves that hand-over went wrong: two tiles in one slot, a tile in none — **the dark rectangles on open water** | `VICTORY_WATER_TILE_APPEND`, `VICTORY_WATER_LOCAL_PLAIN` | `victory-shader/src/emit/water_tile_append.rs` (new) | VIctory-NVIDIA 69e7e009 (xss3009) via foxhound: 28 of 3,334 entries repeats; `_Tiled_LocalLights` never ended on wave32 (its tiles kept **no** light) at 8.5 ms of the card for one dispatch; the frame 55.6 -> 45.9 ms |
| **Every lane of the tiled water light programs writes its own froxel column** | `VICTORY_WATER_ALL_WRITE` | `victory-shader/src/emit/water_light_writers.rs` (new) | foxhound: the plain program's tiles left without light 384 of 3,334 -> 10 |
| **Pipelines left out in release builds.** `VICTORY_SKIP_PIPELINES` only works in diagnostics builds, so a pass measured as not worth its card time could not be left out of a release build at all | `VICTORY_LEAVE_OUT` | `victory-gpu/src/pipeline/make.rs`, `scripts/play.ps1` | see below |

### Why foxhound's descriptor-slot default was **not** taken

foxhound and VIctory-NVIDIA both carry 393,216 dynamic slots. Taking that here
would have been a regression, and it was nearly shipped as one:

- These slots come out of the title's. On a heap capped at 1,000,000, 393,216
  leaves the title 606,783.
- **This fork has seen the title ask for slots up to about 720,000** (the comment
  on `DYNAMIC`, from its own runs). 262,144 leaves 737,855, which just covers it.
- A view index at or past the null slot is **clamped to the null slot**
  (`probe_view_limit`). So with 393,216 the title's top slots would quietly read
  the null descriptor: missing or wrong resources, with nothing in the log.

720,000 of the title's and 393,216 of ours do not fit in 1,000,000. The two
measurements come from different trees, scenes and console profiles (that one ran
Series X at 1440p), so the foreign number does not override the local one. The
default stays at 262,144 and the switch is now real: raise it with
`VICTORY_DYNAMIC_SLOTS` and watch for missing textures and objects; leave it and
watch the log for refused tables. On a card whose driver takes a heap of 2^21
descriptors this path is not used at all and nothing here applies.

### Deliberate deviations from foxhound

- **The water patches fail soft.** foxhound returns `Err` when a byte patch does
  not apply, which refuses the program. Here it is said once on stderr and the
  program is translated as the title built it. A build of the title whose body
  differs from the one these offsets were read in (1.0.2.1) would otherwise
  generate no water tiles at all, which is worse than the fault being patched.
- **`VICTORY_LEAVE_OUT` ships with one hash, not two.** `scripts/play.ps1` names
  only the decal heap's `CS_DefragHeap_ComputeRelocations` (`02384a60fda6f2d0`).
  **Do not expect foxhound's 11.85 ms a frame from it here**: that figure is from
  a tree that *widened* the program so it runs. This fork refuses it ("no wave32
  lowering for this wave64 program"), so naming it only saves the translator the
  attempt and makes the gap deliberate. The pass that does run here and does cost
  card time is the heat-haze / in-scattering one (`731a39171b568298`, about
  5.6 ms a frame), and because leaving it out removes heat haze it is behind
  `scripts\play.ps1 -NoHeatHaze` rather than on by default — the owner's rule of
  2026-11-26: named options only, no quality-lowering defaults.
- **`VICTORY_WATER_LOCAL_PLAIN` is on by default**, although it drops the local
  lights' glow in the water's volume. Leaving it off is not the higher-quality
  choice: `_Tiled_LocalLights` does not terminate on a 32-lane host, so those
  tiles keep no light at all *and* cost 8.5 ms.
- **`bury_timed`** (foxhound's diagnostics-only histogram of what each dropped
  object costs) was not taken.

### Two faults found in this tree while porting

- **`cargo test -p victory-gpu` did not compile.** `inplace.rs`'s `mod tests` was
  private while `pipeline/sampler_order.rs` calls `crate::inplace::tests::warp()`
  (E0603). Fixed: `pub(crate) mod tests`.
- **`victory_shader::emit::translation_fingerprint()` is dead code.** Nothing
  calls it. The cache key that is actually used is
  `victory-gpu/src/shader_cache.rs::build()`, and its list of translation-affecting
  switches is **manual**. The three water switches were added to it; without that a
  cache made with them would be served to a run without them (the fault foxhound's
  PR #25 fixed for its own pair). `VICTORY_HOST_FLOAT` needs no entry: it reaches
  the key through `host_settings()` -> `host_rdna()`.

## Second batch (2026-11-30), after three RTX 4070 Ti logs

Three consecutive runs of the **pre-patch** tree on a friend's RTX 4070 Ti
(`game-20261130-000829 / -001201 / -001512`, 186 / 55 / 203 s) changed the
priorities. What they show:

- 0-159 s of the first run sit at a locked **30.0 fps / 33.3 ms** (menus and
  cutscenes, the title's own interval). The world arrives at 159 s and runs at
  **3.4-9.6 fps**, recovering to 13-17 fps by the end of the third run.
- The same **six** compute programs are refused every run with "no wave32
  lowering for this wave64 program", and their draws are dropped: one frame went
  **894 draws with 471 dropped** for want of a host pipeline.
- All three end in the **same** failure: `a host command list did not close
  (0x80070057): a command recorded into it was invalid`.
- "the card has no room for new ones" **8, 6 and 29** times, growing run over
  run; 26,214 texture slots waiting in the first.

Two things were ported from that:

| What | Switch | Why |
|---|---|---|
| **The four transmission volumetrics kernels and the four GPU particle emitters widened** | (`VICTORY_WAVE_WIDE`) | Four of the six refusals are the water kernels — including the two `water_light_writers` rewrites, which never reached the rewrite because the program was refused first. All eight are groups of 64, which this tree's `widen()` already handled: only the digest list was missing, so there is no signature change |
| **No room in the card within 256 MB of its budget** | `VICTORY_ROOM_REAL` | The state all three runs die in. Here it is better than foxhound's: `room()` is `card_room() \|\| ram_room()`, so with `VICTORY_TEXTURE_RAM=1` the texture goes to the PC's memory instead of staying black. Not applied under `VICTORY_TEXTURE_SPILL=1`, whose point is to exceed the budget |

**What the logs do not let me claim.** Whether `VICTORY_ROOM_REAL` ends that
crash is unknown: a command list that will not close is not the same signature
as the device hang foxhound fixed with it. And the crash itself is not diagnosed
— the message says what would: a diagnostics build with `VICTORY_D3D12_DEBUG=1`
names the invalid command.

Two readings of these logs that looked like findings and were **wrong**, kept
here so they are not made again:

- Gaps of 1.03 s between log lines are not stalls. The log writes a block of
  statistics once a second; the gap is that interval.
- 2,000-3,000 "first bind pipeline" lines per run do not mean the driver
  recompiled them. `pipeline::bound` logs the first time *this process* binds a
  pipeline, compiled or served from the 350 MB library. The library loads in all
  three runs.

The sixth refused program, `CS_DefragHeap_ComputeRelocations`, is groups of 128
and stays refused: it needs foxhound's `with_pair_meetings`, absent here, and
widening it only to leave its pipeline out is what it already does.

## Not ported, and why

- **`VICTORY_FAULT_ASK` (11-15 ms a frame on the title's threads in a cutscene).**
  foxhound's fix is an `OPEN_DONE` bit that answers a `VirtualQuery` which only
  exists because of its *unlocked* block-opening path (`OPENING`, `TOLD`,
  `settle`, `open_unlocked`). None of that machinery is in this tree: here a write
  fault goes through `came_back`, which takes the guards' lock instead. Porting it
  faithfully means bringing foxhound's whole locking model into `watch.rs` — the
  memory-coherence core, where this fork's own bug journal records a lost write
  that took 603 runs to call fixed. It belongs to the merge, not to a patch.
  Related and also absent: `VICTORY_FAULT_UNLOCKED`, `VICTORY_GUARD_HOT`.
- **Tier 1, the 8 GB memory work** (`VICTORY_TEXTURES_IN_PC`, `ROOM_REAL`,
  `SOFT_VIEWS`, the O(n) scan of let-go textures, the placed-view leak of ~3 GB
  per 20 minutes): `resource.rs` and `xmem.rs` are the most diverged files in the
  tree (1,086 and 1,463 diff lines). `TEXTURES_IN_PC` is the one that would let
  `VICTORY_TEXTURE_DROP_MIPS=3` be switched off again — foxhound kept full
  textures at the same frame rate with a 6 GB limit — so it is the first thing to
  take after this batch.
- **Tier 2, the submitting thread** (`HELPER_PRIORITY`, `WIDE_THREADS`,
  `DSTORAGE_PRIORITY`, `PRELUDE_POOL`, `SPANS_QUICK`, `SYNC_IN_PLACE`,
  `EXACT_POOL_MB`, `ahead.rs`, mimalloc): knobs whose underlying code is not here.
  Note foxhound measured **mimalloc at no frame-time change** on an 8-core
  7800X3D; this fork's i5-12400F has 6, so it is worth a measurement, not a port
  on faith.

## Before you play

**Every shader is translated again on the first run after this change**
(`VICTORY_TRANSLATOR` hashes all of `victory-shader/src`, and two files were
added there). Run the launcher's **Prepare shaders** once, or
`victory.exe shaders <the shader archives>` — about 380 s with 4 workers at last
measurement — then `victory warm --used`. Skipping it does not break anything; the
first minutes in the world just stutter while the translator works.

## How this was verified, and how it was not

Every commit here typechecks for the real target:
`cargo check --target x86_64-pc-windows-msvc --workspace --all-targets`, clean
except for dead-code warnings that were already in the tree. That was run on
Linux, which can typecheck Windows code but not link it, so:

- **Nothing here has been built with MSVC, run, or measured on the 4060.** No
  frame-time number in this document is from this tree.
- The water modules patch console shader bytes at fixed offsets behind exact
  digest, length and instruction-word guards, so a mismatch leaves the program
  alone (see the deviation above) — but whether the patched programs draw the
  water right here is unmeasured.
- Take the switches one at a time on the owner's save, as `docs/nvidia-plan.md`
  does. `VICTORY_HOST_FLOAT=0`, `VICTORY_PLANE_SAME=0`, `VICTORY_PLANE_PIN=1`,
  `VICTORY_BURY_ASIDE=0`, `VICTORY_WATER_TILE_APPEND=0`,
  `VICTORY_WATER_ALL_WRITE=0` and `VICTORY_WATER_LOCAL_PLAIN=0` each put one of
  them back as it was. `VICTORY_DYNAMIC_SLOTS` needs no reverting: its default
  is what the tree already did.
