//! Host memory for the textures the title fills, and for their staging
//! buffers, cut from blocks made once.
//!
//! Each such texture had an allocation of its own and its staging buffer
//! another. On an RX 7900 XTX an allocation takes about 310 microseconds
//! whatever its size, on one thread (`texture::allocation_costs`), and a
//! texture cut from a block 6: the pass that makes the textures shaders
//! pick by index (`draw.rs` `heap_textures`) got through 350-500 of the
//! 24,000 queued when the world loads in each of its 250 ms turns, some
//! forty seconds of a world without its textures.
//! `VICTORY_TEXTURE_POOL=0` makes every one an allocation of its own again.
//!
//! A piece given back is used again only two seconds later (nothing the card
//! was told before that is still running: Windows resets a card that takes
//! that long over one submission), and by then no list names it (the owners' rule, as for allocations of their own): a
//! texture's piece comes back when the last reference to the host texture
//! goes (an object of ours the texture holds says so), a staging buffer's
//! when the last list that recorded its copy is reset.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Bytes of a block; pieces of more than half of one are not pooled (with
/// blocks made ahead, [`ahead`]: of more than one). Texture blocks in the
/// card's memory take [`texture_block`] instead.
const BLOCK: u64 = 64 << 20;

/// Bytes of a texture block in the card's memory: `VICTORY_TEXTURE_BLOCK_MB`
/// (a power of two from 8 to 256; 64, [`BLOCK`], unless given).
///
/// A block goes back to the card only when no texture is left in it. In 20
/// minutes of play (2026-11-28, a 12 GB RTX card, budget 11,013 MB) 1.1 to 1.9
/// GB lay free inside texture blocks while the card stood past its budget and
/// 24,000 textures were made in the PC's memory: smaller blocks empty sooner
/// (an experiment; pieces over half a block are allocations of their own).
fn texture_block() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_BLOCK_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|mb| mb.is_power_of_two() && (8..=256).contains(mb))
            .map_or(BLOCK, |mb| mb << 20)
    })
}

/// Variable-capacity local heaps. Existing holes are always tried before
/// new capacity; small textures no longer pin a 64 MiB heap by themselves.
pub(crate) fn sized_heaps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEXTURE_HEAPS_SIZED"))
}

fn heap_capacity(max: u64, bytes: u64) -> u64 {
    const MIB: u64 = 1 << 20;
    // Keep the old half-block eligibility rule at the chosen capacity.
    let minimum = if bytes <= 512 * 1024 { 8 * MIB } else { 16 * MIB };
    bytes.saturating_mul(2).checked_next_power_of_two().unwrap_or(max).max(minimum).min(max)
}

/// Whether a piece is cut from the fullest block it fits in, not the first
/// (`VICTORY_POOL_PACK=1`; off unless asked for): the emptiest blocks are
/// left to drain, so that they go back whole ([`texture_block`]'s reason).
fn pack() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_POOL_PACK").is_some_and(|v| v == "1"))
}
/// Whether a texture goes into the newest block of the card's memory that has
/// a place for it, and into a new block when none of the newest has, while
/// the card has room (`VICTORY_POOL_ARRIVAL=1`; off unless set). Only when the
/// card has no room do the holes of older blocks take new textures.
///
/// Why: a block goes back to the card only when no texture is left in it,
/// and a texture is put wherever a hole fits it, so every block ends up
/// holding textures of every age: 95 blocks in a long drive, about 3 GB
/// free inside them, 40 of them under a quarter used, none going back.
/// Textures that arrive together (one area streamed in) leave together; kept
/// together by their time of arrival, the blocks of an area left behind
/// empty out whole. What it risks: more blocks while the card has room (the
/// holes of older blocks wait), which the card's budget then counts.
fn arrival() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_POOL_ARRIVAL").is_some_and(|v| v == "1"))
}

/// Since the start, of the card's texture blocks: pieces put in the newest
/// block ([`arrival`]), blocks made for them, and blocks let go.
static ARRIVALS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Bytes of a PC-memory texture block; smaller so commit pressure does not
/// block pooling or force individual committed allocations.
const PC_BLOCK: u64 = 16 << 20;

/// Experimental: deliberately stop refilling a few fragmented local heaps.
/// Never move live textures or use an unrested piece. If a drain prevents a
/// fitting allocation, cancel that drain rather than force a new heap.
fn drain_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_POOL_DRAIN") || relocate_enabled())
}

pub(crate) fn relocate_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_POOL_RELOCATE"))
}

fn drain_pressure(memory: Option<[u64; 4]>) -> bool {
    memory.is_some_and(|[budget, used, ..]| budget != 0 && u128::from(used) * 100 >= u128::from(budget) * 95)
}

const DRAIN_MAX: usize = 4;
const DRAIN_MS: u64 = 20_000;
const DRAIN_COOLDOWN_MS: u64 = 30_000;
static DRAIN_RELEASED: AtomicU64 = AtomicU64::new(0);
static DRAIN_CANCELLED: AtomicU64 = AtomicU64::new(0);
static DRAIN_SELECTED: AtomicU64 = AtomicU64::new(0);
/// Blocks with nothing in them that are kept.
const SPARE: usize = 2;
/// The same while the card has room ([`room`]): 4 GiB of them.
const SPARE_KEPT: usize = 64;
/// The same of blocks of staging buffers, which are the PC's memory: run
/// crash-1 held 5.2 GB of them.
const STAGING_KEPT: usize = 8;
/// How many are kept now.
static SPARES: AtomicUsize = AtomicUsize::new(SPARE);

/// Sets how many empty blocks stay, by the card's memory (budget and use):
/// [`SPARE_KEPT`] below 85 % ([`crate::host::keep_freed`]), else [`SPARE`].
/// Asked once a second.
pub(crate) fn room(memory: Option<[u64; 4]>) {
    let pressure = crate::residency::pressured();
    let limit = spares(memory, crate::host::keep_freed() && !pressure);
    SPARES.store(limit, Ordering::Relaxed);
    let tick = now();
    // A full pool can become idle while another subsystem needs the VRAM.
    // A busy allocator observes the new limit on its next allocation or tick.
    if let Ok(mut pool) = TEXTURES.try_lock() {
        let draining = drain_enabled();
        let local_limit = if (draining || sized_heaps()) && drain_pressure(memory) { 0 } else if sized_heaps() { limit.min(2) } else { limit };
        if draining || sized_heaps() { pool.spare_override = Some(local_limit); }
        pool.reclaim(tick, local_limit, true);
        if draining { pool.plan_drain(tick, drain_pressure(memory)); }
    }
    if let Ok(mut pool) = STAGING.try_lock() {
        let staging_limit = if crate::residency::critical_commit() {
            0
        } else if pressure {
            1
        } else {
            limit
        };
        if drain_enabled() { pool.spare_override = Some(staging_limit); }
        pool.reclaim(tick, staging_limit, true);
    }
    if let Ok(mut pool) = PC_TEXTURES.try_lock() {
        let pc_limit = if crate::residency::critical_commit() {
            0
        } else if pressure {
            1
        } else {
            limit
        };
        if drain_enabled() || crate::switch::on("VICTORY_PC_RECLAIM_BOUNDED") { pool.spare_override = Some(pc_limit); }
        pool.reclaim(tick, pc_limit, true);
    }
}

fn spares(memory: Option<[u64; 4]>, keep: bool) -> usize {
    match memory {
        Some([budget, used, ..]) if keep && u128::from(used) * 100 < u128::from(budget) * 85 => SPARE_KEPT,
        _ => SPARE,
    }
}

/// Milliseconds until a piece given back is used again. (It was three
/// frames, a tenth of a second while the title shows a loading screen at 30
/// a second, with up to 18 submissions in the air.)
const REST: u64 = 2500;

fn now() -> u64 {
    crate::host::now_ms()
}

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_POOL").is_none_or(|v| v != "0"))
}

