//! The burst store: SigMF windows a `capture` job's `burst_capture` stage cuts from a
//! channel, under `state_dir/bursts/` with an `index.json` of one [`CaptureRecord`]
//! each, kept within the node's [`BurstPolicy`]. A process that does not own the state
//! directory opens it with [`BurstStore::open_read_only`] and never writes it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use num_complex::Complex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::os::unix::ffi::{OsStrExt, OsStringExt};

use crate::capture::{CaptureMeta, write_cf32_split};
use crate::types::{Hz, JobId, SourceId, Timestamp};

/// The store's directory under the state directory.
pub const BURSTS_DIR: &str = "bursts";
/// The index file in [`BURSTS_DIR`].
const INDEX_FILE: &str = "index.json";
/// The file in [`BURSTS_DIR`] naming the directory unpinned samples are kept in
/// (`--bursts-dir`), so a process opening the store without the flag finds them.
pub const VOLATILE_DIR_FILE: &str = "volatile-dir";
/// [`BurstPolicy::keep_bytes`] by default: 256 MiB.
pub const BURSTS_KEEP_BYTES_DEFAULT: u64 = 256 * 1024 * 1024;
/// [`BurstPolicy::trial_keep_bytes`] by default: 64 MiB.
pub const BURSTS_TRIAL_KEEP_BYTES_DEFAULT: u64 = 64 * 1024 * 1024;
/// [`BurstPolicy::keep_days`] by default.
pub const BURSTS_KEEP_DAYS_DEFAULT: u32 = 7;
const NS_PER_DAY: u64 = 86_400 * 1_000_000_000;

/// How much the store keeps: expiry removes the oldest unpinned captures until the
/// unpinned bytes fit `keep_bytes`, then every unpinned capture older than `keep_days`.
/// Trial captures (a `choose` job's slices) count against `trial_keep_bytes` only and the
/// rest against `keep_bytes` only: neither kind ever expires the other for room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BurstPolicy {
    pub keep_bytes: u64,
    pub keep_days: u32,
    /// The budget of the unpinned trial captures.
    pub trial_keep_bytes: u64,
    /// Whether this process applies the policy: when the store opens and after each
    /// write (true by default). The CLI turns it off for a one-shot that does not own
    /// the state directory or was given no policy of its own, so it never deletes what
    /// `zeta serve`'s policy keeps; such a process writes without expiring.
    pub expire_at_open: bool,
    /// The artefact store's own byte budget ([`crate::artefacts`]), reached only
    /// through [`crate::artefacts::artefact_policy`]: the burst store's fields above
    /// never read it.
    #[serde(default = "default_artefacts_keep_bytes")]
    pub artefacts_keep_bytes: u64,
    /// Whether the artefact store expires at open, set by the artefact flag alone
    /// (`--artefacts-keep-bytes`): each store's open-time expiry is switched on only
    /// by its own flags, never by another store's.
    #[serde(default = "yes")]
    pub artefacts_expire_at_open: bool,
}

impl Default for BurstPolicy {
    fn default() -> Self {
        Self {
            keep_bytes: BURSTS_KEEP_BYTES_DEFAULT,
            keep_days: BURSTS_KEEP_DAYS_DEFAULT,
            trial_keep_bytes: BURSTS_TRIAL_KEEP_BYTES_DEFAULT,
            expire_at_open: true,
            artefacts_keep_bytes: crate::artefacts::ARTEFACTS_KEEP_BYTES,
            artefacts_expire_at_open: true,
        }
    }
}

/// One capture in the store: a SigMF pair and what is known of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(deny_unknown_fields)]
#[schemars(transform = crate::knowledge::require_all)]
pub struct CaptureRecord {
    /// A ULID; the stem of its files.
    pub id: String,
    pub meta_path: PathBuf,
    pub data_path: PathBuf,
    pub source: SourceId,
    /// The captures written by one job share it: the job's id.
    pub set: JobId,
    pub center_hz: Hz,
    pub bandwidth_hz: Hz,
    pub sample_rate_hz: Hz,
    pub start_ns: u64,
    pub end_ns: u64,
    /// The size of the data file (cf32, 8 bytes per sample).
    pub bytes: u64,
    /// The window's layer-1 feature record.
    #[serde(default)]
    pub features: Value,
    /// The signal as detected (centre, width, SNR), when a watch found it.
    #[serde(default)]
    pub signal: Option<Value>,
    /// The capture job that wrote it.
    pub job: JobId,
    /// The watch owning that job, when one does.
    #[serde(default)]
    pub watch: Option<JobId>,
    /// The allocations the register gave for the band; `[]` for none.
    #[serde(default = "empty_array")]
    pub allocations: Value,
    /// A pinned capture is never expired nor deleted.
    #[serde(default)]
    pub pinned: bool,
    /// When the store wrote it, ns since the epoch (0 in an index older than the
    /// field: `start_ns` stands in). A capture's age counts from here, not from
    /// `start_ns`: a window cut from an old recording is as new as its writing.
    #[serde(default)]
    pub written_ns: u64,
    /// A slice a `choose` job's trial wrote: it counts against the trial quota, not the
    /// operator's budget.
    #[serde(default)]
    pub trial: bool,
    /// For a trial slice: its pin is its `choose`'s own, which does not survive a restart.
    /// A pin an accept or the operator places on the slice clears it, and that pin does.
    /// True in an index older than the field, which unpinned every trial slice.
    #[serde(default = "yes")]
    pub trial_pin: bool,
    /// What a settled `choose` trial slice keeps: each source's guess and the answer
    /// ([`BurstStore::annotate`]); `null` for any other capture.
    #[serde(default)]
    pub training: Option<Value>,
    /// Where the samples (`data_path`) are: `state`, the state directory's `bursts/`, or
    /// `volatile`, the node's `--bursts-dir`. The meta is always in the state directory.
    /// `state` in an index older than the field.
    #[serde(default)]
    pub store: CaptureStore,
}

/// Where a capture's samples are kept ([`CaptureRecord::store`]).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStore {
    /// The state directory's `bursts/`: kept across a reboot.
    #[default]
    State,
    /// The node's `--bursts-dir` (a tmpfs, say): lost with it.
    Volatile,
}

impl CaptureRecord {
    /// Read the capture's meta and samples, each from where the record says it is.
    pub fn read(&self) -> std::io::Result<(CaptureMeta, Vec<Complex<f32>>)> {
        crate::capture::read_cf32_pair(&self.meta_path, &self.data_path)
    }

    /// The time the policy ages the capture from: `written_ns`, else `start_ns`.
    pub fn age_from_ns(&self) -> u64 {
        if self.written_ns > 0 {
            self.written_ns
        } else {
            self.start_ns
        }
    }
}

