# Stage 27: named command path and descriptor/native-copy experiments

Base: Astra review working tree with Stage 26 applied. The Stage 26 capture
reported 110/110 usable timestamped sends; six host presentation intervals
averaged 84.2 ms including 58.5 ms timestamped GPU work. The largest inter-send
gap was 47 ms, including an approximately 40 ms unnamed list call. This is a
small, memory-pressured capture, not a universal bottleneck or GPU ceiling.

## Instrumentation

- State-mediated list calls carry their exact operation name in long spans;
  state mutex waiting is recorded separately. The timing still starts after
  acquiring the host list, so this is not the complete API call latency.
- `bind` phases separate early textures, heap/PSO state, shader tables, memory,
  user data, root views/UAVs and depth twins. Nested spans are not additive.
- The summary groups long calls by operation and stack site and records their
  longest clipped span. Capture boundaries remain those of Stage 26.
- `VICTORY_STAGE27_PIPELINE_CENSUS=1` includes every sampled pipeline instead of
  only the top twelve, and logs selected, list-already-sampled, recorded,
  invalid and completed counts. These counters cross recording and retirement
  intervals; do not divide completed samples by selection counts from one
  interval. The sampling is biased by at most one sample per recorded list;
  per-pipeline durations include execution effects of timestamps. Do not
  extrapolate sample sums directly to full GPU time.

## Independently switchable experiments

- `VICTORY_STAGE27_DESCRIPTOR_SCRATCH=1` reuses per-thread POD scratch for raw
  descriptor scans only. Results, heap records, comparison semantics and
  publication order remain unchanged. Capacities above 128 KiB bytes, 16K
  indices and 4K bit words are discarded; at most 224 KiB of scratch capacity
  retained per participating thread (not an overall process-memory limit).
  Nested scans obtain fresh scratch and no TLS borrow crosses a callback.
- `VICTORY_STAGE27_VIEW_GRAIN=128` reduces the view sweep partition from
  256 to 128 entries. Default 256, allowed range 64-256. No change to order
  when the result is published. This may improve load balance or increase
  overhead; test independently.
- `VICTORY_STAGE27_RECORD_CHUNK=1` groups large descriptor-record pool jobs
  in at most two per claim, preserving the existing fine tail scheduling.
  No change to which tasks are processed. Default off.
- `VICTORY_STAGE27_COPY_COALESCE=1` fuses only adjacent native buffer copies
  with identical resource and contiguous offsets at both ends, within one
  direction of a single dependency level. No change to resource transitions,
  UAV barriers, gather dispatches, or the source/destination bytes. The
  scratch resource itself is excluded. Checked arithmetic rejects overflow.
  The interval log reports original/emitted copy counts and joined bytes.

The descriptor scan now also uses single-assignment per-job output slots
and aggregates the table counter once per job, independent of switches.

## Test

First run: use the complete Stage 27 configuration, retaining Stage 26 under
chunking, enabling descriptor scratch and native copy coalescing, leaving
view grain and record chunk unchanged. This is a combined experiment, not
an isolated A/B. Use six host intervals at 120 seconds; no hotkey needed.
For controlled follow-up use the same binary, route, memory headroom and
switch one experiment at a time. Compare emitted copy counts, descriptor
work, named long calls, GPU timestamp coverage, and frame-time distributions.
No change to shader semantics, profile or Streamline. Parallel preparation
across submissions and broader GPU pipeline redesign are not implemented.

Windows build and D3D12 runtime testing are required; source-only patch
verification and a separate randomized model are not compiler validation.
