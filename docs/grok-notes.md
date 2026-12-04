# GPU, memory, and shader review

Date: 2026-12-04. Scope: `victory-gpu`, `victory-hle` (`xmem`), `victory-shader`, `victory-formats`.
This is a source review. It does not add measurements. Where a number appears, it is taken from `docs/findings.md`, `docs/status.md`, or `docs/benchmarks/stage*.md`, and those notes stay the evidence.

The folder `D:\Games\2026.10-GDKX-10.0.26100.9661` is the October 2026 GDKX installer (cab/msi payloads), not an extracted include tree. No proprietary header was unpacked or quoted. The comparison below uses the public Series memory model and the contracts this tree already implements: `XMem*` physical pages, D3D12X command lists with a CPU put pointer, and DXBC containers that carry DXIL plus zlib-compressed GFX10.

## What the existing notes already settled

Do not re-open these as new ideas. They are measured, and several "faster CPU" changes made frames slower because the card was already full.

- The submitting thread and the card take turns being the wall. On the 12 GB RTX card, heavy scenes are about 32–37 ms of preparation and the card at its budget (`docs/status.md`, `docs/findings.md`). Reaching 30 fps needs exposed time off the present chain, not a lower CPU total (`docs/benchmarks/frame-throughput-research.md`, `docs/benchmarks/stage29-research-handoff.md`).
- Coherence is the tax: notice CPU writes, notice shader writes, move bytes, wait until the move is safe. Narrower ranges, wider compares, and later copies are the wins that stuck.
- `VICTORY_PORT_CONSTANTS`, `VICTORY_WC_BAR`, `VICTORY_COPY_BESIDE`, mapping on 16 threads, and most shader micro-opts were measured and not worth it (`docs/findings.md`).
- Stages 30–32 are opt-in and unproven in a matched gameplay pair: bake scope, fair mapping, stale-readback rejection, adaptive soft views. Leave them off until a paired trace says otherwise.
- Ray-tracing size readback is a correctness bug, not a tuning knob (`docs/fork-ray-tracing.md`).

## The mismatch with the console

On Series X the CPU and GPU share 16 GB of GDDR6 (10 GB at the high bandwidth tier, 6 GB at the lower one). A store the title makes is the byte a shader reads, subject to cache policy and a barrier. Descriptor heaps live in that same memory. The GPU runs the GFX10 image in the shader container.

This layer keeps the title's x64 code and replaces that sharing:

1. Guest pages are host virtual memory (`crates/victory-hle/src/modules/xmem.rs`).
2. Anything the GPU must read is a second D3D12 resource (`crates/victory-gpu/src/shadow.rs`, `texture.rs`, `memory.rs`).
3. GFX10 is lifted to DXIL and the host driver compiles that (`crates/victory-shader`).
4. D3D12X packet writes are turned into API calls (`crates/victory-gpu/src/list.rs`).

Every large cost in the stage notes is one of those four. Optimizations that copy less, or that copy only when a consumer is real, are the ones that can move a frame. Optimizations that make the copy itself cheaper are already near the floor the notes describe.

`xmem.rs` says memory types and bandwidth classes change nothing. That matches a PC, and it is also why a Series title's placement hints (write-combine versus cached, high-bandwidth versus standard) never reach the GPU. Write-combine and uncached protection are dropped (`HOST_PROTECTION`). Streaming stores the title meant to bypass the CPU cache go through cached RAM and then a second copy.

## GPU

### Command recording is the slow path, and that is no longer the wall

`list.rs` keeps the put pointer and every limit at zero, so the title's inline packet writer always calls out. On the console that put pointer is the fast path: the CPU stores packets until it hits a limit, then calls the method. Findings record 36,000 list calls a frame, 67,000 in a chase, with the eight thin workers about 90% idle. Decoding packets is not what the submitting thread is waiting on. Do not spend the next change on a packet encoder.

What the submitting thread still does, per `host.rs` and stage 29:

- `Draw::early_textures` can take the aside gate, wait for uploads, lock the bake list, and `execute_sync_internal` before the draw is recorded. One early span was 72.9 ms, mostly a flush of unrelated pending sources (`docs/benchmarks/stage30-bake-dependencies.md`).
- `Host::card_record` uploads and rehashes on a direct-queue list that is submitted before the main timestamp. The compare list is inside the main brackets. Unstamped gaps are unknown device time.
- A consumer that must see shader writes waits on the relay. The relay can overlap the queue, and it can also leave the direct queue with nothing to run.