/// Make `dir` and any missing parents, each new one with mode 0700 (an existing one keeps
/// its mode: the system temp directory is shared). The samples of unpinned captures are
/// readable only by the node's account this way, on a tmpfs other accounts can see.
fn create_private(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

fn yes() -> bool {
    true
}

/// The artefact store's byte budget ([`crate::artefacts::ARTEFACTS_KEEP_BYTES`])
/// when a policy's JSON leaves it out: the field's own default, not zero.
fn default_artefacts_keep_bytes() -> u64 {
    crate::artefacts::ARTEFACTS_KEEP_BYTES
}

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

/// What a writer knows of a capture before it is stored: [`CaptureRecord`] without
/// the id, the paths, the bytes and `pinned`.
#[derive(Clone, Debug, PartialEq)]
pub struct NewCapture {
    pub source: SourceId,
    pub set: JobId,
    pub center_hz: Hz,
    pub bandwidth_hz: Hz,
    pub sample_rate_hz: Hz,
    pub start_ns: u64,
    pub end_ns: u64,
    pub features: Value,
    pub signal: Option<Value>,
    pub job: JobId,
    pub watch: Option<JobId>,
    pub allocations: Value,
    /// The IQ file's centre when it differs from the record's band (a slice of a wider
    /// ring); `None` when the file is centred on `center_hz`.
    pub file_center_hz: Option<Hz>,
    /// Written by a trial: kept under the trial quota.
    pub trial: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StoreError {
    #[error("unknown capture {0}")]
    Unknown(String),
    #[error("capture {0} is pinned")]
    Pinned(String),
    #[error("io: {0}")]
    Io(String),
}

/// The store: the directory and its index, every change written through.
pub struct BurstStore {
    dir: PathBuf,
    policy: BurstPolicy,
    index: Mutex<Vec<CaptureRecord>>,
    /// The trial bytes [`TrialReservation`]s hold now. Added to only under the index
    /// lock, beside the pinned trial bytes it is checked with.
    reserved: Arc<AtomicU64>,
    /// Opened by a process that does not own the state directory
    /// ([`BurstStore::open_read_only`]): nothing is written, renamed or removed.
    read_only: bool,
    /// Set when the open rebuilt the index from metas without a pin record: the next
    /// [`BurstStore::expire`] removes nothing, as a pin may have been lost.
    spare_expiry: AtomicBool,
    /// The index file the open could not read, until [`BurstStore::persist`] has moved it
    /// aside as `index.json.unread-<ulid>`.
    unread: Mutex<Option<PathBuf>>,
    /// Where new captures' samples are written (`--bursts-dir`); `None` writes them
    /// beside their metas in `dir`.
    volatile: Option<PathBuf>,
}

/// The error a change to a read-only store returns.
fn read_only_error() -> std::io::Error {
    std::io::Error::other("the burst store is read-only: another process owns the state directory")
}

/// Bytes of the trial quota held for a trial slice while it is written
/// ([`BurstStore::reserve_trial`]): given back on drop, or taken over by the pinned
/// capture [`BurstStore::write_trial`] stores.
#[must_use = "a reservation is given back when dropped"]
#[derive(Debug)]
pub struct TrialReservation {
    bytes: u64,
    held: Arc<AtomicU64>,
}

impl TrialReservation {
    /// The bytes held.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for TrialReservation {
    fn drop(&mut self) {
        self.held.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

impl BurstStore {
    /// Open (making it if missing) `state_dir/bursts`, reading `index.json`; a record
    /// whose data or meta file is gone is dropped (and the index rewritten). An index
    /// that does not parse is moved aside as `index.json.broken-<ulid>` and rebuilt from
    /// the `.sigmf-meta` files present, each pin read back from its `zeta:pinned`; a
    /// missing one is rebuilt the same way (a fresh directory reads as empty). One that
    /// cannot be read (a read error other than not-found) is rebuilt in memory the same
    /// way and moved aside as `index.json.unread-<ulid>` by the first write, which fails
    /// with the error, leaving it alone, if the move fails. A capture whose
    /// meta has no such record (one written before the record existed) rebuilds
    /// unpinned, so the open warns once and its first [`BurstStore::expire`] removes
    /// nothing. A good index corrects a missing or disagreeing record from itself (a
    /// choose-held trial slice's record is false). Nothing else is expired here: the node calls
    /// [`BurstStore::expire`] once it is open, and its owner [`BurstStore::unpin_trials`].
    pub fn open(state_dir: &Path, policy: BurstPolicy) -> std::io::Result<Arc<Self>> {
        Self::open_in(state_dir, None, policy)
    }

    /// [`open`](Self::open) with the samples of the captures written from now on kept in
    /// `volatile` (`--bursts-dir`, made if missing; a tmpfs, say), their metas and the
    /// index staying in `state_dir/bursts`, whose `volatile-dir` file is set to name it. A
    /// [`pin`](Self::pin) moves a capture's samples into `state_dir/bursts`. With `None`
    /// captures are written beside their metas, as before, and a `volatile-dir` left by an
    /// earlier open still finds the samples it named (the file is removed once no record
    /// names it).
    ///
    /// A record whose volatile samples are gone (a reboot emptied the tmpfs) is dropped
    /// with its meta, one stderr line giving the count. A move cut short after its
    /// rename keeps the state directory's copy, which is whole, and removes the volatile
    /// one; a partial copy (`<id>.sigmf-data.moving-<ulid>`) is removed.
    pub fn open_in(
        state_dir: &Path,
        volatile: Option<&Path>,
        policy: BurstPolicy,
    ) -> std::io::Result<Arc<Self>> {
        let dir = state_dir.join(BURSTS_DIR);
        std::fs::create_dir_all(&dir)?;
        let volatile = match volatile {
            Some(v) => {
                create_private(v)?;
                // Compared as resolved paths: a relative or symlinked spelling of the state
                // directory is still inside it, and a pin there would remove its own copy.
                let (state, resolved) = (state_dir.canonicalize()?, v.canonicalize()?);
                if resolved.starts_with(&state) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!(
                            "--bursts-dir {} is inside the state directory {}: the volatile directory must be outside the state directory",
                            v.display(),
                            state_dir.display()
                        ),
                    ));
                }
                let v = std::path::absolute(v)?;
                // Made if missing, so a tmpfs not mounted at start would leave the samples
                // on the disk under it: the line names the directory in use.
                eprintln!(
                    "zeta: bursts: unpinned captures' samples are kept in {} (--bursts-dir)",
                    v.display()
                );
                Some(v)
            }
            None => None,
        };
        // The samples' directory: the flag's, else the one the last node with it named.
        let known = volatile.clone().or_else(|| read_volatile_dir(&dir));
        remove_partial_moves(&dir);
        let index_path = dir.join(INDEX_FILE);
        let mut unrecorded = 0usize;
        let mut unread = false;
        let (read, rebuilt) = match std::fs::read(&index_path) {
            // No index: the captures on disk are rebuilt from their metas (nothing to move
            // aside).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (v, n) = rebuild_index(&dir, known.as_deref());
                unrecorded = n;
                let found = !v.is_empty();
                (v, found)
            }
            // An index that could not be read is not an empty store: the captures are
            // rebuilt as for a missing one, and the file is moved aside before the first
            // write (`persist`), so a rebuild never overwrites it.
            Err(e) => {
                eprintln!("zeta: bursts: index could not be read ({e}); rebuilt from the captures");
                let (v, n) = rebuild_index(&dir, known.as_deref());
                unrecorded = n;
                unread = true;
                (v, false)
            }
            Ok(b) => match serde_json::from_slice::<Vec<CaptureRecord>>(&b) {
                Ok(v) => (v, false),
                Err(e) => {
                    let aside = dir.join(format!("{INDEX_FILE}.broken-{}", ulid::Ulid::generate()));
                    eprintln!("zeta: bursts: index unreadable ({e}); moved aside");
                    std::fs::rename(&index_path, aside)?;
                    let (v, n) = rebuild_index(&dir, known.as_deref());
                    unrecorded = n;
                    (v, true)
                }
            },
        };
        let n = read.len();
        let mut changed = false;
        let mut kept = Vec::with_capacity(n);
        let mut lost = Vec::new();
        for mut r in read {
            let (moved, superseded) = locate(&dir, known.as_deref(), &mut r);
            changed |= moved;
            if let Some(p) = superseded {
                let _ = std::fs::remove_file(p);
            }
            if r.data_path.is_file() && r.meta_path.is_file() {
                kept.push(r);
            } else if r.store == CaptureStore::Volatile {
                lost.push(r);
            }
        }
        if !lost.is_empty() {
            eprintln!(
                "zeta: bursts: {} captures' samples were gone from the volatile directory (emptied by a reboot?); dropped",
                lost.len()
            );
        }
        let store = Self {
            dir,
            policy,
            index: Mutex::new(kept),
            reserved: Arc::new(AtomicU64::new(0)),
            read_only: false,
            spare_expiry: AtomicBool::new(unrecorded > 0),
            unread: Mutex::new(unread.then_some(index_path)),
            volatile,
        };
        if unrecorded > 0 {
            eprintln!(
                "zeta: bursts: index rebuilt; {unrecorded} captures had no pin record, so pins may have been lost; \
                 all {} kept, none expired in this open",
                store.index.lock().unwrap().len()
            );
        } else if !rebuilt {
            // A good index: a meta whose pin record is missing or disagrees with the
            // index (a capture older than the record, a pin made by an older binary, a
            // crash between `pin`'s two writes) is corrected from the index.
            let failed = store
                .index
                .lock()
                .unwrap()
                .iter()
                .filter(|r| {
                    let want = pin_record(r);
                    meta_pin(&r.meta_path) != Some(want)
                        && write_meta_annotation(&r.meta_path, PIN_KEY, Some(&Value::Bool(want)))
                            .is_err()
                })
                .count();
            if failed > 0 {
                eprintln!("zeta: bursts: {failed} captures' pin records could not be written");
            }
        }
        // An index that could not be read stays where it is until a write moves it aside.
        if !unread && (rebuilt || changed || store.index.lock().unwrap().len() != n) {
            store.persist(&store.index.lock().unwrap())?;
        }
        // The records are gone from the index: their metas go too.
        for r in &lost {
            let _ = std::fs::remove_file(&r.meta_path);
        }
        let named = dir_file(&store.dir);
        match &store.volatile {
            Some(v) => {
                if read_volatile_dir(&store.dir).as_deref() != Some(v.as_path()) {
                    let tmp = named.with_extension("tmp");
                    std::fs::write(&tmp, v.as_os_str().as_bytes())?;
                    std::fs::rename(&tmp, &named)?;
                }
            }
            None => {
                let index = store.index.lock().unwrap();
                if known.is_some() && !index.iter().any(|r| r.store == CaptureStore::Volatile) {
                    let _ = std::fs::remove_file(&named);
                }
            }
        }
        Ok(Arc::new(store))
    }

    /// Open `state_dir/bursts` read-only, for a process that does not own the state
    /// directory while another (`zeta serve`) writes it: the index is read as it is, a
    /// record whose files are gone is left out of the listing only, and no file, index or
    /// directory is made, renamed or rewritten. A missing or unreadable index reads as
    /// empty (one that does not parse is left in place, as empty; one that cannot be read is rebuilt in memory from the captures). Every change ([`write`](Self::write),
    /// [`pin`](Self::pin), [`delete`](Self::delete) and the rest) is refused, and
    /// [`expire`](Self::expire) removes nothing. Volatile samples are found through the
    /// `volatile-dir` file the owner wrote; a record whose volatile samples this process
    /// cannot see is listed as it is (the owner decides at its open whether they are gone).
    pub fn open_read_only(state_dir: &Path, policy: BurstPolicy) -> Arc<Self> {
        let dir = state_dir.join(BURSTS_DIR);
        let known = read_volatile_dir(&dir);
        let read: Vec<CaptureRecord> = match std::fs::read(dir.join(INDEX_FILE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            // Unreadable, not missing: the captures are rebuilt in memory, nothing written.
            Err(e) => {
                eprintln!("zeta: bursts: index could not be read ({e}); listed from the captures");
                rebuild_index(&dir, known.as_deref()).0
            }
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                eprintln!("zeta: bursts: index unreadable ({e}); listed as empty");
                Vec::new()
            }),
        };
        let kept: Vec<CaptureRecord> = read
            .into_iter()
            .map(|mut r| {
                locate(&dir, known.as_deref(), &mut r);
                r
            })
            .filter(|r| {
                r.meta_path.is_file()
                    && (r.data_path.is_file() || r.store == CaptureStore::Volatile)
            })
            .collect();
        Arc::new(Self {
            dir,
            policy,
            index: Mutex::new(kept),
            reserved: Arc::new(AtomicU64::new(0)),
            read_only: true,
            spare_expiry: AtomicBool::new(false),
            unread: Mutex::new(None),
            volatile: None,
        })
    }

    /// Unpin every trial slice pinned by a `choose` and rewrite the index: that pin is
    /// its running `choose`'s, and none survives a restart, so a slice left pinned by a
    /// crash would hold trial quota for good. A pin an accept or the operator placed on a
    /// trial slice ([`CaptureRecord::trial_pin`] cleared) stays. For the node that owns the state directory, at its start
    /// only: a one-shot beside a running `serve` would unpin the slices serve's chooses hold
    /// and write serve's index. How many were unpinned; a failed write keeps them pinned.
    pub fn unpin_trials(&self) -> std::io::Result<usize> {
        if self.read_only {
            return Err(read_only_error());
        }
        let mut index = self.index.lock().unwrap();
        let stale: Vec<usize> = (0..index.len())
            .filter(|&i| choose_held(&index[i]))
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }
        for &i in &stale {
            index[i].pinned = false;
        }
        if let Err(e) = self.persist(&index) {
            for &i in &stale {
                index[i].pinned = true;
            }
            return Err(e);
        }
        Ok(stale.len())
    }

    /// The store's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What the store keeps.
    pub fn policy(&self) -> BurstPolicy {
        self.policy
    }

    /// Write `samples` as one SigMF pair named by a fresh ULID, its one annotation over
    /// the whole window carrying the `zeta:` keys, add its record to the index (written
    /// atomically), then [`expire`](Self::expire). The files are written before the
    /// index is locked: the store answers meanwhile, and lists the capture once its
    /// record is in.
    pub fn write(
        &self,
        rec: NewCapture,
        samples: &[Complex<f32>],
    ) -> std::io::Result<CaptureRecord> {
        self.store(rec, samples, None)
    }

    /// [`write`](Self::write) a trial slice into the bytes `reservation` holds: stored
    /// `trial` and pinned, the reservation's bytes taken over by the pin under the same
    /// index lock, so the quota counts them once and expiry never takes the slice before
    /// its job unpins it. Refused when the slice is larger than the reservation.
    pub fn write_trial(
        &self,
        rec: NewCapture,
        samples: &[Complex<f32>],
        reservation: TrialReservation,
    ) -> std::io::Result<CaptureRecord> {
        if self.read_only {
            return Err(read_only_error());
        }
        if samples.len() as u64 * 8 > reservation.bytes {
            return Err(std::io::Error::other(format!(
                "the slice ({} bytes) is larger than its reservation ({} bytes)",
                samples.len() as u64 * 8,
                reservation.bytes
            )));
        }
        self.store(
            NewCapture { trial: true, ..rec },
            samples,
            Some(reservation),
        )
    }

    /// [`write`](Self::write), pinned when a trial `reservation` is given (released once
    /// the record is in, under the index lock).
    fn store(
        &self,
        rec: NewCapture,
        samples: &[Complex<f32>],
        reservation: Option<TrialReservation>,
    ) -> std::io::Result<CaptureRecord> {
        if self.read_only {
            return Err(read_only_error());
        }
        let id = ulid::Ulid::generate().to_string();
        let half = rec.bandwidth_hz.0 / 2;
        let mut annotation = serde_json::json!({
            "core:sample_start": 0,
            "core:sample_count": samples.len(),
            "core:freq_lower_edge": rec.center_hz.0.saturating_sub(half),
            "core:freq_upper_edge": rec.center_hz.0 + half,
            "zeta:features": rec.features,
            "zeta:signal": rec.signal,
            "zeta:job": rec.job.0,
            "zeta:watch": rec.watch.as_ref().map(|w| w.0.clone()),
            "zeta:source": rec.source.0,
            "zeta:set": rec.set.0,
            "zeta:allocations": rec.allocations,
            "zeta:trial": rec.trial,
            // A trial slice's pin is its `choose`'s and does not survive a restart.
            PIN_KEY: false,
        });
        // A record narrower than its file is a selection cut from a wider recording.
        if rec.file_center_hz.is_some() {
            annotation["core:label"] = "selection".into();
        }
        let meta = CaptureMeta {
            sample_rate_hz: rec.sample_rate_hz,
            center_hz: rec.file_center_hz.unwrap_or(rec.center_hz),
            start: Timestamp(rec.start_ns),
            annotations: vec![annotation],
        };
        // A fresh id names files no record has: no lock is needed to write them. The
        // samples go to the volatile directory when there is one, the meta never does.
        let data_dir = self.volatile.as_deref().unwrap_or(&self.dir);
        let meta_path = write_cf32_split(&self.dir, data_dir, &id, &meta, samples)?;
        #[cfg(test)]
        tests::writing();
        let record = CaptureRecord {
            data_path: data_dir.join(format!("{id}.sigmf-data")),
            meta_path,
            id,
            source: rec.source,
            set: rec.set,
            center_hz: rec.center_hz,
            bandwidth_hz: rec.bandwidth_hz,
            sample_rate_hz: rec.sample_rate_hz,
            start_ns: rec.start_ns,
            end_ns: rec.end_ns,
            bytes: samples.len() as u64 * 8,
            features: rec.features,
            signal: rec.signal,
            job: rec.job,
            watch: rec.watch,
            allocations: rec.allocations,
            pinned: reservation.is_some(),
            written_ns: now_ns(),
            trial: rec.trial,
            trial_pin: true,
            training: None,
            store: if self.volatile.is_some() {
                CaptureStore::Volatile
            } else {
                CaptureStore::State
            },
        };
        let mut index = self.index.lock().unwrap();
        index.push(record.clone());
        if let Err(e) = self.persist(&index) {
            index.pop();
            drop(index);
            remove_files(&record);
            return Err(e);
        }
        // The pin holds the bytes from here: given back while the index is still locked.
        drop(reservation);
        drop(index);
        if self.policy.expire_at_open && !self.spare_expiry.load(Ordering::SeqCst) {
            self.expire_except(Some(&record.id));
        }
        Ok(record)
    }

    /// Every record, newest first (by [`CaptureRecord::age_from_ns`], then id).
    pub fn list(&self) -> Vec<CaptureRecord> {
        let mut v = self.index.lock().unwrap().clone();
        v.sort_by(|a, b| (b.age_from_ns(), &b.id).cmp(&(a.age_from_ns(), &a.id)));
        v
    }

    /// The record `id`.
    pub fn get(&self, id: &str) -> Option<CaptureRecord> {
        self.index
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    /// Remove the capture `id` and its files; a pinned one is refused.
    pub fn delete(&self, id: &str) -> Result<CaptureRecord, StoreError> {
        if self.read_only {
            return Err(StoreError::Io(read_only_error().to_string()));
        }
        let mut index = self.index.lock().unwrap();
        let i = index
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| StoreError::Unknown(id.into()))?;
        if index[i].pinned {
            return Err(StoreError::Pinned(id.into()));
        }
        let rec = index.remove(i);
        if let Err(e) = self.persist(&index) {
            index.insert(i, rec);
            return Err(StoreError::Io(e.to_string()));
        }
        remove_files(&rec);
        Ok(rec)
    }

    /// Pin the capture `id`: it is never expired nor deleted from then on. On a trial
    /// slice its `choose` holds, the pin is claimed: it outlives the `choose`'s release
    /// ([`unpin_trial`](Self::unpin_trial)) and a restart. This is the keeping pin (an
    /// accept's or the operator's): a capture whose samples are volatile has them moved
    /// into the state directory first ([`move_to_state`](Self::move_to_state)), so the
    /// pin outlives a reboot. A failed copy leaves the capture volatile and unpinned; a
    /// pin that fails after the move leaves it unpinned in the state directory. A
    /// `choose`'s own hold on its slice ([`write_trial`](Self::write_trial)) moves nothing.
    pub fn pin(&self, id: &str) -> Result<(), StoreError> {
        if self.read_only {
            return Err(StoreError::Io(read_only_error().to_string()));
        }
        let io = |e: std::io::Error| StoreError::Io(e.to_string());
        let current = self.get(id).ok_or_else(|| StoreError::Unknown(id.into()))?;
        if pin_record(&current) && current.store == CaptureStore::State {
            return Ok(());
        }
        self.move_to_state(id)?;
        let mut index = self.index.lock().unwrap();
        let Some(rec) = index.iter_mut().find(|r| r.id == id) else {
            return Err(StoreError::Unknown(id.into()));
        };
        let before = rec.clone();
        let meta_path = rec.meta_path.clone();
        let recorded = !pin_record(rec);
        if recorded {
            write_meta_annotation(&meta_path, PIN_KEY, Some(&Value::Bool(true))).map_err(io)?;
        }
        rec.pinned = true;
        rec.trial_pin = false;
        if let Err(e) = self.persist(&index) {
            if let Some(r) = index.iter_mut().find(|r| r.id == id) {
                *r = before;
            }
            if recorded {
                let _ = write_meta_annotation(&meta_path, PIN_KEY, Some(&Value::Bool(false)));
            }
            return Err(io(e));
        }
        Ok(())
    }

    /// Move the volatile samples of the capture `id` into the state directory: copied
    /// and synced outside the index lock ([`stage_copy`](Self::stage_copy)), renamed into
    /// place beside the meta, and the index records `store: state`; the volatile file is
    /// removed once the index says so. Its pin, in the index and in the meta, is left as
    /// it is: an unpinned capture moved here expires under the budget with the rest. A
    /// capture already in the state directory, or moved by another call meanwhile,
    /// answers at once. One gone before or during the move, its record or its samples,
    /// is [`StoreError::Unknown`]. A failed copy leaves the capture volatile.
    pub fn move_to_state(&self, id: &str) -> Result<(), StoreError> {
        if self.read_only {
            return Err(StoreError::Io(read_only_error().to_string()));
        }
        let io = |e: std::io::Error| StoreError::Io(e.to_string());
        let unknown = || StoreError::Unknown(id.into());
        let current = self.get(id).ok_or_else(unknown)?;
        if current.store == CaptureStore::State {
            return Ok(());
        }
        let tmp = match self.stage_copy(&current) {
            Ok(tmp) => tmp,
            Err(e) => {
                return match self.get(id) {
                    // Another move put the samples there meanwhile: that is this one's answer.
                    Some(r) if r.store == CaptureStore::State => Ok(()),
                    // Expired or deleted meanwhile, or its samples are gone.
                    None => Err(unknown()),
                    Some(_)
                        if e.kind() == std::io::ErrorKind::NotFound
                            && matches!(current.data_path.try_exists(), Ok(false)) =>
                    {
                        Err(unknown())
                    }
                    Some(_) => Err(io(e)),
                };
            }
        };
        let discard = |tmp: PathBuf| {
            let _ = std::fs::remove_file(tmp);
        };
        let mut index = self.index.lock().unwrap();
        let Some(rec) = index.iter_mut().find(|r| r.id == id) else {
            discard(tmp);
            return Err(unknown());
        };
        // Moved by another call meanwhile.
        if rec.store == CaptureStore::State {
            discard(tmp);
            return Ok(());
        }
        let before = rec.clone();
        let dest = self.dir.join(format!("{id}.sigmf-data"));
        // The samples are already the state directory's file under another name: nothing
        // to move, and nothing to remove afterwards.
        let moved = if dest == rec.data_path || same_file(&dest, &rec.data_path) {
            discard(tmp);
            false
        } else if let Err(e) = std::fs::rename(&tmp, &dest) {
            discard(tmp);
            return Err(io(e));
        } else {
            sync_dir(&self.dir);
            true
        };
        rec.data_path = dest.clone();
        rec.store = CaptureStore::State;
        if let Err(e) = self.persist(&index) {
            if let Some(r) = index.iter_mut().find(|r| r.id == id) {
                *r = before;
            }
            if moved {
                let _ = std::fs::remove_file(&dest);
            }
            return Err(io(e));
        }
        drop(index);
        // The index names the state directory's copy now: the volatile one goes.
        if moved {
            let _ = std::fs::remove_file(&before.data_path);
        }
        Ok(())
    }

    /// Copy the volatile samples of `rec` into the store's directory as
    /// `<id>.sigmf-data.moving-<ulid>`, synced: [`move_to_state`](Self::move_to_state)'s
    /// copy, before its rename. The partial copy is removed on failure.
    fn stage_copy(&self, rec: &CaptureRecord) -> std::io::Result<PathBuf> {
        let tmp = self.dir.join(format!(
            "{}.sigmf-data{MOVING}{}",
            rec.id,
            ulid::Ulid::generate()
        ));
        #[cfg(test)]
        tests::staging();
        let copy = || -> std::io::Result<()> {
            let mut src = std::fs::File::open(&rec.data_path)?;
            let mut dst = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            std::io::copy(&mut src, &mut dst)?;
            dst.sync_all()
        };
        copy().inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        Ok(tmp)
    }

    /// Set the training record of the capture `id`: written into its `.sigmf-meta` as
    /// `zeta:training` (atomically, so an index rebuilt from the metas keeps it), then
    /// its index entry rewritten atomically, as [`pin`](Self::pin) does. A failure
    /// leaves the previous record in memory and in the meta. The capture's expiry is
    /// unchanged.
    pub fn annotate(&self, id: &str, training: Value) -> Result<(), StoreError> {
        if self.read_only {
            return Err(StoreError::Io(read_only_error().to_string()));
        }
        let mut index = self.index.lock().unwrap();
        let rec = index
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| StoreError::Unknown(id.into()))?;
        let meta_path = rec.meta_path.clone();
        write_meta_annotation(&meta_path, TRAINING_KEY, Some(&training))
            .map_err(|e| StoreError::Io(e.to_string()))?;
        let before = rec.training.replace(training);
        self.persist(&index).map_err(|e| {
            if let Some(r) = index.iter_mut().find(|r| r.id == id) {
                r.training = before.clone();
            }
            let _ = write_meta_annotation(&meta_path, TRAINING_KEY, before.as_ref());
            StoreError::Io(e.to_string())
        })
    }

    /// Unpin the capture `id` ([`pin`](Self::pin) undone): expiry and delete may take it
    /// again.
    pub fn unpin(&self, id: &str) -> Result<(), StoreError> {
        self.unpin_if(id, false)
    }

    /// A `choose` letting go of its trial slice: unpinned unless an accept or the operator
    /// has pinned it since ([`pin`](Self::pin)), when the pin stays.
    pub fn unpin_trial(&self, id: &str) -> Result<(), StoreError> {
        self.unpin_if(id, true)
    }

    fn unpin_if(&self, id: &str, only_trials: bool) -> Result<(), StoreError> {
        if self.read_only {
            return Err(StoreError::Io(read_only_error().to_string()));
        }
        let mut index = self.index.lock().unwrap();
        let rec = index
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| StoreError::Unknown(id.into()))?;
        if !rec.pinned || (only_trials && !(rec.trial && rec.trial_pin)) {
            return Ok(());
        }
        let meta_path = rec.meta_path.clone();
        let was_recorded = pin_record(rec);
        if was_recorded {
            write_meta_annotation(&meta_path, PIN_KEY, Some(&Value::Bool(false)))
                .map_err(|e| StoreError::Io(e.to_string()))?;
        }
        let before = rec.trial_pin;
        rec.pinned = false;
        rec.trial_pin = true;
        self.persist(&index).map_err(|e| {
            if let Some(r) = index.iter_mut().find(|r| r.id == id) {
                r.pinned = true;
                r.trial_pin = before;
            }
            if was_recorded {
                let _ = write_meta_annotation(&meta_path, PIN_KEY, Some(&Value::Bool(true)));
            }
            StoreError::Io(e.to_string())
        })
    }

    /// Apply the policy: the oldest unpinned captures go until the unpinned rest fit
    /// `keep_bytes` (a pinned capture counts against no budget; trials fit
    /// `trial_keep_bytes` apart), then every unpinned capture older than
    /// `keep_days`. Returns the ids removed. A failed index write keeps the records
    /// (their files are left) for the next expiry.
    pub fn expire(&self) -> Vec<String> {
        if self.spare_expiry.swap(false, Ordering::SeqCst) {
            return Vec::new();
        }
        self.expire_except(None)
    }

    /// [`expire`](Self::expire) sparing the record `keep` (the one just written, whose
    /// id its job has yet to publish); it still counts against the budget.
    fn expire_except(&self, keep: Option<&str>) -> Vec<String> {
        if self.read_only {
            return Vec::new();
        }
        let mut index = self.index.lock().unwrap();
        index.sort_by(|a, b| (a.age_from_ns(), &a.id).cmp(&(b.age_from_ns(), &b.id)));
        // Pinned captures are the operator's: they count against no budget. Trials and
        // the rest each keep to their own budget.
        let mut gone = vec![false; index.len()];
        for (trial, budget) in [
            (false, self.policy.keep_bytes),
            (true, self.policy.trial_keep_bytes),
        ] {
            let mut total: u64 = index
                .iter()
                .filter(|r| !r.pinned && r.trial == trial)
                .map(|r| r.bytes)
                .sum();
            for (i, r) in index.iter().enumerate() {
                if total <= budget {
                    break;
                }
                if !r.pinned && r.trial == trial && Some(r.id.as_str()) != keep {
                    gone[i] = true;
                    total -= r.bytes;
                }
            }
        }
        let cutoff =
            now_ns().saturating_sub(u64::from(self.policy.keep_days).saturating_mul(NS_PER_DAY));
        for (i, r) in index.iter().enumerate() {
            if !r.pinned && Some(r.id.as_str()) != keep && r.age_from_ns() < cutoff {
                gone[i] = true;
            }
        }
        if !gone.contains(&true) {
            return Vec::new();
        }
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *index)
            .into_iter()
            .zip(gone)
            .partition(|(_, g)| *g);
        let (removed, kept): (Vec<CaptureRecord>, Vec<CaptureRecord>) = (
            removed.into_iter().map(|(r, _)| r).collect(),
            kept.into_iter().map(|(r, _)| r).collect(),
        );
        if self.persist(&kept).is_err() {
            *index = kept.into_iter().chain(removed).collect();
            return Vec::new();
        }
        *index = kept;
        removed
            .iter()
            .map(|r| {
                remove_files(r);
                r.id.clone()
            })
            .collect()
    }

    /// The bytes of the trial slices `choose` jobs hold now (pinned by their own pin, the
    /// slices they are replaying), which no expiry removes: what a new slice must fit
    /// beside under `trial_keep_bytes`. A trial slice an accept or the operator has pinned
    /// is theirs, as any pinned capture is, and counts against no budget.
    pub fn pinned_trial_bytes(&self) -> u64 {
        self.index
            .lock()
            .unwrap()
            .iter()
            .filter(|r| choose_held(r))
            .map(|r| r.bytes)
            .sum()
    }

    /// The trial bytes free for a new slice: `trial_keep_bytes` less the slices `choose`
    /// jobs hold ([`pinned_trial_bytes`](Self::pinned_trial_bytes)) and the reservations
    /// held. A size, not a hold:
    /// [`reserve_trial`](Self::reserve_trial) may still refuse it once another slice
    /// reserved. A read-only store has none.
    pub fn trial_room(&self) -> u64 {
        if self.read_only {
            return 0;
        }
        let index = self.index.lock().unwrap();
        self.room(&index)
    }

    /// Hold `bytes` of the trial quota for a slice to be written
    /// ([`write_trial`](Self::write_trial)); `None` when they do not fit beside the
    /// slices `choose` jobs hold and the reservations held. Taken under the index lock, so
    /// two slices reserved at once never both pass the quota.
    pub fn reserve_trial(&self, bytes: u64) -> Option<TrialReservation> {
        if self.read_only {
            return None;
        }
        let index = self.index.lock().unwrap();
        if bytes > self.room(&index) {
            return None;
        }
        self.reserved.fetch_add(bytes, Ordering::SeqCst);
        Some(TrialReservation {
            bytes,
            held: self.reserved.clone(),
        })
    }

    /// [`trial_room`](Self::trial_room) of the locked `index`.
    fn room(&self, index: &[CaptureRecord]) -> u64 {
        let pinned: u64 = index
            .iter()
            .filter(|r| choose_held(r))
            .map(|r| r.bytes)
            .sum();
        self.policy
            .trial_keep_bytes
            .saturating_sub(pinned)
            .saturating_sub(self.reserved.load(Ordering::SeqCst))
    }

    /// The bytes of every capture held.
    pub fn total_bytes(&self) -> u64 {
        self.index.lock().unwrap().iter().map(|r| r.bytes).sum()
    }

    /// Write `index` to `index.json` atomically (a temp file, then a rename), compact,
    /// each record's files named relative to the store's directory (resolved against it
    /// again at [`open`](Self::open), so a moved state directory keeps its captures).
    /// A read-only store refuses before touching the disk.
    fn persist(&self, index: &[CaptureRecord]) -> std::io::Result<()> {
        if self.read_only {
            return Err(read_only_error());
        }
        let relative: Vec<CaptureRecord> = index
            .iter()
            .map(|r| {
                let mut r = r.clone();
                r.meta_path = relative_to(&self.dir, &r.meta_path);
                r.data_path = relative_to(&self.dir, &r.data_path);
                r
            })
            .collect();
        let json = serde_json::to_vec(&relative)?;
        let mut unread = self.unread.lock().unwrap();
        if let Some(path) = unread.as_ref() {
            let aside = self
                .dir
                .join(format!("{INDEX_FILE}.unread-{}", ulid::Ulid::generate()));
            match std::fs::rename(path, &aside) {
                // Gone since: nothing is left to keep.
                Ok(()) => eprintln!(
                    "zeta: bursts: the unreadable index is kept as {}",
                    aside.display()
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            *unread = None;
        }
        let tmp = self.dir.join(format!("{INDEX_FILE}.tmp"));
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, self.dir.join(INDEX_FILE))
    }
}

