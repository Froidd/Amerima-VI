# Amerima-VI roadmap

The plan for everyone working on this tree, people and Claude sessions
alike. **Read this first**, then `README.md`, `docs/architecture.md` and
`INTEGRATION.md`. Keep it current: when you finish, start or drop a task,
change its line here in the same pull request as the work.

Last full update: 2026-11-24.

## 1. Where we are

The title boots, runs its menus at 30 fps, loads the story and reaches the
world on our test machine (RTX 4060 8 GB, 32-lane waves only). The world's
geometry reaches the title's 2560x1440 G-buffer and can be put on screen
in false colour with `VICTORY_PRESENT_1440P`. It is not the final image,
nor lit, nor fast:

| Area | State |
|---|---|
| Boot, menus, intro video, saves | works, 30 fps |
| World entry | works with no input ~45-60 s after launch (existing profile) |
| Stability in the world | no device removal in 4-5 min runs with the settings below; longer runs not measured on this stack |
| Picture | **the title's own output is black in the world**: UI, subtitles and credits show, the 3D scene does not. The G-buffer is drawn; every lighting/HDR target stays zero (same as upstream #1317). `VICTORY_PRESENT_1440P` (diagnostic) shows the G-buffer under the title's UI |
| Speed in the world | 0.2-1 fps (1,000-5,000 ms per frame), about half of it copies of title memory |
| Shaders | `victory precompile` fills the cache: a warm run translates 0 shaders; the second warm run has 0 pipelines "being made" (driver compiles cached in the pipeline library) |
| Draws | 1,000-3,000 per frame; 500-2,300 dropped per frame (refused programs, indirect) |

### What this tree is

- `main` = mpDom's `pr/present-1440p-fallback` (`d6897fa`), which is
  r4tedx's tester integration branch (`92bc27b`, see `INTEGRATION.md`) plus
  the 1440p present fallback. Its base is upstream `d2a4bae`, **116 commits
  behind** upstream `main` (`ffe310e`).
- Our own commits on top: `victory precompile` (section 2); the 1440p
  fallback goes *under* the title's planes (it had hidden subtitles and
  title cards) and shows the G-buffer target most slot-0 draws went to,
  optionally of one format (`VICTORY_PRESENT_1440P=<28|29|87|91>`); this
  roadmap; `scripts/run-game.sh`.
- Upstream PRs carried by cherry-pick (they are based on `ffe310e`, so a
  plain merge drags in the 116 commits and conflicts): #1129, #1217,
  #1122, #1215 (only its `VICTORY_PROFILE` sampler and tests: this stack
  already wrote title memory without the region query), #1124 (adapted:
  `merge` also updates the snapshot). #1133 is left out: this stack has its
  own answer to both of its commits (the view heap's guard slot, and the
  console flow for wave64 programs on 32-lane hosts). Also #1094 (failed
  translations cached) and #1198 (title memory at computed addresses and
  BVH intersection: exposure and ray-traced programs translate now).
- `victory-fixes` is merged (heap slots that read as nulls of their kind,
  rectangle lists through a geometry shader, unordered access twins for
  depth targets with stencil, wave-wide VCC loops, mesh write maxima,
  empty over-limit indirect dispatches, and the `VICTORY_D3D12_ADAPTER`,
  `VICTORY_GPU_SERIAL`, `VICTORY_NULL_VIEW` diagnostics).
- Upstream commits between `d2a4bae` and `ffe310e` that this tree lacked
  are carried by cherry-pick (`-x` names each source): 51 commits, the HLE,
  loader, crash report, save and storage fixes, the shader lowerings
  (`s_bitcmp`, `v_cmp_class_f16`, the f16 conversions, `v_perm_b32`
  without INT64, `v_cmp_lg` as `olt | ogt`, zero for uninitialized SGPRs,
  StencilRef, per-sample PSV0), texture uploads before copies, and the CI
  workflow (clippy with `-D warnings` and the workspace's tests on pull
  requests and `main`). Checked by build, clippy, `cargo xtask policy` and
  the workspace's tests; **not yet run with the title**.
