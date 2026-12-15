//! The artefact store: the files a program writes under its run's output directory
//! (`$out_dir`), moved in whole once they are settled and kept under
//! `state_dir/artefacts/` as `<id>.<ext>`, with an `index.json` of one
//! [`ArtefactRecord`] each — a picture a decoder drew of a pass, a program's product
//! file. The store names what it keeps by the record's id: the record's `file` is the
//! program's own name for the file (its path under the output directory, `/` between
//! parts), a label only, never a path the store opens.
//!
//! The store keeps within a [`BurstPolicy`] of its own ([`artefact_policy`]:
//! [`ARTEFACTS_KEEP_BYTES`], 1 GiB, from `--artefacts-keep-bytes`) with the burst
//! store's `keep_days`, the records stored longest ago going first. A process that
//! does not own the state directory (a one-shot beside `zeta serve`) opens the store
//! read-only ([`ArtefactStore::open_read_only`]): it reads the index as serve last
//! wrote it and changes nothing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bursts::BurstPolicy;
use crate::modes::Access;
use crate::types::{Hz, JobId, Timestamp};

/// The store's directory under the state directory.
pub const ARTEFACTS_DIR: &str = "artefacts";
/// The bytes the store keeps by default: 1 GiB (`--artefacts-keep-bytes`).
pub const ARTEFACTS_KEEP_BYTES: u64 = 1 << 30;
/// How long a file must be unchanged before the sweep takes it, in milliseconds; the
/// block's `artefacts.settle_ms` default.
pub const ARTEFACT_SETTLE_MS: u64 = 2000;
/// The most one file may be, in bytes; the block's `artefacts.max_bytes` default.
pub const ARTEFACT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const INDEX_FILE: &str = "index.json";
const NS_PER_DAY: u64 = 86_400 * 1_000_000_000;

/// Why a read-only store refuses a change.
const READ_ONLY: &str = "the artefact store is read-only: another process owns the state directory";

/// The artefact store's policy beside the burst store's: its own byte budget with the
/// burst store's `keep_days` and expiry gate.
pub fn artefact_policy(burst: BurstPolicy) -> BurstPolicy {
    BurstPolicy {
        keep_bytes: burst.artefacts_keep_bytes,
        ..burst
    }
}

/// One stored file: a record in the store's index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtefactRecord {
    /// A fresh ULID; the file kept is `<dir>/<id>.<ext>`, the extension of `file`.
    pub id: String,
    /// The job whose program wrote the file.
    pub job: JobId,
    /// The row the job ran (`modes_list`'s `modes`); `null` for a job of no row.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    pub mode: Option<String>,
    /// The handler that ran (`modes_list`'s `handlers`); `null` for a job of no row.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    pub handler: Option<String>,
    /// The radio's centre the job ran at.
    pub center_hz: Hz,
    /// The program's name for the file: its path under its output directory, `/`
    /// between parts (`picture.png`, `MSU-MR/MSU-MR-1.png`). A label only: the store
    /// names what it keeps by the id.
    pub file: String,
    /// `image/png`, `image/jpeg`, `application/json` or `application/cbor`, from the
    /// file's extension.
    pub media_type: String,
    /// When the file was stored. An index written before the field's rename
    /// (`time`) reads the same.
    #[serde(alias = "time")]
    pub time_ns: Timestamp,
    pub bytes: u64,
    /// The row's access.
    #[schemars(required, schema_with = "crate::modes::nullable_enum::<Access>")]
    pub access: Option<Access>,
    #[serde(skip)]
    #[schemars(skip)]
    pub path: PathBuf,
}

/// What a program wrote under its output directory, before it is stored.
#[derive(Clone, Debug, PartialEq)]
pub struct NewArtefact {
    pub job: JobId,
    /// The row the job ran, when its kind is a row.
    pub mode: Option<String>,
    /// The handler that ran; `None` for a job of no handler.
    pub handler: Option<String>,
    pub center_hz: Hz,
    /// The program's name for the file (see [`ArtefactRecord::file`]).
    pub file: String,
    pub access: Option<Access>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ArtefactError {
    #[error("unknown artefact {0}")]
    Unknown(String),
    #[error("io: {0}")]
    Io(String),
    #[error("{READ_ONLY}")]
    ReadOnly,
    #[error("a restricted row stores no artefacts")]
    Restricted,
    #[error("{0} bytes over the {1}-byte artefact budget")]
    Budget(u64, u64),
    #[error("{0}")]
    File(String),
}

/// The records of `index.json` under `dir`, each parsed alone: one that fails
/// to parse is skipped with a note, not the whole index read as empty. The
/// flag says the index was read whole: `false` for a malformed file or a record
/// that would not parse, so nothing is removed on a partial read's word. A
/// missing index reads as empty and whole.
fn read_index(dir: &Path) -> (Vec<ArtefactRecord>, bool) {
    let raw = match std::fs::read(dir.join(INDEX_FILE)) {
        // No index at all: the store has never been written, so there is
        // nothing a whole read could list and nothing to protect.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), true),
        // Any other read failure is not an empty index: it is no read at all,
        // and nothing may be removed on its word.
        Err(e) => {
            eprintln!("zeta: artefacts: index unreadable ({e}); listed as empty, no file removed");
            return (Vec::new(), false);
        }
        Ok(b) => b,
    };
    let rows: Vec<serde_json::Value> = match serde_json::from_slice(&raw) {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("zeta: artefacts: index unreadable ({e}); listed as empty, no file removed");
            return (Vec::new(), false);
        }
    };
    let mut whole = true;
    let records = rows
        .into_iter()
        .filter_map(|row| match serde_json::from_value(row) {
            Ok(r) => Some(r),
            Err(e) => {
                whole = false;
                eprintln!("zeta: artefacts: a record unreadable, skipped ({e})");
                None
            }
        })
        .collect();
    (records, whole)
}

/// Whether this process owns the state directory: `serve.lock` names its pid, as
/// only `zeta serve` writes it, for the whole of its life. Only that process may
/// remove a file no record names (see [`ArtefactStore::open`]); a one-shot takes
/// no lock and sweeps nothing.
fn holds_lock(state_dir: &Path) -> bool {
    std::fs::read_to_string(state_dir.join("serve.lock"))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .is_some_and(|pid| pid == std::process::id())
}

