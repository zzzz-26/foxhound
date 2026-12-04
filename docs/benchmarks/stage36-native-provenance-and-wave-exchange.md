# Stage 36 — native snapshot provenance and targeted GPU investigation

Base: `05a5c997d440df656ebfc0a7e511c14410c443a3` (Stages 34/35).

## Evidence

The restored-save diagnostic log (2026-12-04 10:17:24 local) has 54,602
prelude plans, 14 explicit copies, 37,639,893 fills, and no forwarded bytes.
The native version path reports 38,217 source rejections and zero eligible
snapshots. The six-present trace covers 268.329 ms with 256.577 ms of stamped
GPU work; the last five intervals average 47.956 ms. This is a short window,
not a session FPS result. The audit's publication envelopes do not certify
byte equality or absence of CPU reads. No readback is suppressed by this patch.

## Changes and switches

- `VICTORY_STAGE36_NATIVE_PROVENANCE=1`: let an already ordered placed producer
  feed a private immutable GPU snapshot even if its guest memory is WC. New
  admission is restricted to detached, non-tiled, non-mapped two-sided local
  shadows. In-place/mapped/tiled/nonlocal sources do not gain eligibility.
  CPU-visible prelude and mirror publication rules remain unchanged. Existing
  same-resource/overlap invalidation, unknown-write clearing, immutable arena
  lifetime, alignment and padding proof remain. The Stage 35 rejection count
  now counts only actual rejections. `stage36 native snapshot domain` separates
  old eligibility, new eligibility, refused sources, and new-domain hits.
- `VICTORY_STAGE36_EXCHANGE_BATCH=1`: combine two already-ready uniform
  values at existing f64 sum and guarded first-lane exchange sites. On NVIDIA,
  a 64-thread group can use two separate scratch pairs with one opening and
  one closing group barrier instead of two independent exchanges. Existing
  multi-wave pair-meeting mode uses its existing two-value buffer. No widening
  or approximate lane results. The translator fingerprint and switch key
  invalidate old generated shaders; allow warm-up. `stage36 batched wave
  exchange lowering` reports static sites, not dynamic execution counts.
- `VICTORY_STAGE36_PIPELINE_TARGETS`: comma-separated 16-hex shader IDs, exact
  pipeline-name tokens. If nonempty, only matched pipelines are sampled.
  `VICTORY_STAGE36_PIPELINE_RATE` (default 8, 1–8192) and
  `VICTORY_STAGE36_PIPELINE_SLOTS` (default 8, 1–16) control sampling. Each
  recording keeps one query heap/readback buffer with distinct pairs per
  sample; the global 64-allocation cap and last-replay lifetime are retained.
  Empty target list keeps the old 1-per-recording sampling behavior.
  `stage36 targeted pipeline census` reports matched, selected, occupied,
  recorded. Per-pipeline times remain interval samples, not isolated GPU
  shader-stage durations or an exhaustive per-frame cost.

## Validation / test plan

This patch was statically reviewed and checked for Git application; Rust
1.98.1 and Windows/D3D12 were unavailable in the preparation environment.
The Rust tests have not run. Treat it as experimental, not a proven win.
Run `cargo test -p victory-shader --lib` and the project's normal Windows
diagnostic build. Run GPU unit tests on Windows where supported. Use the
same save, route, camera, DLSS mode and warm cache for control and enabled
runs. First compare Stage 36 switches off/on with target profiling disabled;
then use targeted profiling as a separate run, not a headline FPS result.
Check images and GPU device health, and use replay with `--wait-all` where
available. If either feature fails correctness, isolate it with its switch.
Do not infer a shader win from an emitted batch alone.

Next: verify the source-domain admission and hits; if still zero, examine
which source storage classes dominate. A larger provenance system across
submissions requires complete CPU read/write observation and alias tracking.
Neither guessed GPU-only ownership nor envelope-only upload skipping is safe.
The large unclassified GPU workload and nonlocal memory pressure still need
attribution. No DXIL bypass, texture upload rewrite, or cross-submission
residency conversion is claimed here.
