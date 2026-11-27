# Artificial UMA for the RTX 4060: research, diagnosis and design

Status: **stage 1 written, not compiled or run yet** (§8). No number in this
document was measured by the author of the design. Figures marked *(measured)*
come from the owner's runs: in `docs/nvidia-plan.md` / `docs/findings.md`, or in
§0 below. Every other performance statement is a **theoretical expectation**
until a run shows it.

## 0. The probe run of 2026-11-27 *(measured)*

The setup: the `rtx4060` profile (rays on), `VICTORY_INPLACE_PROBE=1` and
`VICTORY_LOG=info`, 5 minutes, the owner's save. Driver 621.24. Resizable BAR is
absent from the BIOS.

- **Opening title memory as GPU memory works on this driver:**
  - `OpenExistingHeapFromAddress` (private memory, whole): ok.
  - `OpenExistingHeapFromAddress1` (part of an allocation): ok.
  - `OpenExistingHeapFromFileMapping`: ok for a committed section, refused for
    a reserved one (`0x80070057`).
  - The GPU reads and writes the bytes, and the CPU sees the GPU's writes.
  - Section views can be made read-only, so the write guards keep working, and
    unmapped under the heap.
  - The page pool's four sections (220, 297, 185 and 3,977 MB) are made
    reserved today, so they are refused until `xmem` makes them with
    `SEC_COMMIT`.
- **The copy engine reads 64 MB in 5.3-5.8 ms**, about 11-12 GB/s, the same
  from opened title memory as from today's shared buffers. That is the PCIe
  4.0 x8 figure the cost model uses.
- **The card's budget was 7,189 MB at the start and 6,703-6,924 MB in the
  world.** The process used **7,642 MB in the world: over the budget.** 160
  card copies were turned down. The PC had 1.5 GB of physical memory free.
- **Residency waits:**
  - 31,000 `MakeResident` waits took **27.4 s** in all, the longest 1,031 ms.
  - 19,000 mapping waits took **4.7 s**, the longest 177 ms.

  Most of both came in the world.
- **Frames in the world: 180-520 ms** (2-5.6 fps).
  - Preparing: 63-168 ms, of which copies were 22-62 ms for 70-110 MB.
  - Copying back: 20-42 ms.
  - The card: 27-300 ms.
  - The submitting thread waited for the card 42-97 ms.
- **Earlier, measured** (bug journal, s2-spillprio): texture blocks at the
  lowest residency priority did *not* keep the card copies on the card when
  over budget. Priorities are therefore not a fix for being over budget; the
  manager must keep the process under it. §5's row on priorities is withdrawn.

## 1. What "Artificial UMA" means in this project

VIctory runs an Xbox Series title. The title assumes the console's memory model:
one physical GDDR6 pool that CPU and GPU both address with the same pointers. It
writes vertex data, constants and indirect arguments with the CPU and points the
GPU at them with no copy and no API call.

On the host, title memory is already ordinary PC memory. `victory-hle` `xmem`
serves it with `VirtualAlloc2` and page-file sections. **So the unified address
space already exists.** What the host lacks is a GPU that can read that memory at
VRAM speed. The current layer solves this by **mirroring**:

- **Noticing writes:** a write watch plus guards (`watch.rs`).
- **Copying title bytes** into host copies (`shadow.rs`).
- **Uploading** the changed bytes to card-side copies (`Host::card_before`).
- **Finding shader writes** with hashes on the card and compares on the CPU.
- **Landing** shader writes back (`land.rs`, `card_back`).

This corrects the brief's premise ("reserves system RAM and simulates a unified
pool"). The layer does not suffer from too little RAM exposed to the GPU. It
suffers from the cost of keeping two copies coherent, and from placement
decisions that are scattered, static and made once.

The Artificial UMA is therefore defined here as:

> The title's own memory is the **system tier**, GPU-visible where the driver
> allows it. VRAM is a **managed cache** in front of it. One central manager
> decides, from measured access, what is cached on the card. It moves bytes with
> the GPU's copy engine instead of the CPU, and keeps the process inside the
> DXGI budget, so the OS never demotes memory behind our back.

## 2. Research summary

### 2.1 Xbox Series X|S (architectural reference only)

- **Series X has 16 GB of GDDR6 on a 320-bit bus, in two interleaves.**
  - 10 GB "GPU optimal" at 560 GB/s.
  - 6 GB "standard" at 336 GB/s. The OS reserve lives here, leaving about
    13.5 GB for titles.
- **Series S** has 10 GB: 8 GB at 224 GB/s and 2 GB at 56 GB/s.
- **One physical pool.** The CPU and GPU see the same pages. No copy is ever
  needed to share data. Bandwidth differs by *address range*, not by *processor*.
  Titles place render targets and hot GPU data in the fast range through XMem
  memory types.
- **The console's answer to limited memory is streaming, not more memory.**
  The Velocity Architecture combines an NVMe SSD, hardware zlib/BCPack
  decompression and Sampler Feedback Streaming, so that only the texture pages
  actually sampled are resident.
- **Lessons for the PC design:**
  1. Bandwidth tiers are a placement decision made by *usage*.
  2. Zero-copy CPU/GPU sharing is the baseline the title is written for. Every
     copy we add is overhead the title never budgeted.
  3. The title has its own streamer with a memory budget. Lowering that budget
     (the open research item in `nvidia-plan.md`) works *with* the title instead
     of against it.

### 2.2 The target PC

