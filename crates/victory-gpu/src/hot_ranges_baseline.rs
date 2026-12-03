// Previous pure algorithms, shared by unit tests and standalone benchmark.
use crate::hot_ranges::Range;
pub(crate) fn stale(base: usize, copied: &[u64], first: usize, last: usize, written: &[(usize, u64)]) -> Vec<usize> {
    (first..last).filter(|&page| page >= base).filter(|&page| match copied.get(page - base) {
        None => false,
        Some(0) => true,
        Some(&at) => written.binary_search_by_key(&page, |&(p, _)| p).is_ok_and(|i| written[i].1 > at),
    }).collect()
}
pub(crate) fn joined(mut ranges: Vec<Range>) -> Vec<Range> {
    ranges.sort();
    let mut out: Vec<Range> = Vec::with_capacity(ranges.len());
    for (from, to) in ranges {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}
pub(crate) fn merge(a: Vec<Range>, b: Vec<Range>) -> Vec<Range> {
    joined([a, b].concat())
}
pub(crate) fn overlapping(ranges: &[Range], from: usize, to: usize) -> Vec<Range> {
    let mut busy: Vec<_> = ranges.iter().copied().filter(|&(a, b)| a < to && b > from).collect();
    busy.sort_unstable();
    busy
}
pub(crate) fn outside(from: usize, to: usize, mut skip: Vec<Range>) -> Vec<Range> {
    skip.sort_unstable();
    let mut out = Vec::new();
    let mut at = from;
    for (a, b) in skip {
        if b <= at { continue; }
        if a >= to { break; }
        if a > at { out.push((at, a)); }
        at = at.max(b);
    }
    if at < to { out.push((at, to)); }
    out
}
