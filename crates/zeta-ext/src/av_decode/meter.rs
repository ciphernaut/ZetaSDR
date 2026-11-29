//! What a service's picture did, for its [`Follower`](crate::follow::Follower): the media
//! time of the pictures it published ([`Meter`]), and the damage its input showed
//! ([`Damage`]).
//!
//! The meter counts at the publish, after the pacer and after the reader's held queue: a
//! picture held because it leads the sound is published at its time, so it counts as on
//! time, and a queue that drains after the program caught up counts nothing twice. A picture
//! counts the media time from the one before it when that one was the program's previous
//! output (none let go between them: half rate's pictures 80 ms apart, a key picture's whole
//! interval), and only its own duration otherwise (late or held to a key, the ones between
//! were lost), so a program that falls behind and bursts what it held counts only what was
//! still on time.
//!
//! The ratio ([`Meter::ratio`]) is judged over a window of seconds, anchored on publishes:
//! the media credited from the last publish at or before the window's start to the newest,
//! over the wall time between them, or to now when the newest is older than its own step
//! (no picture came when the next was due: the program is behind). So the 12 or 13 pictures
//! a second of half rate, or a key picture every second or two, read as real time, and a
//! program that stops reads under it within a fraction of a second.
use crate::proc;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;
use zeta_core::ts_service::flagged_in;

/// The most media one picture is credited with: a longer step is a jump, not progress.
const STEP_MAX_NS: u64 = 2_500_000_000;

#[derive(Default)]
struct Counted {
    /// The program run, the sequence number and the media time of the last published.
    last: Option<(u64, u64, u64)>,
    /// Media nanoseconds credited so far.
    media_ns: u64,
    /// When a picture was last published.
    at: Option<Instant>,
    /// The recent publishes of the run publishing now: when, the media credited up to and
    /// with it, and its own step.
    recent: VecDeque<(Instant, u64, u64)>,
    /// The run publishing now, and when its first picture was published.
    first: Option<(u64, Instant)>,
}

/// The pictures a service published.
#[derive(Default)]
pub(super) struct Meter(Mutex<Counted>);

impl Meter {
    /// Picture `seq` of program run `run` (its `media_ns` and `duration_ns`) was published.
    pub(super) fn published(&self, run: u64, seq: u64, media_ns: u64, duration_ns: u64) {
        self.published_at(Instant::now(), run, seq, media_ns, duration_ns);
    }

    /// As [`Meter::published`], at `at`.
    fn published_at(&self, at: Instant, run: u64, seq: u64, media_ns: u64, duration_ns: u64) {
        let mut c = proc::lock(&self.0);
        // A new run of the program is judged on its own pictures: the window starts afresh
        // at its first (the gap while it started is no measure of it).
        if c.first.is_none_or(|(r, _)| r != run) {
            c.recent.clear();
            c.first = Some((run, at));
        }
        let step = match c.last {
            Some((r, s, m)) if r == run && s + 1 == seq && media_ns > m => {
                let step = media_ns - m;
                if step <= STEP_MAX_NS {
                    step
                } else {
                    duration_ns
                }
            }
            _ => duration_ns,
        };
        c.media_ns = c.media_ns.saturating_add(step);
        c.last = Some((run, seq, media_ns));
        c.at = Some(at);
        let total = c.media_ns;
        c.recent.push_back((at, total, step));
    }

    /// Media seconds published per wall second over the last `window` (see the module),
    /// at `now`; `None` when it cannot be told yet (one picture, just published). The recent
    /// publishes older than the window's anchor are let go (what is kept is the window's, and
    /// one before it).
    pub(super) fn ratio(&self, now: Instant, window: Duration) -> Option<f64> {
        let mut c = proc::lock(&self.0);
        let start = now.checked_sub(window);
        // The anchor: the newest publish at or before the window's start (else the oldest).
        let anchor = start.map_or(0, |start| {
            c.recent
                .iter()
                .rposition(|(at, _, _)| *at <= start)
                .unwrap_or(0)
        });
        // What is older than the anchor is of no use to a later window: it goes.
        c.recent.drain(..anchor);
        let (Some(&(a_at, a_total, _)), Some(&(b_at, b_total, b_step))) =
            (c.recent.front(), c.recent.back())
        else {
            // Nothing published yet: nothing kept real time.
            return Some(0.0);
        };
        let between = b_at.saturating_duration_since(a_at).as_secs_f64();
        let overdue = now.saturating_duration_since(a_at).as_secs_f64()
            - Duration::from_nanos(b_step).as_secs_f64();
        let wall = between.max(overdue);
        if wall <= 0.0 {
            return None;
        }
        Some((b_total - a_total) as f64 / 1e9 / wall)
    }

