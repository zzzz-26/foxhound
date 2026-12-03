# Stage 22B — repeated GPU compare coverage

Base: uploaded `foxhound-fork(3).zip`, `main` at
`20beea9a49e49cef28ee13c632f95d85556cc6e9`, including its existing staged
Stage 22A clamp patch and unstaged Stage 21 files. This patch only changes
`host.rs`, `host/hash_coverage.rs`, `queue/behind.rs` and this document.

## Evidence

Median report windows with >= 4,000 draws/frame and > 2 FPS; preceding
same-report counters. Not matched scenes or per-frame percentiles.

| Log suffix | 064531 (Stage 21) | 074748 (22A on) | 075822 (22A off) |
|---|---:|---:|---:|
| Windows | 58 | 50 | 67 |
| Logical hash MiB/frame | 430.04 | 1325.60 | 2250.55 |
| 174 MiB backing MiB/frame | 349.10 | 1237.15 | 2168.22 |
| Raw submissions/frame | 37.5 | 50.0 | 59.0 |
| Joined with preceding/frame | 20.85 | 26.85 | 32.2 |
| Large table UAV declaration MiB/frame | 7744.14 | 8334.31 | 11903.60 |
| Large root UAV declaration MiB/frame | 0 | 0 | 0 |

Logical hash jobs are 64 KiB units, not measured bus traffic. Large UAV
producer counts describe declared ranges, not bytes written. The 174 MiB
backing's address varies by run; don't hardcode it. The old descriptor
write bitmap had 593,879 mismatches and no certified skips (integration
notes); the present implementation of `card_dirty_gate` explicitly keeps
its descriptor skipping disabled. Do not enable dirty skipping based on
this census. A low change fraction is not proof that any particular
future piece cannot change.

## What changes

- `VICTORY_HASH_PLAN_CENSUS=1`: observe compared ranges >=64 MiB by stable
  shadow ID, address and allocation length; exclude picked-only probes.
  Report at most eight of up to 64 tracked backing IDs per report interval.
  Exact half-open piece union inside each plan and across the report interval.
  Preserve original exact-byte ranges, result slots, shader hashes and
  all resource dependencies. Planned counters can precede completion;
  landing counters are from already completed compare results, and may
  refer to a previous reporting interval. The extra landing scan is
  diagnostic overhead; do not compare it on vs off as a performance win.
- `VICTORY_HASH_JOIN_HOT=1`: opt-in profitability experiment, requires
  `VICTORY_HASH_JOIN=1` and `VICTORY_HASH_JOIN_INCREMENTAL=1`. When the
  existing configured join cap would reject another ready run, permit it
  to be considered up to 32 parts and 128 lists if its carded write range
  belongs to a >=64 MiB backing and overlaps the existing union by at least
  16 MiB in one interval. These limits are already supported by the
  original `joins_asked()` configuration. The original `joinable_ranges`
  dependency guard is mandatory, including its unconditional Copy/Run
  refusal. No changes to fence/value waits, queue order, barriers, dirty
  tracking, landing, or shader code. No waiting to accumulate more jobs.
  The overlap is a profitability hint, not proof that ranges share the
  same host copy or that hashing may be skipped. More joined work can
  increase CPU burst length, result pressure and latency. It may save
  nothing if caps are not the limiting boundary or the host splits runs.
- A pending queue job owns its sorted write ranges. Rejected candidates
  borrow those ranges for inspection. Accepted candidates extend them in
  place. Already covered declarations require no sorting or allocation.
  The original writes still go through the regular coherence checks.

## Read the logs

`stage22b hash plan coverage` fields:
- `plans`, `flown_plans`, `plans_per_frame`: number of plans containing
  declared compare ranges for the backing, including fallback-only plans.
- `requested_pieces`: sum of piece spans after byte-range union, before
  existing shared result prefix savings; not original descriptor calls.
- `scheduled_pieces`, `scheduled_mib_per_frame`: emitted candidate pieces
  (excluding shared prefixes, before GPU command recording); not measured
  physical traffic. `duplicate_in_plan` is scheduled minus the sum of
  unique pieces per plan. `revisited_across_plans` is that sum minus the
  unique piece coverage across the reporting interval. Neither metric is
  permission to skip work; intervening writes may require every visit.
- `landed_jobs`, `flagged_jobs`, `missing_results`: counts from completed
  result slots, only the emitted suffix, not the shared prefix twice.
  A hash-difference flag isn't a precise byte-write count. The numerator
  and denominator belong to landing time, not planning time.
- `fallback_pieces`: declared spans without a reserved compare result.

