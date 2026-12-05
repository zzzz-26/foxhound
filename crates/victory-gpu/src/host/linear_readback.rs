//! Explicit texture-to-buffer copies publish only their destination rows after completion.

use super::{Deferred, HostList};
use crate::resource::ReadbackRows;
use crate::texback::Ticket;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::{D3D12_RANGE, ID3D12Resource};

pub(super) struct Readback {
    pub(super) buffer: ID3D12Resource,
    pub(super) target: Arc<Ticket>,
    pub(super) rows: ReadbackRows,
}

impl ReadbackRows {
    /// Offsets in the source and destination and the number of bytes. Collapse
    /// adjacent rows only when both layouts are contiguous across that boundary.
    fn spans(self, source_pitch: usize) -> impl ExactSizeIterator<Item = (usize, usize, usize)> {
        let packed_rows = self.pitch == self.row && source_pitch == self.row;
        let whole = packed_rows && self.slice_pitch == self.row * self.rows;
        let per_slice = if packed_rows { 1 } else { self.rows };
        let count = if whole { 1 } else { self.depth * per_slice };
        let len = if whole {
            self.row * self.rows * self.depth
        } else if packed_rows {
            self.row * self.rows
        } else {
            self.row
        };
        (0..count).map(move |i| {
            let (slice, line) = (i / per_slice, i % per_slice);
            (
                (slice * self.rows + line) * source_pitch,
                slice * self.slice_pitch + line * self.pitch,
                len,
            )
        })
    }

    fn ranges(self, at: usize) -> impl Iterator<Item = (usize, usize)> {
        let spans = self.spans(self.row);
        // Very tall partial copies keep one conservative interval. Publication
        // itself always preserves padding, even in that case.
        let envelope = (spans.len() > 256).then(|| (at, at + self.guest_bytes()));
        let n = if envelope.is_some() { 0 } else { spans.len() };
        envelope.into_iter().chain(
            spans
                .take(n)
                .map(move |(_, dst, len)| (at + dst, at + dst + len)),
        )
    }
}

impl Deferred {
    pub(super) fn publication_ranges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.backs
            .iter()
            .flat_map(|b| b.rows.ranges(b.target.range().0))
            .chain(self.texture_backs.iter().map(crate::texback::Back::range))
    }
}

pub(super) fn pending(runs: &[&HostList]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for list in runs {
        ranges.extend(list.deferred().publication_ranges());
    }
    super::join_ranges(&mut ranges, []);
    ranges
}

/// A host copy used for shader writes cannot stand in for guest bytes still
/// sitting in a readback heap. Give the planner a hard dependency for both
/// readers and overwrites, even when heuristic fill admission is enabled.
pub(super) fn conflicts(pending: &[(usize, usize)], runs: &[&HostList]) -> bool {
    if pending.is_empty() {
        return false;
    }
    let aliases = crate::inplace::publication_aliases(pending).map(|mut a| {
        super::join_ranges(&mut a, []);
        a
    });
    let overlaps = |lo: usize, hi: usize| {
        lo < hi
            && (super::touches(pending, lo, hi)
                || aliases.as_ref().is_none_or(|a| super::touches(a, lo, hi)))
    };
    runs.iter().any(|list| {
        list.deferred()
            .copies
            .iter()
            .any(|step| step_conflicts(step, &overlaps))
    })
}

pub(super) fn value_pending(pending: &[(usize, usize)], at: usize, bytes: usize) -> bool {
    if pending.is_empty() || bytes == 0 {
        return false;
    }
    let end = at.saturating_add(bytes);
    super::touches(pending, at, end)
        || crate::inplace::publication_aliases(pending)
            .is_none_or(|other| other.iter().any(|&(lo, hi)| lo < end && at < hi))
}

/// A single guest Execute call can also contain both the producer list and
/// a later consumer. They cannot share one CPU preparation pass.
pub(super) fn first_boundary(runs: &[&HostList]) -> Option<usize> {
    if runs.len() < 2 {
        return None;
    }
    let mut earlier = Vec::new();
    for (i, list) in runs.iter().enumerate() {
        if conflicts(&earlier, std::slice::from_ref(list)) {
            return Some(i);
        }
        if i + 1 < runs.len() {
            let d = list.deferred();
            if !d.backs.is_empty() || !d.texture_backs.is_empty() {
                super::join_ranges(&mut earlier, d.publication_ranges());
            }
        }
    }
    None
}

