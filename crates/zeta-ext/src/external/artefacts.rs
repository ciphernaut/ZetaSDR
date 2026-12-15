//! The artefact sweep of one run: the files its program writes under its run's
//! `out/` directory, moved whole into the node's artefact store
//! ([`zeta_core::artefacts`]) and announced on the job's event stream.
//!
//! The sweep lists the output directory every half of [`ProgramArtefacts`]'s
//! `settle_ms`, handing to the store every file whose size and mtime have held
//! for `settle_ms` — or, with `when: "exit"`, every file the program leaves
//! behind once it has exited with status 0, so a program that reads back what
//! it wrote is never raced. Each stored file makes one event with the record's
//! `artefact` id and the program's `file` label: a file's own event is held
//! for one settle time, so a line naming the file claims it and the two make
//! one event, and not two. Several lines commonly name one file (a wrapper's
//! start, progress and final lines): only the latest of them claims it, and
//! the earlier ones are published as they stand, without an `artefact`
//! field, so one stored file makes one event carrying its id. A program that
//! names the file by its full path
//! under the output directory is read as the label it lies at, so a line that
//! prints `/…/out/picture.png` and a file the sweep lists as `picture.png` are
//! still one event. Every line goes out in print order: a line that names no
//! file, or any later line, waits behind the oldest line still held, and the
//! added latency is bounded by that hold ([`PENDING_GRACE`] past the settle).
//! A line naming a file that never appears does not wait for its run to end:
//! past the settle time and [`PENDING_GRACE`] it publishes itself as it stands,
//! with no error, whether or not a file or its part appears later — except in a
//! `when: "exit"` run, which holds its lines until its last sweep, for the file
//! a line names is taken by that sweep and no earlier one. A line whose file
//! was seen keeps waiting for it to settle, unless at its deadline the file is
//! no longer there (it vanished, so it publishes as it stands), and no held line
//! waits past [`HELD_LINE_CAP`] even while its file keeps changing. A label
//! named but never stored by the end of the run is noted once in the job's context
//! (`external.artefacts.missing` and `last_missing`), not on an event.
//!
//! A file being written is under its in-progress name, `<label>.part`, as
//! `handlers/README.md` says a program writes it, so a line naming the file
//! while only its part exists is published as it stands: no `artefact` field
//! and no error, for the wrapper's start and progress lines come seconds or
//! minutes before the rename. A line held when its part appears is published
//! the same way, in print order, and the line that comes after the rename
//! still claims the stored file. A label with neither the file nor its part at
//! the deadline is published as it stands too, with no error, and counted in
//! the run's missing note. A `<label>.part` is in progress by contract, so it
//! is not counted among the files skipped for a name no pattern reaches.
//!
//! A symbolic link is refused wherever the sweep meets one — as a linked entry
//! is, or as the output directory's own root, which a program can swap for a
//! link to files it never wrote. The sweep looks at the link itself
//! (`symlink_metadata`), never at what it names. The child runs as the node's
//! own user, so a program that could swap a link in between the sweep's check
//! and its read could as well write the file it names: that race is out of
//! scope.
//!
//! [`Sweep`] runs as a task of its own, ended by [`Sweep::end`] from
//! [`run_row`](super::run_row)'s tail, after the program has been reaped and
//! before its run directory is dropped, so a stop inside a file's settle
//! interval still stores the file. Lines naming files are handed to the sweep
//! by [`Publisher::publish`](super::Publisher::publish) instead of being
//! published there. The sweep also notes what it skipped, and what an "exit"
//! block's killed program left, in the job's `external.artefacts`. The last
//! pass moves and stores files off the runtime
//! ([`tokio::task::spawn_blocking`]) and is bounded by its caller's deadline:
//! the whole pass, its stop signal and its abandon included. Past it the sweep
//! stops between files, notes in its job's context that it did
//! (`external.artefacts.deadline`), and is abandoned, noted the same way
//! (`abandoned`), when it still does not end by the deadline.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeta_core::artefacts::{ArtefactStore, NewArtefact, Pattern};
use zeta_core::modes::{ModeRow, ProgramArtefacts, summary};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Hz, Provenance, SourceId, StreamId};

use super::{Notes, provenance};
use crate::proc::lock;

/// How many entries one walk reads at most (a file, a directory or a link each
/// one): past it the walk stops and the sweep notes it once, so a program that
/// fills a directory the patterns reach cannot hold the sweep on it.
const MAX_ENTRIES: usize = 10_000;

