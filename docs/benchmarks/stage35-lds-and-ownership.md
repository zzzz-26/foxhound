# Stage 35 — split LDS read runs and ownership census

Experimental, default off. Derived from the Stage 34 development baseline. No new title-specific code or profile rules.

## Shader side

`VICTORY_STAGE35_LDS_READ_COALESCE=1` removes an existing group meeting before a subsequent plain LDS read only in an unguarded contiguous run of reads in one IR block, ending in an existing ordered plain LDS write or a full explicit group barrier. The first meeting and the closing rendezvous remain. This first implementation is deliberately narrower than a general LDS memory-dependence pass: NVIDIA, 32-lane host, 64-thread split-wave compute group, bounded LDS, all threads proven to reach the block, no pair/half rendezvous and no recognized reduction section in that block. It excludes reordered, unordered, loop-fence, guarded, GDS, atomic and permute operations. No new barriers, no wave-width selection changes, no changed approximate-lowering policy. An unsuccessful previous read or a change of emitted block prevents joining it.

`VICTORY_STAGE35_SHADER_AUDIT=1` logs the successful compute lowering at shader translation (cache misses), with the existing BLAKE3 short pipeline hash, guest wave width, selected host wave hint (0=unspecified), group size, and form (0=no split LDS; 1=group path; 2=pair; 3=half), emitted ordinary group-path LDS meets, candidate and removed meets. Counts are static emission sites, not executed barriers or GPU time. Retry failures are not reported as successful translations. The existing source hash and auto-discovered switch list separate shader cache keys; NVIDIA host identity is explicitly keyed too. Both configurations may need a shader warm-up before comparing gameplay.

## Buffer side

`VICTORY_STAGE35_OWNERSHIP_AUDIT=1` observes nonzero-byte relay landing reports, then the dirty ranges taken for a later scheduled card upload. A bounded table (64 x 256 slots) tags a guest 64 KiB page with a unique shadow identity and producer fence. Same-owner range intersections within 512 subsequent send numbers are candidate publication-envelope overlaps, counted once per retained record. No data is read by the census. Collisions, replacement, contention and truncation (128 pages per upload range) are reported. The overlap is not a count of exact identical bytes, nor proof that CPU reads were absent, nor evidence that uploads executed. There is no attempt to infer alias identity across distinct shadows. No mapping/visibility policy, fences, ownership, or dirty ranges change. The audit uses try-locks and can lose observations; counters are approximate cumulative observations, not a complete trace.

Also logs exclusive native-version admission rejection reasons after the original exact-snapshot hit check: unknown writes, ineligible source, invalid range. An admitted candidate still may not have a reusable version. No relaxation of Stage 34.

## Validation

Run `cargo test --release --locked --offline -p victory-shader --features diagnostics stage35 -- --nocapture` and `cargo test --release --locked --offline -p victory-gpu --features diagnostics stage35 -- --nocapture`. Compare the two cache-warmed configurations with the same scene. Use synchronized replay and output comparison before adopting the shader transformation. A lower static barrier count alone is not a speed or correctness result.