fn step_conflicts(step: &super::Step, overlaps: &impl Fn(usize, usize) -> bool) -> bool {
    use super::Step;
    let span = |at: usize, len: usize| overlaps(at, at.saturating_add(len));
    match step {
        Step::Fill(_, at, len)
        | Step::Refresh(_, at, len)
        | Step::GpuWrite(_, at, len)
        | Step::Plane((at, len), _) => span(*at, *len),
        Step::Host(_, (lo, hi)) => overlaps(*lo, *hi),
        Step::Copy(dst, src, len) => span(*src, *len) || span(*dst, *len),
        Step::Placed(p) => span(p.src, p.len) || span(p.dst, p.len),
        Step::Texture(t) => {
            let (at, len) = t.memory();
            span(at, len)
        }
        Step::Run(_) => true,
    }
}

impl Readback {
    pub(super) fn publish(&self) {
        let at = self.target.range().0;
        // A soft mapping can need the exclusive mapping gate. Materialize
        // before taking its read side, then validate the recorded identity.
        if !self.target.valid() {
            stale();
            return;
        }
        for (lo, hi) in self.rows.ranges(at) {
            crate::watch::materialize(lo, hi - lo);
        }
        if !self.target.publish(|| self.write_rows(at)) {
            stale();
        }
    }

    fn write_rows(&self, at: usize) {
        let mut data = std::ptr::null_mut();
        // SAFETY: both retirement paths observed the GPU fence for this list.
        if unsafe { self.buffer.Map(0, None, Some(&mut data)) }.is_err() || data.is_null() {
            crate::watch::lost(
                "a completed texture-to-buffer readback",
                at,
                self.rows.guest_bytes(),
            );
            return;
        }
        let from = data.cast::<u8>().cast_const();
        for (src, dst, bytes) in self.rows.spans(self.rows.row.next_multiple_of(256)) {
            let to = at + dst;
            crate::watch::landing(to, bytes);
            let source = from.wrapping_add(src);
            if !super::write_open(to, source, bytes) {
                // A protection change or a hole in one page must not lose a
                // later writable page. Never retry across a mapping generation.
                super::for_pieces(to, bytes, 4096, |page, len| {
                    crate::watch::writing(page, len);
                    if !super::write_open(page, source.wrapping_add(page - to), len) {
                        crate::watch::lost("texture-to-buffer readback bytes", page, len);
                    }
                });
            }
            crate::watch::wrote(to, bytes);
        }
        let shape = self.rows;
        if super::walls_trace() && shape.depth == 1 && shape.rows == 1 && shape.row <= 96 {
            let mut values = [0f32; 24];
            // SAFETY: read only complete values from the mapped source row.
            unsafe {
                std::ptr::copy_nonoverlapping(from, values.as_mut_ptr().cast(), shape.row & !3)
            };
            tracing::info!(frame = crate::frame::current(), to = format_args!("{at:#x}"),
                bytes = shape.row, values = ?&values[..shape.row / 4], "walls trace: a read-back lands in title memory");
        }
        // SAFETY: this mapping was read only.
        unsafe {
            self.buffer
                .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }))
        };
    }
}

