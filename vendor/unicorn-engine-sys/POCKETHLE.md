# PocketHLE Unicorn source fork

Based on the crates.io `unicorn-engine-sys` 2.1.5 source package. Upstream
licenses and architecture sources are retained.

## Changes

- Increase the indirect jump destination cache from 4,096 to 65,536 entries.
  The hash, translation validity checks, page invalidation and branch chaining
  rules are unchanged. On a 64-bit host this costs 480 KiB extra per CPU; on a
  32-bit host it costs 240 KiB. This is host memory, not emulated guest RAM.
- Build these native sources with CMake instead of silently accepting a system
  Unicorn from pkg-config, which would bypass the change.
- Watch source files relative to this crate so Cargo rebuilds native code after
  changes to the vendored sources.

The TCG generated-code buffer keeps its original size. PocketHLE enables
direct ARM links across pages only with its identity-mapped virtual TLB.
Changing TLB mode disables those links.

## Reproduce the comparison

The default is 16 cache bits. To restore the upstream capacity for comparison,
set `POCKETHLE_JUMP_CACHE_BITS=12` before building. Allowed values are 12, 14
and 16; changing the variable triggers a native rebuild. For direct CMake builds,
use `-DUNICORN_JUMP_CACHE_BITS=12` or `16` instead.

From the workspace root, on a shell supporting inline environment variables:

```sh
POCKETHLE_JUMP_CACHE_BITS=12 cargo run --release -p pocket-cpu --features unicorn --example jump_cache_bench
POCKETHLE_JUMP_CACHE_BITS=16 cargo run --release -p pocket-cpu --features unicorn --example jump_cache_bench
cargo test -p pocket-cpu --features unicorn
cargo test -p pocket-core --features unicorn --test arithmetic_guest --test pocketpc_identity
```

The synthetic benchmark executes the same number of ARM calls in both builds
and checks its result. Its targets deliberately collide in the original cache;
its speedup is not a prediction for every application. Real applications must
also be measured. No binary or game assets are included in this fork.

## Validation on 2026-10-22

Linux x86-64, native engine built in Release, 320 x 240. Racer's slow camera
phase was measured between seconds 5 and 33, excluding initial startup. The
GPU renderer used Mesa llvmpipe in this environment; physical GPU drivers,
Windows, Android and Steam Deck were not run here.

| Renderer | Mean frame time, 12 bits | Mean frame time, 16 bits | p95, 12 bits | p95, 16 bits |
| --- | ---: | ---: | ---: | ---: |
| GPU path (llvmpipe) | 105.2 ms | 22.8 ms | 275.2 ms | 35.0 ms |
| Software | 136.1 ms | 43.5 ms | 299.7 ms | 59.0 ms |

These are observations from one application and environment, not guaranteed
speedups. Some frame-time spikes remain. A captured ARM computation produced
identical registers and a matching SHA-256 of its writable memory after replay
with both cache capacities.

Validation included 19 pocket-cpu tests, the arithmetic guest integration test,
two native memory-helper integration tests, synthetic ARM calls with colliding
jump destinations, code rewriting/invalidation, unmap/remap, execute permissions,
code hooks and timeout checks. Small call/return programs also passed in MIPS32
little/big endian and AArch64. Cube reached a textured in-game scene during a
12-second GPU smoke run; no comparative Cube performance claim is made.

## Code-hook lookup cache

Repeated code notifications use a per-engine, generation-checked cache of the
first/last matching hook-list nodes (256 entries; 8 KiB on 64-bit hosts). The
full guest address remains part of the key. Lists shorter than 16 hooks and
instruction-counter sentinel notifications retain the ordinary walk.

Add/delete/cleanup invalidate the cached nodes. A callback that changes the list
continues the original traversal, preserving callbacks appended during dispatch;
nested notifications cannot overwrite the outer traversal's local bounds. The
callback order, stop flags and instruction-count behavior are unchanged.

During translation, a second per-engine cache groups guest addresses into
4 KiB ranges. With at least 16 code hooks, it records whether any hook could
overlap each range (256 entries, 6 KiB on 64-bit hosts). Disjoint ranges skip
the code-hook list for instruction checks and region tracking. Covered ranges
retain exact checks, including wildcard hooks. Block hooks remain independent.
Both caches use the same generation and reset on counter wrap. The range
cache stores address coverage only, independent of mappings and guest memory.
It adds no serialized state to snapshots.

