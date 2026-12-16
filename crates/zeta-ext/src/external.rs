//! `external_decode`: a mode row's external program run as a stage (spec 5.2).
//!
//! The params are `{"mode": "<row id>"}`, with `"handler": "<id>"` for a handler file's
//! program in place of the row's own: the program block (programs, args, input, output,
//! parser) is resolved from the loaded [`ModeRegistry`] at launch
//! ([`ModeRegistry::program_block`]), never taken from the graph, so a `graph_put`
//! cannot run an arbitrary program. Every event carries the handler's id (`handler`; a
//! program row's own is its first program), and a handler file's fields its entry's `extra`
//! names beside the row's, and the constants its `const` gives. The stage
//! reaches the registry through a [`ModesHandle`] set once the registry is loaded (the
//! stage registry the rows validate against is built first) and replaced on a reload,
//! read at each run; a run with the handle still empty fails `external_decode: no mode
//! registry`.
//!
//! **A run.** Pick a free loopback port when the args or output use `$port`; substitute
//! `$port`, `$rate_hz` (the row's `input.rate_hz`), `$center_hz` (the first IQ frame's
//! centre, waited for only when used), `$bandwidth_hz` (the job's band width in Hz, from
//! the stage's params; a retune relaunches the stage with the new one) and `$fifo` (the named pipe the input goes to with
//! `via: fifo`, in a directory of its own under the stage's run directory,
//! `<state_dir>/run` on a node, removed when the run ends; a stage without one fails a
//! fifo row); spawn ([`crate::proc`]); feed the IQ
//! frames resampled from the rate each frame carries to `input.rate_hz` and written as
//! `input.format` (`cu8`, `cs8`, `cs16`, `cf32`, interleaved I/Q, little-endian) to stdin
//! or the fifo, or for an `input.stream: audio` row the audio frames of its demod mixed
//! to mono, resampled and written `s16` or `f32`; with `input.gain` the samples are
//! multiplied first ([`Gain`], a fixed gain or an AGC, its clips counted on the
//! samples the program receives); with `container: wav` one WAV header
//! ([`wav_header`]) goes first, once per run; read output lines from stdout or the TCP
//! port (connecting with retries for [`CONNECT_TIMEOUT`]); parse each with the row's parser ([`crate::parsers`]) and
//! publish it in the row's envelope (`protocol`, `summary`, `t_ns` the latest input
//! frame's start). A line the parser cannot read is counted in the job's context as
//! `external.unparsed`, never fatal; a program that prints nothing is not an error.
//!
//! **Packets.** A row with a `packets` block gets a second output, its packet stream
//! ([`ExternalDecodeStage`]'s `outputs_for`), and `$packet_port` a second free loopback
//! port. Once the events' output is connected, a task reads the packet output (stdout, or
//! the port, connected with the same retries for [`CONNECT_TIMEOUT`]), cuts it with the
//! row's packet parser ([`crate::packet_parsers`]) and publishes each packet with the
//! provenance the events carry, only while the packet stream has a reader (the framing
//! is kept all the same). A port that never opens, a stream the parser refuses, a read
//! error or the program closing its packet output while it runs on (with the bytes of a
//! partial packet it left) ends the packets alone, noted once as `external.packets`
//! beside `external.unparsed` in the job's context (a refused stream is still read to its
//! end and thrown away, so the program is never cut off); the job and its events go on.
//! The output closing as the run ends (the input done, or the program exiting within
//! [`PACKET_LOST_GRACE`]) is no loss and is not noted.
//!
//! **Ending.** Cancel kills and reaps the child and returns `Cancelled`. When the input
//! closes, the child's input is closed and it gets [`EXIT_GRACE`] to finish; a clean exit
//! then is `Ok(())` (lines still unread are published first, and the packet output is
//! read until the program closes it, at most [`DRAIN`] more). Any other exit is
//! `Failed("<mode id>: <program> exited with <status> (<stderr tail>)")`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use num_complex::Complex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::ExitStatus;
use tokio::io::{AsyncBufRead, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin};
use tokio::sync::{broadcast, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use zeta_core::modes::{
    Container, Decoder, FieldPath, InputGain, InputStream, InputVia, Missing, ModeRegistry,
    ModeRow, ModeState, OutputVia, Parser, Piece, ProgramBlock, ProgramFinish, SampleFormat,
    file_name_problem, program_pieces,
};
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Provenance, SourceId, Span, StreamId, StreamKind, Timestamp};
use zeta_dsp::resample::Resampler;

use crate::packet_parsers::{PacketParser, Parsed};
use crate::parsers::kiss_frames;
use crate::proc::{self, AbortOnDrop, EXIT_GRACE, LINE_MAX, Pipes, Proc, STOP_GRACE, Signal, lock};

mod artefacts;
mod rtl_tcp;
mod status;
mod transport;

/// The stage kind.
pub const EXTERNAL_DECODE_KIND: &str = "external_decode";
/// How long the child has to open its output port, and how often it is tried.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_RETRY: Duration = Duration::from_millis(100);
/// How long a closed or failed packet output waits before it is noted: a program exiting
/// closes it first, and the run ending meanwhile ends the packet reader without a note.
pub const PACKET_LOST_GRACE: Duration = Duration::from_secs(1);
/// How long output lines still unread are published after the child exits, and how long
/// a run whose input is done still reads the packet output until the program closes it.
const DRAIN: Duration = Duration::from_secs(1);
/// How often a run whose ask has been answered polls its program's group, once its
/// leader is gone and its other processes still hold its output open: far enough
/// not to busy the loop, near enough that the run ends with them.
const GROUP_POLL: Duration = Duration::from_millis(100);
/// How often the job's `external.unparsed` count is noted at most.
const NOTE_EVERY: Duration = Duration::from_secs(1);
/// How often opening the fifo is retried while the child has not opened it to read.
const FIFO_RETRY: Duration = Duration::from_millis(20);
/// The most bytes of the packet output read at once.
const PACKET_READ: usize = 64 * 1024;

/// The length of the header [`wav_header`] writes.
pub const WAV_HEADER_LEN: usize = 44;
/// The RIFF and data sizes of a WAV header on a stream of unknown length.
pub const WAV_STREAM_SIZE: u32 = 0xFFFF_FFFF;

/// The loaded mode registry, set once the rows are loaded and replaced on a reload; a
/// run reads the rows the handle holds when it starts.
pub use zeta_core::modes::ModesHandle;

/// `external_decode`'s params: the row to run, and which of its handlers.
#[derive(JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct ExternalParams {
    /// A mode's id (`modes_list`).
    pub mode: String,
    /// The handler whose program runs, one of the mode's `handlers`; absent for the
    /// row's own (a program row's decoder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    /// The job's band width in Hz, for `$bandwidth_hz`; a retune relaunches the stage
    /// with the new tuning's. Absent (a stage placed by hand) it reads as 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_hz: Option<u64>,
    /// The options the job's start set, resolved against the row's `decoder.options`
    /// (defaults filled in), each an argument or a file body takes as `$opt.<name>`;
    /// `{}` when the row declares none.
    #[serde(default)]
    pub options: std::collections::BTreeMap<String, serde_json::Value>,
}

/// IQ or audio in (as the row's `input.stream` says), one event per parsed output line
/// of the row's program out.
pub struct ExternalDecodeStage {
    spec: StageSpec,
    modes: ModesHandle,
    env: Vec<(OsString, OsString)>,
    run_dir: Option<PathBuf>,
}

impl ExternalDecodeStage {
    /// The stage running the rows of `modes`.
    pub fn new(modes: Arc<ModeRegistry>) -> Self {
        Self::deferred(ModesHandle::from(modes))
    }

    /// The stage running the rows of the registry `handle` holds at each run (set it
    /// once the registry is loaded; until then every run fails).
    pub fn deferred(handle: ModesHandle) -> Self {
        Self {
            spec: StageSpec {
                kind: EXTERNAL_DECODE_KIND,
                inputs: vec![StreamKind::Iq, StreamKind::Audio],
                outputs: vec![StreamKind::Event, StreamKind::Packet, StreamKind::Ts],
                params_schema: schemars::schema_for!(ExternalParams),
            },
            modes: handle,
            env: Vec::new(),
            run_dir: None,
        }
    }

    /// The directory fifo rows make their pipes in (`<state_dir>/run` on a node), made
    /// when first needed. Without one a fifo row fails.
    pub fn with_run_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.run_dir = Some(dir.into());
        self
    }

    /// Extra variables for the child, on top of the cleared environment (tests).
    pub fn with_env<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        self.env
            .extend(vars.into_iter().map(|(k, v)| (k.into(), v.into())));
        self
    }
}

/// The ready program row `id` of the registry `handle` holds and the program it runs (its
/// own handler's): the registry's probed program, else (a registry nobody probed, as in
/// tests) the row's `programs` looked up now. Shared by `external_decode` and the
/// `adsb_decode` alias so both apply the same readiness rules. Failures: `<prefix>: no
/// mode registry`, `<prefix>: unknown mode <id>`, `<id>: <reason>` for a row that is not ready,
/// `<prefix>: mode <id> is not a program row`, `<id>: no program found (tried ...)`.
pub(crate) fn resolve(
    handle: &ModesHandle,
    id: &str,
    prefix: &str,
) -> Result<Resolved, StageError> {
    resolve_handler(handle, id, None, prefix)
}

/// What a run of a mode's program needs: the row (its envelope), the program block that
/// runs (the row's own, or a handler file's entry), the program found, and the handler's
/// id every event carries.
pub(crate) struct Resolved {
    pub row: ModeRow,
    pub block: ProgramBlock,
    pub program: PathBuf,
    pub handler: String,
    /// The event fields the handler adds beside the row's (a handler file entry's
    /// `extra`; none for the row's own).
    pub extra: BTreeMap<String, FieldPath>,
    /// The event fields the handler sets to a constant (a handler file entry's `const`;
    /// none for the row's own).
    pub consts: BTreeMap<String, Value>,
}

/// [`resolve`] of the handler `handler` of mode `id` (`None`: the row's own, as
/// `resolve`): its block from [`ModeRegistry::program_block`], its probed program, else
/// its `programs` looked up now. Beyond `resolve`'s failures: `<prefix>: mode <id> has no
/// handler <h>`, `<id>: <reason>` for a handler that is not ready, `<prefix>: handler
/// <h> of mode <id> runs no program`.
pub(crate) fn resolve_handler(
    handle: &ModesHandle,
    id: &str,
    handler: Option<&str>,
    prefix: &str,
) -> Result<Resolved, StageError> {
    let failed = |m: String| StageError::Failed(m);
    let reg = handle
        .get()
        .ok_or_else(|| failed(format!("{prefix}: no mode registry")))?;
    let m = reg
        .get(id)
        .ok_or_else(|| failed(format!("{prefix}: unknown mode {id}")))?;
    let Some(h) = handler else {
        if m.state != ModeState::Ready {
            return Err(failed(format!(
                "{id}: {}",
                m.reason.as_deref().unwrap_or("not ready")
            )));
        }
        let Some(Decoder::Program(block)) = &m.row.decoder else {
            return Err(failed(format!("{prefix}: mode {id} is not a program row")));
        };
        let program = find_program(m.program.clone(), block, id)?;
        return Ok(Resolved {
            row: m.row.clone(),
            block: block.clone(),
            program,
            handler: m.own_handler(),
            extra: BTreeMap::new(),
            consts: BTreeMap::new(),
        });
    };
    let found = m
        .handler(Some(h))
        .ok_or_else(|| failed(format!("{prefix}: mode {id} has no handler {h}")))?;
    if found.state != ModeState::Ready {
        return Err(failed(format!(
            "{id}: {}",
            found.reason.as_deref().unwrap_or("not ready")
        )));
    }
    let block = reg.program_block(id, h).ok_or_else(|| {
        failed(format!(
            "{prefix}: handler {h} of mode {id} runs no program"
        ))
    })?;
    let program = find_program(found.program, &block, id)?;
    Ok(Resolved {
        row: m.row.clone(),
        block,
        extra: reg.handler_extra(id, h),
        consts: reg.handler_consts(id, h),
        program,
        handler: h.to_string(),
    })
}

/// `probed`, else the first of `block`'s programs found now; `<id>: no program found
/// (tried ...)` when none is.
fn find_program(
    probed: Option<PathBuf>,
    block: &ProgramBlock,
    id: &str,
) -> Result<PathBuf, StageError> {
    probed
        .or_else(|| proc::find_handler(&block.programs))
        .ok_or_else(|| {
            StageError::Failed(format!(
                "{id}: no program found (tried {})",
                block.programs.join(", ")
            ))
        })
}

#[async_trait]
impl Stage for ExternalDecodeStage {
    fn spec(&self) -> &StageSpec {
        &self.spec
    }

    fn backend(&self) -> Backend {
        Backend::Cpu
    }

    /// Events, and packets after them when the program block of the handler the params
    /// name (absent: the row's own) has a `packets` block; events only for a mode or
    /// handler the handle does not hold (the run then fails).
    fn outputs_for(&self, params: &serde_json::Value) -> Vec<StreamKind> {
        let mode = params.get("mode").and_then(Value::as_str);
        let handler = params.get("handler").and_then(Value::as_str);
        mode.zip(self.modes.get())
            .and_then(|(id, reg)| match handler {
                Some(h) => reg.program_block(id, h),
                None => reg.get(id).and_then(|m| match &m.row.decoder {
                    Some(Decoder::Program(b)) => Some(b.clone()),
                    _ => None,
                }),
            })
            .map(|block| block.outputs())
            .unwrap_or_else(|| vec![StreamKind::Event])
    }

    async fn run(
        &self,
        params: serde_json::Value,
        inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let p: ExternalParams = serde_json::from_value(params)
            .map_err(|e| StageError::Failed(format!("external_decode params: {e}")))?;
        let r = resolve_handler(
            &self.modes,
            &p.mode,
            p.handler.as_deref(),
            EXTERNAL_DECODE_KIND,
        )?;
        let run_dir = self.run_dir.as_deref();
        let program = Program {
            row: &r.row,
            block: &r.block,
            path: &r.program,
            handler: &r.handler,
            extra: &r.extra,
            consts: &r.consts,
            bandwidth_hz: p.bandwidth_hz.unwrap_or(0),
            options: &p.options,
        };
        run_row(
            program, &self.env, run_dir, inputs, outputs, bus, cancel, ctx,
        )
        .await
    }
}

/// What [`run_row`] runs: a mode's program, as one of its handlers gives it.
#[derive(Clone, Copy)]
pub struct Program<'a> {
    /// The mode's row: its id names the run, its envelope wraps the events.
    pub row: &'a ModeRow,
    /// The program block that runs (the row's own decoder, or a handler file's entry).
    pub block: &'a ProgramBlock,
    /// The program found for it.
    pub path: &'a Path,
    /// The handler's id, which every event carries.
    pub handler: &'a str,
    /// The fields it adds to each event beside the row's, read from the line by their
    /// pointers as `output.fields` reads (a pointer that finds nothing adds no key).
    pub extra: &'a BTreeMap<String, FieldPath>,
    /// The fields it sets to a constant on each event, after the mapped ones.
    pub consts: &'a BTreeMap<String, Value>,
    /// The job's band width in Hz, what `$bandwidth_hz` is (0 when the stage was given
    /// none).
    pub bandwidth_hz: u64,
    /// The options the job's start resolved against the row's `decoder.options`
    /// (defaults filled in), what `$opt.<name>` is (empty when the row declares none).
    pub options: &'a BTreeMap<String, Value>,
}