fn stale() {
    static STALE: AtomicU64 = AtomicU64::new(0);
    let total = STALE.fetch_add(1, Ordering::Relaxed) + 1;
    if total.is_power_of_two() {
        tracing::info!(
            total,
            "stage37 linear readbacks rejected after allocation changes (cumulative)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host;

    #[test]
    fn stage37_row_dependencies_exclude_padding_and_bound_large_boxes() {
        let rows = ReadbackRows {
            row: 3,
            rows: 2,
            depth: 2,
            pitch: 8,
            slice_pitch: 32,
        };
        assert_eq!(
            rows.ranges(100).collect::<Vec<_>>(),
            [(100, 103), (108, 111), (132, 135), (140, 143)]
        );
        assert_eq!(
            rows.spans(256).collect::<Vec<_>>(),
            [(0, 0, 3), (256, 8, 3), (512, 32, 3), (768, 40, 3)]
        );
        let tight = ReadbackRows {
            row: 256,
            rows: 2,
            depth: 3,
            pitch: 256,
            slice_pitch: 512,
        };
        assert_eq!(tight.spans(256).collect::<Vec<_>>(), [(0, 0, 1536)]);
        let padded = ReadbackRows {
            rows: 512,
            depth: 1,
            slice_pitch: 4096,
            ..rows
        };
        assert_eq!(padded.ranges(100).collect::<Vec<_>>(), [(100, 4191)]);
    }

    #[test]
    fn stage37_pending_readback_follows_updated_physical_aliases_and_offsets() {
        use crate::inplace::{title_memory_view, views_gone};
        let (a, b, c) = (0x72_0000_0000, 0x73_0000_0000, 0x74_0000_0000);
        let page = 64 << 10;
        title_memory_view(a, 2 * page, 0x3777, 0);
        let pending = [(a + page - 2, a + page + 8)];
        title_memory_view(b, page, 0x3777, page as u64);
        assert!(value_pending(&pending, b + 7, 1));
        assert!(!value_pending(&pending, b + 8, 1));
        views_gone(b, page);
        title_memory_view(b, page, 0x3778, 0);
        title_memory_view(c, page, 0x3777, 0);
        assert!(!value_pending(&pending, b, 1));
        assert!(value_pending(&pending, c + page - 2, 1));
        for (at, len) in [(a, 2 * page), (b, page), (c, page)] {
            views_gone(at, len);
        }
    }

    #[test]
    #[ignore = "requires D3D12, VICTORY_RELAY=2 and its own process"]
    fn stage37_relay_publishes_gpu_rows_before_a_consumer_reads_them() {
        use windows::Win32::Graphics::Direct3D12::{D3D12_FENCE_FLAG_NONE, ID3D12Fence};
        let host = host::host().expect("D3D12 device");
        assert!(host::relay_exact());
        let shape = ReadbackRows {
            row: 3,
            rows: 2,
            depth: 2,
            pitch: 8,
            slice_pitch: 32,
        };
        let mut guest = [0xa4u8; 64];
        let mut observed = [0u8; 64];
        let at = guest.as_mut_ptr() as usize;
        let (upload, mapped) = host.upload_buffer(1024).unwrap();
        let readback = host.read_back_buffer(1024).unwrap();
        let producer = host.new_list().unwrap();
        for row in 0..4 {
            // SAFETY: four rows inside the live upload allocation.
            unsafe { std::ptr::write_bytes(mapped.add(row * 256), (30 + row) as u8, 3) };
        }
        // SAFETY: the source and readback buffer each hold 1024 bytes.
        unsafe {
            producer
                .list
                .CopyBufferRegion(&readback, 0, &upload, 0, 1024)
        };
        producer.defer_read_back(
            readback,
            Ticket::test_linear(at, shape.guest_bytes()),
            shape,
        );
        producer.close();
        let consumer = host.new_list().unwrap();
        consumer.defer_fill(observed.as_mut_ptr(), guest.as_ptr(), 64);
        consumer.close();
        assert_eq!(first_boundary(&[&producer, &consumer]), Some(1));
        assert!(!host::joinable_ranges(
            &host::join_write_ranges([&producer].into_iter()),
            &[&consumer]
        ));
        let gate: ID3D12Fence =
            unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        unsafe { host.queue.Wait(&gate, 1) }.unwrap();
        // Also release the fence if the test unwinds or a submit unexpectedly blocks.
        let (release, go) = std::sync::mpsc::channel::<()>();
        let opener = std::thread::spawn(move || {
            let _ = go.recv_timeout(std::time::Duration::from_secs(10));
            unsafe { gate.Signal(1) }.unwrap();
        });
        host.execute_late(vec![crate::list::Detached::for_test(producer)], vec![0]);
        {
            let line = host::line();
            assert!(conflicts(&line.publications, &[&consumer]));
            assert!(!value_pending(&line.publications, at + 3, 5));
        }
        assert_eq!(guest, [0xa4; 64]);
        release.send(()).unwrap();
        host.execute_late(vec![crate::list::Detached::for_test(consumer)], vec![0]);
        host::settle_now(host::WHY_SYNC);
        opener.join().unwrap();
        let mut wanted = [0xa4; 64];
        for (i, dst) in [0, 8, 32, 40].into_iter().enumerate() {
            wanted[dst..dst + 3].fill((30 + i) as u8);
        }
        assert_eq!(guest, wanted);
        assert_eq!(observed, wanted);
    }
}
