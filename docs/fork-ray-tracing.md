# Ray tracing in this fork: what the title does and what has been built

<<<<<<< HEAD
Status, 2026-11-25: **nothing is lit by ray tracing yet.** Most of the
machinery translates and is unit-tested; the structure builder has run in the
title (quarantined, on memory it could not all reach; see Known gaps), the
rest has not run end to end. Everything here is off by default.
=======
Status, 2026-11-25, midday: **with `VICTORY_BVH_BUILDER=1` rooms get their
indirect light** (runs light-10, light-11, n19), for some 40 ms more of the
card's time a frame (the dorm: 75 of 90 ms busy against 34 of 64). Off by
default. **`VICTORY_AMBIENT=1`** puts an estimate of that light in its place
for next to nothing (below).
>>>>>>> nvidia-lowmem

## What the title does

The title's indirect light (probes, bounce, reflections) and the
shadows of its lamps and sun are ray traced. Without them, anything the sun
does not hit directly is black: interiors, the shadowed side of a face, rooms
lit only by lamps.

The title does not use a ray-tracing API:

- Traversal is ordinary compute-shader code: a per-thread stack in shared
  memory, and loads through raw 40-bit addresses of title memory.
- The static world's acceleration structures ship pre-built in the title's
  data, in the console GPU's native node format (64-byte nodes: box nodes with
  four children and 16-bit float bounds, 128-byte box nodes with 32-bit float
  bounds, triangle nodes, instance nodes). They are unpacked on the GPU.
- A set of builder programs (from the title's `XboxBvhBuilder.dll`, 52 compute
  programs) builds and refits the dynamic structures on the GPU every frame.
- Only the per-node test is hardware: the instructions
  `image_bvh64_intersect_ray` and `image_bvh_intersect_ray`. One call tests a
  ray against a box node's four children (returning the hit children, nearest
  first) or against a triangle node (returning the intersection's numerator,
  denominator and barycentric numerators).

So mapping this onto the host's own ray tracing (DXR) is not practical: the
layer would have to know the geometry behind structures the title never
describes to it, and the traversal loops live in 64 of the title's own
programs. This fork runs the title's builder and traversal as translated
shaders and emulates the one instruction.

## What this fork adds

1. **The builder programs translate** (all 52, with host pipelines on the RX
   7900 XTX; the title creates 53 such pipelines). They pass buffer addresses in a spilled parameter table
   rather than in descriptors. Added: the spilled user-data table, root
   unordered-access views (translator and host binding), byte and 16-bit buffer
   accesses, and several control-flow shapes.
2. **Title memory by raw address from shaders.** A directory with one entry per
   64 KiB of title address space leads a shader to the layer's host copy of
   that memory; loads, stores, atomic add/sub and float min/max go through it.
   Before a dispatch the host makes ready the memory its root views and root
   constants name.
3. **The ray test, emulated in DXIL.** Four slab tests and a sorting network
   for box nodes; a watertight ray/triangle test for triangle nodes; both forms
   of the instruction. A plain Rust reference lives in
   `crates/victory-shader/src/bvh.rs`; tests run the emitted DXIL on the GPU
   over 311 ray/node cases and compare with the reference bit for bit.
4. **The trace and shading programs translate** (59 of 64 trace programs, and
   the irradiance-cache shading program). This needed lane masks treated as
   plain numbers on some paths, and exact forms for programs written for
   64-lane waves running on a GPU with 32-lane waves.
