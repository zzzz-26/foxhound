//! Stage 24 CPU-only retirement helpers and opt-in measurements.
use super::*;

fn enabled(flag: &'static OnceLock<bool>, name: &str) -> bool {
    *flag.get_or_init(|| crate::switch::on(name))
}
pub(super) fn indexed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled(&ON, "VICTORY_STAGE24_RELAY_INDEX")
}
pub(super) fn batched_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled(&ON, "VICTORY_STAGE24_TABLE_BATCH")
}
fn stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled(&ON, "VICTORY_STAGE24_RELAY_STATS")
}
// Sorted unique flagged (backing identity, piece) pairs. Return just the
// candidates in a range; avoid a binary search for every unflagged piece.
pub(super) fn flagged_in_range(flags: &[(usize, u32)], copy: usize, first: u32, count: u32) -> &[(usize, u32)] {
    let from = flags.partition_point(|&(c, p)| (c, p) < (copy, first));
    let tail = &flags[from..];
    let end = u64::from(first) + u64::from(count);
    let n = tail.partition_point(|&(c, p)| c == copy && u64::from(p) < end);
    &tail[..n]
}

pub(super) const READBACK: usize = 0;
pub(super) const TIMESTAMPS: usize = 1;
pub(super) const CARD_DONE: usize = 2;
pub(super) const OWN_DONE: usize = 3;
pub(super) const TABLES: usize = 4;
pub(super) const BURY: usize = 5;
pub(super) const PUBLISH: usize = 6;
pub(super) const RECYCLE: usize = 7;
pub(super) const LOG: usize = 8;
pub(super) const RESET_ALLOCATOR: usize = 9;
pub(super) const RESET_LIST: usize = 10;
pub(super) const RESET_REFRESH: usize = 11;
pub(super) const RESET_BOOKS: usize = 12;
pub(super) const RESET_SCRATCH: usize = 13;
pub(super) const READ_TEXTURE: usize = 14;
pub(super) const READ_LINEAR: usize = 15;
pub(super) const READ_TILE: usize = 16;
pub(super) const READ_OLD: usize = 17;
pub(super) const READ_WRITE: usize = 18;
const N: usize = 19;

pub(super) fn detailed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled(&ON, "VICTORY_STAGE24B_DETAIL")
}

pub(super) fn detail<T>(kind: usize, f: impl FnOnce() -> T) -> T {
    let began = detail_start();
    let result = f();
    detail_end(kind, began);
    result
}

pub(super) fn detail_start() -> Option<std::time::Instant> {
    detailed().then(std::time::Instant::now)
}
pub(super) fn detail_end(kind: usize, began: Option<std::time::Instant>) {
    if let Some(began) = began {
        let us = began.elapsed().as_micros() as u64;
        record(kind, us);
    }
}
// Each recording thread normally uses a different cache-line-aligned
// shard. Threads beyond the fixed bound share shards, never lose samples.
// No thread-owned data is dropped on thread exit. Interval boundaries remain
// approximate, just as with the original independent atomic exchanges.
const SHARDS_N: usize = 32;
#[repr(align(128))]
struct Shard {
    total: [AtomicU64; N],
    max: [AtomicU64; N],
    count: [AtomicU64; N],
}
impl Shard {
    const fn new() -> Self {
        Self {
            total: [const { AtomicU64::new(0) }; N],
            max: [const { AtomicU64::new(0) }; N],
            count: [const { AtomicU64::new(0) }; N],
        }
    }
    fn add(&self, kind: usize, us: u64) {
        self.total[kind].fetch_add(us, Ordering::Relaxed);
        self.max[kind].fetch_max(us, Ordering::Relaxed);
        self.count[kind].fetch_add(1, Ordering::Relaxed);
    }
}
static SHARDS: [Shard; SHARDS_N] = [const { Shard::new() }; SHARDS_N];
static NEXT_SHARD: AtomicU64 = AtomicU64::new(0);
std::thread_local! {
    static SHARD_INDEX: usize = NEXT_SHARD.fetch_add(1, Ordering::Relaxed) as usize % SHARDS_N;
}
fn sharded() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled(&ON, "VICTORY_STAGE25_STATS_SHARDED")
}
#[inline]
fn record(kind: usize, us: u64) {
    let slot = if sharded() { SHARD_INDEX.with(|slot| *slot) } else { 0 };
    SHARDS[slot].add(kind, us);
}
fn take(shards: &[Shard], kind: usize) -> (u64, u64, u64) {
    let (mut total, mut max, mut calls) = (0u64, 0u64, 0u64);
    for shard in shards {
        total += shard.total[kind].swap(0, Ordering::Relaxed);
        max = max.max(shard.max[kind].swap(0, Ordering::Relaxed));
        calls += shard.count[kind].swap(0, Ordering::Relaxed);
    }
    (total, max, calls)
}

