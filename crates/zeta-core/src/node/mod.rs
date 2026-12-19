//! The node: owns ports, leases, rings and the stream bus, and runs graphs as
//! persistent jobs that resume after restart.

mod capture;
mod choose;
pub(crate) use choose::ChooseAsk;
mod identify;
mod jsonlog;
mod launch;
pub use choose::OVER_BUDGET;
pub use launch::{DRAIN_TIMEOUT_MS, REPLAY_DRAIN_TIMEOUT_MS};
mod origin;
pub use origin::{
    Agree, Confirmed, Described, From as OriginFrom, FromKind, Grade, Heard, ORIGIN_LEVEL_SPAN_DB,
    ORIGIN_MODULATION_FITS, ORIGIN_MODULATION_UNKNOWN, ORIGIN_NO_BAND_KINDS, ORIGIN_REACH_FLOOR,
    ORIGIN_REACH_IN, ORIGIN_REACH_UNKNOWN, ORIGIN_SITES, ORIGIN_SUMMARY_SITES, ORIGIN_WIDTH_FULL,
    ORIGIN_WIDTH_HALF, ORIGIN_WIDTH_LOOSE, ORIGIN_WIDTH_NONE, ORIGIN_WIDTH_RANGE, Origin,
    OriginAnswer, OriginQuery, STATION_ANONYMOUS, STATION_REPUBLISH_MS, StationSeen, Terms,
    VERDICT_LEVEL_TOLERANCE_DB, Vantage, answer as origin_answer, apply_stations, confirm,
    confirm_identity, heard_of, identity_value, job_modulation, judged, origins_of, score_row,
    station_frame, station_summary, summary, verdict,
};
mod persist;
mod propose;
mod recover;
mod restart;
mod retune;
mod scan;
mod self_sweep;
mod sources;
pub mod watch;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};

use tokio::sync::OwnedMutexGuard;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::bank::{BANK_MIN_CHANNELS, BankFactory, ChannelBank, PFB_MIN_RATE_HZ};
use crate::classify::{Classifier, ClassifierSet};
use crate::cut::BandCutter;
use crate::graph::{self, Graph, GraphError};
use crate::job::{Hold, JOB_RECORD_FORMAT, JobRecord, JobState};
use crate::knowledge::KnowledgeProvider;
use crate::lease::{Decision, LeaseError, LeaseManager};
use crate::modes::{MODES_CHECKED_FILE, ModeRegistry, ModeState, ModesHandle};
use crate::ops::{JobKind, Op, OpError, OpResult, Sideband, StartOpts};
use crate::port::{GainInfo, Input, InputInfo, Port, PortError, Tuning};
use crate::ring::IqRing;
use crate::stage::{Backend, MixInput, StageRegistry};
use crate::stream::{Frame, Payload, StreamBus};
use crate::types::{
    Capabilities, CapturePolicy, Hz, JobId, PositionFrom, Provenance, SourceId, SourcePosition,
    Span, StreamId, StreamKind, Timestamp,
};

pub use crate::ops::OPS_RESULT_LIMIT_BYTES;

pub(crate) use launch::AfterGate;
use launch::{feed_bank, feed_ring};
pub(crate) use persist::now;
use persist::{
    SET_INSTANCES_DIR, io, load, load_choice_policy, load_handler_policy, load_instances, persist,
    persist_choice_policy, persist_handler_policy, persist_instance, remove_instance,
};
pub use sources::{GainSetting, SOURCE_RECORD_FORMAT, SourceRecord, load_source};
use sources::{load_sources, persist_source};

const BUS_CAPACITY: usize = 256;

/// Provenance source of the node's own streams (the `ops` stream).
pub const NODE_SOURCE: &str = "node";

/// Provenance source of a replay's streams (`capture_decode`): its events reach the one
/// feed of this name the node registers when it opens, never a radio's.
pub const REPLAY_SOURCE: &str = "replay";

/// How long a replay with `packets` waits before its first sample: the packet capture
/// attaches to the running job within it.
const PACKET_LEAD_MS: u64 = 300;

/// Why a source may not be named `id`: [`NODE_SOURCE`] and [`REPLAY_SOURCE`] name the
/// node's own streams. `None` for any other id.
pub fn reserved_source(id: &str) -> Option<String> {
    [NODE_SOURCE, REPLAY_SOURCE]
        .contains(&id)
        .then(|| format!("source id {id:?} is reserved for the node's own streams"))
}

fn node_provenance(span: Span) -> Provenance {
    Provenance {
        source: SourceId(NODE_SOURCE.into()),
        job: None,
        channel: None,
        span,
    }
}

/// Ring history in seconds for a source at `rate_hz` within `budget_bytes`
/// (`Complex<f32>`, 8 bytes per sample): `budget / (rate * 8)` clamped to
/// `1..=max_seconds`.
///
/// A node whose `ring_seconds` is 0 retains no IQ at all and the answer is 0: a node
/// whose jobs never read a capture back (a `modes check` pcap case's scratch node,
/// whose replayer consumes no samples) keeps no ring, rather than the clamped minimum.
/// Every other node's minimum stays one second.
pub fn ring_seconds_for(budget_bytes: u64, rate_hz: u64, max_seconds: f64) -> f64 {
    if max_seconds <= 0.0 {
        return 0.0;
    }
    let s = budget_bytes as f64 / (rate_hz.max(1) as f64 * 8.0);
    s.max(1.0).min(max_seconds)
}

/// The handler policy a node on `state_dir` reads at open (`handler-policy.json`; the
/// empty policy when there is none or it cannot be read), for a caller with no node open:
/// `zeta modes check` checks the handler it picks.
pub fn read_handler_policy(state_dir: &Path) -> crate::modes::policy::HandlerPolicy {
    persist::load_handler_policy(state_dir).0
}

/// The note an accept leaves when a `learned_<id>` row file (`mode`) was already there: the
/// operator's, kept as is. A retract or delete never removes a file whose record says so.
fn kept_note(mode: &str) -> String {
    format!("row {mode} already present: kept as is")
}

pub struct NodeConfig {
    pub state_dir: PathBuf,
    /// Longest ring history in seconds; a fast source gets less, see [`ring_seconds_for`].
    /// 0 keeps no IQ history: no ring is made (see [`Node::ring`]).
    pub ring_seconds: f64,
    /// Memory budget for one source's IQ ring (8 bytes per sample).
    pub ring_budget_bytes: u64,
    pub backends: Vec<Backend>,
    /// Relaunch `Running` jobs on `open` (a long-lived node). When false, records
    /// are loaded as persisted and nothing is launched, leased or rewritten.
    pub resume: bool,
    /// This process owns the state directory: `zeta serve`, or a one-shot while no
    /// serve holds it. When false (a read-only one-shot beside a running serve) the
    /// packet and burst stores are opened read-only: their indexes are read as they are
    /// (a capture serve writes stays `writing`), and nothing in `state_dir/packets` or
    /// `state_dir/bursts` is recovered, trimmed, rewritten, moved aside or expired.
    pub owns_state_dir: bool,
    /// The default dwell of a `scan` step, ms: the time's worth of settled
    /// samples each step takes (not a time waited), unless `job_start` asks for
    /// another; [`crate::ops::SCAN_DWELL_MS`] (20), and the tests' too.
    pub scan_dwell_ms: u64,
    /// Makes the channel banks of wide sources; installed before any port is
    /// added, so resumed jobs get a bank as fresh ones do. `None`: no banks
    /// (until [`Node::set_bank_factory`]).
    pub bank_factory: Option<Arc<dyn BankFactory>>,
    /// The operator's mode rows (`--modes-dir`), read after the embedded ones (at `open`
    /// and by [`Node::reload_modes`]) and where an accepted signature's row is written;
    /// `None` is no operator directory: only the embedded rows, no row written (the CLI
    /// resolves the default, [`crate::modes::default_operator_dir`]). A missing
    /// directory reads as empty.
    pub modes_dir: Option<PathBuf>,
    /// The operator's handler files (`--handlers-dir`), read after the embedded ones (at
    /// `open` and by [`Node::reload_modes`]); `None` is no operator directory: only the
    /// embedded files (the CLI resolves the default,
    /// [`crate::modes::default_handlers_dir`]). A missing directory reads as empty.
    pub handlers_dir: Option<PathBuf>,
    /// The operator's named sets (`--sets-dir`), read after the embedded ones at `open`,
    /// and again by a set op when its files have changed, and validated against the mode
    /// rows; `None` is no operator directory: only the
    /// embedded sets (the CLI resolves the default, [`crate::sets::default_operator_dir`]).
    /// A missing directory reads as empty.
    pub sets_dir: Option<PathBuf>,
    /// What the burst store (`state_dir/bursts`) keeps; `BurstPolicy::default()` is
    /// 256 MiB and 7 days.
    pub burst_policy: crate::bursts::BurstPolicy,
    /// Where the burst store keeps the samples of unpinned captures and trial slices
    /// (`--bursts-dir`, a tmpfs, say); a pin moves them into `state_dir/bursts`. `None`
    /// keeps them there from the start. Only the state directory's owner uses it: a
    /// read-only open finds them through the store's `volatile-dir`.
    pub bursts_dir: Option<PathBuf>,
    /// Where the operator said sources are (`--source-position`); a source that
    /// reports its own position (`Port::position`) overrides its entry.
    pub source_positions: BTreeMap<SourceId, SourcePosition>,
}

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("unknown source {}", .0.0)]
    UnknownSource(SourceId),
    #[error("unknown job {}", .0.0)]
    UnknownJob(JobId),
    #[error("source {} is already attached", .0.0)]
    DuplicateSource(SourceId),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Lease(#[from] LeaseError),
    /// The source's port refused the tune a job's lease needed (a faulted device that
    /// cannot be opened, a band outside its range). Displayed under the source's name,
    /// as [`source_fault_reason`] words it, so a `job_start` against a faulted source
    /// reads the same as a job that failed on it.
    #[error("{}", source_fault_reason(.0, .1))]
    SourcePort(SourceId, PortError),
    #[error("io: {0}")]
    Io(String),
    /// An attached job's input job is not running in this node.
    #[error("input job {} not running", .0.0)]
    InputNotRunning(JobId),
    /// An attached job's input job runs but has no audio stream to read.
    #[error("input job {} has no audio stream", .0.0)]
    NoAudioStream(JobId),
    /// An attached job's input job runs but has no packet stream to read; why, when
    /// another handler of its mode would give one (`handler <id> outputs none (<ids>
    /// do)`), else its kind's outputs list none.
    #[error(
        "job {} has no packet stream: {}",
        .0.0,
        .1.as_deref().unwrap_or("its kind's outputs list no packet (modes_list)")
    )]
    NoPacketStream(JobId, Option<String>),
    /// A rider's input job runs but no stream leaves a root `channel` node of its graph
    /// in its current run (an operator's graph without one, or a run being relaunched),
    /// so there is no channel IQ to ride on now.
    #[error("job {} has no channel stream now", .0.0)]
    NoChannelStream(JobId),
    /// A `job_attach` (or an attached job's relaunch) names a voice `role` its input job
    /// `job` does not have; `voices` are the ones it has (none: it has one voice).
    #[error("{}", no_voice(.job, .role, .voices))]
    NoVoice {
        job: JobId,
        role: String,
        voices: Vec<String>,
    },
    /// A built-in job's graph could not be re-expanded for its leased capture's rate.
    #[error("{0}")]
    Expand(OpError),
    /// A `job_restart` found an identical rigid job running: `job`, in `job_start`'s
    /// words.
    #[error("{message}")]
    Duplicate { message: String, job: JobId },
    /// A relaunch of the job under its id (a `graph_put` or a watch's sink restart, a
    /// `job_retune`, an elastic job's relaunch) found it stopped meanwhile; it stays
    /// stopped.
    #[error("job {} was stopped during its restart: it stays stopped", .0.0)]
    Stopped(JobId),
    /// A request the node refuses, with the reason (a `replace` naming a job
    /// that does not hold the source).
    #[error("{0}")]
    Other(String),
}

/// How many stopped or failed job records the node keeps: when a job ends
/// and more than this many are terminal, the oldest beyond the cap are
/// forgotten and their files removed. Running jobs are never counted. A re-run
/// (the same kind on the same source and band) takes its predecessor's slot
/// rather than a new one.
pub const JOB_HISTORY_MAX: usize = 50;

/// How long [`Node::replace_holders`] waits, holding the source's gate, for a
/// stopped job's lease to go.
const REPLACE_RELEASE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long [`Node::shutdown`] waits, in all, for the jobs' run-end work (ms): what is
/// still running then is abandoned.
pub const SHUTDOWN_RUN_END_MS: u64 = 3_000;

/// How long a job's graph stages have to end once its run is cancelled (a `job_stop`, a
/// `replace`'s stop, a retune's or a restart's own stop): a stage still running then is
/// abandoned, its task aborted, and the run ends as any run does. A node shutdown stops
/// waiting at its own [`SHUTDOWN_RUN_END_MS`], which comes first.
pub const STOP_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

/// The run-end work still to do, each piece by its key, with the job it is for (see
/// [`Inner::hold_shutdown`]).
type RunEnds = tokio::sync::watch::Sender<BTreeMap<u64, JobId>>;

/// One job's run-end work in progress, which [`Node::shutdown`] waits for: taken by
/// [`Inner::hold_shutdown`], and let go when dropped, however its task ends.
pub(crate) struct ShutdownHold {
    ends: Arc<RunEnds>,
    key: u64,
}

impl Drop for ShutdownHold {
    fn drop(&mut self) {
        self.ends.send_modify(|m| {
            m.remove(&self.key);
        });
    }
}

struct JobEntry {
    record: JobRecord,
    /// The run this entry is for: each launch of the job (a start, a resume, a
    /// `graph_put` restart, an elastic relaunch) records a new one. Two launches of
    /// one id can overlap (two `graph_put`s at once: the second's stop finds the job
    /// already `Stopped` and returns while the first's old run is still ending), so
    /// a supervisor ends, releases and records only the run it was spawned for and
    /// never a later run that took the id meanwhile. 0 for a record loaded from disk
    /// and not launched.
    run: u64,
    /// When the record turned terminal in this process (its `created_ns` for
    /// one loaded terminal from disk); history is pruned oldest-ended first.
    ended_ns: Timestamp,
    cancel: Option<CancellationToken>,
    /// The supervisor; it releases the lease and unregisters the job's streams.
    done: Option<JoinHandle<()>>,
    /// Closes when run `run`'s supervisor has released the lease and unregistered
    /// the streams (or kept them for a relaunch), before it idles the port. A stop
    /// that finds `done` already taken by another stop waits on this instead, so
    /// every stop returns with the run released and a launch that follows never
    /// meets the old run's supervisor releasing the new lease (both are keyed by
    /// the job id). `None` for a record loaded from disk and not launched.
    ended: Option<tokio::sync::watch::Receiver<()>>,
    /// The job's output streams (those no edge of its graph consumes), in graph order
    /// (each node's in its stage's output order), set at launch; an attached job reads
    /// one of these.
    outputs: Vec<JobOutput>,
    /// The stream leaving the graph's root `channel` node (a `channel` node no edge
    /// enters: its `iq` edge), set at launch; a rider reads it
    /// ([`Inner::channel_stream`]). `None` for a graph without one.
    channel: Option<StreamId>,
    /// Set at launch for a run nothing in which polls its port's fault: it has no IQ
    /// forwarder and no controller loop, and is not attached. A fault does not end it, so
    /// a recovery does not wait for it (see [`Inner::wait_ended`]).
    blind: bool,
    /// Set while the job is relaunched under its id, by [`Inner::relaunch_elastic`] (an
    /// elastic job on a new capture), by [`Inner::relaunch_in_place`] (a
    /// `job_retune`) or by [`Inner::hold_attached`] (an attached job whose input is
    /// retuned or restarted by `graph_put`): its supervisor then leaves the record
    /// `Running` and the lease held for the relaunch.
    relaunch: bool,
    /// Set on a holder before a tune that may move its capture ([`Inner::mark_for_move`]),
    /// until the move relaunches it or settles its marks: a run of this entry that fails
    /// meanwhile, but for its source's fault, leaves its record `Running` and its lease
    /// held, and its reason in `move_failed`, for the move to relaunch it. A run that ends
    /// cleanly, is stopped or fails of its source's fault ends as without the mark.
    move_mark: bool,
    /// The reason a marked run failed (see `move_mark`), taken when the marks are settled.
    move_failed: Option<String>,
    /// Set by a stop under the source's gate ([`Inner::stop_gated`], a `replace`), to
    /// that stop's token (each gated stop takes a fresh one, [`next_stop_token`]): the
    /// supervisor then does not idle the port, which would take that gate, and a
    /// launch of the job already past its lease (a `graph_put` restart) is refused, so
    /// the replaced job stays stopped (see [`Inner::record_running`]). A restart that
    /// stopped the job gated itself clears only its own token (see
    /// [`Inner::store_graph`]), never a `replace`'s that came during its teardown.
    gated_stop: Option<u64>,
    /// Set by a stop whose caller idles the port itself ([`Inner::stop_unidled`]): the
    /// supervisor then does not idle it, which would take the source's gate.
    unidled: bool,
    /// Set by the supervisor once the lease is released and the streams are
    /// unregistered, when all that is left is the port's idle.
    released: bool,
    /// Set by a `graph_put` before it stops the run to relaunch it under the same id:
    /// a controller (`watch`) then leaves what it started for the next run to re-adopt
    /// instead of stopping it as a `job_stop` does.
    restarting: bool,
    /// Set by a stop that lands while the job is `restarting` and is not the restart's
    /// own (a `job_stop` during a `graph_put` or a watch's sink restart, in its teardown
    /// or before its relaunch records the job running): the relaunch is then refused as
    /// after a gated stop, so the job stays stopped (see [`Inner::record_running`]).
    restart_stopped: bool,
    /// The job's fixed-station tally (design 4.2), counted by its rules tee, written into
    /// `context.stations` at the throttle and by the supervisor at the run's end. Seeded
    /// from the record's context, so a new entry (every launch) continues the counts.
    stations: origin::StationTally,
    /// Set at launch for a scan its source sweeps for itself: where `job_retune` hands
    /// its re-aims ([`self_sweep::Reaim`]) to the run's task.
    reaim: Option<tokio::sync::mpsc::Sender<self_sweep::Reaim>>,
    /// Whether the job is held ([`JobRecord::held`]), set with it by [`Inner::set_held`].
    /// A job attached to this one reads it through its [`crate::stage::HeldHook`]: the
    /// flag outlives the record (an owned job is forgotten as it stops), so a held job
    /// dropped stays held for the lines its transcriber kept, and it takes no lock. One
    /// flag per id: each launch's entry takes over the last entry's.
    held: Arc<AtomicBool>,
}

/// How [`Inner::stop_with`] stops a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopMode {
    /// [`Inner::stop`]: the port idled before the stop returns.
    Plain,
    /// [`Inner::stop_gated`]: the caller holds the source's gate.
    Gated,
    /// [`Inner::stop_unidled`]: the caller idles the port itself.
    Unidled,
}

/// The tokens of gated stops ([`JobEntry::gated_stop`]): each takes the next.
static STOP_TOKENS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A fresh token for a gated stop.
fn next_stop_token() -> u64 {
    STOP_TOKENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The handler a start runs, as its record keeps it: the id (`None` for a kind of no
/// mode row), whether the start named it, the stream kinds the start needed, and the Send
/// to group it joins (`job_start`'s `beside`; `None` for a start beside no job).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartHandler {
    pub handler: Option<String>,
    pub named: bool,
    pub needs: Vec<StreamKind>,
    /// The options the start resolved against its handler (the row's `decoder.options`,
    /// the start's given values, defaults filled in), run into the job's graph at every
    /// expansion and kept on its record. Empty for a job of no options.
    pub options: BTreeMap<String, serde_json::Value>,
    /// The start named an option itself, rather than running the handler's defaults
    /// (a plan's or a set's channel start names none).
    pub options_given: bool,
    pub group: Option<JobId>,
}

/// The set of the burst capture `id` (every capture sharing its `set`), sorted by
/// `(start_ns, id)`: what `bits_start` and `capture_decode` replay. `Expand(Unknown)`
/// naming `capture`, with the known ids, for a capture not in the store.
fn capture_set(
    store: &crate::bursts::BurstStore,
    id: &str,
) -> Result<Vec<crate::bursts::CaptureRecord>, NodeError> {
    let all = store.list();
    let Some(named) = all.iter().find(|r| r.id == id).map(|r| r.set.clone()) else {
        return Err(NodeError::Expand(OpError::Unknown {
            field: "capture".into(),
            value: id.to_string(),
            known: all.into_iter().map(|r| r.id).collect(),
        }));
    };
    let mut set: Vec<_> = all.into_iter().filter(|r| r.set == named).collect();
    set.sort_by_key(|r| (r.start_ns, r.id.clone()));
    Ok(set)
}

/// A new `Running` record of an operator's job of `kind` on the radio: a fresh id, an
/// empty context, no input, owner, audio policy or group.
fn running_record(
    kind: &str,
    source: SourceId,
    tuning: Tuning,
    graph: Graph,
    capture_rate_hz: Option<Hz>,
    elastic: bool,
) -> JobRecord {
    JobRecord {
        format: JOB_RECORD_FORMAT,
        id: JobId::new(),
        kind: kind.to_string(),
        graph,
        source,
        tuning,
        state: JobState::Running,
        context: serde_json::json!({}),
        created_ns: now(),
        input: None,
        capture_rate_hz: capture_rate_hz.map(|r| r.0),
        elastic,
        operator_graph: false,
        owner: None,
        audio_policy: None,
        speech_level: None,
        stream: None,
        sinks: Vec::new(),
        handler: None,
        handler_named: false,
        needs: Vec::new(),
        options: BTreeMap::new(),
        options_given: false,
        group: None,
        replay: None,
        transient: false,
        held: None,
    }
}

impl JobEntry {
    /// The entry of a record that is not running in this process (loaded from disk and
    /// not launched, or whose launch failed), ended at `ended_ns` for the history prune.
    fn loaded(record: JobRecord, ended_ns: Timestamp) -> JobEntry {
        JobEntry {
            ended_ns,
            stations: origin::StationTally::seeded(&record.context),
            held: Arc::new(AtomicBool::new(record.held.is_some())),
            record,
            run: 0,
            cancel: None,
            done: None,
            ended: None,
            outputs: Vec::new(),
            channel: None,
            blind: false,
            relaunch: false,
            move_mark: false,
            move_failed: None,
            gated_stop: None,
            unidled: false,
            released: false,
            restarting: false,
            restart_stopped: false,
            reaim: None,
        }
    }
}

/// A source's bank for the capture band it was made for; `bank` is `None`
/// when that band is narrower than [`PFB_MIN_RATE_HZ`] and has not yet carried
/// [`BANK_MIN_CHANNELS`] channel jobs, or the factory declined.
struct BankSlot {
    band: Tuning,
    bank: Option<Arc<dyn ChannelBank>>,
    /// Set from [`Inner::bank_generations`] when the slot is made: the feed compares it
    /// under the banks' lock with the one it read before the port's band (see
    /// [`Inner::feed_sync_bank`]).
    generation: u64,
}

/// Whether `graph` has a `channel` node: a job that would read a bank's bin.
fn has_channel(graph: &crate::graph::Graph) -> bool {
    graph.nodes.iter().any(|n| n.kind == "channel")
}

/// The node's three JSON-lines logs in the state directory.
#[derive(Clone, Copy)]
enum LogFile {
    Ops,
    Transcripts,
    Events,
}

impl LogFile {
    fn name(self) -> &'static str {
        match self {
            LogFile::Ops => "ops.log",
            LogFile::Transcripts => "transcripts.log",
            LogFile::Events => "events.log",
        }
    }
}

/// The last audio stream of `outputs` (a job's, in graph order) with no role: the job's
/// main stream, what is read of the job (played, mixed, attached to by default).
fn last_audio(outputs: &[JobOutput]) -> Option<StreamId> {
    outputs
        .iter()
        .rev()
        .find(|o| o.kind == StreamKind::Audio && o.role.is_none())
        .map(|o| o.id.clone())
}

/// The voices among `outputs` (a job's): the roles of its audio outputs that are voices
/// of their own ([`Stage::voice_roles`](crate::stage::Stage::voice_roles)), in output
/// order, each once.
fn voices(outputs: &[JobOutput]) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::new();
    for o in outputs.iter().filter(|o| o.voice) {
        if let Some(r) = o.role
            && !v.contains(&r)
        {
            v.push(r);
        }
    }
    v
}

/// [`NodeError::NoVoice`]'s text: `stream: <job> has no voice <role> (it has: <voices>)`,
/// or `stream: <job> has one voice` when it has none.
fn no_voice(job: &JobId, role: &str, voices: &[String]) -> String {
    match voices.is_empty() {
        true => format!("stream: {} has one voice", job.0),
        false => format!(
            "stream: {} has no voice {role} (it has: {})",
            job.0,
            voices.join(", ")
        ),
    }
}

/// An output stream of a job: its kind, the role its stage gave it, if any, and whether
/// that role is a voice of its own ([`Stage::voice_roles`](crate::stage::Stage::voice_roles)).
/// A composite (a video demodulator's) and a voice are audio with a role, so `last_audio`
/// skips both.
#[derive(Clone, Debug)]
pub(crate) struct JobOutput {
    pub kind: StreamKind,
    pub id: StreamId,
    pub role: Option<&'static str>,
    pub voice: bool,
    /// The graph node that produces it; `None` for a controller's own output.
    pub node: Option<graph::NodeId>,
}

impl JobOutput {
    pub(crate) fn new(kind: StreamKind, id: StreamId) -> Self {
        Self {
            kind,
            id,
            role: None,
            voice: false,
            node: None,
        }
    }
}

/// Whether a mix may read `rec`: not an attached job (it is a chain over a job's audio),
/// a job a controller owns (a trial), a replay (`capture_decode`: a recording, not live
/// traffic; its row's own play button still plays it), another mix (a `mix` job, or any
/// job whose graph holds a `mix` node, as a `graph_start` of one does), a job centred
/// on a plan channel that carries no voice (CB ch22 and ch23: data, its noise is no one
/// talking) or a held job ([`JobRecord::held`]: the mix takes it in at its first poll
/// after the hold lifts).
fn mixable(rec: &JobRecord) -> bool {
    (rec.input.is_none() || rec.kind == JobKind::Service.name())
        && rec.owner.is_none()
        && rec.replay.is_none()
        && rec.held.is_none()
        && crate::plans::no_voice_at(rec.tuning.center_hz.0).is_none()
        && rec.kind != JobKind::Mix.name()
        && !rec
            .graph
            .nodes
            .iter()
            .any(|n| n.kind == JobKind::Mix.name())
}