/// Run `p`'s program as its mode's decoder (see the module docs), a fifo input in a
/// directory of its own under `run_dir`.
#[allow(clippy::too_many_arguments)]
pub async fn run_row(
    p: Program<'_>,
    env: &[(OsString, OsString)],
    run_dir: Option<&Path>,
    mut inputs: Vec<broadcast::Receiver<Frame>>,
    outputs: Vec<StreamId>,
    bus: Arc<StreamBus>,
    cancel: CancellationToken,
    ctx: StageContext,
) -> Result<(), StageError> {
    let (row, block, program) = (p.row, p.block, p.path);
    let id = row.id.0.as_str();
    let fail = |m: String| StageError::Failed(format!("{id}: {m}"));
    // A row is validated before it runs; a direct caller's files are checked here too, so a
    // name such as `../x` never reaches a path.
    if let Err(e) = check_files(block) {
        return Err(fail(e));
    }
    let Some(out) = outputs.first().cloned() else {
        return Err(fail("expected 1 output".into()));
    };
    if inputs.len() != 1 {
        return Err(fail("expected 1 input".into()));
    }
    let mut rx = inputs.remove(0);
    let name = program.display().to_string();

    let skips = Arc::new(InputSkips::new(ctx.clone()));
    // The rtl_tcp bridge's rates, noted before the program starts so the port is there
    // for it to find: the band the lease gave the job, the rate it writes and the centre
    // it delivers.
    let mut rtl_rates = (block.input.via == InputVia::RtlTcp).then_some(rtl_tcp::Rates {
        leased_hz: p.bandwidth_hz,
        delivered_hz: block.input.rate_hz,
        center_hz: 0,
    });
    // `$center_hz` is the first frame's centre: wait for it only when it is used — the
    // rtl_tcp bridge always needs it, to answer the client's commands.
    let mut first = None;
    if block.uses("$center_hz") || block.uses("$center_khz") || block.input.via == InputVia::RtlTcp
    {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(StageError::Cancelled),
            f = recv(&mut rx, id) => match f {
                Some((f, lost)) => {
                    if lost > 0 {
                        skips.record_gap(lost, None, &f);
                    }
                    first = Some(f);
                }
                None => return Ok(()),
            },
        }
    }
    let header = match block.input.container {
        Container::Raw => None,
        Container::Wav => {
            let rate = u32::try_from(block.input.rate_hz)
                .map_err(|_| fail(format!("rate {} too high for wav", block.input.rate_hz)))?;
            Some(wav_header(rate, block.input.format))
        }
    };
    let center_hz = match first.as_ref().map(|f| &f.payload) {
        Some(Payload::Iq(b)) => b.center_hz.0,
        _ => 0,
    };
    if let Some(rates) = rtl_rates.as_mut() {
        rates.center_hz = center_hz;
    }
    let notes = Arc::new(Notes {
        ctx: ctx.clone(),
        external: Mutex::new(serde_json::Map::new()),
    });
    // The run's own deadlines, both from a single `start` taken before the child is
    // spawned: the rtl_tcp bridge's IQ deadline — the client's chance to connect —
    // then the output connect's window after it, so an IQ failure always precedes
    // the output's (the first arm of the connect's own select).
    let start = Instant::now();
    // The rtl_tcp bridge's listener, bound before the program starts so the port is
    // there for it to find (its rates noted in its job's context), and the session
    // the run holds until it ends: its command reader stopped, and its socket
    // closed, by `Session::end`.
    let (bridge, rtl) = match rtl_rates {
        Some(rates) => {
            let (b, s) = rtl_tcp::Bridge::start(notes.clone(), id, rates, start)
                .await
                .map_err(|e| fail(format!("no IQ port for the program: {e}")))?;
            (Some(b), Some(s))
        }
        None => (None, None),
    };
    let iq_port = bridge.as_ref().map_or(0, |b| b.port());
    let uses_port = block.output.via == OutputVia::Tcp || block.uses("$port");
    let port = match uses_port {
        true => alloc_port(block.port_max, &[])
            .map_err(|e| fail(format!("no free loopback port: {e}")))?,
        false => 0,
    };
    let packets_via = block.packets.as_ref().map(|p| p.via);
    let uses_packet_port = packets_via == Some(OutputVia::Tcp) || block.uses("$packet_port");
    let packet_port = match uses_packet_port {
        true => alloc_port(block.port_max, &[port])
            .map_err(|e| fail(format!("no free loopback port: {e}")))?,
        false => 0,
    };
    let ts_port = if block.transport.is_some() {
        alloc_port(block.port_max, &[port, packet_port])
            .map_err(|e| fail(format!("no free transport port: {e}")))?
    } else {
        0
    };
    // The block's status port, picked under its `port_max` as its other ports are,
    // beside them: the program's argument takes it as `$status_port`.
    let status_port = match block.status.as_ref() {
        Some(_) => alloc_port(block.port_max, &[port, packet_port, ts_port])
            .map_err(|e| fail(format!("no free status port: {e}")))?,
        None => 0,
    };
    // The run's directory lives as long as the run. It holds a fifo's pipe (`input`), the
    // program's files (`files/`) and its output directory (`out/`), so none of them can
    // meet another.
    let needs_run_dir = block.input.via == InputVia::Fifo
        || !block.files.is_empty()
        || block.uses("$out_dir")
        || block.artefacts.is_some();
    let run_guard = match (needs_run_dir, run_dir) {
        (false, _) => None,
        (true, None) => {
            return Err(fail(match block.input.via {
                InputVia::Fifo => "fifo input needs a run directory".into(),
                InputVia::RtlTcp | InputVia::Stdin => {
                    "program files and $out_dir need a run directory".into()
                }
            }));
        }
        (true, Some(run_dir)) => {
            // The run directory is made absolute first: the paths a file body takes are under
            // it, so the check below sees the path substitution uses, not a relative one that
            // the working directory completes later.
            let run_dir = std::path::absolute(run_dir)
                .map_err(|e| fail(format!("cannot make {} absolute: {e}", run_dir.display())))?;
            // A file body takes the run's paths as text, written into a config or a JSON
            // line where the program reads it, and no escaping is done per format. So a run
            // path with anything else than these characters is refused before anything is
            // made: a newline breaks a line-based config, a quote breaks JSON.
            if !block.files.is_empty() {
                let text = run_dir.display().to_string();
                if let Some(c) = text.chars().find(|c| !body_path_char(*c)) {
                    return Err(fail(format!(
                        "the run directory {text:?} holds {c:?}, which a program file cannot \
                         take in its body: only A-Z a-z 0-9 / . _ + - are allowed in the \
                         run directory's path"
                    )));
                }
            }
            let dir = run_subdir(&run_dir)
                .map_err(|e| fail(format!("no run directory under {}: {e}", run_dir.display())))?;
            Some(RunDir(dir.keep()))
        }
    };
    let fifo = match block.input.via {
        InputVia::Fifo => run_guard.as_ref().map(|d| d.path().join("input")),
        InputVia::RtlTcp | InputVia::Stdin => None,
    };
    if let Some(f) = &fifo {
        make_fifo(f).map_err(|e| fail(format!("cannot make fifo {}: {e}", f.display())))?;
    }
    let mut paths = Paths::default();
    if let Some(run) = run_guard.as_ref().map(|d| d.path()) {
        if !block.files.is_empty() {
            let dir = run.join("files");
            private_dir(&dir).map_err(|e| fail(format!("cannot make {}: {e}", dir.display())))?;
            paths.files = block
                .files
                .iter()
                .map(|f| (f.name.clone(), dir.join(&f.name)))
                .collect();
        }
        if block.uses("$out_dir") || block.artefacts.is_some() {
            let out = run.join("out");
            private_dir(&out).map_err(|e| fail(format!("cannot make {}: {e}", out.display())))?;
            paths.out_dir = Some(out);
        }
    }
    // The files are written before the program starts, with the placeholders filled as
    // its arguments are.
    for (f, (_, path)) in block.files.iter().zip(&paths.files) {
        let body = fill(
            block,
            &f.body,
            (port, packet_port, ts_port, iq_port, status_port),
            (center_hz, p.bandwidth_hz),
            fifo.as_deref(),
            &paths,
            p.options,
        );
        // The last guard: an option token the run's `options` left unresolved would
        // reach the program's stdin as the token itself. The row's own body is
        // scanned, before it is filled: a `$$` is a literal `$`, never a token.
        if let Some(t) = unresolved_opt(&f.body, p.options) {
            return Err(fail(format!("unresolved option token {t}")));
        }
        write_private_file(path, &body)
            .map_err(|e| fail(format!("cannot write {}: {e}", path.display())))?;
    }
    let args = substitute(
        block,
        (port, packet_port, ts_port, iq_port, status_port),
        (center_hz, p.bandwidth_hz),
        fifo.as_deref(),
        &paths,
        p.options,
    );
    // The last guard: an option token the run's `options` left unresolved would
    // reach the program as the token itself. The row's own argument is scanned,
    // after it is filled: a `$$` is a literal `$`, never a token.
    for a in &block.args {
        if let Some(t) = unresolved_opt(a, p.options) {
            return Err(fail(format!("unresolved option token {t}")));
        }
    }
    // The block's launcher: one of its files, a script run through `sh` in place of
    // the program, in the run's own `work` directory, with the program's path and
    // the block's arguments as its own. The block's program stays the program — the
    // name a failure carries — and a probe never runs the launcher.
    let (exe, argv, work_dir) = match block.launch.as_deref().and_then(|n| {
        paths
            .files
            .iter()
            .find(|(f, _)| f == n)
            .map(|(_, p)| p.clone())
    }) {
        Some(script) => {
            let work = run_guard.as_ref().map(|d| d.path().join("work"));
            let Some(work) = work else {
                return Err(fail("a launcher needs a run directory".into()));
            };
            private_dir(&work).map_err(|e| fail(format!("cannot make {}: {e}", work.display())))?;
            let sh = proc::find_handler(&["sh".into()])
                .ok_or_else(|| fail("no sh found for the launcher".into()))?;
            // The program is made absolute for the launcher, against the node's own
            // directory: a relative path (a `PATH` entry relative to it) would name
            // nothing in the run's `work` directory the launcher runs in.
            let program = match program.is_absolute() {
                true => program.to_path_buf(),
                false => {
                    let cwd = std::env::current_dir()
                        .map_err(|e| fail(format!("cannot resolve {}: {e}", program.display())))?;
                    cwd.join(program)
                }
            };
            let mut argv = vec![script.display().to_string(), program.display().to_string()];
            argv.extend(args.iter().cloned());
            (sh, argv, Some(work))
        }
        // Without a launcher the command line and the working directory are today's,
        // to the byte.
        None => (program.to_path_buf(), args.clone(), None),
    };
    let mut child = match proc::spawn(
        &exe,
        &argv,
        env,
        Pipes {
            stdin: block.input.via == InputVia::Stdin,
            stdout: block.output.via == OutputVia::Stdout || packets_via == Some(OutputVia::Stdout),
        },
        work_dir.as_deref(),
    ) {
        Ok(c) => c,
        Err(e) => {
            // A setup error after the bridge's listener is bound: end its session
            // (and await its reader, if the client already connected) before the
            // stage returns, so no note follows it.
            if let Some(s) = &rtl {
                s.end().await;
            }
            return Err(fail(format!("cannot run {name}: {e}")));
        }
    };
    let Some(stderr) = child.child.stderr.take() else {
        proc::reap(&mut child, id).await;
        if let Some(s) = &rtl {
            s.end().await;
        }
        return Err(fail("stdio pipes missing".into()));
    };
    let tail = proc::Tail::default();
    let stderr_task = tokio::spawn(proc::copy_stderr(id.to_string(), stderr, tail.clone()));
    let sink = match block.input.via {
        InputVia::Fifo => Sink::Fifo(fifo.clone().expect("the fifo path")),
        // The rtl_tcp bridge: the listener bound before the program, handed to the feed
        // so the client is taken and greeted there (the greeting before the samples).
        InputVia::RtlTcp => Sink::RtlTcp(bridge.expect("the rtl_tcp bridge")),
        InputVia::Stdin => match child.child.stdin.take() {
            Some(s) => Sink::Stdin(s),
            None => {
                proc::reap(&mut child, id).await;
                return Err(fail("stdio pipes missing".into()));
            }
        },
    };

    let last_prov = Arc::new(Mutex::new(None));
    let centre = Arc::new(Mutex::new(None));
    let origin = Arc::new(std::sync::OnceLock::new());
    // Set by the feed before it drops its writer, so a child exiting on that EOF is
    // seen as a clean end even before the writer task's result is.
    let input_done = Arc::new(AtomicBool::new(false));
    // A run with an ask of its own is told, the moment it happens, that its input
    // has closed behind a write still waiting on its program — a finisher alone
    // holds a full pipe open, and its run's ask waits on the input's own end, not
    // on the write's (see [`write_input`]).
    let (closed_tx, closed_rx) = oneshot::channel::<()>();
    // Set when the run itself killed the program's group — an ask's deadline, or a
    // stop's own bound past — so the exit sweep does not take what the kill left
    // half-written: the group's leader may have exited 0 before the run killed what
    // it led, and the leader's exit status alone would read clean. The run's own
    // reaping is not this: what it kills it kills as the run ends, not past it.
    let killed = Arc::new(AtomicBool::new(false));
    // The run's notes, made before the feed so the feed can note through them: the node
    // merges a note's top-level keys only, so two notes of `external` of their own would
    // clobber each other (see [`Notes`]).
    let notes = Arc::new(Notes {
        ctx: ctx.clone(),
        external: Mutex::new(serde_json::Map::new()),
    });
    let feed = Feed {
        id: id.to_string(),
        rate_hz: block.input.rate_hz,
        format: block.input.format,
        stream: block.input.stream,
        header,
        rx: InputRx {
            rx,
            skips: skips.clone(),
            finish: block.finish.is_some(),
        },
        first,
        sink,
        origin: origin.clone(),
        last_prov: last_prov.clone(),
        centre: centre.clone(),
        input_done: input_done.clone(),
        skips: skips.clone(),
        gain: block.input.gain.as_ref().map(Gain::new),
        notes: notes.clone(),
        closed: block.finish.as_ref().map(|_| closed_tx),
    };
    // A fifo is opened by both ends at once: feed it from the start, so a program that
    // opens its input before its output port never waits on us. So is the rtl_tcp
    // bridge's socket: the client is taken and greeted there. Stdin is fed once the
    // output is connected (as dump1090 has always been), the frames waiting meanwhile.
    let (mut early, feed) = match block.input.via {
        InputVia::Fifo | InputVia::RtlTcp => (Some(AbortOnDrop(tokio::spawn(feed.run()))), None),
        InputVia::Stdin => (None, Some(feed)),
    };
    // The session owns the accept that waits in the feed: a run dropped mid-flight
    // aborts it with the session, so no accept outlives the run.
    if let (Some(s), Some(e)) = (&rtl, &early) {
        s.own_feed(e.0.abort_handle());
    }

    let notes = Arc::new(Notes {
        ctx: ctx.clone(),
        external: Mutex::new(serde_json::Map::new()),
    });
    // Cancelled the moment the program's exit is observed, before the run's output is
    // drained and its artefacts swept: the status poll stops with the program, so a
    // clean exit meets no port it left behind.
    let child_exited = CancellationToken::new();
    // The status poll, when the block declares one: the program's own view of itself,
    // noted in the job's context and watched for a change, ended with the run.
    let _status_task = block.status.as_ref().map(|st| {
        let poller = status::StatusPoller {
            row: p.row.clone(),
            handler: p.handler.to_string(),
            port: status_port,
            path: st.path.clone(),
            every: Duration::from_millis(st.interval_ms),
            fields: st.fields.clone(),
            events: st.events.clone(),
            out: out.clone(),
            bus: bus.clone(),
            source: ctx.source.clone(),
            last_prov: last_prov.clone(),
            notes: notes.clone(),
            replay: ctx.replay.clone(),
        };
        AbortOnDrop(tokio::spawn(
            poller.run(cancel.clone(), child_exited.clone()),
        ))
    });
    // The run's artefact sweep is started before its output is connected, so that
    // every end of the run — one cancelled while connecting among them — ends it,
    // with the files its program had written by then swept into the store.
    let sweep = match (
        &ctx.artefacts,
        block.artefacts.as_ref(),
        paths.out_dir.as_ref(),
    ) {
        (Some(store), Some(art), Some(out_dir)) => Some(artefacts::Sweep::start(
            artefacts::Cfg {
                art: art.clone(),
                out_dir: out_dir.clone(),
                store: store.clone(),
                row: p.row.clone(),
                handler: p.handler.to_string(),
                out: out.clone(),
                bus: bus.clone(),
                source: ctx.source.clone(),
                replay: ctx.replay.clone(),
                last_prov: last_prov.clone(),
                centre: centre.clone(),
                notes: notes.clone(),
            },
            cancel.clone(),
        )),
        _ => None,
    };

    let reader: Box<dyn AsyncBufRead + Unpin + Send> = match block.output.via {
        OutputVia::Stdout => match child.child.stdout.take() {
            Some(s) => Box::new(BufReader::new(s)),
            None => {
                stop_input(&mut early, &rtl).await;
                proc::reap(&mut child, id).await;
                if let Some(sweep) = &sweep {
                    sweep.end(child_success(&mut child), false).await;
                }
                return Err(fail("stdio pipes missing".into()));
            }
        },
        OutputVia::Tcp => {
            // The rtl_tcp rows' own deadline order, both deadlines from the run's
            // single start: the IQ outcome first (its failure ends the run with
            // its reason), then the client's disconnect (the run ends as a
            // program exit does), then the connect itself, and only then the
            // output's own deadline — the IQ deadline plus the output's window.
            // An IQ failure always wins over the output error, including one that
            // landed before the output connect subscribed.
            let reader: Box<dyn AsyncBufRead + Unpin + Send> = if let Some(session) = rtl.as_ref() {
                match rtl_tcp::output_connect(session, connect_open(port, &cancel)).await {
                    rtl_tcp::OutputWait::Connected(Ok(s)) => Box::new(BufReader::new(s)),
                    rtl_tcp::OutputWait::Connected(Err(cancelled)) => {
                        stop_input(&mut early, &rtl).await;
                        // A stop here asks the run's program to finish, as the pump's
                        // own stop does, before the reaping takes it: a clean exit's
                        // files are swept.
                        if cancelled {
                            ask_to_finish(
                                &mut child,
                                block.finish.as_ref(),
                                &child_exited,
                                &killed,
                            )
                            .await;
                        }
                        proc::reap(&mut child, id).await;
                        if let Some(sweep) = &sweep {
                            sweep
                                .end(
                                    child_success(&mut child) && !killed.load(Ordering::SeqCst),
                                    cancelled,
                                )
                                .await;
                        }
                        if cancelled {
                            return Err(StageError::Cancelled);
                        }
                        // The child is gone: let the copier finish its last lines.
                        let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
                        return Err(fail(format!(
                            "{name} did not open its {} port: {}",
                            parser_name(block.output.parser),
                            proc::tail_text(&tail)
                        )));
                    }
                    // The client is gone and the child has not opened its output
                    // port: the run ends as a program exit does (its pump gives
                    // the child its exit grace then kills it), an empty output
                    // standing in for the port the child never opens.
                    rtl_tcp::OutputWait::ClientGone => Box::new(BufReader::new(tokio::io::empty())),
                    rtl_tcp::OutputWait::IqFailed(reason) => {
                        stop_input(&mut early, &rtl).await;
                        proc::reap(&mut child, id).await;
                        if let Some(sweep) = &sweep {
                            sweep.end(child_success(&mut child), false).await;
                        }
                        return Err(fail(reason));
                    }
                    rtl_tcp::OutputWait::TimedOut => {
                        stop_input(&mut early, &rtl).await;
                        proc::reap(&mut child, id).await;
                        if let Some(sweep) = &sweep {
                            sweep.end(child_success(&mut child), false).await;
                        }
                        // The child is gone: let the copier finish its last lines.
                        let _ = tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
                        return Err(fail(format!(
                            "{name} did not open its {} port: {}",
                            parser_name(block.output.parser),
                            proc::tail_text(&tail)
                        )));
                    }
                }
            } else {
                match connect_for(port, &mut child.child, &cancel, CONNECT_TIMEOUT).await {
                    Ok(s) => Box::new(BufReader::new(s)),
                    Err(cancelled) => {
                        // A child that has already exited — and not a stop — ended the
                        // wait itself: the run goes on to its own end, an empty output
                        // standing in for the port the child never opened, the
                        // program's recorded exit what that end reads (an `ends`
                        // program's exit 0 among them, its final sweep still run).
                        if !cancelled && child.child.try_wait().ok().flatten().is_some() {
                            Box::new(BufReader::new(tokio::io::empty()))
                        } else {
                            stop_input(&mut early, &rtl).await;
                            // A stop here asks the run's program to finish, as the pump's
                            // own stop does, before the reaping takes it: a clean exit's
                            // files are swept.
                            if cancelled {
                                ask_to_finish(
                                    &mut child,
                                    block.finish.as_ref(),
                                    &child_exited,
                                    &killed,
                                )
                                .await;
                            }
                            proc::reap(&mut child, id).await;
                            if let Some(sweep) = &sweep {
                                sweep
                                    .end(
                                        child_success(&mut child) && !killed.load(Ordering::SeqCst),
                                        cancelled,
                                    )
                                    .await;
                            }
                            if cancelled {
                                return Err(StageError::Cancelled);
                            }
                            // The child is gone: let the copier finish its last lines.
                            let _ =
                                tokio::time::timeout(Duration::from_millis(500), stderr_task).await;
                            return Err(fail(format!(
                                "{name} did not open its {} port: {}",
                                parser_name(block.output.parser),
                                proc::tail_text(&tail)
                            )));
                        }
                    }
                }
            };
            reader
        }
    };
    let mut output = Output {
        reader,
        frames: (block.output.parser == Parser::KissFrames).then(kiss_frames::Framer::default),
    };
    let mut packet_task = match &block.packets {
        None => None,
        Some(p) => {
            let source = match p.via {
                OutputVia::Tcp => PacketSource::Tcp(packet_port),
                OutputVia::Stdout => match child.child.stdout.take() {
                    Some(s) => PacketSource::Stdout(Box::new(s)),
                    None => {
                        stop_input(&mut early, &rtl).await;
                        proc::reap(&mut child, id).await;
                        if let Some(sweep) = &sweep {
                            sweep.end(child_success(&mut child), false).await;
                        }
                        return Err(fail("stdio pipes missing".into()));
                    }
                },
            };
            let reader = PacketReader {
                name: name.clone(),
                parser: crate::packet_parsers::parser(p.parser, &p.link_type_numbers()),
                out: outputs.get(1).cloned(),
                bus: bus.clone(),
                source: ctx.source.clone(),
                last_prov: last_prov.clone(),
                notes: notes.clone(),
                input_done: input_done.clone(),
            };
            Some(AbortOnDrop(tokio::spawn(reader.run(source))))
        }
    };
    let mut ts_task = block.transport.as_ref().map(|_| {
        let reader = transport::TransportReader {
            out: outputs
                .get(1 + usize::from(block.packets.is_some()))
                .cloned(),
            events: out.clone(),
            bus: bus.clone(),
            notes: notes.clone(),
            source: ctx.source.clone(),
            last_prov: last_prov.clone(),
            origin,
            rate: block.input.rate_hz,
            input_done: input_done.clone(),
        };
        AbortOnDrop(tokio::spawn(reader.run(ts_port)))
    });
    let mut writer = match (early, feed) {
        (Some(w), _) => w,
        (None, Some(f)) => AbortOnDrop(tokio::spawn(f.run())),
        (None, None) => return Err(fail("input task missing".into())),
    };
    let publisher = Publisher {
        row,
        handler: p.handler,
        sweep: sweep.clone(),
        out_dir: paths.out_dir.as_deref(),
        parser: block.output.parser,
        fields: block.output.fields.as_ref(),
        missing: block.output.missing,
        extra: p.extra,
        consts: p.consts,
        out,
        bus: &bus,
        source: &ctx.source,
        replay: ctx.replay.as_deref(),
        last_prov,
        notes,
        unparsed: Mutex::new(Unparsed::default()),
        oversize: Mutex::new(0),
    };
    let ends = Ends {
        cancel: &cancel,
        child_exited: &child_exited,
        input_done: &input_done,
        gone: rtl.as_ref().map(|s| s.gone()),
        name: &name,
        tail: &tail,
        fail: &fail,
        finish: block.finish.as_ref(),
        ends: block.ends,
        bridge: block.input.via == InputVia::RtlTcp,
        closed: block.finish.as_ref().map(|_| closed_rx),
        killed: &killed,
        started: Instant::now(),
    };
    let result = pump(&mut output, &mut writer, &mut child, &publisher, ends).await;
    publisher.note_unparsed(true);
    writer.0.abort();
    // The feed is awaited (its task's drops run) unless its end was already taken
    // (an `is_finished` task's poll panics): either way its sockets are closed by
    // the time the run returns.
    if !writer.0.is_finished() {
        let _ = (&mut writer.0).await;
    }
    skips.note_final();
    // The rtl_tcp session ends with the run: its command reader is given its grace to
    // note the client's last requests, then stopped, and the requests themselves are
    // written to the job's record one last time. Whatever the run held — its command
    // reader, its socket — is closed by the time this returns, so a run that returns
    // leaves neither behind.
    if let Some(s) = &rtl {
        s.end().await;
    }
    // A run whose input is done reads the packets the program still writes as it ends,
    // until it closes its packet output (or a cancel); a cancelled or failed run drops
    // them.
    if let (Ok(()), Some(task)) = (&result, packet_task.as_mut()) {
        tokio::select! {
            _ = tokio::time::timeout(DRAIN, &mut task.0) => {}
            _ = cancel.cancelled() => {}
        }
    }
    if let (Ok(()), Some(task)) = (&result, ts_task.as_mut()) {
        tokio::select! {
            _ = tokio::time::timeout(DRAIN, &mut task.0) => {}
            _ = cancel.cancelled() => {}
        }
    }
    drop(ts_task);
    drop(packet_task);
    proc::reap(&mut child, id).await;
    // The sweep takes what the program left behind, so it runs after the reaping
    // and before the run's directory is dropped. What it takes is decided by the
    // program's own exit status — the child has been reaped, so its status reads
    // from it — and not by the run's own result: a "when: exit" run whose program
    // was killed after its input closed stores nothing, and one whose program
    // exited 0 while its input was still open stores what it left.
    if let Some(sweep) = &sweep {
        sweep
            .end(
                child_success(&mut child) && !killed.load(Ordering::SeqCst),
                matches!(result, Err(StageError::Cancelled)),
            )
            .await;
    }
    drop(run_guard);
    result
}

