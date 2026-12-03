# Upstream 0.8.3 integration

This revision expands the selective merge at `fa27a1e`. The upstream code base
is `7dbcdcb`. The fork's optimization stack is the difference from `94c3c5f`
to `0a6927f`. When both sides edited a subsystem, this revision starts with
the fork's behavior and reconciles the upstream interfaces around it.

| Area | Decision and evidence |
| --- | --- |
| Write declarations and refresh | Keep sorted exact write ranges, stale-page lookups, dense watch tracking, recent refresh caching, and refresh version and coverage paths. Keep upstream's tiled allocation and lock-free refresh check alongside them. |
| Root bindings and descriptors | Keep root binding batching, the fork's immutable shape cache and scan clipping switches, and dynamic slot retirement. Adapt retirement to upstream's slot bitset. When both shape caches are selected, the fork's lookup takes precedence. |
| Memory and copy work | Keep indexed pools, admission limits, sized uploads, gather and forwarding paths, native arena quarantine, and incremental submission joins. Combine deferred copy handling with upstream's batch joins and flushes before dependent work. |
| Shader work and profiling | Keep the fork's lowering passes, dirty-write experiments, GPU phase timing, and per-pipeline timing. The address audit bitmap and descriptor audit metadata have slots separate from upstream's ray-tracing census and root data. Previously cached shader translations are keyed separately. |
| Persistent pipelines and indirect work | Keep `warm --store`, the upstream warm worker limits and cache handling, and the fork's indirect batch split counters. |

The earlier [optimization report](foxhound-optimizations.md) is historical.
The local source comparison found every configuration switch added by the fork.
Compilation does not establish gameplay behavior or performance for each path.
The dirty descriptor experiments remain opt-in. The previous audit reported
593,879 mismatches and zero certified skips.

Package with `./scripts/build-launcher.ps1 -Package` and open
`target/foxhound-windows-x64/Foxhound.exe`. For a gameplay comparison,
keep settings and route fixed. Enable `VICTORY_INDIRECT_BATCH_STATS=1` for
split counts or compare `VICTORY_THIN_BIND_BATCH=0` and `1` to isolate
root binding batching.

## Stage 21 candidates for Windows

Baseline: `ae2b640`, Rust 1.98.1, x86-64 Windows. The Stage 21 handoff reports
standalone ARM64 measurements. They select candidates for comparison on the
actual build. The original result archives were unavailable with the handoff.

All new switches default to off. Set one at a time in the launcher's
**Further switches** and use the same executable path, save, camera route,
graphics settings and warm-up. The launcher keeps these CPU-only switches
out of its shader preparation stamp.

| Candidate | Launcher switch | Comparison |
| --- | --- | --- |
| 21A | `INDIRECT_BATCH_FLAT=1` | Fixed repeat counters and a bounded open-addressed lookup. The CPU table is boxed per active pass so idle draw states stay small. GPU table layout, validation order, and rollover behavior are shared with the original path. |
| 21C | `INDIRECT_STATS_SHARDED=1` | Requires `INDIRECT_BATCH_STATS=1`. Compare with stats enabled and sharding disabled. A live thread claims one of 64 aligned slots. Threads without a slot use the shared counters. The reporter drains all slots, including retired ones, and emits intervals with any nonzero event. |
| 21D | `STALE_PAGE_MERGE=1` | The full collector merges the clipped page range with the ordered journal. Journals of up to four entries retain the previous lookup. This cutoff is provisional. Early-exit checks and `Memory::bring()` keep their existing paths. |

For frame-time comparisons, keep `INDIRECT_BATCH=2` and set
`INDIRECT_BATCH_STATS=0`. Collect stats in a separate run if you need split
counts. Use an identical route for the baseline and each enabled candidate.
Retain the original switch values if a candidate adds stutter or visual
differences. The existing meter drains the counters during gameplay. A
process-shutdown drain and Windows benchmarks are still pending.

The single-probe and storage-reuse experiments (21B) are deferred until 21A
has a meaningful Windows comparison. No sampler or GPU hazard changes are
included in this pass.

### Stage 21 Windows validation — December 3, 2026

