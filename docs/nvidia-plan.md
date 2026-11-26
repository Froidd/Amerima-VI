# RTX 4060 plan (from the baseline of 2026-11-26)

Machine and answers: [nvidia-decisions.md](nvidia-decisions.md). Measurements: diag
build, the `pareto-residency` profile unchanged (Play-VIctory.cmd's switches),
Series S, `VICTORY_DISPLAY_MODE=1920x1080`, the owner's save (Jason's house, free
roam, standing on the deck), runs of 330-900 s, frame times per present
(`VICTORY_FRAME_TIMES`).

## What the baseline showed

| | rays off (b1-off) | rays on (b3-on2) |
|---|---|---|
| world median / 1% low | 279 ms (3.6 fps) / 1.5 fps (b0) | 446 ms (2.2 fps) / 0.9 fps |
| GPU busy per frame (frame line) | 186-200 ms | - |
| preparing thread per frame | 63-79 ms | 120 ms |
| process VRAM (DXGI) of budget | 6.3-6.5 of 6.66 GB, plus 5.8 GB of shared PC memory | 6.7 of 6.5 GB (over) |
| peak commit / least free RAM | 19.7 GiB / 1.7 GB | 22.5 GiB / 1.6 GB |
| failures | 3 compute programs refused (wave64); textures wait for card room | title crash while loading in 1 of 2 runs |

The card's time by command (`VICTORY_GPU_TIMING=1`, run b2-timing): 207 ms a
frame, of it **131 ms the title's FSR 4 upscaler** (12 passes,
`fsr4_model_v07_fp8_no_scale_pass*`) and 28 ms skinning (`CSComputeSkinning*`).
FSR 4's code is 977 packed 8-bit dot products and some loads per thread: under
a millisecond of arithmetic. It waits on loads: its tensors are title buffers
whose host copies are in the PC's memory, read over PCIe 4.0 x8 (no Resizable
BAR on this board). Only 512 MB of host copies may be in the card's memory on a
card with a budget of 12 GiB or less (`default_card_limits_mb`); 592 MB of
1,135 copies were there, the rest (about 3 GB) not.

With `VICTORY_CARD_BUFFERS_MB=1536` (run e1, e2): **the card's time 207 -> 49 ms,
FSR 4 131 -> 3.4 ms, the world 279 -> 128 ms (7.8 fps)**, 3,428 copies 997 MB on
the card, process VRAM 6.7 of 6.8 GB, the oldest texture waiting 8 frames (1,631
before). Same picture.

## Goals, in order, with files, risks and expected gain

1. **Card buffer budget scaled with VRAM** (goal 2, and most of goal 4).
   `crates/victory-gpu/src/shadow.rs` `default_card_limits_mb`: the tier for
   budgets of 12 GiB or less takes a share of the budget instead of 512 MB.
   Risk: room the texture queue keeps for copies not made yet is room textures
   do not get (`VICTORY_CARD_ROOM_FOR_BUFFERS`); a too large limit keeps VRAM
   idle, a too small one leaves copies in PC memory. Measured 1,024 and 1,536
   before choosing. Gain: 2.2x frame rate, measured.
2. **The preparing thread** (goal 4): now the wall at about 100 ms of a 128 ms
   frame. Re-tune thread counts for 6 cores (`VICTORY_THIN`'s 8 threads,
   `VICTORY_JOIN_PARTS=8`, `VICTORY_RELAY`, `VICTORY_MAP_THREADS`,
   `VICTORY_PIPELINE_WORKERS`) by measurement, then the costs the frame line
   names (copies, card waits). Risk: low (switches); gain unknown until measured.
3. **Rays on** (goal 3): the title crash while loading with the builder (1 of
   2), cost of the trace passes on this card with the larger card budget, and
   the picture (rays off: trees orange-brown, shade black; rays on: trees green,
   whole scene dim and blue). Files: `memory.rs` (`VICTORY_MEMORY_CARD_MB`,
   4096 by default: too much beside the rest on 8 GB), `pipeline.rs`, the
   builder rule. Risk: high (title memory writes).
4. **Programs refused on NVIDIA** (goals 1 and 3): `CS_DefragHeap_ComputeRelocations`,
   `CS_TransmissionVolumetrics_Tiled` (+`_LocalLights`): "no wave32 lowering
   for this wave64 program"; five `CS_TraceShadowRays_*` do not translate
   ("a descriptor read only as data"). Translator work in `crates/victory-shader`:
   every cached translation is invalidated, so any such change is done in one
   batch before the final cache rebuild. Risk: high, gain: volumetric light and
   texture memory defragmentation; only if time allows.
5. **First start and caches** (deliverable): measured so far: `victory shaders`
   25,756 shaders in 379 s (4 workers), `victory warm --used` 1,776 pipelines in
   237 s, first world frame 48-69 s after the first present when warm. A script
   in `scripts\` that does both with progress.
6. **Known issues** if time allows: dynamic descriptor slots ran out once a run
   ("no free dynamic descriptor slots: a table is not made", n=13); the frame
   recorder's captures hang the card in a replay (0x887A0006, as the doc says).

Not planned: anything DXR-based; changing what the title sees of memory.

## Progress (2026-11-26 evening)

Done and measured (owner's save, Series S, 1080p): the card budget for buffer
copies (3.6 -> 8 fps), five list threads and four parts on six cores
(158 -> 120 ms), the owner's RAM from 2,400 to 2,666 MT/s in the BIOS
(120 -> 111 ms, 9.0 fps), black textures with `VICTORY_TEXTURE_DROP_MIPS=3`
(capped at 1,024 texels) in the rtx4060 profiles.

Notes taken from Froidd/Amerima-VI (ROADMAP P-6, P-7; commits by Connor W.):

- Black faces and posters there were the same cause as here: slots picked by
  index that no host copy was made for yet. Their open item: serve the slots
  draws read on screen first, not every slot alike (a priority by what is
  drawn, as an engine's streamer does).
- `VICTORY_MISSING_TEXTURES=magenta` (006c497, cherry-picked): a slot without
  a texture reads magenta, so a surface black for want of a texture and one
  black for want of light show apart in one picture.
- sRGB and linear twin views (13dd156, ported): a linear view of an sRGB
  texture read converted texels, darker and more saturated. Not yet run in
  the title.

In the tree, not committed until measured: the texture pool picks the
fullest block a piece fits (1.6-2.0 GB of 4 GB of blocks were free while
textures waited), makes 4 blocks ahead on cards of 12 GiB or less (12 were
768 MB), and with `VICTORY_TEXTURE_RAM=1` makes textures that find the card
at its line in blocks of the PC's memory (custom heap, L0, no CPU access)
instead of letting the system move the card copies out. The aim: every
texture level and ray tracing together on 8 GB.

Next research item: the title's own streamer chooses texture levels by
distance within a budget for the console's memory; if that budget can be
found (a number in code or data, or an answer of the runtime's), lowering
it would make the title keep what fits, by distance, without capping
textures.