/// Whether `run_row`'s child exited with status 0 (a reaped child having been
/// waited on, its status reads from it, `false` when it was killed or has not
/// yet been waited on).
fn child_success(child: &mut Proc) -> bool {
    child
        .child
        .try_wait()
        .ok()
        .flatten()
        .is_some_and(|status| status.success())
}

/// The ask's deadline, met: whether it kills. A group still holding on past the
/// grace its row gave it is killed — marked so, and named so in the job's
/// context, for the sweep takes nothing of a killed program. A group already
/// gone is left to the exit its program earned: what its exit left behind is its
/// own finished work, taken by the sweep that follows. Without an ask there is
/// no deadline, and nothing of the program is killed here.
fn deadline_kills_the_group(finish_grace: Option<Duration>, group_gone: bool) -> bool {
    finish_grace.is_some() && !group_gone
}

/// What [`pump`] needs to know to end a run.
struct Ends<'a> {
    cancel: &'a CancellationToken,
    /// Cancelled the moment the child's exit is observed: what watches the child —
    /// the status poll — stops with it, before the run drains its output and sweeps
    /// its artefacts.
    child_exited: &'a CancellationToken,
    input_done: &'a AtomicBool,
    /// The rtl_tcp client's disconnect signal: a `via: rtl_tcp` run ends when its one
    /// client disconnects, as a program exit ends it — the child given [`EXIT_GRACE`],
    /// then killed. `None` for the other input vias.
    gone: Option<CancellationToken>,
    name: &'a str,
    tail: &'a proc::Tail,
    fail: &'a (dyn Fn(String) -> StageError + Sync),
    /// The run's `finish` ask (the row's `decoder.finish`): how a program that does
    /// not treat the end of its input as the end of its work is asked to finish.
    /// `None` for today's behaviour: the input closed and [`EXIT_GRACE`] given, or a
    /// kill on a stop.
    finish: Option<&'a ProgramFinish>,
    /// Whether the program ends its own run (its row's `decoder.ends`): its exit 0
    /// with its input still open is the run's normal end, not a failure.
    ends: bool,
    /// Whether the input is the rtl_tcp bridge (`input.via: rtl_tcp`). The bridge
    /// closes its socket at the input's end, which a real rtl_tcp client reads as
    /// an error (rtl_433 prints "Connection reset by peer" and exits 3; rtlamr
    /// exits 1). So for the bridge, an exit after that close is the run's normal
    /// end, whatever its status. An exit while the input still flows is not.
    bridge: bool,
    /// Fired when the input has closed behind a write still waiting on the program:
    /// the feed sends it once, from wherever it learns of the close, and the run's
    /// ask waits on it, not on the write's own end, for a finisher may never let a
    /// blocked write end. `None` for a run with no ask to send.
    closed: Option<oneshot::Receiver<()>>,
    /// Set when the run killed the program's group itself (at an ask's deadline, or
    /// past a stop's own bound): the exit sweep takes nothing then, for the kill
    /// leaves files half-written however the leader's own exit reads.
    killed: &'a AtomicBool,
    /// When the program was started: how long the run took, for the context of one
    /// that ends by itself.
    started: Instant,
}

/// Wait for the rtl_tcp client's disconnect signal, when the run has one.
async fn wait_gone(gone: Option<&CancellationToken>) {
    match gone {
        Some(t) => t.cancelled().await,
        None => std::future::pending().await,
    }
}

/// Wait for the input to have closed behind a write still waiting on its program
/// (see [`Feed`]): the run's ask is told of the close the moment it happens. A run
/// without an ask to send has nothing to wait on, and an input whose feed ended
/// without the notice — its write failed, or its feed was stopped — never closes
/// this way: the wait holds, and the run's own ends carry it.
async fn wait_closed(rx: &mut Option<oneshot::Receiver<()>>) {
    if let Some(r) = rx
        && r.await.is_err()
    {
        // The failed feed's end left the receiver answered: it must not be
        // asked again, for a second poll of it is a panic. Asking nothing of
        // it — dropping it here — keeps the arm's each-fresh poll a wait.
        *rx = None;
        std::future::pending::<()>().await;
    } else if rx.is_none() {
        std::future::pending::<()>().await;
    }
}

/// Stop a run's input feed and end its rtl_tcp session, awaiting them, so a run that
/// ends early — its output never connected, its program gone before it opened its
/// port — leaves no feed, command reader, socket or listener behind: the run's ports
/// are closed by the time it returns.
async fn stop_input(early: &mut Option<AbortOnDrop<FeedEnd>>, rtl: &Option<Arc<rtl_tcp::Session>>) {
    if let Some(e) = early {
        e.0.abort();
        // A poll of a finished JoinHandle panics; an unfinished one is awaited so its
        // drops (its sockets among them) run before the run returns.
        if !e.0.is_finished() {
            let _ = (&mut e.0).await;
        }
    }
    if let Some(s) = rtl {
        s.end().await;
    }
}

/// A stop that caught the run before its output connected asks its program to finish,
/// as the pump's own stop does: the run's program is signalled, the status poll stops
/// with it, and the wait is held to the stop's own bound. The ask is the program's
/// whole group's — a child left finishing the program's work among it — so an exit in
/// time is reaped with its status and its files taken by the sweep, while a group
/// still holding on past the bound is killed by the reaping that follows, marked
/// killed so nothing it leaves half-done is taken.
async fn ask_to_finish(
    child: &mut Proc,
    finish: Option<&ProgramFinish>,
    child_exited: &CancellationToken,
    killed: &AtomicBool,
) {
    if let Some(f) = finish {
        child_exited.cancel();
        child
            .group
            .signal(Signal::parse(&f.signal).expect("validated with the row"));
        let wait = async {
            let _ = child.child.wait().await;
            while !child.group.gone() {
                tokio::time::sleep(GROUP_POLL).await;
            }
        };
        if tokio::time::timeout(Duration::from_millis(f.grace_ms).min(STOP_GRACE), wait)
            .await
            .is_err()
        {
            killed.store(true, Ordering::SeqCst);
        }
    }
}

/// The main loop: publish output lines until the child exits, the input closes and
/// the child is given up on, or the run is cancelled.
async fn pump(
    output: &mut Output,
    writer: &mut AbortOnDrop<FeedEnd>,
    child: &mut Proc,
    publisher: &Publisher<'_>,
    mut e: Ends<'_>,
) -> Result<(), StageError> {
    let mut line = Vec::new();
    let mut output_open = true;
    let mut feeding = true;
    let mut input_closed = false;
    let mut client_gone = false;
    let mut exit_deadline: Option<Instant> = None;
    // The run's `finish` ask, parsed once — its signal was validated with its row —
    // and the bound a stop gives it: the shorter of its grace and [`STOP_GRACE`], so
    // no stop is made longer by the field.
    let finish = e.finish.map(|f| {
        (
            Signal::parse(&f.signal).expect("validated with the row"),
            Duration::from_millis(f.grace_ms),
        )
    });
    let stop_wait = finish.map(|(_, g)| g.min(STOP_GRACE));
    // The grace the `finish` ask gave, when it was sent: what the deadline's message
    // and note name, and what a deadline without an ask does not.
    let mut finish_grace: Option<Duration> = None;
    // The leader's exit status, once observed. An ask sent before it asks the group,
    // not the leader alone, so what the leader leaves behind — the other processes of
    // its group, sharing its stdout, finishing its work — is still the run's to read.
    let mut leader_exit: Option<io::Result<ExitStatus>> = None;
    // When the group is polled next, once its leader has exited under an ask: gone
    // (no process left) is the run's own end, but a straggler still writing must not
    // starve the poll, so it is held a [`GROUP_POLL`] away, never beside the output.
    let mut group_poll: Option<Instant> = None;
    let name = e.name;
    let result = loop {
        tokio::select! {
            biased;
            _ = e.cancel.cancelled() => {
                // A stop asks the run's program to finish, as an ended input does, so
                // its files are taken when it exits in time; the wait itself is held
                // to the stop's own bound, below. An ask already sent — the input has
                // ended — is not sent again: a program already taking the first
                // ask's time is not hurried by a second.
                if let Some((sig, _)) = finish
                    && finish_grace.is_none()
                {
                    child.group.signal(sig);
                }
                break Err(StageError::Cancelled);
            }
            _ = wait_gone(e.gone.as_ref()), if !client_gone => {
                client_gone = true;
                // The bridge had its one client and lost it: the child will read no
                // more of what the run feeds it, so the run gives it its exit grace,
                // then kills it — an input that closed earlier keeps its own deadline
                // (the earlier one).
                if exit_deadline.is_none() {
                    exit_deadline = Some(Instant::now() + EXIT_GRACE);
                }
            }
            // The run's own ends come ahead of its output: a program flooding its
            // stdout keeps the output arm always ready, and the ends — the deadline
            // killing it among them — must not wait on the flood's leave. An empty
            // group id (a leader reaped while a straggler ran) has nothing to poll:
            // `gone` answers true when its probe dropped the id, ending the wait.
            _ = sleep_until(exit_deadline), if exit_deadline.is_some() => {
                let grace = finish_grace.unwrap_or(EXIT_GRACE);
                // A program killed past its row's ask dies by its deadline, before
                // the drain and the sweep this arm runs through: killed at once, its
                // unfinished files stay unwritten and its later exit 0 is reaped as
                // what it is, a kill. Without an ask the program is not killed here
                // but left, as it always has been, for the reaping that follows.
                // A program that made it — its whole group gone before the deadline
                // came, the ask answered within its grace — is not killed at the
                // deadline anyway: what its exit left behind is its own finished
                // work, taken by the sweep that follows. The probe that drops the
                // group's id once it has nothing left answers this first.
                if deadline_kills_the_group(finish_grace, child.group.gone()) {
                    child.group.kill();
                    // The run's own kill, named below for the record and marked
                    // here for the sweep: a group the run killed mid-work leaves no
                    // whole files, whatever the leader's own exit read.
                    e.killed.store(true, Ordering::SeqCst);
                    eprintln!(
                        "[{}] {name} still running {} s after its input closed; killing it",
                        publisher.row.id.0,
                        grace.as_secs_f64()
                    );
                    // A program killed past its row's ask is named in the job's
                    // context: its files were never finished, so none are taken.
                    publisher
                        .notes
                        .set("finish", format!("killed after {} s", grace.as_secs_f64()));
                }
                // The status poll stops here too, before the drain, the reap and
                // the sweep this arm runs through: they are the run's own ending,
                // held against a program already given up on, and a poll sent on
                // through them would meet the port of a dead program and note it
                // a failure in a run that ends clean.
                e.child_exited.cancel();
                if output_open {
                    drain(output, &mut line, publisher).await;
                }
                break Ok(());
            }
            _ = sleep_until(group_poll), if group_poll.is_some() => {
                // An ask already sent keeps the run reading while the group the
                // program leaves still holds its stdout open (the child of a
                // `child` mode shares it, and finishes the program's work after
                // the program's own exit): the run ends when the whole group is
                // gone — or at the ask's deadline, whichever comes first. Without
                // an ask the run ends with its program, as it always has.
                if !child.group.gone() {
                    group_poll = Some(Instant::now() + GROUP_POLL);
                } else {
                    break program_ended(
                        output,
                        &mut line,
                        publisher,
                        &e,
                        output_open,
                        leader_exit.take().expect("the ask outran the leader"),
                        input_closed,
                    )
                    .await;
                }
            }
            // The input has closed behind a write still waiting on its program —
            // the notice the feed sends the moment it learns of the close — so the
            // run's ask, when it has one, goes out on the input's own end, and not
            // held on a write its program may never let end.
            _ = wait_closed(&mut e.closed), if !input_closed => {
                input_closed = true;
                // The row's ask, when it has one, replaces the fixed grace: the
                // program is signalled, and given its row's own time to finish
                // its work.
                match finish {
                    Some((sig, grace)) => {
                        child.group.signal(sig);
                        finish_grace = Some(grace);
                        exit_deadline = Some(Instant::now() + grace);
                    }
                    None => exit_deadline = Some(Instant::now() + EXIT_GRACE),
                }
            }
            r = output.next(&mut line), if output_open => {
                if !matches!(r, Ok(true)) {
                    output_open = false;
                }
                publisher.publish(&line);
                line.clear();
                publisher.note_oversize(output.oversize());
            }
            end = &mut writer.0, if feeding => {
                feeding = false;
                match end {
                    Ok(FeedEnd::InputClosed) => {
                        input_closed = true;
                        // The row's ask, when it has one, replaces the fixed grace:
                        // the program is signalled, and given its row's own time to
                        // finish its work. An ask already sent — the input closed
                        // behind a blocked write, above — is not sent again.
                        match finish {
                            Some((sig, grace)) if finish_grace.is_none() => {
                                child.group.signal(sig);
                                finish_grace = Some(grace);
                                exit_deadline = Some(Instant::now() + grace);
                            }
                            None => exit_deadline = Some(Instant::now() + EXIT_GRACE),
                            _ => {}
                        }
                    }
                    // The child stopped reading: its exit follows.
                    Ok(FeedEnd::WriterClosed) => {}
                    Ok(FeedEnd::Failed(m)) => break Err((e.fail)(m)),
                    Err(err) => break Err((e.fail)(format!("input task: {err}"))),
                }
            }
            status = child.child.wait(), if leader_exit.is_none() => {
                // The status poll stops here, with the program: anything later —
                // the drain and sweep among them — is the run's own ending, not
                // the program's, and a clean exit leaves nothing meeting the port
                // the program left behind.
                e.child_exited.cancel();
                leader_exit = Some(status);
                // An ask already sent keeps the run reading while the group the
                // program leaves still holds its stdout open (the child of a
                // `child` mode shares it, and finishes the program's work after
                // the program's own exit): the run ends when the whole group is
                // gone — or at the ask's deadline, whichever comes first. Without
                // an ask the run ends with its program, as it always has.
                if finish_grace.is_some() {
                    group_poll = Some(Instant::now() + GROUP_POLL);
                } else {
                    break program_ended(
                        output,
                        &mut line,
                        publisher,
                        &e,
                        output_open,
                        leader_exit.take().expect("just set"),
                        input_closed,
                    )
                    .await;
                }
            }
        }
    };
    // A stop that asked its program to finish gives the stop's own bound to the
    // program, as it does to the group the program leads — a child left
    // finishing the program's work is part of the ask — so its exit is observed
    // (an exit 0's files are taken by the sweep) and anything still running at
    // the bound is killed by the reaping that follows. A deadline the run set
    // before the stop, the input's ask among them, is the earlier bound.
    if matches!(result, Err(StageError::Cancelled))
        && let Some(stop_bound) = stop_wait
    {
        e.child_exited.cancel();
        // A deadline already past — the run was held away from its pump while it
        // went by — is not the stop's to give again: the ask gave up on the
        // program by it, so the stop owes the program nothing, and what is left
        // of it is killed at once, its unfinished files left unwritten.
        let bound = match exit_deadline {
            None => stop_bound,
            Some(d) => d
                .checked_duration_since(Instant::now())
                .map_or(Duration::ZERO, |left| left.min(stop_bound)),
        };
        let wait = async {
            // The leader first: its exit decides the sweep. A leader already
            // waited — its status was taken by the loop's poll — answers at
            // once.
            let _ = child.child.wait().await;
            // Then the group the leader left, polled at the group's own pace.
            while !child.group.gone() {
                tokio::time::sleep(GROUP_POLL).await;
            }
        };
        if tokio::time::timeout(bound, wait).await.is_err() {
            // The stop's own bound has passed with the group still running: the
            // reaping that follows kills what is left of it, and that kill —
            // like an ask's deadline — leaves files half-written, so the exit
            // sweep takes nothing of what it left.
            e.killed.store(true, Ordering::SeqCst);
        }
    }
    result
}

