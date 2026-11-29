//! A service's picture follows its load (spec 5.6): it steps down its row's steps (`full`,
//! `half`, key pictures only) when it keeps under real time, then to a row the trials
//! measured cheaper, and tries upward again once it has room. [`Follower`] decides; the
//! stage measures and moves.
//!
//! Each second the stage gives it what the picture did: `ratio`, the media time of pictures
//! published per wall second over the stage's window (a few seconds, so that half rate's
//! 12 or 13 pictures a second, or one key picture every second or two, read as real time),
//! and `load`, the picture program's CPU over the last second as a share of one core. A second the stage cannot judge (its input was
//! damaged, so pictures went missing however fast the host is) is given as
//! [`Follower::unjudged`]: it counts neither way.
//!
//! - Under real time ([`REAL_TIME`]) for [`BEHIND`]: the next step down; at key pictures
//!   only, a cheaper row ([`Move::Row`]); when the stage finds none
//!   ([`Follower::moved`] not `ok`), it stays where it is from then on, and says so when it
//!   falls behind there ([`Move::Held`]). A step whose arguments cannot be made goes on to the
//!   row move ([`Follower::step_failed`]).
//! - On time with the program under half a core ([`HALF_LOAD`]) for [`TRY_UP_AFTER`]: back
//!   to the place before the last move down ([`Move::Up`]). An Up that falls behind for
//!   [`BEHIND`] while on trial (within [`UP_TRIAL`] of it) is undone ([`Move::Back`]), and
//!   no Up is tried again for [`RETRY_UP_AFTER`].
//! - Each move restarts the picture program, which takes a while to give pictures again:
//!   the first [`SETTLE`] after a start or a move are not judged.
//! - A held rate (`picture.rate`) never steps and a held row (`picture.pipeline`) never
//!   changes row; when what would move is held, [`Move::Held`] says the picture cannot keep
//!   up there.
use std::time::Duration;
use tokio::time::Instant;
use zeta_core::ops::PictureRate;

/// How long a picture keeps under real time before it moves down.
pub const BEHIND: Duration = Duration::from_secs(3);
/// How long a picture stays on time with room before it tries upward.
pub const TRY_UP_AFTER: Duration = Duration::from_secs(60);
/// How long after an Up that fell behind before the next is tried.
pub const RETRY_UP_AFTER: Duration = Duration::from_secs(600);
/// How long after a start or a move the picture is not judged at most: the settle ends a
/// window after its new program's first published picture ([`Follower::first_picture`]), or
/// at this bound when none has come (a program that has published nothing by then is behind,
/// or dead, and is judged so). Its new program reads its input's first second before its
/// first picture, which then waits its turn behind the sound; a busy host takes longer.
pub const SETTLE: Duration = Duration::from_secs(15);
/// How long after it an Up is on trial: one that falls behind within it is undone, and
/// waits [`RETRY_UP_AFTER`] (so a picture never swings up and down every minute or so).
pub const UP_TRIAL: Duration = TRY_UP_AFTER;
/// The share of real time below which a second is behind.
pub const REAL_TIME: f64 = 0.97;
/// The program's load (CPU over a second, one core being 1) under which it has room to try
/// upward.
pub const HALF_LOAD: f64 = 0.5;

/// What the picture is to do now.
#[derive(Clone, Debug, PartialEq)]
pub enum Move {
    /// The next step down on its row.
    Step(PictureRate),
    /// To a row the trials measured cheaper than this one, at the rate it runs at.
    Row {
        cheaper_than: String,
    },
    /// Upward, to the place before the last move down: `row` when it was another row, at
    /// `rate`.
    Up {
        row: Option<String>,
        rate: PictureRate,
    },
    /// An Up that fell behind, undone: back to `row` (when it was another) at `rate`.
    Back {
        row: Option<String>,
        rate: PictureRate,
    },
    /// Behind for [`BEHIND`], and what would move is held: the picture drops pictures there.
    Held,
    Stay,
}

/// A place a picture was before it moved: its row and its rate.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    row: String,
    rate: PictureRate,
}

/// A move the stage was given and has not yet said it made.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    Down(Place),
    Row,
    Up(Place),
    Back(Place),
}

/// The step below `rate`; `None` at key pictures only (and `off`).
fn below(rate: &PictureRate) -> Option<PictureRate> {
    match rate {
        PictureRate::Full => Some(PictureRate::Half),
        PictureRate::Half => Some(PictureRate::Keys),
        PictureRate::Keys | PictureRate::Off => None,
    }
}