struct Inner {
    state_dir: PathBuf,
    /// The node's station, loaded at `open` and written through on every change.
    station: Mutex<Option<crate::station::Station>>,
    /// The operator's handler rankings, loaded at `open` and written through on every
    /// change (`handler-policy.json`).
    handler_policy: Mutex<crate::modes::policy::HandlerPolicy>,
    choice_policy: Mutex<crate::choice_policy::ChoicePolicy>,
    jobs_dir: PathBuf,
    /// `state_dir/sources`, one [`SourceRecord`] per source.
    sources_dir: PathBuf,
    /// The source records, loaded at `open` (those of absent sources included,
    /// kept untouched) and written through on every change.
    sources: Mutex<HashMap<SourceId, SourceRecord>>,
    ring_seconds: f64,
    ring_budget_bytes: u64,
    scan_dwell_ms: u64,
    /// How long a scan waits for a source to start its own sweep
    /// ([`crate::ops::SWEEP_START_TIMEOUT_MS`]; tests shorten it).
    sweep_start_timeout: Mutex<std::time::Duration>,
    /// Where the operator said sources are (`--source-position`).
    source_positions: BTreeMap<SourceId, SourcePosition>,
    backends: Vec<Backend>,
    registry: StageRegistry,
    /// The decoder modes, loaded at `open` against `registry` and replaced whole by
    /// [`Node::reload_modes`]; read through [`Inner::modes`] at each use.
    modes: ModesHandle,
    /// The operator's modes directory as configured (`NodeConfig.modes_dir`): what
    /// `reload_modes` reads and where an accepted signature's row is written (`None`:
    /// none, so only the embedded rows load and no row is written).
    modes_dir: Option<PathBuf>,
    /// The operator's handlers directory as configured (`NodeConfig.handlers_dir`): what
    /// `reload_modes` reads beside `modes_dir`.
    handlers_dir: Option<PathBuf>,
    /// Held across [`Node::reload_modes`] (no await inside).
    reloading: Mutex<()>,
    /// The named sets, loaded from `sets_dir` over the embedded ones, with the stamp of
    /// that directory they were loaded under: [`Inner::sets`] loads them again when the
    /// directory's files have changed since.
    sets: Mutex<(crate::sets::DirStamp, Arc<crate::sets::SetRegistry>)>,
    /// The operator's sets directory as configured (`NodeConfig.sets_dir`).
    sets_dir: Option<PathBuf>,
    /// `state_dir/set-instances` ([`SET_INSTANCES_DIR`]): one [`crate::sets::SetInstance`]
    /// file per running set, apart from an operator `--sets-dir` of set files.
    instances_dir: PathBuf,
    /// The running sets' instances by set id, read back at `open` and written through by
    /// `set_start` and `set_stop`.
    set_instances: Mutex<BTreeMap<String, crate::sets::SetInstance>>,
    /// Held across `set_start` and `set_stop`, so two of them never update one instance
    /// at once. Taken before any source's gate, and no other operation takes it.
    set_gate: tokio::sync::Mutex<()>,
    /// The page themes: the built-in ones until the caller sets its own with `set_themes`.
    themes: RwLock<Arc<crate::themes::ThemeRegistry>>,
    /// What `host` asks for the video record: none until the caller sets one with
    /// `set_host_probe`.
    host_probe: RwLock<Option<Arc<dyn crate::host::HostProbe>>>,
    /// The `capture` jobs' windows, opened (and expired) at `open`.
    bursts: Arc<crate::bursts::BurstStore>,
    /// The packet captures `packet_capture` jobs wrote, opened (and expired) at `open`.
    packets: Arc<crate::packets::PacketStore>,
    /// The artefacts external programs wrote into the store, opened (and expired) at
    /// `open`.
    artefacts: Arc<crate::artefacts::ArtefactStore>,
    /// The learned signatures, opened at `open`.
    signatures: Arc<crate::signatures::SignatureStore>,
    /// The exploration jobs' session records (see [`propose::record_session`]),
    /// swept at `open`, after a `capture_delete` and after every `capture` job's end.
    sessions: crate::sessions::SessionStore,
    /// Held across a job's proposal (see [`propose`]), so one job never proposes twice.
    proposing: Mutex<()>,
    leases: LeaseManager,
    bus: Arc<StreamBus>,
    ports: RwLock<HashMap<SourceId, Arc<dyn Port>>>,
    rings: Mutex<HashMap<SourceId, Arc<RwLock<IqRing>>>>,
    /// Per source, bumped by `feed_ring` after each block it pushes into the ring (see
    /// [`Inner::ring_tick`]).
    ring_ticks: Mutex<HashMap<SourceId, Arc<tokio::sync::watch::Sender<u64>>>>,
    bank_factory: RwLock<Option<Arc<dyn BankFactory>>>,
    banks: Mutex<HashMap<SourceId, BankSlot>>,
    /// The last [`BankSlot::generation`] given; a slot made for any source takes the next.
    bank_generations: std::sync::atomic::AtomicU64,
    jobs: Mutex<HashMap<JobId, JobEntry>>,
    knowledge: RwLock<Vec<Arc<dyn KnowledgeProvider>>>,
    classifiers: RwLock<ClassifierSet>,
    /// The band cutter the binary installed ([`Node::set_cutter`]); `None` until then.
    cutter: RwLock<Option<Arc<dyn BandCutter>>>,
    /// Failures to persist a job's natural end; memory and disk disagree for these.
    persist_errors: Mutex<Vec<String>>,
    /// Every applied op, one JSON line each; see [`jsonlog`].
    ops_log: jsonlog::JsonLog,
    /// Every `transcript` event of a `transcribe` job, one JSON line each; see
    /// [`Inner::tee_transcripts`].
    transcripts_log: jsonlog::JsonLog,
    /// Every event frame of every source's feed, one JSON line each; see
    /// [`Inner::tee_events`].
    events_log: jsonlog::JsonLog,
    /// Per [`LogFile`]: whether a failed write is already in `persist_errors`.
    log_failed: [std::sync::atomic::AtomicBool; 3],
    /// Running transcript tees (see [`Inner::tee_transcripts`]).
    tees: Arc<std::sync::atomic::AtomicUsize>,
    /// Running tasks of every job's stage set (its stages, its IQ forwarder, a
    /// scan's step loop and FFT task), so a run left behind by a launch shows (see
    /// `StageRunning`).
    stages: Arc<std::sync::atomic::AtomicUsize>,
    /// The last run handed out (see [`JobEntry::run`]).
    runs: std::sync::atomic::AtomicU64,
    /// Held across [`Inner::relaunch_elastic`], so two retunes never relaunch one
    /// elastic job at once.
    relaunching: tokio::sync::Mutex<()>,
    /// Held across [`Node::mix_start`], so two starts of one set make one mix.
    mix_gate: tokio::sync::Mutex<()>,
    /// Held across a [`Node::capture_decode`], from its duplicate check to its launch,
    /// so two requests for one replay make one job.
    replay_gate: tokio::sync::Mutex<()>,
    /// Held across a `job_attach` of `packets` or of a rider, from its "already
    /// attached" check to its launch, so two attaches to one job make one capture, or
    /// one rider of a row.
    attach_gate: tokio::sync::Mutex<()>,
    /// Held across a signature's accept, retract, delete and a supersede, so the captures they pin
    /// or unpin and the `learned_<id>` row they write or remove always match the store.
    signature_gate: Mutex<()>,
    /// Cancelled when the `Node` is dropped or [`Node::begin_shutdown`] is called; every
    /// job token is a child of it.
    shutdown: CancellationToken,
    /// The run-end work in progress (see [`Inner::hold_shutdown`]), which
    /// [`Node::shutdown`] waits for.
    run_ends: Arc<RunEnds>,
    /// The last key handed to a [`ShutdownHold`].
    run_end_keys: std::sync::atomic::AtomicU64,
    /// The `ops` event stream ([`Node::ops_stream`]).
    ops_stream: StreamId,
    /// The verdicts of owned `identify` runs, by identify id, until their owner (a
    /// `watch`) takes them: an owned record is dropped as soon as it ends, context and
    /// all (see [`Inner::prune_history`]).
    verdicts: Mutex<HashMap<JobId, serde_json::Value>>,
    /// The jobs a watch took off its `job_context.watch.decoding` to end (the bound, or a
    /// stop of the watch), by job, with the watch: still the watch's until that end is
    /// done, so a `job_restart` meanwhile applies its `on_restart`
    /// ([`Inner::restart_policy`]). Put in under the jobs lock, with the take; locked after
    /// `jobs` when both are held. See `watch::Ending`.
    ending: Arc<Mutex<HashMap<JobId, JobId>>>,
    /// What the `choose` jobs share: the trial slices' gate, the node-wide trial slots.
    choosing: choose::Choosing,
    /// How owned `capture` runs ended (`{capture, failed}`, see [`capture::capture_finished`]),
    /// by capture id, until their watch takes them: as `verdicts`, the record goes at its end.
    captured: Mutex<HashMap<JobId, serde_json::Value>>,
    /// The open fault episode of each source whose port the node has seen faulted and
    /// not yet recovered (see [`recover::Episode`]). Locked after `jobs` when both are
    /// held, never the other way round.
    episodes: Mutex<HashMap<SourceId, recover::Episode>>,
    /// Each job's restart lock, by job id, made at its first restart and dropped with its
    /// record (see [`Inner::restart_guard`]): held across a restart of the job as an
    /// input (its stop and relaunch) and the relaunch of the jobs attached to it, by
    /// `job_retune`, `graph_put` and a capture move, so two restarts of one input take
    /// turns. Lock order: `set_gate`, then restart locks, then `relaunching` (which
    /// [`Inner::relaunch_elastic`] and `stop_elastic` hold while they take the gate),
    /// then the source's gate. A restart lock is never taken while holding `relaunching`
    /// or a gate (a capture move takes its holders' locks first, see
    /// [`Inner::restarts_then_gate`]); the map is locked after `jobs` when both are held.
    restarts: Mutex<HashMap<JobId, Arc<tokio::sync::Mutex<()>>>>,
    /// While `open` runs (`Some`), the heal counters of the ports it attached, each
    /// watched ([`recover::watch_healed`]) only once `open` has resumed the jobs, so a
    /// heal during `open` is recovered after its resume; `None` after, when
    /// [`Node::add_port`] starts a port's watcher at once.
    unwatched_heals: Mutex<Option<Vec<HealCounter>>>,
    /// The Send to group members a resume pass ([`Inner::resume_records`]) has still to
    /// relaunch, by id: they hold their handlers in their groups before they run (see
    /// [`Inner::resolve_for_relaunch`]). Locked after `jobs` when both are held.
    resuming: Mutex<HashMap<JobId, JobRecord>>,
    /// Tests only: this node's [`STOP_BOUND`] in ms, 0 for the constant
    /// ([`Node::test_stop_bound_ms`]).
    #[cfg(feature = "test-fixtures")]
    stop_bound_override_ms: std::sync::atomic::AtomicU64,
    /// Tests only: this node's key in the pause seam
    /// ([`crate::test_fixtures::pause_at_on`]): each node its own, so tests running in
    /// parallel each pause their own node and no other's.
    #[cfg(feature = "test-fixtures")]
    pause_key: u64,
}

/// A port's heal counter ([`Port::healed`]) with its source, for `recover::watch_healed`.
type HealCounter = (SourceId, tokio::sync::watch::Receiver<u64>);

/// The next node's key in the pause seam ([`Inner::pause_key`]).
#[cfg(feature = "test-fixtures")]
static PAUSE_KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "test-fixtures")]
impl Node {
    /// Tests only: use `ms` for [`STOP_BOUND`] in this node's runs from now on (0 restores
    /// the constant). The node's own, so other tests in the process keep the constant.
    pub fn test_stop_bound_ms(&self, ms: u64) {
        self.inner
            .stop_bound_override_ms
            .store(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Tests only: this node's key in the pause seam
    /// ([`crate::test_fixtures::pause_at_on`]).
    pub(crate) fn pause_key(&self) -> u64 {
        self.inner.pause_key
    }
}

impl Inner {
    /// [`STOP_BOUND`], or this node's test override.
    pub(crate) fn stop_bound(&self) -> std::time::Duration {
        #[cfg(feature = "test-fixtures")]
        {
            let v = self
                .stop_bound_override_ms
                .load(std::sync::atomic::Ordering::SeqCst);
            if v > 0 {
                return std::time::Duration::from_millis(v);
            }
        }
        STOP_BOUND
    }

    /// Hold the node's awaited shutdown ([`Node::shutdown`]) for run-end work of job `id`
    /// until the hold is dropped. Take it before the task doing the work is spawned, and
    /// move it into that task, so a shutdown that begins in between still waits for it.
    /// Every job's supervisor holds one (see [`launch::supervise`]).
    pub(crate) fn hold_shutdown(&self, id: &JobId) -> ShutdownHold {
        let key = self
            .run_end_keys
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.run_ends.send_modify(|m| {
            m.insert(key, id.clone());
        });
        ShutdownHold {
            ends: self.run_ends.clone(),
            key,
        }
    }

    /// The region the node judges signals in; see [`Node::region`].
    pub(crate) fn region(&self) -> String {
        self.station.lock().unwrap().as_ref().map_or_else(
            || crate::knowledge::DEFAULT_REGION.to_string(),
            |s| s.region.clone(),
        )
    }

    /// A receiver that changes each time `feed_ring` has pushed a block of `source`
    /// into its ring, so a reader waits on the ring instead of polling it.
    pub(crate) fn ring_tick(&self, source: &SourceId) -> tokio::sync::watch::Receiver<u64> {
        self.ring_tick_tx(source).subscribe()
    }

    /// The sender behind [`Inner::ring_tick`], made on first use by either side.
    pub(crate) fn ring_tick_tx(&self, source: &SourceId) -> Arc<tokio::sync::watch::Sender<u64>> {
        self.ring_ticks
            .lock()
            .unwrap()
            .entry(source.clone())
            .or_insert_with(|| Arc::new(tokio::sync::watch::channel(0).0))
            .clone()
    }

    /// The named sets as the operator directory's files stand now: the registry held,
    /// or, when the directory's stamp differs from the one it was loaded under, a fresh
    /// load against the modes as they stand (the stamp reads the directory's few small
    /// files, so every set op may ask). A set that became broken in that load is
    /// reported on stderr once, as at startup. A caller keeps the registry it got for
    /// the whole of one use. A running set's instance is the node's own record and is
    /// untouched: `set_stop` stops its jobs whatever its file now says.
    pub(crate) fn sets(&self) -> Arc<crate::sets::SetRegistry> {
        let stamp = crate::sets::DirStamp::of(self.sets_dir.as_deref());
        let mut held = self.sets.lock().unwrap();
        if held.0 != stamp {
            let fresh = crate::sets::SetRegistry::load(
                &self.modes(),
                &self.registry,
                self.sets_dir.as_deref(),
            );
            let known = held.1.startup_lines();
            for line in fresh.startup_lines() {
                if !known.contains(&line) {
                    eprintln!("{line}");
                }
            }
            *held = (stamp, Arc::new(fresh));
        }
        held.1.clone()
    }

    /// The decoder modes as they stand now: one registry, which a caller keeps for the
    /// whole of one use so a reload meanwhile never mixes two sets of rows.
    pub(crate) fn modes(&self) -> Arc<ModeRegistry> {
        self.modes.get().unwrap_or_default()
    }

    /// The handler a start of `kind` that names none and needs nothing gets from
    /// `modes`: the policy's choice ([`JobKind::start_handler`]), `None` for a kind of
    /// no mode row. What identify, a watch, a set and a plan start their decoders with,
    /// so a mode whose own program is missing but a handler file's is ready starts.
    pub(crate) fn plain_handler(
        &self,
        kind: &JobKind,
        modes: &ModeRegistry,
    ) -> Result<Option<String>, crate::ops::OpError> {
        let policy = self.handler_policy.lock().unwrap().clone();
        kind.start_handler(None, &[], modes, &policy)
    }

    /// Where source `id` is: what its port reports itself (`from: status`; a position a
    /// port only relays from another node yields to the entry), else the
    /// operator's `--source-position` entry (`from: configured`), else `None`. The one
    /// definition behind [`Node::source_position`] and the origin query's vantage.
    pub(crate) fn source_position(&self, id: &SourceId) -> Option<SourcePosition> {
        let port = self.port(id);
        let configured = self.source_positions.get(id).map(|p| SourcePosition {
            from: PositionFrom::Configured,
            ..*p
        });
        // A position the port measured itself overrides the flag; one it only relays
        // from another node does not.
        match port {
            Some(p) if p.position_is_relayed() => configured.or_else(|| p.position()),
            Some(p) => p.position().or(configured),
            None => configured,
        }
    }

    /// The kind a job recorded as `kind` was expanded from, when the node expands its
    /// graph: a built-in kind, or a `Mode` the registry has a row for. A record of any
    /// other kind (a [`Node::job_start`] caller's own name) keeps its graph as stored.
    pub(crate) fn expandable_kind(&self, kind: &str) -> Option<JobKind> {
        JobKind::from_name(kind)
            .filter(|k| !matches!(k, JobKind::Mode(id) if self.modes().get(&id.0).is_none()))
    }

    /// A mode row's proof (`mode`, on the band `tuning`) supersedes each accepted
    /// signature it overlaps: one whose band holds `tuning`'s centre
    /// ([`crate::signatures::SignatureRecord::band_holds`]) when `tuning`'s width is
    /// within [`SUPERSEDE_WIDTH_RANGE`] times the record's bandwidth. A `learned_*` row
    /// (generated from a signature) supersedes nothing. Each one superseded is marked so
    /// in the store at `now_ns` (its captures stay pinned) and named on stderr, and its
    /// generated row is removed as a retract removes it ([`Node::remove_learned_row`],
    /// the note ending `the signature was superseded by <mode>`). Each is marked and its
    /// row removed under the signature gate, as an accept and a retract are, so an
    /// accept under way has noted its row first. A record a concurrent proof superseded
    /// first is left as that one marked it. No caller holds the signature gate or a
    /// reload of the rows, and a caller's registry is its own `Arc`, so the reload here
    /// runs at once.
    pub(crate) fn supersede_by(self: &Arc<Self>, mode: &str, tuning: Tuning, now_ns: u64) {
        use crate::signatures::{LEARNED_ROW_PREFIX, SUPERSEDE_WIDTH_RANGE};
        if mode.starts_with(LEARNED_ROW_PREFIX) {
            return;
        }
        let (lo, hi) = SUPERSEDE_WIDTH_RANGE;
        let width = tuning.bandwidth_hz.0 as f64;
        for rec in self.signatures.accepted() {
            let theirs = rec.bandwidth_hz.0 as f64;
            if !rec.band_holds(tuning.center_hz) || width < lo * theirs || width > hi * theirs {
                continue;
            }
            let _gate = self.signature_gate.lock().unwrap();
            match self.signatures.supersede(&rec.id, mode, now_ns) {
                Ok(rec) => {
                    eprintln!(
                        "zeta: signature {} ({}) superseded by {mode}",
                        rec.id, rec.name
                    );
                    Node::handle(self).remove_learned_row(rec, &format!("superseded by {mode}"));
                }
                // Superseded (or otherwise answered) meanwhile: nothing failed.
                Err(crate::signatures::StoreError::State { .. }) => {}
                Err(e) => self
                    .persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("signatures: {}: supersede by {mode}: {e}", rec.id)),
            }
        }
    }

    /// Append `line` to the log `which`. A failure never fails anything; the
    /// first per log is recorded in `persist_errors` as `<name>: <e>`, later
    /// ones are dropped.
    fn log_line(&self, which: LogFile, line: &serde_json::Value) {
        let log = match which {
            LogFile::Ops => &self.ops_log,
            LogFile::Transcripts => &self.transcripts_log,
            LogFile::Events => &self.events_log,
        };
        if let Err(e) = log.append(line)
            && !self.log_failed[which as usize].swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            self.persist_errors
                .lock()
                .unwrap()
                .push(format!("{}: {e}", which.name()));
        }
    }

    /// Cache a worker port's capabilities and the link speed their figures were
    /// measured at ([`Port::record_to_cache`], read together) in its source
    /// record, so a later start with the device absent can still list the
    /// source and a worker is passed back what was measured, with the speed it
    /// checks them against. Runs at attach and after each heal, so a respawn
    /// that measured again is cached with its speed. A port that runs in the
    /// node (`Port::worker` is `None`) has nothing to cache and writes no
    /// record. A failed write goes to `persist_errors`; the memory record is
    /// then left as it was.
    pub(crate) fn note_capabilities(&self, port: &dyn Port) {
        if port.worker().is_none() {
            return;
        }
        let source = port.id();
        let (caps, speed) = port.record_to_cache();
        if let Err(e) = self.update_source_record(source, |rec| {
            rec.capabilities = Some(caps);
            rec.measured_at_speed = speed;
        }) {
            self.persist_errors
                .lock()
                .unwrap()
                .push(format!("source record {}: {e}", source.0));
        }
    }

    /// Change `source`'s record with `change` and write it atomically; on a failed
    /// write the record in memory is left as it was.
    pub(crate) fn update_source_record(
        &self,
        source: &SourceId,
        change: impl FnOnce(&mut SourceRecord),
    ) -> Result<(), NodeError> {
        let mut sources = self.sources.lock().unwrap();
        let mut rec = sources
            .get(source)
            .cloned()
            .unwrap_or_else(SourceRecord::new);
        rec.format = SOURCE_RECORD_FORMAT;
        change(&mut rec);
        persist_source(&self.sources_dir, source, &rec)?;
        sources.insert(source.clone(), rec);
        Ok(())
    }

    /// See [`Node::job_stop`].
    async fn stop(&self, id: &JobId) -> Result<(), NodeError> {
        self.stop_with(id, StopMode::Plain, false).await.map(|_| ())
    }

    /// Store `graph` as job `id`'s (`capture_rate_hz` as in [`Node::job_graph_set`]) and,
    /// when it `running`, restart it under the same id. The caller holds the job's
    /// restart lock ([`Inner::restart_guard`]) from before it read `running`.
    pub(crate) async fn swap_graph(
        self: &Arc<Self>,
        id: &JobId,
        graph: Graph,
        capture_rate_hz: Option<Option<u64>>,
        running: bool,
    ) -> Result<(), NodeError> {
        // The caller holds the job's restart lock (taken before any gate, before it read
        // `running`): the restart and its attached jobs' relaunch happen under it.
        if !running {
            self.store_graph(id, graph, capture_rate_hz, None, None)
                .await?;
            return Ok(());
        }
        // The source's gate, from before the attached jobs are collected to after the
        // stop, as a retune holds it: an attach that chose the parent's stream before
        // the stop waits here, so it can not land on the stream this restarts away. The
        // source is read before the wait, never with the jobs lock held.
        let source = {
            let jobs = self.jobs.lock().unwrap();
            jobs.get(id)
                .map(|e| e.record.source.clone())
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?
        };
        let guard = self.leases.gate_guard(&source).await;
        // Before the stop: the jobs attached to it follow the restart (see
        // `Inner::relaunch_attached`), relaunched once it runs again or failed to.
        let held = self.hold_attached(id);
        // Its own stop is gated: the supervisor must not wait on the gate this holds to
        // idle the port.
        let rec = match self
            .store_graph(id, graph, capture_rate_hz, Some(true), None)
            .await
        {
            Ok(rec) => rec,
            Err(e) => {
                self.relaunch_attached(held).await;
                return Err(e);
            }
        };
        #[cfg(feature = "test-fixtures")]
        crate::test_fixtures::pause_on("graph_put_stopped", self.pause_key).await;
        // The gate is let go for the launch, as it was before the restart took it: a
        // `replace` may stop the job while its relaunch waits on the port.
        drop(guard);
        let port = (rec.input.is_none() && !rec.leaseless())
            .then(|| self.port(&rec.source))
            .flatten();
        let r = self
            .launch_task(rec)
            .await
            .map_err(|e| NodeError::Other(format!("launch task: {e}")));
        if !matches!(r, Ok(Ok(()))) {
            // The restart is over, its launch refused.
            self.end_unlaunched_restart(id);
        }
        // Refused as stopped meanwhile: a watch's last run may have kept its decoders
        // for the run that will not come, and the relaunch's lease may have tuned the
        // port after the last run idled it, with nobody holding it now.
        if let Ok(Err(NodeError::Stopped(_))) = &r {
            self.drop_kept(id, None).await;
            if let Some(port) = port {
                self.leases.idle_if_unheld(port.as_ref()).await;
            }
        }
        // The gate again, from before the held jobs are read to after they are
        // relaunched: an attach during the launch's window is collected here, and one
        // that starts now waits. A rider in the list twice is the older run only; its
        // relaunch skips it.
        #[cfg(feature = "test-fixtures")]
        crate::test_fixtures::pause_on("graph_put_launching", self.pause_key).await;
        let guard = self.leases.gate_guard(&source).await;
        let mut held = held;
        held.extend(self.hold_attached(id));
        self.relaunch_attached(held).await;
        drop(guard);
        r??;
        Ok(())
    }

    /// The first half of [`Inner::swap_graph`]: stop the job when `stop` is `Some`
    /// (`Some(true)`: gated, see [`Inner::stop_gated`]; a controller's run tells this
    /// restart from a `job_stop` by a flag), persist `graph` as its own and
    /// return the record, for the caller to launch. `capture_rate_hz` as in
    /// [`Node::job_graph_set`] (`None`: an operator's graph); `sinks` the record's
    /// [`JobRecord::sinks`] from now on (`None` keeps them; an operator's graph has
    /// none).
    pub(crate) async fn store_graph(
        self: &Arc<Self>,
        id: &JobId,
        graph: Graph,
        capture_rate_hz: Option<Option<u64>>,
        stop: Option<bool>,
        sinks: Option<Vec<graph::Node>>,
    ) -> Result<JobRecord, NodeError> {
        let mut own = None;
        if let Some(gated) = stop {
            if let Some(e) = self.jobs.lock().unwrap().get_mut(id) {
                e.restarting = true;
            }
            let mode = match gated {
                true => StopMode::Gated,
                false => StopMode::Plain,
            };
            match self.stop_with(id, mode, true).await {
                Ok(token) => own = token,
                Err(e) => {
                    if let Some(e) = self.jobs.lock().unwrap().get_mut(id) {
                        e.restarting = false;
                    }
                    return Err(e);
                }
            }
        }
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .get_mut(id)
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        // Running again after this restart's stop: another launch of the id (an
        // overlapping `graph_put`) took it, and this one's launch would be refused.
        // Refused here, before the write, so the record keeps the graph that runs.
        if stop.is_some() && entry.record.state == JobState::Running {
            return Err(NodeError::Other(format!(
                "job {} is already running a launch",
                id.0
            )));
        }
        let sinks = match (capture_rate_hz, sinks) {
            (None, _) => Vec::new(),
            (Some(_), Some(s)) => s,
            (Some(_), None) => entry.record.sinks.clone(),
        };
        let rec = JobRecord {
            graph,
            capture_rate_hz: capture_rate_hz.flatten(),
            operator_graph: capture_rate_hz.is_none(),
            sinks,
            ..entry.record.clone()
        };
        // Mid-restart and not stopped by anyone else, the record on disk says `Running`
        // still (see `Inner::stop_with`): the shutdown may cut the relaunch short, and the
        // job must then resume with this graph.
        let uncut = (entry.gated_stop.is_none() || (own.is_some() && entry.gated_stop == own))
            && !entry.restart_stopped;
        let mid_restart = entry.restarting && entry.record.state == JobState::Stopped && uncut;
        let on_disk = JobRecord {
            state: if mid_restart {
                JobState::Running
            } else {
                rec.state.clone()
            },
            ..rec.clone()
        };
        persist(&self.jobs_dir, &on_disk)?;
        entry.record = rec.clone();
        // The gated stop was this restart's own: the launch that follows must not be
        // refused as undoing it (see `record_running`). Only while the token is still
        // its own: a `replace` that stopped the job during the teardown set its own, and
        // the launch is refused, so the job stays stopped.
        if own.is_some() && entry.gated_stop == own {
            entry.gated_stop = None;
        }
        Ok(rec)
    }

