//! CPU-only ordered-range helpers. The production paths and standalone
//! benchmark share these implementations. Write-watch entries are unique
//! and ordered by page; pending declarations are ordered by start, but can
//! overlap or nest. Never coalesce the authoritative pending declarations.

pub(crate) type Range = (usize, usize);

/// Cursor for nondecreasing page queries. Usually just one comparison; for
/// large gaps skip a prefix with binary search rather than scanning it all.
/// A missing entry has generation zero, as in Memory::bring's old lookup.
pub(crate) struct PageWrites<'a> {
    remaining: &'a [(usize, u64)],
}

impl<'a> PageWrites<'a> {
    pub(crate) fn new(written: &'a [(usize, u64)]) -> Self {
        Self { remaining: written }
    }

    #[inline]
    pub(crate) fn at(&mut self, page: usize) -> u64 {
        if self.remaining.first().is_some_and(|&(p, _)| p < page) {
            // A sparse query can jump past many entries. Preserve the dense
            // linear fast path while bounding work for large jumps.
            if self.remaining.get(7).is_some_and(|&(p, _)| p < page) {
                let skip = self.remaining.partition_point(|&(p, _)| p < page);
                self.remaining = &self.remaining[skip..];
            } else {
                while self.remaining.first().is_some_and(|&(p, _)| p < page) {
                    self.remaining = &self.remaining[1..];
                }
            }
        }
        match self.remaining.first() {
            Some(&(p, generation)) if p == page => generation,
            _ => 0,
        }
    }
}

/// `first..last` are page numbers, not byte addresses. Pages outside the
/// copy are ignored. A never-copied page is stale even without a write.
/// The iterator can be collected or stopped after the first stale page.
pub(crate) fn stale_pages<'a>(
    base: usize,
    copied: &'a [u64],
    first: usize,
    last: usize,
    written: &'a [(usize, u64)],
) -> impl Iterator<Item = usize> + 'a {
    let first = first.max(base);
    let last = last.min(base.saturating_add(copied.len()));
    let mut writes = PageWrites::new(written);
    (first..last).filter(move |&page| {
        let at = copied[page - base];
        at == 0 || writes.at(page) > at
    })
}

/// Select the collection algorithm using the first benchmark's workload
/// results. These conservative thresholds are provisional; the standalone
/// benchmark must measure this exact dispatcher, including fallback costs.
/// The early-exit existence path intentionally does not use this policy.
#[inline]
fn use_ordered_collection(pages: usize, journal_entries: usize) -> bool {
    pages >= 32 && journal_entries != 0
        && (journal_entries >= pages.div_ceil(8)
            || (pages >= 1024 && journal_entries >= 16))
}

pub(crate) fn collect_stale_pages(
    base: usize,
    copied: &[u64],
    first: usize,
    last: usize,
    written: &[(usize, u64)],
) -> Vec<usize> {
    let pages = last.min(base.saturating_add(copied.len()))
        .saturating_sub(first.max(base));
    if use_ordered_collection(pages, written.len()) {
        stale_pages(base, copied, first, last, written).collect()
    } else {
        // Keep the original collector for empty journals, tiny ranges and
        // small/medium sparse workloads. In particular a zero generation
        // is stale even if the journal has no entry for that page.
        (first..last).filter(|&page| page >= base)
            .filter(|&page| match copied.get(page - base) {
                None => false,
                Some(0) => true,
                Some(&at) => written.binary_search_by_key(&page, |&(p, _)| p)
                    .is_ok_and(|i| written[i].1 > at),
            }).collect()
    }
}

/// Collect all stale pages by merging the copy's stamps with the sorted,
/// unique journal. Keep the original lookup for very small journals, where
/// the merge loop regressed even on long copy ranges in the handoff data.
pub(crate) fn collect_stale_pages_merge(
    base: usize,
    copied: &[u64],
    first: usize,
    last: usize,
    written: &[(usize, u64)],
) -> Vec<usize> {
    let first = first.max(base);
    let last = last.min(base.saturating_add(copied.len()));
    if first >= last {
        return Vec::new();
    }
    if written.len() <= 4 {
        return collect_stale_pages(base, copied, first, last, written);
    }
    let mut journal = written.partition_point(|&(page, _)| page < first);
    let mut stale = Vec::new();
    for (page, &generation) in (first..last).zip(&copied[first - base..last - base]) {
        while journal < written.len() && written[journal].0 < page {
            journal += 1;
        }
        if generation == 0
            || (journal < written.len() && written[journal].0 == page && written[journal].1 > generation)
        {
            stale.push(page);
        }
    }
    stale
}

/// The starts are sorted. Ends need not be sorted (nested ranges are valid).
/// Stop at the first start outside the query; never search by end here.
pub(crate) fn overlapping(ranges: &[Range], from: usize, to: usize) -> Vec<Range> {
    ranges.iter().copied().take_while(|&(a, _)| a < to)
        .filter(|&(_, b)| b > from).collect()
}

