//! Clamps of many executions in one pass: the arguments of every indirect
//! execution between two points where they may change are bounded together,
//! at the first of them.
//!
//! The executions that come after it are not known yet when the pass is
//! recorded, so it reads what to clamp from a table of jobs in upload
//! memory, which the CPU goes on filling while the list is recorded: the
//! pass is as wide as the table and its threads past the count do nothing.
//! An execution that asks for a record already in the table (the title's
//! tile classes) reads the same clamped one.
//!
//! What the records charge the list's budget is as for records clamped
//! alone, times the executions that read them.

use windows::Win32::Graphics::Direct3D12::*;

use super::{Clamp, uav_barrier};
use crate::host::transition;

/// The jobs of one pass.
pub(crate) const JOBS: u32 = 256;
/// The bytes of its table in upload memory: the count, then the jobs.
pub(crate) const TABLE: u64 = 16 + 16 * JOBS as u64;
/// The bytes of a clamped record's place in the scratch buffer.
pub(crate) const SLOT: u32 = 32;
/// The source buffers a pass can read.
pub(crate) const SOURCES: usize = 4;
/// The most executions charged by one job: the most a record costs (2^26)
/// as often still fits 32 bits.
pub(crate) const TIMES: u32 = 31;

pub(crate) const SOURCE: &str = crate::shader_sources::INDIRECT_BATCH_CLAMP;

/// The words of a record of `kind` (PC argument numbering).
pub(crate) fn words(kind: u32) -> Option<u32> {
    super::min_stride(kind).map(|bytes| bytes / 4)
}

/// A job's first word.
pub(crate) fn job(source: u32, kind: u32, times: u32) -> u32 {
    source | (kind << 4) | (words(kind).unwrap_or(0) << 8) | (times << 16)
}

/// The jobs of a pass as the CPU fills them ([`SOURCE`]), and where it
/// keeps which record is where.
#[derive(Default)]
pub(crate) struct Table {
    /// The table in upload memory ([`TABLE`] bytes).
    at: usize,
    /// The place of the first clamped record in the scratch buffer.
    base: u32,
    /// The host copies it can read, by number ([`crate::shadow::Shadow::id`];
    /// 0: none).
    sources: [u64; SOURCES],
    jobs: Jobs,
}

type Record = (u32, u32, u32);
const FLAT_SLOTS: usize = 2 * JOBS as usize;

enum Jobs {
    Original {
        times: Vec<u32>,
        known: std::collections::HashMap<Record, u32>,
    },
    Flat(Box<FlatJobs>),
}

impl Default for Jobs {
    fn default() -> Self {
        Self::Original { times: Vec::new(), known: std::collections::HashMap::new() }
    }
}

/// A pass can publish only JOBS jobs, so even if every job has a different
/// record, the lookup remains at most half full. The GPU table is separate.
struct FlatJobs {
    keys: [u64; FLAT_SLOTS],
    values: [u32; FLAT_SLOTS],
    times: [u32; JOBS as usize],
    len: u32,
}

impl FlatJobs {
    fn new() -> Self {
        Self { keys: [0; FLAT_SLOTS], values: [0; FLAT_SLOTS], times: [0; JOBS as usize], len: 0 }
    }

    fn key((source, offset, kind): Record) -> u64 {
        debug_assert!(source < SOURCES as u32 && kind < 16);
        1 + ((u64::from(offset) << 6) | (u64::from(source) << 4) | u64::from(kind))
    }

    fn slot(&self, key: u64) -> usize {
        let mut hash = key;
        hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d049bb133111eb);
        hash ^= hash >> 31;
        let mut slot = hash as usize & (FLAT_SLOTS - 1);
        while self.keys[slot] != 0 && self.keys[slot] != key {
            slot = (slot + 1) & (FLAT_SLOTS - 1);
        }
        slot
    }
}