    /// After a restart's relaunch of `id` failed: whether another stop took the job during
    /// the restart (a `job_stop`, [`JobEntry::restart_stopped`], or a `replace`,
    /// [`JobEntry::gated_stop`]), so any relaunch is refused and it stays stopped. The
    /// record is then no longer one mid-restart (see [`Inner::prune_history`]).
    pub(super) fn end_stopped_restart(&self, id: &JobId) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(e) = jobs.get_mut(id) else {
            return false;
        };
        let stopped =
            (e.restart_stopped || e.gated_stop.is_some()) && e.record.state != JobState::Running;
        if stopped {
            e.restarting = false;
        }
        stopped
    }

    /// After a restart ended without a relaunch that runs (its launch refused): the record,
    /// unless another launch runs it, is no longer one mid-restart (see
    /// [`Inner::prune_history`]), so a later `graph_put` of the stopped job does not write
    /// it `running`. Then write the stopped record the restart's own stop left unwritten
    /// (see `Inner::stop_with`). Not once the node's shutdown has begun: that cut the
    /// launch short, and the record on disk keeps the state that resumes the job.
    pub(super) fn end_unlaunched_restart(&self, id: &JobId) {
        if let Some(e) = self.jobs.lock().unwrap().get_mut(id)
            && e.record.state != JobState::Running
        {
            e.restarting = false;
        }
        if self.shutdown.is_cancelled() {
            return;
        }
        let jobs = self.jobs.lock().unwrap();
        if let Some(e) = jobs.get(id)
            && e.record.state == JobState::Stopped
        {
            // A write that fails leaves `running` on disk with the new graph: reported, as
            // `finish` reports its own.
            if let Err(err) = persist(&self.jobs_dir, &e.record) {
                self.persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("job {}: {err}", id.0));
            }
        }
    }

    /// [`Inner::stop`] while the caller holds the job's source gate: the port
    /// is not idled (the caller's request is about to tune it, and the idle
    /// would wait on that gate), and a supervisor already past its cleanup and
    /// waiting on the gate to idle is not awaited. Either way the job's lease is
    /// released and its streams unregistered when this returns, unless another
    /// stop took the supervisor first (see [`Node::replace_holders`]).
    async fn stop_gated(&self, id: &JobId) -> Result<(), NodeError> {
        self.stop_with(id, StopMode::Gated, false).await.map(|_| ())
    }

    /// [`Inner::stop`] that never waits on the job's source gate, for a caller that may
    /// be awaited by someone holding it and does not hold it itself (a watch's end, see
    /// `watch::release`). The record is written as [`Inner::stop`] writes it, but the
    /// port is not idled, and a supervisor already past its cleanup and waiting on the
    /// gate to idle is not awaited: the caller idles the port itself, from a task that
    /// does not hold it up. The job's lease is released and its streams unregistered when
    /// this returns, as with the other stops. Always `Ok(None)` on success: it sets no
    /// gated stop's token.
    pub(super) async fn stop_unidled(&self, id: &JobId) -> Result<Option<u64>, NodeError> {
        self.stop_with(id, StopMode::Unidled, false).await
    }

    /// [`Inner::stop_unidled`], then the job's port, which nobody may hold now, idled from
    /// a task that ends at the node's shutdown: a stop that never waits on the job's
    /// source gate, for a caller someone holding that gate may be waiting for. Nothing to
    /// idle for an attached or leaseless job, nor for one that had already ended (a
    /// failed decoder): a plain stop of it idles nothing either.
    pub(super) async fn stop_idle_later(self: &Arc<Self>, id: &JobId) {
        let source = (self.jobs.lock().unwrap())
            .get(id)
            .map(|e| &e.record)
            .filter(|rec| !job_ended(&rec.state))
            .filter(|rec| rec.input.is_none() && !rec.leaseless())
            .map(|rec| rec.source.clone());
        let _ = self.stop_unidled(id).await;
        if let Some(port) = source.and_then(|s| self.port(&s)) {
            let inner = self.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = inner.shutdown.cancelled() => {}
                    _ = inner.leases.idle_if_unheld(port.as_ref()) => {}
                }
            });
        }
    }

    /// Stop `id` as `mode` says. A gated stop sets a fresh token in
    /// [`JobEntry::gated_stop`] (over any earlier one) and returns it when it was this
    /// stop that ended the record (else `None`: the record was already stopped or
    /// failed); the other stops return `None`. A stop that is neither gated nor a
    /// restart's writes a `Failed` record `stopped`, the reason kept in its context's
    /// `stopped_after`, so its source's heal does not relaunch it; a gated one leaves it
    /// as it is. `restart` is a restart's own stop ([`Inner::store_graph`]); any other
    /// stop of a job mid-restart sets [`JobEntry::restart_stopped`], so the restart's
    /// relaunch is refused. The wait for
    /// the run is bounded: its stages have [`STOP_BOUND`] to end before the supervisor
    /// abandons them and ends the run (see [`launch::supervise`]).
    async fn stop_with(
        &self,
        id: &JobId,
        mode: StopMode,
        restart: bool,
    ) -> Result<Option<u64>, NodeError> {
        let gated = mode == StopMode::Gated;
        let (done, token) = {
            let mut jobs = self.jobs.lock().unwrap();
            let entry = jobs
                .get_mut(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            let live = !matches!(
                entry.record.state,
                JobState::Failed { .. } | JobState::Stopped
            );
            // A stop of a job mid-restart whose own stop was not written (below) is the
            // operator's: written now, so the job stays stopped across a start.
            let cuts_restart = !restart
                && entry.restarting
                && entry.record.state == JobState::Stopped
                && !entry.restart_stopped;
            // The operator's stop of a failed job is a stop: written, so its source's
            // heal does not relaunch it. The reason it failed with stays in the context.
            let ends_failed =
                !restart && !gated && matches!(entry.record.state, JobState::Failed { .. });
            if live || cuts_restart || ends_failed {
                let mut rec = JobRecord {
                    state: JobState::Stopped,
                    ..entry.record.clone()
                };
                if let JobState::Failed { reason } = &entry.record.state {
                    if !rec.context.is_object() {
                        rec.context = serde_json::json!({});
                    }
                    rec.context["stopped_after"] = reason.clone().into();
                }
                // A restart's own stop is not written: the record on disk keeps the state
                // that resumes the job until the relaunch records it running or the
                // restart ends without one (see `Inner::end_unlaunched_restart`), so a
                // shutdown that cuts the restart short does not leave it stopped.
                if !restart || !live {
                    persist(&self.jobs_dir, &rec)?;
                }
                entry.record = rec;
                if live {
                    entry.ended_ns = now();
                }
            }
            // Set before the cancel, under the jobs lock the supervisor reads it under.
            let mut token = None;
            if gated {
                let t = next_stop_token();
                entry.gated_stop = Some(t);
                token = live.then_some(t);
            }
            if mode == StopMode::Unidled {
                entry.unidled = true;
            }
            // A stop during a restart (in its teardown, or before its relaunch records
            // the job running) is the last word: the relaunch is refused.
            if !restart && entry.restarting {
                entry.restart_stopped = true;
            }
            if let Some(c) = entry.cancel.take() {
                c.cancel();
            }
            let done = entry.done.take();
            // A supervisor that already released may be waiting on the gate to idle.
            let done = done.filter(|_| !(mode != StopMode::Plain && entry.released));
            let ended = entry.ended.clone();
            self.prune_history(&mut jobs);
            ((done, ended), token)
        };
        if let Some(h) = done.0 {
            let _ = h.await;
        }
        // Another stop (or a relaunch) took the supervisor: wait for the run to
        // release all the same. Closed already once it has, so a gated or unidled stop
        // never waits here on a supervisor that waits on the gate to idle.
        if let Some(mut ended) = done.1 {
            let _ = ended.changed().await;
        }
        Ok(token)
    }

    /// Forget the terminal records that a later re-run replaced (the same kind on the
    /// same source and band with the same handler, and for a replay of the same capture,
    /// started after it ended), then those
    /// that ended earliest beyond [`JOB_HISTORY_MAX`], removing their files (best
    /// effort: a file that will not go is retried at the next prune). Called with `jobs`
    /// locked after a record turns terminal; that record ended last, so it survives. A
    /// record the heal of its source would relaunch (recoverable in the source's open
    /// fault episode) is never forgotten while the episode lasts, nor a failed watch
    /// whose bound has still to end the decoders it placed on other sources
    /// ([`Inner::kept_from_prune`]): each still counts toward the cap, and older ones go
    /// in its place.
    fn prune_history(&self, jobs: &mut HashMap<JobId, JobEntry>) {
        let is_terminal =
            |e: &JobEntry| matches!(e.record.state, JobState::Stopped | JobState::Failed { .. });
        // An owned or transient record (a watch's identify runs and their children, a
        // transient choose) goes as soon as
        // it ends: it never takes one of the kept slots. Once its run has released (or
        // it was loaded, never launched), so its supervisor still finds the entry and
        // honours a gated stop (no idle under a gate the stopper holds).
        let owned: Vec<JobId> = jobs
            .values()
            .filter(|e| (e.record.owner.is_some() || e.record.transient) && is_terminal(e))
            .filter(|e| e.cancel.is_none() && (e.released || e.run == 0))
            .map(|e| e.record.id.clone())
            .collect();
        for id in owned {
            self.forget(jobs, &id);
        }
        // A re-run takes its predecessor's slot: a terminal record goes once a terminal
        // record of the same kind on the same source and band, run by the same handler
        // (a record naming none runs the row's own, as the duplicate rule reads it),
        // started after it ended (two that ran side by side are no re-run of each
        // other). Never one another record names as its input or owner, one kept from
        // the prune (`kept_from_prune`), or one whose run has not released yet (as for an
        // owned record above). A record mid-restart (a `graph_put`'s, briefly `stopped`)
        // takes no part: it runs again.
        let in_play = |e: &JobEntry| is_terminal(e) && e.record.owner.is_none() && !e.restarting;
        let named: std::collections::HashSet<&JobId> = jobs
            .values()
            .flat_map(|e| e.record.input.iter().chain(e.record.owner.iter()))
            .collect();
        // Each in-play kind's own handler, read once: `None` for a kind of no mode row.
        let modes = self.modes();
        let mut own: HashMap<&str, Option<String>> = HashMap::new();
        for e in jobs.values().filter(|e| in_play(e)) {
            own.entry(&e.record.kind).or_insert_with(|| {
                self.expandable_kind(&e.record.kind)
                    .and_then(|k| k.loaded_mode(&modes).ok().flatten())
                    .map(|m| m.own_handler())
            });
        }
        // A replay's key also names the recording it replayed, as its set's first capture
        // (`context.replay.captures[0]`, whichever capture of the set was named; the
        // named one for a record that has no set, such as a job attached to a replay):
        // one of another recording on the same band is no re-run of it.
        type Key<'a> = (
            &'a str,
            &'a SourceId,
            u64,
            u64,
            Option<&'a str>,
            Option<&'a str>,
        );
        fn key<'a>(e: &'a JobEntry, own: &'a HashMap<&str, Option<String>>) -> Key<'a> {
            let r = &e.record;
            let handler = r
                .handler
                .as_deref()
                .or_else(|| own.get(r.kind.as_str()).and_then(|h| h.as_deref()));
            (
                &r.kind,
                &r.source,
                r.tuning.center_hz.0,
                r.tuning.bandwidth_hz.0,
                handler,
                r.replay
                    .as_deref()
                    .map(|named| r.context["replay"]["captures"][0].as_str().unwrap_or(named)),
            )
        }
        // Per band, the terminal record that started last.
        let mut last: HashMap<_, (Timestamp, &JobId)> = HashMap::new();
        for e in jobs.values().filter(|e| in_play(e)) {
            let this = (e.record.created_ns, &e.record.id);
            let kept = last.entry(key(e, &own)).or_insert(this);
            if (this.0.0, this.1) > (kept.0.0, kept.1) {
                *kept = this;
            }
        }
        let rerun = |e: &JobEntry| {
            last.get(&key(e, &own))
                .is_some_and(|(started, id)| *id != &e.record.id && started.0 >= e.ended_ns.0)
        };
        let replaced: Vec<JobId> = jobs
            .values()
            .filter(|e| in_play(e) && rerun(e))
            .filter(|e| !named.contains(&e.record.id) && !self.kept_from_prune(jobs, e))
            .filter(|e| e.cancel.is_none() && (e.released || e.run == 0))
            .map(|e| e.record.id.clone())
            .collect();
        for id in replaced {
            self.forget(jobs, &id);
        }
        let terminal: Vec<&JobEntry> = jobs
            .values()
            .filter(|e| is_terminal(e) && e.record.owner.is_none())
            .collect();
        if terminal.len() <= JOB_HISTORY_MAX {
            return;
        }
        let over = terminal.len() - JOB_HISTORY_MAX;
        let mut candidates: Vec<(Timestamp, JobId)> = terminal
            .into_iter()
            .filter(|e| !self.kept_from_prune(jobs, e))
            .map(|e| (e.ended_ns, e.record.id.clone()))
            .collect();
        candidates.sort_by(|a, b| a.0.0.cmp(&b.0.0).then_with(|| a.1.0.cmp(&b.1.0)));
        for (_, id) in candidates.iter().take(over) {
            self.forget(jobs, id);
        }
    }

    /// Whether the history prune keeps `jobs` entry `e` whatever its age: the heal of its
    /// source would relaunch it ([`Inner::keep_from_prune`]), or it is a failed watch
    /// whose bound has still to end the decoders it placed on other sources
    /// ([`watch::bounding`]).
    fn kept_from_prune(&self, jobs: &HashMap<JobId, JobEntry>, e: &JobEntry) -> bool {
        self.keep_from_prune(jobs, e) || watch::bounding(&e.record).is_some()
    }

    /// Forget the record `id`: its entry, its restart lock and (best effort) its file.
    fn forget(&self, jobs: &mut HashMap<JobId, JobEntry>, id: &JobId) {
        jobs.remove(id);
        self.restarts.lock().unwrap().remove(id);
        let _ = std::fs::remove_file(self.jobs_dir.join(format!("{}.json", id.0)));
    }

    /// Remove the session records none of whose captures is left in the burst store
    /// (see [`crate::sessions::SessionStore::sweep`]).
    fn sweep_sessions(&self) {
        let live = self.bursts.list().into_iter().map(|r| r.id).collect();
        self.sessions.sweep(&live);
    }

    /// See [`Node::job_context_merge`].
    fn context_merge(&self, id: &JobId, patch: serde_json::Value) -> Result<(), NodeError> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .get_mut(id)
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        let ctx = &mut entry.record.context;
        match patch {
            serde_json::Value::Object(p) => {
                if !ctx.is_object() {
                    *ctx = serde_json::json!({});
                }
                let obj = ctx.as_object_mut().expect("context is an object");
                for (k, v) in p {
                    if v.is_null() {
                        obj.remove(&k);
                    } else {
                        obj.insert(k, v);
                    }
                }
            }
            other => *ctx = other,
        }
        persist(&self.jobs_dir, &entry.record)
    }

    /// See [`Node::set_held`].
    fn set_held(&self, id: &JobId, held: Option<Hold>) -> Result<(), NodeError> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .get_mut(id)
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        if entry.record.held == held {
            return Ok(());
        }
        entry
            .held
            .store(held.is_some(), std::sync::atomic::Ordering::SeqCst);
        entry.record.held = held;
        persist(&self.jobs_dir, &entry.record)
    }

    /// The held flag of the job `id` ([`JobEntry::held`]), for a job attached to it;
    /// `None` for a job the node does not know.
    fn held_flag(&self, id: &JobId) -> Option<Arc<AtomicBool>> {
        self.jobs.lock().unwrap().get(id).map(|e| e.held.clone())
    }

    /// Put the job `id` in the Send to group `group` (its record's `group`) and persist
    /// the record. Called under the job's source's gate, once a sibling beside it has
    /// launched (see [`Node::set_group`]). A write that fails is also recorded in
    /// `persist_errors`: the group holds in memory, and the record's next write keeps it.
    /// A job no longer `Running` (`job_stop` takes no gate, so it may have stopped while
    /// the sibling launched) is left as it is: a stopped record gains no group.
    fn set_group(&self, id: &JobId, group: &JobId) -> Result<(), NodeError> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .get_mut(id)
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        if entry.record.state != JobState::Running {
            return Ok(());
        }
        entry.record.group = Some(group.clone());
        persist(&self.jobs_dir, &entry.record).inspect_err(|e| {
            self.persist_errors
                .lock()
                .unwrap()
                .push(format!("job {}: group not written: {e}", id.0));
        })
    }

    /// The entry of `job` an attach reads a stream from: a run that is live and not held
    /// for a relaunch. `InputNotRunning` for a job that does not run in this node (a
    /// record loaded without resume does not); `Other` while its run is held for a
    /// relaunch ([`JobEntry::relaunch`]), as it is in a `graph_put` restart's launch
    /// window: the restart has stopped the run and its streams are unregistered, so an
    /// attach there would read a stream nothing registers and end `Stopped` with nothing
    /// said.
    fn live_input<'a>(
        jobs: &'a HashMap<JobId, JobEntry>,
        job: &JobId,
    ) -> Result<&'a JobEntry, NodeError> {
        let entry = jobs
            .get(job)
            .filter(|e| e.record.state == JobState::Running && e.cancel.is_some())
            .ok_or_else(|| NodeError::InputNotRunning(job.clone()))?;
        if entry.relaunch {
            return Err(NodeError::Other(format!(
                "job {} is restarting: attach again when it is running",
                job.0
            )));
        }
        Ok(entry)
    }

    /// The audio stream an attached job reads from `job`: with `stream` (a voice's role)
    /// the output of that voice, else the job's main stream, the last audio output stream
    /// with no role in its graph order (an audio edge between two of its stages does not
    /// count). `InputNotRunning` unless `job` runs in this node (a record loaded without
    /// resume does not), `NoVoice` for a role that is none of its voices (naming those it
    /// has), `NoAudioStream` when it outputs no main audio.
    fn audio_stream(&self, job: &JobId, stream: Option<&str>) -> Result<StreamId, NodeError> {
        let jobs = self.jobs.lock().unwrap();
        let entry = Self::live_input(&jobs, job)?;
        let Some(role) = stream else {
            return last_audio(&entry.outputs).ok_or_else(|| NodeError::NoAudioStream(job.clone()));
        };
        entry
            .outputs
            .iter()
            .find(|o| o.kind == StreamKind::Audio && o.voice && o.role == Some(role))
            .map(|o| o.id.clone())
            .ok_or_else(|| NodeError::NoVoice {
                job: job.clone(),
                role: role.to_string(),
                voices: voices(&entry.outputs)
                    .into_iter()
                    .map(String::from)
                    .collect(),
            })
    }

    /// The channel stream a rider reads from `job`: the stream leaving its graph's root
    /// `channel` node in its current run ([`JobEntry::channel`]). `InputNotRunning` as
    /// [`Inner::audio_stream`], `NoChannelStream` when its graph has no root channel (or
    /// its channel is between runs).
    fn channel_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        let jobs = self.jobs.lock().unwrap();
        let entry = Self::live_input(&jobs, job)?;
        entry
            .channel
            .clone()
            .ok_or_else(|| NodeError::NoChannelStream(job.clone()))
    }

    fn transport_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        let jobs = self.jobs.lock().unwrap();
        let e = jobs
            .get(job)
            .ok_or_else(|| NodeError::UnknownJob(job.clone()))?;
        if e.record.state != JobState::Running {
            return Err(NodeError::InputNotRunning(job.clone()));
        }
        e.outputs
            .iter()
            .rev()
            .find(|o| o.kind == StreamKind::Ts)
            .map(|o| o.id.clone())
            .ok_or_else(|| NodeError::Other(format!("job {} has no transport stream", job.0)))
    }

    /// The packet stream an attached job reads from `job`: its last packet output stream
    /// in graph order. `InputNotRunning` as [`Inner::audio_stream`], `NoPacketStream`
    /// when it outputs no packets, naming the handlers of its mode that would give them
    /// when its own handler does not ([`Inner::who_gives_packets`]).
    fn packet_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        let jobs = self.jobs.lock().unwrap();
        let entry = Self::live_input(&jobs, job)?;
        entry
            .outputs
            .iter()
            .rev()
            .find(|o| o.kind == StreamKind::Packet)
            .map(|o| o.id.clone())
            .ok_or_else(|| {
                NodeError::NoPacketStream(job.clone(), self.who_gives_packets(&entry.record))
            })
    }

    /// Why `rec`'s job gives no packets when another ready handler of its mode would:
    /// `handler <its handler> outputs none (<the others' ids, comma separated> do[es])`;
    /// `None` when no other handler gives them (or its kind has no mode row).
    fn who_gives_packets(&self, rec: &JobRecord) -> Option<String> {
        let modes = self.modes();
        let m = self
            .expandable_kind(&rec.kind)?
            .loaded_mode(&modes)
            .ok()
            .flatten()?;
        let runs = rec.handler.clone().unwrap_or_else(|| m.own_handler());
        let others: Vec<&str> = m
            .handlers
            .iter()
            .filter(|h| h.id != runs && h.state == ModeState::Ready)
            .filter(|h| h.outputs.contains(&StreamKind::Packet))
            .map(|h| h.id.as_str())
            .collect();
        let verb = match others.len() {
            0 => return None,
            1 => "does",
            _ => "do",
        };
        Some(format!(
            "handler {runs} outputs none ({} {verb})",
            others.join(", ")
        ))
    }

    /// What a `mix` stage of the job `except` may read: the audio output of every job
    /// with a live run that is [`mixable`]. A run that ended is not listed, so the stage
    /// never holds a closed stream with no replacement.
    pub(super) fn mix_inputs(&self, except: &JobId) -> Vec<MixInput> {
        let jobs = self.jobs.lock().unwrap();
        jobs.values()
            .filter(|e| {
                e.record.state == JobState::Running
                    && e.cancel.is_some()
                    && mixable(&e.record)
                    && &e.record.id != except
            })
            .filter_map(|e| {
                Some(MixInput {
                    job: e.record.id.clone(),
                    stream: last_audio(&e.outputs)?,
                    source: e.record.source.clone(),
                    center_hz: e.record.tuning.center_hz.0,
                })
            })
            .collect()
    }

    /// The bin rate of `source`'s bank for the capture `band` (made now if
    /// the band is new), or `None` when that band gets no bank. The job about
    /// to start or be expanded counts as one channel job (see [`BANK_MIN_CHANNELS`]),
    /// whatever its kind and also when it is a retune or follow of a job already
    /// counted as running: a capture one job short of the count can get its bank a
    /// job early, which costs nothing.
    fn bank_bin_rate(&self, source: &SourceId, band: Tuning) -> Option<u64> {
        self.sync_bank_adding(source, band, Some(1))
            .map(|b| 2 * b.bin_hz())
    }

    /// [`Inner::bank_bin_rate`] for the launch of `job` at `tuning`. A job relaunched in
    /// place, or marked for a capture move ([`JobEntry::relaunch`],
    /// [`JobEntry::move_mark`]), runs and is not counted again, and the count is the
    /// running channel jobs whose band `band` holds (this one at `tuning`), as
    /// [`Inner::decide_bank`] counts at the tune: a move's relaunches never make a bank
    /// its decision declined.
    pub(super) fn relaunch_bin_rate(
        &self,
        job: &JobId,
        tuning: Tuning,
        source: &SourceId,
        band: Tuning,
    ) -> Option<u64> {
        let marked =
            self.jobs.lock().unwrap().get(job).is_some_and(|e| {
                (e.relaunch || e.move_mark) && e.record.state == JobState::Running
            });
        if !marked {
            return self.bank_bin_rate(source, band);
        }
        let narrow = band.bandwidth_hz.0 < PFB_MIN_RATE_HZ;
        let moving = (std::slice::from_ref(job), tuning);
        let channels = narrow.then(|| self.channel_jobs(source, Some(band), Some(moving)));
        self.sync_bank_moved(source, band, channels, None, None)
            .map(|b| 2 * b.bin_hz())
    }

    /// The bin rate of `source`'s bank for the capture `band` a tune has just moved it to,
    /// decided there once: a band under [`PFB_MIN_RATE_HZ`] gets a bank when the running
    /// channel jobs whose band it holds reach [`BANK_MIN_CHANNELS`] (the holders marked
    /// for their relaunch run still; the jobs `moving` counted at the band they move
    /// to), a wider one as always. A slot already kept for `band` with a bank stays.
    pub(super) fn decide_bank(
        &self,
        source: &SourceId,
        band: Tuning,
        moving: Option<(&[JobId], Tuning)>,
    ) -> Option<u64> {
        let narrow = band.bandwidth_hz.0 < PFB_MIN_RATE_HZ;
        let channels = narrow.then(|| self.channel_jobs(source, Some(band), moving));
        self.sync_bank_moved(source, band, channels, None, None)
            .map(|b| 2 * b.bin_hz())
    }

    /// The running jobs on `source` whose graph has a `channel` node; with `within`, only
    /// those whose band that capture holds, the jobs of `moving` taken at its band.
    fn channel_jobs(
        &self,
        source: &SourceId,
        within: Option<Tuning>,
        moving: Option<(&[JobId], Tuning)>,
    ) -> usize {
        let edges = |t: &Tuning| {
            let half = t.bandwidth_hz.0 / 2;
            (t.center_hz.0.saturating_sub(half), t.center_hz.0 + half)
        };
        let holds = |job: &Tuning| {
            within.is_none_or(|c| {
                let ((jl, jh), (cl, ch)) = (edges(job), edges(&c));
                cl <= jl && jh <= ch
            })
        };
        self.jobs
            .lock()
            .unwrap()
            .values()
            .filter(|e| &e.record.source == source && e.record.state == JobState::Running)
            .filter(|e| {
                let tuning = match moving {
                    Some((ids, to)) if ids.contains(&e.record.id) => to,
                    _ => e.record.tuning,
                };
                has_channel(&e.record.graph) && holds(&tuning)
            })
            .count()
    }

    /// `source`'s bank for the capture `band`: the kept one when it was made
    /// for that band, else a new one from the factory replacing it. Without a factory
    /// nothing is kept. See [`Inner::sync_bank_adding`]; this one never makes a bank
    /// for a band under [`PFB_MIN_RATE_HZ`] (the feed calls it, through
    /// [`Inner::feed_sync_bank`], for every block).
    fn sync_bank(&self, source: &SourceId, band: Tuning) -> Option<Arc<dyn ChannelBank>> {
        self.sync_bank_adding(source, band, None)
    }

    /// As [`Inner::sync_bank`], but with `adding` (`Some(n)`: `n` channel jobs about to
    /// start on the band) a band under [`PFB_MIN_RATE_HZ`] gets a bank once those and
    /// the channel jobs running on `source` reach [`BANK_MIN_CHANNELS`], replacing a
    /// kept slot without one. A band at or over the floor gets one as before.
    /// While a scan holds the source (a time-shared lease) the band changes
    /// every step and nothing can subscribe, so no bank is made or replaced:
    /// the first block after the scan makes the one for the band it left.
    fn sync_bank_adding(
        &self,
        source: &SourceId,
        band: Tuning,
        adding: Option<usize>,
    ) -> Option<Arc<dyn ChannelBank>> {
        // Counted before the banks' lock is taken, so the jobs' lock is never under it.
        let narrow = band.bandwidth_hz.0 < PFB_MIN_RATE_HZ;
        let channels = adding
            .filter(|_| narrow)
            .map(|n| n + self.channel_jobs(source, None, None));
        self.sync_bank_moved(source, band, channels, None, None)
    }

    /// The bank a block of `band` from `source`'s feed goes to: as [`Inner::sync_bank`],
    /// but a block stamped with another band than the port's capture now, while the
    /// kept slot was made for that capture, goes to no bank and leaves the slot. Such a
    /// block was sent before a retune and queued behind it; replacing the slot for it
    /// would drop the bank the capture's jobs read, or a narrow capture's bank made
    /// ahead of its channels (which the feed never makes again).
    ///
    /// The slot's generation is read first, then the port's band, and the generation is
    /// compared again under the banks' lock: a slot made in between (a retune, then the
    /// launch that makes the slot for the new capture) fails the check, so the block
    /// goes to no bank and that slot stays. Read the other way round, a retune and a
    /// slot made between the two reads would pass it.
    fn feed_sync_bank(&self, source: &SourceId, band: Tuning) -> Option<Arc<dyn ChannelBank>> {
        let seen = self.banks.lock().unwrap().get(source).map(|s| s.generation);
        // Read before the banks' lock is taken, so the ports' lock is never under it.
        let capture = self
            .ports
            .read()
            .unwrap()
            .get(source)
            .and_then(|p| p.current());
        let moved_to = capture.filter(|c| *c != band);
        self.sync_bank_moved(source, band, None, moved_to, Some(seen))
    }

    /// [`Inner::sync_bank_adding`] with `channels` the channel jobs counted for a band
    /// under [`PFB_MIN_RATE_HZ`] (those running and about to start), where `moved_to` is
    /// the port's capture when it is not `band`: a slot kept for it is left, and no bank
    /// is given. With `seen` (the feed's: the generation of the slot it read, `None` for
    /// no slot) a slot of another generation, or none where one was read, is left too,
    /// and no bank is given.
    fn sync_bank_moved(
        &self,
        source: &SourceId,
        band: Tuning,
        channels: Option<usize>,
        moved_to: Option<Tuning>,
        seen: Option<Option<u64>>,
    ) -> Option<Arc<dyn ChannelBank>> {
        let wide = band.bandwidth_hz.0 >= PFB_MIN_RATE_HZ;
        let enough = !wide && channels.is_some_and(|n| n >= BANK_MIN_CHANNELS);
        let mut banks = self.banks.lock().unwrap();
        if seen.is_some_and(|g| g != banks.get(source).map(|s| s.generation)) {
            return None;
        }
        if let Some(slot) = banks.get(source) {
            if slot.band == band && (slot.bank.is_some() || !enough) {
                return slot.bank.clone();
            }
            if moved_to.is_some_and(|c| c == slot.band) {
                return None;
            }
        }
        if self.leases.time_shared(source) {
            return None;
        }
        let factory = self.bank_factory.read().unwrap().clone()?;
        let bank = (wide || enough)
            .then(|| factory.make(band.bandwidth_hz, band.center_hz))
            .flatten();
        banks.insert(
            source.clone(),
            BankSlot {
                band,
                bank: bank.clone(),
                generation: self
                    .bank_generations
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1,
            },
        );
        bank
    }
}

/// The note a `packets` record left running by the last node carries once `open` stops it.
const PACKETS_NO_RESUME_NOTE: &str = "packet capture does not resume: attach again";

/// The note a replay record left running by the last node carries once `open` stops it.
pub(crate) const REPLAY_NO_RESUME_NOTE: &str = "a replay does not resume: run it again";

/// The note a `choose` record left running by the last node carries once `open` stops it.
const CHOOSE_NO_RESUME_NOTE: &str = "a choose does not resume: ask again";

/// A `packets` attachment, a replay and a `choose` do not resume across a restart: each
/// such record that was `Running` is set `Stopped` with [`PACKETS_NO_RESUME_NOTE`],
/// [`REPLAY_NO_RESUME_NOTE`] or [`CHOOSE_NO_RESUME_NOTE`] as its context's `note` (the
/// rest of its context kept: a capture's `capture`, `packets` and `bytes`, a replay's
/// `replay`, a choose's `choose`) and persisted, so `open` loads it as it is; a packet
/// capture's file stays in the packet store, closed.
fn stop_unresumable(dir: &Path, records: &mut [JobRecord]) -> Result<(), NodeError> {
    for rec in records.iter_mut().filter(|r| r.state == JobState::Running) {
        // A run its program ended (`ends`), caught by the node's shutdown inside its
        // final sweep: the run's end is noted in the context before the sweep starts,
        // the record's terminal state written only after the stage ends, so the
        // shutdown between the two leaves the record `Running` with its run already
        // over. It is stopped as the run ended it, its note kept, never resumed into a
        // second run of a program that finished.
        if rec.context["ended"] == "the program finished" {
            rec.state = JobState::Stopped;
            persist(dir, rec)?;
            continue;
        }
        let note = if rec.kind == JobKind::Packets.name() {
            PACKETS_NO_RESUME_NOTE
        } else if rec.replay.is_some() {
            REPLAY_NO_RESUME_NOTE
        } else if rec.kind == JobKind::Choose.name() && !rec.transient {
            // A transient one is the owner's to forget (above), never stopped here.
            CHOOSE_NO_RESUME_NOTE
        } else {
            continue;
        };
        rec.state = JobState::Stopped;
        match rec.context.as_object_mut() {
            Some(m) => {
                m.insert("note".into(), note.into());
            }
            None => rec.context = serde_json::json!({ "note": note }),
        }
        persist(dir, rec)?;
    }
    Ok(())
}

