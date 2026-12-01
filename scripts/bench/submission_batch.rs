//! CPU-only benchmark of production submission helpers. Models lock, hash, Arc and
//! journal-vector costs, not actual D3D12 submissions, kernel write-watch or GPU work.
#[path = "../../crates/victory-gpu/src/submission_batch.rs"]
mod submission_batch;
use submission_batch::{batch_locked, note_once, JournalScratch, remove_completed};
use std::{hint::black_box, time::Instant, sync::{Arc, Mutex}, collections::{HashSet, BTreeMap}, hash::{BuildHasherDefault, Hasher}};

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

// Reproduce Host's existing AddressHash (unchanged by this patch).
#[derive(Default)]
struct AddressHash(u64);
impl Hasher for AddressHash {
    fn finish(&self) -> u64 { self.0 }
    fn write(&mut self, bytes: &[u8]) { for &b in bytes { self.write_usize(usize::from(b)); } }
    fn write_usize(&mut self, n: usize) {
        let h = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }
    fn write_u64(&mut self, n: u64) { self.write_usize(n as usize); }
    fn write_u32(&mut self, n: u32) { self.write_usize(n as usize); }
}
#[derive(Default)]
struct State {
    seen: HashSet<(usize, usize, usize), BuildHasherDefault<AddressHash>>,
    steps: Vec<(Arc<usize>, usize, usize)>,
}
fn note(s: &mut State, shadow: &Arc<usize>) {
    let key = (Arc::as_ptr(shadow) as usize, **shadow, 65536);
    note_once(&mut s.seen, &mut s.steps, key, || (shadow.clone(), key.1, key.2));
}
fn old_batch(state: &Mutex<State>, shadows: &[Arc<usize>]) {
    for shadow in shadows { note(&mut state.lock().unwrap(), shadow); }
}
fn new_batch(state: &Mutex<State>, shadows: &[Arc<usize>]) {
    if shadows.len() == 1 { old_batch(state, shadows); }
    else { batch_locked(state, shadows, note); }
}
fn reset(state: &Mutex<State>) { let mut s = state.lock().unwrap(); s.seen.clear(); s.steps.clear(); }
fn batch_cases(n: usize, iters: usize) {
    let copies: Vec<_> = (0..n).map(|i| Arc::new(i * 65536)).collect();
    let a = Mutex::new(State::default()); let b = Mutex::new(State::default());
    old_batch(&a, &copies); new_batch(&b, &copies);
    assert_eq!(a.lock().unwrap().steps, b.lock().unwrap().steps);
    // Retained capacities on both paths; fresh keys on each invocation.
    compare("refresh-new", n, iters,
        || { reset(&a); old_batch(black_box(&a), black_box(&copies)); black_box(a.lock().unwrap().steps.len()); },
        || { reset(&b); new_batch(black_box(&b), black_box(&copies)); black_box(b.lock().unwrap().steps.len()); });
    // All keys already known: common repeated bring_up path. No setup/reset timed.
    compare("refresh-duplicate", n, iters,
        || { old_batch(black_box(&a), black_box(&copies)); },
        || { new_batch(black_box(&b), black_box(&copies)); });
    // Half of keys already known. Identical setup costs.
    compare("refresh-half-known", n, iters,
        || { reset(&a); old_batch(&a, &copies[..n/2]); old_batch(black_box(&a), black_box(&copies)); },
        || { reset(&b); old_batch(&b, &copies[..n/2]); new_batch(black_box(&b), black_box(&copies)); });
}
fn journal_case(n: usize, iters: usize) {
    let map: BTreeMap<usize,u64> = (0..n).map(|i| (i * 2, i as u64 + 1)).collect();
    let limit = n * 2;
    let fill = |out: &mut Vec<(usize,u64)>| { out.clear(); out.extend(black_box(&map).range(0..black_box(limit)).map(|(&p,&w)| (p,w))); };
    let mut a = Vec::new(); fill(&mut a);
    let mut b = JournalScratch::take(); fill(&mut b); assert_eq!(a, *b); drop(b);
    compare("journal-fresh-writes", n, iters,
        || { let mut v = Vec::new(); fill(&mut v); black_box(&v); },
        || { let mut v = JournalScratch::take(); fill(&mut v); black_box(&*v); });
    // Old asked() reserved min(page_span,16), unlike writes().
    compare("journal-fresh-asked", n, iters,
        || { let mut v = Vec::with_capacity(black_box(limit).min(16)); fill(&mut v); black_box(&v); },
        || { let mut v = JournalScratch::take(); fill(&mut v); black_box(&*v); });
}
fn completion_case(n: usize, batch: usize, iters: usize, pattern: &str) {
    let way: Vec<_> = (0..n).map(|i| (i as u64, Arc::new(i))).collect();
    let jobs: Vec<_> = (0..batch).map(|i| Arc::new(match pattern {
        "prefix" => i as u64,
        "miss" => (n + i) as u64,
        _ => ((i * 17) % n) as u64,
    })).collect();
    let old = |mut v: Vec<(u64, Arc<usize>)>| { v.retain(|(serial, _)| !jobs.iter().any(|job| **job == *serial)); v };
    let new = |mut v: Vec<(u64, Arc<usize>)>| {
        remove_completed(&mut v, &jobs, |job| **job);
        v
    };
    assert_eq!(old(way.clone()), new(way.clone()));
    // Both include cloning outstanding entries; includes key construction, sorting and drops.
    let name = if pattern == "mixed" { format!("texture-completion-{batch}") }
        else { format!("texture-completion-{pattern}-{batch}") };
    compare(&name, n, iters,
        || { black_box(old(black_box(&way).clone())); },
        || { black_box(new(black_box(&way).clone())); });
}
fn main() {
    println!("case,size,iterations,old_ns,new_ns,speedup");
    for n in [1usize, 8, 32, 256, 1024, 4096] {
        let iters = (262144 / n).clamp(32, 20000);
        batch_cases(n, iters);
    }
    for n in [0usize, 1, 8, 32, 256, 1024, 8192] {
        journal_case(n, (262144 / n.max(1)).clamp(32, 20000));
    }
    for n in [8usize, 32, 64, 256, 1024] {
        for batch in [1usize, 4, 8, 16, 32, 64] {
            completion_case(n, batch, (131072 / n).clamp(32, 8000), "mixed");
        }
    }
    // Additional distributions: all queried serials absent, or a contiguous prefix
    // completed. Keep the original 62 case names for direct historical comparison.
    for n in [64usize, 256, 1024] {
        for batch in [16usize, 32, 64] {
            for pattern in ["prefix", "miss"] {
                completion_case(n, batch, (131072 / n).clamp(32, 8000), pattern);
            }
        }
    }

}
