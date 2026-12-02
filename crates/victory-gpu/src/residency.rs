//! Host-memory admission for speculative texture work and reusable upload storage.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
static PRESSURED: AtomicBool = AtomicBool::new(false);
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);

fn memory_status() -> Option<MEMORYSTATUSEX> {
    // SAFETY: the API initializes the fields of a correctly sized structure.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status)
}

// The texture sweep may run for seconds inside a single submitted frame.
static NEXT_COMMIT_SAMPLE: AtomicU64 = AtomicU64::new(0);
static AVAILABLE_COMMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static AVAILABLE_PHYSICAL: AtomicU64 = AtomicU64::new(u64::MAX);
static STOCK_PAUSED: AtomicBool = AtomicBool::new(false);

pub(crate) fn physical_growth_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GROWTH_PHYSICAL"))
}

fn note_physical(free: u64) {
    if !physical_growth_on() { return; }
    AVAILABLE_PHYSICAL.store(free, Ordering::Relaxed);
    let _ = STOCK_PAUSED.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |was|
        Some(crate::memory_admission::physical_stock_pause(was, free)));
}

/// Only controls unused speculation. The regular commit floor remains active.
pub(crate) fn physical_stock_paused() -> bool {
    if !physical_growth_on() { return false; }
    sample_commit(crate::host::coarse_ms());
    STOCK_PAUSED.load(Ordering::Relaxed)
}

pub(crate) fn physical_critical() -> bool {
    if !physical_growth_on() { return false; }
    sample_commit(crate::host::coarse_ms());
    AVAILABLE_PHYSICAL.load(Ordering::Relaxed) < 256 << 20
}
static RETRY_UPLOAD_AT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn allocation_error(error: &windows::core::Error) {
    if error.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
        RETRY_UPLOAD_AT.fetch_max(crate::host::coarse_ms().saturating_add(500), Ordering::Relaxed);
    }
}

thread_local! {
    static STAGING_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn note_staging_deferred() {
    STAGING_DEFERRED.set(true);
}

pub(crate) fn take_staging_deferred() -> bool {
    STAGING_DEFERRED.replace(false)
}

pub(crate) fn upload_refused() -> bool {
    crate::host::coarse_ms() < RETRY_UPLOAD_AT.load(Ordering::Relaxed)
}

fn sample_commit(now: u64) -> u64 {
    let next = NEXT_COMMIT_SAMPLE.load(Ordering::Relaxed);
    if now >= next
        && NEXT_COMMIT_SAMPLE
            .compare_exchange(next, now.saturating_add(32), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        && let Some(status) = memory_status()
    {
        AVAILABLE_COMMIT.store(status.ullAvailPageFile, Ordering::Relaxed);
        note_physical(status.ullAvailPhys);
    }
    AVAILABLE_COMMIT.load(Ordering::Relaxed)
}

fn has_upload_reserve(commit: u64, bake: bool) -> bool {
    // Keep a protective floor against Rust/game OOM aborts without starving
    // bindless world textures or one-shot ped decoration bakes when steady-state
    // commit headroom sits in the 1-4 GiB range on 32 GiB hosts.
    commit >= if bake { 256 * MIB } else { 512 * MIB }
}

fn has_growth_reserve(commit: u64, bake: bool) -> bool {
    // Growing a fresh 64 MiB upload block for speculative bindless prefetch
    // requires more headroom than reusing slices already committed inside the
    // staging pool.
    commit >= if bake { 256 * MIB } else { 1024 * MIB }
}

/// Leave commit for game allocations and submissions already in flight while
/// still letting bindless textures and one-shot material bakes upload.
pub(crate) fn admit_texture_pass(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_upload_reserve(sample_commit(now), bake)
}

/// Whether the staging allocator may commit a brand-new OS upload buffer
/// (reusing existing free ranges in already-committed pool blocks stays open
/// whenever `admit_texture_pass` is true).
pub(crate) fn allow_staging_growth(bake: bool) -> bool {
    let now = crate::host::coarse_ms();
    if now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) {
        return false;
    }
    has_growth_reserve(sample_commit(now), bake)
}

/// The budgets of a smaller PC: with 32 GiB of RAM or less, or forced with
/// `VICTORY_RESIDENCY_LIMITED=1` (`=0` forces them off). On a 48 GiB PC with
/// a 12 GB RDNA2 card the driver still lost the device as the world streamed
/// in until these were forced on (Belobug fix loop, iterations 17-18).
pub(crate) fn limited_host_ram() -> bool {
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| {
        let forced = std::env::var("VICTORY_RESIDENCY_LIMITED").ok();
        let limited = match forced.as_deref() {
            Some("1") => true,
            Some("0") => false,
            _ => memory_status().is_some_and(|s| s.ullTotalPhys <= 32 * GIB),
        };
        if forced.is_some() {
            tracing::info!(limited, "host-memory budgets of a smaller PC (VICTORY_RESIDENCY_LIMITED)");
        }
        limited
    })
}

