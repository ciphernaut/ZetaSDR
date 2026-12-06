//! The mix's playout queue for one input: samples are played at their signal time plus the
//! input's base and delay, so a lumpy input is played out over its own length.
//!
//! A frame's *offset* is how long after its span's start it reached the mix. The least offset
//! of the last 10 s is the input's *base*; the spread of the offsets over the same time, plus
//! 20 ms, is its *delay*, between [`DELAY_FLOOR_NS`] and [`DELAY_CEILING_NS`]. A sample of
//! signal time `t` is due at `t + base + delay`. Only differences between offsets matter, so
//! spans on another clock than the mix's play the same. A frame drained by a tick of the mix
//! that ran more than a period late counts toward the base only: its offset says the mix was
//! held up, not that the input is lumpy.
//!
//! A tick takes the samples due by its own time and puts each where its time falls in the
//! tick's frame, so an over that starts between two ticks, or a gap inside a tick, sits in
//! time beside another input that plays the whole tick.

use std::collections::VecDeque;
use std::ops::Range;

use zeta_core::types::Span;

/// The least delay, and an even input's.
///
/// 40 ms, measured 2026-11-01 on two `fm_demod`s over a realtime recording
/// (`crates/zeta/tests/mix.rs`): idle, the worst `underruns` in a window was 0, and
/// `max_demod_gap_ms` at most 101 at 100 ms blocks and 19 at 16 ms blocks. 0 ms also passed
/// idle, and showed one window of 3 underruns under 3x CPU oversubscription where 40 ms
/// showed none, so 40 is margin against tick quantisation and jitter, not a measured
/// requirement. 60 and 80 were not run.
pub(crate) const DELAY_FLOOR_NS: u64 = 40_000_000;
/// The most delay a lumpy input is given.
pub(crate) const DELAY_CEILING_NS: u64 = 600_000_000;

const NS: i128 = 1_000_000_000;
const MS: i128 = 1_000_000;
/// One of the two halves the offset statistics are kept in: they cover the last 10 s.
const HALF_NS: u64 = 5_000_000_000;
/// What the delay adds to the spread of the offsets.
const MARGIN_NS: i128 = 20 * MS;
/// Samples more overdue than this, or queued this much beyond the delay, are dropped.
const SLACK_NS: i128 = 200 * MS;
/// An offset this far from the base either way is a jump in signal time.
const JUMP_NS: i128 = 2_000 * MS;
/// A frame that starts within this of the end of the one queued ahead continues it.
const CONTIGUOUS_NS: i128 = MS;
/// A frame that starts within this of the previous one's end is the same burst, and a frame
/// with no span continues one whose end was due within this.
const BURST_GAP_NS: i128 = 100 * MS;
/// How overdue a frame's first sample may arrive before the push counts an underrun.
const UNDERRUN_NS: i128 = 20 * MS;

/// Samples that follow on in signal time: sample `i` of the run (counting those already
/// taken) is at `start + i / rate`.
struct Segment {
    start: i128,
    taken: u64,
    samples: VecDeque<f32>,
}

/// The least and greatest offset of a half; `greatest` is `None` while only late drains
/// were seen in it.
#[derive(Clone, Copy)]
struct Extremes {
    least: i128,
    greatest: Option<i128>,
}

impl Extremes {
    fn with(self, offset: i128, late: bool) -> Self {
        Self {
            least: self.least.min(offset),
            greatest: match late {
                true => self.greatest,
                false => Some(self.greatest.map_or(offset, |g| g.max(offset))),
            },
        }
    }
}

/// One input's samples, each due at its signal time plus the input's base and delay.
pub(crate) struct Playout {
    rate_hz: u64,
    segments: VecDeque<Segment>,
    /// The offsets of the current half and the one before it.
    current: Option<Extremes>,
    previous: Option<Extremes>,
    /// When the current half began, on the mix's clock.
    half_start: Option<u64>,
    /// The least offset while there are statistics, kept after they lapse so what is queued
    /// keeps its time; `None` until the first clocked frame.
    base: Option<i128>,
    delay_ns: u64,
    /// The span, as queued, of the frame pushed last in this burst.
    last: Option<(i128, i128)>,
    unclocked: bool,
    dropped_samples: u64,
    underruns: u64,
}

impl Playout {
    pub(crate) fn new(rate_hz: u64) -> Self {
        Self {
            rate_hz: rate_hz.max(1),
            segments: VecDeque::new(),
            current: None,
            previous: None,
            half_start: None,
            base: None,
            delay_ns: DELAY_FLOOR_NS,
            last: None,
            unclocked: false,
            dropped_samples: 0,
            underruns: 0,
        }
    }