/// How many blocks of textures are made ahead, so that one has been there
/// for a while when its first piece is taken (`VICTORY_RIPE_BLOCKS`, 12;
/// 0: none, and new blocks are used at once, as before).
///
/// A page fault of lists already on the card, in a texture made the same
/// tenth of a second as the first piece of a block made for it, lost the
/// device in runs n08 and n11 (2026-11-25): the title gives a slot that
/// those lists read by index a new texture. Why the card does not have the
/// new block's addresses yet is not known (n11 waited for `MakeResident`;
/// `indirect::tests::new_blocks_under_readers` never loses it). A block that
/// every submission begun before its making has left behind ([`Ripe`]) has
/// no such lists: pieces are cut from those first.
fn ahead() -> usize {
    static AHEAD: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *AHEAD.get_or_init(|| std::env::var("VICTORY_RIPE_BLOCKS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(12))
}

/// Submissions begun and finished ([`crate::host::submissions`]), and how
/// many blocks to make ahead (0: every block is ripe at once).
#[derive(Clone, Copy)]
struct Ripe {
    started: u64,
    finished: u64,
    ahead: usize,
}

impl Ripe {
    const ALL: Ripe = Ripe { started: 0, finished: 0, ahead: 0 };

    fn now() -> Ripe {
        let (started, finished) = crate::host::submissions();
        // Not more than are kept ([`room`]): they would go and be made again.
        let spares = SPARES.load(Ordering::Relaxed);
        let spares = if sized_heaps() { spares.min(2) } else { spares };
        Ripe { started, finished, ahead: ahead().min(spares) }
    }

    fn is<B>(self, block: &Block<B>) -> bool {
        self.ahead == 0 || block.made <= self.finished
    }
}

/// Pieces cut from blocks that were not ripe, for want of a ripe one.
static UNRIPE: AtomicU64 = AtomicU64::new(0);

/// The free ranges of a block: start and length, never two that touch; and
/// their bytes.
struct Ranges(BTreeMap<u64, u64>, u64, BTreeSet<(u64, u64)>);

impl Ranges {
    fn new(size: u64) -> Ranges {
        Ranges(BTreeMap::from([(0, size)]), size, if indexed_pack() || cfg!(test) { BTreeSet::from([(size, 0)]) } else { BTreeSet::new() })
    }

    fn remove_range(&mut self, start: u64) -> Option<u64> {
        let size = self.0.remove(&start)?;
        if indexed_pack() || cfg!(test) { self.2.remove(&(size, start)); }
        Some(size)
    }

    fn insert_range(&mut self, start: u64, size: u64) {
        self.0.insert(start, size);
        if indexed_pack() || cfg!(test) { self.2.insert((size, start)); }
    }

    /// The tightest place for `len` bytes at a multiple of `align`: the free
    /// range with the least left over after the alignment, the lowest such on
    /// a tie; an exact fit ends the look. First-fit took the lowest place
    /// always, so small pieces were cut from a block's big ranges while its
    /// small holes stayed: the holes never joined into a whole block for
    /// [`Pool::reclaim`] to give back, and 1.1 to 1.9 GB stood free in blocks
    /// while new textures went to the PC's memory (2026-11-28, a 12 GB RTX card).
    /// The free range's start and length, and the place.
    fn place(&self, len: u64, align: u64) -> Option<(u64, u64, u64)> {
        if indexed_pack() && align != 0 { return self.place_indexed(len, align); }
        self.place_linear(len, align)
    }

    fn place_linear(&self, len: u64, align: u64) -> Option<(u64, u64, u64)> {
        if self.1 < len { return None; }
        let mut best: Option<(u64, u64, u64, u64)> = None;
        for (&start, &size) in self.0.iter() {
            let at = start.next_multiple_of(align);
            if at + len > start + size {
                continue;
            }
            let leftover = start + size - at - len;
            if leftover == 0 {
                return Some((start, size, at));
            }
            // Ascending starts: a strict less keeps the lowest on a tie.
            if best.is_none_or(|(left, ..)| leftover < left) {
                best = Some((leftover, start, size, at));
            }
        }
        best.map(|(_, start, size, at)| (start, size, at))
    }

    fn place_indexed(&self, len: u64, align: u64) -> Option<(u64, u64, u64)> {
        if self.1 < len || align == 0 { return None; }
        let mut best: Option<(u64, u64, u64, u64)> = None;
        for &(size, start) in self.2.range((len, 0)..) {
            // Alignment consumes at most align-1 bytes. Any subsequent
            // range that cannot improve even with that padding is done.
            if best.is_some_and(|(left, ..)| size.saturating_sub(len).saturating_sub(align - 1) > left) { break; }
            let at = start.next_multiple_of(align);
            if at + len > start + size { continue; }
            let candidate = (start + size - at - len, start, size, at);
            if best.is_none_or(|old| candidate < old) { best = Some(candidate); }
        }
        best.map(|(_, start, size, at)| (start, size, at))
    }

    /// Takes the tightest place for `len` bytes at a multiple of `align`.
    fn take(&mut self, len: u64, align: u64) -> Option<u64> {
        let (start, size, at) = self.place(len, align)?;
        self.1 -= len;
        self.remove_range(start);
        if at > start {
            self.insert_range(start, at - start);
        }
        if at + len < start + size {
            self.insert_range(at + len, start + size - at - len);
        }
        Some(at)
    }

    fn give(&mut self, mut start: u64, mut len: u64) {
        self.1 += len;
        if let Some((&before, &size)) = self.0.range(..start).next_back()
            && before + size == start
        {
            self.remove_range(before);
            (start, len) = (before, len + size);
        }
        if let Some(size) = self.remove_range(start + len) {
            len += size;
        }
        self.insert_range(start, len);
    }

    fn whole(&self, size: u64) -> bool {
        self.0.get(&0) == Some(&size)
    }

    /// The longest free range.
    fn longest(&self) -> u64 {
        if indexed_pack() || cfg!(test) { self.2.last().map_or(0, |&(size, _)| size) }
        else { self.0.values().copied().max().unwrap_or(0) }
    }
}

/// A part of a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Piece {
    block: usize,
    start: u64,
    len: u64,
}

struct Block<B> {
    memory: B,
    capacity: u64,
    free: Ranges,
    /// The end of the highest piece ever taken: above it the memory is as
    /// it was made (zeros).
    used_to: u64,
    /// The newest submission begun when it was made ([`Ripe`]).
    made: u64,
    /// When that was (ms).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    since: u64,
    drain_until: u64,
    retry_drain_at: u64,
}

fn pc_sized_heaps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PC_HEAPS_SIZED"))
}

fn indexed_pack() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_POOL_INDEXED"))
}

static INDEX_LOOKS: AtomicU64 = AtomicU64::new(0);
static INDEX_SEARCHES: AtomicU64 = AtomicU64::new(0);

struct Pool<B> {
    // The same ranking used by the old exhaustive best-fit scan. Contains
    // only blocks with free bytes; marked/unripe blocks remain filtered at lookup.
    packing: BTreeSet<(u64, u64, usize)>,
    // Longest hole -> occupancy rank. Large requests skip every block that
    // cannot possibly hold them, without probing its individual holes.
    fits: BTreeSet<(u64, u64, u64, usize)>,
    /// `None`: a block let go, its place to be used again.
    blocks: Vec<Option<Block<B>>>,
    /// Pieces given back, and when each may be used again.
    resting: VecDeque<(u64, Piece)>,
    /// Bytes of the pieces resting: free in the blocks, but not to be taken
    /// until each has rested ([`REST`]).
    resting_bytes: u64,
    /// The empty blocks it was last told to keep, and the most it keeps.
    spare: usize,
    most: usize,
    block_size: u64,
    retry_growth_at: u64,
    spare_override: Option<usize>,
    made_bytes: u64,
    released_bytes: u64,
}

impl<B: Clone> Pool<B> {
    /// `block_size` 0: [`texture_block`].
    const fn new(most: usize, block_size: u64) -> Pool<B> {
        Pool { packing: BTreeSet::new(), fits: BTreeSet::new(), blocks: Vec::new(), resting: VecDeque::new(), resting_bytes: 0, spare: 0, most, block_size, retry_growth_at: 0, spare_override: None, made_bytes: 0, released_bytes: 0 }
    }

    fn rank(&self, i: usize) -> Option<(u64, u64, usize)> {
        let b = self.blocks.get(i)?.as_ref()?;
        (b.free.1 != 0).then_some((b.free.1 * 1024 / b.capacity, b.free.1, i))
    }

    fn unindex(&mut self, i: usize) {
        if (indexed_pack() || cfg!(test)) && let Some(key @ (ratio, free, i)) = self.rank(i) {
            self.packing.remove(&key);
            self.fits.remove(&(self.blocks[i].as_ref().unwrap().free.longest(), ratio, free, i));
        }
    }

    fn index(&mut self, i: usize) {
        if (indexed_pack() || cfg!(test)) && let Some(key @ (ratio, free, i)) = self.rank(i) {
            self.packing.insert(key);
            self.fits.insert((self.blocks[i].as_ref().unwrap().free.longest(), ratio, free, i));
        }
    }

    fn take_from(&mut self, i: usize, len: u64, align: u64) -> Option<u64> {
        self.unindex(i);
        let at = self.blocks.get_mut(i).and_then(Option::as_mut).and_then(|b| b.free.take(len, align));
        self.index(i);
        at
    }

    fn indexed_fit(&self, len: u64, align: u64, ripe: Ripe) -> Option<usize> {
        let mut examined = 0;
        let found = if len >= 256 << 10 {
            self.fits.range((len, 0, 0, 0)..).filter_map(|&(_, ratio, free, i)| {
                examined += 1;
                let b = self.blocks[i].as_ref()?;
                (b.drain_until == 0 && ripe.is(b) && b.free.place(len, align).is_some()).then_some((ratio, free, i))
            }).min().map(|(_, _, i)| i)
        } else {
            self.packing.iter().find_map(|&(_, free, i)| {
                examined += 1;
                let b = self.blocks[i].as_ref()?;
                (free >= len && b.free.longest() >= len && b.drain_until == 0 && ripe.is(b) && b.free.place(len, align).is_some()).then_some(i)
            })
        };
        INDEX_LOOKS.fetch_add(examined, Ordering::Relaxed);
        INDEX_SEARCHES.fetch_add(1, Ordering::Relaxed);
        found
    }

    fn size(&self) -> u64 {
        if self.block_size == 0 { texture_block() } else { self.block_size }
    }

    /// A piece of `len` bytes and the memory it lies in, and whether that
    /// part was ever used before; `make` makes a block when none has room.
    fn take(&mut self, len: u64, align: u64, now: u64, make: impl FnMut() -> Option<B>) -> Option<(Piece, B, bool)> {
        self.take_ripe(len, align, now, Ripe::ALL, make)
    }

    /// The same from a block that is ripe, if one has room; `make` makes one
    /// ahead too, when few are empty.
    fn take_ripe(
        &mut self,
        len: u64,
        align: u64,
        now: u64,
        ripe: Ripe,
        make: impl FnMut() -> Option<B>,
    ) -> Option<(Piece, B, bool)> {
        self.take_with(len, align, now, ripe, pack(), true, make)
    }