`VICTORY_RELAY` defaults on at stage 2 (`shadow.rs` `relay`). That forces `VICTORY_LATE_WAIT` stage 3 unless a timing run or an explicit stage overrides it (`host.rs` `late_stage`). The comment at the top of `host.rs` ("every submission is waited for") is stale for a normal run. Production already overlaps prepare and GPU. The remaining wait is a real dependency, not the old "wait for every list" shortcut.

### Copies still round-trip through guest memory

`shadow.rs` is the buffer mirror. A host buffer is created at first use. Refresh uploads 64 KiB pages the write watch or the guards name, then dword-compares. Shader writes are declared, snapshotted, hashed on the GPU, and merged back.

Two contracts in that file are still expensive or sharp:

- Bindless buffers "keep what their first use copied." A later CPU store into a buffer that is only reached through `ResourceDescriptorHeap` is not on the per-draw refresh set. If a later path covers those ranges, the module comment is wrong and should be corrected. If it does not, those stores stay invisible until something else names the range. That is the same class of bug as a by-address page that is not resident yet.
- `VICTORY_WC_BAR` puts a write-combined title buffer in a `D3D12_HEAP_TYPE_GPU_UPLOAD` resource so the CPU writes VRAM over the resizable BAR and the copy disappears. It is off. With no minimum size it flickered and broke faces, because a whole-page refresh clobbers shader writes in that page and small results the title reads back (exposure and similar) never come home. `VICTORY_WINDOWS_BAR_MB` is the same idea for windows outside buffers, also off. One captured frame went from 36 ms to 32 ms. Findings already showed `VICTORY_PORT_CONSTANTS` cutting submit time and raising frame time, because the card then read the title over the bus.

GPU-upload heaps are the PC feature closest to unified CPU-write memory. They are a placement choice for buffers the CPU writes and the GPU only reads, with a proven minimum size, and with readback still on a two-sided copy. They are not a place to put every guest page.

### Textures are detiled on the CPU and uploaded whole

`texture.rs`: guest textures stay in the console tiling. A watched page dirties the texture, the CPU detiles into a staging buffer, and the GPU copies that into a host texture. The default detile is the whole texture. `VICTORY_TEXTURE_PARTIAL` (off) detiles only the swizzle blocks of the dirty pages, and the comment says the upload stays whole anyway. Depth and stencil planes are not uploaded. Directly indexed views are not known per draw.

On the console the sampler reads the guest pages in the native swizzle. There is no detile and no `CopyTextureRegion`. The PC standard swizzle is not the Xbox ADDRLIB swizzle, so a zero-copy tiled resource is not available as a general substitute. The open win is smaller:

- Turn partial detile on only after `VICTORY_TEXTURE_PARTIAL_CHECK` is clean on a route, then upload the dirty footprints instead of the whole resource.
- Keep the first upload, hash-only refreshes, linear layouts, and XOR layouts on the whole path, which the partial code already does.

Stage 29's coherence total on one six-present trace was 3.9 ms per present (upload/setup 13.2 ms summed, compare 9.6 ms summed). Texture preparation in the December 3 windows was 0.2 ms median. A detile win shows up in the scene-cut and streaming tails (the 3.3 s cut frame, the first seconds of a new scene), not in the steady 52 ms median.

### Barriers and queues

Uploads transition through `COMMON` → `COPY_DEST` → `COMMON`, and UAV mirrors do the same around copies (`host.rs`). That is correct and chatty. Stage 29 already says to touch it only after a capture shows barrier stalls inside the main list. A memory-bound shader with few barriers would falsify the work. Enhanced barriers would make the sync-versus-layout split visible. They are not the first change.

There is one direct queue by design (`host.rs` header). A second graphics queue was measured and not worth it. The copy queue is used for relay fetches when `VICTORY_RELAY_COPY` is on. Keep title draws on the direct queue.

### Residency

`residency.rs` and `pool.rs` admit speculative texture work against commit headroom, including pagefile growth. The bug journal records `E_OUTOFMEMORY` on 64 MiB pool growth, a 500 ms backoff, and descriptor-slot exhaustion (dynamic slots pinned across a bury lag, dropped draws). Status still lists 8 GB cards as short of memory, and a 12 GB card sitting at the budget with 1–2 GB free inside texture blocks and textures spilling to system memory.

