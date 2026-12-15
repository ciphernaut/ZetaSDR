//! Command line: one subcommand per `Op` variant, plus `serve`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use zeta_core::graph::Graph;
use zeta_core::modes::{Family, ModeState, Role as ModeRole};
use zeta_core::ops::{
    AudioPolicy, JobKind, Levelling, Modulation, Op, OpError, ScanMethod, Sideband, SignalBand,
};
use zeta_core::signatures::SignatureState;
use zeta_core::station::{Antenna, AntennaKind, Station};
use zeta_core::types::{
    Baud, Hz, JobId, Selection, SourceId, Span, StreamId, StreamKind, Timestamp,
};

use crate::sources::{self, PluginSpec, SourceSpec};

#[derive(Debug, Parser)]
#[command(
    name = "zeta",
    version,
    about = "ZetaSDR node: apply one operation, or serve until Ctrl-C"
)]
pub struct Cli {
    /// Node state directory [default: $XDG_STATE_HOME/zetasdr or ~/.local/state/zetasdr]
    #[arg(long, global = true, value_name = "PATH")]
    pub state_dir: Option<PathBuf>,
    /// Register a SigMF recording as source <ID> (repeatable)
    #[arg(long = "source-file", global = true, value_name = "ID=PATH.sigmf-meta[,tune_min_hz=N,tune_max_hz=M]", value_parser = sources::parse_file)]
    source_files: Vec<SourceSpec>,
    /// Register a SoapySDR device as source <ID>; ARGS are SoapySDR device arguments,
    /// e.g. driver=hackrf,serial=... (repeatable; needs a build with --cfg soapy)
    #[arg(long = "source-soapy", global = true, value_name = "ID=ARGS", value_parser = sources::parse_soapy)]
    source_soapy: Vec<SourceSpec>,
    /// Open --source-soapy devices inside this process instead of a supervised worker
    /// child (diagnosis only: a driver crash then ends the node)
    #[arg(long, global = true)]
    pub soapy_in_process: bool,
    /// Register a KiwiSDR as source <ID> (repeatable). The password is never printed,
    /// but like --secret it is visible in `ps`; prefer ZETA_KIWI_PASSWORD_<ID> (ID
    /// upper-cased, other characters as `_`), used when there is no /PASSWORD
    #[arg(
        long = "source-kiwi",
        global = true,
        value_name = "ID=HOST:PORT[/PASSWORD]"
    )]
    source_kiwi: Vec<String>,
    /// Say where source <ID> is, in degrees and metres (repeatable); a source that reports
    /// its own position (a KiwiSDR with GPS) overrides it. The station stays the node's
    #[arg(
        long = "source-position",
        global = true,
        value_name = "ID=LAT,LON[,ALT_M]"
    )]
    source_position: Vec<String>,
    /// Use source SOURCE of the ZetaSDR node at URL (http://HOST:PORT) as source <ID>
    /// (repeatable). Its secret comes from ZETA_NODE_SECRET_<ID> (ID upper-cased, other
    /// characters as `_`) and is never printed. Requests are capped at 250000 Hz wide
    /// unless max_bandwidth_hz=N (1-20000000) widens it
    #[arg(
        long = "source-node",
        global = true,
        value_name = "ID=SOURCE@URL[,max_bandwidth_hz=N]",
        value_parser = sources::parse_node
    )]
    source_node: Vec<SourceSpec>,
    /// Receive VITA 49.2 (VRT) packets on UDP ADDR:PORT as source <ID> (repeatable). ADDR
    /// must be a LAN address (0.0.0.0 listens on every interface); the sender sets the
    /// frequency and rate, and a job's band must lie inside it
    #[arg(
        long = "source-vrt",
        global = true,
        value_name = "ID=udp://ADDR:PORT",
        value_parser = sources::parse_vrt
    )]
    source_vrt: Vec<SourceSpec>,
    /// Register the program at absolute PATH as stage kind KIND (repeatable); probed at startup
    #[arg(long = "plugin", global = true, value_name = "KIND=PATH", value_parser = sources::parse_plugin)]
    pub plugins: Vec<PluginSpec>,
    /// Directory of the operator's mode rows (*.json), read after the built-in ones; a row
    /// with a built-in id replaces it [default: $XDG_CONFIG_HOME/zetasdr/modes or
    /// ~/.config/zetasdr/modes]
    #[arg(long, global = true, value_name = "PATH")]
    pub modes_dir: Option<PathBuf>,
    /// Directory of the operator's handler files (*.json), read after the built-in ones,
    /// each adding a program to the modes it lists; a file with a built-in id replaces it
    /// [default: $XDG_CONFIG_HOME/zetasdr/handlers or ~/.config/zetasdr/handlers]
    #[arg(long, global = true, value_name = "PATH")]
    pub handlers_dir: Option<PathBuf>,
    /// Never open video device DEVICE for pictures, not even to try it: a render node's
    /// path, a PCI address or a driver name such as nvidia (repeatable). While any is given,
    /// matching a device or not, a picture pipeline that cannot name its device is not
    /// used; one that matches no device is said at start. A device the node's account can
    /// never open is tried again at every start (some seconds to tens of seconds of
    /// low-priority work) until it is reserved
    #[arg(long = "av-reserve", global = true, value_name = "DEVICE")]
    pub av_reserve: Vec<String>,
    /// Keep picture pipelines on a video device with less than a tenth of its memory free
    /// in the order (after those on free devices)
    #[arg(long, global = true)]
    pub av_busy_ok: bool,
    /// Put these picture pipelines first in the order, in this order
    #[arg(long, global = true, value_name = "ROW[,ROW]", value_delimiter = ',')]
    pub av_prefer: Vec<String>,
    /// Run no picture pipeline trials, for tests and constrained hosts: the order is
    /// --av-prefer, then jpeg, each untried
    #[arg(long, global = true)]
    pub av_no_trial: bool,
    /// Directory of the operator's themes (one folder each), read after the built-in ones;
    /// a theme with a built-in id replaces it [default: $XDG_CONFIG_HOME/zetasdr/themes or
    /// ~/.config/zetasdr/themes]
    #[arg(long, global = true, value_name = "PATH")]
    pub themes_dir: Option<PathBuf>,
    /// Directory of the operator's named sets (*.json), read after the built-in ones; a set
    /// with a built-in id replaces it [default: $XDG_CONFIG_HOME/zetasdr/sets or
    /// ~/.config/zetasdr/sets]
    #[arg(long, global = true, value_name = "PATH")]
    pub sets_dir: Option<PathBuf>,
    /// Directory of the operator's register queries (<provider>/<id>.json), read after the
    /// built-in ones; a query with a built-in provider and id replaces it
    #[arg(long, global = true, env = "ZETA_REGISTERS_DIR", value_name = "DIR")]
    pub registers_dir: Option<PathBuf>,
    /// Directory under which each external program run makes its own subdirectory for its
    /// fifo; made with mode 0700 when missing, and `serve` stops at startup when it cannot
    /// be used [default: <state dir>/run]
    #[arg(long, global = true, env = "ZETA_RUN_DIR", value_name = "PATH")]
    pub run_dir: Option<PathBuf>,
    #[command(flatten)]
    pub speech: SpeechArgs,
    /// Every source flag parsed, file then soapy then kiwi then node then vrt (filled by
    /// `try_parse_checked`).
    #[arg(skip)]
    sources: Vec<SourceSpec>,
    /// Every `--source-position` parsed (filled by `try_parse_checked`).
    #[arg(skip)]
    source_positions: std::collections::BTreeMap<SourceId, zeta_core::types::SourcePosition>,
    /// Memory budget in MB for one source's IQ ring (default: a quarter of RAM, at most 4 GiB)
    #[arg(long, global = true, env = "ZETA_RING_BUDGET_MB", value_name = "MB")]
    pub ring_budget_mb: Option<u64>,
    /// Keep at most MB megabytes of unpinned burst captures (default 256); the oldest go first
    #[arg(
        long,
        global = true,
        env = "ZETA_BURSTS_KEEP_MB",
        value_name = "MB",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub bursts_keep_mb: Option<u64>,
    /// Keep at most MB megabytes of unpinned trial slices (a `choose` job's; default 64), counted apart from the burst captures
    #[arg(
        long,
        global = true,
        env = "ZETA_BURSTS_TRIAL_MB",
        value_name = "MB",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub bursts_trial_mb: Option<u64>,
    /// Drop unpinned burst captures older than DAYS days (default 7)
    #[arg(
        long,
        global = true,
        env = "ZETA_BURSTS_KEEP_DAYS",
        value_name = "DAYS",
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub bursts_keep_days: Option<u32>,
    /// Keep at most BYTES of a program's stored files (`state_dir/artefacts`; default 1 GiB), the longest-stored first
    #[arg(
        long,
        global = true,
        env = "ZETA_ARTEFACTS_KEEP_BYTES",
        value_name = "BYTES",
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    pub artefacts_keep_bytes: Option<u64>,
    /// Keep the samples of unpinned burst captures and trial slices in PATH (a tmpfs the
    /// operator mounts, say) instead of the state directory; a pin moves them into it. PATH
    /// must be outside the state directory
    #[arg(long, global = true, env = "ZETA_BURSTS_DIR", value_name = "PATH")]
    pub bursts_dir: Option<PathBuf>,
    /// Attach the ACMA register service (MCP over HTTP) as a knowledge provider; `reach_km=N`
    /// overrides its search bound, `propagation=PATH` names a JSON file of propagation
    /// assumptions (any of k_factor, beyond_horizon_db_per_km, off_beam_default_db,
    /// ground_wave_km, skywave_min_hz, skywave_max_hz, in_range_floor_dbm, search_margin,
    /// assumed_site_height_m; the rest keep their defaults)
    #[arg(
        long = "knowledge-acma",
        global = true,
        env = "ZETA_KNOWLEDGE_ACMA",
        value_name = "URL[,reach_km=N][,propagation=PATH]"
    )]
    knowledge_acma_raw: Option<String>,
    /// `--knowledge-acma` parsed (filled by `try_parse_checked`).
    #[arg(skip)]
    pub knowledge_acma: Option<sources::AcmaFlag>,
    /// Machine-readable JSON output (the default when stdout is not a terminal;
    /// no human format exists yet, so output is always JSON)
    #[arg(long, global = true)]
    pub json: bool,
    /// Send the operation to a running `zeta serve` at URL instead of opening a local node
    #[arg(long, global = true, env = "ZETA_NODE", value_name = "URL")]
    pub node: Option<String>,
    /// Shared secret for --node and serve --listen. Visible in `ps` when given on the
    /// command line; prefer the ZETA_SECRET environment variable
    #[arg(
        long,
        global = true,
        env = "ZETA_SECRET",
        hide_env_values = true,
        value_name = "SECRET"
    )]
    pub secret: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// The operator's policy over the video devices: `--av-reserve`, `--av-busy-ok`,
    /// `--av-prefer` and `--av-no-trial`.
    pub fn av_policy(&self) -> zeta_core::host::AvPolicy {
        zeta_core::host::AvPolicy {
            reserve: self.av_reserve.clone(),
            busy_ok: self.av_busy_ok,
            prefer: self.av_prefer.clone(),
            no_trial: self.av_no_trial,
        }
    }

    /// The burst store's policy: the defaults, with `--bursts-keep-mb` and
    /// `--bursts-keep-days` where given. The store is expired at open only when one of
    /// them was given (the caller also turns that on for `serve` and off for a one-shot
    /// under a running serve), so a plain one-shot never applies the default policy to
    /// captures `zeta serve` keeps under its own. The artefact store's open-time expiry
    /// is switched on by `--artefacts-keep-bytes` alone: each store's policy is set by
    /// its own flags, never by another store's.
    pub fn burst_policy(&self) -> zeta_core::bursts::BurstPolicy {
        let d = zeta_core::bursts::BurstPolicy::default();
        zeta_core::bursts::BurstPolicy {
            keep_bytes: self
                .bursts_keep_mb
                .map_or(d.keep_bytes, |mb| mb.saturating_mul(1 << 20)),
            keep_days: self.bursts_keep_days.unwrap_or(d.keep_days),
            trial_keep_bytes: self
                .bursts_trial_mb
                .map_or(d.trial_keep_bytes, |mb| mb.saturating_mul(1 << 20)),
            expire_at_open: self.bursts_keep_mb.is_some()
                || self.bursts_keep_days.is_some()
                || self.bursts_trial_mb.is_some(),
            artefacts_keep_bytes: self.artefacts_keep_bytes.unwrap_or(d.artefacts_keep_bytes),
            artefacts_expire_at_open: self.artefacts_keep_bytes.is_some(),
        }
    }

    /// Parse the command line, then check the source and plugin flags: `--source-kiwi`
    /// values are parsed here (so clap never echoes a password), each `--source-node`
    /// needs its `ZETA_NODE_SECRET_<ID>` (unless `--node` rejects the flag anyway), and a
    /// source id or a plugin kind given twice is refused.
    pub fn try_parse_checked() -> Result<Self, clap::Error> {
        Self::try_parse_checked_from(std::env::args_os())
    }

    /// [`Cli::try_parse_checked`] over `args` (the first being the program name).
    pub fn try_parse_checked_from<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        use clap::{CommandFactory, FromArgMatches};
        let matches = Self::command().try_get_matches_from(args)?;
        let mut cli = Self::from_arg_matches(&matches)?;
        // The node-local flags an environment variable can set: with `--node` the
        // environment's values are ignored and only an explicit command-line flag is
        // refused, so a shell that sources the serving node's settings still talks to it.
        if cli.node.is_some() {
            let from_env =
                |id: &str| matches.value_source(id) != Some(clap::parser::ValueSource::CommandLine);
            if from_env("knowledge_acma_raw") {
                cli.knowledge_acma_raw = None;
            }
            if from_env("registers_dir") {
                cli.registers_dir = None;
            }
            if from_env("run_dir") {
                cli.run_dir = None;
            }
            if from_env("bursts_keep_mb") {
                cli.bursts_keep_mb = None;
            }
            if from_env("bursts_trial_mb") {
                cli.bursts_trial_mb = None;
            }
            if from_env("bursts_keep_days") {
                cli.bursts_keep_days = None;
            }
            if from_env("artefacts_keep_bytes") {
                cli.artefacts_keep_bytes = None;
            }
            if from_env("bursts_dir") {
                cli.bursts_dir = None;
            }
        }
        cli.checked()
    }

    fn checked(mut self) -> Result<Self, clap::Error> {
        use clap::CommandFactory;
        use clap::error::ErrorKind;
        let err = |kind, msg: String| Err(Self::command().error(kind, msg));
        if self.speech.backends_named() > 1 {
            return err(ErrorKind::ArgumentConflict, SPEECH_EXCLUSIVE.to_string());
        }
        if let Some(raw) = self.knowledge_acma_raw.take() {
            match sources::parse_knowledge_acma(&raw) {
                Ok(k) => self.knowledge_acma = Some(k),
                Err(e) => return err(ErrorKind::ValueValidation, e),
            }
        }
        let mut sources = std::mem::take(&mut self.source_files);
        sources.append(&mut self.source_soapy);
        for raw in std::mem::take(&mut self.source_kiwi) {
            match sources::parse_kiwi(&raw) {
                Ok(s) => sources.push(s),
                Err(e) => return err(ErrorKind::ValueValidation, format!("--source-kiwi: {e}")),
            }
        }
        for spec in std::mem::take(&mut self.source_node) {
            if self.node.is_none()
                && let Err(e) = sources::node_secret(spec.id())
            {
                return err(ErrorKind::MissingRequiredArgument, e);
            }
            sources.push(spec);
        }
        sources.append(&mut self.source_vrt);
        let mut ids = std::collections::HashSet::new();
        for s in &sources {
            if !ids.insert(s.id()) {
                let id = s.id();
                return err(
                    ErrorKind::ArgumentConflict,
                    format!("source id {id:?} given more than once"),
                );
            }
        }
        for raw in std::mem::take(&mut self.source_position) {
            let (id, pos) = match sources::parse_source_position(&raw) {
                Ok(v) => v,
                Err(e) => {
                    return err(
                        ErrorKind::ValueValidation,
                        format!("--source-position: {e}"),
                    );
                }
            };
            if !ids.contains(id.as_str()) {
                return err(
                    ErrorKind::ValueValidation,
                    format!("--source-position: unknown source {id}"),
                );
            }
            self.source_positions.insert(SourceId(id), pos);
        }
        let mut kinds = std::collections::HashSet::new();
        for p in &self.plugins {
            if !kinds.insert(&p.kind) {
                let kind = &p.kind;
                return err(
                    ErrorKind::ArgumentConflict,
                    format!("plugin kind {kind:?} given more than once"),
                );
            }
        }
        self.sources = sources;
        Ok(self)
    }

    /// The sources to attach: `--source-file`, then `--source-soapy`, then `--source-kiwi`,
    /// then `--source-node`, then `--source-vrt`, each in flag order.
    pub fn sources(&self) -> Vec<SourceSpec> {
        self.sources.clone()
    }

    /// The `--source-position` entries, by source id.
    pub fn source_positions(
        &self,
    ) -> std::collections::BTreeMap<SourceId, zeta_core::types::SourcePosition> {
        self.source_positions.clone()
    }

    /// Whether any flag that configures the local node (sources, plugins, state dir, modes,
    /// themes, sets and registers dirs, `--knowledge-acma`, `--bursts-*`; with `--node`
    /// their environment variables were already dropped by `try_parse_checked`) was given.
    pub fn configures_local_node(&self) -> bool {
        !self.sources.is_empty()
            || !self.plugins.is_empty()
            || self.state_dir.is_some()
            || self.modes_dir.is_some()
            || self.handlers_dir.is_some()
            || self.themes_dir.is_some()
            || self.sets_dir.is_some()
            || self.registers_dir.is_some()
            || self.run_dir.is_some()
            || self.knowledge_acma.is_some()
            || self.bursts_keep_mb.is_some()
            || self.bursts_keep_days.is_some()
            || self.bursts_trial_mb.is_some()
            || self.bursts_dir.is_some()
            || self.artefacts_keep_bytes.is_some()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Sources attached to the node
    #[command(subcommand)]
    Source(SourceCmd),
    /// Persistent jobs
    #[command(subcommand)]
    Job(JobCmd),
    /// IQ captures from a source ring
    #[command(subcommand)]
    Iq(IqCmd),
    /// Streams on the node bus
    #[command(subcommand)]
    Stream(StreamCmd),
    /// Job graphs
    #[command(subcommand)]
    Graph(GraphCmd),
    /// Band plans and known signal signatures
    #[command(subcommand)]
    Knowledge(KnowledgeCmd),
    /// The licensed transmitters a signal may come from
    #[command(subcommand)]
    Origin(OriginCmd),
    /// What a licence register holds
    #[command(subcommand)]
    Register(RegisterCmd),
    /// The register queries (local; not an operation)
    #[command(subcommand)]
    Registers(RegistersCmd),
    /// The channel plans the node knows (e.g. uhf_cb_au) with their channels
    Plans {
        /// Only this plan
        #[arg(long, value_name = "ID")]
        plan: Option<String>,
    },
    /// Start a kind on every channel of a channel plan
    #[command(subcommand)]
    Plan(PlanCmd),
    /// Listen to many channels as one audio stream
    #[command(subcommand)]
    Mix(MixCmd),
    /// Work a burst capture's bits
    #[command(subcommand)]
    Bits(BitsCmd),
    /// The choice policy: how far `classify`'s choice goes
    #[command(subcommand)]
    Choice(ChoiceCmd),
    /// The node's station: position, region and antennas
    #[command(subcommand)]
    Station(StationCmd),
    /// The burst captures the node stored
    #[command(subcommand)]
    Capture(CaptureCmd),
    /// The packet captures `packets` jobs wrote (pcapng, for Wireshark)
    #[command(subcommand)]
    Packets(PacketsCmd),
    /// The files a program row stored (`artefacts`)
    #[command(subcommand)]
    Artefacts(ArtefactsCmd),
    /// The learned signatures: proposals waiting for the operator, and accepted ones
    #[command(subcommand)]
    Signature(SignatureCmd),
    /// Many jobs at once
    #[command(subcommand)]
    Jobs(JobsCmd),
    /// The decoder modes the node knows
    #[command(subcommand)]
    Modes(ModesCmd),
    /// The handlers of the decoder modes, and the policy that picks one
    #[command(subcommand)]
    Handlers(HandlersCmd),
    /// The themes the page can use
    #[command(subcommand)]
    Themes(ThemesCmd),
    /// The named sets the node knows (airband, airband_vhf, airband_vhf_and_sos, ais, pagers_au, the operator's own)
    Sets,
    /// Start or stop a named set
    #[command(subcommand)]
    Set(SetCmd),
    /// Run every classifier over a selection of a source ring
    Classify(SelectionArgs),
    /// The node's measured view of its host: the CPU, and the picture pipelines the trials
    /// found
    Host {
        /// Run the trials again first and wait for them (tens of seconds; needs --node)
        #[arg(long)]
        probe: bool,
    },
    /// JSON schemas of operations, results and errors
    Schema,
    /// Print OPERATING.md rendered from the operation schema; --check compares it to the committed file
    /// (`agents-md` is the command's older name and still runs it)
    #[command(alias = "agents-md")]
    OperatingGuide {
        /// Exit 1 if the committed OPERATING.md (or the page or skill asked for) differs from the rendering
        #[arg(long)]
        check: bool,
        /// Wrap the guide as a Claude Code skill (SKILL.md); with --check compare skills/zetasdr/SKILL.md
        #[arg(long, conflicts_with = "page")]
        skill: bool,
        /// Render a reference page instead: `modes` (docs/reference/modes.md) or `errors`
        /// (docs/reference/errors.md)
        #[arg(long, value_enum)]
        page: Option<GuidePage>,
        /// With --check, compare this file instead of the committed one
        #[arg(long, requires = "check")]
        file: Option<PathBuf>,
    },
    /// The ops log in the state directory (local; not an operation)
    #[command(subcommand)]
    Ops(OpsCmd),
    /// The transcript log in the state directory (local; not an operation)
    #[command(subcommand)]
    Transcripts(TranscriptsCmd),
    /// The event log in the state directory (local; not an operation)
    #[command(subcommand)]
    Events(EventsCmd),
    /// Run the node, resuming persisted jobs, until Ctrl-C
    Serve(ServeArgs),
    /// Let a local model call the node's operations to satisfy a request
    Ask(AskArgs),
    /// SoapySDR devices attached to this machine (local; not an operation)
    #[command(subcommand)]
    Soapy(SoapyCmd),
    /// Serve one SoapySDR device over stdin and stdout for the node that spawned it
    /// (the node's own child; not an operator command)
    #[command(hide = true)]
    SoapyWorker(SoapyWorkerArgs),
    /// Serve a packet file as a live job's packet output, for `zeta modes check`'s
    /// `pcap` cases (not an operator command)
    #[command(hide = true)]
    PcapReplay(PcapReplayArgs),
}

