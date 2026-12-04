//! FIFO admission for the global title-memory mapping exclusion.
//!
//! This is deliberately not range locking: a one-page request may take a
//! larger native view away temporarily. No reader can overlap a writer.
//! Consecutive readers may share the gate; a writer at the head of the
//! queue stops later readers, and a queued reader cannot be overtaken by
//! newly arriving writers. The state mutex is never held while accessing
//! title memory, doing a native mapping, or waiting on another subsystem.

use std::marker::PhantomData;
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};
#[cfg(feature = "diagnostics")]
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind { Read, Write }

struct State {
    next: u64,
    serving: u64,
    readers: usize,
    writer: bool,
    #[cfg(feature = "diagnostics")]
    stats: Stats,
}

#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, Default)]
struct Stats {
    grants: [u64; 2],
    queued: [u64; 2],
    wait_us: [u64; 2],
    longest_us: [u64; 2],
    peak_queue: u64,
    peak_readers: usize,
    released: u64,
}

impl State {
    const fn new() -> Self {
        Self {
            next: 0, serving: 0, readers: 0, writer: false,
            #[cfg(feature = "diagnostics")]
            stats: Stats { grants: [0; 2], queued: [0; 2], wait_us: [0; 2], longest_us: [0; 2], peak_queue: 0, peak_readers: 0, released: 0 },
        }
    }

    fn waiting(&self) -> bool { self.next != self.serving }

    fn can_enter(&self, ticket: u64, kind: Kind) -> bool {
        ticket == self.serving && !self.writer && (kind == Kind::Read || self.readers == 0)
    }

    fn enter(&mut self, kind: Kind) {
        debug_assert!(!self.writer);
        match kind {
            Kind::Read => self.readers += 1,
            Kind::Write => {
                debug_assert_eq!(self.readers, 0);
                self.writer = true;
            }
        }
        #[cfg(feature = "diagnostics")]
        {
            self.stats.grants[usize::from(kind == Kind::Write)] += 1;
            self.stats.peak_readers = self.stats.peak_readers.max(self.readers);
        }
    }
}

pub(super) struct Gate {
    state: Mutex<State>,
    changed: Condvar,
    #[cfg(feature = "diagnostics")]
    try_refused: AtomicU64,
}

impl Gate {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(State::new()), changed: Condvar::new(),
            #[cfg(feature = "diagnostics")]
            try_refused: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn acquire(&self, kind: Kind) -> Guard<'_> {
        let mut s = self.lock();
        let ticket = s.next;
        s.next = s.next.wrapping_add(1);
        #[cfg(feature = "diagnostics")]
        let began = if !s.can_enter(ticket, kind) {
            let i = usize::from(kind == Kind::Write);
            s.stats.queued[i] += 1;
            s.stats.peak_queue = s.stats.peak_queue.max(s.next.wrapping_sub(s.serving));
            Some(std::time::Instant::now())
        } else { None };
        while !s.can_enter(ticket, kind) {
            s = self.changed.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        #[cfg(feature = "diagnostics")]
        if let Some(began) = began {
            let i = usize::from(kind == Kind::Write);
            let us = began.elapsed().as_micros() as u64;
            s.stats.wait_us[i] += us;
            s.stats.longest_us[i] = s.stats.longest_us[i].max(us);
        }
        s.enter(kind);
        s.serving = s.serving.wrapping_add(1);
        // A following reader may join this cohort. A following writer will
        // wait for the last reader to leave. No wake on the uncontended path.
        let wake = kind == Kind::Read && s.waiting();
        drop(s);
        if wake { self.changed.notify_all(); }
        Guard { gate: self, kind, _not_send: PhantomData }
    }

    pub(super) fn read(&self) -> Guard<'_> { self.acquire(Kind::Read) }
    pub(super) fn write(&self) -> Guard<'_> { self.acquire(Kind::Write) }

    pub(super) fn try_read(&self) -> Option<Guard<'_>> {
        // Some callers have another way to read and must never wait here,
        // including on the admission mutex. Do not barge ahead of a ticket.
        let mut s = match self.state.try_lock() {
            Ok(s) => s,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                #[cfg(feature = "diagnostics")]
                self.try_refused.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        if s.writer || s.waiting() {
            #[cfg(feature = "diagnostics")]
            self.try_refused.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        s.enter(Kind::Read);
        drop(s);
        Some(Guard { gate: self, kind: Kind::Read, _not_send: PhantomData })
    }

    fn release(&self, kind: Kind) {
        let mut s = self.lock();
        match kind {
            Kind::Read => {
                debug_assert_ne!(s.readers, 0);
                s.readers -= 1;
            }
            Kind::Write => {
                debug_assert!(s.writer);
                s.writer = false;
            }
        }
        let wake = s.waiting() && s.readers == 0 && !s.writer;
        #[cfg(feature = "diagnostics")]
        let report = {
            s.stats.released += 1;
            s.stats.released.is_power_of_two().then_some(s.stats)
        };
        drop(s);
        if wake { self.changed.notify_all(); }
        // Report only after relinquishing the logical gate and state lock.
        #[cfg(feature = "diagnostics")]
        if let Some(v) = report {
            tracing::info!(
                released = v.released, reads = v.grants[0], writes = v.grants[1],
                queued_reads = v.queued[0], queued_writes = v.queued[1],
                read_wait_us = v.wait_us[0], write_wait_us = v.wait_us[1],
                max_read_wait_us = v.longest_us[0], max_write_wait_us = v.longest_us[1],
                peak_queue = v.peak_queue, peak_readers = v.peak_readers,
                try_refused = self.try_refused.load(Ordering::Relaxed),
                "stage31 mapping gate admission (cumulative)"
            );
        }
    }
}

// Like the old std RwLock guards, a guard is thread-affine. In particular
// Remapping's CHANGING bookkeeping belongs to the thread that acquired it.
pub(super) struct Guard<'a> {
    gate: &'a Gate,
    kind: Kind,
    _not_send: PhantomData<std::sync::RwLockReadGuard<'a, ()>>,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) { self.gate.release(self.kind); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(10);