/// The run's result from its program's recorded exit `status`, at the run's own end:
/// its output drained one last time (while it was still open), a clean end needing
/// the input closed as well, and anything else named with the program's own stderr.
async fn program_ended(
    output: &mut Output,
    line: &mut Vec<u8>,
    publisher: &Publisher<'_>,
    e: &Ends<'_>,
    output_open: bool,
    status: io::Result<ExitStatus>,
    input_closed: bool,
) -> Result<(), StageError> {
    if output_open {
        drain(output, line, publisher).await;
    }
    let name = e.name;
    let input_closed = input_closed || e.input_done.load(Ordering::SeqCst);
    match status {
        // A program that ends its own run (`ends`): its exit 0 with its input
        // still open is the run's normal end, not a failure, and the job's
        // context says it ended and how long it ran. Only the clean exit is:
        // anything else the program did with its input open still fails the run
        // below. For the rtl_tcp bridge, an exit after the bridge closed at the
        // input's end is normal whatever its status: a real client reads that
        // close as a reset (rtl_433 exits 3, rtlamr 1). An exit while the input
        // still flows fails as it always has.
        Ok(s) if (input_closed && e.bridge) || ((input_closed || e.ends) && s.success()) => {
            if !input_closed {
                let ran_ms = u64::try_from(e.started.elapsed().as_millis()).unwrap_or(u64::MAX);
                publisher.notes.ctx.note(serde_json::json!({
                    "ended": "the program finished",
                    "ran_ms": ran_ms,
                }));
            }
            Ok(())
        }
        Ok(s) => {
            // Let the copier take the child's last stderr lines.
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err((e.fail)(format!(
                "{name} exited with {} ({})",
                proc::status_text(s),
                proc::tail_text(e.tail)
            )))
        }
        Err(err) => Err((e.fail)(format!("waiting for {name}: {err}"))),
    }
}

/// Where a run's program files are: each file's name and path, and the output directory,
/// all under the run's directory. Empty for a run that has none.
#[derive(Default)]
struct Paths {
    files: Vec<(String, PathBuf)>,
    out_dir: Option<PathBuf>,
}

/// The row's args with the placeholders filled (see [`fill`]).
fn substitute(
    block: &ProgramBlock,
    ports: (u16, u16, u16, u16, u16),
    centre: (u64, u64),
    fifo: Option<&Path>,
    paths: &Paths,
    options: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Vec<String> {
    block
        .args
        .iter()
        .map(|a| fill(block, a, ports, centre, fifo, paths, options))
        .collect()
}

/// The `$opt.<name>` token the run's `options` left unresolved in `text` — the last
/// guard before the program runs, which fails rather than hand it the token itself.
/// The row's own text is scanned, not its filled form: a `$$` stands for a literal `$`
/// the row asks for (`$$opt.x` is never an option token), and a filled value is
/// written out and never scanned again.
fn unresolved_opt(
    text: &str,
    options: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Option<String> {
    program_pieces(text)
        .into_iter()
        .find_map(|piece| match piece {
            Piece::Token(t) => t
                .strip_prefix("$opt.")
                .filter(|name| !options.contains_key(*name))
                .map(|_| t.to_string()),
            _ => None,
        })
}

/// `text` with its placeholders filled, in one pass over its pieces (see
/// [`program_pieces`]): `$port`, `$packet_port`, `$ts_port` (`ports`), `$rate_hz`,
/// `$center_hz`, `$center_khz`, `$bandwidth_hz`, `$fifo`, `$out_dir` and each `$file.<name>`
/// give their values, and `$$` a literal `$`. A value is written out and never scanned
/// again, so a path that holds `$out_dir` text reaches the program as it is.
fn fill(
    block: &ProgramBlock,
    text: &str,
    (port, packet_port, ts_port, iq_port, status_port): (u16, u16, u16, u16, u16),
    (center_hz, bandwidth_hz): (u64, u64),
    fifo: Option<&Path>,
    paths: &Paths,
    options: &std::collections::BTreeMap<String, serde_json::Value>,
) -> String {
    let mut out = String::with_capacity(text.len());
    for piece in program_pieces(text) {
        match piece {
            Piece::Text(t) => out.push_str(t),
            Piece::Dollar => out.push('$'),
            Piece::Token(token) => {
                let value = match token {
                    "$packet_port" => packet_port.to_string(),
                    "$ts_port" => ts_port.to_string(),
                    "$status_port" => status_port.to_string(),
                    "$width_hz" | "$bandwidth_hz" => bandwidth_hz.to_string(),
                    "$port" => port.to_string(),
                    "$iq_port" => iq_port.to_string(),
                    "$rate_hz" => block.input.rate_hz.to_string(),
                    "$center_hz" => center_hz.to_string(),
                    "$center_khz" => zeta_core::modes::center_khz_text(center_hz),
                    "$fifo" => fifo.map(|f| f.display().to_string()).unwrap_or_default(),
                    "$out_dir" => paths
                        .out_dir
                        .as_ref()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default(),
                    _ => match token.strip_prefix("$file.") {
                        Some(name) => match paths.files.iter().find(|(n, _)| n == name) {
                            Some((_, path)) => path.display().to_string(),
                            // Validation refuses a name no file has; left as written.
                            None => token.to_string(),
                        },
                        None => token
                            .strip_prefix("$opt.")
                            .and_then(|name| options.get(name))
                            .map(|v| match v {
                                serde_json::Value::String(s) => s.clone(),
                                v => v.to_string(),
                            })
                            // Validation refuses an option no row declares; left as written.
                            .unwrap_or_else(|| token.to_string()),
                    },
                };
                out.push_str(&value);
            }
        }
    }
    out
}

/// A run's directory, removed when the run ends, however it ends. A program may leave a
/// directory read-only under `out/`, so [`remove_tree`] makes the directories writable
/// first. A removal that still fails is reported on stderr naming the path; the run's
/// outcome is not changed by it.
struct RunDir(PathBuf);

impl RunDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if let Err(e) = remove_tree(&self.0) {
            // A write error here must not panic inside drop, so it is not `eprintln!`.
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "zeta: external: cannot remove run directory {}: {e}",
                self.0.display()
            );
        }
    }
}

/// Whether `c` may appear in a run path a file body takes: letters and digits, `/`, `.`,
/// `_`, `+` and `-`.
fn body_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '+' | '-')
}

/// The first character of `path`'s text that a program file's body cannot take, if any
/// ([`body_path_char`]): the character that makes a handler whose program reads files
/// refuse to run in a directory whose absolute path holds it. `serve` warns of it at
/// startup, naming the path, so the operator sees it before the first such job fails.
pub fn body_path_problem(path: &Path) -> Option<char> {
    path.display()
        .to_string()
        .chars()
        .find(|c| !body_path_char(*c))
}

/// Removes `path` and what is under it, making real directories owner-writable first so one
/// a program left unreadable (mode 0000 or 0500) is still removed. The run tree is written
/// only by the program the node started, which runs as the node's own user and could change
/// any mode in it, so this walk is not a privilege boundary and does not defend against a
/// race with that program. It therefore works by path, and never follows a symbolic link: a
/// link is removed, and its target is never chmodded.
fn remove_tree(path: &Path) -> io::Result<()> {
    make_dirs_writable(path);
    std::fs::remove_dir_all(path)
}

/// Makes each real directory under `path` owner-writable and searchable, so its entries can
/// be listed and removed. A symbolic link, or anything that is not a directory, is left
/// alone; a failure here is left for [`std::fs::remove_dir_all`] to report.
fn make_dirs_writable(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            make_dirs_writable(&entry.path());
        }
    }
}

/// A program block's file names, checked as validation checks them, whatever the caller
/// did: each a plain file name, and each given once.
fn check_files(block: &ProgramBlock) -> Result<(), String> {
    for (i, f) in block.files.iter().enumerate() {
        if let Some(why) = file_name_problem(&f.name) {
            return Err(format!(
                "program file {:?} is not a file name: {why}",
                f.name
            ));
        }
        if block.files[..i].iter().any(|g| g.name == f.name) {
            return Err(format!("program file {:?} is given twice", f.name));
        }
    }
    Ok(())
}

/// A directory only the node's user may enter, made new (mode 0700).
fn private_dir(path: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

/// A program file, made new (mode 0600) with `body` as its whole text.
fn write_private_file(path: &Path, body: &str) -> io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(body.as_bytes())
}

/// The event's fields read out of a parsed `line`: for each key of `map` the first pointer
/// that resolves to a non-null value, cloned (a string stripped of the path's `trim`
/// characters at both ends); the joined form's parts read as text and joined with `sep`
/// (a part is its own pointers' first non-null value, and a missing or null part is left
/// out), and with every part missing the field is `null`, so the event has no subject; a
/// key with none is absent.
pub fn apply_fields(map: &BTreeMap<String, FieldPath>, line: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for (key, path) in map {
        let v = match path {
            FieldPath::Joined(j) => {
                let parts: Vec<String> = j
                    .join
                    .iter()
                    .filter_map(|part| {
                        part.pointers()
                            .iter()
                            .filter_map(|p| line.pointer(p))
                            .find(|v| !v.is_null())
                    })
                    .map(joined_part)
                    .collect();
                if parts.is_empty() {
                    Value::Null
                } else {
                    Value::from(parts.join(&j.sep))
                }
            }
            _ => {
                let found = path
                    .pointers()
                    .iter()
                    .filter_map(|p| line.pointer(p))
                    .find(|v| !v.is_null());
                let Some(v) = found else { continue };
                match (v.as_str(), path.trim()) {
                    (Some(s), Some(t)) => Value::from(s.trim_matches(|c| t.contains(c))),
                    _ => v.clone(),
                }
            }
        };
        out.insert(key.clone(), v);
    }
    Value::Object(out)
}

/// One part of a joined field, as text: a string as it is, a number as the integer it
/// is when it is whole (`17.0` reads `17`, and so does `9007199254740992.0`, wherever
/// whole floats begin to skip), anything else its JSON text.
fn joined_part(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            // An integer JSON holds as one keeps its own spelling.
            if let Some(i) = n.as_i64() {
                return i.to_string();
            }
            if let Some(u) = n.as_u64() {
                return u.to_string();
            }
            // A whole float reads as the integer it is, however JSON wrote it: within
            // an `i64`, or a `u64`, the cast is exact (the bounds are where it stops
            // being); beyond both it keeps its own text.
            if let Some(f) = n.as_f64() {
                if f.fract() != 0.0 {
                    return n.to_string();
                }
                if (-9223372036854775808.0..9223372036854775808.0).contains(&f) {
                    return (f as i64).to_string();
                }
                if (9223372036854775808.0..18446744073709551616.0).contains(&f) {
                    return (f as u64).to_string();
                }
            }
            n.to_string()
        }
        _ => v.to_string(),
    }
}

/// The parser's name as a row spells it, upper-cased (`SBS`, `JSON_LINES`).
fn parser_name(p: Parser) -> String {
    serde_json::to_value(p)
        .ok()
        .and_then(|v| v.as_str().map(str::to_uppercase))
        .unwrap_or_default()
}

/// Turns output lines into published events, counting the unreadable ones.
struct Publisher<'a> {
    row: &'a ModeRow,
    /// The handler whose program runs, named in every event.
    handler: &'a str,
    /// The run's artefact sweep ([`artefacts::Sweep`]), when the row declares
    /// `decoder.artefacts` and the context carries a store: a line naming a
    /// file under the output directory is handed to it to publish, once the
    /// file is stored.
    sweep: Option<artefacts::Sweep>,
    /// The run's output directory, against which a line's `file` is read as a
    /// label ([`artefacts::file_label`]): `None` when the run has none.
    out_dir: Option<&'a Path>,
    parser: Parser,
    fields: Option<&'a BTreeMap<String, FieldPath>>,
    /// Whether a mapped field the program leaves out of a line reads `null`
    /// (`output.missing`), the default leaving it out.
    missing: Missing,
    /// The handler's `extra` fields, added beside the mapped ones.
    extra: &'a BTreeMap<String, FieldPath>,
    /// The handler's constants, set on every event after the mapped fields.
    consts: &'a BTreeMap<String, Value>,
    out: StreamId,
    bus: &'a StreamBus,
    source: &'a SourceId,
    /// The capture a replay job reads, marked on every event.
    replay: Option<&'a str>,
    last_prov: Arc<Mutex<Option<Provenance>>>,
    notes: Arc<Notes>,
    unparsed: Mutex<Unparsed>,
    /// Frames dropped for being over the bound, and when they were noted.
    /// The oversize count last noted.
    oversize: Mutex<u64>,
}

/// The job's `external` context, kept whole: each note carries every key so far
/// (`unparsed`, `packets`), since the node merges a note's top-level keys only.
struct Notes {
    ctx: StageContext,
    external: Mutex<serde_json::Map<String, Value>>,
}

impl Notes {
    /// Set `external.<key>` and note the whole `external` object.
    fn set(&self, key: &str, value: impl Into<Value>) {
        let mut m = lock(&self.external);
        m.insert(key.into(), value.into());
        // Noted under the lock, so the notes land in the order they were set.
        self.ctx
            .note(serde_json::json!({ "external": Value::Object(m.clone()) }));
    }