fn next_pressure(was: bool, physical: u64, commit: u64) -> bool {
    if was {
        physical < 5 * GIB || commit < 6 * GIB
    } else {
        physical <= 3 * GIB || commit <= 4 * GIB
    }
}

/// Called by the once-per-second submission sweep. A failed sample keeps the last good state.
pub(crate) fn refresh() {
    let Some(status) = memory_status() else { return };
    let (physical, commit) = (status.ullAvailPhys, status.ullAvailPageFile);
    HEADROOM.store(physical.min(commit), Ordering::Relaxed);
    note_physical(physical);
    // Opt-in release telemetry, at most once per five seconds. No GPU waits,
    // timestamp queries, or per-draw instrumentation.
    static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static LAST_LOG: AtomicU64 = AtomicU64::new(0);
    if *LOG.get_or_init(|| crate::switch::on("VICTORY_MEMORY_POLICY_LOG")) {
        let now = crate::host::now_ms();
        if now.saturating_sub(LAST_LOG.load(Ordering::Relaxed)) >= 5_000 {
            LAST_LOG.store(now, Ordering::Relaxed);
            log_growth();
            if let Some([budget, local, shared_budget, shared]) = crate::host::host().and_then(|h| h.video_memory()) {
                let [windows_local, combined, mapped, refused] = crate::shadow::window_placement_stats();
                let [refused_budget, refused_allowance, refused_driver] = crate::shadow::window_refusal_stats();
                let [snapshot_reserved, snapshot_committed, snapshot_made, snapshot_peak] = crate::shadow::sparse_snapshot_stats();
                tracing::info!(frame = crate::frame::current(),
                    sparse_snapshot_reserved_mib = snapshot_reserved >> 20,
                    sparse_snapshot_committed_mib = snapshot_committed >> 20,
                    sparse_snapshot_made = snapshot_made,
                    sparse_snapshot_peak_mib = snapshot_peak >> 20,
                    local_budget_mib = budget >> 20, local_used_mib = local >> 20,
                    shared_budget_mib = shared_budget >> 20, shared_used_mib = shared >> 20,
                    physical_free_mib = physical >> 20, commit_free_mib = commit >> 20,
                    loose_default_mib = windows_local >> 20, combined_two_sided_mib = combined >> 20,
                    loose_mapped_mib = mapped >> 20, loose_refused_cumulative_mib = refused >> 20,
                    loose_reserved_mib = crate::shadow::window_room_kept() >> 20,
                    loose_refused_budget_mib = refused_budget >> 20,
                    loose_refused_allowance_mib = refused_allowance >> 20,
                    loose_refused_driver_mib = refused_driver >> 20,
                    "stage5 memory policy sample");
            }
        }
    }
    let was = pressured();
    let pressure = next_pressure(was, physical, commit);
    if pressure != was {
        PRESSURED.store(pressure, Ordering::Relaxed);
        if pressure {
            tracing::warn!(
                pid = std::process::id(),
                frame = crate::frame::current(),
                physical_free_mib = physical >> 20,
                available_commit_mib = commit >> 20,
                buffer_mirror_span_mib = crate::shadow::live_span_bytes() >> 20,
                texture_staging_mib = crate::texture::live_staging_bytes() >> 20,
                spare_scratch_mib = crate::host::ALIVE[4].load(Ordering::Relaxed) >> 20,
                game_filled_gpu_texture_mib = crate::resource::KINDS[1].load(Ordering::Relaxed) >> 20,
                "host memory pressure: limiting texture prefetch and idle upload storage"
            );
        } else {
            tracing::info!(physical_free_mib = physical >> 20, available_commit_mib = commit >> 20, "host memory pressure cleared");
        }
    }
}