5. **A safety rule on the host side.** The builder's stages run only while
   every builder pipeline the title has created has a host pipeline; otherwise
   none run (`VICTORY_BVH_BUILDER=1` asks for it; `VICTORY_BVH_QUARANTINE=1`
   also keeps the builder's stores out of title memory, for a first test). A
   partly working builder wrote garbage bounds into title memory and crashed
   the title.

## The structures (from dumps of the arenas, `VICTORY_MEMORY_DUMP`)

- Header, 64 bytes: dword 0 the version 6 in the low half and marks in the high
  (0x8000 bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed),
  dword 1 the size in 64-byte nodes, 3 the number of elements, 4-9 the bounds,
  10 the offset of the box nodes, 12 the root's node pointer, 13 the offset of
  the elements, 14 the offset of the parent table (from the header; the static
  ones' index counts the leaves too, so it is negative).
- An instance is 128 bytes at the top level's offset 13: a 3x4 matrix in dwords
  0-11, id and mask, flags, the root pointer (bit 30 set for static ones), the
  bottom level's address in 256-byte units.
- The static world's structures are shipped **packed ("dehydrated")** and
  unpacked in place, once, by DecompressHeader, Box32/Box16Rehydration and
  LeafRehydration when they have been streamed in (3,000 in the opening).
- Dynamic ones are built, their compacted size read back by the title from a
  small buffer, and copied to a place of that size.

## How title memory by address is held (`memory.rs`)

Pages of 64 KiB in arenas on the card, whole title buffers in their own copies,
pages with small title buffers as windows of title memory. The module's
comment has the rules. In short: what the builder stores stays on the card
(only small title buffers it was given to write come back); a packed structure
goes up whole when the builder comes to it; title buffers take its stores only
after it was given them as an unordered access view.

| variable | does |
|---|---|
| `VICTORY_BVH_BUILDER=1` | the builder's stages run |
| `VICTORY_BVH_FENCES=0` | no fences around the builder's buffer atomics (beloooo's 72e748ea has them too) |
| `VICTORY_BVH_SIZES_WAIT=1` | submissions that ask for structures' sizes are waited for (off: no help, slow) |
| `VICTORY_BVH_BOUNDS=0` | the builder's accesses are not bounded |
| `VICTORY_BVH_TRACE=1` | logs what sizes are asked, when they came, and the copies (diagnostics) |
| `VICTORY_BVH_QUARANTINE=1` | nothing it stores comes back to title memory |
| `VICTORY_MEMORY_CARD_MB` | the most of it on the card (4096) |
| `VICTORY_MEMORY_DUMP=<folder>` | a file `go` there writes the arenas out (diagnostics) |
| `VICTORY_UPLOAD_LOW=0`, `VICTORY_LENT_HEAP=0` | lists' upload memory above 2^40, no view heap for lists without one, as before |

Every ten seconds the log has a line "title memory by address: ..." with pages,
dispatches, faults and what came.

## Known gaps

<<<<<<< HEAD
- Since 2026-11-25 all 53 builder programs the title creates translate for a
  32-lane GPU. The last three (compute 39321a95223001ed, 77360df21e12ea43,
  9fc111d3be79364f: a prefix sum over a group of 256 or 512 threads through
  LDS) stopped at the `v_readfirstlane` that carries the sum of the earlier
  waves' totals in a loop; that value is the same in every lane of the loop (an
  LDS read at a scalar address), so the lane's own value is the console's
  first lane's (`lane_uniform` in `emit/lower.rs`, tests in
  `emit/prefix_tests.rs`).
- So the builder now runs on an RTX 5080 (run `bvh-q1`, 2026-11-25, 420 s,
  `VICTORY_BVH_BUILDER=1 VICTORY_BVH_QUARANTINE=1`): "the ray-tracing
  structure builder runs: all of its programs have host pipelines
  pipelines=53", no device removal, none of the 560-870 builder stages a frame
  dropped before. But it runs on missing memory: within 10 s of its first
  dispatch the directory of title memory by address had numbered all its
  1,023 copies ("no number left for another copy; its pages read zeros"), and
  from then to the end of the run shaders kept touching pages without a copy
  (50 warnings, 16,676 pages; the first at 0x10000, a pointer read as zero).
  The world ran at 0.2-0.4 fps (2.7-6.2 s a frame against 0.3-1.2 s with the
  builder off: preparing 1.2-3.6 s, copying back 1.1-1.9 s), the cost of
  bringing every numbered copy up to date around each such dispatch
  (`memory.rs`). Not yet run without quarantine: the builder's results rest
  on reads that gave zeros.
- Title memory by address, measured (runs `bvh-m1` to `bvh-m6`, 2026-11-25,
  quarantined; the numbers in `memory.rs`): one builder program names some
  1,000 4 MiB windows in its first frame, and the numbered copies level off
  at 3,000-3,800 (13-15 GB of host memory) in 1,900-2,400 of the title's
  allocations. The limit is 8,191 copies now: no "no number left" line. A
  shader that reads by address but never stores by address no longer
  declares every copy written; that took frames from 4.7-6.2 s to 0.8-1.2 s
  with the builder on (copying back 2.0-2.6 s to 65-75 ms).
- Still lost: what the builder reaches only through pointers it reads out of
  memory, the first time (in its first frames 764-819, then 110-386 pages,
  then 0-46 a frame; nine in ten in allocations no copy was in yet). The
  reads give zeros, and pointers made from them reach addresses that are not
  title memory (free pages from 0x10000 up, and reserved but uncommitted
  private memory such as 0x100000000-0x400000000 and 0x8ff..., 0xb3f...),
  25-500 of them a frame. Copies made ahead of time cannot know those pages;
  the title's memory read in place could (`inplace.rs`), which the page
  pool's reserved section does not allow yet. So the bar for a run without
  quarantine is not met.
