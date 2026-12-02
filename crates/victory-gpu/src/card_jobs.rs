//! Compare-result slots within one submission, one copy and one hash mode.
//! Declared byte ranges retain their identities; only identical whole-piece
//! comparisons share results. Never reuse slots across submissions.
#[derive(Default)]
pub(crate) struct Slots {
    last: Option<(u32, u32, u32)>, // first piece, exclusive end, first result slot
}

impl Slots {
    /// Returns (first result slot, already covered prefix). On capacity
    /// failure the caller fetches the original byte range as before.
    pub(crate) fn reserve(&mut self, next: &mut u32, cap: u32, first: u32, pieces: u32, share: bool) -> Option<(u32, u32)> {
        let end = first.checked_add(pieces)?;
        let overlap = if share {
            self.last.filter(|&(a, b, slot)| first >= a && first < b && slot.checked_add(b - a) == Some(*next))
                .map_or(0, |(_, b, _)| (b - first).min(pieces))
        } else { 0 };
        let slot = if overlap == 0 { *next } else {
            let (a, _, slot) = self.last?;
            slot.checked_add(first - a)?
        };
        let after = next.checked_add(pieces - overlap)?;
        if after > cap {
            self.last = None;
            return None;
        }
        // A contained span must not shrink the prior covered window.
        if overlap != pieces || self.last.is_none() {
            self.last = Some((first, end, slot));
        }
        *next = after;
        Some((slot, overlap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_slots_are_exact_and_capacity_is_bounded() {
        let mut next = 19;
        let mut s = Slots::default();
        assert_eq!(s.reserve(&mut next, 40, 2, 5, true), Some((19, 0)));
        assert_eq!(s.reserve(&mut next, 40, 6, 3, true), Some((23, 1)));
        assert_eq!(s.reserve(&mut next, 40, 7, 1, true), Some((24, 1)));
        assert_eq!(s.reserve(&mut next, 40, 8, 4, true), Some((25, 1)));
        assert_eq!(next, 29);
        assert_eq!(s.reserve(&mut next, 40, 11, 20, true), None);
        assert_eq!(next, 29);
        assert_eq!(s.reserve(&mut next, 40, 11, 1, true), Some((29, 0)));
        let mut other = Slots::default();
        assert_eq!(other.reserve(&mut next, 40, 11, 1, true), Some((30, 0)));
        assert_eq!(other.reserve(&mut next, 40, 11, 1, false), Some((31, 0)));
    }
    #[test]
    fn randomized_slots_match_piece_identity() {
        let mut seed = 19u64;
        for _ in 0..1000 {
            let mut slots = Slots::default();
            let mut next = 0u32;
            let mut first = 0u32;
            let mut jobs = Vec::<u32>::new();
            for _ in 0..128 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                first += ((seed >> 32) % 4) as u32;
                let pieces = 1 + ((seed >> 40) % 8) as u32;
                let (at, prefix) = slots.reserve(&mut next, u32::MAX, first, pieces, true).unwrap();
                jobs.extend(first + prefix..first + pieces);
                assert_eq!(jobs.len(), next as usize);
                assert_eq!(&jobs[at as usize..(at + pieces) as usize], &(first..first + pieces).collect::<Vec<_>>());
            }
        }
    }
}
