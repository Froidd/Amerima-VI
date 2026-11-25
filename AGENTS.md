# For agent sessions

Read this first when you start a session in this repository. It says what
the project is, where things are written down, how to check your work and
what has gone wrong before. `ROADMAP.md` has the state of the work and the
open tasks; this file has the habits.

## What this is

Amerima-VI runs an Xbox Series title natively on Windows, from files the
user supplies. Following the fork this tree is based on, the tree does not
name the title: say "the title" in comments, documents and commits. The title's x86-64 code runs
unchanged in our process; we supply the platform under it (system API,
Direct3D 12) and translate its console shader code (GFX10, AMD RDNA2) to
DXIL when it creates pipelines. The tree is fxceless's victory-gta6, a fork
of Marvisak's VIctory, with a few tools of ours on top (`ROADMAP.md`,
section 1). All of it is GPL-3.0-or-later.

State on 2026-11-24: the world renders with the title's own picture at 1 to
4 frames a second on an RTX 5080; everything the sun does not hit is black.

## Read in this order

| File | For |
|---|---|
| `ROADMAP.md` | where we are, how to build, run and measure, the working rules, the open tasks |
| `README.md` | what victory-gta6 changed and its known problems; below the line, upstream's status and set-up |
| `docs/architecture.md` | the crates and how data flows through them |
| `docs/asset-policy.md` | what may never be committed, and why |
| `docs/fork-ray-tracing.md` | what the title's ray tracing does and what is built for it |
| module docs (`//!` at the top of each file) | the design of each part; they are long and kept current |

## Where things are

| Path | What |
|---|---|
| `apps/victory` | the command line: `run`, `translate`, `precompile`, `shader-info`, `config`, ... |
| `crates/victory-shader` | console shader code to DXIL: `ir.rs`, `structure.rs`, `resource.rs`, `emit/lower.rs`, tests in `emit/*_tests.rs` |
| `crates/victory-gpu` | D3D12.X on host D3D12: `draw.rs`, `host.rs`, `shadow.rs` (copies of title memory), `inplace.rs`, `pipeline/`, `descriptor/` |
| `crates/victory-hle` | the Xbox system API |
| `crates/victory-loader` | maps and runs the title's executable |
| `crates/victory-pipeline`, `victory-game`, `victory-formats`, `victory-pe`, `victory-core` | conversion cache, title formats, platform formats, PE analysis, config |
| `xtask` | `cargo xtask policy`, `cargo xtask install-hooks` |
| `scripts/run-game.sh` | the only way to run the title |

Game files, caches, saves, logs and captures live **outside** the
repository, in the folders `victory.toml` names (`victory config` prints
them). Ask the user if you cannot find them; never copy from them into the
tree.