    /// The run publishing now and when its first picture was published (none yet: `None`).
    pub(super) fn first(&self) -> Option<(u64, Instant)> {
        proc::lock(&self.0).first
    }

    /// Media nanoseconds published so far, and when the last picture was.
    pub(super) fn read(&self) -> (u64, Option<Instant>) {
        let c = proc::lock(&self.0);
        (c.media_ns, c.at)
    }
}

const UNSET: u8 = 0xff;

/// The continuity of a service's transport: packets lost before the stage (a break in a
/// PID's continuity counter), and those its filter dropped flagged
/// ([`zeta_core::ts_service::flagged_mark`]).
pub(super) struct Damage {
    /// Each PID's last continuity counter ([`UNSET`] before one).
    last: Box<[u8; 8192]>,
    /// Breaks and flagged packets so far.
    pub(super) count: u64,
    /// A packet has come: a break before the first (the stream's own first gap mark) is none.
    seen: bool,
}

impl Default for Damage {
    fn default() -> Self {
        Self {
            last: Box::new([UNSET; 8192]),
            count: 0,
            seen: false,
        }
    }
}

impl Damage {
    /// Counts the damage in `data` (whole transport packets).
    pub(super) fn scan(&mut self, data: &[u8]) {
        for p in data.chunks_exact(188) {
            if p[0] != 0x47 {
                continue;
            }
            self.seen = true;
            if let Some(n) = flagged_in(p) {
                self.count += u64::from(n);
                continue;
            }
            let pid = usize::from(u16::from_be_bytes([p[1] & 0x1f, p[2]]));
            if pid == 0x1fff || p[3] & 0x10 == 0 {
                // A null packet, or one without payload: its counter does not advance.
                continue;
            }
            let cc = p[3] & 0x0f;
            let reset = p[3] & 0x20 != 0 && p[4] > 0 && p[5] & 0x80 != 0;
            let last = self.last[pid];
            if last != UNSET && !reset && cc != (last + 1) & 0x0f && cc != last {
                self.count += 1;
            }
            self.last[pid] = cc;
        }
    }

    /// The input was broken (a gap marked, the input lagged, the clock stepped): counted
    /// once, unless nothing had come before it (a stream's first frame is marked a gap), and
    /// the counters start afresh.
    pub(super) fn broken(&mut self) {
        if self.seen {
            self.count += 1;
        }
        self.last.fill(UNSET);
    }
}