    /// Merge `members` into `external.<key>` (an object), keeping what it held,
    /// and note the whole `external` object: the sweep's counts and its
    /// deadline note come from two places, and neither may clobber the other.
    fn merge(&self, key: &str, members: serde_json::Map<String, Value>) {
        let mut m = lock(&self.external);
        let slot = m
            .entry(key.to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if !slot.is_object() {
            *slot = Value::Object(serde_json::Map::new());
        }
        slot.as_object_mut().expect("an object").extend(members);
        self.ctx
            .note(serde_json::json!({ "external": Value::Object(m.clone()) }));
    }
}

/// The provenance of what a program writes now: the latest input frame's, else the
/// wall clock's (before the first frame).
fn provenance(last_prov: &Mutex<Option<Provenance>>, source: &SourceId) -> Provenance {
    lock(last_prov).clone().unwrap_or_else(|| {
        let t = now();
        Provenance {
            source: source.clone(),
            job: None,
            channel: None,
            span: Span {
                start_ns: t,
                end_ns: t,
            },
        }
    })
}

/// Where a program's packets come from.
enum PacketSource {
    Stdout(Box<dyn AsyncRead + Unpin + Send>),
    /// The `$packet_port`, connected with [`connect_until`]'s retries.
    Tcp(u16),
}

/// Reads a program's packet output into packet frames (see the module docs).
struct PacketReader {
    /// The program, as the run's messages name it.
    name: String,
    parser: Box<dyn PacketParser>,
    /// The job's packet stream (none when the job was given only the event output).
    out: Option<StreamId>,
    bus: Arc<StreamBus>,
    source: SourceId,
    last_prov: Arc<Mutex<Option<Provenance>>>,
    notes: Arc<Notes>,
    /// Set once the program's input is closed: its outputs closing then is its end.
    input_done: Arc<AtomicBool>,
}

impl PacketReader {
    /// Read until the output closes; a port that never opens, a read error, a stream the
    /// parser refuses or the output closing while the run goes on is noted as
    /// `external.packets`. After a refused stream the output is still read to its end
    /// and thrown away: closing it would cut off a program still writing (a closed pipe
    /// kills one with SIGPIPE), and the job with it.
    async fn run(mut self, source: PacketSource) {
        let mut r: Box<dyn AsyncRead + Unpin + Send> = match source {
            PacketSource::Stdout(s) => s,
            PacketSource::Tcp(port) => {
                match connect_until(port, std::future::pending(), Some(CONNECT_TIMEOUT)).await {
                    Ok(s) => Box::new(s),
                    Err(_) => {
                        let why = format!("{} did not open its packet port", self.name);
                        return self.notes.set("packets", why);
                    }
                }
            }
        };
        let mut buf = vec![0u8; PACKET_READ];
        // False once the parser refused the stream: the rest is drained.
        let mut parsing = true;
        loop {
            let n = match r.read(&mut buf).await {
                Ok(0) if parsing => {
                    let partial = match self.parser.buffered() {
                        0 => String::new(),
                        n => format!(" ({n} bytes of a partial record)"),
                    };
                    let why = format!("{} closed its packet output{partial}", self.name);
                    return self.lost(why).await;
                }
                Ok(n) if n > 0 => n,
                Err(e) if parsing => {
                    let why = format!("{}: packet output: {e}", self.name);
                    return self.lost(why).await;
                }
                _ => return,
            };
            if !parsing {
                continue;
            }
            match self.parser.push(&buf[..n]) {
                Ok(packets) => self.publish(packets),
                Err(e) => {
                    self.notes.set("packets", e.0);
                    parsing = false;
                }
            }
        }
    }

    /// Note the packet output lost (`why`), unless the run is ending: its input done, or
    /// within [`PACKET_LOST_GRACE`] (the run ending aborts this task).
    async fn lost(self, why: String) {
        if self.input_done.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(PACKET_LOST_GRACE).await;
        if !self.input_done.load(Ordering::SeqCst) {
            self.notes.set("packets", why);
        }
    }

    /// Publish `packets` with the events' provenance, only while the packet stream has
    /// a reader.
    fn publish(&self, packets: Vec<Parsed>) {
        let Some(out) = &self.out else { return };
        if packets.is_empty() || self.bus.receiver_count(out).unwrap_or(0) == 0 {
            return;
        }
        let prov = provenance(&self.last_prov, &self.source);
        for p in packets {
            let payload = Payload::Packet {
                link_type: p.link_type,
                data: Arc::from(p.data),
            };
            self.bus
                .publish(Frame::new(out.clone(), prov.clone(), payload));
        }
    }
}

/// Unreadable lines so far, and when the count was last noted.
#[derive(Default)]
struct Unparsed {
    count: u64,
    noted: u64,
    at: Option<Instant>,
}

impl Publisher<'_> {
    /// Publish one output line's event; count it when the parser cannot read it. Blank
    /// lines are skipped.
    fn publish(&self, unit: &[u8]) {
        // A blank line, and an empty frame (two FENDs together), are skipped.
        if unit.is_empty()
            || (self.parser != Parser::KissFrames
                && String::from_utf8_lossy(unit).trim().is_empty())
        {
            return;
        }
        let Some(mut fields) = crate::parsers::parse_unit(self.parser, unit) else {
            lock(&self.unparsed).count += 1;
            self.note_unparsed(false);
            return;
        };
        // The handler's own fields, read from the line before the map keeps only the row's.
        let extra = (!self.extra.is_empty()).then(|| apply_fields(self.extra, &fields));
        // Every line of a row that sweeps artefacts (see [`artefacts`]) goes to
        // the sweep instead: it queues the event behind the older lines still
        // held, so they arrive in print order. A line naming a file under the
        // output directory is joined to that file once it is stored, and its
        // event carries the artefact's id; a `file` is a label under the
        // directory, or the full path of a file inside it, which programs
        // commonly print. One that names a path outside it, `.` or `..`, names
        // nothing there. The label is read from the line as the program wrote
        // it, before the row's own map keeps only the fields it maps — the map
        // need not keep `file` for its line to keep its link.
        let label = fields
            .get("file")
            .and_then(Value::as_str)
            .zip(self.out_dir)
            .and_then(|(f, out)| artefacts::file_label(f, out));
        if let Some(map) = self.fields {
            fields = apply_fields(map, &fields);
            // With `missing: "null"` a field the program leaves out of its line reads
            // `null`, as the built-in decoder writes it: a handler's event lists every
            // mapped field. The default keeps the event to what the line carried.
            if self.missing == Missing::Null
                && let Value::Object(m) = &mut fields
            {
                for key in map.keys() {
                    m.entry(key.clone()).or_insert(Value::Null);
                }
            }
        }
        if let (Value::Object(m), Some(Value::Object(extra))) = (&mut fields, extra) {
            m.extend(extra);
        }
        if let Value::Object(m) = &mut fields {
            m.extend(self.consts.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let prov = provenance(&self.last_prov, self.source);
        let mut ev = zeta_core::modes::summary::envelope(
            self.row,
            self.handler,
            prov.span.start_ns.0,
            fields,
        );
        zeta_core::modes::summary::mark_replay(&mut ev, self.replay);
        if let Some(sweep) = &self.sweep {
            sweep.line(ev, prov, label);
            return;
        }
        self.bus
            .publish(Frame::new(self.out.clone(), prov, Payload::Event(ev)));
    }

    /// Note `{"external": {"unparsed": n}}` in the job's context when the count changed,
    /// at most once per [`NOTE_EVERY`] unless `force`.
    fn note_unparsed(&self, force: bool) {
        let mut u = lock(&self.unparsed);
        let due = force || u.at.is_none_or(|t| t.elapsed() >= NOTE_EVERY);
        if u.count == u.noted || !due {
            return;
        }
        u.noted = u.count;
        u.at = Some(Instant::now());
        let n = u.count;
        drop(u);
        self.notes.set("unparsed", n);
    }

    /// Note `external.kiss.oversize`, the frames dropped for being over the bound, each time
    /// the count moves, so an idle socket still shows it.
    fn note_oversize(&self, count: u64) {
        let mut noted = lock(&self.oversize);
        if count == 0 || count == *noted {
            return;
        }
        *noted = count;
        drop(noted);
        self.notes
            .set("kiss", serde_json::json!({ "oversize": count }));
    }
}

/// A program's output, read as the units its parser takes: its lines, or for `kiss_frames`
/// its KISS frames.
struct Output {
    reader: Box<dyn AsyncBufRead + Unpin + Send>,
    frames: Option<kiss_frames::Framer>,
}

impl Output {
    /// The next unit into `unit`: `true`, or `false` at the end of the output.
    async fn next(&mut self, unit: &mut Vec<u8>) -> io::Result<bool> {
        match &mut self.frames {
            Some(f) => f.next_frame(&mut self.reader, unit).await,
            None => proc::read_line(&mut self.reader, unit, LINE_MAX).await,
        }
    }

    /// The frames dropped for being over the bound so far.
    fn oversize(&self) -> u64 {
        self.frames
            .as_ref()
            .map_or(0, kiss_frames::Framer::oversize)
    }
}

fn now() -> Timestamp {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    Timestamp(ns)
}

/// Publish output lines still unread, for at most [`DRAIN`].
async fn drain(output: &mut Output, line: &mut Vec<u8>, publisher: &Publisher<'_>) {
    let _ = tokio::time::timeout(DRAIN, async {
        loop {
            let more = matches!(output.next(line).await, Ok(true));
            publisher.publish(line);
            line.clear();
            publisher.note_oversize(output.oversize());
            if !more {
                break;
            }
        }
    })
    .await;
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// How long a port [`free_port`] handed out is not handed out again: longer than a child
/// takes to bind it, and than the TIME_WAIT its last connection can leave.
const PORT_HOLD: std::time::Duration = std::time::Duration::from_secs(90);

/// The ports [`free_port`] handed out within [`PORT_HOLD`], and when.
static RECENT_PORTS: Mutex<Vec<(u16, std::time::Instant)>> = Mutex::new(Vec::new());

/// A loopback port free at the time of asking, other than `besides` (a port already
/// picked for the run; 0 for none) and other than one handed out to another run lately.
///
/// The port is free again between this check and the child binding it, so it is picked
/// where nothing else is handed ports: above the kernel's ephemeral range when there is
/// room, as a port in that range can be given meanwhile to any process's `bind` to port 0
/// or outgoing connection (the child's bind then fails, address in use). Above it only a
/// listener on a fixed port can take it, and one already listening is passed over. With
/// no room above the range, or no free port there, the kernel picks.
fn free_port(besides: &[u16]) -> io::Result<u16> {
    let now = std::time::Instant::now();
    let mut recent = lock(&RECENT_PORTS);
    recent.retain(|(_, at)| now.duration_since(*at) < PORT_HOLD);
    let taken = |p: u16| besides.contains(&p) || recent.iter().any(|(q, _)| *q == p);
    let above = above_ephemeral().and_then(|(lo, hi)| scan_ports(lo, hi, &taken, &loopback_free));
    let port = match above {
        Some(p) => p,
        None => {
            // Each listener is held until the answer, so the OS hands out a fresh port each try.
            let mut held = Vec::new();
            loop {
                let l = std::net::TcpListener::bind("127.0.0.1:0")?;
                let port = l.local_addr()?.port();
                if !taken(port) {
                    break port;
                }
                held.push(l);
            }
        }
    };
    recent.push((port, now));
    Ok(port)
}

/// Whether `p` binds on the loopback address.
fn loopback_free(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
}

/// Whether `p` binds on every interface, as a program that binds all of them needs.
fn wildcard_free(p: u16) -> bool {
    std::net::TcpListener::bind(("0.0.0.0", p)).is_ok()
}

/// The first port in `lo..=hi`, from a random place in the range, that `taken` does not
/// name and that `free` accepts. `lo <= hi`.
fn scan_ports(
    lo: u16,
    hi: u16,
    taken: &dyn Fn(u16) -> bool,
    free: &dyn Fn(u16) -> bool,
) -> Option<u16> {
    let n = u32::from(hi - lo) + 1;
    let start = {
        use std::hash::{BuildHasher, Hasher};
        // Random keys each call: a random place to start in the range.
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    (0..n)
        .map(|i| lo + (((start % u64::from(n)) as u32 + i) % n) as u16)
        .find(|&p| !taken(p) && free(p))
}

/// A loopback port in `lo..=hi`, free at the time of asking and not handed out lately, as
/// [`free_port`] picks one; an error when none is free in that range.
fn free_port_within(besides: &[u16], lo: u16, hi: u16) -> io::Result<u16> {
    let now = std::time::Instant::now();
    let mut recent = lock(&RECENT_PORTS);
    recent.retain(|(_, at)| now.duration_since(*at) < PORT_HOLD);
    let taken = |p: u16| besides.contains(&p) || recent.iter().any(|(q, _)| *q == p);
    // A `port_max` block's program may bind every interface, so a port must bind on all of
    // them as well as on loopback.
    let free = |p: u16| loopback_free(p) && wildcard_free(p);
    let port = (lo <= hi)
        .then(|| scan_ports(lo, hi, &taken, &free))
        .flatten()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                format!("no free loopback port in {lo}..={hi} (the block's port_max)"),
            )
        })?;
    recent.push((port, now));
    Ok(port)
}

/// The port for one of a block's ports: from `1024..=max` below the ephemeral range when the
/// block sets `port_max`, else [`free_port`].
fn alloc_port(max: Option<u16>, besides: &[u16]) -> io::Result<u16> {
    match max {
        None => free_port(besides),
        Some(max) => {
            let (lo, hi) = below_ephemeral(max).ok_or_else(|| {
                io::Error::other("the kernel's ephemeral port range is not known")
            })?;
            free_port_within(besides, lo, hi)
        }
    }
}

/// The kernel's ephemeral port range (`low..=high`), when it says it.
fn ephemeral_range() -> Option<(u16, u16)> {
    let range = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").ok()?;
    let mut f = range.split_whitespace();
    let low = f.next()?.parse().ok()?;
    let high = f.next()?.parse().ok()?;
    Some((low, high))
}

/// The loopback ports above the kernel's ephemeral range (`lo..=hi`), when it says its
/// range and leaves some.
fn above_ephemeral() -> Option<(u16, u16)> {
    let (_, high) = ephemeral_range()?;
    (high < u16::MAX).then(|| (high + 1, u16::MAX))
}

/// The loopback ports from 1024 up to `max`, or to one below the ephemeral range where that
/// is lower (`1024..=min(max, low - 1)`, possibly empty); `None` when the range is not known.
fn below_ephemeral(max: u16) -> Option<(u16, u16)> {
    let (low, _) = ephemeral_range()?;
    Some((1024, max.min(low.saturating_sub(1))))
}

/// Connect to the child's output port, retrying every [`CONNECT_RETRY`] until it
/// answers or the run ends. `Err(true)` when cancelled, `Err(false)` when the child
/// exited. The caller owns the deadline: the rtl_tcp rows select it beside the IQ
/// outcome and the client's disconnect.
async fn connect(
    port: u16,
    child: &mut Child,
    cancel: &CancellationToken,
) -> Result<TcpStream, bool> {
    let ended = async {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => true,
            _ = child.wait() => false,
        }
    };
    connect_until(port, ended, None).await
}

/// Connect to the child's output port until it answers or the run is cancelled. Unlike
/// [`connect`], the child's own exit does not end it: a child that wrote its last report
/// and exited leaves an accepted connection the in-flight attempt can still complete,
/// and the rtl_tcp output connect bounds it by the run's deadline and its gone grace.
async fn connect_open(port: u16, cancel: &CancellationToken) -> Result<TcpStream, bool> {
    let ended = async {
        cancel.cancelled().await;
        true
    };
    connect_until(port, ended, None).await
}

/// [`connect`] bound to `window`: `Err(false)` when the time ran out too.
async fn connect_for(
    port: u16,
    child: &mut Child,
    cancel: &CancellationToken,
    window: Duration,
) -> Result<TcpStream, bool> {
    match tokio::time::timeout(window, connect(port, child, cancel)).await {
        Ok(r) => r,
        Err(_) => Err(false),
    }
}

/// Connect to loopback `port`, retrying every [`CONNECT_RETRY`] until `ended` answers
/// (or, with `window`, for that long). `Err` of what `ended` answered, `Err(false)`
/// when the time ran out.
async fn connect_until(
    port: u16,
    ended: impl std::future::Future<Output = bool>,
    window: Option<Duration>,
) -> Result<TcpStream, bool> {
    tokio::pin!(ended);
    let deadline = window.map(|w| Instant::now() + w);
    loop {
        tokio::select! {
            biased;
            e = &mut ended => return Err(e),
            r = tokio::time::timeout(CONNECT_RETRY, TcpStream::connect(("127.0.0.1", port))) => {
                if let Ok(Ok(s)) = r {
                    return Ok(s);
                }
            }
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(false);
        }
        tokio::select! {
            biased;
            e = &mut ended => return Err(e),
            _ = tokio::time::sleep(CONNECT_RETRY) => {}
        }
    }
}

/// Make `dir` and any missing parents, each new one with mode 0700 (an existing one keeps
/// its mode: the system temp directory is shared).
fn create_private(dir: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Check at startup that `dir` can hold the runs' subdirectories: make it when missing
/// (mode 0700), refuse a path that is not a directory or cannot be written, each with a
/// message naming the path, so a bad `--run-dir` stops `serve` and not the first program job.
pub fn prepare_run_dir(dir: &Path) -> Result<(), String> {
    let name = dir.display();
    create_private(dir).map_err(|e| format!("run directory {name}: {e}"))?;
    if !dir.is_dir() {
        return Err(format!("run directory {name}: not a directory"));
    }
    run_subdir(dir)
        .map(drop)
        .map_err(|e| format!("run directory {name}: cannot be written: {e}"))
}

/// A directory of this run's own under `run_dir` (made when missing) for its fifo,
/// removed with the fifo when dropped. Always mode 0700 and made exclusively under a fresh
/// random name (an existing name is never reused), so on a shared directory no other user
/// can read the fifo or place it first.
pub fn run_subdir(run_dir: &Path) -> io::Result<tempfile::TempDir> {
    create_private(run_dir)?;
    let mut b = tempfile::Builder::new();
    b.prefix("external-");
    // The default follows the umask (0755 typically): ask for 0700 at creation.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        b.permissions(std::fs::Permissions::from_mode(0o700));
    }
    b.tempdir_in(run_dir)
}

#[cfg(unix)]
fn make_fifo(path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    #[cfg(target_vendor = "apple")]
    type ModeT = u16;
    #[cfg(not(target_vendor = "apple"))]
    type ModeT = u32;
    // `mkfifo(3)`, declared here rather than taking a `libc` dependency for one call.
    unsafe extern "C" {
        fn mkfifo(path: *const std::ffi::c_char, mode: ModeT) -> i32;
    }
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    // SAFETY: `c` is a NUL-terminated string that outlives the call.
    if unsafe { mkfifo(c.as_ptr(), 0o600) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn make_fifo(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "fifo input needs a Unix host",
    ))
}

/// Where the input goes.
enum Sink {
    Stdin(ChildStdin),
    /// A named pipe, opened for writing once the child has opened it to read.
    Fifo(PathBuf),
    /// The rtl_tcp bridge: its listener, taken by the first client to connect.
    RtlTcp(rtl_tcp::Bridge),
}