/// Decides where a service's picture runs as its load goes (see the module).
#[derive(Debug)]
pub struct Follower {
    row: String,
    rate: PictureRate,
    held_rate: bool,
    held_row: bool,
    /// The places before each move down, the newest last.
    downs: Vec<Place>,
    pending: Option<Pending>,
    /// Not judged before this (a start or a move); set by the first observation.
    settle_until: Option<Instant>,
    last: Option<Instant>,
    /// Time behind, and on time with room, without a break.
    behind: Duration,
    calm: Duration,
    /// An Up made at this time is on trial, from this place.
    up_at: Option<Instant>,
    came_from: Option<Place>,
    /// No Up before this (one fell behind).
    no_up_before: Option<Instant>,
    /// No cheaper row was found: it stays at its lowest step.
    floor: bool,
    /// A step down could not be made on this row (its arguments): the next move is a row.
    steps_blocked: bool,
}

impl Follower {
    /// A picture on `row` at `rate`; `held_rate`, `held_row`: the service names them.
    pub fn new(row: &str, rate: PictureRate, held_rate: bool, held_row: bool) -> Self {
        Self {
            row: row.into(),
            rate,
            held_rate,
            held_row,
            downs: Vec::new(),
            pending: None,
            settle_until: None,
            last: None,
            behind: Duration::ZERO,
            calm: Duration::ZERO,
            up_at: None,
            came_from: None,
            no_up_before: None,
            floor: false,
            steps_blocked: false,
        }
    }

    /// The row the picture runs on.
    pub fn row(&self) -> &str {
        &self.row
    }

    /// The rate it runs at.
    pub fn rate(&self) -> &PictureRate {
        &self.rate
    }

    /// Whether it moved down for its load (and has not come all the way back).
    pub fn moved_down(&self) -> bool {
        !self.downs.is_empty()
    }

    /// Whether it is at its lowest place, no cheaper row having been found.
    pub fn at_floor(&self) -> bool {
        self.floor
    }

    /// The time since the last observation, at most a second: what this one covers.
    fn covers(&mut self, now: Instant) -> Duration {
        let covered = self
            .last
            .map_or(Duration::from_secs(1), |l| now.saturating_duration_since(l))
            .min(Duration::from_secs(1));
        self.last = Some(now);
        covered
    }

    /// Whether `now` is in the settling after a start or a move (the first observation
    /// starts it).
    fn settling(&mut self, now: Instant) -> bool {
        let until = *self.settle_until.get_or_insert(now + SETTLE);
        now < until
    }

