# Foxhound optimization results

Foxhound reduces repeated CPU bookkeeping, memory transfers, and GPU setup work in the Windows D3D12 backend. The most recent measured improvement is a **5.8% higher median FPS** between two gameplay sessions with similar draw counts. The optimizations ran together, and startup work is measured separately.

## Test system and workload

| Component | Setup |
| --- | --- |
| CPU | AMD Ryzen 7 7800X3D, 8 cores / 16 threads |
| GPU | NVIDIA GeForce RTX 4070, 12 GB |
| Host memory and OS | 32 GB class (31.2 GiB reported usable), Windows 11 build 26200 on the development host |
| Runtime | Native D3D12, launcher 0.8.2.0, Series X profile |
| Render and output | 2560×1440 native scene and output, SDR, windowed |
| Frame interval setting | 16.667 ms; observed throughout below the target in the selected windows |
| GPU driver | 621.24 on the development host; historical run version unconfirmed |

The two December 2, 2026 recordings used the same launcher version and display configuration. They did not record the source revision. The comparison uses host FPS summary windows above 2 FPS with at least 4,000 draws per frame. These statistics are medians of the selected windows. They cannot establish a whole-run average, per-frame percentiles, or a controlled same-route comparison.

## Gameplay observations

| Metric | Earlier configuration | Descriptor and command batching configuration |
| --- | ---: | ---: |
| Summary windows | 57 | 52 |
| FPS | 16.30 | 17.25 |
| Frame time | 61.40 ms | 58.00 ms |
| Draws/frame | 7,702 | 7,728 |
| CPU preparation/frame | 23.10 ms | 21.90 ms |
| Copy preparation/frame | 8.50 ms | 7.75 ms |
| Copy volume/frame as logged | 50.00 MB | 48.65 MB |
| Copy back/frame | 5.00 ms | 4.55 ms |
| Heap buffer work/frame | 6.90 ms | 5.65 ms |

FPS increased **5.8%**, frame time fell **5.5%**, CPU preparation fell **5.2%**, and copy preparation fell **8.8%**. The later run still ranged from **9.9 to 22.1 FPS** in the selected windows. Timing instrumentation was enabled. Draw count controls for part of the workload; camera, streaming, and pipeline composition can still differ. The host’s logged GPU interval is not a measurement of total GPU busy time.

### What the counters show

| Change | Runtime observation | What it measures |
| --- | ---: | --- |
| Immutable descriptor shape cache | 415.2 million hits, 102.5 million misses (**80.2%** hits) | Reuse of immutable shape data without another lookup in the shared table. Each record supplies its own address. |
| Root binding batches | 153.6 million setters in 43.0 million batches (**3.57** per batch) | About **110.6 million** fewer binding group acquisitions than one per grouped setter, from the recorded call counts. |
| Descriptor scan clipping | **98.14 GiB** of cumulative logical ranges clipped | Scan work excluded beyond the host mirror. This is a cumulative counter, not a RAM or VRAM reduction. |
| Dense page watch serials | 73.8 million dense page reports, zero sparse reports | Use of the dense serial array for descriptor tracking. The same pages can appear multiple times. |
| Exact refresh cache | 121.9 million hits, 495.9 million requests (**24.6%** hits) | Exact repeated keys handled ahead of the set lookup. Title writes invalidate both paths. |
| Pipeline timestamp sampling | 57,243 samples, zero unavailable reported | Sampled native command intervals, including dependencies and waits. This profiles the workload and does not improve its throughput. |

## Optimization history