    /// [`take_ripe`] with explicit packing (`pack_fullest`: choose the ripe
    /// block with the fewest free bytes so emptier blocks can drain) and
    /// growth control (`allow_grow`: `false` never calls `make` and never
    /// triggers the 500 ms growth backoff).
    #[allow(clippy::too_many_arguments)]
    fn take_with(
        &mut self,
        len: u64,
        align: u64,
        now: u64,
        ripe: Ripe,
        pack_fullest: bool,
        allow_grow: bool,
        mut make: impl FnMut() -> Option<B>,
    ) -> Option<(Piece, B, bool)> {
        self.take_sized_with(len, align, now, ripe, self.size(), pack_fullest, allow_grow, |_| true, |_| make())
    }

    /// Search existing heaps independently of whether growth is allowed.
    /// A hole-only miss must not poison the driver-allocation backoff.
    fn take_sized(&mut self, len: u64, align: u64, now: u64, ripe: Ripe,
        capacity: u64, grow: bool, admit: impl FnMut(u64) -> bool, make: impl FnMut(u64) -> Option<B>,
    ) -> Option<(Piece, B, bool)> {
        self.take_sized_with(len, align, now, ripe, capacity, pack(), grow, admit, make)
    }

    #[allow(clippy::too_many_arguments)]
    fn take_sized_with(&mut self, len: u64, align: u64, now: u64, ripe: Ripe,
        capacity: u64, pack_fullest: bool, grow: bool, mut admit: impl FnMut(u64) -> bool, mut make: impl FnMut(u64) -> Option<B>,
    ) -> Option<(Piece, B, bool)> {
        // With blocks made ahead, what would be an allocation of its own (and
        // new when the card first reads it) lies in one of those too.
        let block_size = self.size();
        if len == 0 || align == 0 || len > if ripe.ahead > 0 { block_size } else { block_size / 2 } {
            return None;
        }
        self.rested(now);
        // First prefer ripe, non-draining blocks. If none fits, a marked
        // ripe block is still preferable to growing or using an unripe heap.
        let mut found = None;
        if pack_fullest && indexed_pack() {
            found = self.indexed_fit(len, align, ripe).and_then(|i| Some((i, self.take_from(i, len, align)?)));
        } else if pack_fullest {
            // The ripe block with the fewest free bytes that has a place.
            let fullest = self
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.as_ref().filter(|b| ripe.is(b) && b.drain_until == 0 && b.free.place(len, align).is_some()).map(|b| (b.free.1 * 1024 / b.capacity, b.free.1, i)))
                .min();
            found = fullest.and_then(|(_, _, i)| Some((i, self.take_from(i, len, align)?)));
        } else {
            for i in 0..self.blocks.len() {
                if self.blocks[i].as_ref().is_some_and(|block| ripe.is(block) && block.drain_until == 0)
                    && let Some(start) = self.take_from(i, len, align)
                {
                    found = Some((i, start));
                    break;
                }
            }
        }
        if found.is_none() {
            // Do not strand usable space and force a new allocation merely
            // to drain a block. Reuse it and give it a cooldown instead.
            for i in 0..self.blocks.len() {
                if self.blocks[i].as_ref().is_some_and(|block| ripe.is(block) && block.drain_until != 0)
                    && let Some(start) = self.take_from(i, len, align)
                {
                    found = Some((i, start));
                    break;
                }
            }
        }
        if found.is_none() && ripe.ahead > 0 {
            // The one that has been there the longest.
            let mut unripe: Vec<(u64, usize)> =
                self.blocks.iter().enumerate().filter_map(|(i, b)| Some((b.as_ref()?.made, i))).collect();
            unripe.sort_unstable();
            found = unripe.into_iter().find_map(|(_, i)| Some((i, self.take_from(i, len, align)?)));
        }
        // A failed block must not trigger another driver call for each
        // small texture. Existing free ranges remain usable during backoff.
        let (i, start) = match found {
            Some(found) => found,
            None => {
                if !grow || capacity < len || !admit(capacity) { return None; }
                let memory = self.grow(now, &mut || make(capacity))?;
                let i = self.add_sized(memory, ripe.started, capacity);
                (i, self.take_from(i, len, align)?)
            }
        };
        if ripe.ahead > 0 {
            if !ripe.is(self.blocks[i].as_ref()?) {
                let n = UNRIPE.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::info!("textures cut from blocks made while lists ran that still run: {n}");
                }
            }
            let empty = self.blocks.iter().flatten().filter(|b| b.free.whole(b.capacity) && b.capacity >= capacity).count();
            #[cfg(windows)]
            let past_budget = self.block_size == 0 && crate::resource::over_budget();
            #[cfg(not(windows))]
            let past_budget = false;
            if grow && !past_budget && empty < ripe.ahead && admit(capacity)
                && let Some(memory) = self.grow(now, &mut || make(capacity))
            {
                self.add_sized(memory, ripe.started, capacity);
            }
        }
        let block = self.blocks[i].as_mut()?;
        if block.drain_until != 0 {
            block.drain_until = 0;
            block.retry_drain_at = now.saturating_add(DRAIN_COOLDOWN_MS);
            DRAIN_CANCELLED.fetch_add(1, Ordering::Relaxed);
        }
        let again = start < block.used_to;
        block.used_to = block.used_to.max(start + len);
        Some((Piece { block: i, start, len }, block.memory.clone(), again))
    }

    // A relocation must consume space in a more occupied existing block.
    // In particular, do not cancel a drain or allocate a new heap.
    fn take_relocation(&mut self, len: u64, align: u64, now: u64, ripe: Ripe, source: usize) -> Option<(Piece, B, bool)> {
        if len == 0 || len > self.size() / 2 { return None; }
        self.rested(now);
        let source_block = self.blocks.get(source)?.as_ref()?;
        let source_free = source_block.free.1 * 1024 / source_block.capacity;
        let (_, i) = self.blocks.iter().enumerate().filter_map(|(i, b)| {
            let b = b.as_ref()?;
            (i != source && b.drain_until == 0 && ripe.is(b) && b.free.1 * 1024 / b.capacity < source_free
                && b.free.place(len, align).is_some()).then_some((b.free.1 * 1024 / b.capacity, i))
        }).min()?;
        let start = self.take_from(i, len, align)?;
        let block = self.blocks[i].as_mut()?;
        let again = start < block.used_to;
        block.used_to = block.used_to.max(start + len);
        Some((Piece { block: i, start, len }, block.memory.clone(), again))
    }

    fn grow(&mut self, now: u64, make: &mut impl FnMut() -> Option<B>) -> Option<B> {
        if now < self.retry_growth_at {
            return None;
        }
        let block = make();
        if block.is_none() {
            self.retry_growth_at = now.saturating_add(500);
        }
        block
    }

    #[cfg(test)]
    fn add(&mut self, memory: B, made: u64) -> usize {
        self.add_sized(memory, made, self.size())
    }

    fn add_sized(&mut self, memory: B, made: u64, capacity: u64) -> usize {
        let i = match self.blocks.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.blocks.push(None);
                self.blocks.len() - 1
            }
        };
        self.made_bytes = self.made_bytes.saturating_add(capacity);
        self.blocks[i] = Some(Block { memory, capacity, free: Ranges::new(capacity), used_to: 0, made, since: crate::host::now_ms(), drain_until: 0, retry_drain_at: 0 });
        self.index(i);
        i
    }

    fn give(&mut self, piece: Piece, now: u64) {
        self.resting_bytes += piece.len;
        self.resting.push_back((now + REST, piece));
    }

    /// Makes the pieces that rested long enough free, and lets go of empty
    /// blocks past [`SPARE`].
    fn rested(&mut self, now: u64) {
        self.reclaim(now, self.spare_override.unwrap_or_else(|| SPARES.load(Ordering::Relaxed)), false);
    }

    fn reclaim(&mut self, now: u64, limit: usize, sweep: bool) {
        let mut any = false;
        while let Some(&(ready, piece)) = self.resting.front()
            && ready <= now
        {
            self.resting.pop_front();
            self.resting_bytes -= piece.len;
            self.unindex(piece.block);
            if let Some(block) = self.blocks[piece.block].as_mut() {
                block.free.give(piece.start, piece.len);
                any |= block.free.whole(block.capacity);
            }
            self.index(piece.block);
        }
        // (Without a piece given back too, once there is less room.)
        let most = limit.min(self.most);
        let previous = std::mem::replace(&mut self.spare, most);
        if sweep || any || most < previous {
            let mut spare = 0;
            for i in 0..self.blocks.len() {
                if let Some(b) = self.blocks[i].as_ref() && b.free.whole(b.capacity) {
                    if b.drain_until != 0 {
                        // All pieces have been returned and rested. The heap
                        // is now safe to drop, even if a spare could be kept.
                        DRAIN_RELEASED.fetch_add(b.capacity, Ordering::Relaxed);
                        self.released_bytes += b.capacity;
                        self.unindex(i);
                        self.blocks[i] = None;
                    } else {
                        spare += 1;
                        if spare > most { self.released_bytes += b.capacity; self.unindex(i); self.blocks[i] = None; }
                    }
                }
            }
        }
    }

    fn plan_drain(&mut self, now: u64, pressure: bool) {
        for b in self.blocks.iter_mut().flatten() {
            if b.drain_until != 0 && (!pressure || b.drain_until <= now) {
                b.drain_until = 0;
                b.retry_drain_at = now.saturating_add(DRAIN_COOLDOWN_MS);
                DRAIN_CANCELLED.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !pressure { return; }
        let active = self.blocks.iter().flatten().filter(|b| b.drain_until != 0).count();
        let mut candidates: Vec<_> = self.blocks.iter().enumerate().filter_map(|(i, b)| {
            let b = b.as_ref()?;
            let minimum_free = if relocate_enabled() { b.capacity / 4 * 3 } else { b.capacity / 4 };
            (b.drain_until == 0 && b.retry_drain_at <= now && b.free.1 >= minimum_free
                && b.free.1 < b.capacity).then_some((std::cmp::Reverse(b.free.1), i))
        }).collect();
        candidates.sort_unstable();
        for (_, i) in candidates.into_iter().take(DRAIN_MAX.saturating_sub(active)) {
            self.blocks[i].as_mut().unwrap().drain_until = now.saturating_add(DRAIN_MS);
            DRAIN_SELECTED.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn usable_free(&self) -> u64 {
        self.blocks.iter().flatten().filter(|b| b.drain_until == 0).map(|b| b.free.1).sum()
    }

    fn capacity(&self) -> u64 {
        self.blocks.iter().flatten().map(|b| b.capacity).sum()
    }

    fn blocks(&self) -> usize {
        self.blocks.iter().flatten().count()
    }
}

/// A mapped upload buffer's memory.
#[derive(Clone)]
struct Upload(ID3D12Resource, *mut u8);
// SAFETY: the mapping is written by the owners of its pieces, each its own.
unsafe impl Send for Upload {}

static TEXTURES: Mutex<Pool<ID3D12Heap>> = Mutex::new(Pool::new(SPARE_KEPT, 0));
static PC_TEXTURES: Mutex<Pool<ID3D12Heap>> = Mutex::new(Pool::new(STAGING_KEPT, PC_BLOCK));
static STAGING: Mutex<Pool<Upload>> = Mutex::new(Pool::new(STAGING_KEPT, BLOCK));

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bytes of the pieces textures hold now.
static HELD: AtomicU64 = AtomicU64::new(0);

/// Bytes of the texture blocks no texture holds and no piece lies resting
/// in: the card's memory in use by us that new textures take first. Resting
/// pieces are not counted: they are free only once each has rested ([`REST`]),
/// and crediting them as room let the queue fill the card past its budget
/// while the holes they left could not be taken yet.
pub(crate) fn texture_room() -> u64 {
    let pool = lock(&TEXTURES);
    if drain_enabled() || sized_heaps() {
        // Free ranges are the authoritative accounting (also excludes
        // pending allocations and failed placements waiting to rest).
        // Do not credit holes we are deliberately trying to drain.
        pool.usable_free()
    } else {
        pool.capacity()
            .saturating_sub(HELD.load(Ordering::Relaxed))
            .saturating_sub(pool.resting_bytes)
    }
}

/// Snapshot of the local blocks selected for drainage. No pool lock is
/// held while the texture cache examines its own references.
pub(crate) fn draining_blocks() -> Vec<usize> {
    if !drain_enabled() { return Vec::new(); }
    lock(&TEXTURES).blocks.iter().enumerate().filter_map(|(i, b)|
        b.as_ref().filter(|b| b.drain_until != 0).map(|_| i)).collect()
}

/// Texture membership is registered only for the opt-in policy and removed
/// by the same COM lifetime callback that returns the piece. No block index
/// can be reused while a live texture owns a piece in it.
static LOCAL_MEMBERS: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, usize>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn local_block(texture: &ID3D12Resource) -> Option<usize> {
    if !drain_enabled() { return None; }
    LOCAL_MEMBERS.lock().unwrap_or_else(|e| e.into_inner()).get(&(texture.as_raw() as usize)).copied()
}

/// For the frame-rate line: the texture blocks in the card's memory and what
/// lies free in them ([`texture_block`], [`pack`]).
pub(crate) fn log() {
    crate::resource::log_texture_admission();
    crate::shadow::log_stage10();
    if indexed_pack() {
        tracing::info!(searches = INDEX_SEARCHES.swap(0, Ordering::Relaxed),
            candidates = INDEX_LOOKS.swap(0, Ordering::Relaxed), "stage10 indexed heap search");
    }
    if pc_sized_heaps() {
        let pc = lock(&PC_TEXTURES);
        let capacity = pc.capacity();
        let free: u64 = pc.blocks.iter().flatten().map(|b| b.free.1).sum();
        tracing::info!(blocks = pc.blocks(), capacity_mib = capacity >> 20, free_mib = free >> 20,
            resting_mib = pc.resting_bytes >> 20, released_mib = pc.released_bytes >> 20,
            "stage10 nonlocal texture heaps");
    }
    let (blocks, empty, resting, free, longest, thin, capacity, made, released, classes) = {
        let pool = lock(&TEXTURES);
        let live: Vec<&Block<ID3D12Heap>> = pool.blocks.iter().flatten().collect();
        let empty = live.iter().filter(|b| b.free.whole(b.capacity)).count();
        let free: u64 = live.iter().map(|b| b.free.1).sum();
        let longest = live.iter().map(|b| b.free.longest()).sum::<u64>() / live.len().max(1) as u64;
        // Blocks under a quarter used and not empty: what keeps a block from
        // going back.
        let thin = live.iter().filter(|b| !b.free.whole(b.capacity) && b.free.1 > b.capacity / 4 * 3).count();
        let mut classes = BTreeMap::new();
        for b in &live { *classes.entry(b.capacity >> 20).or_insert(0usize) += 1; }
        (live.len(), empty, pool.resting_bytes, free, longest, thin, pool.capacity(), pool.made_bytes, pool.released_bytes, classes)
    };
    if sized_heaps() {
        tracing::info!(blocks, capacity_mib = capacity >> 20, held_mib = HELD.load(Ordering::Relaxed) >> 20,
            free_mib = free >> 20, resting_mib = resting >> 20, empty, thin, longest_kib = longest >> 10,
            made_mib = made >> 20, released_mib = released >> 20, ?classes, "stage9 texture allocator");
    } else {
    tracing::info!(
        "texture blocks: {blocks} of {} MB ({}), {} MB held by textures, {} MB free in them and {} MB resting before reuse; {empty} blocks \
         empty, {thin} under a quarter used; longest free range {} KB a block on average; since the start {} textures put in free \
         space of card blocks for want of room, {} found none (VICTORY_PC_HOLES={}); {} put in the newest block, {} blocks made for          them (VICTORY_POOL_ARRIVAL={}), {} blocks given back",
        texture_block() >> 20,
        if pack() { "pieces from the fullest block, VICTORY_POOL_PACK=1" } else { "pieces from the first block with room" },
        HELD.load(Ordering::Relaxed) >> 20,
        free >> 20,
        resting >> 20,
        longest >> 10,
        HOLES_USED[0].load(Ordering::Relaxed),
        HOLES_USED[1].load(Ordering::Relaxed),
        u8::from(holes_first()),
        ARRIVALS[0].load(Ordering::Relaxed),
        ARRIVALS[1].load(Ordering::Relaxed),
        u8::from(arrival()),
        ARRIVALS[2].load(Ordering::Relaxed),
    );
    }
    if drain_enabled() {
        let pool = lock(&TEXTURES);
        let active = pool.blocks.iter().flatten().filter(|b| b.drain_until != 0).count();
        let free: u64 = pool.blocks.iter().flatten().filter(|b| b.drain_until != 0).map(|b| b.free.1).sum();
        tracing::info!(active, drain_free_mib = free >> 20, usable_free_mib = pool.usable_free() >> 20,
            selected = DRAIN_SELECTED.load(Ordering::Relaxed), cancelled = DRAIN_CANCELLED.load(Ordering::Relaxed),
            released_heap_mib = DRAIN_RELEASED.load(Ordering::Relaxed) >> 20, "stage7 texture drain");
    }
}

/// For the memory by holder (`crate::host::prof`): the bytes of the blocks
/// of textures (the card's) and of staging buffers (the PC's, shared).
pub(crate) fn blocks_bytes() -> [u64; 2] {
    [lock(&TEXTURES).blocks() as u64 * texture_block(), lock(&STAGING).blocks() as u64 * BLOCK]
}

/// For the memory line: blocks of textures and of staging buffers, in MiB.
#[cfg(feature = "diagnostics")]
pub(crate) fn memory() -> [u64; 2] {
    [lock(&TEXTURES).capacity() >> 20, lock(&STAGING).blocks() as u64 * (BLOCK >> 20)]
}

/// Part of a block of mapped upload memory, back in the pool when dropped.
pub(crate) struct StagingPiece(Piece);

impl Drop for StagingPiece {
    fn drop(&mut self) {
        lock(&STAGING).give(self.0, now());
    }
}

/// `bytes` of upload memory, all zeros: the buffer it lies in, where in
/// that buffer, and its mapping. `None`: not pooled.
pub(crate) fn staging(host: &crate::host::Host, bytes: u64) -> Option<(StagingPiece, ID3D12Resource, u64, *mut u8)> {
    if !on() {
        return None;
    }
    // Copies from a buffer begin at multiples of 512.
    let bytes = bytes.next_multiple_of(512);
    let speculative = crate::texture::PICKING.get().is_some() && !crate::texture::BAKING.get();
    let permit = std::cell::RefCell::new(None);
    let (piece, memory, again) = lock(&STAGING).take_sized(bytes, 512, now(), Ripe::ALL, BLOCK, true, |capacity| {
        if speculative && !crate::residency::allow_staging_growth(false) { return false; }
        let next = crate::residency::reserve_growth(crate::memory_admission::GrowthKind::Nonlocal, capacity, speculative);
        let allowed = next.is_some();
        permit.replace(next);
        allowed
    }, |_| {
        let _growth = permit.borrow_mut().take()?;
        let (buffer, data) = _growth.make(|| host.upload_buffer(BLOCK))?;
        crate::host::name(&buffer, || "staging of textures (a block)".into());
        Some(Upload(buffer, data))
    })?;
    let owned = StagingPiece(piece);
    // SAFETY: the piece lies in the block's mapping.
    let data = unsafe { memory.1.add(piece.start as usize) };
    if again {
        // What is not detiled into it (an unmapped texture) uploads zeros,
        // as from a buffer of its own.
        // SAFETY: the piece is ours alone.
        unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
    }
    Some((owned, memory.0, piece.start, data))
}

/// An object the host texture holds and releases when it goes: its piece
/// is free then.
#[repr(C)]
struct Reclaim {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    piece: Piece,
    pc: bool,
    member: Option<usize>,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}

static RECLAIM: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    const E_NOINTERFACE: HRESULT = HRESULT(0x8000_4002_u32 as i32);
    // SAFETY: COM's arguments.
    unsafe {
        if out.is_null() {
            return HRESULT(0x8000_4003_u32 as i32);
        }
        if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
            add_ref(this);
            *out = this;
            return HRESULT(0);
        }
        *out = std::ptr::null_mut();
    }
    E_NOINTERFACE
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: one of ours, alive while a reference to it is.
    unsafe { (*this.cast::<Reclaim>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: as above; the last reference frees the box it was made as.
    unsafe {
        let left = (*this.cast::<Reclaim>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Reclaim>());
            if let Some(key) = gone.member {
                LOCAL_MEMBERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            }
            if gone.pc {
                lock(&PC_TEXTURES).give(gone.piece, now());
            } else {
                HELD.fetch_sub(gone.piece.len, Ordering::Relaxed);
                lock(&TEXTURES).give(gone.piece, now());
            }
        }
        left
    }
}

/// Whether textures of 64 KiB and less are placed at multiples of 4 KiB in
/// their block, where the host allows it (as before; `VICTORY_POOL_SMALL=0`:
/// at multiples of 64 KiB, as every other texture).
///
/// Ported from Belobug/VIctory-Belobug-AMD c278f0d, where 64 KiB multiples
/// are the default: the two device losses of the night of 2026-11-25 with
/// the pool in that fork's report (runs steps-ab2 and start-3) faulted in
/// the same kind of texture: 256x256, block-compressed, 7 levels, placed at
/// a 4 KiB multiple that is no 64 KiB one (offsets 0x406000 and 0x3fe6000 of
/// their blocks), never used before, read by the card the moment its slot
/// was made; the descriptor's base of both lies 0xa000 into the piece, on a
/// 64 KiB multiple, and its first level of 32 KiB from there ends 0x2000
/// past the piece. Why the card faulted there is not proven; textures at
/// 64 KiB multiples have none of that, for some memory (at most 60 KiB a
/// small texture).
fn small_placement() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_POOL_SMALL") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_POOL_SMALL").is_none_or(|v| v != "0"))
}