/// The annotation key of a capture's pin record.
const PIN_KEY: &str = "zeta:pinned";
/// The annotation key of a capture's training record.
const TRAINING_KEY: &str = "zeta:training";

/// The pin record of the `.sigmf-meta` at `path`, if it carries one.
fn meta_pin(path: &Path) -> Option<bool> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|j| j["annotations"][0][PIN_KEY].as_bool())
}

/// Whether `r` is a trial slice its `choose` holds by its own pin: what the trial quota
/// counts. A keeping pin (an accept's or the operator's) on a trial slice is not one.
fn choose_held(r: &CaptureRecord) -> bool {
    r.pinned && r.trial && r.trial_pin
}

/// What a capture's pin record holds: its pin, except that a trial slice's pin held by
/// its `choose` does not survive a restart, so that record is false.
fn pin_record(r: &CaptureRecord) -> bool {
    r.pinned && !(r.trial && r.trial_pin)
}

/// Set (or, with `None`, remove) `key` in the first annotation of the
/// `.sigmf-meta` at `path`: a temp file, then a rename.
fn write_meta_annotation(path: &Path, key: &str, value: Option<&Value>) -> std::io::Result<()> {
    let mut json: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let ann = json["annotations"][0]
        .as_object_mut()
        .ok_or_else(|| std::io::Error::other("the meta has no annotation"))?;
    match value {
        Some(v) => ann.insert(key.into(), v.clone()),
        None => ann.remove(key),
    };
    let tmp = path.with_extension("sigmf-meta.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&json)?)?;
    std::fs::rename(&tmp, path)
}

/// The infix of a move's partial copy: `<id>.sigmf-data.moving-<ulid>`.
const MOVING: &str = ".moving-";

/// The `volatile-dir` file of the store's directory `dir`.
fn dir_file(dir: &Path) -> PathBuf {
    dir.join(VOLATILE_DIR_FILE)
}

/// The volatile directory `dir`'s `volatile-dir` names, if it names one.
fn read_volatile_dir(dir: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(dir_file(dir)).ok()?;
    (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// Whether `a` and `b` name the same file (device and inode), whatever their spelling: a
/// relative or symlinked path to one file is never removed as "the other copy".
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

/// Sync the directory `dir`, so a rename into it is on disk; best effort.
fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Remove the partial copies of moves cut short in `dir`.
fn remove_partial_moves(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.filter_map(Result::ok) {
        if e.file_name().to_string_lossy().contains(MOVING) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Resolve the file names of `r` as read from the index (relative to `dir`, see
/// [`resolve`]), and settle where its samples are, given the volatile directory `known`.
/// A record naming samples in `known` is volatile whatever its `store` says (an older
/// binary rewrites the index without the field). A volatile record's samples are
/// looked for where the index names them, else under `known` by file name. One whose
/// samples are also in `dir` (a move cut short after its rename, the copy synced
/// before it) takes that copy, and the volatile file it no longer needs is returned.
/// Whether `store` changed.
fn locate(dir: &Path, known: Option<&Path>, r: &mut CaptureRecord) -> (bool, Option<PathBuf>) {
    let before = r.store;
    r.meta_path = resolve(dir, &r.meta_path);
    if known.is_some_and(|k| r.data_path.parent() == Some(k)) {
        r.store = CaptureStore::Volatile;
    }
    if r.store == CaptureStore::State {
        r.data_path = resolve(dir, &r.data_path);
        return (false, None);
    }
    let name = r.data_path.file_name().map(PathBuf::from);
    if r.data_path.is_relative() {
        r.data_path = dir.join(&r.data_path);
    } else if !r.data_path.is_file()
        && let (Some(k), Some(n)) = (known, &name)
    {
        r.data_path = k.join(n);
    }
    let state_copy = name.map(|n| dir.join(n));
    if let Some(copy) = state_copy.filter(|c| c.is_file()) {
        // The same file under another name (the volatile directory resolved into
        // `bursts/`): it is the state directory's already, and nothing is removed.
        if copy == r.data_path || same_file(&copy, &r.data_path) {
            r.data_path = copy;
            r.store = CaptureStore::State;
            return (true, None);
        }
        let volatile = std::mem::replace(&mut r.data_path, copy);
        r.store = CaptureStore::State;
        return (true, Some(volatile));
    }
    (r.store != before, None)
}

/// Rebuild the records from the `.sigmf-meta` files in `dir`, each read from its
/// `zeta:` annotation; a meta that does not read, or without its data file (beside it,
/// else in the volatile directory `known`), is skipped.
/// `written_ns` is the data file's modification time.
/// Also how many of them had no pin record.
fn rebuild_index(dir: &Path, known: Option<&Path>) -> (Vec<CaptureRecord>, usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), 0);
    };
    let mut unrecorded = 0;
    let records = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "sigmf-meta"))
        .filter_map(|p| record_from_meta(&p, known))
        .map(|(r, recorded)| {
            unrecorded += usize::from(!recorded);
            r
        })
        .collect();
    (records, unrecorded)
}

/// The record a meta describes, and whether the meta carried a pin record. Its samples
/// are beside it, else in the volatile directory `known`.
fn record_from_meta(meta_path: &Path, known: Option<&Path>) -> Option<(CaptureRecord, bool)> {
    let json: Value = serde_json::from_slice(&std::fs::read(meta_path).ok()?).ok()?;
    let id = meta_path.file_stem()?.to_str()?.to_string();
    let beside = meta_path.with_extension("sigmf-data");
    let (data_path, store) = match known {
        Some(k) if !beside.is_file() => (k.join(beside.file_name()?), CaptureStore::Volatile),
        _ => (beside, CaptureStore::State),
    };
    let md = std::fs::metadata(&data_path).ok()?;
    let rate = json["global"]["core:sample_rate"].as_u64()?;
    let cap = &json["captures"][0];
    cap["core:frequency"].as_u64()?;
    let start_ns = cap["core:datetime"]
        .as_str()
        .and_then(crate::capture::parse_iso8601)
        .map_or(0, |t| t.0);
    let ann = &json["annotations"][0];
    let lower = ann["core:freq_lower_edge"].as_u64()?;
    let upper = ann["core:freq_upper_edge"].as_u64()?;
    let count = ann["core:sample_count"].as_u64().unwrap_or(md.len() / 8);
    let text = |k: &str| ann[k].as_str().map(str::to_string);
    let written_ns = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    let pin = ann[PIN_KEY].as_bool();
    Some((
        CaptureRecord {
            id,
            meta_path: meta_path.to_path_buf(),
            data_path,
            source: SourceId(text("zeta:source")?),
            set: JobId(text("zeta:set")?),
            // The band's centre, which is the file's `center` unless the file is a wider
            // recording the record's band was cut from.
            center_hz: Hz(lower + upper.saturating_sub(lower) / 2),
            bandwidth_hz: Hz(upper.saturating_sub(lower)),
            sample_rate_hz: Hz(rate),
            start_ns,
            end_ns: start_ns + count.saturating_mul(1_000_000_000) / rate.max(1),
            bytes: md.len(),
            features: ann["zeta:features"].clone(),
            signal: Some(ann["zeta:signal"].clone()).filter(|v| !v.is_null()),
            job: JobId(text("zeta:job")?),
            watch: text("zeta:watch").map(JobId),
            allocations: if ann["zeta:allocations"].is_array() {
                ann["zeta:allocations"].clone()
            } else {
                empty_array()
            },
            pinned: pin.unwrap_or(false),
            written_ns,
            trial: ann["zeta:trial"].as_bool().unwrap_or(false),
            // A trial slice whose meta records a pin was pinned by someone else.
            trial_pin: !(ann["zeta:trial"].as_bool().unwrap_or(false) && pin == Some(true)),
            training: Some(ann["zeta:training"].clone()).filter(|v| !v.is_null()),
            store,
        },
        pin.is_some(),
    ))
}

/// A file name as the index stores it: relative to `dir` when it lies there.
fn relative_to(dir: &Path, p: &Path) -> PathBuf {
    p.strip_prefix(dir)
        .map_or_else(|_| p.to_path_buf(), Path::to_path_buf)
}

/// A file name read from the index: a relative one under `dir`; an absolute one (an index
/// written before names were relative) as it is while it exists, else its file name under
/// `dir` (the state directory moved).
fn resolve(dir: &Path, p: &Path) -> PathBuf {
    if p.is_relative() {
        return dir.join(p);
    }
    if p.exists() {
        return p.to_path_buf();
    }
    p.file_name()
        .map_or_else(|| p.to_path_buf(), |f| dir.join(f))
}

/// Remove a record's files; one already gone is no error.
fn remove_files(r: &CaptureRecord) {
    let _ = std::fs::remove_file(&r.data_path);
    let _ = std::fs::remove_file(&r.meta_path);
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A policy deserialised from a partial JSON takes the artefact store's real
    /// budget (1 GiB), not the field's zero default: a config naming one burst
    /// field must not empty the artefact store at its next open.
    #[test]
    fn a_partial_policy_deserialises_the_artefact_budget() {
        let p: BurstPolicy = serde_json::from_str("{\"keep_bytes\": 32768}").unwrap();
        assert_eq!(p.keep_bytes, 32768);
        assert_eq!(
            p.artefacts_keep_bytes,
            crate::artefacts::ARTEFACTS_KEEP_BYTES
        );
        let p: BurstPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(
            p.artefacts_keep_bytes,
            crate::artefacts::ARTEFACTS_KEEP_BYTES
        );
        assert_eq!(p, BurstPolicy::default());
    }

    thread_local! {
        /// Run on this thread once a capture's files are written (a slow write).
        static WRITING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// [`BurstStore::write`]'s hook: the thread's [`WRITING`], once.
    pub(super) fn writing() {
        if let Some(f) = WRITING.with_borrow_mut(Option::take) {
            f();
        }
    }

    thread_local! {
        /// Run on this thread when a move starts copying volatile samples.
        static STAGING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// [`BurstStore::stage_copy`]'s hook: the thread's [`STAGING`], once.
    pub(super) fn staging() {
        if let Some(f) = STAGING.with_borrow_mut(Option::take) {
            f();
        }
    }

    #[test]
    fn a_pin_that_loses_the_race_to_another_pin_still_answers_pinned() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        // Another pin of the same capture moves it while this one is about to copy.
        let (other, id) = (s.clone(), a.id.clone());
        STAGING.with_borrow_mut(|h| *h = Some(Box::new(move || other.pin(&id).unwrap())));
        assert_eq!(s.pin(&a.id), Ok(()));
        let r = s.get(&a.id).unwrap();
        assert!(r.pinned);
        assert_eq!(r.store, CaptureStore::State);
        assert_eq!(r.read().unwrap().1, samples());
        let bursts = state.path().join(BURSTS_DIR);
        assert!(!names(&bursts).iter().any(|n| n.contains(MOVING)));
    }

    /// Samples in one test window.
    const WINDOW: usize = 1_000;

    fn new_capture(start_ns: u64) -> NewCapture {
        NewCapture {
            source: SourceId("s".into()),
            set: JobId("set".into()),
            center_hz: Hz(144_800_000),
            bandwidth_hz: Hz(12_500),
            sample_rate_hz: Hz(48_000),
            start_ns,
            end_ns: start_ns + 20_833_333,
            features: serde_json::json!({"snr_db": 20.0}),
            signal: None,
            job: JobId("job".into()),
            watch: None,
            allocations: serde_json::json!([]),
            file_center_hz: None,
            trial: false,
        }
    }

    fn samples() -> Vec<Complex<f32>> {
        vec![Complex::new(0.5, -0.5); WINDOW]
    }

    /// Recent start times, `i` seconds apart, so the age rule keeps them.
    fn t(i: u64) -> u64 {
        now_ns() - 3_600_000_000_000 + i * 1_000_000_000
    }

    fn store(dir: &Path, keep_bytes: u64) -> Arc<BurstStore> {
        BurstStore::open(
            dir,
            BurstPolicy {
                keep_bytes,
                keep_days: 7,
                trial_keep_bytes: u64::MAX,
                expire_at_open: true,
                artefacts_keep_bytes: u64::MAX,
                artefacts_expire_at_open: false,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_read_only_open_leaves_a_broken_index_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let bursts = dir.path().join(BURSTS_DIR);
        std::fs::create_dir_all(&bursts).unwrap();
        std::fs::write(bursts.join(INDEX_FILE), b"not json").unwrap();
        let s = BurstStore::open_read_only(dir.path(), BurstPolicy::default());
        assert!(s.list().is_empty());
        assert_eq!(std::fs::read(bursts.join(INDEX_FILE)).unwrap(), b"not json");
        let broken = std::fs::read_dir(&bursts)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".broken-"));
        assert!(!broken);
        // And it makes no directory.
        let none = tempfile::tempdir().unwrap();
        BurstStore::open_read_only(none.path(), BurstPolicy::default());
        assert!(!none.path().join(BURSTS_DIR).exists());
    }

    /// Put a directory where the index file is: reading it fails, but not as not-found.
    fn make_index_unreadable(dir: &Path) -> PathBuf {
        let index = dir.join(BURSTS_DIR).join(INDEX_FILE);
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();
        index
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn an_unreadable_index_is_rebuilt_with_its_pins_and_moved_aside_at_the_first_write() {
        let dir = tempfile::tempdir().unwrap();
        let bursts = dir.path().join(BURSTS_DIR);
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        s.pin(&a.id).unwrap();
        drop(s);
        let index = make_index_unreadable(dir.path());

        let s = store(dir.path(), u64::MAX);
        assert_eq!(s.list().len(), 2, "both captures are listed");
        assert!(s.get(&a.id).unwrap().pinned);
        assert!(!s.get(&b.id).unwrap().pinned);
        // Nothing is written or moved until the first write.
        assert!(index.is_dir());

        let c = s.write(new_capture(t(2)), &samples()).unwrap();
        assert!(index.is_file(), "the rebuilt index is written");
        let aside: Vec<String> = names(&bursts)
            .into_iter()
            .filter(|n| n.starts_with("index.json.unread-"))
            .collect();
        assert_eq!(aside.len(), 1, "the unreadable index is kept aside");
        assert!(bursts.join(&aside[0]).is_dir());
        drop(s);

        // The next open reads the new index: the pin stands, nothing is moved again.
        let s = store(dir.path(), u64::MAX);
        assert_eq!(s.list().len(), 3);
        assert!(s.get(&a.id).unwrap().pinned && s.get(&c.id).is_some());
        let moved = names(&bursts)
            .iter()
            .filter(|n| n.contains(".unread-"))
            .count();
        assert_eq!(moved, 1);
    }

    #[test]
    fn a_read_only_open_of_an_unreadable_index_lists_the_captures_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let bursts = dir.path().join(BURSTS_DIR);
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.write(new_capture(t(1)), &samples()).unwrap();
        s.pin(&a.id).unwrap();
        drop(s);
        make_index_unreadable(dir.path());
        let before = names(&bursts);

        let r = BurstStore::open_read_only(dir.path(), BurstPolicy::default());
        assert_eq!(r.list().len(), 2);
        assert!(r.get(&a.id).unwrap().pinned);
        assert!(r.write(new_capture(t(2)), &samples()).is_err());
        assert_eq!(names(&bursts), before);
        assert!(bursts.join(INDEX_FILE).is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_write_fails_and_the_unread_index_stays_when_it_cannot_be_moved_aside() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bursts = dir.path().join(BURSTS_DIR);
        let s = store(dir.path(), u64::MAX);
        s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        let index = make_index_unreadable(dir.path());
        let s = store(dir.path(), u64::MAX);
        let before = names(&bursts);
        let mode = std::fs::metadata(&bursts).unwrap().permissions().mode();
        std::fs::set_permissions(&bursts, std::fs::Permissions::from_mode(0o555)).unwrap();
        // A privileged user renames regardless: nothing to show then.
        let privileged = std::fs::File::create(bursts.join("probe")).is_ok();
        let result = s.persist(&s.index.lock().unwrap());
        std::fs::set_permissions(&bursts, std::fs::Permissions::from_mode(mode)).unwrap();
        if privileged {
            return;
        }
        assert!(result.is_err(), "the write fails");
        assert!(index.is_dir(), "the old file is left alone");
        assert_eq!(names(&bursts), before);
        // Once the directory is writable again the move and the write go through.
        s.persist(&s.index.lock().unwrap()).unwrap();
        assert!(index.is_file());
    }

    /// A trial slice stored pinned, as a `choose` holds it.
    fn held_trial(s: &BurstStore, start_ns: u64) -> CaptureRecord {
        let held = s.reserve_trial(WINDOW as u64 * 8).unwrap();
        s.write_trial(new_capture(start_ns), &samples(), held)
            .unwrap()
    }

    #[test]
    fn a_pin_placed_on_a_trial_slice_survives_the_start_and_a_choose_pin_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let kept = held_trial(&s, t(0));
        let claimed = held_trial(&s, t(1));
        // An accept or the operator pins a slice a choose still holds: it is theirs too.
        s.pin(&kept.id).unwrap();
        s.pin(&claimed.id).unwrap();
        drop(s);

        let s = store(dir.path(), u64::MAX);
        assert_eq!(s.unpin_trials().unwrap(), 0);
        assert!(s.get(&kept.id).unwrap().pinned);
        assert!(s.get(&claimed.id).unwrap().pinned);
        drop(s);

        // The pin survives an index rebuilt from the metas as well.
        std::fs::remove_file(dir.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap();
        let s = store(dir.path(), u64::MAX);
        assert!(s.get(&kept.id).unwrap().pinned && s.get(&claimed.id).unwrap().pinned);
    }

    #[test]
    fn a_choose_ending_leaves_a_pin_an_accept_placed_on_its_slice() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let claimed = held_trial(&s, t(0));
        let own = held_trial(&s, t(1));
        s.pin(&claimed.id).unwrap();
        s.unpin_trial(&claimed.id).unwrap();
        s.unpin_trial(&own.id).unwrap();
        assert!(s.get(&claimed.id).unwrap().pinned);
        assert!(!s.get(&own.id).unwrap().pinned);
        // The operator's unpin still takes it.
        s.unpin(&claimed.id).unwrap();
        assert!(!s.get(&claimed.id).unwrap().pinned);
    }

    #[test]
    fn a_trial_slice_left_pinned_by_a_crash_is_unpinned_at_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let left = held_trial(&s, t(0));
        let other = held_trial(&s, t(1));
        s.pin(&other.id).unwrap();
        assert!(left.pinned);
        drop(s);
        let s = store(dir.path(), u64::MAX);
        assert_eq!(s.unpin_trials().unwrap(), 1);
        assert!(!s.get(&left.id).unwrap().pinned);
        assert!(s.get(&other.id).unwrap().pinned);
    }

    #[test]
    fn an_index_from_before_the_field_reads_a_trial_pin_as_the_trials_own() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let left = held_trial(&s, t(0));
        drop(s);
        // An older binary's index has no such field.
        let index = dir.path().join(BURSTS_DIR).join(INDEX_FILE);
        let mut json: Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        for r in json.as_array_mut().unwrap() {
            r.as_object_mut().unwrap().remove("trial_pin");
        }
        std::fs::write(&index, serde_json::to_vec(&json).unwrap()).unwrap();
        let s = store(dir.path(), u64::MAX);
        assert!(s.get(&left.id).unwrap().pinned);
        assert_eq!(s.unpin_trials().unwrap(), 1);
        assert!(!s.get(&left.id).unwrap().pinned);
    }
    #[test]
    fn a_read_only_open_keeps_a_record_whose_files_are_gone_in_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        std::fs::remove_file(&a.data_path).unwrap();
        let index = dir.path().join(BURSTS_DIR).join(INDEX_FILE);
        let before = std::fs::read(&index).unwrap();
        let r = BurstStore::open_read_only(dir.path(), BurstPolicy::default());
        let ids: Vec<String> = r.list().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, [b.id]);
        assert_eq!(std::fs::read(&index).unwrap(), before);
    }

    #[test]
    fn a_read_only_store_refuses_writes() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let old = s.write(new_capture(0), &samples()).unwrap();
        drop(s);
        let bursts = dir.path().join(BURSTS_DIR);
        let snapshot = || {
            let mut v: Vec<_> = std::fs::read_dir(&bursts)
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
                .collect();
            v.sort();
            v
        };
        let before = snapshot();
        let r = BurstStore::open_read_only(
            dir.path(),
            BurstPolicy {
                keep_bytes: 0,
                keep_days: 1,
                trial_keep_bytes: u64::MAX,
                expire_at_open: true,
                artefacts_keep_bytes: u64::MAX,
                artefacts_expire_at_open: false,
            },
        );
        assert!(r.write(new_capture(t(2)), &samples()).is_err());
        assert!(r.reserve_trial(8).is_none());
        assert_eq!(r.trial_room(), 0);
        assert!(r.pin(&a.id).is_err());
        assert!(r.unpin(&a.id).is_err());
        assert!(r.annotate(&a.id, serde_json::json!({})).is_err());
        assert!(r.delete(&a.id).is_err());
        assert!(r.unpin_trials().is_err());
        assert!(r.expire().is_empty());
        assert_eq!(r.list().len(), 2);
        assert!(old.data_path.is_file());
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn write_lists_newest_first_and_get_finds_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        assert_eq!(a.bytes, WINDOW as u64 * 8);
        assert!(a.data_path.is_file() && a.meta_path.is_file());
        assert_eq!(
            std::fs::metadata(&a.data_path).unwrap().len(),
            WINDOW as u64 * 8
        );
        let meta: Value = serde_json::from_slice(&std::fs::read(&a.meta_path).unwrap()).unwrap();
        let ann = &meta["annotations"][0];
        assert_eq!(ann["zeta:job"], "job");
        assert_eq!(ann["zeta:source"], "s");
        assert_eq!(ann["zeta:set"], "set");
        assert_eq!(ann["zeta:watch"], Value::Null);
        assert_eq!(ann["zeta:features"]["snr_db"], 20.0);
        assert_eq!(ann["zeta:allocations"], serde_json::json!([]));
        assert_eq!(meta["captures"][0]["core:frequency"], 144_800_000);
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [b.id.clone(), a.id.clone()]);
        assert_eq!(s.get(&a.id), Some(a.clone()));
        assert_eq!(s.get("nope"), None);
        assert_eq!(s.total_bytes(), 2 * WINDOW as u64 * 8);
        assert_eq!(s.delete(&a.id), Ok(a.clone()));
        assert!(!a.data_path.exists());
        assert_eq!(s.delete(&a.id), Err(StoreError::Unknown(a.id.clone())));
    }

    #[test]
    fn the_index_is_free_while_a_capture_is_written() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        // The second write stalls once its files are written, until `go`.
        let (entered, started) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let writer = {
            let s = s.clone();
            std::thread::spawn(move || {
                WRITING.with_borrow_mut(|w| {
                    *w = Some(Box::new(move || {
                        entered.send(()).unwrap();
                        let _ = wait.recv();
                    }));
                });
                s.write(new_capture(t(1)), &samples()).unwrap()
            })
        };
        started
            .recv_timeout(Duration::from_secs(10))
            .expect("the write starts");
        // Listed from another thread, so an index held by the write cannot hang the test.
        let (listed, got) = mpsc::channel();
        let lister = {
            let s = s.clone();
            std::thread::spawn(move || listed.send(s.list()).unwrap())
        };
        let during = got.recv_timeout(Duration::from_secs(2));
        go.send(()).unwrap();
        let b = writer.join().unwrap();
        lister.join().unwrap();
        let during = during.expect("list() answers while a capture is written");
        // The capture being written is not listed until its record is in.
        let ids: Vec<String> = during.into_iter().map(|r| r.id).collect();
        assert_eq!(ids, std::slice::from_ref(&a.id));
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [b.id, a.id]);
    }

    #[test]
    fn the_index_is_compact_with_relative_file_names() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let text = std::fs::read_to_string(dir.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap();
        assert!(!text.contains('\n'), "compact: {text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v[0]["meta_path"], format!("{}.sigmf-meta", a.id));
        assert_eq!(v[0]["data_path"], format!("{}.sigmf-data", a.id));
        // The API keeps absolute paths.
        assert!(a.meta_path.is_absolute() && a.data_path.is_absolute());
    }

    #[test]
    fn a_moved_state_dir_keeps_every_record() {
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join("a"), root.path().join("b"));
        let ids: Vec<String> = {
            let s = store(&from, u64::MAX);
            (0..3)
                .map(|i| s.write(new_capture(t(i)), &samples()).unwrap().id)
                .collect()
        };
        std::fs::rename(&from, &to).unwrap();
        let s = store(&to, u64::MAX);
        let listed = s.list();
        assert_eq!(listed.len(), 3);
        for r in &listed {
            assert!(ids.contains(&r.id));
            assert!(r.meta_path.starts_with(&to) && r.meta_path.is_file());
            assert!(r.data_path.starts_with(&to) && r.data_path.is_file());
        }
    }

    #[test]
    fn an_index_with_absolute_names_from_a_moved_dir_still_reads() {
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join("a"), root.path().join("b"));
        {
            let s = store(&from, u64::MAX);
            s.write(new_capture(t(0)), &samples()).unwrap();
        }
        // Rewrite the index as an older store did: absolute names under `from`.
        let index = from.join(BURSTS_DIR).join(INDEX_FILE);
        let mut v: Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        for k in ["meta_path", "data_path"] {
            let name = v[0][k].as_str().unwrap().to_string();
            v[0][k] = from
                .join(BURSTS_DIR)
                .join(name)
                .display()
                .to_string()
                .into();
        }
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        assert_eq!(store(&to, u64::MAX).list().len(), 1);
    }

    #[test]
    fn expire_removes_oldest_unpinned_until_the_budget_holds() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = store(dir.path(), w * 5 / 2);
        let recs: Vec<CaptureRecord> = (0..4)
            .map(|i| s.write(new_capture(t(i)), &samples()).unwrap())
            .collect();
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [recs[3].id.clone(), recs[2].id.clone()]);
        assert!(!recs[0].data_path.exists() && !recs[1].meta_path.exists());
        assert!(s.total_bytes() <= w * 5 / 2);
    }

    fn two_budgets(dir: &Path, keep_bytes: u64, trial_keep_bytes: u64) -> Arc<BurstStore> {
        BurstStore::open(
            dir,
            BurstPolicy {
                keep_bytes,
                keep_days: 7,
                trial_keep_bytes,
                expire_at_open: true,
                artefacts_keep_bytes: u64::MAX,
                artefacts_expire_at_open: false,
            },
        )
        .unwrap()
    }

    fn trial_capture(start_ns: u64) -> NewCapture {
        NewCapture {
            trial: true,
            ..new_capture(start_ns)
        }
    }

    #[test]
    fn a_trial_never_expires_an_operator_capture() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        // The operator's budget holds one; the trial quota holds two.
        let s = two_budgets(dir.path(), w, w * 2);
        let operator = s.write(new_capture(t(0)), &samples()).unwrap();
        let trials: Vec<CaptureRecord> = (1..5)
            .map(|i| s.write(trial_capture(t(i)), &samples()).unwrap())
            .collect();
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(
            ids,
            [&trials[3].id, &trials[2].id, &operator.id].map(String::clone)
        );
        assert!(operator.data_path.exists() && !trials[0].data_path.exists());
        assert!(s.get(&trials[3].id).unwrap().trial);
    }

    #[test]
    fn a_reserved_trial_is_stored_pinned_and_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), u64::MAX, w * 2);
        let r = s.reserve_trial(w).expect("one window fits");
        assert_eq!((r.bytes(), s.trial_room()), (w, w));
        assert!(s.reserve_trial(w + 1).is_none());
        let rec = s.write_trial(new_capture(t(0)), &samples(), r).unwrap();
        assert!(rec.trial && rec.pinned, "{rec:?}");
        assert_eq!(s.get(&rec.id), Some(rec.clone()));
        // The pin took the reservation's bytes over: one window is free, not none.
        assert_eq!(s.trial_room(), w);
        s.unpin(&rec.id).unwrap();
        assert_eq!(s.trial_room(), w * 2);
        // A slice larger than its reservation is refused, and nothing is held after.
        let small = s.reserve_trial(w / 2).unwrap();
        assert!(
            s.write_trial(trial_capture(t(1)), &samples(), small)
                .is_err()
        );
        assert_eq!(s.trial_room(), w * 2);
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn open_leaves_a_pinned_trial_and_unpin_trials_lets_it_go() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), u64::MAX, w * 2);
        // A choose's slice, pinned, and an operator's pinned capture: then a restart.
        let r = s.reserve_trial(w).unwrap();
        let slice = s.write_trial(trial_capture(t(0)), &samples(), r).unwrap();
        let operator = s.write(new_capture(t(1)), &samples()).unwrap();
        s.pin(&operator.id).unwrap();
        drop(s);
        let path = dir.path().join(BURSTS_DIR).join(INDEX_FILE);
        let before = std::fs::read(&path).unwrap();
        // Opening reads: the pin stands, the index is untouched (a one-shot's open).
        let s = two_budgets(dir.path(), u64::MAX, w * 2);
        assert!(s.get(&slice.id).unwrap().pinned);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // The owner lets the trial go, the operator's pin stays, and the index says so.
        assert_eq!(s.unpin_trials().unwrap(), 1);
        assert!(!s.get(&slice.id).unwrap().pinned);
        assert!(s.get(&operator.id).unwrap().pinned);
        assert_eq!(s.trial_room(), w * 2);
        assert_eq!(s.unpin_trials().unwrap(), 0);
        let index: Vec<CaptureRecord> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let rec = index.iter().find(|r| r.id == slice.id).unwrap();
        assert!(!rec.pinned, "{rec:?}");
    }

    #[test]
    fn pinned_trial_bytes_count_only_the_slices_a_choose_holds() {
        let dir = tempfile::tempdir().unwrap();
        let s = two_budgets(dir.path(), u64::MAX, u64::MAX);
        let loose = s.write(trial_capture(t(0)), &samples()).unwrap();
        let operator = s.write(new_capture(t(1)), &samples()).unwrap();
        assert_eq!(s.pinned_trial_bytes(), 0);
        let a = held_trial(&s, t(2));
        s.pin(&operator.id).unwrap();
        assert_eq!(s.pinned_trial_bytes(), a.bytes);
        let b = held_trial(&s, t(3));
        assert_eq!(s.pinned_trial_bytes(), a.bytes + b.bytes);
        s.unpin_trial(&a.id).unwrap();
        assert_eq!(s.pinned_trial_bytes(), b.bytes);
        // A keeping pin on a trial slice is the operator's, not a choose's hold.
        s.pin(&loose.id).unwrap();
        assert_eq!(s.pinned_trial_bytes(), b.bytes);
    }

    #[test]
    fn a_held_trial_slice_claimed_by_a_pin_gives_its_bytes_back_to_the_trial_quota() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), u64::MAX, w * 2);
        let slice = held_trial(&s, t(0));
        assert_eq!(s.trial_room(), w);
        // An accept or the operator keeps it: the slice is theirs, held by no choose.
        s.pin(&slice.id).unwrap();
        assert_eq!(s.trial_room(), w * 2);
        assert!(s.reserve_trial(w * 2).is_some());
        // The choose lets go: the keeping pin stays, and the room with it.
        s.unpin_trial(&slice.id).unwrap();
        assert!(s.get(&slice.id).unwrap().pinned);
        assert_eq!(s.trial_room(), w * 2);
        // And after a reopen and the owner's start.
        drop(s);
        let s = two_budgets(dir.path(), u64::MAX, w * 2);
        assert_eq!(s.unpin_trials().unwrap(), 0);
        assert!(s.get(&slice.id).unwrap().pinned);
        assert_eq!(s.trial_room(), w * 2);
        assert_eq!(s.pinned_trial_bytes(), 0);
    }

    #[test]
    fn operator_captures_never_expire_a_trial() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), w, w);
        let trial = s.write(trial_capture(t(0)), &samples()).unwrap();
        let a = s.write(new_capture(t(1)), &samples()).unwrap();
        let b = s.write(new_capture(t(2)), &samples()).unwrap();
        assert!(s.get(&trial.id).is_some());
        assert!(s.get(&a.id).is_none() && s.get(&b.id).is_some());
    }

    fn training() -> Value {
        serde_json::json!({"sources": [], "settled": {"row": "dmr_decode", "step": 2}})
    }

    #[test]
    fn annotate_an_unknown_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        assert_eq!(
            s.annotate("nope", training()),
            Err(StoreError::Unknown("nope".into()))
        );
    }

    #[test]
    fn an_annotation_survives_a_reopen_and_a_rebuilt_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let rec = s.write(trial_capture(t(0)), &samples()).unwrap();
        s.annotate(&rec.id, training()).unwrap();
        drop(s);
        let back = store(dir.path(), u64::MAX);
        assert_eq!(back.get(&rec.id).unwrap().training, Some(training()));
        drop(back);
        // An unreadable index is rebuilt from the metas.
        std::fs::write(dir.path().join(BURSTS_DIR).join(INDEX_FILE), b"not json").unwrap();
        let rebuilt = store(dir.path(), u64::MAX);
        let r = rebuilt.get(&rec.id).unwrap();
        assert_eq!(r.training, Some(training()));
        assert!(r.trial);
    }

    #[test]
    fn a_failed_annotate_keeps_the_previous_record() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let rec = s.write(trial_capture(t(0)), &samples()).unwrap();
        s.annotate(&rec.id, training()).unwrap();
        // A directory where the index's temp file goes makes its write fail.
        let tmp = dir
            .path()
            .join(BURSTS_DIR)
            .join(format!("{INDEX_FILE}.tmp"));
        std::fs::create_dir(&tmp).unwrap();
        let other = serde_json::json!({"settled": {"row": "other"}});
        assert!(matches!(s.annotate(&rec.id, other), Err(StoreError::Io(_))));
        assert_eq!(s.get(&rec.id).unwrap().training, Some(training()));
        let meta: Value = serde_json::from_slice(&std::fs::read(&rec.meta_path).unwrap()).unwrap();
        assert_eq!(meta["annotations"][0]["zeta:training"], training());
    }

    #[test]
    fn an_annotated_trial_still_expires_under_the_trial_quota() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), w * 10, w);
        let a = s.write(trial_capture(t(0)), &samples()).unwrap();
        s.annotate(&a.id, training()).unwrap();
        assert!(!s.get(&a.id).unwrap().pinned);
        // The quota holds one: the next trial takes the annotated one's place.
        let b = s.write(trial_capture(t(1)), &samples()).unwrap();
        assert!(s.get(&a.id).is_none() && !a.data_path.exists());
        assert!(s.get(&b.id).is_some());
        // An annotated trial counts: the older one goes when it is the newest.
        s.annotate(&b.id, training()).unwrap();
        let c = s.write(trial_capture(t(2)), &samples()).unwrap();
        assert!(s.get(&b.id).is_none() && s.get(&c.id).is_some());
    }

    #[test]
    fn a_pinned_trial_counts_against_neither_budget() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = two_budgets(dir.path(), w, w);
        let pinned = s.write(trial_capture(t(0)), &samples()).unwrap();
        s.pin(&pinned.id).unwrap();
        let next = s.write(trial_capture(t(1)), &samples()).unwrap();
        let op = s.write(new_capture(t(2)), &samples()).unwrap();
        for r in [&pinned, &next, &op] {
            assert!(s.get(&r.id).is_some());
        }
    }

    #[test]
    fn a_store_not_applying_the_policy_never_expires_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = BurstStore::open(
            dir.path(),
            BurstPolicy {
                keep_bytes: w,
                keep_days: 7,
                trial_keep_bytes: w,
                expire_at_open: false,
                artefacts_keep_bytes: u64::MAX,
                artefacts_expire_at_open: false,
            },
        )
        .unwrap();
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        let c = s.write(trial_capture(t(2)), &samples()).unwrap();
        let d = s.write(trial_capture(t(3)), &samples()).unwrap();
        for r in [&a, &b, &c, &d] {
            assert!(s.get(&r.id).is_some(), "{} expired", r.id);
        }
    }

    #[test]
    fn a_trial_flag_is_always_written_to_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = two_budgets(dir.path(), u64::MAX, u64::MAX);
        s.write(new_capture(t(0)), &samples()).unwrap();
        let index: Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(index[0]["trial"], false);
    }

    #[test]
    fn a_trial_flag_and_a_file_centre_survive_a_rebuilt_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = two_budgets(dir.path(), u64::MAX, u64::MAX);
        let rec = s
            .write(
                NewCapture {
                    file_center_hz: Some(Hz(145_000_000)),
                    ..trial_capture(t(0))
                },
                &samples(),
            )
            .unwrap();
        let meta: Value = serde_json::from_slice(&std::fs::read(&rec.meta_path).unwrap()).unwrap();
        assert_eq!(meta["captures"][0]["core:frequency"], 145_000_000);
        assert_eq!(rec.center_hz, Hz(144_800_000));
        drop(s);
        std::fs::write(dir.path().join(BURSTS_DIR).join(INDEX_FILE), b"x").unwrap();
        let s = two_budgets(dir.path(), u64::MAX, u64::MAX);
        let back = s.get(&rec.id).unwrap();
        assert!(back.trial);
        assert_eq!(back.center_hz, Hz(144_800_000));
    }

    #[test]
    fn expire_never_removes_a_pinned_capture() {
        let dir = tempfile::tempdir().unwrap();
        let w = WINDOW as u64 * 8;
        let s = store(dir.path(), w);
        let first = s.write(new_capture(t(0)), &samples()).unwrap();
        s.pin(&first.id).unwrap();
        let _second = s.write(new_capture(t(1)), &samples()).unwrap();
        let third = s.write(new_capture(t(2)), &samples()).unwrap();
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [third.id.clone(), first.id.clone()]);
        assert_eq!(
            s.delete(&first.id),
            Err(StoreError::Pinned(first.id.clone()))
        );
        assert_eq!(s.pin("nope"), Err(StoreError::Unknown("nope".into())));
    }

    #[test]
    fn expire_by_age_uses_keep_days() {
        let dir = tempfile::tempdir().unwrap();
        let (old, fresh) = {
            let s = store(dir.path(), u64::MAX);
            let old = s.write(new_capture(t(0)), &samples()).unwrap();
            let fresh = s.write(new_capture(t(1)), &samples()).unwrap();
            (old, fresh)
        };
        // Written 8 days ago (an older index without `written_ns` ages from `start_ns`).
        let path = dir.path().join(BURSTS_DIR).join(INDEX_FILE);
        let mut index: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for r in &mut index {
            if r["id"] == old.id.as_str() {
                r.as_object_mut().unwrap().remove("written_ns");
                r["start_ns"] = (now_ns() - 8 * NS_PER_DAY).into();
            }
        }
        std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
        let s = store(dir.path(), u64::MAX);
        assert_eq!(s.expire(), std::slice::from_ref(&old.id));
        assert!(!old.data_path.exists());
        assert_eq!(s.list(), std::slice::from_ref(&fresh));
        assert!(s.expire().is_empty());
    }

    #[test]
    fn a_window_of_an_old_recording_ages_from_its_writing() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let rec = s.write(new_capture(0), &samples()).unwrap();
        assert_eq!(s.get(&rec.id), Some(rec));
    }

    #[test]
    fn the_index_survives_reopen_and_a_missing_data_file_drops_its_record() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = {
            let s = store(dir.path(), u64::MAX);
            let a = s.write(new_capture(t(0)), &samples()).unwrap();
            let b = s.write(new_capture(t(1)), &samples()).unwrap();
            s.pin(&a.id).unwrap();
            (a, b)
        };
        let s = store(dir.path(), u64::MAX);
        let list = s.list();
        assert_eq!(list.len(), 2);
        assert!(list[1].pinned);
        assert_eq!(list[1].id, a.id);
        std::fs::remove_file(&b.data_path).unwrap();
        drop(s);
        let s = store(dir.path(), u64::MAX);
        let ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, std::slice::from_ref(&a.id));
        // The drop was written back: a third open reads the same.
        let index: Vec<CaptureRecord> = serde_json::from_slice(
            &std::fs::read(dir.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn a_write_never_expires_the_record_it_just_wrote() {
        let dir = tempfile::tempdir().unwrap();
        // The budget is smaller than one window.
        let s = store(dir.path(), 8);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        assert!(a.data_path.is_file() && a.meta_path.is_file());
        assert_eq!(s.get(&a.id), Some(a.clone()));
        // The next write expires the older one, never itself.
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        assert!(!a.data_path.exists());
        assert_eq!(s.list(), std::slice::from_ref(&b));
    }

    #[test]
    fn an_unreadable_index_is_moved_aside_and_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = {
            let s = store(dir.path(), u64::MAX);
            let mut n = new_capture(t(0));
            n.signal = Some(serde_json::json!({"snr_db": 12.0}));
            n.watch = Some(JobId("w".into()));
            (
                s.write(n, &samples()).unwrap(),
                s.write(new_capture(t(1)), &samples()).unwrap(),
            )
        };
        let bursts = dir.path().join(BURSTS_DIR);
        std::fs::write(bursts.join(INDEX_FILE), b"{ not json").unwrap();
        let s = store(dir.path(), u64::MAX);
        let mut got = s.list();
        got.sort_by(|x, y| x.id.cmp(&y.id));
        let mut want = vec![a, b];
        want.sort_by(|x, y| x.id.cmp(&y.id));
        for (g, w) in got.iter().zip(&want) {
            let mut w = w.clone();
            w.written_ns = g.written_ns;
            assert_eq!(g, &w);
        }
        assert_eq!(got.len(), 2);
        let aside = std::fs::read_dir(&bursts)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("index.json.broken-")
            })
            .count();
        assert_eq!(aside, 1);
        // The rebuilt index was written: a reopen reads it without moving anything aside.
        drop(s);
        assert_eq!(store(dir.path(), u64::MAX).list().len(), 2);
    }

    /// A store with the keep limit of one window, so a second unpinned one expires.
    fn tight(dir: &Path) -> Arc<BurstStore> {
        store(dir, WINDOW as u64 * 8)
    }

    fn break_index(dir: &Path) {
        std::fs::write(dir.join(BURSTS_DIR).join(INDEX_FILE), b"not json").unwrap();
    }

    /// Remove the pin record from a meta, as a capture written before it has it.
    fn strip_pin_record(meta: &Path) {
        write_meta_annotation(meta, PIN_KEY, None).unwrap();
    }

    #[test]
    fn a_rebuilt_index_keeps_a_pin_and_expiry_spares_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let pinned = s.write(new_capture(t(0)), &samples()).unwrap();
        s.write(new_capture(t(1)), &samples()).unwrap();
        s.write(new_capture(t(2)), &samples()).unwrap();
        s.pin(&pinned.id).unwrap();
        drop(s);
        break_index(dir.path());
        let s = tight(dir.path());
        // Two unpinned windows exceed the limit: one goes, the pinned oldest does not.
        assert_eq!(s.expire().len(), 1);
        let kept = s
            .get(&pinned.id)
            .expect("the pinned capture is still there");
        assert!(kept.pinned);
        // The rebuild was written, so a plain reopen sees the pin too.
        drop(s);
        assert!(tight(dir.path()).get(&pinned.id).unwrap().pinned);
    }

    #[test]
    fn unpin_is_recorded_in_the_meta_too() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.pin(&a.id).unwrap();
        s.unpin(&a.id).unwrap();
        drop(s);
        break_index(dir.path());
        assert!(!tight(dir.path()).get(&a.id).unwrap().pinned);
    }

    #[test]
    fn a_rebuild_over_metas_without_pin_records_expires_nothing_in_that_open() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        strip_pin_record(&a.meta_path);
        strip_pin_record(&b.meta_path);
        drop(s);
        break_index(dir.path());
        let s = tight(dir.path());
        assert!(s.expire().is_empty());
        assert_eq!(s.list().len(), 2);
        // The next expiry is the policy's again.
        assert_eq!(s.expire().len(), 1);
    }

    #[test]
    fn a_good_index_writes_the_missing_pin_records() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.write(new_capture(t(1)), &samples()).unwrap();
        s.pin(&a.id).unwrap();
        strip_pin_record(&a.meta_path);
        drop(s);
        let s = tight(dir.path());
        assert!(meta_pin(&a.meta_path) == Some(true));
        drop(s);
        break_index(dir.path());
        let s = tight(dir.path());
        assert!(s.get(&a.id).unwrap().pinned);
        assert!(s.expire().is_empty());
        assert!(s.get(&a.id).is_some());
    }

    #[test]
    fn a_read_only_open_writes_no_pin_record() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        strip_pin_record(&a.meta_path);
        drop(s);
        let before = std::fs::read(&a.meta_path).unwrap();
        let r = BurstStore::open_read_only(dir.path(), BurstPolicy::default());
        assert!(r.expire().is_empty());
        assert_eq!(std::fs::read(&a.meta_path).unwrap(), before);
    }

    #[test]
    fn a_deleted_index_is_rebuilt_and_a_pin_survives_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let pinned = s.write(new_capture(t(0)), &samples()).unwrap();
        s.write(new_capture(t(1)), &samples()).unwrap();
        s.write(new_capture(t(2)), &samples()).unwrap();
        s.pin(&pinned.id).unwrap();
        drop(s);
        std::fs::remove_file(dir.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap();
        let s = tight(dir.path());
        assert_eq!(s.list().len(), 3);
        assert_eq!(s.expire().len(), 1);
        assert!(s.get(&pinned.id).unwrap().pinned);
    }

    #[test]
    fn a_fresh_directory_opens_empty_and_writes_no_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        assert!(s.list().is_empty());
        assert!(!dir.path().join(BURSTS_DIR).join(INDEX_FILE).exists());
    }

    #[test]
    fn a_writable_open_corrects_a_record_that_disagrees_with_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.write(new_capture(t(1)), &samples()).unwrap();
        s.write(new_capture(t(2)), &samples()).unwrap();
        s.pin(&a.id).unwrap();
        // The record says false while the index says pinned.
        write_meta_annotation(&a.meta_path, PIN_KEY, Some(&Value::Bool(false))).unwrap();
        drop(s);
        drop(tight(dir.path()));
        assert_eq!(meta_pin(&a.meta_path), Some(true));
        break_index(dir.path());
        let s = tight(dir.path());
        assert_eq!(s.expire().len(), 1);
        assert!(s.get(&a.id).unwrap().pinned);
    }

    #[test]
    fn a_trial_capture_records_a_pin_only_when_it_is_not_the_choose() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = held_trial(&s, t(0));
        // The choose's pin is not recorded.
        assert_eq!(meta_pin(&a.meta_path), Some(false));
        // An accept's or the operator's is, and the reconcile at open agrees.
        s.pin(&a.id).unwrap();
        assert_eq!(meta_pin(&a.meta_path), Some(true));
        s.unpin(&a.id).unwrap();
        assert_eq!(meta_pin(&a.meta_path), Some(false));
        s.pin(&a.id).unwrap();
        drop(s);
        drop(tight(dir.path()));
        assert_eq!(meta_pin(&a.meta_path), Some(true));
    }

    /// A store over `state` keeping unpinned samples in `volatile`, with no budget.
    fn split(state: &Path, volatile: &Path) -> Arc<BurstStore> {
        BurstStore::open_in(
            state,
            Some(volatile),
            BurstPolicy {
                keep_bytes: u64::MAX,
                keep_days: 7,
                trial_keep_bytes: u64::MAX,
                expire_at_open: true,
                artefacts_keep_bytes: u64::MAX,
                artefacts_expire_at_open: false,
            },
        )
        .unwrap()
    }

    /// Two temp dirs: the state directory and the volatile one (a tmpfs on a real host).
    fn two_dirs() -> (tempfile::TempDir, tempfile::TempDir) {
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    #[test]
    fn an_unpinned_capture_keeps_its_samples_in_the_volatile_dir_and_its_meta_in_the_state_dir() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let bursts = state.path().join(BURSTS_DIR);
        assert_eq!(a.store, CaptureStore::Volatile);
        assert_eq!(a.data_path, vol.path().join(format!("{}.sigmf-data", a.id)));
        assert_eq!(a.meta_path, bursts.join(format!("{}.sigmf-meta", a.id)));
        assert!(a.data_path.is_file() && a.meta_path.is_file());
        assert!(!bursts.join(format!("{}.sigmf-data", a.id)).exists());
        assert_eq!(a.read().unwrap().1, samples());
        // The index says so, and names the volatile directory for a read-only open.
        let index: Value =
            serde_json::from_slice(&std::fs::read(bursts.join(INDEX_FILE)).unwrap()).unwrap();
        assert_eq!(index[0]["store"], "volatile");
        assert_eq!(
            std::fs::read_to_string(bursts.join(VOLATILE_DIR_FILE)).unwrap(),
            vol.path().to_str().unwrap()
        );
        // A trial slice's samples go there too, and its `choose`'s pin keeps them there.
        let held = held_trial(&s, t(1));
        assert_eq!(held.store, CaptureStore::Volatile);
        assert!(held.data_path.starts_with(vol.path()));
        s.unpin_trial(&held.id).unwrap();
        assert!(s.get(&held.id).unwrap().data_path.starts_with(vol.path()));
    }

    #[test]
    fn with_no_volatile_dir_nothing_changes_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        assert_eq!(a.store, CaptureStore::State);
        let bursts = dir.path().join(BURSTS_DIR);
        assert_eq!(
            names(&bursts),
            [
                format!("{}.sigmf-data", a.id),
                format!("{}.sigmf-meta", a.id),
                INDEX_FILE.to_string()
            ]
        );
        let index = std::fs::read_to_string(bursts.join(INDEX_FILE)).unwrap();
        assert!(index.contains("\"store\":\"state\""), "{index}");
        // A record from before the field reads as the state directory's.
        let v: Value = serde_json::from_str(&index).unwrap();
        let mut old = v[0].clone();
        old.as_object_mut().unwrap().remove("store");
        let r: CaptureRecord = serde_json::from_value(old).unwrap();
        assert_eq!(r.store, CaptureStore::State);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_volatile_dir_is_made_private_and_an_existing_one_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        // A missing `a/b`: both directories it makes are private to the account.
        let made = root.path().join("a").join("b");
        drop(split(state.path(), &made));
        assert_eq!(mode(&root.path().join("a")), 0o700);
        assert_eq!(mode(&made), 0o700);
        // A directory that exists keeps its mode.
        let existing = root.path().join("shared");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        drop(split(state.path(), &existing));
        assert_eq!(mode(&existing), 0o755);
    }

    #[test]
    fn a_pin_moves_the_samples_and_a_lost_volatile_dir_drops_only_the_unpinned() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let kept = s.write(new_capture(t(0)), &samples()).unwrap();
        let lost = s.write(new_capture(t(1)), &samples()).unwrap();
        let claimed = held_trial(&s, t(2));
        s.pin(&kept.id).unwrap();
        s.pin(&claimed.id).unwrap();
        let bursts = state.path().join(BURSTS_DIR);
        for id in [&kept.id, &claimed.id] {
            let r = s.get(id).unwrap();
            assert_eq!(r.store, CaptureStore::State);
            assert!(r.pinned);
            assert_eq!(r.data_path, bursts.join(format!("{id}.sigmf-data")));
            assert_eq!(r.read().unwrap().1, samples());
            assert!(!vol.path().join(format!("{id}.sigmf-data")).exists());
        }
        // An unpin leaves the samples where they are.
        s.unpin(&claimed.id).unwrap();
        assert_eq!(s.get(&claimed.id).unwrap().store, CaptureStore::State);
        assert!(s.get(&claimed.id).unwrap().data_path.is_file());
        drop(s);

        // A reboot empties the tmpfs (the open makes the directory again).
        let vol_path = vol.path().to_path_buf();
        std::fs::remove_dir_all(&vol_path).unwrap();
        let s = split(state.path(), &vol_path);
        assert!(vol_path.is_dir());
        let mut ids: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        ids.sort();
        let mut want = vec![kept.id.clone(), claimed.id.clone()];
        want.sort();
        assert_eq!(ids, want);
        assert_eq!(s.get(&kept.id).unwrap().read().unwrap().1, samples());
        // The lost capture's meta goes with its record, and the index is rewritten.
        assert!(!lost.meta_path.exists());
        drop(s);
        let s = split(state.path(), &vol_path);
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn a_pin_whose_copy_fails_leaves_the_capture_volatile_unpinned_and_readable() {
        use std::os::unix::fs::PermissionsExt;
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let bursts = state.path().join(BURSTS_DIR);
        let before = names(&bursts);
        let mode = std::fs::metadata(&bursts).unwrap().permissions().mode();
        std::fs::set_permissions(&bursts, std::fs::Permissions::from_mode(0o555)).unwrap();
        // A privileged user writes regardless: nothing to show then.
        let privileged = std::fs::File::create(bursts.join("probe")).is_ok();
        let result = s.pin(&a.id);
        std::fs::set_permissions(&bursts, std::fs::Permissions::from_mode(mode)).unwrap();
        if privileged {
            return;
        }
        assert!(matches!(result, Err(StoreError::Io(_))), "{result:?}");
        let r = s.get(&a.id).unwrap();
        assert!(!r.pinned);
        assert_eq!(r.store, CaptureStore::Volatile);
        assert_eq!(r.read().unwrap().1, samples());
        assert_eq!(names(&bursts), before);
        assert_eq!(meta_pin(&r.meta_path), Some(false));
        // Once the directory is writable again the pin goes through.
        s.pin(&a.id).unwrap();
        assert_eq!(s.get(&a.id).unwrap().store, CaptureStore::State);
    }

    #[test]
    fn a_move_leaves_the_capture_unpinned_in_the_state_dir() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.move_to_state(&a.id).unwrap();
        let bursts = state.path().join(BURSTS_DIR);
        let r = s.get(&a.id).unwrap();
        assert_eq!(r.store, CaptureStore::State);
        assert!(!r.pinned);
        assert_eq!(meta_pin(&r.meta_path), Some(false));
        assert_eq!(r.data_path, bursts.join(format!("{}.sigmf-data", a.id)));
        assert_eq!(r.read().unwrap().1, samples());
        assert!(!a.data_path.exists());
        assert!(!names(&bursts).iter().any(|n| n.contains(MOVING)));
        // The index says so: a reopen finds it there, still unpinned.
        drop(s);
        let s = split(state.path(), vol.path());
        let r = s.get(&a.id).unwrap();
        assert_eq!(r.store, CaptureStore::State);
        assert!(!r.pinned);
        // A second move does nothing.
        s.move_to_state(&a.id).unwrap();
        assert_eq!(s.get(&a.id).unwrap().read().unwrap().1, samples());
    }

    #[test]
    fn a_pin_after_a_move_copies_nothing() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.move_to_state(&a.id).unwrap();
        let copied = Arc::new(AtomicBool::new(false));
        let seen = copied.clone();
        STAGING.with_borrow_mut(|h| {
            *h = Some(Box::new(move || seen.store(true, Ordering::SeqCst)));
        });
        s.pin(&a.id).unwrap();
        let fired = copied.load(Ordering::SeqCst);
        STAGING.with_borrow_mut(|h| *h = None);
        assert!(!fired, "the pin copied the samples again");
        let r = s.get(&a.id).unwrap();
        assert!(r.pinned);
        assert_eq!(r.store, CaptureStore::State);
        assert_eq!(meta_pin(&r.meta_path), Some(true));
        assert_eq!(r.read().unwrap().1, samples());
    }

    #[test]
    fn a_capture_gone_before_its_move_is_unknown() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let unknown = |r: &Result<(), StoreError>| matches!(r, Err(StoreError::Unknown(_)));
        // Deleted, its volatile file with its record, before the move looks.
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        s.delete(&a.id).unwrap();
        assert!(!a.data_path.exists());
        let r = s.move_to_state(&a.id);
        assert!(unknown(&r), "{r:?}");
        // Deleted after the move found its record, as its copy starts.
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        let (other, id) = (s.clone(), b.id.clone());
        STAGING.with_borrow_mut(|h| *h = Some(Box::new(move || drop(other.delete(&id)))));
        let r = s.move_to_state(&b.id);
        assert!(unknown(&r), "{r:?}");
        // Its volatile file gone, the record left alone.
        let c = s.write(new_capture(t(2)), &samples()).unwrap();
        std::fs::remove_file(&c.data_path).unwrap();
        let r = s.move_to_state(&c.id);
        assert!(unknown(&r), "{r:?}");
        let bursts = state.path().join(BURSTS_DIR);
        assert!(!names(&bursts).iter().any(|n| n.contains(MOVING)));
    }

    #[test]
    fn a_move_cut_short_after_its_rename_keeps_the_whole_copy_in_the_state_dir() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        // The copy was renamed into place, then the node stopped before the index said so;
        // a partial copy of another move is left beside it.
        let bursts = state.path().join(BURSTS_DIR);
        std::fs::copy(&a.data_path, bursts.join(format!("{}.sigmf-data", a.id))).unwrap();
        std::fs::write(
            bursts.join(format!("{}.sigmf-data.moving-x", a.id)),
            b"part",
        )
        .unwrap();
        let s = split(state.path(), vol.path());
        let r = s.get(&a.id).unwrap();
        assert_eq!(r.store, CaptureStore::State);
        assert_eq!(r.data_path, bursts.join(format!("{}.sigmf-data", a.id)));
        assert_eq!(r.read().unwrap().1, samples());
        assert!(!a.data_path.exists());
        assert!(
            !bursts
                .join(format!("{}.sigmf-data.moving-x", a.id))
                .exists()
        );
    }

    #[test]
    fn an_index_rewritten_without_the_field_still_knows_its_volatile_samples() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        // An older binary rewrote the index without `store`.
        let index = state.path().join(BURSTS_DIR).join(INDEX_FILE);
        let mut v: Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        v[0].as_object_mut().unwrap().remove("store");
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        let s = split(state.path(), vol.path());
        assert_eq!(s.get(&a.id).unwrap().store, CaptureStore::Volatile);
    }

    #[test]
    fn a_read_only_open_finds_volatile_samples_through_volatile_dir() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let gone = s.write(new_capture(t(1)), &samples()).unwrap();
        drop(s);
        std::fs::remove_file(&gone.data_path).unwrap();
        let bursts = state.path().join(BURSTS_DIR);
        let before = names(&bursts);
        // No flag: the path comes from `volatile-dir`. A record whose samples this process
        // cannot see is listed as it is, and nothing is removed.
        let r = BurstStore::open_read_only(state.path(), BurstPolicy::default());
        assert_eq!(r.list().len(), 2);
        assert_eq!(r.get(&a.id).unwrap().read().unwrap().1, samples());
        assert_eq!(r.get(&gone.id).unwrap().store, CaptureStore::Volatile);
        assert_eq!(names(&bursts), before);
        // An index it cannot read is listed from the metas, the samples found the same way.
        let index = make_index_unreadable(state.path());
        let r = BurstStore::open_read_only(state.path(), BurstPolicy::default());
        let found = r.get(&a.id).unwrap();
        assert_eq!(found.store, CaptureStore::Volatile);
        assert_eq!(found.read().unwrap().1, samples());
        assert!(index.is_dir());
    }

    #[test]
    fn a_rebuilt_index_finds_volatile_samples() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        std::fs::remove_file(state.path().join(BURSTS_DIR).join(INDEX_FILE)).unwrap();
        let s = split(state.path(), vol.path());
        let r = s.get(&a.id).unwrap();
        assert_eq!(r.store, CaptureStore::Volatile);
        assert_eq!(r.read().unwrap().1, samples());
    }

    #[test]
    fn delete_and_expiry_remove_volatile_samples_from_the_volatile_dir() {
        let (state, vol) = two_dirs();
        let s = split(state.path(), vol.path());
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        let b = s.write(new_capture(t(1)), &samples()).unwrap();
        s.delete(&a.id).unwrap();
        assert!(!a.data_path.exists() && !a.meta_path.exists());
        drop(s);
        let s = BurstStore::open_in(
            state.path(),
            Some(vol.path()),
            BurstPolicy {
                keep_bytes: 0,
                ..BurstPolicy::default()
            },
        )
        .unwrap();
        assert_eq!(s.expire(), std::slice::from_ref(&b.id));
        assert!(!b.data_path.exists() && !b.meta_path.exists());
    }

    /// `path` spelled relative to the current directory (no `cd`: tests share the process).
    fn relative(path: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        let up = cwd.components().count() - 1;
        let mut rel: PathBuf = std::iter::repeat_n("..", up).collect();
        rel.push(path.strip_prefix("/").unwrap());
        rel
    }

    /// A volatile directory that is the state directory's `bursts/` under another
    /// spelling is refused at open, naming both, and what the store held stays whole.
    fn refused_and_whole(state: &Path, volatile: &Path) {
        let s = store(state, u64::MAX);
        let a = s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        for _ in 0..2 {
            let err = match BurstStore::open_in(state, Some(volatile), BurstPolicy::default()) {
                Ok(_) => panic!("a volatile directory inside the state directory was accepted"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains("outside the state directory"), "{err}");
            assert!(err.contains(&volatile.display().to_string()), "{err}");
            assert!(err.contains(&state.display().to_string()), "{err}");
        }
        let s = store(state, u64::MAX);
        assert_eq!(s.get(&a.id).unwrap().read().unwrap().1, samples());
    }

    #[test]
    fn a_volatile_dir_that_is_bursts_under_another_spelling_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        // A relative state directory, and the absolute path of its `bursts/`.
        let state = relative(dir.path());
        refused_and_whole(&state, &dir.path().join(BURSTS_DIR));
        // The state directory itself, and a directory inside it, are refused too.
        refused_and_whole(&state, dir.path());
        refused_and_whole(&state, &dir.path().join("inside"));
    }

    #[test]
    fn a_volatile_dir_that_is_bursts_through_a_symlink_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join(BURSTS_DIR)).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(state.join(BURSTS_DIR), &alias).unwrap();
        refused_and_whole(&state, &alias);
    }

    #[test]
    fn a_superseded_volatile_file_that_is_the_kept_copy_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let bursts = dir.path().join(BURSTS_DIR);
        std::fs::create_dir_all(&bursts).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&bursts, &alias).unwrap();
        let s = store(dir.path(), u64::MAX);
        let mut r = s.write(new_capture(t(0)), &samples()).unwrap();
        drop(s);
        // A record naming the samples through the alias as volatile: one file, two names.
        r.data_path = alias.join(format!("{}.sigmf-data", r.id));
        r.store = CaptureStore::Volatile;
        let (_, superseded) = locate(&bursts, Some(&alias), &mut r);
        if let Some(p) = superseded {
            std::fs::remove_file(p).unwrap();
        }
        assert_eq!(r.read().unwrap().1, samples());
        assert!(same_file(
            &r.data_path,
            &alias.join(format!("{}.sigmf-data", r.id))
        ));
    }
}
