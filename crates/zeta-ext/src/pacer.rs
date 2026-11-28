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

/// When to release an item, in wall nanoseconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    At(u64),
    /// The offset was re-set first; the item is released at `now + hold`.
    Reset(u64),
}

#[derive(Debug)]
pub struct Pacer {
    hold: i128,
    offset_ns: Option<i128>,
    jumped: bool,
    resets: u64,
    dry: u64,
}

/// One per service, shared by its sound and its picture.
pub type SharedPacer = Arc<Mutex<Pacer>>;

impl Pacer {
    pub fn new(hold: Duration) -> Self {
        Self {
            hold: hold.as_nanos() as i128,
            offset_ns: None,
            jumped: false,
            resets: 0,
            dry: 0,
        }
    }

    /// `media_ns` is the item's own time; `now_ns` the wall clock. Never returns a time more
    /// than `hold + OVERFULL` after `now_ns`.
    pub fn due(&mut self, media_ns: u64, now_ns: u64) -> Due {
        let (media, now) = (i128::from(media_ns), i128::from(now_ns));
        match self.offset_ns {
            Some(offset) => {
                let due = media + offset;
                let late = LATE.as_nanos() as i128;
                let over = OVERFULL.as_nanos() as i128;
                if due >= now - late && due <= now + self.hold + over {
                    return Due::At(due.max(0) as u64);
                }
                self.resets += 1;
                if due < now - late {
                    self.dry += 1;
                }
            }
            None if self.jumped => self.resets += 1,
            None => {
                self.offset_ns = Some(now + self.hold - media);
                return Due::At(now_ns.saturating_add(self.hold as u64));
            }
        }
        self.jumped = false;
        self.offset_ns = Some(now + self.hold - media);
        Due::Reset(now_ns.saturating_add(self.hold as u64))
    }

    /// The timestamps jumped (a `gap` mark, a loss of lock): re-set at the next item.
    pub fn jump(&mut self) {
        if self.offset_ns.take().is_some() {
            self.jumped = true;
        }
    }

    /// `(resets, dry)`: every re-set after the first item, and those of them where the item
    /// was already late (a backward jump counts as late too).
    pub fn counters(&self) -> (u64, u64) {
        (self.resets, self.dry)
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
            Due::Reset(t) => panic!("expected At, got Reset({t})"),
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
        match pacer.due(0, now) {
            Due::Reset(t) => assert!(t >= now && t <= now + 300 * MS, "{t}"),
            Due::At(t) => panic!("expected Reset, got At({t})"),
        }
        assert_eq!(pacer.counters().0, 1);
        assert_eq!(at(pacer.due(40 * MS, now)), now + 340 * MS);
    }

    #[test]
    fn a_dry_pacer_resets_once() {
        let mut pacer = Pacer::new(HOLD);
        at(pacer.due(0, T0));
        // The second item was due at T0 + 340 ms; it arrives 500 ms after that.
        let now = T0 + 840 * MS;
        let reset = match pacer.due(40 * MS, now) {
            Due::Reset(t) => t,
            Due::At(t) => panic!("expected Reset, got At({t})"),
        };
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
        match pacer.due(1_100 * MS, T0) {
            Due::Reset(t) => assert_eq!(t, T0 + 300 * MS),
            Due::At(t) => panic!("expected Reset, got At({t})"),
        }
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
        match pacer.due(40 * MS, T0 + 10 * MS) {
            Due::Reset(t) => assert_eq!(t, T0 + 310 * MS),
            Due::At(t) => panic!("expected Reset, got At({t})"),
        }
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
            let (Due::At(t) | Due::Reset(t)) = pacer.due(media, now);
            assert!(t <= now + bound, "{media} {now} {t}");
        }
    }
}
