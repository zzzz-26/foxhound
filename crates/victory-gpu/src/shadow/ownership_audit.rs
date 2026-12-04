//! Stage 35 diagnostic only. Tracks the last observed published piece for a
//! particular shadow and guest 64 KiB page. A later scheduled upload overlapping
//! that envelope is a candidate round trip, not proof of identical bytes or of
//! CPU visibility requirements. No references to live D3D12 objects are retained.
use std::sync::{Mutex, OnceLock, atomic::{AtomicU64, Ordering}};
use crate::watch::PAGE;

const SHARDS: usize = 64;
const SLOTS: usize = 256;
const HORIZON: u64 = 512;
const MAX_UPLOAD_PAGES: usize = 128;

#[derive(Clone, Copy, Debug)]
struct Publication {
    owner: u64,
    page: usize,
    lo: usize,
    hi: usize,
    fence: u64,
}

static TABLE: OnceLock<Vec<Mutex<Vec<Option<Publication>>>>> = OnceLock::new();
// published pieces/bytes, scheduled ranges/bytes, examined bytes, matches,
// overlapping envelope bytes, collisions, dropped observations, expired,
// capped bytes, same-owner replacements, out-of-order publications.
static COUNTS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_STAGE35_OWNERSHIP_AUDIT"))
}
fn add(index: usize, n: u64) { COUNTS[index].fetch_add(n, Ordering::Relaxed); }
fn slot(owner: u64, page: usize) -> (usize, usize) {
    let mut h = owner.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (page as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    (h as usize & (SHARDS - 1), (h as usize >> 6) & (SLOTS - 1))
}
fn table() -> &'static [Mutex<Vec<Option<Publication>>>] {
    TABLE.get_or_init(|| (0..SHARDS).map(|_| Mutex::new(vec![None; SLOTS])).collect())
}

fn same(p: Publication, owner: u64, page: usize) -> bool {
    p.owner == owner && p.page == page
}
fn intersection(p: Publication, owner: u64, page: usize, lo: usize, hi: usize, send: u64) -> usize {
    if !same(p, owner, page) || send <= p.fence || send - p.fence > HORIZON { return 0; }
    hi.min(p.hi).saturating_sub(lo.max(p.lo))
}

pub(super) fn published(owner: u64, lo: usize, hi: usize, bytes: u64, fence: u64) {
    if lo >= hi || bytes == 0 { return; }
    add(0, 1);
    add(1, bytes);
    // The landing path normally supplies exactly one guest-page piece.
    // Do not invent a multi-page publication from an unexpected range.
    let page = lo / PAGE;
    if (hi - 1) / PAGE != page { add(8, 1); return; }
    let (shard, index) = slot(owner, page);
    let Ok(mut shard) = table()[shard].try_lock() else { add(8, 1); return; };
    if let Some(old) = shard[index] {
        if same(old, owner, page) {
            if old.fence > fence { add(12, 1); return; }
            add(11, 1);
        } else { add(7, 1); }
    }
    shard[index] = Some(Publication { owner, page, lo, hi, fence });
}

pub(super) fn scheduled(owner: u64, lo: usize, hi: usize, send: u64) {
    if lo >= hi { return; }
    add(2, 1);
    add(3, (hi - lo) as u64);
    let mut at = lo;
    for _ in 0..MAX_UPLOAD_PAGES {
        if at >= hi { break; }
        let page = at / PAGE;
        let end = hi.min(at.saturating_add(PAGE - at % PAGE));
        let (shard, index) = slot(owner, page);
        if let Ok(mut shard) = table()[shard].try_lock() {
            add(4, (end - at) as u64);
            if let Some(p) = shard[index].filter(|p| same(*p, owner, page)) {
                let n = intersection(p, owner, page, at, end, send);
                if n > 0 {
                    add(5, 1);
                    add(6, n as u64);
                    // One observation per sampled publication. Deliberately lose
                    // unmatched fragments, rather than count one piece repeatedly.
                    shard[index] = None;
                } else if send.saturating_sub(p.fence) > HORIZON {
                    add(9, 1);
                    shard[index] = None;
                }
            }
        } else { add(8, 1); }
        at = end;
    }
    if at < hi { add(10, (hi - at) as u64); }
}

pub(super) fn log() {
    if !on() { return; }
    let [published_pieces, published_bytes, scheduled_ranges, scheduled_bytes, inspected_bytes, matches,
        envelope_overlap_bytes, collisions, dropped, expired, capped_bytes, replacements, out_of_order] =
        COUNTS.each_ref().map(|n| n.load(Ordering::Relaxed));
    tracing::info!(published_pieces, published_bytes, scheduled_ranges, scheduled_bytes, inspected_bytes,
        matches, envelope_overlap_bytes, collisions, dropped, expired, capped_bytes, replacements, out_of_order,
        "stage35 ownership census (cumulative; publication envelopes vs scheduled uploads)");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage35_ownership_matches_only_the_same_live_identity_and_later_send() {
        let p = Publication { owner: 3, page: 0, lo: 16, hi: 80, fence: 10 };
        assert_eq!(intersection(p, 3, 0, 32, 100, 11), 48);
        assert_eq!(intersection(p, 4, 0, 32, 100, 11), 0);
        assert_eq!(intersection(p, 3, 1, 32, 100, 11), 0);
        assert_eq!(intersection(p, 3, 0, 32, 100, 10), 0);
        assert_eq!(intersection(p, 3, 0, 32, 100, 9), 0);
        assert_eq!(intersection(p, 3, 0, 32, 100, 523), 0);
        assert_eq!(intersection(p, 3, 0, 80, 100, 11), 0);
    }
    #[test]
    fn stage35_ownership_slot_is_bounded() {
        for owner in [1, 99, u64::MAX] {
            for page in [0, 22, usize::MAX] {
                let (s, i) = slot(owner, page);
                assert!(s < SHARDS && i < SLOTS);
            }
        }
    }
}