    /// A frame that reached the mix at `now_ns` (the mix's clock), drained by a tick that
    /// ran more than a period late when `late`.
    pub(crate) fn push(&mut self, now_ns: u64, late: bool, span: Span, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        self.rotate(now_ns);
        let now = now_ns as i128;
        let len = self.duration(samples.len() as u64);
        let (start, end) = (span.start_ns.0 as i128, span.end_ns.0 as i128);
        let old_base = self.base;
        let old_delay = self.delay_ns as i128;

        let has_span = start != 0 && end > start;
        let offset = now - start;
        let jump = has_span && old_base.is_some_and(|b| (offset - b).abs() > JUMP_NS);
        let backwards = self.last.is_some_and(|(s, _)| start < s);
        let start = if has_span && (jump || old_base.is_none()) {
            // A new burst on a new clock: what is queued keeps its due times.
            let delta = offset - old_base.unwrap_or(0);
            for seg in &mut self.segments {
                seg.start -= delta;
            }
            self.forget_offsets();
            self.record(now_ns, offset, late);
            self.last = None;
            start
        } else if has_span && !backwards {
            self.record(now_ns, offset, late);
            start
        } else {
            self.unclocked = true;
            let base = old_base.unwrap_or(0);
            let chain = self
                .segments
                .back()
                .map(|s| self.end_of(s))
                .or(self.last.map(|(_, e)| e));
            match chain {
                Some(e) if e + base + old_delay > now - BURST_GAP_NS => e,
                _ => {
                    self.last = None;
                    now - base
                }
            }
        };

        // Overdue on arrival, after a frame of the same burst that ended just before; not
        // when the mix itself ran late.
        if let Some((_, prev_end)) = self.last
            && !late
            && start - prev_end < BURST_GAP_NS
            && now - (start + old_base.unwrap_or(0) + old_delay) > UNDERRUN_NS
        {
            self.underruns += 1;
        }
        let target = self.target_delay();
        self.delay_ns = self.delay_ns.max(target);
        self.last = Some((start, start + len));

        match self.segments.back_mut() {
            Some(seg) if (start - Self::end(seg, self.rate_hz)).abs() <= CONTIGUOUS_NS => {
                seg.samples.extend(samples.iter().copied());
            }
            _ => self.segments.push_back(Segment {
                start,
                taken: 0,
                samples: samples.iter().copied().collect(),
            }),
        }

        // What runs further ahead than the delay and the slack loses its oldest samples, and
        // the rest move up into their time.
        let tail = self
            .segments
            .back()
            .map(|s| self.end_of(s))
            .unwrap_or(start);
        let excess = tail + self.base.unwrap_or(0) + self.delay_ns as i128
            - (now + self.delay_ns as i128 + SLACK_NS);
        if excess > 0 {
            let mut n = ceil_div(excess * self.rate_hz as i128, NS) as u64;
            while n > 0 {
                let Some(seg) = self.segments.front_mut() else {
                    break;
                };
                let k = n.min(seg.samples.len() as u64);
                seg.samples.drain(..k as usize);
                seg.taken += k;
                self.dropped_samples += k;
                n -= k;
                if seg.samples.is_empty() {
                    self.segments.pop_front();
                }
            }
            for seg in &mut self.segments {
                seg.start -= excess;
            }
            // A frame with no span chains on where the queue now ends.
            if let Some((s, e)) = &mut self.last {
                *s -= excess;
                *e -= excess;
            }
        }
    }