/// What a run tells its sweep: one line, or its end. Owned by the sweep.
enum To {
    /// A program line: its event is held while it cannot be published, and goes
    /// out in print order behind the lines before it. A line naming the file
    /// `label` under the output directory is joined to it when it is stored.
    Line {
        ev: Value,
        prov: Provenance,
        label: Option<String>,
    },
    /// The program has ended; `clean` says it exited with status 0.
    End { clean: bool },
}

/// How long a line naming a file waits past its settle time for a file that
/// never appeared before it publishes itself with `artefact: null`: the sweep's
/// next look catches one written just after its line, while a line naming a
/// file no program ever writes does not hold its run's tail for it. A
/// `when: "exit"` run's lines are held until its last sweep whatever this,
/// for nothing is taken while its program runs.
const PENDING_GRACE: Duration = Duration::from_millis(500);

/// The longest a held line waits, whatever its file is doing: the last pass's own
/// bound ([`last_pass_bound`], 30 s when no stop waits), so a line never outlives
/// the run that held it. Past it the line publishes as it stands even when the file
/// it names was seen and is still changing — a program that keeps rewriting one
/// file can hold neither its line nor the events behind it for longer.
const HELD_LINE_CAP: Duration = Duration::from_secs(30);

/// A run's artefact sweep, started by [`run_row`](super::run_row) when the row
/// declares `decoder.artefacts` and the context carries a store, and ended by
/// its tail once the program has been reaped.
#[derive(Clone)]
pub(super) struct Sweep {
    tx: mpsc::UnboundedSender<To>,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// Set by [`Sweep::end`] once its caller stops waiting: the last pass stops
    /// between files once it sees this, noting that it did.
    stop: Arc<AtomicBool>,
    /// The run's cancel token: a stop that arrives once a clean last pass has
    /// begun switches its budget to the cancel's (see [`Sweep::end`]).
    cancel: CancellationToken,
    /// The job's notes, where an abandoned sweep says so.
    notes: Arc<Notes>,
}

impl Sweep {
    /// Watch `cfg`'s output directory from a task of its own, for as long as
    /// the run runs.
    pub(super) fn start(cfg: Cfg, cancel: CancellationToken) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let notes = cfg.notes.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let mut st = St::new(cfg, stop.clone());
        let every = st.scan_every();
        let task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let clean = loop {
                tokio::select! {
                    _ = tick.tick() => st.tick(),
                    to = rx.recv() => match to {
                        Some(To::Line { ev, prov, label }) => st.line(ev, prov, label),
                        Some(To::End { clean }) => break Some(clean),
                        // The run was dropped before its tail ended the sweep:
                        // nothing waits for a last pass.
                        None => break None,
                    },
                }
            };
            // The last pass moves and stores files, so it runs off the runtime
            // (see [`St::finish`]): bounded by `stop`, which its caller sets
            // once it stops waiting (see [`Sweep::end`]).
            if let Some(clean) = clean {
                let _ = tokio::task::spawn_blocking(move || st.finish(clean)).await;
            }
        });
        Self {
            tx,
            task: Arc::new(Mutex::new(Some(task))),
            stop,
            cancel,
            notes,
        }
    }

    /// A program line arrived (naming the file `label`, or no file).
    pub(super) fn line(&self, ev: Value, prov: Provenance, label: Option<String>) {
        let _ = self.tx.send(To::Line { ev, prov, label });
    }

    /// End the sweep: the program is dead, so take every matching file ("exit"
    /// blocks take only on a clean end), publish what is held, and stop. A
    /// cancelled run's caller is waiting, while one that ended by itself has
    /// time to move what its program left. The whole last pass, its stop signal
    /// and its abandon included, is bounded: past the deadline the last pass is
    /// asked to stop between files, then abandoned once it still does not end —
    /// either way its job's context says so, for nothing else will. A stop that
    /// arrives once a clean pass has begun switches its budget to the cancel's:
    /// the stop now waiting on the run bounds the pass, so it ends inside the
    /// node's stop bound too.
    pub(super) async fn end(&self, clean: bool, mut cancelled: bool) {
        let _ = self.tx.send(To::End { clean });
        let Some(mut task) = self.task.lock().unwrap().take() else {
            return;
        };
        // One deadline for the whole last pass, the wait after `stop` included:
        // past it the last pass is abandoned, so a cancelled run still ends
        // inside the node's stop bound.
        let mut deadline = tokio::time::Instant::now() + last_pass_bound(cancelled);
        let ended = loop {
            tokio::select! {
                r = tokio::time::timeout_at(deadline, &mut task) => break r,
                // The stop that arrived cuts the clean pass's budget to the
                // cancel's, once: the deadline that stands is the earliest of
                // the two, so a stop that waits on the run ends inside the
                // node's stop bound.
                _ = self.cancel.cancelled(), if !cancelled => {
                    cancelled = true;
                    deadline = deadline.min(tokio::time::Instant::now() + last_pass_bound(true));
                }
            }
        };
        if ended.is_err() {
            // The last pass is over its deadline: ask it to stop between files.
            self.stop.store(true, Ordering::SeqCst);
            if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
                task.abort();
                let mut members = serde_json::Map::new();
                members.insert("abandoned".into(), json!(true));
                self.notes.merge("artefacts", members);
                eprintln!("zeta: an artefact sweep did not end in time; abandoned");
            }
        }
    }
}

