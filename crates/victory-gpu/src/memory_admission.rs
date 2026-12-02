//! Conservative admission for address-memory allocations and speculative stock.
use std::sync::atomic::{AtomicU64, Ordering};

/// Charge only successful allocations, rejecting without changing the budget.
/// The successful charge stays until process exit: descriptor / COM resource
/// ownership may outlive Shadow, so this is deliberately not live-byte accounting.
pub(crate) fn try_card<T>(used: &AtomicU64, bytes: u64, limit: u64, make: impl FnOnce() -> Option<T>) -> Option<T> {
    try_card_reason(used, bytes, limit, make).ok()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CardRefusal { Allowance, Allocation }

pub(crate) fn try_card_reason<T>(used: &AtomicU64, bytes: u64, limit: u64, make: impl FnOnce() -> Option<T>) -> Result<T, CardRefusal> {
    used.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| old.checked_add(bytes).filter(|&next| next <= limit))
        .map_err(|_| CardRefusal::Allowance)?;
    struct Refund<'a>(&'a AtomicU64, u64);
    impl Drop for Refund<'_> {
        fn drop(&mut self) { self.0.fetch_sub(self.1, Ordering::Relaxed); }
    }
    let refund = Refund(used, bytes);
    let result = make().ok_or(CardRefusal::Allocation)?;
    std::mem::forget(refund);
    Ok(result)
}

/// Admission also checks actual process usage, independently of the sub-budget.
pub(crate) fn window_fits(budget: u64, used: u64, size: u64, percent: u64) -> bool {
    let percent = percent.clamp(80, 92);
    let line = if percent == 80 { budget / 10 * 8 } else { budget / 100 * percent };
    used.checked_add(size).is_some_and(|next| next <= line)
}

pub(crate) fn window_reserve(reserve: u64, allowance: u64, live: u64, now: u64, until: u64) -> u64 {
    if now >= until { 0 } else { reserve.min(allowance).saturating_sub(live) }
}

/// Bounded trim, in units of entries; release the returned objects outside locks.
pub(crate) fn take_surplus<T>(stock: &mut Vec<T>, target: usize, max: usize) -> Vec<T> {
    let count = stock.len().saturating_sub(target).min(max);
    if count == 0 { return Vec::new(); }
    stock.split_off(stock.len() - count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_budget_and_temporary_reservation() {
        assert!(window_fits(1000, 750, 50, 80));
        assert!(!window_fits(1000, 750, 51, 80));
        assert!(window_fits(1000, 750, 100, 88));
        assert!(!window_fits(1000, 920, 1, 100));
        assert!(!window_fits(u64::MAX, u64::MAX, 1, 92));
        assert_eq!(window_reserve(600, 500, 100, 1, 10), 400);
        assert_eq!(window_reserve(600, 500, 600, 1, 10), 0);
        assert_eq!(window_reserve(600, 500, 0, 10, 10), 0);
    }
    #[test]
    fn rejected_and_failed_charges_do_not_poison_budget() {
        let used = AtomicU64::new(0);
        assert_eq!(try_card(&used, 6, 10, || Some(1)), Some(1));
        assert_eq!(try_card(&used, 5, 10, || -> Option<usize> { panic!("over budget") }), None);
        assert_eq!(try_card(&used, 4, 10, || None::<usize>), None);
        assert_eq!(used.load(Ordering::Relaxed), 6);
        assert_eq!(try_card(&used, 4, 10, || Some(2)), Some(2));
        assert_eq!(used.load(Ordering::Relaxed), 10);
        used.store(u64::MAX, Ordering::Relaxed);
        assert_eq!(try_card(&used, 1, u64::MAX, || Some(3)), None);
    }
    #[test]
    fn distinguish_allowance_and_driver_failure() {
        let used = AtomicU64::new(6);
        assert_eq!(try_card_reason(&used, 5, 10, || Some(1)), Err(CardRefusal::Allowance));
        assert_eq!(try_card_reason(&used, 4, 10, || None::<usize>), Err(CardRefusal::Allocation));
        assert_eq!(used.load(Ordering::Relaxed), 6);
        assert_eq!(try_card_reason(&used, 4, 10, || Some(2)), Ok(2));
    }

    #[test]
    fn concurrent_admission_does_not_exceed_limit() {
        let used = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for _ in 0..16 { scope.spawn(|| { for _ in 0..100 { let _ = try_card(&used, 1, 500, || Some(())); } }); }
        });
        assert_eq!(used.load(Ordering::Relaxed), 500);
    }
    #[test]
    fn trim_is_bounded_and_preserves_target() {
        let mut stock = (0..100).collect::<Vec<_>>();
        assert_eq!(take_surplus(&mut stock, 20, 64).len(), 64);
        assert_eq!(take_surplus(&mut stock, 20, 64).len(), 16);
        assert!(take_surplus(&mut stock, 20, 64).is_empty());
        assert_eq!(stock, (0..20).collect::<Vec<_>>());
    }
}