impl Jobs {
    fn use_flat() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| crate::switch::on("VICTORY_INDIRECT_BATCH_FLAT"))
    }

    fn repeat(&mut self, record: Record) -> Option<(u32, u32)> {
        let (job, times) = match self {
            Self::Original { known, times } => (*known.get(&record)?, times.as_mut_slice()),
            Self::Flat(flat) => {
                let key = FlatJobs::key(record);
                let slot = flat.slot(key);
                if flat.keys[slot] == 0 {
                    return None;
                }
                (flat.values[slot], flat.times.as_mut_slice())
            }
        };
        let times = &mut times[job as usize];
        if *times >= TIMES {
            return None;
        }
        *times += 1;
        Some((job, *times))
    }

    fn add(&mut self, record: Record) -> Result<u32, PlaceError> {
        match self {
            Self::Original { times, known } => {
                let job = times.len() as u32;
                if job == JOBS {
                    return Err(PlaceError::Capacity);
                }
                times.push(1);
                known.insert(record, job);
                Ok(job)
            }
            Self::Flat(flat) => {
                let job = flat.len;
                if job == JOBS {
                    return Err(PlaceError::Capacity);
                }
                let key = FlatJobs::key(record);
                let slot = flat.slot(key);
                flat.keys[slot] = key;
                flat.values[slot] = job;
                flat.times[job as usize] = 1;
                flat.len += 1;
                Ok(job)
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PlaceError {
    Source,
    Record,
    Capacity,
}

impl Table {
    /// A table at `at`, with no job yet.
    ///
    /// # Safety
    /// `at` is [`TABLE`] bytes of mapped upload memory, 4-byte aligned, that
    /// live until the list that reads them is recorded and is not run
    /// before.
    pub(crate) unsafe fn new(at: *mut u8, base: u32, sources: [u64; SOURCES]) -> Table {
        // SAFETY: the caller's.
        unsafe { at.cast::<u32>().write_volatile(0) };
        let jobs = if Jobs::use_flat() { Jobs::Flat(Box::new(FlatJobs::new())) } else { Jobs::default() };
        Table { at: at as usize, base, sources, jobs }
    }

    /// The place in the scratch buffer of the record of `kind` at `offset`
    /// of the host copy `id`, once the pass has run: a job of it is added if
    /// there is none. Report why a record cannot share this pass.
    pub(crate) fn try_place(&mut self, id: u64, offset: u64, kind: u32) -> Result<u64, PlaceError> {
        let source = self.sources.iter().position(|&s| s == id).ok_or(PlaceError::Source)? as u32;
        let offset = u32::try_from(offset).ok().filter(|o| o.is_multiple_of(4)).ok_or(PlaceError::Record)?;
        let bytes = words(kind).ok_or(PlaceError::Record)? * 4;
        offset.checked_add(bytes).ok_or(PlaceError::Record)?;
        let key = (source, offset, kind);
        let table = self.at as *mut u32;
        let place = |i: u32| u64::from(self.base + i * SLOT);
        if let Some((i, times)) = self.jobs.repeat(key) {
            // SAFETY: the job's own word of the table ([`Table::new`]).
            unsafe { table.add(4 + 4 * i as usize).write_volatile(job(source, kind, times)) };
            return Ok(place(i));
        }
        let i = self.jobs.add(key)?;
        // SAFETY: inside the table: fewer than [`JOBS`] jobs before it.
        unsafe {
            let to = table.add(4 + 4 * i as usize);
            to.write_volatile(job(source, kind, 1));
            to.add(1).write_volatile(offset);
            to.add(2).write_volatile(self.base + i * SLOT);
            to.add(3).write_volatile(0);
            table.write_volatile(i + 1);
        }
        Ok(place(i))
    }

    #[cfg(test)]
    pub(crate) fn place(&mut self, id: u64, offset: u64, kind: u32) -> Option<u64> {
        self.try_place(id, offset, kind).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(words: &mut [u32], base: u32, flat: bool) -> Table {
        words[0] = 0;
        let jobs = if flat { Jobs::Flat(Box::new(FlatJobs::new())) } else { Jobs::default() };
        Table { at: words.as_mut_ptr() as usize, base, sources: [7, 8, 7, 0], jobs }
    }

    #[test]
    fn stage21_flat_matches_original_for_seeded_passes() {
        let mut seed = 187u64;
        for pass in 0..96 {
            let mut original = [u32::MAX; TABLE as usize / 4];
            let mut flat = original;
            let base = pass * SLOT;
            let mut a = table(&mut original, base, false);
            let mut b = table(&mut flat, base, true);
            for i in 0..1024 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let r = (seed >> 32) as usize;
                let (id, offset, kind) = if i % 4 == 0 {
                    (7, 16, 10)
                } else {
                    let id = [7, 8, 0, 4][r & 3];
                    let offset = match r % 29 {
                        0 => u64::MAX,
                        1 => u64::from(u32::MAX - 3),
                        2 => 17,
                        _ => ((r >> 8) % 512 * 4) as u64,
                    };
                    (id, offset, [0, 1, 2, 10, 3][(r >> 4) % 5])
                };
                assert_eq!(a.try_place(id, offset, kind), b.try_place(id, offset, kind));
                assert_eq!(original, flat, "pass {pass}, request {i}");
            }
        }
    }

    #[test]
    #[ignore = "CPU comparison; run optimized with --ignored --nocapture"]
    fn stage21_flat_cpu_bench() {
        use std::{hint::black_box, time::Instant};
        for requests in [8usize, 32, 128, 512] {
            for distinct in [4, 64, 512] {
                let trace: Vec<_> = (0..requests)
                    .map(|i| (7 + (i % 2) as u64, ((i / 2) % distinct * 16) as u64, 2))
                    .collect();
                for pair in 0..7 {
                    let mut elapsed = [0.0; 2];
                    for flat in [pair % 2 == 1, pair % 2 == 0] {
                        let mut words = [0; TABLE as usize / 4];
                        let passes = 32768 / requests;
                        let start = Instant::now();
                        for _ in 0..passes {
                            let mut current = table(black_box(&mut words), 0, flat);
                            for &(id, offset, kind) in black_box(&trace) {
                                let _ = black_box(current.try_place(id, offset, kind));
                            }
                            black_box(&words);
                        }
                        elapsed[usize::from(flat)] = start.elapsed().as_nanos() as f64 / (passes * requests) as f64;
                    }
                    println!("stage21_csv,flat,{requests},{distinct},{pair},{:.3},{:.3}", elapsed[0], elapsed[1]);
                }
            }
        }
        println!("stage21_sizes,table={},flat_payload={}", std::mem::size_of::<Table>(), std::mem::size_of::<FlatJobs>());
    }

    #[test]
    fn flat_preserves_upload_words_and_capacity_errors() {
        let mut original = [u32::MAX; TABLE as usize / 4];
        let mut flat = original;
        original[0] = 0;
        flat[0] = 0;
        let mut a = Table {
            at: original.as_mut_ptr() as usize,
            base: u32::MAX - JOBS * SLOT,
            sources: [7, 8, 7, 0],
            jobs: Jobs::default(),
        };
        let mut b = Table {
            at: flat.as_mut_ptr() as usize,
            jobs: Jobs::Flat(Box::new(FlatJobs::new())),
            sources: a.sources,
            base: a.base,
        };
        let mut compare = |id, offset, kind| {
            let expected = a.try_place(id, offset, kind);
            assert_eq!(b.try_place(id, offset, kind), expected);
            assert_eq!(original, flat);
            expected
        };
        // Fill the pass with distinct keys and leave one repeat exhausted.
        for slot in 0..JOBS {
            assert!(compare(7, u64::from(slot) * 4, 2).is_ok());
        }
        for _ in 1..TIMES {
            assert!(compare(7, 0, 2).is_ok());
        }
        assert_eq!(compare(7, 0, 2), Err(PlaceError::Capacity));
        assert!(compare(7, 4, 2).is_ok());
        assert_eq!(compare(9, u64::MAX, 99), Err(PlaceError::Source));
        assert_eq!(compare(8, u64::from(u32::MAX - 3), 2), Err(PlaceError::Record));
        assert_eq!(compare(0, 0, 99), Err(PlaceError::Record));
    }
}

/// Records the pass over the table at `jobs` (a host address) into `dst`,
/// which is in state `before` and left in `INDIRECT_ARGUMENT`: after every
/// earlier shader write (the title's argument passes), before what reads
/// the clamped records.
pub(super) fn record(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    (dst, before): (&ID3D12Resource, D3D12_RESOURCE_STATES),
    budget: u64,
    sources: [u64; SOURCES],
    jobs: u64,
) {
    let after = transition(
        dst,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
    );
    // SAFETY: an open list; our root signature and pipeline; live buffers:
    // the sources and the table are read in the common state (promoted).
    unsafe {
        l.ResourceBarrier(&[
            uav_barrier(),
            transition(dst, before, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ]);
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        for (i, source) in sources.into_iter().enumerate() {
            l.SetComputeRootShaderResourceView(i as u32, source);
        }
        l.SetComputeRootShaderResourceView(SOURCES as u32, jobs);
        l.SetComputeRootUnorderedAccessView(SOURCES as u32 + 1, dst.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(SOURCES as u32 + 2, budget);
        l.Dispatch(JOBS.div_ceil(64), 1, 1);
        // Nothing else the pass writes is read before the next full wait
        // (the budget, by the next pass): only the records have to be there.
        l.ResourceBarrier(&[after]);
    }
}