#[inline]
pub(super) fn timed<T>(kind: usize, f: impl FnOnce() -> T) -> T {
    if !stats() { return f(); }
    let began = std::time::Instant::now();
    let result = f();
    let us = began.elapsed().as_micros() as u64;
    record(kind, us);
    result
}
pub(super) fn line(frames: f64) {
    if stats() || detailed() {
        for (i, phase) in ["guest_readbacks", "pipeline_timestamps", "card_plan_retire", "own_list_retire", "descriptor_tables", "bury", "publish_line", "helper_recycle", "driver_messages", "allocator_reset", "list_reset", "allocator_refresh", "reset_books", "reset_scratch", "readback_texture", "readback_linear", "readback_tile", "readback_old_bytes", "readback_publish"].into_iter().enumerate() {
            let (total, max, calls) = take(&SHARDS[..if sharded() { SHARDS_N } else { 1 }], i);
            if calls != 0 {
                tracing::info!(phase, calls, ms_per_frame = total as f64 / frames.max(1.0) / 1000.0, max_call_ms = max as f64 / 1000.0, "stage24 retirement timing");
            }
        }
    }
    if crate::list::stage24_idle_pressure() {
        let trimmed = 0u64;
        let idle = PRELUDES.lock().unwrap_or_else(|e| e.into_inner()).len();
        tracing::info!(trimmed, idle, "stage24 idle prelude pool");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage25_shards_sum_counts_and_max() {
        let shards = [Shard::new(), Shard::new()];
        std::thread::scope(|scope| {
            for (i, shard) in shards.iter().enumerate() {
                scope.spawn(move || {
                    for n in 1..=1000 { shard.add(RESET_BOOKS, n + i as u64); }
                });
            }
        });
        assert_eq!(take(&shards, RESET_BOOKS), (1_002_000, 1001, 2000));
        assert_eq!(take(&shards, RESET_BOOKS), (0, 0, 0));
    }
    #[test]
    fn stage24_flagged_index_matches_per_piece_search() {
        let mut seed = 13u64;
        for _ in 0..512 {
            let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); (seed >> 32) as u32 };
            let mut flags = Vec::new();
            let mut ranges = Vec::new();
            for _ in 0..32 {
                let copy = (next() % 4) as usize;
                let first = next() % 128;
                let count = next() % 64;
                ranges.push((copy, first, count));
                for p in first..first + count {
                    flags.push((copy, p, next() % 13 == 0));
                }
            }
            let flags = super::super::flagged_pieces(&flags);
            for (copy, first, count) in ranges {
                let old: Vec<_> = (first..first + count).filter(|&p| flags.binary_search(&(copy, p)).is_ok()).map(|p| (copy, p)).collect();
                assert_eq!(flagged_in_range(&flags, copy, first, count), old.as_slice());
            }
        }
        assert_eq!(flagged_in_range(&[(1, u32::MAX), (2, 0)], 1, u32::MAX, 1), &[(1, u32::MAX)]);
    }
}