The pool's free space inside a block is not usable by a request larger than the hole. That shows up as "out of memory" while the budget log still has a free number. A placement pass that splits a large committed texture into a reserved resource, or that prefers the existing hole before growing a block, is the residency change that matches the log. Do not lower quality or resolution to manufacture it.

### By-address GPU memory

`memory.rs` is a second memory system for raw 40-bit loads (the software BVH builder and the walks). Pages are 64 KiB. A directory in upload memory maps a guest page to a slot in an arena of at most 64 MiB, capped at 3 GiB of pages (`MOST`). Shaders that miss a page read zero and drop the store. The fault buffer brings the page in on a later frame. One global mutex covers the directory.

That one-frame hole is fatal for the builder: a dropped store is a dropped stage. The host tries to pre-touch root views (256 KiB), UAV views (4 MiB), addresses in root constants, and packed structures (up to 64 MiB each) before the dispatch. Anything a shader computes from data it just loaded is still a fault. `docs/fork-ray-tracing.md` records the follow-on bug: the title reads a compacted size one or two frames before the copy-back lands, allocates from the stale size, and the copy overlaps neighbours. `VICTORY_BVH_SIZES_WAIT` did not fix the value the title observed and cost about 20 ms a frame. The size buffer has to be published to guest memory before the title's read, on the fence the title actually waits for, or the builder stays broken.

`emit/rayquery.rs` is marked unused. `VICTORY_HW_RT` is off. Hardware ray queries are the way off this directory for the profile's shadow walks. They need DXR 1.1, a built acceleration structure, and a translation that preserves the title's miss/occluded result. Turning the software builder on without the size fix will keep the overlap bug.

## Memory

### Guest pages

`XMemAllocatePhysicalPages` / `XMemMapPhysicalPages` / scatter are real and tested (`xmem.rs`). Backing is a file mapping or a committed view. The GPU never maps that view. It maps the shadow.

Costs that are still in the source:

- A one-page remap can split a larger view (`unmap` removes a native view and puts back the parts that stay). Stage 31 measured mapping-gate waits of about 59 ms beside a burst of single-page maps, and a later run where the same wait was 1.9 ms. The lock is one `RwLock` in `watch.rs`. `VICTORY_STAGE31_FAIR_MAPPING` makes admission FIFO. It does not make the critical section shorter. The shorter section is "do not tear down a view whose section, offset, length, and protection already match."
- Soft views (`VICTORY_SOFT_VIEWS`) keep a mapping in the book until a touch materializes it. Stage 32 adapts that for hot 64 KiB exact holes only, with a 65,536-entry direct-mapped history, and only when the switch is on. Split fragments and multi-page runs stay on the old path. That is the right shape. It is not on by default, and it has no gameplay pair yet.
- `XMemVirtualAlloc` of the title's ~6.5 GB heap fails if the address window is already taken. `reserve_title_spare` holds space above 4 GiB (default 8 GB) so the title can get it back. That reservation is address space, and it still counts against the process's virtual size. The 48 GB commit figure in the findings (guest pages plus shadows, windows, uploads, list allocators) is the number to attack. List allocators were about 9 GB, windows 7 GB, uploads 4 GB in one session (`VICTORY_MEMORY_MAP`).

### Write watch versus the console

`GetWriteWatch` is the stand-in for "the GPU reads the byte you stored." It reports 4 KiB pages, resets when asked, and says nothing about reads. A page written once causes a refresh of that page even when four bytes changed. The dword compare and the exact write declarations in `write_ranges.rs` already drop most of the upload. The December 3 window still walked on the order of 4e5 page-equivalents to find ~2,300 written pages and copy ~62 MiB. The walk is the cost, not the PCIe payload.

`write_ranges.rs` keeps exact declaration identities and uses binary search for duplicates. The synthetic benchmark in `docs/benchmarks/memory-bookkeeping.md` is not an FPS result. Leave that structure alone unless a profile shows the declare path back on the submit thread.

Guards (`PAGE_NOACCESS` or similar on physical views that cannot be write-watched) are the other notifier. `VICTORY_STORE_BESIDE` and `VICTORY_GUARD_HOT` already cut that wait. A fault still takes a publication path. Do not take the mapping lock in the fault handler. Stage 32 already warns against logging there.

### What can stay GPU-only