/// Coalesce a derived range list in its own allocation. Starts must be
/// ordered, but equal starts need not be ordered by end.
pub(crate) fn coalesce_sorted(mut ranges: Vec<Range>) -> Vec<Range> {
    let mut used = 0;
    for i in 0..ranges.len() {
        let (from, to) = ranges[i];
        if used != 0 && from <= ranges[used - 1].1 {
            ranges[used - 1].1 = ranges[used - 1].1.max(to);
        } else {
            ranges[used] = (from, to);
            used += 1;
        }
    }
    ranges.truncate(used);
    ranges
}

/// Both inputs are ordered and already coalesced (including touching
/// intervals). Merge directly, without concatenating and sorting again.
pub(crate) fn merge_joined(mut a: Vec<Range>, mut b: Vec<Range>) -> Vec<Range> {
    if a.is_empty() { return b; }
    if b.is_empty() { return a; }
    // Common case: successive uploads cover increasing address ranges.
    if a.last().unwrap().1 < b[0].0 {
        a.append(&mut b);
        return a;
    }
    if b.last().unwrap().1 < a[0].0 {
        b.append(&mut a);
        return b;
    }
    let mut out: Vec<Range> = Vec::with_capacity(a.len() + b.len());
    let mut i = 0;
    let mut j = 0;
    while i < a.len() || j < b.len() {
        let (from, to) = if j == b.len() || (i < a.len() && a[i].0 <= b[j].0) {
            let r = a[i]; i += 1; r
        } else {
            let r = b[j]; j += 1; r
        };
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hot_ranges_baseline as baseline, write_ranges::uncovered};

    fn next(seed: &mut u64, n: usize) -> usize {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((*seed >> 32) as usize) % n
    }

    #[test]
    fn stage21_merge_matches_reference_at_clipped_boundaries() {
        let mut seed = 12u64;
        for base in [0, 80, usize::MAX - 40] {
            for _ in 0..1000 {
                let copied: Vec<_> = (0..next(&mut seed, 73)).map(|_| next(&mut seed, 8) as u64).collect();
                let written: Vec<_> = (base.saturating_sub(7)..base.saturating_add(88))
                    .filter_map(|page| (next(&mut seed, 5) == 0).then(|| (page, next(&mut seed, 16) as u64)))
                    .collect();
                let first = base.saturating_sub(10).saturating_add(next(&mut seed, 100));
                let last = base.saturating_sub(10).saturating_add(next(&mut seed, 100));
                let expected: Vec<_> = copied.iter().enumerate().filter_map(|(index, &stamp)| {
                    let page = base.checked_add(index)?;
                    (first <= page && page < last && (stamp == 0
                        || written.iter().any(|&(p, write)| p == page && write > stamp))).then_some(page)
                }).collect();
                assert_eq!(collect_stale_pages_merge(base, &copied, first, last, &written), expected);
            }
        }
    }

    #[test]
    #[ignore = "CPU comparison; run optimized with --ignored --nocapture"]
    fn stage21_merge_cpu_bench() {
        use std::{hint::black_box, time::Instant};
        const BASE: usize = 4096;
        for pages in [16, 128, 1024, 8192] {
            let copied: Vec<_> = (0..pages).map(|i| if i % 71 == 0 { 0 } else { 4 }).collect();
            for entries in [0, 1, 2, 4, 8, 16, pages] {
                for external in [0, 4096] {
                    let actual = entries.min(pages);
                    let written: Vec<_> = ((BASE - external)..BASE)
                        .chain((0..actual).map(|i| BASE + i * pages / actual.max(1)))
                        .chain(BASE + pages..BASE + pages + external)
                        .map(|i| (i, 7)).collect();
                    for pair in 0..5 {
                        let mut elapsed = [0.0; 2];
                        for merge in [pair % 2 == 1, pair % 2 == 0] {
                            let collect = if merge { collect_stale_pages_merge } else { collect_stale_pages };
                            let rounds = 131072 / pages;
                            let start = Instant::now();
                            for _ in 0..rounds {
                                black_box(collect(BASE, black_box(&copied), BASE - 1, BASE + pages, black_box(&written)));
                            }
                            elapsed[usize::from(merge)] = start.elapsed().as_nanos() as f64 / rounds as f64;
                        }
                        println!("stage21_csv,merge,{pages},{entries}:{external},{pair},{:.3},{:.3}", elapsed[0], elapsed[1]);
                    }
                }
            }
        }
    }

    #[test]
    fn never_copied_and_boundaries() {
        let copied = [5, 0, 5, 5];
        let written = [(2, 999), (10, 5), (12, 6), (13, 4), (14, 99)];
        assert_eq!(stale_pages(10, &copied, 0, 100, &written).collect::<Vec<_>>(), [11, 12]);
        assert_eq!(stale_pages(10, &copied, 11, 12, &[]).next(), Some(11));
        assert_eq!(stale_pages(10, &copied, 12, 12, &written).next(), None);
        assert_eq!(stale_pages(10, &[], 0, 100, &written).next(), None);
    }

    #[test]
    fn page_cursor_matches_binary_search_with_sparse_queries() {
        let written: Vec<_> = (0..4096).map(|i| (i * 3, i as u64 + 1)).collect();
        let mut cursor = PageWrites::new(&written);
        for page in [0, 0, 1, 2, 3, 24, 100, 4096, 4096, 12000, 20000] {
            let expected = written.binary_search_by_key(&page, |w| w.0).map_or(0, |i| written[i].1);
            assert_eq!(cursor.at(page), expected);
        }
    }

    #[test]
    fn collection_policy_matches_benchmarked_workload_classes() {
        for n in [8, 32, 256, 1024, 8192] {
            assert!(!use_ordered_collection(n, 0));
            assert_eq!(use_ordered_collection(n, n), n >= 32);
            assert_eq!(use_ordered_collection(n, n.div_ceil(64)), n >= 1024);
        }
        assert!(!use_ordered_collection(0, 100));
    }

    #[test]
    fn collection_dispatch_matches_original_large_and_sparse() {
        let base = 100;
        for n in [8, 31, 32, 255, 256, 1023, 1024, 8192] {
            let copied: Vec<_> = (0..n).map(|i| if i % 113 == 0 { 0 } else { 5 }).collect();
            for stride in [1, 8, 64, 128, n + 1] {
                let written: Vec<_> = (0..n).step_by(stride)
                    .map(|i| (base + i, if i % 3 == 0 { 6 } else { 4 })).collect();
                for (first, last) in [(0, base + n + 2), (base, base + n), (base + n/2, base+n), (base, base)] {
                    assert_eq!(collect_stale_pages(base, &copied, first, last, &written),
                        baseline::stale(base, &copied, first, last, &written));
                }
            }
            assert_eq!(collect_stale_pages(base, &copied, base, base+n, &[]),
                baseline::stale(base, &copied, base, base+n, &[]));
        }
    }

    #[test]
    fn randomized_stale_matches_original() {
        let mut seed = 173;
        for _ in 0..4000 {
            let base = next(&mut seed, 80);
            let n = next(&mut seed, 160);
            let copied: Vec<_> = (0..n).map(|_| next(&mut seed, 12) as u64).collect();
            let written: Vec<_> = (0..240).filter_map(|p| {
                (next(&mut seed, 4) == 0).then(|| (p, next(&mut seed, 15) as u64 + 1))
            }).collect();
            let a = next(&mut seed, 260);
            let b = a + next(&mut seed, 260);
            let old = baseline::stale(base, &copied, a, b, &written);
            assert_eq!(stale_pages(base, &copied, a, b, &written).collect::<Vec<_>>(), old);
            assert_eq!(collect_stale_pages(base, &copied, a, b, &written), old);
            assert_eq!(stale_pages(base, &copied, a, b, &written).next(), old.first().copied());
        }
    }

    #[test]
    fn randomized_range_algorithms_match_original() {
        let mut seed = 921;
        for _ in 0..4000 {
            let mut input = Vec::new();
            let mut other = Vec::new();
            let n = next(&mut seed, 80);
            for _ in 0..n {
                let a = next(&mut seed, 512);
                let r = (a, a + 1 + next(&mut seed, 20));
                if next(&mut seed, 2) == 0 { input.push(r); } else { other.push(r); }
            }
            input.sort_unstable();
            other.sort_unstable();
            let a = baseline::joined(input.clone());
            let b = baseline::joined(other.clone());
            assert_eq!(coalesce_sorted(input.clone()), a);
            assert_eq!(merge_joined(a.clone(), b.clone()), baseline::merge(a, b));
            let from = next(&mut seed, 512);
            let to = from + 1 + next(&mut seed, 512);
            assert_eq!(overlapping(&input, from, to), baseline::overlapping(&input, from, to));
            assert_eq!(uncovered(from, to, input.iter().copied()), baseline::outside(from, to, baseline::overlapping(&input, from, to)));
            // Clipping equal starts may reverse their end order. Coalescing
            // requires only start order, so it must still match the old sort.
            let clipped: Vec<_> = overlapping(&input, from, to).into_iter().map(|(a,b)| (a.max(from), b.min(to))).collect();
            assert_eq!(coalesce_sorted(clipped.clone()), baseline::joined(clipped));
        }
    }

    #[test]
    fn nested_intervals_and_touching_merges() {
        let input = [(0, 100), (1, 2), (4, 5), (110, 120)];
        assert_eq!(overlapping(&input, 50, 80), [(0, 100)]);
        assert!(uncovered(50, 80, input).is_empty());
        assert_eq!(merge_joined(vec![(0, 4), (10, 15)], vec![(4, 10), (15, 20)]), [(0, 20)]);
        assert_eq!(merge_joined(vec![(5, 8)], vec![(0, 1)]), [(0, 1), (5, 8)]);
        assert_eq!(merge_joined(vec![], vec![(1, 2)]), [(1, 2)]);
    }
}
