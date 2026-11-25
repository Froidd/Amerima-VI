# Ray tracing in this fork: what the title does and what has been built

Status, 2026-11-25: **nothing is lit by ray tracing yet.** Most of the
machinery translates and is unit-tested; the structure builder has run in the
title (quarantined, on memory it could not all reach; see Known gaps), the
rest has not run end to end. Everything here is off by default.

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

1. **The builder programs translate** (49 of 52; all that the title creates in
   the scenes tested). They pass buffer addresses in a spilled parameter table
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

## Known gaps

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
- Five shadow-mask trace programs do not translate yet.
- An access to a title page that has no host copy is lost (a read gives zero, a
  store is dropped).
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.
- Cost on the GPU is unmeasured.

## Where to look

- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory.
