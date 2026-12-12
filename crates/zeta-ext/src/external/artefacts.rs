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
//! one event, and not two.
//!
//! [`Sweep`] runs as a task of its own, ended by [`Sweep::end`] from
//! [`run_row`](super::run_row)'s tail, after the program has been reaped and
//! before its run directory is dropped, so a stop inside a file's settle
//! interval still stores the file. Lines naming files are handed to the sweep
//! by [`Publisher::publish`](super::Publisher::publish) instead of being
//! published there. The sweep also notes what it skipped, and what an "exit"
//! block's killed program left, in the job's `external.artefacts`.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use tokio::sync::mpsc;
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
    /// A program line naming the file `label` under the output directory: its
    /// event is held until the file is stored, then published with the id.
    Line {
        ev: Value,
        prov: Provenance,
        label: String,
    },
    /// The program has ended; `clean` says it exited with status 0.
    End { clean: bool },
}

/// A run's artefact sweep, started by [`run_row`](super::run_row) when the row
/// declares `decoder.artefacts` and the context carries a store, and ended by
/// its tail once the program has been reaped.
#[derive(Clone)]
pub(super) struct Sweep {
    tx: mpsc::UnboundedSender<To>,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Sweep {
    /// Watch `cfg`'s output directory from a task of its own, for as long as
    /// the run runs.
    pub(super) fn start(cfg: Cfg) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut st = St::new(cfg);
        let every = st.scan_every();
        let task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => st.tick(),
                    to = rx.recv() => match to {
                        Some(To::Line { ev, prov, label }) => st.line(ev, prov, &label),
                        Some(To::End { clean }) => {
                            st.end(clean);
                            break;
                        }
                        // The run was dropped before its tail ended the sweep:
                        // nothing waits for a last pass.
                        None => break,
                    },
                }
            }
        });
        Self {
            tx,
            task: Arc::new(Mutex::new(Some(task))),
        }
    }

    /// A program line arrived, naming the file `label` under the output
    /// directory.
    pub(super) fn line(&self, ev: Value, prov: Provenance, label: String) {
        let _ = self.tx.send(To::Line { ev, prov, label });
    }

    /// End the sweep: the program is dead, so take every matching file ("exit"
    /// blocks take only on a clean end), publish what is held, and stop. A
    /// cancelled run's caller is waiting, while one that ended by itself has
    /// time to move what its program left.
    pub(super) async fn end(&self, clean: bool, cancelled: bool) {
        let _ = self.tx.send(To::End { clean });
        let Some(mut task) = self.task.lock().unwrap().take() else {
            return;
        };
        let bound = Duration::from_secs(if cancelled { 2 } else { 30 });
        if tokio::time::timeout(bound, &mut task).await.is_err() {
            task.abort();
            eprintln!("zeta: an artefact sweep did not end in time; abandoned");
        }
    }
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

/// A stored file's own event, held for its line.
struct Held {
    frame: Frame,
    label: String,
    at: Instant,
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
    /// Every label seen, and what became of it.
    seen: BTreeMap<String, FileState>,
    /// How many files were skipped, per reason.
    skips: BTreeMap<&'static str, usize>,
    /// How many files a killed "exit" program left.
    left: usize,
    /// The walk stopped over [`MAX_ENTRIES`] entries, noted once.
    over: bool,
    /// The lines naming files, held until their file is resolved: each with
    /// its event and the provenance it was built with.
    lines: Vec<(Value, Provenance, String)>,
    /// The stored files' own events, held for one settle time.
    held: VecDeque<Held>,
}