The local base is `20beea9` on `main`, after the full fork merge at
`ae2b640`. The A0 log `foxhound-20261203-045801.log` has all six matrix
switches at zero and records launcher 0.8.2.0. Its SHA-256 is
`4785418782df7a7d63c21b1cb53cd2abcdc677a9f6e1b974e5bd01645ce298b2`.
The `build unknown` line identifies the game executable. The A0 runtime
hash is unavailable. The launcher now records the runtime executable's
SHA-256 and path before starting it. A0 remains a historical reference.

The A0 host meter has 44 windows with at least 4,000 draws/frame.
The medians are 14.75 FPS, 67.65 ms/frame, and 8,708 draws/frame.
These are reported windows and will be kept separate from the matched trials.

Five runs of the paired CPU benchmarks on Windows x64 used a Ryzen 7
7800X3D and Rust 1.98.1. Each case alternated the order within paired trials.
Results are in `target/stage21-cpu/{raw.csv,summary.csv,run-01.log,...,run-05.log}`
in the original validation checkout at `D:\Games\foxhound-fork\target\stage21`.
The CSVs contain 2,100 paired samples, absolute times, and per-case results.

| Candidate | Windows CPU result | Decision |
| --- | --- | --- |
| Flat table | 12 of 12 consistent wins, median 2.60× across cases. At 32 requests and four source patterns, 35.36 → 20.08 ns/request. | Keep opt-in for gameplay A/B. Defer single-probe and storage reuse until after that comparison. |
| Stale page merge | 38 consistent wins, 16 mixed, zero consistent regressions across 54 cases. The median across cases is 1.96×. | Keep opt-in with the sparse cutoff. Leave the early-exit and `Memory::bring()` paths intact. |
| Sharded diagnostics | Six of eight consistent wins, two mixed. At eight uniform writers, 7.79 → 0.34 wall ns/event. At one writer the results were near parity. | Compare with the original diagnostics enabled. Shutdown totals can omit the unreported tail. |

Here a consistent win means a speedup above 1.05× in all five run medians.
The CPU tests cover exact indirect bytes and error priority, clipped stale
ranges against a reference, and concurrent drain conservation with 68
writers and only 64 slots. Four dynamic slot tests passed. The 34 card-step
tests passed after correcting stale merge-era test call sites and documenting
the fork's conservative refusal of a CPU fill touching an in-flight copy
destination. Default and diagnostics builds passed. The wave64 suite
passed 19 reference tests, and the journal and write-range filters passed
one and four tests, respectively. To repeat the Stage 21
CPU runs use these commands from the checkout.

```powershell
cargo test --release --locked --offline -p victory-gpu --lib stage21_ -- --test-threads=1
cargo test --release --locked --offline -p victory-gpu --lib stage21_ -- --ignored --test-threads=1 --nocapture
cargo check --locked --offline -p victory
cargo check --locked --offline -p victory --features diagnostics
```

The A0 descriptor request was 1,245,184 against the D3D12 cap of 1,000,000.
Out-of-cap views use a null slot. The separate dynamic pool logged cumulative
failures at 1, 2, 4, and 8 in a 393,216-slot pool. The new rate-limited failure
line records occupancy, total free slots, fragmentation, and outstanding
submissions. Keep the existing capacity and fence-based retirement for the
matched runs. A0 also records two wave64 translation refusals on the 32-lane
RTX 4070 for `6b82bc7d22016cb5` and `6871d6e4b3ac9a10`. Verify these in
current logs before attempting a lowering change.

The hash census counts logical jobs by shadow backing. The 174 MiB backing
is the first workload to time in a separate profiling run. A0 counted
348.82 logical MiB/frame for that backing and 425.50 across all backings.
Collect compare/store GPU phase data against the verified baseline before
changing coherence checks. The relay advances compare/store in flight order.
Two ranges can share a 64 KiB piece and the first can set the only dirty
flag, so any reuse must preserve the union of flags and each flight's hash
state. The A0 pipeline counters recorded 1,900 sampler
bypasses, 1,838 loads, and zero library refusals. The save path exits before
touching the file when no entries were added. In a separate RTX 4070 LUT
probe, the fresh and same-order pipeline reloads returned linear filtering.
Loading the same library in a process that made ten other sampler roots
first returned nearest filtering. The probe logs and isolated library are
in the CPU results directory. Keep the sampler workaround.

