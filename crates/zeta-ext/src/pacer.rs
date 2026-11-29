//! Releases a service's pictures and sound on the node's wall clock from the broadcast's own
//! timestamps.
//!
//! One offset per service maps an item's media time (its `tfdt`) to the wall time it is
//! released at. The first item sets it so that the pacer holds [`HOLD`]; sound and picture
//! share it ([`SharedPacer`]), so they leave together. It is re-set when an item would be
//! released outside `[now, now + hold + OVERFULL]`: a wrap or backward jump, a program that
//! fell behind (dry), one that ran ahead after a stall (overfull), or a [`Pacer::jump`].
//!
//! When the service has sound, the sound owns the offset: only a sound item sets or re-sets
//! it. A picture follows: one already past due is dropped (counted `late`); one due later is
//! held until its time, for as long as [`PICTURE_AHEAD`], since a broadcast's picture comes
//! ahead of its sound by the picture decoder's buffer (often about a second), and one due
//! later still is dropped (counted `ahead`), never re-setting the offset. Before the sound
//! has set the offset a picture waits, for at most [`SOUND_WAIT`], after which it sets the
//! offset itself as in a service without sound, so pictures still show when the sound never
//! starts.
//!
//! A sound program's first output comes after its start (its probe), all that it read
//! meanwhile at once, so its first item came out later than its input came by the start's
//! length. An offset set from when it came out would keep that length as delay for as long as
//! the service plays. So the first item of each run of the sound's program is held its hold
//! from when the latest of its input came, relative to its time ([`Pacer::arrived`],
//! [`Pacer::sound_started`]), not from when it came out; never before now, so nothing is let
//! go and nothing moves once heard, nor later than the hold from now. At the service's first start the sound waits for its
//! input to show whether it comes evenly or in lumps ([`START_MIN`], [`START_MAX`],
//! [`START_GAP`]), so that the offset holds a lump's latest packet too.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the first item, and the first after each reset, is held: what a program's
/// jitter and a lumpy input may take before an item is behind. Measured (2026-11-29): the
/// stage's evenness tests all pass at 200 ms, on 2 CPUs too; at 150 ms a service without
/// sound fed a second at a time re-sets (its picture is its own clock).
pub const HOLD: Duration = Duration::from_millis(200);
/// How far past the hold an item may be due before the offset is re-set.
pub const OVERFULL: Duration = Duration::from_secs(1);
/// How late an item may come out of its program before it is behind (dry for the offset's
/// owner, dropped for a picture following the sound): ordinary jitter releases it at once
/// rather than re-setting. See [`Pacer::due_read`].
pub const LATE: Duration = Duration::from_millis(20);
/// How late the pacer itself may reach an item that came out in time (its task woke late on
/// a loaded host) and still release it, at once and on its own span. One reached later is
/// behind whatever its read time.
pub const PACE_LATE: Duration = Duration::from_millis(100);
/// How long a picture of a service with sound waits for the sound to set the offset.
pub const SOUND_WAIT: Duration = Duration::from_secs(2);
/// How far ahead of now a picture following the sound may be due and still be held: well
/// past a broadcaster's buffer delay. The reader's queue holds as long.
pub const PICTURE_AHEAD: Duration = Duration::from_secs(4);
/// How many of the sound's input arrivals are kept ([`Pacer::arrived`]): some seconds of
/// sound PES packets, more than a start.
const ARRIVALS: usize = 512;
/// The service's first sound waits at least this long after its input began, so that an
/// input that comes in lumps has shown a gap ([`START_GAP`]) before the offset is set.
pub const START_MIN: Duration = Duration::from_millis(200);
/// How long the service's first sound waits at most for its input to show it comes evenly:
/// an input in lumps of up to a second (a source that sends a second at a time) has shown
/// its lump by then, and the offset is set to hold its latest packet.
pub const START_MAX: Duration = Duration::from_millis(1_200);
/// The longest gap between the sound's input packets of an input taken to come evenly:
/// several sound frames to a PES packet. A longer one (a multiplexer that puts a quarter
/// second of sound in one, a source that sends in lumps, a host that stalled) only makes
/// the first sound wait [`START_MAX`].
pub const START_GAP: Duration = Duration::from_millis(150);

/// Which of a service's outputs an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Sound,
    Picture,
}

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
    /// Ask again: a picture of a service with sound, before the sound has set the offset; or
    /// the service's first sound, while its input has not yet shown how it comes.
    Wait,
    /// A picture already past due on the sound's offset: drop it. Counted `late`.
    Late,
    /// A picture due more than [`PICTURE_AHEAD`] ahead on the sound's offset: drop it.
    /// Counted `ahead`; the offset is not re-set.
    Ahead,
}

