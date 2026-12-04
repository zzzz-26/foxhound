//! CPU bookkeeping for independently retired contiguous compare-result and
//! upload-job leases. The caller holds CARD_WORK from gap selection through
//! recording and claim, and releases only at card_done after landing.
//! This does not allocate GPU memory, change slot identities or move live data.

#[derive(Default)]
pub(super) struct Arena {
    live: Vec<(u32, u32)>, // sorted disjoint nonempty half-open ranges
}

impl Arena {
    pub(super) fn largest_gap(&self, capacity: u32) -> (u32, u32) {
        let mut best = (0, 0);
        let mut end = 0;
        for &(a, b) in &self.live {
            if a - end > best.1 - best.0 { best = (end, a); }
            end = b;
        }
        if capacity - end > best.1 - best.0 { best = (end, capacity); }
        best
    }

    pub(super) fn claim(&mut self, range: (u32, u32), capacity: u32) {
        let (a, b) = range;
        assert!(a <= b && b <= capacity, "compare arena lease outside capacity");
        if a == b { return; }
        let i = self.live.partition_point(|r| r.0 < a);
        assert!(i == 0 || self.live[i - 1].1 <= a, "overlapping compare arena lease");
        assert!(i == self.live.len() || b <= self.live[i].0, "overlapping compare arena lease");
        self.live.insert(i, range);
    }

    pub(super) fn release(&mut self, range: (u32, u32)) {
        if range.0 == range.1 { return; }
        let i = self.live.binary_search(&range).expect("unknown compare arena lease");
        self.live.remove(i);
    }

    pub(super) fn live(&self) -> u32 {
        self.live.iter().map(|&(a, b)| b - a).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage25_arena_reuses_holes_before_all_plans_retire() {
        let mut a = Arena::default();
        a.claim((0, 40), 100);
        a.claim((40, 75), 100);
        assert_eq!(a.largest_gap(100), (75, 100));
        a.release((0, 40));
        assert_eq!(a.largest_gap(100), (0, 40));
        a.claim((0, 31), 100);
        a.release((40, 75));
        assert_eq!(a.largest_gap(100), (31, 100));
        a.release((0, 31));
        assert_eq!(a.largest_gap(100), (0, 100));
    }
    #[test]
    fn stage25_arena_random_out_of_order_retirement_matches_bitmap() {
        let mut seed = 981u64;
        let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); (seed >> 32) as usize };
        for cap in [1, 7, 64, 257, 1024] {
            let mut arena = Arena::default();
            let mut ranges: Vec<(u32, u32)> = Vec::new();
            let mut occupied = vec![false; cap];
            for _ in 0..20000 {
                let (a, b) = arena.largest_gap(cap as u32);
                let max_gap = occupied.split(|v| *v).map(|r| r.len()).max().unwrap_or(0);
                assert_eq!((b - a) as usize, max_gap);
                assert_eq!(arena.live() as usize, occupied.iter().filter(|&&v| v).count());
                if !ranges.is_empty() && (next() % 3 == 0 || a == b) {
                    let index = next() % ranges.len();
                    let range = ranges.swap_remove(index);
                    arena.release(range);
                    occupied[range.0 as usize..range.1 as usize].fill(false);
                } else if a < b {
                    let n = 1 + (next() % (b - a) as usize) as u32;
                    assert!(occupied[a as usize..(a + n) as usize].iter().all(|v| !*v));
                    arena.claim((a, a + n), cap as u32);
                    occupied[a as usize..(a + n) as usize].fill(true);
                    ranges.push((a, a + n));
                }
            }
        }
    }
    #[test]
    #[should_panic(expected = "overlapping compare arena lease")]
    fn stage25_arena_rejects_overlap() {
        let mut a = Arena::default();
        a.claim((8, 16), 32);
        a.claim((4, 12), 32);
    }
}