    /// Add the samples due by `now_ns` to `sum`, a tick's frame of `max` samples whose last
    /// is the one due at `now_ns` (`sum` grown to `max` as needed). Each sample goes where its
    /// time falls in the frame: an over that starts within the tick fills its end, and a gap
    /// between two runs that fall due in the tick stays a gap. Samples due before the frame
    /// (the input is behind) follow on from its start, and from what this take already gave.
    /// Returns where in `sum` it added, empty when nothing was due.
    pub(crate) fn take(&mut self, now_ns: u64, max: usize, sum: &mut Vec<f32>) -> Range<usize> {
        self.rotate(now_ns);
        let now = now_ns as i128;
        let due_by = now - self.base.unwrap_or(0) - self.delay_ns as i128;
        let rate = self.rate_hz as i128;

        // Samples of signal time before `drop_before` are more than the slack overdue.
        let drop_before = due_by - SLACK_NS;
        while let Some(seg) = self.segments.front_mut() {
            let before = ceil_div((drop_before - seg.start) * rate, NS) - seg.taken as i128;
            let k = before.clamp(0, seg.samples.len() as i128) as usize;
            seg.samples.drain(..k);
            seg.taken += k as u64;
            self.dropped_samples += k as u64;
            if !seg.samples.is_empty() {
                break;
            }
            self.segments.pop_front();
        }
        if self.segments.is_empty() {
            self.delay_ns = self.target_delay();
            return 0..0;
        }

        let mut first = None;
        let mut end = 0;
        while end < max {
            let Some(seg) = self.segments.front_mut() else {
                break;
            };
            // How many of the segment's samples are due by `now_ns`: the last of them is the
            // frame's last sample, so the first sits `due` from the frame's end.
            let due = (due_by - seg.start) * rate;
            let due = due.div_euclid(NS) + 1 - seg.taken as i128;
            if due <= 0 {
                break;
            }
            let at = (max as i128 - due).max(end as i128) as usize;
            let k = (max - at).min(seg.samples.len()).min(due as usize);
            if sum.len() < max {
                sum.resize(max, 0.0);
            }
            for (out, s) in sum[at..at + k].iter_mut().zip(seg.samples.drain(..k)) {
                // A non-finite sample would poison the sum for every other input.
                if s.is_finite() {
                    *out += s;
                }
            }
            seg.taken += k as u64;
            first.get_or_insert(at);
            end = at + k;
            if !seg.samples.is_empty() {
                break;
            }
            self.segments.pop_front();
        }
        first.map_or(0..0, |f| f..end)
    }

    /// Nothing queued: what a mute leaves. Forgets the statistics too.
    pub(crate) fn clear(&mut self) {
        self.segments.clear();
        self.forget_offsets();
        self.base = None;
        self.delay_ns = DELAY_FLOOR_NS;
        self.last = None;
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub(crate) fn delay_ms(&self) -> u64 {
        self.delay_ns / 1_000_000
    }

    pub(crate) fn dropped_samples(&self) -> u64 {
        self.dropped_samples
    }

    pub(crate) fn underruns(&self) -> u64 {
        self.underruns
    }

    pub(crate) fn unclocked(&self) -> bool {
        self.unclocked
    }

    /// The length of `n` samples, in nanoseconds.
    fn duration(&self, n: u64) -> i128 {
        n as i128 * NS / self.rate_hz as i128
    }

    /// The signal time just after the last sample of `seg`.
    fn end(seg: &Segment, rate_hz: u64) -> i128 {
        seg.start + (seg.taken as i128 + seg.samples.len() as i128) * NS / rate_hz as i128
    }

    fn end_of(&self, seg: &Segment) -> i128 {
        Self::end(seg, self.rate_hz)
    }

    /// Move to the half `now_ns` is in: the older half lapses after 10 s.
    fn rotate(&mut self, now_ns: u64) {
        let Some(start) = self.half_start else {
            self.half_start = Some(now_ns);
            return;
        };
        let elapsed = now_ns.saturating_sub(start);
        if elapsed >= 2 * HALF_NS {
            self.forget_offsets();
            self.half_start = Some(now_ns);
        } else if elapsed >= HALF_NS {
            self.previous = self.current.take();
            self.half_start = Some(start + HALF_NS);
        }
        if let Some(least) = self.least() {
            self.base = Some(least);
        }
    }

    fn forget_offsets(&mut self) {
        self.current = None;
        self.previous = None;
    }

    /// Note `offset` in the current half: toward the base only when `late` (see the module's
    /// doc).
    fn record(&mut self, now_ns: u64, offset: i128, late: bool) {
        if self.half_start.is_none() {
            self.half_start = Some(now_ns);
        }
        let seen = self.current.unwrap_or(Extremes {
            least: offset,
            greatest: None,
        });
        self.current = Some(seen.with(offset, late));
        self.base = self.least();
    }

    fn least(&self) -> Option<i128> {
        let halves = [self.current, self.previous];
        halves.iter().flatten().map(|e| e.least).min()
    }

    /// The spread of the offsets plus the margin, within the floor and the ceiling.
    fn target_delay(&self) -> u64 {
        let halves = [self.current, self.previous];
        let greatest = halves.iter().flatten().filter_map(|e| e.greatest).max();
        let spread = match (greatest, self.least()) {
            (Some(g), Some(l)) => g - l,
            _ => 0,
        };
        (spread + MARGIN_NS).clamp(DELAY_FLOOR_NS as i128, DELAY_CEILING_NS as i128) as u64
    }
}

/// `a / b` rounded up, for a positive `b`.
fn ceil_div(a: i128, b: i128) -> i128 {
    -(-a).div_euclid(b)
}

#[cfg(test)]
mod tests {
    use zeta_core::types::{Span, Timestamp};

    use super::*;