- Left out, because this tree already has them in another form: the
  watch range saturation, centroid position with conservative depth,
  `image_sample_o`, the gradient and cube samples, `VICTORY_ADAPTER` for
  the shader tests, the waterfall tests' lock. Left out as superseded by
  this stack: #1133, the heap guard, the barriers for LDS shared within
  one console wave. Left out as written for the copy-back loop this tree
  replaced: `nvidia-wave32`'s timing counters.
- Branches: `integration` = upstream `ffe310e` + those six PRs, merged
  plainly (kept for reference); `nvidia-wave32` = copy and copy-back timing
  counters (diagnostics) on upstream. Everything else is in `main`.

## 2. How to run and measure

### Build

```sh
export PATH="$HOME/.cargo/bin:$PATH"
nice cargo build --profile diag -p victory --features diagnostics -j 3   # target/diag/victory.exe
nice cargo test -p victory-gpu -p victory-shader -j 3
cargo xtask policy                                                      # before every push
```

### Precompile shaders (once per build)

The cache key includes the executable and the translation settings, so
every new build starts cold. Each run keeps the containers the title asks
for in `<cache>/shader-requests`; with the game closed, translate them all:

```sh
VICTORY_SHADER_LOOP_LIMIT=32 target/diag/victory.exe precompile --jobs 4
```

Same exe and same `VICTORY_SHADER_LOOP_LIMIT` as the runs. About 19,000
containers took 7 minutes with 4 threads on a 12-thread CPU. The first run
after it still compiles pipelines in the driver; the second starts warm.

### Run

```sh
VICTORY_GAME_DIR='C:\path\to\GTAVI' \
VICTORY_PRESENT_1440P=1 VICTORY_SHADER_LOOP_LIMIT=32 VICTORY_NO_WATCHDOG=1 \
scripts/run-game.sh "$PWD/target/diag/victory.exe" my-run 270
```

- The world starts about 45-60 s after launch without input when the data
  folder already has a profile (`%LOCALAPPDATA%\victory\data`). A fresh
  `VICTORY_DATA_DIR` goes through the first-boot screens, which need input
  (`VICTORY_KEYS`; on Legal Notices press Down to "Next", Enter alone loops).