    /// A second the stage cannot judge (damaged input): it counts neither way.
    pub fn unjudged(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// A second in which the picture's program was not fed: it counts neither way, and the
    /// time behind before it is forgotten. A feed is known to have stopped only a moment
    /// after its pictures did, so the seconds behind just before were the feed's, not the
    /// program's.
    pub fn starved(&mut self, now: Instant) {
        self.last = Some(now);
        self.behind = Duration::ZERO;
    }

    /// The last second: `ratio`, media seconds of pictures published per wall second over
    /// it; `load`, the picture program's CPU over it as a share of real time.
    pub fn observe(&mut self, now: Instant, ratio: f64, load: f64) -> Move {
        let covered = self.covers(now);
        if self.pending.is_some() || self.settling(now) {
            return Move::Stay;
        }
        if ratio < REAL_TIME {
            self.behind += covered;
            self.calm = Duration::ZERO;
        } else {
            self.behind = Duration::ZERO;
            if load < HALF_LOAD {
                self.calm += covered;
            } else {
                self.calm = Duration::ZERO;
            }
        }
        if self.behind >= BEHIND {
            self.behind = Duration::ZERO;
            return self.down(now);
        }
        if self.calm >= TRY_UP_AFTER {
            self.calm = Duration::ZERO;
            return self.up(now);
        }
        Move::Stay
    }

    /// Behind for [`BEHIND`]: undo an Up on trial, else the next step down, else a cheaper
    /// row.
    fn down(&mut self, now: Instant) -> Move {
        let on_trial = self
            .up_at
            .is_some_and(|at| now.saturating_duration_since(at) <= UP_TRIAL);
        let came_from = self.came_from.take();
        self.up_at = None;
        if on_trial && let Some(place) = came_from {
            self.pending = Some(Pending::Back(place.clone()));
            return Move::Back {
                row: (place.row != self.row).then_some(place.row),
                rate: place.rate,
            };
        }
        let here = Place {
            row: self.row.clone(),
            rate: self.rate.clone(),
        };
        if !self.held_rate
            && !self.steps_blocked
            && let Some(rate) = below(&self.rate)
        {
            self.pending = Some(Pending::Down(here));
            return Move::Step(rate);
        }
        self.row_or_held()
    }

    /// Nothing left to step: a cheaper row, unless the row is held or none was found.
    fn row_or_held(&mut self) -> Move {
        if self.held_row || self.floor {
            return Move::Held;
        }
        self.pending = Some(Pending::Row);
        Move::Row {
            cheaper_than: self.row.clone(),
        }
    }

    /// The [`Move::Step`] given could not be made (its arguments): no step is tried on this
    /// row again, and what comes instead is the move to give now (a cheaper row, or
    /// [`Move::Held`]).
    pub fn step_failed(&mut self) -> Move {
        if matches!(self.pending, Some(Pending::Down(_))) {
            self.pending = None;
        }
        self.steps_blocked = true;
        self.row_or_held()
    }

    /// On time with room for [`TRY_UP_AFTER`]: back to the place before the last move down.
    fn up(&mut self, now: Instant) -> Move {
        if self.no_up_before.is_some_and(|t| now < t) {
            return Move::Stay;
        }
        let Some(place) = self.downs.pop() else {
            return Move::Stay;
        };
        let row = (place.row != self.row).then(|| place.row.clone());
        let rate = place.rate.clone();
        self.pending = Some(Pending::Up(place));
        Move::Up { row, rate }
    }

    /// The stage made (`ok`) or could not make the move it was given (`up`: an upward
    /// one). A [`Move::Row`] made is told with [`Follower::now_on`] first.
    pub fn moved(&mut self, now: Instant, up: bool, ok: bool) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        debug_assert_eq!(up, matches!(pending, Pending::Up(_)));
        let here = Place {
            row: self.row.clone(),
            rate: self.rate.clone(),
        };
        match (pending, ok) {
            (Pending::Down(from), true) => {
                self.downs.push(from);
                self.rate = below(&self.rate).unwrap_or(PictureRate::Keys);
            }
            // A cheaper row starts at the full rate (unless the rate is held): its own steps
            // are tried before anything else.
            (Pending::Row, true) => {
                if !self.held_rate {
                    self.rate = PictureRate::Full;
                }
                self.steps_blocked = false;
            }
            (Pending::Row, false) => self.floor = true,
            (Pending::Up(to), true) => {
                // Kept while it is on trial, so that an Up that falls behind goes back there.
                self.came_from = Some(here);
                if to.row != self.row {
                    self.steps_blocked = false;
                }
                self.row = to.row;
                self.rate = to.rate;
                self.floor = false;
                self.up_at = Some(now);
            }
            (Pending::Up(to), false) => {
                self.downs.push(to);
                self.no_up_before = Some(now + RETRY_UP_AFTER);
            }
            (Pending::Back(to), true) => {
                self.downs.push(here);
                self.row = to.row;
                self.rate = to.rate;
                self.up_at = None;
                self.no_up_before = Some(now + RETRY_UP_AFTER);
            }
            (Pending::Back(_), false) => {
                self.up_at = None;
                self.no_up_before = Some(now + RETRY_UP_AFTER);
            }
            (Pending::Down(_), false) => {}
        }
        if ok {
            self.restarted(now);
        }
    }

    /// A [`Move::Row`] is being made to `row`: from the stage, before [`Follower::moved`].
    /// The place it leaves is the one an Up comes back to. Nothing for another move (an Up
    /// or a Back names its row itself).
    pub fn now_on(&mut self, row: &str) {
        if self.pending != Some(Pending::Row) {
            return;
        }
        self.downs.push(Place {
            row: self.row.clone(),
            rate: self.rate.clone(),
        });
        self.row = row.into();
        self.floor = false;
    }

    /// The picture was placed on `row` by other means (its program died and it moved, or the
    /// trials finished and placed it better): it starts there afresh, at the rate it runs
    /// at, with no way back up to where it was.
    pub fn placed(&mut self, now: Instant, row: &str) {
        self.row = row.into();
        self.downs.clear();
        self.pending = None;
        self.floor = false;
        self.steps_blocked = false;
        self.up_at = None;
        self.came_from = None;
        self.restarted(now);
    }

    /// The picture's program's first picture was published at `at`: it is judged from a
    /// `window` after it (the stage's ratio window full of its own pictures), or from the end
    /// of [`SETTLE`] if that comes first.
    pub fn first_picture(&mut self, at: Instant, window: Duration) {
        let until = at + window;
        // A settle still running at `at` is shortened to this; one already over (or none)
        // is set to it: a new run is never judged before a window of its own pictures.
        self.settle_until = Some(match self.settle_until {
            Some(u) if u > at => u.min(until),
            _ => until,
        });
    }

