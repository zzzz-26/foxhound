//! Stage 33: coalesce concurrent requests without weakening the synchronous
//! residency/publication contract. The oldest queued caller leads one bounded
//! group; the uncontended caller runs directly (no worker or timer).
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Pageable};
use windows::core::{HRESULT, Interface};

const MAX_BATCH: usize = 32;
const PENDING: i64 = i64::MIN;
const FAILED: i32 = 0x80004005u32 as i32;

type ResultCode = Result<(), i32>;
fn compatible(device: usize, tokens: &[usize], next_device: usize, next_token: usize) -> bool {
    device == next_device && (next_token == 0 || !tokens.contains(&next_token))
}
fn code(r: windows::core::Result<()>) -> ResultCode { r.map_err(|e| e.code().0) }
fn result(r: ResultCode) -> windows::core::Result<()> {
    r.map_err(|c| windows::core::Error::from_hresult(HRESULT(c)))
}

struct Job<T> {
    device: usize,
    // Zero means that repeated tokens can be coalesced (mapping proofs).
    token: usize,
    value: T,
    done: Arc<AtomicI64>,
}
struct State<T> {
    active: bool,
    pending: VecDeque<Job<T>>,
}
struct Gate<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    // Calls, groups, members in groups >1, queued, failures, max group.
    stats: [AtomicU64; 6],
}
impl<T> Gate<T> {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State { active: false, pending: VecDeque::new() }),
            changed: Condvar::new(),
            stats: [const { AtomicU64::new(0) }; 6],
        }
    }
    fn note(&self, size: usize, failed: bool) {
        self.stats[1].fetch_add(1, Ordering::Relaxed);
        if size > 1 { self.stats[2].fetch_add(size as u64, Ordering::Relaxed); }
        if failed { self.stats[4].fetch_add(size as u64, Ordering::Relaxed); }
        self.stats[5].fetch_max(size as u64, Ordering::Relaxed);
    }
    fn call(&self, device: usize, token: usize, value: T, perform: impl Fn(&[T]) -> ResultCode) -> ResultCode {
        self.stats[0].fetch_add(1, Ordering::Relaxed);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.active && state.pending.is_empty() {
            state.active = true;
            drop(state);
            // Never strand queued callers if a diagnostic or driver wrapper panics.
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| perform(std::slice::from_ref(&value))));
            self.note(1, !matches!(&run, Ok(Ok(()))));
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.active = false;
            self.changed.notify_all();
            drop(state);
            return match run { Ok(r) => r, Err(panic) => std::panic::resume_unwind(panic) };
        }
        self.stats[3].fetch_add(1, Ordering::Relaxed);
        let done = Arc::new(AtomicI64::new(PENDING));
        state.pending.push_back(Job { device, token, value, done: done.clone() });
        loop {
            let status = done.load(Ordering::Acquire);
            if status != PENDING {
                return if status == 0 { Ok(()) } else { Err(status as i32) };
            }
            // No overtaking: only the oldest pending request may lead.
            if !state.active && state.pending.front().is_some_and(|j| Arc::ptr_eq(&j.done, &done)) {
                state.active = true;
                let mut values = Vec::with_capacity(MAX_BATCH);
                let mut results = Vec::with_capacity(MAX_BATCH);
                let mut tokens = Vec::with_capacity(MAX_BATCH);
                while values.len() < MAX_BATCH && state.pending.front().is_some_and(|j| {
                    compatible(device, &tokens, j.device, j.token)
                }) {
                    let j = state.pending.pop_front().expect("pending front");
                    values.push(j.value);
                    results.push(j.done);
                    tokens.push(j.token);
                }
                drop(state);
                // All members entered before the D3D12 operation started.
                // Do not accept requests into an already-issued mapping proof.
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| perform(&values)));
                let status = match &run { Ok(Ok(())) => 0, Ok(Err(c)) => *c, Err(_) => FAILED };
                self.note(values.len(), status != 0);
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for completed in results { completed.store(i64::from(status), Ordering::Release); }
                state.active = false;
                self.changed.notify_all();
                drop(state);
                return match run { Ok(r) => r, Err(panic) => std::panic::resume_unwind(panic) };
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn line(&self, kind: &str) {
        let [requests, groups, grouped_requests, queued, failed, max_group] = self.stats.each_ref().map(|s| s.load(Ordering::Relaxed));
        if requests > 0 {
            tracing::info!(kind, requests, groups, grouped_requests, queued, failed, max_group,
                "stage33 residency batches (cumulative)");
        }
    }
}

