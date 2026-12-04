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
    q: Queries,
    samples: Vec<Sample>,
    executed: bool,
}
struct Sample {
    kind: &'static str, name: String,
    #[cfg(feature = "diagnostics")]
    capture: u64,
}
fn rate() -> u64 {
    static RATE: OnceLock<u64> = OnceLock::new();
    *RATE.get_or_init(|| if crate::switch::on("VICTORY_PIPELINE_TIMING") {
        std::env::var("VICTORY_PIPELINE_SAMPLE").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(512).clamp(128, 8192)
    } else { 0 })
}
// An allowlist of complete 16-hex shader IDs. Match whole tokens in the
// existing pipeline name; never accidentally sample a substring.
fn targets() -> &'static Vec<String> {
    static TARGETS: OnceLock<Vec<String>> = OnceLock::new();
    TARGETS.get_or_init(|| std::env::var("VICTORY_STAGE36_PIPELINE_TARGETS").unwrap_or_default()
        .split(',').map(str::trim).filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase).take(32).collect())
}
fn targeted(name: &str, ids: &[String]) -> bool {
    name.split(|c: char| !c.is_ascii_hexdigit()).any(|token| ids.iter().any(|id| token.eq_ignore_ascii_case(id)))
}
fn slots() -> usize {
    static SLOTS: OnceLock<usize> = OnceLock::new();
    *SLOTS.get_or_init(|| if targets().is_empty() { 1 } else {
        std::env::var("VICTORY_STAGE36_PIPELINE_SLOTS").ok().and_then(|s| s.parse().ok()).unwrap_or(8).clamp(1, 16)
    })
}
static TARGET_MATCHED: AtomicU64 = AtomicU64::new(0);
fn target_rate() -> u64 {
    static RATE: OnceLock<u64> = OnceLock::new();
    *RATE.get_or_init(|| std::env::var("VICTORY_STAGE36_PIPELINE_RATE").ok().and_then(|s| s.parse().ok()).unwrap_or(8).clamp(1, 8192))
}
pub(super) fn pick(name: &str) -> bool {
    let rate = rate();
    if rate == 0 || two_queues::on() { return false; }
    // Mix the command serial to avoid sampling the same position in a
    // repeating render sequence. No RNG lock or time read on the draw path.
    let ids = targets();
    let (serial, rate) = if ids.is_empty() {
        (NEXT.fetch_add(1, Ordering::Relaxed), rate)
    } else {
        if !targeted(name, ids) { return false; }
        (TARGET_MATCHED.fetch_add(1, Ordering::Relaxed), target_rate())
    };
    let n = serial.wrapping_mul(0x9e3779b97f4a7c15);
    let selected = (n ^ (n >> 32)) % rate == 0;
    if selected { SELECTED.fetch_add(1, Ordering::Relaxed); }
    selected
}
fn make(host: &Host) -> Option<Queries> {
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: (16 * slots()) as u64, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
    };
    // SAFETY: ordinary native query and readback allocation.
    unsafe {
        let frequency = host.queue.GetTimestampFrequency().ok()?;
        if frequency == 0 { return None; }
        host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: (2 * slots()) as u32, NodeMask: 0 }, &mut heap).ok()?;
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
    let mut recorded = list.pipeline_time.lock().unwrap_or_else(|e| e.into_inner());
    if recorded.is_none() {
        let Some(q) = take() else {
            LOST.fetch_add(1, Ordering::Relaxed);
            drop(recorded); run(); return;
        };
        *recorded = Some(Recorded { q, samples: Vec::with_capacity(slots()), executed: false });
    }
    let batch = recorded.as_mut().expect("sample batch");
    if batch.samples.len() >= slots() { OCCUPIED.fetch_add(1, Ordering::Relaxed); drop(recorded); run(); return; }
    let at = (2 * batch.samples.len()) as u32;
    let q = &batch.q;
    #[cfg(feature = "diagnostics")]
    let capture = gpu_cost::request(gpu_cost::Source::Pipeline);
    // Each sample owns two disjoint queries and 16 disjoint readback bytes.
    unsafe { list.list.EndQuery(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, at); }
    run();
    unsafe {
        list.list.EndQuery(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, at + 1);
        list.list.ResolveQueryData(&q.heap, D3D12_QUERY_TYPE_TIMESTAMP, at, 2, &q.back, u64::from(at) * 8);
    }
    #[cfg(feature = "diagnostics")]
    let capture = if capture != 0 && unsafe { list.list.GetType() } == D3D12_COMMAND_LIST_TYPE_DIRECT {
        gpu_cost::issued(capture, gpu_cost::Source::Pipeline);
        capture
    } else { 0 };
    batch.samples.push(Sample { kind, name: name.to_owned(), #[cfg(feature = "diagnostics")] capture });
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
    let Some(Recorded { q, samples, executed }) = list.pipeline_time.lock().unwrap_or_else(|e| e.into_inner()).take() else { return; };
    let range = D3D12_RANGE { Begin: 0, End: 16 * samples.len() };
    let no_write = D3D12_RANGE { Begin: 0, End: 0 };
    let mut data = std::ptr::null_mut();
    // The recording owns its heap until every replay flight has finished.
    let mapped = executed && unsafe { q.back.Map(0, Some(&range), Some(&mut data)).is_ok() };
    for (i, Sample { kind, name, #[cfg(feature = "diagnostics")] capture }) in samples.into_iter().enumerate() {
        let ticks = if mapped {
            let (first, last) = unsafe { (data.cast::<u64>().add(2*i).read(), data.cast::<u64>().add(2*i+1).read()) };
            (first != 0 && last >= first).then_some((first, last))
        } else { None };
        #[cfg(feature = "diagnostics")]
        if capture != 0 {
            let span = ticks.zip(gpu_cost::Category::pipeline(kind)).map(|((a,b), k)| (k,a,b));
            gpu_cost::retired(capture, gpu_cost::Source::Pipeline, span.is_some(), span.as_slice());
        }
        if let Some((first, last)) = ticks {
            let ns = (u128::from(last - first) * 1_000_000_000 / u128::from(q.frequency)).min(u128::from(u64::MAX)) as u64;
            let mut all = STATS.lock().unwrap_or_else(|e| e.into_inner());
            let stats = all.get_or_insert_with(Default::default);
            let key = (kind, name);
            if stats.len() < 4096 || stats.contains_key(&key) {
                let stat = stats.entry(key).or_default();
                stat.count += 1;
                stat.ns = stat.ns.saturating_add(ns);
                stat.max_ns = stat.max_ns.max(ns);
            }
        } else if executed { INVALID.fetch_add(1, Ordering::Relaxed); }
    }
    if mapped { unsafe { q.back.Unmap(0, Some(&no_write)); } }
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
    if !targets().is_empty() {
        tracing::info!(matched = TARGET_MATCHED.load(Ordering::Relaxed), slots = slots(), rate = target_rate(), selected, occupied, recorded,
            "stage36 targeted pipeline census (matched cumulative; other counters interval)");
    }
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

#[cfg(test)]
#[test]
fn stage36_targets_match_whole_shader_ids() {
    let ids = vec!["1f1fbd86759b3da2".to_owned()];
    assert!(targeted("[compute 1f1fbd86759b3da2]", &ids));
    assert!(targeted("[compute 1F1FBD86759B3DA2]", &ids));
    assert!(!targeted("[compute a1f1fbd86759b3da2]", &ids));
    assert!(!targeted("[compute 1f1fbd86759b3da2a]", &ids));
}