/// The longest a caller waits for a run's last pass, its stop signal and its
/// abandon included: 2 s under a cancel, so it fits the node's 5 s stop bound
/// after the program's own 2 s; 30 s when no stop waits, for a satellite pass
/// leaves tens of megabytes.
fn last_pass_bound(cancelled: bool) -> Duration {
    Duration::from_secs(if cancelled { 2 } else { 30 })
}

/// What one sweep needs: the row's `decoder.artefacts` block, where to look and
/// where to store.
pub(super) struct Cfg {
    /// The run's `decoder.artefacts` block: what is taken, when, and how big a
    /// file may be.
    pub(super) art: ProgramArtefacts,
    /// The run's output directory, where the program writes its files.
    pub(super) out_dir: PathBuf,
    /// The store the files are moved into, which names them.
    pub(super) store: Arc<ArtefactStore>,
    /// The row the job ran, its id the record's mode.
    pub(super) row: ModeRow,
    /// The handler that ran, named in every event and record.
    pub(super) handler: String,
    /// The run's event stream, where the artefact events go.
    pub(super) out: StreamId,
    pub(super) bus: Arc<StreamBus>,
    pub(super) source: SourceId,
    /// The capture a replay job reads, marked on every event.
    pub(super) replay: Option<String>,
    /// The provenance of the last input frame, from which the job is read.
    pub(super) last_prov: Arc<Mutex<Option<Provenance>>>,
    /// The centre of the last input frame, the record's `centre_hz`.
    pub(super) centre: Arc<Mutex<Option<u64>>>,
    /// The job's `external` note, where the sweep's counts are noted.
    pub(super) notes: Arc<Notes>,
}

/// What the sweep last saw of one label, and what became of it.
struct FileState {
    /// The size and mtime last seen, and when they were first seen that way:
    /// the settle is measured from `since`.
    size: u64,
    mtime: SystemTime,
    since: Instant,
    /// The record's id, once the file was stored.
    stored: Option<String>,
    /// Why the file was skipped, once it was: a name no pattern reaches, a
    /// symbolic link, or a file over the block's `max_bytes`.
    skipped: Option<&'static str>,
    /// Why the store refused the file, once it did.
    refused: Option<String>,
}

impl Default for FileState {
    /// A label that was skipped before its file was ever read: no size or
    /// mtime, never settled and never taken.
    fn default() -> Self {
        Self {
            size: 0,
            mtime: SystemTime::UNIX_EPOCH,
            since: Instant::now(),
            stored: None,
            skipped: None,
            refused: None,
        }
    }
}

impl FileState {
    fn new(size: u64, mtime: SystemTime) -> Self {
        Self {
            size,
            mtime,
            since: Instant::now(),
            stored: None,
            skipped: None,
            refused: None,
        }
    }

    /// Note the file as it is now: `true` when its size or mtime has not moved
    /// since it was last seen.
    fn unchanged_since_seen(&mut self, size: u64, mtime: SystemTime) -> bool {
        if self.size == size && self.mtime == mtime {
            return true;
        }
        self.size = size;
        self.mtime = mtime;
        self.since = Instant::now();
        false
    }
}

/// One event waiting in print order: a stored file's own event, held for a line to
/// claim it, or a program line, held while its file is unresolved.
enum Pending {
    /// The stored file's own event, held for one settle time for a line to come.
    Own {
        frame: Frame,
        label: String,
        at: Instant,
    },
    /// A program line, its event, provenance and (when it names one) label, held
    /// until it can go out in print order.
    Line {
        ev: Value,
        prov: Provenance,
        label: Option<String>,
        at: Instant,
    },
}

