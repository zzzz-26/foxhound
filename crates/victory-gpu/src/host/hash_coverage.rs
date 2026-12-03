//! Stage 22B: observe compare plans, never decide whether a hash is needed.
use super::CardRange;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

const MIN_BACKING: u64 = 64 << 20;
const MAX_BACKINGS: usize = 64;
type Key = (u64, u64, u64); // lifetime id, guest address, byte length

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_HASH_PLAN_CENSUS"))
}

// Half-open piece intervals. Used only in the census, not in scheduling.
fn union(ranges: &mut Vec<(u32, u32)>) -> u64 {
    ranges.retain(|&(a, b)| a < b);
    ranges.sort_unstable();
    let mut n = 0;
    for i in 0..ranges.len() {
        let (a, b) = ranges[i];
        if n > 0 && a <= ranges[n - 1].1 {
            ranges[n - 1].1 = ranges[n - 1].1.max(b);
        } else {
            ranges[n] = (a, b);
            n += 1;
        }
    }
    ranges.truncate(n);
    ranges.iter().map(|&(a, b)| u64::from(b - a)).sum()
}

#[derive(Default)]
struct Plan {
    requested: u64,
    scheduled: u64,
    jobs: Vec<(u32, u32)>,
    unique: u64,
    fallback: u64,
}
#[derive(Default)]
struct Entry {
    plans: u64,
    flown_plans: u64,
    requested: u64,
    scheduled: u64,
    unique_per_plan: u64,
    max_plan: u64,
    coverage: Vec<(u32, u32)>,
    unique_interval: u64,
    fallback: u64,
    landed_jobs: u64,
    flagged: u64,
    missing_results: u64,
}
static CENSUS: Mutex<BTreeMap<Key, Entry>> = Mutex::new(BTreeMap::new());

impl Entry {
    fn add_coverage(&mut self, jobs: &[(u32, u32)]) {
        let original = self.coverage.len();
        for &(lo, hi) in jobs {
            let old = &self.coverage[..original];
            let i = old.partition_point(|r| r.1 <= lo);
            if !old.get(i).is_some_and(|&(a, b)| a <= lo && hi <= b) {
                self.coverage.push((lo, hi));
            }
        }
        if self.coverage.len() != original {
            self.unique_interval = union(&mut self.coverage);
        }
    }
}

fn key(r: &CardRange) -> Option<Key> {
    let (address, len) = r.shadow.span();
    (len >= MIN_BACKING && !r.picked).then(|| (r.shadow.id(), address, len))
}

pub(super) fn planned(ranges: &[CardRange], flown: bool) {
    if !on() { return; }
    let mut plan = BTreeMap::<Key, Plan>::new();
    for r in ranges {
        let Some(k) = key(r) else { continue; };
        if plan.len() >= MAX_BACKINGS && !plan.contains_key(&k) { continue; }
        let p = plan.entry(k).or_default();
        p.requested += u64::from(r.span.pieces);
        if !r.compared { p.fallback += u64::from(r.span.pieces); }
        if let Some((span, _)) = r.job() {
            p.scheduled += u64::from(span.pieces);
            p.jobs.push((span.first, span.first + span.pieces));
        }
    }
    if plan.is_empty() { return; }
    for p in plan.values_mut() {
        p.unique = union(&mut p.jobs);
    }
    let mut census = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    for (k, p) in plan {
        if census.len() >= MAX_BACKINGS && !census.contains_key(&k) { continue; }
        let e = census.entry(k).or_default();
        e.plans += 1;
        e.flown_plans += u64::from(flown);
        e.requested += p.requested;
        e.scheduled += p.scheduled;
        e.fallback += p.fallback;
        e.unique_per_plan += p.unique;
        e.max_plan = e.max_plan.max(p.unique);
        e.add_coverage(&p.jobs);
    }
}

