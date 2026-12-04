# Foxhound frame cost investigation

## December 4, 2026 — starting evidence

Work in the fork's main checkout. HEAD at the start is 8477675. Stages
24–28 and earlier local reports exist in the working tree. The packaged
diagnostic runtime matched the executable hash in the 05:58:19 log.
Keep the raw traces, configuration paths, and title profile local.

The local Stage 28 text trace has six successful host Present intervals.
Their wall times sum to 256.612 ms. The union of stamped main submissions
sums to 237.841 ms. At fixed workload, eliminating all time outside those
stamps would yield 25.23 presents/s. Reaching 30 requires recovering at
least 6.31 ms per interval inside those stamps, even if every gap vanished.
The trace cannot tell us whether a warp was busy throughout an interval.
The longer session's 52 heavy-draw reporting windows cover a different
population. The supplied medians are 62.1 ms wall, 36.6 ms preparation,
18.05 ms copy preparation and 108.9 MB copied per frame.

### First code findings

- In `Host::card_record`, a separate direct-queue list uploads dirty
  ranges and rehashes them before the main timestamp brackets in
  `Host::send_published` or `Host::submit`. The compare list is appended
  inside the main brackets. Relay fetches can use a separate copy queue.
  Treat unstamped gaps as unknown device time.
- `host/prof.rs` already contains an opt-in command-kind timestamp
  profiler that preserves batching. Its old aggregate is harvested on
  list reset. Existing timeline and sparse pipeline totals do not produce
  a category breakdown clipped to the same Present window. Audit actual
  marker call sites and fence ownership before trusting category names.
- No experimental rendering or memory policy change has been made at this
  checkpoint. Next action is to close the attribution gap and validate
  known work on a synthetic workload before recommending a redesign.

### Experiment selection

The first prototype will timestamp every eligible coherence plan recorded
during one timeline window. Four intervals already have safe D3D12 query
locations and a retirement fence. Their raw ticks can be placed on the
same clock as the main submissions and host Presents. Preserve an unknown
bucket and count plans or samples that were unavailable or still pending.
This directly tests whether eliminating the measured coherence passes could
reclaim the required 6.31 ms inside the main brackets. Existing pipeline
samples can add positive evidence about individual native commands, but
their selection and list occupancy do not support a whole-frame extrapolation.

### Where a frame waits

1. A title thread records native draws and dispatches. Binding may enter
   `Draw::early_textures` in `draw.rs`. The bake takes the aside gate, can
   wait for uploads already in flight, locks the shared bake list, calls
   `flush_for_bake`, walks texture descriptors and resolves exact sources.
   A nonempty upload list goes through `execute_sync_internal` before
   descriptors are published and the consuming draw can be recorded.
   `bake_record_range` only decodes the candidate index range.
2. Submission orders title lists and their deferred operations, discovers
   shadow reads and writes, and prepares ranges and staging data.
   `Host::card_record` records upload/setup and rehash on a separate list.
   On this path the direct queue receives that list before the opening
   main stamp. `Host::send_published` submits preludes and title lists and
   can append the compare/result list before the closing stamp and fence.
3. The relay observes the completed fence, identifies changed ranges,
   may fetch bytes on the copy queue, then merges/publishes into guest
   memory before waking waiters. The next CPU read, remap, or resource use
   may need those results. A CPU producer delayed here can leave the direct
   queue without its next list. The relay can also overlap a full queue.
4. Successful host Presents define the denominator. Summing thread time,
   adding upload time to copy-preparation time, or charging the whole
   interval between sync and compare to shaders double-counts work.
   The six-frame trace implies 23.38 actual presents/s. At the observed
   3.13 ms outside the main stamps, reaching 30 would require recovering
   9.44 ms inside per interval if those gaps persist.

### Designs and conditions for choosing them

