# Stage 37 implementation handoff

## December 4, 2026

Work resumed on the live fork's `main` at `add375b`. Stage 36 is present at
`60358c4`. The restored-save log's last prelude census contains 54,602 plans,
14 admitted explicit copies, 37,639,893 fills and zero forwarded bytes.
These are cumulative planner decisions. A fill can share a GPU copy with
another fill. Multiplying the count by an assumed transfer size is invalid.

`add375b` postpones choosing backing for private volatile constant-buffer
descriptors. The submission either binds its already-proven GPU snapshot or
allocates list-owned scratch and fills it from the original source at the
ordered CPU step. Heap and recording lifetimes constrain reuse. The existing
D3D12 regression passed, including execution with two different CPU inputs
and reset. The test checks the uploaded bytes; it does not measure gameplay.

The follow-up concerns an explicit texture-to-linear-buffer readback.
`list::read_back` records the GPU copy; `host::read_backs` publishes its rows
after the fence. The original asynchronous submission records only tiled
texture destinations in the relay's pending range set. Its other planner
separately tracks linear destinations, so the readers can disagree about
whether bytes are ready. The linear publication also retained a raw guest
address across a possible mapping change. These are distinct from the
unconfirmed BVH-size symptom. Continue here with retirement, validation
and the exact local benchmark settings.

### Readback publication

The runtime now records destination rows once per flight. The queue join,
card prelude, relay, and polling paths recognize these bytes until publication.
A second list that uses them for a CPU fill, refresh, host read, or overwrite
waits for the producing flight. This also applies when both lists arrive in
one execution call. Padding between rows stays independent. Dependencies for
very tall pitched copies conservatively cover the bounding interval.

The physical view table supplies current aliases and exact offsets at the
dependency check. An excessive number of aliases requires publication before
a consumer can proceed. The runtime never forwards guest bytes from a
readback heap by matching a virtual address. A ticket survives list recording
but can be revoked by a resource release, physical remap, or successful
VirtualFree of any intersecting page. The latter shares the mapping gate with
the final write. A failed free preserves the ticket. Recorded GPU work retains
its resources through the fence. Inaccessible pages use the runtime's
fault-contained write and loss reporting.

The diagnostic D3D12 regression held the producer behind a real queue fence,
then checked the four published rows, every padding byte, and the subsequent
CPU fill. Additional regressions cover physical alias offsets, removal and
replacement of an alias, failed free, partial-page decommit, recommit, and
bounded pitched ranges. Direct unsynchronized guest CPU reads and concurrent
guest writes have no universal interception mechanism. CPU-readable results
still publish eagerly at retirement. The BVH-size symptom needs gameplay
evidence before attributing it to this path.
## December 5 validation checkpoint

Runtime commit `e12a8d2` includes the readback publication fix on top of
`add375b`. Five targeted tests passed on the final source, including the
D3D12 queue-fence and padding test. The diagnostic executable was rebuilt
and installed beside the launcher. Its SHA-256 is
`03F444FF2AAD7CE6645AE1777AAC502A23AC9517023BA601323A5F81051D38A2`.
The prior diagnostic executable was backed up under `target/stage37-benchmark`.

Use the diagnostic build with the four full launcher configs under
`target/stage37-benchmark/configs`. Run A1-control, B1-demand, B2-demand,
then A2-control from the same restored save with warmed caches, the same
route, 1440p output, DLSS Balanced and frame generation off. All four derive
from the same 216-switch gameplay header. They use separate trace filenames.
Only demand materialization varies between A and B. The readback correctness
fix is active throughout. Check visual parity, frame time, preparation,
GPU time and the cumulative private constant counters. Gameplay results and
positive GPU-slot activation in this title remain unverified.