pub(crate) fn headroom() -> Option<u64> {
    let bytes = HEADROOM.load(Ordering::Relaxed);
    (bytes != u64::MAX).then_some(bytes)
}

pub(crate) fn pressured() -> bool {
    PRESSURED.load(Ordering::Relaxed)
}

/// Opt-in policy: reclaim unused speculative buffers and idle exact views
/// when pressure is confirmed. Required allocations are never refused here.
pub(crate) fn trim_speculative() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PRESSURE_TRIM"))
}

/// True when OS commit headroom is critically low (< 1.5 GiB) or an allocation
/// just failed with `E_OUTOFMEMORY`, requiring emergency throttling.
pub(crate) fn commit_headroom() -> u64 {
    sample_commit(crate::host::coarse_ms())
}

pub(crate) fn critical_commit() -> bool {
    let now = crate::host::coarse_ms();
    now < RETRY_UPLOAD_AT.load(Ordering::Relaxed) || sample_commit(now) < 1536 * MIB
}

/// A soft per-frame admission limit. A single texture can cross it. The
/// queue retains unserved slots so they can be retried on later frames.
pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bake_and_lookahead_leave_room_for_live_game_allocations() {
        for (commit, bake, lookahead, growth) in [
            (128 * MIB, false, false, false),
            (256 * MIB, true, false, false),
            (512 * MIB, true, true, false),
            (768 * MIB, true, true, false),
            (1024 * MIB, true, true, true),
        ] {
            assert_eq!(has_upload_reserve(commit, true), bake);
            assert_eq!(has_upload_reserve(commit, false), lookahead);
            assert_eq!(has_growth_reserve(commit, false), growth);
        }
    }

    #[test]
    fn either_constraint_enters_pressure_and_both_must_recover() {
        assert!(next_pressure(false, 12 * GIB, 4 * GIB));
        assert!(next_pressure(false, 3 * GIB, 16 * GIB));
        assert!(next_pressure(true, 4 * GIB, 7 * GIB));
        assert!(next_pressure(true, 6 * GIB, 5 * GIB));
        assert!(!next_pressure(true, 5 * GIB, 6 * GIB));
        assert!(!next_pressure(false, 4 * GIB, 5 * GIB));
    }

    #[test]
    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);
        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);
        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);
        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);
        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);
        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);
    }
}


use crate::memory_admission::{GrowthKind, growth_fits};

pub(crate) fn unified_growth() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GROWTH_COORDINATED"))
}

/// One snapshot and reservation ledger for optional *new* allocations. No
/// resource-pool locks are acquired here. Never hold this mutex over driver
/// creation or residency calls. Completed permits remain charged until the
/// next snapshot; outstanding ones survive a snapshot conservatively.
struct GrowthLedger {
    sampled: Option<u64>,
    video: Option<[u64; 4]>,
    commit: u64,
    physical: Option<u64>,
    physical_denied: u64,
    pending: [u64; 2],
    recent: [u64; 2],
    allowed: [u64; 2],
    denied: [u64; 2],
    made: [u64; 2],
    refunded: [u64; 2],
}
static GROWTH: std::sync::Mutex<GrowthLedger> = std::sync::Mutex::new(GrowthLedger {
    sampled: None, video: None, commit: 0, physical: None, physical_denied: 0, pending: [0; 2], recent: [0; 2],
    allowed: [0; 2], denied: [0; 2], made: [0; 2], refunded: [0; 2],
});

