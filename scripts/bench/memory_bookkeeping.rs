// Standalone, optimized CPU benchmark; no game, GPU, or rendering measurements.
// rustc --edition=2024 -O scripts/bench/memory_bookkeeping.rs -o target/memory-bookkeeping.exe
#[path = "../../crates/victory-gpu/src/write_ranges.rs"]
mod write_ranges;
use std::{hint::black_box, time::Instant};
type Range = (usize, usize);
fn old_uncovered(from: usize, to: usize, ranges: &[Range]) -> Vec<Range> {
    let mut parts = vec![(from,to)];
    for &(a,e) in ranges {
        let mut rest = Vec::with_capacity(parts.len()+1);
        for (from,to) in parts {
            if e<=from || a>=to { rest.push((from,to)); continue; }
            if from<a { rest.push((from,a)); }
            if e<to { rest.push((e,to)); }
        }
        parts=rest;
    }
    parts
}
fn declare(input: &[Range], new: bool) -> Vec<Range> {
    let mut pending=Vec::new();
    for &r in input {
        if new {
            let at=match pending.binary_search(&r) {Ok(_)=>continue,Err(i)=>i};
            black_box(write_ranges::uncovered(r.0,r.1,pending.iter().copied()));
            pending.insert(at,r);
        } else {
            if pending.contains(&r) {continue;}
            black_box(old_uncovered(r.0,r.1,&pending));
            pending.push(r);
        }
    }
    pending
}
fn measure(mut f: impl FnMut()) -> f64 {
    let start=Instant::now();
    for _ in 0..20 { f(); }
    start.elapsed().as_secs_f64()*1e6/20.0
}
fn compare(label:&str, mut old:impl FnMut(),mut new:impl FnMut()) {
    old(); new();
    let (mut a,mut b)=(Vec::new(),Vec::new());
    for i in 0..11 {
        if i%2==0 {a.push(measure(&mut old));b.push(measure(&mut new));}
        else {b.push(measure(&mut new));a.push(measure(&mut old));}
    }
    a.sort_by(f64::total_cmp); b.sort_by(f64::total_cmp);
    println!("{label},{:.3},{:.3},{:.2}",a[5],b[5],a[5]/b[5]);
}
fn main() {
    println!("case,old_us,new_us,old_over_new");
    for n in [32,256,1024] {
        let ranges:Vec<_>=(0..n).map(|i|(i*4,i*4+2)).collect();
        assert_eq!(old_uncovered(0,n*4,&ranges),write_ranges::uncovered(0,n*4,ranges.iter().copied()));
        compare(&format!("coverage-disjoint-{n}"),||{black_box(old_uncovered(0,black_box(n*4),black_box(&ranges)));},||{black_box(write_ranges::uncovered(0,black_box(n*4),black_box(&ranges).iter().copied()));});
        // Permuted inserts followed by repeated declarations; includes sorted Vec insertion cost.
        let mut input:Vec<_>=(0..n).map(|i|ranges[(i*17)%n]).collect();
        input.extend(input.clone()); input.extend(input.clone());
        let mut original=declare(&input,false); original.sort_unstable();
        assert_eq!(original,declare(&input,true));
        compare(&format!("declare-mixed-{n}"),||{black_box(declare(black_box(&input),false));},||{black_box(declare(black_box(&input),true));});
        let free:Vec<_>=ranges.iter().step_by(2).copied().collect();
        let mut expected=ranges.clone();expected.retain(|r|free.binary_search(r).is_err());
        let mut actual=ranges.clone();write_ranges::retire(&mut actual,&free);assert_eq!(actual,expected);
        compare(&format!("retire-relay-{n}"),||{let mut p=black_box(ranges.clone());p.retain(|r|black_box(&free).binary_search(r).is_err());black_box(p);},||{let mut p=black_box(ranges.clone());write_ranges::retire(&mut p,black_box(&free));black_box(p);});
        compare(&format!("retire-nonrelay-{n}"),||{let mut p=black_box(ranges.clone());p.retain(|r|!black_box(&free).contains(r));black_box(p);},||{let mut p=black_box(ranges.clone());write_ranges::retire(&mut p,black_box(&free));black_box(p);});
    }
}