    /// The mix's clock at the start of every test, about 2027 in UNIX nanoseconds.
    const T0: u64 = 1_800_000_000_000_000_000;
    const MS: u64 = 1_000_000;
    const RATE: u64 = 48_000;

    /// `len_ms` of 48 kHz samples whose span starts `start_ms` after `T0`; the samples are a
    /// ramp numbered by signal time from 1, so order and loss are visible.
    fn frame(start_ms: u64, len_ms: u64) -> (Span, Vec<f32>) {
        let first = (start_ms * 48 + 1) as f32;
        frame_ns(T0 + start_ms * MS, (len_ms * 48) as usize, first)
    }

    /// `n` samples ramping from `first`, with a span of their own length from `start_ns`.
    fn frame_ns(start_ns: u64, n: usize, first: f32) -> (Span, Vec<f32>) {
        let samples: Vec<f32> = (0..n).map(|i| first + i as f32).collect();
        let span = Span {
            start_ns: Timestamp(start_ns),
            end_ns: Timestamp(start_ns + n as u64 * 1_000_000_000 / RATE),
        };
        (span, samples)
    }

    /// A take of at most 960 at every multiple of 20 ms in `[from_ms, to_ms)` after `T0`,
    /// each tick's samples handed to `each` with the tick's time.
    fn run_each(p: &mut Playout, from_ms: u64, to_ms: u64, mut each: impl FnMut(u64, &[f32])) {
        let mut t = from_ms.div_ceil(20) * 20;
        while t < to_ms {
            let mut sum = Vec::new();
            let r = p.take(T0 + t * MS, 960, &mut sum);
            assert!(r.end <= 960 && sum.len() >= r.end);
            each(t, &sum[r]);
            t += 20;
        }
    }

    fn run(p: &mut Playout, from_ms: u64, to_ms: u64) -> Vec<f32> {
        let mut out = Vec::new();
        run_each(p, from_ms, to_ms, |_, s| out.extend_from_slice(s));
        out
    }

    /// Pushes and takes in time order: everything taken, and when, per tick.
    struct Bed {
        p: Playout,
        at_ms: u64,
        out: Vec<f32>,
        ticks: Vec<(u64, Vec<f32>)>,
    }

    impl Bed {
        fn new() -> Self {
            Self {
                p: Playout::new(RATE),
                at_ms: 0,
                out: Vec::new(),
                ticks: Vec::new(),
            }
        }

        /// Run the ticks before `ms`.
        fn until(&mut self, ms: u64) {
            let (out, ticks) = (&mut self.out, &mut self.ticks);
            run_each(&mut self.p, self.at_ms, ms, |t, s| {
                out.extend_from_slice(s);
                ticks.push((t, s.to_vec()));
            });
            self.at_ms = self.at_ms.max(ms);
        }

        /// Push at `ms`, after the ticks before it and before the tick at it.
        fn push(&mut self, ms: u64, (span, samples): (Span, Vec<f32>)) {
            self.until(ms);
            self.p.push(T0 + ms * MS, false, span, &samples);
        }

        /// The first tick at or after `from_ms` that gave any samples.
        fn first_heard_from(&self, from_ms: u64) -> Option<u64> {
            self.ticks
                .iter()
                .find(|(t, s)| *t >= from_ms && !s.is_empty())
                .map(|(t, _)| *t)
        }

        /// The tick that gave the sample `v`.
        fn tick_of(&self, v: f32) -> Option<u64> {
            self.ticks
                .iter()
                .find(|(_, s)| s.contains(&v))
                .map(|(t, _)| *t)
        }
    }

    fn queued(p: &Playout) -> usize {
        p.segments.iter().map(|s| s.samples.len()).sum()
    }

    fn assert_increasing(out: &[f32]) {
        for w in out.windows(2) {
            assert!(w[1] > w[0], "reordered: {} after {}", w[1], w[0]);
        }
    }

    /// Lumps of `lump_ms` (20 ms frames, spans contiguous from `from_ms`, the last ending at
    /// the push) pushed every `lump_ms` until `to_ms`; returns the input.
    fn lumps(bed: &mut Bed, from_ms: u64, to_ms: u64, lump_ms: u64) -> Vec<f32> {
        let mut input = Vec::new();
        let mut at = from_ms + lump_ms;
        while at <= to_ms {
            for k in 0..lump_ms / 20 {
                let f = frame(at - lump_ms + k * 20, 20);
                input.extend_from_slice(&f.1);
                bed.push(at, f);
            }
            at += lump_ms;
        }
        input
    }

