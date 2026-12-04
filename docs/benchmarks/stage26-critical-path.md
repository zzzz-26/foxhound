# Stage 26: capture correctness and worker scheduling

Base: the exact working tree from `foxhound-astra-review.zip` (Stage 24A/B, Stage 25 and Astra's overlap instrumentation, including uncommitted files). This is an incremental patch, not a replacement for those changes.

## Evidence and limits

The corrected diagnostics run reported 19/19 usable timestamped sends and six matched relay batches, but the summary counted a 0.118 ms title Present interval as a frame. Asynchronous title returns and actual host Present completions are different events. A replay capture immediately preceding the timeline also disturbed the workload. The report's apparent 117 ms on an under-pool worker is unattributed time, not established CPU work. Do not infer a speedup from that number.

## Changes

- Successful DXGI Present returns (`S_OK`, including successful retry) delimit the measurement window. Title-side Present returns remain annotations. One host interval is allowed for warm-up; N requested intervals require N+1 host boundaries. These are host API return intervals, not actual display scanout or simulation ticks.
- Disable legacy per-list timing when a timeline is requested. The launcher removes its implicit replay recorder in that case, and the runtime independently enforces the same guard. `VICTORY_TIMELINE_ALLOW_RECORD=1` overrides the recorder guard intentionally; do not use for throughput tests.
- Timestamp pairs are read only after the individual queue fence completes. No mapped result or command list is reused during a process. Slot capacity is configurable (128–4096, default 1024); log requested, usable and exhausted slots. Increasing capacity creates two D3D12 lists per slot and costs driver memory. The short post-window tail records completion events, but admits no new timestamp slots. Missing/unfinished stamps remain missing.
- Event and stack indices also advance monotonically to avoid recycling memory while a delayed producer may still write. Capacity is shared across scheduled captures within a process; one capture per launch is recommended. The report counts only completed host intervals and marks partial batches, missing stamps and unobserved time explicitly. CPU-cycle snapshots include warm-up and are approximate.
- Worker spans now carry unique batch IDs, task/claim counts, admission delay, join delay and final observed worker. Exact join spans are not attributed to arbitrary condition-variable notifiers. Other wake-chain inference is still heuristic. GPU gap reporting separates time before a recorded send, within its send span and after return; gaps are not proof of a specific CPU cause. GPU union covers only instrumented sends, not all GPU work.
- Optional sampling (`VICTORY_TIMELINE_SAMPLE=1`) suspends title threads briefly and sleeps rather than spinning; default off to reduce observer effects.
- Optional `VICTORY_STAGE26_UNDER_CHUNK=1` groups up to four independent tasks per claim in the existing under pool, shrinking to one near the tail. Task order within a claimed range is ascending; cross-worker order was already unspecified. No extra threads, resource lifetime or queue-order changes. The upload packing and stale-page merge callers have separate timing spans. This is not concurrent preparation of multiple submissions; shared shadow snapshots and publication order must be designed before that can be safe.

## First diagnostic run

Retain all Stage 24B settings and the Stage 25 fresh reset only. Use `VICTORY_GPU_TIMING=0`, `VICTORY_ASYNC_SUBMIT=1`, `VICTORY_RELAY=2`, `VICTORY_TIMELINE=<path>`, `VICTORY_TIMELINE_AT=120`, `VICTORY_TIMELINE_FRAMES=6`, `VICTORY_TIMELINE_STAMPS=1024`, `VICTORY_TIMELINE_SAMPLE=0`, `VICTORY_STAGE26_UNDER_CHUNK=0`. Do not press F2. Check that the launcher does not add VICTORY_RECORD. Compare to a second run with only UNDER_CHUNK=1, same scene and memory headroom. If timestamp slots are exhausted, try a shorter capture or increase to 2048 if system memory allows. Enable sampling separately only if title-code attribution is needed.

Acceptance: 7 host boundaries for 6 intervals; no frame replay capture; async submission active; high coverage of recorded sends; no lost events; complete pool batches with task totals equal to their claimed count. Check rendering and frame-time tails. Compare release builds without timeline after validating the candidate; diagnostic timing is not release FPS.

## Validation

New source tests cover exact range claiming, title versus host boundaries, missing fence attribution, and pool joins. Existing GPU timestamp test now associates the query pair with its completion fence. Windows compilation/runtime and NVIDIA GPU testing require the target machine. No changes to shader translation or title profile.
