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
| Light in shadow | missing: what the sun does not hit is black (most of the ground in the opening shots) |
| Speed in the world | 1-4 fps (230-1,000 ms per frame); 1,000-3,400 draws per frame, about 50 dropped |
| Shaders | offline (`VICTORY_HOST_WAVE=32`), 11 of the 19,108 containers the world asked for do not translate (72 before the P-1 and P-2 work); a world run on the merged tree has not been counted yet |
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
- `VICTORY_SHADER_LOOP_LIMIT=32` for long runs: others report device
  removal without it on some cards. It is part of the shader cache key.

### Shader cache

The cache key includes the executable and the translation settings, so
every new build starts cold and translates while the title waits. Each run
keeps the containers the title asks for in `<cache>/shader-requests`; with
the title closed, translate them all into the cache:

```sh
target/diag/victory.exe precompile --jobs 6
```

Same exe and same translation settings (`VICTORY_SHADER_LOOP_LIMIT`, the
wave switches) as the runs. Refusals are cached too. The offline census of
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
| Frame time split | the `fps,` lines: preparing (copies, textures), GPU, copying back; draws and drops per frame |
| Refused programs | `shader does not translate` lines (reason and program hash) |
| Dropped work | `dropped N/frame without a host pipeline` lines, by program |
| Approximate wave64 programs | `dispatch of a wave64 program translated approximately` lines, once per program; the last one's `programs=` is how many the run dispatched. Offline: the `wave64` lines of `translate --list` (form per program, the approximate ones by what keeps them from an exact form) |
| Per-pipeline GPU time | `VICTORY_GPU_TIMING=1`: ms per frame, command count and the longest command per pipeline |
| Device removal | `VICTORY_D3D12_DRED=1` names the commands that ran; costly, keep it off otherwise |
| Pictures | `VICTORY_CAPTURE=<dir>`: frames whose number is a power of two; `VICTORY_CAPTURE_FRAMES=<n,...>` named frames; `VICTORY_CAPTURE_WORLD=1` frames counted from the first frame of 500 draws or more, `VICTORY_CAPTURE_WORLD_ALSO=<n,...>` more of those; `frame-<n>-ops.txt` lists the frame's passes |
| Every render target | `VICTORY_DUMP_TARGETS=1` with the frames above |
| Skip suspects | `VICTORY_SKIP_PIPELINES=<16-hex hash>,...` |
| Another adapter | `VICTORY_D3D12_ADAPTER=<part of its name>`, `VICTORY_D3D12_WARP=1` (software) |