Arenas in `memory.rs` already do this for BVH pages: the CPU copy is not the source of truth, and only declared small buffers come back. The same split is the RAM win for resources the title never loads on the CPU (depth, most color targets, scratch UAVs), if and only if a CPU read is detected and forces a two-sided copy from then on. Write watch cannot prove the absence of a read. A first CPU touch of a GPU-only range has to fault or be an explicit `Map`. Guessing "never read" from a few frames will show up as a black target or a stale exposure value, which is the `VICTORY_WC_BAR` failure.

## Shaders

Translation is `translate` → GFX10 decode → SSA (`ir`) → EXEC structurizing (`structure`) → resource and waterfall tracing (`resource`) → DXIL (`emit/lower.rs`). The DXIL bitcode in the container is parsed to find the native blob. It is not what the GPU runs. That is required for console intrinsics and for the raw address ops. It is also why the host compiler sees a decompiled program: more registers, more branches, and a wave size the host may not have.

### Correctness shortcuts that are still in `lower.rs`

These are marked `shortcut:` in the lowering. They are the shader bugs most likely to look like a rendering glitch rather than a crash.

| Site | Behavior | What breaks |
| --- | --- | --- |
| `LOOP_LIMIT` (`1 << 20`) | A loop ends and the lane is killed | A real long loop is cut. A loop over a null by-address page is also cut, which is why the limit exists (a four-billion-iteration hang TDRs the card). |
| `wave_local` | A divergent `v_readfirstlane` is this wave's first lane | Waterfall misses. Divergent descriptor handles and ballot values go wrong. |
| `lds_meetings` | Two writes in one region are assumed not to alias the same dword | Shared-memory races in a wave64 program split across two wave32 halves. |
| `cross_lane` for mesh | Refused. SM 6.6 mesh has no `WaveSize` | A mesh shader that ballots or reads a lane does not translate. |
| Pixel and vertex wave ops | The driver picks the wave size. A console wave32 mask's low 32 bits are used for every lane on a 64-lane host | Quad swaps and derivative-neighbour reads. Findings already tie this to square holes and dashed shadow edges on AMD, where helper lanes do not take part. |
| `f16` / `MODE` | Denormal compares assume denormals are kept | A title that flushed denormals in the mode register disagrees. |
| NaN guard | Off unless `VICTORY_NAN_GUARD=1`. Strict mode rewrites integer sentinels packed in a float target | Leave it off unless one view is A/B'd. |

`VICTORY_HOST_FLOAT` (max, min, median of three, and "0 times anything is 0") is the float path that paid 8–10 ms on the 12 GB card near the memory limit. Keep it on. Further float-mode work (`VICTORY_RDNA_FLOAT`) was 0.8 ms and not worth a default change.

Wave64 compute on a wave32 NVIDIA GPU is handled by keeping the wave together through loops (`VICTORY_LOOPS_WAVE` and the LDS switches in `docs/status.md`). The underwater path has its own notes in `docs/underwater-wave32.md`. Do not widen waves with `VICTORY_WAVE_WIDE`. The bug journal records loop-widening TDR risk, and a transmission prefilter went black when per-instruction lane guards were dropped at a join (`resource.rs`). Any guard pruning has to keep `lanes.guards` on the live edge.

### Binding model

The emitted shader uses SM 6.6 directly indexed heaps. Root constants at `b0` carry descriptor-heap byte offsets in console units (32 bytes for a CBV/SRV/UAV record, 16 for a sampler). The host heap must stay in title order. That is why descriptor refresh is on the submit thread: the record the shader indexes is the record the CPU just wrote, after a copy into the shader-visible heap.

A waterfall loop that reads `v_readfirstlane` is traced back to the per-lane value and emitted as one non-uniform heap index (`docs/architecture.md`). That is the right lowering. A missed trace becomes the `wave_local` shortcut above and samples lane 0's descriptor for the whole wave.

Vertex fetch is done in the shader (`tbuffer_load_format_*` lowered to raw loads plus a convert), not by an input layout. Format bugs here look like broken skinning or stretched meshes. The d16 integer path is intentionally narrow after a regression: only `buffer_load_format_d16_*` and `buffer_store_format_d16_*` use the typed integer ops (`docs/bug-journal.md`). Widening that to every typed load broke shading.

### Startup

A title profile lists on the order of 88,000 pipelines. The driver compiles them on first sight, or in the warm-up window (about 16 minutes on the measured PC). Translation itself is cached. The cache key includes the switches that change the DXIL (`docs/status.md`). Changing a default shader switch invalidates that cache for every pipeline. Do that only with a measured GPU win.