#[cfg(test)]
impl Damage {
    /// The count after a break before any packet.
    fn broken_count(mut self) -> u64 {
        self.broken();
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    /// A meter fed pictures `step_ms` apart (each `step_ms` of media, one after the other)
    /// from `t0` for `seconds`, the `skip`-th ones (by number) let go.
    fn fed(t0: Instant, step_ms: u64, seconds: u64, skip: impl Fn(u64) -> bool) -> Meter {
        let m = Meter::default();
        let n = seconds * 1000 / step_ms;
        for i in 0..n {
            if skip(i) {
                continue;
            }
            let at = t0 + Duration::from_millis(i * step_ms);
            m.published_at(at, 1, i, i * step_ms * MS, 40 * MS);
        }
        m
    }

    #[test]
    fn half_rate_and_key_pictures_read_as_real_time_over_the_window() {
        let t0 = Instant::now();
        let window = Duration::from_secs(4);
        // Half rate: 80 ms apart, 12 or 13 a second. At every tick, within 3 % of 1.
        let m = fed(t0, 80, 30, |_| false);
        for tick in 10..30 {
            let r = m
                .ratio(t0 + Duration::from_millis(tick * 1000 + 7), window)
                .unwrap();
            assert!((0.97..=1.03).contains(&r), "half rate, tick {tick}: {r}");
        }
        // A key every 1.5 s.
        let m = fed(t0, 1500, 60, |_| false);
        for tick in 10..58 {
            let r = m
                .ratio(t0 + Duration::from_millis(tick * 1000 + 300), window)
                .unwrap();
            assert!((0.97..=1.03).contains(&r), "keys, tick {tick}: {r}");
        }
    }

    #[test]
    fn a_new_run_is_measured_over_its_own_pictures() {
        let t0 = Instant::now();
        let window = Duration::from_secs(4);
        let at = |ms| t0 + Duration::from_millis(ms);
        let m = fed(t0, 40, 10, |_| false);
        assert_eq!(m.first().map(|(r, _)| r), Some(1));
        // A new run gives its first picture 3.5 s after the old one's last, then keeps time.
        for i in 0..25 {
            let ms = 13_500 + i * 40;
            m.published_at(at(ms), 2, i, (100_000 + ms) * MS, 40 * MS);
        }
        assert_eq!(m.first(), Some((2, at(13_500))));
        // Measured over its own second, not across the gap: on time.
        let r = m.ratio(at(14_490), window).unwrap();
        assert!((0.97..=1.03).contains(&r), "{r}");
        // A run that has published nothing yet: the old run's window still reads it.
        let m = fed(t0, 40, 10, |_| false);
        assert!(m.ratio(at(13_000), window).unwrap() < 0.5);
    }

    #[test]
    fn a_program_that_stops_reads_under_real_time_at_once() {
        let t0 = Instant::now();
        let window = Duration::from_secs(4);
        let m = fed(t0, 40, 10, |_| false);
        // It stops at 10 s: half a second later it is well under, then falls.
        let at = |ms| t0 + Duration::from_millis(ms);
        let r = m.ratio(at(10_500), window).unwrap();
        assert!(r < 0.97, "{r}");
        assert!(m.ratio(at(13_000), window).unwrap() < 0.5);
        assert_eq!(m.ratio(at(20_000), window), Some(0.0));
        // One picture in three let go (late): two thirds of real time.
        let m = fed(t0, 40, 10, |i| i % 3 == 2);
        let r = m.ratio(at(9_990), window).unwrap();
        assert!((0.6..0.75).contains(&r), "{r}");
        // Nothing yet: nothing kept real time.
        assert_eq!(Meter::default().ratio(at(5_000), window), Some(0.0));
    }

    fn packet(pid: u16, cc: u8, payload: bool) -> [u8; 188] {
        let mut p = [0xff; 188];
        let afc = if payload { 0x10 } else { 0x20 };
        p[..4].copy_from_slice(&[0x47, (pid >> 8) as u8, pid as u8, afc | cc]);
        if !payload {
            p[4] = 183;
            p[5] = 0;
        }
        p
    }

    #[test]
    fn a_break_in_a_pids_counter_and_a_flagged_mark_are_damage() {
        let mut d = Damage::default();
        let clean: Vec<u8> = (0..20u8)
            .flat_map(|i| packet(256, i % 16, true))
            .chain(packet(256, 3, false))
            .chain(packet(0x1fff, 9, true))
            .collect();
        d.scan(&clean);
        assert_eq!(
            d.count, 0,
            "in order, a repeat-free run, a null and an adaptation-only one"
        );
        // On from 3: a packet lost on 256 (7 after 5), a duplicate (allowed), then a mark of
        // five.
        let lost = [
            packet(256, 4, true),
            packet(256, 5, true),
            packet(256, 7, true),
            packet(256, 7, true),
        ]
        .concat();
        d.scan(&lost);
        assert_eq!(d.count, 1);
        d.scan(&zeta_core::ts_service::flagged_mark(5));
        assert_eq!(d.count, 6);
        assert_eq!(
            Damage::default().broken_count(),
            0,
            "a first gap mark is no damage"
        );
        d.broken();
        // After a break the counters start afresh: no false break for the next packet.
        d.scan(&packet(256, 9, true));
        assert_eq!(d.count, 7);
    }

    #[test]
    fn the_meter_credits_consecutive_pictures_their_interval_and_others_their_duration() {
        let m = Meter::default();
        const MS: u64 = 1_000_000;
        // Half rate: pictures 80 ms apart, one after the other.
        for i in 0..5 {
            m.published(1, i, 1_000 * MS + i * 80 * MS, 40 * MS);
        }
        assert_eq!(m.read().0, 40 * MS + 4 * 80 * MS);
        // A picture after some were let go: its own duration only.
        m.published(1, 9, 3_000 * MS, 40 * MS);
        assert_eq!(m.read().0, 40 * MS + 4 * 80 * MS + 40 * MS);
        // A new program's first: its own duration.
        m.published(2, 0, 3_040 * MS, 40 * MS);
        assert_eq!(m.read().0, 40 * MS + 4 * 80 * MS + 80 * MS);
        assert!(m.read().1.is_some());
    }
}
