# Upstream 0.8.3 integration

This revision expands the selective merge at `fa27a1e`. The upstream code base
is `7dbcdcb`. The fork's optimization stack is the difference from `94c3c5f`
to `0a6927f`. When both sides edited a subsystem, this revision starts with
the fork's behavior and reconciles the upstream interfaces around it.

| Area | Decision and evidence |
| --- | --- |
| Write declarations and refresh | Keep sorted exact write ranges, stale-page lookups, dense watch tracking, recent refresh caching, and refresh version and coverage paths. Keep upstream's tiled allocation and lock-free refresh check alongside them. |
| Root bindings and descriptors | Keep root binding batching, the fork's immutable shape cache and scan clipping switches, and dynamic slot retirement. Adapt retirement to upstream's slot bitset. When both shape caches are selected, the fork's lookup takes precedence. |
| Memory and copy work | Keep indexed pools, admission limits, sized uploads, gather and forwarding paths, native arena quarantine, and incremental submission joins. Combine deferred copy handling with upstream's batch joins and flushes before dependent work. |
| Shader work and profiling | Keep the fork's lowering passes, dirty-write experiments, GPU phase timing, and per-pipeline timing. The address audit bitmap and descriptor audit metadata have slots separate from upstream's ray-tracing census and root data. Previously cached shader translations are keyed separately. |
| Persistent pipelines and indirect work | Keep `warm --store`, the upstream warm worker limits and cache handling, and the fork's indirect batch split counters. |

The earlier [optimization report](foxhound-optimizations.md) is historical.
The local source comparison found every configuration switch added by the fork.
Compilation does not establish gameplay behavior or performance for each path.
The dirty descriptor experiments remain opt-in. The previous audit reported
593,879 mismatches and zero certified skips.

Package with `./scripts/build-launcher.ps1 -Package` and open
`target/foxhound-windows-x64/Foxhound.exe`. For a gameplay comparison,
keep settings and route fixed. Enable `VICTORY_INDIRECT_BATCH_STATS=1` for
split counts or compare `VICTORY_THIN_BIND_BATCH=0` and `1` to isolate
root binding batching.
