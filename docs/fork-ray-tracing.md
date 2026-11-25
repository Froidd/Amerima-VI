# Ray tracing in this fork: what the title does and what has been built

Status, 2026-11-25 (evening): **nothing is lit by ray tracing yet.** Most of
the machinery translates and is unit-tested; the structure builder runs in the
title, quarantined, on title memory it can now all reach (every page of every
view and of the title's GPU blocks has its entry before a shader runs; see
Known gaps); the title's own code stops 40 s to 6.5 minutes into such runs
(below). Everything here is off by default.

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
   constants name; with the builder on, every page of every view the runtime
   maps (through the long view's copy of the same bytes, or the page pool
   itself in place) and every window of the title's GPU blocks
   (`memory.rs`). Stores mark their page; a storing list declares written
   the pages marked lately (`emit/store_marks.rs`, after
   fxceless/victory-fork#346).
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
6. **Dispatches counted in threads** (2026-11-25). The builder dispatches
   through `DispatchX(x, y, z, flags)` with flag 0x20 at four of its sites
   (`0x20` and `0x8020`; found by the study of ubiquitarianism/leonida,
   `docs/d3d12_command_objects.md`), which AMD's register definitions (Mesa's
   public headers) name `COMPUTE_DISPATCH_INITIATOR.USE_THREAD_DIMENSIONS`:
   x, y, z are thread counts, the hardware launches ceil(count / group)
   groups and the threads past the count do not run (0x8000 reads as
   `CS_W32_EN`, wave32). We took them as group counts, so such a dispatch
   ran up to a group's size times too many threads (64 to 1,024 times),
   whose stores past the builder's arrays landed in the title memory after
   them: the likeliest cause of the pointers of -1 below (fxceless/victory-fork#646
   came to the same reading on an AMD card). Now the host launches the
   groups that hold the threads (`draw::thread_groups`) and passes the
   count of an axis the last group cuts in a user-data dword
   (`USER_DISPATCH_THREADS`); the builder's programs leave the threads past
   it out (`emit/lower/threads.rs`, after #646's design): a program without
   a group barrier sends them to its end at the start (exact); one with
   barriers (11 of the 52: the bitonic sorts, `RadixCount`, `RadixAlloc`,
   `PrefixSum1024`-`4096`, `LeafRehydration`) or with two host waves that
   exchange keeps them for the barriers without memory effects and without
   a bit in any mask, vote or reduction. Card test: `emit/threads_tests.rs`
   (three groups of 64, counts 150, 129, 1 and 64, wave32 and wave64, with
   and without barriers: exactly the counted threads store). Indirect
   dispatches take group counts from memory; their signatures carry no flag
   as far as runs have shown (logged once per signature in diagnostics
   builds).
7. **The builder's stages by name.** Each builder program's container
   names its module in its debug-name part (`ILDN`:
   `...\XboxBvhBuilder\InitHeaders.pdb`); the logs (the builder warning,
   "DispatchX by flags", the wrapper below) and `translate --list` (`;
   stage <name>` after the builder's marks) give it. The table below.
8. **A log of what the title asks of the builder DLL**
   (`VICTORY_BVH_WRAP=1`, diagnostics: `victory-hle/src/modules/bvh.rs`).
   Our resolver serves the DLL's seven exports, logs each call's
   descriptions decoded (counts, bottom or top level, flags, triangles,
   instances, sizes, addresses; never the memory's contents) and forwards it
   to the DLL unchanged.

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
- What the builder reached only through pointers it read out of memory read
  zeros the first time (in its first frames 764-819, then 110-386 pages,
  then 0-46 a frame; nine in ten in views of physical pages no copy was in
  yet, and 2,370 of 3,742 copies were 4 MiB windows over one such page
  each). Since 2026-11-25 evening (`memory.rs`, "Every page ahead"): a
  view's page takes the copy of the same bytes in the title's one long view
  of the pool (`inplace::canonical`), every page of every view gets its
  entry when the view is mapped, every committed window of a private GPU
  block once one copy lies in it. Run `rtl-b1` (quarantined, 900 s planned):
  3,333 copies, 13.8 GB (the old level, now numbered in the first world
  frame); title pages found empty: 1 in the first frame, 1 to 5 in six later
  frames (views mapped between a list's recording and its submission, now
  also followed at submission), 0 in the others, no page twice. What shaders
  still find empty is not title memory: 22-260 pages a frame of reserved
  private memory (the title's heaps where no page is mapped) and first pages
  of 4 GiB lines (0x100000000, 0x400000000, ...); they read zeros, as the
  console's GPU reads an unmapped page of a sparse heap (inference).
- Unquarantined, the page pool is read in place (`inplace::pool_in_place`:
  the runtime makes the pool's section committed, the host opens it as a
  heap; the card's driver takes a 64 MB one,
  `card_probe_says_what_the_driver_takes`), which would drop the 6.2 GB of
  copies of the long view and their refresh. In run `rtl-c2` the host opened
  the title's 185 MB section but refused the big one (`0x80070057`); the
  pool then falls back to copies, as it did there. Why (a size limit of the
  driver's or the runtime's, suspected) is not known.
- **The first run without quarantine (`rtl-c2`, 2026-11-25) stopped the
  title about 10 s after the builder's first dispatch**: reads of
  0xffffffffffffffff at title+0x8f92a, +0x27c195d, +0x55ceb22, +0x52ecf93 on
  several threads, the addresses fxceless/victory-fork#346 reports for its
  unquarantined runs (the crash of fork issue #16), where the builder still
  read zeros. So it is not the zeros: something the builder writes into
  title memory, or when it lands there, is read by the title's code as a
  pointer of -1. Not looked into further (stopped there, as asked). Leads:
  the counters and sizes the title reads back from the builder (a wrong
  prefix sum gives -1), a structure cleared to -1 by one submission and
  filled by a later one while the CPU reads it in between (on the console
  the two may be one submission), the builder's wave64 programs in their
  32-lane forms.
- Cost with the builder on correct memory (`rtl-b1`, RTX 5080, quarantined):
  1.5-3.4 s a frame (median 2.2 s) against 0.8-1.2 s when it ran on zeros:
  0.3-1.3 s on the GPU (the builder and the traces walk real structures),
  0.8-1.6 s of copies (what the title writes into the 13.8 GB numbered), and
  33.5 GB private at the end with the PC at 0.9 GB free, 2.7 GB left to
  commit (three titles ran at once part of the time, a fault of the run
  script since fixed).
- The title's code stops in these runs: a write to 0 at title+0x23cf683
  40 s into the world (runs `rtl-a1`, `rtl-c1`, each right after a frame of
  17-21 s, the first frames numbering 13 GB of copies), an assertion at
  title+0x5149aec 6.5 minutes in (`rtl-b1`). The same worker threads (entry
  title+0x2215eca, code at title+0x23cxxxx-0x23dxxxx) asserted in `bvh-m5`
  (builder quarantined, before this work) and `wave64-merged-1` (builder
  off): not this work's alone; whether long frames or low memory bring it
  on is not known.
- In world frames 13 trace programs (`image_bvh`) are dispatched, 22
  indirect dispatches a frame, and they read title memory by address (they
  are the only programs outside the builder that do).
- One trace program does not translate yet (`dbdbf36298727135`, `a lane
  mask holding lanes elsewhere read as data`); it and the four made to
  translate on 2026-11-25 are bound in no run on record (see the map
  below).
- An access to a title page that has no host copy is lost (a read gives zero, a
  store is dropped).
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.
- Cost on the GPU is unmeasured.

## The builder's 53 stages

The structure builder makes 53 compute pipelines, each named for the module
of its program, in this order (the Leonida project's reading of the
builder, ubiquitarianism/leonida `docs/embedded_shaders.md`: the order of
its `CreateComputePipelineState` calls; #47 and #53 are one program made
twice). The module name is in each program's container (its `ILDN` part);
ours give every one of the 53 names below. A diagnostics build logs each
builder pipeline as it is made ("a pipeline of the ray-tracing structure
builder", debug level) with `#n` and the name, and the line saying the
builder stays off names the stages that have no host pipeline the same
way (`pipeline.rs`, `stage_name`). ConstructBVH4 is the one program of
the title with loads marked glc (bottom-up: the last child to arrive reads
its siblings' boxes), which read through globally coherent views since
2026-11-25 (`lower::COHERENT`).

| # | stage | program |
|---|---|---|
| 1 | InitPartitionedHeaders | `eaaf3a4f6c87b080` |
| 2 | PT_WriteOfflinePartition | `4f3227f524514cd8` |
| 3 | PT_WritePartitions | `ce2fc10ab6471ab8` |
| 4 | PT_WriteInstances | `be6862bb8ce8d9e9` |
| 5 | PT_LoadInstances | `0dd520d405264736` |
| 6 | PT_BeginPass | `0ddab4b63b1394e0` |
| 7 | ResetCounterValues | `3b90165a77d95cdf` |
| 8 | InitHeaders | `3cea4534bbc15632` |
| 9 | CopyForBVHUpdate | `c42a31951201f9a0` |
| 10 | ResetToIndexBuffer | `f94e5d8bf4e1cf05` |
| 11 | CopyCounters | `5c09eb42b7a3c362` |
| 12 | CalculateMortonCodes | `6f6a359d1166bb27` |
| 13 | CalculateMortonCodes64 | `c85822de2e41cfaa` |
| 14 | BitonicPreSortCS | `4b5aedc0e96b0770` |
| 15 | BitonicOuterSortCS | `198f6dfd2b81bcea` |
| 16 | BitonicInnerSortCS | `cb9647e77864cb3a` |
| 17 | BitonicPreSort64CS | `a63e2dfc25ba3155` |
| 18 | BitonicOuterSort64CS | `9205d2655bf8cc88` |
| 19 | BitonicInnerSort64CS | `894c91654720595f` |
| 20 | RadixReset | `bb55c842c391589f` |
| 21 | RadixCount | `14394a322f6dd5c2` |
| 22 | PrefixSum64 | `e95858837a9aa22d` |
| 23 | PrefixSum128 | `54b3e5465215e92e` |
| 24 | PrefixSum256 | `f6eb6498409ca974` |
| 25 | PrefixSum512 | `5e19e7c728d956df` |
| 26 | PrefixSum1024 | `39321a95223001ed` |
| 27 | PrefixSum2048 | `77360df21e12ea43` |
| 28 | PrefixSum4096 | `9fc111d3be79364f` |
| 29 | RadixAlloc | `e63d22c4def9ba6a` |
| 30 | RearrangeTriangles | `3df629ffc3d0a2a6` |
| 31 | RearrangeBVHs | `7bb5b1b91d283a28` |
| 32 | LoadInstances | `190fbf0ebe040169` |
| 33 | SplitInstances | `35e51bb27a463294` |
| 34 | LoadTriangles | `f6e47efa50226beb` |
| 35 | LoadProceduralGeometry | `eb89347fa4f5dc34` |
| 36 | ReloadTriangles | `5062bc7a48e842f8` |
| 37 | ReloadProcedurals | `db36ed4ffef76056` |
| 38 | PT_ConstructBVH4 | `93be497edd442293` |
| 39 | ConstructBVH4 | `5552dac6a2b7a1fd` |
| 40 | RefitBVH4 | `5279ae36796c31fc` |
| 41 | BuildBVHSplits | `f28a33a89eaa2caa` |
| 42 | BuildBVHSplits64 | `a197f50cd8481541` |
| 43 | FindTreelets | `ffd93c8a029ff016` |
| 44 | ResetKDOP | `5326ef52f27f5a41` |
| 45 | BuildKDOP | `8bb4592836034757` |
| 46 | BuildApexPointMap | `6b7cb8a6572efff1` |
| 47 | GetBVHCompactedSize | `162216b9cfd91aaf` |
| 48 | DecompressHeader | `4ddd6f9702fab2a7` |
| 49 | LeafRehydration | `5e68767498c57eb6` |
| 50 | Box16Rehydration | `caa78b8ca62bc3d6` |
| 51 | Box32Rehydration | `28918b7150a7aad5` |
| 52 | CopyAndCompactBVH | `b0fc38d36f25b863` |
| 53 | GetBVHCompactedSize | `162216b9cfd91aaf` |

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

### The builder's programs by stage (evidence)

The 53 pipelines the builder makes, in the order it makes them (from
ubiquitarianism/leonida `docs/embedded_shaders.md`; #47 and #53 are one
container made twice), with the hash our logs print (from each container's
debug name, `victory_shader::Container::debug_name`, read from the
shader-requests of our cache) and the `s_barrier`s in its code:

| # | Stage | Program | Barriers |
|---|---|---|---|
| 1 | InitPartitionedHeaders | `eaaf3a4f6c87b080` | 0 |
| 2 | PT_WriteOfflinePartition | `4f3227f524514cd8` | 0 |
| 3 | PT_WritePartitions | `ce2fc10ab6471ab8` | 0 |
| 4 | PT_WriteInstances | `be6862bb8ce8d9e9` | 0 |
| 5 | PT_LoadInstances | `0dd520d405264736` | 0 |
| 6 | PT_BeginPass | `0ddab4b63b1394e0` | 0 |
| 7 | ResetCounterValues | `3b90165a77d95cdf` | 0 |
| 8 | InitHeaders | `3cea4534bbc15632` | 0 |
| 9 | CopyForBVHUpdate | `c42a31951201f9a0` | 0 |
| 10 | ResetToIndexBuffer | `f94e5d8bf4e1cf05` | 0 |
| 11 | CopyCounters | `5c09eb42b7a3c362` | 0 |
| 12 | CalculateMortonCodes | `6f6a359d1166bb27` | 0 |
| 13 | CalculateMortonCodes64 | `c85822de2e41cfaa` | 0 |
| 14 | BitonicPreSortCS | `4b5aedc0e96b0770` | 12 |
| 15 | BitonicOuterSortCS | `198f6dfd2b81bcea` | 0 |
| 16 | BitonicInnerSortCS | `cb9647e77864cb3a` | 12 |
| 17 | BitonicPreSort64CS | `a63e2dfc25ba3155` | 12 |
| 18 | BitonicOuterSort64CS | `9205d2655bf8cc88` | 0 |
| 19 | BitonicInnerSort64CS | `894c91654720595f` | 12 |
| 20 | RadixReset | `bb55c842c391589f` | 0 |
| 21 | RadixCount | `14394a322f6dd5c2` | 2 |
| 22 | PrefixSum64 | `e95858837a9aa22d` | 0 |
| 23 | PrefixSum128 | `54b3e5465215e92e` | 0 |
| 24 | PrefixSum256 | `f6eb6498409ca974` | 0 |
| 25 | PrefixSum512 | `5e19e7c728d956df` | 0 |
| 26 | PrefixSum1024 | `39321a95223001ed` | 1 |
| 27 | PrefixSum2048 | `77360df21e12ea43` | 1 |
| 28 | PrefixSum4096 | `9fc111d3be79364f` | 1 |
| 29 | RadixAlloc | `e63d22c4def9ba6a` | 17 |
| 30 | RearrangeTriangles | `3df629ffc3d0a2a6` | 0 |
| 31 | RearrangeBVHs | `7bb5b1b91d283a28` | 0 |
| 32 | LoadInstances | `190fbf0ebe040169` | 0 |
| 33 | SplitInstances | `35e51bb27a463294` | 0 |
| 34 | LoadTriangles | `f6e47efa50226beb` | 0 |
| 35 | LoadProceduralGeometry | `eb89347fa4f5dc34` | 0 |
| 36 | ReloadTriangles | `5062bc7a48e842f8` | 0 |
| 37 | ReloadProcedurals | `db36ed4ffef76056` | 0 |
| 38 | PT_ConstructBVH4 | `93be497edd442293` | 0 |
| 39 | ConstructBVH4 | `5552dac6a2b7a1fd` | 0 |
| 40 | RefitBVH4 | `5279ae36796c31fc` | 0 |
| 41 | BuildBVHSplits | `f28a33a89eaa2caa` | 0 |
| 42 | BuildBVHSplits64 | `a197f50cd8481541` | 0 |
| 43 | FindTreelets | `ffd93c8a029ff016` | 0 |
| 44 | ResetKDOP | `5326ef52f27f5a41` | 0 |
| 45 | BuildKDOP | `8bb4592836034757` | 0 |
| 46 | BuildApexPointMap | `6b7cb8a6572efff1` | 0 |
| 47 | GetBVHCompactedSize | `162216b9cfd91aaf` | 0 |
| 48 | DecompressHeader | `4ddd6f9702fab2a7` | 0 |
| 49 | LeafRehydration | `5e68767498c57eb6` | 1 |
| 50 | Box16Rehydration | `caa78b8ca62bc3d6` | 0 |
| 51 | Box32Rehydration | `28918b7150a7aad5` | 0 |
| 52 | CopyAndCompactBVH | `b0fc38d36f25b863` | 0 |
| 53 | GetBVHCompactedSize | `162216b9cfd91aaf` | 0 |

So the "top-level stages at the very end" of `cap-bvh-m1` below are
`ResetToIndexBuffer`, `LoadInstances`, `SplitInstances` and
`CalculateMortonCodes64`, and the three prefix sums that needed
`lane_uniform` are `PrefixSum1024`, `2048` and `4096`.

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
   title memory by address that holds (`memory.rs`): it holds since the
   evening of 2026-11-25 (see Known gaps); what is in the way now is the
   title stopping in those runs and the frame time.
   *Evidence (run `rtl-d1`, builder off, 900 s through the opening into
   the room, 2026-11-25)*: the trace programs' dispatches ask for title
   memory by address 16 times a frame, and in 90 logged frames (outdoor
   shots, interiors, the room) not one lane of them touched a page by
   address: no fault, no page named, no copy numbered. With the builder
   off the traces never fetch a node: the structure they start from is
   not there (no root constant is a title address either). So the shipped
   static structures are not reached without the builder, and every
   traced term is "no hit". (The 1280x720 R11G11B10 target found zero at
   a frame's end in `rtl-c1` is written by indirect tile passes,
   44fdeb707f882b7d and 03c01507703d7449, whose tile classification
   2b17036bf3a1d615/f8a6133bfedc5759 runs; a frame's end shows only the
   last state of a target, which says nothing of what the pass wrote
   in between: not followed further.)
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

## Building the structures ourselves: what it would take

For the decision between making the title's builder path work and serving
the DLL's exports with a builder of our own (as ubiquitarianism/leonida
does; nothing of theirs has run against the title's traces in a world
frame). Known from public sources and their study; **inference** marked.

**What the layout is** (DagorEngine's public XDXR software traversal
header, checked by Leonida against 272,864 shipped streams and byte for
byte against the DLL's rehydration on 8 structures):

- a 64-byte header at the structure's start: flags (version 6 in the low
  16 bits; 0x80000000 bottom level, 0x10000 compressed, 0x20000 offline,
  0x1000000 dehydrated), size in 64-byte units less one, crc, element
  count, scene bounds, offsets of nodes, primitive remap, elements and
  parents, **the root node pointer at +0x30**, compression parameters;
- node pointers: type in bits 2:0 (0-3 triangle leaves, 4 BOX16, 5 BOX32,
  6 instance, 7 AABB), the 64-byte unit above; BOX32 128 bytes (4
  children, 4 boxes of 6 floats), BOX16 64 bytes (halves rounded
  outward), an empty slot a child of -1 with min > max;
- a 64-byte leaf: 4 vertices, geometry index and flags, base primitive,
  second primitive, a barycentric remap byte per leaf type;
- a 128-byte instance record (top-level leaf): object-to-world 3x4, id
  and mask, contribution and flags, the bottom level's root pointer with
  bit 31 for an identity rotation, the bottom level's address >> 8,
  world-to-object 3x4, instance index, parent;
- prebuild sizes from the layout: at most (3N - 2) / 4 inner nodes for N
  elements, header + parent table (a dword per 64-byte unit) + elements +
  nodes (+ one spare unit for BOX16), as Leonida's `XdxrLayout`.

Our traces find a structure the same way (`bvh.rs`: the descriptor's
base in 256-byte units, `rootNodePtr` read at +0x30, nodes at
`base * 256 + (ptr & ~7) * 8`), so a structure written in this layout at
the title's `DestAccelerationStructureData` is what they walk.

**What it would take here** (estimates for our tree):

1. The seven exports served by our own module instead of forwarded
   (`modules/bvh.rs` already decodes every description): 0.5 day.
2. Prebuild information from the layout formula, CPU only: 0.5 day.
3. Builds and updates on the card: one host compute program (HLSL
   compiled offline, or DXIL from Rust as we emit) reading vertices,
   indices and instance descriptions by title address and writing the
   header, leaves, nodes and parents at the destination's host copy; a
   Morton sort and a radix tree (Leonida: 0.17 ms per 1k triangles,
   5.5-6 ms per million on an RTX 5090); refit for `PERFORM_UPDATE`;
   copies and compaction by the header's size; postbuild sizes written
   where the title asks (its CPU reads them back: the copy back must carry
   them, which quarantine does not). 4-8 days with tests against a CPU
   reference.
4. Rehydration of the shipped static structures (dehydrated, offline
   built: leaves keep primitive references only, vertices in a leaf frame
   from `compressionParams`): rebuild leaves from the source geometry the
   description carries, bounds bottom-up, as Leonida's 550-line CPU
   reference does (byte-exact against the DLL on 8 samples); or keep the
   DLL's three rehydration stages (`DecompressHeader`,
   `LeafRehydration`, `Box16`/`Box32Rehydration`) for that call alone.
   3-5 days; a top-level instance over a compressed bottom level must fold
   the leaf frame into world-to-object (open at Leonida, unverified).
5. What it saves: the 53 programs and their 560-1,476 dispatches a frame,
   and most of the 13-15 GB of copies the builder's walks by address pull
   in (the traces would still read nodes by address, but only nodes).
6. What it risks: the title reading builder-internal data we would not
   write (counters, the partitioned `PT_` top-level path, the KDOP and
   apex-point data); the wrapper's log says which results the title asks
   for (postbuild types) but not what else its CPU reads.


- `crates/victory-shader/src/marks.rs`: how `translate --list` finds the
  programs of the chain.
- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory.