## Before you say something works

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --profile diag -p victory --features diagnostics -j 6
cargo test --workspace -j 6
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo xtask policy
```

- The tests run hand-written console programs on the machine's GPU. A
  translator change needs such a test (`emit/*_tests.rs` show the form).
- Tests passing says the translator is right for the shapes tested. Whether
  the picture or the frame rate changed, only a title run says: make one
  when the change could affect either, and say in your report which of the
  two you did.
- Offline, without the title: `victory translate --list <cache>/shader-requests`
  counts what does not translate among the containers the world asks for,
  and `victory shader-info --disasm <file>` shows one program.
- Compare like with like: the same scene, a warm shader cache on both
  sides, no build running during a measured run.

## Running the title

Only through `scripts/run-game.sh <exe> <name> <seconds>` (`ROADMAP.md`,
section 2). Things that have cost time:

- The title's start screen **waits for a button**. The script presses Enter
  for it (`VICTORY_KEYS`, diagnostics builds); a title started any other way
  stands at that screen at 30 frames a second until someone presses a key,
  which looks like a hang.
- The script stops only the title it started, and takes over a lock whose
  script is gone. Copies of it from before 2026-11-25 (in older worktrees)
  ended every `victory.exe` on the machine and left the lock behind when
  killed: merge `main` before running the title from an old worktree.
- Do not edit `scripts/run-game.sh` while a run uses it: the shell reads the
  file as it goes, and the run breaks.
- A run's scene depends on how fast the menus and the cutscene went: frame
  numbers do not match between runs. Compare by scene, not by number.
- Every new `victory.exe` has a cold shader cache: the first run translates
  while the title waits. Run `victory precompile` first, or do not read
  speed off a first run.
- Several sessions share the machine: a build, `precompile` or test run
  during another session's measured run spoils it (a run read 950 ms a frame
  where a quiet machine reads 290). Name measured runs `speed-*`. While
  another session's `speed-*.raw` exists in the runs folder, only work on
  the processor at four jobs or fewer may run (`cargo build`, `clippy`,
  `precompile --jobs 4`, the test suites of every crate but
  `victory-shader`: the machine has 32 threads); what uses the card for
  minutes (`cargo test -p victory-shader` or `--workspace`,
  `translate --pipelines`, another title) waits for a gap or goes into
  `VICTORY_BEFORE` of a run (run once the lock is held). The lock is first
  come, first served; keep at most two runs queued, and do not queue a turn
  for checks alone.
- Windows will not replace a running `victory.exe`: a build during a run
  fails, and it disturbs the measurement anyway.
- The automatic captures are frames whose number is a power of two; the
  first of the world is dark by design. Use `VICTORY_CAPTURE_WORLD=1` with
  `VICTORY_CAPTURE_WORLD_ALSO=150,250,400` to see the world.
- A run uses the user's data folder and may write a save into it.
- Read the log's `fps,` lines per phase, not as one average: menus run at
  30 fps with a dozen draws, the world at a few fps with thousands.

## Rules that are not negotiable

- **Nothing from the game in the repository**: no files, logs, captures,
  shader binaries or dumps, only the 16-hex program hashes logs print. The
  pre-commit hook and CI run `cargo xtask policy`.
- **Do not push, delete branches or rewrite history unless the user asked
  for that.** `main` is shared with other people; fetch before you push.
- **Do not run code fetched from elsewhere without the user's say-so.**
- **Leave other sessions' worktrees and branches alone** unless the user
  tells you they are done.
- **Work only in your own worktree.** A shell command that ends outside it
  can leave your next command in the main folder: twice an agent's
  `git checkout` there moved the shared folder onto another branch, and the
  next merge landed on that branch. Give git its folder (`git -C <your
  worktree> ...`) or `cd` into it in the same command, and never switch
  branches, commit or reset in the main folder.
- Keep the user's paths, name and e-mail out of files and out of requests
  to outside services.

## How to write here

- Doc comments say what the code does and why, in plain sentences, with
  the measurements that justified it; `shortcut:` marks where the code
  approximates the console and what would lift the limit.
- Commit subjects name the area and the change (`Shaders: ...`,
  `GPU: ...`, `GPU (diagnostics): ...`); the body says what was wrong, what
  changed, what was tested and what was not. End with your `Co-Authored-By`
  line.
- A reason a program is refused is a precise phrase (`a descriptor read
  only as data`): keep refusing what you cannot make correct, with its own
  reason, rather than translating it approximately.
- No fixes keyed on one shader hash.
- Update `ROADMAP.md` (task status, measurements) in the same change as
  the work.

## Working in parallel

At most four sessions on the machine, each in its own git worktree with its
own `VICTORY_CACHE_DIR` (copy `shader-requests` beside it), `-j 6` at most,
and the title through the script's lock. Give a delegated task its files,
its done criterion and what is already known; a second session that
re-derives the first one's findings is the usual waste.

## Lessons on record

- **Look for existing work before building.** On 2026-11-24 a day of work
  on the old tree (wave64 groups, the spill table, root views) turned out
  to be solved already in victory-gta6. Before a large translator or GPU
  task, check `fxceless/main`, upstream VIctory's `main` and its open pull
  requests for the same thing.
- **Measure first.** The refusal that looked most important by count was
  not what kept the picture black; the frame's pass order (the capture's
  `ops.txt`) and the render-target dump said more than the counts.
- **A base that renders beats a merge of two that do not.** When two trees
  implement the same thing differently, take one whole and carry the
  other's unique pieces over, one commit each.