    /// Whether the picture is in its settle at `now` (not judged).
    pub fn settling_at(&self, now: Instant) -> bool {
        self.settle_until.is_some_and(|u| now < u)
    }

    /// The picture's program started again (a move, a restart): judged again a window after
    /// its first picture ([`Follower::first_picture`]), [`SETTLE`] at most.
    pub fn restarted(&mut self, now: Instant) {
        self.settle_until = Some(now + SETTLE);
        self.behind = Duration::ZERO;
        self.calm = Duration::ZERO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    /// A made-up clock: a follower's observations a second apart, starting after its settle.
    struct Clock {
        t0: Instant,
        at: Duration,
    }

    impl Clock {
        fn new() -> Self {
            Self {
                t0: Instant::now(),
                at: Duration::ZERO,
            }
        }
        fn now(&self) -> Instant {
            self.t0 + self.at
        }
        /// One observation a second later.
        fn see(&mut self, f: &mut Follower, ratio: f64, load: f64) -> Move {
            self.at += S;
            f.observe(self.now(), ratio, load)
        }
        /// `n` observations of `ratio` and `load`: the moves other than Stay, in order.
        fn run(&mut self, f: &mut Follower, n: usize, ratio: f64, load: f64) -> Vec<Move> {
            (0..n)
                .map(|_| self.see(f, ratio, load))
                .filter(|m| *m != Move::Stay)
                .collect()
        }
        /// The settle at the start, on time and loaded (neither behind nor calm).
        fn settled(&mut self, f: &mut Follower) {
            assert!(self.run(f, SETTLE.as_secs() as usize, 1.0, 0.9).is_empty());
        }
    }

    fn x264() -> Follower {
        Follower::new("x264", PictureRate::Full, false, false)
    }

    #[test]
    fn three_seconds_behind_steps_down() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        assert_eq!(c.see(&mut f, 0.7, 0.9), Move::Stay);
        assert_eq!(c.see(&mut f, 0.7, 0.9), Move::Stay);
        assert_eq!(c.see(&mut f, 0.7, 0.9), Move::Step(PictureRate::Half));
        // Nothing more until the stage says it made the move.
        assert_eq!(c.run(&mut f, 10, 0.1, 0.9), []);
        f.moved(c.now(), false, true);
        assert_eq!(f.rate(), &PictureRate::Half);
        assert!(f.moved_down());
    }

    #[test]
    fn the_settle_is_not_judged() {
        let (mut c, mut f) = (Clock::new(), x264());
        // Behind from the very start: the first SETTLE seconds count for nothing.
        let moves = c.run(&mut f, SETTLE.as_secs() as usize + 2, 0.0, 0.0);
        assert_eq!(moves, []);
        assert_eq!(c.see(&mut f, 0.0, 0.0), Move::Step(PictureRate::Half));
        f.moved(c.now(), false, true);
        // A move settles again.
        assert_eq!(c.run(&mut f, SETTLE.as_secs() as usize, 0.0, 0.0), []);
    }