`VICTORY_HASH_JOIN_STATS=1` collects join outcomes without the coverage
census. The full census also enables these counters. Writers use fixed
counter shards and the reporting thread drains them once per interval.
`hot_attempted` counts ready runs past the configured cap that qualified
for the extended limits and reached the overlap test. A positive overlap
still requires the normal dependency checks before acceptance. Aggregate
over multiple reporting intervals when comparing the event populations.

`stage22b hash join outcomes` reports part/list caps, explicit Copy/Run
refusal, dependency refusals, value/fence waits, queue job boundaries,
accepted runs, beyond-cap accepted runs (`hot_accepted`, subset of
`accepted`), and beyond-cap candidates with insufficient overlap
(`hot_no_overlap`, also counted under their cap). The Copy/Run and
`dependency` counters cover both incremental and uncached run checks.
The older Stage 17 counter still begins after the unconditional Copy/Run check.
No attempts are counted when there is simply no next ready queue job.

## Test

Build on Windows and run the two new CPU tests:

```
cargo test --release --locked --offline -p victory-gpu stage22b_ -- --nocapture
cargo build --release --locked --offline -p victory
```

First use exactly the previous 8-worker Balanced settings, clamp fast off,
no frame generation, same cache/profile and identical leave-out setting.
Use one executable for all runs, repeat driving and water in separately
marked time ranges (record clock times). For baseline and candidate use:

```
VICTORY_INDIRECT_BATCH_GPU_FAST=0
VICTORY_THIN_THREADS=8
VICTORY_HASH_JOIN=1
VICTORY_HASH_JOIN_INCREMENTAL=1
VICTORY_HASH_JOIN_PARTS=16
VICTORY_HASH_JOIN_LISTS=96
VICTORY_HASH_PLAN_CENSUS=1
VICTORY_HASH_JOIN_HOT=0
```

Then change only `VICTORY_HASH_JOIN_HOT=1`. Keep all other previous
settings unchanged. If the cap rejection count is small, don't expect a
win from this change. For a third experiment, if limits dominate, compare
original fixed limits 32/128 with `HOT=0` (existing switches, not a new
algorithm). If a candidate reduces plan count and logical hashing in
matched routes, repeat both settings with census off (and other profiling
settings identical). Check correctness, stutter, hash work, backing flags,
copy-back, GPU queue starvation, memory budget and pending pipelines.

No hash is omitted directly, and no cross-plan generation reuse is
implemented yet. If revisits dominate and cap hits do not, investigate
producer-specific write coverage and explicit coherence epoch boundaries
before any skip implementation. Capture actual shader write paths and
alias/CPU/upload interactions; the old dirty audit is not a valid proof.

Validation: Git patch applicability, reverse check, whitespace and
standalone Python oracle checks for the two interval helpers were run in
the analysis environment. The Rust unit tests and Windows compile/GPU
checks must still be run locally. No performance or correctness gain has
been established from gameplay for this candidate.

## December 3 implementation review

Keep the experimental clamp, hot joining and detailed coverage census off
for the gameplay baseline. To inspect queue decisions, set only
`VICTORY_HASH_JOIN_STATS=1`. To collect detailed coverage in a separate run,
use `VICTORY_HASH_PLAN_CENSUS=1`. Plans are now normalized before taking the
census lock. Revisited intervals need no rebuild while fully covered, and
landing scans only the available portion of each result range.

The scheduling optimization retains every dependency check. Establishing
that a backing was unchanged in one interval is insufficient evidence to omit
the next comparison. Alias and remap histories, writes from unknown producers,
and CPU observations still need to be accounted for before changing that rule.

Automatic pipeline warmup now passes each worker the locations and expected
keys found by the parent's normal scan. The worker checks the key and bounds
before reading the payload. Numeric-only manual worker requests still work.
The success manifest records successful creations. Existing success records
predate this distinction. Explicit `warm --again` can recheck them. Both warm
modes use the current fingerprint to select recorded compiler crashes.

The release benchmark selected 40 records from a synthetic 65,536-record
book. Across seven measured trials on Windows, median worker lookup took
3.138 ms with a full-book read and 0.278 ms with parent-supplied locations.
A sequential sparse reader was rejected after measuring 12.661 ms against
3.594 ms for its full-book control. These timings exclude the common parent
scan, shader indexing, and GPU pipeline compilation. Reproduce with
`cargo test --release -p victory-gpu --lib stage23_sparse_recipe_benchmark -- --ignored --nocapture`.

The focused Windows checks covered queue order and fences, the WARP clamp
outputs, full versus incremental range unions, landing counts, stale recipe
keys, torn entries, and preparation metadata. Gameplay frame time and end-to-end
launcher preparation time still need measurements on the owner's workload.