/// One walk of the output directory: what it read and what it found.
#[derive(Default)]
struct Walk {
    /// How many entries were read so far.
    read: usize,
    /// The walk stopped over [`MAX_ENTRIES`] entries.
    over: bool,
    /// The labels the patterns name, and their paths.
    files: BTreeMap<String, PathBuf>,
    /// The labels skipped on the way, with why.
    skipped: Vec<(String, &'static str)>,
}

/// The sweep's whole state, owned by its task.
struct St {
    cfg: Cfg,
    patterns: Vec<Pattern>,
    when_exit: bool,
    settle: Duration,
    /// Set by [`Sweep::end`] once the sweep's caller stops waiting: the last
    /// pass stops between files once it sees this (see [`St::finish`]).
    stop: Arc<AtomicBool>,
    /// Every label seen, and what became of it.
    seen: BTreeMap<String, FileState>,
    /// How many files were skipped, per reason.
    skips: BTreeMap<&'static str, usize>,
    /// How many files a killed "exit" program left.
    left: usize,
    /// The walk stopped over [`MAX_ENTRIES`] entries, noted once.
    over: bool,
    /// The output directory's own root was a symbolic link, noted once.
    linked_root: bool,
    /// The last pass stopped over its deadline, noted once.
    deadline: bool,
    /// Every event waiting to go out, in print order: a line that cannot publish
    /// yet holds every event after it.
    queue: VecDeque<Pending>,
    /// The labels lines have named, in the order they first named them, for the
    /// run's missing count.
    named: Vec<String>,
    /// The last pass is over: the missing labels are counted in the context.
    finished: bool,
}

impl St {
    fn new(cfg: Cfg, stop: Arc<AtomicBool>) -> Self {
        let settle = Duration::from_millis(cfg.art.settle_ms);
        let when_exit = cfg.art.when == "exit";
        let patterns = cfg
            .art
            .patterns
            .iter()
            .filter_map(|p| Pattern::parse(p).ok())
            .collect();
        Self {
            cfg,
            patterns,
            when_exit,
            settle,
            stop,
            seen: BTreeMap::new(),
            skips: BTreeMap::new(),
            left: 0,
            over: false,
            linked_root: false,
            deadline: false,
            queue: VecDeque::new(),
            named: Vec::new(),
            finished: false,
        }
    }

    /// One look at the output directory, and at what is held. An "exit" block
    /// takes nothing while its program runs, so it only publishes what it can.
    fn tick(&mut self) {
        if !self.when_exit {
            self.scan(false);
        }
        self.publish_due();
    }

    /// How often the output directory is listed: half the settle (at least
    /// 10 ms), so a settling file is still caught in time.
    fn scan_every(&self) -> Duration {
        (self.settle / 2).max(Duration::from_millis(10))
    }

    /// A program line arrived, naming the file `label` under the output
    /// directory or no file at all. What is due to be published goes first —
    /// under load a tick can be late, and a hold that has expired is published
    /// before the line that follows it, not dropped for it — and the new line
    /// queues behind whatever is still held.
    fn line(&mut self, ev: Value, prov: Provenance, label: Option<String>) {
        self.publish_due();
        if let Some(label) = &label {
            if self.seen.get(label).is_some_and(|f| f.stored.is_some()) {
                self.drop_own(label);
            }
            if !self.named.iter().any(|l| l == label) {
                self.named.push(label.clone());
            }
        }
        self.queue.push_back(Pending::Line {
            ev,
            prov,
            label,
            at: Instant::now(),
        });
        self.publish_due();
    }

    /// Whether the file the line names is being written under its in-progress
    /// name, `<label>.part`, as the README's contract has a program write a
    /// picture before it is whole.
    fn part_exists(&self, label: &str) -> bool {
        std::fs::symlink_metadata(self.cfg.out_dir.join(format!("{label}.part")))
            .is_ok_and(|m| m.is_file())
    }

    /// Whether the file the line names is still there, under the output directory.
    fn file_present(&self, label: &str) -> bool {
        std::fs::symlink_metadata(self.cfg.out_dir.join(label)).is_ok_and(|m| m.is_file())
    }

    /// The program has ended (`clean` as its own exit status reads) and was
    /// reaped. Every matching file is taken, whatever its age — the program is
    /// dead, so its files are as whole as they will be — except on an "exit"
    /// run whose program did not exit with status 0, where nothing is taken
    /// and the files left are counted. This, the sweep's last pass, moves and
    /// stores files, so it runs off the runtime (see [`Sweep::start`]):
    /// bounded by its caller's deadline, past which it stops between files
    /// once [`St::stop`] is set, noting that it did. A line held for a file is
    /// resolved, and every own event still held published.
    fn finish(&mut self, clean: bool) {
        if self.when_exit && !clean {
            self.left = self.walk().0.len();
            self.note();
        } else if self.stop.load(Ordering::SeqCst) {
            self.deadline = true;
            self.note();
        } else {
            self.scan(true);
        }
        self.finish_lines();
        self.finished = true;
        self.note();
    }

