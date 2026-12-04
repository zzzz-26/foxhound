# Stage 31: fair mapping admission and obsolete readback rejection

Baseline: upstream fork commit `42c88588c5e3` plus the exact Stage 30A patch.
Use the Stage 30 scope-only configuration (`BAKE_SCOPE=1`, `BAKE_EXACT_ONLY=0`),
1440p output, DLSS Balanced, frame generation off, asynchronous submissions.
Keep Stage 29 GPU cost attribution enabled for these comparisons.

## Evidence and scope

- Stage 30 demand trace: longest readback mapping-gate acquisition 58.941 ms;
  observed alongside a sustained burst of single-page remapping calls. The
  longest preserved-byte preparation, tiling and write spans were 0.571,
  0.381 and 0.307 ms respectively (not necessarily the same readback).
- Stage 30 scope trace: longest acquisition 1.862 ms; a separate bake's
  `settle in-flight dependencies` was 39.270 ms. The long mapping wait is
  intermittent. The trace does not establish how many times the lock was
  granted, nor whether it was one long hold or repeated writer barging.
- `watch.rs` uses a global `std::sync::RwLock<()>`. The native implementation
  does not promise FIFO fairness. `xmem::unmap` may remove an entire native
  view to change only one of its pages, then restore the portions that stay.
  Alias invalidation, lazy materialization, and `CHANGING`/`CHANGES` also
  depend on the current global exclusion. Do not introduce naive address
  stripes or omit mapping notifications.
- Stage 28's mapping plan counter is for non-null page-number mappings, not
  every unmap request. Single-page map frequency does not establish that
  those mappings have identical backing pages. No same-address reuse is
  implemented here.

## Independent switches (startup only, default off)

- `VICTORY_STAGE31_FAIR_MAPPING=1`: replace the mapping RwLock's admission
  policy with a FIFO ticket queue. Consecutive readers may share the gate;
  a queued writer stops later readers and a queued read cannot be overtaken
  by a later mapping request. Keep one global writer, original read/write
  exclusion, lock order, change generations, and RAII cleanup. No native
  map/unmap, protection, alias, descriptor, or publication operations skipped.
  `title_memory_reading_now` uses a nonblocking admission mutex try-lock and
  rejects requests when another ticket is queued. The state mutex is not
  held over guest accesses or native mappings. The selected gate never
  changes at runtime (including under VICTORY_AB).
- `VICTORY_STAGE31_READBACK_STALE_FAST=1`: reject already-invalid allocation
  tickets before requesting the mapping gate. Ticket validity only goes
  from true to false. All possibly-live tickets still acquire the gate,
  acquire the allocation ticket and check validity under the original locks.
  No valid readback is deferred, reordered or omitted.

Fairness is not a real-time guarantee. A long current mapping transaction,
preempted head waiter, or a long reader still delays admission. A condition
variable broadcast can increase scheduling overhead under contention; a
more conservative nonblocking admission can increase kernel-copy fallback.
Measure both reader and writer tails and frame throughput. If regressions
occur, disable the fair gate and retain the original locking policy.

## Validation and comparison

1. Build the same diagnostic executable for all variants. Run the added
   `stage31` tests in victory-gpu. With FAIR_MAPPING=1 also run
   `reads_in_place_and_remappings_wait_for_each_other` in victory-gpu,
   `a_reader_in_place_faults_into_a_lazy_view_while_a_mapping_waits` and
   `a_read_in_place_never_meets_the_gap_of_a_remapping` in victory-hle.
   The new gate tests use isolated gate instances and check FIFO ordering,
   shared-reader cohorts, no barging, and mixed-thread exclusion.
2. Use fair-only first (stale-fast off); compare against scope-only or
   same-binary control. If the gate works, optionally test fair + stale-fast.
   Keep benchmark workload and settings matched; judge tails as well as FPS.
3. `stage31 mapping gate admission (cumulative)` logs at power-of-two guard
   releases: grants, queued readers/writers, accumulated and maximum queue
   waits, peak queue and reader count, try-read refusals (including a busy
   admission mutex). Queue timing begins after the admission mutex is
   acquired, excludes its initial acquisition, and counts elapsed wait, not
   CPU time. Grants and queued counts include guards still outstanding.
   Reports are cumulative snapshots, not necessarily session totals.
4. Compare raw `readback: acquire mapping gate`, `map: acquire remapping
   gate`, mapping phase spans, readback publication, submission gaps,
   bake settlement, memory pressure and frame tails. A lower readback tail
   with higher writer delay or more fallback copies is not an unqualified win.
5. Optional independent existing-mode experiment: with both Stage 31 flags
   off, set `VICTORY_SOFT_VIEWS=1` rather than `copies`. In xmem this also
   keeps streaming-pool mappings in the section-backed books until a CPU
   touch requires a real mapping. This is existing code, not a new Stage 31
   implementation. The source documents incomplete coverage for unwrapped
   host API accesses. Watch materialization/fault counts, bytes copied,
   memory and rendering correctness; revert on regression. Do not combine
   with the fair gate until isolated.

The remaining broad bake settlement requires a producer-specific completion
proof across submitted flips, aliases and remade views. This patch does not
change its fence semantics. Range-level mapping exclusion would require
accounting for full native view extents, aliases, logical remaps, lazy
materialization and invalidation ordering, not merely requested pages.
