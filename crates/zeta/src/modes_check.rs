//! `zeta modes check [ID] [--strict] [--handler H] [--keep DIR]`: run each mode row's `test`
//! on a node over a synthesised (or fixture) capture and print one line per row (per mode's
//! handler `H`, with `--handler`). Local only: it opens its
//! own nodes, one per row, in a scratch directory under the state directory. With `--keep`,
//! each capture a test ran on is copied into `DIR` before the scratch directory goes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::broadcast;
use zeta_core::capture::{CaptureMeta, write_cf32};
use zeta_core::job::JobState;
use zeta_core::modes::{
    LoadedMode, ModeHandler, ModeId, ModeRegistry, ModeState, ModesHandle, PcapCase, Role, RowTest,
    TestSpec, Until,
};
use zeta_core::ops::{JobKind, Op, OpResult};
use zeta_core::stream::{Frame, Payload};
use zeta_core::types::{Hz, JobId, SourceId, StreamKind, Timestamp};
use zeta_ext::packet_riders::replay::PACE;

use crate::node_setup;
use crate::sources::{PluginSpec, SourceSpec};

/// The source id every check's node attaches the capture as.
const SOURCE: &str = "check";

/// The centre a synthesised capture is labelled with when the row names none (RDS: any
/// broadcast station).
const DEFAULT_CENTER_HZ: u64 = 100_000_000;

/// Longest the job's event stream may take to appear after the job starts.
const STREAM_WAIT: Duration = Duration::from_secs(2);

/// Longest a pcap case waits for its rider to attach and read the parent's packet
/// stream, before the replayer's packets are released.
const READY_WAIT: Duration = Duration::from_secs(10);

/// How many runs one pcap case gets. A case whose rider lagged compared nothing (its
/// first event is a later packet than the file's first): it runs again in a fresh scratch
/// node, so a stall of the check's own does not become a silent wrong comparison.
const CASE_ATTEMPTS: u32 = 2;

/// The longest a check waits for its event. The wait ends at the first matching event, so a
/// row that passes costs no more than its decode takes; the cap only bounds a row that fails,
/// and leaves a slow decoder room on a loaded host.
const TAIL_MAX_MS: u64 = 30_000;

/// With `until` (`RowTest.until`), the longest a check waits for its completing
/// event: a satellite pass's picture takes minutes to decode and store, so the
/// wait ends with it. Without `until` the wait is over at the first event, and
/// [`TAIL_MAX_MS`] stands.
const UNTIL_MAX_MS: u64 = 300_000;

/// The environment variable naming the directory a relative fixture path resolves under.
pub const FIXTURES_DIR_ENV: &str = "ZETA_FIXTURES_DIR";

/// Where a relative fixture path resolves when `FIXTURES_DIR_ENV` is unset: `modes/` under
/// the current directory.
pub const DEFAULT_FIXTURES_DIR: &str = "modes";

/// The meta file of a fixture test: an absolute path as given, a relative one under
/// `$ZETA_FIXTURES_DIR` or else `./modes`. `Err` names the lookup when it is not a file
/// (for an absolute path: `looked in` its parent directory).
fn fixture_path(path: &str) -> Result<PathBuf, String> {
    let given = Path::new(path);
    let (resolved, looked_in, env) = if given.is_absolute() {
        let parent = given.parent().unwrap_or(given).to_path_buf();
        (given.to_path_buf(), parent, None)
    } else {
        match std::env::var_os(FIXTURES_DIR_ENV) {
            Some(dir) => (Path::new(&dir).join(given), PathBuf::from(&dir), Some(dir)),
            None => {
                let dir = std::env::current_dir()
                    .unwrap_or_default()
                    .join(DEFAULT_FIXTURES_DIR);
                (dir.join(given), dir, None)
            }
        }
    };
    if resolved.is_file() {
        return Ok(resolved);
    }
    let how = match env {
        Some(v) => format!("{FIXTURES_DIR_ENV}={}", v.to_string_lossy()),
        None => format!("{FIXTURES_DIR_ENV} unset"),
    };
    Err(format!(
        "fixture {path} not found ({how}; looked in {})",
        looked_in.display()
    ))
}

/// What every row's check shares: the rows and stage registry one loading produced
/// (plugins probed once), cloned into each row's node.
struct Ctx {
    state_dir: PathBuf,
    registry: zeta_core::stage::StageRegistry,
    modes: ModesHandle,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    keep: Option<Keep>,
}

/// `--keep DIR`: where each mode's test capture is left, and the `kept.json` entries so far
/// by mode (a mode checked again, by another handler, replaces its entry and its files).
struct Keep {
    dir: PathBuf,
    kept: Mutex<std::collections::BTreeMap<String, Value>>,
    /// A copy failed: the run exits non-zero.
    failed: AtomicBool,
}

impl Keep {
    /// The index `--keep` writes into its directory.
    const INDEX: &'static str = "kept.json";

    /// Copy the SigMF pair at `meta` (its data beside it, as the file source reads it) into
    /// the directory as `<mode>.sigmf-data` and `<mode>.sigmf-meta`, and list it with the
    /// centre the check's job ran at. A failure is reported and fails the run.
    fn add(&self, mode: &str, meta: &Path, center_hz: u64, synthesised: bool) {
        let name = format!("{mode}.sigmf-meta");
        let copied = copy(
            &meta.with_extension("sigmf-data"),
            &self.dir.join(format!("{mode}.sigmf-data")),
        )
        .and_then(|()| copy(meta, &self.dir.join(&name)));
        if let Err(e) = copied {
            eprintln!("zeta: --keep {mode}: {}: {e}", meta.display());
            self.failed.store(true, Ordering::Relaxed);
            return;
        }
        let entry = serde_json::json!({
            "mode": mode,
            "meta": name,
            "center_hz": center_hz,
            "synthesised": synthesised,
        });
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.insert(mode.to_string(), entry);
    }

    /// Write `kept.json`, the entries sorted by mode; `false` when it or a copy failed.
    fn finish(&self) -> bool {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        let list: Vec<&Value> = kept.values().collect();
        let path = self.dir.join(Self::INDEX);
        let written = serde_json::to_vec_pretty(&list)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&path, bytes));
        if let Err(e) = written {
            eprintln!("zeta: {}: {e}", path.display());
            return false;
        }
        !self.failed.load(Ordering::Relaxed)
    }
}

/// Copy `from` to `to`, unless they are the same file (a fixture kept into its own
/// directory under its own name), which a copy would truncate.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if to
        .canonicalize()
        .is_ok_and(|t| from.canonicalize().is_ok_and(|f| f == t))
    {
        return Ok(());
    }
    std::fs::copy(from, to).map(drop)
}

/// How one row's check ended.
#[derive(Debug, PartialEq)]
enum Outcome {
    Ok,
    Fail(String),
    Skipped(String),
}

