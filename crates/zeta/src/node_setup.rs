//! Build the node the CLI drives: stage registry (core plus `zeta-dsp`, `transcribe` on the
//! speech backend, plus `--plugin` stages), sources (SigMF files, KiwiSDRs, other ZetaSDR
//! nodes, VRT senders over UDP, and SoapySDR devices when built with `--cfg soapy`),
//! knowledge (the builtin signatures and the signal catalogue) and classifiers
//! (`zeta_dsp::classifiers`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use zeta_core::bursts::BurstPolicy;
use zeta_core::classify::StubClassifier;
use zeta_core::host::{AvPolicy, AvRecord, HostProbe};
use zeta_core::knowledge::StaticKnowledge;
use zeta_core::modes::{Install, ModeRegistry, ModeState};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::packet_capture::PacketCaptureStage;
use zeta_core::port::Port;
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::stream_in::StreamInStage;
use zeta_core::types::{Hz, SourceId, SourcePosition};
use zeta_ext::av_trial::{AvTrials, TrialsHandle};
use zeta_ext::{ExternalDecodeStage, ModesHandle};
use zeta_plugin::host::PluginCommand;
use zeta_source_file::{FileOpts, FileSource};
use zeta_source_kiwi::{KiwiConfig, KiwiSource};
use zeta_source_node::{NodePort, NodeSourceConfig};
use zeta_source_vrt::VrtSourceConfig;
use zeta_source_worker::port::WorkerPort;
use zeta_speech::{SpeechBackend, TranscribeStage};

use crate::sources::{PluginSpec, SourceSpec};

/// `$XDG_STATE_HOME/zetasdr`, else `$HOME/.local/state/zetasdr`.
pub fn default_state_dir() -> Result<PathBuf, String> {
    let var = |k| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(x) = var("XDG_STATE_HOME") {
        return Ok(x.join("zetasdr"));
    }
    var("HOME")
        .map(|h| h.join(".local/state/zetasdr"))
        .ok_or_else(|| "neither XDG_STATE_HOME nor HOME is set; pass --state-dir".into())
}

/// `modes-checked.json` in `state_dir`: when each program row last passed `zeta modes check`.
pub fn checked_path(state_dir: &Path) -> PathBuf {
    state_dir.join(zeta_core::modes::MODES_CHECKED_FILE)
}

/// Longest a `transcribe` stage waits for the speech backend to answer one utterance.
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(30);

/// The stages the CLI node runs. `external_decode` and its `adsb_decode` alias run the
/// mode rows of the registry `modes` will hold (set once the rows are loaded against this
/// registry: see [`open`]), their fifos under `run_dir` (`--run-dir`, else
/// `<state_dir>/run`; `None`, as for a schema listing, fails a fifo row). `transcribe` runs
/// on `speech`; without one it is still registered and its jobs fail saying the node has
/// no speech backend.
pub fn registry(
    speech: Option<Arc<dyn SpeechBackend>>,
    modes: &ModesHandle,
    run_dir: Option<&Path>,
) -> StageRegistry {
    registry_with(speech, modes, &TrialsHandle::default(), run_dir)
}

/// [`registry`] whose `av_decode` places a picture that names no row by the trials
/// `trials` will hold (set once the rows are loaded: see [`open`]).
pub fn registry_with(
    speech: Option<Arc<dyn SpeechBackend>>,
    modes: &ModesHandle,
    trials: &TrialsHandle,
    run_dir: Option<&Path>,
) -> StageRegistry {
    let mut registry = StageRegistry::new();
    registry.register(Arc::new(PassthroughStage::new()));
    registry.register(Arc::new(StreamInStage::new()));
    registry.register(Arc::new(zeta_core::ts_service::TsServiceStage::default()));
    registry.register(Arc::new(
        zeta_ext::av_decode::AvDecodeStage::deferred(modes.clone()).with_trials(trials.clone()),
    ));
    registry.register(Arc::new(PacketCaptureStage::new()));
    zeta_dsp::register_all(&mut registry);
    registry.register(Arc::new(TranscribeStage::new(speech, TRANSCRIBE_TIMEOUT)));
    let mut external = ExternalDecodeStage::deferred(modes.clone());
    let mut adsb = zeta_ext::AdsbDecodeStage::deferred(modes.clone());
    if let Some(dir) = run_dir {
        external = external.with_run_dir(dir);
        adsb = adsb.with_run_dir(dir);
    }
    registry.register(Arc::new(external));
    registry.register(Arc::new(adsb));
    registry.register(Arc::new(zeta_ext::SondehubStage::new()));
    registry
}

/// What a row loses without an optional handler, in its `missing` line and the handler
/// report: the optional handlers are the voice rows' vocoders.
const OPTIONAL_LOSS: &str = "voice silent";

/// One distinct `programs` list the rows name: where to get it, and the rows that need
/// it and those that run without it.
struct HandlerGroup {
    programs: Vec<String>,
    install: Install,
    required: Vec<String>,
    optional: Vec<String>,
}

/// What the probe found for one list: its path, or the lines a missing one gives (the
/// unavailable rows' reason, the optional rows' `missing` line).
enum Probed {
    Found(PathBuf),
    Missing { reason: String, line: String },
}