/// What a pacer has counted, for the job's context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Every re-set after the first item.
    pub resets: u64,
    /// Those re-sets where the item was already late.
    pub dry: u64,
    /// Those re-sets where the item was too far ahead.
    pub overfull: u64,
    /// Restarts of the service's programs (a backward clock step), counted by the stage.
    pub restarts: u64,
    /// Items an overfull reader (the offset's owner's) discarded on its way to the newest.
    pub dropped: u64,
    /// Pictures dropped because they were past due on the sound's offset.
    pub late: u64,
    /// Pictures dropped because they were due more than [`PICTURE_AHEAD`] ahead, or came
    /// when the reader's queue was full.
    pub ahead: u64,
}

#[derive(Debug)]
pub struct Pacer {
    hold: i128,
    offset_ns: Option<i128>,
    /// Who set the offset.
    owner: Role,
    /// The service has sound, so the sound owns the offset.
    sound: bool,
    jumped: bool,
    /// When a picture first waited for the sound to set the offset.
    waiting_since: Option<u64>,
    /// How many times the offset has been set ([`Pacer::epoch`]).
    epoch: u64,
    /// When the sound's input of each media time came: `(media_ns, wall_ns)`, oldest first.
    arrivals: VecDeque<(u64, u64)>,
    /// A run of the sound's program started, and its first item is still to come.
    fresh: bool,
    /// When that run started: the input that came since is its own.
    run_from: u64,
    /// The service's first run of its sound, whose first item waits for its input to show
    /// how it comes ([`START_MIN`], [`START_MAX`]).
    first_run: bool,
    counts: Counts,
}

/// One per service, shared by its sound and its picture.
pub type SharedPacer = Arc<Mutex<Pacer>>;

impl Pacer {
    /// A pacer for a service without sound: its pictures set and re-set the offset.
    pub fn new(hold: Duration) -> Self {
        Self {
            hold: hold.as_nanos() as i128,
            offset_ns: None,
            owner: Role::Picture,
            sound: false,
            jumped: false,
            waiting_since: None,
            epoch: 0,
            arrivals: VecDeque::new(),
            fresh: false,
            run_from: 0,
            first_run: true,
            counts: Counts::default(),
        }
    }

    /// A pacer for a service with sound: the sound owns the offset, the pictures follow it.
    pub fn with_sound(hold: Duration) -> Self {
        Self {
            sound: true,
            ..Self::new(hold)
        }
    }

    /// `media_ns` is the item's own time; `now_ns` the wall clock, also taken as the time the
    /// item came out of its program. Never returns a time more than `hold + OVERFULL` after
    /// `now_ns` for the offset's owner, nor more than [`PICTURE_AHEAD`] for a picture
    /// following the sound.
    pub fn due(&mut self, role: Role, media_ns: u64, now_ns: u64) -> Due {
        self.due_read(role, media_ns, now_ns, now_ns)
    }

    /// As [`Pacer::due`], for an item that came out of its program at `read_ns`. An item is
    /// behind (dry for the owner of the offset, `Late` for a picture following the sound)
    /// when it came out more than [`LATE`] after its time, or is reached more than
    /// [`PACE_LATE`] after it; one that came out in time and is reached late by less is
    /// released at once on its own span, so the sound stays whole when the pacer's task, not
    /// the program, was slow.
    pub fn due_read(&mut self, role: Role, media_ns: u64, read_ns: u64, now_ns: u64) -> Due {
        if role == Role::Picture && self.sound {
            match self.offset_ns {
                Some(_) if self.owner == Role::Sound => {
                    return self.follow(media_ns, read_ns, now_ns);
                }
                Some(_) => {}
                None => {
                    let since = *self.waiting_since.get_or_insert(now_ns);
                    if now_ns.saturating_sub(since) < SOUND_WAIT.as_nanos() as u64 {
                        return Due::Wait;
                    }
                }
            }
        }
        if role == Role::Sound && self.offset_ns.is_some() && self.owner != Role::Sound {
            // A picture set the offset while the sound had not started: the first sound item
            // sets it afresh, as a first item does.
            self.owner = Role::Sound;
            return Due::At(self.start_on(media_ns, now_ns));
        }
        self.lead(role, media_ns, read_ns, now_ns)
    }

    /// Whether an item due at `due` that came out at `read_ns` is behind at `now_ns`.
    fn behind(&self, due: i128, read_ns: u64, now_ns: u64) -> bool {
        let read = i128::from(read_ns.min(now_ns));
        due < read - LATE.as_nanos() as i128
            || due < i128::from(now_ns) - PACE_LATE.as_nanos() as i128
    }

