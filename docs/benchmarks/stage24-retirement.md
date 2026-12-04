# Stage 24A: retirement work and idle-pool memory pressure

Base: merged fork `8477675b875346168d86317d31bf5fabb7501188`, upstream v0.8.3.5. CPU-only experiment; no title profile, shader source/translation, cache format/fingerprint, root signature, GPU barrier, or fence-order changes. All new behavior switches are off by default. No claim of a measured gameplay win yet.

## Evidence and scope

`foxhound-20261203-110447.log` (RO skip on, adaptive off): across 533 reported intervals, median read-backs and lists 4.56 ms/frame, max 23.18; median wait for list cap 2.6 ms/frame, max 19.4. `foxhound-20261203-112006.log` (both on): 214 intervals, median 5.005 ms and max 73.1; cap waits 2.3 and max 62.1. At 19:23:06 UTC the 12-frame interval had longest frame 398.8 ms, relay landing 54.1 ms/frame, read-backs and lists 49.36 ms/frame, selection 0.31 ms/frame, list-cap wait 35.7 ms/frame. These are overlapping interval averages, not a decomposition of the individual long frame. Real free commit fell to 422 MiB. Both runs reported 0.0 ms/frame explicitly waiting to settle for memory values in every printed wait report (rounded to 0.1 ms). Join rejection counts alone do not establish that relaxing value-wait ordering would save time. No wait/fence policy changes in this patch.

## Switches

| Switch | Default | Change |
|---|---:|---|
| `VICTORY_STAGE24_RELAY_STATS` | 0 | Interval sums and maximum call durations for individual retirement phases, idle-list statistics |
| `VICTORY_STAGE24_RELAY_INDEX` | 0 | Select completed flight prefix without copying every fence; collect just flagged piece identities and binary-partition once per declared range |
| `VICTORY_STAGE24_TABLE_BATCH` | 0 | Batch dynamic descriptor releases across lists in one completed flight, grouping by heap pointer and generation; stable order within each heap |
| `VICTORY_STAGE24_RECYCLE_BATCH` | 0 | O(lists + order) membership selection, reset outside pool lock and publish up to eight idle lists per acquisition |
| `VICTORY_STAGE24_IDLE_PRESSURE` | 0 | Lower idle-list and retained-scratch caps at low current system commit, trim only already-idle lists and preludes on late helper |

### Safety/lifetime constraints

- Fetch candidates use identical `torn::Suspects::wanted`, picked-range filtering, missing result fallback, exact `card_piece` clipping, `Had` decisions, range traversal order, and duplicate suppression. Read every result word once; only flagged identity pairs are stored. This is not a reduction in GPU hash dispatches. The old algorithm remains selectable.
- Descriptor batching is only after the native fence and existing ordered readbacks/card-plan/own-list retirement. No slots are published free until the existing `release_dynamic_batch` and generation validation. No cross-flight merge or delayed guest signals. The old repeated-recording path still runs its existing cleanup. Resource retirement continues through existing deferred quarantine.
- Pool publication honors actual caps under the pool lock, and rejected reset lists are destroyed outside it. Lists only become eligible where the existing recycle path allowed them. `bury_lag`, in-flight limit and GPU ordering unchanged.
- Idle caps are 512 lists / 256 MiB retained scratch normally; 128 / 64 MiB at <=4 GiB real commit headroom; 64 / 32 MiB at <=1.5 GiB. Counts are not total driver bytes. Late helper trims <=16 oldest idle lists and <=8 idle preludes per 100 ms pass; prelude target 64/32 under respective pressure bands, normal policy otherwise. Drop outside cache locks; no force eviction of active resources or reduction of quarantine. Smaller cache can increase new list/allocator creation; A/B separately. Existing paging, texture admission and scratch policies unchanged.

## Build and test

From a clean checkout at base, `git apply --check` and `git apply` the patch. On Windows:

```powershell
cargo test --release --locked --offline -p victory-gpu stage24_ -- --nocapture
cargo check --locked --offline -p victory
```

Rebuild with existing release process. Preserve cache and title profile; if using a packaging script, check that your SDK DLLs/configuration are preserved. Verify runtime SHA, all flags and profile hash. No shader refresh is intentionally required by this patch. New Rust tests need to be executed locally; the authoring environment lacks Rust and Windows/D3D12. Do not treat a successful patch application as compilation or rendering validation.

## Benchmark order

Keep the RO-skip-only settings from `110447`: `VICTORY_GPU_RO_SKIP=1`, `VICTORY_HASH_JOIN_HOT=0`, `VICTORY_HASH_JOIN_STATS=1`, `VICTORY_HASH_PLAN_CENSUS=0`, `VICTORY_INDIRECT_BATCH_GPU_FAST=0`, `VICTORY_THIN_THREADS=8`, same DLSS Balanced, same profile, same cache, same route.

- A: `VICTORY_STAGE24_RELAY_STATS=1`, other four Stage24 flags 0. Establish which phase has the long tails. A is the same executable as the candidates.
- B: index, table batch, recycle batch 1, idle pressure 0. Check CPU and relay improvements; if regressions, toggle individually.
- C: retain B if a win, turn idle pressure 1. Compare real commit low-water mark, idle pool count/bytes, newly made lists and frame-time tails; if allocation churn increases, turn it off and investigate other ownership.
- D: disable Stage24 stats and existing expensive timing/census diagnostics for confirmation after identifying wins. Do not compare this directly against profiling-on runs as though only optimization changed.

Use the same warmed save, scene and route, 2–3 repetitions, same capture duration. Record both low/high draw brackets and frame-time tails. `stage24 retirement timing` reports sums per frame, max single call and counts (interval races may shift attribution by a report). `helper_recycle` is separate-thread time, not added to relay critical path. `stage24 idle list pool` reports reuse, creation attempts (via fresh_list only), returned, refused, trimmed, retained scratch bytes, count/caps. `stage24 idle prelude pool` reports interval trim counts and current idle count. Compare with `land` stage totals, in-flight list wait, per-frame prep, physical/commit headroom, local/shared GPU use, and visual correctness. Do not interpret declared/hash coverage as physical PCIe traffic.

## Next work, based on the new phase data

1. If `card_plan_retire` dominates, separate CARD_WORK contention from query harvest, send-buffer release and list return. Replace monotonic compare-result/job arena reset-on-empty with fence-retired bounded free ranges only after proving slot lifetime/overlap and result alias semantics. Avoid requiring all plans to land just to reuse an unrelated result range.
2. If `own_list_retire` dominates, audit `Taken::landed`, `Deferred::drop`, scratch/upload/prelude return and COM release; consider a bounded retirement queue for CPU-only bookkeeping that owns its resources and never delays required readbacks or guest notification. Measure queue depth/bytes, avoid unbounded deferred free.
3. If `guest_readbacks` dominates, split texture tiling/readback from buffer copies; use bounded scratch reuse and independent disjoint write ranges. Preserve all guest-visible write order.
4. If `descriptor_tables` dominates after batching, profile per-slot holds and `RETIRED`; consider bulk resource retirement by heap, exact generation-safe storage and a bounded deferred-destruction worker. Do not shorten existing quarantine on the basis of FPS alone.
5. Attribute real commit by category and measure in-flight/idle/retired lifetime. Address Streamline presentCommon warning with actual SDK lifecycle validation; not a proven memory leak. Investigate recurring missing-page warnings separately.
6. Investigate rejected join value waits via producer identity and queue ordering; only optimize if reducing actual preparation or fence stalls. Static-sampler PSO reuse remains a separate correctness-gated startup project. Never blindly disable pipeline cache validation.
