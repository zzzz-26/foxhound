# Foxhound optimization — autonomous coding-agent handoff

> Continuation update (2026-12-02): use `D:\Games\foxhound-fork` as the active
> base. The temporary checkout under the original repository was moved there.
> Stage 20A and indirect split counters are already implemented. See
> `benchmarks/foxhound-progress.md` for the reconciled checkpoint. The user now
> requests no agent-run tests or benchmarks; they will validate changes in game.

**Prepared:** 2026-12-02  
**Audience:** Codex or another repository-aware coding agent  
**Project checkpoint:** Stage 19 / planned Stage 20; exact live worktree must be reconciled before editing.

## 0. Mission and operating instructions

You are continuing an existing performance engineering project, not starting a new audit. The objective is to improve actual gameplay frame times, CPU submission throughput, GPU execution efficiency, startup/warm-cache behavior, host RAM/system commit and local/non-local GPU memory on the Windows D3D12 Foxhound fork. Focus on high-impact architectural bottlenecks. The owner prefers replacing poorly suited subsystems when profiling warrants it instead of endlessly tuning an inefficient architecture. Retain demonstrated wins, reject regressions, and keep compatibility and memory correctness central.

Work autonomously through investigation, implementation, compilation, tests, profiling and iteration when the environment permits. Do not ask the owner to choose between routine engineering decisions. Stop for genuine blockers (missing runtime/hardware, conflicting user changes, unsafe destructive operation, unavailable inputs). If gameplay requires a human to operate the game, produce a precise launch/test recipe and explain which decision depends on the resulting log. Do not fabricate measurements.

Temporary visual defects in clearly isolated, opt-in experiments may be acceptable during diagnosis, but are not an accepted production result. Never call omitted work, reduced render quality, or incorrect GPU output a performance improvement. Do not make permanent changes to resolution, textures, frame generation, ray tracing or game settings to manufacture gains.

**Evidence discipline:** The handoff includes prior project records, code-patch descriptions, reported local benchmarks, and external-fork research. Not all proposed patches were run or proven. Treat the live repository and raw logs as the source of truth. Do not assume stages 1–19 are all applied, enabled, or retained. Do not assume Stage 20 has been implemented. This is a consolidated handoff, not a complete transcript or an exact patch history.

## 1. Repository and target environment

- Fork: <https://github.com/readmet3xt-lab/foxhound>
- Local checkout previously used: `D:\Games\foxhound` (Windows PowerShell).
- User hardware reported: Ryzen 7 7800X3D, NVIDIA RTX 4070, 2560×1440 display. Confirm actual benchmark settings rather than assuming the display resolution is render resolution.
- Primary backend: native Windows/D3D12; Rust workspace, historical toolchain `1.98.1`, `x86_64-pc-windows-msvc`. Confirm `rust-toolchain*` and installed versions.
- GPU crate: `crates/victory-gpu`; paths below often abbreviated relative to `crates/victory-gpu/src/`.
- Historical PR #108 baseline: `5a261b50b0d28c217e2836de2a345225c6ed9a38`; parent `7281175102a5c5347380e3fb550962dfe6b73986`. Baseline branch in audit: `codex/memory-bookkeeping`.
- A later reconstructed Stage 3 starting point used `94c3c5f31748dbe11f7632b6f1e608f6c956a9f9` with PR #108 and the selected hot-range patch layered on top. These are historical references, not assertions about current HEAD.
- Prior kits lived outside the checkout, e.g. `D:\Games\foxhound-selected-wins` and `D:\Games\foxhound-stage3`.

### First actions (mandatory)

```powershell
Set-Location D:\Games\foxhound
git rev-parse HEAD
git status --short
git log -15 --oneline --decorate
git diff --stat
git diff --cached --stat
git diff --check
git diff --cached --check
rustc --version
cargo --version
```

Read existing `AGENTS.md`, project instructions, workspace configuration, and launch/benchmark scripts. Inspect both staged and unstaged changes. Earlier iterations applied patches with `git apply --index`, so uncommitted staged changes may represent valuable completed work. Preserve them. Never reset, clean, stash, force-apply, overwrite, discard, push, or reverse user work automatically. Create an isolated branch/worktree when possible, preserving the real candidate state, and record an exact baseline. Check a patch in both directions to identify whether it is already present; resolve conflicts by understanding functions/invariants rather than blindly forcing hunks. Do not double-apply full and incremental versions of the same patch.

Locate the latest logs, patch kits, launch scripts and switch configuration. Determine which experiments are actually enabled. Build a ledger of stage, patch, commit/diff, switch default, evidence, status and dependencies. Record unknowns explicitly.

## 2. High-value local project artifacts

If available on disk or supplied by the owner, read these before rewriting existing work:

- `foxhound-memory-optimization-audit.md` — static audit of PR #108, memory ownership, allocation/retirement, M01–M10 candidates and census design.
- `foxhound-memory-implementation-guide.md` — detailed implementation contract for the initial memory follow-up candidate; more specific than the audit.
- `foxhound-memory-followup.patch` — candidate, NOT automatically part of later stage stack.
- `foxhound-hot-ranges-select-wins-README.md`, `foxhound-hot-ranges-select-wins.patch`, `foxhound-hot-ranges-select-wins-update.patch`, `run-foxhound-hot-ranges.ps1` — benchmark-selected variant and alternative installation paths.
- `foxhound-stage3-README.md`, `run-foxhound-stage3.ps1`.
- `foxhound-stage4.patch`, `foxhound-stage7-high-value.patch`.
- `foxhound-stage18-descriptor-profiling.patch`, `foxhound-stage19-command-refresh-profiling.patch`.
- Recent logs: `foxhound-20261202-071538.log`, `foxhound-20261202-075309.log`, `foxhound-20261202-082540.log`, `foxhound-20261202-105954.log`, `foxhound-20261202-164533.log`, `foxhound-20261202-170013.log`, `foxhound-20261201-173838.log`.

Some artifacts may exist only in the previous conversation's downloads or a kit directory, not in the checkout. These are references, not bundled files. Search by filename. Do not reimplement an existing patch just because it is not immediately visible. The historical archive was named `foxhound.zip` or `foxhound-main.zip` depending on the round.

## 3. Prior work and retained lessons

### PR #108: protect this baseline

Reference: <https://github.com/readmet3xt-lab/foxhound/blob/5a261b50b0d28c217e2836de2a345225c6ed9a38/docs/benchmarks/memory-bookkeeping.md>.

`write_ranges.rs`, `idle_pool.rs`, `shadow.rs`: sorted exact write declarations, binary duplicate detection, linear coverage and merged retirement; preserve exact identities for overlapping declarations and relay flight counts. Snapshot allocation outside the pool mutex; allocate only for uncovered ranges. Historical pool defaults: 1024 entries (a comment said 8 incorrectly), 512 MiB retention target with largest/oversized exception, idle trim normally 30 s, pressure trim 2 s, up to 32 removals/sweep, normally keep at least 2. `VICTORY_IDLE_TRIM=0` disables expiration. Confirm current constants.

Author-reported 256-range synthetic results: coverage 77.89×, mixed declarations 33.61×, non-relay retirement 15.79×, relay retirement 5.67×. These are isolated algorithm benchmarks, not actual FPS or memory savings.

### Hot-range follow-up: keep selected wins, not every experiment

125-case Windows report: 100 consistent wins, 2 possible wins, 5 noisy/small, 17 consistent regressions, 1 possible regression. Original experiment passed 24 focused tests and diagnostics compilation; the revised selected-wins variant was initially only patch-application validated. Verify subsequent local test results.

Retain ordered and unsorted coalescing, sorted overlap scans, send-gap generation, sent-range merging, early-exit stale existence checks. Selected stale-page collector policy: original path for fewer than 32 in-bounds pages, empty journal or sparse small/medium workloads; cursor for at least 32 pages with journal size >= ceil(pages/8), or >=1024 pages with >=16 journal entries. Density proxy is approximate; retest thresholds. **Revert/avoid the sparse cursor integration in `Memory::bring`**; it regressed large sparse queries. Keep dense wins in separate stale-page collection/existence. Standalone `experimental-page-lookup-*` benchmark rows are research-only, not active production changes.

### Stage 3: submission and admission

Historical report: CPU utilization dropped from ~100% to 50–60%, but gameplay remained ~15 FPS (~66.7 ms) at 4,000–5,000 draws/frame. Lower aggregate CPU utilization did not establish the bottleneck. One saturated thread, CPU/GPU starvation, memory residency, fences, GPU execution and translation remain possible causes.

Stage 3 CPU patch batched address-shadow refresh scheduling (`Memory::bring_up` / `HostList::defer_refresh_all`) under one lock, keeping directory-first order, exact `(Arc pointer, address, len)` dedup and invalidation at `Deferred::title_written`. Separate memory-admission experiment was optional and not proof of gameplay gains. Stage 3 reconstruction did not include the separate M01–M10 follow-up candidate.

### Stage 4 and Stage 7

Stage 4 experimented with card hashing, hash trees, sharing pieces, refresh epochs and pressure trimming. Switches found in prior patch: `VICTORY_CARD_HASH_FAST`, `VICTORY_CARD_HASH_TREE`, `VICTORY_CARD_SHARE_PIECES`, `VICTORY_REFRESH_EPOCH`, `VICTORY_PRESSURE_TRIM`. Benchmark historical sizes 1/16/64/174/256 MiB, modes 0/1/2, six measured alternating-order samples. Verify current implementations and winners.

Stage 7 high-value patch explored pool drain, sized sends, GPU gather and local results: `VICTORY_POOL_DRAIN`, `VICTORY_SEND_SIZED`, `VICTORY_CARD_STEPS_GATHER`, `VICTORY_CARD_LOCAL_RESULTS`. Prior summary reports thousands of individual copies reduced to ~8–10 gather operations/frame. Confirm the metric and test configuration before relying on it. Preserve native GPU gather correctness and compare against the ordinary copy path.

### Stage 11 / Stage 14 and other intermediate work

Stage 11 introduced range-based translation refresh coverage (see `host.rs`, `RefreshCoverage`, `REFRESH_COVERAGE` counters and `stage11_coverage_tests`). Stage 14 introduced native constant-copy reuse according to the previous discussion. Verify the implementation scope: native copies may already be deduplicated while table-constant fills are not. Avoid duplicate solutions. Exact implementation and validation ledger for stages 1–2, 5–6, 8–10, 12–13 and 15–17 was not recovered. Reconstruct it from patches/git/logs instead of inventing stage descriptions.