    /// List the output directory: the labels the patterns name and their
    /// paths, and the labels skipped on the way (with why). The directory's
    /// own root is refused as a linked entry is — what it names was not
    /// written by this program — and counted under the same bucket.
    fn walk(&mut self) -> (BTreeMap<String, PathBuf>, Vec<(String, &'static str)>) {
        let mut walk = Walk::default();
        let linked_root =
            std::fs::symlink_metadata(&self.cfg.out_dir).is_ok_and(|m| m.file_type().is_symlink());
        if !linked_root {
            let out_dir = self.cfg.out_dir.clone();
            self.walk_dir(&out_dir, "", 0, &mut walk);
        }
        // Noted once: a later sweep over a directory no smaller still stops,
        // so it is the first that says so.
        if walk.over && !self.over {
            self.over = true;
            self.note();
        }
        if linked_root && !self.linked_root {
            self.linked_root = true;
            *self.skips.entry("symlink").or_insert(0) += 1;
            self.note();
        }
        (walk.files, walk.skipped)
    }

    /// Walk `dir`, whose entries carry the label `prefix` and sit `depth`
    /// directories under the output directory. A directory is entered only
    /// when a pattern's part at its depth matches its name, so the sweep goes
    /// no deeper than the patterns reach; a symbolic link is never followed,
    /// for what it names is not a file the program wrote. At most
    /// [`MAX_ENTRIES`] entries are read: past them the walk stops
    /// ([`Walk::over`]).
    fn walk_dir(&self, dir: &Path, prefix: &str, depth: usize, walk: &mut Walk) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            walk.read += 1;
            if walk.read >= MAX_ENTRIES {
                walk.over = true;
                return;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let label = format!("{prefix}{name}");
            let path = entry.path();
            if kind.is_dir() {
                if self
                    .patterns
                    .iter()
                    .filter_map(|p| p.dir_part(depth))
                    .any(|part| Pattern::parse(part).is_ok_and(|q| q.matches(&name)))
                {
                    self.walk_dir(&path, &format!("{label}/"), depth + 1, walk);
                }
                continue;
            }
            if self.patterns.iter().any(|p| p.matches(&label)) && !kind.is_symlink() {
                walk.files.insert(label, path);
            } else if kind.is_symlink() {
                walk.skipped.push((label, "symlink"));
            } else if !label.ends_with(".part") {
                // A `<name>.part` is a file in progress, not one skipped for its
                // name: the program is still writing it.
                walk.skipped.push((label, "name"));
            }
        }
    }