- **Pitfall:** a save written by a run in the world makes the next scripted
  boot pick "Continue", which crashes about 40 s later at `+0x164a298`
  (upstream #841). Use a fresh data folder per measured run if that happens.
- Keep `VICTORY_D3D12_DRED` **off** unless you are chasing a device removal:
  it costs about 2.5x per world frame.
- Every new `victory.exe` invalidates the shader cache (its key includes the
  executable's hash): the first run after a build translates everything and
  is slower. **Compare warm runs only** (run each build twice, keep the
  second), and the same game phase: world lines only (`draws/frame` > 500).

### Reading a run

| Want | How |
|---|---|
| Frame time split | the `fps,` lines: preparing (copies, textures), GPU, copying back |
| Copy counters | `copies per frame` lines (diagnostics build) |
| Slowest GPU commands | `VICTORY_D3D12_DRED=1 VICTORY_GPU_TIMING=1`, then the `slow list command, X ms` lines (needs both variables) |
| CPU hot spots | `VICTORY_PROFILE=<ms>` (stack samples of every thread, printed every 5 s) |
| Pictures | `VICTORY_CAPTURE=<dir>` with `VICTORY_CAPTURE_FRAMES=1700,1750,...`; `VICTORY_DUMP_TARGETS=1` saves every render target of those frames |
| Runaway shader loops | `VICTORY_SHADER_LOOP_LIMIT=<n>`: if a lower `n` makes frames much faster, loops hitting the limit are the cost |
| Skip suspects | `VICTORY_SKIP_PIPELINES=<16-hex hash>,...` |

## 3. Working rules

1. **One title at a time per machine.** Use `scripts/run-game.sh`; it holds
   a lock. Never start `victory.exe run --execute` beside it.
2. **Share the CPU.** Build with `-j 3` at most when other work runs on the
   machine; one heavy job (a title run or a full build) at a time.
3. **Own cache per agent.** Each parallel agent sets its own
   `VICTORY_CACHE_DIR` (`...\victory\cache-<name>`) so translator changes do
   not mix.
4. **No game data in the repository**, ever: no logs, captures, shader
   binaries, hashes of game files beyond the 16-hex program hashes the log
   prints. `cargo xtask policy` must pass. Logs and captures stay in
   `VICTORY_RUNS_DIR` / `VICTORY_CAPTURE`, outside the tree.
5. **Branch per task**: `m<milestone>/<short-name>` (e.g.
   `m2/clear-gbuffer`), pull request into `main`, one task per PR. The PR
   text gives before/after numbers from warm runs (section 2) and says what
   was not checked.
6. **Upstream PRs come in by cherry-pick** of their own commits
   (`git rev-list --no-merges <their base>..pr-N`), never by merging their
   branch: they are based on `ffe310e`, this tree on `d2a4bae`. Note in the
   commit message what was adapted.
7. **Root causes, not hash-specific hacks.** A fix keyed on one shader hash
   is a diagnostic, not a fix.
8. **Tests:** add or extend a unit test with each change that has logic.
   Shader tests run on every adapter in the machine; on a PC with an Intel
   iGPU, the `split_tests` and `lane_read_loop_tests` fail on that adapter
   (known, see M0-4); check that a failure is not on the target GPU.
9. Code style: the existing one (dense doc comments in the project's voice,
   `shortcut:` comments for known limits). Commits end with the
   `Co-Authored-By` line of the agent that wrote them.

## 4. Direction: one memory for CPU and GPU

The console has **one memory** that the CPU and the GPU share. VIctory
imitates it by copying: title memory goes into host buffers before every
submission (`shadow.rs`, `watch.rs`) and what shaders wrote is diffed and
copied back after it. That bridge is most of our frame time (copies,
write-watch queries, snapshot compares, page faults), forces every
submission to run alone, and is a correctness hole: buffers read through
directly indexed heaps keep what their first use copied, so data the GPU
reads indirectly can stay stale or zero, one candidate for the black,
unlit world.

**The plan is to remove the bridge**: open title memory as D3D12 heaps in
place and let the GPU read and write it directly, as XCL does (ivall/xcl
`gpu/uma.rs`, `OpenExistingHeapFromAddress`). This is the UMA milestone
below; it goes before the speed work of M3, which it mostly replaces.

What is known:
- Upstream #407 (the design), #880 (a `VICTORY_ZERO_COPY` prototype on the
  testers tree: in-place reads worked in a probe, but on the title the
  loading screen never finished), #1147 (measured on RTX 5080, RTX 4070 Ti
  and UHD 770: works through a physical page table; sections must be
  `SEC_COMMIT`, not `SEC_RESERVE`, and at most 4095 MB each; bandwidth is
  system memory's, as for our copies today).
- `OpenExistingHeapFromAddress1` takes a sub-range;
  `OpenExistingHeapFromFileMapping` takes xmem's physical-page sections.
- Textures still need detiling (console tiled layouts), so they keep a host
  copy at first; buffers are the target.
- Check XCL's licence before reusing any of its code; the idea and the
  measured constraints are free to use.

| ID | Task | Done when | Status |
|---|---|---|---|
| UMA-1 | Read #407, #880 (and why its loading stalled), #1147, XCL `gpu/uma.rs`; write the design here: which title allocations become in-place heaps, how aliases and remaps are handled, how synchronisation replaces copy-back | design section merged | todo |
| UMA-2 | xmem: title GPU memory as `SEC_COMMIT` sections of at most 4095 MB, opened once as heaps | a probe test on the host passes; no change to the title's view of memory | todo |
| UMA-3 | Buffers: placed buffers over those heaps instead of shadows; refresh, snapshot and copy-back skipped for them | the loading screen completes and the world is reached | todo |
| UMA-4 | Directly indexed heaps read current data (the stale-buffer hole is gone) | world lighting targets not all zero, or proved unrelated | todo |
| UMA-5 | Submissions no longer wait for copy-back: overlap CPU and GPU (#595) | frame time below the sum of its parts | todo |

## 5. Milestones

Each task has an ID, an owner (fill in when you take it), and a done
criterion. Status: `todo`, `doing (<who>)`, `done (<PR>)`, `dropped
(<why>)`.

### M0. A tree everyone can build, test and measure

Goal: shared ground before parallel work.

| ID | Task | Done when | Status |
|---|---|---|---|
| M0-1 | Merge the cherry-picked upstream PRs (section 1) | merged into `main` with build, tests and a warm world run | done |
| M0-2 | Bring in upstream `main` (`d2a4bae..ffe310e`, 116 commits) | one merge commit; conflicts resolved toward this stack's wave64/console-flow design; tests pass; a warm world run is no worse | todo |
| M0-3 | Cache failed translations (upstream #841, #1089, #1094: ~400 programs re-failed every run, 2-3 s each) | a warm run translates 0 programs | done (#1094 carried, plus `victory precompile`) |
| M0-4 | Shader tests pick the adapter (`VICTORY_TEST_ADAPTER=<name part>`), default: skip software and integrated adapters when a discrete one exists | `cargo test -p victory-shader` green on a PC with an Intel iGPU + NVIDIA | todo |
| M0-5 | A scripted world-entry run that always works: fresh data folder + `VICTORY_KEYS` sequence through first boot | `scripts/` has it; three runs in a row reach the world | todo |
| M0-6 | Port the copy-back and copy timing counters from `nvidia-wave32` (copy steps, refreshes, copy-back compare/pieces) | counters in the `copies per frame` line on `main` | todo |

### M1. Stable in the world

Goal: 30 minutes in the world without a device removal or title crash.

| ID | Task | Done when | Status |
|---|---|---|---|
| M1-1 | Measure: three 30-minute runs on `main`, note every device removal (with `VICTORY_D3D12_DRED=1` only for the runs that need it) | crash/TDR list with frame, command and pipeline in an issue | todo |
| M1-2 | Compute `8bbcbda6008eaa37` (ExecuteIndirect, max count 1): 300-640 ms per dispatch, several per frame, measured on upstream `ffe310e`; likely the 8 s submission (TDR) of our first run | re-measured on `main`; if still slow, root cause (loop, indirect args, wave64) found and fixed | todo |
| M1-3 | Mesh draws at a constant ~110 ms each (`a56a584996afb040`, `04b9be3756e8f41c`, `a26422c01dcf5612`, `5a801f1f568c7abd`): a loop to the cap? | re-measured with loop limit 32; if still slow, fixed in the translator | todo |
| M1-4 | Spin-wait loops: evaluate upstream #452 (own limit for spin loops) against the global `VICTORY_SHADER_LOOP_LIMIT=32` | the default build is stable without the environment variable | todo |
| M1-5 | Title crash `+0x164a298` when continuing a save (upstream #841, Peppacodes) | Continue loads into the world and stays | todo |
| M1-6 | Title crashes seen by others after ~3.5-14 min: `+0x23cf683` write 0x0 (#841, bailu12300), breakpoint `+0x5149aec` (#841, likecrank) | reproduced or ruled out on `main` | todo |

### M2. The real picture

Goal: the title's own final image on screen (lit, tone-mapped, upscaled),
without `VICTORY_PRESENT_1440P`.

| ID | Task | Done when | Status |
|---|---|---|---|
| M2-0 | **Lighting never runs**: every lighting/HDR target stays zero (here and upstream #1317). On a 32-lane host, 21 of the 25 tiled lighting/shadow and classify programs are refused (`console wave64 lanes in a group of more than 64 threads`; hashes in upstream #841). Emulate a wave64 group of several waves on 32-lane hardware (Leonida's `--wave64-emulate`, GPL-3.0: two halves exchanging through group memory), and use its `wave64_halves.py` analysis, which proves many wave64 programs exact on 32-lane waves without any emulation | the lighting targets have content in a target dump | todo |
| M2-1 | **Colour targets not cleared between frames**: models stay after a camera cut while depth is right. Find whether the title clears its G-buffer (`ClearRenderTargetView`, a compute clear, or a fast clear through DCC/CMASK metadata that VIctory does not emulate) or relies on full coverage (sky/far draws that are dropped here) | the cause named with evidence (log of clears per 1440p target per frame); fixed, or the dropped full-coverage draws listed | todo |
| M2-2 | The 1440p → 3840x2160 step writes nothing (upstream #841): the upscale, temporal resolve, composite and tone-map programs translate (r4tedx's census), so look at their inputs, descriptors and dispatch dimensions | the 4K target has the scene in a capture | todo |
| M2-3 | Shadow term: 19 of 20 cascade-shadow tiled render and 6 of 11 classify programs refused on 32-lane hosts (`console wave64 lanes in a group of more than 64 threads`); hashes in upstream #841 (r4tedx) | translated through the console flow, or another form for groups of several console waves | todo |
| M2-4 | Exposure: `23d507cbb6a22e86`, `b0095eb50222e808` were refused with `an address not from a root parameter` | they translate since #1198 was carried; check they run in the world | doing |
| M2-5 | Ray-traced passes: make them run with every ray missing (LooperSalty's `VICTORY_RT_MISS` idea in #841) so what follows them gets inputs | RT producers run; no new device removal | todo |
| M2-9 | The `victory precompile` summary line prints stray spaces (a string continuation) | one clean line | todo |
| M2-6 | Untranslated programs census on `main`: count per reason from a warm world run, then take reasons in order of dropped draws (on upstream we saw: SGPR address not a root parameter, scalar memory read as data, structured buffer of unknown stride, `image_gather4_l`, 64-bit image atomics, untracked lane masks, `image_sample_d_cl`) | the census table in an issue, each reason linked to its task or upstream PR | todo |
| M2-7 | Candidate upstream PRs for M2-6, evaluate and cherry-pick: #1127 (64-bit image atomics), #1148 (image atomics), #1221 (constant masks in `v_cndmask`), #1130 (descriptor read only as data), #1103 (`s_buffer_load_dword` as data), #1182, #1170, #1176, #1152 (no blending on integer targets), #1150 (depth bounds), #1160 (multi-argument ExecuteIndirect) | each either in, or dropped with the reason | todo |
| M2-8 | Textures: render-target metadata planes (README "Needs"), #1210 (upload a host-copied texture again once the title writes it), #1135 (detile only changed subresources) | evaluated; the ones that change the picture are in | todo |

### M3. Speed

Goal: 5 fps in the world, then 15, then 30. Measure with warm runs.

| ID | Task | Done when | Status |
|---|---|---|---|
| M3-1 | Pipelines "being made": 500-1,800 draws dropped per frame while shaders translate and pipelines compile | the second warm run after `victory precompile` has 0 "being made". Left: precompile could also make the pipelines, so the first warm run is clean too | done (precompile) |
| M3-2 | Copy steps: ~8,000 tiny title copies per frame (~5 MB), 190-270 ms, cost per call (`committed()` VirtualQuery, guard lock, system call) | under 30 ms per frame | todo |
| M3-3 | Refreshes: 90-430 ms per frame, of which `GetWriteWatch`/guard asking 60-190 ms and copying with 2k-35k page faults; 100k-500k page faults per frame overall | under 50 ms per frame; page fault source named | todo |
| M3-4 | Copy-back: ~500 MB compared per frame against the snapshot to find ~6 MB the GPU wrote; consider a GPU-side dirty mask (the `shadow.rs` shortcut) or a parallel compare (3 threads at most) | under 50 ms per frame | todo |
| M3-5 | CPU and GPU still run one after the other: evaluate upstream #595 (asynchronous submissions on a fence timeline) | frames overlap; frame time below the sum of its parts | todo |
| M3-6 | GPU time 200-700 ms per frame: per-command timing on `main`, then the top programs (M1-2, M1-3 first); shadow buffers live in system memory (L0), so the GPU reads title data over PCIe: measure what moving hot read-only buffers to VRAM would save | top 10 commands listed with causes; GPU under 100 ms | todo |
| M3-7 | Translation speed: upstream #1180 (opcode name once, -4..8 %), and failure caching (M0-3) | cold run reaches the world as fast as a warm one ± 20 % | todo |

### M4. Playable

| ID | Task | Done when | Status |
|---|---|---|---|
| M4-1 | Character control confirmed (pad and keyboard stand-in pad; upstream #1157 mouse camera) | walk and turn the camera in the first mission | todo |
| M4-2 | Audio in the world: reverb is silent (README), Opus checked against the title | world sound complete to the ear | todo |
| M4-3 | HUD and overlay planes over the real picture | HUD visible over the 4K image | todo |
| M4-4 | Saves: Continue works (M1-5), save and load in the world | a save made in the world loads | todo |
| M4-5 | Release build defaults: the environment variables we need today become defaults or are no longer needed | `victory.exe run <exe> --execute` alone gives the M2 picture | todo |

### M5. Beyond one machine

| ID | Task | Done when | Status |
|---|---|---|---|
| M5-1 | AMD check (RDNA2/3): the upstream test machine is an RX 6700 XT | a run report on AMD | todo |
| M5-2 | Low VRAM (8 GB): texture budget, upstream issue #737 (mip drop) | no out-of-memory on 8 GB | todo |
| M5-3 | Series S mode (`--console series-s`) | world reached | todo |
| M5-4 | Proton/Linux reports (upstream #994, #1121): keep an eye, no work here unless asked | — | todo |

## 6. Parallel work without stepping on each other

Run at most four sessions at once, each in its own git worktree and its
own `VICTORY_CACHE_DIR`, taking tasks from different lanes:

| Lane | Tasks | Files mostly touched |
|---|---|---|
| A. Shader translator | M1-2, M1-3, M2-3, M2-4, M2-6, M2-7 | `crates/victory-shader/` |
| B. Title memory (one memory) | UMA-1..UMA-5, then what is left of M0-6, M3-2..M3-4 | `crates/victory-gpu/src/{shadow,watch,host,texture}.rs` |
| C. Picture path | M2-1, M2-2, M2-5, M2-8, M4-3 | `crates/victory-gpu/src/{draw,list,queue,capture,resource}.rs` |
| D. Integration and stability | M0-2..M0-5, M1-1, M1-4..M1-6, M3-1, M3-5, M3-7 | build, tests, `pipeline/`, `scripts/`, merges |

M0-2 (upstream merge) touches everything: do it alone, before the lanes
start, or freeze the other lanes while it lands.

## 7. Measurements on record

Numbers to compare against. Machine: RTX 4060 8 GB, 12 threads, Windows 11.

| Build | World ms/frame | Preparing | GPU | Copy-back | Notes |
|---|---|---|---|---|---|
| upstream `ffe310e`, diagnostics, no DRED | 1,100-2,800 | 330-1,420 | 130-1,400 | 110-640 | 82 compute pipelines refused (fixed by #1129's larger worker stack); TDR once (8 s submission) |
| upstream + 6 PRs (`integration`) | 840-1,860 | 230-980 | 200-770 | 90-240 | 0 pipelines refused |
| `main` before M0-1, warm cache | 2,525 | 1,583 | 485 | 427 | `VICTORY_PRESENT_1440P` shows geometry |
| after M0-1 (cherry-picked PRs), warm cache | 2,378 | 1,352 | 498 | 506 | no device removal in 4.5 min |
| + #1094, #1198, precompile, second warm run | 1,000-5,000 | n/a | n/a | n/a | 0 translations, 0 pipelines being made; 1,000-3,000 draws per frame; title output black (lighting) |

Spikes from ~1,000 to over 2,000 ms came from the GPU (single commands of
300-640 ms, M1-2) and from preparing; the 5-second averages hide them, so
read per-command timing for spikes.

## 8. Where others are

From upstream issues #841, #940, #1117 and the community tracker at
portwatch-vi.xyz (self-reported, not verified):

- Same false-colour world on RTX 3060 Ti, 3080, 4060 Ti, 5060 Ti, 5080 and
  RX 6750 XT with this stack and `VICTORY_PRESENT_1440P`.
- LooperSalty (RTX 4070 Super): 2.3-2.5 fps in the world from host-side
  changes only (#1215 and a thread pool for snapshot, compare and hashing).
- A private effort (CGBJ, built on VIctory plus XCL work) claims the player
  moving in flat, unlit colours at ~4 fps.
- Leonida's continuation (ubiquitarianism/leonida, GPL-3.0): `docs/gbuffer.md`
  (the G-buffer layout: mrt0 albedo, mrt1 octahedral normals, mrt2
  material, mrt3 flags and IDs, mrt4 motion), `docs/design.md` (measured
  RDNA2 instruction semantics, a reference for translator bugs),
  `tools/wave64_halves.py` and `tools/wave64_emulate_opt.py` (M2-0).
- Other projects: XCL (ivall/xcl; all programs to HLSL), Leonida forks
  (SPIR-V route), OpenScarlett. Before reusing code from any of them, check
  its licence is compatible with GPL-3.0-or-later and credit it.
