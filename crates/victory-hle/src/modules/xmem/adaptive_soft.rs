//! Stage 32: bounded admission history for single-page soft views.
//!
//! The address is a predictor, not a mapping identity. All actual mappings,
//! guards, page resolution and lifetime notifications stay in xmem. The
//! policy is owned by Physical, under the existing physical-book lock;
//! nothing in the fault path takes another lock or allocates a table.

use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin { Pool = 0, Copies = 1 }

#[derive(Clone, Copy)]
struct Mode { audit: bool, pool: bool, copies: bool }
static MODE: LazyLock<Mode> = LazyLock::new(|| {
    let on = |name| std::env::var_os(name).is_some_and(|v| v == "1");
    Mode { audit: on("VICTORY_STAGE32_SOFT_AUDIT"),
        pool: on("VICTORY_STAGE32_ADAPTIVE_POOL"), copies: on("VICTORY_STAGE32_ADAPTIVE_COPIES") }
});
pub(super) fn enabled() -> bool { MODE.audit || MODE.pool || MODE.copies }
fn eager(origin: Origin) -> bool { match origin { Origin::Pool => MODE.pool, Origin::Copies => MODE.copies } }

#[derive(Clone, Copy, Default)]
struct Entry {
    base: usize,
    origin: Option<Origin>,
    pending: bool,
    streak: u8,
    credit: u8,
}

