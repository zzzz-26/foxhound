# Stage 34: immutable GPU buffer versions (prototype)

This is the first implementation of version provenance, not cross-flight
GPU ownership or deferred guest publication. Both switches default off.

* `VICTORY_STAGE34_BUFFER_VERSIONS=1`: after the existing card-steps planner
  admits a set of copies/fills, track exact destinations and the immutable
  prelude scratch slices that produced them. A later copy or private CBV
  can use a slice of that snapshot instead of rereading the destination.
  All destination writes, refreshes, original dependency levels and landing
  declarations remain. Unused scratch-read places are removed; levels with
  only writes use the already readable scratch state.
* `VICTORY_STAGE34_NATIVE_VERSIONS=1`: reuse immutable snapshots in a native
  list's append-only constant arena. The existing placed-owner proof is
  required first; a later aligned and fully contained read can reuse a
  prior slice. Resource/guest overlap and unknown writes invalidate proofs.
  The list's recording/reset/arena lifetime remains the ownership boundary.

The bounded ledger names both the unique shadow ID and the actual host
resource. A conflicting write invalidates the whole proof; it does not
infer a surviving partial version. Slot bounds include the rounded CBV
extent. Mapped, placed-in-guest-memory and write-combined sources are not
eligible for the new reuse. The prelude optimization does not run with
alternative placed-fill redirects. The old paths remain the fallback.

Stage 33's log contains 299 card-step report intervals, only three with
nonzero explicit prelude copy counts (maximum 0.50 copies/frame). It also
reports 26,525 native constant copies and 13,282 existing exact snapshot
reuses (interval sums). The native-list extension therefore has more
opportunity in that workload; neither implementation implies a large FPS
improvement. Measure `stage34 buffer versions` and `stage34 native buffer
versions` counters. These count admission/recording decisions, not repeated
GPU executions, nor exact physical bytes saved after span merging.

No guest publication, shader-write detection, write watch, mapping, fence,
resource-retirement or cross-flight ownership semantics are changed.
Cross-flight ownership requires an authoritative version keyed by resource
and mapping lifetime, observation of CPU writes and reads (write watch
alone cannot prove the latter), and explicit consumer/retirement ordering.
Do not defer guest visibility based on this local ledger.

Validation: source reconstruction and patch application checks; pure
ledger tests and randomized byte-oracle model. Rust compilation and D3D12
runtime/rendering validation are required on the target machine.
