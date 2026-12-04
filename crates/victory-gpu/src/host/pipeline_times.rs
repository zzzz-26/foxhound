//! Sample actual native draw/dispatch intervals without splitting submissions.
//! Each sampled recording owns its query resources until the recording ends.
//! These are timestamp intervals, not isolated shader-stage durations.
use super::*;

const MAX: usize = 64;
static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);
static SELECTED: AtomicU64 = AtomicU64::new(0);
static OCCUPIED: AtomicU64 = AtomicU64::new(0);
static RECORDED: AtomicU64 = AtomicU64::new(0);
static INVALID: AtomicU64 = AtomicU64::new(0);
fn full_census() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_STAGE27_PIPELINE_CENSUS"))
}
static POOL: Mutex<Vec<Queries>> = Mutex::new(Vec::new());
static STATS: Mutex<Option<std::collections::HashMap<(&'static str, String), Stat>>> = Mutex::new(None);

#[derive(Default)]
struct Stat { count: u64, ns: u64, max_ns: u64 }
struct Queries {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    frequency: u64,
}
impl Drop for Queries {
    fn drop(&mut self) { MADE.fetch_sub(1, Ordering::Relaxed); }
}
pub(super) struct Recorded {
    q: Queries, kind: &'static str, name: String,
    executed: bool,
    #[cfg(feature = "diagnostics")]
    capture: u64,
}
fn rate() -> u64 {
    static RATE: OnceLock<u64> = OnceLock::new();
    *RATE.get_or_init(|| if crate::switch::on("VICTORY_PIPELINE_TIMING") {
        std::env::var("VICTORY_PIPELINE_SAMPLE").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(512).clamp(128, 8192)
    } else { 0 })
}
pub(super) fn pick() -> bool {
    let rate = rate();
    if rate == 0 || two_queues::on() { return false; }
    // Mix the command serial to avoid sampling the same position in a
    // repeating render sequence. No RNG lock or time read on the draw path.
    let n = NEXT.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e3779b97f4a7c15);
    let selected = (n ^ (n >> 32)) % rate == 0;
    if selected { SELECTED.fetch_add(1, Ordering::Relaxed); }
    selected
}
fn make(host: &Host) -> Option<Queries> {
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: 16, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
    };
    // SAFETY: ordinary native query and readback allocation.
    unsafe {
        let frequency = host.queue.GetTimestampFrequency().ok()?;
        if frequency == 0 { return None; }
        host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut heap).ok()?;
        host.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back).ok()?;
        Some(Queries { heap: heap?, back: back?, frequency })
    }
}
fn take() -> Option<Queries> {
    if let Some(q) = POOL.lock().unwrap_or_else(|e| e.into_inner()).pop() { return Some(q); }
    let host = host_made()?;
    MADE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < MAX).then_some(n + 1)).ok()?;
    let q = make(host);
    if q.is_none() { MADE.fetch_sub(1, Ordering::Relaxed); }
    q
}
pub(super) fn record(list: &HostList, kind: &'static str, name: &str, run: impl FnOnce()) {
    #[cfg(feature = "diagnostics")]
    let capture = gpu_cost::request(gpu_cost::Source::Pipeline);
    let mut recorded = list.pipeline_time.lock().unwrap_or_else(|e| e.into_inner());
    if recorded.is_some() { OCCUPIED.fetch_add(1, Ordering::Relaxed); drop(recorded); run(); return; }
    let Some(q) = take() else {
        LOST.fetch_add(1, Ordering::Relaxed);
        drop(recorded); run(); return;
    };
    // SAFETY: this is the recording's own sample, no other list uses it.
    unsafe { list.list.EndQuery(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0); }
    run();
    unsafe {
        list.list.EndQuery(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        list.list.ResolveQueryData(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &q.back, 0);
    }
    #[cfg(feature = "diagnostics")]
    let capture = if capture != 0 && unsafe { list.list.GetType() } == D3D12_COMMAND_LIST_TYPE_DIRECT {
        gpu_cost::issued(capture, gpu_cost::Source::Pipeline);
        capture
    } else { 0 };
    *recorded = Some(Recorded { q, kind, name: name.to_owned(), executed: false,
        #[cfg(feature = "diagnostics")] capture });
    RECORDED.fetch_add(1, Ordering::Relaxed);
}
// A closed list can execute again. Its embedded ResolveQueryData still
// targets this buffer even after its first submission fence signals.
pub(super) fn completed(list: &HostList) {
    if rate() == 0 { return; }
    if let Some(sample) = list.pipeline_time.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        sample.executed = true;
    }
}

// The host's ordinary reset / last owner ends the recording after *all*
// its flights. A replayed list contributes only its last execution.
pub(super) fn release(list: &HostList) {
    if rate() == 0 { return; }
    let Some(Recorded { q, kind, name, executed, #[cfg(feature = "diagnostics")] capture }) = list.pipeline_time.lock().unwrap_or_else(|e| e.into_inner()).take() else { return; };
    if !executed {
        #[cfg(feature = "diagnostics")]
        gpu_cost::retired(capture, gpu_cost::Source::Pipeline, false, &[]);
        POOL.lock().unwrap_or_else(|e| e.into_inner()).push(q);
        return;
    }
    let range = D3D12_RANGE { Begin: 0, End: 16 };
    let no_write = D3D12_RANGE { Begin: 0, End: 0 };
    let mut data = std::ptr::null_mut();
    // SAFETY: caller has observed completion of the recording's GPU flight.
    let ticks = unsafe {
        if q.back.Map(0, Some(&range), Some(&mut data)).is_ok() {
            let first = data.cast::<u64>().read();
            let last = data.cast::<u64>().add(1).read();
            q.back.Unmap(0, Some(&no_write));
            (first != 0 && last >= first).then_some((first, last))
        } else { None }
    };
    #[cfg(feature = "diagnostics")]
    if capture != 0 {
        let span = ticks.zip(gpu_cost::Category::pipeline(kind)).map(|((a,b), k)| (k,a,b));
        gpu_cost::retired(capture, gpu_cost::Source::Pipeline, span.is_some(), span.as_slice());
    }
    if let Some((first, last)) = ticks {
        let ticks = last - first;
        let ns = (u128::from(ticks) * 1_000_000_000 / u128::from(q.frequency)).min(u128::from(u64::MAX)) as u64;
        let mut all = STATS.lock().unwrap_or_else(|e| e.into_inner());
        let stats = all.get_or_insert_with(Default::default);
        let key = (kind, name);
        if stats.len() < 4096 || stats.contains_key(&key) {
            let stat = stats.entry(key).or_default();
            stat.count += 1;
            stat.ns = stat.ns.saturating_add(ns);
            stat.max_ns = stat.max_ns.max(ns);
        }
    } else { INVALID.fetch_add(1, Ordering::Relaxed); }
    POOL.lock().unwrap_or_else(|e| e.into_inner()).push(q);
}
pub(super) fn line() {
    if rate() == 0 { return; }
    let stats = STATS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let samples: u64 = stats.values().map(|s| s.count).sum();
    let mut ranked: Vec<_> = stats.into_iter().collect();
    ranked.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.ns));
    tracing::info!(samples, kinds = ranked.len(), unavailable = LOST.swap(0, Ordering::Relaxed), "stage19 pipeline timestamp sample totals");
    let selected = SELECTED.swap(0, Ordering::Relaxed);
    let occupied = OCCUPIED.swap(0, Ordering::Relaxed);
    let recorded = RECORDED.swap(0, Ordering::Relaxed);
    let invalid = INVALID.swap(0, Ordering::Relaxed);
    if full_census() {
        tracing::info!(selected, occupied, recorded, invalid, completed_samples = samples, rate = rate(),
            "stage27 pipeline sampling coverage (recording and retirement intervals differ)");
    }
    for (rank, ((kind, pipeline), s)) in ranked.into_iter().enumerate() {
        // Keep the explicit compatibility-clamp samples visible even when
        // title pipelines dominate the interval's top twelve.
        if rank >= 12 && kind != "clamp_batch" && !full_census() { continue; }
        tracing::info!(kind, pipeline, samples = s.count, total_ms = s.ns as f64 / 1e6,
            mean_ms = s.ns as f64 / s.count as f64 / 1e6, max_ms = s.max_ns as f64 / 1e6, "stage19 sampled pipeline GPU interval");
    }
}