### Stage 18: latest recovered profiling conclusions

Prior analysis recorded 83 switches, ~52,405 list calls/frame, and a performance-only baseline ~16.4 FPS / 60.9 ms / 7,257 draws per frame. Descriptor audit had 593,879 mismatches and zero certified/skipped cases: not a valid correctness proof or useful optimization. **Keep dirty descriptor audit/dynamic optimization disabled until proven**, and retain the prior join setting reported as 16/96 (find exact switch names/units in source/scripts; not recovered).

Reported descriptor GPU phase averages: setup 0.099 ms, rehash 0.006 ms, compare 0.154 ms, publication 0.007 ms. Do not over-prioritize these small phases just because they have detailed diagnostics. Prior patch discussion involved `crates/victory-gpu/src/descriptor/host.rs`; verify this exact path and affected call sites when applying the descriptor patch.

Other December 2 logs had median/p95 of 72.9/83.9 ms and 57.0/97.7 ms; changed descriptor heap pages roughly 792–1671/frame in those workloads. These are variable workload observations, not controlled before/after gains. Do not compare FPS without controlling scene, draw count, pipeline work and timing switches.

### Stage 19: command/refresh improvements and profiling

Patch: `foxhound-stage19-command-refresh-profiling.patch`. Recovered snippets support these implementation details; benchmark acceptance is not established:

- Batch consecutive compute/graphics root table, root view and root constant operations under the binding state lock. Preserve command ordering, translation cancellation/check cadence (historical groups bounded by 64-call boundary) and barriers. Never cross draw/dispatch, pipeline, indirect, copy, sync, reset/close or heap/state boundaries. Tests cover opcode classification and state updates.
- Immutable placed-descriptor shape cache (`VICTORY_DESCRIPTOR_SHAPE_CACHE`): per-thread, 64 direct-mapped entries keyed by append-only shape index; reconstruct actual address from record each time, do not cache live resource-object views, generation-sensitive state or misses. Fallback on reentrant borrow, batch counter publication.
- Clip descriptor host-slot scans (`VICTORY_DESCRIPTOR_CLIP_SCAN`) only where host mirrors cannot use the excluded tail; inspect changed-page synchronization and coverage proof. Track clipped bytes.
- Dense watch serials: prior summary says introduced; inspect `watch` and `tracked_line` implementation for exact invariants.
- Exact recent refresh cache (`VICTORY_REFRESH_RECENT`): 16 direct-mapped `(Arc pointer, address, length)` keys, collisions fall back to original set, cleared at `title_written`, bypassed for the stronger refresh-coverage path. Preserve the true set as authority. Test `stage19_recent_refresh_never_invents_keys`.
- Sample actual native pipeline draw/dispatch intervals using `host/pipeline_times.rs`, `VICTORY_PIPELINE_TIMING`, `VICTORY_PIPELINE_SAMPLE` (historical default 512, clamped 128–8192). Bounded query resources, no per-dispatch forced submission or GPU waits; fence-completed readback only. Existing implementation does not sample two-queue mode. Check samples dropped, GPU clock and sample count; not a full GPU-frame census. Disable for unbiased performance measurements.
- No shader changes or new shader precompile required by Stage 19 itself. Confirm builds and tests against actual current branch.

## 4. External research: read before implementing Stage 20

The following sources are from related forks. They are not our codebase. Re-open the documents and inspect referenced commits/diffs; record their exact SHA and license before porting. Public `main` evolves. Separate upstream-reported observations from Foxhound results. Do not import large patches blindly, especially when platform, memory model or translator differ. Preserve compatible licenses and attribution for adapted code.

### ProjectLeonida/mandy — highest-priority Windows D3D12 reference

- Findings: <https://github.com/ProjectLeonida/mandy/blob/main/d3d12/docs/findings.md>
- Repository: <https://github.com/ProjectLeonida/mandy>

This URL was re-identified during handoff preparation. Key topics to inspect in the live document: persistent warm-time pipeline-library storage, sampler compatibility, indirect batch safety, WC allocation synchronization, constant-fill reuse, wave64 translation, local scratch residency, descriptor caching. Relevant Foxhound paths: `pipeline/samplers.rs`, `pipeline/known.rs`, `pipeline/library.rs`, `draw.rs`, `shadow.rs`, `host.rs` and translator/shader crates. Confirm path names in current branch.

Mandy's reported results (external machines/workloads, not our benchmarks): warm storage of 4,875 pipelines followed by 3,540 library hits and 74 creations; prior runtime compilation was often in the thousands. Driver cache can depend on executable name. Indirect batching can avoid unnecessary splits by classifying actual stores, not merely bindless reads. Constant fill reuse was measured separately from native copy reuse. Wave64 improvements address rejected shaders and divergent control flow/LDS restrictions, not just throughput. The source has detailed hardware and experiment conditions; re-read them before quoting or adopting the numbers.

### CrumbleCode/VIctory-xmem-Nvidia — architectural research, not a direct port

- NVIDIA notes: <https://github.com/CrumbleCode/VIctory-xmem-Nvidia/blob/main/nvidia/README.md>
- Repository: <https://github.com/CrumbleCode/VIctory-xmem-Nvidia>
- Related base (additional reference): <https://github.com/lobomfz/VIctory-xmem>