    #[test]
    fn two_seconds_behind_does_not() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        for _ in 0..20 {
            assert_eq!(c.run(&mut f, 2, 0.5, 0.9), []);
            assert_eq!(c.see(&mut f, 1.0, 0.9), Move::Stay);
        }
        assert_eq!(f.rate(), &PictureRate::Full);
    }

    #[test]
    fn a_starved_second_forgets_the_time_behind_before_it() {
        // Two seconds behind as the feed stops, the stall, then a second behind as the
        // window still reaches back: no step. (Unjudged seconds keep the time behind.)
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 2, 0.6, 0.9), []);
        for _ in 0..20 {
            c.at += S;
            f.starved(c.now());
        }
        assert_eq!(c.see(&mut f, 0.96, 0.9), Move::Stay);
        assert_eq!(c.run(&mut f, 10, 1.0, 0.9), []);
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 2, 0.6, 0.9), []);
        for _ in 0..20 {
            c.at += S;
            f.unjudged(c.now());
        }
        assert_eq!(c.see(&mut f, 0.96, 0.9), Move::Step(PictureRate::Half));
    }

    #[test]
    fn a_damaged_second_counts_neither_way() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        // Ten seconds of damaged input, pictures missing: nothing steps down.
        for _ in 0..10 {
            c.at += S;
            f.unjudged(c.now());
        }
        assert_eq!(f.rate(), &PictureRate::Full);
        // Two behind, a damaged one, one behind: three seconds behind.
        assert_eq!(c.run(&mut f, 2, 0.5, 0.9), []);
        c.at += S;
        f.unjudged(c.now());
        assert_eq!(c.see(&mut f, 0.5, 0.9), Move::Step(PictureRate::Half));
    }

    #[test]
    fn keys_then_a_cheaper_row() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9), [Move::Step(PictureRate::Half)]);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9), [Move::Step(PictureRate::Keys)]);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        assert_eq!(
            c.run(&mut f, 3, 0.6, 0.9),
            [Move::Row {
                cheaper_than: "x264".into()
            }]
        );
        f.now_on("jpeg");
        f.moved(c.now(), false, true);
        // The cheaper row from its full rate; the way back up is to x264 at key pictures.
        assert_eq!((f.row(), f.rate()), ("jpeg", &PictureRate::Full));
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9), [Move::Step(PictureRate::Half)]);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        let ups: Vec<Move> = (0..2)
            .flat_map(|_| {
                let m = c.run(&mut f, 60, 1.0, 0.1);
                if let Some(Move::Up { row, .. }) = m.first() {
                    if let Some(row) = row {
                        f.now_on(row);
                    }
                    f.moved(c.now(), true, true);
                    c.settled(&mut f);
                    // Past its trial.
                    c.run(&mut f, 10, 1.0, 0.1);
                }
                m
            })
            .collect();
        assert_eq!(
            ups,
            [
                Move::Up {
                    row: None,
                    rate: PictureRate::Full
                },
                Move::Up {
                    row: Some("x264".into()),
                    rate: PictureRate::Keys
                }
            ]
        );
        assert_eq!((f.row(), f.rate()), ("x264", &PictureRate::Keys));
    }

    #[test]
    fn no_cheaper_row_stays() {
        let (mut c, mut f) = (
            Clock::new(),
            Follower::new("x264", PictureRate::Keys, false, false),
        );
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9).len(), 1);
        // The stage found no row measured cheaper: it stays, and asks no more.
        f.moved(c.now(), false, false);
        assert!(f.at_floor());
        // It asks no more, and says it cannot keep up there each time it falls behind.
        let moves = c.run(&mut f, 30, 0.6, 0.9);
        assert_eq!(moves.len(), 10);
        assert!(moves.iter().all(|m| *m == Move::Held), "{moves:?}");
        assert_eq!((f.row(), f.rate()), ("x264", &PictureRate::Keys));
    }

    #[test]
    fn a_minute_under_half_load_tries_up() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9), [Move::Step(PictureRate::Half)]);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        // On time but loaded: no Up, however long.
        assert_eq!(c.run(&mut f, 120, 1.0, 0.6), []);
        // A minute under half load: back to full.
        let moves = c.run(&mut f, 60, 1.0, 0.3);
        assert_eq!(
            moves,
            [Move::Up {
                row: None,
                rate: PictureRate::Full
            }]
        );
        f.moved(c.now(), true, true);
        assert_eq!(f.rate(), &PictureRate::Full);
        // And it holds there: on time past its trial, nothing more to try.
        assert_eq!(c.run(&mut f, 200, 1.0, 0.3), []);
    }

    #[test]
    fn an_up_goes_back_to_the_row_it_left() {
        let (mut c, mut f) = (
            Clock::new(),
            Follower::new("x264", PictureRate::Keys, false, false),
        );
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9).len(), 1);
        f.now_on("jpeg");
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        let moves = c.run(&mut f, 60, 1.0, 0.1);
        assert_eq!(
            moves,
            [Move::Up {
                row: Some("x264".into()),
                rate: PictureRate::Keys
            }]
        );
        f.now_on("x264");
        f.moved(c.now(), true, true);
        assert_eq!((f.row(), f.rate()), ("x264", &PictureRate::Keys));
    }

    #[test]
    fn a_failed_step_up_waits_ten_minutes() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        c.run(&mut f, 3, 0.6, 0.9);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 60, 1.0, 0.3).len(), 1);
        f.moved(c.now(), true, true);
        // Back at full it falls behind on its trial: undone, back to half.
        c.settled(&mut f);
        assert_eq!(
            c.run(&mut f, 3, 0.6, 0.6),
            [Move::Back {
                row: None,
                rate: PictureRate::Half
            }]
        );
        f.moved(c.now(), false, true);
        assert_eq!(f.rate(), &PictureRate::Half);
        let undone = c.at;
        // On time with room for nine minutes and more: no Up.
        let mut moves = Vec::new();
        while c.at < undone + RETRY_UP_AFTER - S {
            moves.extend(c.run(&mut f, 1, 1.0, 0.3));
        }
        assert_eq!(moves, []);
        // Ten minutes after: it tries again.
        let moves = c.run(&mut f, 61, 1.0, 0.3);
        assert_eq!(
            moves,
            [Move::Up {
                row: None,
                rate: PictureRate::Full
            }]
        );
    }

    #[test]
    fn an_up_the_stage_could_not_make_waits_ten_minutes() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        c.run(&mut f, 3, 0.6, 0.9);
        f.moved(c.now(), false, true);
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 60, 1.0, 0.3).len(), 1);
        f.moved(c.now(), true, false);
        assert_eq!(f.rate(), &PictureRate::Half);
        assert_eq!(c.run(&mut f, 500, 1.0, 0.3), []);
    }

    #[test]
    fn a_held_rate_never_steps() {
        let (mut c, mut f) = (
            Clock::new(),
            Follower::new("x264", PictureRate::Full, true, false),
        );
        c.settled(&mut f);
        // Straight to a cheaper row, at its rate.
        assert_eq!(
            c.run(&mut f, 3, 0.6, 0.9),
            [Move::Row {
                cheaper_than: "x264".into()
            }]
        );
        f.now_on("jpeg");
        f.moved(c.now(), false, true);
        assert_eq!((f.row(), f.rate()), ("jpeg", &PictureRate::Full));
        c.settled(&mut f);
        // Behind on jpeg too, with no cheaper row: it stays at full.
        assert_eq!(c.run(&mut f, 3, 0.6, 0.9).len(), 1);
        f.moved(c.now(), false, false);
        assert!(c.run(&mut f, 30, 0.6, 0.9).iter().all(|m| *m == Move::Held));
        assert_eq!(f.rate(), &PictureRate::Full);
    }

    #[test]
    fn a_held_row_never_changes_row() {
        let (mut c, mut f) = (
            Clock::new(),
            Follower::new("vaapi", PictureRate::Full, false, true),
        );
        c.settled(&mut f);
        for rate in [PictureRate::Half, PictureRate::Keys] {
            assert_eq!(c.run(&mut f, 3, 0.6, 0.9), [Move::Step(rate)]);
            f.moved(c.now(), false, true);
            c.settled(&mut f);
        }
        // At key pictures only, still behind: held, never another row.
        let moves = c.run(&mut f, 9, 0.6, 0.9);
        assert_eq!(moves, [Move::Held, Move::Held, Move::Held]);
        assert_eq!(f.row(), "vaapi");
    }

    #[test]
    fn both_held_always_stay_and_say_so() {
        let (mut c, mut f) = (
            Clock::new(),
            Follower::new("vaapi", PictureRate::Full, true, true),
        );
        c.settled(&mut f);
        let moves = c.run(&mut f, 30, 0.6, 0.9);
        assert!(moves.iter().all(|m| *m == Move::Held), "{moves:?}");
        assert_eq!(moves.len(), 10);
        assert_eq!(c.run(&mut f, 200, 1.0, 0.1), []);
        assert_eq!((f.row(), f.rate()), ("vaapi", &PictureRate::Full));
    }

    #[test]
    fn a_placement_by_other_means_forgets_the_way_up() {
        let (mut c, mut f) = (Clock::new(), x264());
        c.settled(&mut f);
        c.run(&mut f, 3, 0.6, 0.9);
        f.moved(c.now(), false, true);
        f.placed(c.now(), "jpeg");
        assert!(!f.moved_down());
        assert_eq!((f.row(), f.rate()), ("jpeg", &PictureRate::Half));
        c.settled(&mut f);
        assert_eq!(c.run(&mut f, 200, 1.0, 0.1), []);
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    /// A follower settled at half rate after one step down, its clock at `t` (seconds after
    /// its creation), and the clock's start.
    fn at_half() -> (Follower, Instant, u64) {
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        let mut t = 0;
        let see = |f: &mut Follower, t: &mut u64, r: f64, l: f64| {
            *t += 1;
            f.observe(t0 + S * *t as u32, r, l)
        };
        for _ in 0..5 {
            see(&mut f, &mut t, 1.0, 0.9);
        }
        let mut moved = Move::Stay;
        while moved == Move::Stay {
            moved = see(&mut f, &mut t, 0.5, 0.9);
        }
        assert_eq!(moved, Move::Step(PictureRate::Half));
        f.moved(t0 + S * t as u32, false, true);
        (f, t0, t)
    }

    /// Observations `from..to` seconds of `ratio(second)` and `load`: the moves made.
    fn feed(
        f: &mut Follower,
        t0: Instant,
        t: &mut u64,
        n: u64,
        ratio: impl Fn(u64) -> f64,
        load: f64,
    ) -> Vec<(u64, Move)> {
        let mut moves = Vec::new();
        for _ in 0..n {
            *t += 1;
            let m = f.observe(t0 + S * *t as u32, ratio(*t), load);
            if m != Move::Stay {
                moves.push((*t, m));
            }
        }
        moves
    }

    #[test]
    fn a_window_of_alternating_seconds_is_on_time_and_tries_up_after_a_minute() {
        // Half rate at 25 a second: 12 or 13 pictures a second, 0.96 and 1.04 by turns per
        // second; the stage's window gives the mean, a hair either side of 1.
        let (mut f, t0, mut t) = at_half();
        let windowed = |s: u64| if s.is_multiple_of(2) { 0.99 } else { 1.01 };
        let moves = feed(&mut f, t0, &mut t, SETTLE.as_secs() + 61, windowed, 0.3);
        assert_eq!(moves.len(), 1, "{moves:?}");
        assert_eq!(
            moves[0].1,
            Move::Up {
                row: None,
                rate: PictureRate::Full
            }
        );
        // Unwindowed seconds of 0.96 would have reset the minute each time: no Up.
        let (mut f, t0, mut t) = at_half();
        let raw = |s: u64| if s.is_multiple_of(2) { 0.96 } else { 1.04 };
        assert_eq!(feed(&mut f, t0, &mut t, 200, raw, 0.3), []);
    }

    #[test]
    fn a_key_every_second_or_two_is_on_time_over_the_window() {
        // At key pictures only, a key every 1.5 s: the window's ratio stays within a few
        // per cent of 1 (the stage anchors it on the publishes), never behind; an Up after a
        // minute.
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Keys, false, false);
        let mut t = 0;
        let windowed = |s: u64| [1.0, 0.98, 1.02][(s % 3) as usize];
        let moves = feed(&mut f, t0, &mut t, 300, windowed, 0.2);
        assert_eq!(moves, [], "no move down, and nothing above to go up to");
        assert_eq!(f.rate(), &PictureRate::Keys);
    }

    /// An Up made at `t`, then on time until `behind_at` seconds after it, then behind.
    fn up_then_behind(behind_at: u64) -> (Move, Follower, Instant, u64) {
        let (mut f, t0, mut t) = at_half();
        let ups = feed(&mut f, t0, &mut t, SETTLE.as_secs() + 61, |_| 1.0, 0.3);
        assert_eq!(ups.len(), 1);
        f.moved(t0 + S * t as u32, true, true);
        let up_at = t;
        // On time (and loaded, so no further Up) to just before the fall.
        feed(
            &mut f,
            t0,
            &mut t,
            behind_at - BEHIND.as_secs(),
            |_| 1.0,
            0.9,
        );
        let moves = feed(&mut f, t0, &mut t, BEHIND.as_secs(), |_| 0.5, 0.9);
        assert_eq!(t - up_at, behind_at);
        assert_eq!(moves.len(), 1, "{moves:?}");
        (moves[0].1.clone(), f, t0, t)
    }

    #[test]
    fn an_up_that_falls_behind_within_a_minute_is_undone_and_waits_ten_minutes() {
        for behind_at in [20, 59] {
            let (m, mut f, t0, mut t) = up_then_behind(behind_at);
            assert_eq!(
                m,
                Move::Back {
                    row: None,
                    rate: PictureRate::Half
                },
                "behind {behind_at} s after the Up"
            );
            f.moved(t0 + S * t as u32, false, true);
            // Ten minutes on time with room: no Up before they are over.
            let moves = feed(
                &mut f,
                t0,
                &mut t,
                RETRY_UP_AFTER.as_secs() - 5,
                |_| 1.0,
                0.3,
            );
            assert_eq!(moves, [], "behind {behind_at} s after the Up");
        }
        // Past the minute it is an ordinary step down, and no wait follows.
        let (m, mut f, t0, mut t) = up_then_behind(61);
        assert_eq!(m, Move::Step(PictureRate::Half));
        f.moved(t0 + S * t as u32, false, true);
        let moves = feed(&mut f, t0, &mut t, SETTLE.as_secs() + 61, |_| 1.0, 0.3);
        assert_eq!(moves.len(), 1, "{moves:?}");
    }

    #[test]
    fn a_step_that_cannot_be_made_goes_on_to_a_row() {
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        let mut t = 0;
        feed(&mut f, t0, &mut t, SETTLE.as_secs(), |_| 1.0, 0.9);
        let moves = feed(&mut f, t0, &mut t, 3, |_| 0.5, 0.9);
        assert_eq!(moves[0].1, Move::Step(PictureRate::Half));
        assert_eq!(
            f.step_failed(),
            Move::Row {
                cheaper_than: "x264".into()
            }
        );
        f.moved(t0 + S * t as u32, false, false);
        // No step is asked for again: behind, it says it is held at its floor.
        let moves = feed(&mut f, t0, &mut t, 9, |_| 0.5, 0.9);
        assert!(moves.iter().all(|(_, m)| *m == Move::Held), "{moves:?}");
        assert_eq!(f.rate(), &PictureRate::Full);
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    const WINDOW: Duration = Duration::from_secs(4);

    #[test]
    fn an_up_whose_program_is_slow_to_start_is_not_undone_for_its_start() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + S * s as u32;
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        // Settled at once by an early first picture; behind: half rate.
        f.first_picture(at(1), WINDOW);
        let mut t = 0;
        let mut see = |f: &mut Follower, r: f64, l: f64| {
            t += 1;
            (t, f.observe(at(t), r, l))
        };
        let mut moved = (0, Move::Stay);
        while moved.1 == Move::Stay {
            moved = see(&mut f, if moved.0 < 6 { 1.0 } else { 0.5 }, 0.9);
        }
        assert_eq!(moved.1, Move::Step(PictureRate::Half));
        f.moved(at(moved.0), false, true);
        f.first_picture(at(moved.0 + 1), WINDOW);
        // A minute on time with room: Up, and the new program's first picture 3.5 s later.
        let mut up = None;
        for _ in 0..80 {
            let (s, m) = see(&mut f, 1.0, 0.3);
            if let Move::Up { .. } = m {
                up = Some(s);
                break;
            }
        }
        let up = up.expect("an Up");
        f.moved(at(up), true, true);
        // Meanwhile the window reads the start's gap: under real time, not judged.
        for _ in 0..4 {
            assert_eq!(see(&mut f, 0.6, 0.9).1, Move::Stay);
        }
        f.first_picture(at(up) + Duration::from_millis(3500), WINDOW);
        for _ in 0..3 {
            assert_eq!(
                see(&mut f, 0.6, 0.9).1,
                Move::Stay,
                "judged on the start's gap"
            );
        }
        // Then on its own pictures, on time: no Back, and no wait (an Up is due again
        // after a minute, as nothing fell behind).
        let moves: Vec<Move> = (0..200).map(|_| see(&mut f, 1.0, 0.9).1).collect();
        assert!(moves.iter().all(|m| *m == Move::Stay), "{moves:?}");
        assert!(f.no_up_before.is_none());
        assert_eq!(f.rate(), &PictureRate::Full);
    }

    #[test]
    fn a_program_that_publishes_nothing_is_judged_after_the_bound() {
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        let mut first = None;
        for s in 1..=(SETTLE.as_secs() + 4) {
            if f.observe(t0 + S * s as u32, 0.0, 0.0) != Move::Stay {
                first = Some(s);
                break;
            }
        }
        assert_eq!(
            first,
            Some(SETTLE.as_secs() + 3),
            "judged from the bound on"
        );
    }
}

