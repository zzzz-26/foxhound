//! Isolated CPU microbenchmarks, using the production helpers and original
//! algorithms. No GPU, journal lock, copying, or gameplay FPS measurements.
//! rustc --edition=2024 -O scripts/bench/hot_ranges.rs -o target/hot-ranges.exe
#[path = "../../crates/victory-gpu/src/hot_ranges.rs"]
mod hot_ranges;
#[path = "../../crates/victory-gpu/src/hot_ranges_baseline.rs"]
mod hot_ranges_baseline;
#[path = "../../crates/victory-gpu/src/write_ranges.rs"]
mod write_ranges;
use hot_ranges::{PageWrites, Range, collect_stale_pages, coalesce_sorted, merge_joined, overlapping, stale_pages};
use hot_ranges_baseline as old;
use std::{hint::black_box, time::Instant};

fn measure(f: &mut impl FnMut(), iterations: usize) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations { f(); }
    start.elapsed().as_secs_f64() * 1e9 / iterations as f64
}

fn compare(name: &str, n: usize, iterations: usize, mut baseline: impl FnMut(), mut optimized: impl FnMut()) {
    // Warm up, alternate order, and report the median of 11 paired samples.
    for _ in 0..iterations.min(128) { baseline(); optimized(); }
    let mut a = Vec::new();
    let mut b = Vec::new();
    for i in 0..11 {
        if i % 2 == 0 {
            a.push(measure(&mut baseline, iterations));
            b.push(measure(&mut optimized, iterations));
        } else {
            b.push(measure(&mut optimized, iterations));
            a.push(measure(&mut baseline, iterations));
        }
    }
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    println!("{name},{n},{iterations},{:.3},{:.3},{:.4}", a[5], b[5], a[5] / b[5]);
}

fn stale_case(name: &str, copied: &[u64], written: &[(usize, u64)], iterations: usize) {
    let n = copied.len();
    let base = 100;
    let end = base + n;
    let expected = old::stale(base, copied, base, end, written);
    assert_eq!(collect_stale_pages(base, copied, base, end, written), expected);
    assert_eq!(stale_pages(base, copied, base, end, written).next().is_some(), !expected.is_empty());
    compare(&format!("stale-collect-{name}"), n, iterations,
        || { black_box(old::stale(black_box(base), black_box(copied), base + black_box(0), black_box(end), black_box(written))); },
        || { black_box(collect_stale_pages(black_box(base), black_box(copied), base + black_box(0), black_box(end), black_box(written))); });
    compare(&format!("stale-any-{name}"), n, iterations,
        || { black_box(!old::stale(black_box(base), black_box(copied), base + black_box(0), black_box(end), black_box(written)).is_empty()); },
        || { black_box(stale_pages(black_box(base), black_box(copied), base + black_box(0), black_box(end), black_box(written)).next().is_some()); });
}

fn old_lookup(written: &[(usize, u64)], queries: &[usize]) -> u64 {
    queries.iter().fold(0u64, |sum, page| sum.wrapping_add(written.binary_search_by_key(page, |w| w.0).map_or(0, |i| written[i].1)))
}
// Experimental only: Memory::bring uses the original lookup again.
fn new_lookup(written: &[(usize, u64)], queries: &[usize]) -> u64 {
    let mut cursor = PageWrites::new(written);
    queries.iter().fold(0u64, |sum, &page| sum.wrapping_add(cursor.at(page)))
}
fn lookup_case(name: &str, n: usize, written: &[(usize, u64)], queries: &[usize], iterations: usize) {
    assert_eq!(old_lookup(written, queries), new_lookup(written, queries));
    compare(name, n, iterations,
        || { black_box(old_lookup(black_box(written), black_box(queries))); },
        || { black_box(new_lookup(black_box(written), black_box(queries))); });
}