A DXIL-rewrite fast path (keep the container's DXIL, replace console intrinsics, fall back to the GFX10 lift) would cut warm-up and give the host compiler a program DXC already scheduled. It is only safe for a container whose native program does not use raw address ops, Xbox-only image ops, or wave ops the DXIL does not express. The lift has to remain the default until a census says what fraction of pipelines are that simple. `victory translate` already lists what it cannot handle. A census of "DXIL would have been enough" is the measurement to take before writing the path. Findings guessed the remaining GPU-side shader win at under 1 ms once the host-float fixes were in, on the AMD card. The win to expect is compile time and fewer TDRs from pathological lifted loops, not a new steady-state frame rate.

### Ray walks

Software intersection lives in `bvh.rs` and is lowered as ordinary DXIL. It is correct only for the node layout the notes describe, and the notes list three assumed details: rounding, the order of two boxes at the same distance, and a ray through an edge. Hardware `TraceRay` will not match those without a test. `VICTORY_HW_RT_LIFT=shadows` is the narrow experiment. Leave the resolve and material walks on the software path until shadow occlusion matches.

While the builder is off, hit resolves are left out and shadow rays return occluded, and `ambient.rs` substitutes a screen-probe estimate. That estimate is why interiors are lit and why water reflections show the sky. It is not a stand-in that can be tuned into real reflections.

## Ranked next work

Ordered by how directly the code and the stage notes connect the change to exposed frame time or to a known wrong picture. Each item stops if the paired trace does not move the present interval, or if the picture changes.

1. **Publish BVH compacted sizes on the fence the title reads.** `memory.rs` plus `docs/fork-ray-tracing.md`. This is a correctness fix for dynamic structures overlapping. It is not an FPS project. Do not enable `VICTORY_BVH_SIZES_WAIT` as the fix.
2. **Versioned GPU buffers for a proven copy or fill chain.** Stage 29's design. Key by backing identity, offset, mapping generation, and a fence. Forward a later GPU read to the resource that already holds the bytes. Write watch cannot prove that the CPU did not read. Ship it first as a shadow compare against today's merge. Stop on any byte mismatch. This is the only coherence redesign that removes a round trip instead of shrinking one.
3. **Confirm or delete the bindless "first use only" refresh rule** in `shadow.rs`. If it is live, CPU updates to bindless buffers are stale. If a later refresh covers them, fix the comment so the next change does not "optimize" a path that is already correct.
4. **Partial texture upload, after partial detile checks out.** `texture.rs`. Aim at streaming hitches. Keep the GPU copy of unchanged subresources off the list. Default stays whole until `PARTIAL_CHECK` is clean.
5. **Stop unmapping a view that is already the requested mapping.** `xmem.rs`, the stage 31 note. Same section, offset, length, and protection: return. Count identical versus different mappings before writing it, weighted by time, not by call count.
6. **Census a DXIL-preserving translate.** `victory-shader`. Count containers that need the GFX10 lift versus containers whose DXIL is ordinary. No default switch until the census exists. A shader-switch default change also invalidates the pipeline cache.
7. **GPU-only residency for targets the CPU never reads.** Extend the arena rule, with a fault on the first CPU read. Measure commit (`VICTORY_MEMORY_MAP`), not FPS. Reject the change if any small readback buffer (exposure, luminance, queries the title maps) goes stale. That is the `WC_BAR` failure mode.

Leave these alone unless a new trace puts them on the present chain: barrier elimination, a second graphics queue, `VICTORY_PORT_CONSTANTS`, `VICTORY_WC_BAR` without a size floor and a readback exception, `VICTORY_WAVE_WIDE`, fair-mapping tickets by themselves, and further range-bookkeeping micro-opts.

## Gaps in this pass

- No gameplay run, no PIX capture, and no new benchmark. The stage traces are the timing evidence.
- GDKX headers were not extracted from the installer, so this note does not claim a line-by-line match against `d3d12_xs.h` or the XMEM documentation in that kit.
- `host.rs`, `descriptor/host.rs`, and `emit/lower.rs` are large. The findings above are the contracts and the shortcuts the comments and the stage notes both point at. A pass that has not been done is a call-graph of one heavy frame's descriptor refresh (`descriptor/host.rs`) against the bindless shortcut in `shadow.rs`.