/// `zeta pcap-replay`: the replayer a pcap check's parent handler runs.
#[derive(Debug, Clone, Args)]
pub struct PcapReplayArgs {
    /// The packet file: classic pcap, or pcapng of one section and one interface
    #[arg(long)]
    pub file: PathBuf,
    /// The loopback port the node reads the job's packet stream from
    #[arg(long)]
    pub packet_port: u16,
    /// The file the check writes once the rider has attached; the packets are held
    /// until it exists
    #[arg(long)]
    pub release: PathBuf,
}

/// `zeta soapy-worker`: the device a node's `--source-soapy` names, served to that node.
#[derive(Debug, Clone, Args)]
pub struct SoapyWorkerArgs {
    /// The source id the device serves as
    #[arg(long)]
    pub id: String,
    /// SoapySDR device arguments, zeta's own gain=, ppm=, max_rate_hz= and bits=
    /// included
    #[arg(long)]
    pub args: String,
    /// The rate cap an earlier open measured, reported again without probing the
    /// device's rates
    #[arg(long, value_name = "HZ")]
    pub rate_cap_hz: Option<u64>,
    /// The rate cap an earlier open measured at one sample depth of the device's
    /// link, reported again without probing that depth; once per depth
    #[arg(long = "depth-cap", value_name = "BITS:HZ", value_parser = depth_cap)]
    pub depth_cap: Vec<String>,
    /// The link speed the passed-back caps were measured at (as the device's
    /// attachment names it, `5000` for USB 3); on a link of another speed the
    /// worker ignores them and measures again
    #[arg(long, value_name = "SPEED")]
    pub measured_at_speed: Option<String>,
    /// The inherited descriptor of the node's shared-memory ring; blocks go through
    /// it rather than the stdout pipe
    #[arg(long, value_name = "FD")]
    pub ring_fd: Option<i32>,
    /// Report the rate probe's progress on stdout before the hello
    #[arg(long)]
    pub progress: bool,
}

#[derive(Debug, Subcommand)]
pub enum JobsCmd {
    /// Stop every running job matching the filters (none: every job), except elastic
    /// jobs and those another job owns
    Stop {
        /// Only this source
        #[arg(long)]
        source: Option<String>,
        /// Only this kind
        #[arg(long, value_parser = parse_job_kind)]
        kind: Option<JobKind>,
        /// Only jobs on a channel of this plan
        #[arg(long, value_name = "ID")]
        plan: Option<String>,
        /// Only jobs on a channel of this group of the plan (from `zeta plans`)
        #[arg(long, value_name = "ID", requires = "plan")]
        group: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum MixCmd {
    /// Start a mix: one audio stream summing every job with audio output on the sources
    Start {
        /// Only the audio of jobs on these sources (default: every source)
        #[arg(long, value_name = "ID[,ID]", value_delimiter = ',')]
        sources: Option<Vec<String>>,
    },
}

#[derive(Debug, Subcommand)]
pub enum BitsCmd {
    /// Start the replay-demod-clock-slice-view chain over a capture's set, from its
    /// feature record (no radio, no lease)
    Start {
        /// A capture id (from `capture list`)
        #[arg(long, value_name = "ID")]
        capture: String,
        /// The demodulator; absent = the layer-1 label's
        #[arg(long, value_enum)]
        modulation: Option<ModulationArg>,
        /// The symbol rate in baud; absent = the feature record's
        #[arg(long, value_name = "N")]
        symbol_rate_baud: Option<u32>,
        /// The modulation order; absent = the feature record's, else 2
        #[arg(long, value_name = "N")]
        order: Option<u8>,
        /// After starting, tail the slicer's `bits` events, stop the job and print
        /// `[job_result, frames_result, {"stopped": true}]` (one-shot only)
        #[arg(long, value_name = "MAX_FRAMES,TIMEOUT_MS", value_parser = parse_then_tail)]
        then_tail: Option<ThenTail>,
        /// With --then-tail: leave the job running after the tail
        #[arg(long, requires = "then_tail")]
        keep: bool,
    },
}

/// `operating-guide --page`: a generated reference page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GuidePage {
    /// docs/reference/modes.md, from the embedded mode rows and handler files
    Modes,
    /// docs/reference/errors.md, from the error schema
    Errors,
}

/// `bits start --modulation`, mirroring `Modulation`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ModulationArg {
    Fsk,
    Psk,
    Ook,
}

