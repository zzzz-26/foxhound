//! Conservative admission for address-memory allocations.
use std::sync::atomic::{AtomicU64, Ordering};

/// Charge only successful allocations, rejecting without changing the budget.
/// The successful charge stays until process exit: descriptor / COM resource
/// ownership may outlive Shadow, so this is deliberately not live-byte accounting.
pub(crate) fn try_card<T>(used: &AtomicU64, bytes: u64, limit: u64, make: impl FnOnce() -> Option<T>) -> Option<T> {
    used.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| old.checked_add(bytes).filter(|&next| next <= limit)).ok()?;
    struct Refund<'a>(&'a AtomicU64, u64);
    impl Drop for Refund<'_> {
        fn drop(&mut self) { self.0.fetch_sub(self.1, Ordering::Relaxed); }
    }
    let refund = Refund(used, bytes);
    let result = make()?;
    std::mem::forget(refund);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn concurrent_admission_does_not_exceed_limit() {
        let used = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for _ in 0..16 { scope.spawn(|| { for _ in 0..100 { let _ = try_card(&used, 1, 500, || Some(())); } }); }
        });
        assert_eq!(used.load(Ordering::Relaxed), 500);
    }
}
