# Amerima-VI roadmap

The plan for everyone working on this tree, people and agent sessions
alike. Agents start at `AGENTS.md`; everyone else here, then `README.md`
and `docs/architecture.md`. Keep this file current: when you finish, start
or drop a task, change its line here in the same change as the work.

Last full update: 2026-11-24.

## 1. Where we are

Since 2026-11-24 this tree is **fxceless's victory-gta6**
(github.com/fxceless/victory-fork, first published as victory-gta6;
GPL-3.0-or-later: upstream VIctory at
`ffe310e` plus its own work) with this repository's tools on top.
`README.md` has that fork's status table and the list of what it changed.

On our test machine (RTX 5080 16 GB, 32-lane waves only; Windows 11), plain
runs of this tree on 2026-11-24:

| Area | State |
|---|---|
| Boot, menus, intro video, saves | works, 30 fps |
| World entry | the loading art and the opening render with the title's own picture: sky, clouds, the far skyline |
| First room of play | whole after the whole opening since the guards cover every view of the title's pages (one run; P-3); a face that showed another texture's picture is right in the same run |
| Light in shadow | missing: what the sun does not hit is black (most of the ground in the opening shots) |
| Speed in the world | 2-4.5 fps since 2026-11-25 (230 ms a frame in the first room, 250 in the shots of 6,000 draws, about 450 ms in the first ones, with the relay on by default; section 5); 1,000-6,000 draws per frame, 320-440 dropped |
| Shaders | offline (`VICTORY_HOST_WAVE=32`), 2 of the 19,108 containers the world asked for do not translate (72 on 2026-11-24); 26 wave64 programs run in an approximate form, 50 in the proved wave-wide form |
| Stability | no device removal in two runs of 7 to 8 minutes; longer runs not made |

### What this tree is

- `main` = victory-gta6's `main` (`1684989`), merged so that its tree
  replaced ours (the merge after tag `pre-fxceless-base`). The two trees had
  forked from different bases and grown two implementations of most of the
  same things; a merge by file conflicted in 33 files across both back ends.
- Ours, carried onto it by cherry-pick (`-x` names each source): failed
  translations cached, `victory precompile` with the containers each run
  asks for kept in `<cache>/shader-requests`, `VICTORY_D3D12_ADAPTER`,
  `VICTORY_NULL_VIEW`, this roadmap, `AGENTS.md` and `scripts/run-game.sh`.
- From victory-gta6's open pull requests (261 on 2026-11-25, from dozens
  of accounts, none reviewed there), the correct, tested and self-contained
  ones outside the areas in progress, by cherry-pick (`-x`, the PR number in
  each message, what was adapted): system API and loader fixes, command
  line and capture diagnostics, GPU back-end fixes (barriers, null and
  oversized constant views, queue release, pipeline library saves) and
  translator fixes with their card tests. Each was read before it was
  built; dependency, build-script, CI and script changes were refused.
- The old tree is tag `pre-fxceless-base`: r4tedx's tester integration
  branch with the wave64 console flow, the 1440p present fallback and our
  work on it. Nothing there is needed to build or run this tree; look there
  only for history.
- Remotes worth having: `origin` (this repository) and `fxceless`
  (`https://github.com/fxceless/victory-fork.git`), whose `main` we follow.

## 2. How to build, run and measure

