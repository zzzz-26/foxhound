# Stage 32: adaptive soft-view admission

## Evidence and scope

The two Stage 31 runs use the same executable and both enable the fair mapping
and stale-readback switches. The broad soft-view run changes `VICTORY_SOFT_VIEWS`
from `copies` to `1`. Its report has a 150.087 ms host Present interval with
55.061 ms of main stamped GPU coverage. Its largest stamped submission gap is
90.903 ms. The raw trace has a 59.362 ms `copies in the card's memory: taken`
span, but its nested parallel packing span is just 1.723 ms. Neither the gap
nor the timestamped span identifies allocation, lock contention, preemption or
materialization as the cause of all the remaining time. No scene markers exist.

The runtime's `Touch::Asked` includes explicit requests before kernel accesses,
including writes into title memory. It is not a hardware GPU page-fault count.
Pool and copied aliases are mixed in the old materialization totals. A policy
that treats all materializations as reads or as pool mappings is unjustified.

## Implementation

- `VICTORY_STAGE32_SOFT_AUDIT=1`: collect per-origin bounded lifecycle history,
  but never change placement unless an adaptive switch is also enabled.
- `VICTORY_STAGE32_ADAPTIVE_POOL=1`: choose native mapping for proven hot pool
  virtual addresses when the exact-size hole is known.
- `VICTORY_STAGE32_ADAPTIVE_COPIES=1`: same rule, independently, for copied
  aliases. The policy only affects views that the existing mode would map lazily.
- Existing lazy and native paths retain all their page/section resolution,
  protection, guard, mapping-generation and resource-visibility behavior.
- Only aligned 64 KiB views enter the policy. Split fragments, multi-page runs,
  and nonsoft placements stay on the original path. Prediction uses the exact
  virtual address and origin, not an assumption about physical identity. Each
  mapping call still resolves the current backing section and slice.
- One bounded 65,536-entry direct-mapped history, allocated only when audit or
  adaptive admission is on, is owned by the existing physical book. No extra
  policy lock, no per-observation allocation, no logging from the fault handler.
- Two successfully materialized sampled lifetimes earn two eager placements,
  followed by a fresh lazy sample. A cold release, failed mapping, or native
  fallback resets the score. A collision loses history rather than conferring
  an eager credit on a different address or origin. Incomplete observations
  are discarded. Native placements do not train the policy.
- An eager native mapping failure follows the existing native error path; it
  is counted and never reported as a successful soft mapping. Disable the
  experimental switch if it causes failures.
- The initial materialization probe now checks the last potentially overlapping
  nonoverlapping view instead of constructing and discarding a Vec. The actual
  enumeration is still done under the physical lock.
- Timeline spans separate explicit materialization lookup, physical-book wait,
  and requested-view materialization. Additional spans split immutable upload
  planning, allocation/lookup and filling. They do not alter upload policy.

This does not implement asynchronous prefetch, range exclusion, or reuse of
native views across remaps. No predictive policy may skip current mapping
identity resolution or assume a deferred view is unneeded. Demand-side prefetch
needs a proven earlier dependency boundary; direct writes through a section
window need separate guard and visibility validation.

## Validation and benchmark

Run `cargo check --locked --offline -p victory --features diagnostics`, then
`cargo test --release --locked --offline -p victory-hle --features diagnostics stage32 -- --nocapture`.
Also run `lazy_views_are_mapped_when_touched` and
`physical_pages_map_alias_and_unmap` with experimental environment flags unset.
The policy tests cover repeated demand, bounded eager credit, resampling,
untouched release, collisions, origin mismatch, native fallback, failures and
audit-only behavior. Windows compilation and runtime are not validated here.

Use broad soft views (`VICTORY_SOFT_VIEWS=1`) and identical Stage 31 switches
for the audit-only, adaptive-pool and adaptive-copies tests. Keep Stage 30
scope-only. Repeat the same route including the underwater transition, ideally
with warm caches and the same capture point. Use unique output paths. Compare
per-origin sampled demand/untouched fractions, eager placements, native mapping
counts, frame-time tails and pre-send gaps. Note that history evictions and
live lifetimes prevent the sampled counts from being a full population census.
The `not_exact_hole` count means the policy was enabled for that origin but
exact-hole bookkeeping was absent; it is not a count of lost eager predictions.
Power-of-two reports are cumulative snapshots, not final counts. Log fields:
`stage32 adaptive soft views (cumulative; sampled lifetimes)`.