/// The store: the directory and its index, every change written through.
pub struct ArtefactStore {
    dir: PathBuf,
    policy: BurstPolicy,
    index: Mutex<Vec<ArtefactRecord>>,
    /// Opened by [`ArtefactStore::open_read_only`]: nothing is written.
    read_only: bool,
}

impl ArtefactStore {
    /// Open (making it if missing) `state_dir/artefacts`, reading `index.json`. A
    /// record whose file is gone is dropped. A store file no record names (a crash
    /// between the move in and the index write) is removed — but only by the
    /// process that holds the state directory's `serve.lock` for its life, and only
    /// after the index was read whole, so a one-shot's snapshot or a malformed index
    /// cannot delete a live file. Nothing is expired here.
    pub fn open(state_dir: &Path, policy: BurstPolicy) -> std::io::Result<Arc<Self>> {
        let dir = state_dir.join(ARTEFACTS_DIR);
        std::fs::create_dir_all(&dir)?;
        let (read, index_ok) = read_index(&dir);
        // The owner holds `serve.lock` for the whole read-index-then-unlink
        // sequence (see `holds_lock`), and only a whole index may be acted on:
        // a one-shot's stale snapshot, or an index that did not parse, must not
        // unlink a file the serving node may have just stored.
        let sweep = index_ok && holds_lock(state_dir);
        // The trash of a delete that did not finish — its record gone from the
        // index, its unlink failed — goes now. One whose record is still
        // listed is recovered below.
        if sweep {
            let listed: std::collections::HashSet<&str> =
                read.iter().map(|r| r.id.as_str()).collect();
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if let Some(id) = trash_id(&entry.file_name().to_string_lossy())
                    && !listed.contains(id)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let mut kept = Vec::new();
        for mut r in read {
            match stored_path(&dir, &r.id, &r.file) {
                Ok(path) => r.path = path,
                Err(e) => {
                    eprintln!("zeta: artefacts: {e}");
                    continue;
                }
            }
            // A crash between the trash rename and the index write: the record
            // is still listed, its file at its trash name, so the delete never
            // committed. The file goes back to its stored name.
            if !r.path.is_file() && std::fs::rename(trash_path(&r.path), &r.path).is_ok() {
                eprintln!(
                    "zeta: artefacts: record {}: its delete never committed; the file is put back",
                    r.id
                );
            }
            if r.path.is_file() {
                kept.push(r);
            }
        }
        // The file of a move in whose index write never came — the crash between
        // them — is no record's: it is removed now, or it would be kept, expired
        // and listed by nothing. Only the store's own naming is touched.
        if sweep {
            let named: std::collections::HashSet<&str> = kept
                .iter()
                .filter_map(|r| r.path.file_name().and_then(|n| n.to_str()))
                .collect();
            let mut orphans = 0;
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if stored_id(name).is_some()
                    && !named.contains(name)
                    && entry.file_type().is_ok_and(|k| k.is_file())
                    && std::fs::remove_file(entry.path()).is_ok()
                {
                    orphans += 1;
                }
            }
            if orphans > 0 {
                eprintln!("zeta: artefacts: {orphans} file(s) no record names; removed");
            }
        }
        Ok(Arc::new(Self {
            dir,
            policy,
            index: Mutex::new(kept),
            read_only: false,
        }))
    }

    /// Open `state_dir/artefacts` read-only, for a process that does not own the state
    /// directory while another (`zeta serve`) writes it: the index is read as it is,
    /// and no file, index or directory is made, rewritten or trimmed. A missing or
    /// unreadable index reads as empty. `add`, `delete` and `expire` change nothing.
    pub fn open_read_only(state_dir: &Path, policy: BurstPolicy) -> Arc<Self> {
        let dir = state_dir.join(ARTEFACTS_DIR);
        let mut index = Vec::new();
        for mut r in read_index(&dir).0 {
            match stored_path(&dir, &r.id, &r.file) {
                Ok(path) => r.path = path,
                Err(e) => {
                    eprintln!("zeta: artefacts: {e}");
                    continue;
                }
            }
            index.push(r);
        }
        Arc::new(Self {
            dir,
            policy,
            index: Mutex::new(index),
            read_only: true,
        })
    }

    /// The store's directory, `state_dir/artefacts`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every record, in the order they were stored.
    pub fn list(&self) -> Vec<ArtefactRecord> {
        self.index.lock().unwrap().clone()
    }