Linux/Vulkan/VKD3D approach; NVIDIA proprietary-driver workaround uses shared backing and sparse mapping. Its address-remapping mechanisms do not translate directly to Windows. Relevant lessons: investigate eliminating duplicate CPU/GPU representations, coalescing mappings, descriptor and pipeline compatibility, synchronization overhead, residency budgeting, safe delayed reclamation, shader wave64 support, and repeatable gameplay routes. Do not import Linux page-granularity, descriptor-count, texture-cap or barrier policies as Windows constants. Earlier research noted ~13,600 native commands and ~1,500 barriers in one external workload; confirm source/configuration before using as comparison. External NVIDIA pipeline and shader behavior depends on driver and hardware; do not assume the same problems or fixes apply to our RTX 4070 without tests.

Further leads named by the Mandy findings include fxceless/victory-fork, ReZOnGithub/VIctory-lap and other related forks. These are research leads, not established dependencies. Full original list of linked Markdown files was not recoverable. Follow the references in the findings document and inspect actual code and provenance.

## 5. Stage 20: first implementation priorities

The prior plan split Stage 20 into persistent pipelines and indirect execution batching, with memory synchronization/constant-fill reuse in the following stage. This is an implementation order, not a rigid commitment; a clear measured bottleneck can supersede it. Implement and benchmark independently, not as one unreviewable bundle.

### 20A — persistent pipeline library during warm/precompile

Prior finding: our fork appeared to have deterministic static-sampler ordering and pipeline fingerprint machinery already, yet the warm/precompile path may bypass persistent library storage. Verify this against current code before changing anything.

1. Trace warm/precompile path, runtime pipeline lookup, native PSO construction, library loading/saving, worker lifecycle and normal/forced exits. Identify existing `pipeline/{samplers,known,library}.rs` machinery and the actual warm CLI.
2. Compare the exact runtime PSO/root-signature/static-sampler identity to what warm generates. Stable ordering alone does not prove correct sampler placement: validate register/space/visibility/slot mappings and actual root signature compatibility. Include every field that affects compatibility in keys; account for translator, driver/adapter and cache format versions as appropriate.
3. Use the existing persistent library where compatible rather than making a competing cache system. Design safe ownership and synchronized access if workers share a library. Avoid repeated serialization on every pipeline. Save once at useful completion/checkpoint boundaries; tolerate interruption, corrupt/stale cache, version/driver change and load failure. Keep a native creation fallback. Use atomic replacement or existing robust save mechanism where appropriate.
4. Check for driver-cache differences under different executable names (including frame-gen variants). Record effective executable, driver, adapter, shader settings, warm manifest version, pipeline-library key/version and time to first playable scene. Do not assume a warm manifest proves the driver's cache is hot.
5. Test deterministic identities and mismatch rejection, cache roundtrip, interrupted warm path and fallback. Compare controlled cold/warm/library-disabled runs without deleting the user's real cache; use separate test copies or controlled directories. Report warm wall time, file bytes, library hits/misses, native creations, failure reasons, runtime pipeline backlog, early frame times and steady-state separately. A cache fix can drastically improve startup without raising settled FPS.

### 20B — indirect execution batching

Goal: reduce command and GPU clamp/setup overhead by combining compatible indirect-record preparation while preserving the title's exact producer/consumer ordering. Inspect `draw.rs`, indirect record preparation, dispatch/clamp helper code, pipeline resource-use metadata, and existing range-write tracking. Measure split causes before modifying policy.

- Determine whether Foxhound already has a `stores_bound` equivalent. Unknown shader code, scalar stores, unproven dynamically indexed writable views or ambiguous aliases must conservatively terminate/invalidate the batch. Distinguish a dynamically selected *read-only* view from an unclassified write. A pipeline's lack of declared stores is not proof if shader reflection is incomplete.
- Track actual overlapping record ranges, bound writes, aliases and dependencies; close batches at write-after-read/read-after-write hazards, changing source/backing, required barriers, list/queue boundaries and capacity limits. Preserve record count, dispatch budgets and argument layout. Never remove barriers or skip writes based only on workload observations.
- Start with bounded, opt-in batching and reference comparisons. Measure number of execution requests, batches, flush reasons, groups/records per batch, dispatches/clamp passes, CPU preparation/submission time, GPU active and idle periods, frame times, and draw/dispatch counts. Existing GPU gather and native-copy reuse paths may interact; test their combinations.
- Add randomized record/reference equivalence tests, alias/written-range and unknown-store cases, overflow/budget/tail cases, interleaved producer/consumer tests, WARP/native tests where available, real GPU correctness checks. Keep fallback when classification or batch capacity is uncertain.

## 6. Next work after Stage 20

### 21A — mixed-allocation subrange synchronization

Inspect `shadow.rs`, `Memory::bring/take`, write-combined (WC) handling, `WC_NO_BACK` and the deferred write journal. A mixed memory allocation can contain ranges with different CPU/GPU access semantics. Track only the proven affected ranges; do not drop readbacks or upload protection for the whole allocation. Audit skipped landing steps: `forward_unbacked` already exists in Stage 19 context to represent writes missing ordinary landing records. Preserve that fact in forwarding/hazard proofs. Test partial overlaps, GPU-only writes, CPU writes, aliases, disjoint ranges, order/fence boundaries, reused allocations, direct and fallback paths. Record bytes avoided, invalidations, fences, CPU time and frame effects.

