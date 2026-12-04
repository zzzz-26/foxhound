# Stage 28: validated resource-owner lookup and mapping plans

Baseline: Stage 27 (Astra snapshot + stages 26 and 27), diagnostic run
203954. The six captured intervals were 333.7 ms with 101/101 stamped
submissions. The largest draw and dispatch spans were dominated by early
textures and root views respectively. A frame's inferred chain attributed
44.78 ms to XMemMapPhysicalPages. These are elapsed/attributed costs, not
proof of CPU execution or a matched-scene performance gain. Copy coalescing
eliminated only 435 of 4,019,955 observed native copy commands.

## Switches (default off except the legacy 5 us trace cutoff)

- `VICTORY_STAGE28_ROOT_OWNER_CACHE=1`: cache exact successful unsized
  ordinary canonical loose-window owner lookups after a registered-buffer
  miss. Existing registered FOUND cache retains precedence. 1,024 weak
  entries per thread, exact address and both registry/window generations.
  A generation recheck after upgrading the weak reference prevents handing
  out a removed owner. In-place/mapped owners and failures are not cached;
  mutation paths invalidate before modifying owners, idle sweeps invalidate
  before removing candidates and repeat the idle/reference proof. No
  refreshes, descriptor publication, writes, or barriers are skipped. Also
  reuse immutable GPU addresses (subtracting placed-buffer bias) and UAV
  flags on each Shadow. Diagnostic extent lookup now uses a read lock even
  with the switch off. Cache counters flush every 256 attempts per thread;
  interval counts are approximate and the final partial batch is omitted.
- `VICTORY_STAGE28_MAP_PLAN=1`: snapshot physical page run identities under
  the page-table read lock before waiting for the global remapping gate.
  Verify generation again under the page-table read lock at the original
  resolution point, after unmap, rebuilding if a writer intervened. One
  section Arc per run. Preserve exact order, partial success and first
  unknown-page semantics. One-page input/lookup and single-overlap unmap
  avoid temporary heap allocation. No change to page protections, placement,
  mapping notification order, native map/unmap calls or lazy policy. This
  reduces lock-held planning, not native mapping latency. Power-of-two
  cumulative census: one_page / prepared (valid) / rebuilt. Mapping spans
  distinguish plan, remapping gate, physical-book lock, removal, lookup,
  placement. Existing page table writer increments the generation even
  without the experiment so it cannot be missed by validation.
- `VICTORY_STAGE28_BAKE_SCRATCH=1`: bounded thread-local storage for bake
  source scan bytes, words, dedup set; no title data or descriptor readiness
  retained across scans. No synchronous upload/fence wait skipped. The
  within-call scratch and shared candidate routine are used even when off;
  the switch controls retention across calls. Capacities limited to 64 KiB
  bytes, 64K u32 words, 64K hash entries per participating thread. Bake
  spans split aside wait, upload-list lock/acquisition, pending source
  flush, heap pass, source prep, synchronous GPU completion and publication.
- `VICTORY_STAGE28_BIND_TRACE_US=50`: omit short bind/root spans from the
  timeline only. Default 5 us; valid range 5..1000. Keep wait/wake, pool,
  GPU, Present and mapping events with prior cutoffs. The report states
  the cutoff; omitted time is not evidence of CPU work.

First configuration disables Stage 27 copy coalescing, retains Stage 27
scratch reuse and pipeline census, enables all three Stage 28 experiments,
uses 50 us binding threshold and six host intervals at 120 seconds. This is
an exploratory combined run, not an isolated causal benchmark. Compare
matching scenes with the same build and trace settings, then isolate
switches if it changes throughput. Keep frame recording suppressed.

Tests: `cargo test --release --locked --offline -p victory-gpu --features diagnostics stage28 -- --nocapture`
and `cargo test --release --locked --offline -p victory-hle --features diagnostics stage28 -- --nocapture`.
Build `cargo check --locked --offline -p victory --features diagnostics`
then diagnostics binary. On Windows review mapping and cache behavior,
texture correctness, memory headroom, and new root admission fence spans.

Not implemented: skipping texture uploads, generation-based GPU/CPU data
coherence, speculative concurrent submission execution, page protection
coalescing, shader rewrites. Existing mapped views may change protection or
ownership and the title may read directly; the previous trace does not
justify removing those operations. Keep their fallback paths intact.
