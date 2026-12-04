# Stage 25 — recording lifecycle and independently retired compare arenas

Base: `8477675b8753` + delivered Stage 24A and Stage 24B patches. No shader-source,
translator, native pipeline fingerprint, title-profile or Streamline changes.

## Evidence

The Stage 24B `162343` run has 579 fresh-open reports. Median rates: 208.0 left
open, 0.0 retained on reset, 207.9 closed after all per frame. Every report
has zero successful fresh-open resets. `list::reset` uses `with_state`, which
calls `host_list` and increments `title_calls` before `still_left_open` tests
that serial. This is an actual implementation conflict, not evidence that
all lists were otherwise eligible. Native close/reset and repeated CPU cleanup
are redundant for genuinely pristine lists that were already prepared by the
pool. Stage 24B also reported 135 compare-arena drain requests, but the drain
latency was not separately measured. Detailed timing itself is a contention
candidate (millions of calls, three shared atomics per phase).

## Independent experiments (all opt-in)

* `VICTORY_STAGE25_FRESH_RESET=1`: title reset checks the open/empty certificate
  before counting the reset as a title call. This skips host cleanup and native
  resets only on lists explicitly marked by `leave_open` immediately after
  creation or pool reset. Counted calls invalidate the serial; uncounted
  binding/indirect accesses conservatively invalidate the epoch while marked.
  Unsubmitted recordings, ordinary closes, and changed certificates use the
  original reset path, including flushing held indirect work. Guest draw state,
  uploads, gates, earlier lists and initial pipeline binding still reset normally.
  The fast path increments the serial and epoch, marks the list used and returns
  any speculative prelude. Check `stage25 pristine title resets` and native reset
  counts. Keep `VICTORY_FRESH_OPEN` enabled (default). No claim of fewer actual
  GPU submissions is made.
* `VICTORY_STAGE25_REUSE_BOOKS=1`: retain bounded, empty capacity for common
  CPU-only `Deferred` collections on the slow reset path. Old `Deferred` keeps
  its existing destruction order and upload counters; no recorded resources or
  cached proofs are reused. Large allocations are discarded. Compare reset_books
  and thin-worker cost; bounded capacity still costs RAM, so measure commit.
* `VICTORY_STAGE25_RETIRED_ARENA=1`: select the largest free contiguous window
  independently in result and job buffers under `CARD_WORK`. Both the sync and
  compare job writers use the selected job limit; per-copy slot sharing stays
  local to each plan. Claim exactly the consumed intervals before unlocking.
  Reclaim only in `card_done`, after all relevant GPU work and CPU landing;
  no live slots move. A plan still fits a single contiguous result window (local
  result UAV copy remains unchanged). A fragmented/full result arena retains the
  previous half-capacity drain rule, now based on largest available gap rather
  than cumulative bump cursor. Existing full-piece fetch and scalar dispatch
  fallbacks remain. No new GPU buffers. Track drain_wait_us, fallback pieces,
  skipped picked pieces, job-capacity fallback groups and live high-water marks.
  Old peak cursor values are endpoints, not live occupancy in this mode.
* `VICTORY_STAGE25_STATS_SHARDED=1`: fixed cache-line-aligned atomic timing
  shards indexed by thread-local assignment. Thread exits do not lose samples;
  more than 32 threads share shards. Independent report exchanges preserve
  approximate interval boundaries, not exact per-event snapshots.
* Existing DETAIL adds known allocation category samples (not additive and not
  exact opaque driver commit), and separates arena drain waits even in legacy mode.

## Validation

`cargo check --locked --offline -p victory`
`cargo test --release --locked --offline -p victory-gpu stage25 -- --nocapture`

New tests cover unchanged marker logic, collection reuse/drop semantics, arena
out-of-order retirement and overlap rejection, and timing aggregation. The
range model is also independently stress-tested in Python. Windows compilation,
D3D12 fence behavior and visual correctness require target-machine validation.

First run on same route and settings as Stage 24B: only FRESH_RESET=1, others 0;
keep DETAIL and all Stage 24B validated settings on. Run a same-exe all-off
Stage 25 baseline if results are ambiguous. Then test REUSE_BOOKS, RETIRED_ARENA,
and STATS_SHARDED separately against the accepted baseline. Compare native reset
counts per frame, reset timings, FPS by workload, commit, readbacks, wait and
fallback counters. Compare a final diagnostics-disabled run after validation.
Do not enable speculative allocator-lifetime shortcuts, remove quarantine, or
change result-slot ownership based solely on these counters.
