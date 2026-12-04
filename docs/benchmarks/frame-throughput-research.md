# Where a gameplay frame spends its time

## December 3 checkpoint

The working hypothesis is that coherence matters through **when a consumer has to
wait**, as well as how many bytes move. The available data do not establish
that emulating unified memory sets the frame rate. Determine which dependency
delays the next present before replacing a subsystem.

### What the two runs show

Local logs end in 155241 (24A) and 162343 (24B). Use host summaries with at
least 4,000 draws/frame and FPS greater than 2. These are medians of reporting
windows. Different binaries, routes, and draw counts limit causal comparisons.
The 24B run used eight thin workers and DLSS Balanced, 1484×835 to 2560×1440.

| Metric | 24A | 24B |
|---|---:|---:|
| Selected / total summaries | 86/104 | 100/116 |
| FPS | 19.35 | 19.00 |
| Frame interval, ms | 51.65 | 52.75 |
| Draws/frame | 7,723.5 | 7,189 |
| CPU preparation, ms/frame | 26.65 | 22.60 |
| Thin work across threads, ms/frame | 242.9 | 210.1 |
| Pool creation attempts, whole session | 253,903 | 601 |
| Sampled peak shared GPU memory, MiB | 7,925 | 6,854 |
| Frames over 100 ms / frames in active interval | 296/10,028 | 273/10,360 |

The earlier 153658 run logged just 596 creations and 15.4 FPS under its own
workload. Creation count alone is a poor predictor. The history in
`docs/findings.md` records a second counterexample: moving constant fills
reduced CPU submit time from 31.5 to 27.5 ms and increased frame time from
34.3 to 37.2 ms. Changing where the GPU reads data can move the bottleneck.

### Timing model and conditional ceilings

Native title threads issue calls → thin workers record lists → queue worker
observes title order, values and fences → submission prepares uploads, descriptor
snapshots and dependencies → device executes title and helper commands → relay
fetches, merges and publishes results. Later submissions can overlap retirement.
A CPU read or a reused resource can force them to wait. The next present also
depends on the title thread and presentation queue. A present interval is elapsed
time along overlapping dependencies. Summing worker, device and relay totals would
count some of the same wall time repeatedly.

For each 24B window with frame time T and reported cost x, compute
`1000 / (T - x)`, then take the median. This asks what eliminating x would buy
**if every millisecond were exposed and everything else stayed fixed**. These
are sensitivity estimates, not hardware limits. Do not add them.

| Removed in isolation | Median reported ms | Conditional FPS |
|---|---:|---:|
| All preparation | 22.60 | 35.09 |
| Copy preparation (part of preparation) | 11.40 | 24.45 |
| Texture preparation | 0.20 | 19.36 |
| Submitting thread's reported GPU wait | 5.00 | 21.46 |
| Relay copyback | 5.00 | 21.03 |
| Heap buffers | 5.10 | 21.07 |

At 52.75 ms, 30 FPS needs 19.42 ms less **exposed** work. A median of 2,303
MiB in refresh ranges produced 62.2 MiB of copies per frame. Write watch examined
410,719 page equivalents and reported 2,306 pages written. These counts can
include repeated addresses. Neither the refresh ranges nor the 381 MiB/frame
of logical hash coverage measure PCIe traffic. Actual link saturation, complete
device service time, the title's native CPU time, the throughput limit for
translation, and how much of the 210.1 worker-ms can be removed are unresolved.
The sampled sync-to-compare interval includes intervening title GPU commands.

### Ranked experiments and stopping conditions

1. **Find which consumer stalls the next frame.** Use a diagnostic timeline
   to correlate present chains, host submission, device timestamps, and relay
   publication by fence. This distinguishes late production from a queue that
   is busy with already submitted work. On the same warmed binary, repeat the
   same ground, water and flight segments separately. Capture multiple short
   traces and a trace-disabled control. Record frame intervals and tails, queue
   depth, work counts and stamp coverage. Unstamped time stays unknown. Repeat
   with shorter windows if timestamps run out. A change in route, quality,
   frame target or cache state invalidates a paired comparison.
2. **Versioned GPU ownership with publication on demand.** Start with explicit
   copy/fill destinations. Track physical allocation, mapping generation,
   exact interval, producer fence and permitted readers per flight. Forward
   compatible GPU reads from the existing GPU generation. First run a passive
   model against the current CPU bytes and ordering. A native CPU read can
   bypass the runtime and Windows write watch only detects writes. Unknown
   readers, aliases or remaps require normal publication. An asynchronous
   copy can also observe a later writer's intermediate bytes. Stop on any
   byte/order mismatch, or if eliminating every eligible wait cannot recover
   meaningful exposed frame time. This redesign has high correctness cost.
3. **Prepare independent submissions concurrently.** The submit mutex covers
   per-copy snapshots and write sets in `Host::submit`. Split immutable
   planning from ordered publication. First classify delayed submissions by
   true shared resource generation versus independent resources. Preserve
   fence/value order and revalidate versions before publishing. Abandon if
   preparations seldom block each other on the present chain, or revalidation
   consumes the overlap. Its best case is bounded by exposed preparation.
4. **Test device work and title pacing separately.** Pair two internal
   resolutions on one fixed camera segment as a diagnostic, keeping output,
   frame target, other settings and cache warmth fixed. Compare title GPU
   spans and frame intervals under each. A smaller scene helps identify
   pixel-dependent work. A flat response leaves compute, geometry, memory,
   title pacing and CPU submission as alternatives. Return to the original
   resolution for performance acceptance. A WARP or helper microbenchmark
   cannot set an end-to-end ceiling for this path.

The repository already implements direct imports, tiled windows and GPU-local
shadows in `inplace.rs`, `tilepool.rs` and `shadow.rs`. GPU-upload memory on
a discrete adapter is local VRAM exposed to CPU writes. Indiscriminate direct
access risks replacing a copy with repeated slow reads. Test residency by reuse
class and real consumer before attempting a general placement rewrite. No GDK
installation or game-binary changes are required for these experiments.

References: [Microsoft GPU upload heaps](https://microsoft.github.io/DirectX-Specs/d3d/D3D12GPUUploadHeaps.html),
[Windows write watch](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-getwritewatch),
[D3D12 queue synchronization](https://learn.microsoft.com/en-us/windows/win32/direct3d12/user-mode-heap-synchronization).
