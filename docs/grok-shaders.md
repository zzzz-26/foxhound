# Shader translation: wave32 (NVIDIA) and wave64 (AMD)

Date: 2026-12-04. Source: `crates/victory-shader/src/emit/` (`mod.rs`, `lower.rs`, `wave.rs`, `own_bits.rs`, `bitcode/opt.rs`) and the host probe in `crates/victory-gpu/src/host.rs`.

Goal: fewer instructions and fewer group barriers, with the same lane results as the console program. Same EXEC, same inactive lanes, same values. A change that makes a half-wave compute a tile-wide result is not an optimization here.

No code was changed. The AMD float-op win and the NVIDIA host-float win are already measured (`emit/mod.rs` `rdna_float` / `host_float`). Do not redo them.

## What the translator does today

`host.rs` reads `D3D12_FEATURE_DATA_D3D12_OPTIONS1` and calls `set_host_max_wave(WaveLaneCountMax)`.

| Host | Probe | What compute gets |
| --- | --- | --- |
| NVIDIA (`vendor == 0x10DE`) | max lanes 32 | Console wave64 is lowered to two host waves of 32, or refused. |
| AMD RDNA (`vendor == 0x1002`, min 32, max 64) | max lanes 64 | Console wave64 compute that needs the console's lanes is emitted with `WaveSize(64)`. The splitter does not run. |
| Anything else | max lanes 0 until the probe | No host-specific form. |

`WaveSize` exists for compute only (SM 6.6). Vertex, pixel, and mesh shaders run at the width the driver picks. A console wave32 pixel program on a 64-lane pixel wave uses the low 32 mask bits for every lane (`lower.rs` `lane_width_reasons`). A console wave64 pixel program on a 32-lane pixel wave cannot exchange with "the other half": those lanes are not a thread group and there is no group barrier that names them.

### NVIDIA: four exact forms, then two that are not

`emit` (`emit/mod.rs`) tries a stuck wave64 compute program in this order. The first form that no longer needs `WaveSize(64)` wins.

1. **Half-confined, exact, no barrier.** Cross-lane ops stay inside a 32-lane half (`ds_swizzle`, DPP row, `v_permlane*16`) and the group has no shared LDS above 32 threads. Emitted as `WaveSize(32)`. Lane numbers are 0..31 or 32..63. This is the form to prefer.
2. **Split wave, exact, expensive.** The group is two or more host waves. LDS that the console shared inside one wave gets a group barrier before each access (`split_lds`, `Lower::meet`). Masks, `v_mbcnt`, `v_readlane`, and `v_writelane` cross the halves through two LDS dwords (`exchange_halves`: store, barrier, two loads, barrier). Whole-wave sections that `wave.rs` understands become one DXIL wave op plus one exchange of the scalar result.
3. **Own-bits OR, exact.** A wave OR used only to walk set bits, where each lane acts only on its own bit, is the host wave's OR (`own_bits.rs`). The other half is not required. `VICTORY_WAVE_OWN_BITS=0` turns it off.
4. **Allocation idiom, exact.** Count or sum, first lane reserves that many slots, prefix plus that base. `with_local_waves` plus `wave_local`. Slot order changes. Each lane still gets one slot. No barrier.
5. **Wave-wide branches, exact only inside the proof.** `widen` makes both halves take the per-lane branch together and meet inside it. Legal for a group of 64, or for larger groups only when the profile names them (`wave_wide`, `scene_kernel_64`, `wave_wide_refused`) or `VICTORY_WAVE_WIDE=1`. A group barrier inside a branch the other console wave did not take waits forever. This path has lost the device when it was applied broadly. Keep it profile-scoped.
6. **Not 1:1.** `with_local_waves` when `wave_local` fails, and `with_local_waves_any`. Each half returns its own ballot, max, or tile result. The comments call these APPROXIMATE. `VICTORY_WAVE_LOCAL=idiom` refuses them. For this goal that switch is the production policy. A dropped dispatch is visible. A half-tile result looks like a lighting bug.

`VICTORY_LOOPS_WAVE` (default on for wave64 compute on a 32-lane host) makes loop exits uniform across the host wave so a ballot after the loop sees the whole half. That is the underwater tile-list fix. Leave it on.

### AMD: native wave64 is the 1:1 path

The splitter is gated on `host_max_wave() == 32`. On RDNA, max is 64, so a console wave64 compute program is declared `WaveSize(64)` when it reads other lanes, reads a mask as data, or is a single wave with LDS (`lower.rs` around the `console_lanes` decision).

