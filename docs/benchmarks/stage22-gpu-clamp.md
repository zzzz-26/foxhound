# Stage 22A: opt-in GPU indirect clamp fast path

Base: uploaded `foxhound-fork(1).zip`, HEAD `20beea9a49e49cef28ee13c632f95d85556cc6e9` with existing uncommitted changes. This patch touches only otherwise clean files; do not reset or overwrite the Stage 21 working tree.

## Evidence and scope

Stage 19 sampled two indirect compute pipelines nine and eight times, with weighted mean intervals of 2.586 ms and 1.320 ms. Those intervals include title commands. Measuring the layer's clamp shader requires a separate timestamp pair. Later profiling showed frequent clamp passes. The batch recorder issues four groups of 64 lanes even when the final upload table holds fewer than 256 distinct jobs. The old counters cannot establish group occupancy.

`VICTORY_INDIRECT_BATCH_GPU_FAST=1` selects an experimental compatibility shader that returns uniformly for groups with no job and replaces per-mesh-lane shared atomic max/add with lane-local publication followed by the existing lane-zero fit scan. This trades shared atomic contention for additional reads in the serial scan; a GPU win is not guaranteed. All nonempty groups still run both group barriers, the same budget CAS, admission order within each group, argument clamping, diagnostic values, and scratch writes. Global budget arbitration between groups was already schedule-dependent under exhaustion and may vary with any change in timing. No resource barriers, title instructions, batch-close rules, clamps, budgets, or draw filtering were removed. No shader translator/cache stamp changes. Both shaders are in the existing precompiled HLSL forms list. Default is original; a refused experimental PSO falls back to original and logs a warning. Replay uses the same selected variant.

## Validation gates (Windows)

```powershell
cargo test --release --locked --offline -p victory-gpu warp_stage22_batch_gpu_fast_matches_original -- --nocapture
cargo test --release --locked --offline -p victory-gpu warp_batch -- --nocapture
cargo test --release --locked --offline -p victory-gpu host_list_batches -- --nocapture
cargo build --release --locked --offline -p victory
```

The new WARP test executes both HLSL variants and compares active output words and all five budget words for 0..256 jobs at group boundaries, four sources, mixed kinds, repeated placements and a deterministic one-group budget exhaustion case. Repeat the focused test with `VICTORY_INDIRECT_REST=1` and separately `VICTORY_MESH_ONE_DIM=0` to exercise other precompiled options. Restore these settings afterward. WARP is correctness evidence, not NVIDIA performance evidence. Also validate rendered output and compare dropped draws, budget refusals, missing memory pages, descriptor errors and device loss. Do not accept the candidate if rendering changes unexpectedly.

## A/B matrix

Use one freshly built executable, same recovered profile, warm caches, same save, camera and route, DLSS Balanced (or native for a separate matrix), frame generation off, eight translation workers (provisional baseline), flat table and stale merge unchanged. Run A/B/A/B or more repetitions. In throughput runs keep GPU profiling and batch stats off. Compare rendered FPS, actual frame-time tails if available, window medians by draw count, warnings and visual output. A/B difference is only `VICTORY_INDIRECT_BATCH_GPU_FAST=0/1`.

For independent diagnostic runs, use the same A/B pair with `VICTORY_PIPELINE_TIMING=1`, `VICTORY_PIPELINE_SAMPLE=512`, `VICTORY_INDIRECT_CLAMP_TIMING=1`, and keep any other profiling settings identical. Confirm `stage22 indirect batch GPU fast shader active` in B and no fallback message. Compare sample-weighted `kind="clamp_batch" pipeline="compat_indirect_batch"` means, counts and maxima. The profiler wraps the entire clamp recording (barriers included) and allows one sample per host list; these are selected timestamp intervals, not total GPU cost, not directly comparable to title shader timings. The reporting path prints these rows even outside its ordinary top 12. Enabling clamp timing changes sample selection, so compare only similarly instrumented runs. If desired, enable sharded indirect stats in both diagnostic runs to compare new pass counts and split reasons, normalized by workload.

## Next steps

If profitable, retain independently from further changes. If not, disable it. Investigate resource-specific argument producer/write hazards to reduce pass counts, but never skip necessary ordering; current `buffers_written`, `synced`, `copied` and graphics store metadata do not establish exact affected ranges. Profile the expensive title dispatch separately with dispatch dimensions and resource metadata. The existing `between_sync_and_compare` phase includes title commands and intervening work, and is not a direct synchronization cost. Avoid hardcoded shader/address fixes, unsafe cache assumptions, and claiming an FPS win without matched measurements.

## Local verification status

Patch author checked the original and experimental shader preprocessing for all eight compile-time combinations, the unchanged original preprocessed token text, and a 25,700-case CPU model of the changed diagnostic reduction. These checks do not compile HLSL or execute a GPU. Rust/Windows D3DCompile and D3D12/WARP were unavailable on the patch author's host; Windows gates above are required.