    /// 20 ms frames from `from_ms` to `to_ms`, each pushed 5 ms after its span's end.
    fn even(bed: &mut Bed, from_ms: u64, to_ms: u64) -> Vec<f32> {
        let mut input = Vec::new();
        let mut s = from_ms;
        while s + 20 <= to_ms {
            let f = frame(s, 20);
            input.extend_from_slice(&f.1);
            bed.push(s + 25, f);
            s += 20;
        }
        input
    }

    #[test]
    fn an_even_input_keeps_the_floor_and_comes_out_whole() {
        let mut bed = Bed::new();
        let input = even(&mut bed, 0, 2000);
        bed.until(3000);
        assert_eq!(bed.out, input);
        assert_eq!(bed.p.delay_ms(), 40);
        assert_eq!(bed.p.dropped_samples(), 0);
        assert_eq!(bed.p.underruns(), 0);
        // The first frame was pushed at 25 ms.
        let heard = bed.first_heard_from(0).unwrap();
        assert!(heard <= 25 + 60, "first heard at {heard} ms");
        assert!(!bed.p.unclocked());
    }

    #[test]
    fn lumps_come_out_whole_and_evenly() {
        let mut bed = Bed::new();
        let input = lumps(&mut bed, 0, 10_000, 360);
        let last_push = 10_000 / 360 * 360;
        bed.until(last_push + 1000);
        assert_eq!(bed.out, input, "not whole or not in order");
        for (t, s) in &bed.ticks {
            if (720..last_push).contains(t) {
                assert_eq!(s.len(), 960, "tick at {t} ms");
            }
        }
        assert_eq!(bed.p.dropped_samples(), 0);
        assert!(bed.p.underruns() <= 1, "{}", bed.p.underruns());
        // 18 frames whose starts run 340 ms apart: a spread of 340 ms, plus 20 ms.
        let d = bed.p.delay_ms();
        assert!((360..=600).contains(&d), "delay {d} ms");
    }

    #[test]
    fn the_delay_stops_at_the_ceiling() {
        let mut bed = Bed::new();
        let input = lumps(&mut bed, 0, 10_000, 1000);
        assert_eq!(bed.p.delay_ms(), 600);
        bed.until(12_000);
        assert!(bed.p.dropped_samples() > 0);
        assert_increasing(&bed.out);
        assert_eq!(
            bed.out.len() as u64 + bed.p.dropped_samples(),
            input.len() as u64,
            "a sample was neither played nor counted"
        );
    }

    #[test]
    fn a_pause_is_kept_and_only_silence_lets_the_delay_fall() {
        let mut bed = Bed::new();
        let first = lumps(&mut bed, 0, 2160, 360);
        let delay = bed.p.delay_ms();
        let underruns = bed.p.underruns();
        // The second over begins 3 s after the first ended, in signal time and at the mix.
        let mut at = 2160 + 3000 + 360;
        let mut second = Vec::new();
        while at <= 2160 + 3000 + 2160 {
            for k in 0..18 {
                let f = frame(at - 360 + k * 20, 20);
                second.extend_from_slice(&f.1);
                bed.push(at, f);
                assert_eq!(
                    bed.p.delay_ms(),
                    delay,
                    "the delay moved during the second over"
                );
            }
            at += 360;
        }
        assert_eq!(bed.p.underruns(), underruns, "the pause was counted");
        let first_end = bed.tick_of(*first.last().unwrap()).unwrap();
        let second_start = bed.tick_of(second[0]).unwrap();
        assert!(
            second_start >= first_end + 3000 - 20,
            "the first over ended at {first_end} ms, the second began at {second_start} ms"
        );

        // Even frames until the lumps leave the statistics, then a second of silence.
        let from = 2160 + 3000 + 2160 + 1000;
        even(&mut bed, from, from + 12_000);
        assert!(
            bed.p.delay_ms() > 40,
            "the delay fell while the input talked"
        );
        bed.until(from + 12_000 + 25 + 1000);
        assert_eq!(bed.p.delay_ms(), 40);
        assert_eq!(bed.p.dropped_samples(), 0);
    }