Run `tools/tests/unicorn-code-hooks.c` against the rebuilt engine for matching,
mutation, deletion/reuse, Thumb IT, nested callbacks and cross-architecture
regressions. It also prints a checked repeated-hook microbenchmark; those numbers
must not be presented as whole-game speedups. No game identifiers or runtime
optimization switches are used.

## Translation and write tracking

Each CPU remembers up to 128 aligned host pages for which the main and
victim TLB tables have already been scanned to re-arm writes. This costs
1 KiB on 64-bit hosts. A direct write grant evicts the corresponding slot
regardless of the virtual address or MMU bank. Keep that eviction in every
path that enables direct stores. Collisions, partial ranges and unaligned
buffers fall back to a scan. Guest instruction-cache flushes still invalidate
translated blocks.

The AArch32 translator skips register forwarding analysis when a block has
no potential 32-bit store to the VFP register file. A possible store keeps
the full analysis, including temporary lifetimes and helper boundaries.

On Windows, lazy commits of the native code buffer stop at the end of its
reservation, including when a fault occurs inside the last 4 MiB.

Run `python3 tools/hardware-diag/build.py` followed by
`python3 tools/tests/run-unicorn.py` on Linux. The native tests cover repeated
guest code rewrites, shared mappings, cache recycling and VFP transfers.
Windows allocation boundaries are checked portably. Exercising the Windows
exception handler itself requires a Windows build.

## ARM32 work accounting

Private control `0x504D` writes two 64-bit words, low fields first. The first
packs four bytes (block, instruction, divide, VFP) then three 10-bit costs
(single divide, double arithmetic, double divide). The second optionally sets
five one-byte costs in order: single add/subtract, single multiply, integer
↔ single conversion, single ↔ double conversion and single comparison.
Reading returns the cumulative `uint64_t` through a pointer.
Changing either word flushes translated code.
Zero weights in both words disable block accounting. A block weight of one
alone counts entries. Memory probes are configured independently.

The ARM and Thumb decoders resolve a base cost per block at translation time.
Directly chained entries count too. Faults and skipped conditional instructions
can overestimate work because the base cost is charged at entry. The counter
is host telemetry and stays outside guest snapshots.

Private write control `0x504E` sets a work budget per run. A nonzero budget
yields before the next block once exhausted. Paced engines request 0.5 ms
of estimated JIT work per slice so the scheduler can refresh the guest tick
page. Host CRT transfers are charged separately on return to the scheduler.
A zero budget leaves only the normal host time limit.