impl From<ModulationArg> for Modulation {
    fn from(m: ModulationArg) -> Self {
        match m {
            ModulationArg::Fsk => Modulation::Fsk,
            ModulationArg::Psk => Modulation::Psk,
            ModulationArg::Ook => Modulation::Ook,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum CaptureCmd {
    /// List the captures, newest first; with --center-hz and --bandwidth-hz only those
    /// overlapping that band
    List {
        /// The band's centre, Hz (with --bandwidth-hz)
        #[arg(long, requires = "bandwidth_hz")]
        center_hz: Option<u64>,
        /// The band's width, Hz (with --center-hz)
        #[arg(long, requires = "center_hz")]
        bandwidth_hz: Option<u64>,
    },
    /// Print one capture's record and its SigMF meta
    Show {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
    },
    /// Run the classifiers over a capture's window
    Classify {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
    },
    /// Delete a capture and its files (a pinned one is refused)
    Delete {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
    },
    /// Pin a capture: never expired nor deleted; with --bursts-dir its samples move into
    /// the state directory
    Pin {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
    },
    /// Unpin a capture: it expires with the rest again
    Unpin {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
    },
    /// Replay a capture's set into a decoder mode's handler, paced in real time (no
    /// radio, no lease); the job's events go to the `replay` feed. Locally it waits for
    /// the replay to end and prints its record, the note saying what was decoded; with
    /// `--node` it prints the job at once
    Decode {
        /// A capture id (from `capture list`)
        #[arg(long, value_name = "ID")]
        capture: String,
        /// The decoder mode's id (from `modes list`), e.g. `aprs_decode`
        #[arg(long, value_name = "MODE")]
        kind: String,
        /// The mode's handler (`handlers list`); absent = the handler policy's choice
        #[arg(long, value_name = "ID")]
        handler: Option<String>,
        /// Write the handler's packets to a capture file from the first sample (the
        /// handler must give packets)
        #[arg(long)]
        packets: bool,
        /// A mode only: an option the replayed row's `decoder.options` declares, as
        /// `--option name=value` (a number for a range option, one of its words
        /// otherwise); repeatable; absent = each option's default
        #[arg(long = "option", value_name = "NAME=VALUE")]
        option: Vec<OptionArg>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PacketsCmd {
    /// List the packet captures, newest first
    List,
    /// Delete a packet capture and its file (one being written is refused)
    Delete {
        /// A packet capture id (from `packets list`)
        #[arg(long)]
        capture: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ArtefactsCmd {
    /// List the stored artefacts (the files program rows wrote), oldest first
    List,
    /// Delete a stored artefact and its file
    Delete {
        /// An artefact id (from `artefacts list`)
        #[arg(long)]
        artefact: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SignatureCmd {
    /// List the learned signatures, newest first; with --state only those in that state
    List {
        /// Only this state: proposed, accepted, rejected, superseded or retracted
        #[arg(long, value_name = "S", value_parser = parse_signature_state)]
        state: Option<SignatureState>,
    },
    /// Print one signature's record
    Show {
        /// A signature id (from `signature list`)
        #[arg(long)]
        id: String,
    },
    /// Propose a signature by hand from a capture
    Propose {
        /// A capture id (from `capture list`)
        #[arg(long)]
        capture: String,
        /// The signature's name [default: the node's, `<modulation> <width> kHz at <MHz>`]
        #[arg(long)]
        name: Option<String>,
        /// A JSON file holding the `frame_decode` params that checked
        #[arg(long, value_name = "FILE")]
        framing_file: Option<PathBuf>,
    },
    /// Accept a proposed signature (its captures are pinned)
    Accept {
        /// A signature id (from `signature list`)
        #[arg(long)]
        id: String,
        /// The operator's name for it [default: the proposed one]
        #[arg(long)]
        name: Option<String>,
    },
    /// Reject a proposed signature
    Reject {
        /// A signature id (from `signature list`)
        #[arg(long)]
        id: String,
    },
    /// Take back an accepted signature: it is kept as retracted, labels nothing more, its
    /// learned row goes and its captures are unpinned
    Retract {
        /// A signature id (from `signature list`)
        #[arg(long)]
        id: String,
    },
    /// Delete a signature record in any state, undoing what an accept of it did
    Delete {
        /// A signature id (from `signature list`)
        #[arg(long)]
        id: String,
    },
}

/// `--state`: `proposed`, `accepted`, `rejected`, `superseded` or `retracted`.
fn parse_signature_state(s: &str) -> Result<SignatureState, String> {
    serde_json::from_value(s.into()).map_err(|e| e.to_string())
}

#[derive(Debug, Subcommand)]
pub enum StationCmd {
    /// Set the station (persisted); the defaults (a dipole and a discone) always stay, each
    /// --antenna adds one
    Set {
        /// Latitude, degrees (-90..=90)
        #[arg(long, allow_negative_numbers = true)]
        lat: f64,
        /// Longitude, degrees (-180..=180)
        #[arg(long, allow_negative_numbers = true)]
        lon: f64,
        /// Altitude, metres
        #[arg(long, value_name = "M", allow_negative_numbers = true)]
        alt_m: f64,
        /// Region code
        #[arg(long, default_value = "AU")]
        region: String,
        /// An antenna: KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]
        /// (kind: discone, dipole, skyloop, vertical, yagi, dish or other); repeatable
        #[arg(long, value_name = "SPEC", value_parser = parse_antenna)]
        antenna: Vec<Antenna>,
    },
    /// Print the station (null when none)
    Get,
    /// Forget the station
    Clear,
}

/// `KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]`; the id is the kind
/// (made unique by `number_antennas`), `height_m` defaults to 5.
fn parse_antenna(s: &str) -> Result<Antenna, String> {
    let mut parts = s.split(',');
    let head = parts.next().unwrap_or("");
    let (kind, band) = head
        .split_once('=')
        .ok_or("expected KIND=MIN_HZ-MAX_HZ[,height_m=N,...]")?;
    let kind: AntennaKind = serde_json::from_value(serde_json::Value::from(kind))
        .map_err(|_| format!("unknown antenna kind {kind}"))?;
    let (lo, hi) = band.split_once('-').ok_or("expected MIN_HZ-MAX_HZ")?;
    let hz = |v: &str| v.parse::<u64>().map_err(|e| format!("{v}: {e}"));
    let mut a = Antenna {
        id: kind_word(kind),
        kind,
        min_hz: Hz(hz(lo)?),
        max_hz: Hz(hz(hi)?),
        height_m: 5.0,
        azimuth_deg: None,
        elevation_deg: None,
    };
    for kv in parts {
        let (k, v) = kv
            .split_once('=')
            .ok_or(format!("{kv}: expected key=value"))?;
        let n: f64 = v.parse().map_err(|e| format!("{kv}: {e}"))?;
        match k {
            "height_m" => a.height_m = n,
            "azimuth_deg" => a.azimuth_deg = Some(n),
            "elevation_deg" => a.elevation_deg = Some(n),
            _ => return Err(format!("unknown antenna key {k}")),
        }
    }
    Ok(a)
}

fn kind_word(k: AntennaKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Antenna ids from the kinds: the first of a kind keeps it, later ones get `-2`, `-3`.
fn number_antennas(mut v: Vec<Antenna>) -> Vec<Antenna> {
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for a in &mut v {
        let n = seen.entry(a.id.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            a.id = format!("{}-{}", a.id, n);
        }
    }
    v
}

#[derive(Debug, Subcommand)]
pub enum PlanCmd {
    /// Start a kind on channels of a plan under one lease decision, optionally
    /// attaching a transcriber to each
    Start {
        /// Plan id (from `zeta plans`)
        #[arg(long, value_name = "ID")]
        plan: String,
        /// Channel numbers, e.g. 1,2,5-8; absent = every channel of the plan
        #[arg(long, value_name = "N[,N|N-M]", value_parser = parse_channels)]
        channels: Option<Channels>,
        /// A named group of the plan's channels (from `zeta plans`, e.g. lower40_voice)
        /// in place of --channels
        #[arg(long, value_name = "ID", conflicts_with = "channels")]
        group: Option<String>,
        /// Job kind to start on each channel
        #[arg(long, value_parser = parse_job_kind)]
        kind: JobKind,
        /// Source id
        #[arg(long)]
        source: String,
        /// FM peak deviation in Hz, as on `job start`; absent = the kind's default
        #[arg(long, value_name = "HZ")]
        deviation_hz: Option<u64>,
        /// Sideband for ssb_demod only; absent = usb
        #[arg(long, value_enum)]
        sideband: Option<SidebandArg>,
        /// Speech levelling for every channel, as on `job start`; absent = the row's own
        #[arg(long, value_enum)]
        speech_level: Option<SpeechLevelArg>,
        /// Attach this kind to every started job
        #[arg(long, value_enum)]
        attach: Option<AttachKind>,
        /// Language of the attached job (BCP-47); absent = en
        #[arg(long)]
        language: Option<String>,
        #[command(flatten)]
        replace: ReplaceArg,
    },
}

#[derive(Debug, Subcommand)]
pub enum SetCmd {
    /// Start a set's members on the sources its roles are mapped to, under one lease
    /// decision per source
    Start {
        /// Set id (from `zeta sets`)
        #[arg(long, value_name = "ID")]
        set: String,
        /// Role to source, e.g. wide=b210,second=hackrf; repeatable. `ROLE=` with
        /// nothing after it sends the role as `null`; with no `--radio` at all every
        /// role of the set (read from `zeta sets`) is sent as `null`, for the node to pick
        #[arg(long = "radio", value_name = "ROLE=SOURCE[,ROLE=SOURCE]", value_parser = parse_radios)]
        radios: Vec<Radios>,
        /// Member ids to start, comma-separated; absent = every member
        #[arg(long, value_name = "ID[,ID]", value_delimiter = ',')]
        members: Option<Vec<String>>,
        #[command(flatten)]
        replace: ReplaceArg,
        /// Sources to try first, in order, for a role sent as `null`, comma-separated: a
        /// role takes the first that can capture its band beside the roles already on it
        #[arg(long, value_name = "ID[,ID]", value_delimiter = ',')]
        prefer: Vec<String>,
    },
    /// Stop the jobs of a set's running instance
    Stop {
        /// Set id (from `zeta sets`)
        #[arg(long, value_name = "ID")]
        set: String,
    },
}

/// Whether `op` is a `set_start` sent without `--radio`, whose roles the command line
/// fills from `set_list` ([`null_roles`]) before sending it.
pub fn wants_roles(op: &Op) -> bool {
    matches!(op, Op::SetStart { radios, .. } if radios.is_empty())
}

/// Map every role of `op`'s set in `sets` (`set_list`'s answer) to `null`, so the node
/// picks each, when `op` is a `set_start` with no roles; an unknown set is left for the
/// op to refuse.
pub fn null_roles(op: &mut Op, sets: &[zeta_core::ops::SetInfo]) {
    let Op::SetStart { set, radios, .. } = op else {
        return;
    };
    if !radios.is_empty() {
        return;
    }
    if let Some(info) = sets.iter().find(|s| &s.id == set) {
        radios.extend(info.radios.keys().map(|r| (r.clone(), None)));
    }
}

/// The role-to-source pairs of one `--radio`; a source `None` is `ROLE=` (pick one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Radios(Vec<(String, Option<SourceId>)>);

/// `wide=b210,second=` into `(role, source)` pairs, `None` for an empty source; an item
/// without `=` or with an empty role is an error.
pub fn parse_radios(s: &str) -> Result<Radios, String> {
    s.split(',')
        .map(|item| match item.split_once('=') {
            Some((role, _)) if role.trim().is_empty() => {
                Err(format!("radio: `{item}` names no role"))
            }
            Some((role, source)) => {
                let source = source.trim();
                Ok((
                    role.trim().to_string(),
                    (!source.is_empty()).then(|| SourceId(source.to_string())),
                ))
            }
            None => Err(format!("radio: `{item}` is not ROLE=SOURCE")),
        })
        .collect::<Result<_, _>>()
        .map(Radios)
}

/// The channel numbers of `--channels`: sorted, no repeats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channels(Vec<u32>);

/// The widest `N-M` range of `--channels`, so a typo cannot expand to billions of numbers.
const MAX_CHANNEL_RANGE: u32 = 1000;

/// `1,2,5-8` into sorted, deduplicated channel numbers; an empty item or a reversed
/// range is an error.
pub fn parse_channels(s: &str) -> Result<Channels, String> {
    let num = |t: &str| {
        t.trim()
            .parse::<u32>()
            .map_err(|_| format!("channels: `{t}` is not a channel number"))
    };
    let mut out = vec![];
    for item in s.split(',') {
        match item.split_once('-') {
            Some((lo, hi)) => {
                let (lo, hi) = (num(lo)?, num(hi)?);
                if lo > hi {
                    return Err(format!("channels: range {item} is reversed"));
                }
                if hi - lo >= MAX_CHANNEL_RANGE {
                    return Err(format!(
                        "channels: range {item} is wider than {MAX_CHANNEL_RANGE} channels"
                    ));
                }
                out.extend(lo..=hi);
            }
            None => out.push(num(item)?),
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(Channels(out))
}

#[derive(Debug, Subcommand)]
pub enum ThemesCmd {
    /// List the themes with their state (ready, broken)
    List,
}

#[derive(Debug, Subcommand)]
pub enum ModesCmd {
    /// List the modes with their state (ready, broken, unavailable)
    List {
        /// Only this family (e.g. aviation, pagers, amateur_digital)
        #[arg(long, value_name = "F", value_parser = parse_family)]
        family: Option<Family>,
        /// Only this state: ready, broken or unavailable
        #[arg(long, value_name = "S", value_parser = parse_mode_state)]
        state: Option<ModeState>,
        /// Only decoders or only demodulators (the default lists both)
        #[arg(long, value_name = "R", value_parser = parse_mode_role)]
        role: Option<ModeRole>,
    },
    /// Print one mode's row as loaded
    Show {
        /// The mode id (from `modes list`)
        id: String,
    },
    /// Read the mode rows and handler files again and look up their programs again, with
    /// no restart: with --node the serving node's (a one-shot beside a running serve is
    /// refused)
    Reload,
    /// Run each mode's test on a node over a synthesised capture (local only)
    Check {
        /// Only this mode (from `modes list`)
        id: Option<String>,
        /// A mode without a test, or whose program is missing, fails instead of being skipped
        #[arg(long)]
        strict: bool,
        /// Check this handler of the mode (`handlers list`) instead of the row's own; without
        /// a mode id, every mode that has it. A pass is recorded as `<mode>@<handler>`
        #[arg(long, value_name = "ID")]
        handler: Option<String>,
        /// Leave each mode's test capture in DIR (created if absent), passed or failed, as
        /// `<mode>.sigmf-data` and `<mode>.sigmf-meta`, listed in `DIR/kept.json`
        #[arg(long, value_name = "DIR")]
        keep: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum HandlersCmd {
    /// One line per handler of each mode: mode, id, state, outputs (this machine's mode
    /// rows and handler files; with --node the serving node's)
    List,
    /// The operator's ranking of handlers, which the policy picking a mode's handler reads
    #[command(subcommand)]
    Policy(HandlerPolicyCmd),
}

#[derive(Debug, Subcommand)]
pub enum ChoiceCmd {
    /// How far a choice goes for each caller, and what its trials may spend
    #[command(subcommand)]
    Policy(ChoicePolicyCmd),
}

/// `choice policy set --lease`: a step-3 trial's lease.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum LeaseArg {
    Share,
    Widen,
}

#[derive(Debug, Subcommand)]
pub enum ChoicePolicyCmd {
    /// Print the choice policy
    Get,
    /// Replace the choice policy: from a JSON file (the whole policy), or the current one
    /// with its lease setting changed
    Set {
        /// A JSON file holding the whole policy (see `choice policy get`)
        #[arg(long, value_name = "JSON", conflicts_with = "lease")]
        file: Option<std::path::PathBuf>,
        /// Keep the current policy, with step 3's lease set to this
        #[arg(long, value_enum)]
        lease: Option<LeaseArg>,
    },
}

#[derive(Debug, Subcommand)]
pub enum HandlerPolicyCmd {
    /// Print the handler policy
    Get,
    /// Rank a mode's handlers, first preferred, or with no --mode every mode's (the
    /// node-wide ranking); no handlers clears that ranking
    Set {
        /// The mode (from `modes list`); absent = the node-wide ranking
        #[arg(long, value_name = "ID")]
        mode: Option<String>,
        /// Handler ids of the mode (`handlers list`), first preferred
        #[arg(value_name = "HANDLER")]
        handlers: Vec<String>,
    },
}

/// `job start --needs`: a stream kind the job must output.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum NeedArg {
    Ts,
    Event,
    Packet,
    Audio,
    Artefact,
}

/// `job start --option`: `name=value`, the value a number when it reads as one (a range
/// option), else a word (the row's `values`).
#[derive(Clone, Debug)]
pub struct OptionArg {
    pub name: String,
    pub value: serde_json::Value,
}

impl std::str::FromStr for OptionArg {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (name, value) = s
            .split_once('=')
            .ok_or_else(|| format!("--option {s}: expected name=value"))?;
        Ok(OptionArg {
            name: name.to_string(),
            // A number for a range option, a string otherwise: validation refuses what
            // the row's own option does not take. A number only when its own print is
            // the text written (`1.0` and `1200` are; `1e3` prints `1000.0` and `1.50`
            // prints `1.5`), so a word a list declares keeps the text the operator
            // wrote instead of one the node would have to reconstruct.
            value: match serde_json::from_str::<serde_json::Value>(value) {
                Ok(v @ serde_json::Value::Number(_)) if v.to_string().as_str() == value => v,
                _ => serde_json::Value::String(value.to_string()),
            },
        })
    }
}

#[cfg(test)]
mod option_arg_tests {
    use super::*;

    /// A value's text is kept for a word that only looks like a number: `1e3` and
    /// `1.50` are not what the number they parse to prints, so they go as the strings
    /// the row's `values` declares; `1.0` and `1200` print as they were written and may
    /// go as numbers.
    #[test]
    fn an_option_value_is_a_number_only_when_its_text_prints_back_unchanged() {
        for (text, wanted) in [
            ("1.0", serde_json::json!(1.0)),
            ("1200", serde_json::json!(1200)),
            ("-5", serde_json::json!(-5)),
            ("1e3", serde_json::json!("1e3")),
            ("1.50", serde_json::json!("1.50")),
            ("mid", serde_json::json!("mid")),
        ] {
            let arg: OptionArg = format!("rate={text}").parse().unwrap();
            assert_eq!(arg.name, "rate");
            assert_eq!(arg.value, wanted, "{text}");
        }
    }
}

impl From<NeedArg> for StreamKind {
    fn from(n: NeedArg) -> Self {
        match n {
            NeedArg::Event => StreamKind::Event,
            NeedArg::Ts => StreamKind::Ts,
            NeedArg::Packet => StreamKind::Packet,
            NeedArg::Audio => StreamKind::Audio,
            NeedArg::Artefact => StreamKind::Artefact,
        }
    }
}

/// `--family`, spelled as the operation set spells it (`amateur_digital`).
fn parse_family(s: &str) -> Result<Family, String> {
    serde_json::from_value(s.into()).map_err(|e| e.to_string())
}

/// `--state`: `ready`, `broken` or `unavailable`.
fn parse_mode_state(s: &str) -> Result<ModeState, String> {
    serde_json::from_value(s.into()).map_err(|e| e.to_string())
}

/// `--role`: `decoder` or `demodulator`.
fn parse_mode_role(s: &str) -> Result<ModeRole, String> {
    serde_json::from_value(s.into()).map_err(|e| e.to_string())
}

#[derive(Debug, Subcommand)]
pub enum OpsCmd {
    /// Print the last operations the node applied, one JSON line each, oldest first
    Tail {
        /// How many lines
        #[arg(long, value_name = "N", default_value_t = 50)]
        lines: usize,
    },
}

#[derive(Debug, Subcommand)]
pub enum TranscriptsCmd {
    /// Print the last transcript lines of `transcribe` jobs, one JSON line each, oldest first
    Tail {
        /// How many lines
        #[arg(long, value_name = "N", default_value_t = 50)]
        lines: usize,
        /// Only lines whose `job` or `input` is this job id
        #[arg(long, value_name = "ID")]
        job: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum EventsCmd {
    /// Print the last event lines of every job (every source's feed), one JSON line each, oldest first
    Tail {
        /// How many lines
        #[arg(long, value_name = "N", default_value_t = 50)]
        lines: usize,
        /// Only lines whose `job` is this job id
        #[arg(long, value_name = "ID")]
        job: Option<String>,
        /// Only lines whose `source` is this source id
        #[arg(long, value_name = "ID")]
        source: Option<String>,
        /// Only lines whose event's `protocol` is this (e.g. acars, aprs, pocsag)
        #[arg(long, value_name = "NAME")]
        protocol: Option<String>,
        /// Also show what replays of stored captures decoded (`replay: true` lines); without it they show only when `--job` names a replay job or `--source` is `replay`
        #[arg(long)]
        replay: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SoapyCmd {
    /// List attached SoapySDR devices as JSON (the `SoapySDRUtil --find` equivalent)
    Find {
        /// Only devices matching these SoapySDR device arguments, e.g. driver=hackrf
        #[arg(long, value_name = "ARGS", default_value = "")]
        filter: String,
    },
}

const LLM_MAX_TOKENS: u32 = zeta_agent::DEFAULT_MAX_TOKENS;
const LLM_READY_TIMEOUT_S: u64 = 600;

/// The model behind `zeta ask` and `zeta serve`'s `POST /ask`.
#[derive(Debug, Clone, Args)]
pub struct LlmArgs {
    /// Base URL of an OpenAI-compatible endpoint
    #[arg(long, env = "ZETA_LLM_URL", value_name = "URL")]
    pub llm_url: Option<String>,
    /// Model name sent to the endpoint
    #[arg(long, env = "ZETA_LLM_MODEL", value_name = "NAME")]
    pub llm_model: Option<String>,
    /// API key for the endpoint, if it needs one
    #[arg(long, env = "ZETA_LLM_KEY", hide_env_values = true, value_name = "KEY")]
    pub llm_key: Option<String>,
    /// Token budget per model turn
    #[arg(long, default_value_t = LLM_MAX_TOKENS, value_name = "N")]
    pub llm_max_tokens: u32,
    /// Enable model thinking (off by default)
    #[arg(long)]
    pub llm_thinking: bool,
    /// URL polled until it reports the model healthy before the first request
    #[arg(long, value_name = "URL")]
    pub llm_status_url: Option<String>,
    /// Longest wait for the model to become ready, seconds
    #[arg(long, default_value_t = LLM_READY_TIMEOUT_S, value_name = "SECONDS")]
    pub llm_ready_timeout_s: u64,
}

/// No model, the flags' defaults otherwise.
impl Default for LlmArgs {
    fn default() -> Self {
        Self {
            llm_url: None,
            llm_model: None,
            llm_key: None,
            llm_max_tokens: LLM_MAX_TOKENS,
            llm_thinking: false,
            llm_status_url: None,
            llm_ready_timeout_s: LLM_READY_TIMEOUT_S,
        }
    }
}

#[derive(Debug, Clone, Args)]
#[command(mut_arg("llm_url", |a| a.required(true)))]
#[command(mut_arg("llm_model", |a| a.required(true)))]
pub struct AskArgs {
    /// The request; omit it or pass "-" to read it from stdin
    pub request: Option<String>,
    #[command(flatten)]
    pub llm: LlmArgs,
    /// Most model turns before giving up
    #[arg(long, default_value_t = 8, value_name = "N")]
    pub max_turns: u32,
    /// Use this file as the operating guide (the system prompt and the tool notes)
    /// instead of the node's
    #[arg(long, value_name = "FILE")]
    pub guide_file: Option<PathBuf>,
    /// Let the agent stop jobs (`job_stop`)
    #[arg(long)]
    pub allow_stop: bool,
    /// Let the agent stop the holders a conflict names (a non-empty `replace`)
    #[arg(long)]
    pub allow_replace: bool,
    /// Let the agent delete captures (`capture_delete`, `packets_delete`) and unpin them
    /// (`capture_unpin`)
    #[arg(long)]
    pub allow_delete: bool,
    /// Let the agent accept, reject, retract or delete learned signatures
    /// (`signature_accept`, `signature_reject`, `signature_retract`, `signature_delete`)
    #[arg(long)]
    pub allow_signatures: bool,
    /// Let the agent change which handler runs a mode (`handler_policy_set`)
    #[arg(long)]
    pub allow_handler_policy: bool,
    /// The radio a request that names none uses (the default radio); the policy then
    /// defaults to `focus`
    #[arg(long, env = "ZETA_RADIO", value_name = "ID")]
    pub radio: Option<String>,
    /// How the agent picks a radio: focus (the default radio only), focus-fallback
    /// (the first free radio when it cannot take the band), free-first, ask
    #[arg(
        long,
        env = "ZETA_RADIO_POLICY",
        value_name = "POLICY",
        value_parser = <zeta_agent::RadioPolicy as std::str::FromStr>::from_str
    )]
    pub radio_policy: Option<zeta_agent::RadioPolicy>,
    /// Radios tried first, in this order, when the policy falls back to a free radio
    /// (comma-separated)
    #[arg(
        long,
        env = "ZETA_RADIO_PREFER",
        value_name = "IDS",
        value_delimiter = ','
    )]
    pub radio_prefer: Vec<String>,
}

/// The usage error for any two of `--stt-socket`, `--stt-node` and `--stt-url`.
pub const SPEECH_EXCLUSIVE: &str = "--stt-socket, --stt-node and --stt-url are exclusive";

/// The speech backend: a local daemon, another node or a Whisper server.
#[derive(Debug, Clone, Default, Args)]
pub struct SpeechArgs {
    /// Unix socket of the speech daemon (`local-voice`, or any daemon speaking its
    /// `file:`/`languages` protocol) behind `POST /stt` [default:
    /// $XDG_RUNTIME_DIR/voiced.sock when it exists]
    #[arg(long, global = true, env = "ZETA_STT_SOCKET", value_name = "PATH")]
    pub stt_socket: Option<PathBuf>,
    /// Transcribe with the speech backend of the ZetaSDR node at URL (http://HOST:PORT)
    /// instead of a local daemon. Its secret comes from ZETA_STT_NODE_SECRET and is never
    /// printed. Excludes --stt-socket and --stt-url
    #[arg(long, global = true, env = "ZETA_STT_NODE", value_name = "URL")]
    pub stt_node: Option<String>,
    /// Transcribe with a Whisper server over HTTP: the full endpoint URL, used as given
    /// (an OpenAI-compatible /v1/audio/transcriptions, or whisper.cpp's /inference). Its
    /// bearer, if it wants one, comes from ZETA_STT_URL_KEY and is never printed. The
    /// audio of what is heard leaves this host. Excludes --stt-socket and --stt-node
    #[arg(long, global = true, env = "ZETA_STT_URL", value_name = "URL")]
    pub stt_url: Option<String>,
    /// The `model` field sent to --stt-url, for a server that wants one
    #[arg(long, global = true, env = "ZETA_STT_URL_MODEL", value_name = "NAME")]
    pub stt_url_model: Option<String>,
    /// The language codes `GET /stt/languages` answers for --stt-url (the server's own list
    /// is not asked) [default: en]
    #[arg(
        long,
        global = true,
        env = "ZETA_STT_URL_LANGUAGES",
        value_name = "CODES",
        value_delimiter = ','
    )]
    pub stt_url_languages: Vec<String>,
}

impl SpeechArgs {
    /// How many of `--stt-socket`, `--stt-node` and `--stt-url` are given.
    fn backends_named(&self) -> usize {
        usize::from(self.stt_socket.is_some())
            + usize::from(self.stt_node.is_some())
            + usize::from(self.stt_url.is_some())
    }
}

#[derive(Debug, Clone, Default, Args)]
pub struct ServeArgs {
    /// Also serve the HTTP/WebSocket API on this address (a LAN ip:port, or a bare port on
    /// 127.0.0.1); requires --secret or ZETA_SECRET
    #[arg(long, value_name = "[ADDR:]PORT")]
    pub listen: Option<String>,
    /// Most stream websockets open at once (default 64); a page holds one per shown stream
    #[arg(
        long,
        env = "ZETA_MAX_STREAMS",
        value_name = "N",
        value_parser = parse_max_streams
    )]
    pub max_streams: Option<usize>,
    #[command(flatten)]
    pub llm: LlmArgs,
}

impl ServeArgs {
    /// The server's limits: the defaults, with `--max-streams` as the stream pool.
    pub fn limits(&self) -> zeta_ws::Limits {
        let mut limits = zeta_ws::Limits::default();
        if let Some(n) = self.max_streams {
            limits.max_ws = n;
        }
        limits
    }
}

/// `--max-streams N`: a whole number, at least 1 (a pool of none refuses every stream).
fn parse_max_streams(s: &str) -> Result<usize, String> {
    match s.parse::<usize>() {
        Ok(0) => Err("--max-streams must be at least 1".into()),
        Ok(n) => Ok(n),
        Err(_) => Err("--max-streams must be a whole number, at least 1".into()),
    }
}

/// `source capture --policy`.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum CapturePolicyArg {
    Fit,
    Widest,
}

#[derive(Debug, Subcommand)]
pub enum SourceCmd {
    /// List sources with capabilities, current tuning and holders
    List,
    /// Check a band against a source and tune it if no job holds it
    Ensure {
        #[command(flatten)]
        band: BandArgs,
        #[command(flatten)]
        replace: ReplaceArg,
        /// Move a held source's capture to the band when every holder still fits
        /// inside it; the holders restart on the new capture
        #[arg(long)]
        widen: bool,
    },
    /// Hold a source at a band without a job (persisted; restored on restart)
    Pin {
        #[command(flatten)]
        band: BandArgs,
        #[command(flatten)]
        replace: ReplaceArg,
    },
    /// Release a source's pin
    Unpin {
        /// Source id
        #[arg(long)]
        source: String,
    },
    /// Measure a source's link again (link diagnostics): its worker drops the cached
    /// rate figures and probes each sample depth, about a minute with the host busy;
    /// refused while jobs or a pin hold the source
    Measure {
        /// Source id
        #[arg(long)]
        source: String,
        #[command(flatten)]
        replace: ReplaceArg,
    },
    /// List the sources that could take a band now (free) and those held, pinned or
    /// faulted (busy)
    Free {
        /// Centre frequency, Hz
        #[arg(long, value_name = "HZ")]
        center_hz: u64,
        /// Bandwidth, Hz
        #[arg(long, value_name = "HZ")]
        bandwidth_hz: u64,
    },
    /// Narrow a held source's capture to the jobs holding it; they restart on it
    Fit {
        /// Source id
        #[arg(long)]
        source: String,
    },
    /// Choose how a source's capture is sized when a job tunes it free (persisted)
    Capture {
        /// Source id
        #[arg(long)]
        source: String,
        /// fit: the narrowest rate that holds the job or set; widest: the source's
        /// full rate about the same centre
        #[arg(long, value_enum)]
        policy: CapturePolicyArg,
    },
    /// Set which receive channel and antenna port a source listens on (persisted;
    /// restored on restart)
    Input {
        /// Source id
        #[arg(long)]
        source: String,
        /// Receive channel, counted from 0, as in `source list`'s `input.options`
        #[arg(long)]
        channel: u16,
        /// Antenna port, by the driver's own name for it
        #[arg(long)]
        antenna: String,
    },
    /// Set a source's overall receive gain (persisted; re-applied on restart)
    Gain {
        /// Source id
        #[arg(long)]
        source: String,
        /// Gain in dB, within `source list`'s gain.min_db..=max_db
        #[arg(
            long,
            value_name = "DB",
            allow_negative_numbers = true,
            required_unless_present = "auto",
            conflicts_with = "auto"
        )]
        db: Option<f64>,
        /// The driver's automatic gain instead of a value
        #[arg(long)]
        auto: bool,
    },
}

/// `--replace ID[,ID]` on `job start`, `source ensure`, `source pin` and `source
/// measure`.
#[derive(Debug, Args)]
pub struct ReplaceArg {
    /// Jobs holding the source that may be stopped to make room, comma-separated
    /// (ids from `job list`); they are stopped right before the request.
    /// Absent or empty = none
    #[arg(long = "replace", value_name = "ID[,ID]", value_parser = parse_replace)]
    ids: Option<ReplaceIds>,
}

impl ReplaceArg {
    fn into_ids(self) -> Vec<JobId> {
        self.ids.map_or_else(Vec::new, |r| r.0)
    }
}

/// The ids of `--replace`, empty items dropped (so `--replace ''` is none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceIds(Vec<JobId>);

fn parse_replace(s: &str) -> Result<ReplaceIds, String> {
    Ok(ReplaceIds(
        s.split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| JobId(id.to_string()))
            .collect(),
    ))
}

#[derive(Debug, Subcommand)]
pub enum JobCmd {
    /// Start a job of a built-in kind or a mode on a source
    Start {
        /// Job kind: a built-in kind (passthrough, spectrum, fm_demod, wfm_demod,
        /// am_demod, ssb_demod, measure, scan, or a decoder) or a mode id (`modes list`)
        #[arg(long, value_name = "KIND", value_parser = parse_job_kind, required_unless_present = "beside")]
        kind: Option<JobKind>,
        #[command(flatten)]
        band: StartBandArgs,
        /// Start beside a running job of a mode: the same band on the same source, run by
        /// another handler (`--handler` is then required). Left out, the kind, `--source`,
        /// `--center-hz` and `--bandwidth-hz` are read from that job; a value given is
        /// sent as given, and the node refuses it unless it equals the job's
        #[arg(long, value_name = "JOB", requires = "handler")]
        beside: Option<String>,
        /// FM peak deviation in Hz (100..=75000), fm_demod and wfm_demod only;
        /// absent = the kind's default (5000 for fm_demod, 75000 for wfm_demod)
        #[arg(long, value_name = "HZ")]
        deviation_hz: Option<u64>,
        /// Sideband for ssb_demod only; absent = usb
        #[arg(long, value_enum)]
        sideband: Option<SidebandArg>,
        /// scan only: the samples taken at each step, ms (1..=5000); absent = the
        /// node's (--scan-dwell-ms, 20)
        #[arg(long, value_name = "MS")]
        dwell_ms: Option<u64>,
        /// scan only: each row is the mean power of its step's last N sweeps
        /// (1..=64); absent = 1
        #[arg(long, value_name = "N")]
        average: Option<u32>,
        /// scan only: the sample depth the source's link runs at for the scan, one
        /// of its depths (`source list`); absent = the source's own. A lossy depth
        /// (8 on a B210) sweeps faster but loses a weak signal beside a strong
        /// one: for a coarse survey, never for faint signals
        #[arg(long, value_name = "BITS")]
        bits: Option<u8>,
        /// scan only: stepped (the node tunes the source across the span) or source
        /// (the source sweeps it for itself, beside its demodulators; refused when it
        /// cannot); absent = the node chooses, the source's own sweep where it can
        #[arg(long, value_enum)]
        method: Option<ScanMethodArg>,
        /// scan only: the bin width asked of a source that sweeps for itself, Hz
        /// (1..=1000000); absent = 6000 or the source's finest, whichever is coarser
        #[arg(long, value_name = "HZ")]
        bin_hz: Option<u64>,
        /// A mode whose row lists voices only (`modes list`): what the job's main audio
        /// stream carries: first_active (the call that started first, until it ends),
        /// follow (that call, then whichever is still going when it ends) or all (every
        /// call, mixed); absent = first_active
        #[arg(long, value_enum)]
        audio_policy: Option<AudioPolicyArg>,
        /// A mode whose row levels its vocoder speech only (`modes list`: DMR, P25, M17):
        /// auto (steer the speech to the row's target level) or off (as the vocoder made
        /// it); absent = the row's own
        #[arg(long, value_enum)]
        speech_level: Option<SpeechLevelArg>,
        /// identify only: multiply each tried row's identify dwell by N (1..=6), for a
        /// signal whose frames come only now and then; no row then waits over 60 s
        /// unless its own dwell is longer; absent = 1
        #[arg(long, value_name = "N")]
        dwell_scale: Option<u32>,
        /// A mode only: the handler to run, one of the mode's (`handlers list`); absent =
        /// the handler policy's choice (`handlers policy get`)
        #[arg(long, value_name = "ID")]
        handler: Option<String>,
        /// A mode only: an option its row's `decoder.options` declares, as
        /// `--option name=value` (a number for a range option, one of its words
        /// otherwise); repeatable; absent = each option's default
        #[arg(long, value_name = "NAME=VALUE")]
        option: Vec<OptionArg>,
        /// A mode only: the stream kinds the job must output (`packet` for a job to
        /// capture); the policy passes over a handler without them
        #[arg(long, value_enum, value_name = "KIND", num_args = 1.., value_delimiter = ',')]
        needs: Vec<NeedArg>,
        /// spectrum only: follow the source's capture instead of holding it
        /// (never conflicts; relaunched under the same id on every retune)
        #[arg(long)]
        elastic: bool,
        #[command(flatten)]
        replace: ReplaceArg,
        // Boxed: the variant is large enough already.
        #[command(flatten)]
        choose: Box<ChooseArgs>,
        /// After starting, tail the job's audio output (else its decoder's event) stream,
        /// stop the job and print `[job_result, frames_result, {"stopped": true}]`;
        /// a job that is not running prints `[job_result, job_record]` and
        /// exits 2 (one-shot only)
        #[arg(long, value_name = "MAX_FRAMES,TIMEOUT_MS", value_parser = parse_then_tail)]
        then_tail: Option<ThenTail>,
        /// With --then-tail: leave the job running after the tail
        /// (prints `{"stopped": false}`)
        #[arg(long, requires = "then_tail")]
        keep: bool,
    },
    /// Attach a processing chain to a running job's output instead of the radio (needs
    /// that job running in the same node: use it against `zeta serve` with --node)
    Attach {
        /// Attached job kind: `transcribe`, `packets`, or a row that rides the job
        /// (`modes list`'s `rides`: `rds_decode` on a `wfm_demod`, a `packets` row on the
        /// decoder whose packets it reads); the node refuses a kind that does not attach
        #[arg(long, value_name = "KIND", value_parser = parse_job_kind)]
        kind: JobKind,
        /// The running job to attach to (an id from `job list`)
        #[arg(long, value_name = "ID")]
        job: String,
        /// BCP-47 language code of the speech (en, de, pt-BR); absent = en
        #[arg(long, value_name = "CODE")]
        language: Option<String>,
        /// The voice of the job to read, one of its row's voices (`modes list`: slot1,
        /// slot2); absent = the job's main audio stream
        #[arg(long, value_name = "ROLE")]
        stream: Option<String>,
        /// Multiplex service ID or name.
        #[arg(long)]
        service: Option<String>,
        /// Service picture settings as JSON.
        #[arg(long, value_parser = parse_service_picture)]
        picture: Option<zeta_core::ops::ServicePicture>,
        /// Audio language, or off.
        #[arg(long)]
        sound: Option<String>,
    },
    /// Move a running job to another band under the same id (its attached jobs follow)
    Retune {
        /// The running job to move (an id from `job list`)
        #[arg(long, value_name = "ID")]
        job: String,
        /// New centre frequency in Hz
        #[arg(long, value_name = "HZ")]
        center_hz: u64,
        /// New bandwidth in Hz
        #[arg(long, value_name = "HZ")]
        bandwidth_hz: u64,
        /// A scan its source sweeps for itself only: the bin width asked of the
        /// source for the new span (1-1000000 Hz); absent keeps the scan's
        #[arg(long, value_name = "HZ")]
        bin_hz: Option<u64>,
        #[command(flatten)]
        replace: ReplaceArg,
    },
    /// List jobs
    List {
        /// Also the transient jobs (a `choose` started with `transient`), left out by default
        #[arg(long)]
        all: bool,
    },
    /// Stop a job
    Stop(JobArg),
    /// Run a stopped or failed job again under its id
    Restart {
        /// The stopped or failed job (an id from `job list`)
        #[arg(long, value_name = "ID")]
        job: String,
        #[command(flatten)]
        replace: ReplaceArg,
    },
    /// Show a job's context
    Context(JobArg),
}

#[derive(Debug, Subcommand)]
pub enum IqCmd {
    /// Save a selection of a source ring as a SigMF pair under the state directory
    Read(SelectionArgs),
}

#[derive(Debug, Subcommand)]
pub enum StreamCmd {
    /// List streams
    List,
    /// Collect frames from a stream until MAX_FRAMES arrive or TIMEOUT_MS passes
    Tail {
        /// Stream id from `stream list`
        #[arg(long, value_name = "ID")]
        stream: String,
        /// Most frames to collect
        #[arg(long, value_name = "N")]
        max_frames: u32,
        /// Longest wait, milliseconds
        #[arg(long, value_name = "MS")]
        timeout_ms: u32,
    },
    /// Save the next video frame of a stream as a PNG (reads the node's websocket: needs
    /// --node)
    Save {
        /// Stream id from `stream list`
        #[arg(long, value_name = "ID")]
        stream: String,
        /// File to write the PNG to
        #[arg(long, value_name = "FILE")]
        path: PathBuf,
        /// Longest wait for a frame, milliseconds
        #[arg(long, value_name = "MS", default_value_t = 10_000)]
        timeout_ms: u64,
    },
}

/// The usage error for `stream save` without `--node`.
pub const STREAM_SAVE_NEEDS_NODE: &str = "stream save reads the node's websocket: use --node";

/// A one-shot `host --probe`: the trials measure the process that runs them (its account
/// and groups decide which cards it may open), so only the serving node's are its own.
pub const HOST_PROBE_NEEDS_NODE: &str = "host --probe runs the trials in the serving node's own \
     process, whose account and groups decide which cards it may open: use --node";

/// `--then-tail MAX_FRAMES,TIMEOUT_MS` on `job start`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThenTail {
    pub max_frames: u32,
    pub timeout_ms: u32,
}

fn parse_then_tail(s: &str) -> Result<ThenTail, String> {
    let bad = || format!("expected MAX_FRAMES,TIMEOUT_MS, got {s:?}");
    let (n, ms) = s.split_once(',').ok_or_else(bad)?;
    Ok(ThenTail {
        max_frames: n.trim().parse().map_err(|_| bad())?,
        timeout_ms: ms.trim().parse().map_err(|_| bad())?,
    })
}

#[derive(Debug, Subcommand)]
pub enum GraphCmd {
    /// Show a job's graph
    Get(JobArg),
    /// Replace a job's graph from a JSON file
    Put {
        #[command(flatten)]
        job: JobArg,
        /// Graph JSON file
        #[arg(long, value_name = "GRAPH.json")]
        file: PathBuf,
    },
    /// Start a job from a JSON graph whose first node takes no input (capture_in,
    /// stream_in, mix): no radio, no lease
    Start {
        /// Graph JSON file
        #[arg(long, value_name = "GRAPH.json")]
        file: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum KnowledgeCmd {
    /// Allocations in a region and signatures overlapping a band
    Lookup {
        /// Band-plan region, e.g. AU
        #[arg(long)]
        region: String,
        /// Centre frequency, Hz
        #[arg(long, value_name = "HZ")]
        center_hz: u64,
        /// Bandwidth, Hz
        #[arg(long, value_name = "HZ")]
        bandwidth_hz: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum OriginCmd {
    /// Score the register's rows on a job's band (publishes an `origin` event and keeps
    /// the answer in the job's context) or on a band (answers only)
    Lookup {
        /// A job id (from `job list`); its band and modulation are read from it
        #[arg(long, conflicts_with_all = ["source", "center_hz", "bandwidth_hz"], required_unless_present = "source")]
        job: Option<String>,
        /// A source id (from `source list`), with --center-hz and --bandwidth-hz
        #[arg(long, requires_all = ["center_hz", "bandwidth_hz"])]
        source: Option<String>,
        /// The band's centre, Hz
        #[arg(long, value_name = "HZ", requires = "source")]
        center_hz: Option<u64>,
        /// The band's width, Hz
        #[arg(long, value_name = "HZ", requires = "source")]
        bandwidth_hz: Option<u64>,
        /// Layer-1 labels, comma separated (fm,fsk); omitted: read from the job, or
        /// unknown for a band
        #[arg(long, value_name = "LABEL[,LABEL]", value_delimiter = ',')]
        modulation: Option<Vec<String>>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RegisterCmd {
    /// Every channel the register holds at a site, read from the register now
    Site {
        /// The register's provider name (acma)
        provider: String,
        /// The register's site id (an allocation's site_id)
        site_id: String,
    },
}

/// The sample signal `registers check` asks about by default: 400.5 MHz, 1 MHz wide.
pub const REGISTERS_CHECK_CENTER_HZ: u64 = 400_500_000;
/// See [`REGISTERS_CHECK_CENTER_HZ`].
pub const REGISTERS_CHECK_BANDWIDTH_HZ: u64 = 1_000_000;

#[derive(Debug, Subcommand)]
pub enum RegistersCmd {
    /// Run every register query against the configured register with sample values,
    /// then one whole answer, and say which work and how long they take (local only)
    Check {
        /// Only this register's queries (acma)
        provider: Option<String>,
        /// The sample signal's centre, Hz
        #[arg(long, value_name = "HZ", default_value_t = REGISTERS_CHECK_CENTER_HZ)]
        center_hz: u64,
        /// The sample signal's width, Hz
        #[arg(long, value_name = "HZ", default_value_t = REGISTERS_CHECK_BANDWIDTH_HZ)]
        bandwidth_hz: u64,
    },
}

/// `soapy-worker --depth-cap`: checked as `BITS:HZ`, kept as given (the worker parses it
/// again with the same function).
fn depth_cap(s: &str) -> Result<String, String> {
    zeta_source_worker::port::parse_depth_cap(s).map(|_| s.to_string())
}

/// `job start --kind`: a built-in kind's name, or any mode id (`^[a-z][a-z0-9_]*$`; the
/// node says when it has no such row).
fn parse_job_kind(s: &str) -> Result<JobKind, String> {
    JobKind::from_name(s).ok_or_else(|| {
        let builtins: Vec<&str> = zeta_core::ops::BUILTIN_KINDS
            .iter()
            .filter(|k| k.startable())
            .map(JobKind::name)
            .collect();
        format!(
            "expected a built-in kind ({}) or a mode id matching ^[a-z][a-z0-9_]*$",
            builtins.join(", ")
        )
    })
}

/// Attachable built-in kinds (`JobKind::attachable`), for `plan start --attach`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum AttachKind {
    Transcribe,
    Packets,
}

impl From<AttachKind> for JobKind {
    fn from(k: AttachKind) -> Self {
        match k {
            AttachKind::Transcribe => JobKind::Transcribe,
            AttachKind::Packets => JobKind::Packets,
        }
    }
}

/// SSB sidebands, mirroring `Sideband`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SidebandArg {
    Usb,
    Lsb,
}

impl From<SidebandArg> for Sideband {
    fn from(s: SidebandArg) -> Self {
        match s {
            SidebandArg::Usb => Sideband::Usb,
            SidebandArg::Lsb => Sideband::Lsb,
        }
    }
}

/// What a voiced job's main audio stream carries, mirroring `AudioPolicy`.
#[derive(Clone, Copy, Debug, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum AudioPolicyArg {
    FirstActive,
    Follow,
    All,
}

impl From<AudioPolicyArg> for AudioPolicy {
    fn from(p: AudioPolicyArg) -> Self {
        match p {
            AudioPolicyArg::FirstActive => AudioPolicy::FirstActive,
            AudioPolicyArg::Follow => AudioPolicy::Follow,
            AudioPolicyArg::All => AudioPolicy::All,
        }
    }
}

/// A vocoder row's speech levelling, mirroring `Levelling`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SpeechLevelArg {
    Auto,
    Off,
}

impl From<SpeechLevelArg> for Levelling {
    fn from(l: SpeechLevelArg) -> Self {
        match l {
            SpeechLevelArg::Auto => Levelling::Auto,
            SpeechLevelArg::Off => Levelling::Off,
        }
    }
}

/// How a scan sweeps, mirroring `ScanMethod`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ScanMethodArg {
    Stepped,
    Source,
}

impl From<ScanMethodArg> for ScanMethod {
    fn from(m: ScanMethodArg) -> Self {
        match m {
            ScanMethodArg::Stepped => ScanMethod::Stepped,
            ScanMethodArg::Source => ScanMethod::Source,
        }
    }
}

#[derive(Debug, Args)]
pub struct BandArgs {
    /// Source id
    #[arg(long)]
    source: String,
    /// Centre frequency, Hz
    #[arg(long, value_name = "HZ")]
    center_hz: u64,
    /// Bandwidth, Hz
    #[arg(long, value_name = "HZ")]
    bandwidth_hz: u64,
}

/// The band of `job start`: required, unless `--beside` names the job it is read from.
#[derive(Debug, Args)]
pub struct StartBandArgs {
    /// Source id
    #[arg(long, required_unless_present = "beside")]
    source: Option<String>,
    /// Centre frequency, Hz
    #[arg(long, value_name = "HZ", required_unless_present = "beside")]
    center_hz: Option<u64>,
    /// Bandwidth, Hz
    #[arg(long, value_name = "HZ", required_unless_present = "beside")]
    bandwidth_hz: Option<u64>,
}

/// `job start`'s flags for a `choose` (`ChooseParams`); none given is every member's
/// default. Given on another kind they reach the node, which refuses them.
#[derive(Debug, Args)]
pub struct ChooseArgs {
    /// choose only: the step of the proof ladder to climb to, 1 (classify) to 3 (a trial
    /// on the live band); absent = the surface's default, cut to its cap
    #[arg(long, value_name = "N")]
    up_to: Option<u8>,
    /// choose only: start the final answer's job on the source when the choose ends
    #[arg(long)]
    start: bool,
    /// choose only: a short-lived ask: never resumed, dropped as soon as it stops, and
    /// listed only by `job list --all`
    #[arg(long)]
    transient: bool,
    /// choose only: the selection's span start, nanoseconds since the UNIX epoch (with
    /// --span-end-ns): the choose works on its newest slice the ring still holds;
    /// absent = the ring's newest
    #[arg(long, value_name = "NS", requires = "span_end_ns")]
    span_start_ns: Option<u64>,
    /// choose only: the selection's span end, nanoseconds since the UNIX epoch
    #[arg(long, value_name = "NS", requires = "span_start_ns")]
    span_end_ns: Option<u64>,
}

impl ChooseArgs {
    /// The op's `choose`: `None` when no flag is given.
    fn into_params(self) -> Option<zeta_core::ops::ChooseParams> {
        let span = self.span_start_ns.zip(self.span_end_ns).map(|(s, e)| Span {
            start_ns: Timestamp(s),
            end_ns: Timestamp(e),
        });
        let given = self.up_to.is_some() || self.start || self.transient || span.is_some();
        given.then_some(zeta_core::ops::ChooseParams {
            up_to: self.up_to,
            surface: None,
            start: self.start,
            transient: self.transient,
            span,
        })
    }
}

/// What a `job start --beside` left out, filled from the named job's record.
#[derive(Clone, Debug)]
pub struct BesideFill {
    pub job: JobId,
    kind: bool,
    source: bool,
    center_hz: bool,
    bandwidth_hz: bool,
}

impl BesideFill {
    /// Find the job in `jobs` (a `job_list` answer) and fill the op's missing kind and
    /// band from it; a value given stays as given. An unknown job is `no job <id>`.
    pub fn fill(&self, op: &mut Op, jobs: &[zeta_core::job::JobRecord]) -> Result<(), OpError> {
        let rec = jobs
            .iter()
            .find(|r| r.id == self.job)
            .ok_or_else(|| OpError::Other {
                message: format!("no job {}", self.job.0),
            })?;
        let Op::JobStart {
            kind,
            source,
            center_hz,
            bandwidth_hz,
            ..
        } = op
        else {
            return Ok(());
        };
        if self.kind
            && let Some(k) = JobKind::from_name(&rec.kind)
        {
            *kind = k;
        }
        if self.source {
            *source = rec.source.clone();
        }
        if self.center_hz {
            *center_hz = rec.tuning.center_hz;
        }
        if self.bandwidth_hz {
            *bandwidth_hz = rec.tuning.bandwidth_hz;
        }
        Ok(())
    }
}

#[derive(Debug, Args)]
pub struct JobArg {
    /// Job id
    #[arg(long, value_name = "ID")]
    job: String,
}

#[derive(Debug, Args)]
pub struct SelectionArgs {
    /// Source id
    #[arg(long)]
    source: String,
    /// Span start, nanoseconds since the UNIX epoch
    #[arg(long, value_name = "NS")]
    start_ns: u64,
    /// Span end, nanoseconds since the UNIX epoch
    #[arg(long, value_name = "NS")]
    end_ns: u64,
    /// Centre of the selected band, Hz
    #[arg(long, value_name = "HZ")]
    center_hz: u64,
    /// Width of the selected band, Hz
    #[arg(long, value_name = "HZ")]
    bandwidth_hz: u64,
}

impl From<SelectionArgs> for Selection {
    fn from(a: SelectionArgs) -> Self {
        Selection {
            source: SourceId(a.source),
            span: Span {
                start_ns: Timestamp(a.start_ns),
                end_ns: Timestamp(a.end_ns),
            },
            center_hz: Hz(a.center_hz),
            bandwidth_hz: Hz(a.bandwidth_hz),
        }
    }
}

impl Command {
    /// Whether the subcommand changes persisted state or a source's tuning, or is meant
    /// for the serving node (`modes reload`); these are refused while `zeta serve` owns
    /// the state directory.
    pub fn mutates(&self) -> bool {
        matches!(
            self,
            Command::Source(
                SourceCmd::Ensure { .. }
                    | SourceCmd::Pin { .. }
                    | SourceCmd::Unpin { .. }
                    | SourceCmd::Measure { .. }
                    | SourceCmd::Gain { .. }
                    | SourceCmd::Input { .. }
                    | SourceCmd::Capture { .. }
                    | SourceCmd::Fit { .. }
            ) | Command::Job(
                JobCmd::Start { .. }
                    | JobCmd::Attach { .. }
                    | JobCmd::Retune { .. }
                    | JobCmd::Stop(_)
                    | JobCmd::Restart { .. }
            ) | Command::Graph(GraphCmd::Put { .. } | GraphCmd::Start { .. })
                | Command::Plan(PlanCmd::Start { .. })
                | Command::Set(SetCmd::Start { .. } | SetCmd::Stop { .. })
                | Command::Mix(MixCmd::Start { .. })
                | Command::Bits(BitsCmd::Start { .. })
                | Command::Station(StationCmd::Set { .. } | StationCmd::Clear)
                | Command::Handlers(HandlersCmd::Policy(HandlerPolicyCmd::Set { .. }))
                // It is the serving node's rows that want reading again.
                | Command::Modes(ModesCmd::Reload)
                | Command::Choice(ChoiceCmd::Policy(ChoicePolicyCmd::Set { .. }))
                | Command::Capture(
                    CaptureCmd::Delete { .. }
                        | CaptureCmd::Pin { .. }
                        | CaptureCmd::Unpin { .. }
                        | CaptureCmd::Decode { .. }
                )
                | Command::Packets(PacketsCmd::Delete { .. })
                | Command::Artefacts(ArtefactsCmd::Delete { .. })
                | Command::Signature(
                    SignatureCmd::Propose { .. }
                        | SignatureCmd::Accept { .. }
                        | SignatureCmd::Reject { .. }
                        | SignatureCmd::Retract { .. }
                        | SignatureCmd::Delete { .. }
                )
                | Command::Jobs(JobsCmd::Stop { .. })
                // The job form writes the job's context.
                | Command::Origin(OriginCmd::Lookup { job: Some(_), .. })
                // It writes a capture into the burst store.
                | Command::Iq(IqCmd::Read(_))
        )
    }

    /// `plans --plan ID`: the plan the printed result is narrowed to.
    pub fn plan_filter(&self) -> Option<String> {
        match self {
            Command::Plans { plan } => plan.clone(),
            _ => None,
        }
    }

    /// `--then-tail` of a `job start` or a `bits start`, if given.
    pub fn then_tail(&self) -> Option<ThenTail> {
        match self {
            Command::Job(JobCmd::Start { then_tail, .. })
            | Command::Bits(BitsCmd::Start { then_tail, .. }) => *then_tail,
            _ => None,
        }
    }

    /// `job start --keep`, `bits start --keep`: leave a `--then-tail` job running.
    pub fn keep(&self) -> bool {
        matches!(
            self,
            Command::Job(JobCmd::Start { keep: true, .. })
                | Command::Bits(BitsCmd::Start { keep: true, .. })
        )
    }

    /// For `job start --beside`, what the command line left out and the job to read it
    /// from; `None` for any other command.
    pub fn beside_fill(&self) -> Option<BesideFill> {
        let Command::Job(JobCmd::Start {
            kind,
            band,
            beside: Some(job),
            ..
        }) = self
        else {
            return None;
        };
        Some(BesideFill {
            job: JobId(job.clone()),
            kind: kind.is_none(),
            source: band.source.is_none(),
            center_hz: band.center_hz.is_none(),
            bandwidth_hz: band.bandwidth_hz.is_none(),
        })
    }

    /// The operation this subcommand applies; `None` for `serve`. Fails only
    /// when `graph put`, `graph start` or `signature propose --framing-file` cannot read
    /// or parse its file.
    pub fn into_op(self) -> Result<Option<Op>, OpError> {
        let job = |a: JobArg| JobId(a.job);
        Ok(Some(match self {
            Command::Source(SourceCmd::List) => Op::SourceList {},
            Command::Source(SourceCmd::Ensure {
                band: b,
                replace,
                widen,
            }) => Op::SourceEnsure {
                source: SourceId(b.source),
                center_hz: Hz(b.center_hz),
                bandwidth_hz: Hz(b.bandwidth_hz),
                replace: replace.into_ids(),
                widen,
            },
            Command::Source(SourceCmd::Fit { source }) => Op::SourceFit {
                source: SourceId(source),
            },
            Command::Source(SourceCmd::Capture { source, policy }) => Op::SourceSetCapture {
                source: SourceId(source),
                policy: match policy {
                    CapturePolicyArg::Fit => zeta_core::types::CapturePolicy::Fit,
                    CapturePolicyArg::Widest => zeta_core::types::CapturePolicy::Widest,
                },
            },
            Command::Source(SourceCmd::Pin { band: b, replace }) => Op::SourcePin {
                source: SourceId(b.source),
                center_hz: Hz(b.center_hz),
                bandwidth_hz: Hz(b.bandwidth_hz),
                replace: replace.into_ids(),
            },
            Command::Source(SourceCmd::Unpin { source }) => Op::SourceUnpin {
                source: SourceId(source),
            },
            Command::Source(SourceCmd::Measure { source, replace }) => Op::SourceMeasure {
                source: SourceId(source),
                replace: replace.into_ids(),
            },
            Command::Source(SourceCmd::Free {
                center_hz,
                bandwidth_hz,
            }) => Op::SourceFree {
                center_hz: Hz(center_hz),
                bandwidth_hz: Hz(bandwidth_hz),
            },
            Command::Source(SourceCmd::Input {
                source,
                channel,
                antenna,
            }) => Op::SourceSetInput {
                source: SourceId(source),
                channel,
                antenna,
            },
            // clap admits exactly one of `--db` and `--auto`.
            Command::Source(SourceCmd::Gain {
                source,
                db,
                auto: _,
            }) => Op::SourceSetGain {
                source: SourceId(source),
                gain_db: db,
            },
            Command::Job(JobCmd::Start {
                kind,
                band: b,
                beside,
                deviation_hz,
                sideband,
                dwell_ms,
                average,
                bits,
                method,
                bin_hz,
                audio_policy,
                speech_level,
                dwell_scale,
                handler,
                needs,
                elastic,
                replace,
                choose,
                option,
                ..
            }) => Op::JobStart {
                // With `--beside` a left-out value is filled from the job ([`BesideFill`]).
                kind: kind.unwrap_or(JobKind::Passthrough),
                source: SourceId(b.source.unwrap_or_default()),
                center_hz: Hz(b.center_hz.unwrap_or_default()),
                bandwidth_hz: Hz(b.bandwidth_hz.unwrap_or_default()),
                deviation_hz,
                sideband: sideband.map(Into::into),
                dwell_ms,
                average,
                bits,
                method: method.map(Into::into),
                bin_hz,
                audio_policy: audio_policy.map(Into::into),
                speech_level: speech_level.map(Into::into),
                dwell_scale,
                elastic,
                replace: replace.into_ids(),
                handler,
                needs: needs.into_iter().map(Into::into).collect(),
                options: option.into_iter().map(|o| (o.name, o.value)).collect(),
                beside: beside.map(JobId),
                choose: choose.into_params(),
            },
            Command::Job(JobCmd::Attach {
                kind,
                job,
                language,
                stream,
                service,
                picture,
                sound,
            }) => Op::JobAttach {
                service: service.map(|s| {
                    s.parse()
                        .map(zeta_core::ops::ServiceSelector::Id)
                        .unwrap_or_else(|_| zeta_core::ops::ServiceSelector::Name(s))
                }),
                picture,
                sound,
                kind,
                job: JobId(job),
                language,
                stream,
            },
            Command::Job(JobCmd::Retune {
                job,
                center_hz,
                bandwidth_hz,
                bin_hz,
                replace,
            }) => Op::JobRetune {
                job: JobId(job),
                center_hz: Hz(center_hz),
                bandwidth_hz: Hz(bandwidth_hz),
                bin_hz,
                replace: replace.into_ids(),
            },
            Command::Job(JobCmd::List { all }) => Op::JobList { all },
            Command::Job(JobCmd::Stop(a)) => Op::JobStop { job: job(a) },
            Command::Job(JobCmd::Restart { job, replace }) => Op::JobRestart {
                job: JobId(job),
                replace: replace.into_ids(),
            },
            Command::Job(JobCmd::Context(a)) => Op::JobContext { job: job(a) },
            Command::Iq(IqCmd::Read(s)) => Op::IqRead {
                selection: s.into(),
            },
            Command::Stream(StreamCmd::List) => Op::StreamList {},
            Command::Stream(StreamCmd::Tail {
                stream,
                max_frames,
                timeout_ms,
            }) => Op::StreamTail {
                stream: StreamId(stream),
                max_frames,
                timeout_ms,
            },
            Command::Graph(GraphCmd::Get(a)) => Op::GraphGet { job: job(a) },
            Command::Graph(GraphCmd::Put { job: a, file }) => Op::GraphPut {
                job: job(a),
                graph: read_graph(&file)?,
            },
            Command::Graph(GraphCmd::Start { file }) => Op::GraphStart {
                graph: read_graph(&file)?,
            },
            Command::Knowledge(KnowledgeCmd::Lookup {
                region,
                center_hz,
                bandwidth_hz,
            }) => Op::KnowledgeLookup {
                region,
                center_hz: Hz(center_hz),
                bandwidth_hz: Hz(bandwidth_hz),
            },
            Command::Origin(OriginCmd::Lookup {
                job,
                source,
                center_hz,
                bandwidth_hz,
                modulation,
            }) => Op::OriginLookup {
                job: job.map(JobId),
                source: source.map(SourceId),
                center_hz: center_hz.map(Hz),
                bandwidth_hz: bandwidth_hz.map(Hz),
                modulation,
            },
            Command::Plans { plan } => {
                if let Some(id) = plan
                    && !zeta_core::plans::PLANS.iter().any(|p| p.id == id)
                {
                    let known: Vec<&str> = zeta_core::plans::PLANS.iter().map(|p| p.id).collect();
                    return Err(OpError::Other {
                        message: format!("unknown plan {id} (known: {})", known.join(", ")),
                    });
                }
                Op::ChannelPlans {}
            }
            Command::Jobs(JobsCmd::Stop {
                source,
                kind,
                plan,
                group,
            }) => Op::JobsStop {
                source: source.map(SourceId),
                kind,
                plan,
                group,
            },
            Command::Plan(PlanCmd::Start {
                plan,
                channels,
                group,
                kind,
                source,
                deviation_hz,
                sideband,
                speech_level,
                attach,
                language,
                replace,
            }) => Op::PlanStart {
                plan,
                channels: channels.map(|c| c.0),
                group,
                kind,
                source: SourceId(source),
                deviation_hz,
                sideband: sideband.map(Into::into),
                speech_level: speech_level.map(Into::into),
                attach: attach.map(Into::into),
                language,
                replace: replace.into_ids(),
            },
            Command::Mix(MixCmd::Start { sources }) => Op::MixStart {
                sources: sources.map(|s| s.into_iter().map(SourceId).collect()),
            },
            Command::Bits(BitsCmd::Start {
                capture,
                modulation,
                symbol_rate_baud,
                order,
                ..
            }) => Op::BitsStart {
                capture,
                modulation: modulation.map(Modulation::from),
                symbol_rate_baud: symbol_rate_baud.map(Baud),
                order,
            },
            Command::Station(StationCmd::Set {
                lat,
                lon,
                alt_m,
                region,
                antenna,
            }) => Op::StationSet {
                lat,
                lon,
                alt_m,
                region,
                antennas: (!antenna.is_empty()).then(|| {
                    let mut all = Station::default_antennas(alt_m);
                    all.extend(antenna);
                    number_antennas(all)
                }),
            },
            Command::Capture(CaptureCmd::List {
                center_hz,
                bandwidth_hz,
            }) => Op::CaptureList {
                signal: center_hz.zip(bandwidth_hz).map(|(c, b)| SignalBand {
                    center_hz: Hz(c),
                    bandwidth_hz: Hz(b),
                }),
            },
            Command::Capture(CaptureCmd::Show { capture }) => Op::CaptureShow { capture },
            Command::Capture(CaptureCmd::Classify { capture }) => Op::CaptureClassify { capture },
            Command::Capture(CaptureCmd::Delete { capture }) => Op::CaptureDelete { capture },
            Command::Capture(CaptureCmd::Pin { capture }) => Op::CapturePin { capture },
            Command::Capture(CaptureCmd::Unpin { capture }) => Op::CaptureUnpin { capture },
            Command::Capture(CaptureCmd::Decode {
                capture,
                kind,
                handler,
                packets,
                option,
            }) => Op::CaptureDecode {
                capture,
                kind,
                handler,
                packets,
                options: option.into_iter().map(|o| (o.name, o.value)).collect(),
            },
            Command::Packets(PacketsCmd::List) => Op::PacketsList {},
            Command::Packets(PacketsCmd::Delete { capture }) => Op::PacketsDelete { capture },
            Command::Artefacts(ArtefactsCmd::List) => Op::ArtefactsList {},
            Command::Artefacts(ArtefactsCmd::Delete { artefact }) => {
                Op::ArtefactsDelete { artefact }
            }
            Command::Signature(SignatureCmd::List { state }) => Op::SignatureList { state },
            Command::Signature(SignatureCmd::Show { id }) => Op::SignatureShow { id },
            Command::Signature(SignatureCmd::Propose {
                capture,
                name,
                framing_file,
            }) => Op::SignaturePropose {
                capture,
                name,
                framing: framing_file.map(|f| read_json(&f)).transpose()?,
            },
            Command::Signature(SignatureCmd::Accept { id, name }) => {
                Op::SignatureAccept { id, name }
            }
            Command::Signature(SignatureCmd::Reject { id }) => Op::SignatureReject { id },
            Command::Signature(SignatureCmd::Retract { id }) => Op::SignatureRetract { id },
            Command::Signature(SignatureCmd::Delete { id }) => Op::SignatureDelete { id },
            Command::Station(StationCmd::Get) => Op::StationGet {},
            Command::Station(StationCmd::Clear) => Op::StationClear {},
            Command::Register(RegisterCmd::Site { provider, site_id }) => {
                Op::RegisterSite { provider, site_id }
            }
            Command::Modes(ModesCmd::List {
                family,
                state,
                role,
            }) => Op::ModesList {
                family,
                state,
                role,
            },
            Command::Modes(ModesCmd::Show { id }) => Op::ModesShow { id },
            Command::Modes(ModesCmd::Reload) => Op::ModesReload {},
            Command::Choice(ChoiceCmd::Policy(ChoicePolicyCmd::Get)) => Op::ChoicePolicyGet {},
            Command::Choice(ChoiceCmd::Policy(ChoicePolicyCmd::Set { file, lease })) => {
                use zeta_core::choice_policy::LeaseSetting;
                match (file, lease) {
                    (Some(f), _) => {
                        let v = read_json(&f)?;
                        Op::ChoicePolicySet {
                            policy: Some(serde_json::from_value(v).map_err(|e| {
                                OpError::Other {
                                    message: format!("{}: {e}", f.display()),
                                }
                            })?),
                            lease: None,
                        }
                    }
                    (None, Some(l)) => Op::ChoicePolicySet {
                        policy: None,
                        lease: Some(match l {
                            LeaseArg::Share => LeaseSetting::Share,
                            LeaseArg::Widen => LeaseSetting::Widen,
                        }),
                    },
                    (None, None) => {
                        return Err(OpError::Other {
                            message: "choice policy set takes --file or --lease".into(),
                        });
                    }
                }
            }
            Command::Handlers(HandlersCmd::Policy(HandlerPolicyCmd::Get)) => {
                Op::HandlerPolicyGet {}
            }
            Command::Handlers(HandlersCmd::Policy(HandlerPolicyCmd::Set { mode, handlers })) => {
                Op::HandlerPolicySet {
                    mode: mode.map(zeta_core::modes::ModeId),
                    order: handlers,
                }
            }
            Command::Themes(ThemesCmd::List) => Op::ThemesList {},
            Command::Sets => Op::SetList {},
            Command::Set(SetCmd::Start {
                set,
                radios,
                members,
                replace,
                prefer,
            }) => Op::SetStart {
                set,
                radios: radios.into_iter().flat_map(|r| r.0).collect(),
                members,
                replace: replace.into_ids(),
                prefer: prefer.into_iter().map(SourceId).collect(),
            },
            Command::Set(SetCmd::Stop { set }) => Op::SetStop { set },
            Command::Classify(s) => Op::Classify {
                selection: s.into(),
            },
            Command::Host { probe } => Op::Host { probe },
            Command::Schema => Op::Schema {},
            Command::OperatingGuide { .. }
            | Command::Serve(_)
            | Command::Ask(_)
            | Command::Soapy(_)
            | Command::SoapyWorker(_)
            | Command::PcapReplay(_)
            | Command::Ops(_)
            | Command::Modes(ModesCmd::Check { .. })
            | Command::Handlers(HandlersCmd::List)
            | Command::Registers(_)
            | Command::Transcripts(_)
            | Command::Events(_)
            | Command::Stream(StreamCmd::Save { .. }) => {
                return Ok(None);
            }
        }))
    }
}

/// The line `zeta classify` prints before its answer: `choice: <kind> <center> Hz <width>
/// Hz (<settled>, step <n>)`, followed by ` + <row>` for each row the job attaches (its
/// `attach`: a proved rider), or `choice: cannot tell: <reason>`; `None` for any other
/// result, and for an answer without a choice (an older node's).
pub fn choice_line(result: &zeta_core::ops::OpResult) -> Option<String> {
    let zeta_core::ops::OpResult::Classification {
        choice: Some(c), ..
    } = result
    else {
        return None;
    };
    let line = match &c.job {
        Some(j) => format!(
            "choice: {} {} Hz {} Hz ({}, step {}){}",
            j.kind,
            j.center_hz.0,
            j.bandwidth_hz.0,
            c.settled.name(),
            c.step,
            j.attach
                .iter()
                .map(|row| format!(" + {row}"))
                .collect::<String>()
        ),
        None => format!(
            "choice: cannot tell: {}",
            c.reason.as_deref().unwrap_or("no reason given")
        ),
    };
    Some(match step_two_line(c) {
        Some(more) => format!("{line}\n{more}"),
        None => line,
    })
}

/// The line under a choice that went past step 1: `step 2: <rows>, no frame` when step 2
/// ran and did not settle the answer (the rows it replayed, [`step_two_rows`]), `step 2 did
/// not run: <reason>` when a later step was asked for and step 2 did not run; `None` for
/// step 1's own answer (`classify`'s) and a step 2 that proved.
fn step_two_line(c: &zeta_core::choice::Choice) -> Option<String> {
    if c.steps_run.len() < 2 && c.not_tried.iter().all(|n| n.row.is_some()) {
        return None;
    }
    if c.steps_run.contains(&2) {
        return (c.step != 2).then(|| format!("step 2: {}, no frame", step_two_rows(c).join(", ")));
    }
    let why = c.not_tried.iter().find(|n| n.row.is_none())?;
    let why = why
        .reason
        .strip_prefix("not tried: ")
        .unwrap_or(&why.reason);
    Some(format!("step 2 did not run: {why}"))
}

/// The rows a step 2 that ran replayed: `could_prove` but the rows the budget left
/// unstarted (`not tried: budget`, [`zeta_core::node::OVER_BUDGET`]). A step 3 that started a trial had
/// budget left, so step 2 left none unstarted and the notes are step 3's: all of
/// `could_prove`. When every row has the note, step 3 noted the rows step 2 replayed after
/// step 2 spent the budget, and the answer does not say which they were: all of
/// `could_prove`, as before.
fn step_two_rows(c: &zeta_core::choice::Choice) -> Vec<&str> {
    let all: Vec<&str> = c.could_prove.iter().map(String::as_str).collect();
    if c.steps_run.contains(&3) {
        return all;
    }
    let over = |row: &str| {
        c.not_tried
            .iter()
            .any(|n| n.row.as_deref() == Some(row) && n.reason == zeta_core::node::OVER_BUDGET)
    };
    let started: Vec<&str> = all.iter().copied().filter(|r| !over(r)).collect();
    if started.is_empty() { all } else { started }
}

/// Keep only plan `id` in a `channel_plans` result.
pub fn narrow_plans(result: &mut zeta_core::ops::OpResult, id: Option<&str>) {
    if let (Some(id), zeta_core::ops::OpResult::ChannelPlans { plans }) = (id, result) {
        plans.retain(|p| p.id == id);
    }
}

fn read_graph(path: &std::path::Path) -> Result<Graph, OpError> {
    let json = read_json(path)?;
    serde_json::from_value(json).map_err(|e| OpError::Other {
        message: format!("{}: {e}", path.display()),
    })
}

/// The JSON file `path`; a read or parse failure names the file.
fn read_json(path: &std::path::Path) -> Result<serde_json::Value, OpError> {
    let other = |e: &dyn std::fmt::Display| OpError::Other {
        message: format!("{}: {e}", path.display()),
    };
    let text = std::fs::read_to_string(path).map_err(|e| other(&e))?;
    serde_json::from_str(&text).map_err(|e| other(&e))
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    #[test]
    fn parse_channels_sorts_dedups_and_refuses_bad_input() {
        assert_eq!(parse_channels("1,2,5-8").unwrap().0, [1, 2, 5, 6, 7, 8]);
        assert_eq!(parse_channels("2,1-2,1").unwrap().0, [1, 2]);
        for bad in ["1,,2", "8-5", "a", "5-", "-5", "1-5000"] {
            let e = parse_channels(bad).expect_err(bad);
            assert!(e.contains("channels"), "{bad}: {e}");
        }
    }
}

#[cfg(test)]
mod cli_graph_tests {
    use super::*;

    #[test]
    fn cli_graph_start_reads_the_graph_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("g.json");
        let g = serde_json::json!({
            "id": "g",
            "nodes": [{"id": "src", "kind": "capture_in", "params": {"captures": ["01A"]}}],
            "edges": [],
        });
        std::fs::write(&file, g.to_string()).unwrap();
        let cli = Cli::try_parse_from(["zeta", "graph", "start", "--file", file.to_str().unwrap()])
            .unwrap();
        let want: Graph = serde_json::from_value(g).unwrap();
        match cli.command.into_op().unwrap() {
            Some(Op::GraphStart { graph }) => assert_eq!(graph, want),
            op => panic!("graph start: {op:?}"),
        }
        let missing =
            Cli::try_parse_from(["zeta", "graph", "start", "--file", "/nonexistent/g.json"])
                .unwrap();
        assert!(missing.command.into_op().is_err());
    }
}

#[cfg(test)]
mod cli_bits_tests {
    use super::*;

    #[test]
    fn cli_bits_start_takes_the_nullable_fields_and_the_tail() {
        let cli = Cli::try_parse_from([
            "zeta",
            "bits",
            "start",
            "--capture",
            "X",
            "--modulation",
            "psk",
            "--order",
            "4",
            "--then-tail",
            "2,3000",
            "--keep",
        ])
        .unwrap();
        assert_eq!(
            cli.command.then_tail(),
            Some(ThenTail {
                max_frames: 2,
                timeout_ms: 3000
            })
        );
        assert!(cli.command.keep());
        assert!(cli.command.mutates());
        match cli.command.into_op().unwrap() {
            Some(Op::BitsStart {
                capture,
                modulation,
                symbol_rate_baud,
                order,
            }) => {
                assert_eq!(capture, "X");
                assert_eq!(modulation, Some(Modulation::Psk));
                assert_eq!(symbol_rate_baud, None);
                assert_eq!(order, Some(4));
            }
            op => panic!("bits start: {op:?}"),
        }
    }
}

#[cfg(test)]
mod cli_signature_tests {
    use super::*;

    fn op(args: &[&str]) -> Op {
        let cli = Cli::try_parse_from(args).unwrap();
        cli.command.into_op().unwrap().expect("an op")
    }

    #[test]
    fn cli_signature_accept_takes_the_id_and_the_name() {
        assert_eq!(
            op(&["zeta", "signature", "accept", "--id", "X", "--name", "a b"]),
            Op::SignatureAccept {
                id: "X".into(),
                name: Some("a b".into())
            }
        );
        assert_eq!(
            op(&["zeta", "signature", "reject", "--id", "X"]),
            Op::SignatureReject { id: "X".into() }
        );
    }

    #[test]
    fn cli_signature_retract_and_delete_take_the_id() {
        assert_eq!(
            op(&["zeta", "signature", "retract", "--id", "X"]),
            Op::SignatureRetract { id: "X".into() }
        );
        assert_eq!(
            op(&["zeta", "signature", "delete", "--id", "X"]),
            Op::SignatureDelete { id: "X".into() }
        );
        assert!(Cli::try_parse_from(["zeta", "signature", "retract"]).is_err());
    }

    #[test]
    fn cli_signature_list_takes_an_optional_state() {
        assert_eq!(
            op(&["zeta", "signature", "list"]),
            Op::SignatureList { state: None }
        );
        assert_eq!(
            op(&["zeta", "signature", "list", "--state", "accepted"]),
            Op::SignatureList {
                state: Some(SignatureState::Accepted)
            }
        );
        assert!(Cli::try_parse_from(["zeta", "signature", "list", "--state", "nope"]).is_err());
    }

    #[test]
    fn cli_signature_propose_reads_the_framing_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("framing.json");
        let framing =
            serde_json::json!({"sync": {"hex": "2dd4", "bits": 16}, "length": {"fixed_bits": 272}});
        std::fs::write(&file, framing.to_string()).unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(
            op(&[
                "zeta",
                "signature",
                "propose",
                "--capture",
                "C",
                "--framing-file",
                path
            ]),
            Op::SignaturePropose {
                capture: "C".into(),
                name: None,
                framing: Some(framing)
            }
        );
        let missing = Cli::try_parse_from([
            "zeta",
            "signature",
            "propose",
            "--capture",
            "C",
            "--framing-file",
            "/nonexistent/f.json",
        ])
        .unwrap();
        assert!(missing.command.into_op().is_err());
    }

    #[test]
    fn cli_signature_writes_are_refused_beside_serve_and_reads_are_not() {
        let mutates = |args: &[&str]| Cli::try_parse_from(args).unwrap().command.mutates();
        assert!(mutates(&["zeta", "signature", "propose", "--capture", "C"]));
        assert!(mutates(&["zeta", "signature", "accept", "--id", "X"]));
        assert!(mutates(&["zeta", "signature", "reject", "--id", "X"]));
        assert!(mutates(&["zeta", "signature", "retract", "--id", "X"]));
        assert!(mutates(&["zeta", "signature", "delete", "--id", "X"]));
        assert!(!mutates(&["zeta", "signature", "list"]));
        assert!(!mutates(&["zeta", "signature", "show", "--id", "X"]));
    }
}

#[cfg(test)]
mod cli_source_measure_tests {
    use super::*;