    /// One sweep of the output directory: every label newly skipped is noted
    /// once, and every file settled for `settle_ms` is stored (`last`: every
    /// file whatever its age, the program having ended). A symbolic link is
    /// skipped without being read; a file over the block's `max_bytes` is
    /// skipped the same way. The sweep stops between files once its caller
    /// stops waiting (`St::stop`), noting that it did.
    fn scan(&mut self, last: bool) {
        let state =
            |f: &FileState| f.stored.is_some() || f.skipped.is_some() || f.refused.is_some();
        let (files, skipped) = self.walk();
        for (label, why) in skipped {
            if self.seen.get(&label).is_some_and(&state) {
                continue;
            }
            let f = self.seen.entry(label.clone()).or_default();
            f.skipped = Some(why);
            *self.skips.entry(why).or_insert(0) += 1;
            self.note();
        }
        for (label, path) in files {
            if self.stop.load(Ordering::SeqCst) {
                self.deadline = true;
                self.note();
                return;
            }
            if self.seen.get(&label).is_some_and(&state) {
                continue;
            }
            let Ok(md) = std::fs::metadata(&path) else {
                continue;
            };
            let (size, mtime) = (md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            if size > self.cfg.art.max_bytes {
                let f = self.seen.entry(label.clone()).or_default();
                f.skipped = Some("bytes");
                *self.skips.entry("bytes").or_insert(0) += 1;
                self.note();
                continue;
            }
            let f = self
                .seen
                .entry(label.clone())
                .or_insert_with(|| FileState::new(size, mtime));
            f.unchanged_since_seen(size, mtime);
            if last || Instant::now().duration_since(f.since) >= self.settle {
                self.take(&label, &path);
            }
        }
    }

    /// Hand the file at `path`, labelled `label`, to the store: moved in whole
    /// and named by an id (`ArtefactStore::add`). A line held for it is
    /// published with the id; with none, the file's own event is held for one
    /// settle time for a line to come. The record and the file's own event
    /// carry the provenance of the last input frame, from which the job is
    /// read.
    fn take(&mut self, label: &str, path: &Path) {
        let had_line = self
            .queue
            .iter()
            .any(|p| matches!(p, Pending::Line { label: Some(l), .. } if l == label));
        let prov = provenance(&self.cfg.last_prov, &self.cfg.source);
        let new = NewArtefact {
            job: prov.job.clone().unwrap_or_default(),
            mode: Some(self.cfg.row.id.0.clone()),
            handler: Some(self.cfg.handler.clone()),
            center_hz: Hz(lock(&self.cfg.centre).unwrap_or(0)),
            file: label.to_string(),
            access: self.cfg.row.access,
        };
        match self.cfg.store.add(new, path) {
            Ok(rec) => {
                let id = rec.id;
                let f = self.seen.get_mut(label).expect("seen before take");
                f.stored = Some(id.clone());
                // A line held for the file claims it when it reaches the front
                // of the queue; with none, the file's own event waits one
                // settle time for a line to come.
                if !had_line {
                    self.queue.push_back(Pending::Own {
                        frame: self.own_event(&prov, label, &id),
                        label: label.to_string(),
                        at: Instant::now(),
                    });
                }
            }
            Err(e) => {
                let why = e.to_string();
                if let Some(f) = self.seen.get_mut(label) {
                    f.refused = Some(why);
                }
            }
        }
    }

    /// The event of the stored file itself: the id and its label are its
    /// fields.
    fn own_event(&self, prov: &Provenance, label: &str, id: &str) -> Frame {
        let mut ev = summary::envelope(
            &self.cfg.row,
            &self.cfg.handler,
            prov.span.start_ns.0,
            json!({ "artefact": id, "file": label }),
        );
        summary::mark_replay(&mut ev, self.cfg.replay.as_deref());
        Frame::new(self.cfg.out.clone(), prov.clone(), Payload::Event(ev))
    }

    /// Publish every event left when the run ends, in print order: a line with
    /// the id of the file it names, with the reason it was skipped or refused,
    /// or as it stands when its file never appeared; an own event as it is.
    /// Several lines commonly name one file, and only the latest of them
    /// claims it: the others are published as they stand, so one stored file
    /// makes one event carrying its id rather than one per line.
    fn finish_lines(&mut self) {
        while let Some(p) = self.queue.pop_front() {
            match p {
                Pending::Own { frame, .. } => self.cfg.bus.publish(frame),
                Pending::Line {
                    ev,
                    prov,
                    label: None,
                    ..
                } => self.publish_as_it_stands(ev, prov),
                Pending::Line {
                    ev,
                    prov,
                    label: Some(label),
                    ..
                } => {
                    let later = self
                        .queue
                        .iter()
                        .any(|p| matches!(p, Pending::Line { label: Some(l), .. } if *l == label));
                    let (id, why) = self.line_state(&label);
                    match (id, why) {
                        (Some(_), _) if later => self.publish_as_it_stands(ev, prov),
                        (Some(id), _) => self.publish(ev, prov, Some(id), None),
                        (None, Some(why)) => self.publish(ev, prov, None, Some(why)),
                        (None, None) => self.publish_as_it_stands(ev, prov),
                    }
                }
            }
        }
    }

    /// What the store knows of the file a line names: its id once stored, and
    /// the reason it was skipped or refused.
    fn line_state(&self, label: &str) -> (Option<String>, Option<String>) {
        match self.seen.get(label) {
            Some(f) => (
                f.stored.clone(),
                f.refused
                    .clone()
                    .or_else(|| f.skipped.map(|k| skipped_reason(k, label))),
            ),
            None => (None, None),
        }
    }

    /// Publish what is due, from the front of the queue only: the own events
    /// that no line claimed within one settle time, the lines whose file is in
    /// progress under `<label>.part` (published as they stand, without an
    /// `artefact` field), and past the settle and [`PENDING_GRACE`] the lines
    /// whose label was never seen, or was seen and is no longer there (published
    /// as they stand, with no error, whether or not a file or its part appears
    /// later). A line whose file was seen and is still there keeps waiting for it
    /// to settle, but no held line waits past [`HELD_LINE_CAP`]. A line that
    /// cannot go yet holds every later line and every own event behind it, so
    /// events arrive in print order; its wait is bounded by that hold. A
    /// `when: "exit"` run's lines are
    /// held until its last sweep, for `seen` stays empty while its program runs
    /// (nothing is scanned, so no line would find its file there) and the plan
    /// holds a line of the program's that names a file until that sweep.
    fn publish_due(&mut self) {
        let now = Instant::now();
        while let Some(front) = self.queue.front() {
            match front {
                Pending::Own { at, .. } => {
                    if now.duration_since(*at) < self.settle {
                        break;
                    }
                    let Some(Pending::Own { frame, .. }) = self.queue.pop_front() else {
                        unreachable!("front is an own event")
                    };
                    self.cfg.bus.publish(frame);
                }
                Pending::Line { label: None, .. } => {
                    let Some(Pending::Line { ev, prov, .. }) = self.queue.pop_front() else {
                        unreachable!("front is a line")
                    };
                    self.publish_as_it_stands(ev, prov);
                }
                Pending::Line {
                    label: Some(label),
                    at,
                    ..
                } => {
                    let (label, at) = (label.clone(), *at);
                    let (id, why) = self.line_state(&label);
                    if id.is_none() && why.is_none() && self.when_exit {
                        break;
                    }
                    let later =
                        self.queue.iter().skip(1).any(
                            |p| matches!(p, Pending::Line { label: Some(l), .. } if *l == label),
                        );
                    let Some(Pending::Line { ev, prov, .. }) = self.queue.pop_front() else {
                        unreachable!("front is a line")
                    };
                    if let Some(id) = id {
                        if later {
                            self.publish_as_it_stands(ev, prov);
                        } else {
                            self.publish(ev, prov, Some(id), None);
                        }
                        continue;
                    }
                    if let Some(why) = why {
                        self.publish(ev, prov, None, Some(why));
                        continue;
                    }
                    if !self.when_exit && self.part_exists(&label) {
                        self.publish_as_it_stands(ev, prov);
                        continue;
                    }
                    if !self.when_exit
                        && now.duration_since(at) >= self.settle + PENDING_GRACE
                        && (!self.seen.contains_key(&label) || !self.file_present(&label))
                    {
                        self.publish_as_it_stands(ev, prov);
                        continue;
                    }
                    // A held line has a hard deadline whatever its file is doing,
                    // so one that keeps changing cannot hold its run's events.
                    if !self.when_exit && now.duration_since(at) >= HELD_LINE_CAP {
                        self.publish_as_it_stands(ev, prov);
                        continue;
                    }
                    // Still held: put it back at the front, so no later event
                    // passes it.
                    self.queue.push_front(Pending::Line {
                        ev,
                        prov,
                        label: Some(label),
                        at,
                    });
                    break;
                }
            }
        }
    }

    /// Drop the own event held for `label`, its line having come to claim it.
    fn drop_own(&mut self, label: &str) {
        self.queue
            .retain(|p| !matches!(p, Pending::Own { label: l, .. } if l == label));
    }

    /// Publish the line's event `ev` as it stands, with no `artefact` field:
    /// another, later line naming the same file is the one that claims it.
    fn publish_as_it_stands(&self, ev: Value, prov: Provenance) {
        self.cfg
            .bus
            .publish(Frame::new(self.cfg.out.clone(), prov, Payload::Event(ev)));
    }

    /// Publish the line's event `ev` with the artefact `id`, or `artefact:
    /// null` and `artefact_error` saying why.
    fn publish(
        &mut self,
        mut ev: Value,
        prov: Provenance,
        id: Option<String>,
        why: Option<String>,
    ) {
        if let Some(m) = ev.as_object_mut() {
            m.insert(
                "artefact".into(),
                id.map(Value::String).unwrap_or(Value::Null),
            );
            if let Some(why) = why {
                m.insert("artefact_error".into(), json!(why));
            }
        }
        self.cfg
            .bus
            .publish(Frame::new(self.cfg.out.clone(), prov, Payload::Event(ev)));
    }

    /// Note the sweep's counts in the job's `external.artefacts`: how many
    /// files were skipped per reason, how many a killed "exit" program left,
    /// whether the walk stopped over [`MAX_ENTRIES`] entries, whether the last
    /// pass stopped past its caller's deadline, and — once the run has ended —
    /// how many labels a line named but the store never took, and the last of
    /// them.
    fn note(&mut self) {
        let mut m = serde_json::Map::new();
        if !self.skips.is_empty() {
            let skipped: serde_json::Map<String, Value> = self
                .skips
                .iter()
                .map(|(kind, n)| (kind.to_string(), json!(n)))
                .collect();
            m.insert("skipped".into(), Value::Object(skipped));
        }
        if self.left > 0 {
            m.insert("left".into(), json!(self.left));
        }
        if self.over {
            m.insert("stopped".into(), json!(true));
        }
        if self.deadline {
            m.insert("deadline".into(), json!(true));
        }
        if self.finished {
            let missing: Vec<&String> = self
                .named
                .iter()
                .filter(|label| match self.seen.get(*label) {
                    Some(f) => f.stored.is_none() && f.refused.is_none() && f.skipped.is_none(),
                    None => true,
                })
                .collect();
            if !missing.is_empty() {
                m.insert("missing".into(), json!(missing.len()));
                let last = missing.last().map_or("", |l| l.as_str());
                m.insert("last_missing".into(), json!(last));
            }
        }
        if !m.is_empty() {
            self.cfg.notes.set("artefacts", Value::Object(m));
        }
    }
}

/// Why a file was skipped, as an `artefact_error` reads it.
fn skipped_reason(why: &'static str, label: &str) -> String {
    match why {
        "symlink" => format!("the file {label} is a symbolic link"),
        "bytes" => format!("the file {label} is over the artefact block's max bytes"),
        _ => format!("no artefact pattern of the block names the file {label}"),
    }
}

/// Whether `f` names a file under a run's output directory for
/// [`Publisher::publish`](super::Publisher::publish), as the label the sweep
/// looks for: a plain relative path, `.`, `..` and empty parts refused. An
/// absolute path is read as the label it lies at under `out_dir`, since a
/// program commonly prints the full path of the file it wrote: both are
/// normalised lexically (`.` dropped, any `..` refused) and compared by
/// component, never by string prefix, so `/out2/x` is not under `/out`. The
/// remainder is the label, and every rule of a relative label applies to it.
/// Any other absolute path names nothing under the run and gives `None`.
pub(super) fn file_label(f: &str, out_dir: &Path) -> Option<String> {
    let plain = |p: &str| !p.is_empty() && p != "." && p != "..";
    if f.starts_with('/') {
        let full = lexical(Path::new(f))?;
        let root = lexical(out_dir)?;
        let rest = full.strip_prefix(root.as_slice())?;
        let label = rest
            .iter()
            .map(|p| p.to_str())
            .collect::<Option<Vec<_>>>()?
            .join("/");
        return (plain(&label) && label.split('/').all(plain)).then_some(label);
    }
    (plain(f) && f.split('/').all(plain)).then(|| f.to_string())
}

/// The normal components of an absolute `path`, `.` dropped and any `..`
/// refused: `None` when it is not absolute, or holds a component that cannot
/// be normalised. Two paths are under one another only when their components
/// match, so `/out2` is not under `/out`.
fn lexical(path: &Path) -> Option<Vec<OsString>> {
    if !path.is_absolute() {
        return None;
    }
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            std::path::Component::RootDir => parts.clear(),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir | std::path::Component::Prefix(_) => return None,
            std::path::Component::Normal(n) => parts.push(n.to_os_string()),
        }
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole last pass, its stop signal and its abandon included, fits the
    /// plan's budgets: 2 s under a cancel, inside the node's 5 s stop bound after
    /// the program's own 2 s, and 30 s when no stop waits.
    #[test]
    fn the_last_pass_is_bounded_as_the_plan_says() {
        assert_eq!(last_pass_bound(true), Duration::from_secs(2));
        assert_eq!(last_pass_bound(false), Duration::from_secs(30));
    }

