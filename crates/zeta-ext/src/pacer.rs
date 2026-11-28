//! Releases a service's pictures and sound on the node's wall clock from the broadcast's own
//! timestamps.
//!
//! One offset per service maps an item's media time (its `tfdt`) to the wall time it is
//! released at. The first item sets it so that the pacer holds [`HOLD`]; sound and picture
//! share it ([`SharedPacer`]), so they leave together. It is re-set when an item would be
//! released outside `[now, now + hold + OVERFULL]`: a wrap or backward jump, a program that
//! fell behind (dry), one that ran ahead after a stall (overfull), or a [`Pacer::jump`].
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the first item, and the first after each reset, is held.
pub const HOLD: Duration = Duration::from_millis(300);
/// How far past the hold an item may be due before the offset is re-set.
pub const OVERFULL: Duration = Duration::from_secs(1);
/// How late an item may be before the pacer counts as dry: ordinary scheduling jitter
/// (a reader woken a few milliseconds late) releases at once rather than re-setting.
pub const LATE: Duration = Duration::from_millis(20);

/// Why the offset was re-set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A [`Pacer::jump`] before this item.
    Jump,
    /// The item was already late: the program fell behind, or its time went back.
    Dry,
    /// The item was due more than `hold + OVERFULL` ahead: the program ran ahead. The reader
    /// drops to the newest key item it can read at once and re-sets on that
    /// ([`Pacer::reset_on`]).
    Overfull,
}

/// When to release an item, in wall nanoseconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    At(u64),
    /// The offset was re-set first; the item is released at `now + hold`.
    Reset {
        at: u64,
        why: Why,
    },
}

/// What a pacer has counted, for the job's context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Every re-set after the first item.
    pub resets: u64,
    /// Those re-sets where the item was already late.
    pub dry: u64,
    /// Restarts of the service's program (a backward clock step), counted by the stage.
    pub restarts: u64,
    /// Items an overfull reader discarded on its way to the newest.
    pub dropped: u64,
}

#[derive(Debug)]
pub struct Pacer {
    hold: i128,
    offset_ns: Option<i128>,
    jumped: bool,
    counts: Counts,
}

/// One per service, shared by its sound and its picture.
pub type SharedPacer = Arc<Mutex<Pacer>>;

impl Pacer {
    pub fn new(hold: Duration) -> Self {
        Self {
            hold: hold.as_nanos() as i128,
            offset_ns: None,
            jumped: false,
            counts: Counts::default(),
        }
    }

    /// `media_ns` is the item's own time; `now_ns` the wall clock. Never returns a time more
    /// than `hold + OVERFULL` after `now_ns`.
    pub fn due(&mut self, media_ns: u64, now_ns: u64) -> Due {
        let (media, now) = (i128::from(media_ns), i128::from(now_ns));
        let why = match self.offset_ns {
            Some(offset) => {
                let due = media + offset;
                let late = LATE.as_nanos() as i128;
                let over = OVERFULL.as_nanos() as i128;
                if due >= now - late && due <= now + self.hold + over {
                    return Due::At(due.max(0) as u64);
                }
                if due < now - late {
                    self.counts.dry += 1;
                    Why::Dry
                } else {
                    Why::Overfull
                }
            }
            None if self.jumped => Why::Jump,
            None => return Due::At(self.reset_on(media_ns, now_ns)),
        };
        self.counts.resets += 1;
        Due::Reset {
            at: self.reset_on(media_ns, now_ns),
            why,
        }
    }

    /// Re-sets the offset on this item, counting nothing: it is released at `now + hold`.
    /// An overfull reader calls it on the newest item it kept.
    pub fn reset_on(&mut self, media_ns: u64, now_ns: u64) -> u64 {
        self.jumped = false;
        self.offset_ns = Some(i128::from(now_ns) + self.hold - i128::from(media_ns));
        now_ns.saturating_add(self.hold as u64)
    }

    /// The timestamps jumped (a `gap` mark, a loss of lock): re-set at the next item.
    pub fn jump(&mut self) {
        if self.offset_ns.take().is_some() {
            self.jumped = true;
        }
    }

    /// The service's program was restarted.
    pub fn count_restart(&mut self) {
        self.counts.restarts += 1;
    }

    /// An overfull reader discarded `n` items.
    pub fn count_dropped(&mut self, n: u64) {
        self.counts.dropped += n;
    }