/// Find the handlers of every row that needs programs on the host (a program row's
/// program, a graph row's `handlers`:
/// [`handler_blocks`](zeta_core::modes::Decoder::handler_blocks)), one probe per
/// distinct `programs` list (rows in id order), and record each row in `modes`
/// (`set_program`, then `set_missing`): every required handler found, the row is ready
/// with its first handler's path (`None` when that one is optional and missing); a
/// required one missing, it is unavailable with that list's report line as its reason.
/// Each optional handler missing adds `<programs[0]>: missing (<hint>; <url>) — voice
/// silent` to the row's `missing`. The lookup honours `ZETA_HANDLER_<PROGRAM>` (and
/// `ZETA_DUMP1090` for dump1090), an override naming no executable file being missing.
/// Returns the handler report, one line per list (spec 5.3): `zeta: handlers:
/// <programs[0]>: found <path> (<version>)`, or when it is missing `zeta: handlers:
/// <programs[0]>: missing (<hint>; <url>) — modes: <ids>` for the rows that need it and
/// `zeta: handlers: <programs[0]>: missing (<hint>; <url>) — voice silent: <ids>` for
/// those that run without it. The hint is [`Install::hint`] (`bash <script>`, else the
/// first package), left out (with its `; `) when the row names neither. A program row
/// whose block names a least version (`decoder.version`) is not among them: it is probed
/// on its own, its program run once to ask that version
/// ([`zeta_core::modes::handlers::probe_row_versions`]: `found <path> (version <v>)`, or
/// unavailable when too old or its version cannot be read). Then each handler file's
/// program, one line per file ([`zeta_core::modes::handlers::probe_handler_files`]:
/// looked up, and run only to ask the version a file's `version` block names).
pub async fn probe_handlers(modes: &mut ModeRegistry) -> Vec<String> {
    let mut groups: Vec<HandlerGroup> = Vec::new();
    // Each row with its lists in order (as indices into `groups`), and whether it runs
    // without each.
    let mut rows: Vec<(String, Vec<(usize, bool)>)> = Vec::new();
    for m in modes.all().iter().filter(|m| m.state != ModeState::Broken) {
        let blocks = m.row.handler_blocks();
        if blocks.is_empty() || zeta_core::modes::handlers::row_version(&m.row).is_some() {
            continue;
        }
        let id = m.row.id.0.clone();
        let mut lists = Vec::new();
        for b in &blocks {
            let i = match groups.iter().position(|g| g.programs == b.programs) {
                Some(i) => i,
                None => {
                    groups.push(HandlerGroup {
                        programs: b.programs.to_vec(),
                        install: b.install.clone(),
                        required: vec![],
                        optional: vec![],
                    });
                    groups.len() - 1
                }
            };
            lists.push((i, b.optional));
            let g = &mut groups[i];
            let ids = match b.optional {
                true => &mut g.optional,
                false => &mut g.required,
            };
            if !ids.contains(&id) {
                ids.push(id.clone());
            }
        }
        rows.push((id, lists));
    }
    let mut lines = Vec::new();
    // Each list's answer, in `groups`' order.
    let mut found: Vec<Probed> = Vec::new();
    for g in groups {
        let first = g.programs.first().cloned().unwrap_or_default();
        let answer = match zeta_ext::proc::find_handler(&g.programs) {
            Some(path) => {
                let version = zeta_ext::proc::handler_version(&path).await;
                let version = if version.is_empty() {
                    "version unknown".to_string()
                } else {
                    version
                };
                lines.push(format!(
                    "zeta: handlers: {first}: found {} ({version})",
                    path.display()
                ));
                Probed::Found(path)
            }
            None => {
                let hint = g
                    .install
                    .hint()
                    .map(|h| format!("{h}; "))
                    .unwrap_or_default();
                let what = format!("{first}: missing ({hint}{})", g.install.url);
                let reason = format!("{what} — modes: {}", g.required.join(", "));
                let line = format!("{what} — {OPTIONAL_LOSS}");
                if !g.required.is_empty() {
                    lines.push(format!("zeta: handlers: {reason}"));
                }
                if !g.optional.is_empty() {
                    lines.push(format!("zeta: handlers: {line}: {}", g.optional.join(", ")));
                }
                Probed::Missing { reason, line }
            }
        };
        found.push(answer);
    }
    for (id, lists) in rows {
        let answers: Vec<(&Probed, bool)> = lists.iter().map(|&(i, o)| (&found[i], o)).collect();
        let reason = answers.iter().find_map(|(a, optional)| match a {
            Probed::Missing { reason, .. } if !optional => Some(reason.clone()),
            _ => None,
        });
        let first = match (reason.is_none(), answers.first()) {
            (true, Some((Probed::Found(p), _))) => Some(p.clone()),
            _ => None,
        };
        modes.set_program(&id, first, reason);
        for (a, optional) in answers {
            if let (Probed::Missing { line, .. }, true) = (a, optional) {
                modes.set_missing(&id, line.clone());
            }
        }
    }
    lines.extend(zeta_core::modes::handlers::probe_row_versions(modes));
    lines.extend(zeta_core::modes::handlers::probe_handler_files(modes));
    lines
}

/// Why a `--source-soapy` or `zeta soapy find` cannot run in this build.
#[cfg(not(soapy))]
pub const NO_SOAPY: &str = "zeta was built without soapy: rebuild with RUSTFLAGS=\"--cfg soapy\" after installing libsoapysdr-dev";