/// Check the rows (only `only`, when given) and print `<id>: ok|fail|skipped: <reason>`
/// for each. Exit 0 iff no row failed; with `strict` a row without a test, or a row
/// whose program or one of whose handlers is missing, fails instead of being skipped (a
/// row missing only optional handlers runs without them, and fails only with `strict`).
/// A pass of a row with handlers, every one of them found, is recorded in
/// `modes-checked.json` in `state_dir`.
///
/// With `keep`, the directory (created) holds each capture a test ran on, passed or
/// failed, and `kept.json` lists them; a copy or the list failing to write fails the run.
///
/// With `handler`, each mode's handler of that id is checked in place of the row's own
/// (the row's own when it is that id): every mode that has one, or `only` (which must).
/// A handler file's handler prints and records as `<id>@<handler>`, and a pass is always
/// recorded (it ran, so its program was found). A row with no decoder of its own is
/// checked, without `handler`, by the handler the node's policy (`handler-policy.json`
/// in `state_dir`) picks, printed and recorded the same way; with none ready it is
/// skipped, `no decoder of its own and no handler ready` (failed with `strict`).
#[allow(clippy::too_many_arguments)]
pub async fn run(
    state_dir: PathBuf,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    run_dir: Option<PathBuf>,
    plugins: &[PluginSpec],
    only: Option<String>,
    handler: Option<String>,
    strict: bool,
    keep: Option<PathBuf>,
) -> ExitCode {
    let loaded =
        node_setup::load_modes(&state_dir, run_dir, plugins, None, modes_dir, handlers_dir).await;
    let (registry, handle, modes_dir, handlers_dir) = match loaded {
        Ok(l) => l,
        Err(e) => {
            eprintln!("zeta: {e}");
            return ExitCode::FAILURE;
        }
    };
    let modes = handle.get().unwrap_or_default();
    if let Some(id) = &only {
        let Some(m) = modes.get(id) else {
            eprintln!(
                "zeta: unknown mode {id} (known: {})",
                modes.ids().join(", ")
            );
            return ExitCode::FAILURE;
        };
        if let Some(h) = &handler
            && handler_of(m, h).is_none()
        {
            let ids: Vec<&str> = m.listed_handlers().map(|h| h.id.as_str()).collect();
            eprintln!(
                "zeta: mode {id} has no handler {h} (its handlers: {})",
                ids.join(", ")
            );
            return ExitCode::FAILURE;
        }
    }
    if let Some(h) = &handler
        && !modes.all().iter().any(|m| handler_of(m, h).is_some())
    {
        eprintln!("zeta: no mode has handler {h}");
        return ExitCode::FAILURE;
    }
    // The ranking a row with no decoder of its own is checked by: the one a node on this
    // state directory reads.
    let policy = zeta_core::node::read_handler_policy(&state_dir);
    if let Some(dir) = &keep
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("zeta: --keep {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    let ctx = Ctx {
        state_dir,
        registry,
        modes: handle.clone(),
        modes_dir,
        handlers_dir,
        keep: keep.map(|dir| Keep {
            dir,
            kept: Mutex::default(),
            failed: AtomicBool::new(false),
        }),
    };
    let state_dir = &ctx.state_dir;
    let mut failed = false;
    for m in modes.all() {
        let id = &m.row.id.0;
        if only.as_ref().is_some_and(|o| o != id) {
            continue;
        }
        // The handler file's handler of the mode to check; `None` for the row's own. A row
        // with no decoder of its own is checked by the handler the policy picks; with
        // none ready it is a skip.
        let (other, none_ready) = match &handler {
            None if !m.has_decoder() && m.state != ModeState::Broken => {
                match zeta_core::modes::policy::choose(m, None, &[], &policy) {
                    Ok(h) => (Some(h.clone()), false),
                    Err(_) => (None, true),
                }
            }
            None => (None, false),
            Some(h) => match handler_of(m, h) {
                None => continue,
                Some(_) if *h == m.own_handler() => (None, false),
                Some(found) => (Some(found), false),
            },
        };
        let key = match &other {
            None => id.clone(),
            Some(h) => format!("{id}@{}", h.id),
        };
        let outcome = match &other {
            None if none_ready => skipped(strict, NO_HANDLER_READY.into()),
            None => check_row(m, &ctx, strict).await,
            Some(h) => check_handler(m, h, &modes, &ctx, strict).await,
        };
        let line = match &outcome {
            Outcome::Ok => format!("{key}: ok"),
            Outcome::Fail(why) => format!("{key}: fail: {why}"),
            Outcome::Skipped(why) => format!("{key}: skipped: {why}"),
        };
        println!("{line}");
        match outcome {
            Outcome::Ok => {
                let found =
                    other.is_some() || (!m.row.handler_blocks().is_empty() && m.missing.is_empty());
                if found {
                    let at = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let path = node_setup::checked_path(state_dir);
                    let recorded = std::fs::create_dir_all(state_dir)
                        .and_then(|()| ModeRegistry::record_checked(&path, &key, at));
                    if let Err(e) = recorded {
                        eprintln!("zeta: modes-checked.json: {e}");
                    }
                }
            }
            Outcome::Fail(_) => failed = true,
            Outcome::Skipped(_) => {}
        }
    }
    if let Some(keep) = &ctx.keep
        && !keep.finish()
    {
        failed = true;
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Why a row with no decoder of its own, none of whose handlers is ready, is not checked.
const NO_HANDLER_READY: &str = "no decoder of its own and no handler ready";

/// `m`'s handler `h` as `--handler` names it: any of its handlers but the stand-in of a
/// row with no decoder of its own, which is none of its handlers.
fn handler_of(m: &LoadedMode, h: &str) -> Option<ModeHandler> {
    m.handler(Some(h))
        .filter(|_| m.has_decoder() || h != zeta_core::modes::NO_DECODER)
}

/// Why the probe refused `h`'s program although it found it (older than its block's
/// least version, or its version not read): the reason without the modes it lists;
/// `None` for a program not found.
fn refused(h: &ModeHandler) -> Option<String> {
    h.stamp.as_ref()?;
    let reason = h.reason.as_deref()?;
    Some(
        reason
            .split_once(" — modes: ")
            .map_or(reason, |(why, _)| why)
            .to_string(),
    )
}

/// A skip, or with `strict` a failure.
fn skipped(strict: bool, why: String) -> Outcome {
    match strict {
        true => Outcome::Fail(why),
        false => Outcome::Skipped(why),
    }
}

/// One row's outcome: refused or skipped before any node is opened, else run.
async fn check_row(m: &LoadedMode, ctx: &Ctx, strict: bool) -> Outcome {
    if m.state == ModeState::Broken {
        return Outcome::Fail(m.reason.clone().unwrap_or_default());
    }
    let skip = |why: String| skipped(strict, why);
    // A demodulator has no capture to decode: it is checked by expanding it.
    if m.role() == Role::Demodulator {
        return check_demod(m, ctx);
    }
    let Some(test) = &m.row.test else {
        return skip("no test".into());
    };
    if m.state == ModeState::Unavailable {
        // A program found and refused (older than the row's least version, or its
        // version not read): the probe's reason.
        if let Some(why) = m.handlers.first().and_then(refused) {
            return skip(why);
        }
        // The first handler list not on this host (the first list when all are found
        // now: the probe said otherwise).
        let blocks = m.row.handler_blocks();
        let missing = blocks
            .iter()
            .filter(|b| !b.optional)
            .find(|b| zeta_ext::proc::find_handler(b.programs).is_none())
            .or(blocks.first());
        let handler = missing
            .and_then(|b| b.programs.first())
            .map_or("program", String::as_str);
        return skip(format!("{handler} missing"));
    }
    if strict && !m.missing.is_empty() {
        // The first optional handler not on this host (the first optional one when all
        // are found now: the probe said otherwise).
        let blocks = m.row.handler_blocks();
        let optional: Vec<_> = blocks.iter().filter(|b| b.optional).collect();
        let handler = optional
            .iter()
            .find(|b| zeta_ext::proc::find_handler(b.programs).is_none())
            .or(optional.first())
            .and_then(|b| b.programs.first())
            .map_or("program", String::as_str);
        return Outcome::Fail(format!("{handler} missing"));
    }
    // Named, so neither a ranking nor another handler can change what the row's own
    // check runs.
    run_in_scratch(m, test, &m.own_handler(), ctx, strict).await
}

/// A demodulator row's outcome: its job kind expands at a synthetic tuning (the row's
/// first centre or range start, its own bandwidth, over a source rate that holds it).
fn check_demod(m: &LoadedMode, ctx: &Ctx) -> Outcome {
    let Some(modes) = ctx.modes.get() else {
        return Outcome::Fail("no modes loaded".into());
    };
    let Some(kind) = JobKind::from_name(&m.row.id.0) else {
        return Outcome::Fail(format!("{} is not a job kind", m.row.id.0));
    };
    let band = &m.row.band;
    let center_hz = band
        .centers_hz
        .first()
        .copied()
        .or_else(|| band.range_hz.as_ref()?.0.first().map(|span| span[0]))
        .unwrap_or(100_000_000);
    let tuning = zeta_core::port::Tuning {
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(band.bandwidth_hz),
    };
    let rate_hz = (band.bandwidth_hz * 4).max(2_400_000);
    match kind.expand_voiced(
        &SourceId("check".into()),
        tuning,
        Hz(rate_hz),
        None,
        (None, None),
        zeta_core::ops::StartOpts::default(),
        &modes,
    ) {
        Ok(_) => Outcome::Ok,
        Err(e) => Outcome::Fail(e.to_string()),
    }
}

/// The outcome of `m`'s row test run by the handler file's handler `h`: failed when it is
/// broken, skipped (failed with `strict`) when its program is missing or refused (too old,
/// or its version not read) or the row has no test, else run by a job naming `h`.
async fn check_handler(
    m: &LoadedMode,
    h: &ModeHandler,
    modes: &ModeRegistry,
    ctx: &Ctx,
    strict: bool,
) -> Outcome {
    match h.state {
        ModeState::Broken => return Outcome::Fail(h.reason.clone().unwrap_or_default()),
        ModeState::Unavailable => {
            if let Some(why) = refused(h) {
                return skipped(strict, why);
            }
            let program = modes
                .handler_files()
                .iter()
                .filter(|f| f.id == h.id)
                .find_map(|f| f.handler.as_ref()?.programs.first().cloned())
                .unwrap_or_else(|| "program".into());
            return skipped(strict, format!("{program} missing"));
        }
        ModeState::Ready => {}
    }
    let Some(test) = &m.row.test else {
        return skipped(strict, "no test".into());
    };
    run_in_scratch(m, test, &h.id, ctx, strict).await
}

/// A scratch directory of this invocation's own under the state directory: the process
/// id, the wall clock and a counter, tried until one is created new. A name keyed on the
/// row alone could be one a killed check left behind, whose release files would let a
/// later check's replayer start before its rider had attached.
fn fresh_scratch(state_dir: &Path) -> Result<PathBuf, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = state_dir.join(format!(
            "check-{}-{nanos:x}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
    Err(format!(
        "{}: no fresh scratch directory could be made",
        state_dir.display()
    ))
}

/// Run `test` of row `m` by `handler` (named, never the policy's choice) in a scratch
/// directory of its own under the state directory, removed after (its capture first kept,
/// with `--keep`); a fixture not found is skipped (failed with `strict`).
async fn run_in_scratch(
    m: &LoadedMode,
    test: &RowTest,
    handler: &str,
    ctx: &Ctx,
    strict: bool,
) -> Outcome {
    if let TestSpec::Fixture { path } = &test.kind
        && let Err(why) = fixture_path(path)
    {
        return skipped(strict, why);
    }
    let scratch = match fresh_scratch(&ctx.state_dir) {
        Ok(s) => s,
        Err(why) => return Outcome::Fail(why),
    };
    let outcome = match &test.kind {
        TestSpec::Pcap { cases } => check_pcap(m, cases, &scratch, ctx, strict).await,
        _ => match capture(m, test, &scratch) {
            Ok((meta, center_hz)) => {
                let outcome = run_test(m, test, handler, &meta, center_hz, &scratch, ctx).await;
                if let Some(keep) = &ctx.keep {
                    let synthesised = matches!(test.kind, TestSpec::Synth(_));
                    keep.add(&m.row.id.0, &meta, center_hz, synthesised);
                }
                outcome
            }
            Err(why) => Outcome::Fail(why),
        },
    };
    remove_scratch(&scratch).await;
    outcome
}

/// The node binary a pcap case's handler runs: this build's `zeta`, whose hidden
/// `pcap-replay` serves the case's packets. `ZETA_BIN` names it in a test; else it is the
/// running executable, whatever its file is called (a deployed node has its own name, and a
/// `zeta` beside it may be another build). This binary's unit tests run as their own
/// executable, which is not the node: they look for the node beside it
/// (`<target>/debug/zeta`, with `CARGO_TARGET_DIR` as a last place to look).
fn node_program() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("ZETA_BIN") {
        let p = PathBuf::from(p);
        return p
            .is_file()
            .then_some(p.clone())
            .ok_or_else(|| format!("ZETA_BIN={} is not a file", p.display()));
    }
    let exe = std::env::current_exe().map_err(|e| format!("locating this executable: {e}"))?;
    if !cfg!(test) {
        return Ok(exe);
    }
    let mut looked = Vec::new();
    if let Some(dir) = exe.parent() {
        looked.push(dir.join("zeta"));
        if let Some(above) = dir.parent() {
            looked.push(above.join("zeta"));
        }
    }
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        looked.push(Path::new(&target).join("debug").join("zeta"));
    }
    if let Some(found) = looked.iter().find(|p| p.is_file()) {
        return Ok(found.clone());
    }
    Err(format!(
        "the node binary to replay packets with is not found (looked at {})",
        looked
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// `p` as a handler argument. A program's `args` take `$$` for a literal `$`, so a path
/// holding, say, `$packet_port` reaches the replayer as it is.
fn handler_arg(p: &Path) -> String {
    p.display().to_string().replace('$', "$$")
}

/// `<handlers>/<id>.json`: the scratch handler a pcap case's parent job runs. Its entry
/// serves `parent` with the node's `pcap-replay`, which reads `file` and holds its packets
/// until `release` exists; the job's own input is drained, and its packet output is a
/// classic pcap stream on `$packet_port`.
fn write_pcap_handler(
    handlers: &Path,
    id: &str,
    parent: &str,
    file: &Path,
    release: &Path,
    program: &Path,
) -> Result<(), String> {
    let args: Vec<String> = vec![
        "pcap-replay".into(),
        "--file".into(),
        handler_arg(file),
        "--packet-port".into(),
        "$packet_port".into(),
        "--release".into(),
        handler_arg(release),
    ];
    let text = serde_json::json!({
        "id": id,
        "name": "Pcap test replayer",
        "programs": [program.display().to_string()],
        "install": {"url": "https://example.invalid/zeta-pcap-replay"},
        "modes": {parent: {
            "args": args,
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "packets": {"via": "tcp", "port": "$packet_port", "parser": "pcap"}
        }}
    });
    std::fs::create_dir_all(handlers).map_err(|e| format!("{}: {e}", handlers.display()))?;
    std::fs::write(handlers.join(format!("{id}.json")), text.to_string())
        .map_err(|e| format!("{}: {e}", handlers.display()))
}

/// One prepared run of a pcap case: its staged bytes, the scratch handler that serves
/// them, and the release file that starts them.
struct PcapRun {
    staged: PathBuf,
    handler: String,
    release: PathBuf,
}

/// A pcap case whose file and link type the check has read: the case, its file, and its
/// runs (one per attempt).
struct PcapPrepared {
    case: PcapCase,
    file: PathBuf,
    runs: Vec<PcapRun>,
}

/// Why a pcap case ended: its rider lagged (so the event it produced is a later packet,
/// not the one to compare), or any other failure.
enum CaseError {
    Lagged(u64),
    Failed(String),
}

impl From<String> for CaseError {
    fn from(why: String) -> Self {
        CaseError::Failed(why)
    }
}

impl From<&str> for CaseError {
    fn from(why: &str) -> Self {
        CaseError::Failed(why.into())
    }
}

/// Check a packet rider's `pcap` cases: each file's format, link type and feed time at
/// the check, a checked copy staged in the scratch directory, then a scratch node whose
/// parent job runs a scratch handler (the node's `pcap-replay` over that copy), the row
/// attached to it, and its event compared with the case's. The copy binds the header
/// check to the bytes the replayer sends, even if the fixture changes under it. Every
/// case must pass; a missing file is `skipped` (a failure with `strict`), and a failure
/// names the case's file. A case whose rider lagged is run once more in a fresh scratch
/// node; if it lags again the case fails, naming the frames it skipped, because no event
/// it produced can be taken for the file's first.
async fn check_pcap(
    m: &LoadedMode,
    cases: &[PcapCase],
    scratch: &Path,
    ctx: &Ctx,
    strict: bool,
) -> Outcome {
    let handlers = scratch.join("handlers");
    // Each case's file, in the case's own order: a missing file skips the row before any
    // node opens, and a file that is not a packet file, of another link type, or too long
    // to replay in its wait, fails it.
    let mut prepared = Vec::new();
    let mut missing = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let file = match fixture_path(&case.path) {
            Ok(f) => f,
            Err(why) => {
                missing.push(why);
                continue;
            }
        };
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) => return Outcome::Fail(format!("{}: {e}", file.display())),
        };
        let capture = match zeta_ext::packet_parsers::capture::read(&bytes) {
            Ok(c) => c,
            Err(why) => return Outcome::Fail(format!("{}: {why}", file.display())),
        };
        if capture.link_type != case.link_type {
            return Outcome::Fail(format!(
                "{}: its link type is {}, the case's is {}",
                file.display(),
                capture.link_type,
                case.link_type
            ));
        }
        // The feed is paced, so its length is known when the file is opened: a case whose
        // replay would outlast its wait (or the wait's cap) fails here, naming both,
        // rather than timing out with no word on the file's size.
        let gap_ms = PACE.as_millis() as u64;
        let packets = capture.packets.len() as u64;
        let replay_ms = packets * gap_ms;
        let wait_ms = case.within_ms.min(TAIL_MAX_MS);
        if replay_ms > wait_ms {
            let beyond = if case.within_ms > TAIL_MAX_MS {
                format!(
                    "beyond the {TAIL_MAX_MS} ms cap (within_ms {})",
                    case.within_ms
                )
            } else {
                format!("beyond within_ms {}", case.within_ms)
            };
            return Outcome::Fail(format!(
                "{}: {packets} packets take {} s to replay at {gap_ms} ms each, {beyond}",
                file.display(),
                replay_ms / 1000
            ));
        }
        // The bytes just checked are the bytes replayed: stage them in the scratch
        // directory rather than hand the replayer the fixture's path. Each attempt has
        // its own copy, handler and release, so a retry starts fresh.
        let mut runs = Vec::new();
        for attempt in 0..CASE_ATTEMPTS {
            let staged = scratch.join(format!("case-{i}-{attempt}.packets"));
            if let Err(e) = std::fs::write(&staged, &bytes) {
                return Outcome::Fail(format!("{}: {e}", staged.display()));
            }
            runs.push(PcapRun {
                staged,
                handler: format!("pcap-check-{i}-{attempt}"),
                release: scratch.join(format!("release-{i}-{attempt}")),
            });
        }
        prepared.push(PcapPrepared {
            case: case.clone(),
            file,
            runs,
        });
    }
    if !missing.is_empty() {
        return skipped(strict, missing.join("; "));
    }
    // The node that replays the packets: looked for only once a case is known to run, so
    // a link type or a file that fails the check itself does not turn into a skip.
    let program = match node_program() {
        Ok(p) => p,
        Err(why) => return skipped(strict, why),
    };
    for p in &prepared {
        for run in &p.runs {
            if let Err(why) = write_pcap_handler(
                &handlers,
                &run.handler,
                &p.case.parent,
                &run.staged,
                &run.release,
                &program,
            ) {
                return Outcome::Fail(why);
            }
        }
    }
    // The rows and this check's scratch handlers: nothing of it is the operator's own
    // handler files, which a case does not run. The stages hold the same handle, so the
    // external stage the parent job runs finds the scratch handler.
    let loaded = ModeRegistry::load_with(&ctx.registry, ctx.modes_dir.as_deref(), Some(&handlers));
    let modes: ModesHandle = std::sync::Arc::new(loaded).into();
    let registry = node_setup::registry(None, &modes, None);
    let mut failures = Vec::new();
    for (i, p) in prepared.iter().enumerate() {
        let mut lagged = None;
        let mut done = false;
        for (attempt, run) in p.runs.iter().enumerate() {
            match run_pcap_case(
                m,
                &p.case,
                &run.handler,
                &run.release,
                i,
                attempt,
                scratch,
                &registry,
                ctx,
                &modes,
            )
            .await
            {
                Ok(()) => {
                    done = true;
                    break;
                }
                Err(CaseError::Lagged(n)) => lagged = Some(n),
                Err(CaseError::Failed(why)) => {
                    failures.push(format!("{}: {why}", p.file.display()));
                    done = true;
                    break;
                }
            }
        }
        if !done && let Some(n) = lagged {
            failures.push(format!(
                "{}: the rider fell behind and skipped {n} packets: the check is not conclusive",
                p.file.display()
            ));
        }
    }
    match failures.is_empty() {
        true => Outcome::Ok,
        false => Outcome::Fail(failures.join("; ")),
    }
}

/// Run one pcap case on a scratch node of its own: the parent job with the scratch
/// handler, the row attached, the packets released once the rider reads them, and the
/// rider's event compared with the case's `expect`.
#[allow(clippy::too_many_arguments)]
async fn run_pcap_case(
    m: &LoadedMode,
    case: &PcapCase,
    handler: &str,
    release: &Path,
    i: usize,
    attempt: usize,
    scratch: &Path,
    registry: &zeta_core::stage::StageRegistry,
    ctx: &Ctx,
    modes: &ModesHandle,
) -> Result<(), CaseError> {
    let parent = modes
        .get()
        .and_then(|modes| modes.get(&case.parent).map(|p| p.row.clone()))
        .ok_or_else(|| format!("parent {} is not a mode", case.parent))?;
    let bandwidth = parent.band.bandwidth_hz.max(1);
    let center = parent
        .band
        .centers_hz
        .first()
        .copied()
        .unwrap_or(DEFAULT_CENTER_HZ);
    // A short silent capture: the parent program ignores its samples, but its job runs
    // on a source as a live one does.
    let rate = (bandwidth * 4).max(2_400_000);
    let samples = (rate / 100).max(1) as usize;
    let meta = CaptureMeta {
        sample_rate_hz: Hz(rate),
        center_hz: Hz(center),
        start: Timestamp(0),
        annotations: Vec::new(),
    };
    let iq = vec![Default::default(); samples];
    let capture = write_cf32(scratch, &format!("capture-{i}-{attempt}"), &meta, &iq)
        .map_err(|e| format!("{}: {e}", scratch.display()))?;
    let source = SourceSpec::File {
        id: SOURCE.into(),
        path: capture,
        tune_range: None,
    };
    let opened = node_setup::open_with(
        scratch.join(format!("state-{i}-{attempt}")),
        registry.clone(),
        modes.clone(),
        ctx.modes_dir.clone(),
        Some(scratch.join("handlers")),
        None,
        &[source],
        true,
        Default::default(),
        false,
        true,
        None,
        // No ring: `pcap-replay` consumes no IQ, so the parent job's samples are never
        // read back. At 4× a wide row's bandwidth (wifi_decode's 80 MHz gives 320 MHz)
        // a ring would take up to the whole quarter-of-RAM budget, 4 GiB, for a capture
        // no stage of this check reads.
        false,
        Default::default(),
        None,
    )
    .await;
    let (node, _remotes) = opened?;
    let start = Op::JobStart {
        options: Default::default(),
        kind: JobKind::from_name(&case.parent)
            .ok_or_else(|| format!("{} is not a job kind", case.parent))?,
        source: SourceId(SOURCE.into()),
        center_hz: Hz(center),
        bandwidth_hz: Hz(bandwidth),
        deviation_hz: None,
        sideband: None,
        dwell_ms: None,
        average: None,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: None,
        dwell_scale: None,
        elastic: false,
        replace: vec![],
        handler: Some(handler.into()),
        needs: vec![],
        beside: None,
        choose: None,
    };
    let parent_job = match node.apply(start).await {
        Ok(OpResult::Job(id)) => id,
        Ok(other) => return Err(format!("job_start answered {other:?}").into()),
        Err(e) => return Err(serde_json::to_string(&e).unwrap_or_default().into()),
    };
    let result = attach_and_read(&node, m, &parent_job, release, case).await;
    let _ = node.apply(Op::JobStop { job: parent_job }).await;
    result
}

/// Attach the rider to `parent`, wait until it reads the parent's packet stream, release
/// the replayer and compare its event with the case's `expect`. A rider that skipped
/// frames is a lag, not a comparison: the event it gives is a later packet.
async fn attach_and_read(
    node: &zeta_core::node::Node,
    m: &LoadedMode,
    parent: &zeta_core::types::JobId,
    release: &Path,
    case: &PcapCase,
) -> Result<(), CaseError> {
    let attach = Op::JobAttach {
        kind: JobKind::Mode(ModeId(m.row.id.0.clone())),
        job: parent.clone(),
        language: None,
        stream: None,
        service: None,
        picture: None,
        sound: None,
    };
    let rider = match node.apply(attach).await {
        Ok(OpResult::Job(id)) => id,
        Ok(other) => return Err(format!("job_attach answered {other:?}").into()),
        Err(e) => {
            let why = failure(node, parent).unwrap_or_else(|| "parent is not running".into());
            return Err(format!("{}; {why}", serde_json::to_string(&e).unwrap_or_default()).into());
        }
    };
    let deadline = tokio::time::Instant::now() + READY_WAIT;
    // The replayer's own start marker: it clears a stale release only before this file
    // exists, so the release is written once the replayer can no longer take it for one.
    let ready = zeta_ext::packet_riders::replay::ready_path(release);
    let event_stream = loop {
        if ready.is_file()
            && let Ok(packet) = node.job_packet_stream(parent)
            && node.bus().receiver_count(&packet).unwrap_or(0) > 0
            && job_state(node, &rider) == Some(JobState::Running)
            && let Some(events) = node
                .job_outputs(&rider)
                .into_iter()
                .filter(|(k, _)| *k == StreamKind::Event)
                .map(|(_, s)| s)
                .next_back()
        {
            break events;
        }
        if let Some(why) = failure(node, &rider).or_else(|| failure(node, parent)) {
            return Err(why.into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the rider did not read the parent's packets within {} s",
                READY_WAIT.as_secs()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // Subscribed before the release, so no event the release brings can pass unseen.
    let Some(rx) = node.bus().subscribe(&event_stream) else {
        return Err("the rider has no event stream".into());
    };
    std::fs::write(release, b"").map_err(|e| format!("{}: {e}", release.display()))?;
    let event = wait_for_event(node, &rider, rx, &m.row.protocol, case.within_ms, None).await?;
    // A lag is not a comparison: the rider skipped frames, so the event it produced is a
    // later packet than the file's first. Say so instead of comparing it silently.
    let lagged = lagged_frames(node, &rider);
    if lagged > 0 {
        return Err(CaseError::Lagged(lagged));
    }
    match compare(&case.expect, &event) {
        Outcome::Ok => Ok(()),
        Outcome::Fail(why) => Err(CaseError::Failed(why)),
        Outcome::Skipped(why) => Err(CaseError::Failed(why)),
    }
}

/// The frames `job`'s rider skipped so far: the two counts its graph notes in the job's
/// context (`stream_in.lagged_frames`, frames lost before the rider's own stage, and
/// `packet_rider.lagged_frames`, frames its parser could not take). 0 when it kept up.
fn lagged_frames(node: &zeta_core::node::Node, job: &JobId) -> u64 {
    let Some(ctx) = node.job_context(job) else {
        return 0;
    };
    let count = |stage: &str| {
        ctx.get(stage)
            .and_then(|v| v.get("lagged_frames"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    count("stream_in") + count("packet_rider")
}

/// The state of `job`, if the node lists it.
fn job_state(node: &zeta_core::node::Node, job: &zeta_core::types::JobId) -> Option<JobState> {
    node.job_list()
        .into_iter()
        .find(|r| &r.id == job)
        .map(|r| r.state)
}

/// Remove a check's scratch directory. The node that ran in it may still be writing its state
/// as it shuts down, which makes a removal fail or leave files behind: try again for a while
/// (the directory is only scratch, so a last failure is reported and left for the state dir's
/// owner).
async fn remove_scratch(scratch: &Path) {
    const ATTEMPTS: u32 = 40;
    for attempt in 1..=ATTEMPTS {
        match std::fs::remove_dir_all(scratch) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if attempt == ATTEMPTS => {
                eprintln!("modes check: could not remove {}: {e}", scratch.display());
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Run `test` of row `m` on a node over its capture (the SigMF pair at `meta`), the job
/// naming `handler` at `center_hz`, with `scratch` as the node's state directory parent.
async fn run_test(
    m: &LoadedMode,
    test: &RowTest,
    handler: &str,
    meta: &Path,
    center_hz: u64,
    scratch: &Path,
    ctx: &Ctx,
) -> Outcome {
    let source = SourceSpec::File {
        id: SOURCE.into(),
        path: meta.to_path_buf(),
        tune_range: None,
    };
    // A program that ends on its input's end — a row's `decoder.ends` (SatDump's
    // `--timeout` among them), or a handler entry's `finish` ask — is checked on a
    // capture played once: its input's end is the run's end, and its products come when
    // its program exits. Every other program's fixture loops, so a short capture keeps a
    // decoder fed for the whole wait. The block is the selected handler's, not the row's
    // own decoder: a handler is what the check runs.
    let block = ctx
        .modes
        .get()
        .and_then(|modes| modes.program_block(&m.row.id.0, handler));
    let repeat = !block.is_some_and(|b| b.ends || b.finish.is_some());
    // No knowledge provider (`--knowledge-acma`) is attached here: a row check needs none.
    let opened = node_setup::open_with(
        scratch.join("state"),
        ctx.registry.clone(),
        ctx.modes.clone(),
        ctx.modes_dir.clone(),
        ctx.handlers_dir.clone(),
        None,
        &[source],
        repeat,
        Default::default(),
        false,
        // Its own scratch state dir.
        true,
        None,
        // A row's own test may read its capture back (`iq read` on a replay); keep
        // the ring this node has always had.
        true,
        Default::default(),
        None,
    )
    .await;
    let node = match opened {
        Ok((node, _remotes)) => node,
        Err(e) => return Outcome::Fail(e),
    };
    let start = Op::JobStart {
        options: Default::default(),
        kind: JobKind::from_name(&m.row.id.0).expect("a row id is a job kind name"),
        source: SourceId(SOURCE.into()),
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(test.bandwidth_hz.unwrap_or(m.row.band.bandwidth_hz)),
        deviation_hz: None,
        sideband: None,
        dwell_ms: None,
        average: None,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: None,
        dwell_scale: None,
        elastic: false,
        replace: vec![],
        handler: Some(handler.into()),
        needs: vec![],
        beside: None,
        choose: None,
    };
    let job = match node.apply(start).await {
        Ok(OpResult::Job(id)) => id,
        Ok(other) => return Outcome::Fail(format!("job_start answered {other:?}")),
        Err(e) => return Outcome::Fail(serde_json::to_string(&e).unwrap_or_default()),
    };
    let within_ms = test
        .within_ms
        .expect("a capture test names how long its check waits");
    let outcome = first_event(&node, &job, &m.row.protocol, within_ms, test.until.as_ref()).await;
    let _ = node.apply(Op::JobStop { job }).await;
    let expect = test
        .expect
        .as_ref()
        .expect("a capture test names the event it expects");
    match outcome {
        Ok(event) => match compare(expect, &event) {
            Outcome::Ok if until_artefact(test.until.as_ref(), &event) => {
                check_artefact(&node, &event).await
            }
            other => other,
        },
        Err(why) => Outcome::Fail(why),
    }
}

/// Whether the checker verifies the completing event's named artefact: only
/// a test whose `until.present` names the `artefact` field asks for it, and
/// the event must carry a non-null one. A row whose test does not wait for
/// an artefact takes its event's `artefact` field as any other value.
fn until_artefact(until: Option<&Until>, event: &Value) -> bool {
    until.is_some_and(|u| u.present.iter().any(|f| f.as_str() == "artefact"))
        && event.get("artefact").is_some_and(|a| !a.is_null())
}

/// The stored artefact the completing event named: its record is in
/// `artefacts_list`, its file's bytes non-empty and its media type matching
/// its extension. A failure of any is the row's failure.
async fn check_artefact(node: &zeta_core::node::Node, event: &Value) -> Outcome {
    let id = event
        .get("artefact")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let listed = match node.apply(Op::ArtefactsList {}).await {
        Ok(OpResult::Artefacts(list)) => list,
        Ok(other) => return Outcome::Fail(format!("artefacts_list answered {other:?}")),
        Err(e) => return Outcome::Fail(serde_json::to_string(&e).unwrap_or_default()),
    };
    let Some(rec) = listed.iter().find(|r| r.id == id) else {
        return Outcome::Fail(format!(
            "artefact {id}: artefacts_list holds no such record"
        ));
    };
    let bytes = match std::fs::read(&rec.path) {
        Ok(b) => b,
        Err(e) => return Outcome::Fail(format!("{}: {e}", rec.file)),
    };
    if bytes.is_empty() {
        return Outcome::Fail(format!("{}: stored empty", rec.file));
    }
    match artefact_media_type(&rec.file) {
        Some(m) if m == rec.media_type => Outcome::Ok,
        _ => Outcome::Fail(format!(
            "{}: media type {} does not match the file's extension",
            rec.file, rec.media_type
        )),
    }
}

/// The media type of a stored file's extension, as the artefact store takes
/// it (`png`, `jpg`, `jpeg`, `json` or `cbor`); `None` for any other
/// extension, which names no stored file.
fn artefact_media_type(file: &str) -> Option<&'static str> {
    match file.rsplit('/').next()?.rsplit_once('.')?.1 {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "json" => Some("application/json"),
        "cbor" => Some("application/cbor"),
        _ => None,
    }
}

/// The SigMF pair the test runs on, as its meta path, and the job's centre: a fixture
/// as it is (centre from its meta), a synthesised capture written into `scratch`
/// (labelled with the test's `center_hz`, else the row's first centre, the signal
/// `offset_hz` above it).
fn capture(m: &LoadedMode, test: &RowTest, scratch: &Path) -> Result<(PathBuf, u64), String> {
    match &test.kind {
        // A pcap test runs no capture: its cases are packet files (see `check_pcap`).
        TestSpec::Pcap { .. } => Err("a pcap test runs no capture".into()),
        TestSpec::Fixture { path } => {
            let path = fixture_path(path)?.display().to_string();
            let path = path.as_str();
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let meta: Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
            let center = meta["captures"][0]["core:frequency"]
                .as_f64()
                .ok_or_else(|| format!("{path}: no captures[0].core:frequency"))?;
            Ok((PathBuf::from(path), center as u64))
        }
        TestSpec::Synth(params) => {
            let (spec, imp) = zeta_dsp::synth::parse_params(params.clone())?;
            let (rate, center) = (
                spec.rate_hz(),
                test.center_hz
                    .or_else(|| m.row.band.centers_hz.first().copied())
                    .unwrap_or(DEFAULT_CENTER_HZ),
            );
            // The generators assert on what `parse_params` does not catch: a panic is a
            // failed row, not a dead check.
            let iq = catch_unwind(AssertUnwindSafe(|| {
                zeta_dsp::synth::synthesise(&spec, &imp, rate, center)
            }))
            .map_err(|p| {
                let why = p
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| p.downcast_ref::<&str>().copied())
                    .unwrap_or("panic");
                format!("synthesis failed: {why}")
            })?;
            let meta = CaptureMeta {
                sample_rate_hz: Hz(u64::from(rate)),
                center_hz: Hz(center),
                start: Timestamp(0),
                annotations: Vec::new(),
            };
            let path = write_cf32(scratch, "capture", &meta, &iq)
                .map_err(|e| format!("{}: {e}", scratch.display()))?;
            let at = (center as f64 + imp.offset_hz).round() as u64;
            Ok((path, at))
        }
    }
}

/// The payload of the event in the row's `protocol` on the job's decoder
/// output within `within_ms` (of the stream appearing; a frame row's
/// `frame_decode` forwards the slicer's `bits` events beside its frames):
/// the first, or with `until` the first that presents every field it names
/// non-null; or why there is none: the job failed, the stream closed, or the
/// time passed — with `until` and an event seen, naming the last and the
/// fields it lacked. The wait's span is `within_ms` clamped to its cap
/// (`wait_ms` below), which a busy stream does not stretch: the deadline,
/// not the stream's pace, ends the wait.
async fn first_event(
    node: &zeta_core::node::Node,
    job: &zeta_core::types::JobId,
    protocol: &str,
    within_ms: u64,
    until: Option<&Until>,
) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + STREAM_WAIT;
    // The decoder's events are the job's last event output in graph order (a frame
    // row's `clock_recover` publishes its timing on an earlier one).
    let stream = loop {
        let last = node
            .job_outputs(job)
            .into_iter()
            .filter(|(k, _)| *k == StreamKind::Event)
            .map(|(_, s)| s)
            .next_back();
        if let Some(s) = last {
            break s;
        }
        if let Some(why) = failure(node, job) {
            return Err(why);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("the job has no event stream".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let Some(rx) = node.bus().subscribe(&stream) else {
        return Err(failure(node, job).unwrap_or_else(|| format!("no event within {within_ms} ms")));
    };
    wait_for_event(node, job, rx, protocol, within_ms, until).await
}

/// The first event of `protocol` from `rx` (already subscribed, so none published
/// before the wait is lost), waiting `within_ms` clamped as [`first_event`] does;
/// `until` names a completing event's fields.
async fn wait_for_event(
    node: &zeta_core::node::Node,
    job: &zeta_core::types::JobId,
    mut rx: broadcast::Receiver<Frame>,
    protocol: &str,
    within_ms: u64,
    until: Option<&Until>,
) -> Result<Value, String> {
    // The wait as it is served: `within_ms`, kept to at least 1 ms and, with
    // `until`, [`UNTIL_MAX_MS`] (without, [`TAIL_MAX_MS`]). The failure names
    // this span, not the row's configured one.
    let cap = if until.is_some() {
        UNTIL_MAX_MS
    } else {
        TAIL_MAX_MS
    };
    let wait_ms = within_ms.clamp(1, cap);
    let none = || failure(node, job).unwrap_or_else(|| format!("no event within {wait_ms} ms"));
    // One deadline for the whole wait. A busy stream keeps a receive ready,
    // so the timeout is never polled while events await: each received
    // frame is checked against the deadline before it is accepted.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
    // The last event of the row's protocol seen, for a timeout to name.
    let mut last: Option<Value> = None;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(f)) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(waited_out(until, last.as_ref(), wait_ms).unwrap_or_else(none));
                }
                if let Payload::Event(v) = f.payload
                    && v["protocol"] == protocol
                {
                    match until.filter(|u| !lacking(u, &v).is_empty()) {
                        None => return Ok(v),
                        Some(_) => last = Some(v),
                    }
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => {
                return Err(waited_out(until, last.as_ref(), wait_ms).unwrap_or_else(none));
            }
        }
    }
}

/// The fields `until` names that `event` does not carry non-null: a
/// completing event carries every one.
fn lacking(until: &Until, event: &Value) -> Vec<String> {
    until
        .present
        .iter()
        .filter(|f| event.get(f.as_str()).is_none_or(Value::is_null))
        .cloned()
        .collect()
}

/// Why a wait for a completing event ended without one: the last event seen
/// and the fields it lacked, in the wait as it was served (`wait_ms`, the
/// clamped `within_ms`). `None` when no event of the row's protocol was
/// seen, for the caller's own reason (a failed job, or none in time).
fn waited_out(until: Option<&Until>, last: Option<&Value>, wait_ms: u64) -> Option<String> {
    let (u, v) = (until?, last?);
    Some(format!(
        "no event presenting {} within {wait_ms} ms; the last event seen was {v}, it lacked {}",
        u.present.join(", "),
        lacking(u, v).join(", ")
    ))
}

/// Why the job is no longer running, `None` while it runs.
fn failure(node: &zeta_core::node::Node, job: &zeta_core::types::JobId) -> Option<String> {
    let rec = node.job_list().into_iter().find(|r| &r.id == job)?;
    match rec.state {
        JobState::Running | JobState::Created => None,
        JobState::Failed { reason } => Some(format!("job failed: {reason}")),
        other => Some(format!(
            "job {}",
            serde_json::to_string(&other).unwrap_or_default()
        )),
    }
}

/// `expect` (an object) as a subset of `event`: each expected key must equal the event's,
/// or, for `{"near": N, "within": D}` (exactly those two keys), be a number within `D` of
/// `N`, or, for `{"present": true}` (exactly that key), be non-null, whatever its value
/// (an artefact id a test cannot know). `t_ns` and `summary` are only compared when `expect`
/// names them. The failure is the compact diff, `<key>: expected <v>, got <v|missing>` for
/// each key that differs.
fn compare(expect: &Value, event: &Value) -> Outcome {
    let Some(want) = expect.as_object() else {
        return Outcome::Fail(format!("expect is not an object: {expect}"));
    };
    let diff: Vec<String> = want
        .iter()
        .filter_map(|(k, v)| {
            let got = event.get(k.as_str());
            let ok = match presence(v) {
                Some(()) => got.is_some_and(|g| !g.is_null()),
                None => match tolerance(v) {
                    Some(Ok((near, within))) => got
                        .and_then(Value::as_f64)
                        .is_some_and(|g| (g - near).abs() <= within),
                    Some(Err(why)) => return Some(format!("{k}: {why}")),
                    None => got == Some(v),
                },
            };
            if ok {
                return None;
            }
            let shown = got.map_or_else(|| "missing".to_string(), Value::to_string);
            Some(format!("{k}: expected {}, got {shown}", expected_text(v)))
        })
        .collect();
    if diff.is_empty() {
        Outcome::Ok
    } else {
        Outcome::Fail(diff.join("; "))
    }
}

/// `want` as `expect`'s presence test: `{"present": true}` (exactly that
/// object — one key, the boolean `true`) matches a field that is non-null
/// (an artefact id a test cannot know). Any other value, an object
/// containing `present` or not, compares literally: `None` for any other
/// shape.
fn presence(want: &Value) -> Option<()> {
    let o = want.as_object()?;
    (o.len() == 1 && o.get("present") == Some(&Value::Bool(true))).then_some(())
}

/// `want` as a tolerance, `(near, within)`: `None` when it is not an object of exactly the
/// keys `near` and `within`, the complaint when either is malformed.
fn tolerance(want: &Value) -> Option<Result<(f64, f64), &'static str>> {
    let o = want.as_object()?;
    if o.len() != 2 {
        return None;
    }
    let (near, within) = (o.get("near")?, o.get("within")?);
    let Some(near) = near.as_f64() else {
        return Some(Err("expect.near must be a number"));
    };
    match within.as_f64() {
        Some(w) if w >= 0.0 => Some(Ok((near, w))),
        _ => Some(Err("expect.within must be a non-negative number")),
    }
}

/// An expected value as the diff shows it: `within 0.0001 of -27.3842` for a tolerance,
/// `present` for a presence test, the compact JSON otherwise.
fn expected_text(want: &Value) -> String {
    if presence(want).is_some() {
        "present".into()
    } else if let Some(Ok(_)) = tolerance(want) {
        format!("within {} of {}", want["within"], want["near"])
    } else {
        want.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fail(s: &str) -> Outcome {
        Outcome::Fail(s.into())
    }

    /// Each check's scratch directory is new: a name keyed on the process and row could
    /// be one a killed check left behind.
    #[test]
    fn every_check_gets_a_fresh_scratch_directory() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let a = fresh_scratch(&state).unwrap();
        let b = fresh_scratch(&state).unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        assert!(a.starts_with(&state) && b.starts_with(&state));
    }

    /// A removal that fails at first (here the parent is read-only for a moment, as a node
    /// still writing its state directory makes it fail) is retried until it goes.
    #[tokio::test]
    async fn the_scratch_dir_goes_once_what_blocked_its_removal_is_done() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("check-1-row");
        std::fs::create_dir_all(&scratch).unwrap();
        let parent = dir.path().to_path_buf();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();
        let p = parent.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        });
        remove_scratch(&scratch).await;
        release.join().unwrap();
        assert!(!scratch.exists(), "left behind");
    }

    #[test]
    fn compare_accepts_a_value_within_the_tolerance() {
        let want = json!({"lat": {"near": -27.3842, "within": 0.0001}, "id": "X"});
        let ev = json!({"lat": -27.38417, "id": "X", "t_ns": 1});
        assert_eq!(compare(&want, &ev), Outcome::Ok);
    }

    #[test]
    fn compare_rejects_outside_with_the_diff_line() {
        let want = json!({"lat": {"near": -27.3842, "within": 0.0001}});
        let ev = json!({"lat": -27.39});
        assert_eq!(
            compare(&want, &ev),
            fail("lat: expected within 0.0001 of -27.3842, got -27.39")
        );
    }

    #[test]
    fn compare_rejects_a_bad_tolerance_and_a_non_number() {
        let want = json!({"lat": {"near": -27.3842, "within": 0.0001}});
        assert_eq!(
            compare(&want, &json!({"lat": "x"})),
            fail("lat: expected within 0.0001 of -27.3842, got \"x\"")
        );
        assert_eq!(
            compare(&want, &json!({})),
            fail("lat: expected within 0.0001 of -27.3842, got missing")
        );
        let ev = json!({"lat": 1});
        assert_eq!(
            compare(&json!({"lat": {"near": "a", "within": 1}}), &ev),
            fail("lat: expect.near must be a number")
        );
        assert_eq!(
            compare(&json!({"lat": {"near": 1, "within": -1}}), &ev),
            fail("lat: expect.within must be a non-negative number")
        );
    }

    #[test]
    fn compare_keeps_exact_equality_for_other_objects() {
        let ev = json!({"path": ["A", "B"], "lat": 1});
        assert_eq!(compare(&json!({"path": ["A", "B"]}), &ev), Outcome::Ok);
        assert!(matches!(
            compare(&json!({"lat": {"near": 1}}), &ev),
            Outcome::Fail(m) if m.starts_with("lat: ")
        ));
    }

    // Task 20: a row's test may wait for a completing event, the one whose
    // fields `until.present` names are all non-null.

    /// The fake `fake_artefacts` program (zeta-ext's test stand-in), its
    /// `--mode` argument picking what it writes.
    fn fake_artefacts() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../zeta-ext/tests/fake_artefacts")
    }

    /// The row `id` running the fake `fake_artefacts` in `mode`, its `test` a
    /// synthesised burst with `expect` compared within `within_ms`, waiting
    /// for the completing event (`until`) or taking the first (no `until`).
    fn arf_row(
        dir: &Path,
        id: &str,
        mode: &str,
        expect: Value,
        within_ms: u64,
        until: Option<Value>,
    ) {
        let mut row = json!({
            "id": id,
            "name": "arf test row",
            "family": "general",
            "band": {"bandwidth_hz": 12500, "centers_hz": [], "min_hz": null},
            "modulation": [],
            "label": "ARF",
            "protocol": id,
            "decoder": {
                "kind": "program",
                "programs": [fake_artefacts().display().to_string()],
                "args": ["--out", "$out_dir", "--settle-ms", "200", mode],
                "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
                "output": {"via": "stdout", "port": null, "parser": "json_lines"},
                "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"},
                "artefacts": {"patterns": ["*.png"], "settle_ms": 200}
            },
            "event": {"schema": {"type": "object",
                "properties": {"file": {"type": "string"}, "text": {"type": "string"}}},
                "summary": "line"},
            "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
                "min_span_ms": 1000, "quick": null},
            "catalogue": [],
            "test": {
                "kind": "synth", "family": "fsk", "symbol_rate_baud": 1200,
                "deviation_hz": 4500, "order": 2, "bits": "pattern:aa", "repeat": 1,
                "expect": expect, "within_ms": within_ms
            }
        });
        if let Some(u) = until {
            row["test"]["until"] = u;
        }
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{id}.json")), row.to_string()).unwrap();
    }

    /// The outcome of checking the row `id` written under `dir`'s modes, as
    /// `zeta modes check <id>` reports it.
    async fn row_outcome(dir: &Path, id: &str) -> Outcome {
        let state = dir.join("state");
        let modes_dir = dir.join("modes");
        let handlers_dir = dir.join("handlers");
        std::fs::create_dir_all(&handlers_dir).unwrap();
        let (registry, modes, _, _) = node_setup::load_modes(
            &state,
            None,
            &[],
            None,
            Some(modes_dir.clone()),
            Some(handlers_dir.clone()),
        )
        .await
        .unwrap();
        let m = modes
            .get()
            .expect("the modes loaded")
            .get(id)
            .expect("the row")
            .clone();
        let ctx = Ctx {
            state_dir: state,
            registry,
            modes,
            modes_dir: Some(modes_dir),
            handlers_dir: Some(handlers_dir),
            keep: None,
        };
        check_row(&m, &ctx, false).await
    }

    /// A row whose test waits for the completing event (`until`) reads `ok`
    /// once the fake's final line lands: a start line, three progress lines,
    /// then the picture and the line naming it, compared against that line
    /// with the artefact id present.
    #[tokio::test]
    async fn a_row_test_may_wait_for_a_completing_event() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_wait",
            "progress",
            json!({"text": "written", "file": "picture.png", "artefact": {"present": true}}),
            5000,
            Some(json!({"present": ["artefact"]})),
        );
        assert_eq!(row_outcome(dir.path(), "staged_wait").await, Outcome::Ok);
    }

    /// The same with the PNG never written: the row fails, its wait timed out
    /// naming the last event seen and the field it lacked.
    #[tokio::test]
    async fn a_row_test_that_never_completes_fails_naming_the_lacked_field() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_never",
            "progressnever",
            json!({"text": "written", "file": "missing.png", "artefact": {"present": true}}),
            3000,
            Some(json!({"present": ["artefact"]})),
        );
        match row_outcome(dir.path(), "staged_never").await {
            Outcome::Fail(why) => {
                assert!(
                    why.starts_with(
                        "no event presenting artefact within 3000 ms; the last event seen was {"
                    ),
                    "{why}"
                );
                assert!(why.contains("\"file\":\"missing.png\""), "{why}");
                assert!(why.ends_with("it lacked artefact"), "{why}");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// Without `until` the first event is the compared one, as before (Task
    /// 20 changes nothing about a row that takes it): the start line.
    #[tokio::test]
    async fn a_row_test_without_until_compares_the_first_event() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_first",
            "progress",
            json!({"text": "written", "file": "picture.png"}),
            5000,
            None,
        );
        assert_eq!(
            row_outcome(dir.path(), "staged_first").await,
            Outcome::Fail(
                "file: expected \"picture.png\", got missing; text: expected \"written\", got \"start\""
                    .into()
            )
        );
    }

    /// A legacy row: no `until`, an event carrying an `artefact` field of its
    /// own (the fake's line names one no store holds). The field is taken as
    /// any other value, not verified against the store — only a test whose
    /// `until.present` names `artefact` asks for that.
    #[tokio::test]
    async fn a_row_test_without_until_takes_its_event_s_artefact_as_a_value() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_legacy",
            "legacy",
            json!({"text": "ready"}),
            5000,
            None,
        );
        assert_eq!(row_outcome(dir.path(), "staged_legacy").await, Outcome::Ok);
    }

    /// A busy stream does not stretch the wait past its deadline. The fake's
    /// `flood` mode bursts progress lines for two seconds — past the row's
    /// small `within_ms` — then writes the picture and the line naming it:
    /// the row fails on time, the deadline, not the stream's pace, ending
    /// the wait.
    #[tokio::test]
    async fn a_row_test_on_a_busy_stream_keeps_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_flood",
            "flood",
            json!({"text": "written", "file": "picture.png"}),
            500,
            Some(json!({"present": ["artefact"]})),
        );
        match row_outcome(dir.path(), "staged_flood").await {
            Outcome::Fail(why) => {
                assert!(
                    why.contains("no event presenting artefact within 500 ms"),
                    "{why}"
                );
                assert!(why.ends_with("it lacked artefact"), "{why}");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// The failure names the wait it served, not the one the row named: a
    /// `within_ms` below 1 ms serves 1 ms (a 0 would be no wait at all).
    #[tokio::test]
    async fn a_row_test_names_the_wait_it_served() {
        let dir = tempfile::tempdir().unwrap();
        arf_row(
            dir.path(),
            "staged_wait0",
            "progressnever",
            json!({"text": "written", "file": "missing.png"}),
            0,
            Some(json!({"present": ["artefact"]})),
        );
        match row_outcome(dir.path(), "staged_wait0").await {
            Outcome::Fail(why) => assert!(why.contains("within 1 ms"), "{why}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// `expect`'s presence test beside `near`: `{"present": true}` matches any
    /// non-null value, an id the test cannot know, and fails on `null` and on
    /// a missing field. A `present` that is not the matcher — `{"present":
    /// false}`, `{"present": "yes"}` — is a literal expectation: only the
    /// exact object `{"present": true}` (one key, the boolean `true`) matches.
    #[test]
    fn compare_takes_a_present_matcher_beside_near() {
        let want = json!({"artefact": {"present": true}, "file": "picture.png"});
        let ev = json!({"artefact": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "file": "picture.png"});
        assert_eq!(compare(&want, &ev), Outcome::Ok);
        assert_eq!(
            compare(
                &want,
                &json!({"artefact": Value::Null, "file": "picture.png"})
            ),
            fail("artefact: expected present, got null")
        );
        assert_eq!(
            compare(&want, &json!({"file": "picture.png"})),
            fail("artefact: expected present, got missing")
        );
        assert_eq!(
            compare(
                &json!({"a": {"present": false}}),
                &json!({"a": {"present": false}})
            ),
            Outcome::Ok
        );
        assert_eq!(
            compare(&json!({"a": {"present": false}}), &json!({"a": 1})),
            fail("a: expected {\"present\":false}, got 1")
        );
        assert_eq!(
            compare(&json!({"a": {"present": "yes"}}), &json!({"a": 1})),
            fail("a: expected {\"present\":\"yes\"}, got 1")
        );
    }

    /// A timeout's failure names the last event seen and the fields it lacked;
    /// with no event of the row's protocol seen, there is nothing to name.
    #[test]
    fn a_timeout_names_the_last_event_and_the_fields_it_lacked() {
        let until = Until {
            present: vec!["artefact".into()],
        };
        let ev = json!({"artefact": Value::Null, "file": "missing.png"});
        assert_eq!(
            waited_out(Some(&until), Some(&ev), 3000),
            Some(
                "no event presenting artefact within 3000 ms; the last event seen was \
                 {\"artefact\":null,\"file\":\"missing.png\"}, it lacked artefact"
                    .into()
            )
        );
        let two = Until {
            present: vec!["artefact".into(), "file".into()],
        };
        assert_eq!(
            waited_out(Some(&two), Some(&json!({"file": "missing.png"})), 3000),
            Some(
                "no event presenting artefact, file within 3000 ms; the last event seen was \
                 {\"file\":\"missing.png\"}, it lacked artefact"
                    .into()
            )
        );
        assert_eq!(waited_out(Some(&until), None, 3000), None);
        assert_eq!(waited_out(None, Some(&ev), 3000), None);
    }

    /// The media type a stored file's extension gives it, as the store and the
    /// check read it; any other extension names no stored file.
    #[test]
    fn a_stored_files_media_type_comes_from_its_extension() {
        for (file, want) in [
            ("picture.png", "image/png"),
            ("a/pic.jpg", "image/jpeg"),
            ("a/pic.jpeg", "image/jpeg"),
            ("MSU-MR/MSU-MR-1.png", "image/png"),
            ("product.json", "application/json"),
            ("product.cbor", "application/cbor"),
        ] {
            assert_eq!(artefact_media_type(file), Some(want), "{file}");
        }
        assert_eq!(artefact_media_type("notes.txt"), None);
        assert_eq!(artefact_media_type("noext"), None);
    }

    // Task 31: a packet rider's `test` is a list of pcap cases, each run through a job
    // of its parent mode, the rider attached to it, and the case's file held until it is.

    /// The outcome of checking the row `id` under `dir`'s modes, `strict` or not.
    async fn row_outcome_with(dir: &Path, id: &str, strict: bool) -> Outcome {
        let state = dir.join("state");
        let modes_dir = dir.join("modes");
        let handlers_dir = dir.join("handlers");
        std::fs::create_dir_all(&handlers_dir).unwrap();
        let (registry, modes, _, _) = node_setup::load_modes(
            &state,
            None,
            &[],
            None,
            Some(modes_dir.clone()),
            Some(handlers_dir.clone()),
        )
        .await
        .unwrap();
        let m = modes
            .get()
            .expect("the modes loaded")
            .get(id)
            .expect("the row")
            .clone();
        let ctx = Ctx {
            state_dir: state,
            registry,
            modes,
            modes_dir: Some(modes_dir),
            handlers_dir: Some(handlers_dir),
            keep: None,
        };
        check_row(&m, &ctx, strict).await
    }

    /// Why the row `id` under `dir`'s modes is not ready, `None` when it is.
    async fn row_broken(dir: &Path, id: &str) -> Option<String> {
        let (_, modes, _, _) = node_setup::load_modes(
            &dir.join("state"),
            None,
            &[],
            None,
            Some(dir.join("modes")),
            Some(dir.join("handlers")),
        )
        .await
        .unwrap();
        let loaded = modes.get().expect("the modes loaded");
        let m = loaded.get(id).expect("the row");
        (m.state != zeta_core::modes::ModeState::Ready)
            .then(|| m.reason.clone().unwrap_or_default())
    }

    /// `<dir>/modes/<id>.json`: a mode row with no decoder of its own, a scratch
    /// handler's program the only one that can run it (a pcap case's parent).
    fn pcap_parent(dir: &Path, id: &str) {
        let row = json!({
            "id": id,
            "name": "Pcap test parent",
            "family": "general",
            "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
            "modulation": [],
            "label": "PCAP",
            "protocol": "none",
            "decoder": serde_json::Value::Null,
            "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
            "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
                "min_span_ms": 1000, "quick": serde_json::Value::Null},
            "catalogue": [],
            "test": serde_json::Value::Null
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{id}.json")), row.to_string()).unwrap();
    }

    /// `<dir>/modes/<id>.json`: a row that rides the packets of `with`, the `echo` parser
    /// (`test-fake`), its `test` the pcap `cases` (or `null`).
    fn pcap_rider(dir: &Path, id: &str, with: &[&str], cases: Value) {
        let row = json!({
            "id": id,
            "name": "Pcap test rider",
            "family": "general",
            "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
            "modulation": [],
            "label": "ECHO",
            "protocol": "echo",
            "decoder": {"kind": "packets", "parser": "echo"},
            "rides": {"with": with, "stream": "packet"},
            "event": {
                "schema": {"type": "object", "properties": {
                    "protocol": {"type": "string"},
                    "link_type": {"type": "integer"},
                    "length_bytes": {"type": "integer"}
                }},
                "summary": "{link_type} {length_bytes} B"
            },
            "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
                "min_span_ms": 1000, "quick": serde_json::Value::Null},
            "catalogue": [],
            "test": cases
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{id}.json")), row.to_string()).unwrap();
    }

    /// A classic pcap file of `link_type`, one record per packet.
    fn classic_pcap(path: &Path, link_type: u16, packets: &[Vec<u8>]) {
        let mut f = Vec::new();
        f.extend_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        f.extend_from_slice(&0i32.to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&262_144u32.to_le_bytes());
        f.extend_from_slice(&u32::from(link_type).to_le_bytes());
        for (i, p) in packets.iter().enumerate() {
            f.extend_from_slice(&(i as u32).to_le_bytes());
            f.extend_from_slice(&0u32.to_le_bytes());
            f.extend_from_slice(&(p.len() as u32).to_le_bytes());
            f.extend_from_slice(&(p.len() as u32).to_le_bytes());
            f.extend_from_slice(p);
        }
        std::fs::write(path, f).unwrap();
    }

    /// A path under `dir` for a case's file.
    fn fixture(dir: &Path, name: &str) -> PathBuf {
        let fixtures = dir.join("fixtures");
        std::fs::create_dir_all(&fixtures).unwrap();
        fixtures.join(name)
    }

    /// A path with `$` text reaches the replayer as written (`$$` is the handler
    /// substitution's literal `$`), and the packet port stays the node's placeholder.
    #[test]
    fn a_pcap_handlers_paths_escape_a_dollar() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a$packet_port.pcap");
        let release = dir.path().join("release$out_dir-0");
        let handlers = dir.path().join("handlers");
        write_pcap_handler(
            &handlers,
            "pcap-check-0",
            "pcap_parent_a",
            &file,
            &release,
            Path::new("/usr/bin/zeta"),
        )
        .unwrap();
        let text = std::fs::read_to_string(handlers.join("pcap-check-0.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let args = v["modes"]["pcap_parent_a"]["args"].as_array().unwrap();
        let arg = |flag: &str| {
            let at = args.iter().position(|a| a == flag).unwrap();
            args[at + 1].as_str().unwrap().to_string()
        };
        assert_eq!(arg("--file"), file.display().to_string().replace('$', "$$"));
        assert_eq!(
            arg("--release"),
            release.display().to_string().replace('$', "$$")
        );
        assert_eq!(arg("--packet-port"), "$packet_port");
    }

    /// A case whose `link_type` is not the file's fails at the check, naming both
    /// numbers; the row itself still validates and lists as before.
    #[tokio::test]
    async fn a_pcap_case_link_type_mismatch_names_both_numbers() {
        let dir = tempfile::tempdir().unwrap();
        pcap_parent(dir.path(), "pcap_parent_a");
        let a = fixture(dir.path(), "a.pcap");
        classic_pcap(&a, 147, &[vec![1, 2, 3, 4]]);
        pcap_rider(
            dir.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "pcap", "cases": [
                {"path": a.display().to_string(), "link_type": 105,
                 "parent": "pcap_parent_a",
                 "expect": {"link_type": 147}, "within_ms": 2000}
            ]}),
        );
        assert_eq!(row_broken(dir.path(), "pcap_ride").await, None);
        match row_outcome(dir.path(), "pcap_ride").await {
            Outcome::Fail(why) => {
                assert!(why.starts_with(&format!("{}: ", a.display())), "{why}");
                assert!(
                    why.contains("its link type is 147") && why.contains("the case's is 105"),
                    "{why}"
                );
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// A case whose file is absent is `skipped`, and a failure with `--strict`.
    #[tokio::test]
    async fn a_missing_pcap_file_is_skipped_and_strict_fails() {
        let dir = tempfile::tempdir().unwrap();
        pcap_parent(dir.path(), "pcap_parent_a");
        let missing = fixture(dir.path(), "gone.pcap");
        pcap_rider(
            dir.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "pcap", "cases": [
                {"path": missing.display().to_string(), "link_type": 147,
                 "parent": "pcap_parent_a",
                 "expect": {"link_type": 147}, "within_ms": 2000}
            ]}),
        );
        match row_outcome(dir.path(), "pcap_ride").await {
            Outcome::Skipped(why) => assert!(why.contains("gone.pcap"), "{why}"),
            other => panic!("expected a skip, got {other:?}"),
        }
        match row_outcome_with(dir.path(), "pcap_ride", true).await {
            Outcome::Fail(why) => assert!(why.contains("gone.pcap"), "{why}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// A case whose file takes longer to replay than its `within_ms` fails when the file
    /// is opened, naming the file, the packets, the pace and the wait, rather than timing
    /// out after the wait with no word on why.
    #[tokio::test]
    async fn a_pcap_case_too_long_for_its_wait_fails_naming_both() {
        let dir = tempfile::tempdir().unwrap();
        pcap_parent(dir.path(), "pcap_parent_a");
        let a = fixture(dir.path(), "long.pcap");
        classic_pcap(&a, 147, &vec![vec![1]; 7001]);
        pcap_rider(
            dir.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "pcap", "cases": [
                {"path": a.display().to_string(), "link_type": 147,
                 "parent": "pcap_parent_a",
                 "expect": {"link_type": 147}, "within_ms": 30000}
            ]}),
        );
        match row_outcome(dir.path(), "pcap_ride").await {
            Outcome::Fail(why) => {
                assert!(why.starts_with(&format!("{}: ", a.display())), "{why}");
                assert!(
                    why.contains(
                        "7001 packets take 35 s to replay at 5 ms each, beyond within_ms 30000"
                    ),
                    "{why}"
                );
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// The wait is capped at [`TAIL_MAX_MS`] even when a case names more: a file that
    /// would need longer than the cap fails, naming the cap and the case's own wait.
    #[tokio::test]
    async fn a_pcap_case_beyond_the_wait_cap_fails_naming_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        pcap_parent(dir.path(), "pcap_parent_a");
        let a = fixture(dir.path(), "longer.pcap");
        classic_pcap(&a, 147, &vec![vec![1]; 7001]);
        pcap_rider(
            dir.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "pcap", "cases": [
                {"path": a.display().to_string(), "link_type": 147,
                 "parent": "pcap_parent_a",
                 "expect": {"link_type": 147}, "within_ms": 60000}
            ]}),
        );
        match row_outcome(dir.path(), "pcap_ride").await {
            Outcome::Fail(why) => assert!(
                why.contains("7001 packets take 35 s to replay at 5 ms each")
                    && why.contains("beyond the 30000 ms cap (within_ms 60000)"),
                "{why}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// A case naming a `parent` outside the row's `rides.with` is refused at row
    /// validation, so the row is broken before any file is opened.
    #[tokio::test]
    async fn a_pcap_case_parent_outside_rides_with_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        pcap_parent(dir.path(), "pcap_parent_a");
        pcap_parent(dir.path(), "pcap_parent_b");
        pcap_rider(
            dir.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "pcap", "cases": [
                {"path": "/nonexistent/zeta-test/a.pcap", "link_type": 147,
                 "parent": "pcap_parent_b",
                 "expect": {"link_type": 147}, "within_ms": 2000}
            ]}),
        );
        let why = row_broken(dir.path(), "pcap_ride").await.expect("broken");
        assert!(why.starts_with("test.cases[0].parent: "), "{why}");
        assert!(why.contains("pcap_parent_b"), "{why}");
    }

    /// A pcap test on any decoder but `packets` is refused, and so is a synth test on a
    /// row that rides packets.
    #[tokio::test]
    async fn only_a_packet_rider_has_pcap_cases_and_no_other_test() {
        let dir = tempfile::tempdir().unwrap();
        // `rds_decode`'s own row as another id, with a pcap test.
        let mut rds: Value =
            serde_json::from_str(include_str!("../../../modes/rds_decode.json")).unwrap();
        rds["id"] = "rds_pcap".into();
        rds["test"] = json!({"kind": "pcap", "cases": [
            {"path": "/nonexistent/zeta-test/a.pcap", "link_type": 147,
             "parent": "wfm_demod", "expect": {}, "within_ms": 2000}
        ]});
        std::fs::create_dir_all(dir.path().join("modes")).unwrap();
        std::fs::write(dir.path().join("modes/rds_pcap.json"), rds.to_string()).unwrap();
        let why = row_broken(dir.path(), "rds_pcap").await.expect("broken");
        assert!(why.starts_with("test.kind: "), "{why}");
        assert!(why.contains("packets"), "{why}");

        // An echoing packet rider whose test is a synthesised capture.
        let other = tempfile::tempdir().unwrap();
        pcap_parent(other.path(), "pcap_parent_a");
        pcap_rider(
            other.path(),
            "pcap_ride",
            &["pcap_parent_a"],
            json!({"kind": "synth", "family": "fsk", "symbol_rate_baud": 1200,
                "deviation_hz": 4500, "order": 2, "bits": "pattern:aa", "repeat": 1,
                "expect": {"link_type": 147}, "within_ms": 2000}),
        );
        let why = row_broken(other.path(), "pcap_ride").await.expect("broken");
        assert!(why.starts_with("test.kind: "), "{why}");
        assert!(why.contains("pcap cases"), "{why}");
    }
}