/// The capture a source's resumable rigid records shared: the widest one's band
/// when it contains the others (the capture it tuned), else the band bounding them
/// all when the port can capture it (no wider than `max_bandwidth_hz`, its centre in
/// the tune range), else an elastic record's band that contains them all. `None`:
/// no rigid record, or no such band (each launch then tunes as before).
fn resume_capture(
    caps: &Capabilities,
    rigid: &[Tuning],
    elastic: impl IntoIterator<Item = Tuning>,
) -> Option<Tuning> {
    let edges = |t: &Tuning| {
        let half = t.bandwidth_hz.0 / 2;
        (
            t.center_hz.0.saturating_sub(half),
            t.center_hz.0.saturating_add(half),
        )
    };
    let contains = |outer: &Tuning| {
        let (ol, oh) = edges(outer);
        rigid.iter().all(|t| {
            let (l, h) = edges(t);
            l >= ol && h <= oh
        })
    };
    let widest = rigid.iter().max_by_key(|t| t.bandwidth_hz.0)?;
    if contains(widest) {
        return Some(*widest);
    }
    let lo = rigid.iter().map(|t| edges(t).0).min()?;
    let hi = rigid.iter().map(|t| edges(t).1).max()?;
    let bounding = Tuning {
        center_hz: Hz(lo + (hi - lo) / 2),
        bandwidth_hz: Hz(hi - lo),
    };
    let tunable =
        (caps.tune_min_hz.value().0..=caps.tune_max_hz.value().0).contains(&bounding.center_hz.0);
    if tunable && bounding.bandwidth_hz.0 <= caps.max_bandwidth_hz.value().0 {
        return Some(bounding);
    }
    elastic.into_iter().find(|t| contains(t))
}

/// Whether a job in `state` has ended: stopped or failed.
pub(crate) fn job_ended(state: &JobState) -> bool {
    matches!(state, JobState::Stopped | JobState::Failed { .. })
}

/// A job's failure caused by its source's port, `source <id>: <error>`: the reason every
/// fault-caused failure carries (a stage that saw the fault, a launch whose tune the port
/// refused), so the node's recovery of the source can find the jobs it should relaunch.
pub(crate) fn source_fault_reason(source: &SourceId, e: &dyn std::fmt::Display) -> String {
    format!("source {}: {e}", source.0)
}

impl NodeError {
    /// A lease request's failure on `source`: a tune the port refused reads as the
    /// source's failure ([`NodeError::SourcePort`], `source <id>: <error>`), as a job
    /// that failed on the faulted source does; a conflict stays a conflict.
    pub(crate) fn of_lease(source: &SourceId, e: LeaseError) -> Self {
        match e {
            LeaseError::Port(p) => NodeError::SourcePort(source.clone(), p),
            e => NodeError::Lease(e),
        }
    }
}

/// A port's refusal of a setting (a gain, an input) as the node reports it: an
/// `Unsupported` text verbatim (it names the source and the range, or the options), an
/// I/O failure as `Io`.
fn gain_error(e: PortError) -> NodeError {
    match e {
        PortError::Unsupported(m) => NodeError::Other(m),
        PortError::Io(m) => NodeError::Io(m),
        e => NodeError::Other(e.to_string()),
    }
}

/// Dropping the node cancels its tasks without touching persisted state, so
/// `Running` jobs resume on the next `open`.
pub struct Node {
    inner: Arc<Inner>,
    load_errors: Vec<String>,
    /// How many of `load_errors` (the first) are job-record files.
    job_load_errors: usize,
    /// Whether dropping this shuts the node down: the `Node` [`Node::open`] made, not a
    /// [`Node::handle`].
    owner: bool,
}

impl Drop for Node {
    fn drop(&mut self) {
        if self.owner {
            self.inner.shutdown.cancel();
        }
    }
}

impl Node {
    /// Begin the node's shutdown now, as dropping the owning `Node` does: every job's run
    /// ends, and its record keeps the state that resumes it on the next `open`. Call it as
    /// soon as the process is told to stop (`serve` does at its signal), before anything
    /// else winds down: a `systemctl stop` signals the whole unit at once, so a source's
    /// worker may die while the node is still draining, and a job that ends after this
    /// call does not record that death as its failure. A job that failed before keeps its
    /// `Failed` record. While the server drains after this call, a job that ended still
    /// reads `running` in `job_list`, and a `job_start` is recorded and runs only at the
    /// next start. Idempotent; works on any handle.
    pub fn begin_shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    /// Shut the node down and wait for every job's run-end work: [`Node::begin_shutdown`],
    /// then wait until each job's supervisor has written what its run leaves (the station
    /// counts not yet written, among others), at most [`SHUTDOWN_RUN_END_MS`] in all. A
    /// supervisor still running then is abandoned, its job named in one log line, and its
    /// job's record keeps the state that resumes it, as after any shutdown. Returns the
    /// abandoned jobs' ids. `serve` calls this before it returns; dropping the owning `Node`
    /// only begins the shutdown. Works on any handle.
    pub async fn shutdown(&self) -> Vec<JobId> {
        self.begin_shutdown();
        let mut ends = self.inner.run_ends.subscribe();
        let bound = std::time::Duration::from_millis(SHUTDOWN_RUN_END_MS);
        if let Ok(Ok(_)) = tokio::time::timeout(bound, ends.wait_for(BTreeMap::is_empty)).await {
            return Vec::new();
        }
        let mut left: Vec<JobId> = ends.borrow().values().cloned().collect();
        left.sort_by(|a, b| a.0.cmp(&b.0));
        left.dedup();
        if !left.is_empty() {
            let ids: Vec<&str> = left.iter().map(|id| id.0.as_str()).collect();
            eprintln!(
                "zeta: shutdown: abandoned after {SHUTDOWN_RUN_END_MS} ms, their run-end work unfinished: job {}",
                ids.join(", ")
            );
        }
        left
    }
}

/// The lease [`Node::hold_band`] took, under an id that is no job: released when
/// this is dropped, whether the caller lets it go on its normal path or its future
/// is dropped between hold and release (a timed-out or disconnected request), so
/// the lease never outlives the request. The release takes no gate and tunes
/// nothing (`LeaseManager::release`).
pub(crate) struct BandHold<'a> {
    node: &'a Node,
    id: JobId,
}

impl Drop for BandHold<'_> {
    fn drop(&mut self) {
        self.node.inner.leases.release(&self.id);
    }
}

impl Node {
    /// Open the node on `cfg.state_dir`, attach `ports`, and, when
    /// `cfg.resume`, resume every `Running` job and every job that `Failed`
    /// because its source was absent and is now attached (same id, context
    /// and creation time): one whose source is absent or cannot be resumed is
    /// kept as `Failed`. A source's capture is restored first (the band its
    /// rigid jobs shared, see [`resume_capture`]), then its jobs resume, a scan
    /// first of all, then widest band first (ties oldest first); one that
    /// still does not fit fails with the `conflict` reason. Elastic jobs
    /// resume after every rigid one and join the capture they left. Attached jobs
    /// resume after every job on the radio, so their input runs first; one
    /// whose input does not run is kept as `Failed` with `input job <id> not
    /// running`, and one that failed that way resumes once its input runs. A
    /// `packets` attachment never resumes: one left `Running` is set `Stopped` with
    /// the note `packet capture does not resume: attach again`; its input resumes as any
    /// job does. Nor does a replay: one left `Running` is set `Stopped` with the note
    /// `a replay does not resume: run it again`; nor a `choose`: `a choose does not
    /// resume: ask again`, the records it owns (its live trials) forgotten (see
    /// [`stop_unresumable`]).
    /// Without `cfg.resume` every record is loaded as persisted, untouched.
    /// Either way, before any of that, each attached source pinned in its record
    /// (`state_dir/sources`) is held at its pin (see [`Node::source_pin`]), so a
    /// one-shot node honours the pins too.
    /// `open` itself fails only on
    /// state-directory I/O and on two ports sharing a source id
    /// (`DuplicateSource`).
    pub async fn open(
        cfg: NodeConfig,
        registry: StageRegistry,
        ports: Vec<Arc<dyn Port>>,
    ) -> Result<Self, NodeError> {
        Self::open_with_modes(cfg, registry, ports, None).await
    }

    /// [`Node::open`] with the mode registry `modes` already loaded (and its program rows
    /// probed) by the caller; `None` loads it from `cfg.modes_dir` against `registry`, as
    /// `open` does.
    pub async fn open_with_modes(
        cfg: NodeConfig,
        registry: StageRegistry,
        ports: Vec<Arc<dyn Port>>,
        modes: Option<Arc<ModeRegistry>>,
    ) -> Result<Self, NodeError> {
        let handle = modes.map(ModesHandle::from).unwrap_or_default();
        Self::open_with_handle(cfg, registry, ports, handle).await
    }

    /// [`Node::open`] on the registry `modes` holds (the handle the caller's stages
    /// read the rows through, so a [`Node::reload_modes`] reaches them too); an empty
    /// handle is filled from `cfg.modes_dir` against `registry`, as `open` does. Either
    /// way, each handler file whose handlers are not probed yet has its program looked up
    /// ([`crate::modes::handlers::probe_handler_files`], which runs nothing unless the
    /// file names a least version: then the program found, once, to ask it), and so has
    /// each program row with a least version not probed yet
    /// ([`crate::modes::handlers::probe_row_versions`]), so a missing or too old one is
    /// `unavailable` on every node.
    pub async fn open_with_handle(
        cfg: NodeConfig,
        registry: StageRegistry,
        ports: Vec<Arc<dyn Port>>,
        modes: ModesHandle,
    ) -> Result<Self, NodeError> {
        let jobs_dir = cfg.state_dir.join("jobs");
        std::fs::create_dir_all(&jobs_dir).map_err(io)?;
        let (mut records, mut load_errors) = load(&jobs_dir)?;
        let job_load_errors = load_errors.len();
        // A transient job is never resumed nor kept: a record left by the last node goes,
        // with the records it owns (a live trial). Nor does a `choose` resume (its record
        // is stopped below, `stop_unresumable`), and the records it owns go as well. Only
        // the node that owns the state and resumes touches it: a read-only one-shot
        // beside a running `serve` must not delete a live job's file.
        if cfg.owns_state_dir && cfg.resume {
            let gone: std::collections::HashSet<JobId> = records
                .iter()
                .filter(|r| r.transient)
                .map(|r| r.id.clone())
                .collect();
            let chooses: std::collections::HashSet<JobId> = records
                .iter()
                .filter(|r| r.kind == JobKind::Choose.name())
                .map(|r| r.id.clone())
                .collect();
            records.retain(|r| {
                let owned_by = |set: &std::collections::HashSet<JobId>| {
                    r.owner.as_ref().is_some_and(|o| set.contains(o))
                };
                let keep = !r.transient && !owned_by(&gone) && !owned_by(&chooses);
                if !keep {
                    let _ = std::fs::remove_file(jobs_dir.join(format!("{}.json", r.id.0)));
                }
                keep
            });
        }
        if cfg.resume {
            stop_unresumable(&jobs_dir, &mut records)?;
        }
        let (station, station_error) = crate::station::load(&cfg.state_dir);
        load_errors.extend(station_error);
        let (handler_policy, policy_error) = load_handler_policy(&cfg.state_dir);
        load_errors.extend(policy_error);
        let (choice_policy, choice_error) = load_choice_policy(&cfg.state_dir);
        load_errors.extend(choice_error);
        let sources_dir = cfg.state_dir.join("sources");
        let (source_records, source_errors) = load_sources(&sources_dir);
        load_errors.extend(source_errors);
        let resume = cfg.resume;
        // Only the state dir's owner opens the store to write it; a one-shot beside serve
        // reads it (its index is neither rewritten nor moved aside).
        let bursts = if cfg.owns_state_dir {
            crate::bursts::BurstStore::open_in(
                &cfg.state_dir,
                cfg.bursts_dir.as_deref(),
                cfg.burst_policy,
            )
            .map_err(io)?
        } else {
            crate::bursts::BurstStore::open_read_only(&cfg.state_dir, cfg.burst_policy)
        };
        if cfg.burst_policy.expire_at_open {
            bursts.expire();
        }
        // No `choose` survives a restart, so its trial slices' pins go; only the node that
        // owns the state and resumes writes the index (as the transient records above).
        if cfg.owns_state_dir
            && cfg.resume
            && let Err(e) = bursts.unpin_trials()
        {
            eprintln!("zeta: bursts: trial slices left pinned: {e}");
        }
        // Only the state dir's owner recovers the store; a one-shot beside serve reads it.
        // The store keeps its own byte budget, and the burst store's `keep_days`.
        let packet_policy = crate::packets::packet_policy(cfg.burst_policy);
        let packets = if cfg.owns_state_dir {
            crate::packets::PacketStore::open(&cfg.state_dir, packet_policy).map_err(io)?
        } else {
            crate::packets::PacketStore::open_read_only(&cfg.state_dir, packet_policy)
        };
        if cfg.burst_policy.expire_at_open {
            packets.expire();
        }
        // The artefact store (a program's written files) beside it, with its own byte
        // budget (`--artefacts-keep-bytes`) and the same rules of ownership.
        let artefact_policy = crate::artefacts::artefact_policy(cfg.burst_policy);
        let artefacts = if cfg.owns_state_dir {
            crate::artefacts::ArtefactStore::open(&cfg.state_dir, artefact_policy).map_err(io)?
        } else {
            crate::artefacts::ArtefactStore::open_read_only(&cfg.state_dir, artefact_policy)
        };
        if cfg.burst_policy.artefacts_expire_at_open {
            artefacts.expire();
        }
        let signatures = crate::signatures::SignatureStore::open(&cfg.state_dir).map_err(io)?;
        load_errors.extend(signatures.load_errors().iter().cloned());
        // Every node lists and scores its accepted signatures.
        let learned_knowledge: Arc<dyn KnowledgeProvider> =
            Arc::new(crate::learned::LearnedKnowledge(signatures.clone()));
        let mut classifiers = ClassifierSet::default();
        classifiers.register(Arc::new(crate::learned::LearnedClassifier(
            signatures.clone(),
        )));
        let sessions = crate::sessions::SessionStore::open(&cfg.state_dir).map_err(io)?;
        // Only a serving node removes session records (as the transient records above);
        // a one-shot reads them. A session goes with its captures, or when it holds
        // nothing and ended more than a day ago.
        if cfg.owns_state_dir && cfg.resume {
            sessions.sweep(&bursts.list().into_iter().map(|r| r.id).collect());
            let records = signatures.list(None);
            let ids = records.iter().map(|r| r.id.clone()).collect();
            let jobs = records
                .iter()
                .flat_map(|r| r.provenance.jobs.iter().map(|j| j.0.clone()))
                .collect();
            let swept = sessions.sweep_idle(now().0, &ids, &jobs);
            if !swept.is_empty() {
                eprintln!(
                    "zeta: sessions: swept {} that held nothing for over a day",
                    swept.len()
                );
            }
        }
        if modes.get().is_none() {
            modes.set(Arc::new(ModeRegistry::load_with(
                &registry,
                cfg.modes_dir.as_deref(),
                cfg.handlers_dir.as_deref(),
            )));
        }
        // Every node looks up its handler files' programs (running one only to ask the
        // version its file names, at most `VERSION_TIMEOUT` each), so a handler whose
        // program is missing or too old is `unavailable` rather than picked and failed
        // at launch; likewise a program row with a least version. A registry the caller
        // already probed (the `zeta` crate's, whose report lines it prints) is left as it
        // is; this one's lines (one per file or row probed, none when nothing changed)
        // are not printed.
        if let Some(reg) = modes.get() {
            let mut probed = (*reg).clone();
            let mut lines = crate::modes::handlers::probe_row_versions(&mut probed);
            lines.extend(crate::modes::handlers::probe_handler_files(&mut probed));
            if !lines.is_empty() {
                modes.set(Arc::new(probed));
            }
        }
        // The stamp first: a file written while the sets load differs from it at the
        // next read, and is loaded then.
        let sets_stamp = crate::sets::DirStamp::of(cfg.sets_dir.as_deref());
        let sets = Arc::new(crate::sets::SetRegistry::load(
            &modes.get().unwrap_or_default(),
            &registry,
            cfg.sets_dir.as_deref(),
        ));
        // The running sets' instances: an unreadable file is a persist error, never a
        // failure to open.
        let instances_dir = cfg.state_dir.join(SET_INSTANCES_DIR);
        let (instances, instance_errors) = load_instances(&instances_dir);
        let set_instances = instances.into_iter().map(|i| (i.set.clone(), i)).collect();
        let bus = Arc::new(StreamBus::new(BUS_CAPACITY));
        // Registered before jobs resume; their internal applies bypass
        // `Node::apply` and are never logged.
        let t = now();
        let ops_stream = bus.register(
            StreamKind::Event,
            node_provenance(Span {
                start_ns: t,
                end_ns: t,
            }),
        );
        // The replays' one feed, open before any replay starts. Its `events.log` tee
        // (below) writes its lines marked `replay`, which readers of the log take as not
        // live: `events tail` leaves them out unless asked.
        bus.register_feed(&SourceId(REPLAY_SOURCE.into()));
        let mut node = Node {
            inner: Arc::new(Inner {
                state_dir: cfg.state_dir.clone(),
                station: Mutex::new(station),
                handler_policy: Mutex::new(handler_policy),
                choice_policy: Mutex::new(choice_policy),
                jobs_dir,
                sources_dir,
                sources: Mutex::new(source_records),
                ring_seconds: cfg.ring_seconds,
                ring_budget_bytes: cfg.ring_budget_bytes,
                scan_dwell_ms: cfg.scan_dwell_ms,
                sweep_start_timeout: Mutex::new(std::time::Duration::from_millis(
                    crate::ops::SWEEP_START_TIMEOUT_MS,
                )),
                source_positions: cfg.source_positions,
                backends: cfg.backends,
                registry,
                modes,
                modes_dir: cfg.modes_dir.clone(),
                handlers_dir: cfg.handlers_dir.clone(),
                reloading: Mutex::new(()),
                sets: Mutex::new((sets_stamp, sets)),
                sets_dir: cfg.sets_dir.clone(),
                instances_dir,
                set_instances: Mutex::new(set_instances),
                set_gate: tokio::sync::Mutex::new(()),
                themes: RwLock::new(Arc::new(crate::themes::ThemeRegistry::load(None))),
                host_probe: RwLock::new(None),
                bursts,
                packets,
                artefacts,
                signatures,
                sessions,
                proposing: Mutex::new(()),
                leases: LeaseManager::new(),
                bus,
                ports: RwLock::new(HashMap::new()),
                rings: Mutex::new(HashMap::new()),
                ring_ticks: Mutex::new(HashMap::new()),
                bank_factory: RwLock::new(cfg.bank_factory),
                banks: Mutex::new(HashMap::new()),
                bank_generations: std::sync::atomic::AtomicU64::new(0),
                jobs: Mutex::new(HashMap::new()),
                knowledge: RwLock::new(vec![learned_knowledge]),
                classifiers: RwLock::new(classifiers),
                cutter: RwLock::new(None),
                persist_errors: Mutex::new(instance_errors),
                signature_gate: Mutex::new(()),
                ops_log: jsonlog::JsonLog::new(cfg.state_dir.join("ops.log")),
                transcripts_log: jsonlog::JsonLog::new(cfg.state_dir.join("transcripts.log")),
                events_log: jsonlog::JsonLog::with_max_bytes(
                    cfg.state_dir.join("events.log"),
                    jsonlog::EVENTS_MAX_BYTES,
                ),
                log_failed: Default::default(),
                tees: Arc::default(),
                stages: Arc::default(),
                runs: std::sync::atomic::AtomicU64::new(0),
                relaunching: tokio::sync::Mutex::new(()),
                mix_gate: tokio::sync::Mutex::new(()),
                replay_gate: tokio::sync::Mutex::new(()),
                attach_gate: tokio::sync::Mutex::new(()),
                shutdown: CancellationToken::new(),
                run_ends: Arc::new(tokio::sync::watch::Sender::new(BTreeMap::new())),
                run_end_keys: std::sync::atomic::AtomicU64::new(0),
                ops_stream,
                verdicts: Mutex::new(HashMap::new()),
                ending: Arc::new(Mutex::new(HashMap::new())),
                choosing: choose::Choosing::default(),
                captured: Mutex::new(HashMap::new()),
                episodes: Mutex::new(HashMap::new()),
                restarts: Mutex::new(HashMap::new()),
                unwatched_heals: Mutex::new(Some(Vec::new())),
                resuming: Mutex::new(HashMap::new()),
                #[cfg(feature = "test-fixtures")]
                stop_bound_override_ms: std::sync::atomic::AtomicU64::new(0),
                #[cfg(feature = "test-fixtures")]
                pause_key: PAUSE_KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            }),
            load_errors,
            job_load_errors,
            owner: true,
        };
        node.inner.tee_events(&SourceId(REPLAY_SOURCE.into()));
        for port in ports {
            node.add_port(port)?;
        }
        // Inputs, then gains (a gain is set on the channel the source is on), before
        // anything tunes; then pins: each pinned source is held at its band before any
        // record resumes, so the records fit inside it or conflict as they would live.
        node.restore_capture_policies();
        node.restore_inputs().await;
        node.restore_gains().await;
        node.restore_pins().await;
        // The records in resume order (see `Inner::resume_records`); without `resume`
        // none is launched and every one is loaded as persisted.
        let resumed = node
            .inner
            .resume_records(records, None, |inner, rec| resume && inner.resumable(rec))
            .await;
        if let Some(e) = resumed.error {
            return Err(e);
        }
        {
            let mut jobs = node.inner.jobs.lock().unwrap();
            for rec in resumed.skipped {
                let created = rec.created_ns;
                jobs.insert(rec.id.clone(), JobEntry::loaded(rec, created));
            }
        }
        for (holder, port) in resumed.holds {
            node.inner.leases.release(&holder);
            node.inner.leases.idle_if_unheld(port.as_ref()).await;
        }
        // A watch left failed by its source's fault keeps counting its bound from then,
        // and is kept from the prune below while it lists a decoder on another source.
        // Only the node that resumes and owns the state ends what the bound reaches.
        if cfg.owns_state_dir && resume {
            node.inner.bound_failed_watches();
        }
        {
            let mut jobs = node.inner.jobs.lock().unwrap();
            node.inner.prune_history(&mut jobs);
        }
        // The resume is done: the heal watchers start now, so a heal reported during
        // `open` (its counter changed meanwhile) is recovered after the resume, not
        // beside it. A port added later is watched from its `add_port`.
        let unwatched = node.inner.unwatched_heals.lock().unwrap().take();
        for (source, rx) in unwatched.unwrap_or_default() {
            tokio::spawn(recover::watch_healed(node.inner.clone(), source, rx));
        }
        Ok(node)
    }

    /// Give the lease manager each source record's capture policy
    /// ([`Node::source_set_capture`]), before anything tunes.
    fn restore_capture_policies(&self) {
        for (id, r) in self.inner.sources.lock().unwrap().iter() {
            self.inner.leases.set_capture_policy(id, r.capture);
        }
    }

