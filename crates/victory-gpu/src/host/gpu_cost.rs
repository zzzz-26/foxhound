//! Direct-queue cost evidence for one host-Present capture. Retirement can
//! happen on a different thread, or after a later capture has started.
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::stamps::Clock;

#[derive(Clone, Copy, Debug)]
pub(super) enum Category {
    Upload,
    Rehash,
    Compare,
    Publish,
    NativeDraw,
    NativeDispatch,
    NativeIndirect,
    Clamp,
}

impl Category {
    pub(super) fn pipeline(kind: &str) -> Option<Self> {
        Some(match kind {
            "draw" | "indexed" | "mesh" => Self::NativeDraw,
            "dispatch" => Self::NativeDispatch,
            "indirect" => Self::NativeIndirect,
            "clamp_batch" => Self::Clamp,
            _ => return None,
        })
    }
}

const NAMES: [&str; 8] = [
    "upload + setup",
    "rehash",
    "compare + barriers",
    "result publication",
    "sampled native draw / mesh",
    "sampled native dispatch",
    "sampled native indirect",
    "sampled batch clamp + barriers",
];
const UNKNOWN: usize = NAMES.len();
const OVERLAP: usize = UNKNOWN + 1;
const BINS: usize = OVERLAP + 1;
const MAX_SPANS: usize = 65_536;

#[derive(Clone, Copy)]
struct Span {
    kind: Category,
    from: u64,
    to: u64,
}

#[derive(Default)]
struct Counts {
    requested: u64,
    issued: u64,
    retired: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Plan,
    Pipeline,
}

#[derive(Default)]
pub(crate) struct Capture {
    epoch: u64,
    separate_queues: bool,
    plans: Counts,
    pipelines: Counts,
    invalid: u64,
    dropped: u64,
    spans: Vec<Span>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_STAGE29_GPU_COST"))
}

pub(crate) fn begin() {
    if !enabled() {
        return;
    }
    let epoch = NEXT.fetch_add(1, Ordering::Relaxed);
    let separate_queues = super::two_queues::on();
    *CAPTURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Capture {
        epoch,
        separate_queues,
        ..Capture::default()
    });
    if !separate_queues {
        ACTIVE.store(epoch, Ordering::Release);
    }
}

pub(crate) fn stop_recording() {
    ACTIVE.store(0, Ordering::Release);
}

fn update(epoch: u64, f: impl FnOnce(&mut Capture)) {
    if epoch == 0 {
        return;
    }
    let mut current = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = current.as_mut().filter(|c| c.epoch == epoch) {
        f(c);
    }
}

impl Capture {
    fn counts(&mut self, source: Source) -> &mut Counts {
        match source {
            Source::Plan => &mut self.plans,
            Source::Pipeline => &mut self.pipelines,
        }
    }
}

pub(super) fn request(source: Source) -> u64 {
    let epoch = ACTIVE.load(Ordering::Acquire);
    update(epoch, |c| c.counts(source).requested += 1);
    epoch
}

pub(super) fn issued(epoch: u64, source: Source) {
    update(epoch, |c| c.counts(source).issued += 1);
}

pub(super) fn retired(epoch: u64, source: Source, read: bool, spans: &[(Category, u64, u64)]) {
    update(epoch, |c| {
        c.counts(source).retired += 1;
        if !read {
            c.invalid += 1;
            return;
        }
        for &(kind, from, to) in spans {
            if from == 0 || to < from {
                c.invalid += 1;
            } else if from == to {
                continue;
            } else if c.spans.len() >= MAX_SPANS {
                c.dropped += 1;
            } else {
                c.spans.push(Span { kind, from, to });
            }
        }
    });
}

pub(crate) fn take() -> Option<Capture> {
    CAPTURE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// Each tick occupies one cell. Main submits are a mask, not an additional
// cost. Distinct labels that overlap are ambiguous; repeated labels union.
fn partition(start: u64, stop: u64, main: &[(u64, u64)], spans: &[Span]) -> [[u64; BINS]; 2] {
    let mut edges = Vec::new();
    let mut add = |kind: usize, from: u64, to: u64| {
        let (lo, hi) = (from.max(start), to.min(stop));
        if lo < hi {
            edges.extend([(lo, kind, 1i32), (hi, kind, -1)]);
        }
    };
    for &(from, to) in main {
        add(NAMES.len(), from, to);
    }
    for span in spans {
        add(span.kind as usize, span.from, span.to);
    }
    edges.sort_unstable();
    let mut counts = [0i32; NAMES.len() + 1];
    let mut result = [[0; BINS]; 2];
    let mut at = start;
    let mut accrue = |next, counts: &[i32; NAMES.len() + 1]| {
        let mut active = counts[..NAMES.len()]
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0);
        let bin = match (active.next(), active.next()) {
            (None, _) => UNKNOWN,
            (Some((kind, _)), None) => kind,
            _ => OVERLAP,
        };
        result[usize::from(counts[NAMES.len()] > 0)][bin] += next - at;
        at = next;
    };
    for (next, kind, delta) in edges {
        accrue(next, &counts);
        counts[kind] += delta;
    }
    accrue(stop, &counts);
    result
}