Private write control `0x504F` copies one `arm_memory_config` descriptor.
A null pointer disables probing. Changing it flushes translated blocks.
Timing tags and pending writes are private to the engine and start cold on
restore. They contain no guest data. A two-way table tracks 64 pages (4 KiB each).
The CPU profile’s [`cache.line_bytes`](../../docs/HW_PROFILES.md#cpu) sets the
line size for data and block-entry tags. Unicorn validates the shift before
replacing the model. The JIT embeds it while translating memory accesses.
Page size and 16-byte store bursts stay fixed. All bundled profiles use
32-byte lines. ARM920T uses a repeatable approximation of its
pseudo-random replacement policy. The other cores use round-robin replacement.

| Core | Data cache | LDM/STM issue estimate for n words | Write misses |
| --- | --- | --- | --- |
| [SA-1110](https://mark-ogden.uk/files/intel/publications/278240-002%20Intel%20StrongARM%20SA-1110%20Microprocessor%20Advanced_Developers_Manual-Dec99.pdf) | 8 KiB, 32 ways | max(2, n) | 8 buffered entries |
| [ARM920T](https://documentation-service.arm.com/static/5e8e2a5b88295d1e18d381bb) | 16 KiB, 64 ways | max(2, n) | 4 buffered entries |
| [XScale](https://www.ece.ucdavis.edu/~akella/282S05/XScale%20Core%20Developer%20Manual.pdf) | 32 KiB, 32 ways | n + 2 | Assume write allocation |

ARM and Thumb multiple transfers incur extra issue cycles only when
executed. Memory timing uses the starting address of each access or buffered
word. Unicorn still performs the actual access. On read-allocate
cores, a store miss queues one bus word even for byte or halfword stores.
Words of one STM can share an aligned 16-byte burst. The queue drains at
the estimated bulk fill rate, overlapping guest work until full. This
approximates throughput, without modelling dirty writeback or bus arbitration.

## Experimental pacing

`Emulator::with_arm_profile` selects a throughput estimate for one ARM engine.
Existing constructors and `ArmProfile::UNLIMITED` remain unlimited.

- `S3c2440` (400 MHz) uses [iPAQ rx3715 measurements](https://www.ixbt.com/pda/hp-ipaq-rx3715.shtml).
- `Sa1110` (206 MHz) targets PocketPCMark 1.03 Dhrystone and Whetstone.
  The [iPAQ H3870](https://www.ixbt.com/pda/hp-1910.shtml) provides a separate
  VOBenchmark comparison for arithmetic and bulk transfers.
- `Pxa255` (400 MHz) uses the iPAQ h2210, cross-checked against the h5550
  in Pocket PC Mark (CHIP Indonesia, September 2003) and the
  [Pocket LOOX 420 in VOBenchmark](https://www.ixbt.com/pda/fsc-420.shtml).
- `Pxa270` (624 MHz) uses [VOBenchmark results for the iPAQ hx4700 and
  Axim X50v](https://www.ixbt.com/pda/fsc-c550.shtml) at full speed. It shares
  XScale arithmetic weights with the PXA255, including the estimated libm cost.
  The XDA Flame variant scales the core to 520 MHz and retains the same
  estimated memory transfer rates pending device-specific measurements.

The historical benchmark versions are unspecified. The 400 MHz Gizmondo model
uses the same block and instruction weights for ARM and Thumb, fitted to
both HARDWARE DIAG integer loops. Three console runs gave median CRT rates
of 182,087 KiB/s fill and 59,001 KiB/s copy. Large sequential reads suggest
about 200 ns extra per line. Random reads suggest a further 400 ns on a page
miss or 80 ns when a refill switches to a resident page (64–256 KiB tests).
These are alternative charges. Single-precision add and multiply use the
individual loop timings. Conversion costs split each round trip equally.
The F32 comparison weight (88 cycles) splits the residual cost of the
reciprocal series between its two comparisons. This is a throughput estimate.
The model misses the fall in random read throughput at 16 KiB.
Software math estimates exclude loop work. Double square root
failed its reference check on the console and is excluded.

PocketPC uses the same tags with provisional costs. A refill costs
half the time to copy one line at the profile's bulk rate. A page miss
adds twice that estimate, using the Gizmondo ratio until measured.
These charges apply to guest accesses. Host CRT copies and fills retain
their separate bulk costs. Unlimited mode emits no memory probes.

StrongARM and XScale also estimate the throughput loss when both code and
data turn over. A separate two-way table tracks 512 block-entry lines.
Per 32,768 cycles of block work, charge the smaller of code replacements and
data fills, up to 16 pairs. After a full window without fills, code tracking
sleeps until the next fill. It retains tags and discards unpaired events.
Code layout can affect the estimate.

The empirical weights (7,200 cycles per pair on SA-1110, 6,400 on XScale)
come from PocketQuake 0.062 ARM, `timedemo demo1` in portrait, using the
[iPAQ H36xx and Axim X30 results](https://pocketmatrix.com/forums/t/8858/).
They model aggregate throughput. They do not measure RAM latency. Check
landscape separately with `vid_mode 2` and keep VOBenchmark and PocketPCMark
as controls. The mixed correction is inactive on Samsung profiles.

The model weights block entries, instructions, division and VFP arithmetic
and charges completed CRT fills and copies. SA-1110 and XScale profiles estimate
the cost of double-precision trigonometric, exponential and logarithmic functions
executed by the host. This estimate comes from the Whetstone workload mix,
not individual routine timings. Pacing leaves guest clocks unchanged.
The [per-game profile](../../docs/OPTIONS.md#how-cpu-speed-profiles-work) also
selects the reported PocketPC processor. Experimental fast VFP changes how
the host executes floating-point work. It leaves the accounting weights intact.
Caches, allocation, graphics and storage can differ substantially from
hardware. A slow host limits throughput.

Run `cargo test --release -p pocket-cpu --features unicorn` for correctness.
Run the ignored `benchmark_unlimited` and `benchmark_counted` tests separately
with `-- --ignored --nocapture` to compare uninstrumented and block-only times.