    /// The record `id`.
    pub fn get(&self, id: &str) -> Option<ArtefactRecord> {
        self.index
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    /// Move the file `path` (a whole file under a run's output directory) into the
    /// store as `new`, then expire. A file over the whole budget is refused whole
    /// rather than kept over it, and its line says so. A restricted row's file is
    /// refused at the store too (ruling 7), so a later path cannot store one by
    /// mistake.
    pub fn add(&self, new: NewArtefact, path: &Path) -> Result<ArtefactRecord, ArtefactError> {
        if self.read_only {
            return Err(ArtefactError::ReadOnly);
        }
        if new.access == Some(Access::Restricted) {
            return Err(ArtefactError::Restricted);
        }
        let media_type = check_file(&new.file)?;
        let bytes = std::fs::metadata(path)
            .map_err(|e| ArtefactError::Io(e.to_string()))?
            .len();
        if bytes > self.policy.keep_bytes {
            return Err(ArtefactError::Budget(bytes, self.policy.keep_bytes));
        }
        let id = ulid::Ulid::generate().to_string();
        let stored = stored_path(&self.dir, &id, &new.file)?;
        let bytes = move_in(path, &stored).map_err(|e| ArtefactError::Io(e.to_string()))?;
        let record = ArtefactRecord {
            id: id.clone(),
            job: new.job,
            mode: new.mode,
            handler: new.handler,
            center_hz: new.center_hz,
            file: new.file.clone(),
            media_type: media_type.clone(),
            time_ns: Timestamp(now_ns()),
            bytes,
            access: new.access,
            path: stored,
        };
        let mut index = self.index.lock().unwrap();
        index.push(record.clone());
        if let Err(e) = self.persist(&index) {
            index.pop();
            // The file is not in the index: put it back where it came from, whole.
            // A failed index write must not destroy a program's product.
            if std::fs::rename(&record.path, path).is_err() {
                let _ = std::fs::copy(&record.path, path);
            }
            return Err(ArtefactError::Io(e.to_string()));
        }
        drop(index);
        self.expire();
        Ok(record)
    }

    /// Remove the artefact `id` and its file. The delete is atomic in effect:
    /// the stored file is renamed to a hidden trash name (a leading `.`) beside
    /// itself first, the index is written without the record, and only then is
    /// the trash unlinked. An index write that fails renames the file back and
    /// keeps the record, so a listed record always has its file; a trash file
    /// an unlink left is swept at the next open.
    pub fn delete(&self, id: &str) -> Result<ArtefactRecord, ArtefactError> {
        if self.read_only {
            return Err(ArtefactError::ReadOnly);
        }
        let mut index = self.index.lock().unwrap();
        let Some(i) = index.iter().position(|r| r.id == id) else {
            return Err(ArtefactError::Unknown(id.into()));
        };
        let rec = index[i].clone();
        let trash = trash_path(&rec.path);
        match std::fs::rename(&rec.path, &trash) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ArtefactError::Io(e.to_string())),
        }
        index.remove(i);
        if let Err(e) = self.persist(&index) {
            index.insert(i, rec.clone());
            // The file goes back beside the record: a listed record always has
            // its file.
            if let Err(e) = std::fs::rename(&trash, &rec.path) {
                eprintln!("zeta: artefacts: {id}: file not put back ({e})");
            }
            return Err(ArtefactError::Io(e.to_string()));
        }
        // The record is gone from the index: the trash goes too. An unlink
        // that fails is only noted; the next open sweeps what is left.
        if let Err(e) = std::fs::remove_file(&trash)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("zeta: artefacts: {id}: trash not removed ({e}); swept at the next open");
        }
        Ok(rec)
    }

    /// Apply the policy: the records stored longest ago go until the bytes held
    /// fit `keep_bytes` (the store ends empty before it holds over its budget;
    /// no record is an exception to it), then every record stored longer than
    /// `keep_days` ago. Returns the ids removed; a read-only store removes none.
    pub fn expire(&self) -> Vec<String> {
        if self.read_only {
            return Vec::new();
        }
        let mut index = self.index.lock().unwrap();
        let mut order: Vec<usize> = (0..index.len()).collect();
        order.sort_by_key(|&i| (index[i].time_ns.0, index[i].id.clone()));
        let mut total: u64 = index.iter().map(|r| r.bytes).sum();
        let mut gone = vec![false; index.len()];
        for &i in &order {
            if total <= self.policy.keep_bytes {
                break;
            }
            gone[i] = true;
            total -= index[i].bytes;
        }
        let cutoff =
            now_ns().saturating_sub(u64::from(self.policy.keep_days).saturating_mul(NS_PER_DAY));
        for (i, r) in index.iter().enumerate() {
            if r.time_ns.0 < cutoff {
                gone[i] = true;
            }
        }
        if !gone.contains(&true) {
            return Vec::new();
        }
        let all = std::mem::take(&mut *index);
        let (removed, kept): (Vec<_>, Vec<_>) =
            all.into_iter().enumerate().partition(|(i, _)| gone[*i]);
        let removed: Vec<ArtefactRecord> = removed.into_iter().map(|(_, r)| r).collect();
        let kept: Vec<ArtefactRecord> = kept.into_iter().map(|(_, r)| r).collect();
        if self.persist(&kept).is_err() {
            *index = kept.into_iter().chain(removed).collect();
            return Vec::new();
        }
        *index = kept;
        removed
            .iter()
            .map(|r| {
                let _ = std::fs::remove_file(&r.path);
                r.id.clone()
            })
            .collect()
    }

    /// Write `index` to `index.json` atomically (a temp file, then a rename).
    fn persist(&self, index: &[ArtefactRecord]) -> std::io::Result<()> {
        if self.read_only {
            return Err(std::io::Error::other(READ_ONLY));
        }
        let json = serde_json::to_vec(index)?;
        let tmp = self.dir.join(format!("{INDEX_FILE}.tmp"));
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, self.dir.join(INDEX_FILE))
    }
}

/// The extension of `file`, the part after the last `.` of its last `/`-part.
fn ext(file: &str) -> String {
    file.rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map_or_else(String::new, |(_, e)| e.to_string())
}

/// A ULID: 26 Crockford base32 characters (the digits and the letters minus `I`,
/// `L`, `O` and `U`), the first from `0` to `7` (it holds the 128-bit value's top
/// two bits, so 26 characters carry the whole value). The store names what it
/// keeps by one, so an index written by hand cannot name a file outside the
/// store's directory through a record's id.
fn is_ulid(id: &str) -> bool {
    let mut bytes = id.bytes();
    let first = bytes.next();
    id.len() == 26
        && matches!(first, Some(b'0'..=b'7'))
        && bytes.all(|b| {
            matches!(
                b,
                b'0'..=b'9'
                    | b'A'..=b'H'
                    | b'J'
                    | b'K'
                    | b'M'
                    | b'N'
                    | b'P'..=b'T'
                    | b'V'..=b'Z'
            )
        })
}

/// The stored file of the record `id` with the label `file`:
/// `<dir>/<id>.<extension of file>`, or the reason that names no file of the
/// store's own — a record whose id is not a ULID, or whose label's extension
/// the store does not keep, names nothing the store may open, delete or serve.
/// The one place a path is built from a record, so no path leaves the directory.
fn stored_path(dir: &Path, id: &str, file: &str) -> Result<PathBuf, ArtefactError> {
    if !is_ulid(id) {
        return Err(ArtefactError::File(format!(
            "record {id}: its id is not a ULID"
        )));
    }
    let e = ext(file);
    if !matches!(e.as_str(), "png" | "jpg" | "jpeg" | "json" | "cbor") {
        return Err(ArtefactError::File(format!(
            "record {id}: .{e} is not a stored extension"
        )));
    }
    Ok(dir.join(format!("{id}.{e}")))
}

/// The trash name of a stored file: the same directory, hidden (a leading
/// `.`), the stored name with `.deleting` after it.
fn trash_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.deleting"))
}

/// The id a trash file's name (`.<id>.<ext>.deleting`) holds, or `None` when
/// the name is not one the store writes: a ULID and an extension the store
/// keeps.
fn trash_id(name: &str) -> Option<&str> {
    let rest = name.strip_prefix('.')?.strip_suffix(".deleting")?;
    let (id, e) = rest.split_once('.')?;
    (is_ulid(id) && matches!(e, "png" | "jpg" | "jpeg" | "json" | "cbor")).then_some(id)
}

