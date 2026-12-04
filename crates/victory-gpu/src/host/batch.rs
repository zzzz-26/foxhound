// Batch::texture_due lives here; `mod tests` is already taken at the top of this file
use super::Batch;
use std::sync::Arc;

#[test]
fn a_texture_is_checked_once_per_submission() {
    let mut batch = Batch::default();
    let (a, b) = (Arc::new([0u8; 16]), Arc::new([0u8; 16]));
    // The first list sampling each texture checks it ...
    assert!(batch.texture_due(&a));
    assert!(batch.texture_due(&b));
    // ... later lists of the same submission do not.
    assert!(!batch.texture_due(&a));
    assert!(!batch.texture_due(&a.clone()));
    assert!(!batch.texture_due(&b));
}

/// The spans of a list put first after the others were walked are those of one walk of all,
/// in the same order.
#[test]
fn spans_of_a_list_put_first_are_those_of_one_walk() {
    use crate::shadow::Shadow;
    let mut bytes = vec![0u8; 4096];
    let copies: Vec<Arc<Shadow>> =
        (0..5u64).map(|i| Shadow::unbacked(0x10_0000 * (i + 1), bytes.as_mut_ptr(), 0x1000, false)).collect();
    let at = |i: usize, from: usize, len: usize| (&copies[i], 0x10_0000 * (i + 1) + from, len);
    // The others: copies 0, 1, 0 again (wider), 2. The first list: 2 (wider), 3, 0, and one of its own.
    let others = [at(0, 0x100, 0x10), at(1, 0, 0x40), at(0, 0x80, 0x20), at(0, 0x300, 0x10), at(2, 0x200, 0x20)];
    let first = [at(2, 0x100, 0x400), at(3, 0, 8), at(0, 0, 4), at(4, 0x10, 0x10), at(3, 0x20, 8)];
    let mut whole = Batch::default();
    whole.copy_spans_steps(first.iter().copied().chain(others.iter().copied()));
    let mut split = Batch::default();
    split.copy_spans_steps(others.iter().copied());
    let spans = |b: &Batch| b.spans.iter().map(|s| (Arc::as_ptr(&s.0) as usize, s.1, s.2)).collect::<Vec<_>>();
    split.copy_spans_first_steps(first.iter().copied());
    assert_eq!(spans(&split), spans(&whole));
    assert_eq!(split.spans.len(), 5);
    for (i, span) in split.spans.iter().enumerate() {
        assert_eq!(split.spans_at.get(&(Arc::as_ptr(&span.0) as usize)), Some(&i));
    }
    assert_eq!(split.spans_at.len(), 5);
    // Copy 0's span takes in all four of its refreshes, the first list's too.
    let zero = split.spans.iter().find(|s| Arc::ptr_eq(&s.0, &copies[0])).unwrap();
    assert_eq!((zero.1, zero.2), (0x10_0000, 0x10_0000 + 0x310));
    // A next submission on the same room: the same again.
    split.copy_spans(&[]);
    split.copy_spans_steps(others.iter().copied());
    split.copy_spans_first_steps(first.iter().copied());
    assert_eq!(spans(&split), spans(&whole));
    // (Never let go: there is no buffer to release.)
    std::mem::forget((whole, split));
    copies.into_iter().for_each(std::mem::forget);
}

#[test]
fn title_writes_make_textures_due_again() {
    let mut batch = Batch::default();
    let a = Arc::new(1u32);
    assert!(batch.texture_due(&a));
    assert!(!batch.texture_due(&a));
    // A copy into title memory or work that may write it may have
    // changed the texture's memory.
    batch.title_written();
    assert!(batch.texture_due(&a));
    assert!(!batch.texture_due(&a));
    // A fresh submission starts over.
    let mut next = Batch::default();
    assert!(next.texture_due(&a));
}

/// The hashing a submission does for textures in physical-page memory,
/// with every list checking the textures it samples (before) and with
/// each checked once (after). Run with
/// `cargo test --release -p victory-gpu -- --ignored --nocapture texture_checks`.
#[test]
#[ignore = "benchmark"]
fn texture_checks_per_submission() {
    const TEXTURES: usize = 48;
    const SIZE: usize = 4 << 20;
    const LISTS: usize = 12;
    let textures: Vec<Arc<Vec<u8>>> = (0..TEXTURES)
        .map(|t| Arc::new((0..SIZE).map(|i| (i * 31 + t) as u8).collect()))
        .collect();
    let submit = |dedupe: bool| {
        let mut batch = Batch::default();
        let mut hashed = 0usize;
        let started = std::time::Instant::now();
        for _ in 0..LISTS {
            for t in &textures {
                if !dedupe || batch.texture_due(t) {
                    std::hint::black_box(blake3::hash(t));
                    hashed += 1;
                }
            }
        }
        (started.elapsed(), hashed)
    };
    submit(false); // warm up
    let (before, n_before) = submit(false);
    let (after, n_after) = submit(true);
    assert_eq!((n_before, n_after), (TEXTURES * LISTS, TEXTURES));
    println!(
        "{LISTS} lists sampling {TEXTURES} textures of {} MiB: \
         before {n_before} hashes in {before:?}, after {n_after} in {after:?} ({:.1}x)",
        SIZE >> 20,
        before.as_secs_f64() / after.as_secs_f64()
    );
}