    /// 20 ms of the mix's clock per frame, with a frame of `per_frame` samples on the input's
    /// own clock: spans advance `per_frame / 48` ms per 20 ms of `now`. Calls `each` after
    /// every tick with the newest frame's length.
    fn drifting(per_frame: f64, secs: u64, mut each: impl FnMut(&Playout, usize)) -> Playout {
        let mut p = Playout::new(RATE);
        let mut made = 0u64;
        let mut at_ms = 0;
        for k in 1..=secs * 50 {
            let want = (k as f64 * per_frame).round() as u64;
            let n = (want - made) as usize;
            let start_ns = T0 + made * 1_000_000_000 / RATE;
            let (_, samples) = frame_ns(start_ns, n, (made + 1) as f32);
            let span = Span {
                start_ns: Timestamp(start_ns),
                end_ns: Timestamp(T0 + want * 1_000_000_000 / RATE),
            };
            made = want;
            // Each frame reaches the mix 5 ms after 20 ms of the mix's clock.
            let push_ms = k * 20 + 5;
            run_each(&mut p, at_ms, push_ms, |_, _| {});
            at_ms = push_ms;
            p.push(T0 + push_ms * MS, false, span, &samples);
            let tick = push_ms.div_ceil(20) * 20;
            run_each(&mut p, at_ms, tick + 1, |_, _| {});
            at_ms = tick + 1;
            each(&p, n);
        }
        p
    }

    #[test]
    fn a_slow_clock_grows_the_delay_only_by_its_drift() {
        // 1 % slow: the offsets grow 0.2 ms a frame, at most 100 ms over the 10 s window.
        let p = drifting(950.4, 60, |p, _| {
            assert!(p.delay_ms() <= 120, "delay {} ms", p.delay_ms());
        });
        assert_eq!(p.dropped_samples(), 0);
    }

    #[test]
    fn a_fast_clock_drops_and_counts() {
        let p = drifting(969.6, 60, |p, frame_len| {
            let bound = (p.delay_ns + 200 * MS) as u128 * RATE as u128 / 1_000_000_000;
            let held = queued(p);
            assert!(
                held as u128 <= bound + frame_len as u128 + 1,
                "{held} samples queued, delay {} ms",
                p.delay_ms()
            );
        });
        assert!(p.dropped_samples() > 0);
    }

    #[test]
    fn spans_on_another_clock_play_the_same() {
        const DAY: u64 = 86_400_000_000_000;
        let mut bed = Bed::new();
        let mut input = Vec::new();
        let mut s = 0;
        while s + 20 <= 2000 {
            let (span, samples) = frame(s, 20);
            let span = Span {
                start_ns: Timestamp(span.start_ns.0 - DAY),
                end_ns: Timestamp(span.end_ns.0 - DAY),
            };
            input.extend_from_slice(&samples);
            bed.push(s + 25, (span, samples));
            s += 20;
        }
        bed.until(3000);
        assert_eq!(bed.out, input);
        assert_eq!(bed.p.delay_ms(), 40);
        assert!(!bed.p.unclocked());
        assert_eq!(bed.first_heard_from(0), Some(80));
    }

    #[test]
    fn a_frame_with_no_span_plays_as_it_comes() {
        let none = Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        };
        let mut bed = Bed::new();
        let mut input = Vec::new();
        let mut next = 1.0;
        for k in 1..=20 {
            let (_, samples) = frame_ns(T0, 4800, next);
            next += 4800.0;
            input.extend_from_slice(&samples);
            bed.push(k * 100, (none.clone(), samples));
        }
        bed.until(2000 + 200);
        assert_eq!(bed.out, input);
        assert!(bed.p.unclocked());
        assert_eq!(bed.p.underruns(), 0);

        // 150 ms late: a new burst, heard 40 ms after its push.
        let late = 2000 + 250;
        let (_, samples) = frame_ns(T0, 4800, next);
        bed.push(late, (none, samples.clone()));
        bed.until(late + 300);
        let heard = bed.tick_of(samples[0]).unwrap();
        assert!(
            (late + 40..late + 60).contains(&heard),
            "pushed at {late} ms, heard at {heard} ms"
        );
        assert_eq!(bed.p.underruns(), 0);
    }

    #[test]
    fn a_jump_in_signal_time_starts_a_new_burst() {
        const MIN10: u64 = 600_000;
        let mut bed = Bed::new();
        let mut input = Vec::new();
        let mut firsts = Vec::new();
        let mut next = 1.0;
        // Signal time runs with the mix's for 2 s, then 10 minutes ahead, then 10 behind.
        for (from, shift_back, shift_ahead) in [(0, 0, 0), (2000, 0, MIN10), (4000, MIN10, 0)] {
            let mut s = from;
            while s + 20 <= from + 2000 {
                let start = T0 + (s + shift_ahead) * MS - shift_back * MS;
                let (span, samples) = frame_ns(start, 960, next);
                next += 960.0;
                if s == from {
                    firsts.push((s + 25, samples[0]));
                }
                input.extend_from_slice(&samples);
                bed.push(s + 25, (span, samples));
                s += 20;
            }
        }
        bed.until(7000);
        for (pushed, v) in firsts {
            let heard = bed.tick_of(v).unwrap();
            assert!(
                heard <= pushed + 60,
                "pushed at {pushed} ms, heard at {heard} ms"
            );
        }
        assert_eq!(bed.p.delay_ms(), 40);
        assert_eq!(bed.out, input);
        assert!(!bed.p.unclocked());
    }