    #[test]
    fn source_measure_maps_to_the_op_and_mutates() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).unwrap().command;
        let cmd = parse(&["zeta", "source", "measure", "--source", "radio0"]);
        assert!(cmd.mutates());
        assert_eq!(
            cmd.into_op().unwrap(),
            Some(Op::SourceMeasure {
                source: SourceId("radio0".into()),
                replace: vec![],
            })
        );
        // `--replace` as `source pin`'s.
        let cmd = parse(&[
            "zeta",
            "source",
            "measure",
            "--source",
            "radio0",
            "--replace",
            "a,b",
        ]);
        assert_eq!(
            cmd.into_op().unwrap(),
            Some(Op::SourceMeasure {
                source: SourceId("radio0".into()),
                replace: vec![JobId("a".into()), JobId("b".into())],
            })
        );
        assert!(Cli::try_parse_from(["zeta", "source", "measure"]).is_err());
    }
}

#[cfg(test)]
mod cli_set_tests {
    use super::*;

    fn op(args: &[&str]) -> Op {
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(cli.command.mutates(), "{args:?}");
        cli.command.into_op().unwrap().expect("an op")
    }

    #[test]
    fn zeta_set_start_and_stop_map_to_the_ops() {
        let start = [
            "zeta",
            "set",
            "start",
            "--set",
            "airband",
            "--radio",
            "wide=b210",
            "--radio",
            "second=",
        ];
        assert_eq!(
            op(&start),
            Op::SetStart {
                set: "airband".into(),
                radios: [
                    ("wide".to_string(), Some(SourceId("b210".into()))),
                    ("second".to_string(), None),
                ]
                .into_iter()
                .collect(),
                members: None,
                replace: vec![],
                prefer: vec![],
            }
        );
        assert_eq!(
            op(&[
                "zeta",
                "set",
                "start",
                "--set",
                "airband",
                "--radio",
                "wide=b210,second=hackrf",
                "--members",
                "acars,vdl2",
                "--replace",
                "J1",
            ]),
            Op::SetStart {
                set: "airband".into(),
                radios: [
                    ("wide".to_string(), Some(SourceId("b210".into()))),
                    ("second".to_string(), Some(SourceId("hackrf".into()))),
                ]
                .into_iter()
                .collect(),
                members: Some(vec!["acars".into(), "vdl2".into()]),
                replace: vec![JobId("J1".into())],
                prefer: vec![],
            }
        );
        // `--prefer` names the sources a `null` role tries first, in order.
        match op(&[
            "zeta",
            "set",
            "start",
            "--set",
            "airband",
            "--radio",
            "wide=,second=",
            "--prefer",
            "b210,hackrf",
        ]) {
            Op::SetStart { prefer, .. } => {
                assert_eq!(
                    prefer,
                    vec![SourceId("b210".into()), SourceId("hackrf".into())]
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            op(&["zeta", "set", "stop", "--set", "airband"]),
            Op::SetStop {
                set: "airband".into()
            }
        );
        for bad in ["wide", "=b210"] {
            let args = ["zeta", "set", "start", "--set", "airband", "--radio", bad];
            assert!(Cli::try_parse_from(args).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_set_start_without_radio_fills_every_role_as_null() {
        let set = |id: &str, roles: &[&str]| zeta_core::ops::SetInfo {
            id: id.into(),
            name: id.into(),
            notes: String::new(),
            state: zeta_core::sets::SetState::Ready,
            reason: None,
            file: String::new(),
            radios: roles
                .iter()
                .map(|r| {
                    let radio = zeta_core::sets::Radio {
                        note: String::new(),
                    };
                    (r.to_string(), radio)
                })
                .collect(),
            members: vec![],
            running: None,
        };
        let sets = [
            set("pagers_au", &["radio"]),
            set("airband", &["wide", "second"]),
        ];
        let mut bare = op(&["zeta", "set", "start", "--set", "airband"]);
        assert!(wants_roles(&bare));
        null_roles(&mut bare, &sets);
        let Op::SetStart { radios, .. } = &bare else {
            panic!("{bare:?}");
        };
        let want: std::collections::BTreeMap<String, Option<SourceId>> =
            [("second".into(), None), ("wide".into(), None)]
                .into_iter()
                .collect();
        assert_eq!(radios, &want);
        assert!(!wants_roles(&bare));
        // Named roles are sent as given; an unknown set is left for the op to refuse.
        let named = [
            "zeta",
            "set",
            "start",
            "--set",
            "airband",
            "--radio",
            "wide=b210",
        ];
        let mut given = op(&named);
        assert!(!wants_roles(&given));
        null_roles(&mut given, &sets);
        assert_eq!(given, op(&named));
        let mut unknown = op(&["zeta", "set", "start", "--set", "nope"]);
        null_roles(&mut unknown, &sets);
        assert!(wants_roles(&unknown));
    }
}

#[cfg(test)]
mod cli_origin_tests {
    use super::*;

    #[test]
    fn cli_origin_lookup_takes_a_job_or_a_band() {
        let cli = Cli::try_parse_from(["zeta", "origin", "lookup", "--job", "J1"]).unwrap();
        assert!(cli.command.mutates());
        assert_eq!(
            cli.command.into_op().unwrap(),
            Some(Op::OriginLookup {
                job: Some(JobId("J1".into())),
                source: None,
                center_hz: None,
                bandwidth_hz: None,
                modulation: None,
            })
        );
        let cli = Cli::try_parse_from([
            "zeta",
            "origin",
            "lookup",
            "--source",
            "rx",
            "--center-hz",
            "403025000",
            "--bandwidth-hz",
            "12500",
            "--modulation",
            "fm,fsk",
        ])
        .unwrap();
        assert!(!cli.command.mutates());
        assert_eq!(
            cli.command.into_op().unwrap(),
            Some(Op::OriginLookup {
                job: None,
                source: Some(SourceId("rx".into())),
                center_hz: Some(Hz(403_025_000)),
                bandwidth_hz: Some(Hz(12_500)),
                modulation: Some(vec!["fm".into(), "fsk".into()]),
            })
        );
        // --job is exclusive with the band; the band needs all three; one form is required.
        for bad in [
            &["--job", "J1", "--source", "rx"][..],
            &["--source", "rx", "--center-hz", "1"][..],
            &["--center-hz", "1", "--bandwidth-hz", "2"][..],
            &[][..],
        ] {
            let args = ["zeta", "origin", "lookup"].iter().chain(bad.iter());
            assert!(Cli::try_parse_from(args).is_err(), "{bad:?}");
        }
    }
}

#[cfg(test)]
mod soapy_worker_tests {
    use super::*;

    fn progress(extra: &[&str]) -> bool {
        let base = [
            "zeta",
            "soapy-worker",
            "--id",
            "x",
            "--args",
            "driver=hackrf",
        ];
        let cli = Cli::try_parse_from(base.iter().chain(extra)).unwrap();
        match cli.command {
            Command::SoapyWorker(a) => a.progress,
            c => panic!("soapy-worker: {c:?}"),
        }
    }

    #[test]
    fn soapy_worker_progress_is_off_unless_passed() {
        assert!(!progress(&[]));
        assert!(progress(&["--progress"]));
    }
}

#[cfg(test)]
mod serve_tests {
    use super::*;

    fn serve(extra: &[&str]) -> Result<ServeArgs, clap::Error> {
        let base = ["zeta", "serve"];
        match Cli::try_parse_from(base.iter().chain(extra))?.command {
            Command::Serve(a) => Ok(a),
            c => panic!("serve: {c:?}"),
        }
    }

    #[test]
    fn max_streams_defaults_to_the_stream_pool_of_the_limits() {
        let limits = serve(&[]).unwrap().limits();
        assert_eq!(limits.max_ws, zeta_ws::Limits::default().max_ws);
        assert_eq!(limits.max_ws, 64);
    }

    #[test]
    fn max_streams_sets_the_stream_pool() {
        let args = serve(&["--max-streams", "3"]).unwrap();
        assert_eq!(args.limits().max_ws, 3);
    }

    #[test]
    fn max_streams_zero_is_refused_plainly() {
        let e = serve(&["--max-streams", "0"]).unwrap_err().to_string();
        assert!(e.contains("--max-streams must be at least 1"), "{e}");
        let e = serve(&["--max-streams", "many"]).unwrap_err().to_string();
        assert!(e.contains("--max-streams must be a whole number"), "{e}");
    }
}

#[cfg(test)]
mod cli_capture_decode_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut v = vec!["zeta", "capture", "decode"];
        v.extend_from_slice(args);
        Cli::try_parse_from(v).unwrap().command
    }

    #[test]
    fn capture_decode_parses_to_its_op() {
        match parse(&["--capture", "C", "--kind", "aprs_decode"])
            .into_op()
            .unwrap()
        {
            Some(Op::CaptureDecode {
                capture,
                kind,
                handler,
                packets,
                ..
            }) => {
                assert_eq!(capture, "C");
                assert_eq!(kind, "aprs_decode");
                assert_eq!(handler, None);
                assert!(!packets);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn capture_decode_takes_a_handler_and_packets() {
        match parse(&[
            "--capture",
            "C",
            "--kind",
            "adsb_decode",
            "--handler",
            "dump1090",
            "--option",
            "gain=high",
            "--packets",
        ])
        .into_op()
        .unwrap()
        {
            Some(Op::CaptureDecode {
                handler,
                packets,
                options,
                ..
            }) => {
                assert_eq!(handler.as_deref(), Some("dump1090"));
                assert!(packets);
                assert_eq!(
                    options,
                    [("gain".to_string(), serde_json::json!("high"))]
                        .into_iter()
                        .collect()
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn capture_decode_mutates() {
        assert!(parse(&["--capture", "C", "--kind", "aprs_decode"]).mutates());
    }

    #[test]
    fn capture_writes_are_refused_beside_serve_and_reads_are_not() {
        let mutates = |args: &[&str]| Cli::try_parse_from(args).unwrap().command.mutates();
        assert!(mutates(&["zeta", "capture", "delete", "--capture", "C"]));
        assert!(mutates(&["zeta", "capture", "pin", "--capture", "C"]));
        assert!(mutates(&["zeta", "capture", "unpin", "--capture", "C"]));
        assert!(!mutates(&["zeta", "capture", "list"]));
    }
}

#[cfg(test)]
mod cli_choice_policy_tests {
    use super::*;
    use zeta_core::choice_policy::LeaseSetting;

    #[test]
    fn choice_policy_set_lease_maps_straight_to_the_op() {
        let cmd = Cli::try_parse_from(["zeta", "choice", "policy", "set", "--lease", "widen"])
            .unwrap()
            .command;
        assert!(cmd.mutates());
        assert_eq!(
            cmd.into_op().unwrap(),
            Some(Op::ChoicePolicySet {
                policy: None,
                lease: Some(LeaseSetting::Widen),
            })
        );
        let get = Cli::try_parse_from(["zeta", "choice", "policy", "get"])
            .unwrap()
            .command;
        assert!(!get.mutates());
        assert_eq!(get.into_op().unwrap(), Some(Op::ChoicePolicyGet {}));
    }
}

#[cfg(test)]
mod cli_choose_tests {
    use super::*;
    use zeta_core::ops::ChooseParams;

    fn choose_of(args: &[&str]) -> Option<ChooseParams> {
        let base = [
            "zeta",
            "job",
            "start",
            "--source",
            "rx",
            "--center-hz",
            "439100000",
            "--bandwidth-hz",
            "20000",
        ];
        let all: Vec<&str> = base.iter().chain(args).copied().collect();
        let cmd = Cli::try_parse_from(all).unwrap().command;
        match cmd.into_op().unwrap() {
            Some(Op::JobStart { choose, .. }) => choose,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn job_start_choose_takes_its_flags() {
        assert_eq!(
            choose_of(&[
                "--kind",
                "choose",
                "--up-to",
                "3",
                "--start",
                "--transient",
                "--span-start-ns",
                "1000",
                "--span-end-ns",
                "3000",
            ]),
            Some(ChooseParams {
                up_to: Some(3),
                surface: None,
                start: true,
                transient: true,
                span: Some(Span {
                    start_ns: Timestamp(1000),
                    end_ns: Timestamp(3000),
                }),
            })
        );
        // None given: every member's default.
        assert_eq!(choose_of(&["--kind", "choose"]), None);
        // On another kind the flags still reach the node, which refuses them.
        assert!(choose_of(&["--kind", "fm_demod", "--up-to", "2"]).is_some());
        assert_eq!(choose_of(&["--kind", "fm_demod"]), None);
        // A span takes both ends.
        let half = [
            "zeta",
            "job",
            "start",
            "--kind",
            "choose",
            "--source",
            "rx",
            "--center-hz",
            "1",
            "--bandwidth-hz",
            "1",
            "--span-start-ns",
            "1000",
        ];
        assert!(Cli::try_parse_from(half).is_err());
    }
}

#[cfg(test)]
mod cli_attach_tests {
    use super::*;
    use zeta_core::choice::{Choice, ChoiceJob, Settled};
    use zeta_core::ops::OpResult;

    fn attach_op(args: &[&str]) -> Op {
        let all: Vec<&str> = ["zeta", "job", "attach"]
            .iter()
            .chain(args)
            .copied()
            .collect();
        let cmd = Cli::try_parse_from(all).unwrap().command;
        assert!(cmd.mutates());
        cmd.into_op().unwrap().expect("an op")
    }

    #[test]
    fn a_service_attach_sends_no_rate_it_was_not_given() {
        // No --picture: no picture at all (the node's width, rate and row).
        let op = attach_op(&["--kind", "service", "--job", "J1", "--service", "1"]);
        let Op::JobAttach { picture, .. } = &op else {
            panic!("{op:?}")
        };
        assert_eq!(picture, &None);
        let sent = serde_json::to_value(&op).unwrap();
        assert!(sent.get("picture").is_none(), "{sent}");
        // A width alone: no rate sent, so none is held; a rate given is sent and held.
        let op = attach_op(&[
            "--kind",
            "service",
            "--job",
            "J1",
            "--service",
            "1",
            "--picture",
            r#"{"width": 320}"#,
        ]);
        let sent = serde_json::to_value(&op).unwrap();
        assert_eq!(sent["picture"], serde_json::json!({"width": 320}), "{sent}");
        let op = attach_op(&[
            "--kind",
            "service",
            "--job",
            "J1",
            "--service",
            "1",
            "--picture",
            r#"{"width": 320, "rate": "half"}"#,
        ]);
        let sent = serde_json::to_value(&op).unwrap();
        assert_eq!(sent["picture"]["rate"], "half", "{sent}");
    }

    #[test]
    fn job_attach_takes_a_rider_row_as_its_kind() {
        assert_eq!(
            attach_op(&["--kind", "rds_decode", "--job", "J1"]),
            Op::JobAttach {
                kind: JobKind::from_name("rds_decode").unwrap(),
                job: JobId("J1".into()),
                language: None,
                service: None,
                picture: None,
                sound: None,
                stream: None,
            }
        );
        // The built-in attachable kinds keep their flags.
        assert_eq!(
            attach_op(&[
                "--kind",
                "transcribe",
                "--job",
                "J1",
                "--language",
                "de",
                "--stream",
                "slot2",
            ]),
            Op::JobAttach {
                kind: JobKind::Transcribe,
                job: JobId("J1".into()),
                language: Some("de".into()),
                service: None,
                picture: None,
                sound: None,
                stream: Some("slot2".into()),
            }
        );
        assert_eq!(
            attach_op(&["--kind", "packets", "--job", "J1"]),
            Op::JobAttach {
                kind: JobKind::Packets,
                job: JobId("J1".into()),
                language: None,
                service: None,
                picture: None,
                sound: None,
                stream: None,
            }
        );
        // Not a kind name at all: refused before an op is built.
        assert!(
            Cli::try_parse_from(["zeta", "job", "attach", "--kind", "Bad-Kind", "--job", "J1"])
                .is_err()
        );
    }

    fn classification(choice: Choice) -> OpResult {
        OpResult::Classification {
            labels: vec![],
            tried: vec![],
            allocations: vec![],
            origins: None,
            register: None,
            features: None,
            choice: Some(Box::new(choice)),
        }
    }

    fn choice_of(kind: &str, attach: &[&str]) -> Choice {
        Choice {
            job: Some(ChoiceJob {
                kind: kind.into(),
                center_hz: Hz(106_100_000),
                bandwidth_hz: Hz(200_000),
                params: Default::default(),
                attach: attach.iter().map(|s| s.to_string()).collect(),
            }),
            row: Some(kind.into()),
            step: 1,
            settled: Settled::Proved,
            evidence: vec![],
            runner_up: None,
            could_prove: vec![],
            not_tried: vec![],
            reason: None,
            steps_run: vec![1],
        }
    }

    #[test]
    fn the_choice_line_names_each_rider_the_job_attaches() {
        assert_eq!(
            choice_line(&classification(choice_of("wfm_demod", &["rds_decode"]))).as_deref(),
            Some("choice: wfm_demod 106100000 Hz 200000 Hz (proved, step 1) + rds_decode")
        );
        assert_eq!(
            choice_line(&classification(choice_of(
                "wfm_demod",
                &["a_rider", "b_rider"]
            )))
            .as_deref(),
            Some("choice: wfm_demod 106100000 Hz 200000 Hz (proved, step 1) + a_rider + b_rider")
        );
        assert_eq!(
            choice_line(&classification(choice_of("wfm_demod", &[]))).as_deref(),
            Some("choice: wfm_demod 106100000 Hz 200000 Hz (proved, step 1)")
        );
    }
}

#[cfg(test)]
mod cli_step_two_tests {
    use super::*;
    use zeta_core::choice::{Choice, NotTried, Settled};

    fn tried(could: &[&str], steps: &[u8], over: &[&str]) -> Choice {
        Choice {
            job: None,
            row: None,
            step: 1,
            settled: Settled::CannotTell,
            evidence: vec![],
            runner_up: None,
            could_prove: could.iter().map(|s| s.to_string()).collect(),
            not_tried: over
                .iter()
                .map(|r| NotTried {
                    row: Some(r.to_string()),
                    reason: zeta_core::node::OVER_BUDGET.into(),
                })
                .collect(),
            reason: Some("no row serves unknown".into()),
            steps_run: steps.to_vec(),
        }
    }

    #[test]
    fn the_step_two_line_names_only_the_rows_step_two_replayed() {
        // The budget left two rows unstarted: they are not named.
        let c = tried(&["a", "b", "c"], &[1, 2], &["b", "c"]);
        assert_eq!(step_two_line(&c).as_deref(), Some("step 2: a, no frame"));
        // Nothing left unstarted: every row.
        let c = tried(&["a", "b"], &[1, 2], &[]);
        assert_eq!(step_two_line(&c).as_deref(), Some("step 2: a, b, no frame"));
        // A step 3 that ran had budget left: its notes are its own.
        let c = tried(&["a", "b"], &[1, 2, 3], &["b"]);
        assert_eq!(step_two_line(&c).as_deref(), Some("step 2: a, b, no frame"));
    }
}

fn parse_service_picture(s: &str) -> Result<zeta_core::ops::ServicePicture, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}