#[cfg(test)]
mod first_picture_tests {
    use super::*;

    const W: Duration = Duration::from_secs(4);

    #[test]
    fn a_first_picture_shortens_a_settle_that_still_runs() {
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        f.restarted(t0);
        assert!(f.settling_at(t0 + Duration::from_secs(14)));
        f.first_picture(t0 + Duration::from_secs(2), W);
        assert!(f.settling_at(t0 + Duration::from_millis(5_900)));
        assert!(!f.settling_at(t0 + Duration::from_secs(6)));
        // A later first picture never lengthens a settle still running.
        f.first_picture(t0 + Duration::from_secs(3), W);
        assert!(!f.settling_at(t0 + Duration::from_secs(6)));
    }

    #[test]
    fn a_first_picture_after_the_settle_is_over_settles_again() {
        let t0 = Instant::now();
        let mut f = Follower::new("x264", PictureRate::Full, false, false);
        f.restarted(t0);
        // Its settle over (no picture in SETTLE), the run's first picture comes at 20 s: it is
        // not judged until a window of its own pictures.
        let at = t0 + Duration::from_secs(20);
        assert!(!f.settling_at(at));
        f.first_picture(at, W);
        assert!(f.settling_at(at + Duration::from_secs(3)));
        assert!(!f.settling_at(at + W));
        // So too with no settle at all yet (a first observation not yet made).
        let mut g = Follower::new("x264", PictureRate::Full, false, false);
        g.first_picture(at, W);
        assert!(g.settling_at(at + Duration::from_secs(1)));
    }
}