/// The id a stored file's name (`<ulid>.<ext>`) holds, or `None` when the name
/// is not one the store writes: a ULID and an extension the store keeps.
fn stored_id(name: &str) -> Option<&str> {
    let (id, e) = name.split_once('.')?;
    (is_ulid(id) && matches!(e, "png" | "jpg" | "jpeg" | "json" | "cbor")).then_some(id)
}

/// Check `file` as the program's label for what it wrote, and give its media type:
/// each of its `/`-separated parts must be a non-empty name but `.` or `..`, with no
/// control character, the whole no more than 255 bytes, and its extension one the
/// store knows (`png`, `jpg`, `jpeg`, `json`, `cbor`).
fn check_file(file: &str) -> Result<String, ArtefactError> {
    if file.is_empty() {
        return Err(ArtefactError::File(
            "names no file: one to four `/`-separated parts".into(),
        ));
    }
    if file.len() > 255 {
        return Err(ArtefactError::File(format!(
            "{} bytes: a file names at most 255",
            file.len()
        )));
    }
    if file.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ArtefactError::File("holds a control character".into()));
    }
    for part in file.split('/') {
        if part.is_empty() {
            return Err(ArtefactError::File("holds an empty part".into()));
        }
        if part == "." || part == ".." {
            return Err(ArtefactError::File(format!("a part is {part:?}")));
        }
    }
    let media = match ext(file).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "json" => "application/json",
        "cbor" => "application/cbor",
        other => {
            return Err(ArtefactError::File(format!(
                ".{other} is not a known extension"
            )));
        }
    };
    Ok(media.into())
}

/// Move `from` to `to`: a rename, or a copy and remove across file systems. The size
/// of what landed at `to`.
fn move_in(from: &Path, to: &Path) -> std::io::Result<u64> {
    if !std::fs::metadata(from).is_ok_and(|m| m.is_file()) {
        return Err(std::io::Error::other("not a regular file"));
    }
    if std::fs::rename(from, to).is_ok() {
        return std::fs::metadata(to).map(|m| m.len());
    }
    let bytes = std::fs::copy(from, to)?;
    let _ = std::fs::remove_file(from);
    Ok(bytes)
}

/// One `artefacts.patterns` entry: a path of one to four parts, each a glob over one
/// name. A `*` matches any run of characters but `/` (a `*` never crosses a `/` and
/// there is no `**`); every other character is literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    parts: Vec<String>,
}

impl Pattern {
    /// Parse `pattern`, refusing what no file under an output directory is named by:
    /// an empty pattern, a leading `/`, an empty part, a part of `.` or `..`, a part
    /// holding a control character, a `**`, or more than four parts.
    pub fn parse(pattern: &str) -> Result<Self, String> {
        if pattern.is_empty() {
            return Err("names no file: one to four `/`-separated parts".into());
        }
        if pattern.len() > 255 {
            return Err(format!(
                "{} bytes: a pattern names at most 255",
                pattern.len()
            ));
        }
        if pattern.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err("holds a control character".into());
        }
        let parts: Vec<String> = pattern.split('/').map(String::from).collect();
        if parts.len() > 4 {
            return Err(format!("has {} parts: at most four", parts.len()));
        }
        for part in &parts {
            if part.is_empty() {
                return Err("holds an empty part".into());
            }
            if part == "." || part == ".." {
                return Err(format!("a part is {part:?}"));
            }
            if part.contains("**") {
                return Err("a `*` never crosses a `/` (there is no `**`)".into());
            }
        }
        Ok(Self { parts })
    }

    /// Whether `file`, a program's label (a path under its output directory, `/`
    /// between parts), matches: as many parts as the pattern, each matching its part.
    pub fn matches(&self, file: &str) -> bool {
        let parts: Vec<&str> = file.split('/').collect();
        parts.len() == self.parts.len() && parts.iter().zip(&self.parts).all(|(f, p)| glob(p, f))
    }

    /// The pattern's part for a directory at `depth` under the output directory (0
    /// for the first), to test a directory's name against before entering it: a
    /// directory is worth entering only when the pattern reaches files beneath.
    pub fn dir_part(&self, depth: usize) -> Option<&str> {
        (depth + 1 < self.parts.len())
            .then(|| self.parts.get(depth).map(String::as_str))
            .flatten()
    }
}