| | Value | Consequence |
|---|---|---|
| RTX 4060 VRAM | 8 GB GDDR6, 128-bit, 17 Gbps ≈ 272 GB/s, 24 MB L2 | Fast tier |
| Link | PCIe 4.0 **x8** (the 4060 is an x8 card): ≈ 15.75 GB/s theoretical per direction, ~12-13 practical | The system tier as the GPU sees it is **~20x slower than VRAM** |
| DDR4-2666 dual channel | ≈ 42.7 GB/s theoretical; a CPU memcpy ≈ 15-20 GB/s | CPU copies of 117 MB a frame *(measured volume)* cost the submitting thread 30-40 ms *(measured)* |
| DXGI local budget | 6.6-7.2 GiB *(measured)*, not 8 | The budget, not the physical size, is the limit |
| Resizable BAR | Reported **off / unavailable** on the owner's board *(owner's note)* | No CPU-visible VRAM beyond the legacy 256 MB window, which D3D12 does not expose |

Rule of thumb: a resource the GPU reads at more than ~50 MB a frame from system
memory costs more than 4 ms of PCIe time per frame. FSR 4's tensors read from
system memory cost 131 ms; from VRAM, 3.4 ms *(measured)*.

### 2.3 D3D12 memory types

| Heap | Memory pool on a discrete GPU | CPU | Use here |
|---|---|---|---|
| `DEFAULT` | L1 (VRAM) | none | Hot GPU data, render targets, card copies |
| `UPLOAD` | L0 (system), write-combined | write-only (reads are uncached and very slow) | Transient upload rings |
| `READBACK` | L0, write-back | read | GPU→CPU landing rings |
| `CUSTOM` L0 `WRITE_BACK` | L0, cached | read/write, fast | CPU mirrors, cold GPU buffers (GPU reads over PCIe) |
| `CUSTOM` L1 `NOT_AVAILABLE` | L1 | none | Same as `DEFAULT`; used by `pool.rs` |
| `GPU_UPLOAD` | L1, CPU-mapped through the BAR | write (reads cross PCIe, GPU L2 and VRAM: very slow) | CPU-write-once, GPU-read-many data. **Only with ReBAR** |
| Opened from title memory (`OpenExistingHeapFromAddress[1]`, `OpenExistingHeapFromFileMapping`) | L0 | the title's own pages | **Zero-copy system tier** (`inplace.rs`) |

**GPU upload heaps** need three things: `D3D12_OPTIONS16.GPUUploadHeapSupported`,
ReBAR enabled in the BIOS, and driver and runtime support. The preview also
required developer mode. The repository does not ship the Agility SDK, so
support depends on the OS's inbox D3D12. They are **not** a universal win:

- CPU reads of them are catastrophic.
- Every byte in them counts against the same 8 GB budget.
- CPU writes cross PCIe exactly like a copy-queue upload would.

They save one copy, the staging footprint and copy-queue latency. They help most
for data the CPU writes every frame and the GPU reads several times. On the
owner's PC they are expected to be **unsupported** unless ReBAR can be turned
on. The design detects this and keeps the path optional.

**Resizable BAR on NVIDIA:** a BIOS setting ("Above 4G decoding" plus
"Re-Size BAR", CSM off) *and* a per-application driver profile. NVIDIA enables
ReBAR behaviour only for whitelisted executables; Profile Inspector can force
it. D3D12 gives no direct "BAR size" query. Only `GPUUploadHeapSupported` is
observable, and the design treats that flag as the authority.

**Residency:**

- `MakeResident` blocks. `EnqueueMakeResident` signals a fence instead, so the
  GPU can `Wait` on it while the CPU continues.