/// Diagnostics: whether the card reads a pooled texture inside the piece it
/// was placed in. A block's address is taken as the lowest of its textures'
/// descriptor bases less their pieces' starts (a texture's first level may
/// lie past its piece's start, never before it); a texture whose first level
/// the card would read from past its piece's end is said loudly. (Ported
/// from Belobug/VIctory-Belobug-AMD c278f0d.)
#[cfg(feature = "diagnostics")]
fn where_the_card_reads(heap: &ID3D12Heap, texture: &ID3D12Resource, piece: Piece) {
    static BLOCKS: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
    static SAID: AtomicU64 = AtomicU64::new(0);
    let Some(base) = crate::book::address(texture) else { return };
    let Some(seen) = base.checked_sub(piece.start) else { return };
    let raw = heap.as_raw() as usize;
    let block = {
        let mut blocks = BLOCKS.lock().unwrap_or_else(|e| e.into_inner());
        match blocks.iter_mut().find(|b| b.0 == raw) {
            Some(b) => {
                b.1 = b.1.min(seen);
                b.1
            }
            None => {
                if blocks.len() >= 4096 {
                    blocks.remove(0);
                }
                blocks.push((raw, seen));
                seen
            }
        }
    };
    let into = base - block - piece.start;
    // SAFETY: a live texture.
    let desc = unsafe { texture.GetDesc() };
    // The first level's bytes, as a copy would have them.
    let mut level = 0u64;
    if let Some(host) = crate::host::made_host() {
        // SAFETY: plain query of a valid description.
        unsafe { host.device.GetCopyableFootprints(&desc, 0, 1, 0, None, None, None, Some(&raw mut level)) };
    }
    if into + level > piece.len {
        let n = SAID.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 50 || n.is_power_of_two() {
            tracing::error!(
                times = n,
                base = format_args!("{base:#x}"),
                piece_start = format_args!("{:#x}", piece.start),
                piece_len = format_args!("{:#x}", piece.len),
                into = format_args!("{into:#x}"),
                first_level_bytes = format_args!("{level:#x}"),
                width = desc.Width,
                height = desc.Height,
                levels = desc.MipLevels,
                format = desc.Format.0,
                "POOL: the card reads a pooled texture's first level past the end of the piece it was placed in"
            );
        }
    }
    // Every placement offset and where the first level lies, a few of them.
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    if into > 0 && SHOWN.fetch_add(1, Ordering::Relaxed) < 40 {
        tracing::info!(
            into = format_args!("{into:#x}"),
            piece_start = format_args!("{:#x}", piece.start),
            piece_len = format_args!("{:#x}", piece.len),
            width = desc.Width,
            height = desc.Height,
            levels = desc.MipLevels,
            format = desc.Format.0,
            alignment = desc.Alignment,
            "pool: a texture's first level lies past its piece's start"
        );
    }
}