RDNA runs that mode as a paired wave: two 32-wide executions, twice the VGPR footprint, lower occupancy. Forcing a wave size on every compute program was measured at nothing on an RX 7900 XTX (`rdna_float` comment: 32, 64, and the console's size). That was a blanket change. It is not a reason to run the NVIDIA splitter on AMD. The splitter inserts barriers and LDS exchanges the hardware wave already orders.

AMD float ops stay on `rdna_float` (hardware `v_max` / `v_min` / `v_med3` / legacy mul / `v_fract`). NVIDIA stays on `host_float` (the same four ops spelled so the RTX result matches the console to the bit, `FRACT` excluded). Do not use one set on the other vendor. `amd_dims_apart` and `amd_fold_bits` stay on. They avoid RDNA4 miscompiles. They are part of matching results.

## Optimizations that stay 1:1

Ordered for an NVIDIA card first. Each one is safe only with the limit written under it. AMD items are the ones that do not undo `WaveSize(64)`.

### 1. One barrier per LDS region, not per LDS op (NVIDIA split only)

`Lower::inst` calls `meet()` before every `ds_read` / `ds_write` in an all-lane block when `split_lds` is set and the access is ordered. `exchange_halves` then adds two more barriers per exchanged dword. Groups of 64 pay a full group barrier each time. Larger groups pay the LDS spin in `meet` (4096 polls, one atomic from the first lane). The old per-lane atomic meet was 11.9 ms in one pass. The remaining cost is how often `meet` runs.

`half_meet` already skips a second meet for consecutive reads (`lds_run`). The group-barrier path does not.

Exact rule, in one all-lane block, NVIDIA split only:

- A run of LDS reads with no LDS write between them needs one barrier before the first read. Both halves have finished the writes of the previous region. Later reads in the run see the same memory.
- A write needs a barrier before it when the previous access in the block was a read, or when this write can name a dword the other half wrote in an earlier instruction of the run. Two writes that are not proved disjoint keep a barrier between them.
- Do not coalesce across a call, an atomic, a barrier the console already has, or a block that is not all-lane. `lds_unordered` and `lds_looped` stay as they are. The looped path is a fence with no wait. Do not turn that into a group barrier.

AMD `WaveSize(64)` must not get these barriers. The console wave is one wave there. Extra barriers in a divergent branch are the TDR case.

Test: two consecutive reads in an all-lane block still see a store from the other half; a write between two reads still meets; an unordered access still does not.

### 2. Exchange several uniform results in one meeting (NVIDIA split only)

A recognized reduction is already one `waveActiveOp` / `waveActiveBit` / `wavePrefixOp` on the host wave, then `exchange_halves` of that scalar (`lower.rs` `reduce`). Each call is two barriers. A whole-wave section that leaves two or four scalars (a count and an OR, both halves of a ballot, the two words of an f64 sum) currently meets once per scalar. `exchange_pairs` already takes a slice of values on the multi-wave path.

Batch scalars that are ready at the same all-lane point into one store, one meet, one reload. The values do not change. Do not batch a value that is not uniform across the host wave, and do not move an exchange into a block that is not all-lane (`DIVERGENT_MASK_EXCHANGE` must still fire).

Prefix sums stay in the form they have: the upper half adds the lower half's total. One exchanged total, not a second reduction.

### 3. More proofs in the style of `own_bits`, no new approximations

`own_bits.rs` is the pattern: the OR is equivalent on one half only because each lane's later work depends on its own bit, and a round at a bit the lane does not have has no effect. Extend that proof to a new op only when the same checks pass (`USED`, `LEAVES`, `EFFECT`, `CROSS`, `EXIT`).

Do not treat min, max, or a full ballot this way. A half's maximum is not the wave's maximum. The reducer already special-cases only `Op::Or` for the own-bits shortcut.

`wave.rs` is the other proof. It simulates a whole-wave section and emits one DXIL wave op when every step has a symbol. An unknown step must keep today's exchange or the refusal. Adding an opcode to `Op::of` is 1:1 only when the identity and the lane set match `buddies` / `identity`. `AddH` stays on the balanced tree. It is not associative.

`VICTORY_WAVE_LOCAL=idiom` stays the switch that blocks forms 6 above. Do not reorder the retry list so an approximate form wins before `widen` or the idiom.

### 4. Exact clean-up passes, measured on NVIDIA before they become the default

`VICTORY_SHADER_OPT` defaults to 63: dead code, constant fold, reuse, branch facts, load reuse inside a block, and the first-lane exchange skip (`FIRST`). `bitcode/opt.rs` says every pass is exact. Float algebra is not folded (`x + 0.0` is not `x`).

Off unless asked: wide loads (`64`), load reuse along a straight-line edge (`128`), integer chains (`256`), strength reduction (`512`). `1023` is all of them. Wide loads were about 0.02 ms on the 7900 XTX because that driver joins the loads. They have not been replayed on NVIDIA. Address-heavy compute (the software ray walk) is the program class where a 16-byte raw load can matter.

A/B on one RTX capture, `--wait-all`, cache keyed so the two translations do not mix: 63 against 1023, then 63 against 127 (default plus wide loads) if 1023 moves a pipeline. Ship a bit only if the replay outputs match and a pipeline that was over a millisecond moves. The shader cache key includes the set. A default change rebuilds every pipeline.

`FIRST` (bit 32) is already in the default. It skips the exchange that asks which half has a live lane, and only when every lane has a value. Leave it on.

### 5. AMD: `WaveSize(32)` only where the half-confined proof already passes

On AMD, console wave64 compute should keep `WaveSize(64)` except for programs that already satisfy the NVIDIA half-confined test: no `v_mbcnt`, no `v_readlane` / `v_writelane`, no `ds_permute` / `ds_bpermute`, no mask read as data, no lane-constant mask, no wave-wide branch, and either no LDS or a group of at most 32. Those programs are one half. `WaveSize(32)` is the same relabel NVIDIA uses, and it halves the VGPR footprint of wave64 mode.

Do not apply it to a program that fails that test. Do not set `VICTORY_HOST_MAX_WAVE=32` on an AMD run to force the splitter. Occupancy is the only win on the table, and the blanket wave-size experiment already showed that most programs are not occupancy-bound.

Census first (`victory translate --list` with `VICTORY_WAVE_WHY=1` is the NVIDIA refusal log; the half-confined decision is the `wave = 32` branch before `crosses`). Count how many wave64 compute programs would take this form. If it is a handful of lighting or post programs, it is worth a replay. If it is most of the set, the 7900 result says the frame will not move.

### 6. Pixel and mesh: do not invent a wave64

There is no `WaveSize` on pixel, vertex, or mesh in SM 6.6. The NVIDIA and AMD pixel waves are 32. Quad derivatives and `quadReadLaneAt` are 1:1 because a quad is four lanes and both vendors keep a quad together.

They stop being 1:1 in two known places, and neither is fixed by the compute splitter:

- A pixel or vertex op that ballots a whole console wave, or reads a lane outside its quad. The other 32 lanes of a console wave64 pixel wave are not in the subgroup. Leave those programs on today's lowering. A group-style exchange would be a different program.
- AMD helper lanes do not take part in wave ops. Findings record square holes and dashed shadow edges from quad neighbour reads. `WaveSize` cannot include them. A derivative the ISA actually is (`ddx` / `ddy`) includes helpers by the DXIL spec. An explicit lane read does not. Match the instruction, do not widen the wave.

Mesh cross-lane ops stay refused (`cross_lane`: no wave size on mesh). A software ballot in groupshared would be a different schedule and can deadlock a mesh group. Leave the refusal.

## What not to change

- `VICTORY_WAVE_WIDE=1` for every stuck program. It inserts group barriers inside branches and has lost the device. Profile roles stay the allow-list. `VICTORY_WAVE_WIDE_GENERIC` stays off with a profile.
- `VICTORY_WAVE_LOCAL` left at its default if the approximate forms are shipping. Set `idiom` when 1:1 is required.
- `VICTORY_F16_NEAREST`. Exact on NVIDIA (`f32tof16` there rounds toward zero). It adds about a dozen instructions per f16 result and has no gameplay A/B. It is a picture fix, not a speed fix.
- `rdna::FRACT` on NVIDIA. Some hosts return 1.0. `host_float` already excludes it.
- `VICTORY_RDNA_FLOAT=0` or `VICTORY_HOST_FLOAT=0`. Those are the measured wins (about 0.8 ms on the 7900 XTX, about 8–10 ms on the 12 GB RTX near the memory limit).
- Raising `LOOP_LIMIT` (`1 << 20`). A longer cap is closer to the console and closer to a TDR when a missing by-address page reads as zero.
- Unifying the AMD and NVIDIA float lowerings. The cache key is `host_settings()` (wave max, heap limit, RDNA/host-float bits, atomic-sub loop, hardware RT). One translation does not serve both cards.

## How to know a change worked

1. Translator tests that already encode the wave split: `wave64_tests`, `permlane_tests`, `valu_tests` (`host_forms_give_what_the_spelled_out_ones_give`), `waterfall_tests`. Add a barrier-coalesce case before changing `meet` (item 1).
2. `VICTORY_WAVE_WHY=1` on a wave32 host. The line to collect is which retry won (`WAVE64-RETRY`, `WAVE-LOOPS`, `WAVE64-WIDE`) and which programs still end at "no wave32 lowering". Item 3 is worth writing only for ops that show up there.
3. Replay with `--wait-all` before trusting a faster lighting pass. The `host_float` note records unfinished inputs when the replay does not wait. Outputs may differ between two runs of one translation by as much as they differ between two translations. A one-sided picture change is a failed 1:1 check.
4. Do not judge AMD wave64 by an NVIDIA capture, or the reverse. The cache key will not mix them. The frame-time comparison is still per vendor, because RDNA wave64 occupancy and NVIDIA subgroup barriers are different costs.
