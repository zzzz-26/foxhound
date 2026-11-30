//! Snapshot only the bytes not already declared by an in-flight writer.
//! Input ranges are ordered by start, but may overlap or nest. Keep their
//! identities in Shadow::pending: the flight counter retires exact ranges.

pub(crate) fn uncovered(from: usize, to: usize, ranges: impl IntoIterator<Item = (usize, usize)>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = from;
    for (a, b) in ranges {
        if at >= to || a >= to { break; }
        if b <= at { continue; }
        if a > at { out.push((at, a)); }
        at = at.max(b);
    }
    if at < to { out.push((at, to)); }
    out
}

/// Retire exact declarations, not their union: overlapping flights remain live.
/// Pending is sorted; callers may supply completion ranges in any order.
pub(crate) fn retire(pending: &mut Vec<(usize, usize)>, completed: &[(usize, usize)]) {
    if pending.is_empty() || completed.is_empty() { return; }
    let sorted;
    let completed = if completed.is_sorted() {
        completed
    } else {
        sorted = { let mut v = completed.to_vec(); v.sort_unstable(); v };
        &sorted
    };
    let mut at = 0;
    pending.retain(|range| {
        while at < completed.len() && completed[at] < *range { at += 1; }
        at == completed.len() || completed[at] != *range
    });
}

/// Build the exact union in one allocation, reusing the sorted input's slots.
#[cfg(test)]
pub(crate) fn merged(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = ranges.to_vec();
    if !out.is_sorted() { out.sort_unstable(); }
    let mut used = 0;
    for i in 0..out.len() {
        let (from, to) = out[i];
        if used > 0 && from <= out[used - 1].1 {
            out[used - 1].1 = out[used - 1].1.max(to);
        } else {
            out[used] = (from, to);
            used += 1;
        }
    }
    out.truncate(used);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_and_union_match_independent_oracles() {
        let mut seed = 41u64;
        for _ in 0..2000 {
            let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); (seed >> 32) as usize % 128 };
            let mut pending = Vec::new();
            let mut done = Vec::new();
            for _ in 0..64 {
                let (a,b) = (next(),next());
                let r = (a.min(b),a.max(b)+1);
                pending.push(r);
                if next() % 2 == 0 { done.push(r); }
            }
            pending.sort_unstable();
            let expected: Vec<_> = pending.iter().copied().filter(|r| !done.contains(r)).collect();
            let spans = merged(&pending);
            for byte in 0..130 {
                assert_eq!(pending.iter().any(|&(a,b)| a <= byte && byte < b), spans.iter().any(|&(a,b)| a <= byte && byte < b));
            }
            assert!(spans.windows(2).all(|w| w[0].1 < w[1].0));
            retire(&mut pending, &done);
            assert_eq!(pending, expected);
        }
        let mut pending = vec![(0,10),(0,20),(5,15)];
        retire(&mut pending, &[(0,10),(0,10)]);
        assert_eq!(pending, [(0,20),(5,15)]);
        retire(&mut pending, &[]);
        assert_eq!(pending.len(),2);
    }

    #[test]
    #[ignore = "synthetic CPU benchmark, not gameplay FPS"]
    fn benchmark_retirement() {
        use std::{hint::black_box, time::Instant};
        for n in [256,1024,4096] {
            let all: Vec<_> = (0..n).map(|i| (i*4,i*4+2)).collect();
            let done: Vec<_> = all.iter().step_by(2).copied().rev().collect();
            let start=Instant::now();
            for _ in 0..100 { let mut p=black_box(all.clone()); p.retain(|r| !black_box(&done).contains(r)); black_box(p); }
            let old=start.elapsed();
            let start=Instant::now();
            for _ in 0..100 { let mut p=black_box(all.clone()); retire(&mut p,black_box(&done)); black_box(p); }
            eprintln!("{n} pending ranges, 100 retirements: original {old:?}, sorted {:?}",start.elapsed());
        }
    }

    // The old implementation is an independent oracle for preimage coverage.
    fn original(from: usize, to: usize, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let mut parts = vec![(from, to)];
        for &(a, e) in ranges {
            let mut rest = Vec::with_capacity(parts.len() + 1);
            for (from, to) in parts {
                if e <= from || a >= to { rest.push((from, to)); continue; }
                if from < a { rest.push((from, a)); }
                if e < to { rest.push((e, to)); }
            }
            parts = rest;
        }
        parts.retain(|&(a,b)| a < b);
        parts
    }

    #[test]
    fn uncovered_matches_byte_oracle_with_overlaps_and_clipping() {
        let mut state = 17u64;
        for _ in 0..2000 {
            let mut next = || { state = state.wrapping_mul(6364136223846793005).wrapping_add(1); (state >> 32) as usize % 257 };
            let (a, b) = (next(), next());
            let (from, to) = (a.min(b), a.max(b));
            let mut ranges = Vec::new();
            for _ in 0..32 {
                let (a,b) = (next(), next());
                if a != b { ranges.push((a.min(b), a.max(b))); }
            }
            let expected: Vec<_> = (from..to).filter(|&i| !ranges.iter().any(|&(a,b)| a <= i && i < b)).collect();
            let old = original(from, to, &ranges);
            ranges.sort_unstable();
            let actual = uncovered(from, to, ranges.iter().copied());
            assert_eq!(actual, old);
            assert_eq!(actual.iter().flat_map(|&(a,b)| a..b).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn overlapping_declarations_retire_individually() {
        let mut pending = vec![(10,30), (20,40), (50,60)];
        assert_eq!(uncovered(0, 70, pending.iter().copied()), vec![(0,10),(40,50),(60,70)]);
        pending.retain(|r| *r != (10,30));
        assert_eq!(uncovered(0, 70, pending.iter().copied()), vec![(0,20),(40,50),(60,70)]);
        assert!(pending.binary_search(&(20,40)).is_ok());
    }

    #[test]
    fn empty_nested_touching_and_outside_ranges() {
        assert!(uncovered(7, 7, []).is_empty());
        assert_eq!(uncovered(10, 50, [(0,10),(50,60)]), vec![(10,50)]);
        assert_eq!(uncovered(10, 50, [(0,12),(30,35),(34,40),(48,99)]), vec![(12,30),(40,48)]);
        assert!(uncovered(10, 50, [(0,99),(20,30)]).is_empty());
    }

    #[test]
    #[ignore = "synthetic CPU comparison, not a gameplay FPS benchmark"]
    fn benchmark_snapshot_range_subtraction() {
        use std::{hint::black_box, time::Instant};
        for count in [32, 256, 1024] {
            let ranges: Vec<_> = (0..count).map(|i| (i*4, i*4+2)).collect();
            let repeats = 200;
            let begin = Instant::now();
            for _ in 0..repeats { black_box(original(0, black_box(count*4), black_box(&ranges))); }
            let old = begin.elapsed();
            let begin = Instant::now();
            for _ in 0..repeats { black_box(uncovered(0, black_box(count*4), black_box(&ranges).iter().copied())); }
            eprintln!("{count} disjoint declarations, {repeats} iterations: old {old:?}, sorted {:?}", begin.elapsed());
        }
    }
}