/// Textures made in the last second ([`fresh`]), and when.
static RECENT: Mutex<VecDeque<(usize, u64)>> = Mutex::new(VecDeque::new());

/// Whether `texture` was made in a block in the last second.
pub(crate) fn fresh(texture: &ID3D12Resource) -> bool {
    let raw = texture.as_raw() as usize;
    let since = now().saturating_sub(1000);
    RECENT.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().take_while(|r| r.1 >= since).any(|r| r.0 == raw)
}

fn made_now(texture: &ID3D12Resource) {
    let now = now();
    let raw = texture.as_raw() as usize;
    {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        while recent.front().is_some_and(|r| r.1 + 1000 < now) {
            recent.pop_front();
        }
        recent.push_back((raw, now));
    }
    if !crate::descriptor::host::show_new_later() {
        return;
    }
    let begun = crate::host::submissions().0;
    NEWEST_BEGUN.fetch_max(begun, Ordering::Relaxed);
    let mut unseen = UNSEEN.lock().unwrap_or_else(|e| e.into_inner());
    let finished = crate::host::submissions().1;
    // Those every submission begun before them has left behind are no
    // one's concern any more (and a raw pointer may come again).
    unseen.retain(|_, b| *b > finished);
    unseen.insert(raw, begun);
}

/// Pooled textures made while submissions begun before them may still run:
/// the submissions begun when each was made (with
/// `crate::descriptor::host::show_new_later` only). Ported from
/// Belobug/VIctory-Belobug-AMD 4cd2d13.
static UNSEEN: std::sync::LazyLock<Mutex<std::collections::HashMap<usize, u64>>> = std::sync::LazyLock::new(Default::default);
/// The newest of those numbers (nothing to look up once it has finished).
static NEWEST_BEGUN: AtomicU64 = AtomicU64::new(0);

/// Whether a texture was made in a block while a submission begun before
/// it may still run ([`begun_before`]).
fn any_unseen() -> bool {
    NEWEST_BEGUN.load(Ordering::Relaxed) > crate::host::submissions().1
}

/// The submissions begun when `texture` was made in a block, if one of
/// those may still be on the card: lists already sent then must not find it
/// in a slot they read by index (`crate::descriptor::host::show_new_later`).
/// Every device loss with the pool in the report of
/// Belobug/VIctory-Belobug-AMD (runs n08, n11, n15, steps-ab2, start-3 and a
/// user's play-1125-2107) was a page fault at the first byte of a texture
/// made that very millisecond, its title slot changed "at once" while lists
/// sent before it read that slot by index.
pub(crate) fn begun_before(texture: &ID3D12Resource) -> Option<u64> {
    if !any_unseen() {
        return None;
    }
    let finished = crate::host::submissions().1;
    let raw = texture.as_raw() as usize;
    let unseen = UNSEEN.lock().unwrap_or_else(|e| e.into_inner());
    unseen.get(&raw).copied().filter(|&begun| begun > finished)
}

/// The private data of a texture cut from a block ([`give_back_with`]).
const KEY: GUID = GUID::from_u128(0x6f0e2f0c_5a59_4b1e_9a3f_7f4d2c9be713);

/// Whether `texture` was cut from a block (a placed resource), not an
/// allocation of its own: only those may get an aliasing barrier.
pub(crate) fn pooled(texture: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a size query of private data, nothing written but `size`.
    unsafe { texture.GetPrivateData(&KEY, &mut size, None) }.is_ok()
}

/// Makes `texture` give `piece` back when the last reference to it goes.
fn give_back_with(texture: ID3D12Resource, piece: Piece, pc: bool) -> Option<ID3D12Resource> {
    let member = (!pc && drain_enabled()).then(|| texture.as_raw() as usize);
    let made = Box::into_raw(Box::new(Reclaim { methods: &RECLAIM.0, references: AtomicU32::new(1), piece, pc, member }));
    // SAFETY: a COM object of ours with one reference, which this takes and
    // drops at the end; the texture takes its own.
    unsafe {
        let object = IUnknown::from_raw(made.cast());
        if texture.SetPrivateDataInterface(&KEY, &object).is_err() {
            // Never given back: the piece stays taken, nothing is reused
            // under a texture that may be alive.
            std::mem::forget(object);
            return None;
        } else if let Some(key) = member {
            LOCAL_MEMBERS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, piece.block);
        }
    }
    Some(texture)
}