| Design | Work changed and potential saving | Correctness, memory and reason to reject |
| --- | --- | --- |
| Forward GPU-owned buffer versions | For an explicit GPU copy or fill, let a later GPU reader bind the producing physical range and its fence. Skip the round trip through guest memory and re-upload for a proven GPU-only chain. The measured compare and publish intervals, and only their causal downstream waits, are candidates for removal. | Key by backing identity, offset, mapping generation and byte validity. Preserve RAW/WAR/WAW order, CPU stores during a flight, alias/remap and stale descriptors. Write watch reports writes and cannot certify the absence of CPU reads. Use shadow mode against the current byte merge before skipping any work. At 64 KiB per tracked extent, a hypothetical 32-byte record costs 0.5 MiB per GiB tracked before indices. Snapshots or 4 KiB records cost more. Reject opaque readers and heavily interleaved subpage writes. |
| Dependency-specific texture preparation | Extract source descriptors and producing fences, put conversion/upload on the existing ahead workers, and wait only at the first draw that consumes that version. This could remove an unrelated producer's delay from a critical bake. In the 53.42 ms example, 34.74 ms is nested pending-source flush and 8.60 ms is synchronous completion. The whole span sits outside the six measured intervals. | Revalidate heap generation, exact source and layout before binding. Preserve the synchronous route for an unknown descriptor, late CPU write or unresolved producer. Retaining an old texture while producing a replacement costs its full footprint. Free physical memory reached 410 MiB. Reject speculative retention that raises residency faults or repeats conversion. |
| Retain a proven identical native mapping | At `XMemMapPhysicalPages`, avoid unmap/place of an existing host view only when section identity, offset, complete native view extent and protection already match. Sampling reported 14.54 and 10.90 ms of map placement on two inferred chains. The count of single-page requests supplies no hit rate. | A one-page request can split a larger view. Preserve logical remap notifications, dirty invalidation, aliases, lazy placement and failure semantics. First count identical versus different mappings under the existing gate and weight by time. Existing physical view metadata may suffice. A disjoint backing or required protection change defeats the shortcut. |
| Translate state per producer/consumer edge | Emit transitions and synchronization for actual subresource hazards and permit independent work to overlap. Target this only if substantial time remains inside main lists after coherence accounting and a capture shows barrier stalls or repeated layout conversions. | A native timestamp around a draw includes queue effects and shader translation. UAV ordering, alias barriers, indirect arguments and cross-queue ownership constrain removal. Track per-resource/subresource state, split at opaque helpers, and replay the old barrier sequence as fallback. A memory-bound title shader with few barriers falsifies this approach. |

An additional placement option is a GPU-upload heap for host-produced,
GPU-read streaming buffers on a supported discrete adapter. It can remove
a dedicated staging copy for that subset. CPU reads from write-combined
memory and guest aliases still need handling. Putting all guest pages in
VRAM would compete with textures and cannot fix an unrelated shader pass.
[D3D12 GPU upload heaps](https://microsoft.github.io/DirectX-Specs/d3d/D3D12GPUUploadHeaps.html)

Xenia's shared-memory implementation uses page validity, watches and
invalidation. Foxhound must also account for native guest CPU access and
concurrent partial writes in `host/torn.rs`. Explicitly observable ranges
are the defensible initial scope for forwarding. [Xenia shared memory](https://github.com/xenia-project/xenia/blob/master/src/xenia/gpu/shared_memory.h)
[Windows GetWriteWatch](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-getwritewatch)

D3D12 queue timestamps measure progress up to a command boundary. A
hardware profiling capture can distinguish pipeline stalls, bandwidth and
shader work inside a long interval, and PIX timing captures show queue
overlap. The enhanced-barrier model distinguishes synchronization, access
and layout. Those distinctions matter before removing a transition.
[D3D12 timing](https://learn.microsoft.com/en-us/windows/win32/direct3d12/timing)
[PIX GPU captures](https://devblogs.microsoft.com/pix/gpu-captures/)
[PIX timing captures](https://devblogs.microsoft.com/pix/timing-captures-new/)
[Enhanced barriers](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html)