    /// `(resets, dry)`: every re-set after the first item, and those of them where the item
    /// was already late (a backward jump counts as late too).
    pub fn counters(&self) -> (u64, u64) {
        (self.counts.resets, self.counts.dry)
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const T0: u64 = 1_764_000_000_000_000_000;

    fn at(due: Due) -> u64 {
        match due {
            Due::At(t) => t,
            r => panic!("expected At, got {r:?}"),
        }
    }

    fn reset(due: Due, expected: Why) -> u64 {
        match due {
            Due::Reset { at, why } if why == expected => at,
            d => panic!("expected Reset for {expected:?}, got {d:?}"),
        }
    }

    #[test]
    fn the_first_item_is_held_for_the_hold() {
        let mut pacer = Pacer::new(HOLD);
        assert_eq!(pacer.due(0, 1_000), Due::At(1_000 + 300 * MS));
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn a_burst_is_released_at_media_intervals() {
        let mut pacer = Pacer::new(HOLD);
        let media = 5_000 * MS;
        let due: Vec<_> = (0..5)
            .map(|i| at(pacer.due(media + i * 40 * MS, T0)))
            .collect();
        assert_eq!(due[0], T0 + 300 * MS);
        assert!(due.windows(2).all(|w| w[1] - w[0] == 40 * MS), "{due:?}");
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn a_timestamp_wrap_resets_and_does_not_stall() {
        let mut pacer = Pacer::new(HOLD);
        let wrap = (1u64 << 33) * 1_000_000_000 / 90_000;
        at(pacer.due(wrap - 80 * MS, T0));
        at(pacer.due(wrap - 40 * MS, T0 + 40 * MS));
        let now = T0 + 80 * MS;
        let t = reset(pacer.due(0, now), Why::Dry);
        assert!(t >= now && t <= now + 300 * MS, "{t}");
        assert_eq!(pacer.counters().0, 1);
        assert_eq!(at(pacer.due(40 * MS, now)), now + 340 * MS);
    }

    #[test]
    fn a_dry_pacer_resets_once() {
        let mut pacer = Pacer::new(HOLD);
        at(pacer.due(0, T0));
        // The second item was due at T0 + 340 ms; it arrives 500 ms after that.
        let now = T0 + 840 * MS;
        let reset = reset(pacer.due(40 * MS, now), Why::Dry);
        assert_eq!(reset, now + 300 * MS);
        assert_eq!(at(pacer.due(80 * MS, now)), reset + 40 * MS);
        assert_eq!(pacer.counters(), (1, 1));
    }

    #[test]
    fn a_late_item_within_the_tolerance_is_not_dry() {
        let mut pacer = Pacer::new(HOLD);
        at(pacer.due(0, T0));
        assert_eq!(at(pacer.due(40 * MS, T0 + 350 * MS)), T0 + 340 * MS);
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn an_overfull_pacer_resets() {
        let mut pacer = Pacer::new(HOLD);
        at(pacer.due(0, T0));
        // Due at T0 + 300 ms + 1.1 s: past the hold and a second.
        let t = reset(pacer.due(1_100 * MS, T0), Why::Overfull);
        assert_eq!(t, T0 + 300 * MS);
        assert_eq!(pacer.counters(), (1, 0));
        // The reader keeps a newer item and re-sets on it, counting nothing more.
        assert_eq!(pacer.reset_on(1_500 * MS, T0 + 5 * MS), T0 + 305 * MS);
        assert_eq!(at(pacer.due(1_540 * MS, T0 + 5 * MS)), T0 + 345 * MS);
        assert_eq!(pacer.counters(), (1, 0));
        // Just inside the bound is not a reset.
        let mut pacer = Pacer::new(HOLD);
        at(pacer.due(0, T0));
        at(pacer.due(1_000 * MS, T0));
    }

    #[test]
    fn jump_resets_at_the_next_item() {
        let mut pacer = Pacer::new(HOLD);
        pacer.jump();
        at(pacer.due(0, T0));
        assert_eq!(
            pacer.counters(),
            (0, 0),
            "a jump before any item is no reset"
        );
        pacer.jump();
        assert_eq!(
            reset(pacer.due(40 * MS, T0 + 10 * MS), Why::Jump),
            T0 + 310 * MS
        );
        assert_eq!(at(pacer.due(80 * MS, T0 + 10 * MS)), T0 + 350 * MS);
        assert_eq!(pacer.counters(), (1, 0));
    }

    #[test]
    fn the_due_time_is_never_past_the_bound() {
        let mut pacer = Pacer::new(HOLD);
        let bound = (HOLD + OVERFULL).as_nanos() as u64;
        for (media, now) in [
            (0, T0),
            (u64::MAX / 2, T0),
            (5, T0 + 1),
            (0, 0),
            (u64::MAX, 7),
        ] {
            let (Due::At(t) | Due::Reset { at: t, .. }) = pacer.due(media, now);
            assert!(t <= now + bound, "{media} {now} {t}");
        }
    }

    #[test]
    fn restarts_and_drops_are_counted() {
        let mut pacer = Pacer::new(HOLD);
        pacer.count_restart();
        pacer.count_dropped(3);
        pacer.count_dropped(2);
        assert_eq!(
            pacer.counts(),
            Counts {
                resets: 0,
                dry: 0,
                restarts: 1,
                dropped: 5
            }
        );
    }
}