    /// Switch each attached source whose record has an input to it (see
    /// [`Node::source_set_input`]); a refusal (an input the device behind the id no
    /// longer offers) is an entry `source <id>: input: <reason>` in `load_errors`, the
    /// record left on disk as it was.
    async fn restore_inputs(&mut self) {
        let mut inputs: Vec<(SourceId, Input)> = self
            .inner
            .sources
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, r)| r.input.clone().map(|i| (id.clone(), i)))
            .collect();
        inputs.sort_by(|a, b| a.0.0.cmp(&b.0.0));
        for (id, input) in inputs {
            let Some(port) = self.port(&id) else {
                continue;
            };
            if let Err(e) = port.set_input(input).await {
                self.load_errors
                    .push(format!("source {}: input: {}", id.0, gain_error(e)));
            }
        }
    }

    /// Set each attached source whose record has a gain to it (see
    /// [`Node::source_set_gain`]); a refusal is an entry `source <id>: gain:
    /// <reason>` in `load_errors`, the record left on disk as it was.
    async fn restore_gains(&mut self) {
        let mut gains: Vec<(SourceId, Option<f64>)> = self
            .inner
            .sources
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, r)| r.gain.as_ref().map(|g| (id.clone(), g.db)))
            .collect();
        gains.sort_by(|a, b| a.0.0.cmp(&b.0.0));
        for (id, db) in gains {
            let Some(port) = self.port(&id) else {
                continue;
            };
            if let Err(e) = port.set_gain(db).await {
                self.load_errors
                    .push(format!("source {}: gain: {}", id.0, gain_error(e)));
            }
        }
    }

    /// Lease each attached source whose record has a pin at that band (see
    /// [`Node::source_pin`]). A pin that cannot be taken (its tune fails) is an
    /// entry `source <id>: pin <center_hz>/<bandwidth_hz> Hz: <reason>` in
    /// `load_errors`; the record stays on disk as it was.
    async fn restore_pins(&mut self) {
        let mut pins: Vec<(SourceId, Tuning)> = self
            .inner
            .sources
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, r)| r.pin.map(|t| (id.clone(), t)))
            .collect();
        pins.sort_by(|a, b| a.0.0.cmp(&b.0.0));
        for (id, t) in pins {
            let Some(port) = self.port(&id) else {
                continue;
            };
            if let Err(e) = self.inner.leases.pin(port.as_ref(), t).await {
                self.load_errors.push(format!(
                    "source {}: pin {}/{} Hz: {e}",
                    id.0, t.center_hz.0, t.bandwidth_hz.0
                ));
            }
        }
    }

    /// Files in `state_dir/jobs` that could not be read as a `JobRecord`, or
    /// whose record id is not a ULID matching the file name; files in
    /// `state_dir/sources` that could not be read as a [`SourceRecord`]; files in
    /// `state_dir/signatures` that could not be read as a signature record; and the
    /// pins `open` could not restore.
    pub fn load_errors(&self) -> &[String] {
        &self.load_errors
    }

    /// [`Node::load_errors`] split into the job-record files that could not be read
    /// (by file name, or `<file>: format ...`) and the rest (source records, pins
    /// and gains, each entry saying what it is about).
    pub fn load_errors_by_origin(&self) -> (&[String], &[String]) {
        self.load_errors.split_at(self.job_load_errors)
    }

    /// Attach a port and start feeding its blocks into that source's ring and
    /// channel bank (made now for the port's current band, if it has one, and
    /// remade whenever its blocks show a new band). A second port with an
    /// attached source's id is `DuplicateSource`, and one named as the node's own streams
    /// are ([`reserved_source`]) is `Other`. Does not resume jobs. A port that
    /// reports heals ([`Port::healed`], a supervised worker) is watched from now on (a
    /// port `open` attaches, once `open` has resumed the jobs; a heal meanwhile is
    /// recovered then): each heal recovers the source (see [`Inner::recover_source`]); one that reports
    /// its worker's start ([`Port::starting_changed`]) has it said on its feed (see
    /// `recover::watch_starting`).
    pub fn add_port(&self, port: Arc<dyn Port>) -> Result<(), NodeError> {
        let inner = &self.inner;
        let source = port.id().clone();
        if let Some(why) = reserved_source(&source.0) {
            return Err(NodeError::Other(why));
        }
        {
            let mut ports = inner.ports.write().unwrap();
            if ports.contains_key(&source) {
                return Err(NodeError::DuplicateSource(source));
            }
            ports.insert(source.clone(), port.clone());
        }
        inner.bus.register_feed(&source);
        inner.tee_events(&source);
        inner.note_capabilities(port.as_ref());
        if let Some(band) = port.current() {
            inner.sync_bank(&source, band);
        }
        tokio::spawn(feed_ring(inner.clone(), source.clone(), port.subscribe()));
        tokio::spawn(feed_bank(inner.clone(), source.clone(), port.subscribe()));
        if let Some(rx) = port.starting_changed() {
            tokio::spawn(recover::watch_starting(inner.clone(), source.clone(), rx));
        }
        if let Some(rx) = port.healed() {
            // Taken now, so a heal from here on is seen; during `open`, watched only
            // once it has resumed the jobs (see `Inner::unwatched_heals`).
            let mut unwatched = inner.unwatched_heals.lock().unwrap();
            match unwatched.as_mut() {
                Some(v) => v.push((source, rx)),
                None => {
                    tokio::spawn(recover::watch_healed(inner.clone(), source, rx));
                }
            }
        }
        Ok(())
    }

    /// Use `factory` for the sources' channel banks (a capture at or above
    /// [`PFB_MIN_RATE_HZ`], or a narrower one carrying [`BANK_MIN_CHANNELS`] channel
    /// jobs); existing banks are dropped and remade with it for every port that has a
    /// current band.
    pub fn set_bank_factory(&self, factory: Arc<dyn BankFactory>) {
        *self.inner.bank_factory.write().unwrap() = Some(factory);
        self.inner.banks.lock().unwrap().clear();
        let ports: Vec<_> = self.inner.ports.read().unwrap().values().cloned().collect();
        for p in ports {
            if let Some(band) = p.current() {
                self.inner.sync_bank(p.id(), band);
            }
        }
    }

    /// Use `themes` as the page themes (`themes_list`, the served theme files).
    pub fn set_themes(&self, themes: Arc<crate::themes::ThemeRegistry>) {
        *self.inner.themes.write().unwrap() = themes;
    }

    /// Ask `probe` for `host`'s video record from now on, and tell it of each
    /// [`Node::reload_modes`].
    pub fn set_host_probe(&self, probe: Arc<dyn crate::host::HostProbe>) {
        *self
            .inner
            .host_probe
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(probe);
    }

    /// The probe `host` asks, when one is set.
    pub fn host_probe(&self) -> Option<Arc<dyn crate::host::HostProbe>> {
        self.inner
            .host_probe
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The named sets (`set_list`): the embedded ones and the operator's `sets_dir`, as
    /// its files stand now. A file added, removed or written since the last read is
    /// loaded before this answers, so a set op never needs a restart to see an edit;
    /// while nothing changed, every caller gets the same registry.
    pub fn sets(&self) -> Arc<crate::sets::SetRegistry> {
        self.inner.sets()
    }

    /// The running sets' instances by set id (`state_dir/set-instances`, read back at `open`).
    pub fn set_instances(&self) -> BTreeMap<String, crate::sets::SetInstance> {
        self.inner.set_instances.lock().unwrap().clone()
    }

    /// Hold the node's set gate until the guard drops (see `Inner::set_gate`).
    pub(crate) async fn set_gate(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.set_gate.lock().await
    }

    /// Keep `inst` as its set's running instance and write it to `state_dir/set-instances`. A
    /// write that fails is returned; the instance is kept in memory all the same, so a
    /// `set_stop` in this run still finds it.
    pub(crate) fn put_set_instance(&self, inst: crate::sets::SetInstance) -> Result<(), NodeError> {
        let written = persist_instance(&self.inner.instances_dir, &inst);
        self.inner
            .set_instances
            .lock()
            .unwrap()
            .insert(inst.set.clone(), inst);
        written
    }

    /// Forget set `set`'s instance and remove its file.
    pub(crate) fn drop_set_instance(&self, set: &str) -> Result<(), NodeError> {
        self.inner.set_instances.lock().unwrap().remove(set);
        remove_instance(&self.inner.instances_dir, set)
    }

    /// Drop every instance none of whose jobs still runs (each stopped, failed or
    /// forgotten from the history); a file that cannot be removed is a persist error.
    /// It writes the state dir, so only a mutating op calls it, under the set gate
    /// (`set_start`); `set_list` computes the same in memory.
    pub(crate) fn prune_set_instances(&self, _set_gate: &tokio::sync::MutexGuard<'_, ()>) {
        let live: std::collections::HashSet<JobId> = self
            .job_list()
            .into_iter()
            .filter(|r| !job_ended(&r.state))
            .map(|r| r.id)
            .collect();
        let ended: Vec<String> = self
            .inner
            .set_instances
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, i)| !i.jobs().any(|j| live.contains(j)))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            if let Err(e) = self.drop_set_instance(&id) {
                self.inner
                    .persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("{SET_INSTANCES_DIR}/{id}.json: {e}"));
            }
        }
    }

    /// The page themes (the built-in ones unless `set_themes` replaced them).
    pub fn themes(&self) -> Arc<crate::themes::ThemeRegistry> {
        self.inner.themes.read().unwrap().clone()
    }

    /// The channel bank the node keeps for `source`, if any.
    pub fn bank(&self, source: &SourceId) -> Option<Arc<dyn ChannelBank>> {
        self.inner
            .banks
            .lock()
            .unwrap()
            .get(source)
            .and_then(|s| s.bank.clone())
    }

    /// See [`Inner::bank_bin_rate`].
    pub(crate) fn bank_bin_rate(&self, source: &SourceId, band: Tuning) -> Option<u64> {
        self.inner.bank_bin_rate(source, band)
    }

    /// Make `source`'s bank for the capture `band` when `channels` channel jobs about
    /// to start there, with those running, call for one ([`Inner::sync_bank_adding`]):
    /// a `plan_start` or a set counts its channels before the first starts.
    pub(crate) fn prepare_bank(&self, source: &SourceId, band: Tuning, channels: usize) {
        self.inner.sync_bank_adding(source, band, Some(channels));
    }

    /// Register a knowledge provider; `KnowledgeLookup` queries all of them.
    pub fn add_knowledge(&self, p: Arc<dyn KnowledgeProvider>) {
        self.inner.knowledge.write().unwrap().push(p);
    }

    /// Register a classifier; `Classify` runs all of them in layer order.
    pub fn add_classifier(&self, c: Arc<dyn Classifier>) {
        self.inner.classifiers.write().unwrap().register(c);
    }

    /// Install the band cutter (`zeta_dsp::channel::Cutter` in the binary), replacing any
    /// before it. A node without one cuts nothing.
    pub fn set_cutter(&self, c: Arc<dyn BandCutter>) {
        *self.inner.cutter.write().unwrap() = Some(c);
    }

    /// The decoder modes as they stand now (see [`crate::modes`]): loaded at `open`,
    /// replaced by [`Node::reload_modes`].
    pub fn modes(&self) -> Arc<ModeRegistry> {
        self.inner.modes()
    }

    /// The ranking weights as they stand now: the embedded table, or the operator's
    /// `weights.json` over it; reloaded with the modes.
    pub fn weights(&self) -> Arc<crate::modes::weights::Weights> {
        Arc::new(self.inner.modes().weights().clone())
    }

    /// The handle the node holds its modes in: a classifier or provider given it reads
    /// the rows as they stand at each use, a reload included.
    pub fn modes_handle(&self) -> ModesHandle {
        self.inner.modes.clone()
    }

    /// The gate a `job_attach` of `packets` or of a rider holds from its "already
    /// attached" check to its launch (see `ops::packets_attach`, `ops::rider_attach`).
    pub(crate) async fn attach_gate(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.attach_gate.lock().await
    }

    /// Read the mode rows again (the embedded ones, then the operator directory
    /// `NodeConfig.modes_dir`, none when it is `None`, as at `open`) and the handler
    /// files (embedded, then `NodeConfig.handlers_dir`) against the node's stages, carry
    /// each program row's and handler file's probed program and state over from the
    /// registry in force ([`ModeRegistry::carry_programs`]; a block naming a least
    /// version only while its program is the one probed), look up the program of each
    /// handler file not carried (new, edited, or its versioned program replaced:
    /// [`crate::modes::handlers::probe_handler_files`], which runs nothing unless the
    /// file names a least version: then the program found, once, to ask it) and probe
    /// each program row with a least version not carried
    /// ([`crate::modes::handlers::probe_row_versions`]), read the checked times, and put
    /// the new registry in force. Jobs already running keep the graphs they were
    /// expanded to. The host probe ([`Node::set_host_probe`]) is told, so trials of
    /// picture rows that changed run again in the background. The broken rows' and handler
    /// files' startup lines ([`ModeRegistry::startup_lines`]), then those probes' report
    /// lines, for the caller to show. A row new or edited since is not looked up here (a
    /// graph row whose handler is missing then fails inside its stage, not at
    /// `job_start`). This is the reload an accepted, retracted or superseded signature
    /// runs; `modes_reload` probes everything again ([`Node::modes_reload`]).
    pub fn reload_modes(&self) -> Result<Vec<String>, NodeError> {
        let inner = &self.inner;
        // One reload at a time: a later one reads every file an earlier one saw.
        let _one = inner.reloading.lock().unwrap_or_else(|e| e.into_inner());
        let mut modes = ModeRegistry::load_with(
            &inner.registry,
            inner.modes_dir.as_deref(),
            inner.handlers_dir.as_deref(),
        );
        modes.carry_programs(&inner.modes());
        // A handler file new or edited since the last probe, or a versioned program
        // replaced: looked up, and run only to ask the version a block names.
        let mut probed = crate::modes::handlers::probe_row_versions(&mut modes);
        probed.extend(crate::modes::handlers::probe_handler_files(&mut modes));
        modes.load_checked(&inner.state_dir.join(MODES_CHECKED_FILE));
        let mut lines = modes.startup_lines();
        lines.extend(probed);
        inner.modes.set(Arc::new(modes));
        if let Some(probe) = self.host_probe() {
            probe.rows_reloaded();
        }
        Ok(lines)
    }

    /// `modes_reload`: [`Node::reload_modes_probed`] on a blocking thread, off the
    /// runtime's workers, since it runs programs.
    pub async fn modes_reload(&self) -> Result<crate::modes::ModesReloaded, NodeError> {
        let node = Node::handle(&self.inner);
        tokio::task::spawn_blocking(move || node.reload_modes_probed())
            .await
            .map_err(|e| NodeError::Other(format!("modes reload: {e}")))
    }

    /// Read the mode rows and handler files again as `open` reads them (the embedded ones,
    /// then `NodeConfig.modes_dir` and `NodeConfig.handlers_dir`), and probe every row's
    /// and handler file's programs again with nothing carried over: the probe a start runs
    /// ([`crate::modes::handlers::probe_programs`]). Then read the
    /// checked times and put the new registry in force whole, so a reader sees the old rows
    /// or the new ones, never a mix. A file that does not load is listed broken, as at a
    /// start, and never fails it. Held under the lock [`Node::reload_modes`] takes, so two
    /// reloads never interleave. Jobs already running keep the graphs they were expanded
    /// to; the host probe is told, as `reload_modes` tells it. The answer is what changed
    /// ([`crate::modes::ModesReloaded::between`], under the handler policy), with the
    /// broken files' startup lines, then the probe's lines. It runs programs: call it off
    /// the runtime's workers.
    fn reload_modes_probed(&self) -> crate::modes::ModesReloaded {
        let inner = &self.inner;
        let _one = inner.reloading.lock().unwrap_or_else(|e| e.into_inner());
        let (modes_dir, handlers_dir) = (inner.modes_dir.as_deref(), inner.handlers_dir.as_deref());
        let old = inner.modes();
        // A directory that cannot be read loads as empty, as at a start; the answer says so.
        let mut lines = crate::modes::reload::unreadable_dirs(&old, modes_dir, handlers_dir);
        let mut modes = ModeRegistry::load_with(&inner.registry, modes_dir, handlers_dir);
        // The order a start takes (`zeta`'s `load_modes`).
        modes.load_checked(&inner.state_dir.join(MODES_CHECKED_FILE));
        lines.extend(modes.startup_lines());
        lines.extend(crate::modes::handlers::probe_programs(&mut modes));
        let policy = inner.handler_policy.lock().unwrap().clone();
        let answer = crate::modes::ModesReloaded::between(&old, &modes, &policy, lines);
        inner.modes.set(Arc::new(modes));
        if let Some(probe) = self.host_probe() {
            probe.rows_reloaded();
        }
        answer
    }

    /// The packet store: the pcapng captures `packet_capture` jobs wrote.
    pub fn packets(&self) -> Arc<crate::packets::PacketStore> {
        self.inner.packets.clone()
    }

    /// The artefact store: the files program jobs wrote, kept once they settled.
    pub fn artefacts(&self) -> Arc<crate::artefacts::ArtefactStore> {
        self.inner.artefacts.clone()
    }

    /// The burst store: the windows `capture` jobs wrote.
    pub fn bursts(&self) -> Arc<crate::bursts::BurstStore> {
        self.inner.bursts.clone()
    }

    /// The learned signatures (`state_dir/signatures`).
    pub fn signatures(&self) -> Arc<crate::signatures::SignatureStore> {
        self.inner.signatures.clone()
    }

    /// The exploration jobs' session records (`state_dir/sessions`), oldest first.
    pub fn sessions(&self) -> Vec<crate::sessions::Session> {
        self.inner.sessions.list()
    }

    /// Remove the session records none of whose captures is left in the burst store.
    pub(crate) fn sweep_sessions(&self) {
        self.inner.sweep_sessions();
    }

    /// An `unknown` error naming `id` and the store's signature ids.
    pub(crate) fn unknown_signature(&self, id: &str) -> OpError {
        OpError::Unknown {
            field: "id".into(),
            value: id.into(),
            known: self
                .signatures()
                .list(None)
                .into_iter()
                .map(|r| r.id)
                .collect(),
        }
    }

    /// The store's refusal as the ops answer it: an unknown id names the store's ids, a
    /// record in the wrong state is `signature <id> is <state>, not proposed`.
    fn signature_error(&self, e: crate::signatures::StoreError) -> OpError {
        self.signature_error_not(e, crate::signatures::SignatureState::Proposed)
    }

    /// [`Node::signature_error`] for an op that takes a record in the state `want`:
    /// `signature <id> is <state>, not <want>`.
    fn signature_error_not(
        &self,
        e: crate::signatures::StoreError,
        want: crate::signatures::SignatureState,
    ) -> OpError {
        use crate::signatures::StoreError;
        match e {
            StoreError::Unknown(id) => self.unknown_signature(&id),
            StoreError::State { id, state } => OpError::Other {
                message: format!("signature {id} is {state}, not {want}"),
            },
            e @ StoreError::Io(_) => OpError::Other {
                message: e.to_string(),
            },
        }
    }

    /// `signature_propose`: a proposal from the capture `capture`, by the transport
    /// `by`. The capture's feature record and its layer-1 label (by
    /// [`crate::ops::classify_capture`]; `noise` is refused) make the waveform; its set's
    /// captures, its job, its first `tx` assignment and the node's station the
    /// provenance. A `framing` the `frame_decode` stage refuses is `framing: <reason>`.
    pub async fn signature_propose(
        &self,
        capture: &str,
        name: Option<String>,
        framing: Option<serde_json::Value>,
        by: &str,
    ) -> Result<crate::signatures::SignatureRecord, OpError> {
        use crate::modes::FRAME_DECODE_STAGE;
        use crate::signatures::{NOISE_LABEL, NewSignature};
        let other = |message: String| OpError::Other { message };
        let bursts = self.bursts();
        let rec = bursts.get(capture).ok_or_else(|| OpError::Unknown {
            field: "capture".into(),
            value: capture.into(),
            known: bursts.list().into_iter().map(|r| r.id).collect(),
        })?;
        let features: crate::classify::FeatureRecord = serde_json::from_value(rec.features.clone())
            .map_err(|_| other(format!("capture {capture} has no feature record")))?;
        if let Some(f) = &framing {
            let registry = &self.inner.registry;
            if registry.spec(FRAME_DECODE_STAGE).is_none() {
                return Err(other(format!(
                    "framing: {FRAME_DECODE_STAGE} is not a registered stage"
                )));
            }
            registry
                .check_params(FRAME_DECODE_STAGE, f)
                .map_err(|e| other(format!("framing: {e}")))?;
        }
        let classified = crate::ops::classify_capture(&self.classifiers(), &rec)
            .await
            .map_err(other)?;
        let label = classified
            .labels
            .into_iter()
            .find(|l| l.layer == 1)
            .ok_or_else(|| other(format!("capture {capture} has no layer-1 label")))?;
        if label.name == NOISE_LABEL {
            return Err(other(format!(
                "capture {capture} is noise: nothing to propose"
            )));
        }
        let allocation =
            serde_json::from_value::<Vec<crate::knowledge::Allocation>>(rec.allocations.clone())
                .unwrap_or_default()
                .into_iter()
                .find(|a| a.role.as_deref() == Some("tx"));
        // The set's captures in the order they were written.
        let mut captures: Vec<String> = bursts
            .list()
            .into_iter()
            .filter(|r| r.set == rec.set)
            .map(|r| r.id)
            .collect();
        captures.reverse();
        let evidence = match framing {
            Some(_) => format!("framing given by hand; {}", label.evidence),
            None => format!("features only: {}", label.evidence),
        };
        let new = NewSignature {
            name,
            features,
            modulation: label.name,
            framing,
            crc_frames: 0,
            evidence,
            source: rec.source,
            station: self.station(),
            captures,
            jobs: vec![rec.job],
            allocation,
            proposed_by: by.to_string(),
        };
        self.signatures()
            .propose(new, now().0)
            .map_err(|e| self.signature_error(e))
    }

    /// A `Node` sharing this one, to move into a blocking closure
    /// (`tokio::task::spawn_blocking`): its drop shuts nothing down.
    pub(crate) fn shared(&self) -> Node {
        Node::handle(&self.inner)
    }

    /// Before [`Node::signature_accept`]: move every capture of the proposal `id` into
    /// the state directory ([`crate::bursts::BurstStore::move_to_state`]), so the
    /// accept's pins under the signature gate are a meta write and an index write each,
    /// not a copy. It takes no gate: the accept checks the record again under it. A
    /// capture expired or deleted meanwhile is skipped, as the accept skips it. A record
    /// that is unknown or not proposed is left alone, so the accept gives its refusal;
    /// captures moved before a refusal stay in the state directory, unpinned, and expire
    /// with the rest. It copies files: call it off the runtime's workers.
    pub fn signature_stage(&self, id: &str) -> Result<(), OpError> {
        use crate::signatures::SignatureState;
        let Some(rec) = self.signatures().get(id) else {
            return Ok(());
        };
        if rec.state != SignatureState::Proposed {
            return Ok(());
        }
        let bursts = self.bursts();
        for c in &rec.provenance.captures {
            match bursts.move_to_state(c) {
                // Expired or deleted since the proposal: nothing left to keep.
                Ok(()) | Err(crate::bursts::StoreError::Unknown(_)) => {}
                Err(e) => {
                    return Err(OpError::Other {
                        message: format!("capture {c}: {e}"),
                    });
                }
            }
        }
        Ok(())
    }

    /// `signature_accept`: accept the proposal `id` (renamed to `name` when given) by the
    /// transport `by`, pinning every one of its captures still in the burst store. The
    /// captures are pinned first, so an accepted record never has captures left to expire.
    /// Under the gate a capture [`Node::signature_stage`] has moved is pinned with a meta
    /// write and an index write; one still volatile is copied there first.
    pub fn signature_accept(
        &self,
        id: &str,
        name: Option<String>,
        by: &str,
    ) -> Result<crate::signatures::SignatureRecord, OpError> {
        use crate::signatures::{SignatureState, StoreError};
        let _gate = self.inner.signature_gate.lock().unwrap();
        let store = self.signatures();
        let rec = store.get(id).ok_or_else(|| self.unknown_signature(id))?;
        if rec.state != SignatureState::Proposed {
            return Err(self.signature_error(StoreError::State {
                id: rec.id,
                state: rec.state,
            }));
        }
        let bursts = self.bursts();
        for c in &rec.provenance.captures {
            match bursts.pin(c) {
                // Expired or deleted since the proposal: nothing left to keep.
                Ok(()) | Err(crate::bursts::StoreError::Unknown(_)) => {}
                Err(e) => {
                    return Err(OpError::Other {
                        message: format!("capture {c}: {e}"),
                    });
                }
            }
        }
        let rec = store
            .accept(id, name, by, now().0)
            .map_err(|e| self.signature_error(e))?;
        Ok(self.write_learned_row(rec))
    }

    /// After `rec`'s accept, when [`crate::signatures::writes_row`]: write its
    /// [`crate::signatures::learned_row`] to `<modes dir>/learned_<id>.json` (pretty
    /// JSON, the directory made; the modes directory is `NodeConfig.modes_dir`) and
    /// [`Node::reload_modes`], noting the row (`decoder`) and its file in the record. A
    /// file already there is kept as it is (`row learned_<id> already present: kept as
    /// is`), never overwritten, and the rows are reloaded so it is listed at once; with
    /// no modes directory (`NodeConfig.modes_dir` `None`: `no modes directory: row not
    /// written`) or a failed write
    /// (`row not written: <error>`) no row is noted. Never fails: the record stays
    /// accepted, its captures pinned, whatever becomes of the row.
    fn write_learned_row(
        &self,
        rec: crate::signatures::SignatureRecord,
    ) -> crate::signatures::SignatureRecord {
        use crate::signatures::{LEARNED_ROW_PREFIX, learned_row, writes_row};
        use std::io::Write;
        if !writes_row(&rec) {
            return rec;
        }
        let mode = format!("{LEARNED_ROW_PREFIX}{}", rec.id.to_lowercase());
        let reload = || {
            if let Ok(lines) = self.reload_modes() {
                for line in lines {
                    eprintln!("{line}");
                }
            }
        };
        let (decoder, file, note) = match self.inner.modes_dir.clone() {
            None => (
                None,
                None,
                Some("no modes directory: row not written".into()),
            ),
            Some(dir) => {
                let path = dir.join(format!("{mode}.json"));
                let file = path.display().to_string();
                let kept = kept_note(&mode);
                let written = serde_json::to_vec_pretty(&learned_row(&rec, &mode))
                    .map_err(std::io::Error::other)
                    .and_then(|json| {
                        // `AlreadyExists` below means the row file only (a plain file
                        // where the directory should be is a failure).
                        std::fs::create_dir_all(&dir).map_err(std::io::Error::other)?;
                        // `create_new`: a file there (the operator's, or one written
                        // meanwhile) is never overwritten.
                        let mut f = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&path)?;
                        let body = f.write_all(&json).and_then(|()| f.write_all(b"\n"));
                        if body.is_err() {
                            // No half-written row left to be kept as the operator's.
                            let _ = std::fs::remove_file(&path);
                        }
                        body
                    });
                match written {
                    Ok(()) => {
                        reload();
                        (Some(mode), Some(file), None)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        // An operator file that appeared after `open` is listed at once.
                        reload();
                        (Some(mode), Some(file), Some(kept))
                    }
                    Err(e) => (None, None, Some(format!("row not written: {e}"))),
                }
            }
        };
        match self.signatures().set_decoder(&rec.id, decoder, file, note) {
            Ok(rec) => rec,
            Err(e) => {
                self.inner
                    .persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("signatures: {}: {e}", rec.id));
                rec
            }
        }
    }

    /// `signature_retract`: the accepted record `id` becomes `retracted` (refused, naming
    /// its state, unless it is accepted), then what its accept did is undone on the
    /// running node: the `learned_<id>` row the accept wrote leaves the modes directory
    /// and the registry ([`Node::remove_learned_row`]), and its captures are unpinned
    /// unless a remaining record that pins ([`crate::signatures::SignatureState::pins`])
    /// still lists them. The layer-2 scorer reads only accepted records, so the next
    /// classify no longer labels with it. Under the signature gate, as an accept is. Once
    /// the record is retracted nothing fails the op: a row file kept or a capture left
    /// pinned is a warning, in the answer's `decoder_note` and in `persist_errors`.
    pub fn signature_retract(
        &self,
        id: &str,
    ) -> Result<crate::signatures::SignatureRecord, OpError> {
        use crate::signatures::SignatureState;
        let _gate = self.inner.signature_gate.lock().unwrap();
        let rec = self
            .signatures()
            .retract(id, now().0)
            .map_err(|e| self.signature_error_not(e, SignatureState::Accepted))?;
        let rec = self.remove_learned_row(rec, "retracted");
        Ok(self.unpin_released(rec))
    }

    /// `signature_delete`: remove the record `id` in any state (its file goes too), then
    /// undo what an accept of it did, as [`Node::signature_retract`] does, trying again
    /// what a retract of it could not undo. The answer is the record as it stood, its
    /// `decoder_note` saying what became of the row and carrying any warning.
    pub fn signature_delete(
        &self,
        id: &str,
    ) -> Result<crate::signatures::SignatureRecord, OpError> {
        let _gate = self.inner.signature_gate.lock().unwrap();
        let rec = self
            .signatures()
            .delete(id)
            .map_err(|e| self.signature_error(e))?;
        // The record is gone: its row and pins are undone on what it was.
        let rec = self.remove_learned_row(rec, "retracted");
        Ok(self.unpin_released(rec))
    }

    /// Remove the `learned_<id>` row of `rec`, reload the rows, and note it on the record
    /// if the store still holds it: `decoder` and `decoder_file` cleared, `decoder_note`
    /// `row <mode> removed: the signature was <why>` (`retracted` for a retract and a
    /// delete, `superseded by <mode>` for [`Inner::supersede_by`]). Only a file the
    /// accept wrote and nobody changed goes: `decoder` and `decoder_file` set, the note
    /// not the accept's [`kept_note`] (a file there before the accept is the operator's),
    /// and its row equal, parsed, to the [`crate::signatures::learned_row`] the accept
    /// wrote (parsed, so a row another build wrote or reformatted still compares equal).
    /// A note left by an earlier removal that failed does not stop this one. A file kept
    /// (the operator's, edited, unreadable) or that cannot be removed stays in place,
    /// `decoder` and `decoder_file` with it, and is a warning ([`Node::warn_signature`])
    /// ending `it now outlives its record` (`it stays though the signature was superseded`
    /// for a supersede, which keeps the record).
    fn remove_learned_row(
        &self,
        rec: crate::signatures::SignatureRecord,
        why: &str,
    ) -> crate::signatures::SignatureRecord {
        // A supersede keeps the record, so the row does not outlive it.
        let outlives = if why.starts_with("superseded") {
            "it stays though the signature was superseded"
        } else {
            "it now outlives its record"
        };
        let (Some(mode), Some(file)) = (rec.decoder.clone(), rec.decoder_file.clone()) else {
            return rec;
        };
        let kept = kept_note(&mode);
        let removed = format!("row {mode} removed: the signature was {why}");
        let (decoder, file, note, warn) = if rec
            .decoder_note
            .as_deref()
            .is_some_and(|n| n.starts_with(&kept))
        {
            let note = format!("{kept}; {outlives}");
            (Some(mode), Some(file), note, true)
        } else {
            match self.learned_row_unchanged(&rec, &mode, &file) {
                Err(why) => {
                    let note = format!("row {mode} not removed: {why}; {outlives}");
                    (Some(mode), Some(file), note, true)
                }
                Ok(false) => (None, None, removed, false),
                Ok(true) => match std::fs::remove_file(&file) {
                    Ok(()) => (None, None, removed, false),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        (None, None, removed, false)
                    }
                    Err(e) => {
                        let note = format!("row {mode} not removed: {e}; {outlives}");
                        (Some(mode), Some(file), note, true)
                    }
                },
            }
        };
        if decoder.is_none()
            && let Ok(lines) = self.reload_modes()
        {
            for line in lines {
                eprintln!("{line}");
            }
        }
        if warn {
            self.warn_signature(&rec.id, &note);
        }
        let store = self.signatures();
        if store.get(&rec.id).is_none() {
            return crate::signatures::SignatureRecord {
                decoder,
                decoder_file: file,
                decoder_note: Some(note),
                ..rec
            };
        }
        match store.set_decoder(&rec.id, decoder, file, Some(note)) {
            Ok(rec) => rec,
            Err(e) => {
                self.warn_signature(&rec.id, &e.to_string());
                rec
            }
        }
    }

    /// Whether the row file `file` of `rec` still holds the row its accept wrote
    /// (`Ok(true)`), is gone (`Ok(false)`), or is to be kept (`Err`, why: it differs, or
    /// cannot be read).
    fn learned_row_unchanged(
        &self,
        rec: &crate::signatures::SignatureRecord,
        mode: &str,
        file: &str,
    ) -> Result<bool, String> {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        let written = serde_json::to_string(&crate::signatures::learned_row(rec, mode))
            .map_err(|e| e.to_string())
            .and_then(|json| crate::modes::parse(&json).map_err(|e| e.to_string()))?;
        match crate::modes::parse(&text) {
            Ok(row) if row == written => Ok(true),
            _ => Err("it differs from the row the accept wrote".into()),
        }
    }

    /// Record `warning` about the signature `id` in `persist_errors`, as
    /// `signatures: <id>: <warning>`.
    fn warn_signature(&self, id: &str, warning: &str) {
        self.inner
            .persist_errors
            .lock()
            .unwrap()
            .push(format!("signatures: {id}: {warning}"));
    }

    /// Unpin each capture of `rec` that no record left in the store pins
    /// ([`crate::signatures::SignatureState::pins`]); one gone from the burst store is
    /// skipped. A capture that cannot be unpinned is a warning, never an error (the
    /// record has already changed): `capture <id> not unpinned: <error>`, added to the
    /// returned record's `decoder_note` (`; ` between) and to `persist_errors`. A later
    /// delete tries again.
    fn unpin_released(
        &self,
        rec: crate::signatures::SignatureRecord,
    ) -> crate::signatures::SignatureRecord {
        let held: Vec<String> = self
            .signatures()
            .list(None)
            .into_iter()
            .filter(|r| r.id != rec.id && r.state.pins())
            .flat_map(|r| r.provenance.captures)
            .collect();
        let bursts = self.bursts();
        let mut failed = Vec::new();
        for c in rec.provenance.captures.iter().filter(|c| !held.contains(c)) {
            match bursts.unpin(c) {
                Ok(()) | Err(crate::bursts::StoreError::Unknown(_)) => {}
                Err(e) => failed.push(format!("capture {c} not unpinned: {e}")),
            }
        }
        if failed.is_empty() {
            return rec;
        }
        let warning = failed.join("; ");
        self.warn_signature(&rec.id, &warning);
        let decoder_note = Some(match rec.decoder_note {
            Some(n) => format!("{n}; {warning}"),
            None => warning,
        });
        crate::signatures::SignatureRecord {
            decoder_note,
            ..rec
        }
    }

    /// `signature_reject`: reject the proposal `id`, by the transport `by`.
    pub fn signature_reject(
        &self,
        id: &str,
        by: &str,
    ) -> Result<crate::signatures::SignatureRecord, OpError> {
        self.signatures()
            .reject(id, by, now().0)
            .map_err(|e| self.signature_error(e))
    }

    /// A classify's proofs (each `tried` row that `proved`, on the classified band
    /// `band`) supersede the accepted signatures they overlap ([`Inner::supersede_by`]).
    pub(crate) fn supersede_proved(&self, tried: &[crate::classify::Tried], band: Tuning) {
        let t = now().0;
        for p in tried
            .iter()
            .filter(|p| p.outcome == crate::classify::Outcome::Proved)
        {
            self.inner.supersede_by(&p.mode, band, t);
        }
    }

    pub(crate) fn knowledge(&self) -> Vec<Arc<dyn KnowledgeProvider>> {
        self.inner.knowledge.read().unwrap().clone()
    }

    pub(crate) fn classifiers(&self) -> ClassifierSet {
        self.inner.classifiers.read().unwrap().clone()
    }

    /// The band cutter [`Node::set_cutter`] installed; `None` when none was.
    pub(crate) fn cutter(&self) -> Option<Arc<dyn BandCutter>> {
        self.inner.cutter.read().unwrap().clone()
    }

    pub(crate) fn port(&self, id: &SourceId) -> Option<Arc<dyn Port>> {
        self.inner.port(id)
    }

    /// The fault `id`'s port reports, if any; reading one opens the source's fault
    /// episode (see [`recover::Episode`]), so the jobs that fail of it from now on are
    /// relaunched when the port heals.
    pub(crate) fn source_fault(&self, id: &SourceId) -> Option<String> {
        let fault = self.port(id).and_then(|p| p.fault());
        if fault.is_some() {
            self.inner.note_fault(id);
        }
        fault
    }

    /// [`crate::stage::StageRegistry::readiness`] of the stage kind `kind` on this node.
    pub fn stage_readiness(&self, kind: &str) -> Option<crate::stage::Readiness> {
        self.inner.registry.readiness(kind)
    }

    /// [`crate::ops::schema`] plus `stages`: every registered stage kind with
    /// its stream kinds and params schema (see [`StageRegistry::describe`]), with
    /// `$defs.JobKind.enum` (in the op, result and error schemas) extended by this
    /// node's mode rows, its operator rows included.
    pub fn schema(&self) -> serde_json::Value {
        let mut v = crate::ops::schema();
        v["stages"] = self.inner.registry.describe();
        let ids = self.inner.modes().ids();
        for part in ["op", "result", "error"] {
            let Some(kinds) = v[part]["$defs"]
                .get_mut("JobKind")
                .and_then(|k| k.get_mut("enum"))
                .and_then(serde_json::Value::as_array_mut)
            else {
                continue;
            };
            for id in ids.iter().filter(|id| crate::modes::is_mode_id(id)) {
                if !kinds.iter().any(|k| k == id.as_str()) {
                    kinds.push(id.as_str().into());
                }
            }
        }
        v
    }

    /// Apply one operation; see [`crate::ops`]. Once it completes, success
    /// or failure, one [`crate::ops::ops_payload`] event is published on
    /// [`Node::ops_stream`] (so a tail of that stream never sees its own record).
    /// A cancelled or dropped `apply` future logs nothing. The record's
    /// `transport` is `"local"`; see [`Node::apply_from`].
    pub async fn apply(&self, op: Op) -> Result<OpResult, OpError> {
        self.apply_from(op, "local").await
    }

    /// [`Node::apply`] with the record's `transport` set to `transport`: who
    /// asked (`"local"`, `"http"`, `"ui"`, `"agent"`), so a reader of the
    /// `ops` stream can tell its own calls from others'.
    pub async fn apply_from(&self, op: Op, transport: &'static str) -> Result<OpResult, OpError> {
        let logged = op.clone();
        let start_ns = now();
        let started = std::time::Instant::now();
        let outcome = crate::ops::apply(self, op, transport).await;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let payload = crate::ops::ops_payload(&logged, &outcome, elapsed_ms, transport);
        let mut line = payload.clone();
        self.inner.bus.publish(Frame::new(
            self.inner.ops_stream.clone(),
            node_provenance(Span {
                start_ns,
                end_ns: now(),
            }),
            Payload::Event(payload),
        ));
        line["t_ns"] = start_ns.0.into();
        // A successful read is logged without its result: who asked, and when.
        if outcome.is_ok()
            && logged.read_only()
            && let Some(m) = line.as_object_mut()
        {
            m.remove("result");
        }
        self.inner.log_line(LogFile::Ops, &line);
        outcome
    }

    /// The `ops` event stream: kind `Event`, provenance source
    /// [`NODE_SOURCE`], one frame per [`Node::apply`].
    pub fn ops_stream(&self) -> StreamId {
        self.inner.ops_stream.clone()
    }

    pub fn ports(&self) -> Vec<(SourceId, Capabilities)> {
        let ports = self.inner.ports.read().unwrap();
        ports
            .values()
            .map(|p| (p.id().clone(), p.capabilities().clone()))
            .collect()
    }

    /// Start a job of `kind` on `graph`, leasing `tuning` on `source`. `capture_rate_hz`
    /// is the source rate `graph` was expanded for (recorded, so a resume at another
    /// rate re-expands it), `None` for a graph that does not depend on it. An
    /// `elastic` job (a built-in kind) takes an elastic lease: it joins the source's
    /// capture, its `tuning` becomes that capture, and it is relaunched under the same
    /// id on every retune (see [`crate::lease::LeaseManager::ensure`]).
    pub async fn job_start(
        &self,
        kind: &str,
        source: SourceId,
        tuning: Tuning,
        graph: Graph,
        capture_rate_hz: Option<Hz>,
        elastic: bool,
    ) -> Result<JobId, NodeError> {
        self.check_watch_policy(&graph, tuning)?;
        let rec = running_record(kind, source, tuning, graph, capture_rate_hz, elastic);
        let id = rec.id.clone();
        self.inner.launch(rec).await?;
        Ok(id)
    }

    /// Start a job of `kind` on `graph` attached to the job `input`: recorded with
    /// `input`, the input's `source` and `tuning`, and launched without a lease (see
    /// [`crate::stream_in`]); the launch points every `stream_in` node at the input's
    /// audio stream, or with `voice` the stream of that voice of the input, which the
    /// record keeps as its `stream`. A job attached to a replay is a replay too: it takes
    /// the input's `replay`, so its streams are the `replay` source's, nothing of it is
    /// logged as heard (`transcripts.log`), no mix reads it and it never resumes.
    /// `UnknownJob` for an unknown input; `InputNotRunning`, `NoVoice` and
    /// `NoAudioStream` as [`Node::job_voice_stream`]; on error nothing is recorded. The
    /// record names no handler: see [`Node::job_attach_handled`] for one that does.
    pub async fn job_attach(
        &self,
        kind: &str,
        input: &JobId,
        voice: Option<&str>,
        graph: Graph,
    ) -> Result<JobId, NodeError> {
        self.job_attach_handled(kind, input, voice, None, graph)
            .await
    }

    /// [`Node::job_attach`] with the record naming `handler`, the handler of its row the
    /// attached job runs: a rider's row's own (`builtin`), as `crate::ops::rider_attach`
    /// attaches it.
    pub async fn job_attach_handled(
        &self,
        kind: &str,
        input: &JobId,
        voice: Option<&str>,
        handler: Option<String>,
        graph: Graph,
    ) -> Result<JobId, NodeError> {
        let (source, tuning, replay) = {
            let jobs = self.inner.jobs.lock().unwrap();
            let e = jobs
                .get(input)
                .ok_or_else(|| NodeError::UnknownJob(input.clone()))?;
            (
                e.record.source.clone(),
                e.record.tuning,
                e.record.replay.clone(),
            )
        };
        let rec = JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: kind.to_string(),
            graph,
            source,
            tuning,
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: now(),
            input: Some(input.clone()),
            capture_rate_hz: None,
            elastic: false,
            operator_graph: false,
            owner: None,
            audio_policy: None,
            speech_level: None,
            stream: voice.map(String::from),
            sinks: Vec::new(),
            handler,
            handler_named: false,
            needs: Vec::new(),
            options: BTreeMap::new(),
            options_given: false,
            group: None,
            replay,
            transient: false,
            held: None,
        };
        let id = rec.id.clone();
        self.inner.launch(rec).await?;
        Ok(id)
    }

    /// Start a mix of `sources` (`None` for every source): one leaseless job on the
    /// placeholder source [`NODE_SOURCE`], tuning 0/0. With one already recorded running
    /// on the same set (a mute plays no part; `None` matches only `None`) its id is the
    /// answer. `UnknownSource` for a source not attached, `Other` for an empty list.
    pub async fn mix_start(&self, sources: Option<Vec<SourceId>>) -> Result<JobId, NodeError> {
        if let Some(list) = &sources {
            if list.is_empty() {
                return Err(NodeError::Other(
                    "sources: empty: pass null for every source".into(),
                ));
            }
            if let Some(s) = list.iter().find(|s| self.inner.port(s).is_none()) {
                return Err(NodeError::UnknownSource(s.clone()));
            }
        }
        let graph = crate::ops::mix_graph(sources.as_deref());
        let wanted = crate::ops::mix_graph_sources(&graph);
        let _gate = self.inner.mix_gate.lock().await;
        let running = self.job_list().into_iter().find(|r| {
            r.kind == JobKind::Mix.name()
                && r.state == JobState::Running
                && crate::ops::mix_graph_sources(&r.graph) == wanted
        });
        if let Some(r) = running {
            return Ok(r.id);
        }
        graph::validate(&graph, &self.inner.registry)?;
        let rec = JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: JobKind::Mix.name().to_string(),
            graph,
            source: SourceId(NODE_SOURCE.into()),
            tuning: Tuning {
                center_hz: Hz(0),
                bandwidth_hz: Hz(0),
            },
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: now(),
            input: None,
            capture_rate_hz: None,
            elastic: false,
            operator_graph: false,
            owner: None,
            audio_policy: None,
            speech_level: None,
            stream: None,
            sinks: Vec::new(),
            handler: None,
            handler_named: false,
            needs: Vec::new(),
            options: BTreeMap::new(),
            options_given: false,
            group: None,
            replay: None,
            transient: false,
            held: None,
        };
        let id = rec.id.clone();
        self.inner.launch(rec).await?;
        Ok(id)
    }

    /// Start a job from `graph`, whose first node takes no input (`capture_in`,
    /// `stream_in`, `mix`): a leaseless [`GRAPH_KIND`](crate::ops::GRAPH_KIND) record on
    /// [`NODE_SOURCE`], its band the first `capture_in`'s first capture's (0/0 without
    /// one), launched as stored (`operator_graph`). `Graph` when it does not validate;
    /// `Other` for a first node that takes input or a node with no edge into it whose
    /// stage takes input (nothing would feed it: there is no radio); `Expand(Unknown)`
    /// naming `captures[<i>]` for a capture not in the burst store.
    pub async fn graph_start(&self, mut graph: Graph) -> Result<JobId, NodeError> {
        graph::validate(&graph, &self.inner.registry)?;
        // The options the graph's decoders name are resolved before the walk below, so
        // a value the row refuses is refused before anything is refused for the graph's
        // shape, and the launched graph carries them resolved.
        crate::ops::check_external_options(&mut graph, &self.inner.modes())
            .map_err(NodeError::Expand)?;
        let registry = &self.inner.registry;
        let takes_input = |n: &crate::graph::Node| {
            registry
                .spec(&n.kind)
                .and_then(|s| s.inputs.first().copied())
        };
        let kind_name = |k: StreamKind| {
            serde_json::to_value(k)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default()
        };
        let unfed = |n: &crate::graph::Node, k: StreamKind| {
            NodeError::Other(format!(
                "graph_start: node {} ({}) has an unfed {} input",
                n.id.0,
                n.kind,
                kind_name(k)
            ))
        };
        let first = graph
            .nodes
            .first()
            .ok_or_else(|| NodeError::Other("graph_start: the graph has no nodes".into()))?;
        if let Some(k) = takes_input(first) {
            // A lone stage that takes input is a node nothing feeds; one in a chain is a
            // root that would wait for a radio.
            if !graph
                .edges
                .iter()
                .any(|e| e.from == first.id || e.to == first.id)
            {
                return Err(unfed(first, k));
            }
            return Err(NodeError::Other(format!(
                "graph_start: node {} ({}) takes input; the first node must take none \
                 (capture_in, stream_in, mix)",
                first.id.0, first.kind
            )));
        }
        for n in &graph.nodes {
            if let Some(k) = takes_input(n)
                && !graph.edges.iter().any(|e| e.to == n.id)
            {
                return Err(unfed(n, k));
            }
        }
        let store = self.bursts();
        let mut tuning = Tuning {
            center_hz: Hz(0),
            bandwidth_hz: Hz(0),
        };
        let mut placed = false;
        for n in graph
            .nodes
            .iter()
            .filter(|n| n.kind == crate::ops::CAPTURE_IN_STAGE)
        {
            let ids = n.params.get("captures").and_then(|v| v.as_array());
            for (i, id) in ids.into_iter().flatten().enumerate() {
                let id = id.as_str().unwrap_or_default();
                let Some(rec) = store.get(id) else {
                    return Err(NodeError::Expand(OpError::Unknown {
                        field: format!("captures[{i}]"),
                        value: id.to_string(),
                        known: store.list().into_iter().map(|r| r.id).collect(),
                    }));
                };
                if !placed {
                    tuning = Tuning {
                        center_hz: rec.center_hz,
                        bandwidth_hz: rec.bandwidth_hz,
                    };
                    placed = true;
                }
            }
        }
        let rec = JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: crate::ops::GRAPH_KIND.to_string(),
            graph,
            source: SourceId(NODE_SOURCE.into()),
            tuning,
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: now(),
            input: None,
            capture_rate_hz: None,
            elastic: false,
            operator_graph: true,
            owner: None,
            audio_policy: None,
            speech_level: None,
            stream: None,
            sinks: Vec::new(),
            handler: None,
            handler_named: false,
            needs: Vec::new(),
            options: BTreeMap::new(),
            options_given: false,
            group: None,
            replay: None,
            transient: false,
            held: None,
        };
        let id = rec.id.clone();
        self.inner.launch(rec).await?;
        Ok(id)
    }

    /// Start the bits chain ([`crate::bits::bits_graph`]) over the set of the burst
    /// capture `capture`, in time order, each `None` filled from the capture's feature
    /// record or, for `modulation`, the layer-1 label the classifiers give its samples: a
    /// leaseless [`BITS_KIND`](crate::ops::BITS_KIND) record on [`NODE_SOURCE`], its band
    /// the capture's, `context.bits` the plan, launched as stored as `graph_start`
    /// launches. `Expand(Unknown)` naming `capture` for a capture not in the store;
    /// `Other` for what [`crate::bits::bits_plan`] refuses.
    pub async fn bits_start(
        &self,
        capture: &str,
        modulation: Option<crate::bits::Modulation>,
        symbol_rate_baud: Option<crate::types::Baud>,
        order: Option<u8>,
    ) -> Result<JobId, NodeError> {
        let set = capture_set(&self.bursts(), capture)?;
        let named = set
            .iter()
            .find(|r| r.id == capture)
            .cloned()
            .expect("the set holds the capture named");
        // A record that does not read as one (an older store's `{}`) measured nothing.
        let features: crate::classify::FeatureRecord = serde_json::from_value(
            named.features.clone(),
        )
        .unwrap_or(crate::classify::FeatureRecord {
            bandwidth_hz: named.bandwidth_hz,
            center_hz: named.center_hz,
            symbol_rate_baud: None,
            snr_db: 0.0,
            burst: false,
            duty: None,
            bursts: None,
            burst_ms: None,
            period_ms: None,
            order: None,
            tone_spacing_hz: None,
            symbol_rate_line: None,
            power99_hz: None,
            audio_rms_hz: None,
            ssb: None,
        });
        // The layer-1 label names the modulation when the request does not, and a
        // `noise` label keeps the chain off the measured centre; with the modulation
        // given, a capture that does not classify is only unlabelled.
        let classified = crate::ops::classify_capture(&self.classifiers(), &named).await;
        let classified = match (modulation, classified) {
            (_, Ok(c)) => Some(c),
            (Some(_), Err(_)) => None,
            (None, Err(e)) => return Err(NodeError::Other(e)),
        };
        let label =
            classified.and_then(|c| c.labels.into_iter().find(|l| l.layer == 1).map(|l| l.name));
        let plan = crate::bits::bits_plan(
            &set,
            &features,
            label.as_deref(),
            modulation,
            symbol_rate_baud,
            order,
        )
        .map_err(NodeError::Other)?;
        let graph = crate::bits::bits_graph(&plan);
        graph::validate(&graph, &self.inner.registry)?;
        let rec = JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: crate::ops::BITS_KIND.to_string(),
            graph,
            source: SourceId(NODE_SOURCE.into()),
            tuning: Tuning {
                center_hz: named.center_hz,
                bandwidth_hz: named.bandwidth_hz,
            },
            state: JobState::Running,
            context: serde_json::json!({ "bits": plan }),
            created_ns: now(),
            input: None,
            capture_rate_hz: None,
            elastic: false,
            operator_graph: true,
            owner: None,
            audio_policy: None,
            speech_level: None,
            stream: None,
            sinks: Vec::new(),
            handler: None,
            handler_named: false,
            needs: Vec::new(),
            options: BTreeMap::new(),
            options_given: false,
            group: None,
            replay: None,
            transient: false,
            held: None,
        };
        let id = rec.id.clone();
        self.inner.launch(rec).await?;
        Ok(id)
    }

    /// Replay the set of the burst capture `capture` into the mode row `kind`, run by
    /// `handler` (`None`: the policy's choice, among those giving packets when
    /// `packets`): a leaseless record on [`NODE_SOURCE`] of kind `kind`, band the first
    /// capture's, marked `replay` with `capture`, whose graph is the row expanded for the
    /// capture's rate with no bank, behind a `capture_in` node playing the set once,
    /// paced. Its streams' source is [`REPLAY_SOURCE`]. See
    /// [`Op::CaptureDecode`](crate::ops::Op::CaptureDecode) for the refusals, each an
    /// `Expand` of the op's error.
    pub async fn capture_decode(
        &self,
        capture: &str,
        kind: &str,
        handler: Option<&str>,
        packets: bool,
        options: &BTreeMap<String, serde_json::Value>,
    ) -> Result<JobId, NodeError> {
        self.capture_decode_owned(capture, kind, handler, packets, None, None, options)
            .await
    }

    /// [`Node::capture_decode`] with the record's `owner`: a controller's (a `choose`'s
    /// trial), so the replay is the owner's to stop and goes once it ends; and with
    /// `band`, the row expanded at that band (a trial's row at its own band) instead of
    /// the first capture's. A band reaching past the first capture's is refused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn capture_decode_owned(
        &self,
        capture: &str,
        kind: &str,
        handler: Option<&str>,
        packets: bool,
        owner: Option<JobId>,
        band: Option<Tuning>,
        options: &BTreeMap<String, serde_json::Value>,
    ) -> Result<JobId, NodeError> {
        let set = capture_set(&self.bursts(), capture)?;
        let (first, last) = (&set[0], &set[set.len() - 1]);
        let modes = self.inner.modes();
        let no_handlers = || {
            NodeError::Expand(OpError::Other {
                message: format!("{kind} has no handlers"),
            })
        };
        let k = JobKind::from_name(kind).ok_or_else(no_handlers)?;
        // The four built-in demodulator kinds have no `mode_id`, so the row is read by name.
        if modes
            .get(kind)
            .is_some_and(|m| m.role() == crate::modes::Role::Demodulator)
        {
            return Err(NodeError::Expand(OpError::Other {
                message: format!("{kind} is a demodulator row: capture_decode takes decoder rows"),
            }));
        }
        if !matches!(k.loaded_mode(&modes), Ok(Some(_))) {
            return Err(no_handlers());
        }
        let needs = match packets {
            true => vec![StreamKind::Packet],
            false => Vec::new(),
        };
        let resolved = k
            .start_handler(handler, &needs, &modes, &self.handler_policy())
            .map_err(NodeError::Expand)?;
        // The replay's options, resolved against the handler it runs before anything
        // starts (a `choose` trial or the CLI passes none, taking the handler's
        // defaults): the map is part of the replay's identity below, and the values
        // the graph and the record carry.
        let options_given = !options.is_empty();
        let options = crate::ops::check_options(&k, resolved.as_deref(), &modes, options)
            .map_err(NodeError::Expand)?;
        let recorded = Tuning {
            center_hz: first.center_hz,
            bandwidth_hz: first.bandwidth_hz,
        };
        let tuning = band.unwrap_or(recorded);
        if !crate::choice::capture_holds((recorded.center_hz, recorded.bandwidth_hz), tuning) {
            let edges = |t: Tuning| {
                let half = t.bandwidth_hz.0 / 2;
                (
                    t.center_hz.0.saturating_sub(half),
                    t.center_hz.0 + (t.bandwidth_hz.0 - half),
                )
            };
            let ((lo, hi), (rlo, rhi)) = (edges(tuning), edges(recorded));
            return Err(NodeError::Expand(OpError::Other {
                message: format!(
                    "{kind} at {lo}–{hi} Hz reaches past the recording's {rlo}–{rhi} Hz"
                ),
            }));
        }
        let mut graph = k
            .expand_voiced(
                &SourceId(NODE_SOURCE.into()),
                tuning,
                first.sample_rate_hz,
                None,
                (None, None),
                StartOpts {
                    handler: resolved.as_deref(),
                    ..StartOpts::default()
                },
                &modes,
            )
            .map_err(NodeError::Expand)?;
        // The resolved options run the row's program, as a `job_start`'s do; the
        // launch re-checks the node's map against the row as the one choke point.
        crate::ops::inject_options(&mut graph, &options);
        // A recording cannot be moved: one whose band meets none of the row's ranges is
        // refused (after the width, as the page's Send to says them), worded as its title.
        if let Ok(Some(mode)) = k.loaded_mode(&modes)
            && let Some(ranges) = &mode.row.band.range_hz
        {
            let half = tuning.bandwidth_hz.0 / 2;
            let (lo, hi) = (tuning.center_hz.0 - half, tuning.center_hz.0 + half);
            if !ranges.0.iter().any(|&[a, b]| lo <= b && hi >= a) {
                let mhz = |hz: u64| format!("{:.3}", hz as f64 / 1e6);
                let works: Vec<String> = ranges
                    .0
                    .iter()
                    .map(|&[a, b]| format!("{}–{}", mhz(a), mhz(b)))
                    .collect();
                return Err(NodeError::Expand(OpError::Other {
                    message: format!(
                        "{kind} works {} MHz; the recording is {}–{} MHz",
                        works.join(", "),
                        mhz(lo),
                        mhz(hi)
                    ),
                }));
            }
        }
        // The row's roots are its `channel` stages, fed on a radio by the job's IQ
        // stream: here by `capture_in`.
        let roots: Vec<graph::NodeId> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == "channel" && !graph.edges.iter().any(|e| e.to == n.id))
            .map(|n| n.id.clone())
            .collect();
        if roots.is_empty() {
            return Err(NodeError::Other(format!(
                "mode {kind}: its graph has no channel stage to replay into"
            )));
        }
        let source = graph::NodeId(crate::ops::CAPTURE_IN_STAGE.into());
        let ids: Vec<&str> = set.iter().map(|r| r.id.as_str()).collect();
        graph.nodes.insert(
            0,
            graph::Node {
                id: source.clone(),
                kind: crate::ops::CAPTURE_IN_STAGE.into(),
                params: serde_json::json!({
                    "captures": ids, "loop": false, "realtime": true,
                    "lead_ms": if packets { PACKET_LEAD_MS } else { 0 },
                }),
            },
        );
        graph
            .edges
            .extend(roots.into_iter().map(|to| crate::graph::Edge {
                from: source.clone(),
                to,
                kind: StreamKind::Iq,
            }));
        graph::validate(&graph, &self.inner.registry)?;
        // One replay of a recording (whichever capture of its set was named) per mode and
        // handler: checked and launched under one hold of the gate.
        let _gate = self.inner.replay_gate.lock().await;
        let same_set = serde_json::json!(ids);
        let running = self.job_list().into_iter().find(|r| {
            r.state == JobState::Running
                && r.replay.is_some()
                && r.context["replay"]["captures"] == same_set
                && r.kind == kind
                && r.handler == resolved
                && r.options == options
        });
        if let Some(r) = running {
            return Err(NodeError::Expand(OpError::Duplicate {
                message: format!(
                    "capture {capture} is already replaying as {kind} via {}: job {}",
                    resolved.as_deref().unwrap_or_default(),
                    r.id.0
                ),
                job: r.id,
            }));
        }
        let rec = JobRecord {
            context: serde_json::json!({ "replay": {
                "capture": capture,
                "captures": ids,
                "source": first.source.0,
                "start_ns": first.start_ns,
                "end_ns": last.end_ns,
            }}),
            operator_graph: true,
            handler: resolved,
            handler_named: handler.is_some(),
            needs,
            options,
            options_given,
            replay: Some(capture.to_string()),
            owner,
            ..running_record(
                kind,
                SourceId(NODE_SOURCE.into()),
                tuning,
                graph,
                None,
                false,
            )
        };
        let id = rec.id.clone();
        // The launch checks the replay's options against the registry it resolved them
        // from (`modes` above), so a reload mid-launch changes nothing it runs.
        let (r, after) = self.inner.launch_gated(rec, None, Some(&modes)).await;
        self.inner.after_gate(after).await;
        r?;
        if packets {
            // The attachment is made during `capture_in`'s lead, before its first sample.
            // One that fails ends the replay: the op is its error, whatever the stop says.
            if let Err(e) = crate::ops::packets_attach(self, id.clone(), None).await {
                let _ = self.job_stop(&id).await;
                return Err(NodeError::Expand(e));
            }
        }
        Ok(id)
    }

    /// The audio stream a job attached to `job` would read: the last audio output stream
    /// (not an edge between its stages) in `job`'s graph order. `InputNotRunning` unless
    /// `job` runs in this node (a one-shot node runs only what it started),
    /// `NoAudioStream` when it outputs no audio.
    pub fn job_audio_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        self.inner.audio_stream(job, None)
    }

    /// [`Node::job_audio_stream`], or with `voice` (a role among the voices of `job`'s
    /// stage, [`crate::stage::Stage::voice_roles`]) that voice's audio stream:
    /// `NoVoice` when `job` has no such voice, naming those it has.
    pub fn job_voice_stream(
        &self,
        job: &JobId,
        voice: Option<&str>,
    ) -> Result<StreamId, NodeError> {
        self.inner.audio_stream(job, voice)
    }

    /// The channel stream a rider attached to `job` would read: the stream leaving the
    /// root `channel` node of `job`'s graph in its current run (a retune or a relaunch
    /// gives a new one). `InputNotRunning` as [`Node::job_audio_stream`],
    /// `NoChannelStream` when its graph has no root channel (or its channel is between
    /// runs).
    pub fn job_channel_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        self.inner.channel_stream(job)
    }

    /// The packet stream a job attached to `job` would read: the last packet output
    /// stream in `job`'s graph order. `InputNotRunning` as [`Node::job_audio_stream`],
    /// `NoPacketStream` when it outputs no packets.
    pub fn job_transport_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        self.inner.transport_stream(job)
    }

    pub fn job_packet_stream(&self, job: &JobId) -> Result<StreamId, NodeError> {
        self.inner.packet_stream(job)
    }

    /// The output streams (those no edge of its graph consumes) of `job`'s current run,
    /// in graph order; empty for a job that does not run here. A `watch`'s one event
    /// output carries `detect`'s `signal` events and the watch's own.
    pub fn job_outputs(&self, job: &JobId) -> Vec<(StreamKind, StreamId)> {
        self.inner
            .jobs
            .lock()
            .unwrap()
            .get(job)
            .filter(|e| e.cancel.is_some())
            .map(|e| e.outputs.iter().map(|o| (o.kind, o.id.clone())).collect())
            .unwrap_or_default()
    }

    /// The event output of `job`'s current run that carries its decoder's events: one
    /// of the node [`graph::decoder_event_node`] picks (never a squelch demod, whose
    /// event output is its `squelch` stream, unless only those have one). A controller's
    /// own output (no node) is its decoder's; `None` for a job with no event output or
    /// that does not run here.
    pub fn job_decoder_events(&self, job: &JobId) -> Option<StreamId> {
        let jobs = self.inner.jobs.lock().unwrap();
        let e = jobs.get(job).filter(|e| e.cancel.is_some())?;
        let g = &e.record.graph;
        let events: Vec<&JobOutput> = e
            .outputs
            .iter()
            .filter(|o| o.kind == StreamKind::Event)
            .collect();
        if let Some(o) = events.iter().find(|o| o.node.is_none()) {
            return Some(o.id.clone());
        }
        let pick = graph::decoder_event_node(g, &self.inner.registry);
        events
            .iter()
            .find(|o| o.node.as_ref() == pick)
            .or_else(|| events.last())
            .map(|o| o.id.clone())
    }

    /// Persist the job as `Stopped`, then cancel its stages and wait for its
    /// supervisor to release the lease and unregister its streams. A stage that has not
    /// ended [`STOP_BOUND`] after the cancel is abandoned, and the job's context notes
    /// `forced`; the stop still succeeds. If the record cannot be written the job is
    /// left running and `Io` is returned. A `Failed` job is written `Stopped` too, the
    /// reason it failed with kept in its context as `stopped_after`. A `watch` whose run
    /// ended on its port's fault kept its decoders for the recovery: the operator's stop
    /// ends them as the watch's too (see [`Inner::drop_kept_stopped`]), on every source,
    /// as a `replace` of it does. Those of a watch stopped during its `graph_put` restart
    /// are the restart's to end, once its relaunch is refused ([`Inner::swap_graph`]).
    pub async fn job_stop(&self, id: &JobId) -> Result<(), NodeError> {
        self.inner.stop(id).await?;
        self.inner.drop_kept_stopped(id, None).await;
        Ok(())
    }

    /// Hold `source`'s gate until the guard drops when `replace` names jobs, so
    /// stopping them and the request that follows happen under one hold (see
    /// [`Node::replace_holders`]); `None` (each step takes the gate itself, as
    /// without replace) when it names none. See [`LeaseManager::gate_guard`].
    pub(crate) async fn gate_for_replace(
        &self,
        source: &SourceId,
        replace: &[JobId],
    ) -> Option<OwnedMutexGuard<()>> {
        match replace.is_empty() {
            true => None,
            false => Some(self.inner.leases.gate_guard(source).await),
        }
    }

    /// Hold `source`'s gate until the guard drops; see [`LeaseManager::gate_guard`].
    pub(crate) async fn gate_guard(&self, source: &SourceId) -> OwnedMutexGuard<()> {
        self.inner.leases.gate_guard(source).await
    }

    /// The first running, rigid, non-attached job on `source` that a start of
    /// `kind` at `tuning` with `deviation_hz` and `sideband` would repeat: the
    /// same kind string and tuning, and the same start params once both sides
    /// are read as the kind's defaults (`fm_demod` 5000 Hz, `wfm_demod` 75000 Hz,
    /// `ssb_demod` usb; a program row's job the sideband its handler's `ssb`
    /// demodulator runs, the ask's own over the demodulator's; other kinds have
    /// none). A job another job owns (an `identify` or `watch` trial child) is
    /// never named. A kind the node does not expand has no such job.
    pub(crate) fn duplicate_of(
        &self,
        source: &SourceId,
        kind: &str,
        tuning: Tuning,
        (deviation_hz, sideband): (Option<u64>, Option<Sideband>),
        handler: Option<&str>,
        options: &BTreeMap<String, serde_json::Value>,
    ) -> Option<JobId> {
        self.duplicate_of_as(
            source,
            kind,
            tuning,
            (deviation_hz, sideband),
            handler,
            options,
            true,
        )
    }

    /// [`Node::duplicate_of`], comparing the deviation only when `match_deviation`
    /// (a plan's own deviation was not asked for, so a job at any deviation counts).
    /// A mode's job repeats only on the same `handler` (the start's resolved one; a
    /// record from before handlers runs the row's own): another handler on the same
    /// band is another job.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn duplicate_of_as(
        &self,
        source: &SourceId,
        kind: &str,
        tuning: Tuning,
        (deviation_hz, sideband): (Option<u64>, Option<Sideband>),
        handler: Option<&str>,
        options: &BTreeMap<String, serde_json::Value>,
        match_deviation: bool,
    ) -> Option<JobId> {
        let k = self.expandable_kind(kind)?;
        let modes = self.inner.modes();
        let demod = k.demod(&modes);
        let own = k
            .loaded_mode(&modes)
            .ok()
            .flatten()
            .map(|m| m.own_handler());
        let runs = |r: &JobRecord| r.handler.clone().or_else(|| own.clone());
        // A program row's job runs the sideband its handler's demodulator runs: only a
        // demodulator that is `ssb` takes one, the ask's own over the demodulator's, so
        // a start naming none asks for its handler's.
        let ssb_default = match demod {
            Some(_) => None,
            None => match k.loaded_mode(&modes).ok().flatten() {
                Some(m) => {
                    let own_h = m.own_handler();
                    let h = handler.or(own.as_deref()).unwrap_or(own_h.as_str());
                    modes
                        .program_block(&m.row.id.0, h)
                        .and_then(|b| b.demod)
                        .and_then(|d| match d {
                            crate::modes::Demod::Ssb { sideband, .. } => Some(sideband),
                            _ => None,
                        })
                }
                None => None,
            },
        };
        let norm = |(d, s): (Option<u64>, Option<Sideband>)| match &demod {
            Some((b, _)) if matches!(*b, "fm_demod" | "wfm_demod") && !match_deviation => {
                (None, None)
            }
            Some((b, def)) if matches!(*b, "fm_demod" | "wfm_demod") => {
                (Some(d.or(def.deviation_hz).unwrap_or_default()), None)
            }
            Some(("ssb_demod", _)) => (None, Some(s.unwrap_or(Sideband::Usb))),
            _ => (None, s.or(ssb_default)),
        };
        let want = norm((deviation_hz, sideband));
        self.job_list()
            .into_iter()
            .find(|r| {
                r.state == JobState::Running
                    && !r.elastic
                    && r.input.is_none()
                    && r.owner.is_none()
                    && &r.source == source
                    && r.kind == kind
                    && r.tuning == tuning
                    && norm(k.start_params(&r.graph)) == want
                    && runs(r).as_deref() == handler.or(own.as_deref())
                    && &r.options == options
            })
            .map(|r| r.id)
    }

    /// Stop the jobs `replace` names, under `source`'s gate (`guard`); see
    /// [`Inner::replace_holders`].
    pub(crate) async fn replace_holders(
        &self,
        source: &SourceId,
        replace: &[JobId],
        guard: &OwnedMutexGuard<()>,
    ) -> Result<(), NodeError> {
        self.inner.replace_holders(source, replace, guard).await
    }

    /// Check the jobs `replace` names, under `source`'s gate (`guard`), stopping
    /// none; see [`Inner::check_replace`].
    pub(crate) fn check_replace(
        &self,
        source: &SourceId,
        replace: &[JobId],
        guard: &OwnedMutexGuard<()>,
    ) -> Result<(), NodeError> {
        self.inner.check_replace(source, replace, guard)
    }

    /// The running watch `graph` has the policy `params` (a set's `watch` member's): its
    /// `detect` params ([`watch::policy_of`]) equal them, a key either leaves out
    /// compared at the `detect` stage's default ([`watch::same_policy`]).
    pub(crate) fn watch_has_policy(&self, graph: &Graph, params: &serde_json::Value) -> bool {
        let schema = self
            .inner
            .registry
            .spec(crate::ops::DETECT_STAGE)
            .and_then(|s| serde_json::to_value(&s.params_schema).ok())
            .unwrap_or_default();
        watch::same_policy(&watch::policy_of(graph), params, &schema)
    }

    /// A watch's `detect` node names only this node's sources in `prefer`
    /// (`bad params on node <id>: prefer[<i>]: unknown source <id>` otherwise), its
    /// `modes`, when not `null`, only loaded, ready rows no wider than the watch's band
    /// `tuning` (see [`watch::check_modes_list`]), and in `attach` only `transcribe` and
    /// rows that ride with a demodulator, whatever their state ([`watch::check_attach`];
    /// a row that rides a job's packets is refused, since only `job_attach` on a running
    /// job attaches it).
    /// Checked at `job_start` and `graph_put` only, so a resume on a node started without
    /// one of them still runs (the watch then skips it).
    pub(crate) fn check_watch_policy(
        &self,
        graph: &Graph,
        tuning: Tuning,
    ) -> Result<(), NodeError> {
        let detects = graph
            .nodes
            .iter()
            .filter(|n| n.kind == crate::ops::DETECT_STAGE);
        let modes = self.inner.modes();
        for n in detects.clone() {
            let Some(list) = n.params.get("modes").and_then(|m| m.as_array()) else {
                continue;
            };
            let list: Vec<String> = list
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect();
            if let Err(reason) = watch::check_modes_list(&modes, &list, tuning.bandwidth_hz.0) {
                return Err(GraphError::BadParams {
                    node: n.id.clone(),
                    reason,
                }
                .into());
            }
        }
        for n in detects.clone() {
            if let Err(reason) = watch::check_attach(&modes, &n.params) {
                return Err(GraphError::BadParams {
                    node: n.id.clone(),
                    reason,
                }
                .into());
            }
        }
        let ports = self.inner.ports.read().unwrap();
        for n in detects {
            let Some(prefer) = n.params.get("prefer").and_then(|p| p.as_array()) else {
                continue;
            };
            for (i, id) in prefer.iter().enumerate() {
                let Some(id) = id.as_str() else { continue };
                if !ports.contains_key(&SourceId(id.into())) {
                    return Err(GraphError::BadParams {
                        node: n.id.clone(),
                        reason: format!("prefer[{i}]: unknown source {id}"),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    /// [`Node::job_start`], with `guard` under `source`'s gate: the lease is taken
    /// without letting the gate go. What must wait for the gate to be released
    /// (relaunching the elastic jobs a tune moved, stopping those a scan
    /// displaces) is returned, for [`Node::after_gate`] once the guard is dropped. The
    /// record keeps `opts`: the `audio_policy`, the `speech_level` and the handler (the
    /// one `graph` was expanded for, whether the start named it, what it needed and the
    /// Send to group it joins), and starts with `context` (an identify's `dwell_scale`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn job_start_gated(
        &self,
        kind: &str,
        source: SourceId,
        tuning: Tuning,
        graph: Graph,
        capture_rate_hz: Option<Hz>,
        elastic: bool,
        opts: StartOpts<StartHandler>,
        context: serde_json::Value,
        guard: Option<&OwnedMutexGuard<()>>,
        modes: Option<&Arc<crate::modes::ModeRegistry>>,
    ) -> (Result<JobId, NodeError>, AfterGate) {
        let StartOpts {
            audio_policy,
            speech_level,
            handler,
        } = opts;
        // The start's resolved options run the row's program: every expansion of the
        // job's graph gives them to its `external_decode` node.
        let mut graph = graph;
        crate::ops::inject_options(&mut graph, &handler.options);
        let rec = JobRecord {
            audio_policy,
            speech_level,
            context,
            handler: handler.handler,
            handler_named: handler.named,
            needs: handler.needs,
            options: handler.options,
            options_given: handler.options_given,
            group: handler.group,
            ..running_record(kind, source, tuning, graph, capture_rate_hz, elastic)
        };
        self.start_record_gated(rec, guard, &[], modes).await
    }

    /// [`Node::job_start_gated`] of a scan with the holders `replace` names, which
    /// the launch stops under `guard` (held whenever `replace` names any) only when
    /// the scan steps; a sweep the source grants stops none (see
    /// [`Inner::launch_replacing`]). Any other kind takes `replace` empty.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn scan_start_replacing(
        &self,
        kind: &str,
        source: SourceId,
        tuning: Tuning,
        graph: Graph,
        capture_rate_hz: Option<Hz>,
        elastic: bool,
        guard: Option<&OwnedMutexGuard<()>>,
        replace: &[JobId],
    ) -> (Result<JobId, NodeError>, AfterGate) {
        let rec = running_record(kind, source, tuning, graph, capture_rate_hz, elastic);
        self.start_record_gated(rec, guard, replace, None).await
    }

    /// The body of [`Node::job_start_gated`] and [`Node::scan_start_replacing`]: check the
    /// watch policy of the new record `rec`, then launch it under `guard`.
    async fn start_record_gated(
        &self,
        rec: JobRecord,
        guard: Option<&OwnedMutexGuard<()>>,
        replace: &[JobId],
        modes: Option<&Arc<crate::modes::ModeRegistry>>,
    ) -> (Result<JobId, NodeError>, AfterGate) {
        if let Err(e) = self.check_watch_policy(&rec.graph, rec.tuning) {
            return (Err(e), AfterGate::Nothing);
        }
        let id = rec.id.clone();
        let (r, after) = self
            .inner
            .launch_replacing(rec, guard, replace, modes)
            .await;
        (r.map(|()| id), after)
    }

    /// Run what a gated call left for after the gate (see [`AfterGate`]). Call it
    /// only once the guard is dropped.
    pub(crate) async fn after_gate(&self, after: AfterGate) {
        self.inner.after_gate(after).await;
    }

    /// The kind a job recorded as `kind` was expanded from, when the node expands its
    /// graph; see [`Inner::expandable_kind`].
    pub(crate) fn expandable_kind(&self, kind: &str) -> Option<JobKind> {
        self.inner.expandable_kind(kind)
    }

    /// Idle `port` if nobody holds it; see [`LeaseManager::idle_if_unheld`]. Not
    /// under the source's gate (it takes it).
    pub(crate) async fn idle_if_unheld(&self, port: &dyn Port) {
        self.inner.leases.idle_if_unheld(port).await;
    }

    /// Replace a job's graph, keeping its id. The graph is validated first. A
    /// `Running` job is stopped and relaunched on the new graph; any other job
    /// only has its record rewritten. If the relaunch fails (say, a lease
    /// conflict after the stop) the job is left `Stopped` with the new graph.
    /// The record's `capture_rate_hz` is cleared and `operator_graph` set: the node
    /// cannot know what an operator's graph intends, so a resume launches it as stored.
    /// Except when the job is of a built-in kind the node expanded and `graph` is its
    /// graph with only the params [`JobKind::reexpand`] carries changed (a demodulator's
    /// `squelch`, `squelch_db`, `deviation_hz`, `sideband`): the record then keeps its
    /// rate and stays the node's to re-expand at a later capture.
    pub async fn job_graph_put(&self, id: &JobId, graph: Graph) -> Result<(), NodeError> {
        self.job_graph_set(id, graph, None).await
    }

    /// Whether `graph` is what re-expanding the job `rec` would give, carrying `graph`'s
    /// params: so only carried params differ from the node's graph. Tried at the rate the
    /// record was expanded for (else the source's kept capture) with the source's kept
    /// bank, and without a bank. Makes no bank.
    fn only_carried_params_differ(&self, rec: &JobRecord, graph: &Graph) -> bool {
        let Some(kind) = self.inner.expandable_kind(&rec.kind) else {
            return false;
        };
        if rec.operator_graph || rec.input.is_some() {
            return false;
        }
        let kept = self
            .inner
            .banks
            .lock()
            .unwrap()
            .get(&rec.source)
            .map(|slot| (slot.band, slot.bank.as_ref().map(|b| 2 * b.bin_hz())));
        let Some(rate) = rec
            .capture_rate_hz
            .map(Hz)
            .or(kept.map(|(band, _)| band.bandwidth_hz))
        else {
            return false;
        };
        let bin_rates = [kept.and_then(|(_, b)| b), None];
        bin_rates.into_iter().any(|bin_rate| {
            kind.reexpand(
                &rec.source,
                rec.tuning,
                rate,
                bin_rate,
                graph,
                rec.start_opts(),
                &rec.options,
                &self.inner.modes(),
            )
            .is_ok_and(|g| {
                self.inner
                    .sinked(g, &rec.sinks)
                    .is_ok_and(|g| graph::same_pipeline(&g, graph))
            })
        })
    }

    /// [`Node::job_graph_put`] recording `capture_rate_hz` as the rate `graph` was
    /// expanded for (the node's own re-expansion of a built-in kind).
    pub(crate) async fn job_graph_set(
        &self,
        id: &JobId,
        graph: Graph,
        capture_rate_hz: Option<Hz>,
    ) -> Result<(), NodeError> {
        let mut graph = graph;
        crate::ops::fill_squelch_params(&mut graph);
        graph::validate(&graph, &self.inner.registry)?;
        // The options the graph's decoders name are resolved before the restart lock is
        // taken, so a value the row refuses is refused before a running job is stopped.
        crate::ops::check_external_options(&mut graph, &self.inner.modes())
            .map_err(NodeError::Expand)?;
        // The restart lock before the record is read: a restart of the job meanwhile
        // (briefly `stopped` inside it) has ended, so `running` and the checks below read
        // the record as it stands. Held through the restart (see `Inner::swap_graph`).
        let _restart = self.inner.restart_guard(id).await;
        let current = {
            let jobs = self.inner.jobs.lock().unwrap();
            let entry = jobs
                .get(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            entry.record.clone()
        };
        self.check_watch_policy(&graph, current.tuning)?;
        self.inner
            .check_scan_graph(&current.kind, &current.source, current.tuning, &graph)?;
        let running = current.state == JobState::Running;
        // An operator's put of the node's graph with only carried params changed keeps
        // the record's rate (and so stays re-expandable).
        let capture_rate_hz = match capture_rate_hz {
            None if self.only_carried_params_differ(&current, &graph) => {
                Some(current.capture_rate_hz)
            }
            None => None,
            Some(r) => Some(Some(r.0)),
        };
        self.inner
            .swap_graph(id, graph, capture_rate_hz, running)
            .await
    }

    /// Every job record, oldest first.
    pub fn job_list(&self) -> Vec<JobRecord> {
        let mut v: Vec<JobRecord> = self
            .inner
            .jobs
            .lock()
            .unwrap()
            .values()
            .map(|e| e.record.clone())
            .collect();
        v.sort_by(|a, b| {
            a.created_ns
                .0
                .cmp(&b.created_ns.0)
                .then_with(|| a.id.0.cmp(&b.id.0))
        });
        v
    }

    /// The running records of the Send to group `group` (their `group` is it), oldest
    /// first. The job the group is named after counts only while it runs and once a
    /// sibling has started beside it.
    pub fn group_members(&self, group: &JobId) -> Vec<JobRecord> {
        self.job_list()
            .into_iter()
            .filter(|r| r.state == JobState::Running && r.group.as_ref() == Some(group))
            .collect()
    }

    /// Put the job `id` in the Send to group `group`; see [`Inner::set_group`]. Only
    /// `job_start` with `beside` calls it, on the job it named, under that job's source's
    /// gate after the sibling launched.
    pub(crate) fn set_group(&self, id: &JobId, group: &JobId) -> Result<(), NodeError> {
        self.inner.set_group(id, group)
    }

    pub fn job_context(&self, id: &JobId) -> Option<serde_json::Value> {
        self.inner
            .jobs
            .lock()
            .unwrap()
            .get(id)
            .map(|e| e.record.context.clone())
    }

    /// Shallow JSON merge patch: each top-level key of an object `patch` is set,
    /// or removed when its value is `null`; a non-object `patch` replaces the context.
    pub fn job_context_merge(&self, id: &JobId, patch: serde_json::Value) -> Result<(), NodeError> {
        self.inner.context_merge(id, patch)
    }

    /// Hold the job `job` (`Some`) or lift its hold (`None`), on its record and on disk.
    /// A held job runs on, but the mix leaves it out and a `transcribe` attached to it
    /// keeps its lines; a lift is seen without a restart of either (the mix's next poll,
    /// the transcriber's next look).
    pub fn set_held(&self, job: &JobId, held: Option<Hold>) -> Result<(), NodeError> {
        self.inner.set_held(job, held)
    }

    /// The source's IQ history; `None` until its first block arrives.
    pub fn ring(&self, source: &SourceId) -> Option<Arc<RwLock<IqRing>>> {
        self.inner.rings.lock().unwrap().get(source).cloned()
    }

    pub fn bus(&self) -> Arc<StreamBus> {
        self.inner.bus.clone()
    }

    /// Natural job ends that could not be written to disk, one message each.
    pub fn persist_errors(&self) -> Vec<String> {
        self.inner.persist_errors.lock().unwrap().clone()
    }

    /// Transcript tees running (see `Inner::tee_transcripts`), for tests.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn debug_tee_count(&self) -> usize {
        self.inner.tees.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Tasks running for jobs' stages (each stage, IQ forwarder, scan step loop and FFT task);
    /// 0 when no job runs. `GET /health` reports it as `stages_running`.
    pub fn debug_stage_count(&self) -> usize {
        self.inner.stages.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Job `id`'s station tally in memory (see [`origin::StationTally`]), and whether it
    /// holds counts not yet written; `None` for a job the node does not hold. For tests of
    /// the run-end flush.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn debug_station_tally(&self, id: &JobId) -> Option<(BTreeMap<String, StationSeen>, bool)> {
        let jobs = self.inner.jobs.lock().unwrap();
        let tally = &jobs.get(id)?.stations;
        Some((tally.seen.clone(), tally.dirty))
    }

    /// When `source`'s open fault episode began (see [`recover::Episode`]), if one is
    /// open, for tests of what opens and closes it.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn debug_fault_episode(&self, source: &SourceId) -> Option<u64> {
        self.inner.episode_since(source)
    }

    /// Wait `d` instead of [`crate::ops::SWEEP_START_TIMEOUT_MS`] for a source to
    /// start its own sweep, for tests of a start that never returns.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn debug_set_sweep_start_timeout(&self, d: std::time::Duration) {
        *self.inner.sweep_start_timeout.lock().unwrap() = d;
    }

    /// The token of the last gated stop of `id` (see `JobEntry::gated_stop`), for tests
    /// of a `replace` that lands during a restart. Not behind `test-fixtures`: the
    /// `replace` test target, built without it, waits on it too.
    pub fn debug_gated_stop(&self, id: &JobId) -> Option<u64> {
        self.inner.jobs.lock().unwrap().get(id)?.gated_stop
    }

    /// Whether `id` is marked for a relaunch or a capture move (see `JobEntry::relaunch`,
    /// `JobEntry::move_mark`), for tests of a capture move that is refused or cut short.
    /// Not behind `test-fixtures`, as `debug_gated_stop`.
    pub fn debug_relaunch_marked(&self, id: &JobId) -> bool {
        self.inner
            .jobs
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|e| e.relaunch || e.move_mark)
    }

    /// Whether `id` has a live run (its token held and its `ended` not yet closed), for
    /// tests that no job is left `Running` with nothing running. Not behind
    /// `test-fixtures`, as `debug_gated_stop`.
    pub fn debug_has_run(&self, id: &JobId) -> bool {
        self.inner.jobs.lock().unwrap().get(id).is_some_and(|e| {
            e.cancel.is_some() && e.ended.as_ref().is_some_and(|r| r.has_changed().is_ok())
        })
    }

    /// Hold job `id`'s restart lock (see `Inner::restart_guard`), for tests of what
    /// waits on it; `None` for a job the node has no record of.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn debug_restart_guard(&self, id: &JobId) -> Option<OwnedMutexGuard<()>> {
        self.inner.restart_guard(id).await
    }

    /// A `capture_decode` of `capture` through `kind` at `band`, as a `choose`'s step 2
    /// replays a row ([`Node::capture_decode_owned`]), for tests.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn debug_capture_decode_at(
        &self,
        capture: &str,
        kind: &str,
        band: Tuning,
    ) -> Result<JobId, NodeError> {
        self.capture_decode_owned(
            capture,
            kind,
            None,
            false,
            None,
            Some(band),
            &BTreeMap::new(),
        )
        .await
    }

    /// [`Node::cutter`], for tests of what the node was given.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn debug_cutter(&self) -> Option<Arc<dyn BandCutter>> {
        self.cutter()
    }

    /// Hold `source`'s gate, for tests of what waits on it.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn debug_gate(&self, source: &SourceId) -> OwnedMutexGuard<()> {
        self.inner.leases.gate_guard(source).await
    }

    /// Stop `id` as a `replace` holding its source's gate does ([`Inner::stop_gated`]),
    /// for tests that hold that gate themselves ([`Node::debug_gate`]).
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn debug_stop_gated(&self, id: &JobId) -> Result<(), NodeError> {
        self.inner.stop_gated(id).await
    }

    /// Tune `source` to `t` unless a job holds it, under the source's gate the
    /// caller holds (`guard`) or taking it; see [`LeaseManager::tune_if_unheld`].
    /// Also whether it tuned the port: the caller then relaunches the elastic jobs
    /// there ([`Node::relaunch_elastic`]) once the gate is let go.
    pub(crate) async fn tune_if_unheld(
        &self,
        port: &dyn Port,
        t: Tuning,
        guard: Option<&OwnedMutexGuard<()>>,
    ) -> Result<(Tuning, bool), LeaseError> {
        let tuned = match guard {
            Some(g) => self.inner.leases.tune_if_unheld_locked(port, t, g).await,
            None => self.inner.leases.tune_if_unheld_tuned(port, t).await,
        };
        // A tune the faulted port refused: the node has seen the fault.
        if let Err(LeaseError::Port(_)) = &tuned {
            self.inner.note_fault_if_faulted(port.id());
        }
        tuned
    }

    /// What [`Node::hold_band`] of `want` on `port` would do, under the source's gate
    /// the caller holds, with nothing leased or tuned; see [`LeaseManager::decide`].
    // `set_start` decides every source in use before it tunes any.
    pub(crate) fn decide(
        &self,
        port: &dyn Port,
        want: Tuning,
        guard: &OwnedMutexGuard<()>,
    ) -> Decision {
        self.inner.leases.decide(port, want, guard)
    }

    /// Lease `want` on `port` as a rigid request under the source's gate the caller
    /// holds, for a holder that is no job (a fresh id, returned): granted, tuned or a
    /// conflict exactly as a rigid `job_start` of `want` would be (see
    /// [`LeaseManager::ensure_locked`]), so the jobs leased inside it afterwards join its
    /// capture untuned. The lease lives as long as the returned [`BandHold`]: drop it
    /// before the gate goes (it is released however the caller's future ends, a
    /// dropped one included); meanwhile `source_list` may list it among the holders.
    /// Also whether it tuned the port: the caller then relaunches the elastic jobs
    /// ([`Node::after_gate`]).
    pub(crate) async fn hold_band(
        &self,
        port: &dyn Port,
        want: Tuning,
        guard: &OwnedMutexGuard<()>,
    ) -> Result<(BandHold<'_>, Tuning, bool), LeaseError> {
        let holder = JobId::new();
        let held = self
            .inner
            .leases
            .ensure_locked(port, holder.clone(), want, false, guard)
            .await;
        // A tune the faulted port refused: the node has seen the fault.
        if let Err(LeaseError::Port(_)) = &held {
            self.inner.note_fault_if_faulted(port.id());
        }
        held.map(|(t, tuned)| {
            let hold = BandHold {
                node: self,
                id: holder,
            };
            (hold, t, tuned)
        })
    }

    /// Relaunch every running elastic job on `source` on its current capture; see
    /// [`Inner::relaunch_elastic`].
    pub(crate) async fn relaunch_elastic(&self, source: &SourceId) {
        let _ = self.inner.relaunch_elastic(source, None).await;
    }

    /// Where source `id` is: what its port reports itself (`from: status`), else the
    /// operator's `--source-position` entry (`from: configured`), else `None`.
    pub fn source_position(&self, id: &SourceId) -> Option<SourcePosition> {
        self.inner.source_position(id)
    }

    /// The node's station, when one is set.
    pub fn station(&self) -> Option<crate::station::Station> {
        self.inner.station.lock().unwrap().clone()
    }

    /// The region the node judges signals in: the station's, else
    /// [`crate::knowledge::DEFAULT_REGION`].
    pub fn region(&self) -> String {
        self.inner.region()
    }

    /// Store `s` as the station: written to `station.json` first, then kept in memory;
    /// a failed write leaves the old one. Jobs started afterwards see it.
    pub async fn set_station(
        &self,
        s: crate::station::Station,
    ) -> Result<crate::station::Station, NodeError> {
        crate::station::persist(&self.inner.state_dir, &s)?;
        *self.inner.station.lock().unwrap() = Some(s.clone());
        Ok(s)
    }

    /// Forget the station and remove `station.json`.
    pub async fn clear_station(&self) -> Result<(), NodeError> {
        crate::station::remove(&self.inner.state_dir)?;
        *self.inner.station.lock().unwrap() = None;
        Ok(())
    }

    /// The handler a start of `kind` that names none gets from `modes` (see
    /// [`Inner::plain_handler`]): what a set's or a plan's decoders run.
    pub(crate) fn plain_handler(
        &self,
        kind: &JobKind,
        modes: &ModeRegistry,
    ) -> Result<Option<String>, OpError> {
        self.inner.plain_handler(kind, modes)
    }

    /// The operator's handler rankings ([`crate::modes::policy::HandlerPolicy`]).
    pub fn handler_policy(&self) -> crate::modes::policy::HandlerPolicy {
        self.inner.handler_policy.lock().unwrap().clone()
    }

    /// Set `mode`'s handler ranking (`None`: the node-wide one) to `order`, an empty
    /// `order` clearing it: written to `handler-policy.json` first, then kept in memory;
    /// a failed write leaves the old policy. The ids are not checked here. The result is
    /// the whole policy.
    pub fn set_handler_policy(
        &self,
        mode: Option<&str>,
        order: Vec<String>,
    ) -> Result<crate::modes::policy::HandlerPolicy, NodeError> {
        let mut held = self.inner.handler_policy.lock().unwrap();
        let mut next = held.clone();
        match (mode, order.is_empty()) {
            (Some(m), true) => {
                next.modes.remove(m);
            }
            (Some(m), false) => {
                next.modes.insert(m.to_string(), order);
            }
            (None, _) => next.all = order,
        }
        persist_handler_policy(&self.inner.state_dir, &next)?;
        *held = next.clone();
        Ok(next)
    }

    /// The operator's choice policy ([`crate::choice_policy::ChoicePolicy`]).
    pub fn choice_policy(&self) -> crate::choice_policy::ChoicePolicy {
        self.inner.choice_policy.lock().unwrap().clone()
    }

    /// Change the choice policy with `change`, applied to a copy of the current one
    /// under the lock: written to `choice-policy.json` first, then kept in memory; a
    /// failed write leaves the old policy. The result is not validated here
    /// (`choice_policy_set` does). The result is the policy.
    pub fn set_choice_policy(
        &self,
        change: impl FnOnce(&mut crate::choice_policy::ChoicePolicy),
    ) -> Result<crate::choice_policy::ChoicePolicy, NodeError> {
        let mut held = self.inner.choice_policy.lock().unwrap();
        let mut next = held.clone();
        change(&mut next);
        persist_choice_policy(&self.inner.state_dir, &next)?;
        *held = next.clone();
        Ok(next)
    }

    /// Hold `source` at `want` without a job: a rigid lease under
    /// [`crate::lease::pin_holder`] that is never listed among the holders. Under
    /// one hold of the source's gate the `replace` jobs are stopped (see
    /// [`Node::replace_holders`]), any existing pin is set aside and the band is
    /// leased as a rigid request; a conflict keeps the old pin. The pin is then
    /// persisted in `sources/<id>.json`; a write that fails releases it and is
    /// `Io`. A tune relaunches the elastic jobs there once the gate is let go.
    /// The result is the capture, as `source_ensure`'s.
    pub async fn source_pin(
        &self,
        source: &SourceId,
        want: Tuning,
        replace: &[JobId],
    ) -> Result<Tuning, NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let guard = self.inner.leases.gate_guard(source).await;
        let leased = match self.replace_holders(source, replace, &guard).await {
            Ok(()) => self
                .inner
                .leases
                .pin_locked(port.as_ref(), want, &guard)
                .await
                .map_err(|e| {
                    if let LeaseError::Port(_) = &e {
                        self.inner.note_fault_if_faulted(source);
                    }
                    NodeError::of_lease(source, e)
                }),
            Err(e) => Err(e),
        };
        let (result, tuned) = match leased {
            Ok((got, tuned)) => match self.set_source_record(source, |r| r.pin = Some(want)) {
                Ok(()) => (Ok(got), tuned),
                Err(e) => {
                    self.inner.leases.unpin(source);
                    (Err(e), tuned)
                }
            },
            Err(e) => (Err(e), false),
        };
        drop(guard);
        // Outside the gate: the relaunched jobs' leases and the idle take it.
        if tuned {
            self.relaunch_elastic(source).await;
        }
        if let Err(e) = &result {
            // The `replace` jobs were stopped without idling the port (as for
            // `job_start`), and a pin released on a failed write held it: idle it
            // if nobody holds it now. A refused id stopped nothing.
            let stopped =
                !replace.is_empty() && !matches!(e, NodeError::UnknownJob(_) | NodeError::Other(_));
            if stopped || matches!(e, NodeError::Io(_)) {
                self.idle_if_unheld(port.as_ref()).await;
            }
        }
        result
    }

    /// Release `source`'s pin and persist `pin: null` under the source's gate, then
    /// idle the port if nothing else holds it. `Other("source <id> is not pinned")` when it has none; a
    /// write that fails is `Io`, the pin released all the same.
    pub async fn source_unpin(&self, source: &SourceId) -> Result<(), NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        // The release and the write under one hold of the gate, as `source_pin`'s
        // lease and write, so a racing pin cannot leave disk and memory disagreeing.
        let guard = self.inner.leases.gate_guard(source).await;
        if self.inner.leases.unpin(source).is_none() {
            return Err(NodeError::Other(format!(
                "source {} is not pinned",
                source.0
            )));
        }
        let written = self.set_source_record(source, |r| r.pin = None);
        drop(guard);
        // Outside the gate: the idle takes it.
        self.idle_if_unheld(port.as_ref()).await;
        written
    }

    /// Drop `source`'s cached rate figures and have its worker measure the link
    /// again ([`Port::remeasure`]), under one hold of the source's gate: a source
    /// with no worker is `Other("source <id> has no worker")`; one a rigid or
    /// time-shared lease or a pin holds, other than the `replace` jobs, is the
    /// conflict naming them ([`LeaseManager::unheld_locked`]); then the `replace`
    /// jobs are stopped ([`Node::replace_holders`]), the record's figures are no
    /// longer measurements (its `capabilities` kept with every measured cap
    /// asserted, [`sources::unmeasured`], and `measured_at_speed` cleared, persisted:
    /// a start before the new hello probes, and still knows the source when the
    /// device is away), and the port respawns its worker. The
    /// heal that follows the new hello relaunches what failed and caches the new
    /// figures with their speed ([`Inner::note_capabilities`]).
    pub async fn source_measure(
        &self,
        source: &SourceId,
        replace: &[JobId],
    ) -> Result<(), NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let guard = self.inner.leases.gate_guard(source).await;
        if port.worker().is_none() {
            return Err(NodeError::Other(format!(
                "source {} has no worker",
                source.0
            )));
        }
        self.inner
            .leases
            .unheld_locked(port.as_ref(), replace, &guard)
            .map_err(NodeError::Lease)?;
        self.replace_holders(source, replace, &guard).await?;
        let result = match self.set_source_record(source, |r| {
            r.capabilities = r.capabilities.take().map(sources::unmeasured);
            r.measured_at_speed = None;
        }) {
            Ok(()) => port.remeasure().await.map_err(gain_error),
            Err(e) => Err(e),
        };
        drop(guard);
        // The `replace` jobs were stopped without idling the port (as for
        // `source_pin`); after a failure nothing respawns it, so idle it here.
        if result.is_err() && !replace.is_empty() {
            self.idle_if_unheld(port.as_ref()).await;
        }
        result
    }

    /// Set `source`'s overall receive gain (`None`: automatic gain) through
    /// [`Port::set_gain`] and persist it in `sources/<id>.json`, to be re-applied
    /// when the node opens. A refusal is `Other` with the port's text; a write
    /// that fails is `Io`, the gain applied all the same.
    pub async fn source_set_gain(
        &self,
        source: &SourceId,
        db: Option<f64>,
    ) -> Result<GainInfo, NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let got = port.set_gain(db).await.map_err(gain_error)?;
        self.set_source_record(source, |r| r.gain = Some(GainSetting { db }))?;
        Ok(got)
    }

    /// Switch `source` to the receive input `input` (a channel and an antenna port, one
    /// of [`Port::input`]'s options) through [`Port::set_input`] and persist it in
    /// `sources/<id>.json` once the port accepted it, to be re-applied when the node
    /// opens. Takes no lease and restarts no job: every job on the source hears the new
    /// input. A refusal is `Other` with the port's text; a write that fails is `Io`, the
    /// input applied all the same.
    pub async fn source_set_input(
        &self,
        source: &SourceId,
        input: Input,
    ) -> Result<InputInfo, NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let got = port.set_input(input.clone()).await.map_err(gain_error)?;
        self.set_source_record(source, |r| r.input = Some(input))?;
        Ok(got)
    }

    /// The band `source` is pinned at, if it is.
    pub fn pinned(&self, source: &SourceId) -> Option<Tuning> {
        self.inner.leases.pinned(source)
    }

    /// Set `source`'s capture policy and persist it in `sources/<id>.json`, to be
    /// applied again when the node opens. It governs the next tune of the free
    /// source by a rigid job; a capture already held stays.
    pub fn source_set_capture(
        &self,
        source: &SourceId,
        policy: CapturePolicy,
    ) -> Result<(), NodeError> {
        self.set_source_record(source, |r| r.capture = policy)?;
        self.inner.leases.set_capture_policy(source, policy);
        Ok(())
    }

    /// `source`'s capture policy (`source_set_capture`).
    pub fn capture_policy(&self, source: &SourceId) -> CapturePolicy {
        self.inner.leases.capture_policy(source)
    }

    /// The band a rigid job's tune of the free `port` asks for; see
    /// [`LeaseManager::capture_for`].
    pub(crate) fn capture_for(&self, port: &dyn Port, want: Tuning) -> Tuning {
        self.inner.leases.capture_for(port, want)
    }

    /// Change `source`'s record with `change` and write it; on a failed write the
    /// record in memory is left as it was.
    fn set_source_record(
        &self,
        source: &SourceId,
        change: impl FnOnce(&mut SourceRecord),
    ) -> Result<(), NodeError> {
        self.inner.update_source_record(source, change)
    }

    /// Jobs currently holding a rigid lease on `source`, with the band each asked for.
    pub fn lease_holders(&self, source: &SourceId) -> Vec<(JobId, Tuning)> {
        self.inner.leases.holders(source)
    }

    /// Jobs currently following `source`'s capture on an elastic lease.
    pub fn lease_elastic(&self, source: &SourceId) -> Vec<JobId> {
        self.inner.leases.elastic_holders(source)
    }

    /// Scans holding a sweep claim on `source`: the source sweeps for them by its
    /// own means, and they hold no band.
    pub fn lease_sweepers(&self, source: &SourceId) -> Vec<JobId> {
        self.inner.leases.sweepers(source)
    }

    /// Stepped scans waiting for `source`: their lease gave way to another request (or
    /// the source was held when they started), so they hold nothing.
    pub fn lease_waiting(&self, source: &SourceId) -> Vec<JobId> {
        self.inner.leases.waiting(source)
    }

    /// `source_free`: the sources, in id order, that could take the band now
    /// ([`LeaseManager::free_sources`]: a pin over the whole band admits it), and every
    /// other source that covers it with its holders, elastic jobs, pin and fault.
    /// Sources that cannot cover the band are in neither list.
    pub fn source_free(
        &self,
        center_hz: u64,
        bandwidth_hz: u64,
    ) -> (Vec<SourceId>, Vec<crate::ops::BusySource>) {
        let mut ports: Vec<Arc<dyn Port>> =
            self.inner.ports.read().unwrap().values().cloned().collect();
        ports.sort_by(|a, b| a.id().0.cmp(&b.id().0));
        let free = self
            .inner
            .leases
            .free_sources(&ports, center_hz, bandwidth_hz);
        let busy = ports
            .iter()
            .filter(|p| crate::lease::covers(p.capabilities(), center_hz, bandwidth_hz))
            .filter(|p| !free.contains(p.id()))
            .map(|p| crate::ops::BusySource {
                id: p.id().clone(),
                holders: self
                    .lease_holders(p.id())
                    .into_iter()
                    .map(|(j, _)| j)
                    .collect(),
                elastic: self.lease_elastic(p.id()),
                pin: self.pinned(p.id()),
                fault: p.fault(),
            })
            .collect();
        (free, busy)
    }
}