The tree reads about 140 `VICTORY_*` switches. Each is described in a
comment where it is read (`grep -rn VICTORY_NAME crates apps`); most are
diagnostics or experiments that are off by default. The ones that change
speed or the picture and are **off by default**: `VICTORY_INPLACE` (title
memory in place), `VICTORY_LATE_WAIT`, `VICTORY_RELAY`, `VICTORY_WIDE_BACK`,
`VICTORY_CARD_BUFFERS_MB`, `VICTORY_BVH_BUILDER` (ray tracing).
`VICTORY_WAVE_WIDE` is on where its barriers are proved (`=1`: everywhere,
the form that lost the card in runs 121-124; `=0`: off).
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
| P-1 | **Light in shadow.** The title's ray-traced bounce light and its ray-traced lamp and sun shadows do not run, so what the sun does not hit is black. `docs/fork-ray-tracing.md` says what the title does and what is built (`VICTORY_BVH_BUILDER`, off by default: 59 of 64 trace programs translate, nothing is lit by them yet). Since 2026-11-25 all 53 builder programs have host pipelines and the builder runs (quarantined run `bvh-q1`: no device removal), but title memory by address runs out of copies within seconds (1,023, `memory.rs`) and the world drops to 0.2-0.4 fps; that is the next step | shadowed ground and interiors are lit in a capture | todo |
| P-2 | Programs still refused. Offline census (`VICTORY_HOST_WAVE=32`, 19,108 containers): 72 refused before, 14 after (2026-11-24). Done: `a descriptor read only as data` (35 heap textures read for their sizes: the host's table of view kinds by slot, `SLOT_KINDS`), `v_permlanex16_b32`/`v_permlane16_b32`, `v_cvt_f32_f64` and wave sums of doubles (bit for bit), `the first half of an interpolation` (8), a table buffer's record count (`USER_VIEW_RECORDS`, ceb5eb68cd99cb07); the 10 lane-mask programs translate since the merge of 90228a7. Left: 5 compute programs that read a heap buffer view's address and walk memory by it (`a descriptor's address or format read as data`: needs view addresses by heap slot), 5 `a wave sum of doubles where not every lane runs` and 4 other "where not every lane runs" (wave64 in host waves of 32, with the wave64 work). None of it run in the title yet | each reason fixed or shown not to matter for the picture | doing |
| P-4 | **Wave64 compute programs in an approximate form.** On a host of 32-lane waves a console wave64 program whose cross-lane code cannot be given a group barrier runs with each host wave taking its own wave-wide results. Offline (`VICTORY_HOST_WAVE=32 victory translate --list`): 203 programs get another form, 19 of them approximate (30 on the morning of 2026-11-25, 39 before); 9 of the 16 bound in a 7-minute world run are left. Made exact: slots of several dwords in the allocation idiom, a register written again under the idiom's own condition, a wave's result combined into group memory by one lane; then (evening of 2026-11-25) the form with the lane branches taken wave-wide (`emit::widen`), on by default wherever the module as written is proved to bring every thread of the group to each group barrier alike (`emit/bitcode/converge.rs`; `VICTORY_WAVE_WIDE=1` the old unproved form, `=0` off) and built from the program as it is: 25 programs use it, among them 4 of the 7 bound light loops in which every lane takes every light of the wave's OR (ce2378e5e8711aad, 136986812880cead, the light-atlas c06aa62112ffba4c and 2561af9577c47289), the wave-minimum test 0a5d4f9047b3dce4, the first-lane reads 0a5ecfee6b79e13b and c4183d3cbee28e8e, the compaction 8dd8d739047fe557, and 5 that still needed 64-lane waves (369cbe906ea72764 and 2cc4c197ee29e291 of the LDS programs). Runs 121-124's lost card in the light-atlas programs was most likely the old form's base (without skips): a wave with no lane left walked a wave-wide loop whose exit asks the lanes, to the iteration limit, two barriers a round. Also fixed: a lane loop's exit block was taken as one every lane runs (two exact forms that exchanged there are approximate now: c1eee35dbc50a9ef, da903250b26c2b55); `lane_uniform` reads every operand (fxceless/victory-fork#354). Left, bound: 3 light loops (be14e72d86362031, a53a7977fe762268, b7953a05b189dfc1) and d3e5b737ea7cc150, whose wave-wide form the proof refuses only for a lane loop before the first exchange that the iteration limit closes by the program's end (a thread held there leaves, the next barrier waits for it: an exit to the loop's end instead would lift it); 3 tests that pick a path in groups of several console waves (fa0bd10a35bfef3c, ce79e9eba7ae0348, 20b78ee12ecdb57d: no wave-wide form there); e4a9f58e3acfcf7b (a waterfall loop the wave-wide form refuses). One title run with it (2026-11-25, 420 s planned): the title's own code faulted 35 s into the world, as the run before it on this machine did (the saved-game pitfall of section 2?); no device removal until then, with ce2378e5e8711aad, 136986812880cead, 369cbe906ea72764 and 8dd8d739047fe557 in the wave-wide form bound and given host pipelines; the light-atlas pair was bound but had no pipeline yet, so the form is not confirmed in a run for them. Open leads: the forms without skips walk lane loops with EXEC clear, which a `vccz` exit keeps going to the iteration limit in those lanes (not measured); a `v_readfirstlane_b32` that is a program's only cross-lane step is taken per host wave without being counted (#354's other half) | every bound program exact, or shown to give each thread the console's result | doing: 20 made exact, 19 left and counted |
| P-3 | The first gameplay room is sometimes not drawn after the cutscene (README, known problems) | reproduced and explained | todo |

### Speed

| ID | Task | Done when | Status |
|---|---|---|---|
| S-1 | Per-pipeline GPU table on this machine (`VICTORY_GPU_TIMING=1`); others measure the GPU at about 93 % compute, with two passes worth 73 ms | the table is in section 5 with the top passes named | todo |
| S-2 | Title memory in place (`VICTORY_INPLACE=1`, `2`): measure against the default here, and what keeps level 2 from being the default | numbers in section 5; a decision on the default | todo |
| S-3 | Submissions ahead of the wait for the card (`VICTORY_LATE_WAIT`, `VICTORY_RELAY`): measure; not together with `VICTORY_INPLACE=2` (see `inplace.rs`) | numbers in section 5 | todo |
| S-4 | The slowest compute passes at half resolution or cheaper forms, once S-1 names them | GPU time per frame down, same picture | todo |

### Stability and tooling

| ID | Task | Done when | Status |
|---|---|---|---|
| T-1 | Three 30-minute runs with `VICTORY_SHADER_LOOP_LIMIT=32`; note every device removal and title crash | a list with frame, command and pipeline | todo |
| T-2 | A scripted world entry from a fresh data folder (`VICTORY_KEYS` through first boot), so measured runs do not share a save | `scripts/` has it; three runs in a row reach the world | todo |
| T-3 | The title's watchdog on long loads: the old tree had `VICTORY_NO_WATCHDOG` (loader hooks); bring it over if a load is killed here | a long load survives, or it is shown not to be needed | todo |
| T-4 | About 24 GB of memory in use during play (README) | where it goes is known | todo |
| T-5 | Lints this fork lets through in `Cargo.toml` (`undocumented_unsafe_blocks` and style lints) | the allows are gone | todo |

### Later

Character control and the HUD over the real picture, audio in the world,
saves made and loaded in the world, release-build defaults, AMD and 8 GB
cards, Series S mode.

## 5. Measurements on record

Machine: RTX 5080 16 GB, Windows 11. Diagnostics build, plain runs.

| Build | World ms/frame | Preparing | GPU | Copy-back | Draws (dropped) | Notes |
|---|---|---|---|---|---|---|
| victory-gta6 `1684989` | 230-560 | 69-235 | 105-237 | 29-69 | 1,088-3,454 (47-447) | cold shader cache; first run on this machine |
| `main` `db8bde1` (the same plus our tools) | 237-1,070 | 70-780 | 100-161 | 28-99 | 446-3,541 (53-1,778) | the slow lines are texture loads at scene changes |

The old tree's numbers (0.2-1 fps, black world) are in the roadmap at tag
`pre-fxceless-base`.
