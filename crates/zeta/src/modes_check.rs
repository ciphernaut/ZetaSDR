//! `zeta modes check [ID] [--strict] [--handler H] [--keep DIR]`: run each mode row's `test`
//! on a node over a synthesised (or fixture) capture and print one line per row (per mode's
//! handler `H`, with `--handler`). Local only: it opens its
//! own nodes, one per row, in a scratch directory under the state directory. With `--keep`,
//! each capture a test ran on is copied into `DIR` before the scratch directory goes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::broadcast;
use zeta_core::capture::{CaptureMeta, write_cf32};
use zeta_core::job::JobState;
use zeta_core::modes::{
    LoadedMode, ModeHandler, ModeRegistry, ModeState, ModesHandle, Role, RowTest, TestSpec,
};
use zeta_core::ops::{JobKind, Op, OpResult};
use zeta_core::stream::Payload;
use zeta_core::types::{Hz, SourceId, StreamKind, Timestamp};

use crate::node_setup;
use crate::sources::{PluginSpec, SourceSpec};

/// The source id every check's node attaches the capture as.
const SOURCE: &str = "check";

/// The centre a synthesised capture is labelled with when the row names none (RDS: any
/// broadcast station).
const DEFAULT_CENTER_HZ: u64 = 100_000_000;

/// Longest the job's event stream may take to appear after the job starts.
const STREAM_WAIT: Duration = Duration::from_secs(2);

/// The longest a check waits for its event. The wait ends at the first matching event, so a
/// row that passes costs no more than its decode takes; the cap only bounds a row that fails,
/// and leaves a slow decoder room on a loaded host.
const TAIL_MAX_MS: u64 = 30_000;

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
    let scratch = ctx
        .state_dir
        .join(format!("check-{}-{}", std::process::id(), m.row.id.0));
    let outcome = match std::fs::create_dir_all(&scratch) {
        Ok(()) => match capture(m, test, &scratch) {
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
        Err(e) => Outcome::Fail(format!("{}: {e}", scratch.display())),
    };
    remove_scratch(&scratch).await;
    outcome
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
    // No knowledge provider (`--knowledge-acma`) is attached here: a row check needs none.
    let opened = node_setup::open_with(
        scratch.join("state"),
        ctx.registry.clone(),
        ctx.modes.clone(),
        ctx.modes_dir.clone(),
        ctx.handlers_dir.clone(),
        None,
        &[source],
        Default::default(),
        false,
        // Its own scratch state dir.
        true,
        None,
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
    let outcome = first_event(&node, &job, &m.row.protocol, test.within_ms).await;
    let _ = node.apply(Op::JobStop { job }).await;
    match outcome {
        Ok(event) => compare(&test.expect, &event),
        Err(why) => Outcome::Fail(why),
    }
}

/// The SigMF pair the test runs on, as its meta path, and the job's centre: a fixture
/// as it is (centre from its meta), a synthesised capture written into `scratch`
/// (labelled with the row's first centre, the signal `offset_hz` above it).
fn capture(m: &LoadedMode, test: &RowTest, scratch: &Path) -> Result<(PathBuf, u64), String> {
    match &test.kind {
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
                m.row
                    .band
                    .centers_hz
                    .first()
                    .copied()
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

/// The payload of the first event in the row's `protocol` on the job's decoder output
/// within `within_ms` (of the stream appearing; a frame row's `frame_decode` forwards the
/// slicer's `bits` events beside its frames), or why there is none: the job failed, or
/// the time passed.
async fn first_event(
    node: &zeta_core::node::Node,
    job: &zeta_core::types::JobId,
    protocol: &str,
    within_ms: u64,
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
    let none = || failure(node, job).unwrap_or(format!("no event within {within_ms} ms"));
    let Some(mut rx) = node.bus().subscribe(&stream) else {
        return Err(none());
    };
    let until =
        tokio::time::Instant::now() + Duration::from_millis(within_ms.clamp(1, TAIL_MAX_MS));
    loop {
        match tokio::time::timeout_at(until, rx.recv()).await {
            Ok(Ok(f)) => {
                if let Payload::Event(v) = f.payload
                    && v["protocol"] == protocol
                {
                    return Ok(v);
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return Err(none()),
        }
    }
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
/// `N`. `t_ns` and `summary` are only compared when `expect` names them. The failure is
/// the compact diff, `<key>: expected <v>, got <v|missing>` for each key that differs.
fn compare(expect: &Value, event: &Value) -> Outcome {
    let Some(want) = expect.as_object() else {
        return Outcome::Fail(format!("expect is not an object: {expect}"));
    };
    let diff: Vec<String> = want
        .iter()
        .filter_map(|(k, v)| {
            let got = event.get(k.as_str());
            let ok = match tolerance(v) {
                Some(Ok((near, within))) => got
                    .and_then(Value::as_f64)
                    .is_some_and(|g| (g - near).abs() <= within),
                Some(Err(why)) => return Some(format!("{k}: {why}")),
                None => got == Some(v),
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
/// the compact JSON otherwise.
fn expected_text(want: &Value) -> String {
    match tolerance(want) {
        Some(Ok(_)) => format!("within {} of {}", want["within"], want["near"]),
        _ => want.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fail(s: &str) -> Outcome {
        Outcome::Fail(s.into())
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
}