/// A texture of `desc` (no target, depth or unordered access) in a block;
/// `None`: not pooled, or the host refused.
///
/// # Safety
/// `desc` is a valid description.
pub(crate) unsafe fn texture(
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let heap_props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    // SAFETY: caller's contract.
    unsafe { texture_in(&TEXTURES, heap_props, false, device, desc, state) }
}

/// Like [`texture`], but only in free space of blocks already made: no
/// block is made for it, so the card's memory in use does not grow. For a
/// texture that would go to the PC's memory for want of room
/// ([`holes_first`]). `None`: no block has a place for it.
///
/// # Safety
/// `desc` is a valid description.
pub(crate) unsafe fn texture_in_holes(
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let heap_props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    // SAFETY: caller's contract.
    let made = unsafe { texture_in_with(&TEXTURES, heap_props, false, false, device, desc, state, None) };
    HOLES_USED[usize::from(made.is_none())].fetch_add(1, Ordering::Relaxed);
    made
}

/// A replacement for an idle reconstructible texture. Only existing holes
/// in fuller non-draining heaps are considered. The old allocation is not
/// released until this replacement has been created successfully.
pub(crate) fn texture_relocation(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES, source: usize) -> Option<ID3D12Resource> {
    let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    // SAFETY: the description is copied from a live compatible texture.
    unsafe { texture_in_with(&TEXTURES, props, false, false, device, desc, state, Some(source)) }
}

/// Textures that went into free space of card blocks in place of the PC's
/// memory, and those that found no place there ([`texture_in_holes`]).
pub(crate) static HOLES_USED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether a texture the card has no room for tries the free space in card
/// blocks before the PC's memory (`VICTORY_PC_HOLES=0`: straight to the
/// PC's memory, as before).
///
/// "No room" is about the card's memory in use, which a texture put in a
/// block already made does not change. In a 21-minute session (2026-11-30,
/// a 12 GB RTX card, budget 10,891 MB) the card stood
/// at 11.0-11.7 GB with 91 texture blocks, of which 4.0-4.2 GB were free and
/// 1.6-1.8 GB held, while 407,000 textures (43 GB in all) were made in the
/// PC's memory: the card read them over the bus, its time a frame rose from
/// 0-2 to 50-75 ms, and the frame rate fell from 27 to 10.
pub(crate) fn holes_first() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PC_HOLES").is_none_or(|v| v != "0"))
}

/// Like [`texture`], but backed by PC system memory (L0) when card VRAM is full.
///
/// # Safety
/// `desc` is a valid description.
pub(crate) unsafe fn texture_pc(
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let heap_props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_CUSTOM,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_NOT_AVAILABLE,
        MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
        ..Default::default()
    };
    // SAFETY: caller's contract.
    unsafe { texture_in(&PC_TEXTURES, heap_props, true, device, desc, state) }
}

/// Allocates a placed texture from `pool` using `heap_props`.
///
/// # Safety
/// `desc` is a valid description.
unsafe fn texture_in(
    pool: &'static Mutex<Pool<ID3D12Heap>>,
    heap_props: D3D12_HEAP_PROPERTIES,
    pc: bool,
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    // SAFETY: caller's contract.
    unsafe { texture_in_with(pool, heap_props, pc, true, device, desc, state, None) }
}