/// Whether `name` matches the glob `pattern` over one name (no `/` in either).
fn glob(pattern: &str, name: &str) -> bool {
    let Some((head, tail)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(rest) = name.strip_prefix(head) else {
        return false;
    };
    // A `*` matches any run of characters (or none); the rest may match from any
    // point past the head.
    if tail.is_empty() {
        return true;
    }
    for (at, _) in rest.char_indices() {
        if glob(tail, &rest[at..]) {
            return true;
        }
    }
    false
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// Set the record `id`'s `time_ns` to `days` ago, so an expiry test can age it.
#[cfg(test)]
fn age(store: &ArtefactStore, id: &str, days: u64) {
    let now = now_ns();
    let mut index = store.index.lock().unwrap();
    let r = index.iter_mut().find(|r| r.id == id).unwrap();
    r.time_ns = Timestamp(now - days * NS_PER_DAY);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A whole `file`-labelled file of `body` bytes, kept in a scratch directory
    /// that outlives the test's use of it.
    fn scratch(file: &str, body: usize) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file.replace('/', "_"));
        std::fs::write(&path, vec![7u8; body]).unwrap();
        (dir, path)
    }

    fn new(file: &str) -> NewArtefact {
        NewArtefact {
            job: JobId("job-1".into()),
            mode: Some("apt_decode".into()),
            handler: Some("onair".into()),
            center_hz: Hz(137_100_000),
            file: file.into(),
            access: None,
        }
    }

    fn store(dir: &Path, keep_bytes: u64) -> Arc<ArtefactStore> {
        ArtefactStore::open(
            dir,
            BurstPolicy {
                keep_bytes,
                ..BurstPolicy::default()
            },
        )
        .unwrap()
    }

    /// Take the state directory's ownership for this process, as `zeta serve` does
    /// for its whole life: the store removes what no record names only for the
    /// process `serve.lock` names.
    fn own(state: &Path) {
        std::fs::write(state.join("serve.lock"), std::process::id().to_string()).unwrap();
    }

    /// A file is moved in whole, listed with the program's own name for it and its
    /// media type, kept under the store's directory as the record's id, and deleted
    /// with its record.
    #[test]
    fn a_file_is_moved_in_listed_and_deleted() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 300);
        let r = s.add(new("picture.png"), &path).unwrap();
        assert!(!path.exists(), "moved in");
        assert_eq!(
            (
                r.job.clone(),
                r.mode.clone(),
                r.handler.clone(),
                r.center_hz,
                r.file.clone(),
                r.media_type.clone(),
                r.bytes
            ),
            (
                JobId("job-1".into()),
                Some("apt_decode".to_string()),
                Some("onair".to_string()),
                Hz(137_100_000),
                "picture.png".to_string(),
                "image/png".to_string(),
                300
            )
        );
        let name = r.path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, format!("{}.png", r.id));
        assert!(r.path.starts_with(s.dir()));
        assert_eq!(s.list(), vec![r.clone()]);
        assert_eq!(s.get(&r.id), Some(r.clone()));
        assert_eq!(s.delete(&r.id).unwrap(), r);
        assert!(s.list().is_empty());
        assert!(!r.path.exists(), "the file goes with the record");
        drop(held);
    }

    /// A multi-part label is kept as given: two files of one base name in two
    /// directories are two records.
    #[test]
    fn a_multi_part_label_is_kept_as_given() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, a) = scratch("a.png", 10);
        let (held2, b) = scratch("b.png", 20);
        let ra = s.add(new("MSU-MR/MSU-MR-1.png"), &a).unwrap();
        let rb = s.add(new("MSU-MR (Filled)/MSU-MR-1.png"), &b).unwrap();
        assert_eq!(ra.file, "MSU-MR/MSU-MR-1.png");
        assert_eq!(rb.file, "MSU-MR (Filled)/MSU-MR-1.png");
        assert_ne!(ra.id, rb.id);
        assert_ne!(ra.path, rb.path);
        let files: Vec<String> = s.list().into_iter().map(|r| r.file).collect();
        assert_eq!(
            files,
            ["MSU-MR/MSU-MR-1.png", "MSU-MR (Filled)/MSU-MR-1.png"]
        );
        drop((held, held2));
    }

    /// The store never opens the label: a bad one is refused without moving the file.
    #[test]
    fn a_bad_file_label_is_refused_untouched() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 5);
        for file in [
            "",
            "b.png/",
            "a//b.png",
            "../b.png",
            "a/../b.png",
            "./b.png",
            "a/./b.png",
            "\u{7}.png",
            "a\nb.png",
        ] {
            let e = s.add(new(file), &path).unwrap_err();
            assert!(matches!(e, ArtefactError::File(_)), "{file:?}: {e}");
        }
        // The whole label is at most 255 bytes.
        let long = format!("{}.png", "a".repeat(300));
        assert!(matches!(
            s.add(new(&long), &path).unwrap_err(),
            ArtefactError::File(_)
        ));
        assert!(path.exists(), "the file is not moved by a refusal");
        assert!(s.list().is_empty());
        drop(held);
    }

    /// Only the extensions the store knows are taken, with their media types.
    #[test]
    fn an_unknown_extension_is_refused() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        for (name, media) in [
            ("p.png", "image/png"),
            ("p.jpg", "image/jpeg"),
            ("p.jpeg", "image/jpeg"),
            ("p.json", "application/json"),
            ("p.cbor", "application/cbor"),
        ] {
            let (held, path) = scratch("x", 5);
            let r = s.add(new(name), &path).unwrap();
            assert_eq!(r.media_type, media, "{name}");
            drop(held);
        }
        for name in ["p.txt", "p", "p.PNG"] {
            let (held, path) = scratch("x", 5);
            let e = s.add(new(name), &path).unwrap_err();
            assert!(matches!(e, ArtefactError::File(_)), "{name}: {e}");
            assert!(path.exists(), "{name}: not moved");
            drop(held);
        }
    }

    /// A restricted row's file is refused at the store (ruling 7): a later path
    /// cannot store one by mistake.
    #[test]
    fn a_restricted_add_is_refused() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 5);
        let e = s
            .add(
                NewArtefact {
                    access: Some(Access::Restricted),
                    ..new("x.png")
                },
                &path,
            )
            .unwrap_err();
        assert_eq!(e, ArtefactError::Restricted);
        assert!(path.exists());
        assert!(s.list().is_empty());
        drop(held);
    }

    /// The budget evicts the record stored longest ago; the newest file stays however
    /// big, and one record is the atom.
    #[test]
    fn the_budget_evicts_the_oldest() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), 25);
        let mut ids = Vec::new();
        for i in 0..3 {
            let (held, path) = scratch("x.png", 10);
            ids.push(s.add(new(&format!("{i}.png")), &path).unwrap().id);
            drop(held);
        }
        // Three records of 10 bytes: two fit the 25-byte budget, the third's add took
        // the oldest.
        let left: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(left, [ids[1].clone(), ids[2].clone()]);
        // The total held is at most the budget, with no exception for the newest
        // record: a budget below what one record holds empties the store.
        let held: u64 = s.list().iter().map(|r| r.bytes).sum();
        assert_eq!(held, 20);
        let tight = store(state.path(), 1);
        assert_eq!(tight.expire(), [ids[1].clone(), ids[2].clone()]);
        assert!(tight.list().is_empty(), "one record stayed over the budget");
        for id in &ids[1..=2] {
            assert!(
                !state
                    .path()
                    .join(ARTEFACTS_DIR)
                    .join(format!("{}.png", id))
                    .exists(),
                "the evicted record's file is deleted"
            );
        }
    }

    /// A file over the whole budget is refused whole, not moved in and kept over
    /// it: it stays where it was, and its line says why.
    #[test]
    fn a_file_over_the_whole_budget_is_refused() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), 100);
        let (held, path) = scratch("over.png", 101);
        let e = s.add(new("over.png"), &path).unwrap_err();
        assert!(e.to_string().contains("budget"), "{e}");
        assert!(path.exists(), "the file was moved from where it was");
        assert!(s.list().is_empty());
        // One at the budget is kept: the budget is the bound, not the bound less
        // a byte.
        let (held2, at) = scratch("fit.png", 100);
        s.add(new("fit.png"), &at).unwrap();
        assert_eq!(s.list().len(), 1);
        drop((held, held2));
    }

    /// A failed index write does not destroy the file: it is put back where it
    /// came from, whole.
    #[test]
    fn a_failed_index_write_puts_the_file_back() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("back.png", 10);
        // `index.json.tmp` as a directory: the atomic write fails as it would on
        // a full disk or a wedged file system.
        std::fs::create_dir(
            state
                .path()
                .join(ARTEFACTS_DIR)
                .join(format!("{INDEX_FILE}.tmp")),
        )
        .unwrap();
        let e = s.add(new("back.png"), &path).unwrap_err();
        assert!(matches!(e, ArtefactError::Io(_)), "{e}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            vec![7u8; 10],
            "the file is whole, back where it was"
        );
        assert!(s.list().is_empty());
        drop(held);
    }

    /// `keep_days` ages a record however many bytes it holds.
    #[test]
    fn keep_days_ages_a_record() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        age(&s, &r.id, u64::from(BurstPolicy::default().keep_days) + 1);
        assert_eq!(s.expire(), vec![r.id.clone()]);
        assert!(s.list().is_empty());
        assert!(
            !state
                .path()
                .join(ARTEFACTS_DIR)
                .join(format!("{}.png", r.id))
                .exists(),
            "the aged record's file is deleted"
        );
        drop(held);
    }

    /// A read-only open changes nothing: `add`, `delete` and `expire` are refused,
    /// and the index is neither rewritten nor trimmed.
    #[test]
    fn a_read_only_open_refuses_writes_and_touches_nothing() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        let before = std::fs::read(&index).unwrap();
        let ro = ArtefactStore::open_read_only(
            state.path(),
            BurstPolicy {
                keep_bytes: 0,
                keep_days: 0,
                ..BurstPolicy::default()
            },
        );
        assert_eq!(ro.list(), vec![r.clone()]);
        let (held2, other) = scratch("y.png", 4);
        assert_eq!(ro.add(new("y.png"), &other), Err(ArtefactError::ReadOnly));
        assert_eq!(ro.delete(&r.id), Err(ArtefactError::ReadOnly));
        assert!(ro.expire().is_empty());
        assert_eq!(std::fs::read(&index).unwrap(), before, "index unchanged");
        drop(held2);
    }

    /// A record whose file is gone is dropped at open.
    #[test]
    fn an_entry_whose_file_is_gone_is_dropped_at_open() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let mut ids = Vec::new();
        for i in 0..2 {
            let (held, path) = scratch("x.png", 10);
            ids.push(s.add(new(&format!("{i}.png")), &path).unwrap().id);
            drop(held);
        }
        drop(s);
        let gone = state
            .path()
            .join(ARTEFACTS_DIR)
            .join(format!("{}.png", ids[1]));
        std::fs::remove_file(&gone).unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let left: Vec<String> = s.list().into_iter().map(|r| r.id).collect();
        assert_eq!(left, [ids[0].clone()]);
    }

    /// A store file no record names — a crash between the move in and the index
    /// write — is removed at the next open by the state directory's owner. Only
    /// the store's own naming is touched: a name with another extension, a name
    /// that is not a ULID, a file beside the store and the index stay.
    #[test]
    fn an_orphaned_stored_file_is_removed_at_open() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        let dir = state.path().join(ARTEFACTS_DIR);
        let orphan = dir.join("01ARZ3NDEKTSV4RRFFQ69G5FAV.png");
        std::fs::write(&orphan, b"orphan").unwrap();
        let not_stored_ext = dir.join("01ARZ3NDEKTSV4RRFFQ69G5FAW.txt");
        std::fs::write(&not_stored_ext, b"text").unwrap();
        let not_ulid = dir.join("not-a-ulid.png");
        std::fs::write(&not_ulid, b"other").unwrap();
        let beside = state.path().join("beside.png");
        std::fs::write(&beside, b"beside").unwrap();
        own(state.path());
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), vec![r.clone()], "the named record is kept");
        assert!(!orphan.exists(), "the orphan is removed");
        assert!(not_stored_ext.exists(), "not the store's extension");
        assert!(not_ulid.exists(), "not a ULID");
        assert!(beside.exists(), "not in the store's directory");
        assert_eq!(
            s.list()[0].bytes,
            10,
            "the orphan's bytes are not the record's"
        );
    }

    /// A store opened by a process that does not hold the state directory's lock
    /// removes nothing, even when its index is an old, whole snapshot that names
    /// no file: a live serve may be writing one between the read and the unlink,
    /// so the lock rule makes that race impossible — the owner holds `serve.lock`
    /// for the whole read-index-then-unlink sequence.
    #[test]
    fn a_store_that_does_not_hold_the_lock_removes_no_file() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        // A reader's stale snapshot: the index read before serve wrote the file.
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        std::fs::write(&index, b"[]").unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert!(s.list().is_empty(), "the snapshot names no record");
        assert!(
            r.path.is_file(),
            "a process without the lock removed a file a live index may name"
        );
        // Another process's lock is not ours either.
        std::fs::write(state.path().join("serve.lock"), "4194305").unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert!(s.list().is_empty());
        assert!(r.path.is_file(), "another process's lock is not this one's");
    }

    /// A malformed index removes nothing, even by the owner: its word is not a
    /// whole read, and a record that cannot be parsed is no reason to unlink the
    /// file it may have named.
    #[test]
    fn a_malformed_index_removes_nothing() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        own(state.path());
        let dir = state.path().join(ARTEFACTS_DIR);
        let index = dir.join(INDEX_FILE);
        std::fs::write(&index, b"not json").unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert!(s.list().is_empty());
        assert!(r.path.is_file(), "a malformed index removed a stored file");
        // One unreadable record among good ones is a partial read too: the file
        // its id would name is kept, though the whole record cannot be read.
        let partial = dir.join("01BADF00D00000000000000000.png");
        std::fs::write(&partial, b"partial").unwrap();
        let good = serde_json::to_value(&r).unwrap();
        let mut v = serde_json::json!([good, {
            "id": "01BADF00D00000000000000000",
            "job": "j",
            "mode": null,
            "handler": null,
            "center_hz": 0,
            "file": "x.png",
            "media_type": "image/png",
            "time_ns": 1,
            "bytes": "many",
            "access": null,
        }]);
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), vec![r.clone()], "the good record is listed");
        assert!(r.path.is_file(), "a partial index removed a stored file");
        assert!(partial.is_file(), "a partial index removed a file");
        v.as_array_mut().unwrap().pop();
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        // The whole index removes what no record names, as it should.
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), vec![r]);
        assert!(
            !partial.exists(),
            "the owner's sweep removes a valid orphan"
        );
    }

    /// An index that cannot be read at all — here its name is a directory — is
    /// not an empty index: even the owner removes nothing on it.
    #[test]
    fn an_unreadable_index_removes_nothing() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        own(state.path());
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert!(s.list().is_empty());
        assert!(
            r.path.is_file(),
            "an unreadable index removed a stored file"
        );
    }

    /// A name whose first character is outside a ULID's valid range (`Z` is 31
    /// in Crockford base32; the first character holds the top two bits, 0–7) is
    /// no store name, so it is kept even by the owner's sweep.
    #[test]
    fn a_name_outside_the_ulid_range_is_kept() {
        assert!(!is_ulid("Z1ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(is_ulid("71ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(is_ulid("01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let r = s.add(new("x.png"), &path).unwrap();
        drop((s, held));
        let dir = state.path().join(ARTEFACTS_DIR);
        let out_of_range = dir.join("Z1ARZ3NDEKTSV4RRFFQ69G5FAV.png");
        std::fs::write(&out_of_range, b"kept").unwrap();
        let orphan = dir.join("01ARZ3NDEKTSV4RRFFQ69G5FAV.png");
        std::fs::write(&orphan, b"orphan").unwrap();
        own(state.path());
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), vec![r]);
        assert!(out_of_range.exists(), "a Z-prefixed name is no ULID");
        assert!(!orphan.exists(), "the valid-ULID orphan is removed");
    }

    /// A hand-written index cannot name a file outside the store's directory: a
    /// record whose id is not a ULID (26 Crockford base32 characters), or whose
    /// label's extension the store does not keep, names no file of the store's own
    /// and is skipped at open, the good record kept.
    #[test]
    fn a_hand_written_index_naming_a_file_outside_the_store_is_skipped() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("x.png", 10);
        let good = s.add(new("picture.png"), &path).unwrap();
        drop((s, held));
        // Two files a record's id or extension could reach: one beside the
        // store (`../secret.png` from inside it), one in it under an id no
        // record has. Both records are skipped, each its own failing check:
        // the first's id is not a ULID, the second's label ends `.txt`.
        std::fs::write(state.path().join("secret.png"), b"first secret").unwrap();
        let bad_id = state
            .path()
            .join(ARTEFACTS_DIR)
            .join("01BADAB1ED0000000000000000.txt");
        std::fs::write(&bad_id, b"second secret").unwrap();
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        let mut v =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&index).unwrap()).unwrap();
        v.as_array_mut().unwrap().push(serde_json::json!({
            "id": "../secret",
            "job": "j",
            "mode": null,
            "handler": null,
            "center_hz": 0,
            "file": "picture.png",
            "media_type": "image/png",
            "time_ns": 1,
            "bytes": 12,
            "access": null,
        }));
        v.as_array_mut().unwrap().push(serde_json::json!({
            "id": "01BADAB1ED0000000000000000",
            "job": "j",
            "mode": null,
            "handler": null,
            "center_hz": 0,
            "file": "picture.txt",
            "media_type": "text/plain",
            "time_ns": 1,
            "bytes": 13,
            "access": null,
        }));
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        // The second record's id is a valid ULID, so the reason it is skipped
        // is its label's extension, and the note says so.
        assert!(matches!(
            stored_path(&state.path().join(ARTEFACTS_DIR), "01BADAB1ED0000000000000000", "picture.txt"),
            Err(ArtefactError::File(why)) if why.contains("txt")
        ));
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(
            s.list(),
            vec![good],
            "a hand-written record naming a file outside the store is skipped"
        );
    }

    /// A delete whose unlink fails (here: the store's directory is read-only)
    /// reports the error and keeps the record, so a retry can still find it.
    #[test]
    fn a_delete_whose_unlink_fails_keeps_the_record() {
        use std::os::unix::fs::PermissionsExt;
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("kept.png", 10);
        let r = s.add(new("kept.png"), &path).unwrap();
        drop(held);
        let dir = state.path().join(ARTEFACTS_DIR);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let e = s.delete(&r.id);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let e = e.unwrap_err();
        assert!(matches!(e, ArtefactError::Io(_)), "{e}");
        assert_eq!(s.get(&r.id), Some(r.clone()), "kept for a retry");
        assert!(r.path.is_file(), "the file stays with the record");
        assert_eq!(s.delete(&r.id).unwrap(), r, "the retry works");
        assert!(!r.path.exists());
    }

    /// An unlink failure that is not the file being gone — here the stored file
    /// replaced by a directory — no longer blocks the delete: the rename moves
    /// the directory aside, and the unlink after the index write is only
    /// noted, its trash swept at the next open.
    #[test]
    fn a_directory_in_place_of_a_stored_file_does_not_block_its_delete() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("kept.png", 10);
        let r = s.add(new("kept.png"), &path).unwrap();
        drop(held);
        std::fs::remove_file(&r.path).unwrap();
        std::fs::create_dir(&r.path).unwrap();
        assert_eq!(s.delete(&r.id).unwrap(), r);
        assert!(s.list().is_empty(), "the record is gone");
        std::fs::remove_dir_all(trash_path(&r.path)).unwrap();
    }

    /// A trash file left by a delete that did not finish — its record gone
    /// from the index, its unlink failed — is swept at the next open. One
    /// whose record is still listed is recovered: a crash between the trash
    /// rename and the index write, so the delete never committed — the file
    /// is renamed back to its stored name and the record kept.
    #[test]
    fn leftover_trash_is_swept_or_recovered_at_open() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let mut rs = Vec::new();
        for i in 0..2 {
            let (held, path) = scratch("x.png", 10);
            rs.push(s.add(new(&format!("{i}.png")), &path).unwrap());
            drop(held);
        }
        drop(s);
        // The delete of `rs[0]` wrote its index but not its unlink; the delete
        // of `rs[1]` crashed between the trash rename and the index write, its
        // record kept.
        std::fs::rename(&rs[0].path, trash_path(&rs[0].path)).unwrap();
        std::fs::rename(&rs[1].path, trash_path(&rs[1].path)).unwrap();
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        v.as_array_mut()
            .unwrap()
            .retain(|r| r["id"] != serde_json::json!(rs[0].id));
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        own(state.path());
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert!(
            !trash_path(&rs[0].path).exists(),
            "its record gone from the index"
        );
        assert!(!rs[0].path.exists(), "its delete finished");
        // The crash is recovered: the record is listed, and the file is back
        // at its stored path.
        assert_eq!(s.get(&rs[1].id), Some(rs[1].clone()), "the record is kept");
        assert_eq!(s.list(), vec![rs[1].clone()]);
        assert!(!trash_path(&rs[1].path).exists(), "the trash is gone");
        assert_eq!(
            std::fs::read(&rs[1].path).unwrap(),
            vec![7u8; 10],
            "the file is whole, at its stored path"
        );
    }

    /// A delete whose index write fails (`index.json.tmp` as a directory: the
    /// atomic write fails as on a full disk) keeps the record and its file,
    /// whole, so a retry can still find both.
    #[test]
    fn a_delete_whose_index_write_fails_keeps_the_file() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("kept.png", 10);
        let r = s.add(new("kept.png"), &path).unwrap();
        drop(held);
        std::fs::create_dir(
            state
                .path()
                .join(ARTEFACTS_DIR)
                .join(format!("{INDEX_FILE}.tmp")),
        )
        .unwrap();
        let e = s.delete(&r.id);
        std::fs::remove_dir(
            state
                .path()
                .join(ARTEFACTS_DIR)
                .join(format!("{INDEX_FILE}.tmp")),
        )
        .unwrap();
        let e = e.unwrap_err();
        assert!(matches!(e, ArtefactError::Io(_)), "{e}");
        assert_eq!(s.get(&r.id), Some(r.clone()), "kept for a retry");
        assert_eq!(
            std::fs::read(&r.path).unwrap(),
            vec![7u8; 10],
            "the file is whole, where it was"
        );
        assert_eq!(s.delete(&r.id).unwrap(), r, "the retry works");
        assert!(!r.path.exists());
    }

    /// An index written before the field's rename (`time` for `time_ns`) still
    /// loads: the old name reads as the new one.
    #[test]
    fn an_index_written_with_the_old_time_name_loads() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let (held, path) = scratch("old.png", 10);
        let r = s.add(new("old.png"), &path).unwrap();
        drop((s, held));
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        let mut old = v.as_array_mut().unwrap().pop().unwrap();
        let time = old.get("time_ns").cloned().unwrap();
        old.as_object_mut().unwrap().remove("time_ns");
        old.as_object_mut().unwrap().insert("time".into(), time);
        v.as_array_mut().unwrap().push(old);
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), vec![r], "the old name reads as the new one");
    }

    /// One record that fails to parse among good ones is skipped, not the whole
    /// index: the good ones stay listed.
    #[test]
    fn a_record_that_fails_to_parse_is_skipped_and_the_rest_kept() {
        let state = tempfile::tempdir().unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        let mut rs = Vec::new();
        for i in 0..2 {
            let (held, path) = scratch("x.png", 10);
            rs.push(s.add(new(&format!("{i}.png")), &path).unwrap());
            drop(held);
        }
        drop(s);
        let index = state.path().join(ARTEFACTS_DIR).join(INDEX_FILE);
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        // Its `bytes` is a word, not a number.
        v.as_array_mut().unwrap().push(serde_json::json!({
            "id": "01BADF00D00000000000000000",
            "job": "j",
            "mode": null,
            "handler": null,
            "center_hz": 0,
            "file": "x.png",
            "media_type": "image/png",
            "time_ns": 1,
            "bytes": "many",
            "access": null,
        }));
        std::fs::write(&index, serde_json::to_vec(&v).unwrap()).unwrap();
        let s = store(state.path(), ARTEFACTS_KEEP_BYTES);
        assert_eq!(s.list(), rs, "the good ones stay listed");
    }

    /// A pattern is a path of one to four parts, each a glob over one name.
    #[test]
    fn a_pattern_parses_and_matches() {
        for pattern in [
            "*.png",
            "*/*.png",
            "*/product.cbor",
            "a/b/c/*.png",
            "p.png",
            "x?.png",
        ] {
            Pattern::parse(pattern).unwrap_or_else(|e| panic!("{pattern:?}: {e}"));
        }
        for pattern in [
            "",
            "..",
            "/a.png",
            "a//b.png",
            "./a.png",
            "a/../b.png",
            "a/./b.png",
            "**.png",
            "a/**/b.png",
            "a/b/c/d/e.png",
        ] {
            assert!(Pattern::parse(pattern).is_err(), "{pattern:?}");
        }
        let m = |pattern: &str, file: &str| Pattern::parse(pattern).unwrap().matches(file);
        assert!(m("*/*.png", "a/b.png"));
        assert!(m("*/*.png", "a (b)/c.png"));
        assert!(!m("*/*.png", "a/b/c.png"), "a `*` never crosses a `/`");
        assert!(!m("*/*.png", "b.png"));
        assert!(m("*.png", "picture.png"));
        assert!(!m("*.png", "picture.png.part"));
        assert!(m("*.png", ".png"), "a `*` matches no character");
        assert!(m("pic*png", "picture.png"));
        assert!(!m("pic*png", "pic.png.part"));
    }

    /// A pattern names the directories it enters: one whose name matches a part has
    /// matching files beneath it; the last part names a file, so no directory there.
    #[test]
    fn a_pattern_names_the_directories_it_enters() {
        let p = Pattern::parse("a/*/c.png").unwrap();
        assert_eq!(p.dir_part(0), Some("a"));
        assert_eq!(p.dir_part(1), Some("*"));
        assert_eq!(p.dir_part(2), None);
        let p = Pattern::parse("*/*.png").unwrap();
        assert_eq!(p.dir_part(0), Some("*"));
        assert_eq!(p.dir_part(1), None);
        let p = Pattern::parse("*.png").unwrap();
        assert_eq!(p.dir_part(0), None);
    }
}