### 21B — table constant-fill deduplication

Compare Mandy's per-list fill reuse with Stage 14 native copy reuse. Investigate `HostList::constants`, deferred `Step::Fill`, scratch storage, table slots and GPU repointing. Reuse exact source and length only within a valid write epoch. Share the stable filled storage and update all appropriate slots; invalidate on every relevant title/GPU write, alias change, reset and lifetime boundary. Preserve alignment and fence ownership. Start with exact-key reuse; measure before more aggressive interval coverage or cross-list reuse. Compare fills, unique fills, bytes, copies/fills submission time, GPU idle, and total frame time.

### 22 — Wave64 compatibility and shader work

Separate from Stage 20 non-shader patches. NVIDIA native waves commonly have 32 lanes while console shaders may require 64. Missing work can appear faster; restore correctness first. Inspect rejected shader/PSO counts, hashes, entry points and real use frequency. Compare existing translator with related wave-wide branch and LDS reasoning research. Validate divergent execution, lane masks, reductions, cross-wave exchanges, memory ordering, LDS capacity and initialization; never place a group barrier in divergent control flow without proof. Use shader fixtures, DXIL validation, corpus translation census, hardware/WARP correctness when available and real visuals. Recompile/invalidate shader and pipeline caches when translator behavior changes. Keep separate correctness and performance measurements; only profile expensive translated kernels after functionality is restored.

### Additional high-impact architecture candidates (measurement-driven)

- CPU/GPU memory duplication: shared backing where supported, GPU-authoritative data with explicit coherence and fence ownership, demand-commit or suballocation only where safe. Never substitute GPU-mutated data for an immutable CPU reference.
- Scratch/upload locality: compare GPU cost of PCIe reads against local storage/staging; measure allocation and copy cost, not just GPU busy percentage. Consider small constant/job tables and heavily reused scratch buffers.
- Command processing: pipeline CPU preparation vs submission, reduce redundant translations/binds, improve batching, eliminate repeated descriptor/alias traversal with generation/epoch proof. Do not create a new queue unless it solves a measured bottleneck and preserves order.
- Texture and resource residency: committed and resident bytes, duplicate staging, conversion scratch, fragmentation, allocation/admission stalls, queue/fence retirement. Delayed reclamation and byte-based caps need data. Never blindly cap a texture pool at another fork's hardware-specific value.
- Shader throughput: per-pipeline GPU timings, thread/group counts, barriers, occupancy, memory locality; prefer measured heavy kernels, not indiscriminate optimizer passes.

## 7. Memory audit contract (M01–M10 historical work)

The original implementation guide was generated for an exact PR #108 checkout; M01–M04 and M09 were patched as candidates and passed patch application/whitespace checks only in the preparation environment. There was no Rust toolchain or Windows runtime in that environment. M05/M06/M10 need a memory census; M07/M08 remain high-risk research. The complete descriptions live in the original guide; do not infer missing candidate meanings from the labels. Stage 3 did not include this follow-up. Reconcile code with the guide before applying or reviving any candidate.

Key known candidate M09: `SentRuns::note_joined` concatenated and resorted already sorted/coalesced interval sets. Two-way merging can eliminate needless allocations/sorting, but check same-submission duplicate frequency and preserve half-open/touching interval semantics and lookup order. Existing selected-wins changes may already solve it.

Census (record live/peak, not just logical payload): process private bytes, working set/system commit/headroom/faults; title reserved vs committed pages; address arenas and live/free/pinned pages, local/shared backing, mapping reasons; shadow representations; active/pooled snapshot bytes, hit rate/age and sweep costs; card hash/readback; exact views and quarantine; ahead buffers; scratch/upload occupancy and fragmentation; textures and conversion staging; deferred retirement bytes/fence age; DXGI local/non-local budget and usage. Avoid double-counting shared ownership. Categorize memory required for correctness versus avoidable duplication. Measure normal and pressure states and loading/streaming transitions.

Large candidate proof: build a reference simulation with title/synthetic backing, last-sent reference and GPU buffer. Test interleaved CPU/GPU-only writes, first use/full resend, reused pages, recording/submission reordering, late writes and failed/deferred sends. Pending epochs and stable upload bytes must survive until the right fence. Only remove a redundant full-size reference when proven equivalent. Do not evict GPU-authored state by TTL or decommit bytes that readers can still touch.

Further audit paths: `victory-hle` title/XMem allocation, `victory-gpu/{texture,texback,tiles,host,pool,queue,list,fence,timeline,descriptor,heap,memory,inplace,shadow}`, shader/pipeline caches, loader/game/formats/core streaming. Inventory allocation and release pairs, virtual/committed bytes, `Arc` owners, cache bounds in bytes, fence age and repeated hot-path work. Use evidence to choose a subsystem rather than auditing indefinitely.

## 8. Build, test and benchmark protocol

Use actual workspace commands and project instructions. Examples recovered from previous kits (adjust to present checkout; offline only if all dependencies cached):