/// [`texture_in`]; `grow`: a block may be made when none has a place.
///
/// # Safety
/// `desc` is a valid description.
unsafe fn texture_in_with(
    pool: &'static Mutex<Pool<ID3D12Heap>>,
    heap_props: D3D12_HEAP_PROPERTIES,
    pc: bool,
    grow: bool,
    device: &ID3D12Device,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
    relocate: Option<usize>,
) -> Option<ID3D12Resource> {
    if !on() {
        return None;
    }
    // Small textures lie at multiples of 4 KiB where the host allows it
    // (the top mip is 64 KiB at most) and [`small_placement`] says so: 64 KiB
    // each otherwise.
    // SAFETY: the caller's description.
    let mut d = unsafe { *desc };
    d.Alignment = if small_placement() { u64::from(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT) } else { 0 };
    // SAFETY: plain queries.
    let mut info = unsafe { device.GetResourceAllocationInfo(0, &[d]) };
    if info.SizeInBytes == u64::MAX || info.Alignment != d.Alignment {
        d.Alignment = 0;
        info = unsafe { device.GetResourceAllocationInfo(0, &[d]) };
    }
    if info.SizeInBytes == u64::MAX {
        return None;
    }
    let ripe = if pc { Ripe::ALL } else { Ripe::now() };
    let max = if pc { PC_BLOCK } else { texture_block() };
    let capacity = if (!pc && sized_heaps()) || (pc && pc_sized_heaps()) {
        heap_capacity(max, info.SizeInBytes)
    } else { max };
    let permit = std::cell::RefCell::new(None);
    #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
    let (piece, heap, again) = if let Some(source) = relocate {
        lock(pool).take_relocation(info.SizeInBytes, info.Alignment.max(1), now(), ripe, source)
    } else { lock(pool).take_sized_with(info.SizeInBytes, info.Alignment.max(1), now(), ripe, capacity, !grow || pack(), grow, |bytes| {
        let next = crate::resource::texture_growth_permit(pc, bytes);
        let allowed = next.is_some();
        permit.replace(next);
        allowed
    }, |block_size| {
        let _growth = permit.borrow_mut().take()?;
        if pc && crate::residency::upload_refused() {
            return None;
        }
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: block_size,
            Properties: heap_props,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | crate::host::not_resident(),
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        if let Err(e) = unsafe { device.CreateHeap(&desc, &mut heap) } {
            crate::residency::allocation_error(&e);
            tracing::warn!(error = %e, pc, "no block of texture memory");
        }
        if let Some(h) = &heap
            && let Err(e) = crate::host::resident(device, h).and_then(|()| crate::host::mapped(device))
        {
            tracing::warn!(error = %e, pc, "a block of texture memory is not resident");
            return None;
        }
        _growth.finish(heap.is_some());
        if heap.is_some() && !pc {
            crate::resource::CARD_GROWN.fetch_add(block_size, Ordering::Relaxed);
        }
        heap
    }) }?;
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: the piece is no one else's; the heap lives while a piece of
    // it is taken.
    let result = unsafe { device.CreatePlacedResource(&heap, piece.start, &d, state, None, &mut made) };
    match (result, made) {
        (Ok(()), Some(made)) => {
            if !pc {
                HELD.fetch_add(piece.len, Ordering::Relaxed);
            }
            let made = give_back_with(made, piece, pc)?;
            made_now(&made);
            #[cfg(feature = "diagnostics")]
            {
                crate::book::made(&made, || if pc { "a texture in a PC block" } else { "a texture in a block" }.into());
                where_the_card_reads(&heap, &made, piece);
                let capacity = lock(pool).blocks[piece.block].as_ref().unwrap().capacity;
                crate::book::block(&heap, &made, piece.start, capacity);
                crate::book::note(made.as_raw() as usize, || {
                    let block = lock(pool).blocks.get(piece.block).and_then(Option::as_ref).map(|b| (b.made, b.since));
                    let (submission, since) = block.unwrap_or_default();
                    format!(
                        "; piece {:#x}+{:#x} of block {} {:#x} made {:.1} s before it at submission {submission}, used before: {again}, made at submissions {:?}",
                        piece.start,
                        piece.len,
                        piece.block,
                        heap.as_raw() as usize,
                        now().saturating_sub(since) as f64 / 1e3,
                        crate::host::submissions()
                    )
                });
            }
            Some(made)
        }
        (err, _) => {
            static FAILED: AtomicU64 = AtomicU64::new(0);
            let n = FAILED.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                tracing::warn!(
                    error = ?err,
                    pc,
                    size = info.SizeInBytes,
                    align = info.Alignment,
                    offset = piece.start,
                    state = ?state,
                    "CreatePlacedResource failed in pool"
                );
            }
            lock(pool).give(piece, now());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage10_size_index_matches_linear_hole_selection() {
        let mut r = Ranges::new(1024);
        let mut used = Vec::new();
        for n in 1..16 {
            let len = n * 3;
            if let Some(at) = r.take(len, 4) { used.push((at, len)); }
        }
        for &(at, len) in used.iter().step_by(2) { r.give(at, len); }
        for len in 1..1024 {
            for align in [1, 2, 4, 8, 16, 32, 64, 128] {
                assert_eq!(r.place_indexed(len, align), r.place_linear(len, align));
            }
        }
        assert_eq!(r.2.last().map(|x| x.0), r.0.values().copied().max());
    }

    #[test]
    fn stage10_index_matches_exhaustive_rank_through_rest_and_reclaim() {
        let mut pool = Pool::new(0, BLOCK);
        let a = pool.add_sized(1u32, 0, 8 << 20);
        let b = pool.add_sized(2u32, 0, 16 << 20);
        let x = pool.take_from(a, 6 << 20, 65536).unwrap();
        let y = pool.take_from(b, 8 << 20, 65536).unwrap();
        for len in [65536, 2 << 20, 3 << 20, 9 << 20] {
            let expected = pool.blocks.iter().enumerate().filter_map(|(i, b)| {
                let b = b.as_ref()?;
                b.free.place(len, 65536).map(|_| (b.free.1 * 1024 / b.capacity, b.free.1, i))
            }).min().map(|(_, _, i)| i);
            assert_eq!(pool.indexed_fit(len, 65536, Ripe::ALL), expected);
        }
        pool.give(Piece { block: a, start: x, len: 6 << 20 }, 1);
        pool.give(Piece { block: b, start: y, len: 8 << 20 }, 1);
        pool.reclaim(REST + 2, 0, true);
        assert!(pool.packing.is_empty());
        assert!(pool.fits.is_empty());
        assert_eq!(pool.capacity(), 0);
        let c = pool.add_sized(3, 0, 8 << 20);
        assert_eq!(pool.indexed_fit(65536, 65536, Ripe::ALL), Some(c));
    }

    #[test]
    fn stage9_sized_heaps_reuse_and_retire_actual_capacity() {
        let mut pool = Pool::new(2, BLOCK);
        let small = 8 << 20;
        let (a, _, _) = pool.take_sized(small / 2, 1, 0, Ripe::ALL, small, true, |_| true, |n| { assert_eq!(n, small); Some(1u32) }).unwrap();
        let (b, _, _) = pool.take_sized(BLOCK / 2, 1, 1, Ripe::ALL, BLOCK, true, |_| true, |_| Some(2)).unwrap();
        assert_eq!(pool.capacity(), small + BLOCK);
        let (c, _, _) = pool.take_sized(small / 2, 1, 2, Ripe::ALL, BLOCK, false, |_| true, |_| panic!("no growth")).unwrap();
        assert_eq!(a.block, c.block);
        assert!(pool.take_sized(BLOCK / 2 + 1, 1, 3, Ripe::ALL, BLOCK, false, |_| true, |_| panic!("no growth")).is_none());
        // A fitting-size miss cannot prevent the very next growth.
        assert!(pool.take_sized(1, 1, 3, Ripe::ALL, small, false, |_| true, |_| panic!("no growth")).is_some());
        pool.give(a, 4); pool.give(c, 4);
        pool.reclaim(4 + REST - 1, 0, true);
        assert_eq!(pool.capacity(), small + BLOCK);
        pool.reclaim(4 + REST, 0, true);
        assert_eq!(pool.capacity(), BLOCK);
        assert_eq!(pool.released_bytes, small);
        assert_ne!(a.block, b.block);
    }

    #[test]
    fn stage9_hole_miss_does_not_start_growth_backoff() {
        let mut pool = Pool::new(0, BLOCK);
        assert!(pool.take_sized(64, 1, 0, Ripe::ALL, 8 << 20, false, |_| true, |_| panic!("no growth")).is_none());
        assert_eq!(pool.retry_growth_at, 0);
        assert!(pool.take_sized(64, 1, 0, Ripe::ALL, BLOCK, true, |_| false, |_| panic!("budget denial")).is_none());
        assert_eq!(pool.retry_growth_at, 0);
        assert!(pool.take_sized(64, 1, 0, Ripe::ALL, 8 << 20, true, |_| true, |_| Some(1u32)).is_some());
        assert_eq!(heap_capacity(BLOCK, 65536), 8 << 20);
        assert_eq!(heap_capacity(BLOCK, 4 << 20), 16 << 20);
        assert_eq!(heap_capacity(BLOCK, 20 << 20), BLOCK);
    }

    #[test]
    fn stage8_relocation_uses_only_a_fuller_unmarked_existing_block() {
        let mut pool = Pool::new(SPARE, BLOCK);
        let source = pool.add(1u32, 0);
        let dest = pool.add(2, 0);
        let marked = pool.add(3, 0);
        pool.take_from(source, BLOCK / 8, 1).unwrap();
        pool.take_from(dest, BLOCK / 2, 1).unwrap();
        pool.take_from(marked, BLOCK * 3 / 4, 1).unwrap();
        pool.blocks[source].as_mut().unwrap().drain_until = 10_000;
        pool.blocks[marked].as_mut().unwrap().drain_until = 10_000;
        let (p, _, _) = pool.take_relocation(BLOCK / 8, 1, 1, Ripe::ALL, source).unwrap();
        assert_eq!(p.block, dest);
        assert_eq!(pool.blocks(), 3);
        assert!(pool.take_relocation(BLOCK / 2, 1, 2, Ripe::ALL, source).is_none());
        assert_eq!(pool.blocks(), 3);
        assert_ne!(pool.blocks[source].as_ref().unwrap().drain_until, 0);
    }

    #[test]
    fn ranges_are_cut_aligned_and_join_again() {
        let mut r = Ranges::new(1024);
        assert_eq!(r.take(100, 64), Some(0));
        assert_eq!(r.take(100, 64), Some(128));
        assert_eq!(r.take(28, 4), Some(100));
        assert_eq!(r.take(2000, 4), None);
        assert_eq!(r.1, 1024 - 228, "free bytes counted");
        assert_eq!(r.longest(), 1024 - 228);
        r.give(128, 100);
        r.give(0, 100);
        assert!(!r.whole(1024));
        r.give(100, 28);
        assert!(r.whole(1024));
        assert_eq!(r.1, 1024);
    }

    /// A small piece takes the tightest hole, not the lowest range that fits:
    /// the big ranges stay whole for big pieces, and the holes can join into
    /// a whole block to give back.
    #[test]
    fn a_small_piece_takes_the_tightest_hole() {
        let mut r = Ranges::new(4096);
        assert_eq!(r.take(2048, 1), Some(0));
        assert_eq!(r.take(256, 1), Some(2048));
        assert_eq!(r.take(1536, 1), Some(2304));
        r.give(0, 2048);
        // Free: the big [0, 2048) and the exact hole [3840, 4096).
        // First-fit took 0; the tightest is the hole.
        assert_eq!(r.take(256, 1), Some(3840));
        // The big range is untouched.
        assert_eq!(r.take(2048, 1), Some(0));
        // A tie goes to the lowest: three equal holes, the first taken.
        let mut t = Ranges::new(1024);
        for _ in 0..3 {
            t.take(256, 1);
        }
        t.give(0, 256);
        t.give(512, 256);
        assert_eq!(t.take(128, 1), Some(0));
    }

    /// Pieces resting are not room: they are free only once each has rested.
    #[test]
    fn resting_pieces_are_not_room_until_they_have_rested() {
        let mut pool: Pool<u32> = Pool::new(SPARE, BLOCK);
        let (p, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(1)).unwrap();
        assert_eq!(pool.resting_bytes, 0);
        pool.give(p, 0);
        assert_eq!(pool.resting_bytes, BLOCK / 4);
        pool.reclaim(REST - 1, SPARE, false);
        assert_eq!(pool.resting_bytes, BLOCK / 4);
        pool.reclaim(REST, SPARE, false);
        assert_eq!(pool.resting_bytes, 0);
    }

    #[test]
    fn drains_prefer_other_heaps_but_never_force_growth() {
        let mut pool = Pool::new(SPARE, BLOCK);
        let a = pool.add(1u32, 0);
        let b = pool.add(2u32, 0);
        pool.take_from(a, BLOCK / 4, 1).unwrap();
        pool.take_from(b, BLOCK / 2, 1).unwrap();
        pool.blocks[a].as_mut().unwrap().drain_until = 10_000;
        let (p, _, _) = pool.take(BLOCK / 2, 1, 1, || panic!("must reuse existing heap")).unwrap();
        assert_eq!(p.block, b);
        let (p, _, _) = pool.take(BLOCK / 4, 1, 2, || panic!("must cancel drain rather than grow")).unwrap();
        assert_eq!(p.block, a);
        assert_eq!(pool.blocks[a].as_ref().unwrap().drain_until, 0);
        assert!(pool.blocks[a].as_ref().unwrap().retry_drain_at > 2);
    }

    #[test]
    fn marked_heap_is_released_only_after_last_piece_rests() {
        let mut pool = Pool::new(SPARE, BLOCK);
        let (p, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(1u32)).unwrap();
        pool.plan_drain(1, true);
        assert_eq!(pool.usable_free(), 0);
        pool.give(p, 2);
        pool.reclaim(REST + 1, SPARE, true);
        assert_eq!(pool.blocks(), 1);
        pool.reclaim(REST + 2, SPARE, true);
        assert_eq!(pool.blocks(), 0);
    }

    #[test]
    fn drain_is_bounded_and_cools_down() {
        let mut pool = Pool::new(SPARE, BLOCK);
        for i in 0..8 {
            let b = pool.add(i, 0);
            pool.take_from(b, BLOCK / 4, 1).unwrap();
        }
        pool.plan_drain(1, true);
        assert_eq!(pool.blocks.iter().flatten().filter(|b| b.drain_until != 0).count(), DRAIN_MAX);
        pool.plan_drain(2, false);
        assert!(pool.blocks.iter().flatten().all(|b| b.drain_until == 0));
        pool.plan_drain(3, true);
        assert!(pool.blocks.iter().flatten().take(DRAIN_MAX).all(|b| b.drain_until == 0));
    }

    #[test]
    fn empty_blocks_stay_while_the_card_has_room() {
        assert_eq!(spares(Some([100, 84, 0, 0]), true), SPARE_KEPT);
        assert_eq!(spares(Some([100, 85, 0, 0]), true), SPARE);
        assert_eq!(spares(Some([100, 10, 0, 0]), false), SPARE);
        assert_eq!(spares(None, true), SPARE);
    }

    #[test]
    fn a_failed_block_is_not_retried_for_each_small_upload() {
        let mut pool: Pool<u32> = Pool::new(2, BLOCK);
        let calls = std::cell::Cell::new(0);
        let refuse = || { calls.set(calls.get() + 1); None };
        for size in [704008, 179720, 179720, 24080, 48648, 524288, 89616, 351760] {
            assert!(pool.take(size, 512, 12, refuse).is_none());
        }
        assert_eq!(calls.get(), 1);
        assert!(pool.take(24080, 512, 1012, || Some(1)).is_some());
    }

    #[test]
    fn budget_tick_reclaims_idle_blocks_without_reusing_live_or_resting_pieces() {
        let mut pool = Pool::new(STAGING_KEPT, BLOCK);
        let (held, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(1)).unwrap();
        let (resting, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(2)).unwrap();
        pool.give(resting, 0);
        for i in 0..12 {
            pool.add(i, 0);
        }
        pool.reclaim(0, SPARE_KEPT, true);
        assert_eq!(pool.blocks(), STAGING_KEPT + 1);
        pool.reclaim(REST - 1, SPARE, true);
        assert_eq!(pool.blocks(), SPARE + 1);
        assert_eq!(pool.resting.len(), 1);
        pool.reclaim(REST, 0, true);
        assert_eq!(pool.blocks(), 1);
        assert!(pool.resting.is_empty());
        pool.give(held, REST);
        pool.reclaim(2 * REST, 0, true);
        assert_eq!(pool.blocks(), 0);
    }

    #[test]
    fn pieces_never_overlap_and_rest_before_they_are_used_again() {
        let mut pool: Pool<u32> = Pool::new(SPARE, BLOCK);
        let made = std::cell::Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(made.get())
        };
        let mut taken: Vec<Piece> = Vec::new();
        for i in 0..500u64 {
            let (p, _, again) = pool.take(65536 * (1 + i % 7), 65536, 0, make).unwrap();
            assert!(!again);
            assert!(taken.iter().all(|q| q.block != p.block || p.start + p.len <= q.start || q.start + q.len <= p.start));
            taken.push(p);
        }
        let blocks = pool.blocks();
        assert!(blocks >= 2);
        // Given back at 10: not used again before 10 + REST.
        let first = taken[0];
        pool.give(first, 10);
        let (p, _, _) = pool.take(first.len, 65536, 10 + REST - 1, make).unwrap();
        assert_ne!((p.block, p.start), (first.block, first.start));
        let (q, _, again) = pool.take(first.len, 65536, 10 + REST, make).unwrap();
        assert_eq!((q.block, q.start, again), (first.block, first.start, true));
        // Everything back: the empty blocks past the spare ones go.
        for p in taken.drain(1..).chain([p, q]) {
            pool.give(p, 20);
        }
        pool.rested(20 + REST);
        assert_eq!(pool.blocks(), blocks.min(SPARE));
        // Too big for a block, and a block that cannot be made.
        assert!(pool.take(BLOCK, 65536, 30, make).is_none());
        let mut none: Pool<u32> = Pool::new(SPARE, BLOCK);
        assert!(none.take(65536, 65536, 0, || None).is_none());
    }

    #[test]
    fn pieces_come_from_blocks_older_than_the_lists_that_run() {
        let mut pool: Pool<u64> = Pool::new(SPARE_KEPT, BLOCK);
        let made = std::cell::Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(made.get())
        };
        let at = |started, finished| Ripe { started, finished, ahead: 2 };
        let take = |pool: &mut Pool<u64>, ripe| pool.take_ripe(BLOCK / 2, 65536, 0, ripe, make).unwrap().1;
        // Nothing runs: at once, and two are made ahead, one a time.
        assert_eq!(take(&mut pool, at(0, 0)), 1);
        assert_eq!(made.get(), 2);
        assert_eq!(take(&mut pool, at(0, 0)), 1);
        assert_eq!(made.get(), 3);
        // 4 is made while submission 5 runs.
        assert_eq!(take(&mut pool, at(5, 4)), 2);
        assert_eq!(made.get(), 4);
        assert_eq!(take(&mut pool, at(5, 4)), 2);
        assert_eq!(take(&mut pool, at(6, 4)), 3);
        assert_eq!(take(&mut pool, at(6, 4)), 3);
        // None is ripe: the oldest; it is ripe once 5 has finished.
        assert_eq!(take(&mut pool, at(7, 4)), 4);
        assert_eq!(take(&mut pool, at(7, 5)), 4);
        // A whole block's worth too.
        assert_eq!(pool.take_ripe(BLOCK, 65536, 0, at(8, 7), make).unwrap().1, 5);
        // Off: the first with room, whatever its age, none ahead.
        let n = made.get();
        assert_eq!(pool.take(BLOCK / 2, 65536, 0, make).unwrap().1, 6);
        assert_eq!(made.get(), n);
        assert!(pool.take(BLOCK, 65536, 0, make).is_none());
    }

    /// Hole-filling (`allow_grow = false`, `pack_fullest = true`) picks the
    /// fullest ripe block so nearly-empty blocks can drain, and never triggers
    /// the 500 ms growth backoff when a hole is or isn't found.
    #[test]
    fn hole_packing_prefers_fullest_block_and_does_not_poison_growth_backoff() {
        let mut pool: Pool<u32> = Pool::new(SPARE, BLOCK);
        // Block 0: 1/4 used (nearly empty â€” should be left alone to drain).
        // Block 1: 1/2 used (fuller â€” should take the next hole allocation).
        let (p0a, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(1)).unwrap();
        let (p0b, _, _) = pool.take(BLOCK / 4, 1, 0, || Some(1)).unwrap();
        let (_p1, _, _) = pool.take(BLOCK / 2, 1, 0, || Some(2)).unwrap();
        pool.give(p0a, 0);
        pool.reclaim(REST, SPARE, false);
        assert_eq!(p0b.block, 0);
        // Hole-filling with pack_fullest=true must pick block 1 (32 MiB free),
        // not block 0 (48 MiB free), and must not set retry_growth_at.
        let ripe = Ripe { started: 1, finished: 1, ahead: 2 };
        let (chosen, _, _) = pool.take_with(BLOCK / 4, 1, REST, ripe, true, false, || panic!("must not grow")).unwrap();
        assert_eq!(chosen.block, 1);
        assert_eq!(pool.retry_growth_at, 0);
        // Even when no hole fits (block 0's largest hole is BLOCK/2, block 1's is BLOCK/4),
        // allow_grow=false must return None without setting retry_growth_at.
        assert!(pool.take_with(BLOCK * 3 / 4, 1, REST, ripe, true, false, || panic!("must not grow")).is_none());
        assert_eq!(pool.retry_growth_at, 0);
    }

    /// A pooled texture's piece comes back when its last reference goes, not
    /// before; its staging piece begins as zeros.
    #[test]
    fn a_texture_gives_its_piece_back_when_it_goes() {
        let Some(host) = crate::host::host() else { return };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        // SAFETY: a valid description.
        let Some(t) = (unsafe { texture(&host.device, &desc, D3D12_RESOURCE_STATE_COMMON) }) else { return };
        assert_eq!(crate::host::references(&t), 1, "what the texture holds is no reference to it");
        assert!(pooled(&t) && crate::host::in_card_heap(&t), "cut from a block: may get an aliasing barrier");
        // An allocation of its own in the card's memory may not (the runtime
        // refuses the barrier: run exp1-vram).
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut own: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut own) }.unwrap();
        let own = own.unwrap();
        assert!(!pooled(&own) && !crate::host::in_card_heap(&own), "an allocation of its own");
        // A texture for want of room goes into free space of a block made
        // already (the one `t` lies in has room), never a new block.
        // SAFETY: a valid description.
        let blocks = lock(&TEXTURES).blocks();
        let in_hole = unsafe { texture_in_holes(&host.device, &desc, D3D12_RESOURCE_STATE_COMMON) };
        assert!(in_hole.as_ref().is_some_and(pooled), "placed in free space of a card block");
        assert_eq!(lock(&TEXTURES).blocks(), blocks, "no block made for it");
        drop(in_hole);
        let resting = || lock(&TEXTURES).resting.len();
        let before = resting();
        let other = t.clone();
        drop(t);
        assert_eq!(resting(), before);
        drop(other);
        assert_eq!(resting(), before + 1);
        // SAFETY: the piece's mapping, 4096 bytes of it ours.
        unsafe {
            let (piece, _, at, data) = staging(host, 4096).unwrap();
            assert!(at.is_multiple_of(512));
            std::ptr::write_bytes(data, 0xAB, 4096);
            drop(piece);
            lock(&STAGING).rested(u64::MAX);
            let (_piece, _, _, data) = staging(host, 4096).unwrap();
            assert!((0..4096).all(|i| *data.add(i) == 0));
            // SAFETY: plain query.
            assert!(host.device.GetDeviceRemovedReason().is_ok());
        }
    }

    #[test]
    fn a_pc_texture_gives_its_piece_back_when_it_goes() {
        let Some(host) = crate::host::host() else { return };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let held_before = HELD.load(Ordering::Relaxed);
        let resting = || lock(&PC_TEXTURES).resting.len();
        let before = resting();
        // SAFETY: a valid description.
        let t = unsafe { texture_pc(&host.device, &desc, D3D12_RESOURCE_STATE_COMMON) }
            .expect("texture_pc must allocate from PC_TEXTURES pool");
        assert_eq!(crate::host::references(&t), 1, "what the PC texture holds is no reference to it");
        assert_eq!(HELD.load(Ordering::Relaxed), held_before, "PC texture must not increment VRAM HELD");
        let other = t.clone();
        drop(t);
        assert_eq!(resting(), before);
        drop(other);
        assert_eq!(resting(), before + 1);
        // SAFETY: plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }
}
