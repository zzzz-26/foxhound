//! Wall-clock overlap of observed submission execution, relay service, and
//! callers held at a relay gate. Multiple waiters count once.

use super::{Kind, Trace, ms};
use std::fmt::Write;

const GPU: usize = 0;
const RELAY: usize = 1;
const GATE: usize = 2;

fn partition(spans: &[(usize, u64, u64)], start: u64, stop: u64) -> [u64; 8] {
    let mut edges = Vec::new();
    for &(kind, from, to) in spans {
        let from = from.max(start);
        let to = to.min(stop);
        if from < to {
            edges.push((from, kind, 1i32));
            edges.push((to, kind, -1));
        }
    }
    edges.sort_unstable();
    let mut totals = [0; 8];
    let mut counts = [0; 3];
    let mut mask = 0;
    let mut at = start;
    for (next, kind, delta) in edges {
        totals[mask] += next - at;
        counts[kind] += delta;
        if counts[kind] > 0 {
            mask |= 1 << kind;
        } else {
            mask &= !(1 << kind);
        }
        at = next;
    }
    totals[mask] += stop - at;
    totals
}

pub(super) fn append(trace: &Trace, text: &mut String) {
    let Some((&(start, _), &(stop, _))) = trace.frames.first().zip(trace.frames.last()) else {
        return;
    };
    let mut spans = Vec::new();
    let mut sent = 0;
    let mut stamped = 0;
    for run in &trace.runs {
        let valid = run.on.0 != 0 && run.on.0 < run.on.1;
        if run.t1 >= start && run.t1 < stop {
            sent += 1;
            stamped += usize::from(valid);
        }
        if valid {
            spans.push((GPU, run.on.0, run.on.1));
        }
    }
    let _ = writeln!(
        text,
        "\nrelay attribution: {stamped}/{sent} sends in the frame window have usable GPU timestamps"
    );
    let mut delays = Vec::new();
    let mut unmatched = 0;
    let mut clock_order = 0;
    for e in &trace.events {
        match e.kind {
            Kind::Span if e.name.starts_with("waiting for landings:") => {
                spans.push((GATE, e.t0, e.t1))
            }
            Kind::RelayPublished => {
                spans.push((RELAY, e.t0, e.t1));
                if e.t0 < start || e.t1 > stop {
                    continue;
                }
                // A batch can contain many flights. Compare entry against
                // its last flight's end stamp once, using its host fence.
                let Some(run) = trace
                    .runs
                    .binary_search_by_key(&e.a, |r| r.fence)
                    .ok()
                    .map(|at| &trace.runs[at])
                    .filter(|r| r.on.0 != 0 && r.on.1 > r.on.0)
                else {
                    unmatched += 1;
                    continue;
                };
                if let Some(delay) = e.t0.checked_sub(run.on.1) {
                    delays.push(delay);
                } else {
                    clock_order += 1;
                }
            }
            _ => {}
        }
    }
    delays.sort_unstable();
    let _ = write!(
        text,
        "complete relay batches: {} matched, {unmatched} without matching timestamps, {clock_order} with reversed clocks",
        delays.len()
    );
    if !delays.is_empty() {
        let p95 = (delays.len() * 95).div_ceil(100) - 1;
        let median = ms(delays[(delays.len() - 1) / 2]) / 2.0 + ms(delays[delays.len() / 2]) / 2.0;
        let _ = write!(
            text,
            "; last GPU end stamp to relay entry median {median:.3} ms, p95 {:.3} ms",
            ms(delays[p95])
        );
    }
    text.push_str("\nframe,wall_ms,stamped_gpu_ms,relay_ms,gate_ms,gate_gpu_only_ms,gate_relay_only_ms,gate_both_ms,gate_neither_ms\n");
    for (i, pair) in trace.frames.windows(2).enumerate() {
        let (start, stop) = (pair[0].0, pair[1].0);
        let bins = partition(&spans, start, stop);
        let _ = writeln!(
            text,
            "{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}",
            i + 1,
            ms(stop - start),
            ms(bins[1] + bins[3] + bins[5] + bins[7]),
            ms(bins[2] + bins[3] + bins[6] + bins[7]),
            ms(bins[4..].iter().sum()),
            ms(bins[5]),
            ms(bins[6]),
            ms(bins[7]),
            ms(bins[4])
        );
    }
    text.push_str("Gate time is the union of recorded relay-wait spans. GPU covers timestamped submissions only. Relay includes fetch waits. Overlap measures simultaneity; inspect the present chain for dependency. Capture edges and short or missing spans can hide activity.\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_waiters_and_frame_boundaries_count_once() {
        let spans = [
            (GPU, 5, 14),
            (GPU, 12, 18),
            (RELAY, 12, 20),
            (GATE, 11, 16),
            (GATE, 13, 25),
            (GATE, 10, 10),
        ];
        // 10..11 GPU; 11..12 gate/GPU; 12..18 all; 18..20 gate/relay; 20..22 gate.
        assert_eq!(partition(&spans, 10, 22), [0, 1, 0, 0, 2, 1, 2, 6]);
        assert_eq!(partition(&spans, 25, 30), [5, 0, 0, 0, 0, 0, 0, 0]);
    }
}
