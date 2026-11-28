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
use crate::proc;
use std::sync::Mutex;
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
}

/// The pictures a service published.
#[derive(Default)]
pub(super) struct Meter(Mutex<Counted>);

impl Meter {
    /// Picture `seq` of program run `run` (its `media_ns` and `duration_ns`) was published.
    pub(super) fn published(&self, run: u64, seq: u64, media_ns: u64, duration_ns: u64) {
        let mut c = proc::lock(&self.0);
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
        c.at = Some(Instant::now());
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
}

impl Default for Damage {
    fn default() -> Self {
        Self {
            last: Box::new([UNSET; 8192]),
            count: 0,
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
    /// once, and the counters start afresh.
    pub(super) fn broken(&mut self) {
        self.count += 1;
        self.last.fill(UNSET);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