    /// The offset's owner: sets it at the first item and re-sets it when out of bounds.
    fn lead(&mut self, role: Role, media_ns: u64, read_ns: u64, now_ns: u64) -> Due {
        if role == Role::Sound
            && self.offset_ns.is_none()
            && self.fresh
            && self.first_run
            && !self.input_shown(now_ns)
        {
            return Due::Wait;
        }
        let (media, now) = (i128::from(media_ns), i128::from(now_ns));
        let why = match self.offset_ns {
            Some(offset) => {
                let due = media + offset;
                let over = OVERFULL.as_nanos() as i128;
                let behind = self.behind(due, read_ns, now_ns);
                if !behind && due <= now + self.hold + over {
                    return Due::At(due.max(0) as u64);
                }
                if behind {
                    self.counts.dry += 1;
                    Why::Dry
                } else {
                    self.counts.overfull += 1;
                    Why::Overfull
                }
            }
            None if self.jumped => Why::Jump,
            None => {
                self.owner = role;
                return Due::At(self.start_on(media_ns, now_ns));
            }
        };
        self.counts.resets += 1;
        self.owner = role;
        Due::Reset {
            at: self.start_on(media_ns, now_ns),
            why,
        }
    }

    /// A picture on the sound's offset: released at its time, held for as long as
    /// [`PICTURE_AHEAD`] (a broadcast's picture leads its sound by its decoder's buffer), or
    /// dropped, never a re-set.
    fn follow(&mut self, media_ns: u64, read_ns: u64, now_ns: u64) -> Due {
        let (media, now) = (i128::from(media_ns), i128::from(now_ns));
        let due = media + self.offset_ns.unwrap_or_default();
        if self.behind(due, read_ns, now_ns) {
            self.counts.late += 1;
            Due::Late
        } else if due > now + PICTURE_AHEAD.as_nanos() as i128 {
            self.counts.ahead += 1;
            Due::Ahead
        } else {
            Due::At(due.max(0) as u64)
        }
    }

    /// Sets the offset on the owner's item of `media_ns` (see [`Pacer::reset_on`]). The
    /// first sound item of a run of its program is held its hold from when the latest of
    /// its run's input came, relative to its time ([`Pacer::arrived`]), not from when the
    /// item came out after the program's start: never before now, nor later than the hold
    /// from now (so at worst as a first item always was). When the run's input is not
    /// known, or the item's time is not among its times, from now.
    fn start_on(&mut self, media_ns: u64, now_ns: u64) -> u64 {
        let lag = if self.owner == Role::Sound && std::mem::take(&mut self.fresh) {
            self.first_run = false;
            self.lag(media_ns, now_ns)
        } else {
            None
        };
        let Some(lag) = lag else {
            return self.reset_on(media_ns, now_ns);
        };
        let (media, now) = (i128::from(media_ns), i128::from(now_ns));
        let due = (media + lag + self.hold).clamp(now, now + self.hold);
        self.set_offset(due - media);
        due as u64
    }

    /// The run's input since it started, oldest first.
    fn run_input(&self) -> impl Iterator<Item = &(u64, u64)> {
        self.arrivals.iter().filter(|(_, at)| *at >= self.run_from)
    }

    /// How late after its own time the latest of the run's sound input came: a PES packet is
    /// whole once the next one begins (the newest, by now at the latest). `None` before any,
    /// and when `media_ns` (the item the offset is set on) is not within [`START_MAX`] of
    /// the input's times: the program's times are not the input's.
    fn lag(&self, media_ns: u64, now_ns: u64) -> Option<i128> {
        let input: Vec<_> = self.run_input().collect();
        let (first, last) = (input.first()?, input.last()?);
        let near = START_MAX.as_nanos() as u64;
        if media_ns.saturating_add(near) < first.0 || media_ns > last.0.saturating_add(near) {
            return None;
        }
        let whole = input
            .windows(2)
            .map(|w| i128::from(w[1].1) - i128::from(w[0].0));
        Some(whole.fold(i128::from(now_ns) - i128::from(last.0), i128::max))
    }

    /// Whether the run's input has shown how it comes: it began [`START_MAX`] ago, or
    /// [`START_MIN`] ago with no gap in it, the one still open included, longer than
    /// [`START_GAP`]. With no input known, nothing is waited for.
    fn input_shown(&self, now_ns: u64) -> bool {
        let input: Vec<_> = self.run_input().map(|(_, at)| *at).collect();
        let (Some(first), Some(last)) = (input.first(), input.last()) else {
            return true;
        };
        let since = now_ns.saturating_sub(*first);
        if since >= START_MAX.as_nanos() as u64 {
            return true;
        }
        let gap = START_GAP.as_nanos() as u64;
        since >= START_MIN.as_nanos() as u64
            && now_ns.saturating_sub(*last) <= gap
            && input.windows(2).all(|w| w[1].saturating_sub(w[0]) <= gap)
    }