impl Inner {
    /// Check the jobs `replace` names under `source`'s gate (`guard`), stopping none:
    /// `UnknownJob`, or `Other("job <id> does not hold source <src>")` for a job
    /// without a rigid lease on `source` (an elastic job never holds one).
    pub(crate) fn check_replace(
        &self,
        source: &SourceId,
        replace: &[JobId],
        guard: &OwnedMutexGuard<()>,
    ) -> Result<(), NodeError> {
        self.leases.assert_gate(source, guard);
        for id in replace {
            {
                let jobs = self.jobs.lock().unwrap();
                let Some(e) = jobs.get(id) else {
                    return Err(NodeError::UnknownJob(id.clone()));
                };
                // A job a running controller started is the controller's to stop: the
                // operator's choice is the owner (as `job_stop` refuses it).
                if let Some(owner) = &e.record.owner
                    && let Some(o) = jobs
                        .get(owner)
                        .filter(|o| o.record.state == JobState::Running)
                {
                    return Err(NodeError::Other(format!(
                        "job {} is run by {} {}: stop that job",
                        id.0, o.record.kind, owner.0
                    )));
                }
            }
            if !self.leases.holders(source).iter().any(|(j, _)| j == id) {
                return Err(NodeError::Other(format!(
                    "job {} does not hold source {}",
                    id.0, source.0
                )));
            }
        }
        Ok(())
    }