    /// A frame as an input sends it: when it reaches the mix (ns after `T0`), its span and
    /// its samples.
    type Sent = (u64, Span, Vec<f32>);

    /// `n` frames of 20 ms from `start_ns` after `T0` (the last `last_len` samples long),
    /// each reaching the mix `after_ms` after its span ends; the samples are `value`, plus a
    /// ramp numbered from `first` unless that is 0.
    fn sent(
        start_ns: u64,
        n: u64,
        last_len: usize,
        after_ms: u64,
        value: f32,
        first: f32,
    ) -> Vec<Sent> {
        let mut out = Vec::new();
        let mut next = first;
        for k in 0..n {
            let len = if k + 1 == n { last_len } else { 960 };
            let (span, ramp) = frame_ns(T0 + start_ns + k * 20 * MS, len, next);
            let samples = match first > 0.0 {
                true => ramp.iter().map(|&x| value + x).collect(),
                false => vec![value; len],
            };
            next += len as f32;
            out.push((span.end_ns.0 - T0 + after_ms * MS, span, samples));
        }
        out
    }

    /// The stage's tick over `inputs`: tick `n` is due at `20 n` ms and runs at `runs(n)`
    /// (ns after `T0`, never before it is due). It drains the frames that reached the mix by
    /// then, flagged late when it runs more than a period after it was due, and takes from
    /// each input what was due at its own time. Returns each tick's frame, from the first
    /// sample any input gave to the last, and the delays after each tick.
    fn mix_ticks(
        playouts: &mut [Playout],
        inputs: &[Vec<Sent>],
        ticks: u64,
        runs: impl Fn(u64) -> u64,
    ) -> (Vec<Vec<f32>>, Vec<Vec<u64>>) {
        let mut next = vec![0; inputs.len()];
        let (mut frames, mut delays) = (Vec::new(), Vec::new());
        for n in 0..ticks {
            let due = n * 20 * MS;
            let at = runs(n).max(due);
            let late = at - due > 20 * MS;
            let mut sum = Vec::new();
            let mut frame: Option<Range<usize>> = None;
            for (i, (p, sent)) in playouts.iter_mut().zip(inputs).enumerate() {
                while let Some((arrives, span, samples)) = sent.get(next[i])
                    && *arrives <= at
                {
                    p.push(T0 + at, late, span.clone(), samples);
                    next[i] += 1;
                }
                let r = p.take(T0 + due, 960, &mut sum);
                if !r.is_empty() {
                    frame = Some(match frame {
                        Some(f) => f.start.min(r.start)..f.end.max(r.end),
                        None => r,
                    });
                }
            }
            frames.push(frame.map(|f| sum[f].to_vec()).unwrap_or_default());
            delays.push(playouts.iter().map(Playout::delay_ms).collect());
        }
        (frames, delays)
    }

    /// Up to 1 ms of lateness for tick `n`, as a loaded host gives it.
    fn jitter_ns(n: u64) -> u64 {
        let mut x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x2545_F491_4F6C_DD1D;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % MS
    }

    #[test]
    fn an_over_that_starts_mid_tick_plays_whole_beside_an_open_input() {
        // An always-open input worth `OPEN` a sample, so the other shows as what is above
        // it: a ramp from 1 in two overs that start between ticks, the second 5 ms after
        // the first ends (its last frame is 15 ms, so both reach the mix as long after
        // their spans). Ticks run up to 1 ms late.
        const OPEN: f32 = 1_048_576.0;
        let open = sent(0, 200, 960, 5, OPEN, 0.0);
        let mut overs = sent(1_007_300_000, 25, 720, 3, 0.0, 1.0);
        let second_from = 24 * 960 + 720;
        overs.extend(sent(
            1_507_300_000,
            25,
            960,
            3,
            0.0,
            (second_from + 1) as f32,
        ));
        let input: Vec<f32> = overs.iter().flat_map(|f| f.2.clone()).collect();

        let mut p = [Playout::new(RATE), Playout::new(RATE)];
        let (frames, _) = mix_ticks(&mut p, &[open, overs], 200, |n| n * 20 * MS + jitter_ns(n));
        let out: Vec<f32> = frames.concat();
        let first = out.iter().position(|&x| x >= OPEN).unwrap();
        let last = out.iter().rposition(|&x| x > OPEN).unwrap();
        assert!(
            out[first..=last].iter().all(|&x| x >= OPEN),
            "a hole in the open input"
        );
        let heard: Vec<usize> = (first..=last).filter(|&i| out[i] > OPEN).collect();
        let got: Vec<f32> = heard.iter().map(|&i| out[i] - OPEN).collect();
        assert_eq!(got, input, "the overs not whole or not in order");
        // One break in the overs' samples: the 5 ms between them, less the at most 1 ms
        // the first may have fallen behind when a lower arrival time moved it earlier.
        let breaks: Vec<usize> = heard
            .windows(2)
            .filter(|w| w[1] != w[0] + 1)
            .map(|w| w[1] - w[0] - 1)
            .collect();
        assert_eq!(breaks.len(), 1, "breaks of {breaks:?} samples");
        assert!(
            (240 - 48..=240).contains(&breaks[0]),
            "a gap of {} samples",
            breaks[0]
        );
        assert_eq!(heard[second_from - 1] + breaks[0] + 1, heard[second_from]);
    }