Use `scripts/bench/stage21-matrix.ps1` to generate full Further switches
profiles, archive A0, and validate each new trial against the package and
A-01. The runner accepted synthetic A/B header fixtures and rejected the
historical runtime, a wrong variant, an extra switch, and a duplicate trial.
The session was originally at `D:\Games\foxhound\target\stage21-matrix`
and the active fork records it at `D:\Games\foxhound-fork\target\stage21-matrix`. Its manifest
records launcher 0.8.3.3, runtime SHA-256
`5cb0ff6994a65fc61c6469953599def353d6b16bca0f418394098e6e8840bfb1`,
and the local checkout and patch. The package built with
`scripts/build-launcher.ps1 -Package` in the validation checkout. Its
program files were verified against the earlier copies at
`D:\Games\foxhound\target\stage21-package` and the package in
`D:\Games\foxhound-fork\target\foxhound-windows-x64`. The active local
`main` checkout is `D:\Games\foxhound-fork`. Future package builds from
that checkout use the same output folder.

Keep the same save, route, cache state, warm-up, and observation time.
Record at least three paired repeats for A/B, A/C, and E/F, alternating the
order. G measures diagnostics collection cost. D follows the individual
throughput and visual checks. Record dropped work and visual observations
alongside the logs. A driver must complete the matched route and check the
rendered output. Candidate adoption awaits those runs.

### Title profile compatibility — December 3, 2026

Upstream commits `5c2a370`, `4c76205`, `cb5ec92`, `615cbdb`, `ac0c9ad`,
`5b56f6e`, and `abea5ad` moved title-specific data into validated external
profiles. The regular launcher controls gate native output, upscaling,
frame generation that needs the profile, and title-rate requests on the
profile status. Further switches are applied afterward. The saved benchmark
config passed native 1440p and a 16.667 ms host interval in the 05:42 run.
The runtime reported stock output and stock title pacing with the host
clock set to 16.667 ms. This run also used a runtime hash different from
the original Stage 21 session manifest.

The normal profile lookup returned `not-loaded` for the configured
executable. No compatible installed profile or profile beside that
executable was found. A partial draft was recovered from `0a6927f` and
the parent of `cb5ec92`, saved outside the repository in Downloads, and
accepted by the packaged runtime's status command. The upstream validation
rules are in use. A dry run reported native 2560×1440 SDR output and scene.
A read-only check against the original executable validated all four
groups' stock sites and planned 19 bytes across the three 60 fps sites.
Live title frame-rate behavior still needs measurement.

In a standalone 32-lane NVIDIA translator replay of the eight refusals
from the 05:42 gameplay log, the generic run refused all eight. The
draft translated six. The remaining pair also failed in the older log.
This checks translation of those inputs. BCPack tables, the full tile-list
append rewrite, and other private profile entries remain outstanding. No
game asset or title profile was added to the repository or package.

The matrix now requires logged native SDR dimensions, a title profile
that matches the title executable, and a title-side 60 fps patch. Verify
shader behavior and textures on the matched route before comparing with
0.8.2. Keep the 05:42 run as profile-free evidence. The independent CPU
benchmark rerun passed all three workloads without a title profile.
Local results are `target/stage21-profile-free-cpu.log`,
`target/stage21-profile-stock-check.log` and
`target/stage21-profile-shaders-{generic,draft}.log`.

The follow-up recovered the 77,982-byte BCPack table identified by the
historical `0a6927f` blob. Three local copies matched that blob. The current
decoder parsed the table, and the profile loader checked its BLAKE3 digest.
The recovered profile also adds the complete legacy tile-list append
rewrite, 13 timer and settings entries, and nine diagnostic pass roles.
The tile-list rewrite reproduced the legacy bytes using the exact shader
from the local pipeline book, and that shader translated at wave32.

The revised draft and its table are together under
`Downloads/Foxhound-Stage21-Recovered`. The packaged runtime accepted the
profile and logged receiving the BCPack table during a 2560×1440 SDR dry
run. The dry-run log is `target/stage21-recovered-profile-dry-run.log`.
Private shader mappings whose historical sources only contain
placeholders, including the shadow-ray selector, remain unresolved.
Live rendering, texture decoding, and frame pacing still need a matched
gameplay check.
