//! What stands in a picture's way where it runs, in the words its `picture` note carries
//! after its row and rate. The words, their kind and when they were written are one value,
//! set and cleared only together ([`Trouble::set`], [`Trouble::clear`]): nothing else can
//! leave a kind without its words, or words whose kind was forgotten.
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;

/// What kind of trouble the words speak of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// It cannot keep real time where it is held (`floor`: unheld, with no cheaper row).
    /// `recovered`: it keeps real time now, and fell behind within the last minute.
    Behind { floor: bool, recovered: bool },
    /// Its program shows nothing, its input damaged: it waits for a key picture.
    Key,
    /// Its program is offered nothing at all.
    NoInput,
    /// Its program is offered none of the picture's packets, while other transport comes.
    NoPicture,
    /// The picture's packets come scrambled.
    Scrambled,
}

#[derive(Default)]
pub(super) struct Trouble {
    said: Option<(Kind, String, Instant)>,
    /// The share of real time the words name, when they name one.
    figure: Option<f64>,
    /// Each time it could not keep up, lately, and the ratio it kept then.
    behind: VecDeque<(Instant, f64)>,
}

impl Trouble {
    pub(super) fn kind(&self) -> Option<Kind> {
        self.said.as_ref().map(|s| s.0)
    }

    pub(super) fn words(&self) -> Option<&str> {
        self.said.as_ref().map(|s| s.1.as_str())
    }

    /// When the words were written.
    pub(super) fn written(&self) -> Option<Instant> {
        self.said.as_ref().map(|s| s.2)
    }

    /// The share of real time the words name, when they name one.
    pub(super) fn figure(&self) -> Option<f64> {
        self.figure
    }

    /// The words are `words`, of `kind`, from `at`.
    pub(super) fn set(&mut self, at: Instant, kind: Kind, words: String) {
        self.said = Some((kind, words, at));
        self.figure = None;
    }

    /// As [`Trouble::set`], the words naming `figure` of real time.
    pub(super) fn set_kept(&mut self, at: Instant, kind: Kind, words: String, figure: f64) {
        self.said = Some((kind, words, at));
        self.figure = Some(figure);
    }

    /// No trouble: the words go, and with them the times it fell behind (a picture moved,
    /// restarted or back on time starts with neither).
    pub(super) fn clear(&mut self) {
        self.said = None;
        self.figure = None;
        self.behind.clear();
    }

    /// It could not keep up at `at`, keeping `ratio` of real time.
    pub(super) fn fell_behind(&mut self, at: Instant, ratio: f64) {
        self.behind.push_back((at, ratio));
    }

    /// The least it kept of the times it fell behind within `within` of `now` (the older
    /// ones are let go); `None` when it did not.
    pub(super) fn worst(&mut self, now: Instant, within: Duration) -> Option<f64> {
        while self
            .behind
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= within)
        {
            self.behind.pop_front();
        }
        self.behind.iter().map(|b| b.1).reduce(f64::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_is_of_the_last_minute_only_and_a_clear_forgets_all() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let minute = Duration::from_secs(60);
        let mut t = Trouble::default();
        assert_eq!(t.worst(at(0), minute), None);
        t.fell_behind(at(0), 0.4);
        t.fell_behind(at(30), 0.7);
        assert_eq!(t.worst(at(59), minute), Some(0.4));
        assert_eq!(t.worst(at(60), minute), Some(0.7));
        assert_eq!(t.worst(at(90), minute), None);
        t.fell_behind(at(91), 0.5);
        t.set(at(91), Kind::Key, "waiting".into());
        assert_eq!((t.kind(), t.words()), (Some(Kind::Key), Some("waiting")));
        assert_eq!(t.written(), Some(at(91)));
        t.set_kept(at(91), Kind::Key, "kept".into(), 0.5);
        assert_eq!(t.figure(), Some(0.5));
        t.set(at(91), Kind::Key, "waiting".into());
        assert_eq!(t.figure(), None);
        t.set_kept(at(91), Kind::Key, "kept".into(), 0.5);
        t.clear();
        assert_eq!(t.figure(), None);
        assert_eq!((t.kind(), t.words(), t.written()), (None, None, None));
        assert_eq!(t.worst(at(92), minute), None);
    }
}