```powershell
cargo check -p victory-gpu --offline
cargo check -p victory-gpu --features diagnostics --offline
cargo test -p victory-gpu --lib write_ranges --offline
cargo test -p victory-gpu --lib idle_pool --offline
cargo test -p victory-gpu --lib relay_tests --offline
cargo test --locked -p victory-gpu --lib pool::tests
cargo test --locked -p victory-gpu --lib card_steps
cargo test --locked -p victory-gpu --lib stage7
cargo test --locked -p victory-gpu --lib stage19
rustc --edition=2024 -O scripts/bench/memory_bookkeeping.rs -o target/memory-bookkeeping.exe
./target/memory-bookkeeping.exe
```

Historical standalone runner example: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File D:\Games\foxhound-stage3\run-foxhound-stage3.ps1 -Runs 5`. This assumes the kit exists; read the script and understand patch application before running it. Use the project's actual release build and launch commands; exact game launch invocation was not recovered. Compile ordinary and diagnostics configurations, run focused tests, existing relevant tests and a release build. Do not treat `git apply --check` as compilation. Fix errors at the root rather than suppressing tests or warnings. Host-only tests do not prove native GPU behavior.

### Measurement rules

1. Record baseline revision/diff, executable, environment variables, graphics settings, driver, OS, machine, pipeline-cache status, scene/route, run duration, warmup and sample rate. Save reproducible commands and raw logs. Verify the new build was actually launched.
2. Separate startup/cold shader compilation, pipeline warmup, settled standing scene, repeatable gameplay route, streaming/loading and pressure cases. Keep frame generation and resolution unchanged for comparisons. Monitor workload counts (draws, dispatches, groups, lists, indirect operations) so scene drift is not mistaken for a win.
3. Alternate baseline/candidate order, preferably within the same run for switches that are safe to toggle dynamically; otherwise repeated equivalent launches. Five runs or more when possible, alternate ordering and discard only predefined invalid phases (e.g. different draw count, pipeline backlog, device error). Do not selectively discard slow results. Historical reports showed large natural variability.
4. Track median, p95/p99 frame time, run-to-run spread, FPS as secondary, CPU preparation/submission/waits, GPU busy/idle and GPU timestamp samples, command and allocation counters, local/non-local VRAM, commit/RAM and pressure/fence backlog. Distinguish summed overlapping intervals from wall time. GPU busy at low utilization/power or low resolution scaling can suggest memory waits, not necessarily shader compute saturation.
5. Use high-overhead diagnostics to identify bottlenecks, then turn them off for performance-only tests. Compare paired identical configs. Never require audit or pipeline timing to be enabled for production optimizations. Count samples and missed samples; sampled timing is not exhaustive.
6. Validate visible rendering and resource correctness, no missing dispatches, device lost, crashes, hangs, invalid barriers or new D3D12 errors. A feature that only produces a synthetic win, uncertain correctness or unresolved regressions stays opt-in or is removed. If a safe large change helps, keep it; don't reject it merely for not being a tiny diff.

## 9. Autonomous loop and reporting contract

At each stage:

- Inspect: current bottleneck, actual hot call sites and invariants, related existing solutions, relevant external commit(s).
- Hypothesize: expected mechanism, likely measurable metric and correctness risks. Prefer one high-value independent experiment at a time.
- Implement: maintain baseline/fallback and use existing `VICTORY_*` switch style for risky experiments. Keep unrelated refactors out. Add reference/regression tests and low-overhead counters. Avoid adding dozens of switches with no plan to retire them.
- Validate: patch check, build and tests, correctness checks, controlled A/B on real hardware. Record every actual result; do not claim tests unavailable were run.
- Decide: retain proven wins; mark inconclusive as experimental; reject or revert only your own demonstrably bad changes, preserving unrelated/staged user work. Select next target by measured remaining costs.
- Persist: append to a repository-local engineering log (e.g. `docs/benchmarks/foxhound-progress.md` if consistent with repo policy) and maintain the handoff. Keep patches/commits independently identifiable. Do not push or publish without permission.

Suggested report format:

| Item | Required detail |
|---|---|
| Checkpoint | baseline HEAD, staged/unstaged status, candidate identifier |
| Root cause | source paths/functions and profiling evidence |
| Change | architecture, correctness proof, fallback/switch, dependencies |
| Validation | exact commands and pass/fail/skip reasons; native rendering status |
| A/B | configuration, samples, median/p95, spread, workload counts, relevant resource metrics |
| Decision | retained / experimental / rejected / blocked, rationale |
| Next | highest-value remaining bottleneck, concrete next action |

**Initial assignment:** reconcile the live Stage 19 state and latest logs; inspect Mandy's findings and our actual pipeline library/warm implementation; proceed with Stage 20A or establish that it is already solved; then Stage 20B if justified by the command/clamp profile. Follow with measured memory/constant-fill and shader work rather than redoing already-completed stages.

## 10. Limits of this handoff

Recovered from prior discussions, selected original artifact snippets and external references re-identified on the preparation date. Missing: full stage-by-stage ledger, exact current HEAD/index, definitive Stage 19 performance result, full original research link list, exact stage-specific switch combinations and launch command, and any verified Stage 20 patch or benchmark. The current local repository and original raw logs outrank this file. Do not invent missing results. No repository modification or tests were performed while preparing this document.


## 11. Stage 19 runtime review — 2026-12-02 (supersedes the missing-results caveat in §10)

### Evidence and methodology

- Correct Stage 19 log: `foxhound-20261202-184628.log` (46,491 Python splitlines records; UTC 2026-12-03 02:46:28–02:51:47; approximately 319 seconds). Prior log `foxhound-20261202-170013(1).log` is a useful observational Stage 18 comparator, NOT the Stage 19 result.
- Both logs report launcher 0.8.2.0, RTX 4070 12 GB, Series X console profile, 2560×1440 SDR native scene, windowed mode, and target 16.667 ms. `build unknown` and the common reported image hash are not a Git revision proof; record the executable identity and HEAD separately on future runs.
- Stage 19 switches confirmed in header: `VICTORY_THIN_BIND_BATCH=1`, `VICTORY_DESCRIPTOR_SHAPE_CACHE=1`, `VICTORY_DESCRIPTOR_CLIP_SCAN=1`, `VICTORY_WATCH_TRACKED_DENSE=1`, `VICTORY_REFRESH_RECENT=1`, `VICTORY_PIPELINE_TIMING=1`, `VICTORY_PIPELINE_SAMPLE=512`. Stage 18 GPU phase timing remains on, sample=32. The older log lacks the new switches.
- Parsed the full files, stripping ANSI color escapes. The performance comparison uses host FPS summary windows with >=4,000 draws/frame and >2 FPS, excluding startup/menu/loading-like windows. This is a reproducible workload proxy, not a verified matched gameplay route. Medians are across reported summary windows, not per-frame percentiles or a frame-weighted mean. Do not call these controlled A/B results.

### Observational performance

| Metric (median of selected windows) | Earlier Stage 18 configuration | Stage 19 configuration |
|---|---:|---:|
| Windows selected | 57 | 52 |
| FPS | 16.30 | 17.25 |
| Frame time (ms) | 61.40 | 58.00 |
| Draws/frame | 7,702 | 7,728 |
| Preparing (ms/frame) | 23.10 | 21.90 |
| Copy preparation (ms/frame) | 8.50 | 7.75 |
| Copy volume (MB/frame as logged) | 50.00 | 48.65 |
| On GPU (host meter, ms/frame) | 12.70 | 7.55 |
| Copy back (ms/frame) | 5.00 | 4.55 |
| Heap buffers (ms/frame) | 6.90 | 5.65 |

Median FPS +5.8%, frame time -5.5%, with similar aggregate median draw counts. Draw-count strata all favor the new run in FPS, but differing scenes and workload composition remain significant confounders:

| Draws/frame | Stage 18 windows / median FPS | Stage 19 windows / median FPS |
|---|---:|---:|
| 4,000–5,999 | 18 / 17.15 | 15 / 20.50 |
| 6,000–7,999 | 17 / 16.40 | 14 / 17.55 |
| 8,000–9,999 | 19 / 15.50 | 14 / 16.05 |
| 10,000–14,999 | 3 / 13.40 | 9 / 14.50 |

The Stage 19 selected-window FPS spans 9.9–22.1; significant high-load slowdowns remain. Do not equate the host meter's GPU field to complete GPU busy time, or add overlapping CPU/GPU/worker metrics as a serial frame budget. In the 8–10k draw stratum, preparation actually rises from 25.4 to 27.3 ms while FPS improves slightly. Timing overhead, scene mix, streaming and queue behavior need controls.

### Stage 19 mechanism counters (302 reporting intervals, including startup)

| Mechanism | Reported counters | Interpretation |
|---|---|---|
| Immutable descriptor shapes | 415,214,139 hits / 102,519,493 misses (80.20% hits) | Large opportunity to avoid shared shape lookups. Cache immutable shapes only, not live resource identities. Counters are batched/periodic, so some residual activity may be absent. |
| Root binding batching | 153,643,415 calls in 43,026,011 batches (3.57 calls/batch) | Approximately 110.6 million fewer binding-group acquisitions than one per batched call, assuming one acquisition per batch; not a measured time saving. |
| Clipped descriptor scan tails | 105,376,771,392 bytes (~98.14 GiB cumulative) | Large avoided logical scan volume, not RAM saved or proven DRAM traffic reduction. |
| Dense tracked watch | 73,783,840 dense-page reports, 0 sparse | Dense path covers this run. These are sums of reported counters, not unique pages or allocation sizes. Verify gauge/counter semantics before other extrapolation. |
| Exact recent refresh | 121,876,123 hits / 495,865,219 requests (24.58%) | Promising exact-key set lookup avoidance; maintain invalidation on title writes and fallback on collisions. |
| Pipeline timestamps | 57,243 reported samples, 0 unavailable | Profiling operational; does not establish unbiased full coverage. |

All Stage 19 optimization paths are exercised, and the run ends with the title suspended after the window is closed and the library saved. No `ERROR`-level lines were found. There are still WARNs: 110 texture reuploads following unannounced changes, 29 unimplemented pipeline creation warnings, 2 shader translation failures, a descriptor heap cap warning, memory pressure and texture room warnings. Not proof of visual correctness or absence of earlier bugs. Preserve prior compatibility behavior and compare warnings against baseline, including existing intentionally omitted ray-tracing passes. Do not describe dropped draws as optimization wins.

**Decision:** provisional retain of Stage 19 as an experimental baseline; mechanism counters and observational FPS comparison are encouraging. No individual feature has yet been isolated by a controlled A/B. Disable pipeline and phase profiling in throughput-only runs; keep instrumentation available independently. Use repeated fixed-route A/B and visual validation before promoting defaults.

### Stage 19 sampled GPU pipeline targets

The log prints 5,266 samples in 561 distinct `(kind, pipeline)` groups, substantially fewer than the 57,243 overall reported samples. The per-pipeline entries are a selected subset (not a complete accounting); aggregate those printed entries by pipeline and kind, weighting by samples. Do not extrapolate their totals into full-frame GPU cost. Timestamp intervals can include stalls and dependency waits, not just intrinsic shader execution.

| Kind / pipeline | Printed samples | Printed cumulative ms | Weighted mean ms | Max ms |
|---|---:|---:|---:|---:|
| indirect / compute `1f1fbd86759b3da2` | 9 | 23.277 | 2.586 | 3.156 |
| indirect / compute `be6ce5d849d51127` | 8 | 10.558 | 1.320 | 1.902 |
| dispatch / compute `34fb51b8a0312e82` | 14 | 7.855 | 0.561 | 0.727 |
| indirect / mesh `a6a6702e5c2a8ba9`, pixel `43fc2af1f70920f1` | 210 | 6.558 | 0.0312 | 0.911 |
| indirect / mesh `df4b2c7798c14c90`, pixel `d9fcb8a4425fc59b` | 374 | 6.411 | 0.0171 | 0.246 |
| dispatch / compute `df11dcd012cd7382` | 11 | 6.390 | 0.581 | 0.593 |
| indirect / compute `922e1d0ee1e19a85` | 3 | 6.012 | 2.004 | 3.615 |


Higher-sample candidate: indirect mesh `da22b2adfd4f76d3`, pixel `d4f7cbbbf181e452` (39 samples, mean 0.1284 ms, max 0.680 ms). Direct mesh `674e860f9713b8ce`, pixel `3b8e20bfbc47af72` (39 samples, mean 0.1094 ms, max 0.703 ms). Investigate the expensive compute outliers with targeted profiling and workload/dispatch-size metadata before touching shader semantics. Consider a bounded accumulated per-run pipeline summary rather than only periodic top entries, so frequent moderate-cost passes are visible.

### Stage 20 implications and next action

1. **Pipeline persistence is present but has a large remaining creation count.** Stage 19 startup records 83,742 known title pipelines, 19,120 shaders, 3,823 pipelines selected to start early, eight pipeline workers, and 28 static samplers initialized in cache-list order. Native host pipeline library loads 179,008,098 bytes mapped, saves 179,064,560 bytes at clean shutdown. Final `early=3823 made=1895 loaded=1839 started_early=3736`; prior run `early=3823 made=1898 loaded=1836 started_early=3733`. Among made+loaded outcomes, only ~49.25% loaded in Stage 19. These are not necessarily distinct PSOs or failed lookups; inspect counter semantics. Despite library reuse, the made count barely changes between warm runs. This supports investigating why warm precompilation/runtime still creates so many PSOs, not implementing a second cache from scratch. Trace actual load/make/store paths and key stability, sampler placement, failure codes, duplicate creation and cache invalidation. Record cold and successive warm startup timings and separate early vs demand paths; preserve correctness and existing persistence.
2. **Indirect batching remains worthwhile to investigate, not to blindly add.** `VICTORY_INDIRECT_BATCH=2` and `VICTORY_INDIRECT_WINDOW=1` are already set. Audit their exact behavior and conservative write classification, batching boundaries and native execution order before extending. Use pipeline timing targets above to decide where targeted measurement helps.
3. **Descriptor and refresh paths remain high-frequency.** Retain Stage 19 counters and invariants; do not rewrite successful caches without evidence. Huge count reductions do not automatically equal FPS improvement. If further optimization is warranted, target remaining misses or bulk-work representation rather than adjusting cache size on intuition.
4. **Memory and synchronization remain important.** Texture room warning, memory pressure, descriptor cap and unannounced texture changes warrant investigation. Large declared UAV/write-combined coverage is not actual bytes written or traffic. At the final interval the log reports 11,064.375 MiB/frame table UAV declarations and 27,665.8 MB/frame declared written in WC memory left on card. Preserve conservative write tracking, retirement, hazard/barrier and fallback behavior; use subrange proof and actual changed-byte/transfer counters for any Stage 20 memory optimization.
5. **Wave64:** host reports min=max=32 lanes, confirming the target hardware's wave32 behavior in this run; no Stage 19 evidence by itself establishes a wave64 correctness fix. Keep compatibility work separate and validate with focused shader tests.
6. Reproduce Stage 19 on the same save/route and settings with profiling off, then toggle independent features one at a time if attribution matters. Record startup cache state, frame pacing, draw counts, memory/residency, dropped pipeline counts, and visual correctness. Continue Stage 20A pipeline investigation in parallel with controlled Stage 19 verification; do not discard the promising Stage 19 changes merely because isolated A/B is pending.

This addendum is based on actual uploaded log contents, not inferred prior discussion. No source edits, compilation, new gameplay runs or visual inspection were performed during this review.
