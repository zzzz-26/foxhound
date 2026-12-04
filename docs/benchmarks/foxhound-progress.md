# Foxhound continuation checkpoint

## December 2, 2026: permanent fork location

The active development base is `D:\Games\foxhound-fork`. The complete checkout,
including its Git history, was moved from
`D:\Games\foxhound\target\publish-foxhound-fork`; that temporary directory was
removed after the move. The original `D:\Games\foxhound` repository remains intact.

Baseline: `0a6927fae3e24d4bd502749fab24788c7b5c3499`, branch `foxhound-fork`.
There were no staged or unstaged tracked changes at migration. The local
`victory.toml` was copied into the new base. The recovered handoff is at
`docs/FOXHOUND_AGENT_HANDOFF_STAGE19.md`.

Stage 20A persistent warm-library support and Stage 20B indirect split counters
are already present in commits `b966e4e` and `4ff8ff5`. Do not reapply them.
No additional optimization code was changed during migration.

The release executable was rebuilt successfully from the new base with
`cargo build --release -p victory --locked --offline` and is at
`target/release/victory.exe`. Compilation reported existing unused pool methods.
The GPU test suite was started but stopped at the user's request; there is no
completed suite result for this continuation. A populated two-pass warm-cache
benchmark was not run: copying into sandbox temporary storage failed, and
outside-sandbox execution was declined. The original cache was not modified.

## Current user instruction

Do not run tests or benchmarks. Make changes and let the user test in game.
Use the new fork folder for all subsequent development and builds.

## Next evidence needed

The next gameplay log should establish native library loaded/created/refused
and sampler-bypass counts, plus indirect reuse and split causes with
`VICTORY_INDIRECT_BATCH_STATS=1`. Existing Stage 20 changes remain experimental;
there is no new measured gameplay improvement from this continuation. Use those
counters to select the next optimization without weakening write hazards or
changing rendering quality.

## Stage 20 draft for the merged upstream build

The comparison uses the two attached December 2 logs. The corrected Stage 19
run is `foxhound-20261202-184628.log`. The earlier reference is
`foxhound-20261202-170013(1).log`. Recounting windows above 2 FPS with at least
4,000 draws per frame gives the following medians.

| Metric | Earlier run | Stage 19 |
| --- | ---: | ---: |
| Selected windows | 57 | 52 |
| FPS | 16.30 | 17.25 |
| Frame time | 61.4 ms | 58.0 ms |
| Draws per frame | 7,702 | 7,728 |
| CPU preparation per frame | 23.1 ms | 21.9 ms |
| Copy preparation per frame | 8.5 ms | 7.75 ms |
| Runtime library loads at shutdown | 1,836 | 1,839 |
| Native pipeline creations at shutdown | 1,898 | 1,895 |

These were gameplay sessions on the earlier code. Their scenes and pipeline
mix varied. Stage 19 grouped 153.6 million root setters into 43.0 million
batches across the full log. Neither log includes Stage 20's indirect split
counters or the result of `warm --store`, and the Stage 19 log has no sampler
bypass counter.

The new baseline is fork `main` at `fa27a1e`, built from upstream 0.8.3.
See the integration notes in the reviewed checkout for what was ported.

- **20A, persistent pipeline cache.** First establish pipeline creations and
  time to playable on the packaged build. The Stage 19 log already loaded a
  179 MB native library. With a copied populated cache, compare consecutive
  `warm --store --used --jobs 8` runs from the same packaged executable. Record
  loaded, created, refused, sampler bypass, unavailable, bytes saved, and wall
  time. If creations remain high, use the separate counters to choose between
  cache-key investigation and sampler compatibility work.
- **20B, indirect batching.** Capture a matched gameplay route with
  `VICTORY_INDIRECT_BATCH_STATS=1` and the same batching mode. Use reuse, passes,
  writes, copy/sync boundaries, source misses, and capacity to identify which
  splits matter. Defer changes to the hazard rules until the split counts
  identify a bottleneck. Keep rendering and draw counts comparable.
- **Root bindings.** Hold gameplay settings fixed and compare
  `VICTORY_THIN_BIND_BATCH=0` and `1` in separate runs. Report the grouped calls
  and median frame time for the same route, with pipeline measurement handled
  separately.

Build the launcher from the checkout with
`.\scripts\build-launcher.ps1 -Package` and open
`target\foxhound-windows-x64\Foxhound.exe` for gameplay. The user handles
gameplay testing. The older sample's 5.8% FPS difference is observational and
does not establish a gain on the merged build.