    /// Stop the jobs `replace` names, under `source`'s gate (`guard`), so the
    /// request that follows under the same guard finds the radio as they left
    /// it. Every id is checked first ([`Inner::check_replace`]), and nothing is
    /// stopped unless all pass. Each is then stopped as by [`Node::job_stop`]
    /// (persisted `Stopped`, streams unregistered) but without idling the port,
    /// and its lease is gone when this returns. A watch's kept decoders end as at a
    /// `job_stop` ([`Inner::drop_kept_stopped`]): those on `source` under this hold
    /// before the request, those on other sources by a task this does not wait for. A
    /// stop that cannot be persisted is `Io`, that job left running.
    pub(crate) async fn replace_holders(
        self: &Arc<Self>,
        source: &SourceId,
        replace: &[JobId],
        guard: &OwnedMutexGuard<()>,
    ) -> Result<(), NodeError> {
        self.check_replace(source, replace, guard)?;
        let holds = |id: &JobId| self.leases.holders(source).iter().any(|(j, _)| j == id);
        let mut seen = Vec::new();
        for id in replace {
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            self.stop_gated(id).await?;
            self.drop_kept_stopped(id, Some(source)).await;
            // Another stop may have taken the supervisor, or a restart (`graph_put`)
            // may hold the new lease on its way to the launch `record_running`
            // refuses: either release is near (nothing before it takes the gate),
            // and the request must not see the lease. Bounded, so a stage that
            // never ends cannot keep the source's gate.
            let deadline = tokio::time::Instant::now() + REPLACE_RELEASE_TIMEOUT;
            while holds(id) {
                if tokio::time::Instant::now() >= deadline {
                    return Err(NodeError::Other(format!(
                        "job {} did not release source {}",
                        id.0, source.0
                    )));
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_history_node_sizes_the_ring_to_nothing() {
        // A pcap check's scratch node asks for no ring: a whole number of 0 seconds,
        // not the one-second clamp every other node gets.
        assert_eq!(ring_seconds_for(4 << 30, 320_000_000, 0.0), 0.0);
        let kept = ring_seconds_for(4 << 30, 320_000_000, 10.0);
        assert!(kept > 0.0 && kept <= 10.0, "{kept}");
    }

    /// A port that publishes the blocks the test hands it, as a source does.
    struct Emitting {
        id: SourceId,
        caps: crate::types::Capabilities,
        tx: tokio::sync::broadcast::Sender<crate::port::IqBlock>,
    }

    impl Emitting {
        fn new(id: &str) -> Arc<Self> {
            use crate::types::{Claim, SampleFormat};
            Arc::new(Self {
                id: SourceId(id.into()),
                caps: crate::types::Capabilities {
                    tune_min_hz: Claim::Asserted(Hz(0)),
                    tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
                    max_bandwidth_hz: Claim::Asserted(Hz(2_000_000)),
                    formats: vec![SampleFormat::Cf32],
                    channels: 1,
                    rx: true,
                    tx: false,
                    remote: false,
                    push: false,
                    usable_fraction: Claim::Asserted(1.0),
                    depths: vec![],
                    sweep: None,
                },
                tx: tokio::sync::broadcast::channel(8).0,
            })
        }
    }

    #[async_trait::async_trait]
    impl Port for Emitting {
        fn id(&self) -> &SourceId {
            &self.id
        }
        fn capabilities(&self) -> &crate::types::Capabilities {
            &self.caps
        }
        async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
            Ok(t)
        }
        fn current(&self) -> Option<Tuning> {
            None
        }
        fn subscribe(&self) -> crate::port::IqReceiver {
            self.tx.subscribe()
        }
    }

    /// A node on `dir` with `seconds` of ring history and one [`Emitting`] port.
    async fn node_on(dir: &Path, seconds: f64, port: Arc<Emitting>) -> Node {
        let cfg = NodeConfig {
            source_positions: Default::default(),
            burst_policy: Default::default(),
            bursts_dir: None,
            state_dir: dir.join("state"),
            ring_seconds: seconds,
            ring_budget_bytes: u64::MAX,
            scan_dwell_ms: 20,
            backends: vec![crate::stage::Backend::Cpu],
            resume: false,
            owns_state_dir: true,
            bank_factory: None,
            modes_dir: None,
            handlers_dir: None,
            sets_dir: None,
        };
        Node::open(cfg, crate::stage::StageRegistry::new(), vec![port])
            .await
            .unwrap()
    }

    /// A block of silent samples at 2.4 MHz.
    fn silent_block() -> crate::port::IqBlock {
        crate::port::IqBlock {
            t0: Timestamp(0),
            sample_rate_hz: Hz(2_400_000),
            center_hz: Hz(100_000_000),
            samples: vec![Default::default(); 4800].into(),
        }
    }

    /// A node with no history keeps no IQ where one with history keeps some: the same
    /// blocks, the same feed, one ring and no ring.
    #[tokio::test]
    async fn a_zero_history_node_keeps_no_iq_where_one_with_history_keeps_some() {
        let (kept_dir, none_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = Emitting::new("a");
        let none = Emitting::new("a");
        let kept_node = node_on(kept_dir.path(), 10.0, kept.clone()).await;
        let none_node = node_on(none_dir.path(), 0.0, none.clone()).await;
        let source = SourceId("a".into());
        for _ in 0..3 {
            kept.tx.send(silent_block()).unwrap();
            none.tx.send(silent_block()).unwrap();
        }
        // The budgeted node's ring appearing is the proof the blocks reached the feed.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while kept_node.ring(&source).is_none() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the blocks never reached a ring"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(none_node.ring(&source).is_none());
    }

    fn rec(kind: &str, input: Option<JobId>, owner: Option<JobId>) -> JobRecord {
        JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: kind.into(),
            graph: if kind == "mix" {
                crate::ops::mix_graph(None)
            } else {
                crate::graph::Graph {
                    id: crate::graph::GraphId("g".into()),
                    nodes: vec![],
                    edges: vec![],
                }
            },
            source: SourceId("a".into()),
            tuning: Tuning {
                center_hz: Hz(476_625_000),
                bandwidth_hz: Hz(12_500),
            },
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: Timestamp(0),
            input,
            capture_rate_hz: None,
            elastic: false,
            operator_graph: false,
            owner,
            audio_policy: None,
            speech_level: None,
            stream: None,
            sinks: Vec::new(),
            handler: None,
            handler_named: false,
            needs: Vec::new(),
            options: BTreeMap::new(),
            options_given: false,
            group: None,
            replay: None,
            transient: false,
            held: None,
        }
    }

    /// A record a controller owns is recovered only while its owner runs, or comes back
    /// itself in the same source's recovery; a record no one owns is recovered as ever.
    #[test]
    fn an_owned_record_is_recovered_only_while_its_owner_lives_or_comes_back() {
        let episodes: HashMap<SourceId, recover::Episode> = ["a", "b"]
            .into_iter()
            .map(|s| (SourceId(s.into()), recover::Episode { since_ns: 0 }))
            .collect();
        let failed = |mut r: JobRecord, on: &str| {
            r.source = SourceId(on.into());
            r.state = JobState::Failed {
                reason: format!("source {on}: device unplugged"),
            };
            r
        };
        let watch = failed(rec("watch", None, None), "a");
        let w = watch.id.clone();
        let here = failed(rec("fm_demod", None, Some(w.clone())), "a");
        let elsewhere = failed(rec("fm_demod", None, Some(w.clone())), "b");
        let unowned = failed(rec("fm_demod", None, None), "b");
        let orphan = failed(rec("fm_demod", None, Some(JobId::new())), "b");
        let mut jobs: HashMap<JobId, JobEntry> = [&watch, &here, &elsewhere, &unowned, &orphan]
            .into_iter()
            .map(|r| (r.id.clone(), JobEntry::loaded(r.clone(), Timestamp(1))))
            .collect();
        let recoverable = |jobs: &HashMap<JobId, JobEntry>, id: &JobId| {
            recover::recoverable_entry(jobs, &episodes, &jobs[id])
        };
        // The owner failed with its source's fault: only a record on that source comes back.
        assert!(recoverable(&jobs, &here.id));
        assert!(!recoverable(&jobs, &elsewhere.id));
        assert!(recoverable(&jobs, &unowned.id));
        assert!(!recoverable(&jobs, &orphan.id));
        // The owner runs: both come back.
        let e = jobs.get_mut(&w).unwrap();
        e.record.state = JobState::Running;
        e.cancel = Some(CancellationToken::new());
        assert!(recoverable(&jobs, &here.id));
        assert!(recoverable(&jobs, &elsewhere.id));
        // The owner was stopped: neither does.
        let e = jobs.get_mut(&w).unwrap();
        e.record.state = JobState::Stopped;
        e.cancel = None;
        assert!(!recoverable(&jobs, &here.id));
        assert!(!recoverable(&jobs, &elsewhere.id));
        assert!(recoverable(&jobs, &unowned.id));
    }

    #[test]
    fn mixable_refuses_attached_owned_and_mix_records() {
        assert!(mixable(&rec("fm_demod", None, None)));
        assert!(!mixable(&rec("transcribe", Some(JobId::new()), None)));
        assert!(!mixable(&rec("fm_demod", None, Some(JobId::new()))));
        assert!(!mixable(&rec("mix", None, None)));
        let mut graph_mix = rec("graph", None, None);
        graph_mix.graph = crate::ops::mix_graph(None);
        assert!(!mixable(&graph_mix));
    }

    /// A job stopped while its sibling launched (`job_stop` takes no gate) gains no
    /// group, in memory or on disk; a running one joins it.
    #[tokio::test]
    async fn a_stopped_record_gains_no_group() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = NodeConfig {
            source_positions: Default::default(),
            burst_policy: Default::default(),
            bursts_dir: None,
            state_dir: dir.path().join("state"),
            ring_seconds: 1.0,
            ring_budget_bytes: u64::MAX,
            scan_dwell_ms: 20,
            backends: vec![crate::stage::Backend::Cpu],
            resume: false,
            owns_state_dir: true,
            bank_factory: None,
            modes_dir: None,
            handlers_dir: None,
            sets_dir: None,
        };
        let node = Node::open(cfg, crate::stage::StageRegistry::new(), vec![])
            .await
            .unwrap();
        let running = rec("fm_demod", None, None);
        let mut stopped = rec("fm_demod", None, None);
        stopped.state = JobState::Stopped;
        let (run_id, stop_id) = (running.id.clone(), stopped.id.clone());
        for r in [running, stopped] {
            node.inner
                .jobs
                .lock()
                .unwrap()
                .insert(r.id.clone(), JobEntry::loaded(r, Timestamp(0)));
        }
        node.set_group(&stop_id, &stop_id).unwrap();
        node.set_group(&run_id, &run_id).unwrap();
        let group = |id: &JobId| {
            let jobs = node.inner.jobs.lock().unwrap();
            jobs[id].record.group.clone()
        };
        assert_eq!(group(&stop_id), None);
        assert_eq!(group(&run_id), Some(run_id.clone()));
        let jobs_dir = &node.inner.jobs_dir;
        assert!(
            !jobs_dir.join(format!("{}.json", stop_id.0)).exists(),
            "a stopped record is not rewritten"
        );
        let on_disk: JobRecord = serde_json::from_slice(
            &std::fs::read(jobs_dir.join(format!("{}.json", run_id.0))).unwrap(),
        )
        .unwrap();
        assert_eq!(on_disk.group, Some(run_id));
    }

    #[tokio::test]
    async fn a_held_flag_outlives_its_owned_record_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = NodeConfig {
            source_positions: Default::default(),
            burst_policy: Default::default(),
            bursts_dir: None,
            state_dir: dir.path().join("state"),
            ring_seconds: 1.0,
            ring_budget_bytes: u64::MAX,
            scan_dwell_ms: 20,
            backends: vec![crate::stage::Backend::Cpu],
            resume: false,
            owns_state_dir: true,
            bank_factory: None,
            modes_dir: None,
            handlers_dir: None,
            sets_dir: None,
        };
        let node = Node::open(cfg, crate::stage::StageRegistry::new(), vec![])
            .await
            .unwrap();
        let hold = Hold {
            reason: "probation".into(),
            since_ns: 1,
        };
        // A watch's two demods, each read by a transcriber's flag (as `launch` builds its
        // hook), then stopped and forgotten as an owned record is at its run's end.
        let ids: Vec<JobId> = (0..2)
            .map(|_| {
                let r = rec("fm_demod", None, Some(JobId("watch".into())));
                let id = r.id.clone();
                let entry = JobEntry::loaded(r, Timestamp(0));
                node.inner.jobs.lock().unwrap().insert(id.clone(), entry);
                node.set_held(&id, Some(hold.clone())).unwrap();
                id
            })
            .collect();
        let flags: Vec<_> = ids
            .iter()
            .map(|id| node.inner.held_flag(id).unwrap())
            .collect();
        // The second's hold lifts just before it is forgotten.
        node.set_held(&ids[1], None).unwrap();
        {
            let mut jobs = node.inner.jobs.lock().unwrap();
            for id in &ids {
                jobs.get_mut(id).unwrap().record.state = JobState::Stopped;
            }
            node.inner.prune_history(&mut jobs);
            assert!(ids.iter().all(|id| !jobs.contains_key(id)), "forgotten");
        }
        let read = |i: usize| flags[i].load(std::sync::atomic::Ordering::SeqCst);
        assert!(read(0), "a held job dropped stays held for its transcriber");
        assert!(!read(1), "a hold lifted is seen lifted");
    }

    #[test]
    fn mixable_refuses_a_job_on_a_no_voice_plan_channel() {
        let mut ch22 = rec("fm_demod", None, None);
        ch22.tuning.center_hz = Hz(476_950_000);
        assert!(!mixable(&ch22));
        let mut ch20 = rec("fm_demod", None, None);
        ch20.tuning.center_hz = Hz(476_900_000);
        assert!(mixable(&ch20));
    }

    /// An old session that holds nothing goes at the open of a serving node (it owns the state
    /// directory and resumes); a read-only one, or one that does not resume, removes nothing.
    #[tokio::test]
    async fn open_sweeps_sessions_only_where_it_serves() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let store = crate::sessions::SessionStore::open(&state).unwrap();
        let session = |job: &str, ended_ns: u64| crate::sessions::Session {
            job: JobId(job.into()),
            kind: "graph".into(),
            source: SourceId("rx".into()),
            center_hz: Hz(433_920_000),
            bandwidth_hz: Hz(12_500),
            captures: Vec::new(),
            features: serde_json::Value::Null,
            graph: crate::graph::Graph {
                id: crate::graph::GraphId("g".into()),
                nodes: Vec::new(),
                edges: Vec::new(),
            },
            hypotheses: serde_json::Value::Null,
            frame_decode: serde_json::Value::Null,
            outcome: crate::sessions::Outcome::None,
            started_ns: 1,
            ended_ns,
        };
        store.write(&session("old", 2)).unwrap();
        store.write(&session("fresh", now().0)).unwrap();
        // Lists a capture that is not in `bursts/`: the capture sweep takes it.
        let mut gone = session("gone", now().0);
        gone.captures = vec!["absent".into()];
        store.write(&gone).unwrap();
        let cfg = |owns_state_dir, resume| NodeConfig {
            source_positions: Default::default(),
            burst_policy: Default::default(),
            bursts_dir: None,
            state_dir: state.clone(),
            ring_seconds: 1.0,
            ring_budget_bytes: u64::MAX,
            scan_dwell_ms: 20,
            backends: vec![crate::stage::Backend::Cpu],
            resume,
            owns_state_dir,
            bank_factory: None,
            modes_dir: None,
            handlers_dir: None,
            sets_dir: None,
        };
        let jobs = |node: &Node| {
            let mut v: Vec<String> = node.sessions().into_iter().map(|s| s.job.0).collect();
            v.sort();
            v
        };
        // Read-only, and a one-shot that owns the directory but does not resume: nothing goes.
        for (owns, resume) in [(false, false), (true, false)] {
            let node = Node::open(
                cfg(owns, resume),
                crate::stage::StageRegistry::new(),
                vec![],
            )
            .await
            .unwrap();
            assert_eq!(jobs(&node), ["fresh", "gone", "old"], "owns {owns}");
        }
        // A serving node sweeps both.
        let node = Node::open(cfg(true, true), crate::stage::StageRegistry::new(), vec![])
            .await
            .unwrap();
        assert_eq!(jobs(&node), ["fresh"]);
    }
}