- In world frames 13 trace programs (`image_bvh`) are dispatched, 22
  indirect dispatches a frame, and they read title memory by address (they
  are the only programs outside the builder that do).
- One trace program does not translate yet (`dbdbf36298727135`, `a lane
  mask holding lanes elsewhere read as data`); it and the four made to
  translate on 2026-11-25 are bound in no run on record (see the map
  below).
- An access to a title page that has no host copy is lost (a read gives zero, a
  store is dropped).
=======
- Dynamic structures overlap each other (8 of 65 good in run light-10, 48 of
  275 in light-15). Part of the cause, run light-11's trace (`VICTORY_BVH_TRACE=1`): the title asks for a new
  structure's compacted size, reads it one or two frames later without looking
  whether it is there, takes memory of that size and has the structure copied
  into it. Our submissions land up to two frames late; the title read what the
  slot held before, another structure's size, and the copy wrote over the
  neighbours. Waiting for a submission that asks (`VICTORY_BVH_SIZES_WAIT=1`)
  did not mend it and costs some 20 ms a frame (light-15): the title asks in
  every frame, and what it read was as old as before. Open.
- What a structure that was written over says of its size sent the builder's
  copy of it through gigabytes of other structures; bounded now
  (`VICTORY_BVH_BOUNDS`). Pages touched that are not there: 2,500 a frame
  before, 90 after (the dorm).
- The card's time in the dorm with the builder (timing run light-13, title's
  commands 84 ms): `CopyForBVHUpdate` 13.3 ms in 63 dispatches (before the
  bound), traces 24 ms (`RaytraceVBuffer` 7.9, screen probes 6.4, irradiance
  cache 3.5, primary probes 2.3, shadows 1.6).
- Captures made on 2026-11-25 (builder on or off) hang the card in a replay
  (cause unknown; do not try).
- Five shadow-mask trace programs do not translate (a structure's address out
  of a descriptor picked from the heap by a computed index: the host would have
  to give a table of addresses by slot). The title did not create them in any
  run so far.
- An access to a page that is not there is lost (a read gives zero, a store is
  dropped).
>>>>>>> nvidia-lowmem
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.

## Without rays: the stand-in (`crates/victory-gpu/src/ambient.rs`)

Without structures every ray misses. The title's program that resolves the
diffuse light of its screen probes (`CS_ScreenProbes_TemporalResolve_*`, list
184 of a frame) then leaves the sky's light outdoors, nothing indoors, and in
blocks of tiles what the probes' memory held. `VICTORY_AMBIENT=<share>` raises
it to an estimate right after that program: the title keeps, for its own screen
traces, the light visible surfaces send out (`CS_CacheScreenSpaceRadiance`,
1280x720, the frame before); its mean in 64x36 cells is gathered at 160x90
points, each cell weighted by the share of the surroundings it covers, as a
directional value; each pixel takes it between the points by depth, with its
normal and a shade in creases. So level and tint follow the hour, the room and
its lamps. What the program left counts up to four times the estimate.

Where it can be put, and the crease shade, are beloooo's (VIctory-Belobug-AMD
06031237, 4f45ab88, cd9f78ce); `VICTORY_AMBIENT=constant:<level>` is that
fork's constant.