    fn queued(g: &Gate, n: u64) {
        let until = Instant::now() + LIMIT;
        loop {
            { let s = g.lock(); if s.next.wrapping_sub(s.serving) == n { return; } }
            assert!(Instant::now() < until, "ticket never queued");
            std::thread::yield_now();
        }
    }

    #[test]
    fn stage31_reader_cannot_be_overtaken_by_new_writers() {
        let g = Arc::new(Gate::new());
        let old = g.write();
        let (tx, rx) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let reader = {
            let (g, tx) = (g.clone(), tx.clone());
            std::thread::spawn(move || {
                let _guard = g.read();
                tx.send(0).unwrap();
                released.recv_timeout(LIMIT).unwrap();
            })
        };
        queued(&g, 1);
        let writer = {
            let g = g.clone();
            std::thread::spawn(move || { let _guard = g.write(); tx.send(1).unwrap(); })
        };
        queued(&g, 2);
        assert!(g.try_read().is_none());
        drop(old);
        assert_eq!(rx.recv_timeout(LIMIT).unwrap(), 0);
        assert!(rx.try_recv().is_err());
        assert!(g.try_read().is_none()); // writer at the head, no barging
        release.send(()).unwrap();
        assert_eq!(rx.recv_timeout(LIMIT).unwrap(), 1);
        reader.join().unwrap();
        writer.join().unwrap();
    }

    #[test]
    fn stage31_reader_cohort_then_writer_then_reader() {
        let g = Arc::new(Gate::new());
        let old = g.write();
        let (tx, rx) = mpsc::channel();
        let mut workers = Vec::new();
        let mut releases = Vec::new();
        for (i, kind) in [Kind::Read, Kind::Read, Kind::Write, Kind::Read].into_iter().enumerate() {
            let (release, released) = mpsc::channel();
            releases.push(release);
            let (g2, tx2) = (g.clone(), tx.clone());
            workers.push(std::thread::spawn(move || {
                let _guard = g2.acquire(kind);
                tx2.send(i).unwrap();
                released.recv_timeout(LIMIT).unwrap();
            }));
            queued(&g, (i + 1) as u64);
        }
        drop(old);
        let mut pair = [rx.recv_timeout(LIMIT).unwrap(), rx.recv_timeout(LIMIT).unwrap()];
        pair.sort_unstable();
        assert_eq!(pair, [0, 1]);
        assert!(g.try_read().is_none());
        releases[0].send(()).unwrap();
        assert!(rx.try_recv().is_err());
        releases[1].send(()).unwrap();
        assert_eq!(rx.recv_timeout(LIMIT).unwrap(), 2);
        releases[2].send(()).unwrap();
        assert_eq!(rx.recv_timeout(LIMIT).unwrap(), 3);
        releases[3].send(()).unwrap();
        for worker in workers { worker.join().unwrap(); }
        assert!(g.try_read().is_some());
    }

    #[test]
    fn stage31_mixed_readers_writers_preserve_exclusion() {
        let g = Gate::new();
        let active_readers = AtomicUsize::new(0);
        let active_writers = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (g, readers, writers) = (&g, &active_readers, &active_writers);
                scope.spawn(move || {
                    for j in 0..1000 {
                        if (i + j) % 3 == 0 {
                            let _guard = g.write();
                            assert_eq!(writers.fetch_add(1, Ordering::SeqCst), 0);
                            assert_eq!(readers.load(Ordering::SeqCst), 0);
                            std::hint::spin_loop();
                            assert_eq!(writers.fetch_sub(1, Ordering::SeqCst), 1);
                        } else {
                            let _guard = g.try_read().unwrap_or_else(|| g.read());
                            readers.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(writers.load(Ordering::SeqCst), 0);
                            std::hint::spin_loop();
                            readers.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        assert_eq!(active_readers.load(Ordering::SeqCst), 0);
        assert_eq!(active_writers.load(Ordering::SeqCst), 0);
        assert!(!g.lock().waiting());
    }

    #[test]
    fn stage31_try_read_never_blocks_on_admission_mutex() {
        let g = Gate::new();
        let state = g.lock();
        assert!(g.try_read().is_none());
        drop(state);
        assert!(g.try_read().is_some());
    }
}
