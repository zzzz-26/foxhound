# Upstream 0.8.3 integration

The integration uses upstream `7dbcdcb` as its code base. The earlier fork
branch was `0a6927f`, the fork's previous main was `2ad3c92`, and the
pre-optimization snapshot was `94c3c5f`. Those branches contain parallel
histories without a common Git ancestor.

| Area | Decision and evidence |
| --- | --- |
| Write declarations and stale ranges | Port the fork's ordered exact declarations, coverage and retirement scans, and selected stale-page lookups. Use upstream's pre-write tiled allocation and watched-memory rules. The earlier microbenchmark compared these operations in isolation and found the strongest improvements at high range counts. |
| Root binding | Keep opt-in batching of adjacent root setters alongside upstream's quiet-write logic. The earlier profile counted 153.6 million calls grouped into 43.0 million batches. The groups stay within the original cancellation polling cadence and stop at other commands. |
| Pipeline warm and indirect work | Retain explicit native-cache prefill and opt-in indirect split counters. Keep upstream's warm worker limits, early-pipeline age tracking, and runtime cache compaction. A partial warm run skips compaction so it can preserve pipelines outside its selection. |
| Descriptor and shader metadata | Keep upstream's thread-local append-only shape cache, adaptive descriptor split, and shader heap address layout. Exclude the fork's fixed scan clipping and audit paths. Scan clipping could bypass upstream's optional tracking above the mirror, and the earlier dirty-descriptor audit reported 593,879 mismatches and zero certified skips. |
| Memory residency, pools, and refresh | Keep upstream's pressure-aware snapshot and upload controls, tiled resource mapping, write protection rules, and refresh fast paths. The fork's indexed pools, generation cache, and admission experiments lack a matched comparison against those implementations. |
| GPU copies and shader work | Use upstream's per-flight copy waits, copy joining, constant-fill reuse, and shader lowering. Leave the fork's gather, forwarding, native arena quarantine, incremental hash join, timing, and shader experiments on their existing branch. The earlier aggregate results cannot isolate their benefit against this upstream revision. |

The release executable was built with `cargo build --release --locked --offline -p victory`.
The earlier [optimization report](foxhound-optimizations.md) is historical. No gameplay
comparison has been run on this integration.

For a gameplay comparison use the same scene and settings with
`VICTORY_THIN_BIND_BATCH=0` and then `VICTORY_THIN_BIND_BATCH=1`. Use
`VICTORY_INDIRECT_BATCH_STATS=1` if you want the clamp split counts in the log.
The write-range changes are active in both runs.