/// `zeta soapy find`: print the attached SoapySDR devices matching `filter` as JSON.
pub fn soapy_find(filter: &str) -> std::process::ExitCode {
    #[cfg(soapy)]
    {
        match zeta_source_soapy_driver::find(filter) {
            Ok(found) => match serde_json::to_string_pretty(&found) {
                Ok(s) => {
                    println!("{s}");
                    std::process::ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("zeta: serialising output: {e}");
                    std::process::ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("zeta: soapy find {filter:?}: {e}");
                std::process::ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(soapy))]
    {
        let _ = filter;
        eprintln!("zeta: soapy find: {NO_SOAPY}");
        std::process::ExitCode::FAILURE
    }
}

/// Whether `--soapy-in-process` was given: set once by `main` before any node opens.
/// A process-wide switch rather than a parameter of [`open`], because it is a diagnosis
/// aid for the whole process and every caller of [`open`] (one-shot, `serve`, `ask`)
/// must honour it alike.
static SOAPY_IN_PROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record `--soapy-in-process` for every node this process opens.
pub fn set_soapy_in_process(on: bool) {
    SOAPY_IN_PROCESS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// What a device absent at startup adds when no earlier open cached its capabilities:
/// without them the node cannot list the source, so it is refused rather than attached
/// faulted.
#[cfg(soapy)]
const NEVER_SEEN: &str = "never seen on this host; plug it in once";

/// Open the SoapySDR device `args` as source `id`.
///
/// By default the device runs in a `zeta soapy-worker` child of this process, spawned
/// and supervised by a [`WorkerPort`](zeta_source_worker::port::WorkerPort), so a driver
/// crash faults the source and the worker is respawned instead of the node going down.
/// A device absent at startup, or whose worker crashes opening it, attaches faulted
/// (and is polled for, or respawned with backoff) when the source
/// record in `state_dir` holds the capabilities an earlier open cached; never seen, it
/// is refused. A rate cap those capabilities hold as measured is passed to the worker
/// ([`worker_args`](zeta_source_worker::port::worker_args)) with the link speed the
/// record says it was measured at (`measured_at_speed`), and the worker then skips its
/// rate probe unless its link now runs at another speed. `in_process`
/// (`--soapy-in-process`) opens the driver here instead, the
/// path before workers existed, for diagnosis. The worker port is also returned on its
/// own, to be closed before the process exits.
#[cfg(soapy)]
async fn open_soapy(
    id: &str,
    args: &str,
    in_process: bool,
    state_dir: &Path,
) -> Result<(Arc<dyn Port>, Option<Arc<WorkerPort>>), String> {
    use zeta_source_worker::port::{Timings, WorkerConfig, worker_args};
    use zeta_source_worker::ring::DEFAULT_RING_BYTES;
    if in_process {
        return zeta_source_soapy_driver::open(SourceId(id.to_owned()), args)
            .map(|s| (Arc::new(s) as Arc<dyn Port>, None))
            .map_err(|e| e.to_string());
    }
    let program = worker_program()?;
    let source = SourceId(id.to_owned());
    let record = zeta_core::node::load_source(&state_dir.join("sources"), &source);
    // The figures and the speed they were measured at, together.
    let (cached, speed) = record.map_or((None, None), |r| (r.capabilities, r.measured_at_speed));
    let seen = cached.is_some();
    let cfg = WorkerConfig {
        id: source,
        program,
        args: worker_args(id, args, cached.as_ref(), speed.as_deref()),
        timings: Timings::default(),
        ring_bytes: DEFAULT_RING_BYTES,
    };
    match WorkerPort::open(cfg, cached, speed).await {
        // A hello, or a device seen before that was not found or whose worker crashed
        // opening it (UHD still releasing it from a node that just stopped): the
        // supervisor has logged that it is waiting for the device, and the port is
        // faulted until a respawn says hello.
        Ok((port, _attach)) => Ok((port.clone() as Arc<dyn Port>, Some(port))),
        Err(e) if !seen && e.starts_with("device not found: ") => {
            Err(format!("{e} ({NEVER_SEEN})"))
        }
        Err(e) => Err(e),
    }
}

/// The program a worker is spawned from: this process's own image. On Linux that is
/// `/proc/self/exe`, which the kernel resolves to the running image at each exec, so a
/// respawn after the binary was replaced on disk (an upgrade under a running node)
/// still runs the build the node is, never a worker of another protocol. Elsewhere the
/// path the process was started from.
#[cfg(soapy)]
fn worker_program() -> Result<PathBuf, String> {
    if cfg!(target_os = "linux") {
        return Ok(PathBuf::from("/proc/self/exe"));
    }
    std::env::current_exe().map_err(|e| format!("locating zeta: {e}"))
}

/// A build without the driver refuses before spawning anything: the worker would only
/// exit 1 with the same text.
#[cfg(not(soapy))]
async fn open_soapy(
    _id: &str,
    _args: &str,
    _in_process: bool,
    _state_dir: &Path,
) -> Result<(Arc<dyn Port>, Option<Arc<WorkerPort>>), String> {
    Err(NO_SOAPY.into())
}

/// Probe each plugin and register it after the built-in stages. A kind that a built-in
/// stage already has, or a failed probe, is an error naming the flag.
async fn with_plugins(
    plugins: &[PluginSpec],
    speech: Option<Arc<dyn SpeechBackend>>,
    modes: &ModesHandle,
    trials: &TrialsHandle,
    run_dir: &Path,
) -> Result<StageRegistry, String> {
    let mut reg = registry_with(speech, modes, trials, Some(run_dir));
    for p in plugins {
        if reg.spec(&p.kind).is_some() {
            return Err(format!(
                "{p}: plugin kind {:?} collides with a built-in stage",
                p.kind
            ));
        }
        let cmd = PluginCommand {
            program: p.program.clone(),
            args: vec![],
        };
        let stage = zeta_plugin::host::probe(&p.kind, cmd)
            .await
            .map_err(|e| format!("{p}: {e}"))?;
        reg.register(Arc::new(stage));
    }
    Ok(reg)
}

/// The ports of an opened node that must be closed before the process exits: the
/// `--source-node` ports, whose remote jobs are stopped, and the soapy worker ports,
/// whose children are shut down.
#[derive(Default)]
pub struct RemotePorts {
    nodes: Vec<Arc<NodePort>>,
    workers: Vec<Arc<WorkerPort>>,
}

impl RemotePorts {
    /// Stop every remote `passthrough` job and wait for each node to confirm, then shut
    /// every worker down and wait for it to be reaped (each bounded by its shutdown
    /// grace plus a second). Call before the process exits: what a dropped port starts
    /// runs on a task the runtime aborts as it shuts down, so a remote job would be left
    /// running and a worker SIGKILLed with its device mid-stream.
    pub async fn close(&self) {
        for p in &self.nodes {
            p.close().await;
        }
        for w in &self.workers {
            w.close().await;
        }
    }
}

/// Default ring budget: a quarter of `MemTotal` capped at 4 GiB, 1 GiB when
/// `/proc/meminfo` cannot be read.
fn default_ring_budget() -> u64 {
    const GIB: u64 = 1 << 30;
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| parse_meminfo(&s))
        .unwrap_or(GIB)
}

/// A quarter of the `MemTotal` line (kB) of `/proc/meminfo`, capped at 4 GiB.
fn parse_meminfo(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some((kb.saturating_mul(1024) / 4).min(4 << 30))
}

/// Open the node on `state_dir` with the given sources and plugin stages. File sources
/// loop in real time and start after the node has subscribed to them (a source with no
/// subscriber stops at once); a KiwiSDR connects on its first tune; a remote node is asked
/// for its source list here (with the secret from `ZETA_NODE_SECRET_<ID>`) and runs a
/// `passthrough` job from each tune; a VRT source binds its UDP address here; a SoapySDR
/// device is opened here, in a `zeta soapy-worker` child unless `--soapy-in-process`.
/// `resume` relaunches persisted `Running` jobs (`serve`); without it they are listed as
/// persisted and left alone (one-shot). `owns_state_dir` is false for a one-shot beside a
/// running `serve`, whose packet and burst stores it then opens read-only
/// ([`NodeConfig::owns_state_dir`]). `speech` is the backend `transcribe`
/// jobs run on. `themes_dir` is the operator's themes (`--themes-dir`; `None` for
/// [`zeta_core::themes::default_operator_dir`]). `modes_dir` is the operator's mode rows (`--modes-dir`; `None` for
/// [`zeta_core::modes::default_operator_dir`]), `handlers_dir` the operator's handler files
/// (`--handlers-dir`; `None` for [`zeta_core::modes::default_handlers_dir`]) and `sets_dir`
/// the operator's named sets (`--sets-dir`; `None` for
/// [`zeta_core::sets::default_operator_dir`]); each broken row or handler file is reported
/// on stderr, one line each, then the handler report ([`probe_handlers`]); neither
/// fails the node. Errors name the flag, never a Kiwi password or a node secret. The node
/// comes with its [`RemotePorts`].
#[allow(clippy::too_many_arguments)]
pub async fn open(
    state_dir: PathBuf,
    sources: &[SourceSpec],
    source_positions: BTreeMap<SourceId, SourcePosition>,
    plugins: &[PluginSpec],
    resume: bool,
    owns_state_dir: bool,
    ring_budget_mb: Option<u64>,
    burst_policy: BurstPolicy,
    bursts_dir: Option<PathBuf>,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    themes_dir: Option<PathBuf>,
    sets_dir: Option<PathBuf>,
    run_dir: Option<PathBuf>,
    speech: Option<Arc<dyn SpeechBackend>>,
    av: AvPolicy,
) -> Result<(Node, RemotePorts), String> {
    let trials = TrialsHandle::default();
    let (registry, modes, modes_dir, handlers_dir) = load_modes_with(
        &state_dir,
        run_dir,
        plugins,
        speech,
        modes_dir,
        handlers_dir,
        &trials,
    )
    .await?;
    let av_trials = open_trials(&modes, av, &state_dir, resume);
    trials.set(av_trials.clone());
    let themes = load_themes(themes_dir);
    let (node, remotes) = open_with(
        state_dir,
        registry,
        modes,
        modes_dir,
        handlers_dir,
        sets_dir.or_else(zeta_core::sets::default_operator_dir),
        sources,
        source_positions,
        resume,
        owns_state_dir,
        ring_budget_mb,
        burst_policy,
        bursts_dir,
    )
    .await?;
    node.set_themes(themes);
    if let Some(probe) = host_probe(av_trials, resume) {
        node.set_host_probe(probe);
    }
    // Each broken set, one line each; none fails the node.
    for line in node.sets().startup_lines() {
        eprintln!("{line}");
    }
    Ok((node, remotes))
}

/// The trials of the rows `modes` holds under the operator's policy `av`, cached in
/// `state_dir`: run in the background now for `serve` (`resume`); a one-shot only reads
/// the cache (else its pictures run on `jpeg` unless they name a row). A row `--av-prefer`
/// names that the rows lack is reported on stderr.
fn open_trials(modes: &ModesHandle, av: AvPolicy, state_dir: &Path, resume: bool) -> Arc<AvTrials> {
    let rows = Arc::new(modes.get().map(|m| m.av().clone()).unwrap_or_default());
    for name in av.prefer.iter().filter(|n| rows.row(n).is_none()) {
        eprintln!(
            "zeta: --av-prefer: no picture pipeline {name}; known: {}",
            rows.row_names().join(", ")
        );
    }
    // The trials read the rows through the node's own handle: a reload's rows are judged at
    // once, and tried on request.
    let trials = AvTrials::following(
        modes.clone(),
        av,
        Some(state_dir.to_path_buf()),
        Arc::new(zeta_ext::av_trial::HostDevices),
    );
    if resume {
        trials.start();
    }
    trials
}

/// What the node's `host` asks for its video record: `serve`'s (`resume`) own trials, the
/// ones its services are placed by; a one-shot command's record read from the cache
/// ([`CachedRecord`]) when it holds there, else none (`av: null`). A one-shot never runs
/// trials: they would measure its own process, not the serving node's.
fn host_probe(trials: Arc<AvTrials>, resume: bool) -> Option<Arc<dyn HostProbe>> {
    if resume {
        return Some(trials);
    }
    let record = trials.record();
    record
        .probed
        .is_some()
        .then(|| Arc::new(CachedRecord(record)) as Arc<dyn HostProbe>)
}

/// A one-shot command's video record: the serving node's last trial, as cached in the
/// state directory, said to be so.
struct CachedRecord(AvRecord);

/// The note a [`CachedRecord`] carries.
pub const CACHED_NOTE: &str = "read from the state directory's av-trial.json by a one-shot \
     command: the services running and any device lost are the serving node's to say (use --node)";

#[async_trait::async_trait]
impl HostProbe for CachedRecord {
    async fn av(&self, _again: bool) -> AvRecord {
        let mut record = self.0.clone();
        record.notes.push(CACHED_NOTE.into());
        record
    }
}

/// The themes (`--themes-dir`, else [`zeta_core::themes::default_operator_dir`]) over the
/// built-in ones; each broken theme is reported on stderr, one line each, and none fails
/// the node.
fn load_themes(themes_dir: Option<PathBuf>) -> Arc<zeta_core::themes::ThemeRegistry> {
    let dir = themes_dir.or_else(zeta_core::themes::default_operator_dir);
    let themes = zeta_core::themes::ThemeRegistry::load(dir.as_deref());
    for line in themes.startup_lines() {
        eprintln!("{line}");
    }
    Arc::new(themes)
}

/// The stage registry (built-ins, `transcribe` on `speech`, each probed `--plugin`) and
/// the mode rows validated against it: `load`, the checked times of `state_dir`, one
/// stderr line per broken row, the handler report ([`probe_handlers`]), and the registry
/// handle `external_decode` reads the rows through filled: the one handle the node is
/// opened on, so its reloads reach the stages too. Also the operator directories used
/// (`modes_dir` and `handlers_dir`, else the defaults). Used by [`open`] and by `zeta
/// modes check`, which opens many nodes on one loading.
pub async fn load_modes(
    state_dir: &Path,
    run_dir: Option<PathBuf>,
    plugins: &[PluginSpec],
    speech: Option<Arc<dyn SpeechBackend>>,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
) -> Result<(StageRegistry, ModesHandle, Option<PathBuf>, Option<PathBuf>), String> {
    let trials = TrialsHandle::default();
    load_modes_with(
        state_dir,
        run_dir,
        plugins,
        speech,
        modes_dir,
        handlers_dir,
        &trials,
    )
    .await
}

/// [`load_modes`] with the registry's `av_decode` placing pictures by the trials `trials`
/// will hold.
async fn load_modes_with(
    state_dir: &Path,
    run_dir: Option<PathBuf>,
    plugins: &[PluginSpec],
    speech: Option<Arc<dyn SpeechBackend>>,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    trials: &TrialsHandle,
) -> Result<(StageRegistry, ModesHandle, Option<PathBuf>, Option<PathBuf>), String> {
    let handle = ModesHandle::default();
    let run_dir = run_dir.unwrap_or_else(|| state_dir.join("run"));
    let registry = with_plugins(plugins, speech, &handle, trials, &run_dir).await?;
    // The rows validate against every stage (`external_decode` and the plugins
    // included); program rows are probed after the plugins, and the registry is finished
    // before the stages and the node share it.
    let modes_dir = modes_dir.or_else(zeta_core::modes::default_operator_dir);
    let handlers_dir = handlers_dir.or_else(zeta_core::modes::default_handlers_dir);
    let mut modes =
        ModeRegistry::load_with(&registry, modes_dir.as_deref(), handlers_dir.as_deref());
    modes.load_checked(&checked_path(state_dir));
    for line in modes.startup_lines() {
        eprintln!("{line}");
    }
    for line in probe_handlers(&mut modes).await {
        eprintln!("{line}");
    }
    handle.set(Arc::new(modes));
    Ok((registry, handle, modes_dir, handlers_dir))
}

/// [`open`] on rows already loaded by [`load_modes`] (their registry, the handle holding
/// them and the operator directories it used), with the operator's sets in `sets_dir`
/// (`None`: the embedded sets only). A node that fails to open closes the ports
/// it had opened (see [`RemotePorts::close`]) before the error is returned.
#[allow(clippy::too_many_arguments)]
pub async fn open_with(
    state_dir: PathBuf,
    registry: StageRegistry,
    modes: ModesHandle,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    sets_dir: Option<PathBuf>,
    sources: &[SourceSpec],
    source_positions: BTreeMap<SourceId, SourcePosition>,
    resume: bool,
    owns_state_dir: bool,
    ring_budget_mb: Option<u64>,
    burst_policy: BurstPolicy,
    bursts_dir: Option<PathBuf>,
) -> Result<(Node, RemotePorts), String> {
    let mut remotes = RemotePorts::default();
    let opened = open_into(
        state_dir,
        registry,
        modes,
        modes_dir,
        handlers_dir,
        sets_dir,
        sources,
        source_positions,
        resume,
        owns_state_dir,
        ring_budget_mb,
        burst_policy,
        bursts_dir,
        &mut remotes,
    )
    .await;
    match opened {
        Ok(node) => Ok((node, remotes)),
        Err(e) => {
            remotes.close().await;
            Err(e)
        }
    }
}

/// The body of [`open_with`]: each port that must be closed is added to `remotes` as
/// it opens, so a failure later on still closes it.
#[allow(clippy::too_many_arguments)]
async fn open_into(
    state_dir: PathBuf,
    registry: StageRegistry,
    modes: ModesHandle,
    modes_dir: Option<PathBuf>,
    handlers_dir: Option<PathBuf>,
    sets_dir: Option<PathBuf>,
    sources: &[SourceSpec],
    source_positions: BTreeMap<SourceId, SourcePosition>,
    resume: bool,
    owns_state_dir: bool,
    ring_budget_mb: Option<u64>,
    burst_policy: BurstPolicy,
    bursts_dir: Option<PathBuf>,
    remotes: &mut RemotePorts,
) -> Result<Node, String> {
    let opts = FileOpts {
        realtime: true,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let mut files = Vec::new();
    let mut ports: Vec<Arc<dyn Port>> = Vec::new();
    for spec in sources {
        let flag = |e: &dyn std::fmt::Display| format!("{spec}: {e}");
        let id = SourceId(spec.id().to_owned());
        match spec {
            SourceSpec::File {
                path, tune_range, ..
            } => {
                let opts = FileOpts {
                    tune_range: tune_range.map(|(min, max)| (Hz(min), Hz(max))),
                    ..opts
                };
                let f = FileSource::open(id, Path::new(path), opts)
                    .map(Arc::new)
                    .map_err(|e| flag(&e))?;
                ports.push(f.clone());
                files.push(f);
            }
            SourceSpec::Kiwi {
                host,
                port,
                password,
                ..
            } => {
                let cfg =
                    KiwiConfig::new(host.clone(), *port, password.clone()).map_err(|e| flag(&e))?;
                ports.push(Arc::new(KiwiSource::new(id, cfg)));
            }
            SourceSpec::Node {
                url,
                remote_source,
                max_bandwidth_hz,
                ..
            } => {
                let cfg = NodeSourceConfig {
                    id,
                    url: url.clone(),
                    secret: crate::sources::node_secret(spec.id())?,
                    remote_source: SourceId(remote_source.clone()),
                    max_bandwidth_hz: *max_bandwidth_hz,
                };
                let p = Arc::new(NodePort::open(cfg).await.map_err(|e| flag(&e))?);
                remotes.nodes.push(p.clone());
                ports.push(p);
            }
            SourceSpec::Vrt { bind, .. } => {
                let cfg = VrtSourceConfig { id, bind: *bind };
                let p = zeta_source_vrt::open(cfg).await.map_err(|e| flag(&e))?;
                ports.push(Arc::new(p));
            }
            SourceSpec::Soapy { args, .. } => {
                let in_process = SOAPY_IN_PROCESS.load(std::sync::atomic::Ordering::Relaxed);
                let (p, worker) = open_soapy(spec.id(), args, in_process, &state_dir)
                    .await
                    .map_err(|e| flag(&e))?;
                remotes.workers.extend(worker);
                ports.push(p);
            }
        }
    }
    #[allow(unused_mut)]
    let mut backends = vec![Backend::Cpu];
    #[cfg(feature = "gpu")]
    if zeta_dsp::gpu_available() {
        backends.push(Backend::Gpu);
    }
    let cfg = NodeConfig {
        source_positions,
        burst_policy,
        bursts_dir,
        state_dir,
        ring_seconds: 10.0,
        ring_budget_bytes: ring_budget_mb
            .map_or_else(default_ring_budget, |mb| mb.saturating_mul(1 << 20)),
        backends,
        resume,
        owns_state_dir,
        scan_dwell_ms: zeta_core::ops::SCAN_DWELL_MS,
        bank_factory: Some(Arc::new(zeta_dsp::bank::PfbBankFactory)),
        modes_dir,
        handlers_dir,
        sets_dir,
    };
    let node = Node::open_with_handle(cfg, registry, ports, modes)
        .await
        .map_err(|e| e.to_string())?;
    for s in &files {
        s.start();
    }
    node.add_knowledge(Arc::new(StaticKnowledge::builtin()));
    node.add_knowledge(Arc::new(zeta_dsp::catalogue::CatalogueKnowledge::new(
        node.modes_handle(),
    )));
    node.add_classifier(Arc::new(StubClassifier));
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        node.add_classifier(c);
    }
    node.set_cutter(Arc::new(zeta_dsp::channel::Cutter));
    Ok(node)
}

/// The register queries: the built-in ones, then the operator's from `registers_dir`
/// (`--registers-dir`) when given. `Err` names the file that does not load.
pub fn register_queries(
    registers_dir: Option<&Path>,
) -> Result<zeta_core::register::RegisterQueries, String> {
    let builtin = zeta_core::register::RegisterQueries::builtin();
    match registers_dir {
        Some(dir) => builtin.with_dir(dir),
        None => Ok(builtin),
    }
}

/// How long the register service is given to answer one request, the startup probe
/// included.
pub const ACMA_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// Attach the ACMA register service (`--knowledge-acma`) as a knowledge provider. The
/// service is probed once (the client's 5 s timeout); an unreachable one is logged and
/// the provider is attached anyway, as it logs its own failures. The provider reads the
/// station from `state_dir` on every lookup, so a `station set` takes effect at once. Its
/// queries are [`register_queries`] of `registers_dir`; a directory that does not load is
/// logged and the built-in queries are used.
pub async fn attach_acma(
    node: &Node,
    state_dir: &Path,
    flag: Option<&crate::sources::AcmaFlag>,
    registers_dir: Option<&Path>,
) {
    let Some(flag) = flag else {
        return;
    };
    let url = &flag.url;
    let queries = register_queries(registers_dir).unwrap_or_else(|e| {
        eprintln!("zeta: registers: {e}; using the built-in register queries");
        zeta_core::register::RegisterQueries::builtin()
    });
    let client = match zeta_ext::mcp_client::McpClient::new(url, ACMA_CLIENT_TIMEOUT) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("zeta: knowledge acma: {url} unreachable: {e}");
            return;
        }
    };
    if let Err(e) = client.health().await {
        eprintln!("zeta: knowledge acma: {url} unreachable: {e}");
    }
    let dir = state_dir.to_path_buf();
    let station: zeta_ext::acma::StationFn = Arc::new(move || zeta_core::station::load(&dir).0);
    node.add_knowledge(Arc::new(acma_provider(
        client,
        flag,
        station,
        Arc::new(queries),
    )));
}

