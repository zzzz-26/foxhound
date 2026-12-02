# Stage 7: reduce physical memory pressure and GPU transfer commands

Incremental against the Stage 6 memory-traffic patch. All four experiments
are disabled by default. Keep Stage 6 settings and the same save, camera,
render resolution, target rate, warmup and duration for comparisons.

| Switch | Experiment | Evidence to collect |
| --- | --- | --- |
| VICTORY_POOL_DRAIN=1 | Bounded texture heap drainage; cold reconstructible textures only, no live relocation; do not count draining or resting ranges as available texture room | stage7 texture drain; cold retirements; heap count, local budget, texture uploads, visual correctness |
| VICTORY_SEND_SIZED=1 | 64 KiB minimum instead of 8 MiB for immutable submission send storage, with size classes and reuse | stage7 submission send storage; live/peak MiB, made/hits, commit |
| VICTORY_CARD_STEPS_GATHER=1 | One gather dispatch per eligible source buffer instead of individual copies, limited to independent aligned reads from DEFAULT buffers; original fallback | stage7 card steps gather; attempts, gathered, original copies, dispatches, bytes; visual correctness |
| VICTORY_CARD_LOCAL_RESULTS=1 | Compare result writes to a 1 MiB local UAV, followed by a contiguous transfer to the original mapped result area at the same offsets | stage7 local compare readback; GPU queue idle and FPS |

The local-results experiment changes the destination of result writes, not the
hash algorithm or number of 64 KiB input pieces read. Texture drainage releases
only completely free/rested blocks; candidate selection is bounded and cancels
rather than force a new allocation if a marked block is the only suitable one.
Cold texture retirement may lead to extra uploads, so check stutters as well
as memory. Cumulative released bytes are pool references released, not a
measurement of physical residency. Do not add overlapping memory categories.

## Windows checks

```powershell
cargo test --locked -p victory-gpu --lib pool::tests
cargo test --locked -p victory-gpu --lib card_steps
cargo test --locked -p victory-gpu --lib stage7
cargo check --locked -p victory-gpu --features diagnostics
cargo build --release --locked -p victory
```

The gather correctness test requires a working D3D12 host; it returns early if
one cannot be created. Run it on the actual GPU, with diagnostic features and
the D3D12 debug layer if available. Inspect the output; a skipped host path is
not hardware validation. Tests are not throughput benchmarks.

Start with all four switches off, then test each alone, then combine winners.
Record individual present intervals and repeat each run at least three times.
Retain the original settings in particular for PLACED_READS and CARD_STEPS_JOIN.
The local result path must preserve CPU result slots and flight ordering;
check geometry, skinning, textures, flicker and device removal with all tests.

Dirty-page instrumentation, removal of large CPU mirrors, GPU virtual-address
remapping and cross-submission comparison elimination are not implemented here.
These require complete write coverage and coherence/fence validation.