fn range_case(n: usize, iterations: usize) {
    let a: Vec<Range> = (0..n).map(|i| (i * 8, i * 8 + 3)).collect();
    let b: Vec<Range> = (0..n).map(|i| (i * 8 + 2, i * 8 + 5)).collect();
    let tail: Vec<Range> = (0..n).map(|i| (n * 8 + i * 8, n * 8 + i * 8 + 3)).collect();
    for (name, other) in [("sent-merge-interleaved", &b), ("sent-merge-append", &tail)] {
        assert_eq!(old::merge(a.clone(), other.clone()), merge_joined(a.clone(), other.clone()));
        // Both paths include the same cloning/setup overhead; inputs are owned
        // in production. This is conservative for the merge itself.
        compare(name, n, iterations,
            || { black_box(old::merge(black_box(&a).clone(), black_box(other).clone())); },
            || { black_box(merge_joined(black_box(&a).clone(), black_box(other).clone())); });
    }
    let ordered: Vec<Range> = a.iter().zip(&b).flat_map(|(&a, &b)| [a, b]).collect();
    assert_eq!(old::joined(ordered.clone()), coalesce_sorted(ordered.clone()));
    compare("coalesce-ordered", n, iterations,
        || { black_box(old::joined(black_box(&ordered).clone())); },
        || { black_box(coalesce_sorted(black_box(&ordered).clone())); });
    // General joined(): both paths still sort unsorted inputs.
    let mut unsorted = ordered.clone(); unsorted.reverse();
    assert_eq!(old::joined(unsorted.clone()), { let mut v = unsorted.clone(); v.sort(); coalesce_sorted(v) });
    compare("coalesce-unsorted", n, iterations,
        || { black_box(old::joined(black_box(&unsorted).clone())); },
        || { let mut v = black_box(&unsorted).clone(); v.sort(); black_box(coalesce_sorted(v)); });
    for (name, from, to) in [("early", 0, 17), ("late", n * 4, n * 8), ("all", 0, n * 8)] {
        assert_eq!(old::overlapping(&ordered, from, to), overlapping(&ordered, from, to));
        compare(&format!("overlap-{name}"), n, iterations,
            || { black_box(old::overlapping(black_box(&ordered), black_box(from), black_box(to))); },
            || { black_box(overlapping(black_box(&ordered), black_box(from), black_box(to))); });
        assert_eq!(old::outside(from, to, ordered.iter().copied().filter(|&(a,b)| a < to && b > from).collect()), write_ranges::uncovered(from, to, ordered.iter().copied()));
        compare(&format!("send-gaps-{name}"), n, iterations,
            || { let (from, to) = (black_box(from), black_box(to)); black_box(old::outside(from, to, black_box(&ordered).iter().copied().filter(|&(a,b)| a < to && b > from).collect())); },
            || { black_box(write_ranges::uncovered(black_box(from), black_box(to), black_box(&ordered).iter().copied())); });
    }
}

fn main() {
    println!("case,size,iterations,old_ns,new_ns,speedup");
    for n in [8usize, 32, 256, 1024, 8192] {
        let iterations = (65536 / n).clamp(16, 2000);
        let copied = vec![5u64; n];
        let dense: Vec<_> = (0..n).map(|i| (100+i, if i % 3 == 0 { 6 } else { 5 })).collect();
        let clean: Vec<_> = (0..n).map(|i| (100+i, 5)).collect();
        let sparse: Vec<_> = (0..n).step_by(64).map(|i| (100+i, 5)).collect();
        let mut late = clean.clone(); late[n-1].1 = 6;
        let mut never = copied.clone(); never[n/2] = 0;
        stale_case("dense-first", &copied, &dense, iterations);
        stale_case("dense-clean", &copied, &clean, iterations);
        stale_case("dense-last", &copied, &late, iterations);
        stale_case("sparse-clean", &copied, &sparse, iterations);
        stale_case("never-copied", &never, &[], iterations);
        stale_case("empty-journal", &copied, &[], iterations);
        let all: Vec<_> = (100..100+n).collect();
        let few: Vec<_> = all.iter().step_by(128).copied().collect();
        lookup_case("experimental-page-lookup-dense", n, &dense, &all, iterations);
        lookup_case("experimental-page-lookup-sparse-journal", n, &sparse, &all, iterations);
        lookup_case("experimental-page-lookup-sparse-queries", n, &dense, &few, iterations);
        range_case(n, iterations);
    }
}