| Work | What changed | Evidence and status |
| --- | --- | --- |
| Write declarations, hot ranges, and snapshots | Keep writes sorted, merge covered intervals and in-flight ranges, use early exit for stale checks, and reuse or trim write snapshots. For stale page collection, select the cursor for the workloads where it helped. | The historical bookkeeping microbenchmark at 256 ranges reported 77.89× faster coverage, 33.61× faster mixed declarations, 15.79× faster retirement without relay, and 5.67× with relay. Across 125 hot-range cases, the original experiment had 100 consistent wins and 17 consistent regressions. The selected follow-up retained the favorable paths and excluded the sparse cursor in the main refresh path. These are isolated operations. |
| Submission locking and allocation admission | Batch refresh scheduling under one lock and retain exact deduplication, reuse watch scratch storage, and bound address allocation admission. | An early session reported CPU utilization going from around 100% to 50–60% while gameplay stayed near 15 FPS. Scene and workload were not controlled, and there is no verified percentage for the whole stack’s CPU savings. |
| GPU gather, hashing, and send storage | Gather independent reads per backing buffer, share hash pieces, size upload storage to the transfer, and group work that can run together. Retain ordinary copies as fallback. | The later logged configurations used gather, hash sharing, and sized sends. Historical tests establish mechanism behavior. There is no isolated FPS attribution for these switches. See [the transfer benchmark plan](../../scripts/bench/stage7.md). |
| Pools, sparse windows, and descriptor views | Index and size the pools and arenas, track refresh generations, coordinate texture admission and reclamation, and add coverage and bounded-view experiments. Preserve resource ownership and retirement. | The final log used indexed pools, sized arenas, refresh versions, and canonical windows. The experimental bounded views and range refresh coverage were off. No comparable working-set or VRAM gain has been established. |
| Copy forwarding and native work | Forward ranges where the producer and consumer are proven, group copies, reuse native constant copies, and defer GPU mirrors. Add optional scratch forwarding, copy graphs and native arena quarantine. | Range forwarding and the native copy route ran in the final configuration. Scratch forwarding and copy graphs were off. Native copy reuse and table constant fills are separate paths. |
| Shader lowering and dirty-write studies | Reduce integer and comparison work, reuse proven reads, and audit address and descriptor writes. Add hash producer and incremental submission joins. | The earlier descriptor audit reported 593,879 mismatches and zero certified skips. Keep that audit and dynamic skipping off in comparisons. The later run used hash joining with 16 parts and 96 lists, and shader optimization mask 1023. |
| Descriptor and binding improvements | Batch adjacent root setters, cache immutable descriptor shapes, clip unmirrored scans, track watch serials densely, and fast-path exact recent refreshes. | All five paths ran in the latest log. Their counters are above. The aggregate FPS change remains observational. |
| Persistent precompile and indirect clamp reporting | Warm pipelines through the runtime D3D12 library. Add a switch to count existing indirect batch reuse and split causes before changing hazard policy. | The previous gameplay logs each loaded around 1,840 library pipelines and reported around 1,900 native creations. Those totals include bypasses. The new counters distinguish sampler bypasses from refused loads. New gameplay gains have yet to be measured. |

For the bookkeeping microbenchmark, run `rustc --edition=2024 -O scripts/bench/memory_bookkeeping.rs -o target/memory-bookkeeping.exe` from the workspace, then run the resulting executable. Treat microbenchmark ratios as throughput for the operations they cover.

A fresh run on the development host at 256 ranges reproduced the direction of all four gains: **78.55×** coverage, **27.58×** mixed declarations, **15.16×** retirement without relay, and **6.68×** retirement with relay. Native release compilation and diagnostics checks passed. The GPU crate’s unit suite reported 565 passed and 41 ignored. The CLI smoke test used an empty cache. It confirms the command path and argument handling; a populated-cache warm comparison remains to be run.

## Trying the new experiments

Use a separate cache directory and copy your locally generated `pipelines` and `shaders` directories into it. Those inputs are generated on your own machine and are kept outside the repository. Keep the same graphics driver, render settings, and executable filename when comparing precompile and gameplay.

```powershell
$env:VICTORY_CACHE_DIR = "$env:TEMP\foxhound-warm-benchmark"
.\target\release\victory.exe warm --store --used --jobs 8
.\target\release\victory.exe warm --store --used --jobs 8
```

The first pass tests storage and the second tests reuse. The command reports loaded pipelines, successful native creations, refused library loads, sampler bypasses, unavailable pipelines, bytes saved, and elapsed time. A native pipeline with static samplers still uses the existing driver-cache path by default. The explicit store mode uses threads in one process and saves at completion. An interrupted run can lose that invocation’s unsaved entries. Ordinary `warm` retains subprocess isolation for compiler failures.

For indirect execution, set `VICTORY_INDIRECT_BATCH_STATS=1` in a profiling run using the same batching mode and route. Compare pass count, reuse, capacity and source splits, and invalidation after writes, copies, and syncs. Disable this counter switch and the pipeline/phase timers for throughput runs. Render correctness, matched high-load frame times, and startup time to playable are separate acceptance criteria.

The precompile investigation was informed by [Mandy’s D3D12 findings](https://github.com/ProjectLeonida/mandy/blob/main/d3d12/docs/findings.md). The implementation uses Foxhound’s existing cache and pipeline builder. [The NVIDIA xmem notes](https://github.com/CrumbleCode/VIctory-xmem-Nvidia/blob/main/nvidia/README.md) describe a Linux/Vulkan memory architecture and are background for future residency work.