| variable | does |
|---|---|
| `VICTORY_AMBIENT=<share>` | the estimate, 1 all of it (unset: the title's own) |
| `VICTORY_AMBIENT=constant:<level>` | the same light everywhere |
| `VICTORY_AMBIENT_SHADE=<strength>,<metres>` | the creases (1,0.6) |
| `VICTORY_AMBIENT_AIR=<multiple>` | what the air scatters is bounded by a multiple of the light around (off: the brown veil in the day room stays with it, light-14) |

It is off while the builder runs.

## The chain as mapped (2026-11-25)

How it was found, so it can be done again:

- `victory translate --list` prints a `marks:` line for every program of
  the chain (`victory_shader::marks`): `ray test N (bvh64 a, bvh b; nodes by
  address)`, `spilled user data` (the builder), `memory by address N`.
  Offline census of the 19,108 containers the title asked for, with
  `VICTORY_HOST_WAVE=32 victory translate --validate --pipelines --list
  --jobs 6` (33 minutes on a shared machine), then `grep marks:`.
- Bound: `first bind ... hash=` in the logs of `m4` (current main,
  cutscene, builder off), `fx2` (older main, into gameplay, builder off)
  and `bvh-q1` (builder on, quarantined). Dispatched: the
  `frame-<n>-ops.txt` of `cap-m4` (1332, 1336, 1360), `cap-m5` (1322),
  `cap-fx2` (1371, 1399, 2169), `cap-geom5` (1575) and, builder on,
  `cap-bvh-m1` (3419).

**Evidence** below is what those files say; **inference** is marked as
such.

### The programs (evidence)

| Part | Found | Translate (32-lane host) | Bound in a run | Dispatched in a captured frame |
|---|---|---|---|---|
| Trace programs (the ray test; every one reads its nodes by address, 40 only the 32-bit form, 24 only the 64-bit form) | 64 | 59 validate and get a host pipeline; 5 refused (63 and 1 since the view addresses by slot below) | 14 (13 in all three runs, `caf96a3229145fa6` in `fx2` only) | the same 14; 8 to 13 of them and 10 to 16 dispatches a frame, none dropped |
| Builder programs (spilled user-data table) | 52 | 52, with host pipelines | 35 | every stage dropped while the builder is off: 182 to 2,716 a captured frame, 387 to 5,730 a frame in the `m4` log |
| Other programs reading title memory by address | none among the programs resource tracking accepts | | | |

Wave64 forms of the trace programs: 6 get another form for 32-lane waves
(`0f9382de73901605`, `ca91c1392fd098a4`, `d5f6125b52723fc9`,
`f76abe011ea678b3`: without skips; `caf96a3229145fa6`: local waves, the
idiom, exact), one is approximate: `4e816e1ef600ddcf` (local waves, any
mask: a count or sum over the wave used as data), never bound in a run.
None of the 14 that run is approximate.

The five refused trace programs: `002e93a6cc2aa355`, `07c93bfb77fecebb`,
`0e64f14fae060d04`, `96ccb14ef981fd85`, `dbdbf36298727135`, all `a
descriptor's address or format read as data`. They load a buffer view's
descriptor from the view heap at an index they compute (`s_load_dwordx4
s[0:3], s[6:7], s21`), mask its address out of dwords 0 and 1 and walk the
structure there (the fork's "five shadow-mask trace programs"; P-2's "5
compute programs that read a heap buffer view's address"). The host has
view addresses only for constant table places (`USER_VIEW_ADDRESS`), not
by heap slot. **None of the five is bound in any log on record** (no
`first bind` and no `shader does not translate` for them; translation
happens at first use): they are not what keeps these scenes dark.

Since then the host keeps the buffer views' addresses by heap slot
(`SLOT_ADDRESSES`, `emit/slot_address.rs`, 16 MB of upload memory per view
heap) and four of the five translate, validate and get a host pipeline;
`07c93bfb77fecebb` in an approximate wave64 form (a count or sum over the
wave used as data, in its trace loop). `dbdbf36298727135` now stops at `a
lane mask holding lanes elsewhere read as data`. (fxceless/victory-fork
#156 does the same by extending the strides table, and reports the same
one left.) shortcut: the memory behind such an address is not made ready
before the dispatch (`memory.rs` names root views and constants only): the
first frame's accesses there fault and read zeros.

### One frame's order (evidence: `cap-m4` 1360, builder off)

The trace dispatches, all indirect, run after the G-buffer, among the
half- and sixteenth-resolution lighting passes, and before the deferred
light draws:

| Op | Program | Writes (UAVs; `f` = DXGI format) | Read next by |
|---|---|---|---|
| 3304, 3780 | `6d7fe7745ab9c6d8` (7 tests) | 1280x720 R32_UINT (packed light), R16G16_FLOAT, R16_UINT; reads the 2560x1440 normals and depth | `0873f80dd84a3c5c` (trace), then about 20 compute passes as SRV |
| 3801 | `3592426e3e9142d8` (8) | 2304x576 R16_FLOAT | mesh/pixel draws |
| 3816 | `f22a76fcb967ee59` (5) | buffers of 1280x720 x 4, x 8, x 24 bytes | `b58eb3ca6ee46427`, compute passes |
| 3849 | `32ed072b9f845048` (2) | a 3,072-byte buffer | about 20 draws |
| 4029, 4098 | `0873f80dd84a3c5c` (3) | a 1280x720 x 12-byte buffer | about 25 compute passes |
| 4058 | `36f04a4ed0ad1d9b` (4) | 32x16 R16_FLOAT | compute passes |
| 4104 | `b58eb3ca6ee46427` (8) | 1280x2560 R16_FLOAT | compute passes |
| 4108, 4129 | `f607780aa8e502d0` (2) | a 160 KiB buffer | compute passes |
| 5635 | `559d9f0184e15fe3` (2) | two 4096x3640 R8_UINT and a 15360x180 R32_UINT: the shadow-mask atlas and table (`capture.rs` describes the table) | `307e048e4cdd99d4`, then the light draws (vertex programs `25ebc92075b62822`, `1d7b30217b395cd8`, `72c739b61097456d` with many pixel programs) |

Other frames add `a1b20bc47e3c9597`, `17829ac71aab4e8d`,
`e8c962358d862e3f`, `afeea48bbb9913ad` (each 1280x720 R16_UINT), and
`caf96a3229145fa6` (`fx2` 1399). Dropped in the same frames, besides the
builder: the wave64 LDS programs whose host pipeline is refused
(`02384a60fda6f2d0` near the start, `369cbe906ea72764`, and
`2da4beb386509b77`, `2cc4c197ee29e291` between the two `6d7fe7745ab9c6d8`
dispatches, among passes writing 160x90 R32_UINT packed light and 480x270
targets), `f133e35efed2a48a` (after the traces), and in gameplay-side
frames (`cap-geom5` 1575, `cap-bvh-m1` 3419; `fx2` log "dropped
1.0/frame") `5dc3b25986622949` and `6f225b641c5b0708`, just before the
traces among 64x64, 512x512 and 3x3 passes.

With the builder on (`cap-bvh-m1` 3419), 1,476 builder dispatches a frame:
per-object stages from before the traces to the end of the frame, and
single dispatches of the top-level stages (`f94e5d8bf4e1cf05`,
`190fbf0ebe040169`, `35e51bb27a463294`, `c85822de2e41cfaa`, ...) at the
very end, after the traces. So a frame's traces walk what the builder made
the frame before.

The `fx2` gameplay frame 2169 (an interior) has none of the trace
programs and none of the light draws above; why is not known (a capture
that cuts the frame elsewhere, or another path in gameplay).

### What keeps the light black, ranked

1. **The irradiance-cache programs are refused** (others own them):
   `5dc3b25986622949`, `6f225b641c5b0708` (`a wave sum of doubles where
   not every lane runs`). *Evidence*: dropped in each captured frame that
   has them and about once a frame in `fx2`'s gameplay log; in `m4`'s
   cutscene they are refused once and not dispatched again. *Inference*: that they are the cache's shading, from
   #156's description (unverified) and their shape (15 image stores, 3D
   and cube textures, sums of doubles, no ray test). If so, indirect light
   read from the cache is zero whatever the traces do. They need no
   builder: the first thing to try.
2. **The wave64 LDS programs without a host pipeline** (others own them):
   `2da4beb386509b77` and `2cc4c197ee29e291` sit inside the sixteenth-
   resolution packed-light passes between the trace dispatches;
   `02384a60fda6f2d0`, `369cbe906ea72764` and `6b82bc7d22016cb5` are
   dropped too. *Evidence*: dropped every frame. *Inference*: that
   2da4/2cc4 resolve or filter the traced light.
3. **The builder is off, so the traces walk structures nobody builds this
   run.** *Evidence*: the 14 trace programs run every frame with every
   builder stage dropped; the builder's top-level stages run after the
   traces when it is on. *Inference*: the dynamic structures and the
   top level that names the static ones are the builder's, so with it off
   rays find nothing or stale nodes. Not known: whether the static world's
   shipped structures are reachable without it (#156 claims static-world
   shadows with the builder off, unverified). Needs the builder on with
   title memory by address that holds (`memory.rs`, the memory agent).
4. **`f133e35efed2a48a`** (`a lane mask exchanged where not every lane
   runs`, others own it), dropped after the traces in some frames.
5. Not in the way in these scenes: the five trace programs that were
   refused (never bound; four translate now) and the approximate trace
   programs (`4e816e1ef600ddcf`, `07c93bfb77fecebb`; never bound).

The shortest list for a first ray-traced light, in dependency order:
(a) the two irradiance-cache programs translated; (b) 2da4/2cc4 with host
pipelines; (c) then a capture that dumps the trace programs' UAV textures
(no such switch exists: `VICTORY_DUMP_TARGETS` covers render targets
only), to see whether the traced light is non-zero with the builder off;
(d) if it is zero, the builder on with memory by address that holds.

Not verified: no title run was made for this map; the scenes are the
opening cutscene and the start of gameplay; frames of an older main
(`fx2`, `geom5`, `bvh-m1`) may differ from current main in what is
dropped.

## Where to look

- `crates/victory-shader/src/marks.rs`: how `translate --list` finds the
  programs of the chain.
- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory.