    /// A stop that arrives once a clean last pass has begun switches its budget to
    /// the cancel's: the pass that outlasts it is abandoned inside the node's stop
    /// bound, not the clean pass's 30 s (plan 56, task 25b's review). A sweep whose
    /// last pass never ends stands in for a slow one: only its deadline can end it.
    #[tokio::test]
    async fn a_stop_during_a_clean_last_pass_cuts_its_budget_to_the_cancels() {
        use zeta_core::stage::StageContext;
        use zeta_core::types::SourceId;

        let (tx, _rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(std::future::pending::<()>());
        let notes = Arc::new(Notes {
            ctx: StageContext::new(SourceId("s".into())),
            external: Mutex::new(serde_json::Map::new()),
        });
        let cancel = CancellationToken::new();
        let sweep = Sweep {
            tx,
            task: Arc::new(Mutex::new(Some(task))),
            stop: Arc::new(AtomicBool::new(false)),
            cancel: cancel.clone(),
            notes,
        };
        // The stop arrives once the pass has begun: 10 ms in.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            cancel.cancel();
        });
        let started = Instant::now();
        sweep.end(true, false).await;
        let took = started.elapsed();
        // The stop cut the clean pass's budget to the cancel's, and honoured it:
        // the pass was given its 2 s, never the clean 30 s.
        assert!(
            (last_pass_bound(true)..Duration::from_secs(10)).contains(&took),
            "the stop did not cut the clean pass's budget: {took:?}"
        );
        // The pass was abandoned, and its job's context says so: nothing else will.
        let noted = lock(&sweep.notes.external).get("artefacts").cloned();
        assert_eq!(noted, Some(json!({ "abandoned": true })), "the notes");
    }
}