/// How the input side ended.
enum FeedEnd {
    /// The input closed; the child's input has been closed after it.
    InputClosed,
    /// Writing to the child failed: it has stopped reading.
    WriterClosed,
    Failed(String),
}

/// The feed's own hold on the input: its receiver, and the input's skip count (see
/// [`InputSkips`]). Dropped, it counts what a run with an ask still held — read off
/// the input but never given to its program, or lost to the channel on the way — as
/// the input's loss, so such a run's end leaves none of it uncounted. A run without
/// an ask ends killed, as it always has, and owes its input no accounting: what it
/// ends holding unread is its own ending, not a loss on the input.
struct InputRx {
    rx: broadcast::Receiver<Frame>,
    skips: Arc<InputSkips>,
    /// Whether the run's row has a `finish` block: only such a run's unread input
    /// is the input's loss.
    finish: bool,
}

impl Drop for InputRx {
    fn drop(&mut self) {
        if !self.finish {
            return;
        }
        let mut lost = 0;
        loop {
            match self.rx.try_recv() {
                Ok(_) => lost += 1,
                Err(broadcast::error::TryRecvError::Lagged(n)) => lost += n,
                Err(_) => break,
            }
        }
        if lost > 0 {
            self.skips.record_lost(lost);
        }
    }
}

/// The input side of a run: convert each frame and write it to the child.
struct Feed {
    id: String,
    rate_hz: u64,
    format: SampleFormat,
    stream: InputStream,
    /// The WAV header still to write before the first sample bytes (`container: wav`).
    header: Option<[u8; WAV_HEADER_LEN]>,
    rx: InputRx,
    /// A frame already taken off `rx` (for `$center_hz`), fed first.
    first: Option<Frame>,
    sink: Sink,
    last_prov: Arc<Mutex<Option<Provenance>>>,
    /// The centre of the last input frame, the record's `centre_hz`
    /// (see `external::artefacts`).
    centre: Arc<Mutex<Option<u64>>>,
    origin: Arc<std::sync::OnceLock<Timestamp>>,
    input_done: Arc<AtomicBool>,
    /// What the input dropped, counted for the job's context.
    skips: Arc<InputSkips>,
    /// `input.gain`: the gain block applied before the conversion, its clips counted;
    /// `None` leaves the samples unchanged, byte for byte.
    gain: Option<Gain>,
    /// The run's notes, shared with the rest of the run (see [`Notes`]).
    notes: Arc<Notes>,
    /// Told, once, when the input has closed and a frame of it is still waiting on
    /// the program's own reading, so the run's ask goes out on the input's end and
    /// not on the write's (see [`write_input`]). The frames the feed still holds —
    /// read off the input, written to the program — are the program's: the write
    /// waits on them for as long as the run does.
    closed: Option<oneshot::Sender<()>>,
}

/// The frames the input dropped because the program read too slowly, and when the count
/// was last noted.
#[derive(Default)]
struct SkipCount {
    frames: u64,
    /// The time the dropped frames spanned, in ns.
    ns: u64,
    /// Where the latest loss ended on the frames' own clock, in ns.
    last_ns: u64,
    noted_frames: u64,
    at: Option<Instant>,
}

/// Counts the input a program lost and notes it as `{"input": {"skipped_frames",
/// "skipped_ms", "last_skip_ns"}}` in the job's context.
struct InputSkips {
    ctx: StageContext,
    count: Mutex<SkipCount>,
    /// A count the rate limit held back: [`tick`](Self::tick) notes it once it is due.
    unnoted: AtomicBool,
}

impl InputSkips {
    fn new(ctx: StageContext) -> Self {
        Self {
            ctx,
            count: Mutex::new(SkipCount::default()),
            unnoted: AtomicBool::new(false),
        }
    }

    /// A frame came through with nothing lost: a count the rate limit held back is noted
    /// once it is due, so a run that keeps up after a burst of losses does not show a
    /// stale count until it ends. The lock is taken only while such a count waits.
    fn tick(&self) {
        if self.unnoted.load(Ordering::Relaxed) {
            self.note_locked(&mut lock(&self.count), false);
        }
    }

    /// Count `lost` frames dropped between the frame ending at `prev_end` and `next`: the
    /// time between them is what the lost frames spanned, whatever their lengths. With no
    /// frame before them, each is taken to be as long as `next`.
    fn record_gap(&self, lost: u64, prev_end: Option<u64>, next: &Frame) {
        let span = &next.provenance.span;
        let ns = match prev_end {
            Some(end) => span.start_ns.0.saturating_sub(end),
            None => lost * span.end_ns.0.saturating_sub(span.start_ns.0),
        };
        let mut c = lock(&self.count);
        c.frames += lost;
        c.ns += ns;
        c.last_ns = span.start_ns.0;
        self.note_locked(&mut c, false);
    }

    /// Count `lost` frames the input still held when its feed ended (see [`Feed`]'s
    /// [`Drop`]): each dropped whole, with no gap of its own to measure.
    fn record_lost(&self, lost: u64) {
        let mut c = lock(&self.count);
        c.frames += lost;
        self.note_locked(&mut c, false);
    }

    /// Note the count now when it changed since the last note: at the end of the run.
    fn note_final(&self) {
        self.note_locked(&mut lock(&self.count), true);
    }

    /// At most once per [`NOTE_EVERY`] unless `force`, and only when the count changed; a
    /// count held back is marked for [`tick`](Self::tick).
    /// Noted under the lock, so the notes land in the order of the counts.
    fn note_locked(&self, c: &mut SkipCount, force: bool) {
        let due = force || c.at.is_none_or(|t| t.elapsed() >= NOTE_EVERY);
        if c.frames == c.noted_frames {
            return;
        }
        if !due {
            self.unnoted.store(true, Ordering::Relaxed);
            return;
        }
        self.unnoted.store(false, Ordering::Relaxed);
        c.noted_frames = c.frames;
        c.at = Some(Instant::now());
        self.ctx.note(serde_json::json!({ "input": {
            "skipped_frames": c.frames,
            "skipped_ms": c.ns / 1_000_000,
            "last_skip_ns": c.last_ns,
        }}));
    }
}

impl Feed {
    /// Feed until the input closes or the child stops reading, recording each frame's
    /// provenance for the events. Lagged input is skipped; a rate change starts fresh
    /// resamplers. When the input closes, the run's ask is told of it first — before
    /// a write that may still be waiting on the program — then `input_done` is set
    /// and the writer dropped (the child's EOF); a write still waiting then waits on,
    /// for the frames already read are the program's, and the run's end is the
    /// write's (see [`write_input`]).
    async fn run(mut self) -> FeedEnd {
        let mut w: Box<dyn AsyncWrite + Unpin + Send> = match self.sink {
            Sink::Stdin(s) => Box::new(s),
            Sink::Fifo(ref p) => match open_fifo(p).await {
                Ok(s) => Box::new(s),
                Err(e) => return FeedEnd::Failed(format!("cannot open fifo: {e}")),
            },
            // The bridge takes and greets the first client within its `CLIENT_TIMEOUT`,
            // then writes the samples to its socket; a client that stops reading presses
            // the same back-pressure the fifo's writer already has.
            Sink::RtlTcp(b) => match b.accept().await {
                Ok(c) => Box::new(c),
                Err(m) => return FeedEnd::Failed(m),
            },
        };
        let mut conv: Option<Converter> = None;
        // Where the last frame fed ended, to measure a gap after it.
        let mut prev_end: Option<u64> = None;
        loop {
            let frame = match self.first.take() {
                Some(f) => f,
                None => match recv(&mut self.rx.rx, &self.id).await {
                    Some((f, 0)) => {
                        self.skips.tick();
                        f
                    }
                    Some((f, lost)) => {
                        self.skips.record_gap(lost, prev_end, &f);
                        f
                    }
                    None => {
                        // The run's ask is told of the input's end first, before the
                        // flush below can wait: it waits on the input's own end, and
                        // not on a write its program may never let end.
                        if let Some(tx) = self.closed.take() {
                            let _ = tx.send(());
                        }
                        let _ = w.flush().await;
                        // Before returning drops the writer (the child's EOF).
                        self.input_done.store(true, Ordering::SeqCst);
                        return FeedEnd::InputClosed;
                    }
                },
            };
            let (out_rate, format) = (self.rate_hz, self.format);
            let bytes = match (&frame.payload, self.stream) {
                (Payload::Iq(b), InputStream::Iq) => {
                    // `input.gain` multiplies the samples before the conversion: a copy,
                    // made only when the row declares one, so the samples without it
                    // reach the conversion as they are.
                    let gained = self
                        .gain
                        .as_mut()
                        .map(|g| g.iq(&b.samples, b.sample_rate_hz.0));
                    converter(&mut conv, b.sample_rate_hz.0, out_rate, format)
                        .map(|c| c.convert(gained.as_deref().unwrap_or(&b.samples)))
                }
                (
                    Payload::Audio {
                        sample_rate_hz,
                        channels,
                        samples,
                    },
                    InputStream::Audio,
                ) => {
                    let gained = self
                        .gain
                        .as_mut()
                        .map(|g| g.audio(samples, *channels, sample_rate_hz.0));
                    converter(&mut conv, sample_rate_hz.0, out_rate, format)
                        .map(|c| c.convert_audio(gained.as_deref().unwrap_or(samples), *channels))
                }
                (_, InputStream::Iq) => Err("expects iq frames".into()),
                (_, InputStream::Audio) => Err("expects audio frames".into()),
            };
            let bytes = match bytes {
                Ok(b) => b,
                Err(e) => return FeedEnd::Failed(e),
            };
            // The gain notes the clips of what the program received — after the gain,
            // the downmix and the resample — taken from the converter.
            if let (Some(g), Some(c)) = (self.gain.as_mut(), conv.as_mut()) {
                g.add_clips(c.take_clips());
            }
            // The note is made before the samples are written, so a program that stops
            // reading still has its gain in its job's context.
            if let Some(g) = self.gain.as_mut() {
                g.note(&self.notes);
            }
            prev_end = Some(frame.provenance.span.end_ns.0);
            self.origin.get_or_init(|| frame.provenance.span.start_ns);
            *lock(&self.last_prov) = Some(frame.provenance.clone());
            // The capture's centre, for the artefacts the run's program writes
            // (see `external::artefacts`): each record's `centre_hz`.
            if let Payload::Iq(b) = &frame.payload {
                *lock(&self.centre) = Some(b.center_hz.0);
            }
            if write_input(
                &mut w,
                &mut self.header,
                &bytes,
                &mut self.closed,
                &self.rx.rx,
            )
            .await
            .is_err()
            {
                return FeedEnd::WriterClosed;
            }
        }
    }
}

/// Write a frame's `bytes` to a run's input, its WAV `header` written first, waiting
/// on the write while the run's program reads what it is given. A run with a `finish`
/// block names a program that does not treat the end of its input as the end of its
/// work — it stops reading, so a write can reach a full pipe and block there for the
/// whole run — and for such a run alone the write, blocked with its input closed
/// behind it, sends the run its one notice of that close: the run's ask waits on the
/// input's own end, never on this write's, and the write itself waits on — the frames
/// already taken off the input are the program's. Without the ask the write waits as
/// long as it must, as it always has: the program reads.
async fn write_input(
    w: &mut (dyn AsyncWrite + Unpin + Send),
    header: &mut Option<[u8; WAV_HEADER_LEN]>,
    bytes: &[u8],
    closed: &mut Option<oneshot::Sender<()>>,
    rx: &broadcast::Receiver<Frame>,
) -> io::Result<()> {
    // The run has no ask to send: its program reads what it is given, so the write
    // waits on it as long as it must, as it always has.
    if closed.is_none() {
        if let Some(h) = header.take() {
            w.write_all(&h).await?;
        }
        w.write_all(bytes).await?;
        return Ok(());
    }
    /// How long a blocked write waits before it looks behind itself again.
    const POLL: Duration = Duration::from_millis(100);
    let h = header.take();
    for b in [h.as_ref().map(|x| &x[..]), Some(bytes)] {
        let Some(mut b) = b else {
            continue;
        };
        while !b.is_empty() {
            let n = tokio::select! {
                r = w.write(b) => r?,
                // The write has waited on a pipe that stayed full: an input that
                // has closed behind it is told so at once, for the run's ask
                // waits on the input's own end and not on this write's. The
                // input that has not closed is not asked about: the write keeps
                // waiting on it, as long as it must.
                _ = tokio::time::sleep(POLL) => {
                    if rx.is_closed()
                        && let Some(tx) = closed.take()
                    {
                        let _ = tx.send(());
                    }
                    continue;
                }
            };
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            b = &b[n..];
        }
    }
    Ok(())
}

/// The converter for frames at `in_rate_hz`: `conv` when it already converts that rate,
/// else a fresh one (a rate change starts fresh resamplers).
fn converter(
    conv: &mut Option<Converter>,
    in_rate_hz: u64,
    out_rate_hz: u64,
    format: SampleFormat,
) -> Result<&mut Converter, String> {
    match conv.take() {
        Some(c) if c.in_rate_hz == in_rate_hz => Ok(conv.insert(c)),
        _ => Ok(conv.insert(Converter::new(in_rate_hz, out_rate_hz, format)?)),
    }
}