- `Evict` is safe only for objects that **no in-flight or future submission can
  reach**. With bindless descriptor heaps, which the title uses ("slots picked
  by index"), **every texture in a bound heap is reachable**. Evicting one is a
  page fault and a device removal, and the run history shows that is real.
- `SetResidencyPriority` (`ID3D12Device1`) tells VidMm what to demote first
  when over budget. Demotion moves memory to system RAM and keeps it
  GPU-accessible, slowly but safely.
- `RegisterVideoMemoryBudgetChangeNotificationEvent` delivers budget changes.

**Placed resources:** suballocation from heaps of 64 MB. The existing pool
measured an allocation at ~310 µs versus 6 µs for a placed resource
*(measured, AMD)*. Residency is then per heap, not per resource.

**Buffers on copy queues** follow implicit state promotion and decay
(`COMMON` ↔ `COPY_*`). Cross-queue use of buffers needs fences, not barriers.
Textures need explicit transitions on the direct queue.

### 2.4 DirectStorage: evaluated, not adopted

- **The title's own DirectStorage is already served** (`hle/modules/dstorage.rs`):
  a worker pool reads files, inflates zlib and unpacks BCPack **into title
  memory**, because the title's CPU may read the results.
- **GPU decompression does not fit the title's data.** Host DirectStorage GPU
  decompression is built around GDeflate. The title ships zlib and BCPack, so
  using it would need offline transcoding of the title's archives, which is
  outside this layer's remit.
- **GPU destinations would bypass title memory** and break the semantics the
  title expects.
- **What remains is the NVMe queueing of file reads.** That only helps if the
  dstorage workers prove to be a bottleneck, and no measurement says so.

**Decision:** no DirectStorage dependency now. To revisit, the dstorage workers
would have to show up in a timeline.

### 2.5 Techniques from engines and GPU memory managers

The relevant references:

- **D3D12MA** and **VMA**: TLSF/linear suballocation in large blocks, budget
  queries, defragmentation by moving allocations.
- The **D3D12 Residency Starter Library**: LRU over heaps with fences.
- Engine streamers: priority by screen-space use, and hysteresis so assets do
  not thrash.

Adopted:

- **Segregated pools** by memory class *and* lifetime: persistent blocks versus
  per-frame linear rings. Lifetimes that differ fragment each other.
- **Deferred release by fence value**, not by time.
- **Budget partitioning** with headroom below the DXGI budget.
- **Pressure states with hysteresis.**
- **Migration as the only defragmentation tool.**
- **Priority hints instead of eviction** for anything bindless-reachable.

## 3. Diagnosis of the current implementation

Kept, because it works and is measured:

- The write watch and its 4 KiB parts.
- AVX2 compares.
- Card-side hashing of shader-written ranges.
- The relay and flights (asynchronous settlement).
- The 64 MB texture pool.
- Replay tooling.
- The in-place probe.

**A rewrite is not justified.** It would discard ~190k lines of correctness work
for no architectural gain.

Problems, by priority:

1. **The CPU copies title memory on the submitting thread.** Each card copy has
   a full-size PC-side `staging` mirror (`Card::staging`, `CUSTOM L0`). Title
   bytes are memcpy'd into it, then `CopyBufferRegion`'d to the card. That is
   two copies, the first on the critical thread: 30-40 ms a frame
   *(measured)*. It also doubles the system memory of every card copy.
2. **Placement is decided once, at creation, by fixed fractions.**
   - Card copies: 80 % or 97 % of the budget, and a `card_limits` share.
   - Windows: 80 %.
   - Textures: `resource::room`, about 90 %.
   - Plus `VICTORY_TEXTURE_RAM`, `DROP_MIPS` and `SPILL`.

   A copy turned down "is not asked for again" (`shadow.rs`). Nothing is ever
   promoted or demoted after creation, and no access data drives any of it.
3. **There are no residency priorities.** When textures go past the budget
   (`VICTORY_TEXTURE_SPILL`), VidMm demotes whatever it chooses, including hot
   buffers, and the frame rate fell to a third *(measured)*. The OS's
   eviction is blind because we never tell it what matters.
4. **There are synchronous residency waits on allocation paths.** Every committed
   allocation is `CREATE_NOT_RESIDENT` + blocking `MakeResident` + a
   fence-waited dummy copy on an "aside" queue (`host.rs` `resident`,
   `mapped`). This is correct, because it fixed page faults. It is also
   per-allocation and on hot paths. Per-block residency, done ahead, gives the
   same safety.
5. **Card copies are committed resources, one per title buffer** (3,428
   *(measured)*). That means per-resource kernel objects, 64 KiB alignment
   waste and per-resource residency work.
6. **Time-based reuse** (`pool.rs` `REST` = 2.5 s) holds freed memory far
   longer than any submission. The submission counters exist
   (`host::submissions`), so exact fence-based retirement is possible.
7. **The budget is read in many places** (`host.video_memory()`, called from
   several allocation paths), and each applies its own threshold. No component
   owns the budget.

## 4. Architecture

A new module tree `crates/victory-gpu/src/uma/`, under one switch
(`VICTORY_UMA=1`) so that every stage can be A/B-measured against today's code,
as the project does for every change.

```
                 ┌───────────────────────── uma::Manager ─────────────────────────┐
 title memory ──►│ caps      budget/pressure    placement    residency   migrate  │
 (xmem)          │ (detect)  (one governor)     (scoring)    (priority,  (copy    │
                 │                                            evict      queue,  │
 shadow.rs ─────►│      Allocation handles (stable id, generation, location)      │
 texture.rs ────►│                                                                │
 pool.rs   ─────►│ pools: DeviceLocal │ DeviceMapped │ HostCached │ Upload ring │ Readback ring │ TitleHeap │
                 └────────────────────────────────────────────────────────────────┘
```

### 4.1 `uma::caps`: hardware detection, once at start

Detected and logged as one "uma capabilities" line:

- **From DXGI:** adapter vendor and device id, `DedicatedVideoMemory`,
  `SharedSystemMemory`, and local and non-local budgets.
- **From the D3D12 device:**
  - `ARCHITECTURE1` (`UMA`, `CacheCoherentUMA`). An integrated GPU makes the
    whole design collapse to "everything L0, no migration".
  - `ResourceHeapTier`: tier 2 allows buffers and textures in one heap; tier 1
    forces separate pools.
  - `OPTIONS16.GPUUploadHeapSupported`.
  - Whether `ID3D12Device3` (`EnqueueMakeResident`, `OpenExistingHeap*`) and
    `ID3D12Device13` (`OpenExistingHeapFromAddress1`) are available.
- **ReBAR:** reported as "in use by D3D12" iff GPU upload heaps are supported.
  Never assumed from the vendor. The log says plainly when it cannot be
  determined.
- **Measured PCIe upload and download bandwidth:** a 64 MB copy-queue transfer
  L0→L1 and L1→L0 timed with copy-queue timestamps, about 10 ms at startup.
  This feeds the cost model instead of a hard-coded x8 or x16 guess.
- **The in-place probe** (existing `inplace.rs`): which of the three opening
  calls the driver accepts.
- **System RAM** total and available, and commit headroom (existing
  `residency.rs`).

### 4.2 `uma::budget`: one governor

- **Budget sampling:** sampled per frame, plus immediately on the budget-change
  event.
- **Target** = DXGI local budget − headroom. Headroom is `max(256 MB, 4 %)`,
  plus the bytes of allocations the OS reports in use but we do not own:
  `CurrentUsage − our tracked bytes`, i.e. swap chain, driver and other heaps.
- **The target is split into classes**, each with a floor and a soft cap:
  - **Fixed:** render targets, descriptor heaps and our scratch. Never moved;
    reserved first.
  - **Hot buffers:** card copies.
  - **Textures.**
  - **Mapped:** GPU upload heaps, when present.
  - **Spare blocks.**

  Classes borrow unused room from each other. When a class is short, the
  lowest-scoring allocations of a class *over* its share yield first.
- **Pressure states**, with hysteresis on the way down:
  - **Normal** (< 85 % of target).
  - **Elevated** (85-95 %): no speculative growth, spare blocks released.
  - **Critical** (> 95 %): demotions scheduled, texture admission limited to
    what is drawn.
  - **Over** (> budget): emergency demotion, and a warning naming the classes.
- **Single source of truth:** this replaces the thresholds in `card_room_for`,
  `window_room_for`, `window_mapped_for`, `resource::room`, `pool::room` and
  `card_room_kept`. Those call `uma::budget::admit(class, bytes)` instead. When
  the switch is off they keep today's code.

### 4.3 Pools: each with one purpose

All pools are suballocated from placed heaps. Persistent pools use a TLSF-style
best-fit allocator (the existing `Ranges` in `pool.rs` grows into it). Transient
pools are linear rings.

| Pool | D3D12 | Block | For | Never for |
|---|---|---|---|---|
| `DeviceLocal/Buffers` | `DEFAULT` heap, buffers only | 64 MB; 4 MB "small" heap for buffers < 1 MB | Card copies of hot title buffers, our UAV scratch | CPU access |
| `DeviceLocal/Textures` | `CUSTOM L1 NOT_AVAILABLE` | 64 MB (today's pool) | Title textures, render targets (separate blocks: different lifetime) | |
| `DeviceMapped` | `GPU_UPLOAD` | 16 MB | CPU-write-only windows and constants read many times by the GPU | anything the CPU reads; disabled without ReBAR |
| `HostCached` | `CUSTOM L0 WRITE_BACK` | 64 MB | CPU mirrors that must be diffed, cold GPU buffers, landing targets | hot GPU reads |
| `UploadRing` | `UPLOAD` | 2 × 64 MB ring, retired by fence | Per-submission dirty-range uploads when no title heap exists | persistent data |
| `ReadbackRing` | `READBACK` | ring, retired by fence | Fetching shader-written pieces | |
| `TitleHeap` | opened on title memory (`inplace.rs`) | the title's own allocations and sections | Zero-copy system tier: the GPU reads title bytes directly; the source of card-copy refreshes | hot GPU reads (it is L0 over PCIe) |

- **Fragmentation is limited by:**
  - Size classes, with the small-buffer heap separate.
  - Lifetime segregation: rings never touch persistent blocks.
  - Best-fit with the fullest block first (as committed in `ee463bc`).
  - Migration compaction of a nearly empty block when under pressure: move its
    few live allocations, then release the whole block.

### 4.4 Allocation handles and location tracking

The rest of the layer holds a `uma::Handle`, not an `ID3D12Resource`. The
manager keeps, per handle:

- **Identity:** kind (title buffer copy, window, texture, render target or
  scratch) and size.
- **Location:** current pool, block and offset, GPU VA, and a **generation**
  that increments on every move.
- **Access statistics** from what the layer already knows per submission:
  - GPU bytes declared read (the ranges each submission's draws read, already
    computed for refreshes).
  - GPU bytes declared written.
  - CPU bytes refreshed (from the write watch).
  - Last frame used.
- **Lifetime state:** live, migrating (old and new location both valid), or
  retiring (freed at a fence value).
- **Residency priority.**

The GPU VA is what descriptors and root arguments carry. A move is therefore
only visible at a **submission boundary**. The submission that first sees the
new generation must rebuild any view naming the old VA. Root descriptors are
already written per draw. **Open question to verify before Stage 4:** which
descriptor records of title buffer copies are cached across submissions
(`descriptor/host.rs`), and therefore need a generation check.

### 4.5 Placement policy

The cost model uses the measured link bandwidth `B_pcie` and VRAM bandwidth
`B_vram`. Per handle, over an exponentially decayed window of ~2 s of frames:

```
gpu_cost_if_host  = gpu_read_bytes_per_frame / B_pcie
gpu_cost_if_card  = gpu_read_bytes_per_frame / B_vram
refresh_cost_card = cpu_written_bytes_per_frame / B_pcie   (copy engine, async)
benefit           = gpu_cost_if_host − gpu_cost_if_card − refresh_cost_card
migration_cost    = size / B_pcie (one-off), amortised over the expected residence
score             = benefit / size        (benefit per VRAM byte)
```

- **Promotion** happens when the score exceeds the lowest score on the card by a
  margin (×1.5) *and* the class has room, or a lower-scoring handle can yield.
- **Demotion** happens only under Elevated or higher pressure, lowest score
  first, and never for a handle moved in the last N = 5 s (anti-thrash).
- **Kind rules:**
  - Render targets and depth: always on the card (fixed).
  - Shader-written buffers: on the card, because writing over PCIe is the
    worst case.
  - A title buffer the GPU never reads in the window: stays in the system tier.
  - Textures: placed by the texture queue's priority. Today that is by slot
    index; with this design, by "was drawn". Demoted only through priority
    hints (§4.6).
- **The first placement** uses the kind's prior: big buffers go to the card, as
  measured. After that, measurements decide.

### 4.6 Residency

- **New blocks are made resident ahead**, on a background thread, with
  `EnqueueMakeResident` and a fence:
  - A block becomes usable when its fence has completed *and* every submission
    begun before it has finished. This is the existing "ripe" rule; the page
    faults of 2026-11-25 are why it exists.
  - The per-allocation blocking `MakeResident` and the aside-queue wait leave
    the hot path entirely, because placed resources in a resident block need
    neither.
- **`SetResidencyPriority`** on every heap:
  - `MAXIMUM`: render targets, our scratch, descriptor-backed fixed objects.
  - `HIGH`: hot buffers.
  - `NORMAL`: textures drawn recently.
  - `LOW`: textures not drawn for a while, and cold buffers in VRAM.

  If the process does go over budget, VidMm then demotes the right memory.
  Demotion is safe for bindless-reachable memory; eviction is not.
- **`Evict` is used only on objects no descriptor can name:** spare empty
  blocks, idle rings and released windows. An evicted spare block is restored
  with `EnqueueMakeResident`, much cheaper than re-creating it.
- **No eviction of textures in bound heaps, ever** (see §2.3). The brief asked
  to "evict resources when necessary". For this title, the correct mechanism is
  priority plus demotion, or migration of the texture to `HostCached` by copy.

### 4.7 Migration engine

- **One copy queue of its own, with one timeline fence.** A per-frame byte
  budget defaults to 2 ms × `B_pcie` (~25 MB on x8), so migration never
  competes visibly with refresh traffic.
- **Promotion of a buffer:**
  1. Allocate in the destination pool.
  2. Copy the whole buffer from its current location on the copy queue.
  3. The direct queue `Wait`s on that fence value. No CPU wait.
  4. At the next submission boundary, swap the location (generation + 1).
  5. Retire the old location at the fence value of the last submission that
     could see it.

  The resource stays readable at the old location throughout.
- **Shader writes during a move:**
  - A buffer with shader writes *declared in flight* is not moved.
  - CPU writes during the copy are caught by the write watch as usual and go to
    whichever location is current at the next refresh.
- **Textures** move by the same protocol, with explicit transitions on the
  direct queue (`COMMON` ↔ `COPY_SOURCE`/`COPY_DEST`). This is a later stage.
- **Card-copy refreshes** (the biggest win, §5) reuse the same queue:
  - Dirty ranges are copied **from `TitleHeap` (title memory itself) to the card
    copy by the copy engine**.
  - The CPU memcpy into `Card::staging` and the staging mirror disappear for
    copies whose title memory can be opened.
  - Where it cannot be opened, the dirty ranges go through the `UploadRing`:
    still one CPU copy, but no persistent mirror.
  - The dword-level diff (`send_changed`) needs a previous image. It is kept
    only for handles whose measured CPU write volume makes the diff worth its
    mirror.

### 4.8 Synchronization

- **One timeline per queue**, with submission numbers mapped to fence values.
  Everything retires by fence value: rings, freed blocks, old migration
  locations. `pool.rs` `REST` (2.5 s) becomes exact.
- **Cross-queue dependencies are GPU waits** (`ID3D12CommandQueue::Wait`). The
  CPU waits only where the title's CPU must read GPU results, which the
  existing learned-writes and relay logic already narrows.
- **No new locks on the submitting thread's hot path:**
  - Statistics are per-thread counters folded once a frame.
  - Placement decisions run on the once-a-second sweep and per-frame tick, never
    inside a refresh.

### 4.9 Degradation by hardware

| Detected | Behaviour |
|---|---|
| Integrated or cache-coherent UMA | Everything `HostCached`/`TitleHeap`, no migration, no card copies |
| No GPU upload heaps (no ReBAR) | `DeviceMapped` disabled; uploads through the copy queue (expected on the owner's PC) |
| GPU upload heaps | `DeviceMapped` for CPU-write-only, GPU-read-many windows, capped by the budget class |
| `OpenExistingHeap*` refused | No `TitleHeap`; refreshes through the upload ring |
| Budget ≤ 8 GiB | Larger headroom, priorities mandatory, texture admission by "drawn" |
| Low system commit (< 2 GiB) | Rings shrink, no spare blocks kept, `HostCached` growth refused (existing `residency.rs` signals) |
| Different vendor | Nothing vendor-specific in the code path. Bandwidths are measured, not assumed |

## 5. Expected effect (theory, to be measured)

| Change | Mechanism | Expected effect | How it is measured |
|---|---|---|---|
| Copy-engine refresh from `TitleHeap` | Removes the CPU memcpy of ~117 MB a frame and the staging mirror | Submitting thread −20…−35 ms a frame *if* the driver accepts opened title memory. 117 MB of DMA ≈ 9-10 ms on x8, overlapped. System RAM −~1 GB | Frame line "preparing", `VICTORY_FRAME_TIMES`, private bytes |
| ~~Residency priorities~~ | Withdrawn: a low priority on texture blocks did not keep card copies on the card (s2-spillprio) | none expected | |
| No residency wait for private memory (stage 1) | Copy sources and destinations made for a list are named by no descriptor slot and no earlier list | Part of the 27 s of `MakeResident` and 4.7 s of mapping waits measured in 5 min: how much is theirs, the stage 1 report says | `uma:` wait lines, frame lines, 1 % lows |
| Pre-resident blocks and placed card copies | No per-allocation `MakeResident` and aside wait | Fewer loading and stream-in spikes; magnitude unknown (log "new memory waited for … ms") | 1 % lows, those log lines |
| One budget governor | No class starves another (e.g. 31 of 95 copies made in run 193) | Predictable placement | uma line per second |
| Measured placement and migration | Hot data on the card by evidence | Card time where buffers were misplaced | `VICTORY_GPU_TIMING` per pass |
| GPU upload heaps | One copy less for CPU-written windows | Small; **only with ReBAR** | A/B with `VICTORY_UMA_MAPPED` |

## 6. Stages

Each stage is behind `VICTORY_UMA` (plus a sub-switch). Each stops for the
owner's measurements. Revised after §0:

1. **Visibility and the measured stall** (written, §8).
   - Detection (`uma::caps`).
   - A ledger of our memory by purpose and place.
   - One budget reading with pressure states.
   - Residency waits counted by purpose.
   - No wait for private memory (`VICTORY_UMA=1`).
   - Not in it: priorities (measured not to help) and the PCIe measurement
     (the probe measured it: 11-12 GB/s).
2. **Keep the process under its budget.**
   - Who holds the memory comes from stage 1's ledger.
   - Then admission by the governor's target for every card allocation,
     including the ones made today with no room test (render targets, arena
     card sides).
   - Pools for card copies in pre-resident blocks, fence-based retirement
     replacing `REST`, and `Evict` of spare blocks.
3. **Copy-queue refresh from title memory.** The probe says the driver allows
   it.
   - `xmem` sections made with `SEC_COMMIT`. This charges commit up front:
     25.6 GB was available.
   - Dirty ranges copied from the opened title memory to the card copies by the
     copy engine.
   - The staging mirror removed where not needed.
4. **Access statistics, placement scoring and migration of buffers.**
   Prerequisite: the descriptor-cache audit in §4.4.
5. **Texture placement by use** (drawn first) and texture migration.
   `DeviceMapped` is dropped on this PC: there is no ReBAR.
6. **Final documentation** and removal of the switches the measurements made
   obsolete.

## 7. Answered by the owner (2026-11-27)

- ReBAR: not offered by the BIOS.
- Driver: 621.24.
- The probe and the census: §0.

## 8. Stage 1

**What changes with `VICTORY_UMA=1`:** memory only lists recorded after its
creation can name is made without `CREATE_NOT_RESIDENT`, and is not waited for
with `MakeResident` or the mapping wait. `VICTORY_UMA_NO_WAIT=0` keeps those
waits with `VICTORY_UMA=1`. The private purposes, listed in
`Purpose::private`, are:

- list upload buffers: the sources of title copies into textures, and texture
  zero-fills;
- texture staging blocks and staging buffers;
- fetch buffers of shader writes;
- what a submission sends up.

Anything a descriptor slot can show keeps every wait: title buffer copies,
windows, arenas, textures, targets, list scratch and descriptor buffers.

**What is always on and changes nothing:**

- The `uma capabilities` line at start.
- `uma:` lines every 10 s: the card's budget, use and target, our memory by
  purpose in the card's and the PC's memory, what is not ours, the time spent
  over budget, and residency waits by purpose since the last line.
- A line when the pressure state changes. `VICTORY_UMA_REPORT=0` silences the
  periodic lines.

**Files:**

- New: `crates/victory-gpu/src/uma/{mod,caps,ledger,budget}.rs`.
- Changed:
  - `host.rs`: `resident_as`, `mapped_as`, `residency_for`, the `*_as`
    creators, detection at device creation, and the governor in the sweep.
  - Purposes passed at the creators' call sites in `shadow.rs`, `memory.rs`,
    `texture.rs`, `pool.rs`, `resource.rs`, `host/send.rs` and
    `descriptor/host.rs`.
- Every other caller is counted as "other".

**Limits:**

- Committed objects made outside the helpers are not counted. They show up as
  "not counted": the swap chain, descriptor heaps, query heaps, replay tooling
  and the depth twins.
- Placed resources are counted through their block.
- Whether skipping the waits shortens frames is unmeasured. It removes only the
  private memory's share of the waits, and the report will show that share.

### Stage 2a: the budget gate

This followed run A of 2026-11-27, which logged warnings only: 6,812 MB in use
of 6,776, 6,403 MB of it ours.

**What changes with `VICTORY_UMA=1`:**

- Card copies of title buffers, card sides of title memory by address
  (arenas), and new card textures past the texture floor are made only while
  the card stays under the target: the budget less `max(4 %, 256 MB)`.
- Before this, the copies and arenas went to 97 % of the budget, and textures
  had a rule that does not see the budget fall.
- Each path already has a PC-memory fallback: copies keep one side, arenas put
  the side shaders see in the PC's memory, and textures go to the RAM pool or
  wait.

**What changes always:** the 10-second `uma:` report is logged as a warning
while the card is critical or over budget, and the waits line as a warning
when waits took 1 s or more of the 10. So the launchers' default level shows
them.

**Seen in run A, not changed yet:** the RAM texture pool needs 4 GiB of the
PC's memory free (`resource::ram_room`). Run A had 2.5 GB free, so textures
past the card's line wait, which leaves them missing.

### Stage 2b: the texture cap and the scratch churn

Run C (2026-11-27 17:55) had `VICTORY_UMA=0` and `VICTORY_LOG=info` *(measured)*:

- **Over the budget for 381 of ~420 s:** 7,606 MB in use of 6,814.
  - Ours: textures 4,160 MB (65 blocks), render targets 1,282 MB, card copies
    959 MB, other card buffers 328 MB, arenas 144 MB.
  - Not counted: 732 MB.
- **The textures took their blocks while the world loaded**, before most of
  the rest was made.
- **Frames in the world: median 237 ms**, 170 to 1,840 ms, with up to 1.2 s
  of a frame on the card.
- **The PC's memory shared with the card: 13.1 of 15.5 GB.** Ours: RAM-pool
  textures 5,056 MB, windows 3,172 MB, arenas' CPU sides 2,064 MB, title buffer
  copies 980 MB, sent up 568 MB. 2.1 GB of physical memory was free.
- **Residency waits: 0.5-3.2 s of every 10 s**, mostly list scratch (200-765
  new chunks every 10 s) and list uploads.
  - The cause of the scratch churn: under the PC's memory pressure, the sweep
    dropped every spare chunk every second.

**What changes with `VICTORY_UMA=1`:**

- **The texture cap.** Card texture blocks are held to the target less the
  larger of what everything else holds now and `VICTORY_UMA_CARD_RESERVE_MB`
  (3,584). On the 4060 that is about 2.9 GB of card textures instead of 4.2.
  The rest go to the RAM pool, or wait while the PC has less than 4 GiB free.
- **No more scratch churn.** Spare chunks are no longer dropped every second
  while pressured, only when commit is critical. Up to 256 MB of them are kept
  (128 MB before).

**The expected trade-off:** less time over budget and shorter card time, but
more textures in the PC's memory or waiting, and so possibly more missing.
Stage 3 is what gives the PC's memory back: windows, title buffer mirrors and
arenas' CPU sides come to about 6 GB.

### Stage 2c: the reserve from run D

Run D (2026-11-27 18:08) had `VICTORY_UMA=1` *(measured)*:

- **Card textures stopped at 3,584 MB**, against 4,160 MB in run C.
- **Residency waits fell to 0.2-0.5 s of every 10 s**, from 0.5-3.2 s. 4,033
  list-upload waits were skipped.
- **The rest of the card grew to 3,730 MB** (arenas 464, targets 1,273, other
  324, not counted 689), so the card was still about 500 MB past its budget.
- **World frames: p50 241 ms, p90 336.** The CPU prepared for 99 ms (33 ms of
  it copies of 84 MB), the card ran 79 ms (49 ms when under budget on
  2026-11-26), and copying back took 36 ms. The submitting thread waited 79 ms
  for the card.

**Changed:**

- The reserve floor is now 4,096 MB.
- The cap reckons with at most 93 % of the first budget read, because the
  system lowers the budget as the world loads, while textures are being placed.
- On the 4060 that gives about 2.3 GB of card textures.

`VICTORY_UMA_CARD_RESERVE_MB=3584` gives run D's rule back.

### Stage 2d: the cap where blocks are made

Run F (2026-11-27 18:22) had `VICTORY_UMA=1` and `VICTORY_INPLACE=1` *(measured)*:

- **Card textures reached 4,096 MB despite stage 2c's cap of about 2.3 GB.**
  They went from 704 to 3,968 MB in the 10 s the world loaded.
- **Why:** the cap was asked only in the texture queue's rule, which lets
  textures under its floor through, while `pool::texture` makes new card
  blocks (and blocks made ahead) without asking.
- **Over the budget 354 of ~440 s**; world frames p50 269 ms, p90 430.
- **In place:** 80 windows, 388 MB, with no copy; 1,847 turned down as view
  memory or not private memory committed whole.

**Changed (with `VICTORY_UMA=1`):**

- A new card block of textures is made only while the card's texture blocks
  stay under the cap (`pool::block_allowed`). A texture that would need one
  is cut from the PC's blocks instead (with `VICTORY_TEXTURE_RAM=1`, as the
  rtx4060 profiles set).
- A new PC block is made only while the PC keeps 1 GiB free, since those
  blocks are locked into its memory.
- **Kept on purpose:** if both pools refuse, the texture is still made as a
  committed resource. A host texture that fails once is never asked for again
  (`hosted` sets `refused`), so a missing texture would stay missing.

### Stage 2e: the reserve once the world is loaded

**Run H** (2026-11-27 18:57, `rtx4060-fast` with rays off, UMA and in-place
on by the profile) *(measured)*:

- **World frames: p50 107 ms, p90 162.** The CPU prepared for 64 ms (copies
  24 ms, 62 MB), the card ran 20 ms, and copying back took 19 ms.
- **Never over the budget.**
- **But the card ended at 5,524 MB of a 6,363 MB target**, with textures held
  at 2,304 MB by the 4,096 MB floor, while the rest held only 2,427-3,216 MB.
- **Texture queue:** 7,587 slots due and 2,953 waiting for memory. The RAM
  pool wanted 4 GiB of the PC free, and the PC had 2.9 GB.

**Changed (with `VICTORY_UMA=1`):**

- **The floor applies only until the world is loaded**, which is when card
  copies of title buffers reach 256 MB, made in a burst at its first frame.
  After that the reserve is the most the rest held plus 768 MB.
- **The RAM pool takes textures while 2 GiB of the PC stay free.**

### Stage 3a: the card refreshes card copies from the title's pages (`VICTORY_UMA_DMA=1`)

**Off by default until measured. Needs `VICTORY_UMA=1`.**

**Why:** with rays off and the card under its budget, the frame is the CPU's.
In run I (2026-11-27 19:23), of about 113 ms the preparing thread took 63, of
which 21 ms were "copies" (44 MB). For each page the title wrote, the CPU:

1. reads it through the kernel (the pages are guarded);
2. compares it dword by dword with the copy's CPU side;
3. writes the changed dwords there.

The card then copies them from the CPU side.

**How:**

- `xmem` makes the title's page pool sections committed (`SEC_COMMIT`). If
  the host refuses that, it makes them reserved, as before. The whole section
  is charged to commit when made; pages take physical memory only when
  touched.
- `crate::uma::dma` opens each section as a heap
  (`OpenExistingHeapFromFileMapping`, which the probe passed on the owner's
  driver), with buffers placed over it in 256 MB parts.
- A refresh of a card copy of a title buffer that no shader was ever declared
  to write resolves each page to the section bytes that show it
  (`inplace::section_page`), and notes a copy section → card side.
  `Host::card_before` records those copies in the same list, after the copies
  from CPU sides. The CPU reads nothing.

**What it holds to:**

- **Not for** windows, title memory by address, or copies shaders write: their
  CPU sides are read by `resend`, landings and merges.
- **A copy declared written later** has every page taken again, whole, by the
  CPU.
- **After a copy has been DMA'd once**, the CPU never sends it by changed
  dwords again, only whole pages, since its CPU side is behind.
- **The card reads pages when the copy runs, not at preparing.** What the
  title wrote in between goes up as well and is seen as written again by the
  write watch.

**The report** adds a line every 10 s:

- bytes and copies the card made;
- pages left to the CPU (no view, or a section not opened);
- runs not eligible;
- copies taken whole again.

**Expected, not measured:**

- Part of the 14-37 ms of "copies" leaves the preparing thread. The private
  memory of title buffers is not covered yet.
- More bytes cross the bus, since whole runs go up and not changed dwords.
  That is about 11-12 GB/s of card time.

### Stage 3b: committed sections on their own

**Run J** (2026-11-27 19:40, `rtx4060-fast`, `VICTORY_UMA_DMA=1`) *(measured)*:

- **World frames: p50 81 ms, p90 130.** Run I had 113 and 151, run H 107 and
  162.
- **The submitting thread:** 87 ms a frame against 101, its copies 16 ms
  against 21.
- **But the card copied less than 1 MB every 10 s.** About 60,000 runs were
  not eligible (copies shaders write) and 7,000-8,500 pages had no section
  view.
- **The opened heaps took about 4.5 GB of the PC memory counted as shared**
  with the card (14.4 of 15.5 GB in use), and the owner saw a few textures
  missing.

**Not proven:** the gain is more likely the committed sections than the
card's copies. The kernel reads of guarded title pages no longer meet pages
never committed, which make a read fail and be taken apart.

**Changed:**

- `VICTORY_UMA=1` makes the sections committed on its own
  (`VICTORY_UMA_COMMIT=0`: reserved, as before).
- `VICTORY_UMA_DMA=1` stays opt-in for the card's copies and the heaps.

**To tell them apart:** two runs, the default (committed, no heaps) and
`VICTORY_UMA_DMA=1`.

### Stage 3c: copies shaders write, through the CPU side (`VICTORY_UMA_DMA_WRITTEN=1`)

**Off by default.** Needs `VICTORY_UMA=1` and `VICTORY_UMA_DMA=1`.

**Why:** in run J, about 60,000 runs every 10 s were not eligible for stage 3a
because shaders write their copies, and the CPU took them all.

**The invariant it keeps:** the copy-back tells a shader's bytes from the
title's by comparing the card's bytes after the shaders with the CPU side.
The CPU side must therefore hold exactly what the card held before them.

**How:** each copy the card makes goes title → CPU side, then CPU side → card
side, in one list (`host::record_dma`). This is recorded first in the list
that brings copies up to date, and leaves every buffer in the common state,
so everything recorded behind it is as before:

1. The copies from the title's pages.
2. A barrier: CPU sides from copy destination to copy source.
3. The copies CPU side → card side.
4. Barriers back to the common state.

**What it holds to:**

- Ranges shaders in the air may write (`writes_pending_in`) stay with the CPU.
- The ranges are noted as sent with the submission's number (`SentRuns`), so
  an older fetch does not land over them.
- The pieces' hashes are made again for these ranges too (`host::hashed_ranges`).
- The relay already holds a refresh of title memory a flight's shaders may
  write until that flight has landed, so the title's pages hold the shaders'
  bytes when the card copies them.

**Known risk, rare by construction:** a range taken by the CPU and by the card
in the same submission, by a fallback or a placed title copy. With
`VICTORY_SEND_OWN` the card side can then get the CPU's bytes while the CPU
side gets the card's.

**What to watch for:**

- boats that sink;
- physics or animation that is wrong;
- objects in wrong places.

Those are what the copy-back of shader writes carries.

### Fix: run L's crash, sections opened part by part

**Run L** (2026-11-27 20:12, `VICTORY_UMA_DMA=1`) *(measured)*:

- **The run ended 55 s in, while the world loaded:** `no host list for a
  prelude ... 0x8007000E` (out of memory).
- The PC memory the system counts shared with the card stood at 14,325 MB
  of its 15,501 MB budget, 5.2 GB of it not ours: the three section heaps
  (3,977 + 297 + 185 MB) count whole against that budget, used or not.
- The texture staging of the load (2.9 GB) took the rest.

**Changed:**

- `uma::dma` no longer opens sections whole. It opens 16 MB parts of our
  own view of a section (`inplace::whole_view`, `OpenExistingHeapFromAddress1`),
  only those the card copies from.
- A part is opened only while the shared budget keeps 1.5 GiB, the PC
  keeps 2 GiB free, and the open parts stay under `VICTORY_UMA_DMA_MB`
  (512). A part opened from an address is locked into the PC's memory.
- A part refused is asked again a second later. The report says how many
  parts are open.

### Stage 3d: parts closed for others

**Runs O and P** (2026-11-27, rays on, card copies on) *(measured)*:

- **World frames: p50 126 and 134 ms**, against 167 in run N without them.
  p90 187-195 ms against 397.
- **The CPU's copies fell to 22-25 ms** from 37.
- **The card copied 2.3-2.8 GB every 10 s.**
- **But 32 parts (505 of 512 MB) were opened early and kept**, and 5,500
  to 7,000 pages a second went on to the CPU for want of a part.

**Changed:** a part no copy came from for 2 s may be closed, the longest
idle first, when another is needed under the cap (`dma::make_room`). It is
kept 10 s for lists in the air. The report counts the parts closed.

## 9. Testing stage 1

Both runs use the same save and the same place, 5 minutes each, with the
`rtx4060` profile and a log:

```
set VICTORY_GAME_DIR=C:\Users\Froidd\Downloads\GTAVI
set VICTORY_LOG=info
set VICTORY_UMA=0
Play-VIctory.cmd rtx4060 2> uma-a.log
set VICTORY_UMA=1
Play-VIctory.cmd rtx4060 2> uma-b.log
```

Send both logs, or the lines with `uma`, `fps,` and `waited for`.

## Sources

- [D3D12 GPU upload heaps spec](https://microsoft.github.io/DirectX-Specs/d3d/D3D12GPUUploadHeaps.html)
- [Agility SDK 1.710 preview: GPU upload heaps](https://devblogs.microsoft.com/directx/preview-agility-sdk-1-710-0/)
- [GPUOpen: using D3D12_HEAP_TYPE_GPU_UPLOAD](https://gpuopen.com/learn/using-d3d12-heap-type-gpu-upload/)
- [NVIDIA: uploads through CPU-visible VRAM](https://developer.nvidia.com/blog/optimizing-dx12-resource-uploads-to-the-gpu-using-cpu-visible-vram)
- [MJP: GPU memory pools in D3D12](https://therealmjp.github.io/posts/gpu-memory-pool)
- [Xbox Series X specs (TechPowerUp)](https://www.techpowerup.com/264797/complete-hardware-specs-sheet-of-xbox-series-x-revealed)
- [AnandTech: Xbox Series X review, memory](https://www.anandtech.com/show/16217/the-xbox-series-x-review-ushering-in-next-gen/2)
- [ISSCC 2021 Xbox Series X SoC slides](https://en.wikichip.org/w/images/5/5d/ISSCC2021_3.1_XSX_Paternoster_slides.pdf)
- [NVIDIA ReBAR per-game whitelist (Wccftech)](https://wccftech.com/heres-how-you-can-enable-resizable-bar-support-in-any-game-via-nvidia-inspector/)