    /// The sound's input of `media_ns` (a PES packet's time) came at `wall_ns`.
    pub fn arrived(&mut self, media_ns: u64, wall_ns: u64) {
        if self.arrivals.len() == ARRIVALS {
            self.arrivals.pop_front();
        }
        self.arrivals.push_back((media_ns, wall_ns));
    }

    /// A run of the sound's program started at `now_ns`: its first item is held from when
    /// its input came ([`Pacer::arrived`]), not from when it came out after the program's
    /// start.
    pub fn sound_started(&mut self, now_ns: u64) {
        self.fresh = true;
        self.run_from = now_ns;
    }

    /// Re-sets the offset on this item, counting nothing: it is released at `now + hold`.
    /// An overfull reader calls it on the newest item it kept.
    pub fn reset_on(&mut self, media_ns: u64, now_ns: u64) -> u64 {
        self.set_offset(i128::from(now_ns) + self.hold - i128::from(media_ns));
        now_ns.saturating_add(self.hold as u64)
    }

    fn set_offset(&mut self, offset: i128) {
        self.jumped = false;
        self.waiting_since = None;
        self.epoch += 1;
        self.offset_ns = Some(offset);
    }

    /// How many times the offset has been set: the first item's, and each re-set, the
    /// sound's included. A picture released under a newer epoch than the one before it is
    /// on a new mapping of media time to the wall clock (a compressed stream starts afresh
    /// there, from an init and a key piece).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The timestamps jumped (a `gap` mark, a loss of lock): re-set at the next item, which
    /// is the sound's when the service has sound.
    pub fn jump(&mut self) {
        self.waiting_since = None;
        if self.offset_ns.take().is_some() {
            self.jumped = true;
        }
    }

    /// The service's programs were restarted.
    pub fn count_restart(&mut self) {
        self.counts.restarts += 1;
    }

    /// An overfull reader discarded `n` items.
    pub fn count_dropped(&mut self, n: u64) {
        self.counts.dropped += n;
    }