pub(crate) struct GrowthPermit(Option<(usize, u64)>, bool);
impl GrowthPermit {
    pub(crate) fn finish(mut self, made: bool) { self.1 = made; }
    pub(crate) fn make<T>(self, create: impl FnOnce() -> Option<T>) -> Option<T> {
        let result = create();
        self.finish(result.is_some());
        result
    }
}
impl Drop for GrowthPermit {
    fn drop(&mut self) {
        if let Some((i, bytes)) = self.0.take() {
            let mut state = GROWTH.lock().unwrap_or_else(|e| e.into_inner());
            state.pending[i] -= bytes;
            if self.1 {
                // Do not rely on driver accounting immediately reflecting
                // a successful creation. Failed and unused permits refund.
                state.recent[i] = state.recent[i].saturating_add(bytes);
                state.made[i] = state.made[i].saturating_add(bytes);
            } else {
                state.refunded[i] = state.refunded[i].saturating_add(bytes);
            }
        }
    }
}

pub(crate) fn reserve_growth(kind: GrowthKind, size: u64, optional: bool) -> Option<GrowthPermit> {
    if !optional || !unified_growth() { return Some(GrowthPermit(None, false)); }
    let bytes = size.max(1).checked_add(65535)? & !65535;
    let now = crate::host::coarse_ms();
    let mut state = GROWTH.lock().unwrap_or_else(|e| e.into_inner());
    if state.sampled.is_none_or(|t| now.saturating_sub(t) >= 32) {
        state.video = crate::host::host_made().and_then(|h| h.video_memory());
        let status = memory_status();
        state.commit = status.as_ref().map_or(0, |m| m.ullAvailPageFile);
        state.physical = status.as_ref().map(|m| m.ullAvailPhys);
        if let Some(free) = state.physical { note_physical(free); }
        state.sampled = Some(now);
        state.recent = [0; 2];
    }
    let i = kind as usize;
    let charged = [0,1].map(|i| state.pending[i].saturating_add(state.recent[i]));
    // Unknown budgets do not justify a new hard refusal on unsupported hosts;
    // the callers' original admission and allocation paths remain in force.
    let allowed = state.video.is_none_or(|v| growth_fits(kind, bytes, v, state.commit, charged));
    let physical_ok = !physical_growth_on() || kind != GrowthKind::Nonlocal
        || crate::memory_admission::physical_growth_fits(bytes, state.physical, charged[i]);
    if !physical_ok { state.physical_denied += 1; }
    if !allowed || !physical_ok || state.pending[i].checked_add(bytes).is_none() {
        state.denied[i] += 1;
        return None;
    }
    state.allowed[i] += 1;
    state.pending[i] += bytes;
    Some(GrowthPermit(Some((i, bytes)), false))
}

fn log_growth() {
    if !unified_growth() { return; }
    let (allowed, denied, pending, recent, made, refunded, physical_denied) = {
        let mut s = GROWTH.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut s.allowed), std::mem::take(&mut s.denied), s.pending, s.recent,
            std::mem::take(&mut s.made), std::mem::take(&mut s.refunded), std::mem::take(&mut s.physical_denied))
    };
    tracing::info!(local_allowed = allowed[0], local_denied = denied[0],
        nonlocal_allowed = allowed[1], nonlocal_denied = denied[1],
        pending_local_kib = pending[0] >> 10, pending_nonlocal_kib = pending[1] >> 10,
        recent_local_kib = recent[0] >> 10, recent_nonlocal_kib = recent[1] >> 10,
        made_local_kib = made[0] >> 10, made_nonlocal_kib = made[1] >> 10,
        refunded_local_kib = refunded[0] >> 10, refunded_nonlocal_kib = refunded[1] >> 10,
        "stage12 coordinated growth");
    if physical_growth_on() {
        tracing::info!(physical_denied, physical_free_mib = AVAILABLE_PHYSICAL.load(Ordering::Relaxed) >> 20,
            stock_paused = STOCK_PAUSED.load(Ordering::Relaxed), "stage13 physical admission");
    }
}
