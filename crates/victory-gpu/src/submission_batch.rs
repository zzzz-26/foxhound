//! CPU-only bookkeeping helpers. No D3D12 calls or synchronization policy changes.
use std::{cell::RefCell, collections::HashSet, hash::{BuildHasher, Hash}, ops::{Deref, DerefMut}, sync::Mutex};

/// One lock for an ordered batch. Callers must not run callbacks that take this lock again.
#[inline]
pub(crate) fn batch_locked<T, I: IntoIterator>(lock: &Mutex<T>, items: I, mut note: impl FnMut(&mut T, I::Item)) {
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    for item in items { note(&mut state, item); }
}

#[inline]
pub(crate) fn note_once<K: Eq + Hash, S: BuildHasher, V>(seen: &mut HashSet<K, S>, steps: &mut Vec<V>, key: K, make: impl FnOnce() -> V) {
    if seen.insert(key) { steps.push(make()); }
}

// Lease a journal vector without keeping a RefCell borrow across calls. Nested calls get
// independent vectors. Bound retained capacity per thread (1 MiB on 64-bit Windows).
thread_local! {
    static JOURNAL: RefCell<Vec<(usize, u64)>> = const { RefCell::new(Vec::new()) };
}
pub(crate) struct JournalScratch(Vec<(usize, u64)>);
impl JournalScratch {
    #[inline]
    pub(crate) fn take() -> Self {
        Self(JOURNAL.try_with(|slot| std::mem::take(&mut *slot.borrow_mut())).unwrap_or_default())
    }
}
impl Deref for JournalScratch {
    type Target = Vec<(usize, u64)>;
    fn deref(&self) -> &Self::Target { &self.0 }
}
impl DerefMut for JournalScratch {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}
impl Drop for JournalScratch {
    fn drop(&mut self) {
        const MAX: usize = (1 << 20) / std::mem::size_of::<(usize, u64)>();
        if self.0.capacity() > MAX { return; }
        self.0.clear();
        let _ = JOURNAL.try_with(|slot| {
            let mut slot = slot.borrow_mut();
            if self.0.capacity() > slot.capacity() { std::mem::swap(&mut *slot, &mut self.0); }
        });
    }
}

/// Both Stage 3 benchmark sessions found sorted membership beneficial for
/// 16/32/64 completions and at least 64 outstanding entries. Keep the direct
/// scan for smaller workloads and unmeasured oversized batches. The thresholds
/// interpolate between measured sizes; they are not a guarantee for all inputs.
#[inline]
pub(crate) fn use_sorted_completion(outstanding: usize, completed: usize) -> bool {
    outstanding >= 64 && (16..=64).contains(&completed)
}

/// Retain unfinished jobs in their original order, including duplicate IDs.
/// Called under the outstanding-job lock so the decision uses its actual length.
/// The sorted path uses bounded stack storage and does not allocate a key vector.
#[inline]
pub(crate) fn remove_completed<T, J>(way: &mut Vec<(u64, T)>, jobs: &[J], serial_of: impl Fn(&J) -> u64) {
    if use_sorted_completion(way.len(), jobs.len()) {
        let mut keys = [0u64; 64];
        for (key, job) in keys.iter_mut().zip(jobs) { *key = serial_of(job); }
        let keys = &mut keys[..jobs.len()];
        keys.sort_unstable();
        way.retain(|(serial, _)| keys.binary_search(serial).is_err());
    } else {
        way.retain(|(serial, _)| !jobs.iter().any(|job| serial_of(job) == *serial));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn batch_preserves_order_dedup_and_title_write_boundary() {
        let state = Mutex::new((HashSet::new(), Vec::new()));
        let items = [1, 2, 1, 3, 2];
        let note = |s: &mut (HashSet<u32>, Vec<u32>), k| note_once(&mut s.0, &mut s.1, k, || k);
        batch_locked(&state, items, note);
        state.lock().unwrap().0.clear(); // Deferred::title_written
        batch_locked(&state, [2, 4, 2], note);
        assert_eq!(state.into_inner().unwrap().1, [1, 2, 3, 2, 4]);
    }
    #[test]
    fn scratch_nested_and_bounded() {
        let mut first = JournalScratch::take();
        first.push((1, 2));
        { let mut second = JournalScratch::take(); assert!(second.is_empty()); second.push((3, 4)); }
        assert_eq!(&first[..], &[(1, 2)]);
        drop(first);
        assert!(JournalScratch::take().is_empty());
        { let mut big = JournalScratch::take(); big.reserve(100_000); }
        assert!(JournalScratch::take().capacity() <= (1 << 20) / std::mem::size_of::<(usize, u64)>());
    }
    #[test]
    fn completion_policy_matches_measured_classes() {
        for outstanding in [0, 8, 32, 63, 64, 65, 256, 1024] {
            for completed in [0, 1, 4, 8, 15, 16, 17, 32, 63, 64, 65] {
                assert_eq!(use_sorted_completion(outstanding, completed),
                    outstanding >= 64 && completed >= 16 && completed <= 64);
            }
        }
    }
    #[test]
    fn completion_matches_original_with_duplicates_and_large_batches() {
        for outstanding in [0, 8, 32, 63, 64, 65, 100, 1024] {
            for n in [0, 1, 4, 8, 9, 15, 16, 32, 64, 65, 1024] {
                for offset in [0, 51, 10000] {
                    let jobs: Vec<_> = (0..n).map(|i| (i * 13 % 71 + offset) as u64).collect();
                    let source: Vec<_> = (0..outstanding).map(|i| (i % 97, Arc::new(i))).collect();
                    let mut old = source.clone(); let mut new = source;
                    old.retain(|(serial, _)| !jobs.contains(serial));
                    remove_completed(&mut new, &jobs, |job| *job);
                    assert_eq!(old, new);
                }
            }
        }
    }
}