    /// A reader dropped `n` pictures it had no room to hold (counted `ahead`).
    pub fn count_ahead(&mut self, n: u64) {
        self.counts.ahead += n;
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
    /// The hold these tests are written for (their times count it as 300 ms), whatever
    /// [`HOLD`] is.
    const H: Duration = Duration::from_millis(300);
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
    fn the_epoch_counts_each_setting_of_the_offset() {
        let mut pacer = Pacer::with_sound(H);
        assert_eq!(pacer.epoch(), 0);
        at(pacer.due(Role::Sound, 0, T0));
        at(pacer.due(Role::Picture, 40 * MS, T0));
        assert_eq!(pacer.epoch(), 1, "a picture following the offset sets none");
        pacer.jump();
        assert_eq!(pacer.epoch(), 1, "a jump only clears it");
        reset(pacer.due(Role::Sound, 5_000 * MS, T0 + 100 * MS), Why::Jump);
        assert_eq!(pacer.epoch(), 2);
    }

    #[test]
    fn the_first_item_is_held_for_the_hold() {
        let mut pacer = Pacer::new(H);
        assert_eq!(
            pacer.due(Role::Picture, 0, 1_000),
            Due::At(1_000 + 300 * MS)
        );
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn a_burst_is_released_at_media_intervals() {
        let mut pacer = Pacer::new(H);
        let media = 5_000 * MS;
        let due: Vec<_> = (0..5)
            .map(|i| at(pacer.due(Role::Picture, media + i * 40 * MS, T0)))
            .collect();
        assert_eq!(due[0], T0 + 300 * MS);
        assert!(due.windows(2).all(|w| w[1] - w[0] == 40 * MS), "{due:?}");
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn a_timestamp_wrap_resets_and_does_not_stall() {
        let mut pacer = Pacer::new(H);
        let wrap = (1u64 << 33) * 1_000_000_000 / 90_000;
        at(pacer.due(Role::Picture, wrap - 80 * MS, T0));
        at(pacer.due(Role::Picture, wrap - 40 * MS, T0 + 40 * MS));
        let now = T0 + 80 * MS;
        let t = reset(pacer.due(Role::Picture, 0, now), Why::Dry);
        assert!(t >= now && t <= now + 300 * MS, "{t}");
        assert_eq!(pacer.counters().0, 1);
        assert_eq!(at(pacer.due(Role::Picture, 40 * MS, now)), now + 340 * MS);
    }

    #[test]
    fn a_dry_pacer_resets_once() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        // The second item was due at T0 + 320 ms; it arrives 500 ms after that.
        let now = T0 + 820 * MS;
        let reset = reset(pacer.due(Role::Sound, 20 * MS, now), Why::Dry);
        assert_eq!(reset, now + 300 * MS);
        assert_eq!(at(pacer.due(Role::Sound, 40 * MS, now)), reset + 20 * MS);
        // The picture follows the new offset.
        assert_eq!(at(pacer.due(Role::Picture, 60 * MS, now)), reset + 40 * MS);
        assert_eq!(pacer.counters(), (1, 1));
    }

    #[test]
    fn a_late_item_within_the_tolerance_is_not_dry() {
        let mut pacer = Pacer::new(H);
        at(pacer.due(Role::Picture, 0, T0));
        assert_eq!(
            at(pacer.due(Role::Picture, 40 * MS, T0 + 350 * MS)),
            T0 + 340 * MS
        );
        assert_eq!(pacer.counters(), (0, 0));
    }

    #[test]
    fn an_overfull_pacer_resets() {
        let mut pacer = Pacer::new(H);
        at(pacer.due(Role::Picture, 0, T0));
        // Due at T0 + 300 ms + 1.1 s: past the hold and a second.
        let t = reset(pacer.due(Role::Picture, 1_100 * MS, T0), Why::Overfull);
        assert_eq!(t, T0 + 300 * MS);
        assert_eq!(pacer.counters(), (1, 0));
        assert_eq!(pacer.counts().overfull, 1);
        // The reader keeps a newer item and re-sets on it, counting nothing more.
        assert_eq!(pacer.reset_on(1_500 * MS, T0 + 5 * MS), T0 + 305 * MS);
        assert_eq!(
            at(pacer.due(Role::Picture, 1_540 * MS, T0 + 5 * MS)),
            T0 + 345 * MS
        );
        assert_eq!(pacer.counters(), (1, 0));
        // Just inside the bound is not a reset.
        let mut pacer = Pacer::new(H);
        at(pacer.due(Role::Picture, 0, T0));
        at(pacer.due(Role::Picture, 1_000 * MS, T0));
    }

    #[test]
    fn jump_resets_at_the_next_item() {
        let mut pacer = Pacer::new(H);
        pacer.jump();
        at(pacer.due(Role::Picture, 0, T0));
        assert_eq!(
            pacer.counters(),
            (0, 0),
            "a jump before any item is no reset"
        );
        pacer.jump();
        assert_eq!(
            reset(pacer.due(Role::Picture, 40 * MS, T0 + 10 * MS), Why::Jump),
            T0 + 310 * MS
        );
        assert_eq!(
            at(pacer.due(Role::Picture, 80 * MS, T0 + 10 * MS)),
            T0 + 350 * MS
        );
        assert_eq!(pacer.counters(), (1, 0));
    }

    #[test]
    fn the_due_time_is_never_past_the_bound() {
        let bound = (H + OVERFULL).as_nanos() as u64;
        let ahead = PICTURE_AHEAD.as_nanos() as u64;
        for (mut pacer, role) in [
            (Pacer::new(H), Role::Picture),
            (Pacer::with_sound(H), Role::Sound),
        ] {
            for (media, now) in [
                (0, T0),
                (u64::MAX / 2, T0),
                (5, T0 + 1),
                (0, 0),
                (u64::MAX, 7),
            ] {
                let (Due::At(t) | Due::Reset { at: t, .. }) = pacer.due(role, media, now) else {
                    panic!("an owner's item is always released");
                };
                assert!(t <= now + bound, "{media} {now} {t}");
                // A picture following the sound is released within PICTURE_AHEAD or dropped.
                if let Due::At(t) = pacer.due(Role::Picture, media, now) {
                    assert!(t <= now + ahead, "{media} {now} {t}");
                }
            }
        }
    }

    #[test]
    fn restarts_and_drops_are_counted() {
        let mut pacer = Pacer::new(H);
        pacer.count_restart();
        pacer.count_dropped(3);
        pacer.count_dropped(2);
        assert_eq!(
            pacer.counts(),
            Counts {
                restarts: 1,
                dropped: 5,
                ..Counts::default()
            }
        );
    }

    #[test]
    fn a_late_picture_never_resets_the_sound() {
        let mut pacer = Pacer::with_sound(H);
        assert_eq!(at(pacer.due(Role::Sound, 0, T0)), T0 + 300 * MS);
        // A picture held back by its program: due at T0 + 340 ms, it comes at T0 + 1.5 s.
        assert_eq!(
            pacer.due(Role::Picture, 40 * MS, T0 + 1_500 * MS),
            Due::Late
        );
        // Within the tolerance is not late.
        assert_eq!(
            at(pacer.due(Role::Picture, 80 * MS, T0 + 390 * MS)),
            T0 + 380 * MS
        );
        // Past the bound ahead of the sound is dropped, not a re-set either.
        assert_eq!(pacer.due(Role::Picture, 5_000 * MS, T0), Due::Ahead);
        // The sound keeps its own time.
        assert_eq!(
            at(pacer.due(Role::Sound, 20 * MS, T0 + 10 * MS)),
            T0 + 320 * MS
        );
        let counts = pacer.counts();
        assert_eq!((counts.resets, counts.dry, counts.late), (0, 0, 1));
    }

    #[test]
    fn a_picture_waits_for_the_sound_to_set_the_offset() {
        let mut pacer = Pacer::with_sound(H);
        assert_eq!(pacer.due(Role::Picture, 10 * MS, T0), Due::Wait);
        assert_eq!(
            pacer.due(Role::Picture, 10 * MS, T0 + 1_900 * MS),
            Due::Wait
        );
        // The sound comes and sets it; the waiting picture then has its time on it.
        let now = T0 + 1_950 * MS;
        assert_eq!(at(pacer.due(Role::Sound, 0, now)), now + 300 * MS);
        assert_eq!(at(pacer.due(Role::Picture, 10 * MS, now)), now + 310 * MS);
        // After a jump the pictures wait for the sound again, which re-sets.
        pacer.jump();
        let now = T0 + 3_000 * MS;
        assert_eq!(pacer.due(Role::Picture, 9_000 * MS, now), Due::Wait);
        assert_eq!(
            reset(pacer.due(Role::Sound, 8_990 * MS, now), Why::Jump),
            now + 300 * MS
        );
        assert_eq!(
            at(pacer.due(Role::Picture, 9_000 * MS, now)),
            now + 310 * MS
        );
        assert_eq!(pacer.counters(), (1, 0));

        // Sound that never starts: after two seconds the picture sets the offset itself and
        // leads as in a service without sound.
        let mut pacer = Pacer::with_sound(H);
        assert_eq!(pacer.due(Role::Picture, 0, T0), Due::Wait);
        let now = T0 + SOUND_WAIT.as_nanos() as u64;
        assert_eq!(at(pacer.due(Role::Picture, 0, now)), now + 300 * MS);
        let late = now + 2_000 * MS;
        assert_eq!(
            reset(pacer.due(Role::Picture, 40 * MS, late), Why::Dry),
            late + 300 * MS
        );
        // When the sound starts at last, it sets the offset afresh and owns it.
        let now = late + 100 * MS;
        assert_eq!(at(pacer.due(Role::Sound, 7_000 * MS, now)), now + 300 * MS);
        assert_eq!(pacer.due(Role::Picture, 80 * MS, now), Due::Late);
        assert_eq!(pacer.counters(), (1, 1));
    }

    #[test]
    fn an_item_read_in_time_and_reached_just_inside_100ms_is_released() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        // Due at T0 + 320 ms; it came out at T0 + 100 ms, and the pacer reaches it 100 ms
        // after its time: released at once, on its own time.
        assert_eq!(
            at(pacer.due_read(Role::Sound, 20 * MS, T0 + 100 * MS, T0 + 420 * MS)),
            T0 + 320 * MS
        );
        // So is a picture following the sound.
        assert_eq!(
            at(pacer.due_read(Role::Picture, 40 * MS, T0 + 100 * MS, T0 + 440 * MS)),
            T0 + 340 * MS
        );
        assert_eq!(pacer.counts(), Counts::default());
    }

    #[test]
    fn an_item_read_in_time_but_reached_100ms_late_is_late() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        // A picture due at T0 + 340 ms that came out in time, reached 101 ms after its time:
        // dropped and counted, and the sound's offset stays.
        assert_eq!(
            pacer.due_read(Role::Picture, 40 * MS, T0 + 100 * MS, T0 + 441 * MS),
            Due::Late
        );
        assert_eq!(pacer.counts().late, 1);
        // Sound due at T0 + 320 ms reached 101 ms after it: the sound re-sets, as dry.
        let now = T0 + 421 * MS;
        assert_eq!(
            reset(
                pacer.due_read(Role::Sound, 20 * MS, T0 + 100 * MS, now),
                Why::Dry
            ),
            now + 300 * MS
        );
        assert_eq!(pacer.counters(), (1, 1));
        // One that came out after its time is behind however soon it is reached.
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        let now = T0 + 350 * MS;
        assert_eq!(
            pacer.due_read(Role::Picture, 0, now, now),
            Due::Late,
            "due at T0 + 300 ms, out at T0 + 350 ms"
        );
        reset(pacer.due_read(Role::Sound, 20 * MS, now, now), Why::Dry);
        assert_eq!(pacer.counters(), (1, 1));
    }

