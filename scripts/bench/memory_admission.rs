//! Deterministic policy simulation, not timings, OS memory measurements or GPU work.
#[path = "../../crates/victory-gpu/src/memory_admission.rs"]
mod memory_admission;
use std::sync::atomic::{AtomicU64, Ordering};
use memory_admission::try_card;

fn simulate(name: &str, requests: &[(u64, bool)], limit: u64) {
    let old = AtomicU64::new(0);
    let new = AtomicU64::new(0);
    let mut old_local = 0;
    let mut new_local = 0;
    let mut old_fallback = 0;
    let mut new_fallback = 0;
    for &(size, succeeds) in requests {
        let before = old.fetch_add(size, Ordering::Relaxed);
        if before + size <= limit && succeeds { old_local += size; } else { old_fallback += size; }
        if try_card(&new, size, limit, || succeeds.then_some(())).is_some() { new_local += size; } else { new_fallback += size; }
    }
    assert_eq!(new.load(Ordering::Relaxed), new_local);
    println!("{name},{},{},{},{},{},{},{}", limit, old_local, new_local,
        old_fallback, new_fallback, old.load(Ordering::Relaxed), new.load(Ordering::Relaxed));
}
fn main() {
    // Each unit is 1 MiB. All scenarios assume external DXGI budget allows local
    // attempts and a fallback allocation succeeds. No resources are created.
    println!("scenario,limit_mib,old_local_mib,new_local_mib,old_fallback_mib,new_fallback_mib,old_charged_mib,new_charged_mib");
    simulate("successful-only", &[(64,true); 16], 1024);
    simulate("failed-then-recovery", &[(512,false),(512,true),(512,true),(64,true)], 1024);
    simulate("oversize-then-small", &[(2048,true),(512,true),(512,true)], 1024);
}