### Build and check

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --profile diag -p victory --features diagnostics -j 6   # target/diag/victory.exe
cargo test --workspace -j 6
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo xtask policy                                                  # before every push
```

CI (`.github/workflows/ci.yml`) runs both clippy lines and the tests on
pull requests and on `main`. `cargo xtask install-hooks` installs the
asset-policy check as a pre-commit hook.

### Configure

Copy `victory.example.toml` to `victory.toml` (git-ignored) and set
`game_dir`, `cache_dir` and `data_dir` to folders **outside** the
repository; `victory config` shows what is resolved. `VICTORY_GAME_DIR`,
`VICTORY_CACHE_DIR` and `VICTORY_DATA_DIR` take precedence.

### Run

```sh
VICTORY_GAME_DIR='C:\path\to\the-title' \
scripts/run-game.sh "$PWD/target/diag/victory.exe" my-run 420
```

The script runs the title for the given seconds, stops it and keeps the
log as `<runs dir>/<name>.txt` (`VICTORY_RUNS_DIR`, default
`$TEMP/victory-runs`; outside the repository). It takes a machine-wide
lock (one title at a time; a lock whose script is gone is taken over) and
stops only the title it started.

- The start screen waits for a button: the script presses Enter at 12, 20,
  30 and 45 s (`VICTORY_KEYS`, diagnostics builds; set it to override).
  With an existing profile in the data folder the world then starts about
  two minutes after launch on a warm shader cache.
- A fresh data folder goes through the first-boot screens, which need
  input (`VICTORY_KEYS`).
- **Pitfall:** a save written in the world makes the next boot pick
  "Continue"; others report a crash about 40 s later (upstream #841). If a
  run dies there, use a fresh data folder.
- **The opening writes that save itself**, about half a minute into the
  world (a third container under the data folder's `saves`, beside the
  profile's settings and its player container). From then on a boot skips
  most of the opening: its last shot and the room after it come some five
  minutes sooner, after a loading screen and not after three minutes of
  other shots, and bugs that need the whole opening do not show. For the
  whole opening, run on a copy of the data folder without that container
  (`VICTORY_DATA_DIR`); the run writes it again.
- `VICTORY_SHADER_LOOP_LIMIT=32` for long runs: others report device
  removal without it on some cards. It is part of the shader cache key.
- **The smaller console's profile**: `VICTORY_CONSOLE=series-s` (read by
  `victory run` when `--console` is not given; default `series-x`). The
  title then renders at a lower internal resolution with lighter settings.
  It works only with the known build's code patches (`victory-game`,
  `KNOWN_BUILDS`; the log's `title patch` lines): both functions that pick
  the upscaler return the title's own, where a Series S would pick FSR 4,
  whose frames are black here (fxceless/victory-fork#798). A run makes them
  on this profile only: on the default one they turn everything out of the
  sun black (S-12). `VICTORY_TITLE_PATCHES=0` leaves them out, `=1` makes
  them on either profile. The profile may ask for
  programs a Series X run never did: precompile from its own
  `shader-requests` after a first run.

### Shader cache

The cache key includes the executable and the translation settings, so
every new build starts cold and translates while the title waits. Each run
keeps the containers the title asks for in `<cache>/shader-requests`; with
the title closed, translate them all into the cache:

```sh
target/diag/victory.exe precompile --jobs 6
```

Same exe and same translation settings (`VICTORY_SHADER_LOOP_LIMIT`, the
wave switches) as the runs. Refusals are cached too. A session that does not
touch `victory-shader` can keep its translations across its builds with
`VICTORY_SHADER_CACHE_TAG=<text>` (diagnostics builds; set it for the
precompile and for every run): the key is then the text, not the
executable, and whoever sets it vouches that the translator has not
changed. The offline census of
what does not translate, without a title run:

```sh
target/diag/victory.exe translate --list --jobs 6 <cache>/shader-requests > <a file outside the repository>
```

`victory shader-info --disasm <file>` prints one container's layout and
its decoded code. A request file's name starts with the 16 hex digits the
logs print for its program.

### Reading a run

| Want | How |
|---|---|
| The same, live | `VICTORY_OVERLAY=1` (`2` more lines; `0` never): an overlay over the title's window with the `fps,` line's numbers, the card's and the process's memory, the relay and warnings, redrawn four times a second; F10 shows or hides it, Shift+F10 switches the lines (`crates/victory-gpu/src/overlay.rs`). A window of its own: the frame captures do not contain it, a screenshot of the desktop does. Seen over the opening's credits in run `overlay-1` (2026-11-25, `VICTORY_OVERLAY=2`, 420 s); its cost on frame time is not measured (it was on for the whole run) |
| Frame time split | the `fps,` lines: preparing (copies, textures), GPU, copying back; draws and drops per frame |
| Refused programs | `shader does not translate` lines (reason and program hash) |
| Dropped work | `dropped N/frame without a host pipeline` lines, by program |
| Ray-tracing programs | offline: the `marks:` lines of `translate --list` (the ray test and where its nodes are, a spilled user-data table, title memory by address; `victory_shader::marks`) |
| Approximate wave64 programs | `dispatch of a wave64 program translated approximately` lines, once per program; the last one's `programs=` is how many the run dispatched. Offline: the `wave64` lines of `translate --list` (form per program, the approximate ones by what keeps them from an exact form) |
| Per-pipeline GPU time | `VICTORY_GPU_TIMING=1`: the 20 slowest pipelines ranked (ms a frame, share, commands, longest, kind) after the sums by kind; each list runs alone, so compare its pipelines, not its frame time |
| Device removal | `VICTORY_D3D12_DRED=1` names the commands that ran; costly, keep it off otherwise |
| Pictures | `VICTORY_CAPTURE=<dir>`: frames whose number is a power of two; `VICTORY_CAPTURE_FRAMES=<n,...>` named frames; `VICTORY_CAPTURE_WORLD=1` frames counted from the first frame of 500 draws or more, `VICTORY_CAPTURE_WORLD_ALSO=<n,...>` more of those; `VICTORY_CAPTURE_BUSY=<n,...>` the frame after the nth frame of 500 draws or more (the opening's loading screens run at 30 fps for a time that changes from run to run, so only this count finds a shot again: the room after the opening is at about 150 to 290, play from 240 to 320); a file named `now` put in the capture folder captures the next three frames; `frame-<n>-ops.txt` lists the frame's passes |
| What indirect draws ran | `frame-<n>-args.txt` beside the listing: the record each indirect draw and dispatch read (group or vertex counts), as title memory holds it at the frame's end |
| Whether a pass read old bytes | `VICTORY_STALE_CHECK=1` with listed frames: `frame-<n>-stale.txt`, the ranges whose host copy is not title memory's bytes right after it was brought up to date |
| Every render target | `VICTORY_DUMP_TARGETS=1` with the frames above |
| What a program reads and writes in title memory | `VICTORY_PEEK=<16-hex hash>,...` (`peek.rs`): every `VICTORY_PEEK_EVERY`-th frame (8), the first 256 bytes of each buffer a listed program's dispatch names, as title memory holds them; what it writes again 1-4 frames later (whether and when a GPU result reached title memory) |
| Whether the title reads what we copy back | `VICTORY_BACK_CENSUS=1` counts, `=2` adds the trap (`census.rs`; the trap not with `VICTORY_READ_TRAP` or title memory in place): a `copied back per frame` line after each frame line (bytes put back by the destination's memory as the title allocated it, write-combine or not; by view; by the copy they come from; how many changed title memory; the refreshes' echo of our own bytes; what the census cost) and every 30 lines a summary since the start (with `=2`, of sampled 64 KiB blocks: read by 1/4/16/64 presents after our last write, written only, untouched for 64 presents and how often we wrote them meanwhile; by class; the ten ranges with the most bytes; the title code that read them). One block written back in `VICTORY_BACK_CENSUS_N` (8) is made inaccessible until its first access, at most `VICTORY_BACK_CENSUS_MOST` (1,024) at a time |
| Whether the CPU touches what the GPU wrote | `VICTORY_READ_TRAP=1` (`readtrap.rs`): the title pages of each texture of 8 MiB or less the host GPU writes (whose contents never go back to title memory) are made inaccessible once; the first access logs a `read trap:` line (read or write, the instruction's module and offset, thread, texture); with `VICTORY_PEEK`, the written ranges are watched again after every access |
| Skip suspects | `VICTORY_SKIP_PIPELINES=<16-hex hash>,...` |
| Whether black is a missing texture | `VICTORY_MISSING_TEXTURES=magenta`: null 2D texture views read magenta; a surface that turns magenta sampled a slot with no texture, one that stays black is black for another reason. The frame lines' `textures picked by index, the passes` say where the queue of such slots stops |
| Another adapter | `VICTORY_D3D12_ADAPTER=<part of its name>`, `VICTORY_D3D12_WARP=1` (software) |

The tree reads about 140 `VICTORY_*` switches. Each is described in a
comment where it is read (`grep -rn VICTORY_NAME crates apps`); most are
diagnostics or experiments that are off by default. The ones that change
speed or the picture and are **off by default**: `VICTORY_INPLACE` (title
memory in place), `VICTORY_WIDE_BACK`, `VICTORY_WIDE_REFRESH`,
`VICTORY_CARD_WINDOWS_MB`, `VICTORY_BVH_BUILDER` (ray tracing). On by
default with a switch back: `VICTORY_RELAY=0` (submissions sent to the card
without a wait for each and landed by a thread of ours, since 2026-11-25:
late wait at stage 3 and the relay at stage 2; `1` the relay's first stage,
`VICTORY_LATE_WAIT` another late-wait stage; with it the relay's fetches on
a copy queue, `VICTORY_RELAY_COPY_QUEUE=0`, and table constants that
flights write filled on the card, `VICTORY_FILL_ON_CARD=0`),
`VICTORY_CARD_BUFFERS=0` (title buffer copies
of `VICTORY_CARD_BUFFERS_MIN_MB`, 1, or more on the card, up to
`VICTORY_CARD_BUFFERS_MB`, 1024), `VICTORY_MAPPING_RANGES=0` (texture
reads and remappings wait for each other only where their bytes meet),
`VICTORY_INDIRECT_WINDOW=0` (indirect draws that walk an argument buffer
read records clamped a window at a time, S-8), `VICTORY_INDIRECT_CARD_BUDGET=0`
(the clamp's budget in the card's memory, S-8), `VICTORY_SLOT_TABLES_CARD=0`
(the tables by view heap slot in the card's memory the CPU writes, where
the device has it, S-10), `VICTORY_WAVE_WIDE=0` (the wave-wide form of wave64 programs, on since
2026-11-25 where `emit/bitcode/converge.rs` proves its barriers, as the
other wave64 forms that add barriers; `=1` the unproved forms).
`VICTORY_SHADER_OPT=0` turns the shader clean-up passes off.

## 3. Working rules

1. **One title at a time per machine**, through `scripts/run-game.sh`.
2. **Share the CPU**: `-j 6` at most while other work runs; no heavy build
   during a run you mean to measure.
3. **Own cache per parallel session** (`VICTORY_CACHE_DIR`), so
   translations of different builds do not mix; copy `shader-requests`
   beside it to precompile.
4. **No game data in the repository**, ever: no logs, captures, shader
   binaries or dumps; only the 16-hex program hashes the logs print.
   `cargo xtask policy` must pass; see `docs/asset-policy.md`.
5. **Branch per task**, merged into `main` when it builds, passes the
   checks of section 2 and a title run is no worse. Say in the commit what
   was measured and what was not.
6. **victory-gta6 and upstream come in by merge or cherry-pick** of their
   own commits (`git fetch fxceless`); note in the message what was adapted.
7. **Root causes, not hash-specific hacks.** A fix keyed on one shader hash
   is a diagnostic, not a fix.
8. **Tests** with each change that has logic. Shader tests run hand-written
   console code on the hardware adapter (`crates/victory-shader/src/emit/*_tests.rs`).
9. **Code style**: the existing one: dense doc comments that say what and
   why in plain words, `shortcut:` comments where the code approximates the
   console. Commits end with the `Co-Authored-By` line of the agent that
   wrote them.
10. **Credit**: victory-gta6, VIctory and XCL are credited in `README.md`;
    check a project's licence against GPL-3.0-or-later before taking code.

## 4. What is open

Status: `todo`, `doing (<who>)`, `done`, `dropped (<why>)`. Take a task by
putting your name on it.

### Picture

| ID | Task | Done when | Status |
|---|---|---|---|
| P-1 | **Light in shadow.** The title's ray-traced bounce light and its ray-traced lamp and sun shadows do not run, so what the sun does not hit is black. `docs/fork-ray-tracing.md` says what the title does and what is built (`VICTORY_BVH_BUILDER`, off by default: 59 of 64 trace programs translate, nothing is lit by them yet). Since 2026-11-25 all 53 builder programs have host pipelines and the builder runs (quarantined, no device removal). Title memory by address no longer runs out of copies (8,191; the world numbers 3,000-3,800, 13-15 GB of host memory) and readers no longer declare every copy written (frames 4.7-6.2 s to 0.8-1.2 s with the builder on), Since the evening of 2026-11-25 every page a shader can reach by address has its entry before a shader runs (`memory.rs`, "Every page ahead": a view's page through the long view's copy of the same bytes, every page of every view as it is mapped, every committed window of a private GPU block): quarantined run `rtl-b1` found 1 title page empty in the first frame, 1-5 in six later frames (covered since by following views at submission), 0 in the others, against 764-819, 110-386, 0-46 before; 13.8 GB of copies as before, but in the first world frame. Stores mark their page (`emit/store_marks.rs`, after fxceless/victory-fork#346); unquarantined the page pool is read in place (its section made committed, opened as a heap: no copies of the 6.2 GB long view). Cost on correct memory: 1.5-3.4 s a frame (0.3-1.3 s GPU, 0.8-1.6 s copies). Open: the title's code stops 40 s to 6.5 minutes into the quarantined runs (worker threads also seen asserting without the builder); the first run without quarantine (`rtl-c2`) stopped the title 10 s after the builder started, reading pointers of -1 at the addresses fxceless/victory-fork#346 reports (so not the zeros: something the builder writes back); the big pool section was refused as a heap there; no traced light seen yet (a texel census of dumped textures now says what each holds). Since 2026-11-25 (rt2): `DispatchX` flag 0x20 is taken as thread counts (`USE_THREAD_DIMENSIONS`; the builder's four inline dispatch packets, found by ubiquitarianism/leonida, read as fxceless/victory-fork#646 does): such a dispatch had launched a group's size times too many threads, writing past the builder's arrays into title memory, the likeliest source of the -1 pointers; the host launches ceil(count / group) groups and the builder's programs leave the threads past the count out (`emit/lower/threads.rs`, card test `emit/threads_tests.rs`); census unchanged (2 refused of 19,108; all 52 builder programs validate and get pipelines). The builder's stages are named in the logs and `translate --list` from their containers' debug names (table in `docs/fork-ray-tracing.md`). Run `rt2-1` (quarantined, the flag, `VICTORY_BVH_WRAP=1`, 2026-11-25): the title stopped in its first world frame (30 s: builder pipelines made on a cold host pipeline library, then the first builder submission) on the known worker write to 0 at title+0x23cf683, before any `DispatchX` (none was called) and before any trace ran on the builder's work; the wrapper logged one 16-element build of bottom levels (2-1,100 triangles) each asking for its compacted size, top-level prebuilds of up to 32,768 instances (12 MB), no rehydration yet. Open: an unquarantined run past the first world frame, on a warm pipeline library, to see whether the flag removes the -1 reads | shadowed ground and interiors are lit in a capture | doing |
| P-2 | Programs still refused. Offline census (`VICTORY_HOST_WAVE=32`, 19,108 containers): 72 refused before, 14 after (2026-11-24). Done: `a descriptor read only as data` (35 heap textures read for their sizes: the host's table of view kinds by slot, `SLOT_KINDS`), `v_permlanex16_b32`/`v_permlane16_b32`, `v_cvt_f32_f64` and wave sums of doubles (bit for bit), `the first half of an interpolation` (8), a table buffer's record count (`USER_VIEW_RECORDS`, ceb5eb68cd99cb07); the 10 lane-mask programs translate since the merge of 90228a7. The 5 `a wave sum of doubles where not every lane runs` (lane counts in lane branches and in a loop the lanes leave apart, 8x8 groups) translate exactly since 2026-11-25 in the wave-wide form (on by default, before the approximate forms). Left (6 refused offline): 5 compute programs that read a heap buffer view's address and walk memory by it (`a descriptor's address or format read as data`: needs view addresses by heap slot), and `f133e35efed2a48a` (`a lane mask exchanged where not every lane runs`: a WaveActiveAllTrue inside five lane branches in groups of two console waves, which the wave-wide form cannot take; one of the five is a bounds early-out by `s_cbranch_execnz` over a far jump, which `without_early_outs` does not take yet). None of it run in the title yet | each reason fixed or shown not to matter for the picture | doing |
| P-4 | **Wave64 compute programs in an approximate form.** On a host of 32-lane waves a console wave64 program whose cross-lane code cannot be given a group barrier runs with each host wave taking its own wave-wide results. Offline (`VICTORY_HOST_WAVE=32 victory translate --list`): 203 programs get another form, 19 of them approximate (30 on the morning of 2026-11-25, 39 before); 9 of the 16 bound in a 7-minute world run are left. Made exact: slots of several dwords in the allocation idiom, a register written again under the idiom's own condition, a wave's result combined into group memory by one lane; then (evening of 2026-11-25) the form with the lane branches taken wave-wide (`emit::widen`), on by default wherever the module as written is proved to bring every thread of the group to each group barrier alike (`emit/bitcode/converge.rs`; `VICTORY_WAVE_WIDE=1` the old unproved form, `=0` off) and built from the program as it is: 25 programs use it, among them 4 of the 7 bound light loops in which every lane takes every light of the wave's OR (ce2378e5e8711aad, 136986812880cead, the light-atlas c06aa62112ffba4c and 2561af9577c47289), the wave-minimum test 0a5d4f9047b3dce4, the first-lane reads 0a5ecfee6b79e13b and c4183d3cbee28e8e, the compaction 8dd8d739047fe557, and 5 that still needed 64-lane waves (369cbe906ea72764 and 2cc4c197ee29e291 of the LDS programs). Runs 121-124's lost card in the light-atlas programs was most likely the old form's base (without skips): a wave with no lane left walked a wave-wide loop whose exit asks the lanes, to the iteration limit, two barriers a round. Also fixed: a lane loop's exit block was taken as one every lane runs (two exact forms that exchanged there are approximate now: c1eee35dbc50a9ef, da903250b26c2b55); `lane_uniform` reads every operand (fxceless/victory-fork#354). Left, bound: 3 light loops (be14e72d86362031, a53a7977fe762268, b7953a05b189dfc1) and d3e5b737ea7cc150, whose wave-wide form the proof refuses only for a lane loop before the first exchange that the iteration limit closes by the program's end (a thread held there leaves, the next barrier waits for it: an exit to the loop's end instead would lift it); 3 tests that pick a path in groups of several console waves (fa0bd10a35bfef3c, ce79e9eba7ae0348, 20b78ee12ecdb57d: no wave-wide form there); e4a9f58e3acfcf7b (a waterfall loop the wave-wide form refuses). One title run with it (2026-11-25, 420 s planned): the title's own code faulted 35 s into the world, as the run before it on this machine did (the saved-game pitfall of section 2?); no device removal until then, with ce2378e5e8711aad, 136986812880cead, 369cbe906ea72764 and 8dd8d739047fe557 in the wave-wide form bound and given host pipelines; the light-atlas pair was bound but had no pipeline yet, so the form is not confirmed in a run for them. Open leads: the forms without skips walk lane loops with EXEC clear, which a `vccz` exit keeps going to the iteration limit in those lanes (not measured); a `v_readfirstlane_b32` that is a program's only cross-lane step is taken per host wave without being counted (#354's other half) | every bound program exact, or shown to give each thread the console's result | doing: 20 made exact, 19 left and counted |
| P-3 | The first gameplay room is sometimes not drawn after the cutscene (README, known problems) | reproduced and explained | done on the branch of 2026-11-25: every run through the whole opening lost the room's walls, floor and ceiling (and in some a body's torso), a boot from the opening's own save never did. Host copies of the title's physical pages missed what was written through another view of the same pages (the title maps all 6 GiB once and the same pages again in some 130,000 small views; a copy guards one address) and what DirectStorage reads into pages already mapped (all 96,256 requests of a run). With the guards on every view and the runtime's writes told, the room is whole in a run through the whole opening, and the copies that differ from title memory in what a room frame's lists ask for fall from 520-580 MB to 45-150 KB; cost about 15 ms of copies a frame (guard faults 195 to 406 a frame). `VICTORY_GUARD_ALIASES=0`, `VICTORY_PAGE_WRITES=0` go back |
| P-5 | Wave64 compute programs with LDS that the host refuses on 32-lane waves (`host pipeline refused ... 0x80070057`; `VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 victory translate --pipelines --list` says why). Of the five a world run dispatches every frame, three translate since 2026-11-25, their barriers proved (`bitcode::converge`): `2da4beb386509b77` (256 threads, early-outs left out, with the skips no lane takes), `369cbe906ea72764` and `2cc4c197ee29e291` (64, the wave-wide form from the program as written). The block closing a loop the lanes leave apart is not one every lane runs (found three times, one implementation: `lower::branch_regions`); in groups of several console waves only blocks every thread of the group runs meet (`lower::group_blocks`). Left: `02384a60fda6f2d0` (128: its two waves run different loops with exchanges inside) and `6b82bc7d22016cb5` (1024: LDS atomics and first-lane reads in loops each wave runs its own way): a group barrier cannot be the meeting of two host waves where the console waves of a group go apart; they need a meeting of only the two (e.g. through LDS flags) or one host group per console wave Since the merge with main and the proof branch (2026-11-25): the forms that add barriers (without early-outs, without skips, with scalars followed, wave-wide) are kept only where `bitcode::converge` proves them, the wave-wide one built from the program as written and tried before the approximate forms; a loop closed by a jump in a compute program is left at the iteration limit by its one exit (`lower/limit.rs`), which the proof needs for the five wave sums of doubles. Census (`VICTORY_HOST_WAVE=32`, 19,108 containers): 2 refused (`f133e35efed2a48a`, `dbdbf36298727135`), 209 wave64 programs in another form, 26 approximate, 50 wave-wide (main: 2, 205, 40, 5). First forms still shipped with barriers the proof does not pass: 25 of 245 among the compute containers (8 behind an iteration-limit exit, 17 others; `VICTORY_WAVE_WHY=1 translate --jobs 1` names them). Title run `wave64-merged-1` (540 s planned, a fresh data folder without the opening's save): no device removal; the world from about 60 s, then the title stopped at an assertion 2.5 minutes in, right after a DirectStorage copy failed (`hr=0x800706f8`), before the gameplay room; 369cbe906ea72764, 2cc4c197ee29e291, 2da4beb386509b77 and the double sums seen there ran; one approximate program dispatched (main's `m6`: 5). Run `m7` (600 s, with the DirectStorage fix): through the opening into the room with no device removal, but `55679a0547649d0b` and `89d08e561897d4e5` (64 threads, light programs of the room) kept 64-lane waves and were refused by the host: a loop of theirs has a branch back and a jump back, and the jump still left the program at the iteration limit, so the proof refused every form. The limit of such a loop is now tested at an exit every round ending in a jump passes (`lower/limit.rs`); both take the wave-wide form, proved. Census after: 2 refused (the same), 218 in another form, 20 approximate, 61 wave-wide. | the last two translated or shown not to matter | doing (wave64 groups) |
| P-6 | **Black faces, black posters: textures picked by index that are not made yet.** The faces of the opening's characters are black with glowing eyes (G-buffer albedo exactly 0 at the face; magenta and lit with `VICTORY_MISSING_TEXTURES=magenta`): their programs (and decals, many materials) pick textures from the view heap by an index they compute, and such a slot reads zeros until the queue of `State::heap_textures` makes it. Runs `skin4`/`skin5` (2026-11-25): 11,000-26,000 due slots for 500 frames and more, every pass stopped at its 250 ms budget after some 200 slots (1.2 ms a slot). Since then the budgets grow with the backlog (to 1 s and 768 MB at 8,192 due): run `skin7` (merged main, alone on the card, 600 s) looked at 411 slots a pass and held 60-4,300 due slots after its first frames, and the same cutscene shot whose face was black (`skin1`, frame 1605) or magenta (`skin4`, 1822) shows the face textured and lit (`skin7`, 1918); the characters behind her are still magenta in that frame, their textures not made yet; world frames averaged 771 ms there (not a comparison: main had moved). Not black for this reason: the far shot's ground (not magenta: lighting), the 16x16 dark squares on skin in the lighting buffer (tile-shaped, albedo smooth: the ray-traced shadow mask, P-1). Worker threads for the making and detiling (`texture_prep.rs`, `VICTORY_TEXTURE_WORKERS=1`, off by default): `speed-tex-base` 585 ms a frame (235 in the pass), `speed-tex-prep` 404 ms (67) but the backlog stalled and faces went black, `speed-tex-prep2` 726 ms (160): slots the title writes again are prepared again whole (228,000 preparations); needs preparation once per texture content, the taking budgeted apart. Then (c962b5b to 63d7eaf): staging buffers from a pool (fork PR #781: 200 of 512 KiB made and released in 460 ms, from the pool in 4.9 ms), a slot due again whose texture is as uploaded taken as done (`texture::unchanged`), a slot written with the view it shows of a current texture kept out of the queue, and looks after an upload (fork a803c87). Run `speed-tex-known2` (420 s, f684953, before the last two): the pool made 20,861 and lent 138,524; 166,091 of 377,681 looks found a texture as uploaded; the pass 161 ms a frame (245 in `speed-tex-on`), heavy right after the cuts; world 558 ms a frame, 383 in the second half; faces textured in every shot captured. Open: a pass in the order of what is drawn (the queue serves slots no draw reads first as often as the ones on screen); the frame time a backlog costs now; whether the room's posters are the same cause (no run reached the room) | the opening's faces and the room's posters are textured in a capture | doing (skin): faces done in the opening; the room not reached in a run since |
| P-7 | **Translator and decoder bugs from the fork's open pull requests** (triage of fxceless/victory-fork, 2026-11-25), each re-derived against ours with a test: a `v_cmpx` writes EXEC whatever its VOP3 VDST or SDWA SDST says (#734; ours wrote EXEC already through the IR, the fields now agree; the title encodes EXEC_LO in all 1,220 + 1,839); `ds_sub_u32` a compare-exchange loop (#638: DXIL has no atomic sub, and NVIDIA refuses the pipeline for an add of the negation too); `ds_bpermute_b32` reads within the calling lane's 32-lane half (RDNA2 measured, xcl-dev/xcl#772, and Mesa ACO; not #615's "lanes 32-63 read 0"), lanes past a partial group read 0, and a permute no longer keeps a wave64 program in 64-lane waves; `ds_permute_b32` lowered with wave operations, no LDS (#454); typed buffer views of R32*_UINT/SINT made in the float format of their width (#684; NVIDIA moved the bits already); a root constant's dword 0 is an offset, not an address base (#806); the `_g16` samples' address count (#446); `s_pack_*_b32_b16`, `s_bfm_b32` and `s_mov_b64` of a literal as constant sources (#799's exact pieces); one empty latch folded into a block, not two (#576's third part: an invalid phi otherwise); an sRGB view of a linear texture (or the reverse) keeps its conversion where the host casts fully typed formats (#644, RGBA8, BGRA8, BGRX8, BC1-3, BC7). None of these changes a requested program's form: census (`VICTORY_HOST_WAVE=32`, 19,108 containers) unchanged, 2 refused, 218 wave64 in another form, 20 approximate; `--validate` finds 112 vertex/pixel programs whose signature packs two interpolation modes in a row and 70 mesh programs past 32 KiB of output (not touched). Not taken: #473 and the unused-slot part of #757 (the title's own VOP3 `v_nop` hash markers at the head of every program are 3 dwords with SRC2 = 255, so the hardware reads the literal of a no-source op), #799's loose LDS and local-mode double sums (approximate), its thread-group info SGPR (bits 12-31 not known). #646 (DispatchX flag 0x20 as thread counts): not changed; diagnostics builds log "DispatchX by flags" per (flags, builder) pair. Title run: shfix-1 (groups 1-4, queued); the rest to go into a batched run of main | every fix tested; the title's eyes and skin squares explained or not | doing (shfix): code done |
| P-8 | **Instruction behaviour measured on desktop RDNA2 by the Leonida project** (ubiquitarianism/leonida, GPL-3.0-or-later; desktop gfx1030/1031/1036, not the console), carried over with their vectors as tests (2026-11-25): loads with glc/dlc read through globally coherent views (`lower::COHERENT`; 3 programs, ConstructBVH4 among them); the node test `image_bvh*` returns the measured words (box: planes rounded toward zero, NaN planes open, key max(entry, 0), their network; triangle: shear from the direction, k = |d[kz]|^3 words, miss words, tie rule; `bvh.rs`, `emit/intersect.rs`, 939 measured cases in `bvh_measured.rs` run on the card through the DXIL; 64 programs); 16-bit results rounded to nearest by default (`VICTORY_F16_NEAREST=0` back; 5,896 programs); swizzle and DPP reads of a lane outside EXEC; float source modifiers on the sign bit, `v_div_fixup_f32` (73 rows), rcp/rsq/sqrt/log/exp/floor/ceil/fract denormals and zeros (`emit/lower/special.rs`); NVIDIA fuses FMad (so `v_fma_f32` rounds once here, WARP does not); the builder's 53 stages named (`docs/fork-ray-tracing.md`). Census unchanged (2 refused). Each rule has a switch back to the form before it, in the shader cache key (`lower::Rdna2`: `VICTORY_RDNA2_SIGN`, `_LANES`, `_DIV_FIXUP`, `_SPECIALS` `=0`). Run in the title (2026-11-25, `bisect-1`, all on): the balcony shot lit as before them; the black shade of `speed-main-m14` was the title patches (S-12), not these | the title's traces read the measured words once a structure exists | done (shfix); picture checked in one shot, not rule by rule |
| P-9 | **No water physics.** From the dock save the character walks on the sea bed (the breath bar shows), a boat sinks once its physics wakes, the water around it and the view under water are black. The title simulates the water near the player on the card (two grids, 256² at 1 m and 512² at 0.125 m: tile classifier b0d5ffa0801b7450, per-tile passes e1efefa86dc88889 / 38c735dff962d023 by indirect dispatch, a minimum of the time step ceb5eb68cd99cb07 / 1284e5cc4106687f, heights ee153b918d4ef2c9) and answers the CPU's water-height queries with 92b4790eb4c29f6d (records x, y, base level, slot; one float per slot into a 3-deep ring of 1 KiB title buffers). Run `water-peek-1` (`VICTORY_PEEK`): every answer is in title memory by the next frame, never the title's -10000 "no water", and equals the grid's base level (0.0, 0.3); two of the four records lie at world (0, 0) and (0.4, -2.35), outside the grids. None of the chain is dropped; b0d5 is approximate but its count is only tested against zero and the list slot comes from one global atomic per group (it can miss a tile whose water lanes and moving lanes fall in different halves of a console wave, not zero the list); the tile counts are 0 except while something splashes. Run `water-peek-2` (`VICTORY_READ_TRAP=1`): the title's CPU reads 38 textures the card writes by unordered access, from the first world frame on, all in the console's linear layout: the ocean's wave heights (256x256 R32_FLOAT written by 1cb095c7bc126063, every texel non-zero on the card, read by the title's code), the local grid's 64x64 R32G32_FLOAT heights (9809b8d965b04935, a2f1004f8d6d7aad), 128x128 format 36 (bdf438d5731d36cc), more 256x256 R32_FLOAT and R32G32_FLOAT, and one 64x64 format 50 read by `memcpy`; texture contents never came back to title memory, so it read old bytes. Since then a linear texture of 8 MiB or less the host GPU writes (unordered access, render target) goes back after the list that writes it, at the console's row pitch, landed with the flight before its fence (`back.rs`; `VICTORY_TEXTURE_BACK=0` back, `VICTORY_TEXTURE_BACK_MB`; the frame line's "textures back"). Card test: the four formats come back to their console addresses with the bytes between rows untouched. Not yet run in the title | the character swims and a boat floats in a run | doing (water) |

### Speed

Run `speed-main-m10` (2026-11-25, main with the texture budget, S-8 and
the by-address work merged; alone on the card, 1,200 s, default switches):
through the opening into the first room, no device removal, faces textured
in every shot; the room 290-315 ms a frame at 4,720 draws (preparing 80,
of it copies 53 ms / 207 MB; GPU 160; copying back 38 ms / 80 MB), the 5k
shots 308 ms.

Run `speed-main-m13` (2026-11-25; main with the relay as the default, the
indirect window guard, the card passes by a group per piece, the tables by
slot in card memory, the shader and view fixes, the dispatch flag and the
overlay; 420 s from a save that loads into the open world, played by the
user): no device removal, no exception, the house on the dock, the sea, the
HUD and messages right; 146-222 ms a frame in the last minute at about
2,500 draws (preparing 75, the card 50, copying back 40), median 255 ms.
Open from it: nothing floats (the character walks on the sea bed, a boat
sinks when its physics wakes) and the view under water is mostly black; the
water-height query's answers reach title memory in time and are not the
cause.

Water (2026-11-25, run `play-2`, played by the user from the save): with
what the card writes into linear textures going back to title memory
(`VICTORY_TEXTURE_BACK`, P-9) the user reports that it works: the character
and the boat behave in the water. The run also carried the fork's relay
re-fetch, the indirect record limit, the self-copy guard, the efficiency
mode opt-out and upstream's input changes with `VICTORY_INPUT_LATCH=1`
(the default since then; `=0` goes back).
The view under water is right too (the user's report). The log: about 28
textures and 12 MB brought back a frame, 189 ms a frame median over the
session (127-1,164), no device removal; the input latch kept 16 taps.

Batch 3 (2026-11-25, runs `speed-main-b3` and `bisect-d16` from the save,
the second run of each build, since the first of a new executable compiles
about 1,200 host pipelines and shows black shade at 2 fps meanwhile): with
the fork's and upstream's later groups the band of black 16-pixel blocks
along the bottom is gone (the split of indirect dispatches past 65,535
groups, `VICTORY_DISPATCH_SPLIT`), 173-255 ms a frame at 6,500 draws. The
16-bit buffer rule of fork #927 (`VICTORY_D16_UINT`) turned the main
character's arms dark reddish-brown and is off by default; with it off the
arms are skin, and the faces do not animate: open. Occlusion queries
measured on the host (`VICTORY_OCCLUSION=1`, off) change neither draws nor
frame time in this scene: 237 against 249 ms.

Release against diagnostics build (2026-11-25, runs `speed-s1-diag` and
`speed-s1-rel`: main `4e92cc6` built both ways, each after a warm-up run
of its own, 240 s from the save at the railing, 6,500 draws, no captures,
the title alone on the machine): 201 ms a frame median (preparing 101, the
card 83, copying back 44) against 206 (97 / 90 / 43). The diagnostics
feature costs nothing that shows in the frame; `precompile` of the 19,110
containers took 245 s in the diagnostics build and 67 s in the release
build.

Goal (set 2026-11-25): the opening and the first room at a frame rate one
can play at. From 290 ms a frame in the 5k shots, the next marks are 100 ms
(10 fps) and 33 ms. Two sessions work on it: the submitting thread (S-3,
the preparing), and the card's time (S-7, S-8, S-4).

| ID | Task | Done when | Status |
|---|---|---|---|
| S-1 | Per-pipeline GPU table on this machine (`VICTORY_GPU_TIMING=1`); others measure the GPU at about 93 % compute, with two passes worth 73 ms | the table is in section 5 with the top passes named | done (2026-11-25): section 5; the two slowest are 62.5 ms, and they read small title buffers over the bus |
| S-2 | Title memory in place (`VICTORY_INPLACE=1`, `2`): measure against the default here, and what keeps level 2 from being the default | numbers in section 5; a decision on the default | done: not the default. Level 1 changes nothing (693 against 707 ms); level 2 is worse (1,346 ms: the card reads the buffers in place over the bus, GPU +240 ms). In place is the PC's memory; the buffers belong on the card (S-5) |
| S-3 | Submissions ahead of the wait for the card (`VICTORY_LATE_WAIT`, `VICTORY_RELAY`): measure; not together with `VICTORY_INPLACE=2` (see `inplace.rs`) | numbers in section 5 | done (2026-11-25, the relay at stage 2 by default; `VICTORY_RELAY=0` goes back): the first room 316 ms a frame (main `fc5719e`, speed-main-m10) to 229 with this default (speed-cpu-m9; 286 with it off), A 513 to 454 (section 5, "The submitting thread"). What stood in the way: the relay's copy-back undid title writes and lost shader writes to a guard set again meanwhile (232 DirectStorage requests a run named physical page 0, the yard drawn without its people; fixed for every copy-back path), its fetches waited behind the whole queue (copy queue, fork #71), the resource test (fork #187). Not done: the 30-minute run (the coordinating session makes it on merged main). Left for speed: the relay's submitting thread still waits 60-100 ms a frame for landings: fills and title buffer copies that read what flights write (59-86 ms in m9; filling on the card catches only flights already in the air at recording), and title bytes under a flight's writes in a copy in the card's memory (0-24 ms in m9, 55-88 in m4-m7: a page with 12,000-16,000 changed runs; a masked merge on the card would take it) |
| S-9 | The submitting thread's preparing without the relay's waits: 83 ms a frame in the room (refreshes' last flush 42, the lists' steps 29, the write-watch asking 8); of the refreshes, guarding view memory again 19 ms (2,000 ranges a frame), moves 22 ms (200 MB) | preparing under 40 ms | todo: `VICTORY_WIDE_REFRESH=1` (copies refreshed on several threads) not measured; the journal's and the guards' locks serialize the rest |
| S-4 | The slowest compute passes at half resolution or cheaper forms, once S-1 names them | GPU time per frame down, same picture | todo; with S-5 the slowest left are `5cf00dc39042edaf` (lights per tile, 94 samples per light) and `14264103296aa43a`, 6-10 ms each. Read, not changed (2026-11-25): `14264103296aa43a` is 1,600 bytes, groups of 4x4x4 threads over a grid, a typed load per thread and one atomic append per wave (already aggregated with `mbcnt`): no cheaper exact form in sight; `5cf00dc39042edaf` (6,177 instructions, 61 `image_sample_lz`, 50 cube-face selections) is bound by its samples per light. Before either, the per-pipeline table on the current tree (S-10: the card's time is now the title's lists) |
| S-5 | Title buffer copies of 1 MiB or more on the card (`VICTORY_CARD_BUFFERS_MIN_MB` 16 to 1, `VICTORY_CARD_BUFFERS_MB` 512 to 1024) | the 5k shots faster, same picture | done (2026-11-25): section 5 |
| S-6 | Texture refreshes no longer wait for every remapping (the lock over all of title memory, fork #95) | no "waiting for title memory to hold still" at scene changes | done (2026-11-25): 0 ms; the scene change's textures 67 to 13 ms median |
| S-7 | Windows outside buffers on the card (`VICTORY_CARD_WINDOWS_MB`, off): 3,600 MB of vertices and constants still read over the bus | measured against S-5 | measured (2026-11-25), stays off: with 4,096 MB allowed 2.2 GB of windows went to the card (3,109 MB of copies there in all), the card stood at 12.6 of a 14.3 GB budget, 240 MB a frame went up to it (130 before), and the 5k shots were no faster on the card (GPU 167 ms against 154 in the run before it; frame 310 against 325, under a fifth). Section 5 |
| S-8 | Indirect mesh draws: 3,600-4,900 a frame at 12-16 µs each (timing run); fork #220 removes our clamp's barrier per draw | measured | done (2026-11-25): fork #220 carried over and windows on by default; 5k shots 353 to 325 ms a frame, GPU 200 to 154 ms, clamps 4,672 to 2,542 a frame (section 5). Left: about 1,200 mesh draws a frame read records scattered over a buffer, which no window holds, and every indirect dispatch is clamped alone. The fork's README reports two device losses with #220's windows on an RTX 4070 (one a page fault on the card), undiagnosed; the one known way a window serves a wrong record (fork #663: a copy into the arguments recorded after the window, run on the CPU before the list) is closed since: a recorded copy, declared shader write or deferred work ends the window |
| S-10 | The card's time per frame, by part: what forces the ~40 submissions a frame, how busy the card is with them, and how much of it is ours | the split known; our share cut | done in part (2026-11-25): `VICTORY_SUBMIT_STATS=1` (`submits.rs`) stamps every submission (relay included) and prints per frame by origin the card busy as our copies up and their rehash / the title's lists / our compare, and the card idle before them. Relay off, 5k shots (`speed-card-r3-cnt`, `r4-cnt`): 40.5 submissions a frame (18.3 the graphics queue's, 21.2 parts of held submissions released at memory-value waits, mostly the four compute queues' one-list submissions, 1 present), the card busy 164 of the 172 ms waited; held parts that free each other now run together (`VICTORY_HELD_TOGETHER=0` back; only without the relay): 32.1. Our compare was 12 ms a frame (one thread per 64 KiB piece): a group per piece (fork #518) makes it about 3. With the relay (`speed-card-r5-cnt`, two other titles on the card during it, so only the shares count): card busy 144 ms = ours 6 (copies up 3.3, compare 2.9) + the title's lists 137. Benches on the card alone (`card_bench`): a clamp of an indirect execution 3.7 us (its state changes, not its waits), about 9 ms a frame; tables read divergently 13 ms from the upload heap against 0.2 from the card's memory, so the tables by view heap slot moved to the GPU upload heap (`VICTORY_SLOT_TABLES_CARD=0` back). Left: the title's lists themselves (per-pipeline table on the current tree not taken: no run) |
| S-13 | **Occlusion queries measured on the host** (`VICTORY_OCCLUSION=1`, off by default; upstream #1731, #159). We answered every occlusion query "a million samples" and every binary one "visible", so nothing the title tests is ever found hidden. A world frame (water-peek-2, frame 1456) begins and ends 28 occlusion queries in one list, each around a 36-index draw with the depth test on and depth writes off, and resolves them in a later list into title memory. With the switch the queries run on the host's own occlusion heap; their counts reach the title's buffer when the resolving list has run, before its bottom-of-pipe writes (a reader after the title's fence sees them; a GPU reader in the same submission would see the frame before; no predication exists here). A query whose list dropped a draw while it was open, or that was not begun and ended in one host list, answers "visible" as before (`query.rs`) | draws a frame and frame time measured with it on and off from the user's save, the picture unchanged | code done (card test); not run |
| S-14 | **What we copy back that the title never reads** (speed step 2). Copying back is some 44 ms and 35-45 MB a frame from the save at the railing (`speed-s1-diag`), plus 31 textures (13 MB) back; fork pull request #868's census (not verified here) reports 97-99 % of such bytes in memory the title reserved write-combining, and about half the uploads an echo of what was fetched. `VICTORY_BACK_CENSUS=1` (`census.rs`, diagnostics builds, off by default) counts the bytes put back by the destination's memory as the title asked for it (`XMemVirtualAlloc`'s protection, recorded by `victory-hle` only for the census; heap properties for D3D12 heaps and committed resources), by view (the long view, small views, private memory) and by the copy they come from; how many changed title memory; whether the title's CPU reads them (a sampled trap on 64 KiB blocks after a copy-back, with every address of their pages; our own kernel copies go through it opened, our in-place reads end a sample apart, system calls are told before they are handed it); and the refreshes' echo of bytes we put back. Unit tests on plain pages (the handler's paths, the guards' protections kept, the kernel copies through an armed block). Run `speed-s2-census` (first version, 2026-11-25): the title stopped 56 s in, as copying back began in earnest, on two write faults of its own threads that both handlers passed on, and a sample lived only until our next copy-back of its block (2 counted in 920 presents). Since: the counts alone (`=1`) apart from the trap (`=2`); a sample lives through our own copy-backs; the fault rules made race-proof (module doc, "No fault may be lost"), with stress tests of several threads on plain and on guarded pages that reproduced the loss (4 in 30) and pass since (0 in 150) | one 240 s run from the save read at each level; the rule for not bringing back what is never read stated | done (2026-11-25, runs `speed-s2-census-count` and `-trap`, section 5, "Copying back"): of the bytes put back 94 % lie in write-combined memory, and of 8,593 samples in write-combined buffer classes 2 were read; 99.5 % of the sampled bytes were untouched for 64 presents while we wrote them 66 times on average. The rule and what it needs: section 5 |
| S-12 | **The smaller console's profile** (`VICTORY_CONSOLE=series-s`, with the upscaler patch of fxceless/victory-fork#798): the title renders at a lower resolution with lighter settings; #798 measured 72-74 ms on the card against ~125 on a Series X (RTX 3090 Ti) | measured here against the default profile on the same save | measured (2026-11-25, `speed-ss-1`, section 5): the world renders, lit, but the card's time was about **twice** the default's in the same place (160-185 ms against 56-92 at 5-6k draws) and no frame was faster; the title's own HUD and messages are missing. Open: a `VICTORY_GPU_TIMING=1` run of each profile to see which passes cost more; why no UI reaches the picture. The patches were made on the default profile too until 2026-11-25 (main after batch 2) and blackened everything out of the sun there (`speed-main-m14`, `-m15`); since then a Series S run only (`bisect-1`, section 5). Open: why the patched functions change a Series X frame |

### Stability and tooling

| ID | Task | Done when | Status |
|---|---|---|---|
| T-1 | Three 30-minute runs with `VICTORY_SHADER_LOOP_LIMIT=32`; note every device removal and title crash | a list with frame, command and pipeline | todo |
| T-2 | A scripted world entry from a fresh data folder (`VICTORY_KEYS` through first boot), so measured runs do not share a save | `scripts/` has it; three runs in a row reach the world | todo |
| T-3 | The title's watchdog on long loads: the old tree had `VICTORY_NO_WATCHDOG` (loader hooks); bring it over if a load is killed here | a long load survives, or it is shown not to be needed | doing: the switch is back (fork PR #364, the old tree's `hooks.rs`), opt-in; no run has needed it yet |
| T-4 | About 24 GB of memory in use during play (README) | where it goes is known | todo |
| T-5 | Lints this fork lets through in `Cargo.toml` (`undocumented_unsafe_blocks` and style lints) | the allows are gone | doing: `undocumented_unsafe_blocks` and five style lints are on (fork PRs #30, #43); `type_complexity`, `needless_range_loop` and `collapsible_match` still allowed (#100 left out: newer code, tests mostly, trips them) |
| T-7 | **Fork main after 9376fd6 and its pull requests after #815** (triage of 2026-11-25, table 3 outside the tree), each re-derived against ours with a test | carried pieces in a batched run, no worse | doing (fork3): the relay's fetch on the copy queue beside a later flight: the pieces it brought down are fetched again at that flight's landing whatever its compare says (fork f85101b6; before, a flight that left a piece as the one before it had left it flagged nothing, and title memory kept the bytes the fetch had caught half written; `VICTORY_RELAY_REFETCH=0` back); a draw record of 2^23 vertices an instance or more runs empty (fork f85101b6: its window check found a list drawing 90 records of 2^24 from a window, which charges a record once, in the runs that lost the device; windows are on by default here; `VICTORY_INDIRECT_MOST_DRAW=0` back); a copy between two title textures that share one host texture (a copy onto itself, which the host does not allow) left out and counted, a box moved within one subresource counted apart as lost (fork a2537066: 402 in five minutes there; `VICTORY_SELF_COPY=1` back); the process opts out of the system's efficiency mode, as of its timer throttling (fork a2537066; `VICTORY_EFFICIENCY_MODE=1` back); an indirect dispatch of a program that reads its group id in x runs its groups past 65,535 in x (up to 131,070) as a second execution, the program told where its groups start (`USER_GROUP_BASE`, `lower/groups.rs`; fork #834, SantannaCarlos: a lighting pass over classified tiles asked for 85,000-115,200 groups, 22-43 % of its tiles never lit, square blocks of stale picture at the screen's lower right gone in its runs; the likeliest cause of our band of black 16-pixel blocks at the bottom of letterboxed shots; `VICTORY_DISPATCH_SPLIT=0` back; census unchanged, 2 refused of 19,108); a direct `Dispatch`/`DispatchX` past 65,535 groups in x runs in parts the same way (fork #976, MoscaLosca), and one whose program does not read its group id, or past 65,535 in y or z, is cut there instead of handing the host a count it does not allow; `ds_write_b8`/`_b16` (and `_d16_hi`) as one compare-exchange of the dword, not a clear and a set (fork #913, SpaghettiMaster545: lanes writing the same byte ORed their values; card test; `VICTORY_LDS_PART_EXCHANGE=0` back, in the cache key; census forms unchanged); fork #919 (9-bit mesh corner indices) and #706 (save versions) came in from upstream VIctory on main the same day (`lower/prims.rs`, 464e07b9), so their carries here gave way to those in the merge; a pixel program the console depth-tests before it runs (`DB_SHADER_CONTROL` bit 12, no depth, stencil or coverage export) declares ForceEarlyDepthStencil (fork #907, SpaghettiMaster545: the glass prepass wrote depth and motion over characters in front of the pane; `VICTORY_EARLY_DEPTH=0` back, in the cache key; census forms unchanged with #919 and this); a DirectStorage request whose page numbers the title writes after a worker took it reads them again for up to 250 ms instead of failing (fork #855, PiloteCode: 302 requests of one burst failed at the opening loading on an RTX 5090; `VICTORY_DSTORAGE_PAGE_WAIT=0` back); the four GetDesc methods (descriptor heap, queue, heap, resource) hand back their output pointer in RAX, as the x64 ABI of a struct return has it (fork #819, MichaelSmithAI, from Marvisak/VIctory#1093 by BlueDragonReal); up to 512 idle host lists kept, not 128 (fork f85101b6 and #868, Chipsraine, RTX 5080: with the relay more than 128 lists are out at a time; about 7,400 graphics-kernel allocations and 28,000 DMA packets per 20 s with 128, 1,200 and 4,500 with 512); detiling slices end at the staging buffer (fork #989, gmankab, and #408); a 16-bit typed buffer access (`buffer_load_format_d16_*`, `buffer_store_format_d16_*`) through a view loaded from a fixed place of a descriptor table moves each channel as an unsigned integer, not as a float through an integer view (fork #927, tippythetaidum: on an RTX 5080 the face network computed zeros, no mouth moved; with it the faces animate; `lower/halves.rs`; `VICTORY_D16_UINT=0` back, in the cache key; shortcut: its host twin of float views at such places not carried, the title views them as 16-bit unsigned); a load or store of several dwords by address (`global_*_dwordxN`, `s_load_dwordxN`) that crosses a 64 KiB page takes the next page from the directory for its dwords there (fork #846, gomeaw: such accesses read or overwrote whatever followed the first page in its view; `lower/straddle.rs`; `VICTORY_PAGE_STRADDLE=0` back, in the cache key) |
| T-6 | `victory-gpu`'s tests died now and then with `STATUS_ACCESS_VIOLATION` under `cargo test --workspace`, and two guard tests of `watch.rs` failed about 1 run in 8 | 200 runs of the test binary, six at once, clean | done (2026-11-25): both were the tests' own. The crash was the software adapter (`d3d10warp.dll`, its thread pool) reading freed memory when one test released its objects while another's queue ran on the one WARP device: the WARP tests now take the device in turn (`inplace::tests::warp`). The guard tests forgot their views after unmapping them, so another test's view mapped at the freed address lost its guards: forgotten first now. Six copies of the binary at once: 11 of 240 runs crashed before, 0 of 240 after; the `watch` tests alone 24 of 240 failed before, 0 of 240 after. The test binary prints the faulting address, thread and backtrace of an unhandled exception (`crash_tests.rs`). Not the title's: its clamp and device live as long as the host, and it uses WARP only with `VICTORY_D3D12_WARP` |

### From upstream VIctory (triage of 2026-11-25)

Upstream's main (ffe310e + 319 commits) and its 1,121 open pull requests,
triaged against this tree: `C:\Users\connor\victory-data\upstream-pr-triage.tsv`
outside the repository (verdict per PR). Carried on branch `upstream-prs`,
one commit per PR, each re-derived with a test:

| ID | Task | Done when | Status |
|---|---|---|---|
| U-2 | **Picture and stability fixes from upstream** (one commit each, each with its switch back where it can change the picture; translation switches in the shader cache's key): relabelled threads of lane-reading compute programs in groups of several rows take their ids by an LDS ticket (#2126; measured here on the RTX 5080 without it: 32 x 2, 32 x 8, 64 x 4, 24 x 8, 12 x 12 and 10 x 10 groups lost a quarter to a half of their ids, each of the rest ran twice; `VICTORY_LANE_TICKET=0`); a mesh primitive's corner index is 9 bits under its edge flag, so edge-flagged triangles are no longer culled (#1718, `VICTORY_PRIM_INDEX_BITS=10`); a pixel shader's helper lane reads its own value in `v_readfirstlane`, so a waterfall left with helper lanes only ends (#1733: draws of 0.3-1.3 s then DEVICE_HUNG in upstream's run; `VICTORY_HELPER_FIRST_LANE=0`); BCPack's BC7 dictionary entry 0 has no repeated widths (#2163); an acceleration structure's view address is its location, not 0 (#2098, `VICTORY_AS_ADDRESS=0`); aliasing and UAV barriers keep the host resources they name (#2298); XGameSave never deletes a save for a stray or unreadable version folder (#1729); XAsync completes the call that finished, not the block's next one, and begins a call on a zeroed block where a result was left (#122, #247). Census unchanged (2 refused, 218 wave64 in another form, 20 approximate) | the next title run is no worse; the ticket and the prim mask seen in a capture | code done, card tests only; not run in the title here |
| U-3 | **Stability fixes from upstream**: rectangle vertices read through the kernel at submission, their range checked (#2296, #2446: the in-place read faulted where the title had unmapped them); CopyMemoryToMemoryX through the kernel inside `watch::opened` (#2299: a read-only destination faulted); no same-state barrier at present (#2330); DirectStorage Close completes what was submitted (#430: a status behind a dropped read stayed pending for good). Occlusion queries: S-13 | no fault or stuck request of these kinds in a run | code done, tests only |
| U-4 | **A pixel lane at the end discarded only if it did not export** (#1473, `lower/exports.rs`, `VICTORY_EXPORT_JOINS=0` back): where an exporting and a non-exporting path met before `s_endpgm`, every lane was discarded, the exporting ones too (the card test lost all 192 exporting pixels before). Census with `VICTORY_EXPORT_JOINS_WHY=1`: **0** of the 9,689 requested vertex and pixel programs have such a join, so it changes no picture of the title now; kept for correctness. New pixel test builder `emit/pixel_tests.rs` | — | done; not a cause of the face or letterbox defects |
| U-1 | **Input at a few frames a second.** The title reads pad and keyboard once a frame with `GetCurrentReading`; a tap between two frames was lost, and a walk over a frame's readings ran past the 32 kept. Carried: 256 readings kept (upstream #2218), held keys in press order (#927), taps latched until a current read has seen them (#2230, opt-in `VICTORY_INPUT_LATCH=1`; measured by its author in the world on an RTX 5080 at 306 ms a frame, 39 taps kept in 40 s) | taps register in play at the world's frame rate | code done, tests only; not run in the title here |

### Later

Character control and the HUD over the real picture, audio in the world,
saves made and loaded in the world, release-build defaults, AMD and 8 GB
cards, Series S mode (the world renders since the upscaler patch; S-12).

## 5. Measurements on record

Machine: RTX 5080 16 GB, Windows 11. Diagnostics build, plain runs.

| Build | World ms/frame | Preparing | GPU | Copy-back | Draws (dropped) | Notes |
|---|---|---|---|---|---|---|
| victory-gta6 `1684989` | 230-560 | 69-235 | 105-237 | 29-69 | 1,088-3,454 (47-447) | cold shader cache; first run on this machine |
| `main` `db8bde1` (the same plus our tools) | 237-1,070 | 70-780 | 100-161 | 28-99 | 446-3,541 (53-1,778) | the slow lines are texture loads at scene changes |
| wave64 groups branch (`main` 2026-11-25 plus P-5) | 476-1,070 | 128-534 | 67-632 | 16-196 | 1,476-7,263 (326-5,910) | `wave64-wide-1`, warm cache, 7 minutes, no device removal; another scene than the rows above (more draws), so not a speed comparison |

The old tree's numbers (0.2-1 fps, black world) are in the roadmap at tag
`pre-fxceless-base`.

### Speed on 2026-11-25 (S-1 to S-3)

Diagnostics build of `f5177d3` (and `3e40041` with the by-range mapping
lock), warm shader cache of its own, each run 480 s from a copy of one
data folder with a profile and no world save, Enter pressed by the script.
The machine was shared: other sessions built and ran GPU tests during
every run (2-9 `rustc`/`cargo` processes, GPU tests), and the load
changed over the hours: the same code ran 707 ms in the first table and
426 ms in the second. The first table's rows span an hour and a half of
that; only differences of a third or more there (in place 2, the relay,
late wait) stand above it, and the second table's three runs are back to
back. Scenes are compared by their
shots: the opening's first shots (A), the shots after the first cut (B,
the texture spikes), and the shots of about 5,000 draws that follow (the
"5k" column: frames with 4,900-5,100 draws, the same shots in every run;
a faster run gets past them sooner). "ms" is the frame, then preparing /
GPU / copying back. With late wait or the relay the card's time overlaps
the preparing and the split no longer adds up.

| Run (switches) | 5k shots: ms (prep / GPU / back) | A: ms | B: ms (textures) | Notes |
|---|---|---|---|---|
| default | 707 (192 / 348 / 109) | 880 | 827 (67) | 10 title buffers on the card, 492 MB |
| `VICTORY_INPLACE=1` | 693 (181 / 366 / 88) | 921 | 1,285 (401) | 84 windows, 400 MB in place; B's textures are the mapping wait (below), not the switch |
| `VICTORY_INPLACE=2` | 1,346 (555 / 591 / 72) | 1,112 | 1,647 (634) | 3,589 title buffers in place, 188 MB: the card reads them over the bus, GPU +240 ms |
| `VICTORY_CARD_BUFFERS=0` | 661 (155 / 367 / 92) | 961 | 864 (76) | nothing on the card |
| `VICTORY_CARD_BUFFERS_MIN_MB=1 VICTORY_CARD_BUFFERS_MB=6144` | 502 (112 / 258 / 46) | 602 | 709 (109) | 98 title buffers on the card, 945 MB; **not a fair number**: the textures picked by index found no room on the card and 15,500 of their slots waited all run (other programs used the card too); it leaves the 5k shots after 5 lines |
| `VICTORY_RELAY=2` | 340 (125 / 141 / 233) | 569 | 879 (275) | late wait stage 3 with the relay; later shots 210-300 ms |
| `VICTORY_LATE_WAIT=3 VICTORY_WIDE_BACK=1 VICTORY_CARD_BUFFERS_MIN_MB=1 VICTORY_CARD_BUFFERS_MB=1024` | 258 (84 / 107 / 30) | 379 | 416 (100) | the fastest; later shots 250 ms |

These seven ran first, while the machine was busiest. Three later runs of
`3b7137c` plus the new card limits (the build of S-5), back to back:

| Run | 5k shots: ms (prep / GPU / back) | A: ms | B: ms (textures) | Notes |
|---|---|---|---|---|
| old limits (`VICTORY_CARD_BUFFERS_MIN_MB=16 VICTORY_CARD_BUFFERS_MB=512`) | 426 (109 / 219 / 57) | 571 | 627 (17) | the same code as "default" above but the by-range lock (S-6) |
| new limits (the default now) | 291 (76 / 158 / 30) | 416 | 453 (22) | 97 title buffers on the card, 941 MB |
| new limits and `VICTORY_RELAY=2` | 288 (90 / 112 / 130) | 453 | 407 (22) | later shots (6,200 draws) 207 ms, 4.8 fps |

"Default" above (707 ms) and "old limits" here (426 ms) differ by the
machine's load more than by the by-range lock: read each table on its
own. The pair in this one is the before and after of S-5 (built with a
budget of 2,048 MB, the default is 1,024: the 941 MB of copies fit either
way). The textures picked by index kept up in both (100-450 slots due,
as in the default run). Picture: captures of both runs show the same
shots; the new run's cell block and the walls around the window were not
drawn, which is P-3 (another session's run with the old limits, `m5`,
shows the same frames the same way), and the old run drew them. A
comparison by eye of a few frames, not of every frame.

No run lost the device; every run refused the same 4 programs (the
`where not every lane runs` reasons of P-2) and dropped about 320-390
draws a frame in the 5k shots (more where the run got further).

**Is the GPU slow because title data stays in the PC's memory?** For
buffer copies, yes, and by far the largest cause. Title buffers of 16 MiB
or more had their copies on the card (10, 492 MB); everything smaller
stayed in the PC's memory, which the card reads over the bus. In two
timing runs of the same 5k shots, every buffer copy in the PC's memory
against every copy of 1 MiB or more on the card (98, 945 MB; its texture
queue kept up, the other run's lagged 5,600-6,400 slots behind, which
matters for the texture-sampling passes, not for the buffer-reading ones):

| Pass | in the PC's memory, ms a frame | on the card |
|---|---|---|
| all timed commands | 530 | 121 |
| GPU line (timing run) | 732 | 236 |
| `3cf39f4495b908d0` dispatch of 44 groups | 75.5 | under 0.1 |
| `cfd83392ec9ae408` indirect | 40.7 | under 0.5 (out of the 20 slowest) |
| `f22a76fcb967ee59` indirect | 33.0 | 1.4 |
| `82a2ad6d07417d36`, `4a05640ec16718ad`, `512416d975ace48b`, `5b6eed17c131f881` | 22.8, 17.3, 16.0, 14.0 | each under 0.5 |
| `5cf00dc39042edaf` 320x180 groups (mostly texture samples) | 10.2 | 6.7 |
| `14264103296aa43a` | 8.5 | 6.9 |
| mesh `db875f50a166bd91`, `ef5409053e14aa82` | 7.4, 7.3 | 5.2, 3.5 |

The passes that collapse read small title buffers with typed loads one
after the other (a dispatch of 44 groups taking 75 ms is latency, not
bandwidth); the ones that read textures (already on the card) change
little. `VICTORY_INPLACE=2` shows the same from the other side: 188 MB of
buffers read in place from the PC's memory cost the card 240 ms a frame.
What is left with the copies on the card (timing run, 105 ms of timed
commands of a 197 ms GPU line): indirect mesh draws 43 ms in 3,646
commands (12 µs each: fork pull request #220 names our clamp's barrier
per draw), dispatches 39 ms, our own passes over the card copies (hash
and compare) and the waits between lists. The windows outside buffers
(3,600 MB of vertices and constants, `VICTORY_CARD_WINDOWS_MB`, off) are
still read over the bus and were not measured. So "never past 8 fps
unless the data moves to the card" is half of it: moving the buffer
copies is worth a third of the frame (426 to 291 ms in one build, GPU
219 to 158, and the CPU's copying shrinks with it); the submitting
thread's wait for the card (the relay and late wait: 707 to 258-340 ms
in the first table) is worth as much again, and the two add up (207 ms
in the later shots with both). What bounds the rest is in the paragraph
above: indirect mesh draws at 12 µs each, our own passes over the card
copies, and about 75 ms of preparing on one thread.

**Per-pipeline GPU table (S-1)**, default switches, steady stretch of the
timing run (`VICTORY_GPU_TIMING=1`, 200 frames, the shots after the
opening's second cut, about 6,800 draws). Each list runs and is waited for
alone in a timing run and late wait is off, so the GPU line reads 485 ms
against about 350 in a plain run; 312 ms of it are timed commands
(dispatch 112, indirect dispatch 88, indirect mesh draw 78 in 4,895
commands, copies 14, mesh draws 10, draws 7, indirect draws 5).

| # | Program | Kind | ms a frame | Commands a frame | Longest ms |
|---|---|---|---|---|---|
| 1 | `cfd83392ec9ae408` | indirect dispatch | 41.9 | 1.0 | 131.9 |
| 2 | `f22a76fcb967ee59` | indirect dispatch | 20.6 | 1.0 | 56.9 |
| 3 | (alias copies) | copy | 13.2 | 68.7 | 28.7 |
| 4 | `5cf00dc39042edaf` | dispatch | 12.8 | 1.0 | 57.8 |
| 5 | `889d32cc4e668148` | dispatch | 10.6 | 2.1 | 24.9 |
| 6 | `c47e03e0e3946741` | dispatch | 10.5 | 4.0 | 17.6 |
| 7 | `14264103296aa43a` | dispatch | 9.4 | 1.0 | 24.7 |
| 8 | `db875f50a166bd91` (mesh) | indirect mesh draw | 8.2 | 437.7 | 26.0 |
| 9 | `9f1f95875944d82a` / `f710ed8f1038035e` | indirect mesh draw | 7.5 | 883.4 | 15.5 |
| 10 | `cb6adcc6da2613ff` | dispatch | 7.2 | 1.0 | 23.3 |
| 11 | `3592426e3e9142d8` | indirect dispatch | 6.4 | 0.7 | 149.3 |
| 12 | `7c90a988167650a1` | dispatch | 6.1 | 1.0 | 46.8 |
| 13 | `45b8c316ec2f3e8c` | dispatch | 5.1 | 4.8 | 27.3 |
| 14 | `f0c7efd2aceb2aaa` / `7d85c9cab3c80721` | mesh draw | 4.0 | 204.7 | 10.1 |
| 15 | `ef5409053e14aa82` / `94d281151ca58b4f` | indirect mesh draw | 3.6 | 169.7 | 72.6 |
| 16 | `a67d0bcde30cead3` / `5ad3a82b1c3cc63a` | draw | 2.9 | 0.9 | 4.8 |
| 17 | `4115dd63f99a09d7` | dispatch | 2.5 | 47.5 | 16.8 |
| 18 | `2f03a2df10503cef` | dispatch | 1.6 | 0.5 | 18.5 |
| 19 | `bad01f53f53248e5` | dispatch | 1.6 | 0.5 | 12.0 |
| 20 | `df4b2c7798c14c90` / `d9fcb8a4425fc59b` | indirect mesh draw | 1.3 | 21.7 | 14.9 |

In the opening's first shots the order is `f22a76fcb967ee59` 40.2,
`3592426e3e9142d8` 28.0 (longest 288 ms), `cfd83392ec9ae408` 23.9,
`5cf00dc39042edaf` 18.6, `c47e03e0e3946741` 13.3. The two slowest passes
together are 62.5 ms (others measured 73). The top five, from
`victory shader-info --disasm` and the census (`threads=`):

- `cfd83392ec9ae408`, 8x4 threads, wave32, 250 instructions, no loop, no
  barrier, no sample: copies one square tile per run of groups (tile side
  from a constant, tile list in a buffer) from six typed buffers into an
  atlas with a one-texel border (9 image stores, 9 typed buffer stores).
  Straight-line code at 42 ms is the typed loads from a title buffer in
  the PC's memory: under 0.5 ms with the copies on the card.
- `f22a76fcb967ee59`, 32x1 threads, wave32, 3,934 instructions: six loops
  that walk lanes with `s_ff1` and insert into a hash table in group
  memory (`ds_wrxchg_rtn_b32` probing), then an append with one atomic;
  46 buffer loads, no samples, no barrier. Bounded by the lanes, not by
  data; 1.4 ms with the copies on the card.
- `5cf00dc39042edaf`, 4x8 threads, 320x180 groups (1280x1440 threads),
  wave32, 6,177 instructions: an outer loop over a range packed in one
  dword of a per-tile list (`s9 & 0xffff` to `s9 >> 16`, scalar), 94
  texture samples and 107 buffer loads in its body: lights of a tile with
  shadow samples per light. The bound is the title's data; a garbage
  range would run 65,536 times, which the loop limit (2^20) does not stop.
  It changes least with the copies on the card (10.2 to 6.7 ms).
- `889d32cc4e668148`, 8x1 threads, 13 groups, 498 instructions: one loop
  of 300 instructions with 12 buffer loads and 4 stores per iteration
  over a scalar count from a constant buffer.
- `c47e03e0e3946741`, 64x1 threads (wave64, no cross-lane form needed),
  89 groups, 3,332 instructions: nested loops that walk bit masks
  (`s_ff1` 47 times), 56 buffer loads, no samples: 2.6 ms for 5,696
  threads looks like the loads, but it hardly runs in the 5k shots, so the
  comparison of copies on and off the card says nothing about it.

None of the five has a group barrier, and none runs to the loop limit as
far as the code shows (every loop is bounded by lanes, mask bits or a
range from the title's data). `3592426e3e9142d8` (8x4, six mask-walking
loops of 490-545 instructions with group memory) is the same kind as
`f22a76fcb967ee59`. `VICTORY_SHADER_LOOP_LIMIT` was not varied.

**What the timing costs**: every list of a submission is sent and waited
for alone (late wait off), each noted command gets a timestamp and a
text (`notes` in the recording line), so a timing run is slower (GPU
line 485 against about 350 ms) and its scene timing differs from a plain
run's; compare its pipelines with each other, not its frame time with a
plain run's.

**Texture spikes** (the 450-1,000 ms of "textures" at scene changes): not
detiling, not uploads. In the timing run the two spikes, 1,143 and 1,375
ms a frame of textures, were 1,119 and 1,367 ms of waiting for title
memory to hold still while the runtime changed the mapping 4,600-5,300
times a frame, holding the one lock over all of title memory alone for
1.3-1.8 s of a 1.8-2.4 s frame (the longest change 46-170 ms). Detiling
was 1-9 ms a frame, a hundred-odd textures. Detiling on worker threads
(fork pull requests #92, #271) would win those few ms; the fix is the
lock by range (fork #95, carried over): a read in place and a change of
mapping wait for each other only where their bytes meet.

### The card's time on 2026-11-25 (S-7, S-8)

Diagnostics builds of `0837d71` (base) and of it with S-8 (fork #220
carried over, windows on), one shader cache for both
(`VICTORY_SHADER_CACHE_TAG`; the translator is the same), each run 600 s
from a fresh copy of a data folder with a profile and no world save. The
runs went one at a time through the script's lock (after its fixes of
that night: earlier pairs, with two or three titles at once, were thrown
away), the titles and builds on the machine sampled every 20 s: the 5k
shots of every run below ran with no other title and no build.

| Run | 5k shots: ms (prep / GPU / back) | Clamps a frame | Notes |
|---|---|---|---|
| base (`speed-card-r1-base`) | 353 (88 / 200 / 44) | 4,672 | another title ran in its first 80 s (menus), not in the shots |
| S-8 (`speed-card-r1-s8`), right after | 325 (91 / 154 / 41) | 2,542 | |
| S-8 and `VICTORY_CARD_WINDOWS_MB=4096` (`speed-card-r1-s8-win`) | 310 (84 / 167 / 41) | | 525-621 copies on the card, 2.7-3.1 GB (941 MB before); the card at 12.6 of a 14.3 GB budget; 240 MB a frame sent up (130); another title ran during the opening's first shots, not the 5k shots |
| S-8, clamps wait only after writes (`speed-card-r2-s8b`, an hour later) | 319 (86 / 160 / 39) | 2,559, 887 of them waiting | left out: no gain |

S-8: what the clamp of an indirect execution cost was its waits, not its
work. Every execution was clamped alone, between a wait for every earlier
shader write and another, and followed by a move of the clamped records
back to the common state: the card drained around each of some 4,700 a
frame. Now (fork #220, read line by line and carried over in
`indirect.rs`, `host.rs`, `draw.rs`): the clamped records stay readable
as arguments until the next clamp (one state change per list, at its
end), a clamp's group charges the budget once instead of 64 threads
racing for it, the budget lives in the card's memory
(`VICTORY_INDIRECT_CARD_BUDGET=0` puts it back in mapped memory), and
windows (`draw.rs`, `windows`; before behind `VICTORY_INDIRECT_WINDOW=1`)
clamp up to 64 records a draw walks to in one pass. The clamps fell from
4,672 to 2,542 a frame and the card's time in the 5k shots from 200 to
154 ms. Picture: the captures of both runs show whole shots with nothing
missing (frames 150, 250 and 400 of the world; the runs reached
different shots at those frames, so no frame-by-frame comparison).
`VICTORY_INDIRECT_WINDOW_CHECK=1` (fork #220, diagnostics) clamps every
record a window serves again just before its draw and compares; it was
not run in the title. What can write a record between a window's clamp
and its draw ends the window (a dispatch, a draw whose shaders can store,
an indirect dispatch), and the title's copies into buffers are made on
the CPU at submission, before any of the list runs.

What is left of the clamps, from a captured frame's listing replayed
against the window rules (frame 1,404 of `speed-card-r1-s8`): 1,566
indirect dispatches, each clamped alone (a dispatch may write what the
next one reads), and 1,184 of 2,161 mesh draws, whose records lie
scattered over a buffer (one list reads them backwards, another 480
bytes apart; a wider step limit gains nothing). A clamp that waits only
where shader work that may write was recorded since the list's last wait
(887 of 2,559 clamps a frame waited) gave no gain (`speed-card-r2-s8b`,
GPU 160 ms against 154): the state changes of the scratch buffer around
each clamp seem to cost what the waits did. Kept on a local branch
(`card-s8b-wip`), not merged.

S-7: windows outside buffers on the card gave no gain on the card in the
5k shots (167 ms against 154) and cost memory the textures need (12.6 of
14.3 GB in use; the textures' own rule stops at nine tenths of the
budget). The passes that collapsed with S-5 read title buffers; the
windows hold vertices and constants. Off; not worth more runs.

### Copying back on 2026-11-25 (S-14)

Diagnostics build of `e28e431` (the census), 240 s each from the save at
the railing, the title alone on the machine, the second and third runs of
the build's cache (`VICTORY_SHADER_CACHE_TAG`): `speed-s2-census-count`
(`VICTORY_BACK_CENSUS=1`) and `speed-s2-census-trap` (`=2`); against
`speed-s1-diag` (201 ms a frame, copying back 44.5 ms). World medians:

| Run | ms a frame | preparing (copies) | card | copying back | census's own time |
|---|---|---|---|---|---|
| `speed-s1-diag` (no census) | 201 | 101 (55 ms, 182 MB) | 84 | 44.5 ms, 39.3 MB | - |
| counts (`=1`) | 218 | 107 (62 ms, 179 MB) | 93 | 54.4 ms, 41.9 MB | 18 ms on all threads |
| trap (`=2`) | 274 | 135 (84 ms, 177 MB) | 115 | 112.7 ms, 36.5 MB | 83 ms: 3,900 of our kernel copies a frame met an armed block and ran again opened, 37 faults |

What goes back in the world, a frame (count run): 52 MB written to title
memory, 14.6 MB of it changing it; 39.6 MB from buffer copies (36.8 from
the 97 copies in the card's memory, which fetch 75 MB of pieces for it)
plus 12.6 MB of texture read-backs (the frame line's "copying back" MB is
the first, its "textures back" the second). By the title's protection: 94 %
write-combined (`0x2404`), 6 % cached (the 174 MB heap, whose reservation
says `PAGE_NOACCESS`, and small blocks). By class, share of the bytes and
share of the samples (trap run, 11,816 samples) read by 64 presents:

| Class (copy / memory / view) | bytes | samples read | written only | untouched 64 presents |
|---|---|---|---|---|
| card buffer / write-combine / small views | 53 % | 0 of 4,933 | 0 % | 100 % |
| texture / write-combine / private | 17 % | 32 % (0.9 % of bytes) | 0 % | 68 % |
| card buffer / write-combine / private | 13 % | 0 of 1,780 | 10 % | 90 % |
| texture / write-combine / small views | 6 % | 0 of 348 | 0 % | 100 % |
| card buffer / cached / small views (174 MB heap) | 4 % | 39 % | 42 % | 19 % |
| buffer / write-combine / private | 4 % | 0.2 % of 1,195 | 40 % | 60 % |
| texture / cached / private | 2 % | 66 % | 0 % | 34 % |
| buffer / write-combine / small views | 1 % | 0 of 337 | 0 % | 100 % |
| buffer / cached / private | 0.4 % | 94 % | 6 % | 0 % |

All reads came within one present of our last write. The ten ranges with
the most bytes (1.9 to 0.7 MB a frame each: a 90 MB, a 36 MB, two 10.6 MB,
two 7 MB and a 3.5 MB title buffer in the card's memory, two 2 MB linear
textures) were never read; the 174 MB heap is the only one of them read.
The one title site among the ten commonest first accesses that reads is
`+0x4e4b680` (487 reads); the others write (`+0x35a3d6c`, `+0x4e31e9b`,
`+0x75885`, ...). The echo: of 162 MB a frame the refreshes copy into
copies, 42 MB are bytes we put back, unchanged (39.6 MB of them into
copies in the card's memory, which send them up again); 0.07 MB are bytes
we put back that the title changed since.

So: what the title's CPU reads of it is the linear textures it samples
(water), small cached blocks and the 174 MB heap, about 6 MB of the 52 a
frame; the 34 MB a frame of write-combined title buffers in the card's
memory were never read in 6,713 samples. A rule that would bring back
only what is read (not built): a block shaders wrote stays in its copy,
the copy is the truth there, and the title's pages of it (every address
that shows them) are inaccessible until a title access, a system call or
a remapping fetches and lands it, as the trap does; blocks read lately
come back eagerly. Inferred, not measured: most of the 44 ms of copying
back (the 75 MB fetched and the merges of 37 MB) and the 42 MB a frame of
echo in the refreshes and the uploads to the card.

### The submitting thread on 2026-11-25 (S-3, S-9)

Diagnostics builds of branch `worktree-agent-ab8fc3c2fb908444d`, each run
540-1,200 s from a fresh copy of a data folder with a profile and no
world save, a warm shader cache of its own, captures on. Pairs ran back to
back with the title alone on the machine (a process list every minute),
except speed-cpu-m4/m4-norelay (another session's title ran for a minute
at the start of one). Bands by draws per frame, medians of the frame-rate
lines: "room" is 4,900-5,100 draws in builds before main's S-8 and
3,000-4,900 after it (the first room at the window; main's S-8 changed the
draw count), "A" the opening's first shots (500-3,000). ms of the frame
(preparing / waiting for the card / copying back); with the relay the
card's time overlaps the preparing and the split does not add up.

| Run | Build, switches | Room | A | Notes |
|---|---|---|---|---|
| speed-cpu-base | `0837d71` (main then), defaults | 327 (79 / 202 / 37) | 434 | 3 DirectStorage requests with physical page 0 |
| speed-cpu-m2 | relay=2, fetch on a copy queue | 263 (97 / 132 / 53) | 370 | 232 requests with page 0; the yard without its people |
| speed-cpu-m4 | + put-back by changed bytes, guards held | 271 (102 / 142 / 87) | 334 | 4 requests with page 0 |
| speed-cpu-m4-norelay | the same, `VICTORY_RELAY=0` | 372 (82 / 187 / 76) | 450 | copying back 37 to 76 ms: the byte-wise search (`09908ef`) |
| speed-cpu-m7 / m7-norelay | `09908ef`, relay / relay off | 269 (96 / 155 / 56) / 374 (88 / 222 / 50) | 408 / 505 | before main's S-8 |
| speed-main-m10 | main `fc5719e`, defaults (the coordinating session's) | 316 (82 / 162 / 38) at 4,724 draws | 513 | 1 request with page 0 |
| speed-cpu-m9-norelay | `7ef54d5` (this branch on `fc5719e`), relay off | 286 (72 / 150 / 38) at 4,136 draws | 960 | A: the texture pass at 884 ms a frame (main's budget with a backlog), not this branch; 0 requests with page 0 |
| speed-cpu-m9 | the same, relay on (the default now), 256 lists in the air | 229 (93 / 88 / 64) at 4,495 draws | 454 | 6,000+ draws: 247 against 326; 8 requests with page 0 |

Picture: the captures of m9 and m9-norelay (and m7, m7-norelay) show the
same shots: the room at the window with the yard's people behind the
grille, the cell, the corridor; m9 got further into play. Shots right after
some cuts (the yard seen from outside) show wrong light for a few frames in
runs with and without the relay of these builds and not in speed-cpu-base;
the jacket's look changes from run to run in both. Not explained.

Bounds with the relay (speed-cpu-m9, the room's 2.5 minutes): at most 256
host lists in the air, past which the submitting thread waits for
landings (`VICTORY_LATE_WAIT_LISTS`; at 256 it never stood there, at 128 7-14
ms a frame in m7); host lists alive 756-797 (674 without the relay), their
scratch 128-180 MB; the card 11.2-11.3 GB in use of 14.0-14.3 GB (10.6-11.0
GB without the relay), the process 26.7-27.1 GB (25.5-25.8): flat. The
room's frame over that stretch: 278, 233, 225, 237, 212, 273, 211, 206,
217, 206 ms: no growth. Not made: a 30-minute run.

Where the submitting thread's time goes (the frame lines "inside
submissions per frame" and "guards of view memory"):
- Relay off (m6-norelay, room): 83 ms of preparing are the last flush of
  refreshes 42, the lists' steps 29 (textures 4, shader-written ranges 9),
  the write-watch asking 8, the card copies' sends and passes 2, the sweep
  2.5. In the refreshes 2,050 view copies a frame go through the guards (19
  ms guarding blocks again, 1 ms looking), 22 ms of moves (200 MB through
  the kernel). Skipping the failing write-watch asking for 2,000 known view
  ranges a frame (`f2cf0cb`) did not show in the preparing.
- Relay on (m9, room): the submitting thread waits 60-100 ms a frame for
  landings: "title memory read" 59-86 ms (a fill of upload memory 1.2-1.6 a
  frame, a title buffer copy 0.8; filling table constants on the card,
  `bd206e4`, takes only those whose flight is in the air when the list is
  recorded), "title memory changed under shader writes" 0-24 ms (m4-m7:
  55-88; one settle a frame for a page of a copy in the card's memory with
  12,000-16,000 changed runs, more than the 512 a submission sends up one by
  one), the present's settle for the sweep 13-20 ms. The relay's own
  thread waits 8-13 ms a frame for its fetches on the copy queue (96-102 ms
  on the host's queue before `cfcdb8a`).
- The title waits on no fence event and no queue waits for a fence in the
  world (the "fence waits" line stays silent): its waits are for memory
  values, which bottom-of-pipe writes behind flights meet.
### The smaller console's profile on 2026-11-25 (S-12)
Run `speed-ss-1`: this branch with `VICTORY_CONSOLE=series-s` and the
upscaler patch of fxceless/victory-fork#798 (the log's two `title patch`
lines), 420 s from a fresh copy of the user's save (it loads straight into
the game), default keys, captures, a cold cache precompiled under the lock
(19,108 containers, 317 s). Against `speed-main-m13`: main, default
profile (Series X), the same save, 420 s. RTX 5080. Whether another
session used the card during either run is not known.
Picture: the world renders on the smaller profile and is lit: the deck,
the sea, the garden and the palms, with shade that shows detail as on the
default profile. The title presents 1920x1080 instead of 3840x2160 (the
captures, halved: 960x540 against 1920x1080) and is visibly softer, with
stair-stepped palm fronds; the render targets it makes come to 1,160 MB
against 2,530. Missing on this profile only: the title's own HUD and
messages (money, health, map, tips, texts), in every frame; and the first
150 world frames (the load-in, 10,000 draws), white with a tip on the
default profile, are black. The first frames after it have a strong blue
cast that is gone 130 frames later, and the player's face and arms are
dark in shade, as on the default profile.
| Same place | Series S (`ss-1`) | Series X (`m13`) |
|---|---|---|
| load-in, ~10,000 draws | 550-1,090 ms; GPU 139-211 | 258-385 ms; GPU 134-190 |
| on the deck, 5-7k draws | 625-835 ms (preparing 106-173, GPU 162-186, back 25-42, texture passes 17-995) | 214-283 ms (preparing 83-122, GPU 37-86, back 36-55, texture passes 20-210) |
| last minute | 222-390 ms at 4,480 draws, standing under palms (preparing 62-120, GPU 128-174, back 17-31) | 141-222 ms at 2,200-2,500 draws, further along the walk (preparing 67-92, GPU 33-62, back 35-53) |
So on this card the smaller profile costs the card about twice the time
in the same place, where #798 measured 72-74 ms against ~125 on an
RTX 3090 Ti; copying back falls with the smaller targets, preparing is
the same, and the passes over textures picked by index take more. The
compute programs differ: frame 1,440 of `ss-1` ran 186 programs, 50 of
them not in frame 1,358 of `m13` (142, 6 not in `ss-1`). Which passes
cost the extra time needs a `VICTORY_GPU_TIMING=1` run of each profile.
Peak card memory 9,350 MB of 15,209 (PC memory shared 4,323 MB) against
11,857 of 13,559 (5,631). Refused and dropped programs are the same as on
the default profile (`f133e35efed2a48a` refused, `02384a60fda6f2d0`
refused by the host, one dispatch a frame each; 13 approximate wave64
programs dispatched in both). The ray-tracing builder runs on this profile
too: its stages are dropped as on the default profile (`a stage of the
ray-tracing structure builder, which is off`, 270-280 a frame against
230-283). No container the default profile had not asked for (the
requests folder stayed at 19,108; no shader translated during the run).
No device removal, no title fault in either run.

### Black shade after batch 2 on 2026-11-25 (S-12)

Main after batch 2 (`5253c9d`: the texture queue work, the measured RDNA2
shader rules, the smaller console's profile) blackened everything out of
the sun in the world: runs `speed-main-m14` (defaults) and `-m15`
(`VICTORY_F16_NEAREST=0`), from the user's save, the shot of the player
leaning on the balcony railing (frames 1,438-1,841): the house wall, the
railing, the deck and all shade black silhouettes, the sea a brighter
cyan, the character, sky and HUD as before; in `speed-main-m13`
(`before-batch2`, frame 1,414) the wall is teal wood, the railing lit. The
logs of m14 and m15 had two `title patch` lines on the default profile
(Series X): the known build's upscaler patches, meant for the smaller
console's profile only, were made whatever the profile. Sun-lit surfaces
textured and a lit sky rule out textures missing; m15 rules out the f16
rounding (the switch is in the shader cache key and the run precompiled
with it).

Run `bisect-1` (diagnostics build of this change: the patches on the
Series S profile only, every batch-2 rule on by default; 300 s from a
fresh copy of the save, cold cache precompiled under the lock, 19,108
containers in 313 s): no `title patch` line, and the same shot (frames
1,436-1,772) shows the house wall teal, the railing and deck lit wood, the
sea a deeper blue, as in m13. The 16-pixel black tiles along the bottom of
those frames are in m13 too (its frame 1,558: the tile-shaped artifact of
P-1). The depth-twin copies a frame (7 against 2) that looked like a sign
of the patches were the scene's: bisect-1 had both. Refusals as in m13
(`f133e35efed2a48a`, `02384a60fda6f2d0`). One run; the rules of batch 2
were not checked one by one.