#[test]
fn vram_idle_ms_scales_with_pressure() {
    let vram_idle_ms = |memory| super::vram_idle_for(memory, false);
    let keeps = |memory| super::vram_idle_for(memory, true);
    let gib = 1024 * 1024 * 1024;
    assert_eq!(keeps(Some([100, 67, 0, 0])), 600_000);
    assert_eq!(keeps(Some([100, 68, 0, 0])), 30_000);
    assert_eq!(keeps(Some([100, 75, 0, 0])), 2_500);
    assert_eq!(keeps(Some([100, 85, 0, 0])), 1_000);
    assert_eq!(keeps(None), 5_000);
    // Normal (< 75%)
    assert_eq!(vram_idle_ms(Some([10 * gib, 0, 0, 0])), 5_000);
    assert_eq!(vram_idle_ms(Some([10 * gib, 7 * gib, 0, 0])), 5_000);
    assert_eq!(vram_idle_ms(Some([100, 74, 0, 0])), 5_000);
    // Moderate (75%..85%)
    assert_eq!(vram_idle_ms(Some([100, 75, 0, 0])), 2_500);
    assert_eq!(vram_idle_ms(Some([100, 84, 0, 0])), 2_500);
    // High (>= 85%, including over-budget)
    assert_eq!(vram_idle_ms(Some([100, 85, 0, 0])), 1_000);
    assert_eq!(vram_idle_ms(Some([10 * gib, 12 * gib, 0, 0])), 1_000);
    // Missing or zero budget falls back to normal
    assert_eq!(vram_idle_ms(None), 5_000);
    assert_eq!(vram_idle_ms(Some([0, 100, 0, 0])), 5_000);
}

#[test]
fn textures_are_kept_while_the_card_has_room() {
    use super::vram_keep;
    let gib = 1 << 30;
    assert_eq!(vram_keep(100 * gib, 87 * gib).0, 600_000);
    // Past it: the longest idle ones, enough to come down to 85 %.
    let (ms, bytes) = vram_keep(100 * gib, 90 * gib);
    assert_eq!((ms, bytes), (5_000, 5 * gib));
    assert_eq!(vram_keep(100 * gib, 120 * gib), (1_500, 35 * gib));
    assert_eq!(vram_keep(0, 7).0, 5_000);
    // Around a line of 93 % instead: kept under 91 %, down to 88 %.
    use super::vram_keep_below;
    assert_eq!(vram_keep_below(100 * gib, 90 * gib, 93 * gib).0, 600_000);
    assert_eq!(
        vram_keep_below(100 * gib, 92 * gib, 93 * gib),
        (5_000, 4 * gib)
    );
    assert_eq!(
        vram_keep_below(100 * gib, 99 * gib, 93 * gib),
        (1_500, 11 * gib)
    );
}

#[test]
fn ram_idle_ms_scales_with_pressure() {
    let ram_idle_ms = |avail| super::ram_idle_for(avail, false);
    assert_eq!(super::ram_idle_for(Some(12 << 30), true), 300_000);
    assert_eq!(super::ram_idle_for(Some((12 << 30) - 1), true), 10_000);
    assert_eq!(super::ram_idle_for(None, true), 10_000);
    let gib = 1024 * 1024 * 1024;
    // Normal (>= 4 GiB)
    assert_eq!(ram_idle_ms(Some(8 * gib)), 10_000);
    assert_eq!(ram_idle_ms(Some(4 * gib)), 10_000);
    // Moderate (2 GiB..4 GiB)
    assert_eq!(ram_idle_ms(Some(4 * gib - 1)), 5_000);
    assert_eq!(ram_idle_ms(Some(2 * gib)), 5_000);
    // High (< 2 GiB)
    assert_eq!(ram_idle_ms(Some(2 * gib - 1)), 2_000);
    assert_eq!(ram_idle_ms(Some(0)), 2_000);
    // Missing falls back to normal
    assert_eq!(ram_idle_ms(None), 10_000);
}