    #[test]
    fn a_picture_a_second_ahead_of_the_sound_is_held_not_dropped() {
        let mut pacer = Pacer::with_sound(H);
        // The sound sets the offset: media 0 is released at T0 + 300 ms.
        assert_eq!(at(pacer.due(Role::Sound, 0, T0)), T0 + 300 * MS);
        // A broadcast's picture leads the sound that arrives with it: one of media 950 ms,
        // read now, is due 1.25 s from now, past the sound's hold and a second.
        assert_eq!(at(pacer.due(Role::Picture, 950 * MS, T0)), T0 + 1_250 * MS);
        // And the next, read a picture later, 40 ms after it.
        assert_eq!(
            at(pacer.due(Role::Picture, 990 * MS, T0 + 40 * MS)),
            T0 + 1_290 * MS
        );
        // A lead of 1.2 s at arrival, as the live multiplex had: due 1.5 s from now.
        assert_eq!(
            at(pacer.due(Role::Picture, 1_240 * MS, T0 + 40 * MS)),
            T0 + 1_540 * MS
        );
        let counts = pacer.counts();
        assert_eq!((counts.dropped, counts.ahead, counts.resets), (0, 0, 0));
    }

    #[test]
    fn a_picture_three_seconds_ahead_is_still_held() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        assert_eq!(
            at(pacer.due(Role::Picture, 2_700 * MS, T0)),
            T0 + 3_000 * MS
        );
        // Just inside the bound is held too.
        let bound = PICTURE_AHEAD.as_nanos() as u64;
        assert_eq!(
            at(pacer.due(Role::Picture, bound - 300 * MS, T0)),
            T0 + bound
        );
        assert_eq!(pacer.counts(), Counts::default());
    }

    #[test]
    fn a_picture_past_the_bound_is_dropped_as_ahead() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        // Due 5 s from now: dropped, counted as ahead, and the sound's offset stays.
        assert_eq!(pacer.due(Role::Picture, 4_700 * MS, T0), Due::Ahead);
        let counts = pacer.counts();
        assert_eq!(
            (counts.ahead, counts.dropped, counts.resets, counts.late),
            (1, 0, 0, 0)
        );
        assert_eq!(
            at(pacer.due(Role::Sound, 20 * MS, T0 + 10 * MS)),
            T0 + 320 * MS
        );
        assert_eq!(pacer.epoch(), 1);
    }

    #[test]
    fn sound_too_far_ahead_resets_as_overfull() {
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        // A picture as far ahead is held; sound is not: its hold and a second is the bound.
        at(pacer.due(Role::Picture, 1_100 * MS, T0));
        let t = reset(pacer.due(Role::Sound, 1_100 * MS, T0), Why::Overfull);
        assert_eq!(t, T0 + 300 * MS);
        let counts = pacer.counts();
        assert_eq!((counts.resets, counts.overfull, counts.ahead), (1, 1, 0));
        // Just inside the bound is not a reset.
        let mut pacer = Pacer::with_sound(H);
        at(pacer.due(Role::Sound, 0, T0));
        at(pacer.due(Role::Sound, 1_000 * MS, T0));
    }

    /// The sound's input as an even live stream gives it: a PES packet of 24 ms each 24 ms,
    /// `lag` after its own time, from `from` for `n` packets.
    fn even(pacer: &mut Pacer, from: u64, n: u64, lag: u64) {
        for k in 0..n {
            pacer.arrived(k * 24 * MS, from + k * 24 * MS + lag);
        }
    }

    #[test]
    fn a_programs_first_sound_is_held_from_when_its_input_came() {
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        // The input comes evenly from T0, each packet 5 ms after its time.
        even(&mut pacer, T0, 9, 5 * MS);
        // The program's first item, media 10 ms, comes out 150 ms in (its probe): it waits
        // until the input has shown it comes evenly.
        assert_eq!(pacer.due(Role::Sound, 10 * MS, T0 + 150 * MS), Due::Wait);
        assert_eq!(pacer.due(Role::Picture, 40 * MS, T0 + 150 * MS), Due::Wait);
        // 200 ms after it began it has: the items are held the hold from when the latest
        // packet was whole after its time (29 ms: each is whole when the next begins), not
        // from when the first came out.
        let now = T0 + 5 * MS + START_MIN.as_nanos() as u64;
        assert_eq!(at(pacer.due(Role::Sound, 10 * MS, now)), T0 + 339 * MS);
        assert_eq!(at(pacer.due(Role::Sound, 30 * MS, now)), T0 + 359 * MS);
        // A picture follows that offset.
        assert_eq!(at(pacer.due(Role::Picture, 40 * MS, now)), T0 + 369 * MS);
        assert_eq!(pacer.counts(), Counts::default());
        // A re-set that is not a program's start is held from now, as ever.
        let now = T0 + 900 * MS;
        assert_eq!(
            reset(pacer.due(Role::Sound, 400 * MS, now), Why::Dry),
            now + 300 * MS
        );
        // With no input known, the first item is held from now.
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        assert_eq!(at(pacer.due(Role::Sound, 10 * MS, T0)), T0 + 300 * MS);
    }

    #[test]
    fn a_first_sound_is_never_due_before_now() {
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        even(&mut pacer, T0, 30, 0);
        // A program whose first item comes out 700 ms after its input (a slow start): it is
        // released at once, nothing before it let go, and its time kept from then on.
        let now = T0 + 700 * MS;
        assert_eq!(at(pacer.due(Role::Sound, 0, now)), now);
        assert_eq!(at(pacer.due(Role::Sound, 20 * MS, now)), now + 20 * MS);
        assert_eq!(pacer.counts(), Counts::default());
    }

    #[test]
    fn a_first_sound_on_other_times_than_its_input_is_held_from_now() {
        // A program whose times are not its input's (a stand-in's wall-clock times): the
        // input's lag says nothing of them, and the item is held from now.
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        even(&mut pacer, T0, 20, 0);
        let now = T0 + 500 * MS;
        assert_eq!(at(pacer.due(Role::Sound, T0, now)), now + 300 * MS);
        // Nor is a first item ever held longer than the hold from now, whatever the lag.
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        for k in 0..20 {
            pacer.arrived(k * 24 * MS, T0 + 2_000 * MS);
        }
        let now = T0 + 3_300 * MS;
        assert_eq!(at(pacer.due(Role::Sound, 0, now)), now);
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        even(&mut pacer, T0, 20, 0);
        pacer.arrived(20 * 24 * MS, T0 + 400 * MS);
        // The newest packet came 80 ms early: still due within the hold of now.
        let now = T0 + 480 * MS;
        assert!(at(pacer.due(Role::Sound, 470 * MS, now)) <= now + 300 * MS);
    }

    #[test]
    fn an_input_in_lumps_is_waited_for_and_its_latest_packet_held() {
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        // A second of sound at once at T0, then nothing: no even input at 400 ms, nor at
        // 1.1 s.
        for k in 0..40 {
            pacer.arrived(k * 24 * MS, T0);
        }
        for now in [400, 1_100] {
            assert_eq!(pacer.due(Role::Sound, 0, T0 + now * MS), Due::Wait, "{now}");
        }
        // The next second comes at T0 + 1 s; at 1.2 s the wait is over. The first item is
        // released then (holding the first lump's latest packet, whole at 1 s, would have
        // been due before), and the next lump's packets are whole before they are due.
        for k in 40..80 {
            pacer.arrived(k * 24 * MS, T0 + 1_000 * MS);
        }
        let now = T0 + START_MAX.as_nanos() as u64;
        assert_eq!(at(pacer.due(Role::Sound, 0, now)), now);
        assert_eq!(
            at(pacer.due(Role::Sound, 1_900 * MS, T0 + 2_000 * MS)),
            now + 1_900 * MS
        );
        assert_eq!(pacer.counts(), Counts::default());
    }

    #[test]
    fn a_restarted_sound_program_is_held_from_its_input_and_does_not_wait() {
        let mut pacer = Pacer::with_sound(H);
        pacer.sound_started(T0);
        at(pacer.due(Role::Sound, 0, T0));
        // A clock step: the programs restart at T0 + 2 s; the new run's input comes evenly.
        pacer.jump();
        pacer.sound_started(T0 + 2_000 * MS);
        for k in 0..5 {
            pacer.arrived(9_000 * MS + k * 24 * MS, T0 + 2_000 * MS + k * 24 * MS);
        }
        // Its first item, 150 ms in, is held from its input at once, without waiting.
        assert_eq!(
            reset(
                pacer.due(Role::Sound, 9_000 * MS, T0 + 2_150 * MS),
                Why::Jump
            ),
            T0 + 2_354 * MS
        );
        assert_eq!(pacer.counters(), (1, 0));
    }

    #[test]
    fn a_picture_only_service_sets_its_own_offset() {
        let mut pacer = Pacer::new(H);
        assert_eq!(at(pacer.due(Role::Picture, 0, T0)), T0 + 300 * MS);
        let now = T0 + 1_500 * MS;
        assert_eq!(
            reset(pacer.due(Role::Picture, 40 * MS, now), Why::Dry),
            now + 300 * MS
        );
        assert_eq!(
            reset(pacer.due(Role::Picture, 9_000 * MS, now), Why::Overfull),
            now + 300 * MS
        );
        let counts = pacer.counts();
        assert_eq!(
            (counts.resets, counts.dry, counts.overfull, counts.late),
            (2, 1, 1, 0)
        );
    }
}