// D3D12 devices and pageable objects are free-threaded. Jobs own their COM
// references until the group has completed, and never expose unfinished memory.
struct Resident(ID3D12Device, ID3D12Pageable);
unsafe impl Send for Resident {}
struct Mapping(ID3D12Device);
unsafe impl Send for Mapping {}
static RESIDENT: Gate<Resident> = Gate::new();
static MAPPED: Gate<Mapping> = Gate::new();

pub(super) fn resident_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_STAGE33_RESIDENT_BATCH"))
}
pub(super) fn mapped_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_STAGE33_MAPPING_BATCH"))
}
pub(super) fn resident(device: &ID3D12Device, object: ID3D12Pageable) -> windows::core::Result<()> {
    let key = device.as_raw() as usize;
    let token = object.as_raw() as usize;
    result(RESIDENT.call(key, token, Resident(device.clone(), object), |jobs| {
        let _span = crate::timeline::span("stage33: grouped MakeResident");
        // A group contains only one device, with distinct pageable objects.
        // A failed batch is reported to each caller; never retry blindly and
        // risk acquiring duplicate residency references on partially made objects.
        if jobs.len() == 1 {
            return code(unsafe { jobs[0].0.MakeResident(&[Some(jobs[0].1.clone())]) });
        }
        let objects: Vec<_> = jobs.iter().map(|j| Some(j.1.clone())).collect();
        code(unsafe { jobs[0].0.MakeResident(&objects) })
    }))
}
pub(super) fn mapped(device: &ID3D12Device) -> windows::core::Result<()> {
    result(MAPPED.call(device.as_raw() as usize, 0, Mapping(device.clone()), |jobs| {
        let _span = crate::timeline::span("stage33: grouped mapping proof");
        // Every member has already made its memory before joining this group.
        // Preserve the existing copy-queue proof and CPU completion wait.
        code(super::mapped_now(&jobs[0].0))
    }))
}
pub(super) fn line() {
    RESIDENT.line("MakeResident");
    MAPPED.line("mapping proof");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage33_groups_respect_device_and_residency_identity() {
        assert!(compatible(1, &[3, 4], 1, 5));
        assert!(!compatible(1, &[3, 4], 1, 4));
        assert!(!compatible(1, &[3, 4], 2, 5));
        assert!(compatible(1, &[0, 0], 1, 0));
        assert!(!compatible(1, &[0], 2, 0));
    }
    #[test]
    fn stage33_uncontended_result_and_stats() {
        let gate = Gate::new();
        assert_eq!(gate.call(1, 0, 42, |v| { assert_eq!(v, &[42]); Ok(()) }), Ok(()));
        assert_eq!(gate.call(1, 0, 43, |_| Err(-7)), Err(-7));
        assert_eq!(gate.stats[1].load(Ordering::Relaxed), 2);
        assert_eq!(gate.stats[4].load(Ordering::Relaxed), 1);
    }
    #[test]
    fn stage33_queued_requests_share_one_proof_and_failure() {
        let gate = Gate::new();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let gate = &gate;
            let first = s.spawn(move || gate.call(1, 0, 0, |_| {
                entered_tx.send(()).unwrap(); release_rx.recv().unwrap(); Ok(())
            }));
            entered_rx.recv().unwrap();
            let rest: Vec<_> = (1..=4).map(|n| s.spawn(move || gate.call(1, 0, n, |v| {
                assert_eq!(v.len(), 4); Err(-7)
            }))).collect();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if gate.state.lock().unwrap().pending.len() == 4 { break; }
                if std::time::Instant::now() >= deadline { release_tx.send(()).unwrap(); panic!("queue did not fill"); }
                std::thread::yield_now();
            }
            release_tx.send(()).unwrap();
            assert_eq!(first.join().unwrap(), Ok(()));
            for t in rest { assert_eq!(t.join().unwrap(), Err(-7)); }
        });
        assert_eq!(gate.stats[1].load(Ordering::Relaxed), 2);
        assert_eq!(gate.stats[2].load(Ordering::Relaxed), 4);
    }
}