/// The `acma` provider `flag` configures over `client`: its reach override and its
/// propagation assumptions (the defaults, or the `propagation=PATH` file's).
pub fn acma_provider(
    client: zeta_ext::mcp_client::McpClient,
    flag: &crate::sources::AcmaFlag,
    station: zeta_ext::acma::StationFn,
    queries: Arc<zeta_core::register::RegisterQueries>,
) -> zeta_ext::acma::AcmaKnowledge {
    zeta_ext::acma::AcmaKnowledge::new(client, flag.reach_km, station, queries)
        .with_propagation(flag.propagation.clone())
}

#[cfg(test)]
mod meminfo_tests {
    use super::parse_meminfo;

    #[test]
    fn quarter_of_memtotal_capped_at_4_gib() {
        assert_eq!(
            parse_meminfo("MemTotal:  4194304 kB\nMemFree: 1 kB\n"),
            Some(1 << 30)
        );
        assert_eq!(parse_meminfo("MemTotal: 67108864 kB\n"), Some(4 << 30));
        assert_eq!(parse_meminfo("MemFree: 1 kB\n"), None);
        assert_eq!(parse_meminfo("MemTotal: lots kB\n"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::graph::validate;
    use zeta_core::ops::{AUDIO_RATE_HZ, AttachTo, JobKind, OpError, schema};
    use zeta_core::port::Tuning;
    use zeta_core::types::Hz;

    fn param(n: &zeta_core::graph::Node, key: &str) -> u64 {
        n.params[key].as_u64().unwrap()
    }

    /// A row with no decoder of its own (`kind`'s row in `modes`) expands only through a
    /// handler file's entry: by its own (no handler named) it is refused naming the row,
    /// never a panic; by each of its ready handlers, at its own band on a source as wide,
    /// it is a valid graph ending in `external_decode`.
    fn expands_only_through_a_handler(
        kind: &JobKind,
        modes: &zeta_core::modes::ModeRegistry,
        registry: &zeta_core::stage::StageRegistry,
    ) {
        let src = SourceId("src".into());
        let m = modes.get(kind.name()).unwrap();
        assert!(!m.has_decoder(), "{kind:?}");
        let band = &m.row.band;
        let center = band
            .centers_hz
            .first()
            .copied()
            .or_else(|| {
                band.range_hz
                    .as_ref()
                    .map(|r| r.0[0][0] + band.bandwidth_hz)
            })
            .unwrap_or(100_000_000);
        let tuning = Tuning {
            center_hz: Hz(center),
            bandwidth_hz: Hz(band.bandwidth_hz),
        };
        let rate = Hz(band.bandwidth_hz);
        let e = kind
            .expand(&src, tuning, rate, None, None, None, modes)
            .unwrap_err();
        assert!(e.to_string().contains(&m.row.id.0), "{kind:?}: {e}");
        for h in m.listed_handlers().filter(|h| h.state == ModeState::Ready) {
            let g = kind
                .expand_voiced(
                    &src,
                    tuning,
                    rate,
                    None,
                    (None, None),
                    zeta_core::ops::StartOpts {
                        handler: Some(&h.id),
                        ..Default::default()
                    },
                    modes,
                )
                .unwrap_or_else(|e| panic!("{kind:?} by {}: {e}", h.id));
            validate(&g, registry).unwrap_or_else(|e| panic!("{kind:?} by {}: {e}", h.id));
            assert!(
                g.nodes.iter().any(|n| n.kind == "external_decode"),
                "{kind:?} by {}: {g:?}",
                h.id
            );
        }
    }

    /// Plan 47: an operator row with no decoder of its own and a handler file serving it.
    #[test]
    fn a_row_with_no_decoder_expands_only_through_a_handler() {
        let dir = tempfile::tempdir().unwrap();
        let (modes_dir, handlers_dir) = (dir.path().join("modes"), dir.path().join("handlers"));
        std::fs::create_dir_all(&modes_dir).unwrap();
        std::fs::create_dir_all(&handlers_dir).unwrap();
        let mut row: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
        row["id"] = "nodec_decode".into();
        row["decoder"] = serde_json::Value::Null;
        row["test"] = serde_json::Value::Null;
        std::fs::write(modes_dir.join("nodec_decode.json"), row.to_string()).unwrap();
        let alt = serde_json::json!({
            "id": "alt", "name": "Alt", "programs": ["zeta-alt-decoder"],
            "install": {"url": "https://example.invalid/alt"},
            "modes": {"nodec_decode": {
                "args": ["--port", "$port"],
                "input": {"stream": "iq", "format": "cs16", "rate_hz": 2400000, "via": "stdin"},
                "output": {"via": "tcp", "port": "$port", "parser": "sbs"}
            }}
        });
        std::fs::write(handlers_dir.join("alt.json"), alt.to_string()).unwrap();
        let registry = registry(None, &ModesHandle::default(), None);
        let modes = zeta_core::modes::ModeRegistry::load_with(
            &registry,
            Some(&modes_dir),
            Some(&handlers_dir),
        );
        let kind = JobKind::from_name("nodec_decode").unwrap();
        assert!(modes.get("nodec_decode").unwrap().startable());
        expands_only_through_a_handler(&kind, &modes, &registry);
    }

    #[test]
    fn every_job_kind_expands_to_a_valid_graph() {
        let schema = schema();
        // The patched enum: the built-in kinds and the embedded mode rows' ids.
        let kinds: Vec<JobKind> = schema["op"]["$defs"]["JobKind"]["enum"]
            .as_array()
            .expect("JobKind enum in the schema")
            .iter()
            .map(|v| serde_json::from_value(v.clone()).unwrap())
            .collect();
        assert!(kinds.len() >= 5, "kinds read from schema: {kinds:?}");
        for id in [
            "aprs_decode",
            "pocsag_decode",
            "rds_decode",
            "acars_decode",
            "adsb_decode",
        ] {
            assert!(
                kinds.iter().any(|k| k.name() == id),
                "{id} in the schema's kinds: {kinds:?}"
            );
        }
        let src = SourceId("src".into());
        let registry = registry(None, &ModesHandle::default(), None);
        let modes = zeta_core::modes::ModeRegistry::load(&registry, None);
        for kind in kinds {
            let t = Tuning {
                center_hz: Hz(7_100_000),
                bandwidth_hz: Hz(10_000),
            };
            // A mix has no band: its graph comes from `mix_graph`.
            if kind == JobKind::Mix {
                assert!(
                    matches!(kind.expand(&src, t, Hz(48_000), None, None, None, &modes),
                        Err(OpError::Other { message }) if message.ends_with("use mix_start")),
                    "{kind:?}"
                );
                validate(&zeta_core::ops::mix_graph(None), &registry)
                    .unwrap_or_else(|e| panic!("{kind:?}: {e}"));
                continue;
            }
            // An attachable kind is never started on the radio: its graph reads a job.
            if kind.attachable() {
                assert!(
                    matches!(kind.expand(&src, t, Hz(48_000), None, None, None, &modes),
                        Err(OpError::Other { message }) if message.ends_with("use job_attach")),
                    "{kind:?}"
                );
                let (job, stream) = (
                    zeta_core::types::JobId::new(),
                    zeta_core::types::StreamId::new(),
                );
                // A service's chain needs the service chosen from the multiplex's list.
                if kind == JobKind::Service {
                    assert!(
                        matches!(kind.expand_attached(&AttachTo::new(&job, &stream), "en"),
                            Err(OpError::Other { message }) if message.ends_with("use job_attach")),
                        "{kind:?}"
                    );
                    let service = serde_json::json!({"id": 1, "name": "Test service"});
                    let picture = zeta_core::ops::ServicePicture {
                        width: 320,
                        rate: Some(zeta_core::ops::PictureRate::Half),
                        pipeline: None,
                    };
                    for (video, audio) in [(true, Some(101)), (true, None), (false, Some(101))] {
                        let g = zeta_core::ops::service_graph(
                            &job,
                            &stream,
                            &service,
                            video,
                            audio.map(serde_json::Value::from),
                            Some(&picture),
                        );
                        validate(&g, &registry)
                            .unwrap_or_else(|e| panic!("{kind:?} {video} {audio:?}: {e}"));
                    }
                    continue;
                }
                let g = kind
                    .expand_attached(&AttachTo::new(&job, &stream), "en")
                    .unwrap();
                validate(&g, &registry).unwrap_or_else(|e| panic!("{kind:?} attached: {e}"));
                continue;
            }
            // A row with no decoder of its own runs only by a handler file's entry.
            if modes.get(kind.name()).is_some_and(|m| !m.has_decoder()) {
                expands_only_through_a_handler(&kind, &modes, &registry);
                continue;
            }
            for rate in [
                12_000u64, 48_000, 1_000_000, 2_048_000, 2_400_000, 8_000_000, 10_000_000,
                20_000_000,
            ] {
                for bw in [10_000u64, 12_500] {
                    let tuning = Tuning {
                        center_hz: Hz(7_100_000),
                        bandwidth_hz: Hz(bw),
                    };
                    match kind.expand(&src, tuning, Hz(rate), None, None, None, &modes) {
                        // dump1090 needs a band of 2 MHz or more (unless the band is
                        // already wider than the source, refused as for every kind).
                        Err(OpError::OutOfRange { field, min, .. })
                            if kind == JobKind::AdsbDecode && field == "bandwidth_hz" =>
                        {
                            assert!(
                                min == 2_000_000 || (rate == 12_000 && bw == 12_500),
                                "{rate} {bw} {min}"
                            );
                        }
                        // A band wider than the source is refused, for every kind (the
                        // 12.5 kHz band at a 12 kHz source); and an IQ program row refuses a
                        // band narrower than its own least (`band.min_hz`, else
                        // `band.bandwidth_hz`: VDL2's 25 kHz), at any rate.
                        Err(OpError::OutOfRange { field, min, .. }) if field == "bandwidth_hz" => {
                            let row_least = match &kind {
                                JobKind::Mode(id) => modes
                                    .get(&id.0)
                                    .map(|m| m.row.band.min_hz.unwrap_or(m.row.band.bandwidth_hz)),
                                _ => None,
                            };
                            assert!(
                                (rate == 12_000 && bw == 12_500)
                                    || row_least.is_some_and(|least| bw < least && min == least),
                                "{kind:?} {rate} {bw} {min}"
                            );
                        }
                        // An identify and a choose run no graph: the node drives the
                        // source and their child jobs itself.
                        Ok(g) if matches!(kind, JobKind::Identify | JobKind::Choose) => {
                            assert!(g.nodes.is_empty() && g.edges.is_empty(), "{g:?}");
                        }
                        // A scan expands to one bare `fft` node; the node writes the mask
                        // (`notch_hz`, `edge_mask`) into it at launch.
                        Ok(g) if kind == JobKind::Scan => {
                            validate(&g, &registry)
                                .unwrap_or_else(|e| panic!("{kind:?} {rate} {bw}: {e}"));
                            assert!(g.edges.is_empty(), "{g:?}");
                            assert_eq!(g.nodes.len(), 1, "{g:?}");
                            let n = &g.nodes[0];
                            assert_eq!(n.kind, "fft", "{g:?}");
                            for k in ["size", "window", "rows_per_s"] {
                                assert!(n.params.get(k).is_some(), "{k} in {g:?}");
                            }
                            for k in ["notch_hz", "edge_mask"] {
                                assert!(n.params.get(k).is_none(), "{k} in {g:?}");
                            }
                        }
                        // A watch: `fft → detect` over the capture, the fft at about one
                        // bin per WATCH_BIN_TARGET_HZ (1500 Hz) of it.
                        Ok(g) if kind == JobKind::Watch => {
                            validate(&g, &registry)
                                .unwrap_or_else(|e| panic!("{kind:?} {rate} {bw}: {e}"));
                            let kinds: Vec<&str> =
                                g.nodes.iter().map(|n| n.kind.as_str()).collect();
                            assert_eq!(kinds, ["fft", "detect"], "{g:?}");
                            let size = param(&g.nodes[0], "size");
                            let want = rate
                                .max(bw)
                                .div_ceil(1_500)
                                .next_power_of_two()
                                .clamp(1024, 8192);
                            assert_eq!(size, want, "{rate} {bw}");
                            assert_eq!(
                                size,
                                u64::from(zeta_core::ops::watch_fft_size(rate.max(bw)))
                            );
                        }
                        Ok(g) => {
                            validate(&g, &registry)
                                .unwrap_or_else(|e| panic!("{kind:?} {rate} {bw}: {e}"));
                            for n in g.nodes.iter().filter(|n| n.kind == "channel") {
                                let out = param(n, "out_rate_hz");
                                assert_eq!(rate % out, 0, "{kind:?} {rate} {bw}");
                                assert!(param(n, "bandwidth_hz") <= out);
                                for e in g.edges.iter().filter(|e| e.from == n.id) {
                                    let to = g.nodes.iter().find(|m| m.id == e.to).unwrap();
                                    if to.kind == "nbfm_demod" {
                                        // The node's audio rate, except where a program row
                                        // names the rate its program reads (multimon-ng's
                                        // 22 050 Hz for FLEX; the sonde rows' 48 000 Hz
                                        // happens to equal the node's).
                                        let want = match &kind {
                                            JobKind::Mode(id) => modes
                                                .get(&id.0)
                                                .and_then(|m| match &m.row.decoder {
                                                    Some(zeta_core::modes::Decoder::Program(p)) => {
                                                        p.demod.as_ref().map(|d| match d {
                                                            zeta_core::modes::Demod::Nbfm {
                                                                audio_rate_hz,
                                                                ..
                                                            } => *audio_rate_hz,
                                                        })
                                                    }
                                                    _ => None,
                                                })
                                                .unwrap_or(AUDIO_RATE_HZ),
                                            _ => AUDIO_RATE_HZ,
                                        };
                                        assert_eq!(
                                            param(to, "audio_rate_hz"),
                                            want,
                                            "{kind:?} {rate} {bw}"
                                        );
                                    }
                                }
                            }
                        }
                        Err(e) => panic!("{kind:?} {rate} {bw}: {e}"),
                    }
                }
            }
        }
        // adsb_decode at its own band on the radios' rates: a channel at an exact divisor
        // of the source rate (the adaptor resamples to 2.4 MHz) into the decoder.
        for (rate, bw) in [
            (2_048_000u64, 2_000_000u64),
            (2_400_000, 2_400_000),
            (4_800_000, 2_400_000),
            (8_000_000, 2_400_000),
            (9_600_000, 2_400_000),
            (10_000_000, 2_400_000),
            (20_000_000, 2_400_000),
        ] {
            let tuning = Tuning {
                center_hz: Hz(1_090_000_000),
                bandwidth_hz: Hz(bw),
            };
            let g = JobKind::AdsbDecode
                .expand(&src, tuning, Hz(rate), None, None, None, &modes)
                .unwrap();
            let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
            assert_eq!(kinds, ["channel", "external_decode"], "adsb_decode {rate}");
            let out = param(&g.nodes[0], "out_rate_hz");
            assert_eq!(rate % out, 0, "adsb_decode {rate} {bw}: {out}");
            assert!(out >= bw, "adsb_decode {rate} {bw}: {out}");
            validate(&g, &registry).unwrap_or_else(|e| panic!("adsb_decode {rate}: {e}"));
        }
    }

    /// A graph row naming a handler no host has is probed like a program row: it is
    /// unavailable with the report line as its reason, and the rows without handlers
    /// stay ready.
    #[tokio::test]
    async fn probe_marks_a_graph_row_with_a_missing_handler_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let mut row: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/pocsag_decode.json")).unwrap();
        row["id"] = "pocsag_voc".into();
        row["decoder"]["handlers"] = serde_json::json!([{
            "programs": ["zeta-no-such-handler"],
            "install": {"debian": "nothing", "url": "https://example.invalid"}
        }]);
        std::fs::write(dir.path().join("pocsag_voc.json"), row.to_string()).unwrap();
        let registry = registry(None, &ModesHandle::default(), None);
        let mut modes = ModeRegistry::load(&registry, Some(dir.path()));
        assert_eq!(modes.get("pocsag_voc").unwrap().state, ModeState::Ready);
        let report = probe_handlers(&mut modes).await;
        let reason = "zeta-no-such-handler: missing (apt install nothing; \
                      https://example.invalid) — modes: pocsag_voc";
        let m = modes.get("pocsag_voc").unwrap();
        assert_eq!(m.state, ModeState::Unavailable);
        assert_eq!(m.reason.as_deref(), Some(reason));
        assert_eq!(m.program, None);
        let ours: Vec<&String> = report
            .iter()
            .filter(|l| l.contains("zeta-no-such-handler"))
            .collect();
        assert_eq!(ours, [&format!("zeta: handlers: {reason}")], "{report:?}");
        assert_eq!(modes.get("pocsag_decode").unwrap().state, ModeState::Ready);
    }

    /// An optional handler no host has is reported as costing the voice, not the row:
    /// the row stays ready and lists it in `missing`, the hint leading with its script.
    #[tokio::test]
    async fn the_probe_reports_an_optional_handler_as_voice_silent() {
        let dir = tempfile::tempdir().unwrap();
        let mut row: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/pocsag_decode.json")).unwrap();
        row["id"] = "pocsag_voc".into();
        row["decoder"]["handlers"] = serde_json::json!([{
            "programs": ["zeta-no-such-handler"],
            "optional": true,
            "install": {"debian": "nothing", "script": "tools/x.sh", "url": "https://example.invalid"}
        }]);
        std::fs::write(dir.path().join("pocsag_voc.json"), row.to_string()).unwrap();
        let registry = registry(None, &ModesHandle::default(), None);
        let mut modes = ModeRegistry::load(&registry, Some(dir.path()));
        let report = probe_handlers(&mut modes).await;
        let line = "zeta-no-such-handler: missing (bash tools/x.sh; https://example.invalid) \
                    — voice silent";
        let ours: Vec<&String> = report
            .iter()
            .filter(|l| l.contains("zeta-no-such-handler"))
            .collect();
        assert_eq!(
            ours,
            [&format!("zeta: handlers: {line}: pocsag_voc")],
            "{report:?}"
        );
        let m = modes.get("pocsag_voc").unwrap();
        assert_eq!(m.state, ModeState::Ready);
        assert_eq!(m.reason, None);
        assert_eq!(m.program, None);
        assert_eq!(m.missing, [line]);
        // Probed again, the list is not doubled.
        probe_handlers(&mut modes).await;
        assert_eq!(modes.get("pocsag_voc").unwrap().missing, [line]);
    }

    /// The provider `--knowledge-acma URL,propagation=PATH` configures answers under the
    /// file's assumptions, echoed in its answer.
    #[tokio::test]
    async fn the_acma_provider_takes_the_flags_propagation() {
        use zeta_core::knowledge::KnowledgeProvider;
        use zeta_ext::testing::acma_stub::{self, Mode};
        let (url, _stub) = acma_stub::serve(vec![], Mode::Normal).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("propagation.json");
        std::fs::write(&file, r#"{"search_margin": 3, "in_range_floor_dbm": -110}"#).unwrap();
        let flag =
            crate::sources::parse_knowledge_acma(&format!("{url},propagation={}", file.display()))
                .unwrap();
        let client = zeta_ext::mcp_client::McpClient::new(&flag.url, ACMA_CLIENT_TIMEOUT).unwrap();
        let p = acma_provider(
            client,
            &flag,
            Arc::new(|| None),
            Arc::new(zeta_core::register::RegisterQueries::builtin()),
        );
        let signal = zeta_core::register::Signal {
            center_hz: Hz(404_025_000),
            bandwidth_hz: Hz(12_500),
        };
        let a = p.describe("AU", &signal, None).await.unwrap();
        assert_eq!(a.assumptions.search_margin, 3.0);
        assert_eq!(a.assumptions.in_range_floor_dbm, -110.0);
        assert_eq!(
            a.assumptions.k_factor,
            zeta_core::propagation::Propagation::default().k_factor
        );
    }

    /// `serve`'s `host` asks its own trials; a one-shot's gives a measured record (the
    /// cache's) with a note saying so, and none while nothing is measured.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_shot_answers_host_from_a_measured_record_or_not_at_all() {
        use zeta_ext::av_trial::{Device, DeviceSource};
        struct NoDevices;
        impl DeviceSource for NoDevices {
            fn devices(&self) -> Vec<Device> {
                Vec::new()
            }
            fn memory(&self, _: &Device) -> Option<(u64, u64)> {
                None
            }
            fn open(&self, _: &Device) -> std::io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut av = zeta_core::modes::av_file::builtin().clone();
        av.programs = vec!["/nonexistent/zeta-test/ffmpeg".into()];
        let trials = AvTrials::with_devices(
            Arc::new(av),
            AvPolicy::default(),
            Some(dir.path().to_path_buf()),
            Arc::new(NoDevices),
        );
        assert!(host_probe(trials.clone(), false).is_none());
        let serve = host_probe(trials.clone(), true).expect("serve's own trials");
        assert_eq!(serve.av(false).await, trials.record());
        // Measured (here: found no program, at once), a one-shot gives the record.
        trials.start();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while trials.record().probed.is_none() {
            assert!(std::time::Instant::now() < until, "{:?}", trials.record());
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let one_shot = host_probe(trials.clone(), false).expect("a measured record");
        let r = one_shot.av(true).await;
        assert_eq!(r.notes.last().map(String::as_str), Some(CACHED_NOTE));
        assert_eq!(r.probed, trials.record().probed);
        assert_eq!(r.pipelines, trials.record().pipelines);
    }
}
