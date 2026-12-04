//! Diagnostics: when each submission began and ended on the card, for the
//! timeline (`crate::timeline`). Lists made ahead, each a timestamp and its
//! way into memory the PC reads, go ahead of and behind every submission
//! while the timeline records.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use windows::core::Interface;

use super::*;

/// Pre-recorded lists cost driver memory, so enlargement is opt-in.
fn capacity() -> usize {
    std::env::var("VICTORY_TIMELINE_STAMPS").ok().and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1024).clamp(128, 4096)
}

struct Stamps {
    /// The first half the lists that go ahead, then those that go behind.
    lists: Vec<ID3D12CommandList>,
    capacity: usize,
    fences: Vec<AtomicU64>,
    /// The mapping of what they write, a tick count each.
    back: usize,
    /// Keeps it all.
    _kept: (ID3D12CommandAllocator, ID3D12QueryHeap, ID3D12Resource),
    /// The card's ticks and the PC's counter at one moment.
    calibrated: (u64, u64),
}

// SAFETY: free-threaded objects, and a mapping only read.
unsafe impl Send for Stamps {}
// SAFETY: as above.
unsafe impl Sync for Stamps {}

static STAMPS: OnceLock<Option<Stamps>> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Makes the lists, before the recording begins.
pub(crate) fn timeline_ready() {
    let Some(host) = host() else {
        return;
    };
    STAMPS.get_or_init(|| match host.make_stamps() {
        Ok(stamps) => Some(stamps),
        Err(e) => {
            tracing::warn!(error = %e, "the timeline is without the card's times");
            None
        }
    });
}

/// The place of the next submission's stamps, if the timeline records.
pub(super) fn take() -> Option<usize> {
    if !crate::timeline::stamping() { return None; }
    let stamps = STAMPS.get()?.as_ref()?;
    let at = NEXT.fetch_add(1, Ordering::Relaxed);
    (at < stamps.capacity).then_some(at)
}

/// The list that goes ahead of the submission at `at`, and the one behind.
pub(super) fn lists(at: usize) -> Option<(ID3D12CommandList, ID3D12CommandList)> {
    let stamps = STAMPS.get()?.as_ref()?;
    Some((stamps.lists.get(at)?.clone(), stamps.lists.get(stamps.capacity + at)?.clone()))
}

/// By place, from when to when a submission ran on the card, in ticks of
/// the PC's counter. Once the card has run them.
pub(crate) fn timeline_stamps() -> Vec<(u64, u64)> {
    let Some(Some(stamps)) = STAMPS.get() else { return Vec::new(); };
    let requested = NEXT.load(Ordering::Relaxed);
    let out = times(requested.min(stamps.capacity));
    tracing::info!(requested, capacity = stamps.capacity, usable = out.iter().filter(|&&(a,b)| a != 0 && b > a).count(),
        exhausted = requested.saturating_sub(stamps.capacity), "timeline timestamp slots (process lifetime)");
    out
}

/// Mark a timestamp pair readable only once its own queue signal completes.
/// Never reset or reuse a slot during this process, even for multiple captures:
/// an incomplete tail may still be writing to the mapped result buffer.
pub(crate) fn stamp_sent(at: usize, fence: u64) {
    if let Some(Some(stamps)) = STAMPS.get() {
        if let Some(slot) = stamps.fences.get(at) { slot.store(fence, Ordering::Release); }
    }
}

/// The first `taken` of them, after their individual fences complete.
fn times(taken: usize) -> Vec<(u64, u64)> {
    let (Some(Some(stamps)), Some(host)) = (STAMPS.get(), host()) else {
        return Vec::new();
    };
    let (mut card, mut pc) = (0, 0);
    // SAFETY: plain queries; the mapping holds twice `most` tick counts.
    let (frequency, back, completed) = unsafe {
        if host.queue.GetClockCalibration(&mut card, &mut pc).is_err() {
            return Vec::new();
        }
        let frequency = host.queue.GetTimestampFrequency().unwrap_or(0);
        (frequency, stamps.back as *const u64, host.fence.GetCompletedValue())
    };
    if frequency == 0 || completed == u64::MAX {
        return Vec::new();
    }
    // By the two calibrations, the card's clock as it ran between them.
    let (card0, pc0) = stamps.calibrated;
    let rate = match card.saturating_sub(card0) {
        0 => crate::timeline::frequency() as f64 / frequency as f64,
        passed => pc.saturating_sub(pc0) as f64 / passed as f64,
    };
    let place = |ticks: u64| (pc0 as f64 + (ticks as f64 - card0 as f64) * rate) as u64;
    (0..taken)
        .map(|at| {
            let fence = stamps.fences[at].load(Ordering::Acquire);
            if fence == 0 || fence > completed { return (0, 0); }
            // SAFETY: both queries precede this completed signal, and this
            // pair is never reused. Other pairs may still be GPU-written.
            let (from, to) = unsafe { (back.add(at).read_volatile(), back.add(stamps.capacity + at).read_volatile()) };
            if from == 0 || to <= from { (0, 0) } else { (place(from), place(to)) }
        })
        .collect()
}

impl Host {
    fn make_stamps(&self) -> windows::core::Result<Stamps> {
        let most = capacity();
        let Some((buffer, back)) = self.shared_buffer(16 * most as u64) else {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY));
        };
        // SAFETY: plain object creation; a fresh mapping of that size.
        unsafe {
            std::ptr::write_bytes(back, 0, 16 * most);
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2 * most as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let mut lists = Vec::with_capacity(2 * most);
            for at in 0..2 * most as u32 {
                let list: ID3D12GraphicsCommandList =
                    self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, at);
                list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, at, 1, &buffer, u64::from(at) * 8);
                list.Close()?;
                lists.push(list.cast()?);
            }
            let (mut card, mut pc) = (0, 0);
            self.queue.GetClockCalibration(&mut card, &mut pc)?;
            Ok(Stamps {
                lists,
                capacity: most,
                fences: (0..most).map(|_| AtomicU64::new(0)).collect(),
                back: back as usize,
                _kept: (allocator, heap, buffer),
                calibrated: (card, pc),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What goes ahead of and behind a submission says when it ran, by the
    /// PC's own counter.
    #[test]
    fn a_submissions_times_are_the_pcs() {
        let Some(host) = host() else {
            return;
        };
        timeline_ready();
        let Some((ahead, behind)) = lists(5) else {
            return;
        };
        let sent = crate::timeline::ticks();
        {
            let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            // Behind every submission published and not sent yet
            // (`VICTORY_SUBMIT_SPLIT`), whose fence values are lower.
            super::wait_sent();
            *submitted += 1;
            // SAFETY: closed lists; the fence and event are the host's, under
            // its lock.
            unsafe {
                host.queue.ExecuteCommandLists(&[Some(ahead), Some(behind)]);
                host.queue.Signal(&host.fence, *submitted).unwrap();
                stamp_sent(5, *submitted);
                host.fence.SetEventOnCompletion(*submitted, host.event).unwrap();
                WaitForSingleObject(host.event, INFINITE);
            }
        }
        let done = crate::timeline::ticks();
        let times = times(6);
        assert_eq!(times[4], (0, 0), "not run");
        let (from, to) = times[5];
        // (The two clocks agree to some tens of microseconds.)
        let near = 2_000;
        assert!(from <= to && from + near >= sent && to <= done + near, "{sent} {from} {to} {done}");
    }
}
