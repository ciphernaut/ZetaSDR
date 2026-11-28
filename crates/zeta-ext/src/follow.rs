//! A service's picture follows its load (spec 5.6): it steps down its row's steps (`full`,
//! `half`, key pictures only) when it keeps under real time, then to a row the trials
//! measured cheaper, and tries upward again once it has room. [`Follower`] decides; the
//! stage measures and moves.
//!
//! Each second the stage gives it what the picture did over the last one: `ratio`, the
//! media time of pictures published per wall second, and `load`, the picture program's CPU
//! over that second as a share of one core. A second the stage cannot judge (its input was
//! damaged, so pictures went missing however fast the host is) is given as
//! [`Follower::unjudged`]: it counts neither way.
//!
//! - Under real time ([`REAL_TIME`]) for [`BEHIND`]: the next step down; at key pictures
//!   only, a cheaper row ([`Move::Row`]); when the stage finds none
//!   ([`Follower::moved`] not `ok`), it stays where it is from then on.
//! - On time with the program under half a core ([`HALF_LOAD`]) for [`TRY_UP_AFTER`]: back
//!   to the place before the last move down ([`Move::Up`]). An Up that falls behind for
//!   [`BEHIND`] while on trial ([`UP_TRIAL`] after it settled) is undone ([`Move::Back`]),
//!   and no Up is tried again for [`RETRY_UP_AFTER`].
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
/// How long after a start or a move the picture is not judged: its new program reads its
/// input's first second before its first picture, which then waits its turn behind the sound.
pub const SETTLE: Duration = Duration::from_secs(5);
/// How long an Up stays on trial once it settled.
pub const UP_TRIAL: Duration = Duration::from_secs(6);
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
        let on_trial = self.up_at.is_some_and(|at| now <= at + SETTLE + UP_TRIAL);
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
            && let Some(rate) = below(&self.rate)
        {
            self.pending = Some(Pending::Down(here));
            return Move::Step(rate);
        }
        if self.held_row {
            return Move::Held;
        }
        if self.floor {
            return Move::Stay;
        }
        self.pending = Some(Pending::Row);
        Move::Row {
            cheaper_than: self.row.clone(),
        }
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
            }
            (Pending::Row, false) => self.floor = true,
            (Pending::Up(to), true) => {
                // Kept while it is on trial, so that an Up that falls behind goes back there.
                self.came_from = Some(here);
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
        self.up_at = None;
        self.came_from = None;
        self.restarted(now);
    }

    /// The picture's program started again (a move, a restart): judged again after [`SETTLE`].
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
        assert_eq!(c.run(&mut f, 30, 0.6, 0.9), []);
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
        assert_eq!(c.run(&mut f, 30, 0.6, 0.9), []);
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