impl St {
    fn new(cfg: Cfg) -> Self {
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
            seen: BTreeMap::new(),
            skips: BTreeMap::new(),
            left: 0,
            over: false,
            lines: Vec::new(),
            held: VecDeque::new(),
        }
    }

    /// One look at the output directory, and at what is held. An "exit" block
    /// takes nothing while its program runs, so it only publishes what is held.
    fn tick(&mut self) {
        self.publish_expired();
        if !self.when_exit {
            self.scan(false);
        }
    }

    /// How often the output directory is listed: half the settle (at least
    /// 10 ms), so a settling file is still caught in time.
    fn scan_every(&self) -> Duration {
        (self.settle / 2).max(Duration::from_millis(10))
    }

    /// A program line arrived, naming the file `label` under the output
    /// directory. What is due to be published goes first — under load a tick
    /// can be late, and a hold that has expired is published before the line
    /// that follows it, not dropped for it.
    fn line(&mut self, ev: Value, prov: Provenance, label: &str) {
        self.publish_expired();
        if let Some(f) = self.seen.get(label) {
            if let Some(id) = f.stored.clone() {
                self.drop_held(label);
                self.publish(ev, prov, Some(id), None);
                return;
            }
            if let Some(why) = f.refused.clone() {
                self.publish(ev, prov, None, Some(why));
                return;
            }
            if let Some(why) = f.skipped {
                self.publish(ev, prov, None, Some(skipped_reason(why, label)));
                return;
            }
        }
        self.lines.push((ev, prov, label.to_string()));
    }

    /// The program has ended; `clean` says it exited with status 0. Every
    /// matching file is taken, whatever its age — the program is dead, so its
    /// files are as whole as they will be — except on an "exit" run that did
    /// not end cleanly, where nothing is taken and the files left are counted.
    fn end(&mut self, clean: bool) {
        if self.when_exit && !clean {
            self.left = self.walk().0.len();
            self.note();
        } else {
            self.scan(true);
        }
        self.resolve_lines();
        self.publish_all_held();
    }

    /// List the output directory: the labels the patterns name and their
    /// paths, and the labels skipped on the way (with why).
    fn walk(&mut self) -> (BTreeMap<String, PathBuf>, Vec<(String, &'static str)>) {
        let mut walk = Walk::default();
        let out_dir = self.cfg.out_dir.clone();
        self.walk_dir(&out_dir, "", 0, &mut walk);
        // Noted once: a later sweep over a directory no smaller still stops,
        // so it is the first that says so.
        if walk.over && !self.over {
            self.over = true;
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
            } else {
                walk.skipped.push((label, "name"));
            }
        }
    }

    /// One sweep of the output directory: every label newly skipped is noted
    /// once, and every file settled for `settle_ms` is stored (`last`: every
    /// file whatever its age, the program having ended). A symbolic link is
    /// skipped without being read; a file over the block's `max_bytes` is
    /// skipped the same way.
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
            self.resolve_label(&label);
        }
        for (label, path) in files {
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
                self.resolve_label(&label);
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
    /// settle time for a line to come.
    /// Hand the file at `path`, labelled `label`, to the store: moved in whole
    /// and named by an id (`ArtefactStore::add`). A line held for it is
    /// published with the id; with none, the file's own event is held for one
    /// settle time for a line to come. The record and the file's own event
    /// carry the provenance of the last input frame, from which the job is
    /// read.
    fn take(&mut self, label: &str, path: &Path) {
        let had_line = self.lines.iter().any(|(_, _, l)| l == label);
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
                if had_line {
                    self.resolve_label(label);
                } else {
                    self.held.push_back(Held {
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
                self.resolve_label(label);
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

    /// Publish the lines held for `label`, now that its file was resolved:
    /// stored (with the id), refused, or skipped.
    fn resolve_label(&mut self, label: &str) {
        let lines = std::mem::take(&mut self.lines);
        for (ev, prov, l) in lines {
            if l != label {
                self.lines.push((ev, prov, l));
                continue;
            }
            let f = self.seen.get(label);
            let (id, why) = match f {
                Some(f) => (
                    f.stored.clone(),
                    f.refused
                        .clone()
                        .or_else(|| f.skipped.map(|k| skipped_reason(k, label))),
                ),
                None => (None, None),
            };
            self.publish(ev, prov, id, why);
        }
    }

    /// Publish the lines still held when their run ends: with the id of the
    /// file each names, or with `artefact: null` and the reason it was never
    /// stored.
    fn resolve_lines(&mut self) {
        let lines = std::mem::take(&mut self.lines);
        for (ev, prov, label) in lines {
            let f = self.seen.get(&label);
            let (id, why) = match f {
                Some(f) => (
                    f.stored.clone(),
                    f.refused
                        .clone()
                        .or_else(|| f.skipped.map(|k| skipped_reason(k, &label))),
                ),
                None => (None, Some(unknown_reason(&label))),
            };
            self.publish(ev, prov, id, why);
        }
    }

    /// Publish the own events that no line claimed within one settle time.
    fn publish_expired(&mut self) {
        let now = Instant::now();
        while let Some(front) = self.held.front() {
            if now.duration_since(front.at) < self.settle {
                break;
            }
            let h = self.held.pop_front().expect("front held");
            self.cfg.bus.publish(h.frame);
        }
    }

    /// Publish every own event still held: the run has ended, so no line can
    /// come to claim one.
    fn publish_all_held(&mut self) {
        while let Some(h) = self.held.pop_front() {
            self.cfg.bus.publish(h.frame);
        }
    }

    /// Drop the own event held for `label`, its line having come to claim it.
    fn drop_held(&mut self, label: &str) {
        self.held.retain(|h| h.label != label);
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
    /// and whether the walk stopped over [`MAX_ENTRIES`] entries.
    fn note(&self) {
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

/// Why a file that never appeared could not be stored, as `artefact_error`
/// reads it.
fn unknown_reason(label: &str) -> String {
    format!("the file {label} never appeared under the output directory")
}

/// Whether `f` names a file under a run's output directory for
/// [`Publisher::publish`](super::Publisher::publish): a plain relative path,
/// `.`, `..` and empty parts refused.
pub(super) fn file_label(f: &str) -> Option<String> {
    let plain = |p: &str| !p.is_empty() && p != "." && p != "..";
    (plain(f) && !f.starts_with('/') && f.split('/').all(plain)).then(|| f.to_string())
}