#[derive(Clone, Copy, Default, Debug)]
struct Counts {
    requests: u64,
    lazy: u64,
    eager: u64,
    eager_failed: u64,
    not_exact_hole: u64,
    fallback_native: u64,
    asked: u64,
    other: u64,
    gone: u64,
    failed: u64,
    pending_evicted: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Outcome { Asked, Other, Gone, Failed }

pub(super) struct Policy {
    entries: Box<[Entry]>,
    counts: [Counts; 2],
    requests: u64,
}

impl Policy {
    pub(super) fn new() -> Self { Self::with_capacity(1 << 16) }
    fn with_capacity(n: usize) -> Self {
        assert!(n.is_power_of_two());
        Self { entries: vec![Entry::default(); n].into_boxed_slice(), counts: [Counts::default(); 2], requests: 0 }
    }
    fn index(&self, base: usize) -> usize {
        // Mix the page number, including upper address bits. Exact tags are
        // checked separately, so collisions only lose prediction history.
        let mut x = (base >> 16) as u64;
        x ^= x >> 16;
        x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (x ^ (x >> 32)) as usize & (self.entries.len() - 1)
    }
    pub(super) fn select(&mut self, base: usize, origin: Origin, exact_hole: bool) -> bool {
        let allow = eager(origin);
        if allow && !exact_hole { self.counts[origin as usize].not_exact_hole += 1; }
        let select = self.choose(base, origin, allow && exact_hole);
        // Never log from finish(), which can run inside a fault handler.
        if self.requests >= 1024 && self.requests.is_power_of_two() {
            tracing::info!(requests = self.requests, pool = ?self.counts[0], copies = ?self.counts[1],
                "stage32 adaptive soft views (cumulative; sampled lifetimes)");
        }
        select
    }
    fn choose(&mut self, base: usize, origin: Origin, allow_eager: bool) -> bool {
        let i = self.index(base);
        let entry = &mut self.entries[i];
        // A still-pending entry is an incomplete observation. Never promote
        // on it, even if it has the same address (e.g. an unusual split).
        if entry.base != base || entry.origin != Some(origin) || entry.pending {
            if entry.pending {
                if let Some(old) = entry.origin { self.counts[old as usize].pending_evicted += 1; }
            }
            *entry = Entry { base, origin: Some(origin), ..Entry::default() };
        }
        self.requests += 1;
        self.counts[origin as usize].requests += 1;
        if allow_eager && entry.credit != 0 {
            entry.credit -= 1;
            self.counts[origin as usize].eager += 1;
            true
        } else { false }
    }
    pub(super) fn noted(&mut self, base: usize, origin: Origin) {
        let i = self.index(base);
        let e = &mut self.entries[i];
        if e.base == base && e.origin == Some(origin) {
            e.pending = true;
            self.counts[origin as usize].lazy += 1;
        }
    }
    pub(super) fn placed(&mut self, base: usize, origin: Origin, eager: bool, ok: bool) {
        let i = self.index(base);
        let e = &mut self.entries[i];
        if e.base != base || e.origin != Some(origin) { return; }
        if !ok {
            e.pending = false;
            e.streak = 0;
            e.credit = 0;
            if eager { self.counts[origin as usize].eager_failed += 1; }
            else { self.counts[origin as usize].failed += 1; }
        } else if !eager && !e.pending {
            // map_lazy can take the existing native fallback. No observed
            // demand lifetime here, so do not train on it.
            self.counts[origin as usize].fallback_native += 1;
            e.streak = 0;
            e.credit = 0;
        }
    }
    pub(super) fn finish(&mut self, base: usize, outcome: Outcome) {
        let i = self.index(base);
        let e = &mut self.entries[i];
        if e.base != base || !e.pending { return; }
        let Some(origin) = e.origin else { return; };
        e.pending = false;
        let c = &mut self.counts[origin as usize];
        match outcome {
            Outcome::Asked | Outcome::Other => {
                match outcome { Outcome::Asked => c.asked += 1, _ => c.other += 1 }
                e.streak = (e.streak + 1).min(2);
                // Two consecutive observed lifetimes that needed a native
                // view earn two eager lifetimes. Then sample again; there
                // is no positive feedback from eager mappings themselves.
                if e.streak == 2 { e.credit = 2; }
            }
            Outcome::Gone | Outcome::Failed => {
                match outcome { Outcome::Gone => c.gone += 1, _ => c.failed += 1 }
                e.streak = 0;
                e.credit = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: usize = 0x1234_0000;
    fn sample(p: &mut Policy, base: usize, origin: Origin, outcome: Outcome, allow: bool) {
        assert!(!p.choose(base, origin, allow));
        p.noted(base, origin);
        p.placed(base, origin, false, true);
        p.finish(base, outcome);
    }
    #[test]
    fn stage32_admission_resamples_and_demotes() {
        let mut p = Policy::new();
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        assert!(p.choose(A, Origin::Pool, true));
        p.placed(A, Origin::Pool, true, true);
        assert!(p.choose(A, Origin::Pool, true));
        p.placed(A, Origin::Pool, true, true);
        sample(&mut p, A, Origin::Pool, Outcome::Gone, true);
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        assert!(!p.choose(A, Origin::Pool, true));
    }
    #[test]
    fn stage32_admission_collision_and_origin_are_not_hits() {
        let mut p = Policy::with_capacity(1);
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        sample(&mut p, A, Origin::Pool, Outcome::Other, true);
        assert!(!p.choose(A, Origin::Copies, true));
        p.noted(A, Origin::Copies);
        assert!(!p.choose(A + 65536, Origin::Copies, true));
        p.noted(A + 65536, Origin::Copies);
        p.finish(A, Outcome::Asked);
        assert_eq!(p.counts[1].asked, 0);
        assert_eq!(p.counts[1].pending_evicted, 1);
        p.finish(A + 65536, Outcome::Gone);
        assert_eq!(p.counts[1].gone, 1);
    }
    #[test]
    fn stage32_admission_never_learns_from_native_fallback_or_failure() {
        let mut p = Policy::new();
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        assert!(!p.choose(A, Origin::Pool, true));
        p.placed(A, Origin::Pool, false, true); // no noted(): native fallback
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        sample(&mut p, A, Origin::Pool, Outcome::Failed, true);
        assert!(!p.choose(A, Origin::Pool, true));
        p.placed(A, Origin::Pool, false, false);
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        sample(&mut p, A, Origin::Pool, Outcome::Asked, true);
        assert!(p.choose(A, Origin::Pool, true));
        p.placed(A, Origin::Pool, true, false);
        assert!(!p.choose(A, Origin::Pool, true));
    }
    #[test]
    fn stage32_audit_never_promotes_and_finish_is_single_use() {
        let mut p = Policy::new();
        for _ in 0..8 { sample(&mut p, A, Origin::Copies, Outcome::Asked, false); }
        p.finish(A, Outcome::Asked);
        assert_eq!(p.counts[1].asked, 8);
        assert_eq!(p.counts[1].eager, 0);
    }
}