    #[test]
    fn a_late_tick_of_the_mix_does_not_grow_the_delay() {
        // An even input; the mix's tick due at 5 s runs 300 ms late, and the fifteen due
        // in that time run straight after it.
        let input = sent(0, 500, 960, 5, 0.0, 1.0);
        let expected: Vec<f32> = input.iter().flat_map(|f| f.2.clone()).collect();
        let stall = |n: u64| match n {
            250..265 => (250 * 20 + 300) * MS,
            _ => n * 20 * MS,
        };
        let mut p = [Playout::new(RATE)];
        let (frames, delays) = mix_ticks(&mut p, &[input], 600, stall);
        for (n, d) in delays.iter().enumerate() {
            assert_eq!(d[0], 40, "delay at tick {n}");
        }
        assert_eq!(frames.concat(), expected);
        assert_eq!(p[0].dropped_samples(), 0);
        assert_eq!(p[0].underruns(), 0);
    }

    #[test]
    fn a_lump_after_even_frames_counts_one_underrun() {
        let mut bed = Bed::new();
        let mut input = even(&mut bed, 0, 1000);
        // The next 360 ms of frames reach the mix together, 5 ms after the last ends.
        for k in 0..18 {
            let f = frame(1000 + k * 20, 20);
            input.extend_from_slice(&f.1);
            bed.push(1365, f);
        }
        bed.until(3000);
        assert_eq!(bed.p.underruns(), 1);
        assert_increasing(&bed.out);
        assert_eq!(
            bed.out.len() as u64 + bed.p.dropped_samples(),
            input.len() as u64,
            "a sample was neither played nor counted"
        );
    }

    #[test]
    fn an_unclocked_input_faster_than_real_time_is_held_to_the_bound() {
        let none = Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        };
        let mut bed = Bed::new();
        let mut next = 1.0;
        let mut fed = 0u64;
        // 100 ms of samples every 50 ms for 5 s: twice as fast as it plays.
        for k in 1..=100 {
            let (_, samples) = frame_ns(T0, 4800, next);
            next += 4800.0;
            fed += 4800;
            bed.push(k * 50, (none.clone(), samples));
            let bound = (bed.p.delay_ns + 200 * MS) as u128 * RATE as u128 / 1_000_000_000;
            assert!(
                queued(&bed.p) as u128 <= bound + 4800,
                "{} samples queued at {} ms",
                queued(&bed.p),
                k * 50
            );
        }
        bed.until(5000 + 1000);
        assert!(bed.p.unclocked());
        assert!(bed.p.dropped_samples() > 0);
        assert_increasing(&bed.out);
        assert_eq!(bed.out.len() as u64 + bed.p.dropped_samples(), fed);
    }

    #[test]
    fn a_drift_of_100_ppm_keeps_the_floor() {
        for per_frame in [960.096, 959.904] {
            let p = drifting(per_frame, 60, |p, _| {
                assert_eq!(p.delay_ms(), 40, "{per_frame} samples a frame");
            });
            assert_eq!(p.dropped_samples(), 0, "{per_frame} samples a frame");
        }
    }

    #[test]
    fn clear_forgets_samples_and_delay() {
        let mut bed = Bed::new();
        lumps(&mut bed, 0, 2160, 360);
        assert!(bed.p.delay_ms() > 40);
        assert!(!bed.p.is_empty());
        bed.p.clear();
        assert!(bed.p.is_empty());
        assert_eq!(bed.p.delay_ms(), 40);
        let mut sum = Vec::new();
        assert!(bed.p.take(T0 + 3000 * MS, 960, &mut sum).is_empty());
        assert!(sum.iter().all(|&s| s == 0.0));
        assert!(run(&mut bed.p, 3000, 4000).is_empty());
    }
}