impl Capture {
    pub(crate) fn append(
        self,
        output: &mut String,
        clock: Option<Clock>,
        frames: &[(u64, u32)],
        main: &[(u64, u64)],
    ) {
        let _ = writeln!(
            output,
            "\nStage 29 direct-queue GPU cost by host Present (milliseconds)"
        );
        if self.separate_queues {
            output
                .push_str("Async-queue planning enabled; the phase profiler excludes this mode.\n");
            return;
        }
        for (label, counts) in [
            ("coherence plans", self.plans),
            ("selected native probes", self.pipelines),
        ] {
            let _ = writeln!(
                output,
                "{label}: requested {}, issued {}, retired {}, unavailable {}, outstanding at snapshot {}",
                counts.requested,
                counts.issued,
                counts.retired,
                counts.requested - counts.issued,
                counts.issued - counts.retired
            );
        }
        let _ = writeln!(
            output,
            "invalid reads or pairs {}, spans dropped at capacity {}",
            self.invalid, self.dropped
        );
        let Some(clock) = clock else {
            output.push_str("Direct-queue clock calibration unavailable.\n");
            return;
        };
        if frames.len() < 2 {
            output.push_str("No complete host Present interval.\n");
            return;
        }
        let spans: Vec<_> = self
            .spans
            .into_iter()
            .map(|s| Span {
                from: clock.place(s.from),
                to: clock.place(s.to),
                ..s
            })
            .collect();
        let ms = |ticks: u64| ticks as f64 * 1000.0 / crate::timeline::frequency() as f64;
        let mut total = [[0; BINS]; 2];
        for (n, pair) in frames.windows(2).enumerate() {
            let (start, stop) = (pair[0].0, pair[1].0);
            let bins = partition(start, stop, main, &spans);
            let coherence = |side: usize| bins[side][..4].iter().sum::<u64>();
            let _ = writeln!(
                output,
                "frame {} wall {:.3} main {:.3} coherence inside {:.3} outside {:.3} unclassified inside {:.3} outside {:.3}",
                n + 1,
                ms(stop - start),
                ms(bins[1].iter().sum()),
                ms(coherence(1)),
                ms(coherence(0)),
                ms(bins[1][UNKNOWN]),
                ms(bins[0][UNKNOWN])
            );
            for side in 0..2 {
                for (sum, x) in total[side].iter_mut().zip(bins[side]) {
                    *sum += x;
                }
            }
        }
        output.push_str("Total over measured Presents | inside main ms | outside main ms\n");
        for (kind, name) in NAMES
            .into_iter()
            .chain(["unclassified", "overlapping categories"])
            .enumerate()
        {
            let _ = writeln!(
                output,
                "{name} | {:.3} | {:.3}",
                ms(total[1][kind]),
                ms(total[0][kind])
            );
        }
        output.push_str("Native probes are sampled intervals. Unclassified includes uninstrumented work, missing observations and gaps. Copy-queue activity is unmeasured.\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage29_clipped_unions_partition_each_present_without_double_counting() {
        let spans = [
            Span {
                kind: Category::Upload,
                from: 5,
                to: 17,
            },
            Span {
                kind: Category::Upload,
                from: 13,
                to: 19,
            },
            Span {
                kind: Category::Compare,
                from: 17,
                to: 22,
            },
            Span {
                kind: Category::NativeDraw,
                from: 26,
                to: 35,
            },
        ];
        let main = [(15, 25), (20, 28), (26, 26)];
        let a = partition(10, 20, &main, &spans);
        assert_eq!((a[0][0], a[1][0], a[1][OVERLAP], a[1][2]), (5, 2, 2, 1));
        let b = partition(20, 32, &main, &spans);
        assert_eq!((b[1][2], b[1][UNKNOWN], b[1][4], b[0][4]), (2, 4, 2, 4));
        assert_eq!(
            a.iter().flatten().sum::<u64>() + b.iter().flatten().sum::<u64>(),
            22
        );
    }
}