// Called only where the existing landing code has already waited for the
// compare's results. Count the emitted suffix, not the shared prefix twice.
// These counters describe landing time, not the planning report interval.
pub(super) fn landed(ranges: &[CardRange], differs: &[u32]) {
    if !on() { return; }
    let mut counts = BTreeMap::<Key, (u64, u64, u64)>::new();
    for r in ranges {
        let Some(k) = key(r) else { continue; };
        let Some((span, at)) = r.job() else { continue; };
        if counts.len() >= MAX_BACKINGS && !counts.contains_key(&k) { continue; }
        let c = counts.entry(k).or_default();
        let (present, flagged, missing) = landing_counts(differs, at, span.pieces);
        c.0 += present;
        c.1 += flagged;
        c.2 += missing;
    }
    if counts.is_empty() { return; }
    let mut census = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    for (k, (jobs, flagged, missing)) in counts {
        if census.len() >= MAX_BACKINGS && !census.contains_key(&k) { continue; }
        let e = census.entry(k).or_default();
        e.landed_jobs += jobs;
        e.flagged += flagged;
        e.missing_results += missing;
    }
}

fn landing_counts(differs: &[u32], at: u32, pieces: u32) -> (u64, u64, u64) {
    let tail = differs.get(at as usize..).unwrap_or_default();
    let present = tail.len().min(pieces as usize);
    let flagged = tail[..present].iter().map(|&d| u64::from(super::torn::flagged(d))).sum();
    (present as u64, flagged, u64::from(pieces) - present as u64)
}

pub(super) fn line(frames: f64) {
    if !on() { return; }
    let snapshot = std::mem::take(&mut *CENSUS.lock().unwrap_or_else(|e| e.into_inner()));
    let mut rows: Vec<_> = snapshot.into_iter().collect();
    rows.sort_unstable_by_key(|(_, e)| std::cmp::Reverse(e.scheduled.max(e.landed_jobs)));
    for ((id, address, len), e) in rows.into_iter().take(8) {
        tracing::info!(id, address = format_args!("{address:#x}"), length_mib = len as f64 / 1048576.0,
            plans = e.plans, flown_plans = e.flown_plans, plans_per_frame = e.plans as f64 / frames,
            requested_pieces = e.requested, scheduled_pieces = e.scheduled,
            scheduled_mib_per_frame = e.scheduled as f64 / 16.0 / frames,
            unique_per_plan_sum = e.unique_per_plan, unique_interval_pieces = e.unique_interval,
            duplicate_in_plan = e.scheduled.saturating_sub(e.unique_per_plan),
            revisited_across_plans = e.unique_per_plan.saturating_sub(e.unique_interval),
            max_plan_pieces = e.max_plan, fallback_pieces = e.fallback,
            landed_jobs = e.landed_jobs, flagged_jobs = e.flagged, missing_results = e.missing_results,
            "stage22b hash plan coverage");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage23_landing_counts_only_available_result_words() {
        let flags = [1, 0, 3, 4];
        assert_eq!(landing_counts(&flags, 1, 3), (3, 1, 0));
        assert_eq!(landing_counts(&flags, 2, 4), (2, 1, 2));
        assert_eq!(landing_counts(&flags, u32::MAX, 4), (0, 0, 4));
        assert_eq!(landing_counts(&flags, 1, 0), (0, 0, 0));
    }
    #[test]
    fn stage23_revisited_plans_match_exact_union() {
        let mut entry = Entry::default();
        let mut expected = Vec::new();
        let mut seed = 47u64;
        for _ in 0..500 {
            let mut jobs = Vec::new();
            for _ in 0..8 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let start = (seed >> 32) as u32 % 8192;
                jobs.push((start, start + (seed as u32 % 96)));
            }
            union(&mut jobs);
            for _ in 0..2 {
                entry.add_coverage(&jobs);
                expected.extend_from_slice(&jobs);
                assert_eq!(entry.unique_interval, union(&mut expected));
                assert_eq!(entry.coverage, expected);
            }
        }
    }
    #[test]
    fn stage22b_union_matches_piece_oracle() {
        let mut seed = 47u64;
        for _ in 0..1000 {
            let mut ranges = Vec::new();
            let mut seen = [false; 256];
            for _ in 0..64 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let a = ((seed >> 32) & 255) as u32;
                let b = (a + ((seed >> 40) & 31) as u32).min(256);
                ranges.push((a, b));
                for v in &mut seen[a as usize..b as usize] { *v = true; }
            }
            assert_eq!(union(&mut ranges), seen.iter().filter(|&&v| v).count() as u64);
            assert!(ranges.windows(2).all(|w| w[0].1 < w[1].0));
            for i in 0..256 { assert_eq!(seen[i], ranges.iter().any(|&(a,b)| a <= i as u32 && (i as u32) < b)); }
        }
    }
}