/// The next frame and how many frames were skipped before it, each skip reported;
/// `None` once the input closed.
async fn recv(rx: &mut broadcast::Receiver<Frame>, id: &str) -> Option<(Frame, u64)> {
    let mut lost = 0;
    loop {
        match rx.recv().await {
            Ok(f) => return Some((f, lost)),
            Err(broadcast::error::RecvError::Lagged(n)) => {
                eprintln!("[{id}] input lagged, {n} frames skipped");
                lost += n;
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

/// Open the fifo for writing, retrying while no reader has it open yet (`ENXIO`).
#[cfg(unix)]
async fn open_fifo(path: &Path) -> io::Result<tokio::net::unix::pipe::Sender> {
    /// `ENXIO` on Linux and the BSDs alike.
    const ENXIO: i32 = 6;
    loop {
        match tokio::net::unix::pipe::OpenOptions::new().open_sender(path) {
            Ok(s) => return Ok(s),
            Err(e) if e.raw_os_error() == Some(ENXIO) => tokio::time::sleep(FIFO_RETRY).await,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(not(unix))]
async fn open_fifo(_path: &Path) -> io::Result<tokio::io::Sink> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "fifo input needs a Unix host",
    ))
}

/// A RIFF/WAVE header for a stream of `format` samples at `rate_hz` whose length is not
/// known: RIFF and data sizes [`WAV_STREAM_SIZE`], format tag 3 (IEEE float) for `f32`
/// and `cf32`, else 1 (PCM), 2 channels for an IQ format, else 1. A row pairs `wav` with
/// `s16`, `f32`, `cs16` or `cf32` only.
pub fn wav_header(rate_hz: u32, format: SampleFormat) -> [u8; WAV_HEADER_LEN] {
    use SampleFormat::{Cf32, Cs8, Cs16, Cu8, F32, S16};
    let (tag, bits): (u16, u16) = match format {
        F32 | Cf32 => (3, 32),
        S16 | Cs16 => (1, 16),
        Cu8 | Cs8 => (1, 8),
    };
    let channels: u16 = if format.is_iq() { 2 } else { 1 };
    let align = channels * bits / 8;
    let mut h = [0u8; WAV_HEADER_LEN];
    let fields: [&[u8]; 13] = [
        b"RIFF",
        &WAV_STREAM_SIZE.to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &tag.to_le_bytes(),
        &channels.to_le_bytes(),
        &rate_hz.to_le_bytes(),
        &rate_hz.saturating_mul(u32::from(align)).to_le_bytes(),
        &align.to_le_bytes(),
        &bits.to_le_bytes(),
        b"data",
        &WAV_STREAM_SIZE.to_le_bytes(),
    ];
    let mut at = 0;
    for f in fields {
        h[at..at + f.len()].copy_from_slice(f);
        at += f.len();
    }
    h
}

/// Per-rate conversion to the program's rate and sample format: one resampler per
/// channel written (I and Q for an IQ format, one for audio), none when the rates match.
/// The samples over full scale among the ones it writes are counted in `clips`, taken
/// by the caller per frame: full scale is where the conversion clamps, and `cf32`/`f32`
/// are written unclamped while the count still holds.
pub struct Converter {
    in_rate_hz: u64,
    format: SampleFormat,
    resample: Vec<Resampler>,
    clips: u64,
}

impl Converter {
    /// Frames at `in_rate_hz` to `out_rate_hz` as `format`, IQ (`cu8`, `cs8`, `cs16`,
    /// `cf32`, through [`Self::convert`]) or audio (`s16`, `f32`, through
    /// [`Self::convert_audio`]).
    pub fn new(in_rate_hz: u64, out_rate_hz: u64, format: SampleFormat) -> Result<Self, String> {
        let n = match (in_rate_hz == out_rate_hz, format.is_iq()) {
            (true, _) => 0,
            (false, true) => 2,
            (false, false) => 1,
        };
        let resample = (0..n)
            .map(|_| Resampler::new(in_rate_hz, out_rate_hz))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            in_rate_hz,
            format,
            resample,
            clips: 0,
        })
    }

    /// `samples` resampled and written interleaved I/Q, little-endian: `cu8` as
    /// `(x + 1) * 127.5`, `cs8` as `x * 127`, `cs16` as `x * 32 767` (each rounded and
    /// clamped), `cf32` as is. The samples with a component over 1.0 are counted
    /// (a complex sample once).
    pub fn convert(&mut self, samples: &[Complex<f32>]) -> Vec<u8> {
        let (mut re, mut im): (Vec<f32>, Vec<f32>) = samples.iter().map(|s| (s.re, s.im)).unzip();
        if let [ri, rq] = self.resample.as_mut_slice() {
            (re, im) = (ri.process(&re), rq.process(&im));
        }
        self.clips += re
            .iter()
            .zip(&im)
            .filter(|(i, q)| i.abs() > 1.0 || q.abs() > 1.0)
            .count() as u64;
        self.write(re.iter().zip(&im).flat_map(|(&i, &q)| [i, q]))
    }

    /// Interleaved audio of `channels` channels mixed to mono (their mean), resampled
    /// and written as `s16` (`x * 32 767`, rounded and clamped) or `f32`, little-endian.
    /// The mono samples over 1.0 are counted.
    pub fn convert_audio(&mut self, samples: &[f32], channels: u16) -> Vec<u8> {
        let n = usize::from(channels.max(1));
        let mut mono: Vec<f32> = match n {
            1 => samples.to_vec(),
            _ => samples
                .chunks_exact(n)
                .map(|f| f.iter().sum::<f32>() / n as f32)
                .collect(),
        };
        if let [r] = self.resample.as_mut_slice() {
            mono = r.process(&mono);
        }
        self.clips += mono.iter().filter(|x| x.abs() > 1.0).count() as u64;
        self.write(mono)
    }

    /// Take the count of samples over full scale written since the last take.
    pub fn take_clips(&mut self) -> u64 {
        std::mem::take(&mut self.clips)
    }

    fn write(&self, values: impl IntoIterator<Item = f32>) -> Vec<u8> {
        let mut out = Vec::new();
        for x in values {
            match self.format {
                SampleFormat::Cu8 => out.push(((x + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8),
                SampleFormat::Cs8 => out.push((x * 127.0).round().clamp(-128.0, 127.0) as i8 as u8),
                SampleFormat::Cs16 | SampleFormat::S16 => out.extend_from_slice(
                    &((x * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16).to_le_bytes(),
                ),
                SampleFormat::Cf32 | SampleFormat::F32 => out.extend_from_slice(&x.to_le_bytes()),
            }
        }
        out
    }
}

/// The least an AGC's gain in force is held at, in dB (see [`Gain`]).
const GAIN_MIN_DB: f64 = -20.0;

/// The most an AGC's gain in force is held at, in dB (see [`Gain`]).
const GAIN_MAX_DB: f64 = 80.0;

/// A level under this, in dBFS, is silence: an AGC's gain is frozen where it is (see
/// [`Gain`]), so noise is not raised to the target and the first signal after a gap is
/// not met at the ceiling.
const GAIN_SILENCE_DBFS: f64 = -120.0;

/// A program's `input.gain` ([`InputGain`], Task 22): a gain applied to the input's
/// samples before they are converted, IQ or audio. A fixed gain holds its dB; an AGC
/// moves its gain as a one-pole filter in dB to hold the input's level at its target,
/// the level read per block as the mean power of its samples in dBFS (0 dBFS a
/// full-scale sine: a full-scale real or complex exponential reads 0), and frozen on
/// silence. The clips — samples over full scale among those the program receives,
/// after the downmix and the resample, counted by the [`Converter`] — are totalled
/// here for the note.
struct Gain {
    /// The gain in force, in dB.
    db: f64,
    /// The AGC's target level in dBFS; `None` for a fixed gain.
    target_dbfs: Option<f64>,
    attack_ms: f64,
    release_ms: f64,
    /// Samples over full scale among those the program received, since the run started.
    clipped: u64,
    /// The level of the last block, in dBFS: the input's own, before the gain.
    level_dbfs: f64,
    /// When the context was last noted, to hold the note to once per [`NOTE_EVERY`].
    noted: Option<std::time::Instant>,
}

impl Gain {
    /// The gain block of `input.gain`: a fixed one starting at its dB, an AGC at 0 dB.
    fn new(spec: &InputGain) -> Self {
        match spec {
            InputGain::Fixed(f) => Self {
                db: f.db,
                target_dbfs: None,
                attack_ms: 0.0,
                release_ms: 0.0,
                clipped: 0,
                level_dbfs: f64::NEG_INFINITY,
                noted: None,
            },
            InputGain::Agc { agc } => Self {
                db: 0.0,
                target_dbfs: Some(agc.target_dbfs),
                attack_ms: agc.attack_ms as f64,
                release_ms: agc.release_ms as f64,
                clipped: 0,
                level_dbfs: f64::NEG_INFINITY,
                noted: None,
            },
        }
    }

    /// The gain as a factor the samples are multiplied by.
    fn factor(&self) -> f32 {
        10.0f32.powf(self.db as f32 / 20.0)
    }

    /// Add the clips the converter counted in one frame's output to the run's total.
    fn add_clips(&mut self, clips: u64) {
        self.clipped += clips;
    }

    /// One IQ block gained: its level measured over the block, an AGC's gain moved,
    /// then the samples multiplied by the gain in force.
    fn iq(&mut self, samples: &[Complex<f32>], rate_hz: u64) -> Vec<Complex<f32>> {
        let power = samples
            .iter()
            .map(|s| {
                let (re, im): (f64, f64) = (s.re.into(), s.im.into());
                re * re + im * im
            })
            .sum::<f64>()
            / samples.len().max(1) as f64;
        self.track(10.0 * power.log10(), samples.len() as f64 / rate_hz as f64);
        let f = self.factor();
        samples
            .iter()
            .map(|s| Complex::new(s.re * f, s.im * f))
            .collect()
    }

    /// One audio block gained, [`Self::iq`]'s rule over the block's frames: a full-scale
    /// sine reads 0 dBFS, so the level is twice the mean power of its samples, and a
    /// block's span is its frames — its values over its `channels`, not its values (a
    /// stereo block of 4 800 frames at 48 kHz is 100 ms, not 200).
    fn audio(&mut self, samples: &[f32], channels: u16, rate_hz: u64) -> Vec<f32> {
        let power = 2.0 * samples.iter().map(|x| *x as f64 * *x as f64).sum::<f64>()
            / samples.len().max(1) as f64;
        let frames = samples.len() / usize::from(channels.max(1));
        self.track(10.0 * power.log10(), frames as f64 / rate_hz as f64);
        let f = self.factor();
        samples.iter().map(|x| x * f).collect()
    }

    /// Read a block's level and move an AGC's gain toward the level's target as a
    /// one-pole filter over the block's span (`block_s`): `attack_ms` the time constant
    /// when the gain must fall (the level rose), `release_ms` when it must rise, the
    /// gain held within `GAIN_MIN_DB`..=`GAIN_MAX_DB`. On silence the gain is frozen
    /// where it is. A fixed gain only reads.
    fn track(&mut self, level_dbfs: f64, block_s: f64) {
        self.level_dbfs = level_dbfs;
        let Some(target_dbfs) = self.target_dbfs else {
            return;
        };
        if level_dbfs < GAIN_SILENCE_DBFS || block_s <= 0.0 {
            return;
        }
        let target = target_dbfs - level_dbfs;
        let tau_ms = if target < self.db {
            self.attack_ms
        } else {
            self.release_ms
        };
        let coef = if tau_ms > 0.0 {
            1.0 - (-block_s * 1000.0 / tau_ms).exp()
        } else {
            1.0
        };
        self.db += (target - self.db) * coef;
        self.db = self.db.clamp(GAIN_MIN_DB, GAIN_MAX_DB);
    }

    /// Note `external.gain` through the run's notes, at most once per [`NOTE_EVERY`]:
    /// the gain in force, the samples over full scale after it, and the input's own
    /// level (`null` on silence, which has none to name).
    fn note(&mut self, notes: &Notes) {
        if self.noted.is_some_and(|t| t.elapsed() < NOTE_EVERY) {
            return;
        }
        self.noted = Some(std::time::Instant::now());
        let members = serde_json::json!({
            "db": self.db,
            "clipped": self.clipped,
            "level_dbfs": self.level_dbfs,
        });
        notes.merge("gain", members.as_object().expect("an object").clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A count the rate limit held back is noted by the next frame that comes through once
    /// it is due, not left until the run ends. The clock is moved by hand, so no wait.
    #[tokio::test]
    async fn a_lost_input_count_held_back_is_noted_once_due() {
        let notes = Arc::new(Mutex::new(Vec::<Value>::new()));
        let n = notes.clone();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v: Value| n.lock().unwrap().push(v)));
        let skips = InputSkips::new(ctx);
        let frame = |start_ns: u64| {
            Frame::new(
                StreamId::new(),
                Provenance {
                    source: SourceId("s".into()),
                    job: None,
                    channel: None,
                    span: Span {
                        start_ns: Timestamp(start_ns),
                        end_ns: Timestamp(start_ns + 10_000_000),
                    },
                },
                Payload::Iq(zeta_core::port::IqBlock {
                    t0: Timestamp(start_ns),
                    sample_rate_hz: zeta_core::types::Hz(48_000),
                    center_hz: zeta_core::types::Hz(144_800_000),
                    samples: vec![Complex::new(0.0, 0.0); 480].into(),
                }),
            )
        };
        // How many notes, and the last one's count.
        let last = |notes: &Mutex<Vec<Value>>| {
            let notes = notes.lock().unwrap();
            let n = notes.last().unwrap()["input"]["skipped_frames"].clone();
            (notes.len(), n)
        };
        skips.record_gap(36, None, &frame(1_000_000_000));
        assert_eq!(last(&notes), (1, 36.into()));
        // A second loss inside the second is held back, and so is a frame that keeps up.
        skips.record_gap(5, Some(1_000_000_000), &frame(1_050_000_000));
        skips.tick();
        assert_eq!(last(&notes), (1, 36.into()));
        // Once a second has passed, the next frame through notes the whole count, once.
        lock(&skips.count).at = Some(Instant::now() - NOTE_EVERY);
        skips.tick();
        assert_eq!(last(&notes), (2, 41.into()));
        lock(&skips.count).at = Some(Instant::now() - NOTE_EVERY);
        skips.tick();
        assert_eq!(last(&notes), (2, 41.into()), "nothing new, no note");
    }

    /// Ports are not handed out twice while a child may still be binding one, and lie above
    /// the kernel's ephemeral range where it leaves room, so no `bind` to port 0 or outgoing
    /// connection elsewhere takes one first.
    #[test]
    fn a_port_max_range_is_below_the_ephemeral_range_and_never_handed_out_twice() {
        let (lo, hi) = below_ephemeral(49151).expect("the ephemeral range is known");
        assert_eq!(lo, 1024);
        assert!(hi <= 49151);
        let ports: Vec<u16> = (0..200)
            .map(|_| free_port_within(&[], lo, hi).unwrap())
            .collect();
        let distinct: std::collections::BTreeSet<_> = ports.iter().collect();
        assert_eq!(distinct.len(), ports.len(), "a port handed out twice");
        assert!(ports.iter().all(|p| (lo..=hi).contains(p)), "{ports:?}");
    }

    /// direwolf binds every interface, so a port held on another loopback address (here
    /// `127.0.0.2`) is not free for a `port_max` block, though `127.0.0.1` is.
    #[test]
    fn a_port_max_port_held_on_another_loopback_address_is_not_handed_out() {
        let (lo, hi) = (30_000u16, 30_049u16);
        let is_free = |p: u16| {
            std::net::TcpListener::bind(("127.0.0.2", p)).is_ok()
                && std::net::TcpListener::bind(("0.0.0.0", p)).is_ok()
        };
        let keep = (lo..=hi)
            .find(|&p| is_free(p))
            .expect("a free port in the test range");
        // Held on 127.0.0.2 until the test ends: every other port in the range.
        let held: Vec<_> = (lo..=hi)
            .filter(|&p| p != keep)
            .filter_map(|p| std::net::TcpListener::bind(("127.0.0.2", p)).ok())
            .collect();
        assert!(held.len() >= 40, "the test range is busy: {}", held.len());
        assert_eq!(free_port_within(&[], lo, hi).unwrap(), keep);
        drop(held);
    }

    #[test]
    fn a_block_without_port_max_still_takes_the_default_allocator() {
        let ports: Vec<u16> = (0..50).map(|_| alloc_port(None, &[]).unwrap()).collect();
        if let Some((lo, hi)) = above_ephemeral() {
            assert!(ports.iter().all(|p| (lo..=hi).contains(p)), "{ports:?}");
        }
    }

    /// The ask's deadline, met: only a group still holding on is killed. A group
    /// already gone — its whole group finished before its deadline came — earned
    /// the exit it took, and is not killed at the deadline anyway.
    #[test]
    fn an_ask_deadline_met_on_a_gone_group_kills_nothing() {
        let two_s = Duration::from_secs(2);
        // A group still holding on past its grace: killed, marked and named.
        assert!(deadline_kills_the_group(Some(two_s), false));
        // The group gone before the deadline came: its exit is its own, taken by
        // the sweep that follows, not by a kill that reaches nothing.
        assert!(!deadline_kills_the_group(Some(two_s), true));
        // Without an ask there is no deadline to meet: the program is left, as
        // it always has been, for the reaping that follows.
        assert!(!deadline_kills_the_group(None, false));
    }

    #[test]
    fn free_ports_are_not_handed_out_twice_and_lie_above_the_ephemeral_range() {
        let ports: Vec<u16> = (0..200).map(|_| free_port(&[]).unwrap()).collect();
        let distinct: std::collections::BTreeSet<_> = ports.iter().collect();
        assert_eq!(distinct.len(), ports.len(), "a port handed out twice");
        if let Some((lo, hi)) = above_ephemeral() {
            assert!(ports.iter().all(|p| (lo..=hi).contains(p)), "{ports:?}");
        }
    }

    #[test]
    fn a_program_event_of_a_replay_carries_the_capture() {
        let row = zeta_core::modes::parse(include_str!("../../../modes/adsb_decode.json")).unwrap();
        let bus = StreamBus::new(8);
        let prov = Provenance {
            source: SourceId("s".into()),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(1),
                end_ns: Timestamp(2),
            },
        };
        let out = bus.register(StreamKind::Event, prov);
        let mut rx = bus.subscribe(&out).unwrap();
        let source = SourceId("s".into());
        let extra = BTreeMap::new();
        let consts = BTreeMap::new();
        let publisher = |replay| Publisher {
            row: &row,
            handler: "h",
            sweep: None,
            out_dir: None,
            parser: Parser::JsonLines,
            fields: None,
            missing: Missing::default(),
            extra: &extra,
            consts: &consts,
            out: out.clone(),
            bus: &bus,
            source: &source,
            replay,
            last_prov: Arc::new(Mutex::new(None)),
            notes: Arc::new(Notes {
                ctx: StageContext::new(source.clone()),
                external: Mutex::new(serde_json::Map::new()),
            }),
            unparsed: Mutex::new(Unparsed::default()),
            oversize: Mutex::new(0),
        };
        let seen =
            |rx: &mut tokio::sync::broadcast::Receiver<Frame>| match rx.try_recv().unwrap().payload
            {
                Payload::Event(v) => v,
                _ => panic!("an event"),
            };
        publisher(Some("01CAP")).publish(br#"{"icao":"7C6B2E"}"#);
        assert_eq!(seen(&mut rx)["replay"], "01CAP");
        publisher(None).publish(br#"{"icao":"7C6B2E"}"#);
        assert!(seen(&mut rx).get("replay").is_none());
    }

    /// The constants land after the field map, over a mapped value; the envelope's own
    /// `protocol` still wins, so the test names another field.
    #[test]
    fn constants_are_set_after_the_fields() {
        let row = zeta_core::modes::parse(include_str!("../../../modes/adsb_decode.json")).unwrap();
        let bus = StreamBus::new(8);
        let prov = Provenance {
            source: SourceId("s".into()),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(1),
                end_ns: Timestamp(2),
            },
        };
        let out = bus.register(StreamKind::Event, prov);
        let mut rx = bus.subscribe(&out).unwrap();
        let source = SourceId("s".into());
        let fields = BTreeMap::from([
            ("msg".to_string(), FieldPath::One("/a".into())),
            ("squawk".to_string(), FieldPath::One("/squawk".into())),
        ]);
        let extra = BTreeMap::new();
        let consts = BTreeMap::from([("squawk".to_string(), serde_json::json!("7700"))]);
        let publisher = Publisher {
            row: &row,
            handler: "h",
            sweep: None,
            out_dir: None,
            parser: Parser::JsonLines,
            fields: Some(&fields),
            missing: Missing::Null,
            extra: &extra,
            consts: &consts,
            out,
            bus: &bus,
            source: &source,
            replay: None,
            last_prov: Arc::new(Mutex::new(None)),
            notes: Arc::new(Notes {
                ctx: StageContext::new(source.clone()),
                external: Mutex::new(serde_json::Map::new()),
            }),
            unparsed: Mutex::new(Unparsed::default()),
            oversize: Mutex::new(0),
        };
        publisher.publish(br#"{"a": 7, "squawk": "x", "other": 1}"#);
        let Payload::Event(ev) = rx.try_recv().unwrap().payload else {
            panic!("an event")
        };
        assert_eq!(ev["msg"], 7);
        assert_eq!(ev["squawk"], "7700");
        assert!(ev.get("other").is_none());
    }

    fn conv(format: SampleFormat, x: &[Complex<f32>]) -> Vec<u8> {
        Converter::new(48_000, 48_000, format).unwrap().convert(x)
    }

    #[test]
    fn formats_scale_and_clamp() {
        let x = [Complex::new(0.5, -1.0), Complex::new(2.0, -2.0)];
        let v: Vec<i16> = conv(SampleFormat::Cs16, &x)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [16_384, -32_767, 32_767, -32_768]);
        assert_eq!(conv(SampleFormat::Cu8, &x), [191, 0, 255, 0]);
        let v: Vec<i8> = conv(SampleFormat::Cs8, &x)
            .iter()
            .map(|&b| b as i8)
            .collect();
        assert_eq!(v, [64, -127, 127, -128]);
        let v: Vec<f32> = conv(SampleFormat::Cf32, &x)
            .chunks(4)
            .map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect();
        assert_eq!(v, [0.5, -1.0, 2.0, -2.0]);
    }

    #[test]
    fn odd_rates_are_resampled() {
        let mut c = Converter::new(2_560_000, 2_400_000, SampleFormat::Cs16).unwrap();
        let n: usize = (0..10)
            .map(|_| c.convert(&[Complex::new(0.1, 0.1); 2_133]).len())
            .sum();
        // 21 330 samples at 2.56 MHz are 19 997 at 2.4 MHz, 4 bytes each.
        assert!((n / 4).abs_diff(19_997) <= 1, "{n}");
    }

    #[test]
    fn audio_is_mixed_to_mono_and_resampled() {
        let mut c = Converter::new(48_000, 48_000, SampleFormat::S16).unwrap();
        let v: Vec<i16> = c
            .convert_audio(&[0.5, -0.5, 1.0, 0.0], 2)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [0, 16_384]);
        let mut c = Converter::new(24_000, 48_000, SampleFormat::F32).unwrap();
        let n: usize = (0..10).map(|_| c.convert_audio(&[0.1; 480], 1).len()).sum();
        // 4 800 samples at 24 kHz are 9 600 at 48 kHz, 4 bytes each.
        assert!((n / 4).abs_diff(9_600) <= 2, "{n}");
    }

    /// A gain block of `Spec::gain`, from the JSON a row spells.
    fn gain(spec: serde_json::Value) -> Gain {
        Gain::new(&serde_json::from_value(spec).unwrap())
    }

    /// A fixed gain scales the samples before the conversion, and the samples over
    /// full scale in what the program receives — after the gain — are clips, counted
    /// for `cs16` (where the conversion clamps) and for `cf32` (which it does not):
    /// over 1.0 is over the full scale the program was told to expect.
    #[test]
    fn a_fixed_gain_scales_and_clips_are_counted() {
        let mut g = gain(serde_json::json!({"db": 20.0 * (2.0f64).log10()}));
        let x = [Complex::new(0.3, -0.7), Complex::new(0.6, 0.3)];
        let y = g.iq(&x, 48_000);
        for (y, e) in y
            .iter()
            .zip([Complex::new(0.6, -1.4), Complex::new(1.2, 0.6)])
        {
            assert!((y - e).norm() < 1e-6, "{y:?}");
        }
        // cs16: 0.6 → 19 660, -1.4 clamps to -32 768, 1.2 to 32 767, 0.6 → 19 660.
        let mut c = Converter::new(48_000, 48_000, SampleFormat::Cs16).unwrap();
        let v: Vec<i16> = c
            .convert(&y)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [19_660, -32_768, 32_767, 19_660]);
        assert_eq!(c.take_clips(), 2);
        // cf32 is written unclamped, the clips counted by the same rule.
        let mut c = Converter::new(48_000, 48_000, SampleFormat::Cf32).unwrap();
        let v: Vec<f32> = c
            .convert(&y)
            .chunks(4)
            .map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect();
        assert!(
            (v[0] - 0.6).abs() < 1e-6 && (v[1] + 1.4).abs() < 1e-6,
            "{v:?}"
        );
        assert!(
            (v[2] - 1.2).abs() < 1e-6 && (v[3] - 0.6).abs() < 1e-6,
            "{v:?}"
        );
        assert_eq!(c.take_clips(), 2);
        // audio, s16: the mono mix gained before its conversion, f32 unclamped.
        let mut g = gain(serde_json::json!({"db": 20.0 * (2.0f64).log10()}));
        let y = g.audio(&[0.3, -0.7], 1, 48_000);
        assert!(
            (y[0] - 0.6).abs() < 1e-6 && (y[1] + 1.4).abs() < 1e-6,
            "{y:?}"
        );
        let mut c = Converter::new(48_000, 48_000, SampleFormat::S16).unwrap();
        let v: Vec<i16> = c
            .convert_audio(&y, 1)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [19_660, -32_768]);
        assert_eq!(c.take_clips(), 1);
        let mut c = Converter::new(48_000, 48_000, SampleFormat::F32).unwrap();
        let v: Vec<f32> = c
            .convert_audio(&y, 1)
            .chunks(4)
            .map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect();
        assert!(
            (v[0] - 0.6).abs() < 1e-6 && (v[1] + 1.4).abs() < 1e-6,
            "{v:?}"
        );
        assert_eq!(c.take_clips(), 1);
    }

    /// With no gain the conversion is today's, byte for byte: a golden test per format.
    #[test]
    fn with_no_gain_the_conversion_is_unchanged_in_every_format() {
        let x = [Complex::new(0.3, -0.7), Complex::new(0.6, 0.3)];
        let v: Vec<i16> = conv(SampleFormat::Cs16, &x)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [9_830, -22_937, 19_660, 9_830]);
        assert_eq!(conv(SampleFormat::Cu8, &x), [166, 38, 204, 166]);
        let v: Vec<i8> = conv(SampleFormat::Cs8, &x)
            .iter()
            .map(|&b| b as i8)
            .collect();
        assert_eq!(v, [38, -89, 76, 38]);
        let v: Vec<f32> = conv(SampleFormat::Cf32, &x)
            .chunks(4)
            .map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect();
        assert_eq!(v, [0.3, -0.7, 0.6, 0.3]);
        let v: Vec<i16> = Converter::new(48_000, 48_000, SampleFormat::S16)
            .unwrap()
            .convert_audio(&[0.3, -0.7, 0.6, 0.3], 1)
            .chunks(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(v, [9_830, -22_937, 19_660, 9_830]);
        let v: Vec<f32> = Converter::new(48_000, 48_000, SampleFormat::F32)
            .unwrap()
            .convert_audio(&[0.3, -0.7, 0.6, 0.3], 1)
            .chunks(4)
            .map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect();
        assert_eq!(v, [0.3, -0.7, 0.6, 0.3]);
    }

    /// An AGC steps its gain as a one-pole in dB: a level step up of 30 dB is within
    /// 1 dB of the target after five attack times and not before one. A tone at -50
    /// dBFS first, its gain settled at the +20 dB that holds it at the target; the
    /// step to -20 dBFS asks for -10 dB, and the gain falls along the attack.
    #[test]
    fn an_agc_steps_its_gain_down_30_db_after_five_attack_times() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 5000}
        }));
        let quiet = || vec![Complex::new(10.0f64.powf(-2.5) as f32, 0.0); 100];
        for _ in 0..500 {
            g.iq(&quiet(), 1_000);
        }
        assert!((g.db - 20.0).abs() < 0.1, "settled: {}", g.db);
        let loud = || vec![Complex::new(0.1, 0.0); 100];
        for _ in 0..5 {
            g.iq(&loud(), 1_000);
        }
        assert!((g.db + 10.0).abs() > 1.0, "not yet within 1 dB: {}", g.db);
        for _ in 0..20 {
            g.iq(&loud(), 1_000);
        }
        assert!(
            (g.db + 10.0).abs() <= 1.0,
            "within 1 dB after five attack times: {}",
            g.db
        );
        assert_eq!(g.clipped, 0);
    }

    /// A level step down of 30 dB is within 1 dB of the target after five release
    /// times and not before one: the release path, not the attack.
    #[test]
    fn an_agc_steps_its_gain_up_30_db_after_five_release_times() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 5000, "release_ms": 500}
        }));
        let loud = || vec![Complex::new(0.1, 0.0); 100];
        for _ in 0..500 {
            g.iq(&loud(), 1_000);
        }
        assert!((g.db + 10.0).abs() < 0.1, "settled: {}", g.db);
        let quiet = || vec![Complex::new(10.0f64.powf(-2.5) as f32, 0.0); 100];
        for _ in 0..5 {
            g.iq(&quiet(), 1_000);
        }
        assert!((g.db - 20.0).abs() > 1.0, "not yet within 1 dB: {}", g.db);
        for _ in 0..20 {
            g.iq(&quiet(), 1_000);
        }
        assert!(
            (g.db - 20.0).abs() <= 1.0,
            "within 1 dB after five release times: {}",
            g.db
        );
        assert_eq!(g.clipped, 0);
    }

    /// Ten release times of silence leave the gain where it was, within 0.1 dB: noise
    /// is not raised to the target, and the first signal after a gap is not met at the
    /// ceiling.
    #[test]
    fn silence_leaves_an_agcs_gain_where_it_was() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 500}
        }));
        let tone = || vec![Complex::new(1e-3, 0.0); 100];
        for _ in 0..25 {
            g.iq(&tone(), 1_000);
        }
        let before = g.db;
        assert!((before - 30.0).abs() <= 1.0, "{before}");
        // Silence: 50 blocks, ten release times.
        for _ in 0..50 {
            g.iq(&[Complex::new(0.0, 0.0); 100], 1_000);
        }
        assert!((g.db - before).abs() <= 0.1, "{}", g.db);
        assert_eq!(g.clipped, 0);
    }

    /// The bounds hold: a tone at +10 dBFS drives the gain to -20 dB (not the -40 its
    /// level asks), and a tone at -150 dBFS — silence — leaves it within the bounds, not
    /// run to the +80 its level would ask.
    #[test]
    fn an_agcs_gain_is_held_within_its_bounds() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 500}
        }));
        let loud = || vec![Complex::new(10.0f32.sqrt(), 0.0); 100];
        for _ in 0..25 {
            g.iq(&loud(), 1_000);
        }
        assert!((g.db + 20.0).abs() <= 0.1, "{}", g.db);
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 500}
        }));
        let quiet = || vec![Complex::new(10.0f64.powf(-7.5) as f32, 0.0); 100];
        for _ in 0..50 {
            g.iq(&quiet(), 1_000);
        }
        assert!((-20.0..=80.0).contains(&g.db), "{}", g.db);
        assert!(g.db < 79.0, "run to the ceiling: {}", g.db);
    }

    /// A stereo block's span is its frames, not its interleaved values: one stereo
    /// block of 4 800 frames at 48 kHz is 100 ms, so a 100 ms attack moves 63.2% of
    /// the way in it, not the 86.5% of a block read as 200 ms.
    #[test]
    fn an_agc_tracks_a_stereo_block_by_its_frames_not_its_values() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -10.0, "attack_ms": 100, "release_ms": 100}
        }));
        g.audio(&vec![0.5f32; 9_600], 2, 48_000);
        let target = -10.0 - 10.0 * (0.5f64).log10();
        assert!(
            (g.db / target - (1.0 - (-1.0f64).exp())).abs() < 0.02,
            "63.2% of the way: {}",
            g.db
        );
    }

    /// One time constant of a step moves the gain 63.2% of the way, attack and release
    /// alike: a one-pole filter in dB is the spec.
    #[test]
    fn an_agc_moves_63_percent_of_a_step_in_one_time_constant() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 500}
        }));
        let quiet = || vec![Complex::new(10.0f64.powf(-2.5) as f32, 0.0); 500];
        let loud = || vec![Complex::new(0.1, 0.0); 500];
        for _ in 0..20 {
            g.iq(&quiet(), 1_000);
        }
        assert!((g.db - 20.0).abs() < 1e-3, "settled: {}", g.db);
        g.iq(&loud(), 1_000);
        assert!(
            (20.0 - g.db - 30.0 * (1.0 - (-1.0f64).exp())).abs() < 0.01,
            "one attack time: {}",
            g.db
        );
        for _ in 0..20 {
            g.iq(&loud(), 1_000);
        }
        assert!((g.db + 10.0).abs() < 1e-3, "settled: {}", g.db);
        g.iq(&quiet(), 1_000);
        assert!(
            (g.db + 10.0 - 30.0 * (1.0 - (-1.0f64).exp())).abs() < 0.01,
            "one release time: {}",
            g.db
        );
    }

    /// The +80 dB ceiling holds on a tone that is quiet but not silent: -115 dBFS is
    /// over the -120 silence floor, so the AGC answers it — its -30 dBFS target asks
    /// for +85 dB — and the gain is held at +80.
    #[test]
    fn an_agc_holds_its_ceiling_on_a_quiet_but_not_silent_tone() {
        let mut g = gain(serde_json::json!({
            "agc": {"target_dbfs": -30.0, "attack_ms": 500, "release_ms": 500}
        }));
        let quiet = || vec![Complex::new(10.0f64.powf(-115.0 / 20.0) as f32, 0.0); 100];
        for _ in 0..50 {
            g.iq(&quiet(), 1_000);
        }
        assert_eq!(g.db, 80.0, "held at the ceiling");
    }

    /// The gain's context note comes at most once a second, with the whole `external`
    /// object each time (the node merges a note's top-level keys only).
    #[test]
    fn the_gains_context_note_is_merged_at_most_once_a_second() {
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let n = captured.clone();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v: Value| n.lock().unwrap().push(v)));
        let notes = Arc::new(Notes {
            ctx,
            external: Mutex::new(serde_json::Map::new()),
        });
        let mut g = gain(serde_json::json!({"db": 6.0}));
        g.iq(&[Complex::new(0.5, -0.5); 480], 48_000);
        g.note(&notes);
        g.iq(&[Complex::new(0.6, -0.5); 480], 48_000);
        g.note(&notes);
        let noted = captured.lock().unwrap().clone();
        assert_eq!(noted.len(), 1, "the second note held back: {noted:?}");
        assert_eq!(noted[0]["external"]["gain"]["db"], 6.0);
        assert_eq!(noted[0]["external"]["gain"]["clipped"], 0);
        assert_eq!(
            noted[0]["external"]["gain"]["level_dbfs"],
            10.0 * 0.5f64.log10()
        );
        // Once the second is up, the next note carries the clips the converter counted
        // in the meantime (`add_clips`, one frame's worth here).
        g.noted = Some(std::time::Instant::now() - NOTE_EVERY);
        g.add_clips(480);
        g.note(&notes);
        let noted = captured.lock().unwrap().clone();
        assert_eq!(noted.len(), 2, "{noted:?}");
        assert_eq!(noted[1]["external"]["gain"]["clipped"], 480, "{noted:?}");
    }

    #[test]
    fn wav_headers_name_rate_bits_and_channels() {
        let u16_at = |h: &[u8], i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
        let u32_at = |h: &[u8], i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
        let h = wav_header(48_000, SampleFormat::S16);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32_at(&h, 4), WAV_STREAM_SIZE);
        assert_eq!(&h[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(&h, 16), 16);
        assert_eq!(
            [
                u16_at(&h, 20),
                u16_at(&h, 22),
                u16_at(&h, 32),
                u16_at(&h, 34)
            ],
            [1, 1, 2, 16]
        );
        assert_eq!([u32_at(&h, 24), u32_at(&h, 28)], [48_000, 96_000]);
        assert_eq!(&h[36..40], b"data");
        assert_eq!(u32_at(&h, 40), WAV_STREAM_SIZE);
        let h = wav_header(48_000, SampleFormat::F32);
        assert_eq!([u16_at(&h, 20), u16_at(&h, 22), u16_at(&h, 34)], [3, 1, 32]);
        let h = wav_header(2_400_000, SampleFormat::Cs16);
        assert_eq!([u16_at(&h, 20), u16_at(&h, 22), u16_at(&h, 32)], [1, 2, 4]);
        assert_eq!(u32_at(&h, 28), 9_600_000);
    }

    /// `run_row` checks file names itself, so a caller that skipped validation cannot
    /// name a path outside the run's `files` directory.
    #[test]
    fn a_file_name_that_escapes_is_refused_before_a_run() {
        let row = zeta_core::modes::parse(include_str!("../../../modes/adsb_decode.json")).unwrap();
        let Some(Decoder::Program(mut block)) = row.decoder else {
            panic!("a program row")
        };
        for bad in ["../../x", "a/b", "", "conf.", "Conf"] {
            block.files =
                serde_json::from_value(serde_json::json!([{"name": bad, "body": "x"}])).unwrap();
            let e = check_files(&block).unwrap_err();
            assert!(e.contains("not a file name"), "{bad:?}: {e}");
        }
        block.files = serde_json::from_value(serde_json::json!([
            {"name": "conf", "body": "a"},
            {"name": "conf", "body": "b"}
        ]))
        .unwrap();
        assert!(check_files(&block).unwrap_err().contains("given twice"));
        block.files = serde_json::from_value(serde_json::json!([
            {"name": "direwolf.conf", "body": "a"}
        ]))
        .unwrap();
        check_files(&block).unwrap();
    }

    #[test]
    fn args_are_substituted() {
        let row = zeta_core::modes::parse(include_str!("../../../modes/adsb_decode.json")).unwrap();
        let Some(Decoder::Program(mut block)) = row.decoder else {
            panic!("a program row")
        };
        block.args = [
            "--port=$port",
            "-r",
            "$rate_hz",
            "-f$center_hz",
            "$fifo",
            "--pcap=$packet_port",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            substitute(
                &block,
                (30_005, 30_006, 30_007, 30_008, 30_009),
                (1_090_000_000, 0),
                Some(Path::new("/run/x/input")),
                &Paths::default(),
                &std::collections::BTreeMap::new(),
            ),
            [
                "--port=30005",
                "-r",
                "2400000",
                "-f1090000000",
                "/run/x/input",
                "--pcap=30006"
            ]
        );
        assert_eq!(parser_name(Parser::Sbs), "SBS");
    }

    /// The `$opt.<name>` token the run's `options` left unresolved: the token itself,
    /// named whole, wherever it stands in the row's own text (`run_row` fails on it,
    /// the last guard before the program runs). A `$$` stands for a literal `$`, and
    /// an option the run does resolve is not unresolved.
    #[test]
    fn an_unresolved_option_token_is_named_whole() {
        use std::collections::BTreeMap;
        let none = BTreeMap::new();
        assert_eq!(unresolved_opt("--gain high", &none), None);
        assert_eq!(unresolved_opt("no options here", &none), None);
        assert_eq!(
            unresolved_opt("--gain $opt.gain", &none),
            Some("$opt.gain".into())
        );
        assert_eq!(
            unresolved_opt("x=$opt.baud_9k6!", &none),
            Some("$opt.baud_9k6".into())
        );
        // `$$` is a literal `$`, even the one before `opt.`.
        assert_eq!(unresolved_opt("$$opt.gain", &none), None);
        let mut gain = BTreeMap::new();
        gain.insert("gain".to_string(), serde_json::json!("49"));
        assert_eq!(unresolved_opt("$opt.gain", &gain), None);
    }

    #[test]
    fn substitute_fills_center_khz() {
        let row = zeta_core::modes::parse(include_str!("../../../modes/adsb_decode.json")).unwrap();
        let Some(Decoder::Program(mut block)) = row.decoder else {
            panic!("a program row")
        };
        block.args = ["$center_khz", "$center_hz"].map(String::from).to_vec();
        assert_eq!(
            substitute(
                &block,
                (0, 0, 0, 0, 0),
                (8_942_500, 0),
                None,
                &Paths::default(),
                &std::collections::BTreeMap::new(),
            ),
            ["8942.5", "8942500"]
        );
    }
}
