//! The operation set: the one control vocabulary every caller (CLI, MCP, GUI,
//! voice, a small local model) drives the node through. Strict on input
//! (unknown fields rejected, every field required, one unit per field) and
//! corrective on error (errors name the field and range and propose a value).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use num_complex::Complex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::bits::Modulation;
use crate::classify::{Band, Classification, Label, Tried};
use crate::graph::{Edge, Graph, GraphError, GraphId, Node as GraphNode, NodeId};
use crate::job::{JobRecord, JobState};
use crate::knowledge::{Allocation, Signature, nearest_of};
use crate::lease::{Decision, LeaseError};
use crate::modes::policy::{HandlerPolicy, Passed};
use crate::modes::{
    Access, Band as ModeBand, Content, DEMOD_KINDS, Decoder, DecoderKind, Demod, Family,
    LoadedMode, ModeId, ModeRegistry, ModeRow, ModeState, ProgramOption, RideStream, Rides, Role,
    Subject, is_mode_id, template,
};
use crate::node::{AfterGate, Node, NodeError, StartHandler};
use crate::port::{GainInfo, Input, InputInfo, Port, PortError, PortStats, Tuning, WorkerInfo};
use crate::ring::RingError;
use crate::stage::Readiness;
use crate::station::Station;
use crate::stream::{Frame, Payload, StreamInfo};
use crate::types::{
    Baud, Capabilities, ChannelId, Hz, JobId, Selection, SourceId, StreamId, StreamKind, Timestamp,
};

/// A band as `capture_list` narrows by: a capture matches when its own band overlaps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SignalBand {
    pub center_hz: Hz,
    pub bandwidth_hz: Hz,
}

/// One request to the node.
///
/// Variants without fields are written `Variant {}` so serde enforces
/// `deny_unknown_fields` on them too (it ignores extra keys on internally
/// tagged unit variants); the wire form is just `{"op": "..."}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub enum Op {
    /// List the sources. Each source has these fields:
    ///
    /// | Field | What it holds |
    /// |---|---|
    /// | `id`, `capabilities` | The source's id, and what it can do. `capabilities.sweep` is set when the source can sweep for itself: `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated` (the levels in dBm). It is `null` for a source that cannot sweep for itself. |
    /// | `current` | The band the source is tuned to now. |
    /// | `holders` | The rigid lease holders' job ids. |
    /// | `elastic` | The jobs that follow the capture window (see `job_start`). |
    /// | `pin` | The band `source_pin` holds the source at; `null` for none. |
    /// | `fault` | The source's unrecoverable failure; `null` when healthy. A healed fault stays until recovery has seen the jobs end, normally up to one poll after the worker's hello. A `job_start` in that hold is accepted: its job can fail, and is then relaunched under its id. |
    /// | `bank` | The channel bank the capture window's channels share: `bin_hz`, `consumers`, and `dropped`, the input blocks it dropped because it could not keep up. `null` for none. |
    /// | `gain` | The overall receive gain: `db` (`null` while automatic), `min_db`, `max_db`, `automatic` and `automatic_available`. `null` for a source without adjustable gain. |
    /// | `input` | The receive input: `current` and `options`, each a `channel` and an `antenna`. `null` for a source with one input. |
    /// | `stats` | The stream's counters since it opened; `null` for a source that keeps none. `measured_rate_hz` is the rate delivered over the last 10 s, `null` before any. `overflows` and `timeouts` count those events. `restarts` counts streams reopened because their samples ran ahead of the clock, or for an input change on another channel; an input change does not count toward the limit on restarts. `tune_gaps` counts the overflows the reader's own blocked tune caused, which are not in `overflows`. |
    /// | `depth` | The sample depth in force on a link that carries more than one: `bits`, `lossless` and `max_bandwidth_hz`, one of `capabilities.depths`. `null` for a source with one depth. |
    /// | `worker` | The child process the source runs in; `null` for a source that runs in the node. Its fields are below. |
    /// | `ring` | The IQ history: `seconds` (its size), `held_s` (held now), `run_s` (the part in the newest run) and `gaps`. `null` before the first block. A `classify` or `iq_read` span older than the ring fails `too_old`, and one across a gap in the capture fails `gap`. |
    /// | `position` | `{lat, lon, alt_m, from}` where the source knows where it is, else `null`. `from` is `status` when the source reported it, and `configured` when it came from `--source-position`. |
    /// | `sweeps` | The scans the source sweeps for by its own means. They hold no band, and are never among `holders`. Always an array, empty when none. |
    ///
    /// `worker` holds `pid`, `restarts` and `since_ns`, and these:
    /// - `transport`: how its blocks reach the node: `path` (`shm` or `pipe`), `format` and
    ///   `ring_bytes`. `null` while no worker runs, or from an older worker.
    /// - `transport_dropped`: what the worker could not hand over. That is ring pieces (2
    ///   MiB) the node had not released, or whole blocks its own pump could not take (pipe
    ///   queue full, broadcast lagging).
    /// - `attachment`: where its device is attached, `usb:<bus>-<path>@<speed>`; `null`
    ///   where it cannot tell.
    /// - `link_measure`: the figures the latest hello measured (`max_bandwidth_hz`,
    ///   `depths`), with the link speed they were measured at (`at_speed`). They are cached
    ///   for the next start (see `source_measure`).
    /// - `starting`: what a worker not yet live is doing: `what` (`measuring`), `detail`,
    ///   `step` of `of`, and `eta_ms`, the most time left. `null` otherwise.
    ///
    /// Jobs on a faulted source fail with `source ID: FAULT` as their reason. A successful
    /// tune (`source_ensure`, `job_start`) clears the fault. A channelised job's
    /// `job_context` holds `channel.path`: `bank` (with `bin_hz`), or `direct` (with
    /// `reason`, why not the bank).
    SourceList {},
    /// Check a band against the source, and tune the source when no job holds it. It takes
    /// no lease. An unheld source is tuned directly, and a later `job_start` can retune it.
    /// A held source is not retuned without `widen`: the request either fits the current
    /// band (`Tuning`) or is a `Conflict`. It runs under the lease manager's per-source
    /// gate, so it never interleaves with a job's lease-and-tune. Elastic jobs do not hold
    /// the source: a tune relaunches them on the new capture window.
    #[schemars(transform = require_widen)]
    SourceEnsure {
        source: SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        /// Jobs holding the source that can be stopped to make room (`[]` for
        /// none); see `job_start`.
        replace: Vec<JobId>,
        /// Move a held source's capture to the band, wider or shifted, when the band of
        /// every job holding it, and its pin's, lies inside the new one. The source is
        /// retuned, and each holder restarts on the new capture under its id. Every stream
        /// has a short gap; a decoder loses its state, and an external one its process. A
        /// restart that fails leaves that job `failed`, with the reason. A band that would
        /// leave a holder outside, or wider than `max_bandwidth_hz`, is a `conflict` as
        /// without it. The node goes back to the jobs' own capture at its next start.
        /// `false` unless the operator asked for the wider capture and accepts the restart.
        #[serde(default)]
        widen: bool,
    },
    /// Pin the source at a band: a rigid lease held by no job. `source_list` shows it as
    /// `pin`, never among `holders`. It is granted like a rigid `job_start`. Inside the
    /// capture window other rigid jobs hold, it is leased without a tune. Elsewhere it
    /// tunes when only elastic jobs hold the source, and they are relaunched on the new
    /// capture window. Otherwise it is a `conflict`.
    ///
    /// A pin replaces any pin the source had; a conflict keeps the old one. It is persisted
    /// in the state directory. On a restart it is restored before anything else, any job
    /// included. The result is the capture window.
    SourcePin {
        source: SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        /// Jobs holding the source that can be stopped to make room (`[]` for
        /// none); see `job_start`.
        replace: Vec<JobId>,
    },
    /// Release the source's pin (see `source_pin`). The source idles if nothing else holds
    /// it.
    SourceUnpin {
        source: SourceId,
    },
    /// Drop the source's cached rate figures, and measure its link again. The worker is
    /// ended and respawned to probe each sample depth's clean rate, as at a first start.
    /// That takes about a minute or more, and the host is busy meanwhile. While it runs,
    /// the source is faulted `measuring the link again`, and `source_list` shows
    /// `worker.starting` with the probe's steps. The new worker's hello heals the source,
    /// and relaunches what failed. The result is `ok` once the respawn is under way.
    ///
    /// The new figures govern tunes at once (`depth`). They show in `worker.link_measure`
    /// (`max_bandwidth_hz`, `depths`, `at_speed`), and are cached for the next start.
    /// `capabilities` is set once a run: the first hello of the run that differs from it
    /// replaces it, and later hellos leave it. So read `depth` and `worker.link_measure`
    /// for the figures in force.
    ///
    /// A source with no worker (a recording, a KiwiSDR, another node) is refused: `source
    /// <id> has no worker`. A source that a rigid or time-shared job (a decoder, a scan) or
    /// a pin holds is a `conflict` naming them. Elastic jobs, such as the page's spectrum,
    /// never hold it: they fail with the fault, and are relaunched at the heal.
    SourceMeasure {
        source: SourceId,
        /// Jobs holding the source that can be stopped to make room (`[]` for
        /// none); see `job_start`.
        replace: Vec<JobId>,
    },
    /// The sources that could take the band now. It takes no lease.
    /// - `free` lists, in id order, every source that covers the band and is not busy. A
    ///   source covers the band when its `tune_min_hz..=tune_max_hz` holds both edges of
    ///   the band, and its `max_bandwidth_hz` holds the width. It is not busy when it has
    ///   no rigid holder, no fault, and no pin unless the pin's band holds the whole band.
    ///   A pin admits jobs inside it. Elastic jobs never make a source busy.
    /// - `busy` lists every other source that covers the band, with why: `holders`,
    ///   `elastic`, `pin` and `fault`, as `source_list` gives them.
    ///
    /// A source that cannot cover the band is in neither list.
    SourceFree {
        center_hz: Hz,
        bandwidth_hz: Hz,
    },
    /// Set the source's overall receive gain, live. The result is the gain after the
    /// change, which `source_list` shows as `gain`. The gain is persisted in the state
    /// directory, and re-applied when the node opens.
    SourceSetGain {
        source: SourceId,
        /// The gain in dB, within `source_list`'s `gain.min_db..=max_db`; `null`
        /// turns the driver's automatic gain on (where `gain.automatic_available`).
        #[serde(deserialize_with = "crate::port::nullable_f64")]
        #[schemars(required, schema_with = "nullable_gain_db")]
        gain_db: Option<f64>,
    },
    /// Set which receive channel and antenna port the source listens on, live: one of
    /// `source_list`'s `input.options`. `input` is `null` for a source with no choice.
    /// Every job on the source hears the new input after a short gap; none is restarted.
    /// The input is persisted, and re-applied when the node opens.
    SourceSetInput {
        source: SourceId,
        /// The receive channel, counted from 0.
        channel: u16,
        /// The antenna port on that channel, under the driver's name for it.
        antenna: String,
    },
    /// Narrow a held source's capture window to the jobs holding it. The source is retuned
    /// to its narrowest rate that holds the band bounding every holder and its pin. Each
    /// holder restarts on that capture window under its id, as after a `source_ensure` with
    /// `widen`. Every stream has the same short gap, and each decoder loses its state.
    ///
    /// It is the way back from a widened capture window, and less work for the host. When
    /// the source already runs at that capture window, nothing restarts. A source nothing
    /// holds is refused. A source under a scan that does not give way is a `conflict`. The
    /// result is the capture window.
    SourceFit {
        source: SourceId,
    },
    /// Set how the source's capture window is chosen when a rigid job, or a set, tunes the
    /// free source.
    /// - `fit`, the default, takes the narrowest rate that holds the job's or the set's
    ///   bounding band. It costs the least CPU and memory.
    /// - `widest` takes the source's whole `max_bandwidth_hz` about the same centre. The
    ///   page can then zoom out to the radio's full instantaneous width beside the running
    ///   jobs. A later job megahertz away, and a wider view, fit beside it without a retune
    ///   or a restart. The source then runs at its full rate all the time. That costs CPU
    ///   (the channel bank) and memory (the IQ history) in proportion.
    ///
    /// It never moves a capture window that jobs hold; `source_ensure` with `widen` does
    /// that. It applies from the next tune of the free source for a job, a restart's resume
    /// included. So stop and start the set, or restart the node. An elastic job, a pin,
    /// `source_ensure` and a scan's steps tune to their own band, whatever it says. It is
    /// persisted in the state directory, and `source_list` shows it as `capture_policy`.
    SourceSetCapture {
        source: SourceId,
        policy: crate::types::CapturePolicy,
    },
    #[schemars(transform = require_the_look)]
    JobStart {
        /// The job kind: a built-in kind or a mode's id. It is always sent, with
        /// `handler` and `beside` too.
        kind: JobKind,
        source: SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        /// FM peak deviation in Hz (100..=75000) for `fm_demod` and
        /// `wfm_demod`; `null` is the kind's default (5000 for `fm_demod`,
        /// 75000 for `wfm_demod`). Any other kind must pass `null`.
        #[serde(deserialize_with = "nullable_u64")]
        #[schemars(required, schema_with = "nullable_hz_u64")]
        deviation_hz: Option<u64>,
        /// Sideband for `ssb_demod` and for a program row its `ssb` demodulator
        /// runs: `usb` or `lsb`. `null` is the kind's default (`usb` for
        /// `ssb_demod`) or, for a program row, the handler chosen for the start
        /// (its own when it runs one); a start naming one on a handler whose
        /// demodulator is not `ssb` is refused naming the handler, as any other
        /// kind is. A program row's job needs a band at least twice its
        /// handler's `audio_bandwidth_hz` wide (the centre is the suppressed
        /// carrier, so the band holds both sidebands).
        #[serde(deserialize_with = "nullable_sideband")]
        #[schemars(required, schema_with = "nullable_sideband_schema")]
        sideband: Option<Sideband>,
        /// `scan` only: the samples taken at each step, ms (1..=5000); `null` is the
        /// node's (20 unless `--scan-dwell-ms` says otherwise). Never under four FFT
        /// frames, and never more than the source's ring holds: `job_context.scan`
        /// gives the `dwell_ms` in force and `dwell_ms_asked` when that differs. A long
        /// look sees a faint steady signal; any other kind must pass `null`.
        #[serde(default, deserialize_with = "nullable_u64")]
        #[schemars(required, schema_with = "nullable_dwell_ms")]
        dwell_ms: Option<u64>,
        /// `scan` only: each published row is the mean power of that step's last
        /// `average` sweeps (1..=64), counted per grid (an even step with the even
        /// sweeps of its centre); each row's `sweeps` says how many so far. `null`
        /// is one. Many quick looks averaged lower the noise ripple as one long dwell
        /// does while each step is still revisited every sweep; any other kind must
        /// pass `null`. Both change on a running scan through `graph_put` (the `fft`
        /// node's `dwell_ms` and `average`).
        #[serde(default, deserialize_with = "nullable_u32")]
        #[schemars(required, schema_with = "nullable_average")]
        average: Option<u32>,
        /// `scan` only: the sample depth the source's link runs at for the scan, one of
        /// `source_list`'s `capabilities.depths[].bits`. `null` is the source's own
        /// (`depth`). The scan holds the source at it and steps at its `max_bandwidth_hz`,
        /// and puts the source's own depth back when it ends. A lossy depth (8 bits on a
        /// B210) sweeps faster. But a weak signal beside a strong one in the same capture
        /// is lost in its quantisation noise. So it is for a coarse survey of occupancy:
        /// never for faint signals, and never the default. Such a scan (a lossy depth, or
        /// one other than the source's in force) changes what every holder gets. So it does
        /// not give way as a stepped scan does. It is its source's sole holder, a conflict
        /// naming any other holder, and a job started while it runs is one naming it.
        /// `job_context.scan.bits` and each row's `bits` say the depth in force. Changes on
        /// a running scan through `graph_put` (the `fft` node's `bits`). Any other kind
        /// must pass `null`.
        #[serde(default, deserialize_with = "nullable_u8")]
        #[schemars(required, schema_with = "nullable_bits")]
        bits: Option<u8>,
        /// `scan` only: how the span is swept.
        /// - `stepped`: the node tunes the source's capture across it, under a time-shared
        ///   lease that gives way to any other request. The scan then waits
        ///   (`job_context.scan.waiting`).
        /// - `source`: the source sweeps it for itself (a span inside `source_list`'s
        ///   `capabilities.sweep`), taking no lease. So it runs beside the demodulators on
        ///   the source. A refusal is the start's error, and `bits` or a non-empty
        ///   `replace` with it is refused.
        /// - `null` lets the node choose. It takes the source's own sweep when the span is
        ///   inside it, no `bits` is asked and the source accepts; else stepped.
        ///   `job_context.scan.fallback` says why the source refused. With the source's
        ///   capture held, that is the usual `conflict`, the reason among its options.
        ///
        /// `replace` stops its holders only when the scan steps: a sweep the source grants
        /// leaves them running. `job_context.scan.method` says which runs. Changes on a
        /// running scan through `graph_put` (the `fft` node's `method`). Any other kind
        /// must pass `null`.
        #[serde(default, deserialize_with = "nullable_scan_method")]
        #[schemars(required, schema_with = "nullable_method")]
        method: Option<ScanMethod>,
        /// `scan` only: the bin width asked of a source that sweeps for itself, Hz
        /// (1..=1000000; the source gives the nearest it can); `null` is 6000 or the
        /// source's finest, whichever is coarser. Refused with `method: "stepped"` or
        /// a `bits`.
        /// Changes on a running scan through `graph_put` (the `fft` node's `bin_hz`), or
        /// with a new span through `job_retune` on a scan the source sweeps.
        /// Any other kind must pass `null`.
        #[serde(default, deserialize_with = "nullable_u64")]
        #[schemars(required, schema_with = "nullable_bin_hz")]
        bin_hz: Option<u64>,
        /// A mode whose row lists `voices` only (`modes_list`; a DMR row's two time
        /// slots): what the job's main audio stream carries, the one the play button, the
        /// mix and a plain `job_attach` read. `first_active`: the call that started first,
        /// until it ends (a call that began while another held the stream never joins it).
        /// `follow`: the call that started first; when it ends and another is still going,
        /// that one, from that moment. `all`: every call, mixed. `null` is `first_active`.
        /// Each voice is also on its own stream whatever the policy. The job's record keeps
        /// it (`audio_policy`), so a restart or a retune resumes it. On any other kind a
        /// policy is refused, `audio_policy: <kind> has one voice`.
        #[serde(default, deserialize_with = "nullable_audio_policy")]
        #[schemars(required, schema_with = "nullable_audio_policy_schema")]
        audio_policy: Option<AudioPolicy>,
        /// A mode whose row levels its vocoder speech only (`modes_list`'s `speech_level`:
        /// `dmr_decode`, `p25_decode`, `m17_decode`): `auto` steers the decoded speech to
        /// the row's target level, `off` plays it as the vocoder made it. `null` (or left
        /// out) is the row's `speech_level`. The job's record keeps what was asked
        /// (`speech_level`), so a restart or a retune resumes it. On any other kind it is
        /// refused, `speech_level: <kind> has no vocoder speech`.
        // Left out when `null`, so a node or a CLI of this build can still start a job
        // on an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(required, schema_with = "nullable_speech_level_schema")]
        speech_level: Option<Levelling>,
        /// `identify` only: what each tried row's `identify.dwell_ms` is multiplied by
        /// (1..=6), for a signal whose frames come only now and then. No row then waits
        /// over 60000 ms, unless its own `dwell_ms` is already longer: it then gets its
        /// own, unscaled. `null` is 1, each row's own dwell. A watch passes 1, 3 and 6 on
        /// its first, second and later tries of one signal. Any other kind must pass
        /// `null`.
        // Left out when `null`, so a node or a CLI of this build can still start a job
        // on an older node, which refuses a field it does not know.
        #[serde(
            default,
            deserialize_with = "nullable_u32",
            skip_serializing_if = "Option::is_none"
        )]
        #[schemars(required, schema_with = "nullable_dwell_scale")]
        dwell_scale: Option<u32>,
        /// `spectrum` only (`false` for any other kind): the job follows the
        /// source's capture instead of holding it. It never conflicts, never
        /// retunes a held source (its `tuning` is the capture it joins), is
        /// relaunched under the same id on every retune, and is stopped by a scan
        /// on its source.
        elastic: bool,
        /// Jobs holding a rigid lease on `source` that can be stopped to make room
        /// (`[]` for none). Under the source's gate each is checked (`unknown`, or
        /// `other` "job <id> does not hold source <src>", nothing stopped) and
        /// stopped as by `job_stop` right before the request, so nothing can take
        /// the radio in between. A conflict with a holder not named leaves them
        /// stopped and names the rest.
        replace: Vec<JobId>,
        /// A mode row's kind only: the handler to run, one of the mode's `handlers`
        /// (`modes_list`); `null` (or left out) takes the handler policy's choice
        /// (`handler_policy_get`). One that is not `ready` is refused with its reason
        /// (`<mode>: handler <id> is unavailable: <reason>`), the policy not consulted;
        /// an id the mode lacks is `unknown`. The job's record keeps the handler that
        /// runs (`handler`) and whether it was named (`handler_named`); every event
        /// carries `handler`. On a restart or a retune a named handler that is no
        /// longer ready fails the job with the reason; a chosen one is chosen again by
        /// the policy, its context noting `handler: {was, now, why}`. The same mode on
        /// the same band with another handler is not a repeat. Any other kind is
        /// refused a handler (`<kind> has no handlers`).
        // Left out when `null`, so a node or a CLI of this build can still start a job
        // on an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handler: Option<String>,
        /// A mode row's kind only: the stream kinds the job must output, among `event`,
        /// `packet`, `audio` and `artefact`, never a copy of `outputs` (`["packet"]` for
        /// a job to capture; `["artefact"]` for a program row that stores the files it
        /// writes); the policy passes over a handler without them, ahead of its
        /// ranking. No handler left is `no_handler`, naming each and why it was passed
        /// over. `[]` (or left out) for none; any other kind is refused one (`<kind> has
        /// no handlers`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        needs: Vec<StreamKind>,
        /// Options a program row's `decoder.options` declares, set for the start (each
        /// an argument or a file body takes as `$opt.<name>`), the handler's defaults
        /// for the ones left out. `{}` or `null` (or left out) for none; a kind whose
        /// chosen handler declares none is refused one.
        #[serde(
            default,
            deserialize_with = "nullable_options",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        #[schemars(required, schema_with = "nullable_options_schema")]
        options: BTreeMap<String, serde_json::Value>,
        /// Send to: start another handler of a running decoder's mode on its band, beside
        /// it, disturbing nothing. `null`, or left out, for an ordinary start. The start
        /// must match the named job, else it is refused:
        /// - `kind`, `source`, `center_hz` and `bandwidth_hz` must be the named job's (its
        ///   record's `tuning`). `deviation_hz` and `sideband` must be `null`, and
        ///   `elastic` `false`. Else it is `beside job <id>: <field> is <asked>, the job's
        ///   is <its>`.
        /// - `replace` must be `[]` (`beside: replace must be empty (Send to stops
        ///   nothing)`).
        /// - `handler` must be named: `beside needs a handler: one of <the ready handlers
        ///   the group does not run>`, or, when the group runs them all, `the group
        ///   already runs <them>` — with `; name one with another option value for a
        ///   second sibling` only when the mode's program declares options (only then
        ///   is there another value to name).
        /// - A handler a running member of the group already runs, with the start's
        ///   resolved options, is a `duplicate` naming that member (`handler <h> already
        ///   runs beside job <id> as job <member>`). Another option value is a second
        ///   sibling. So is one a job outside the group runs on the band.
        ///
        /// An unknown job is `unknown`, and one that is not running is `job <id> is
        /// <state>`. These are `job <id> cannot be sent from: <why>`: an attached job, one
        /// a watch or an identify runs, an elastic one, a replay, and one of no mode row.
        ///
        /// The start tunes nothing. The two share a group, the record field `group`: the
        /// named job's when it has one, else its own id. That id is then written on the
        /// named job once the sibling runs; a start that fails writes nothing. `job_stop`
        /// stops one member.
        // Left out when `null`, so a node or a CLI of this build can still start a job
        // on an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(schema_with = "crate::types::nullable::<JobId>")]
        beside: Option<JobId>,
        /// `choose` only (`null`, or left out, for any other kind): how far the job
        /// climbs and what it does with its answer (see [`ChooseParams`]); `null` is
        /// every member's default. A `choose` takes no lease and stops nothing, so
        /// `replace` must be `[]` and `beside` `null`.
        // Left out when `null`, so a node or a CLI of this build can still start a job
        // on an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(required, schema_with = "crate::types::nullable::<ChooseParams>")]
        choose: Option<ChooseParams>,
    },
    /// Attach a job of an attachable `kind` to the running job `job`: `transcribe`,
    /// `packets`, or a decoder row that rides a demodulator's IQ. A decoder row can also
    /// ride a job's packets.
    ///
    /// It reads one of that job's output streams instead of the radio, and holds no
    /// lease. It copies the job's
    /// `source` and `tuning`, and records the job as its `input`. It follows its input
    /// through a `job_retune` or a `graph_put` restart. Once the input runs again, it is
    /// relaunched under its own id on the input's new stream, or is `failed` with the
    /// reason. It ends `stopped` when the input job stops, or fails for its own reason.
    ///
    /// `transcribe` reads the audio of a job whose kind emits audio: the voice
    /// demodulators, and any mode row whose `outputs` lists `audio`. With several audio
    /// outputs, it reads the last in graph order; audio passed between two of the row's
    /// stages does not count. On a node restart it resumes after its input. It is `failed`
    /// with `input job <id> not running` when the input does not run.
    ///
    /// `packets` captures the frames of a decoder job whose row's `outputs` lists `packet`
    /// (`aprs_decode`, a frame row). It writes them into a pcapng file that Wireshark
    /// opens, one packet per decoded frame:
    /// - the link type is `ax25_kiss` for APRS, and `user0` for a frame row;
    /// - each packet is stamped with the frame's start;
    /// - its comment is `job=<decoder job> handler=<its handler> source=<id>
    ///   freq_hz=<centre>`, with no `handler=` for a kind of no mode row.
    ///
    /// The job's context names the file as `capture`, with `packets` and `bytes` so far.
    /// `packets_list` lists it with its `handler`. Fetch it at `GET /captures/<id>.pcapng`,
    /// also while it is written. A retune of the input closes the file, and opens a fresh
    /// one at the new centre. `language` is ignored, and `stream` must be `null` (`packets
    /// reads the job's packet stream: pass stream null`).
    ///
    /// A `packets` attach is refused, and nothing started, for:
    /// - a job with no packet stream: `job <id> has no packet stream: its kind's outputs
    ///   list no packet (modes_list)`. When another handler of its mode gives packets, it
    ///   reads `...: handler <id> outputs none (<other> does)`: start that one with `needs:
    ///   ["packet"]`.
    /// - an attached job: `packets: job <id> is an attached job: attach to its input
    ///   <input>`;
    /// - a job whose row cannot be read now, say after a modes reload: `packets: <kind> has
    ///   no readable mode row: its access cannot be checked`;
    /// - a row with `access: restricted`: `packets: <row> is restricted: its capture waits
    ///   on access control`;
    /// - a job already captured: `job <id> is already captured by <packets job>`.
    ///
    /// A row can be edited to restricted, or made unreadable, after the attach (and a modes
    /// reload). That ends a running capture at its next relaunch: the input's retune, graph
    /// put or heal. The `packets` job is then `failed` with the same reason, and its input
    /// runs on. A capture of a restricted row is never served: it answers `404`, as an
    /// unknown id does. A capture does not resume across a node restart. It is listed
    /// `stopped` with the note `packet capture does not resume: attach again`, and its file
    /// is kept.
    ///
    /// A rider of a job's IQ is a decoder row whose `rides.with` names the job's
    /// demodulator. For example, `rds_decode` on a `wfm_demod`, or on a variant row of it.
    /// `modes_list` gives each row's `rides`. A rider runs the row's own in-process graph
    /// on the IQ that the demodulator's channel already cuts. That is the stream leaving
    /// the root `channel` node of the job's graph, at the job's centre, width and channel
    /// rate.
    ///
    /// Its record has the row's id as its kind, the job as its `input`, and the row's own
    /// `handler` (`builtin`). Its events are the row's, and the demodulator's audio is
    /// untouched.
    ///
    /// A row that rides IQ can also be started by hand, as its own job. A rider of a job's
    /// packets cannot. Its `rides.with` names the job's mode (a mode id) and its
    /// `rides.stream` is `packet`; its decoder is `{"kind": "packets", "parser": <name>}`,
    /// run in process. Such a rider reads the job's packet stream, so the job must run a
    /// handler that gives packets; else the attach is `job <id> runs handler <h>, which
    /// gives no packets`.
    ///
    /// It can read a packet stream of a job that is itself attached too (a packet rider of
    /// an IQ rider). A `job_start` of such a row is refused, naming `job_attach`:
    /// it has no band or stream of its own. Its record is the row's id, the job its
    /// `input`, its own `handler` (`builtin`), and its own `access` goes on its events.
    ///
    /// A retune of the job, or a capture change that relaunches it, relaunches the rider
    /// under its id on the new channel or packet stream. The jobs attached to the rider
    /// follow after it, each on its parent's new stream. It runs at the new rate when the
    /// width changed.
    ///
    /// A stop of the job ends the rider `stopped`, and it resumes after the job on a node
    /// restart. A rider never stops, retunes or replaces its job. A rider slower than the
    /// job loses the frames it could not read in time: a gap, not a reset. The count is in
    /// its context as `stream_in.lagged_frames`.
    ///
    /// A row's handler files (an external program) never ride: started as its own job, they
    /// run as before. `language` is ignored, and `stream` must be `null` (`<row> reads the
    /// job's channel IQ: pass stream null`, or `<row> reads the job's packets: pass stream
    /// null` for a packet rider). An IQ rider is refused, nothing started, as `<row>
    /// cannot ride on job <id>: ...` when:
    /// - the row is not ready: `mode <row> is <state>: <reason>`;
    /// - the job runs a kind it does not ride with: `it rides with <kinds>, and the job
    ///   runs <kind>`;
    /// - the job's band is under the row's `min_hz`: `it needs a band of at least <min> Hz,
    ///   and the job's is <bw> Hz`;
    /// - a running job of the row already rides on it: `<row> job <id> already rides on
    ///   it`;
    /// - the job's graph has no root channel, as an operator's graph can: `its graph has no
    ///   root channel node`;
    /// - its root channel gives no output rate: `its root channel node gives no
    ///   out_rate_hz`;
    /// - its channel is between runs: `it has no channel stream now`. Attach again once it
    ///   runs.
    /// - the job is not running.
    ///
    /// A relaunch ends an IQ rider `failed`, with the same words, after a retune under the
    /// row's `min_hz`. So do a graph put without a root channel, and the row no longer
    /// ready. So does a row that no longer rides: `mode <row> no longer rides with a
    /// demodulator` (or `with a job's packets`), when its `rides` was dropped or its file
    /// removed.
    #[schemars(transform = require_attach_stream)]
    JobAttach {
        kind: JobKind,
        job: JobId,
        /// BCP-47 language code of the speech (`en`, `de`, `pt-BR`); `null` is `en`.
        #[serde(deserialize_with = "nullable_string_value")]
        #[schemars(required, schema_with = "nullable_language")]
        language: Option<String>,
        /// The voice of `job` to read, one of its row's `voices` (`modes_list`): a DMR
        /// job's `slot1` or `slot2`. `null` reads the job's main audio stream, as above.
        /// A role the job does not have is refused, `stream: <job> has no voice <role>
        /// (it has: slot1, slot2)`, or `stream: <job> has one voice` when it has none.
        /// The attached job's record keeps it (`stream`), each of its `transcript` events
        /// and `transcripts.log` lines carries it, and a relaunch reads the same voice.
        #[serde(default, deserialize_with = "nullable_string_value")]
        #[schemars(required, schema_with = "nullable_voice_schema")]
        stream: Option<String>,
        /// `kind: service` only: the multiplex's service to decode, its `id` (a number)
        /// or its `name` (a string), from the job's `context.ts.services`; else `null`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(schema_with = "nullable_service")]
        service: Option<ServiceSelector>,
        /// `kind: service` only: `{width, rate, pipeline}` of its picture; `null` is 640
        /// pixels wide, its rate and row the node's. A `rate` given is held; `null` is the
        /// full rate, stepped down when the host cannot keep it. `pipeline` names a row of
        /// the decoder's `av` file (`handlers/ffmpeg.json`, or an operator's), held to it;
        /// one that is not a row is refused, `unknown picture.pipeline "<name>"; known:
        /// jpeg, ...`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(schema_with = "nullable_picture")]
        picture: Option<ServicePicture>,
        /// `kind: service` only: the audio track's `language`, or `off`; `null` is the
        /// first track.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(schema_with = "nullable_sound")]
        sound: Option<String>,
    },
    /// Retune a running job on the radio to a new band, under the same id. Under the
    /// source's gate, its lease moves to `center_hz`/`bandwidth_hz`:
    /// - inside the current capture window it is granted without a tune, whether or not
    ///   another rigid job's band overlaps it;
    /// - outside it, the source is tuned when no other rigid job or pin holds it;
    /// - otherwise it is a `conflict` naming the holders, and the job is left as it was.
    ///
    /// The job's graph is then expanded again for the new band at the capture window's
    /// rate. The job is relaunched, and `tuning` updated. The result is the job's id, as
    /// `job_start` answers.
    ///
    /// It applies to a `running` job the node expanded and can re-expand: the four
    /// demodulators, the decoders, `measure`, `passthrough` and the mode rows. It is
    /// refused, naming the kind, for:
    /// - a stepped `scan`; a `scan` its source sweeps is re-aimed (below);
    /// - `watch`, `identify`, `spectrum` (elastic or rigid), and `mix` (it has no band);
    /// - a `graph_start` job, which runs on no radio;
    /// - `transcribe`, which is attached: retune its input;
    /// - a job whose graph an operator `graph_put` replaced. It launches as stored: put a
    ///   new graph, or start a new job.
    ///
    /// A job a controller started (its `owner`: a watch's identify run or its trial) is
    /// refused naming the owner: `job <id> is run by <kind> <owner>: stop that job, or
    /// start a new one`. Once the owner has ended, it reads `job <id> was started by <kind>
    /// <owner>, which is not running: stop it, or start a new job`. A `replace` naming such
    /// a job while its owner runs is refused as `job <id> is run by <kind> <owner>: stop
    /// that job`. A job that is not running is `job <id> is <state>`; an unknown id is
    /// `unknown`.
    ///
    /// A job of a Send to group (its `group`, from `job_start` with `beside`) moves with
    /// the whole group, when another member is running. That is one lease move under the
    /// source's gate:
    /// - Every member's handler is settled first. A member whose named handler is no longer
    ///   ready refuses the retune, naming it: `job <id>, a member of the retuned job's
    ///   group: <reason>`. Nothing moves.
    /// - Every member's lease moves to the band together, with one tune at most. A
    ///   `conflict` names only the holders outside the group, and every lease is put back.
    /// - Each member is relaunched on the band, the job named first.
    ///
    /// A member whose relaunch fails is `failed` with its reason, and the others run on. A
    /// relaunch never puts two members on one handler. Each member's attached jobs follow
    /// it. A `replace` naming a member is refused: `replace names job <id>, a member of the
    /// retuned job's group`. So is a group with a member whose graph an operator
    /// `graph_put` replaced. The result is the id of the job named.
    ///
    /// A `scan` its source sweeps for itself (`job_context.scan.method` `source`) is
    /// re-aimed instead, not restarted. Under the source's gate, the source's running sweep
    /// moves to the new span, without ending it. It moves on what it already holds: the
    /// Kiwi's open waterfall socket. `bin_hz` (`--bin-hz`) asks the source for a new bin
    /// width with it; `null` keeps the scan's. The job keeps its id, its event stream and
    /// its sweep claim.
    ///
    /// `tuning` and `job_context.scan` follow the source's new plan (`steps`, `step_hz`,
    /// `bin_hz`, `alternate`; `timing` is kept). The rows of the old span are gone, and the
    /// averages start afresh: each row's `sweeps` counts from 1.
    ///
    /// A source that cannot re-aim has its sweep ended, and a new one asked for under the
    /// same id. A span the source's `capabilities.sweep` does not hold is refused naming
    /// its range, and the scan runs on as it was. A non-empty `replace` is refused
    /// (`replace applies to a stepped scan`), as the sweep takes no lease. `bin_hz` is
    /// refused on any other job. A stepped scan is `scan is not retunable`: stop it and
    /// start a new one.
    #[schemars(transform = require_retune_bin_hz)]
    JobRetune {
        job: JobId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        /// A `scan` its source sweeps for itself only: the bin width asked of the source
        /// for the new span, Hz (1..=1000000; the source gives the nearest it can);
        /// `null` keeps the one the scan asked for. Any other job must pass `null`.
        #[serde(default, deserialize_with = "nullable_u64")]
        #[schemars(required, schema_with = "nullable_retune_bin_hz")]
        bin_hz: Option<u64>,
        replace: Vec<JobId>,
    },
    /// Start a mix: a job that sums the audio of every other job with an audio output on
    /// `sources`, and plays it as one stream. So whatever is talking is heard. It takes no
    /// lease, tunes nothing and blocks no job: its record's source is `node`, and its band
    /// is 0. Jobs started or stopped later join and leave by themselves, within a second.
    ///
    /// It outputs `audio` and `event` streams. Each change of who is talking publishes
    /// `{"protocol": "mix", "active": [{"job", "source", "center_hz"}], "t_ns",
    /// "summary"}`, with a hangover after a channel falls silent. Attached jobs, a
    /// `watch`'s or `identify`'s own jobs and other mixes are not mixed. Nor are jobs
    /// centred on a plan channel that carries no voice (UHF CB ch22 and ch23).
    ///
    /// With a mix of the same set of sources already running, the result is its id. `null`
    /// matches only `null`, so a list naming every source is another mix. A mix runs until
    /// stopped, and a node restart resumes it after the jobs it mixes.
    MixStart {
        /// Ids from `source_list`; `null` for every source of the node.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Vec<SourceId>>")]
        sources: Option<Vec<SourceId>>,
    },
    /// Set the node's station: its position, region and antennas, persisted in
    /// `station.json`. It is a node-level record, set once: where the node listens from.
    /// The ACMA provider's distance and reach, `sink_sondehub`'s defaults and the page's
    /// home read it. The result is the station as stored.
    ///
    /// `antennas` is `null` for the defaults: a 0-30 MHz dipole and a 30 MHz-6 GHz discone,
    /// both 5 m up. An antenna is `{id, kind, min_hz, max_hz, height_m, azimuth_deg,
    /// elevation_deg}`. `kind` is one of `discone`, `dipole`, `skyloop`, `vertical`,
    /// `yagi`, `dish` and `other`. The two angles are `null` for an omnidirectional
    /// antenna.
    ///
    /// Values are checked before anything is written: `lat` -90..=90, `lon` -180..=180,
    /// each antenna's `min_hz` < `max_hz`, `azimuth_deg` 0..360, `elevation_deg` 0..=90,
    /// and unique ids. A bad value is refused naming the field (`lat`,
    /// `antennas[<i>].<field>`), with nothing written.
    StationSet {
        lat: f64,
        lon: f64,
        alt_m: f64,
        /// A free-text region code such as `AU`.
        region: String,
        /// The antennas; `null` for the defaults.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<Vec<crate::station::Antenna>>"
        )]
        antennas: Option<Vec<crate::station::Antenna>>,
    },
    /// The station, or `null` when none is set.
    StationGet {},
    /// Forget the station (`station.json` is removed).
    StationClear {},
    /// The stored captures in the node's burst store, written by `capture` jobs, newest
    /// first. Each record has `id`, `source`, `center_hz`, `bandwidth_hz`,
    /// `sample_rate_hz`, `start_ns`, `end_ns`, `bytes`, `features`, `signal`, `job`,
    /// `watch`, `allocations`, `pinned`, and the two paths on the node's host. `features`
    /// is the window's layer-1 record. The record's `signal` is the signal as a watch
    /// detected it, else `null`.
    ///
    /// The request's `signal` (`{center_hz, bandwidth_hz}`) narrows the list to the
    /// captures whose band overlaps that band; `null` lists every capture.
    CaptureList {
        /// The band to narrow to; `null` for every capture.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<SignalBand>")]
        signal: Option<SignalBand>,
    },
    /// One stored capture's record, and its SigMF `meta` (the `.sigmf-meta` as written). An
    /// unknown `capture` is an `unknown` error (`field: "capture"`, `known` the store's
    /// ids): take ids from `capture_list`, never invent them.
    CaptureShow {
        /// An id from `capture_list`.
        capture: String,
    },
    /// Run the classifiers over a stored capture's whole window, as `classify` does over
    /// the ring. The record's stored `allocations` take part. The answer is `{labels,
    /// tried, allocations, origins}`. `origins` is `origin_lookup`'s answer for the
    /// capture's band and source, scored on the measured layer-1 label. A hand `capture`
    /// job's `job_context.capture.classified` carries the same.
    CaptureClassify {
        /// An id from `capture_list`.
        capture: String,
    },
    /// Delete a stored capture and its files. A pinned capture is refused: `capture <id> is
    /// pinned`.
    CaptureDelete {
        /// An id from `capture_list`.
        capture: String,
    },
    /// Pin a stored capture: it is never expired nor deleted until `capture_unpin`, and
    /// pinning it again changes nothing. The answer is `capture_show`'s.
    ///
    /// With `--bursts-dir`, the node keeps unpinned samples in that directory. The pin
    /// moves them into the state directory first, so the capture outlives a reboot. It
    /// answers once the record says so. A failed move leaves the capture unpinned, and
    /// answers the error.
    CapturePin {
        /// An id from `capture_list`.
        capture: String,
    },
    /// Unpin a stored capture: it expires with the rest again, under `--bursts-keep-mb`
    /// and `--bursts-keep-days`. Its samples stay where they are (the record's `store`).
    /// Unpinning an unpinned capture changes nothing. The answer is `capture_show`'s.
    CaptureUnpin {
        /// An id from `capture_list`.
        capture: String,
    },
    /// The packet files that `packets` jobs wrote (`job_attach` with `kind: packets`),
    /// newest first. Each record has `id`, `job` (the decoder job captured), `source`,
    /// `center_hz`, `link_type` and `mode` (its row). It also has `access`, `created_ns`,
    /// `last_ns` (its last packet), `bytes`, `packets`, and `writing` while a job appends
    /// to it.
    ///
    /// A file is a pcapng that Wireshark opens, one packet per decoded frame. `link_type`
    /// is `ax25_kiss` for APRS, and `user0` for a frame row. Each packet is stamped with
    /// its frame's start, and commented `job=<decoder job> source=<id> freq_hz=<centre>`. A
    /// mode row's job adds `handler=<its handler>` after the job.
    ///
    /// Fetch one with the bearer at `GET /captures/<id>.pcapng`
    /// (`application/vnd.tcpdump.pcap`), also while it is written (`writing: true`). The
    /// download holds every whole packet so far. A file rolls to a fresh id at 256 MiB: it
    /// is closed, and a fresh one opened, as on a retune of the decoder.
    ///
    /// The store keeps 4 GiB of packet files, a fixed budget of its own, apart from
    /// `capture_list`'s; `--bursts-keep-mb` does not change it. The closed files written
    /// longest ago go first. Then any not written to for the burst store's `keep_days` go:
    /// `--bursts-keep-days`, 7 by default, each aged by its last packet. One being written
    /// is never expired.
    ///
    /// A capture does not resume across a node restart. Its file is kept and listed,
    /// closed, and the `packets` job is listed `stopped` with the note `packet capture does
    /// not resume: attach again`. Attach again to go on.
    PacketsList {},
    /// Delete a packet capture and its file. One being written is refused: `capture <id> is
    /// being written by job <packets job>: stop the packets job first`. An unknown id is
    /// `unknown`, with the ids the store holds.
    PacketsDelete {
        /// An id from `packets_list`.
        capture: String,
    },
    /// The artefacts the node's jobs stored (`artefacts/`), in the order they were
    /// stored. Each is a file a program row wrote under its run's output directory,
    /// kept once it settled (the row's `decoder.artefacts`). Each record has `id`,
    /// `job` (the decoder job), `mode` (the row) and `handler` (the handler that
    /// ran). It also has `center_hz` and `file`, the program's own name for the file
    /// (`picture.png`, `MSU-MR/MSU-MR-1.png`). And `media_type`, `time_ns`, `bytes`
    /// and `access`.
    ///
    /// Delete one with `artefacts_delete`. The store keeps its own byte budget
    /// (`--artefacts-keep-bytes`, 1 GiB by default) and the burst store's `keep_days`;
    /// the longest-stored records go first. A restricted row stores no artefacts: its
    /// files stay in the run directory until it is dropped.
    ArtefactsList {},
    /// Delete an artefact and its file. An unknown id is `unknown`, with the ids the
    /// store holds.
    ArtefactsDelete {
        /// An id from `artefacts_list`.
        artefact: String,
    },
    /// The learned signatures (`state_dir/signatures`), newest first, narrowed to `state`:
    /// `proposed`, `accepted`, `rejected`, `superseded`, or `null` for all. Each record has
    /// these fields:
    /// - `id`, `name` and `state`;
    /// - the waveform: `min_hz`, `max_hz`, `bandwidth_hz`, `modulation`, `order`,
    ///   `symbol_rate_baud`, `tone_spacing_hz`, `burst` `{duty, burst_ms, period_ms}`;
    /// - `framing`: `null`, or the `frame_decode` params that checked;
    /// - `decoder`, `decoder_file` and `decoder_note`;
    /// - `confidence`: 0.3 for features only, 0.6 with a framing, 0.9 with a CRC that
    ///   checks on at least 5 frames;
    /// - `evidence`;
    /// - `provenance`: `source`, `station`, `captures`, `jobs`, `allocation`,
    ///   `proposed_ns`, `proposed_by`, `accepted_ns`, `accepted_by`, `superseded_by`,
    ///   `superseded_ns`;
    /// - `matches` and `last_matched_ns`.
    SignatureList {
        /// The state to narrow to; `null` for every record.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(
            required,
            schema_with = "crate::modes::nullable_enum::<crate::signatures::SignatureState>"
        )]
        state: Option<crate::signatures::SignatureState>,
    },
    /// One learned signature's record. An unknown `id` is `unknown` (`field: "id"`,
    /// `known` the store's ids).
    SignatureShow {
        /// An id from `signature_list`.
        id: String,
    },
    /// Propose a signature by hand from a capture. The record draws on its feature record
    /// and layer-1 label; a `noise` capture is refused. It also draws on every capture of
    /// its set, the nearest `tx` assignment it kept, and the station. `name` `null` gives
    /// the node's `<modulation> <width> kHz at <MHz>`. `framing` is the `frame_decode`
    /// params that checked, `null` for none; it is refused when the stage refuses them. The
    /// record is `proposed`; a proposal is harmless: it waits for the operator.
    SignaturePropose {
        /// An id from `capture_list`.
        capture: String,
        /// The signature's name; `null` for the node's.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        name: Option<String>,
        /// The `frame_decode` params (`sync`, `length`, `crc`, ...); `null` for none.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "nullable_object")]
        framing: Option<serde_json::Value>,
    },
    /// Accept a proposed signature: `name` `null` keeps the proposed one. Its provenance
    /// captures are pinned. A record not `proposed` is refused: `signature <id> is <state>,
    /// not proposed`. Accepting or rejecting is the operator's decision.
    ///
    /// Through `ask` the run needs `allow.accept_signatures` (`zeta ask
    /// --allow-signatures`; on the page, `allow signatures on`), else `not_allowed`: report
    /// the proposal, do not retry.
    SignatureAccept {
        /// An id from `signature_list`.
        id: String,
        /// The operator's name for it; `null` keeps the proposed one.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        name: Option<String>,
    },
    /// Reject a proposed signature: the record stays, `rejected`. A record not `proposed`
    /// is refused: `signature <id> is <state>, not proposed`. Accepting or rejecting is the
    /// operator's decision.
    ///
    /// Through `ask` the run needs `allow.accept_signatures` (`zeta ask
    /// --allow-signatures`; on the page, `allow signatures on`), else `not_allowed`: report
    /// the proposal, do not retry.
    SignatureReject {
        /// An id from `signature_list`.
        id: String,
    },
    /// Take back an accept. The accepted record becomes `retracted`: it stays, with its
    /// provenance and `retracted_ns`. On the running node, these follow:
    /// - its `learned_<id>` row leaves the registry. The file the accept wrote is removed,
    ///   unless it was there before the accept or has been edited since.
    /// - the next classify no longer labels with it;
    /// - its captures are unpinned, unless another accepted (or superseded) record lists
    ///   them.
    ///
    /// Once the record is retracted, nothing fails the op. A row file kept or that cannot
    /// be removed, or a capture that cannot be unpinned, is a warning in the answer's
    /// `decoder_note`. A kept row file reads `... it now outlives its record`. A record not
    /// `accepted` is refused: `signature <id> is <state>, not accepted`. A retracted record
    /// cannot be accepted again, only deleted. It is gated as `signature_accept` is:
    /// through `ask` the run needs `allow.accept_signatures`, else `not_allowed`.
    SignatureRetract {
        /// An id from `signature_list`.
        id: String,
    },
    /// Delete a signature record in any state, its file with it. For an accepted (or
    /// superseded) one, what the accept did is undone as `signature_retract` undoes it.
    /// What a retract of it could not undo is tried again. The answer is the record as it
    /// stood, but for its `decoder_note`. That says what became of its row, and carries any
    /// warning (a row that `now outlives its record`), as `signature_retract`'s does. It is
    /// gated as `signature_accept` is.
    SignatureDelete {
        /// An id from `signature_list`.
        id: String,
    },
    /// Start `kind` on every channel of the channel plan `plan` (`channel_plans`), or on
    /// the channels numbered in `channels`, or on a named `group` of them. Each starts at
    /// its channel's `center_hz`, with the plan's `bandwidth_hz`, and `attach` is attached
    /// to each started job. Under the source's gate, the steps run in this order:
    /// - Everything is checked first, and nothing has happened yet. An unknown `plan` or
    ///   channel is `unknown`. A channel listed twice is `other`, and so is a
    ///   non-attachable `attach`. So is a kind that does not run per channel: `spectrum`,
    ///   `scan`, `watch`, `identify`, `mix`, an attachable kind.
    /// - A channel where an identical rigid job already runs is `existing`, and skipped.
    /// - With `attach`, its stage must be ready, else the op is refused with the stage's
    ///   reason.
    /// - The `replace` jobs are stopped.
    /// - One lease decision is taken for the band bounding the channels to start, from the
    ///   lowest channel edge to the highest. It is checked as a rigid `job_start` of that
    ///   band would be: inside the capture window, no tune. Outside it, the source is tuned
    ///   when only elastic jobs hold it. Otherwise it is a `conflict` naming the holders,
    ///   and nothing starts. A band wider than the source is `out_of_range` on
    ///   `bandwidth_hz`.
    /// - Each channel is started in channel-number order, inside that capture window. One
    ///   that fails is listed under `refused` with its error, and the rest go on.
    ///
    /// With `attach`, each started job gets one attached, and so does each `existing` one
    /// without one. A channel that carries no voice gets none: UHF CB ch22 and ch23, and
    /// every ACARS and AIS channel. Its demodulator starts, untranscribed, and a warning
    /// names it. A failed attach is that channel's `attach_error`, and the job is kept.
    ///
    /// The result has `capture`, and these lists:
    /// - `started`: `channel`, `center_hz`, `job`, `attached`, `attach_error`;
    /// - `existing`: `channel`, `center_hz`, `job`, `attached`;
    /// - `refused`: `channel`, `center_hz`, `error`;
    /// - `warnings`: strings to repeat to the operator, empty when there is nothing to say.
    ///
    /// The jobs are ordinary jobs. Running the same request twice starts only what is
    /// missing, so nothing doubles.
    #[schemars(transform = require_plan_start)]
    PlanStart {
        /// A plan id from `channel_plans`.
        plan: String,
        /// Channel numbers of the plan; `null` for every channel (or for `group`'s).
        #[serde(deserialize_with = "nullable_u32_list")]
        #[schemars(required, schema_with = "nullable_channels_schema")]
        channels: Option<Vec<u32>>,
        /// A group id of the plan (`channel_plans`' `groups`: `lower40_voice`), in place
        /// of `channels`: its channels. `null` for none; beside `channels` it is refused
        /// naming the plan's groups, and an unknown one is `unknown` listing them.
        // Left out when `null`, so a node or a CLI of this build can still start a plan
        // on an older node, which refuses a field it does not know.
        #[serde(
            default,
            deserialize_with = "nullable_string_value",
            skip_serializing_if = "Option::is_none"
        )]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        group: Option<String>,
        kind: JobKind,
        source: SourceId,
        /// As on `job_start`, passed to every start.
        #[serde(deserialize_with = "nullable_u64")]
        #[schemars(required, schema_with = "nullable_hz_u64")]
        deviation_hz: Option<u64>,
        /// As on `job_start`, passed to every start.
        #[serde(deserialize_with = "nullable_sideband")]
        #[schemars(required, schema_with = "nullable_sideband_schema")]
        sideband: Option<Sideband>,
        /// As on `job_start`, passed to every start: a kind whose row levels its vocoder
        /// speech only, else refused, `speech_level: <kind> has no vocoder speech`.
        // Left out when `null`, so a node or a CLI of this build can still start a plan
        // on an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(required, schema_with = "nullable_speech_level_schema")]
        speech_level: Option<Levelling>,
        /// An attachable kind (`transcribe`) to attach to every started job; `null` for none.
        #[serde(deserialize_with = "nullable_kind")]
        #[schemars(required, schema_with = "nullable_attach_schema")]
        attach: Option<JobKind>,
        /// `job_attach`'s language, `null` for `en`; must be `null` when `attach` is.
        #[serde(deserialize_with = "nullable_string_value")]
        #[schemars(required, schema_with = "nullable_language")]
        language: Option<String>,
        /// As on `job_start`: rigid holders of `source` that can be stopped to make room.
        replace: Vec<JobId>,
    },
    /// List the jobs, oldest first. A transient job (a `choose` started with
    /// `transient`) is left out unless `all` is true; `job_context` and `job_stop` take
    /// its id regardless.
    #[schemars(transform = require_all_flag)]
    JobList {
        /// Also the transient jobs. `false` when a request leaves it out.
        #[serde(default)]
        all: bool,
    },
    /// Stop a job: its record is written `stopped`, and its lease and streams are
    /// released. A stop waits at most 5 s for the job's stages to end. A stage still
    /// running then is abandoned, and the job's context notes
    /// `forced: "a stage did not end within 5 s"`; the stop still succeeds.
    JobStop {
        job: JobId,
    },
    /// Run a stopped or failed job again under its id, from the record `job_list` keeps
    /// of it. It keeps its id, so its colour on the page, its transcripts and its Send to
    /// group carry on. It is launched as a node restart resumes a job. A handler the
    /// policy chose is chosen again, and the graph is expanded again for the capture it
    /// gets. The result is the job's id.
    ///
    /// `replace` works as on `job_start`. A held source is a `conflict` naming the
    /// holders, and an identical job already running is a `duplicate` naming it. A
    /// restart that fails changes nothing: the job stays as it ended. The new run starts
    /// without the last run's `stopped_after`, `forced` and `input` notes, or the
    /// `note: "watch <id> failed"` of a failed watch's bound.
    ///
    /// A decoder a `watch` still lists, or a job attached to it, follows the watch's
    /// `on_restart`:
    /// - `release`, the default: the job leaves the watch's list and runs as the
    ///   operator's, noted `released: {from, by: "job_restart", t_ns}`. The watch never
    ///   stops it, and it no longer counts against `max_decoders`. A decoder's attached
    ///   jobs go with it, noted the same, and the watch ends its `choose`. A job attached
    ///   to a decoder that stays the watch's is released alone, and still ends when the
    ///   watch stops that decoder.
    /// - `keep`: the job stays the watch's, noted `kept_by: <watch id>`. The watch can
    ///   stop it.
    /// - `refuse`: the restart is refused.
    ///
    /// These are refused:
    /// - a running job, or a job a `watch` or an `identify` started;
    /// - a `packets` capture (attach again), a `choose`, or a replay (decode the capture
    ///   again);
    /// - an attached job whose input is not running;
    /// - a `replace` on a job that holds no radio;
    /// - a job a watch lists under `on_restart: refuse`.
    JobRestart {
        job: JobId,
        replace: Vec<JobId>,
    },
    /// Stop every running job that matches all the filters given, in one operation:
    /// `source`, `kind` and `plan`. Each is `null` for any, and all three `null` is every
    /// job. A job matches `plan` when its centre lies on one of that plan's channels; with
    /// `group`, on one of that group's channels. A job on no radio (`graph_start`,
    /// `bits_start`, a mix) never matches a `plan`.
    ///
    /// Elastic jobs (the page's spectrum) are never named: they follow the capture. Nor are
    /// jobs another job owns, a `watch`'s or an `identify`'s trial jobs: they follow their
    /// owner. Jobs on a radio are stopped first, then those attached to them. An attached
    /// job that ended with its input counts as stopped.
    ///
    /// The result lists `stopped` (ids) and `failed` (`job`, `error`; the others go on). No
    /// match is an empty `stopped`, not an error.
    #[schemars(transform = require_group)]
    JobsStop {
        /// An id from `source_list`; `null` for every source.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<SourceId>")]
        source: Option<SourceId>,
        /// A job kind; `null` for every kind.
        #[serde(deserialize_with = "nullable_kind")]
        #[schemars(required, schema_with = "nullable_kind_filter_schema")]
        kind: Option<JobKind>,
        /// A plan id from `channel_plans`; `null` for any band.
        #[serde(deserialize_with = "nullable_string_value")]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        plan: Option<String>,
        /// A group id of `plan` (`channel_plans`' `groups`): only its channels' jobs;
        /// `null` for the whole plan. It needs `plan`; an unknown one is `unknown`
        /// listing the plan's groups.
        // Left out when `null`, as `plan_start`'s.
        #[serde(
            default,
            deserialize_with = "nullable_string_value",
            skip_serializing_if = "Option::is_none"
        )]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        group: Option<String>,
    },
    /// A job's record: what it is doing now, kept by the job itself (`scan`, `watch`,
    /// `identify`, `squelch`, `channel`, ...).
    ///
    /// A `scan`'s `scan` key holds `method` (`stepped` or `source`), `steps`, `step_hz`,
    /// `dwell_ms` (`dwell_ms_asked`), `average` (`average_asked`), `alternate`, `mask` and
    /// `timing`.
    /// - A stepped scan adds `rate_hz`, `bits` and `fallback`: why a source's own sweep was
    ///   refused at the start.
    /// - A `source` scan adds `bin_hz`, `calibrated` and `waiting`. `waiting` is the
    ///   source's reason while it refuses a restarted sweep, `null` otherwise. It has no
    ///   `rate_hz` and no `bits`.
    JobContext {
        job: JobId,
    },
    /// Save a selection into the burst store. It writes the whole ring bandwidth over the
    /// span as a SigMF pair. It also writes a `capture_list` record (`capture` in the
    /// answer), whose band is the selection's. So `capture_classify` and `capture_decode`
    /// read the selection from it. It expires under the burst policy (`--bursts-keep-mb`,
    /// `--bursts-keep-days`) unless pinned. The file is labelled with the ring's centre,
    /// and the selection band must lie inside the ring's band.
    IqRead {
        selection: Selection,
    },
    /// List the streams: id, kind and provenance.
    ///
    /// One is always the node's own `ops` event stream, with provenance source `node` and
    /// no `job`. A mix's streams have source `node` too, with their `job`. The `ops` stream
    /// holds one event per applied operation, with its outcome and caller (`transport`:
    /// `local`, `http`, `ui` or `agent`). It is logged after the operation completes.
    ///
    /// One more per source is its feed: kind `event`, provenance that source, and no `job`.
    /// It holds every event frame of every job on the source, each with its own `job`,
    /// `channel` and span, spectrum rows excepted. `stream_tail` a feed to see what a radio
    /// is doing in one call.
    StreamList {},
    /// Collect frames from a stream until `max_frames` (1..=1000) arrive or
    /// `timeout_ms` (1..=10000) passes, whichever is first; frames published
    /// before the call are not seen. Frames skipped because the caller fell
    /// behind are dropped and counted in the result's `missed`.
    StreamTail {
        stream: StreamId,
        max_frames: u32,
        timeout_ms: u32,
    },
    GraphGet {
        job: JobId,
    },
    /// Replace a job's graph; restarts a running job under the same id with
    /// the new graph. A job a controller started (its `owner`) is refused naming the
    /// owner, as on `job_retune`.
    GraphPut {
        job: JobId,
        graph: Graph,
    },
    /// Start a job from a graph whose first node has no inputs: `capture_in`, `stream_in`
    /// or `mix`. The record's kind is `graph`, and its source `node`. Its band is the first
    /// `capture_in`'s first capture's, or 0/0 without one, so the page can place it. It
    /// takes no lease, and tunes nothing.
    ///
    /// A first node that takes input is refused, and so is a node with an unfed input (no
    /// edge into it): `other`, naming the node. A `capture_in` whose capture is not in the
    /// store is `unknown`, naming `captures[<i>]`.
    ///
    /// It launches the graph as stored, as after a `graph_put`. It is persisted and resumed
    /// like any job, after the jobs on a radio. A `capture_in` job whose capture was
    /// expired since fails `capture <id> not found`. It has no band to retune. The result
    /// is the job's id, as `job_start` answers.
    GraphStart {
        graph: Graph,
    },
    /// Work a capture's bits. It takes every capture of the named capture's `set`, in time
    /// order, and starts `capture_in → resample → <demod> → clock_recover → slicer →
    /// bit_view`. The chain comes from the named capture's feature record, and each `null`
    /// is taken from the features:
    /// - `modulation` is one of `fsk`, `psk` and `ook`, from the layer-1 label: `fsk` and
    ///   `fm` give `fsk`, and `psk` and `ook` give themselves.
    /// - `symbol_rate_baud` and `order` come from the record. `order` is 2 when it has
    ///   none: fsk takes 2 or 4, psk 2, 4 or 8, and ook 2.
    ///
    /// The capture is resampled to about 8 samples per symbol for fsk and ook. For psk it
    /// is resampled to the smallest multiple of 4 times the baud that also covers a carrier
    /// offset of 2000 Hz. The coarse estimate is unambiguous only within the rate over
    /// twice the order. The rate is moved to one the resampler serves exactly.
    ///
    /// A signal off the capture's centre can have a recorded band reaching past the
    /// resampler's passband. That is its offset plus half its `bandwidth_hz`, over 0.45
    /// times that rate. It is then shifted to its recorded `center_hz` first, unless layer
    /// 1 labels the capture `noise`. The chain is then `capture_in → channel [→ resample] →
    /// <demod> → ...`.
    ///
    /// The `channel` stage sits at the measured centre, with the measured bandwidth × 1.25.
    /// That is at least 4 × the baud, and at most what the capture holds about that centre:
    /// its rate less twice the shift. Its output rate is the capture rate over a whole
    /// divisor, and the resampler follows unless that is already the chain rate.
    ///
    /// 4-fsk and ook take the `early_late` clock. fsk's demodulator is given the record's
    /// measured `tone_spacing_hz`, and tracks the tones itself when the record has none.
    /// `capture_in` loops, paced, with a 500 ms pause between passes, and the job runs
    /// until stopped.
    ///
    /// These are refused with `other`:
    /// - a field neither the request nor the features give: `no symbol rate measured; give
    ///   symbol_rate_baud`, `no modulation measured (label <x>); give modulation`;
    /// - a rate the capture cannot hold, at least 4 samples per symbol: `symbol_rate_baud
    ///   <r> needs <n> Hz; the capture holds <rate> Hz`. A rate of 0 is `symbol_rate_baud:
    ///   at least 1`.
    /// - a measured centre the capture holds under 4 × the baud about: `the measured centre
    ///   <c> Hz leaves <room> Hz of the capture <lo>..=<hi> Hz about it, under the <floor>
    ///   Hz the chain needs (4 x <baud> Bd)`;
    /// - a set whose captures differ in rate or centre: `capture <id>: <rate> Hz differs
    ///   from <first>'s <rate> Hz`.
    ///
    /// An unknown `capture` is `unknown`.
    ///
    /// The record's kind is `bits`, its source `node`, and its band the capture's.
    /// `job_context.bits` is the plan:
    /// - `captures`, `modulation`, `symbol_rate_baud`, `order`, `tone_spacing_hz`,
    ///   `rate_hz` and `bandwidth_hz`;
    /// - `center_hz`, the centre the chain runs on, and `shift_hz`, its offset from the
    ///   capture's;
    /// - `padded_bandwidth_hz`, the channel band uncut, and `clamped`, whether it was cut
    ///   to the capture;
    /// - `channel_rate_hz`. It is `null`, and `padded_bandwidth_hz` `null` too, when the
    ///   chain does not shift.
    ///
    /// The slicer's `bits` events are on `job_context.slicer.stream`, and `bit_view`'s
    /// latest hypotheses in `job_context.bit_view`. Change a running chain with
    /// `graph_get`, edit, `graph_put`. The result is the job's id, as `job_start` answers.
    /// One-shot `--then-tail` tails the `bits` events. The agent's own `bits_start` jobs
    /// count as jobs it started.
    BitsStart {
        /// An id from `capture_list`.
        capture: String,
        /// The demodulator; `null` for the layer-1 label's.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::modes::nullable_enum::<Modulation>")]
        modulation: Option<Modulation>,
        /// The symbol rate; `null` for the feature record's.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Baud>")]
        symbol_rate_baud: Option<Baud>,
        /// The modulation order (fsk 2 or 4, psk 2, 4 or 8, ook 2); `null` for the
        /// feature record's, else 2.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<u8>")]
        order: Option<u8>,
    },
    /// Replay a stored IQ capture into a decoder mode's graph: check a decoder against a
    /// recording, or compare two handlers on the same one. The whole set of `capture` is
    /// replayed once, paced in real time, each capture in start order. It goes into the
    /// mode row `kind`, expanded for the capture's centre, width and sample rate (no
    /// channel bank), behind a `capture_in` node.
    ///
    /// The job is leaseless: it holds no lease, tunes no radio, and its record's source is
    /// `node`. Its kind is the mode's id and its band the first capture's. `handler` and
    /// `handler_named` are as `job_start` writes them, and its `replay` field is the
    /// capture named. `job_context.replay` gives these:
    /// - `capture`, and `captures`, the set's ids by start time;
    /// - `source`, the radio that recorded it;
    /// - `start_ns`, the first capture's start, and `end_ns`, the last one's end.
    ///
    /// Every decoded event (each event a decoder gives in the mode's envelope) carries
    /// `replay: <capture>`, and the recording's own times (`t_ns`). Its events go only to
    /// the `replay` feed, never to a radio's feed. That is the event feed of the source
    /// `replay`, a name no radio can take. They are also in `events.log`, under the job's
    /// id and marked `replay: true`, with the recording's time as the line's `t_ns`. The job ends `stopped` once the
    /// set has played and the decoder has drained, and never resumes.
    ///
    /// A job attached to it (`job_attach`) is a replay too. Its `replay` is its input's,
    /// and its events go only to the `replay` feed. No transcript of it reaches
    /// `transcripts.log`, no mix reads it, and it never resumes. The result is the job's
    /// id, as `job_start` answers.
    ///
    /// These are refused, with nothing started:
    /// - an unknown `capture` is `unknown`, naming the known ones;
    /// - a `kind` that is no mode row is `<kind> has no handlers`;
    /// - a handler that is not ready, or lacks packets when asked, is refused as by
    ///   `job_start`: `<mode>: handler <id> is unavailable: <reason>`, `<mode>: handler
    ///   <id> outputs no packet`, `no_handler`;
    /// - a mode the recording cannot hold is refused by its expansion. That is
    ///   `out_of_range` on `bandwidth_hz`, for a band narrower than the mode's handler
    ///   needs, or wider than its channel rate.
    /// - a mode whose band meets none of its `band.range_hz` is `<kind> works <lo>–<hi>[,
    ///   …] MHz; the recording is <lo>–<hi> MHz`. A recording cannot be moved.
    /// - an option the row's `decoder.options` does not declare, or a value it does not
    ///   take, is refused as `job_start` refuses both;
    /// - a replay of the same recording (any capture of its set), mode, handler and
    ///   resolved options (decision 14) while one runs is a `duplicate`. It names the
    ///   capture asked for: `capture <id> is already replaying as <kind> via <handler>:
    ///   job <job>`. One that differs only in an option's value runs beside the first.
    #[schemars(transform = require_packets)]
    CaptureDecode {
        /// Any capture of the set, an id from `capture_list`.
        capture: String,
        /// A mode row's id (`modes_list`).
        kind: String,
        /// The handler to run, one of the mode's `handlers`; `null` for the handler
        /// policy's choice.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        handler: Option<String>,
        /// Ask for a handler that gives packets (as `job_start`'s `needs: ["packet"]`), and
        /// capture them from the first sample. The replay waits 300 ms before its first
        /// block, and a `packets` job is attached to it in that lead, under the same call.
        #[serde(default)]
        packets: bool,
        /// Options a program row's `decoder.options` declares, set for the replay (each
        /// an argument or a file body takes as `$opt.<name>`), the handler's defaults
        /// for the ones left out. Resolved against the handler the replay runs and part
        /// of its identity. `{}` or `null` (or left out) for none; a handler that
        /// declares none is refused one.
        #[serde(
            default,
            deserialize_with = "nullable_options",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        #[schemars(required, schema_with = "nullable_options_schema")]
        options: BTreeMap<String, serde_json::Value>,
    },
    /// Band-plan allocations in `region` and known signatures overlapping the
    /// band, from every registered knowledge provider.
    KnowledgeLookup {
        region: String,
        center_hz: Hz,
        bandwidth_hz: Hz,
    },
    /// The licensed transmitters a signal can come from, scored against the band and
    /// modulation, seen from the source's vantage. Give `job`, or `source`, `center_hz` and
    /// `bandwidth_hz`, never both.
    OriginLookup {
        /// An id from `job_list`; `null` for the band form.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
        job: Option<JobId>,
        /// An id from `source_list`; `null` for the job form.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<SourceId>")]
        source: Option<SourceId>,
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Hz>")]
        center_hz: Option<Hz>,
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Hz>")]
        bandwidth_hz: Option<Hz>,
        /// Layer-1 labels (`fm`, `fsk`, ...); `null` to read them from the job, or as
        /// unknown for the band form.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Vec<String>>")]
        modulation: Option<Vec<String>>,
    },
    /// Every channel a licence register holds at one of its sites, read from the
    /// register now.
    RegisterSite {
        /// A register's provider name (`acma`).
        provider: String,
        /// The register's site id: an allocation's `site_id`.
        site_id: String,
    },
    /// The channel plans the node knows, each with its channels expanded
    /// and sorted by frequency.
    ChannelPlans {},
    /// The decoder modes the node knows, one row each: `modes/*.json` built in, then the
    /// operator's `--modes-dir`. They are sorted by id, and narrowed to `family`, `state`
    /// and `role` when given (`null` for any). A request without `family`, `state` or `role`
    /// reads each as `null`.
    #[schemars(transform = require_modes_filters)]
    ModesList {
        #[serde(default, deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::modes::nullable_enum::<Family>")]
        family: Option<Family>,
        #[serde(default, deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::modes::nullable_enum::<ModeState>")]
        state: Option<ModeState>,
        /// Narrow to decoders or to demodulators (`null` for both); a request without
        /// it reads as `null`.
        #[serde(default, deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::modes::nullable_enum::<Role>")]
        role: Option<Role>,
    },
    /// The themes the page can use, one row each (built-ins, then the operator's
    /// `--themes-dir`), sorted by id.
    ThemesList {},
    /// The named sets the node knows (`sets/*.json` built in, then the operator's
    /// `--sets-dir`), sorted by id. A set names the jobs of a daily setup by radio role,
    /// never by source. `radios` holds each role, with a `note` saying what radio it needs.
    /// Each `members` entry is a `job_start` or `plan_start` (`op`) of a `kind` on a role,
    /// with a one-line `summary`.
    ///
    /// A set that does not parse or validate is `broken`, with its `reason`: `<field>:
    /// <error>`, such as `members[0].params.hold_ms: ...`. It never stops the node. An
    /// operator set with a built-in's `id` replaces it. A broken one that meant to is
    /// listed as `<id>@<file name>`, and the built-in stays in force. A member's kind need
    /// not be a ready row here: a set can name a decoder this host lacks.
    ///
    /// `running` is the set's running instance, `null` when it does not run. It holds
    /// `radios` (the source each role runs on), `since_ns`, and one `members` entry per job
    /// it started. Each entry has `id` (the member), `job`, and `state`: the job's state,
    /// `ended` once it no longer runs. An instance none of whose jobs runs reads `null`.
    SetList {},
    /// Start a named set from `set_list`: each member on the source its role is mapped to.
    /// There is one lease decision per source, as `plan_start` takes for one source. The
    /// steps run in this order.
    ///
    /// First, everything is checked. An unknown `set` or member id is `unknown`. A broken
    /// set is `other`, and so is a role a chosen member uses that `radios` leaves out
    /// (`radios.<role>: unmapped`). So are two roles on one source whose members that
    /// source cannot capture at once. An unknown source is `unknown` on `radios.<role>`. A
    /// set that already runs on another mapping is `other`: `set_stop` it first.
    ///
    /// A role mapped to `null` gets a source, roles in the file's order. It gets the first
    /// source, in `source_list` order, that `source_free` lists for the band bounding the
    /// role's members. No other role of the request can name that source. While the set
    /// runs, that is the source the set runs that role on.
    ///
    /// When none is free, it is a `conflict`: `source` is the first source covering the
    /// band, and `holders` every covering source's holders. Its `options` first holds
    /// `radios.<role>: no free source covers <center> Hz ± <half> Hz; busy: <id> (holders
    /// [...]), ...`. Then comes `unpin source <id> (source_unpin)` for each pinned one.
    /// When no source covers the band at all, it is `other` with that text.
    ///
    /// These members are set aside, and the rest go on; a role left with no member is
    /// neither tuned nor in the result:
    /// - a member whose kind is a mode row that is not ready: `refused` `other`, `<state>:
    ///   <reason>`;
    /// - a member whose kind this node does not know: `refused` `unknown` on
    ///   `members[<i>].kind`;
    /// - a `watch` member whose `params.modes` names a row this node cannot run, or one
    ///   wider than its band: `refused` `other`, `members[<i>].params.modes[<j>]: ...`.
    ///
    /// A `plan_start` member whose `attach` stage is not ready starts without it, and a
    /// warning says so: `members[<i>]: <attach>: <reason>; started without attach`.
    ///
    /// Second, the band bounding each source's members is checked against the source's
    /// ranges (`out_of_range` on `radios.<role>`). Third, the gates of every source in use
    /// are taken in source-id order, and held to the end.
    ///
    /// Fourth, a member whose identical rigid job already runs is `existing`; for a
    /// `plan_start` member, that is per channel. A `watch` member is `existing` only when
    /// that watch's `detect` params are the member's `params`. A key either leaves out is
    /// compared at its default. A watch on its band with another policy is `other` (`watch
    /// <id> holds this band with other policy; stop it or graph_put it`), with nothing
    /// started. A `watch` member starts with its `params` on its `detect` node, with no
    /// restart.
    ///
    /// Fifth, the `replace` jobs, each holding one of the sources in use, are stopped.
    /// Sixth, every source is decided before any is tuned. A `conflict` on any source is
    /// the whole answer, naming the role and the source (`radios.<role> (<source>) is held
    /// by [...]`). Nothing is then tuned or started anywhere. Otherwise each source is
    /// leased, and tuned when needed, for its bounding band.
    ///
    /// Seventh, the members start source by source, in the set's role order, each inside
    /// its capture window. A member's own failure is its `refused` entry. Eighth, the
    /// instance is recorded (`set_list.running`), and `attach` follows each started
    /// channel.
    ///
    /// The result has `radios` (each role's `source` and `capture`), and these lists:
    /// - `started`: `member`, `channel` for a plan member, `center_hz`, `job`, `attached`,
    ///   `attach_error`;
    /// - `existing`: `member`, `channel`, `center_hz`, `job`, `attached`;
    /// - `refused`: `member`, `channel`, `error`;
    /// - `warnings`.
    ///
    /// Running the same request twice starts only what is missing.
    #[schemars(transform = require_prefer)]
    SetStart {
        /// A set id from `set_list`.
        set: String,
        /// Every role the chosen members use, mapped to a source id from `source list`,
        /// or to `null` for the node to pick a free one.
        radios: BTreeMap<String, Option<SourceId>>,
        /// Member ids of the set to start; `null` for every member.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<Vec<String>>")]
        members: Option<Vec<String>>,
        /// As on `job_start`: rigid holders of the sources in use that can be stopped to
        /// make room.
        replace: Vec<JobId>,
        /// Sources to try first, in this order, for a role mapped to `null`. The role takes
        /// the first of them that is free for its band, together with the bands of the
        /// roles already on that source. So several roles can share one preferred radio's
        /// capture. A role none of them can take is picked as without `prefer`. `[]` (or
        /// left out) for none.
        // Left out when empty, so a node or a CLI of this build can still start a set on
        // an older node, which refuses a field it does not know.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        prefer: Vec<SourceId>,
    },
    /// Stop the jobs of a set's running instance that still run, and drop the instance.
    /// Those on a radio stop first, then those attached to them. Jobs the instance did not
    /// start are left alone.
    ///
    /// The result lists `stopped`, `ended` and `failed`. `ended` holds jobs that no longer
    /// ran when asked, such as one stopped by hand. `failed` holds `job` and `error`, and
    /// the others go on. When a stop fails the instance is kept, so a second `set_stop` can
    /// finish it. A set that does not run stops nothing.
    SetStop {
        /// A set id from `set_list`.
        set: String,
    },
    /// One mode's row as loaded, with its `state` and `reason`.
    ModesShow {
        id: String,
    },
    /// Read the mode rows and handler files again, and look up their programs again, with
    /// no restart. It reads the built-in rows, the operator's `--modes-dir` (the learned
    /// rows with it) and `--handlers-dir`, as a start does. Each program is looked up
    /// again, and each version a file names is asked again. A file that does not load is
    /// listed `broken`, as at a start, and never fails the reload. A configured directory
    /// that cannot be read loads as empty, and `report` names it first. A missing one is
    /// named only when the rows in force held a file of it.
    ///
    /// Running jobs are not touched: each keeps the graph it was started with, even on a
    /// row the reload removed. A job started after the reload reads the new rows, and so
    /// does one restarted or relaunched after it. A job whose row was removed is the
    /// exception: a restart or relaunch runs the graph it was started with, as a node
    /// start does. A program row's job then fails in its stage with `unknown mode <id>`.
    /// Named sets are not read again here.
    ///
    /// The answer lists the row ids `added`, `removed` and `changed`. `states` holds each
    /// row and handler whose state changed: `mode`, `handler` (`null` for the row as
    /// `modes_list` reports it), `was`, `now` and `reason`. A handler new to a row has
    /// `was` `null`, and one the row lost has `now` `null`. `report` holds the lines a
    /// start prints: each broken file, then each program found or missing.
    ModesReload {},
    /// Rank the handlers of mode `mode`, or with `mode: null` of every mode (the node-wide
    /// ranking). The ranking feeds the policy that picks a mode's handler (`modes_list`'s
    /// `handler`). Among the mode's ready handlers, the policy orders them so:
    /// - one lacking an output the start needs is passed over;
    /// - then the mode's ranking leads;
    /// - then the node-wide one, only for a handler giving every output the row's own
    ///   decoder gives. One giving less (an events-only handler on a voice mode) is ordered
    ///   as if the ranking did not name it.
    /// - then an in-process handler goes before a program;
    /// - then the row's own goes before the handler files' (by id).
    ///
    /// `order` lists handler ids (`modes_list`'s `handlers[].id`), first preferred. An id
    /// it leaves out goes after those it names, and an empty `order` clears that ranking. A
    /// ranked handler that is not ready is passed over, never an error.
    ///
    /// It is checked before anything is written. A `mode` naming no mode is `unknown` on
    /// `mode`. An id the mode has no handler of (with `mode: null`, every mode) is
    /// `unknown` on `order`, listing the ids it has. The policy is kept in
    /// `handler-policy.json` in the state directory across restarts. The result is the
    /// whole policy as stored.
    HandlerPolicySet {
        /// A mode id from `modes_list`; `null` for the node-wide ranking.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "crate::types::nullable::<ModeId>")]
        mode: Option<ModeId>,
        /// Handler ids, first preferred; `[]` clears the ranking.
        order: Vec<String>,
    },
    /// The handler policy: `modes`, each mode's ranking by mode id (`{}` for none), and
    /// `all`, the node-wide ranking (`[]` for none).
    HandlerPolicyGet {},
    /// Change the choice policy. Give exactly one of `lease` and `policy`: both, or
    /// neither, is `other`.
    /// - `lease` (`share` or `widen`) changes only step 3's lease setting, and keeps every
    ///   other value. The node merges it into its current policy.
    /// - `policy` replaces the whole value.
    ///
    /// The value holds these:
    /// - per surface (`menu`, `watch`, `agent`, `client`), how far a `choose` goes: the
    ///   `default` step when none is asked for, never past `cap`. Both are 1 to 3, with
    ///   `default` at most `cap`. A surface left out takes its built-in ceiling.
    /// - `lease`: whether step 3 can `widen` a held capture, or only `share` a running one;
    /// - the trial `budget`: `trial_s` and `concurrent` at least 1, and `slice_s` above 0;
    /// - `confidence_stop`: `null` for none, else 0 to 1.
    ///
    /// It is checked before anything is written: a value that fails is `other`, naming the
    /// surface or field. The policy is kept in `choice-policy.json` in the state directory
    /// across restarts. The result is the policy as stored.
    ChoicePolicySet {
        /// The whole policy; `null` with `lease`.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "nullable_choice_policy")]
        policy: Option<crate::choice_policy::ChoicePolicy>,
        /// Only the lease setting, `share` or `widen`; `null` with `policy`.
        #[serde(deserialize_with = "crate::modes::nullable")]
        #[schemars(required, schema_with = "nullable_lease_setting")]
        lease: Option<crate::choice_policy::LeaseSetting>,
    },
    /// The choice policy as stored (the built-in one when never set).
    ChoicePolicyGet {},
    /// Run every registered classifier over the selection's band and span of
    /// the source ring (no upstream features).
    Classify {
        selection: Selection,
    },
    /// The node's measured view of its host.
    ///
    /// `cpu` holds `model`, `cores`, `threads` and `features`: those present of `sse4_2`,
    /// `avx`, `avx2`, `fma`, `avx512f` and `neon`.
    ///
    /// `av` is what the trials found of the picture pipelines a service's picture runs on,
    /// `null` on a node with no trials. It holds these:
    /// - `program`, and its version;
    /// - `probed`: when the trials last finished. It is `null` while they run again, or
    ///   with `--av-no-trial`.
    /// - `devices`: each render node's `device` path, `driver` and `state`. The state is
    ///   `free`, `busy`, `reserved by the operator`, or why the node cannot open it.
    /// - `pipelines`: each row on each device it can use, or on the CPU. A row has `ok`,
    ///   `reason`, `output`, `sources` (with `speed` and `cpu` per generated source),
    ///   `proven`, `running` and `full_at`.
    /// - `order`: the rows a service is placed on, best first;
    /// - `notes`: an `--av-reserve` entry that matches no device, or that the record was
    ///   read from the cache, on a one-shot command.
    ///
    /// The record names devices by path and driver. It holds nothing about the network or
    /// the station.
    #[schemars(transform = require_probe)]
    Host {
        /// Run the trials again first and wait for them, at most `HOST_PROBE_WAIT_S` (25)
        /// seconds: a trial still running then is answered as it stands (`probed: null`)
        /// and goes on; `false` reads the record as it stands. `false` when a request
        /// leaves it out.
        #[serde(default)]
        probe: bool,
    },
    Schema {},
}

/// Schema of a required `Option<serde_json::Value>` holding an object: `["object","null"]`.
fn nullable_object(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type": ["object", "null"]})
}

/// Deserialize a required `Option<u64>`: without `#[serde(default)]` a missing
/// key is a "missing field" error, while an explicit `null` is `None`.
fn nullable_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    <Option<u64> as Deserialize>::deserialize(d)
}

/// Schema of a required `Option<u64>`: `["integer","null"]`. (`required` alone
/// would drop the `null`.)
fn nullable_hz_u64(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint64",
        "minimum": 0,
        "description": "FM peak deviation in Hz (100..=75000) for `fm_demod` and `wfm_demod`; `null` is the kind's default (5000 for `fm_demod`, 75000 for `wfm_demod`), or, on a `plan_start` of `fm_demod`, the deviation the channel plan carries (`channel_plans`). Any other kind must pass `null`."
    })
}

/// Deserialize a required `Option<u32>` (see [`nullable_u64`]).
fn nullable_u32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    <Option<u32> as Deserialize>::deserialize(d)
}

/// Deserialize a required `Option<u8>` (see [`nullable_u64`]).
fn nullable_u8<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    <Option<u8> as Deserialize>::deserialize(d)
}

/// Schema of `job_start`'s `bits`: `["integer","null"]` (which depths are listed is
/// the source's, checked by the node).
fn nullable_bits(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint8",
        "minimum": 0,
        "maximum": 255,
        "description": "`scan` only: the sample depth the source's link runs at for the scan, one of its `capabilities.depths[].bits`; `null` is the source's own. A lossy depth sweeps faster but loses a weak signal beside a strong one: for a coarse survey, never the default. Any other kind must pass `null`."
    })
}

/// Schema of `job_start`'s `method`: `["string","null"]`, `stepped` or `source`.
fn nullable_method(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": ["stepped", "source", null],
        "description": "`scan` only: `stepped` (the node tunes the source across the span) or `source` (the source sweeps it for itself, beside its demodulators; refused when it cannot, and with `bits` or a `replace`); `null` lets the node choose, the source's own sweep where it can, else stepped (`replace` then stops its holders only when the scan steps). Any other kind must pass `null`."
    })
}

/// Schema of `job_start`'s `bin_hz`: `["integer","null"]` (range as `dwell_ms`'s).
fn nullable_bin_hz(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint64",
        "minimum": 0,
        "description": "`scan` only: the bin width asked of a source that sweeps for itself, Hz (1..=1000000); `null` is 6000 or the source's finest, whichever is coarser. Refused with `method: \"stepped\"` or a `bits`. Any other kind must pass `null`."
    })
}

/// Schema of `job_retune`'s `bin_hz`: `["integer","null"]` (range as `job_start`'s).
fn nullable_retune_bin_hz(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint64",
        "minimum": 0,
        "description": "A `scan` its source sweeps for itself (`job_context.scan.method` `source`) only: the bin width asked of the source for the new span, Hz (1..=1000000); `null` keeps the one the scan asked for. Any other job must pass `null`."
    })
}

/// Deserialize a required `Option<ScanMethod>` (see [`nullable_u64`]).
fn nullable_scan_method<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ScanMethod>, D::Error> {
    <Option<ScanMethod> as Deserialize>::deserialize(d)
}

/// Schema of `job_start`'s `dwell_ms`: `["integer","null"]` (the range is checked by
/// the node, so a value outside it is `out_of_range` naming the field).
fn nullable_dwell_ms(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint64",
        "minimum": 0,
        "description": "`scan` only: the samples taken at each step, ms (1..=5000); `null` is the node's (20 unless `--scan-dwell-ms` says otherwise). Any other kind must pass `null`."
    })
}

/// Schema of `job_start`'s `average`: `["integer","null"]` (range as `dwell_ms`'s).
fn nullable_average(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint32",
        "minimum": 0,
        "description": "`scan` only: each row is the mean power of its step's last `average` sweeps (1..=64); `null` is 1. Any other kind must pass `null`."
    })
}

/// `job_start`'s `choose`: how far a `choose` job climbs the proof ladder (design 5.3)
/// and what it does with its answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::modes::require_all)]
pub struct ChooseParams {
    /// The step to climb to, 1 to 3; `null` is the surface's default. A step above
    /// the surface's cap is cut to it, and the answer's `not_tried` says so.
    #[serde(default)]
    #[schemars(required, schema_with = "nullable_choose_step")]
    pub up_to: Option<u8>,
    /// Who asks; `null` is the transport's (`ui` is `menu`, `agent` is `agent`,
    /// every other caller `client`). The agent transport always asks as `agent`: a
    /// surface it names is noted in `job_context.choose.surface_note`, never taken.
    #[serde(default)]
    #[schemars(required, schema_with = "nullable_surface")]
    pub surface: Option<crate::choice_policy::Surface>,
    /// Start the final answer's job (a `job_start` of its kind, centre, width and
    /// parameters on the job's source) when the job ends.
    #[serde(default)]
    pub start: bool,
    /// A short-lived ask (the page's box menu).
    #[serde(default)]
    pub transient: bool,
    /// The selection's span (the page's box), `end_ns` after `start_ns`: the job's
    /// selection is its newest `budget.slice_s` the source's ring still holds, which
    /// step 1 classifies and step 2 replays; `null` is the newest `budget.slice_s` of
    /// the ring.
    #[serde(default)]
    #[schemars(required, schema_with = "crate::types::nullable::<crate::types::Span>")]
    pub span: Option<crate::types::Span>,
}

/// Schema of `ChooseParams.up_to`: `["integer","null"]` (1..=3).
fn nullable_choose_step(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint8",
        "minimum": 1,
        "maximum": 3,
        "description": "The step to climb to, 1 to 3; `null` is the surface's default. A step above the surface's cap is cut to it, and the answer's `not_tried` says so."
    })
}

/// Schema of `ChooseParams.surface`: a surface's name, or `null`.
fn nullable_surface(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": ["menu", "watch", "agent", "client", null],
        "description": "Who asks: `menu`, `watch`, `agent` or `client`; `null` is the transport's (`ui` is `menu`, `agent` is `agent`, every other caller `client`). The agent transport always asks as `agent`: a surface it names is noted in `job_context.choose.surface_note`, never taken."
    })
}

/// Schema of `job_start`'s `dwell_scale`: `["integer","null"]` (1..=6).
fn nullable_dwell_scale(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "format": "uint32",
        "minimum": 1,
        "maximum": 6,
        "description": "`identify` only: what each tried row's `identify.dwell_ms` is multiplied by (1..=6), no row's dwell then over 60000 ms unless its own is longer; `null` is 1. Any other kind must pass `null`."
    })
}

/// Deserialize a required `Option<Sideband>` (see [`nullable_u64`]).
fn nullable_sideband<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Sideband>, D::Error> {
    <Option<Sideband> as Deserialize>::deserialize(d)
}

/// Schema of a required `Option<Sideband>`: `["string","null"]`, enum
/// `usb`, `lsb` or `null`.
fn nullable_sideband_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": ["usb", "lsb", null],
        "description": "Sideband for `ssb_demod`: `usb` or `lsb`; `null` is `usb`. Any other kind must pass `null`."
    })
}

/// Deserialize a required `Option<Vec<u32>>` (see [`nullable_u64`]).
fn nullable_u32_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<u32>>, D::Error> {
    <Option<Vec<u32>> as Deserialize>::deserialize(d)
}

/// Schema of `plan_start`'s `channels`: `["array","null"]` of channel numbers.
fn nullable_channels_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["array", "null"],
        "items": {"type": "integer", "format": "uint32", "minimum": 0},
        "description": "Channel numbers of the plan; `null` for every channel."
    })
}

/// Deserialize a required `Option<JobKind>` (see [`nullable_u64`]).
fn nullable_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<JobKind>, D::Error> {
    <Option<JobKind> as Deserialize>::deserialize(d)
}

/// Schema of `jobs_stop`'s `kind`: any job kind's name, or `null`.
fn nullable_kind_filter_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "A job kind; `null` for every kind."
    })
}

/// Schema of `plan_start`'s `attach`: `["string","null"]`, enum the attachable kinds
/// or `null`.
fn nullable_attach_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut kinds: Vec<serde_json::Value> = BUILTIN_KINDS
        .iter()
        .filter(|k| k.plan_attachable())
        .map(|k| k.name().into())
        .collect();
    kinds.push(serde_json::Value::Null);
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": kinds,
        "description": "An attachable kind (`transcribe`) to attach to every started job; `null` for none."
    })
}

/// How a scan sweeps its span: `stepped`, the node tuning the source's IQ capture
/// across it, or `source`, the source's own sweep ([`crate::port::Port::sweep`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanMethod {
    Stepped,
    Source,
}

impl ScanMethod {
    /// The method as `job_context.scan.method` and the `fft` node's `method` say it.
    pub fn name(self) -> &'static str {
        match self {
            ScanMethod::Stepped => "stepped",
            ScanMethod::Source => "source",
        }
    }
}

/// What a job's main audio stream carries when its stage has several voices (a DMR
/// stage's two time slots), each also on its own stream: set at `job_start` and kept in
/// the job's record, so a restart or a retune resumes it. The row's template names it as
/// `"$audio_policy"`, filled with [`AudioPolicy::name`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioPolicy {
    // (Plain comments, not docs: the schema stays a plain string enum.)
    // The call that started first, until it ends; a call that began while another held
    // the main stream never joins it.
    #[default]
    FirstActive,
    // The call that started first; when it ends and another is still going, that one,
    // from that moment.
    Follow,
    // Every call, mixed.
    All,
}

impl AudioPolicy {
    /// The policy's snake-case name, as `job_start` takes it and the template fills it.
    pub fn name(self) -> &'static str {
        match self {
            AudioPolicy::FirstActive => "first_active",
            AudioPolicy::Follow => "follow",
            AudioPolicy::All => "all",
        }
    }
}

/// Whether a vocoder stage levels the speech it publishes: `auto` steers it to the row's
/// target level, `off` publishes the program's speech as it came.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Levelling {
    // (Plain comments, not docs: the schema stays a plain string enum.)
    // The leveller steers the speech to the row's target level.
    #[default]
    Auto,
    // The program's speech, untouched.
    Off,
}

impl Levelling {
    /// The setting's snake-case name, as an op takes it and a row's template fills it.
    pub fn name(self) -> &'static str {
        match self {
            Levelling::Auto => "auto",
            Levelling::Off => "off",
        }
    }
}

/// What a start asked that its job's record keeps and every expansion of its graph
/// fills in: the `audio_policy`, the `speech_level` (`None`: the row's default) and the
/// handler. `H` is `Option<&str>` to expand a graph and the node's start handler to start
/// a job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartOpts<H> {
    pub audio_policy: Option<AudioPolicy>,
    pub speech_level: Option<Levelling>,
    pub handler: H,
}

/// Deserialize a required `Option<AudioPolicy>` (see [`nullable_u64`]).
fn nullable_audio_policy<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<AudioPolicy>, D::Error> {
    <Option<AudioPolicy> as Deserialize>::deserialize(d)
}

/// Schema of `job_start`'s `audio_policy`: `["string","null"]`, the three policies or
/// `null`.
fn nullable_audio_policy_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": ["first_active", "follow", "all", null],
        "description": "A mode whose row lists `voices` only (`modes_list`): what the job's main audio stream carries, `first_active` (the call that started first, until it ends), `follow` (that call, then whichever is still going when it ends) or `all` (every call, mixed); `null` is `first_active`. Any other kind must pass `null`."
    })
}

/// Deserialize `job_start`'s `options` (see [`nullable_u64`]): a `null` reads as the
/// empty map, the same as a field left out.
pub(crate) fn nullable_options<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, serde_json::Value>, D::Error> {
    <Option<BTreeMap<String, serde_json::Value>>>::deserialize(d).map(|o| o.unwrap_or_default())
}

/// Schema of `job_start`'s `options`: `["object","null"]`, what a program row's
/// `decoder.options` declares, resolved against the handler the start runs.
fn nullable_options_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["object", "null"],
        "description": "Options a program row's `decoder.options` declares, set for the start (each an argument or a file body takes as `$opt.<name>`), the handler's defaults for the ones left out. `{}` or `null` for none; a kind whose chosen handler declares none is refused one."
    })
}

/// Schema of `job_start`'s `speech_level`: `["string","null"]`, `auto`,
/// `off` or `null`.
fn nullable_speech_level_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "enum": ["auto", "off", null],
        "description": "A mode whose row levels its vocoder speech only (`modes_list`'s `speech_level`): `auto` steers the decoded speech to the row's target level, `off` plays it as the vocoder made it; `null` (or left out) is the row's `speech_level`. Any other kind must pass `null`."
    })
}

/// Schema of `job_attach`'s `stream`: `["string","null"]`.
fn nullable_voice_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "The voice of `job` to read, one of its row's `voices` (`modes_list`: `slot1`, `slot2`); `null` reads the job's main audio stream."
    })
}

/// An SSB sideband: upper (`usb`) or lower (`lsb`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sideband {
    Usb,
    Lsb,
}

/// Deserialize a required `Option<String>` (see [`nullable_u64`]).
fn nullable_string_value<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    <Option<String> as Deserialize>::deserialize(d)
}

/// Schema of `source_set_gain`'s `gain_db`: `["number","null"]`.
fn nullable_gain_db(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["number", "null"],
        "description": "The gain in dB, within `source_list`'s `gain.min_db..=max_db`; `null` turns the driver's automatic gain on (where `gain.automatic_available`)."
    })
}

/// Schema of `job_attach`'s `language`: `["string","null"]`.
fn nullable_language(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "BCP-47 language code of the speech (`en`, `de`, `pt-BR`); `null` is `en`."
    })
}

/// `job_attach`'s `service`: a service id or name, or `null`.
fn nullable_service(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "string", "null"],
        "minimum": 0,
        "maximum": 65535,
        "description": "`kind: service` only: the multiplex's service to decode, its `id` (a number) or its `name` (a string), from the job's `context.ts.services`; else `null`."
    })
}

/// `job_attach`'s `picture`: `{width, rate, pipeline}` (`width` alone required: a `rate` or a
/// `pipeline` is given only to hold it) or `null`.
fn nullable_picture(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["object", "null"],
        "additionalProperties": false,
        "properties": {
            "width": { "type": "integer", "minimum": 2, "maximum": 4096 },
            "rate": { "type": ["string", "null"], "enum": ["full", "half", "keys", "off", null] },
            "pipeline": { "type": ["string", "null"] }
        },
        "required": ["width"],
        "description": "`kind: service` only: its picture's width in pixels; `rate` only to hold it (`full`, `half`: every second frame, `keys`: key frames only, `off`: no picture), else absent or `null`: the full rate, stepped down when the host cannot keep it; `pipeline` only to hold it to a row of the decoder's `av` file, else absent or `null`: placed by the node. `null` is 640 pixels wide, its rate and pipeline the node's."
    })
}

/// `job_attach`'s `sound`: a track's language, `off`, or `null`.
fn nullable_sound(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "`kind: service` only: the audio track's `language`, or `off` for no sound; `null` is the first track."
    })
}

/// The language a `job_attach` passing `null` transcribes.
pub const ATTACH_LANGUAGE_DEFAULT: &str = "en";

/// The stage kind of a row that rides a job's packets: `zeta-ext`'s `packet_rider`, whose
/// one input is the parent's packet stream and whose one output is the row's events.
pub const PACKET_RIDER_KIND: &str = "packet_rider";

/// Whether `code` is a BCP-47 tag as `job_attach` takes it:
/// `^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$`.
pub fn is_bcp47(code: &str) -> bool {
    let mut parts = code.split('-');
    let primary = parts.next().unwrap_or("");
    (2..=3).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_lowercase())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `ssb_demod` audio bandwidth, Hz, used by the `ssb_demod` job kind.
pub const SSB_AUDIO_BANDWIDTH_HZ: u64 = 2_800;

/// The parameters a demodulator row gives its kind when a start names none; `None` for
/// each the kind has no such parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemodDefaults {
    pub deviation_hz: Option<u64>,
    pub audio_lowpass_hz: Option<u64>,
    pub deemphasis_us: Option<u64>,
    pub audio_bandwidth_hz: Option<u64>,
}

/// The plan's deviation at `center_hz` on a plan channel of `region`, for a job of `kind`
/// that runs the built-in `fm_demod` (`fm_demod` itself, or any row whose `builtin` is
/// `fm_demod`, as a choice sizes one); `None` for any other kind, or off a plan channel.
pub(crate) fn fm_plan_deviation(
    kind: &JobKind,
    modes: &ModeRegistry,
    center_hz: u64,
    region: &str,
) -> Option<Hz> {
    let fm = kind.demod(modes).is_some_and(|(b, _)| b == "fm_demod");
    fm.then(|| crate::plans::plan_deviation_at(center_hz, region))
        .flatten()
        .map(Hz)
}

/// The defaults of the demodulator row `row_id` of `modes`: its `params`, each missing
/// one the constant of the kind its `builtin` names (the row's own id when it has no
/// ready `builtin` row, as when the registry holds none).
pub fn demod_defaults(modes: &ModeRegistry, row_id: &str) -> DemodDefaults {
    let row = modes
        .get(row_id)
        .filter(|m| m.state == ModeState::Ready)
        .and_then(|m| match &m.row.decoder {
            Some(Decoder::Builtin(b)) => Some(b),
            _ => None,
        });
    let kind = row.map_or(row_id, |b| b.builtin.as_str());
    let (dev, low, deemph, bw) = match kind {
        "fm_demod" => (
            Some(FM_DEVIATION_DEFAULT_HZ),
            Some(FM_AUDIO_LOWPASS_HZ),
            Some(FM_DEEMPHASIS_US),
            None,
        ),
        "wfm_demod" => (
            Some(WFM_DEVIATION_DEFAULT_HZ),
            None,
            Some(WFM_DEEMPHASIS_US),
            None,
        ),
        "ssb_demod" => (None, None, None, Some(SSB_AUDIO_BANDWIDTH_HZ)),
        _ => (None, None, None, None),
    };
    let param = |key: &str, default: Option<u64>| {
        default.map(|d| {
            row.and_then(|b| b.params.get(key))
                .and_then(|v| v.as_u64())
                .unwrap_or(d)
        })
    };
    DemodDefaults {
        deviation_hz: param("deviation_hz", dev),
        audio_lowpass_hz: param("audio_lowpass_hz", low),
        deemphasis_us: param("deemphasis_us", deemph),
        audio_bandwidth_hz: param("audio_bandwidth_hz", bw),
    }
}

/// The graph of the demodulator kind `builtin` at `tuning` (`out` the channel rate):
/// the request's `deviation_hz` and `sideband`, else the row's `defaults`.
fn demod_graph(
    builtin: &str,
    defaults: &DemodDefaults,
    tuning: Tuning,
    out: u64,
    (deviation_hz, sideband): (Option<Hz>, Option<Sideband>),
) -> Graph {
    let bw = tuning.bandwidth_hz.0;
    let (channel, demod) = (NodeId::new(), NodeId::new());
    let mut channel_params = serde_json::json!({
        "center_hz": tuning.center_hz.0,
        "bandwidth_hz": bw,
        "out_rate_hz": out,
    });
    let deviation = |fallback: u64| {
        deviation_hz
            .map(|d| d.0)
            .or(defaults.deviation_hz)
            .unwrap_or(fallback)
    };
    let (kind, demod_params) = match builtin {
        "fm_demod" => {
            let mut p = serde_json::json!({
                "deviation_hz": deviation(FM_DEVIATION_DEFAULT_HZ),
                "audio_rate_hz": AUDIO_RATE_HZ,
                "squelch_db": null,
                "squelch": true,
                "audio_lowpass_hz": defaults.audio_lowpass_hz.unwrap_or(FM_AUDIO_LOWPASS_HZ),
                "deemphasis_us": defaults.deemphasis_us.unwrap_or(FM_DEEMPHASIS_US),
                "denoise": false,
            });
            // On a plan channel, with room for both neighbours at the channel rate: the
            // adjacent-channel guard (the channel cut three raster steps wide).
            if let Some((plan, _)) = crate::plans::channel_at(tuning.center_hz.0) {
                let g = crate::plans::adjacent_hz(plan);
                if bw + 2 * g <= out {
                    channel_params["wide_hz"] = (bw + 2 * g).into();
                    p["guard_hz"] = g.into();
                    p["guard_db"] = crate::plans::GUARD_DB_DEFAULT.into();
                    p["channel_hz"] = bw.into();
                }
            }
            ("nbfm_demod", p)
        }
        "wfm_demod" => (
            "wfm_demod",
            serde_json::json!({
                "deviation_hz": deviation(WFM_DEVIATION_DEFAULT_HZ),
                "audio_rate_hz": AUDIO_RATE_HZ,
                "deemphasis_us": defaults.deemphasis_us.unwrap_or(WFM_DEEMPHASIS_US),
                "stereo": false,
            }),
        ),
        "am_demod" => (
            "am_demod",
            serde_json::json!({
                "audio_rate_hz": AUDIO_RATE_HZ,
                "squelch_db": null,
                "squelch": true,
                "denoise": false,
            }),
        ),
        _ => (
            "ssb_demod",
            serde_json::json!({
                "sideband": sideband.unwrap_or(Sideband::Usb),
                "audio_rate_hz": AUDIO_RATE_HZ,
                "audio_bandwidth_hz": defaults.audio_bandwidth_hz.unwrap_or(SSB_AUDIO_BANDWIDTH_HZ),
                "denoise": false,
            }),
        ),
    };
    Graph {
        id: GraphId::new(),
        nodes: vec![
            GraphNode {
                id: channel.clone(),
                kind: "channel".into(),
                params: channel_params,
            },
            GraphNode {
                id: demod.clone(),
                kind: kind.into(),
                params: demod_params,
            },
        ],
        edges: vec![Edge {
            from: channel,
            to: demod,
            kind: StreamKind::Iq,
        }],
    }
}

/// The schema of a `classify` answer's `features`: the feature record, every member
/// written (`null` when not measured), or `null`.
fn nullable_features(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut s = crate::types::nullable::<crate::classify::FeatureRecord>(g);
    crate::knowledge::require_all(&mut s);
    s
}

/// A result variant's `value` requires every property, its `#[serde(default)]` ones
/// included: they are always written, and defaulted only for an older node's answer.
fn require_all_value(schema: &mut schemars::Schema) {
    let value = schema
        .get_mut("properties")
        .and_then(|p| p.get_mut("value"))
        .and_then(|v| <&mut schemars::Schema>::try_from(v).ok());
    if let Some(value) = value {
        crate::knowledge::require_all(value);
    }
}

/// `plan_start` and `jobs_stop` require their `group`, after `channels` (or `plan`, where
/// there is no `channels`), and show no default for it; it still defaults to `null` when a
/// request from before it leaves it out.
fn require_group(schema: &mut schemars::Schema) {
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| f != "group");
        let after = |name: &str| req.iter().position(|f| f == name);
        let at = after("channels")
            .or_else(|| after("plan"))
            .map_or(req.len(), |i| i + 1);
        req.insert(at, "group".into());
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties")
        && let Some(serde_json::Value::Object(p)) = props.get_mut("group")
    {
        p.remove("default");
    }
}

/// `plan_start` requires its `group` ([`require_group`]) and its `speech_level`, after
/// `sideband` as `job_start` lists it with its look, and shows no default for it; it still
/// defaults to `null` when a request from before it leaves it out.
fn require_plan_start(schema: &mut schemars::Schema) {
    require_group(schema);
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| f != "speech_level");
        let at = req
            .iter()
            .position(|f| f == "sideband")
            .map_or(req.len(), |i| i + 1);
        req.insert(at, "speech_level".into());
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties")
        && let Some(serde_json::Value::Object(p)) = props.get_mut("speech_level")
    {
        p.remove("default");
    }
}

/// `modes_list` requires its `family`, `state` and `role`, in that order, and shows no
/// default for them; each still defaults to `null` when a request leaves it out.
fn require_modes_filters(schema: &mut schemars::Schema) {
    const FIELDS: [&str; 3] = ["family", "state", "role"];
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| !FIELDS.iter().any(|n| f == n));
        req.extend(FIELDS.iter().map(|n| (*n).into()));
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties") {
        for n in FIELDS {
            if let Some(serde_json::Value::Object(p)) = props.get_mut(n) {
                p.remove("default");
            }
        }
    }
}

/// `job_retune` requires its `bin_hz`, after `bandwidth_hz`, and shows no default for
/// it, as `job_start` does its look ([`require_the_look`]); it still defaults to
/// `null` when a request from before it leaves it out.
fn require_retune_bin_hz(schema: &mut schemars::Schema) {
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| f != "bin_hz");
        let at = req
            .iter()
            .position(|f| f == "bandwidth_hz")
            .map_or(req.len(), |i| i + 1);
        req.insert(at, "bin_hz".into());
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties")
        && let Some(serde_json::Value::Object(p)) = props.get_mut("bin_hz")
    {
        p.remove("default");
    }
}

/// `job_attach` requires its `language`, `stream`, `service`, `picture` and `sound`, in
/// that order after `kind` and `job`, and shows no default for them: a strict tool lists
/// every field. `language` must be given (if only as `null`); the others still default to
/// `null` when a request from before them leaves them out.
fn require_attach_stream(schema: &mut schemars::Schema) {
    const LATER: [&str; 5] = ["language", "stream", "service", "picture", "sound"];
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| !LATER.iter().any(|l| f == l));
        req.extend(LATER.map(serde_json::Value::from));
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties") {
        for name in LATER {
            if let Some(serde_json::Value::Object(p)) = props.get_mut(name) {
                p.remove("default");
            }
        }
    }
}

/// `capture_decode` requires its `packets` and `options`, after `handler`, and shows
/// no default for them; they still default to `false` and `null` when a request
/// leaves them out.
fn require_packets(schema: &mut schemars::Schema) {
    for f in ["packets", "options"] {
        if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
            req.retain(|r| r != f);
            let at = req
                .iter()
                .position(|r| r == "handler")
                .map_or(req.len(), |i| i + 1);
            req.insert(at, f.into());
        }
        if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties")
            && let Some(serde_json::Value::Object(p)) = props.get_mut(f)
        {
            p.remove("default");
        }
    }
}

/// `job_start`'s `handler`, `needs`, `options` and `beside`, required last in its schema.
const HANDLER_FIELDS: [&str; 4] = ["handler", "needs", "options", "beside"];
/// `job_start`'s `choose`, required after the handler fields.
const CHOOSE_FIELD: &str = "choose";

/// `job_start` requires its look, `dwell_ms`, `average`, `bits`, `method` and
/// `bin_hz`, then `audio_policy`, `speech_level` and `dwell_scale`, after `sideband` (the field order
/// agents read), and like `deviation_hz` shows no default for them; they still default
/// to `null` when a request from before them leaves them out. So too `handler`, `needs`,
/// `options` and `beside`, after `replace` (`null`, `[]`, `{}` and `null` when left
/// out), then `choose` (`null` when left out).
fn require_the_look(schema: &mut schemars::Schema) {
    const LOOK: [&str; 8] = [
        "dwell_ms",
        "average",
        "bits",
        "method",
        "bin_hz",
        "audio_policy",
        "speech_level",
        "dwell_scale",
    ];
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required") {
        req.retain(|f| !LOOK.iter().any(|l| f == l));
        let at = req
            .iter()
            .position(|f| f == "sideband")
            .map_or(req.len(), |i| i + 1);
        for (k, f) in LOOK.iter().enumerate() {
            req.insert(at + k, (*f).into());
        }
        // The handler fields last, after `replace`, then `choose`.
        for f in HANDLER_FIELDS.iter().chain(&[CHOOSE_FIELD]) {
            req.retain(|r| r != f);
            req.push((*f).into());
        }
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties") {
        for f in LOOK.iter().chain(&HANDLER_FIELDS).chain(&[CHOOSE_FIELD]) {
            if let Some(serde_json::Value::Object(p)) = props.get_mut(*f) {
                p.remove("default");
            }
        }
    }
}

/// `set_start`'s schema requires `prefer` and shows no default for it, as every field an
/// agent reads is required; a request from before it that leaves it out reads `[]`.
fn require_prefer(schema: &mut schemars::Schema) {
    require_flag(schema, "prefer");
}

/// An op's schema requires its flag `name` and shows no default for it, so a tool call
/// always states it; a request that leaves it out reads `false`.
fn require_flag(schema: &mut schemars::Schema, name: &str) {
    if let Some(serde_json::Value::Array(req)) = schema.get_mut("required")
        && !req.iter().any(|f| f == name)
    {
        req.push(name.into());
    }
    if let Some(serde_json::Value::Object(props)) = schema.get_mut("properties")
        && let Some(serde_json::Value::Object(p)) = props.get_mut(name)
    {
        p.remove("default");
    }
}

/// `source_ensure` requires `widen` ([`require_flag`]); a request from before the field
/// leaves it out and reads `false`.
fn require_widen(schema: &mut schemars::Schema) {
    require_flag(schema, "widen");
}

/// `host` requires `probe` ([`require_flag`]).
fn require_probe(schema: &mut schemars::Schema) {
    require_flag(schema, "probe");
}

/// `job_list` requires `all` ([`require_flag`]); a request from before the field leaves
/// it out and reads `false`.
fn require_all_flag(schema: &mut schemars::Schema) {
    require_flag(schema, "all");
}

/// Schema of a required `Option<String>`: `["string","null"]`.
fn nullable_string(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "The port's unrecoverable failure (`Port::fault`); `null` when healthy. Jobs on a faulted source fail with it; a successful tune clears it."
    })
}

/// `fm_demod` peak deviation when a job start passes `null`.
pub const FM_DEVIATION_DEFAULT_HZ: u64 = 5_000;
/// `wfm_demod` peak deviation when a job start passes `null` (broadcast FM).
pub const WFM_DEVIATION_DEFAULT_HZ: u64 = 75_000;
/// `wfm_demod` de-emphasis time constant, µs (Australia and Europe).
pub const WFM_DEEMPHASIS_US: u64 = 50;
const FM_DEVIATION_MIN_HZ: u64 = 100;
const FM_DEVIATION_MAX_HZ: u64 = 75_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ServiceSelector {
    Id(u16),
    Name(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServicePicture {
    pub width: u16,
    // `rate` and `pipeline` may be left out (`nullable_picture` requires `width` alone).
    /// The rate it is held at; `None` is the full rate, stepped down when the host cannot
    /// keep it (spec 5.6). Left out of what is sent when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<PictureRate>,
    /// The decoder's picture pipeline to run, a row of `handlers/ffmpeg.json` or of an
    /// operator's `av` file; `None` is `jpeg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PictureRate {
    Full,
    Half,
    Keys,
    Off,
}

/// Built-in job kinds; each expands to a graph. `fm_demod`, `wfm_demod` and
/// `aprs_decode`, `pocsag_decode`, `rds_decode`, `acars_decode` and `adsb_decode` channelise the job band at the narrowest exact divisor of the source rate
/// that is at least 48 kHz and at least the band; `spectrum` covers the whole
/// capture band. `measure` channelises the job band the same way and
/// measures only that band, reporting its absolute `center_hz`. `scan`
/// time-shares the radio across a band wider than one capture: it expands to
/// one `fft` node whose mask params the node fills in; the node steps the source across the band (see [`scan_steps`]),
/// takes a dwell of settled samples at each step ([`SCAN_DWELL_MS`] by default, never
/// under [`SCAN_MIN_FRAMES`] FFT frames, see [`scan_dwell_samples`]) as soon as the ring
/// holds it, hands it to the `fft` stage off the tune's path, and emits spectrum rows
/// (one a step under [`SCAN_ROWS_DWELL_MS`]) tagged with each step's `center_hz` while
/// holding the whole band, so every other request on the source is a conflict until the
/// scan is stopped.
/// `identify` also expands to no graph: it holds a rigid lease on its band like a
/// decoder, measures it for [`IDENTIFY_MEASURE_MS`], then tries every plausible mode
/// row as a child job, in score order, publishing one `candidate` event per row and
/// ending with a verdict (see `node::identify`).
/// `watch` holds a rigid lease on its band and expands to `fft → detect` over the
/// capture (the `fft` sized as `spectrum`'s); the node runs a controller beside it that
/// identifies each signal `detect` announces and keeps the proved decoder running
/// (see `node::watch`).
/// `transcribe` and `packets` are attachable, not started on the radio: `job_attach` runs
/// them on another job's audio or packets (see [`JobKind::expand_attached`]); `job_start`
/// refuses them.
/// `capture` channelises its band as `measure` does and expands to `channel →
/// burst_capture` ([`BURST_CAPTURE_STAGE`]): the stage writes the band's bursts to the
/// node's burst store and returns, so the job ends `stopped` with `job_context.capture`.
///
/// The decoder kinds (`aprs_decode`, `pocsag_decode`, `rds_decode`, `acars_decode`,
/// `adsb_decode`) and [`JobKind::Mode`] expand from their mode rows (see
/// [`crate::modes`]); `adsb_decode`'s row refuses a band under 2 MHz (dump1090 needs most
/// of its 2.4 MHz). On the wire a kind is its name: a built-in one (see [`BUILTIN_KINDS`])
/// or any other id matching `^[a-z][a-z0-9_]*$`, which is a `Mode`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobKind {
    Service,
    Passthrough,
    Spectrum,
    FmDemod,
    WfmDemod,
    AmDemod,
    SsbDemod,
    AprsDecode,
    PocsagDecode,
    RdsDecode,
    AcarsDecode,
    AdsbDecode,
    Measure,
    Scan,
    Identify,
    /// A controller that chooses the band's job (design 5.3): step 1 from the ring at
    /// once, step 2 by replaying the ring slice through the rows that could prove
    /// otherwise. It takes no lease.
    Choose,
    Watch,
    Transcribe,
    Mix,
    Capture,
    Packets,
    /// A mode row's id that is not a built-in kind's name (an operator's row).
    Mode(ModeId),
}

/// The built-in kinds, in the order `schema` lists them: every kind but [`JobKind::Mode`].
pub static BUILTIN_KINDS: [JobKind; 21] = [
    JobKind::Passthrough,
    JobKind::Spectrum,
    JobKind::FmDemod,
    JobKind::WfmDemod,
    JobKind::AmDemod,
    JobKind::SsbDemod,
    JobKind::AprsDecode,
    JobKind::PocsagDecode,
    JobKind::RdsDecode,
    JobKind::AcarsDecode,
    JobKind::AdsbDecode,
    JobKind::Measure,
    JobKind::Scan,
    JobKind::Identify,
    JobKind::Choose,
    JobKind::Watch,
    JobKind::Transcribe,
    JobKind::Mix,
    JobKind::Capture,
    JobKind::Packets,
    JobKind::Service,
];

impl Serialize for JobKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for JobKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = std::borrow::Cow::<str>::deserialize(d)?;
        JobKind::from_name(&name).ok_or_else(|| {
            let builtins: Vec<&str> = BUILTIN_KINDS.iter().map(JobKind::name).collect();
            serde::de::Error::custom(format!(
                "unknown job kind {name:?}: expected one of {} or a mode id matching ^[a-z][a-z0-9_]*$",
                builtins.join(", ")
            ))
        })
    }
}

/// The built-in names only; [`schema`] adds the embedded mode rows' ids.
impl JsonSchema for JobKind {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "JobKind".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let names: Vec<&str> = BUILTIN_KINDS.iter().map(JobKind::name).collect();
        schemars::json_schema!({ "type": "string", "enum": names })
    }
}

/// The running job an attached chain reads, as [`JobKind::expand_attached`] needs it.
#[derive(Clone, Copy, Debug)]
pub struct AttachTo<'a> {
    /// The input job.
    pub job: &'a JobId,
    /// The stream of it the chain reads (the launch points it at the current one).
    pub stream: &'a StreamId,
    /// `transcribe`: the voice read (`None`: the main stream).
    pub voice: Option<&'a str>,
    /// `transcribe`: the input's graph denoises its audio itself ([`JobKind::graph_denoises`]).
    pub denoised: bool,
    /// `packets`: the input's centre, which the capture's comment carries.
    pub center_hz: Hz,
    /// `packets`: the id of the mode row the input expands from (`None`: a kind of no row).
    pub mode: Option<&'a str>,
    /// `packets`: that row's `access` (`None`: unrestricted, or no row).
    pub access: Option<Access>,
    /// `packets`: that row's `content` (`None`: none, or no row).
    pub content: Option<Content>,
    /// `packets`: the handler the input runs (`None`: a kind of no row, or a record from
    /// before handlers), which the capture records.
    pub handler: Option<&'a str>,
}

impl<'a> AttachTo<'a> {
    /// `stream` of `job`: its main voice, not denoised, centre 0, no row and no handler.
    pub fn new(job: &'a JobId, stream: &'a StreamId) -> Self {
        Self {
            job,
            stream,
            voice: None,
            denoised: false,
            center_hz: Hz(0),
            mode: None,
            access: None,
            content: None,
            handler: None,
        }
    }
}

/// The graph of a mix of `sources` (`None` for every source): one `mix` node, nothing
/// muted, no edges. A list is sorted and deduplicated, so a set has one spelling.
pub fn mix_graph(sources: Option<&[SourceId]>) -> Graph {
    let sources = sources.map(|s| normal_sources(s.to_vec()));
    Graph {
        id: GraphId::new(),
        nodes: vec![GraphNode {
            id: NodeId::new(),
            kind: "mix".into(),
            params: serde_json::json!({"sources": sources, "muted": []}),
        }],
        edges: vec![],
    }
}

fn normal_sources(mut sources: Vec<SourceId>) -> Vec<SourceId> {
    sources.sort_by(|a, b| a.0.cmp(&b.0));
    sources.dedup();
    sources
}

/// The set of sources `graph`'s `mix` node names, spelled as [`mix_graph`] spells it:
/// `Some(None)` for every source, `None` for a graph without a readable one.
pub(crate) fn mix_graph_sources(graph: &Graph) -> Option<Option<Vec<SourceId>>> {
    let node = graph.nodes.iter().find(|n| n.kind == "mix")?;
    let sources: Option<Vec<SourceId>> =
        serde_json::from_value(node.params.get("sources")?.clone()).ok()?;
    Some(sources.map(normal_sources))
}

impl JobKind {
    /// The kind's wire name, also recorded as the job's `kind`.
    pub fn name(&self) -> &str {
        match self {
            JobKind::Passthrough => "passthrough",
            JobKind::Spectrum => "spectrum",
            JobKind::FmDemod => "fm_demod",
            JobKind::WfmDemod => "wfm_demod",
            JobKind::AmDemod => "am_demod",
            JobKind::SsbDemod => "ssb_demod",
            JobKind::AprsDecode => "aprs_decode",
            JobKind::PocsagDecode => "pocsag_decode",
            JobKind::RdsDecode => "rds_decode",
            JobKind::AcarsDecode => "acars_decode",
            JobKind::AdsbDecode => "adsb_decode",
            JobKind::Measure => "measure",
            JobKind::Scan => "scan",
            JobKind::Identify => "identify",
            JobKind::Choose => "choose",
            JobKind::Watch => "watch",
            JobKind::Transcribe => "transcribe",
            JobKind::Mix => "mix",
            JobKind::Capture => "capture",
            JobKind::Packets => "packets",
            JobKind::Service => "service",
            JobKind::Mode(id) => &id.0,
        }
    }

    /// The built-in demodulator kind the job kind runs and the defaults its row gives it:
    /// a demodulator kind's own row, or the row of a `Mode` whose decoder is `builtin`.
    /// `None` for every other kind.
    pub(crate) fn demod(&self, modes: &ModeRegistry) -> Option<(&'static str, DemodDefaults)> {
        match self {
            JobKind::FmDemod | JobKind::WfmDemod | JobKind::AmDemod | JobKind::SsbDemod => {
                let b = DEMOD_KINDS.iter().find(|k| **k == self.name())?;
                Some((b, demod_defaults(modes, b)))
            }
            JobKind::Mode(id) => {
                let m = modes.get(&id.0)?;
                let Some(Decoder::Builtin(b)) = &m.row.decoder else {
                    return None;
                };
                let b = DEMOD_KINDS.iter().find(|k| **k == b.builtin)?;
                Some((b, demod_defaults(modes, &id.0)))
            }
            _ => None,
        }
    }

    /// The id of the mode row the kind expands from: a decoder kind's own name, a
    /// `Mode`'s id; `None` for the other built-in kinds.
    fn mode_id(&self) -> Option<&str> {
        match self {
            JobKind::AprsDecode
            | JobKind::PocsagDecode
            | JobKind::RdsDecode
            | JobKind::AcarsDecode
            | JobKind::AdsbDecode => Some(self.name()),
            JobKind::Mode(id) => Some(&id.0),
            _ => None,
        }
    }

    /// The row of `modes` the kind expands from (`None` for a kind without one), when a
    /// start that names no handler can run it ([`LoadedMode::startable`]: one of its
    /// handlers is ready, the row's own or a handler file's). A missing row is
    /// `unknown { field: "kind", value: <id>, known }`, `known` the startable built-in
    /// kinds and every row id (ready or not); a row no handler can run is
    /// `other("mode <id> is <state>: <reason>")`, the row's own state and reason.
    pub fn mode_row<'a>(&self, modes: &'a ModeRegistry) -> Result<Option<&'a ModeRow>, OpError> {
        let Some(m) = self.loaded_mode(modes)? else {
            return Ok(None);
        };
        if m.startable() {
            return Ok(Some(&m.row));
        }
        let state = match m.state {
            ModeState::Broken => "broken",
            _ => "unavailable",
        };
        Err(other(format!(
            "mode {} is {state}: {}",
            m.row.id.0,
            m.reason.as_deref().unwrap_or_default()
        )))
    }

    /// The loaded mode of `modes` the kind expands from, whatever its state (`None` for
    /// a kind without one); a missing row is `unknown`, as [`JobKind::mode_row`] words it.
    pub fn loaded_mode<'a>(
        &self,
        modes: &'a ModeRegistry,
    ) -> Result<Option<&'a LoadedMode>, OpError> {
        let Some(id) = self.mode_id() else {
            return Ok(None);
        };
        let m = modes.get(id).ok_or_else(|| {
            let mut known: Vec<String> = BUILTIN_KINDS
                .iter()
                .filter(|k| k.startable())
                .map(|k| k.name().to_string())
                .collect();
            for row in modes.ids() {
                if !known.contains(&row) {
                    known.push(row);
                }
            }
            OpError::Unknown {
                field: "kind".into(),
                value: id.to_string(),
                known,
            }
        })?;
        Ok(Some(m))
    }

    /// The handler a start of the kind runs (see [`Op::JobStart`]'s `handler` and
    /// `needs`): `None` for a kind of no mode row, which takes neither (`<kind> has no
    /// handlers`); for a mode, `named` when given (`unknown` on `handler` naming the
    /// mode's handlers when it has none of that id; `<mode>: handler <id> is <state>:
    /// <reason>` when it cannot run, `<mode>: handler <id> outputs no <kind>` when it
    /// lacks one of `needs`), else the choice of `policy` among the mode's ready handlers
    /// giving every kind of `needs`. A mode no handler can serve is refused as
    /// [`JobKind::mode_row`] refuses it when it has only the row's own handler and
    /// nothing is needed, or when it has no decoder of its own and no handler of it is
    /// ready, else `no_handler` naming each handler and why it was passed over. The answer
    /// is never the stand-in of a row with no decoder (never ready).
    pub fn start_handler(
        &self,
        named: Option<&str>,
        needs: &[StreamKind],
        modes: &ModeRegistry,
        policy: &HandlerPolicy,
    ) -> Result<Option<String>, OpError> {
        let Some(m) = self.loaded_mode(modes)? else {
            if named.is_some() || !needs.is_empty() {
                return Err(other(format!("{} has no handlers", self.name())));
            }
            return Ok(None);
        };
        use crate::modes::policy::{Refusal, choose};
        let mode = &m.row.id.0;
        if m.state == ModeState::Broken {
            self.mode_row(modes)?;
        }
        match choose(m, named, needs, policy) {
            Ok(h) => Ok(Some(h.id.clone())),
            Err(Refusal::Unknown(known)) => Err(OpError::Unknown {
                field: "handler".into(),
                value: named.unwrap_or_default().to_string(),
                known,
            }),
            Err(Refusal::Unready(why) | Refusal::Lacks(why)) => {
                Err(other(format!("{mode}: {why}")))
            }
            Err(Refusal::NoneLeft(passed)) => {
                // A row with no decoder of its own and no ready handler is refused with
                // its reason, which names each handler and why, whatever was needed.
                let only_own = (needs.is_empty() && m.handlers.len() <= 1)
                    || (!m.has_decoder() && !m.startable());
                Err(match self.mode_row(modes) {
                    Err(e) if only_own => e,
                    _ => OpError::NoHandler {
                        mode: mode.clone(),
                        passed,
                    },
                })
            }
        }
    }

    /// Whether `job_retune` may move a running job of the kind to another band: the
    /// kinds whose one band the node expands a graph for. Not a `spectrum` (it shows the
    /// capture), a `scan` (it sweeps), an `identify`, a `choose` or a `watch`
    /// (controllers), an attached `transcribe` or `packets` (its input is retuned
    /// instead) or a `mix` (it has no band).
    pub fn retunable(&self) -> bool {
        match self {
            JobKind::Passthrough
            | JobKind::FmDemod
            | JobKind::WfmDemod
            | JobKind::AmDemod
            | JobKind::SsbDemod
            | JobKind::AprsDecode
            | JobKind::PocsagDecode
            | JobKind::RdsDecode
            | JobKind::AcarsDecode
            | JobKind::AdsbDecode
            | JobKind::Measure
            | JobKind::Mode(_) => true,
            JobKind::Spectrum
            | JobKind::Scan
            | JobKind::Identify
            | JobKind::Choose
            | JobKind::Watch
            | JobKind::Transcribe
            | JobKind::Mix
            | JobKind::Capture
            | JobKind::Packets
            | JobKind::Service => false,
        }
    }

    /// Whether `job_start` may start the kind `elastic` (following the capture).
    pub fn elastic_capable(&self) -> bool {
        matches!(self, JobKind::Spectrum)
    }

    /// Whether the kind runs on another job's output (`job_attach`) rather than on the
    /// radio (`job_start`).
    pub fn attachable(&self) -> bool {
        matches!(
            self,
            JobKind::Transcribe | JobKind::Packets | JobKind::Service
        )
    }

    /// Whether `plan_start` (and a set's member) may attach the kind to every job it
    /// starts: `transcribe`, which reads a channel's audio. `packets` captures one decoder
    /// job, so it is attached with `job_attach`.
    pub fn plan_attachable(&self) -> bool {
        matches!(self, JobKind::Transcribe)
    }

    /// Whether `job_start` may start the kind on the radio: not an attachable kind, and
    /// not a `mix` (`mix_start`) or a [`GRAPH_KIND`] or [`BITS_KIND`] job (`graph_start`,
    /// `bits_start`), which have no source or band of their own.
    pub fn startable(&self) -> bool {
        !self.attachable() && !matches!(self, JobKind::Mix) && !self.leaseless_name()
    }

    /// Whether the kind is named [`GRAPH_KIND`] or [`BITS_KIND`]: no built-in kind, so it
    /// would read as a mode row's id.
    fn leaseless_name(&self) -> bool {
        matches!(self, JobKind::Mode(id) if id.0 == GRAPH_KIND || id.0 == BITS_KIND)
    }

    /// Why `job_start` refuses a kind that is not [`startable`](Self::startable).
    fn start_refusal(&self) -> OpError {
        let message = match self {
            JobKind::Mix => "mix takes no band: use mix_start".to_string(),
            k if k.leaseless_name() => {
                format!("{} takes no band: use graph_start / bits_start", k.name())
            }
            k => format!("{} attaches to a job: use job_attach", k.name()),
        };
        OpError::Other { message }
    }

    /// The graph of an attached job of this kind reading `input.stream` of `input.job`:
    /// `stream_in` then the kind's chain, joined by edges of the stream's kind. For
    /// `transcribe` (an audio stream, the voice `input.voice`, `None` its main stream):
    /// `stream_in -> denoise -> vad -> transcribe {"language"}` (and `"stream"`, the voice
    /// its events then carry, when one is named), without the `denoise` when
    /// `input.denoised` (the input's demodulator runs RNNoise itself: see
    /// [`graph_denoises`]). For `packets` (a packet stream; `language` unused): `stream_in
    /// -> packet_capture {"job", "center_hz", "mode", "access", "handler"}`, the input's
    /// id, centre, mode row, its access and the handler the input runs (left out when it
    /// has none), which the launch refreshes from the input on every relaunch. `service`
    /// is refused (`other("service needs a service from the multiplex's list: use
    /// job_attach")`): its graph is [`service_graph`]'s. A kind that is not
    /// [`attachable`](Self::attachable) is `other("<kind> is not attachable")`.
    pub fn expand_attached(&self, input: &AttachTo, language: &str) -> Result<Graph, OpError> {
        let (stream_kind, chain): (StreamKind, Vec<(&str, serde_json::Value)>) = match self {
            JobKind::Transcribe => {
                let mut transcribe = serde_json::json!({"language": language});
                if let Some(v) = input.voice {
                    transcribe["stream"] = v.into();
                }
                let mut chain = vec![("vad", serde_json::json!({})), ("transcribe", transcribe)];
                if !input.denoised {
                    chain.insert(0, ("denoise", serde_json::json!({})));
                }
                (StreamKind::Audio, chain)
            }
            JobKind::Packets => {
                let mut capture = serde_json::json!({
                    "job": input.job.0,
                    "center_hz": input.center_hz.0,
                    "mode": input.mode,
                    "access": input.access,
                });
                // Named only when there is one: a capture of no row's job is as before.
                if let Some(c) = input.content {
                    capture["content"] = c.word().into();
                }
                if let Some(h) = input.handler {
                    capture["handler"] = h.into();
                }
                (
                    StreamKind::Packet,
                    vec![(crate::packet_capture::PACKET_CAPTURE_KIND, capture)],
                )
            }
            // Its chain needs the service chosen from the multiplex's list.
            JobKind::Service => {
                return Err(OpError::Other {
                    message: "service needs a service from the multiplex's list: use job_attach"
                        .into(),
                });
            }
            _ => {
                return Err(OpError::Other {
                    message: format!("{} is not attachable", self.name()),
                });
            }
        };
        let mut nodes = vec![GraphNode {
            id: NodeId::new(),
            kind: crate::stream_in::STREAM_IN_KIND.into(),
            params: serde_json::json!({
                "job": input.job.0,
                "kind": stream_kind,
                "stream": input.stream.0,
            }),
        }];
        nodes.extend(chain.into_iter().map(|(kind, params)| GraphNode {
            id: NodeId::new(),
            kind: kind.into(),
            params,
        }));
        let edges = nodes
            .windows(2)
            .map(|w| Edge {
                from: w[0].id.clone(),
                to: w[1].id.clone(),
                kind: stream_kind,
            })
            .collect();
        Ok(Graph {
            id: GraphId::new(),
            nodes,
            edges,
        })
    }

    /// Whether `graph` denoises its audio itself: a demodulator node with `denoise: true`
    /// (`nbfm_demod`, `am_demod`, `ssb_demod`), or a `denoise` stage.
    pub fn graph_denoises(graph: &Graph) -> bool {
        graph.nodes.iter().any(|n| {
            n.kind == "denoise" || n.params.get("denoise").and_then(|v| v.as_bool()) == Some(true)
        })
    }

    /// The kind recorded as `name` (see [`JobKind::name`]): a built-in kind, else a
    /// `Mode` when `name` is a mode id (`^[a-z][a-z0-9_]*$`), else `None`.
    pub fn from_name(name: &str) -> Option<JobKind> {
        BUILTIN_KINDS
            .iter()
            .find(|k| k.name() == name)
            .cloned()
            .or_else(|| is_mode_id(name).then(|| JobKind::Mode(ModeId(name.into()))))
    }

    /// [`JobKind::expand`] again for a resumed job whose `stored` graph was expanded for
    /// another source rate: its `deviation_hz` and `sideband` are read back from the
    /// stored graph's node params (absent: the kind's default), and a demodulator's
    /// `squelch_db` and `squelch`, its adjacent-channel guard's `guard_hz`, `guard_db` and
    /// `channel_hz`, and a channel's `wide_hz` (as `graph_put` may have set them) are
    /// carried to the node of the same stage kind when `expand` writes the key (absent
    /// from `stored`: the defaults `expand` writes). A `watch`'s `detect` node keeps its
    /// stored params whole. `opts` are the job record's ([`JobRecord::start_opts`]): a
    /// row naming `"$audio_policy"` is filled with its `audio_policy` (`null`:
    /// `first_active`), one naming `"$speech_level"` with its `speech_level` (`null`: the
    /// row's default), and a mode is run by its `handler` (`None`: the row's own, a record
    /// from before handlers).
    #[allow(clippy::too_many_arguments)]
    pub fn reexpand(
        &self,
        source: &SourceId,
        tuning: Tuning,
        source_rate_hz: Hz,
        bank_bin_rate_hz: Option<u64>,
        stored: &Graph,
        opts: StartOpts<Option<&str>>,
        options: &BTreeMap<String, serde_json::Value>,
        modes: &ModeRegistry,
    ) -> Result<Graph, OpError> {
        self.reexpand_carrying(
            source,
            tuning,
            source_rate_hz,
            bank_bin_rate_hz,
            stored,
            opts,
            options,
            modes,
            &CARRIED_PARAMS,
        )
    }

    /// The `deviation_hz` and `sideband` a graph was expanded with, read back from
    /// its demodulator nodes (`None` for each the graph has no node for).
    pub fn start_params(&self, graph: &Graph) -> (Option<u64>, Option<Sideband>) {
        let param = |key: &str| graph.nodes.iter().find_map(|n| n.params.get(key).cloned());
        (
            param("deviation_hz").and_then(|v| v.as_u64()),
            param("sideband").and_then(|v| serde_json::from_value(v).ok()),
        )
    }

    /// [`JobKind::reexpand`] carrying only the params named in `carried` (a retune
    /// passes [`RETUNE_CARRIED_PARAMS`]); the rest take the values `expand` derives.
    /// `deviation_hz` and `sideband` are read back from `stored` whatever `carried` says;
    /// the audio policy, the speech level and the handler are the record's, `opts`.
    /// The record's resolved `options` are resolved against the handler `opts` names
    /// (the row's own when it names none) again before they are put on the
    /// `external_decode` node: an option that handler does not declare is refused
    /// naming it, never put on a node of a handler the map was not resolved for.
    #[allow(clippy::too_many_arguments)]
    pub fn reexpand_carrying(
        &self,
        source: &SourceId,
        tuning: Tuning,
        source_rate_hz: Hz,
        bank_bin_rate_hz: Option<u64>,
        stored: &Graph,
        opts: StartOpts<Option<&str>>,
        options: &BTreeMap<String, serde_json::Value>,
        modes: &ModeRegistry,
        carried: &[&str],
    ) -> Result<Graph, OpError> {
        let (deviation_hz, sideband) = self.start_params(stored);
        let deviation_hz = deviation_hz.map(Hz);
        let run = opts.handler;
        let mut g = self.expand_voiced(
            source,
            tuning,
            source_rate_hz,
            bank_bin_rate_hz,
            (deviation_hz, sideband),
            opts,
            modes,
        )?;
        for n in &mut g.nodes {
            let Some(old) = stored.nodes.iter().find(|o| o.kind == n.kind) else {
                continue;
            };
            // A watch's `detect` params (thresholds and policy) are the operator's whole.
            if n.kind == DETECT_STAGE {
                n.params = old.params.clone();
                continue;
            }
            // A `capture` job's `burst_capture` params (the watch's policy block, the
            // signal it records) are kept whole but for the band, derived again.
            if n.kind == BURST_CAPTURE_STAGE {
                let band = n.params.get("bandwidth_hz").cloned();
                n.params = old.params.clone();
                if let (Some(band), Some(p)) = (band, n.params.as_object_mut()) {
                    p.insert("bandwidth_hz".into(), band);
                }
                continue;
            }
            for &key in carried {
                if let (Some(v), Some(p)) = (old.params.get(key), n.params.as_object_mut())
                    && p.contains_key(key)
                {
                    p.insert(key.into(), v.clone());
                }
            }
        }
        // The options the job runs, the record's resolved map (a handler changed at a
        // relaunch has its own defaults there), given to the `external_decode` node's
        // params at every re-expansion of the graph. The map is resolved against the
        // handler the re-expansion runs — the one `opts` names, the row's own when it
        // names none — again before it is put on its node: a map naming an option that
        // handler does not declare is refused naming it (the map was resolved for one
        // handler's program; another's would run values its program never checked),
        // never carried to a node of a handler it was not resolved for.
        if !options.is_empty() {
            let resolved = check_options(self, run, modes, options)?;
            inject_options(&mut g, &resolved);
        }
        Ok(g)
    }

    /// Whether the kind's graph has a `channel` node, so depends on the source rate.
    fn channelised(&self) -> bool {
        matches!(
            self,
            JobKind::FmDemod
                | JobKind::WfmDemod
                | JobKind::AmDemod
                | JobKind::SsbDemod
                | JobKind::AprsDecode
                | JobKind::PocsagDecode
                | JobKind::RdsDecode
                | JobKind::AcarsDecode
                | JobKind::AdsbDecode
                | JobKind::Measure
                | JobKind::Capture
                | JobKind::Mode(_)
        )
    }

    /// The kind's graph for `tuning` on a source sampling at `source_rate_hz`
    /// (the port-returned `bandwidth_hz`). Kinds with a `channel` node refuse
    /// an unknown (0) rate and a band wider than [`channel_rate_hz`].
    ///
    /// `bank_bin_rate_hz` is the bin rate of the source's channel bank, if it
    /// has one (twice the bin width). A band no wider than a bin is served by
    /// the bank, so its channel rate is [`channel_rate_hz`] of the bin rate;
    /// otherwise of the source rate.
    ///
    /// A decoder kind or a `Mode` expands from its ready row of `modes` (see
    /// [`JobKind::mode_row`] and [`template::expand`]). A `scan` takes
    /// `source_rate_hz` as the source's capture (its `max_bandwidth_hz`; 0:
    /// not known), for the size its stored `fft` node says.
    ///
    /// A row naming `"$audio_policy"` gets `first_active` and one naming
    /// `"$speech_level"` its own default; see [`JobKind::expand_voiced`] for others.
    #[allow(clippy::too_many_arguments)]
    pub fn expand(
        &self,
        source: &SourceId,
        tuning: Tuning,
        source_rate_hz: Hz,
        bank_bin_rate_hz: Option<u64>,
        deviation_hz: Option<Hz>,
        sideband: Option<Sideband>,
        modes: &ModeRegistry,
    ) -> Result<Graph, OpError> {
        self.expand_voiced(
            source,
            tuning,
            source_rate_hz,
            bank_bin_rate_hz,
            (deviation_hz, sideband),
            StartOpts::default(),
            modes,
        )
    }

    /// [`JobKind::expand`] with the start params `deviation_hz` and `sideband` and the
    /// start's `opts`: a mode row naming `"$audio_policy"` is filled with the policy's
    /// name (`null`: `first_active`), one naming `"$speech_level"` with the speech level's
    /// (`null`: the row's `speech_level`). `job_start` refuses a policy or a speech level
    /// for a kind whose row does not name it before anything is expanded.
    ///
    /// A mode is run by `opts.handler` (`None`: the row's own;
    /// [`JobKind::start_handler`] gives a start's): an id the mode lacks is `unknown` on
    /// `handler`, one that cannot run `other("<mode>: handler <id> is <state>: <reason>")`.
    /// A program handler's band is checked against its own `input`
    /// ([`template::check_band`]).
    #[allow(clippy::too_many_arguments)]
    pub fn expand_voiced(
        &self,
        _source: &SourceId,
        tuning: Tuning,
        source_rate_hz: Hz,
        bank_bin_rate_hz: Option<u64>,
        (deviation_hz, sideband): (Option<Hz>, Option<Sideband>),
        opts: StartOpts<Option<&str>>,
        modes: &ModeRegistry,
    ) -> Result<Graph, OpError> {
        if !self.startable() {
            return Err(self.start_refusal());
        }
        let row = self.mode_row(modes)?;
        let bw = tuning.bandwidth_hz.0;
        let out = match bank_bin_rate_hz {
            Some(bin_rate) if bw <= bin_rate / 2 => channel_rate_hz(bin_rate, bw),
            _ => channel_rate_hz(source_rate_hz.0, bw),
        };
        if self.channelised() {
            if source_rate_hz.0 == 0 {
                return Err(OpError::Other {
                    message: "source rate unknown: tune returned bandwidth_hz 0".into(),
                });
            }
            if tuning.bandwidth_hz.0 > out {
                return Err(OpError::OutOfRange {
                    field: "bandwidth_hz".into(),
                    value: tuning.bandwidth_hz.0 as i64,
                    min: 1,
                    max: out as i64,
                    suggested: None,
                    why: None,
                });
            }
        }
        // A demodulator expands from its row's defaults: the kind's own row, or a
        // variant row naming the kind as its `builtin`.
        if let Some((builtin, defaults)) = self.demod(modes) {
            return Ok(demod_graph(
                builtin,
                &defaults,
                tuning,
                out,
                (deviation_hz, sideband),
            ));
        }
        if let Some(row) = row {
            let (h, block) = mode_handler(modes, row, opts.handler)?;
            template::check_band(row, block.as_ref(), tuning, source_rate_hz.0)?;
            // The sideband the job runs, by the handler chosen: only a demodulator
            // that is `ssb` takes one — the start's own over the demodulator's, kept
            // at a relaunch that re-chose another `ssb` handler — and any other
            // drops it with the handler that took it.
            let sideband = match block.as_ref().and_then(|b| b.demod.as_ref()) {
                Some(Demod::Ssb { sideband: own, .. }) => Some(sideband.unwrap_or(*own)),
                _ => None,
            };
            return template::expand(
                row,
                &h,
                block.as_ref(),
                tuning,
                out,
                opts.audio_policy.unwrap_or_default(),
                opts.speech_level,
                sideband,
            );
        }
        Ok(match self {
            JobKind::Transcribe | JobKind::Packets | JobKind::Service | JobKind::Mix => {
                unreachable!("refused above: not startable")
            }
            JobKind::AprsDecode
            | JobKind::PocsagDecode
            | JobKind::RdsDecode
            | JobKind::AcarsDecode
            | JobKind::AdsbDecode
            | JobKind::Mode(_) => unreachable!("expanded above from the row"),
            JobKind::Scan => Graph {
                id: GraphId::new(),
                nodes: vec![GraphNode {
                    id: NodeId::new(),
                    kind: "fft".into(),
                    params: serde_json::json!({
                        "size": spectrum_size(match source_rate_hz.0 {
                            0 => bw,
                            capture => bw.min(capture),
                        }),
                        "window": "hann",
                        "rows_per_s": SPECTRUM_ROWS_PER_S,
                    }),
                }],
                edges: vec![],
            },
            JobKind::Identify | JobKind::Choose => Graph {
                id: GraphId::new(),
                nodes: vec![],
                edges: vec![],
            },
            JobKind::Passthrough => Graph {
                id: GraphId::new(),
                nodes: vec![GraphNode {
                    id: NodeId::new(),
                    kind: "passthrough".into(),
                    params: serde_json::json!({"kind": "iq"}),
                }],
                edges: vec![],
            },
            JobKind::Measure => {
                let (channel, measure) = (NodeId::new(), NodeId::new());
                Graph {
                    id: GraphId::new(),
                    nodes: vec![
                        GraphNode {
                            id: channel.clone(),
                            kind: "channel".into(),
                            params: serde_json::json!({
                                "center_hz": tuning.center_hz.0,
                                "bandwidth_hz": tuning.bandwidth_hz.0,
                                "out_rate_hz": out,
                            }),
                        },
                        GraphNode {
                            id: measure.clone(),
                            kind: "measure".into(),
                            params: serde_json::json!({"bandwidth_hz": tuning.bandwidth_hz.0}),
                        },
                    ],
                    edges: vec![Edge {
                        from: channel,
                        to: measure,
                        kind: StreamKind::Iq,
                    }],
                }
            }
            JobKind::Capture => {
                let (channel, capture) = (NodeId::new(), NodeId::new());
                Graph {
                    id: GraphId::new(),
                    nodes: vec![
                        GraphNode {
                            id: channel.clone(),
                            kind: "channel".into(),
                            params: serde_json::json!({
                                "center_hz": tuning.center_hz.0,
                                "bandwidth_hz": tuning.bandwidth_hz.0,
                                "out_rate_hz": out,
                            }),
                        },
                        GraphNode {
                            id: capture.clone(),
                            kind: BURST_CAPTURE_STAGE.into(),
                            params: serde_json::json!({"bandwidth_hz": tuning.bandwidth_hz.0}),
                        },
                    ],
                    edges: vec![Edge {
                        from: channel,
                        to: capture,
                        kind: StreamKind::Iq,
                    }],
                }
            }
            JobKind::Watch => {
                let (fft, detect) = (NodeId::new(), NodeId::new());
                Graph {
                    id: GraphId::new(),
                    nodes: vec![
                        GraphNode {
                            id: fft.clone(),
                            kind: "fft".into(),
                            params: serde_json::json!({
                                "size": watch_fft_size(source_rate_hz.0.max(bw)),
                                "window": "hann",
                                "rows_per_s": SPECTRUM_ROWS_PER_S,
                            }),
                        },
                        GraphNode {
                            id: detect.clone(),
                            kind: DETECT_STAGE.into(),
                            params: serde_json::json!({}),
                        },
                    ],
                    edges: vec![Edge {
                        from: fft,
                        to: detect,
                        kind: StreamKind::Event,
                    }],
                }
            }
            JobKind::Spectrum => Graph {
                id: GraphId::new(),
                nodes: vec![GraphNode {
                    id: NodeId::new(),
                    kind: "fft".into(),
                    params: serde_json::json!({
                        "size": spectrum_size(tuning.bandwidth_hz.0),
                        "window": "hann",
                        "rows_per_s": SPECTRUM_ROWS_PER_S,
                    }),
                }],
                edges: vec![],
            },
            // Unreachable while `DEMOD_KINDS` and these kinds agree; an error, not a
            // panic, if they ever diverge.
            JobKind::FmDemod | JobKind::WfmDemod | JobKind::AmDemod | JobKind::SsbDemod => {
                return Err(OpError::Other {
                    message: format!("{} has no demodulator row to expand", self.name()),
                });
            }
        })
    }
}

/// The audio rate every demodulating job kind outputs; the demod stage
/// resamples from the channel rate to this.
pub const AUDIO_RATE_HZ: u64 = 48_000;

/// Target spectrum resolution: a job's FFT has about one bin per this many Hz of band.
pub const SPECTRUM_BIN_TARGET_HZ: u64 = 6_000;
/// Smallest and largest FFT size a `spectrum` (or `scan`) job uses.
pub const SPECTRUM_SIZE_MIN: u32 = 1024;
pub const SPECTRUM_SIZE_MAX: u32 = 8192;
/// Spectrum rows per second of signal time.
pub const SPECTRUM_ROWS_PER_S: u32 = 20;

/// The sample count, since a spectrum's stream (re)started, at which row `row`
/// of `rows_per_s` rows a second of `rate_hz` closes: `ceil((row + 1) × rate /
/// rows_per_s)`. The `fft` stage closes the row at the first frame ending at or
/// after it; a scan sizes a long dwell in whole rows by the same rule.
pub fn spectrum_row_boundary(row: u64, rate_hz: u64, rows_per_s: u64) -> u64 {
    (row.saturating_add(1).saturating_mul(rate_hz)).div_ceil(rows_per_s.max(1))
}

/// FFT size for a spectrum of `bandwidth_hz`: the smallest power of two at least
/// `bandwidth_hz / SPECTRUM_BIN_TARGET_HZ`, clamped to
/// `SPECTRUM_SIZE_MIN..=SPECTRUM_SIZE_MAX`.
pub fn spectrum_size(bandwidth_hz: u64) -> u32 {
    let want = bandwidth_hz.div_ceil(SPECTRUM_BIN_TARGET_HZ).max(1);
    want.checked_next_power_of_two()
        .unwrap_or(u64::MAX)
        .clamp(SPECTRUM_SIZE_MIN as u64, SPECTRUM_SIZE_MAX as u64) as u32
}

/// Target resolution of a `watch` job's FFT: finer than a spectrum's, so a ~10 kHz sonde is
/// several bins wide and the detector's centre estimate (the identify child's tuning) is
/// within a bin or so of the signal's.
pub const WATCH_BIN_TARGET_HZ: u64 = 1_500;

/// FFT size for a watch over a capture of `capture_hz`: the smallest power of two at least
/// `capture_hz / WATCH_BIN_TARGET_HZ`, clamped to `SPECTRUM_SIZE_MIN..=SPECTRUM_SIZE_MAX`
/// (4096 bins, about 1.46 kHz each, at 6 MHz).
pub fn watch_fft_size(capture_hz: u64) -> u32 {
    let want = capture_hz.div_ceil(WATCH_BIN_TARGET_HZ).max(1);
    want.checked_next_power_of_two()
        .unwrap_or(u64::MAX)
        .clamp(SPECTRUM_SIZE_MIN as u64, SPECTRUM_SIZE_MAX as u64) as u32
}

/// The dwell of settled samples a scan takes at each step, ms (the node's
/// default; `NodeConfig::scan_dwell_ms` overrides it). Never under
/// [`SCAN_MIN_FRAMES`] FFT frames (see [`scan_dwell_samples`]).
pub const SCAN_DWELL_MS: u64 = 20;
/// How long past its dwell a scan step waits for the dwell's samples before
/// the step is skipped, ms.
pub const SCAN_WAIT_MARGIN_MS: u64 = 500;
/// The longest a scan waits, under the source's gate, for a source to grant or
/// refuse its own sweep; past it the sweep is refused as `sweep start timed
/// out`, ms.
pub const SWEEP_START_TIMEOUT_MS: u64 = 5000;
/// How long a scan that ran as `source` and whose source refused its sweep at a
/// restart waits before asking again, ms: each refusal the next delay, the last
/// repeating (the KiwiSDR session's own reconnect delays).
pub const SWEEP_RETRY_MS: [u64; 5] = [1000, 2000, 4000, 8000, 16000];
/// How long a stepped scan waiting for its source (it gave way to another request,
/// or the source was held when it started) waits before it looks again when no
/// release or yield on the source woke it first, ms: a backstop, not a poll.
pub const SCAN_RESUME_RETRY_MS: u64 = 5000;
/// A dwell this long or longer is cut into `SPECTRUM_ROWS_PER_S` rows a second;
/// a shorter one is one row a step, ms.
pub const SCAN_ROWS_DWELL_MS: u64 = 100;
/// The fewest FFT frames a scan's dwell holds.
pub const SCAN_MIN_FRAMES: u64 = 4;
/// The longest dwell a scan's `dwell_ms` may ask for, ms.
pub const SCAN_DWELL_MAX_MS: u64 = 5000;
/// The most sweeps a scan's `average` may take.
pub const SCAN_AVERAGE_MAX: u32 = 64;
/// The widest bin a scan's `bin_hz` may ask of a source that sweeps for itself, Hz.
pub const SCAN_BIN_MAX_HZ: u64 = 1_000_000;

/// The samples a scan step of `dwell_ms` takes at `rate_hz` with FFT frames of
/// `size`, and the dwell they are in ms (rounded to nearest), in whole frames.
/// A dwell under [`SCAN_ROWS_DWELL_MS`] is one row of
/// `max(SCAN_MIN_FRAMES, floor(dwell_ms × rate / 1000 / size))` frames, so on a
/// narrow source a short dwell is raised to four frames (341 ms of a 12 kHz
/// channel at 1024). A dwell of `SCAN_ROWS_DWELL_MS` or more (asked, or raised
/// to it) is cut into `SPECTRUM_ROWS_PER_S` rows a second, so it is sized in
/// whole rows instead: the frames at which the `fft` stage closes row `n - 1`
/// ([`spectrum_row_boundary`]), for the fewest `n` covering the dwell
/// (`ceil(dwell_ms × 20 / 1000)` rows) and holding at least the frames above;
/// no frame the step waited for is left in a partial row.
pub fn scan_dwell_samples(dwell_ms: u64, rate_hz: u64, size: u32) -> (u64, u64) {
    let (rate, size) = (rate_hz.max(1), u64::from(size.max(1)));
    let ms = |samples: u64| (samples * 1000 + rate / 2) / rate;
    let frames = (dwell_ms.saturating_mul(rate) / 1000 / size).max(SCAN_MIN_FRAMES);
    if dwell_ms < SCAN_ROWS_DWELL_MS && ms(frames * size) < SCAN_ROWS_DWELL_MS {
        return (frames * size, ms(frames * size));
    }
    let rps = u64::from(SPECTRUM_ROWS_PER_S);
    // Rows `n` closes on more than `frames - 1` frames once `n × rate / rps` exceeds
    // `(frames - 1) × size`.
    let rows = (dwell_ms.saturating_mul(rps).div_ceil(1000))
        .max((frames - 1) * size * rps / rate + 1)
        .max(1);
    let frames = spectrum_row_boundary(rows - 1, rate, rps).div_ceil(size);
    (frames * size, ms(frames * size))
}

/// [`scan_dwell_samples`] capped to `max_samples` (the source's ring: a longer run
/// could never be read from it), in whole frames and, for a dwell cut into rows
/// (`SCAN_ROWS_DWELL_MS` or more), in whole rows: the most rows whose frames fit.
/// The four-frame floor yields to the cap, which is never under one frame.
pub fn scan_dwell_within(dwell_ms: u64, rate_hz: u64, size: u32, max_samples: u64) -> (u64, u64) {
    let (samples, ms) = scan_dwell_samples(dwell_ms, rate_hz, size);
    if samples <= max_samples {
        return (samples, ms);
    }
    let (rate, size) = (rate_hz.max(1), u64::from(size.max(1)));
    let ms = |samples: u64| (samples * 1000 + rate / 2) / rate;
    let fit = (max_samples / size).max(1);
    if ms(fit * size) < SCAN_ROWS_DWELL_MS {
        return (fit * size, ms(fit * size));
    }
    // Row `n - 1` closes at `ceil(n × rate / rps)` samples: the most rows whose
    // closing frame is within `fit` frames.
    let rps = u64::from(SPECTRUM_ROWS_PER_S);
    let frames = match fit * size * rps / rate {
        0 => fit,
        n => spectrum_row_boundary(n - 1, rate, rps).div_ceil(size),
    };
    (frames * size, ms(frames * size))
}

/// The rows a scan step of `samples` (a dwell of `dwell_ms`, as
/// [`scan_dwell_within`] gives them) at `rate_hz` publishes: one under
/// [`SCAN_ROWS_DWELL_MS`], else the `SPECTRUM_ROWS_PER_S` rows a second that
/// close within it ([`spectrum_row_boundary`]), at least one.
pub fn scan_rows_per_step(samples: u64, dwell_ms: u64, rate_hz: u64) -> u64 {
    if dwell_ms < SCAN_ROWS_DWELL_MS {
        return 1;
    }
    (samples * u64::from(SPECTRUM_ROWS_PER_S) / rate_hz.max(1)).max(1)
}

/// The share of the node's ring budget a scan's averages may hold: an eighth
/// (512 MiB of the default 4 GiB).
pub fn scan_average_budget_bytes(ring_budget_bytes: u64) -> u64 {
    ring_budget_bytes / 8
}

/// The `average` in force for a scan asked for `asked`: the averages keep
/// `average` rows of `bins` bytes for each of `rows_per_step` rows of each of
/// `steps` steps (both grids' steps when the grid alternates), so it is at most
/// `floor(budget_bytes / (steps × rows_per_step × bins))`, and at least 1.
pub fn scan_average_in_force(
    asked: u32,
    budget_bytes: u64,
    steps: u64,
    rows_per_step: u64,
    bins: u64,
) -> u32 {
    let per_sweep = steps
        .saturating_mul(rows_per_step)
        .saturating_mul(bins)
        .max(1);
    let fits = (budget_bytes / per_sweep).min(u64::from(u32::MAX)) as u32;
    asked.min(fits).max(1)
}

/// How much of the ring, in ms, an `identify` job measures (layer 1) before it scores
/// the mode rows.
pub const IDENTIFY_MEASURE_MS: u64 = 1_000;

/// The factors a watch's identify runs on one signal multiply each tried row's
/// `identify.dwell_ms` by, its `dwell_scale`: the first try, the second, the third and
/// later. A frame that comes only now and then (a weak sonde) is missed by one short
/// dwell and caught by a longer one; 5, 15 then 30 s for a 5 s row.
pub const IDENTIFY_DWELL_SCALES: [u32; 3] = [1, 3, 6];
/// The largest `dwell_scale` an identify takes: [`IDENTIFY_DWELL_SCALES`]' last.
pub const IDENTIFY_DWELL_SCALE_MAX: u32 = IDENTIFY_DWELL_SCALES[IDENTIFY_DWELL_SCALES.len() - 1];
/// No scaled dwell is longer than this, ms, unless the row's own `dwell_ms` already is.
pub const IDENTIFY_DWELL_CAP_MS: u64 = 60_000;

/// How long an identify run waits on a row whose `identify.dwell_ms` is `row_dwell_ms`
/// under `dwell_scale`: the two multiplied, at most [`IDENTIFY_DWELL_CAP_MS`]; a row whose
/// own dwell is longer than the cap gets its own, unscaled.
pub fn identify_dwell_ms(row_dwell_ms: u64, dwell_scale: u32) -> u64 {
    match row_dwell_ms > IDENTIFY_DWELL_CAP_MS {
        true => row_dwell_ms,
        false => row_dwell_ms
            .saturating_mul(u64::from(dwell_scale))
            .min(IDENTIFY_DWELL_CAP_MS),
    }
}

/// Full width of the DC notch a scan masks on local hardware, in Hz: bins within
/// half of this of each capture's centre are masked (the `fft` stage's
/// `notch_hz`). Measured 2026-11-01: the HackRF One's DC artefact is a 3-bin
/// needle at every rate (11.7 kHz over 6 dB at 4096 bins of 16 Msps, 2.9 kHz at
/// 1 Msps), the B210's 5-6 kHz over 6 dB and 9-15 kHz over 3 dB; 50 kHz is four
/// times the widest and the same width as `MEASURE_DC_MASK_HZ` either side.
pub const SCAN_NOTCH_HZ: u64 = 50_000;
/// Half-width of the DC mask a `measure` job applies, in Hz.
pub const MEASURE_DC_MASK_HZ: u64 = 25_000;

/// Whether the source is a local radio (a SoapySDR device): neither remote nor
/// push. A recording has `push: true`; a Kiwi, a `--source-node` and a VRT
/// sender are `remote`.
pub fn local_hardware(caps: &Capabilities) -> bool {
    !caps.remote && !caps.push
}

/// A usable fraction as the scan takes it: in `0.5..=1.0` (a record saying
/// otherwise is clamped; one saying nothing a number reads 1.0), in whole
/// parts per billion, so a decimal fraction is exact.
fn usable_ppb(usable: f64) -> u64 {
    let u = if usable.is_nan() {
        1.0
    } else {
        usable.clamp(0.5, 1.0)
    };
    (u * 1e9).round() as u64
}

/// The fraction of a capture's bins at each edge that a usable fraction of
/// `usable` leaves unused: `(1 − usable) / 2` (to the nearest 1e-9, so 0.9
/// gives 0.05).
pub fn scan_edge_mask(usable: f64) -> f64 {
    (1_000_000_000 - usable_ppb(usable)) as f64 / 2e9
}

/// The scan mask `(notch_hz, edge_mask)` a source gets by default:
/// [`SCAN_NOTCH_HZ`] on local hardware (else no notch), and the edges its
/// `usable_fraction` leaves unused ([`scan_edge_mask`]).
pub fn scan_mask_default(caps: &Capabilities) -> (u64, f64) {
    let notch = if local_hardware(caps) {
        SCAN_NOTCH_HZ
    } else {
        0
    };
    (notch, scan_edge_mask(*caps.usable_fraction.value()))
}

/// The notch actually applied for a scan step of `step_hz`: `0` when the step
/// is under four notch widths (the notch would eat the capture), else
/// `notch_hz`.
pub fn scan_notch_in_force(step_hz: u64, notch_hz: u64) -> u64 {
    if step_hz < notch_hz.saturating_mul(4) {
        0
    } else {
        notch_hz
    }
}

/// The edge mask actually applied: the edges a usable fraction of `usable`
/// leaves unused ([`scan_edge_mask`]) always, so the rows never show the front
/// end's roll-off; when the scan's grid alternates, the configured `edge_mask`
/// instead where it is wider. A one-step scan takes no more than the unused
/// edges, which lie outside its span ([`scan_grid`]): it has no other sweep and
/// no neighbour to fill a wider mask in, so that would hide signal for good.
pub fn scan_edge_mask_in_force(alternates: bool, edge_mask: f64, usable: f64) -> f64 {
    let unused = scan_edge_mask(usable);
    if alternates {
        edge_mask.max(unused)
    } else {
        unused
    }
}

/// The two step lists a scan alternates between (see [`scan_grid`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ScanGrid {
    /// Sweeps 0, 2, 4, ...
    pub even: Vec<Tuning>,
    /// Sweeps 1, 3, 5, ...: the even grid shifted down by a quarter stride.
    pub odd: Vec<Tuning>,
    /// How far one step's centre is from the next's, Hz: the usable part of a
    /// capture (a one-step grid: the span).
    pub stride_hz: u64,
}

impl ScanGrid {
    /// Whether the odd grid differs from the even one.
    pub fn alternates(&self) -> bool {
        self.odd != self.even
    }

    /// The steps of sweep number `sweep`.
    pub fn steps(&self, sweep: u64) -> &[Tuning] {
        if sweep.is_multiple_of(2) {
            &self.even
        } else {
            &self.odd
        }
    }

    /// How far the odd grid sits below the even one: a quarter stride.
    pub fn shift_hz(&self) -> u64 {
        self.stride_hz / 4
    }
}

/// The grids a scan of `span` takes on a source with `caps`. A capture of `w =
/// max_bandwidth_hz` is flat over its usable part, `stride = floor(usable_fraction
/// × w)`. A span wider than the stride takes steps of the whole capture that
/// advance by the stride. A span no wider than the stride is one step, asking
/// for `min(w, ceil(span / usable_fraction))`, so its usable part covers the
/// span and the unused edges it masks ([`scan_edge_mask_in_force`]) lie
/// outside it (with the whole capture usable, a step exactly as wide as the
/// span); its stride is the span. The even grid is centred at `start +
/// stride/2 + i·stride` for `i < n = ceil(bandwidth_hz / stride)`, where `start`
/// is the span's lower edge, so the usable parts of the steps tile the span and
/// the unused edges (masked) overlap the neighbours'.
/// The odd grid is centred at `start + stride/4 + i·stride` for `i <= n` (a
/// quarter stride lower), dropping a step whose usable part misses the span,
/// so it has at most one more step. A quarter, not a half: with rows about as
/// wide as the stride, each grid's DC notch and step boundaries then fall at
/// the 25 % / 75 % points of the other grid's rows, clear of its notch and of
/// any edge mask under `(1 - u) / 2 + u / 8` for the usable fraction `u`
/// (0.125 at 1.0, 0.1625 at 0.9), so every frequency is seen clean in one of
/// two sweeps (a half-stride shift put each notch on the other grid's step
/// boundary, inside both neighbours' edge masks). A one-step span does not
/// alternate and its odd grid is a copy of the even one. Every centre is
/// clamped to `[tune_min + w/2, tune_max - w/2]`, so no capture reaches
/// outside the source's tune range (when that range is narrower than `w`, to
/// `tune_min + w/2`), and a centre equal to the one before it is dropped.
pub fn scan_grid(span: Tuning, caps: &Capabilities) -> ScanGrid {
    scan_grid_at(span, caps, caps.max_bandwidth_hz.value().0)
}

/// [`scan_grid`] at a capture of `capture_hz` in place of `caps`'
/// `max_bandwidth_hz`: a scan at a sample depth steps at that depth's cap
/// ([`scan_capture_hz`]).
pub fn scan_grid_at(span: Tuning, caps: &Capabilities, capture_hz: u64) -> ScanGrid {
    let capture = capture_hz.max(1);
    let ppb = u128::from(usable_ppb(*caps.usable_fraction.value()));
    let usable_part = u64::try_from(u128::from(capture) * ppb / 1_000_000_000)
        .unwrap_or(capture)
        .max(1);
    let bw = span.bandwidth_hz.0.max(1);
    let (w, stride) = if bw <= usable_part {
        let asked =
            u64::try_from((u128::from(bw) * 1_000_000_000).div_ceil(ppb.max(1))).unwrap_or(capture);
        (asked.min(capture), bw)
    } else {
        (capture, usable_part)
    };
    let n = span.bandwidth_hz.0.div_ceil(stride).max(1);
    let start = span.center_hz.0.saturating_sub(span.bandwidth_hz.0 / 2);
    let lo = caps.tune_min_hz.value().0.saturating_add(w / 2);
    let hi = caps.tune_max_hz.value().0.saturating_sub(w / 2).max(lo);
    let build = |centres: &mut dyn Iterator<Item = u64>| -> Vec<Tuning> {
        let mut steps: Vec<Tuning> = Vec::new();
        for c in centres {
            let step = Tuning {
                center_hz: Hz(c.clamp(lo, hi)),
                bandwidth_hz: Hz(w),
            };
            if steps.last() != Some(&step) {
                steps.push(step);
            }
        }
        steps
    };
    let even = build(&mut (0..n).map(|i| start + stride / 2 + i * stride));
    let end = start.saturating_add(span.bandwidth_hz.0);
    let odd = if n > 1 {
        // A step's unclamped usable part is `c - stride/2 .. c + stride/2`; its
        // high edge is always past `start`, so only a last step can miss the span.
        build(
            &mut (0..=n)
                .map(|i| start + stride / 4 + i * stride)
                .filter(|&c| c.saturating_sub(stride / 2) < end),
        )
    } else {
        even.clone()
    };
    ScanGrid {
        even,
        odd,
        stride_hz: stride,
    }
}

/// The steps of a scan's even sweeps: [`scan_grid`]`.even`.
pub fn scan_steps(span: Tuning, caps: &Capabilities) -> Vec<Tuning> {
    scan_grid(span, caps).even
}

/// The lowest channel output rate a job is channelised at.
pub const CHANNEL_RATE_MIN_HZ: u64 = 48_000;

/// Stage kinds that carry the demodulator squelch (`squelch_db`, `squelch` params).
pub const SQUELCH_STAGES: [&str; 2] = ["nbfm_demod", "am_demod"];

/// Fill in the squelch params of every [`SQUELCH_STAGES`] node of `graph` that lacks
/// them (a graph stored before the squelch, or an operator's): `squelch_db: null`, and
/// `squelch: false` when the node's audio feeds another node of the graph (a decoder, as
/// in `aprs_decode`), else `true` (the job's own audio, as in `fm_demod`). Params
/// already there are kept. Whether anything was filled in.
pub fn fill_squelch_params(graph: &mut Graph) -> bool {
    let mut filled = false;
    for n in &mut graph.nodes {
        if !SQUELCH_STAGES.contains(&n.kind.as_str()) {
            continue;
        }
        let feeds = graph
            .edges
            .iter()
            .any(|e| e.from == n.id && e.kind == StreamKind::Audio);
        let Some(p) = n.params.as_object_mut() else {
            continue;
        };
        if !p.contains_key("squelch") {
            p.insert("squelch".into(), (!feeds).into());
            filled = true;
        }
        if !p.contains_key("squelch_db") {
            p.insert("squelch_db".into(), serde_json::Value::Null);
            filled = true;
        }
    }
    filled
}

/// The stage kind of a `watch`'s detector (registered by `zeta-dsp`); its params carry
/// the watch's policy too (`decode_on`, `prefer`, `sink`, `sondehub`, `on_unknown`, `capture`,
/// `modes`, `max_decoders`, `hold_ms`, `cooldown_ms`, `confirm_ms`, `seed_known`,
/// `on_signal`, `attach`, `probation`, `on_restart`), see `node::watch`.
pub const DETECT_STAGE: &str = "detect";

/// The stage kind of the sonde feed a watch appends to its decoders when its `detect`
/// params carry `sondehub` (shorthand for a `sink` of this kind; registered by
/// `zeta-ext`).
pub const SONDEHUB_STAGE: &str = "sink_sondehub";

/// The stage kind a `capture` job cuts its bursts with (registered by `zeta-dsp`): it
/// writes them to the node's [`crate::bursts::BurstStore`] and ends the job.
pub const BURST_CAPTURE_STAGE: &str = "burst_capture";

/// The stage kind that replays burst captures (registered by `zeta-dsp`): its params'
/// `captures` are ids in the node's [`crate::bursts::BurstStore`].
pub const CAPTURE_IN_STAGE: &str = "capture_in";

/// The stage kind that slices symbols into `bits` events (registered by `zeta-dsp`): it
/// notes the stream it publishes them on as `slicer.stream` in the job's context.
pub const SLICER_STAGE: &str = "slicer";

/// The kind recorded for a job `graph_start` started.
pub const GRAPH_KIND: &str = "graph";

/// The kind recorded for a job `bits_start` started.
pub const BITS_KIND: &str = "bits";

/// The `detect` stage's default `gone_ms`: an announced signal unmatched this long is
/// `gone`. The watch re-adopts a decoder only when its signal reappears within it.
pub const DETECT_GONE_MS_DEFAULT: u64 = 30_000;

/// The `detect` stage's default `width_hz`: the real RS41 of 2026-11-01 read 4.5 kHz
/// wide. A span watch reads its floor from it when the node leaves `width_hz` out.
pub const DETECT_WIDTH_HZ_DEFAULT: [u64; 2] = [4000, 30000];

/// A watch's default `max_decoders`: kept decoders at once, those on free sources
/// included.
pub const WATCH_MAX_DECODERS_DEFAULT: u32 = 16;
/// A watch's default `hold_ms`: how long a kept decoder whose signal is `gone` may stay
/// silent before it is `lost`.
pub const WATCH_HOLD_MS_DEFAULT: u64 = 120_000;
/// A watch's default `cooldown_ms`: after a decoder on a channel is `lost` or
/// `unproven`, how long no new decoder starts on a signal overlapping it.
pub const WATCH_COOLDOWN_MS_DEFAULT: u64 = 30_000;
/// A watch's default `confirm_ms` (off): how long a decoder started without identify has
/// to publish an event while its signal is present.
pub const WATCH_CONFIRM_MS_DEFAULT: u64 = 0;
/// The refusal of a watch's `modes: []`, from the `detect` stage's check and the node's.
pub const WATCH_MODES_EMPTY: &str = "modes: empty list (null lets identify decide)";

/// The params [`JobKind::reexpand`] carries from a stored graph to the node of the same
/// stage kind: what an operator may set with `graph_put` and still have the node's graph.
const CARRIED_PARAMS: [&str; 10] = [
    "squelch_db",
    "squelch",
    "guard_hz",
    "guard_db",
    "channel_hz",
    "wide_hz",
    "denoise",
    "audio_lowpass_hz",
    "deemphasis_us",
    "stereo",
];

/// The params a retune ([`JobKind::reexpand_carrying`]) carries from the stored graph:
/// the squelch and the demodulator's audio (`denoise`, the voice shaping, `wfm_demod`'s
/// `stereo`). The adjacent-channel guard (`guard_hz`, `guard_db`, `channel_hz`, and the
/// channel node's `wide_hz`) is derived again from the channel plan at the new band, so a
/// width preset changes the filter and a move to a neighbouring channel takes that
/// channel's geometry.
pub const RETUNE_CARRIED_PARAMS: [&str; 6] = [
    "squelch_db",
    "squelch",
    "denoise",
    "audio_lowpass_hz",
    "deemphasis_us",
    "stereo",
];

/// `fm_demod`'s audio low-pass cutoff, Hz: voice to 3.4 kHz, the FM hiss above it out.
pub const FM_AUDIO_LOWPASS_HZ: u64 = 3_400;
/// `fm_demod`'s de-emphasis time constant, µs (a 6 dB per octave roll-off, as PMR radios
/// apply).
pub const FM_DEEMPHASIS_US: u64 = 530;

/// The narrowest exact divisor of `source_rate_hz` that is at least
/// [`CHANNEL_RATE_MIN_HZ`] and at least `bandwidth_hz`; the source rate itself
/// when it is no wider than that. Integer only: the channel stage decimates by
/// an exact integer factor.
pub fn channel_rate_hz(source_rate_hz: u64, bandwidth_hz: u64) -> u64 {
    let target = bandwidth_hz.max(CHANNEL_RATE_MIN_HZ);
    if target >= source_rate_hz {
        return source_rate_hz;
    }
    (1..=source_rate_hz / target)
        .rev()
        .find(|d| source_rate_hz.is_multiple_of(*d))
        .map_or(source_rate_hz, |d| source_rate_hz / d)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = require_worker)]
pub struct SourceInfo {
    pub id: SourceId,
    pub capabilities: Capabilities,
    #[schemars(required, schema_with = "crate::types::nullable::<Tuning>")]
    pub current: Option<Tuning>,
    /// The jobs holding a rigid lease (never an elastic job). A stepped scan is one
    /// while it steps; one waiting for the source is not (see `scans_waiting`).
    pub holders: Vec<JobId>,
    /// The elastic jobs following the source's capture.
    pub elastic: Vec<JobId>,
    /// The band `source_pin` holds the source at; `null` when unpinned.
    #[schemars(required, schema_with = "crate::types::nullable::<Tuning>")]
    pub pin: Option<Tuning>,
    /// The port's unrecoverable failure (`Port::fault`); `null` when healthy.
    /// Jobs on a faulted source fail with it; a successful tune clears it.
    #[schemars(required, schema_with = "nullable_string")]
    pub fault: Option<String>,
    /// The channel bank the node keeps for the source's capture; `null` when it
    /// keeps none (a capture under 2 Msps that has not carried 20 channel jobs, or no
    /// bank factory). A job's `channel.reason` of `no bank` says there was none when
    /// that job started.
    #[schemars(required, schema_with = "crate::types::nullable::<BankInfo>")]
    pub bank: Option<BankInfo>,
    /// The overall receive gain (`source_set_gain`); `null` for a source without
    /// adjustable gain (a recording, a KiwiSDR, another node, a VRT stream).
    #[schemars(required, schema_with = "crate::types::nullable::<GainInfo>")]
    pub gain: Option<GainInfo>,
    /// The receive input the source is on and the ones it offers
    /// (`source_set_input`); `null` for a source with one.
    #[schemars(required, schema_with = "crate::types::nullable::<InputInfo>")]
    pub input: Option<InputInfo>,
    /// The stream's health counters (`Port::stats`): measured rate, overflows,
    /// read timeouts, stream restarts; `null` for a source that keeps none.
    #[schemars(required, schema_with = "crate::types::nullable::<PortStats>")]
    pub stats: Option<PortStats>,
    /// The child process the source runs in (`Port::worker`): its pid, how many
    /// times it was respawned, when the live one said hello; `null` for a source
    /// that runs in the node. Defaults to `null` when absent, so a plan-20 node can
    /// attach a source of an older node that does not write it (serde already reads a
    /// missing `Option` as `None`; the attribute keeps that if the field ever gains a
    /// `deserialize_with`). The reverse does not hold: an older node refuses the field
    /// as unknown, so both nodes of a federation are upgraded together.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<WorkerInfo>")]
    pub worker: Option<WorkerInfo>,
    /// The source's IQ history (`seconds`, the length it was sized to by the
    /// memory budget); `null` before its first block. A `classify` or `iq_read`
    /// span older than this fails `too_old`, one that crosses a gap in
    /// the capture fails `gap`.
    #[serde(default)]
    #[schemars(required, schema_with = "crate::types::nullable::<RingInfo>")]
    pub ring: Option<RingInfo>,
    /// Where the source itself is (`Port::position`, a KiwiSDR's status page) or was
    /// configured to be (`--source-position`); `null` when unknown. A signal heard
    /// through a remote source was received there, not at the station.
    #[serde(default)]
    #[schemars(
        required,
        schema_with = "crate::types::nullable::<crate::types::SourcePosition>"
    )]
    pub position: Option<crate::types::SourcePosition>,
    /// The sample depth in force on the source's link (`Port::depth`), one of
    /// `capabilities.depths`, with its rate cap, which bounds a tune; `null`
    /// for a source with one depth. Defaults to `null` when absent, so a
    /// source of an older node still loads.
    #[serde(default)]
    #[schemars(
        required,
        schema_with = "crate::types::nullable::<crate::types::Depth>"
    )]
    pub depth: Option<crate::types::Depth>,
    /// The scans the source is sweeping for by its own means (`capabilities.sweep`),
    /// which hold no band: never among `holders`. Defaults to empty when absent, so a
    /// source of an older node still loads.
    #[serde(default)]
    pub sweeps: Vec<JobId>,
    /// The stepped scans waiting for the source: they gave way to another request,
    /// or it was held when they started, and they hold nothing and block nothing
    /// (`job_context.scan.waiting` says who they wait for); each takes the source back
    /// by itself once no rigid job, no pin and no other scan holds it. Defaults to
    /// empty when absent, so a source of an older node still loads.
    #[serde(default)]
    pub scans_waiting: Vec<JobId>,
    /// How the capture is chosen when a rigid job tunes the free source
    /// (`source_set_capture`): `fit` or `widest`. Defaults to `fit` when absent, so
    /// a source of an older node still loads.
    #[serde(default)]
    pub capture_policy: crate::types::CapturePolicy,
}

/// Schemars omits a serde-defaulted field from `required`, and `#[schemars(required)]`
/// does not override that; every node of this version writes `worker`, `ring`, `position`,
/// `depth`, `sweeps`, `scans_waiting` and `capture_policy`, so the published schema requires
/// them (as `JobRecord`'s schema does its defaulted fields).
fn require_worker(schema: &mut schemars::Schema) {
    if let Some(req) = schema
        .ensure_object()
        .entry("required")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
    {
        for field in [
            "worker",
            "ring",
            "position",
            "depth",
            "sweeps",
            "scans_waiting",
            "capture_policy",
        ] {
            if !req.iter().any(|r| r == field) {
                req.push(field.into());
            }
        }
    }
}

/// A channel `plan_start` started: its job and, with `attach`, the attached job or why
/// none could be attached.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PlanStarted {
    pub channel: u32,
    pub center_hz: Hz,
    pub job: JobId,
    /// The job attached to `job`; `null` without `attach` or when it failed.
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub attached: Option<JobId>,
    /// Why the attach failed (the job is kept); `null` otherwise.
    #[schemars(required, schema_with = "nullable_op_error")]
    pub attach_error: Option<OpError>,
}

/// Schema of `plan_start`'s `attach_error`: an [`OpError`] or `null`. (An `OpError`
/// schema has no `type` to add `null` to, so this is an `anyOf`.)
fn nullable_op_error(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let error = g.subschema_for::<OpError>();
    schemars::json_schema!({ "anyOf": [error, { "type": "null" }] })
}

/// Schema of `choice_policy_set`'s `policy`: a [`crate::choice_policy::ChoicePolicy`] or
/// `null` (an `anyOf`, as an object's schema has no `type` to add `null` to).
fn nullable_choice_policy(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let policy = g.subschema_for::<crate::choice_policy::ChoicePolicy>();
    schemars::json_schema!({ "anyOf": [policy, { "type": "null" }] })
}

/// Schema of `choice_policy_set`'s `lease`: a [`crate::choice_policy::LeaseSetting`] or `null`.
fn nullable_lease_setting(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let lease = g.subschema_for::<crate::choice_policy::LeaseSetting>();
    schemars::json_schema!({ "anyOf": [lease, { "type": "null" }] })
}

/// A channel `plan_start` skipped because an identical rigid job already runs there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PlanExisting {
    pub channel: u32,
    pub center_hz: Hz,
    pub job: JobId,
    /// The running job of the `attach` kind reading `job`; `null` for none.
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub attached: Option<JobId>,
}

/// A channel `plan_start` could not start, with the start's error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PlanRefused {
    pub channel: u32,
    pub center_hz: Hz,
    pub error: OpError,
}

/// A role of a `set_start`: the source it runs on and that source's capture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetRadio {
    pub source: SourceId,
    pub capture: Tuning,
}

/// A job `set_start` started for a member (one per channel of a `plan_start` member).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetStarted {
    pub member: String,
    /// The plan's channel number for a `plan_start` member; `null` otherwise.
    #[schemars(required, schema_with = "crate::types::nullable::<u32>")]
    pub channel: Option<u32>,
    pub center_hz: Hz,
    pub job: JobId,
    /// The job attached to `job`; `null` without `attach` or when it failed.
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub attached: Option<JobId>,
    /// Why the attach failed (the job is kept); `null` otherwise.
    #[schemars(required, schema_with = "nullable_op_error")]
    pub attach_error: Option<OpError>,
}

/// A member (or a `plan_start` member's channel) `set_start` skipped because an
/// identical rigid job already runs there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetExisting {
    pub member: String,
    #[schemars(required, schema_with = "crate::types::nullable::<u32>")]
    pub channel: Option<u32>,
    pub center_hz: Hz,
    pub job: JobId,
    /// The running job of the member's `attach` kind reading `job`; `null` for none.
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub attached: Option<JobId>,
}

/// A member (or a `plan_start` member's channel) `set_start` could not start, with why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetRefused {
    pub member: String,
    #[schemars(required, schema_with = "crate::types::nullable::<u32>")]
    pub channel: Option<u32>,
    pub error: OpError,
}

/// A job `jobs_stop` could not stop, with why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct JobStopFailed {
    pub job: JobId,
    pub error: OpError,
}

/// A source of `source_free` that covers the band but cannot take it now, with why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct BusySource {
    pub id: SourceId,
    /// The jobs holding a rigid lease.
    pub holders: Vec<JobId>,
    /// The elastic jobs following the capture (never what makes a source busy).
    pub elastic: Vec<JobId>,
    /// The band `source_pin` holds the source at; `null` when unpinned.
    #[schemars(required, schema_with = "crate::types::nullable::<Tuning>")]
    pub pin: Option<Tuning>,
    /// The port's unrecoverable failure; `null` when healthy.
    #[schemars(required, schema_with = "nullable_string")]
    pub fault: Option<String>,
}

/// A source's IQ history, as `source_list` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = require_ring_fields)]
pub struct RingInfo {
    /// The history length the ring was sized to, in seconds.
    pub seconds: f64,
    /// Seconds of samples the ring holds: at most `seconds`, less while it fills
    /// and after a restart. Gaps inside it make the span from its oldest sample to
    /// its newest longer than this.
    #[serde(default)]
    pub held_s: f64,
    /// Seconds of samples in the newest contiguous run (after the last gap): the
    /// longest "last N seconds" an `iq_read` can serve, since a read across a gap
    /// fails `gap`. Equals `held_s` when `gaps` is 0.
    #[serde(default)]
    pub run_s: f64,
    /// The timestamp gaps inside the retained history; each splits it in two.
    #[serde(default)]
    pub gaps: u32,
}

/// `held_s`, `run_s` and `gaps` default when parsed (a ring listed by an older node), but
/// every node of this version writes them, so the published schema requires them.
fn require_ring_fields(schema: &mut schemars::Schema) {
    if let Some(req) = schema
        .ensure_object()
        .entry("required")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
    {
        for field in ["held_s", "run_s", "gaps"] {
            if !req.iter().any(|r| r == field) {
                req.push(field.into());
            }
        }
    }
}

/// A source's channel bank: its bin spacing and live subscribers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct BankInfo {
    pub bin_hz: u64,
    pub consumers: usize,
    /// Input blocks the bank dropped at its full queue, cumulative.
    pub dropped: u64,
}

/// One frame of a `stream_tail`, as JSON. `source`, `job`, `channel` and
/// `start_ns`/`end_ns` are the frame's provenance (`job`/`channel` null when
/// absent). `payload` by kind: event, the event value; text, the string;
/// audio, `{"sample_rate_hz", "samples", "peak"}` (count and largest absolute
/// sample); iq and sink, `{"sample_rate_hz", "center_hz", "samples"}`;
/// video, `{"width", "height", "format", "bytes"}` (`format` `rgb8`, `gray8`, `png`, `jpeg`
/// or `fmp4`; `bytes` the frame's byte count), and for `fmp4` also `"part"` (`init`, `key`
/// or `delta`) with `"mime"` on `init` (`video/mp4; codecs="avc1.64001f"`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct FrameSummary {
    pub stream: StreamId,
    pub kind: StreamKind,
    pub source: SourceId,
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub job: Option<JobId>,
    #[schemars(required, schema_with = "crate::types::nullable::<ChannelId>")]
    pub channel: Option<ChannelId>,
    pub start_ns: Timestamp,
    pub end_ns: Timestamp,
    pub payload: serde_json::Value,
}

impl FrameSummary {
    pub fn from_frame(f: &Frame) -> Self {
        let payload = match &f.payload {
            Payload::Event(v) => v.clone(),
            Payload::Text(t) => serde_json::Value::String(t.clone()),
            Payload::Audio {
                sample_rate_hz,
                channels,
                samples,
            } => serde_json::json!({
                "sample_rate_hz": sample_rate_hz.0,
                "channels": channels,
                "samples": samples.len() / usize::from((*channels).max(1)),
                "peak": samples.iter().fold(0.0f32, |m, s| m.max(s.abs())),
            }),
            Payload::Iq(b) | Payload::Sink(b) => serde_json::json!({
                "sample_rate_hz": b.sample_rate_hz.0,
                "center_hz": b.center_hz.0,
                "samples": b.samples.len(),
            }),
            Payload::Video {
                width,
                height,
                format,
                frame,
                part,
            } => {
                let mut v = serde_json::json!({
                    "width": width,
                    "height": height,
                    "format": format.name(),
                    "bytes": frame.len(),
                });
                // `"part"`, and `"mime"` beside it on an init.
                if let Some(part) = part
                    && let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(part)
                {
                    v.as_object_mut().expect("an object").extend(fields);
                }
                v
            }
            Payload::Ts {
                container,
                gap,
                data,
            } => serde_json::json!({"container": container, "gap": gap, "bytes": data.len()}),
            Payload::Packet { link_type, data } => serde_json::json!({
                "link_type": link_type,
                "data": STANDARD.encode(data),
            }),
        };
        Self {
            stream: f.stream.clone(),
            kind: f.kind,
            source: f.provenance.source.clone(),
            job: f.provenance.job.clone(),
            channel: f.provenance.channel.clone(),
            start_ns: f.provenance.span.start_ns,
            end_ns: f.provenance.span.end_ns,
            payload,
        }
    }
}

/// One channel plan as `channel_plans` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::modes::require_all)]
pub struct PlanInfo {
    pub id: String,
    pub name: String,
    pub region: String,
    /// The width of one channel.
    pub bandwidth_hz: Hz,
    /// The smallest spacing between two channel centres.
    pub adjacent_hz: Hz,
    /// The FM peak deviation the plan's channels use; `plan_start` gives an `fm_demod`
    /// the demodulator's `deviation_hz` when its own is `null`. `null` for none: the
    /// kind's default.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<Hz>")]
    pub deviation_hz: Option<Hz>,
    /// Sorted by frequency.
    pub channels: Vec<PlanChannel>,
    /// Named groups of the plan's channels, each in place of a channel list for
    /// `plan_start` and `jobs_stop`. Absent from an older node's plans: none.
    #[serde(default)]
    pub groups: Vec<PlanGroup>,
    /// The numbers of the channels that carry data, never voice, sorted: `plan_start`
    /// attaches no `transcribe` to them, a mix does not read a job on one, and the page
    /// offers no voice start of a group made only of them. Absent from an older node's
    /// plans: none.
    #[serde(default)]
    pub no_voice: Vec<u32>,
}

/// One named group of a plan's channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PlanGroup {
    /// What `plan_start`'s and `jobs_stop`'s `group` takes (`lower40_voice`).
    pub id: String,
    pub name: String,
    /// Its channel numbers, sorted.
    pub channels: Vec<u32>,
}

/// One channel of a plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PlanChannel {
    pub number: u32,
    pub center_hz: Hz,
    /// What the channel is reserved for; `null` for an ordinary channel.
    #[schemars(required, schema_with = "nullable_plan_note")]
    #[serde(deserialize_with = "nullable_string_value")]
    pub note: Option<String>,
}

/// Schema of `PlanChannel.note`: `["string","null"]`.
fn nullable_plan_note(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "description": "What the channel is reserved for (`emergency`, `calling`, `data, no voice`, `road (convention)`); `null` for an ordinary channel."
    })
}

impl From<&crate::plans::ChannelPlan> for PlanInfo {
    fn from(p: &crate::plans::ChannelPlan) -> Self {
        let note = |n| {
            p.notes
                .iter()
                .find(|(c, _)| *c == n)
                .map(|(_, t)| (*t).to_string())
        };
        PlanInfo {
            id: p.id.into(),
            name: p.name.into(),
            region: p.region.into(),
            bandwidth_hz: Hz(p.bandwidth_hz),
            adjacent_hz: Hz(crate::plans::adjacent_hz(p)),
            deviation_hz: p.deviation_hz.map(Hz),
            channels: crate::plans::channels(p)
                .into_iter()
                .map(|(number, hz)| PlanChannel {
                    number,
                    center_hz: Hz(hz),
                    note: note(number),
                })
                .collect(),
            groups: p
                .groups
                .iter()
                .map(|g| PlanGroup {
                    id: g.id.into(),
                    name: g.name.into(),
                    channels: g.channels(),
                })
                .collect(),
            no_voice: {
                let mut n = p.no_voice.to_vec();
                n.sort_unstable();
                n
            },
        }
    }
}

/// One mode as `modes_list` reports it. (`missing` may be left out of what is read, but
/// is always written: the schema requires every property.) Where the mode has more than
/// one handler, `state` is `ready` when any handler is; `reason`, `program` and `missing`
/// describe `handler` (the row's own when none is ready); `outputs` is the union of the
/// ready handlers'; `checked` stays the row's own handler's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::modes::require_all)]
pub struct ModeInfo {
    pub id: ModeId,
    pub name: String,
    /// The row's short label (`RDS`, `APRS`: the layer-2 label its proof produces; a
    /// demodulator row's is its layer-1 label, `wfm`), which the page names a rider by.
    /// Read as `""` from an older node.
    #[serde(default)]
    pub label: String,
    /// The built-in demodulator kind a demodulator row runs: `wfm_demod` for the built-in
    /// row and for every operator variant of it, the kind a rider's `rides.with` names;
    /// `null` for a decoder row, and read as `null` from an older node.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(default, deserialize_with = "crate::modes::nullable")]
    pub builtin: Option<String>,
    pub family: Family,
    /// `demodulator` for a `builtin` row (it turns the signal to audio and proves
    /// nothing), `decoder` for the rest.
    #[serde(default)]
    pub role: Role,
    pub band: ModeBand,
    pub modulation: Vec<String>,
    pub state: ModeState,
    /// Why the row is not ready (a broken row names its file's field); `null` when ready.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub reason: Option<String>,
    /// The kind of the row's own decoder; `null` for a row with none, which only a
    /// handler file's entry runs.
    #[schemars(required, schema_with = "crate::modes::nullable_enum::<DecoderKind>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub decoder_kind: Option<DecoderKind>,
    /// The file the row came from: `modes/<id>.json` for a built-in row, the path for an
    /// operator row (the file to fix when the row is broken).
    pub file: String,
    /// The program a program row runs, or a graph row's first handler (`c2dec` for
    /// `m17_decode`); `null` for a row with no handlers or one not yet probed.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub program: Option<String>,
    /// When `zeta modes check` last passed this row with handlers (a program row, or a
    /// graph row naming handlers) on this host (UNIX seconds); `null` if never.
    #[schemars(required, schema_with = "crate::types::nullable::<u64>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub checked: Option<u64>,
    /// The optional handlers not found on this host, which a ready row runs without:
    /// one line each, `<program>: missing (<hint>; <url>) — <what is lost>`
    /// (`voice silent` for a vocoder); empty when every handler is found.
    #[serde(default)]
    pub missing: Vec<String>,
    /// What the mode's events are about, its table columns and how the page folds it;
    /// `null` for a mode with none.
    #[schemars(required, schema_with = "crate::types::nullable::<Subject>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub subject: Option<Subject>,
    /// `'restricted'` on a row whose events carry content a later access control may
    /// gate (pager text); `null` otherwise.
    #[schemars(required, schema_with = "crate::types::nullable::<Access>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub access: Option<Access>,
    /// `'network_traffic'` on a row that carries data-network traffic; `null` otherwise.
    /// Nothing reads it yet.
    #[schemars(required, schema_with = "crate::types::nullable::<Content>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub content: Option<Content>,
    /// The demodulators a decoder row can ride with and the stream it reads
    /// (`{with: ["wfm_demod"], stream: "iq"}`); `null` for a row that does not ride.
    #[schemars(required, schema_with = "crate::types::nullable::<Rides>")]
    #[serde(default, deserialize_with = "crate::modes::nullable")]
    pub rides: Option<Rides>,
    /// The stream kinds a job of the row emits (`event`, `audio`, ...); a row whose
    /// `outputs` lists `audio` can be played and transcribed. Empty for a broken row.
    pub outputs: Vec<StreamKind>,
    /// The voices of a job of the row, each on an audio stream of its own beside the main
    /// one (a DMR row's `slot1` and `slot2`): what `job_attach`'s `stream` may name, and
    /// the rows `job_start`'s `audio_policy` applies to. Empty for a row with one voice.
    #[serde(default)]
    pub voices: Vec<String>,
    /// The speech level a job of the row takes when it names none (`auto` or `off`);
    /// `null` for a row with no vocoder speech, and read as `null` from an older node.
    #[schemars(required, schema_with = "crate::types::nullable::<Levelling>")]
    #[serde(default, deserialize_with = "crate::modes::nullable")]
    pub speech_level: Option<Levelling>,
    /// Every handler of the mode: the row's own first, then each handler file's, by id.
    /// Read as `[]` from a node older than handlers.
    #[serde(default)]
    pub handlers: Vec<ModeHandlerInfo>,
    /// The handler the policy picks now (`handler_policy_set`); `null` when none is
    /// ready, and read as `null` from a node older than handlers.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(default, deserialize_with = "crate::modes::nullable")]
    pub handler: Option<String>,
}

impl ModeInfo {
    /// `m` as `modes_list` reports it under `policy`: its own fields by the union rule
    /// ([`crate::modes::policy::reported`]), its handlers from `modes` (`m`'s registry).
    pub fn new(m: &LoadedMode, modes: &ModeRegistry, policy: &HandlerPolicy) -> Self {
        let r = crate::modes::policy::reported(m, policy);
        ModeInfo {
            id: m.row.id.clone(),
            name: m.row.name.clone(),
            label: m.row.label.clone(),
            builtin: match &m.row.decoder {
                Some(crate::modes::Decoder::Builtin(b)) => Some(b.builtin.clone()),
                _ => None,
            },
            family: m.row.family,
            role: m.row.role(),
            band: m.row.band.clone(),
            modulation: m.row.modulation.clone(),
            state: r.state,
            reason: r.reason,
            decoder_kind: m.row.decoder_kind(),
            file: m.file.clone(),
            program: r.program.as_ref().map(|p| p.display().to_string()),
            checked: m.checked,
            missing: r.missing,
            subject: m.row.subject.clone(),
            access: m.row.access,
            content: m.row.content,
            rides: m.row.rides.clone(),
            outputs: r.outputs,
            voices: m.voices.clone(),
            speech_level: m.row.speech_level,
            handlers: ModeHandlerInfo::of(m, modes),
            handler: r.handler,
        }
    }
}

/// One handler of a mode as `modes_list` and `modes_show` report it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    deny_unknown_fields,
    transform = crate::modes::require_all_but_options
)]
pub struct ModeHandlerInfo {
    /// `builtin` for a graph or frame row's own decoder, a program row's first program's
    /// file name for its own (`dump1090`), the handler file's `id` otherwise: what
    /// `handler_policy_set` ranks.
    pub id: String,
    /// For people: `built-in`, the program's name, or the handler file's `name`.
    pub name: String,
    /// Whether it runs inside the node rather than as an external program.
    pub in_process: bool,
    /// The stream kinds a job run by it emits; empty for a broken one.
    pub outputs: Vec<StreamKind>,
    pub state: ModeState,
    /// Why it is not ready (`<field>: <error>` for a broken handler file entry, the
    /// missing program's line for an unavailable one); `null` when ready.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub reason: Option<String>,
    /// The program found for it; `null` in process, and until probed.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub program: Option<String>,
    /// The optional helper programs not found (the row's own handler only), as the
    /// mode's `missing`.
    #[serde(default)]
    pub missing: Vec<String>,
    /// When `zeta modes check` last passed it (UNIX seconds): `modes check <mode>` for
    /// the row's own handler, `modes check <mode> --handler <id>` for a handler file's;
    /// `null` if never.
    #[schemars(required, schema_with = "crate::types::nullable::<u64>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub checked: Option<u64>,
    /// The file it comes from: the row's for the row's own, the handler file's otherwise
    /// (the file to fix when it is broken).
    pub file: String,
    /// The event fields a handler file's entry adds beside the row's (its `extra`), by
    /// name; `[]` for the row's own handler and an entry with none.
    #[serde(default)]
    pub extra: Vec<String>,
    /// The options a `job_start` on the handler may set, with what each allows. Left
    /// out when it declares none (an in-process handler, a program block without
    /// them; a node from before options reads the handler without it).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, crate::modes::ProgramOption>,
    /// The sideband a job run by it takes, when its demodulator is `ssb` (`usb` or
    /// `lsb`); `null` for any other handler, which takes none. Read as `null` from an
    /// older node.
    #[serde(default, deserialize_with = "nullable_sideband")]
    #[schemars(required, schema_with = "nullable_sideband_schema")]
    pub sideband: Option<Sideband>,
}

impl ModeHandlerInfo {
    /// `m`'s handlers, as reported, from `modes` (`m`'s registry, which holds the handler
    /// files their `extra` comes from): the stand-in of a row with no decoder of its own
    /// left out ([`LoadedMode::listed_handlers`]).
    pub fn of(m: &LoadedMode, modes: &ModeRegistry) -> Vec<Self> {
        let mode = &m.row.id.0;
        m.handlers
            .iter()
            .enumerate()
            .filter(|(i, _)| *i > 0 || m.has_decoder())
            .map(|(i, h)| ModeHandlerInfo {
                id: h.id.clone(),
                name: h.name.clone(),
                in_process: h.in_process,
                outputs: h.outputs.clone(),
                state: h.state,
                reason: h.reason.clone(),
                program: h.program.as_ref().map(|p| p.display().to_string()),
                missing: h.missing.clone(),
                checked: h.checked,
                file: h.file.clone(),
                extra: match i {
                    0 => vec![],
                    _ => modes
                        .handler_files()
                        .iter()
                        .filter(|f| f.id == h.id && f.state == ModeState::Ready)
                        .find_map(|f| f.handler.as_ref()?.modes.get(mode))
                        .map(|e| e.extra.keys().cloned().collect())
                        .unwrap_or_default(),
                },
                sideband: modes
                    .program_block(mode, &h.id)
                    .and_then(|b| b.demod)
                    .and_then(|d| match d {
                        crate::modes::Demod::Ssb { sideband, .. } => Some(sideband),
                        _ => None,
                    }),
                options: modes
                    .program_block(mode, &h.id)
                    .map(|b| b.options)
                    .unwrap_or_default(),
            })
            .collect()
    }
}

/// One mode as `modes_show` reports it: the row as loaded, its own fields by the union
/// rule as in `modes_list`, and its handlers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::modes::require_all)]
pub struct ModeDetail {
    /// The row. A broken file's row is what parsed, or a placeholder carrying only its
    /// id when nothing did; a broken file that meant to replace a row is listed under
    /// `<id>@<file name>`, the row it meant to replace staying in force.
    pub row: ModeRow,
    /// As `modes_list`'s.
    pub state: ModeState,
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub reason: Option<String>,
    pub file: String,
    #[schemars(required, schema_with = "crate::types::nullable::<PathBuf>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub program: Option<PathBuf>,
    #[schemars(required, schema_with = "crate::types::nullable::<u64>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub checked: Option<u64>,
    #[serde(default)]
    pub missing: Vec<String>,
    pub outputs: Vec<StreamKind>,
    #[serde(default)]
    pub voices: Vec<String>,
    /// As `modes_list`'s (read as `[]` and `null` from a node older than handlers).
    #[serde(default)]
    pub handlers: Vec<ModeHandlerInfo>,
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(default, deserialize_with = "crate::modes::nullable")]
    pub handler: Option<String>,
}

impl ModeDetail {
    /// `m` as `modes_show` reports it under `policy` (see [`ModeInfo::new`]).
    pub fn new(m: &LoadedMode, modes: &ModeRegistry, policy: &HandlerPolicy) -> Self {
        let r = crate::modes::policy::reported(m, policy);
        ModeDetail {
            row: m.row.clone(),
            state: r.state,
            reason: r.reason,
            file: m.file.clone(),
            program: r.program,
            checked: m.checked,
            missing: r.missing,
            outputs: r.outputs,
            voices: m.voices.clone(),
            handlers: ModeHandlerInfo::of(m, modes),
            handler: r.handler,
        }
    }
}

/// One set as `set_list` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetInfo {
    pub id: String,
    /// The set's display name; a broken file's id when nothing parsed.
    pub name: String,
    pub notes: String,
    pub state: crate::sets::SetState,
    /// Why the set is broken (`<field>: <error>`); `null` when ready.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub reason: Option<String>,
    /// `sets/<id>.json` for a built-in set, the path for an operator set.
    pub file: String,
    /// The roles, each with a note saying what radio it needs.
    pub radios: BTreeMap<String, crate::sets::Radio>,
    /// The members in the file's order.
    pub members: Vec<SetMemberInfo>,
    /// The set's running instance; `null` when it does not run.
    #[schemars(required, schema_with = "crate::types::nullable::<SetRunning>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub running: Option<SetRunning>,
}

/// One member of a set as `set_list` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetMemberInfo {
    pub id: String,
    /// The role it runs on.
    pub radio: String,
    /// `job_start` or `plan_start`.
    pub op: String,
    pub kind: String,
    /// One line: `vdl2_decode at 136.975 MHz, 25 kHz wide`.
    pub summary: String,
}

/// A set's running instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetRunning {
    /// The source each role runs on.
    pub radios: BTreeMap<String, SourceId>,
    pub since_ns: Timestamp,
    /// One entry per job the instance started.
    pub members: Vec<SetRunningMember>,
}

/// One job of a set's running instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SetRunningMember {
    /// The member id.
    pub id: String,
    pub job: JobId,
    /// The job's state, or `ended` when it no longer runs.
    pub state: String,
}

impl From<&crate::sets::LoadedSet> for SetInfo {
    fn from(s: &crate::sets::LoadedSet) -> Self {
        SetInfo {
            id: s.set.id.0.clone(),
            name: s.set.name.clone(),
            notes: s.set.notes.clone(),
            state: s.state,
            reason: s.reason.clone(),
            file: s.file.clone(),
            radios: s.set.radios.iter().cloned().collect(),
            members: s
                .set
                .members
                .iter()
                .map(|m| SetMemberInfo {
                    id: m.id().to_string(),
                    radio: m.radio().to_string(),
                    op: m.op_name().to_string(),
                    kind: m.kind().name().to_string(),
                    summary: m.summary(),
                })
                .collect(),
            running: None,
        }
    }
}

/// One theme as `themes_list` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct ThemeInfo {
    pub id: String,
    /// The theme's display name; a broken theme's id.
    pub name: String,
    /// One line about the look; `""` for a broken theme.
    pub description: String,
    /// The page's `color-scheme` under the theme; `null` for a broken theme.
    #[schemars(
        required,
        schema_with = "crate::modes::nullable_enum::<crate::themes::ColorScheme>"
    )]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub color_scheme: Option<crate::themes::ColorScheme>,
    /// Shipped with the node.
    pub builtin: bool,
    /// An operator theme that replaces the built-in with its id.
    pub replaces_builtin: bool,
    /// `themes/<id>` for a built-in, the folder's path for an operator theme.
    pub file: String,
    pub state: crate::themes::ThemeState,
    /// Why the theme is broken (`<field>: <error>`); `null` when ready.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "crate::modes::nullable")]
    pub reason: Option<String>,
}

impl From<&crate::themes::LoadedTheme> for ThemeInfo {
    fn from(t: &crate::themes::LoadedTheme) -> Self {
        ThemeInfo {
            id: t.id.clone(),
            name: t
                .theme
                .as_ref()
                .map_or_else(|| t.id.clone(), |j| j.name.clone()),
            description: t
                .theme
                .as_ref()
                .map_or_else(String::new, |j| j.description.clone()),
            color_scheme: t.theme.as_ref().map(|j| j.color_scheme),
            builtin: t.builtin,
            replaces_builtin: t.replaces_builtin,
            file: t.file.clone(),
            state: t.state,
            reason: t.reason.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "result",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[schemars(deny_unknown_fields)]
pub enum OpResult {
    Sources(Vec<SourceInfo>),
    /// `source_free`: the sources that could take the band now, and those that
    /// cover it but are held, pinned beside it or faulted.
    SourceFree {
        free: Vec<SourceId>,
        busy: Vec<BusySource>,
    },
    Tuning(Tuning),
    Job(JobId),
    Jobs(Vec<JobRecord>),
    Context(serde_json::Value),
    /// `path` is the `.sigmf-meta` file; the data file sits beside it, unless the node
    /// keeps unpinned samples apart (`--bursts-dir`): the capture's record
    /// (`capture_show`) names it in `data_path`.
    /// `center_hz` and `bandwidth_hz` are the band actually written (the
    /// ring's), not the selection's. `capture` is the burst store's record of it
    /// (the selection's band within the file): `capture_list` shows it and it
    /// expires under the burst policy.
    #[schemars(transform = require_all_value)]
    Iq {
        sample_rate_hz: Hz,
        center_hz: Hz,
        bandwidth_hz: Hz,
        samples: usize,
        path: PathBuf,
        #[serde(default)]
        capture: Option<String>,
    },
    Streams(Vec<StreamInfo>),
    /// `missed`: frames skipped during the tail because it fell behind.
    Frames {
        frames: Vec<FrameSummary>,
        missed: u64,
    },
    Graph(Graph),
    /// `knowledge_lookup`: every provider's allocations and signatures for the band, the
    /// first reach, and the first describing provider's register status and data date.
    #[schemars(transform = require_all_value)]
    Knowledge {
        allocations: Vec<Allocation>,
        signatures: Vec<Signature>,
        /// How far the providers searched: the first provider that applies one.
        /// (A missing `Option` reads as `None`, so an older node's answer loads.)
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<crate::reach::Reach>"
        )]
        reach: Option<crate::reach::Reach>,
        /// The status of the first describing provider's register answer (`ok`,
        /// `partial` naming the failed queries, `unreachable` with the reason), so an
        /// unreachable register never reads as an empty band; `null` when no provider
        /// describes the band (and from an older node).
        #[serde(default)]
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<crate::register::RegisterStatus>"
        )]
        status: Option<crate::register::RegisterStatus>,
        /// That answer's data date, when the register gives one.
        #[serde(default)]
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        as_of: Option<String>,
    },
    ChannelPlans {
        plans: Vec<PlanInfo>,
    },
    /// `modes_list`: one entry per row, sorted by id.
    Modes {
        modes: Vec<ModeInfo>,
    },
    /// `themes_list`: one entry per theme, sorted by id.
    Themes {
        themes: Vec<ThemeInfo>,
    },
    /// `set_list`: one entry per set, sorted by id.
    Sets(Vec<SetInfo>),
    /// `modes_show`: the row as loaded, with its handlers.
    Mode {
        mode: Box<ModeDetail>,
    },
    /// `modes_reload`: what the reload changed.
    ModesReloaded(crate::modes::ModesReloaded),
    /// `handler_policy_set`, `handler_policy_get`: the policy as stored.
    HandlerPolicy(HandlerPolicy),
    /// `choice_policy_set`, `choice_policy_get`: the policy as stored.
    ChoicePolicy(crate::choice_policy::ChoicePolicy),
    /// `classify`: every classifier's labels, the modes decode-to-identify
    /// considered with their score and outcome, and the allocations the knowledge
    /// providers hold for the selection's band from its source's vantage (the first
    /// assignments in the register's rank order, then the plan rows: [`nearest_of`]).
    #[schemars(transform = require_all_value)]
    Classification {
        labels: Vec<Label>,
        tried: Vec<Tried>,
        /// Always written; an older node's answer without it loads as empty.
        #[serde(default)]
        allocations: Vec<Allocation>,
        /// The licensed transmitters the band can come from, scored on the measured
        /// layer-1 label (`origin_lookup`'s answer); `null` from an older node.
        #[serde(default)]
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<crate::node::OriginAnswer>"
        )]
        origins: Option<crate::node::OriginAnswer>,
        /// The register's answer for the band from the same lookup as `origins`, with
        /// the node's verdict; `null` with no describing provider, and from an older
        /// node.
        #[serde(default)]
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<crate::register::RegisterAnswer>"
        )]
        register: Option<Box<crate::register::RegisterAnswer>>,
        /// Layer 1's measurement of the band (bandwidth, centre, snr, the 99 % power
        /// width, the audio's rms deviation, the SSB side and dial); `null` when layer 1
        /// could not measure it, and from an older node.
        #[serde(default)]
        #[schemars(required, schema_with = "nullable_features")]
        features: Option<Box<crate::classify::FeatureRecord>>,
        /// The one job the band answers (`crate::choice::choose_now`): the job, its
        /// evidence, runner-up and the rows that could prove otherwise; `null` from
        /// `capture_classify` and from an older node.
        #[serde(default)]
        #[schemars(
            required,
            schema_with = "crate::types::nullable::<crate::choice::Choice>"
        )]
        choice: Option<Box<crate::choice::Choice>>,
    },
    /// A source's gain after `source_set_gain`.
    Gain(GainInfo),
    /// A source's input after `source_set_input`.
    #[serde(rename = "source_input")]
    Input(InputInfo),
    /// `plan_start`: the capture the channels run in, what started, what already ran,
    /// what was refused, and warnings to repeat to the operator.
    PlanStart {
        plan: String,
        source: SourceId,
        capture: Tuning,
        started: Vec<PlanStarted>,
        existing: Vec<PlanExisting>,
        refused: Vec<PlanRefused>,
        warnings: Vec<String>,
    },
    /// `set_start`: each role's source and capture, what started, what already ran,
    /// what was refused, and warnings to repeat to the operator.
    SetStart {
        set: String,
        radios: BTreeMap<String, SetRadio>,
        started: Vec<SetStarted>,
        existing: Vec<SetExisting>,
        refused: Vec<SetRefused>,
        warnings: Vec<String>,
    },
    /// `set_stop`: the instance's jobs stopped, those that had already ended, and those
    /// that could not be stopped.
    SetStopped {
        set: String,
        stopped: Vec<JobId>,
        ended: Vec<JobId>,
        failed: Vec<JobStopFailed>,
    },
    /// `jobs_stop`: the jobs stopped and those that could not be.
    JobsStopped {
        stopped: Vec<JobId>,
        failed: Vec<JobStopFailed>,
    },
    Ok,
    /// `capture_list`: the records, newest first.
    Captures(Vec<crate::bursts::CaptureRecord>),
    /// `packets_list`: the records, newest first.
    PacketCaptures(Vec<crate::packets::PacketCaptureRecord>),
    /// `artefacts_list`: the records, in the order they were stored.
    Artefacts(Vec<crate::artefacts::ArtefactRecord>),
    /// `capture_show`: the record and its `.sigmf-meta` as JSON.
    Capture {
        record: crate::bursts::CaptureRecord,
        meta: serde_json::Value,
    },
    /// `station_set`, `station_get` and `station_clear`: the station, `null` for none.
    Station(Option<crate::station::Station>),
    /// `signature_list`: the records, newest first.
    Signatures(Vec<crate::signatures::SignatureRecord>),
    /// `signature_show`, `signature_propose`, `signature_accept`, `signature_reject`,
    /// `signature_retract` and `signature_delete` (as it stood): the record.
    Signature(Box<crate::signatures::SignatureRecord>),
    /// `origin_lookup`: the lit sites, best first.
    Origins(crate::node::OriginAnswer),
    /// `register_site`: the site's channels.
    RegisterSite(crate::register::SiteAnswer),
    /// `host`: the CPU and the picture pipelines' record.
    Host(crate::host::HostRecord),
    Schema(serde_json::Value),
}

impl Op {
    /// The snake_case tag this variant serialises under `op`.
    pub fn name(&self) -> &'static str {
        match self {
            Op::SourceList {} => "source_list",
            Op::SourceEnsure { .. } => "source_ensure",
            Op::SourcePin { .. } => "source_pin",
            Op::SourceUnpin { .. } => "source_unpin",
            Op::SourceMeasure { .. } => "source_measure",
            Op::SourceFree { .. } => "source_free",
            Op::SourceSetGain { .. } => "source_set_gain",
            Op::SourceSetInput { .. } => "source_set_input",
            Op::SourceFit { .. } => "source_fit",
            Op::SourceSetCapture { .. } => "source_set_capture",
            Op::JobStart { .. } => "job_start",
            Op::JobAttach { .. } => "job_attach",
            Op::JobRetune { .. } => "job_retune",
            Op::MixStart { .. } => "mix_start",
            Op::StationSet { .. } => "station_set",
            Op::StationGet {} => "station_get",
            Op::StationClear {} => "station_clear",
            Op::CaptureList { .. } => "capture_list",
            Op::CaptureShow { .. } => "capture_show",
            Op::CaptureClassify { .. } => "capture_classify",
            Op::CaptureDelete { .. } => "capture_delete",
            Op::CapturePin { .. } => "capture_pin",
            Op::CaptureUnpin { .. } => "capture_unpin",
            Op::PacketsList {} => "packets_list",
            Op::PacketsDelete { .. } => "packets_delete",
            Op::ArtefactsList {} => "artefacts_list",
            Op::ArtefactsDelete { .. } => "artefacts_delete",
            Op::SignatureList { .. } => "signature_list",
            Op::SignatureShow { .. } => "signature_show",
            Op::SignaturePropose { .. } => "signature_propose",
            Op::SignatureAccept { .. } => "signature_accept",
            Op::SignatureReject { .. } => "signature_reject",
            Op::SignatureRetract { .. } => "signature_retract",
            Op::SignatureDelete { .. } => "signature_delete",
            Op::PlanStart { .. } => "plan_start",
            Op::JobList { .. } => "job_list",
            Op::JobStop { .. } => "job_stop",
            Op::JobRestart { .. } => "job_restart",
            Op::JobsStop { .. } => "jobs_stop",
            Op::JobContext { .. } => "job_context",
            Op::IqRead { .. } => "iq_read",
            Op::StreamList {} => "stream_list",
            Op::StreamTail { .. } => "stream_tail",
            Op::GraphGet { .. } => "graph_get",
            Op::GraphPut { .. } => "graph_put",
            Op::GraphStart { .. } => "graph_start",
            Op::BitsStart { .. } => "bits_start",
            Op::CaptureDecode { .. } => "capture_decode",
            Op::KnowledgeLookup { .. } => "knowledge_lookup",
            Op::OriginLookup { .. } => "origin_lookup",
            Op::RegisterSite { .. } => "register_site",
            Op::ChannelPlans {} => "channel_plans",
            Op::ModesList { .. } => "modes_list",
            Op::ThemesList {} => "themes_list",
            Op::SetList {} => "set_list",
            Op::SetStart { .. } => "set_start",
            Op::SetStop { .. } => "set_stop",
            Op::ModesShow { .. } => "modes_show",
            Op::ModesReload {} => "modes_reload",
            Op::HandlerPolicySet { .. } => "handler_policy_set",
            Op::HandlerPolicyGet {} => "handler_policy_get",
            Op::ChoicePolicySet { .. } => "choice_policy_set",
            Op::ChoicePolicyGet {} => "choice_policy_get",
            Op::Classify { .. } => "classify",
            Op::Host { .. } => "host",
            Op::Schema {} => "schema",
        }
    }

    /// Whether the op only reads the node's state: its result is left out of
    /// `ops.log` when it succeeds (a page polls these several times a second).
    pub fn read_only(&self) -> bool {
        matches!(
            self,
            Op::SourceList {}
                | Op::SourceFree { .. }
                | Op::JobList { .. }
                | Op::StreamList {}
                | Op::StreamTail { .. }
                | Op::Schema {}
                | Op::JobContext { .. }
                | Op::GraphGet { .. }
                | Op::KnowledgeLookup { .. }
                | Op::RegisterSite { .. }
                | Op::ChannelPlans {}
                | Op::ModesList { .. }
                | Op::ThemesList {}
                | Op::SetList {}
                | Op::ModesShow { .. }
                | Op::HandlerPolicyGet {}
                | Op::ChoicePolicyGet {}
                | Op::StationGet {}
                | Op::CaptureList { .. }
                | Op::CaptureShow { .. }
                | Op::PacketsList {}
                | Op::ArtefactsList {}
                | Op::SignatureList { .. }
                | Op::SignatureShow { .. }
                // The band form only: the job form writes the job's context.
                | Op::OriginLookup { job: None, .. }
                // Without `probe`: a probe runs the trials, programs on the host.
                | Op::Host { probe: false }
        )
    }

    /// The op as JSON for the `ops` stream: the full value when it fits in
    /// [`OPS_RESULT_LIMIT_BYTES`], otherwise
    /// `{"op": <name>, "truncated": true, "bytes": n}`. A value that fails to
    /// serialise is summarised with `bytes: 0`.
    pub fn summary_json(&self) -> serde_json::Value {
        bounded_json(self, "op", self.name())
    }
}

/// `value` as JSON when its serialisation fits in [`OPS_RESULT_LIMIT_BYTES`],
/// else `{tag: name, "truncated": true, "bytes": n}`; a serde failure gives
/// `bytes: 0`.
fn bounded_json<T: Serialize>(value: &T, tag: &str, name: &str) -> serde_json::Value {
    let summary = |bytes: usize| {
        let mut m = serde_json::Map::new();
        m.insert(tag.into(), name.into());
        m.insert("truncated".into(), true.into());
        m.insert("bytes".into(), bytes.into());
        serde_json::Value::Object(m)
    };
    match serde_json::to_vec(value) {
        Ok(buf) if buf.len() > OPS_RESULT_LIMIT_BYTES => summary(buf.len()),
        Ok(buf) => serde_json::from_slice(&buf).unwrap_or_else(|_| summary(0)),
        Err(_) => summary(0),
    }
}

impl OpResult {
    /// The snake_case tag this variant serialises under `result`.
    pub fn variant_name(&self) -> &'static str {
        match self {
            OpResult::Sources(_) => "sources",
            OpResult::SourceFree { .. } => "source_free",
            OpResult::Tuning(_) => "tuning",
            OpResult::Job(_) => "job",
            OpResult::Jobs(_) => "jobs",
            OpResult::Context(_) => "context",
            OpResult::Iq { .. } => "iq",
            OpResult::Streams(_) => "streams",
            OpResult::Frames { .. } => "frames",
            OpResult::Graph(_) => "graph",
            OpResult::Knowledge { .. } => "knowledge",
            OpResult::ChannelPlans { .. } => "channel_plans",
            OpResult::Modes { .. } => "modes",
            OpResult::Themes { .. } => "themes",
            OpResult::Sets(_) => "sets",
            OpResult::Mode { .. } => "mode",
            OpResult::ModesReloaded(_) => "modes_reloaded",
            OpResult::HandlerPolicy(_) => "handler_policy",
            OpResult::ChoicePolicy(_) => "choice_policy",
            OpResult::Classification { .. } => "classification",
            OpResult::Gain(_) => "gain",
            OpResult::Input(_) => "source_input",
            OpResult::PlanStart { .. } => "plan_start",
            OpResult::SetStart { .. } => "set_start",
            OpResult::SetStopped { .. } => "set_stopped",
            OpResult::JobsStopped { .. } => "jobs_stopped",
            OpResult::Ok => "ok",
            OpResult::Schema(_) => "schema",
            OpResult::Station(_) => "station",
            OpResult::Captures(_) => "captures",
            OpResult::PacketCaptures(_) => "packet_captures",
            OpResult::Artefacts(_) => "artefacts",
            OpResult::Capture { .. } => "capture",
            OpResult::Signatures(_) => "signatures",
            OpResult::Signature(_) => "signature",
            OpResult::Origins(_) => "origins",
            OpResult::RegisterSite(_) => "register_site",
            OpResult::Host(_) => "host",
        }
    }

    /// The result as JSON for the `ops` stream: the full value when it fits
    /// in [`OPS_RESULT_LIMIT_BYTES`], otherwise
    /// `{"result": <variant>, "truncated": true, "bytes": n}`. A value that
    /// fails to serialise is summarised with `bytes: 0`. A truncated `plan_start`,
    /// `set_start`, `jobs_stop` or `set_stop` keeps what its reader needs: `counts`, and
    /// the starts' `warnings`.
    pub fn summary_json(&self) -> serde_json::Value {
        let mut v = bounded_json(self, "result", self.variant_name());
        if v.get("truncated").is_some() {
            match self {
                OpResult::PlanStart {
                    started,
                    existing,
                    refused,
                    warnings,
                    ..
                } => {
                    v["counts"] = serde_json::json!({
                        "started": started.len(),
                        "existing": existing.len(),
                        "refused": refused.len(),
                    });
                    v["warnings"] = serde_json::json!(warnings);
                }
                OpResult::SetStopped {
                    stopped,
                    ended,
                    failed,
                    ..
                } => {
                    v["counts"] = serde_json::json!({
                        "stopped": stopped.len(),
                        "ended": ended.len(),
                        "failed": failed.len(),
                    });
                }
                OpResult::SetStart {
                    started,
                    existing,
                    refused,
                    warnings,
                    ..
                } => {
                    v["counts"] = serde_json::json!({
                        "started": started.len(),
                        "existing": existing.len(),
                        "refused": refused.len(),
                    });
                    v["warnings"] = serde_json::json!(warnings);
                }
                OpResult::JobsStopped { stopped, failed } => {
                    v["counts"] = serde_json::json!({
                        "stopped": stopped.len(),
                        "failed": failed.len(),
                    });
                }
                _ => {}
            }
        }
        v
    }
}

/// Largest result JSON, in bytes, carried whole on the `ops` stream.
pub const OPS_RESULT_LIMIT_BYTES: usize = 8192;

/// The `ops` stream's event payload for one applied operation:
/// `{"op", "outcome": "ok"|"error", "result"|"error", "elapsed_ms",
/// "transport"}` where `transport` names the caller (see
/// [`crate::node::Node::apply_from`]); see [`Op::summary_json`] and
/// [`OpResult::summary_json`] and [`OpError::summary_json`] for large ops,
/// results and errors.
pub fn ops_payload(
    op: &Op,
    outcome: &Result<OpResult, OpError>,
    elapsed_ms: u64,
    transport: &str,
) -> serde_json::Value {
    let op = op.summary_json();
    let mut v = serde_json::json!({
        "op": op,
        "elapsed_ms": elapsed_ms,
        "transport": transport,
    });
    match outcome {
        Ok(r) => {
            v["outcome"] = "ok".into();
            v["result"] = r.summary_json();
        }
        Err(e) => {
            v["outcome"] = "error".into();
            v["error"] = e.summary_json();
        }
    }
    v
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "error", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
// The variant and field doc comments are the schema's descriptions, which
// `zeta operating-guide --page errors` renders as docs/reference/errors.md: each variant
// says when it happens, then a paragraph that starts "What to do:". They follow
// docs/style.md. A note for the code's readers is a plain comment.
pub enum OpError {
    /// A number is outside the range that its field accepts.
    ///
    /// What to do: send a number from `min` to `max`, or `suggested` when it is set. When
    /// `why` starts `insufficient bandwidth`, the source cannot stream that wide. Narrow
    /// the request or use a wider source.
    OutOfRange {
        /// The field that holds the number.
        field: String,
        /// The number sent.
        value: i64,
        /// The least number that the field accepts.
        min: i64,
        /// The greatest number that the field accepts.
        max: i64,
        /// A number in range that the request probably meant, such as the number sent
        /// with its dropped zeros restored; `null` for none.
        #[schemars(required, schema_with = "crate::types::nullable::<u64>")]
        suggested: Option<u64>,
        /// Why the bound is what it is, such as a source's measured ceiling
        /// (`insufficient bandwidth: ...`); `null` when there is nothing to add.
        #[schemars(required, schema_with = "crate::types::nullable::<String>")]
        why: Option<String>,
    },
    /// The source is held at `current`, and the request does not fit inside that capture
    /// window. The jobs in `holders` hold it, or a pin does.
    ///
    /// What to do: report the conflict, its holders and `options`; the operator decides. A
    /// band inside `current` needs no stop. Use another source only as the request and the
    /// radio policy allow. Stop a holder (`job_stop`), or name it in `replace`, only when the
    /// request names that job or the run allows it. `job_stop` also takes a job you started
    /// in this run.
    Conflict {
        /// The source that the request named.
        source: SourceId,
        /// The jobs that hold the source, by id; empty when only a pin holds it.
        holders: Vec<JobId>,
        /// The capture window that the source holds now.
        current: Tuning,
        /// The ways out, in words, such as `choose a band inside current`,
        /// `unpin source <id> (source_unpin)` or `retry with replace: [<job>, ...]`.
        options: Vec<String>,
    },
    /// A name or an id matches nothing that the node knows, such as a source, a job, a
    /// mode or a channel plan.
    ///
    /// What to do: choose a value from `known`. Ids come from the operations that list
    /// them, such as `source_list` and `job_list`. Never invent an id.
    Unknown {
        /// The field that holds the name.
        field: String,
        /// The name sent.
        value: String,
        /// The names that the field accepts now; empty when the node has no list to give.
        known: Vec<String>,
    },
    // Struct variants, not `Ring(RingError)`: flattening a tagged enum into this one
    // makes a schema that cannot forbid extra fields.
    /// A read of a source's recent samples, its IQ history, cannot be served.
    ///
    /// What to do: read `detail.cause`, then call the operation again yourself, on a span
    /// inside the history that the source keeps. For `too_old`, start at or after
    /// `detail.earliest_ns`; for `gap`, keep to one side of the gap.
    Ring {
        /// Why the read failed: `cause` names it, and the other fields give the times.
        detail: RingError,
    },
    /// A graph does not validate.
    ///
    /// What to do: read `detail.cause`, then fix the node or the edge that it names. The
    /// stage kinds and their params are in `schema`.
    Graph {
        /// What is wrong: `cause` names it, and the other fields name the node or the edge.
        detail: GraphError,
    },
    // A struct variant, not `Other(String)`: an internally tagged enum cannot carry a
    // bare string.
    /// Any other refusal or failure. `message` says what went wrong.
    ///
    /// What to do: read `message` and act on it. Report it to the operator when it names a
    /// fault of the node, a source or the host. A `message` that starts `invalid operation:
    /// missing field` names a field the call left out, such as `kind`. Send the call again
    /// with that field, as every field is required. Never send a refused call again
    /// unchanged.
    Other {
        /// What went wrong, in words.
        message: String,
    },
    /// A start matches the running job `job`. A rigid start matches when the source, the
    /// job kind, the band, `deviation_hz`, `sideband`, the handler and the resolved
    /// options are the same. Another handler on the same band is another job, and can
    /// start; so is a start that differs only in a resolved option. The lease decides
    /// whether both fit, as for two handlers on one band; a start that names the
    /// default explicitly duplicates one that named nothing. A `beside` start
    /// matches when a member of the group already runs its handler. A replay matches when
    /// the same capture set already replays with the same mode and handler.
    ///
    /// What to do: use the running job. Stop `job`, or name it in `replace`, only when the
    /// request names that job or the run allows it. `job_stop` also takes a job you started
    /// in this run.
    Duplicate {
        /// The running job that the start matches.
        job: JobId,
        /// The match, in words.
        message: String,
    },
    /// No handler of `mode` can serve the start. `passed` lists each handler and why the
    /// policy passed it over.
    ///
    /// What to do: read each `why`. Install a missing program, name another handler in
    /// `handler`, or change the policy with `handler_policy_set`. `modes_list` shows what
    /// this node can run.
    NoHandler {
        /// The mode that the start named.
        mode: String,
        /// Each handler of the mode, with why the policy passed it over.
        passed: Vec<Passed>,
    },
}

impl OpError {
    /// The snake_case tag this variant serialises under `error`.
    pub fn name(&self) -> &'static str {
        match self {
            OpError::OutOfRange { .. } => "out_of_range",
            OpError::Conflict { .. } => "conflict",
            OpError::Unknown { .. } => "unknown",
            OpError::Ring { .. } => "ring",
            OpError::Graph { .. } => "graph",
            OpError::Other { .. } => "other",
            OpError::Duplicate { .. } => "duplicate",
            OpError::NoHandler { .. } => "no_handler",
        }
    }

    /// The error as JSON for the `ops` stream: the full value when it fits in
    /// [`OPS_RESULT_LIMIT_BYTES`], otherwise
    /// `{"error": <variant>, "truncated": true, "bytes": n}`. A value that
    /// fails to serialise is summarised with `bytes: 0`.
    pub fn summary_json(&self) -> serde_json::Value {
        bounded_json(self, "error", self.name())
    }
}

// Hand-written: thiserror treats a field named `source` as the error source.
impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpError::OutOfRange {
                field,
                value,
                min,
                max,
                suggested,
                why,
            } => {
                write!(f, "{field} {value} out of range {min}..={max}")?;
                match suggested {
                    Some(s) if (*s as i128) > (*max as i128) => {
                        // A suggested Hz past the cap (a remote's `max_bandwidth_hz`).
                        if let Ok(max) = u64::try_from(*max) {
                            f.write_str(&crate::port::over_cap(Some(*s), max))?;
                        }
                    }
                    Some(s) => write!(f, "; did you mean {s}?")?,
                    None => {}
                }
                match why {
                    Some(w) => write!(f, ": {w}"),
                    None => Ok(()),
                }
            }
            OpError::Conflict {
                source,
                holders,
                current,
                options,
            } => write!(
                f,
                "source {} is held by {:?} at centre {} Hz, bandwidth {} Hz; options: {}",
                source.0,
                holders.iter().map(|j| j.0.as_str()).collect::<Vec<_>>(),
                current.center_hz.0,
                current.bandwidth_hz.0,
                options.join("; ")
            ),
            OpError::Unknown {
                field,
                value,
                known,
            } => {
                write!(f, "unknown {field} {value:?}; known: {}", known.join(", "))
            }
            OpError::Ring { detail } => write!(f, "{detail}"),
            OpError::Graph { detail } => write!(f, "{detail}"),
            OpError::Other { message } | OpError::Duplicate { message, .. } => f.write_str(message),
            OpError::NoHandler { mode, passed } => {
                write!(f, "no handler of {mode} can serve this start")?;
                for (i, p) in passed.iter().enumerate() {
                    let sep = if i == 0 { ": " } else { "; " };
                    write!(f, "{sep}{}: {}", p.id, p.why)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for OpError {}

/// Propose the value a caller probably meant when `value` is out of
/// `[min, max]` by whole powers of ten (dropped or extra zeros): multiply when
/// below `min`, divide (only when exact) when above `max`. The SI-prefix
/// scales 10^3 and 10^6 are tried first, then 10^1, 10^2, 10^4, 10^5; the
/// first that lands in range wins. Prefix-first matters for wide ranges: for
/// 101500 in 1 MHz..6 GHz plain smallest-k would give 1015000, not 101500000.
pub fn suggest(value: u64, min: u64, max: u64) -> Option<u64> {
    let in_range = |v: u64| (min..=max).contains(&v);
    [3u32, 6, 1, 2, 4, 5].into_iter().find_map(|k| {
        let p = 10u64.pow(k);
        let v = if value < min {
            value.checked_mul(p)?
        } else if value > max && value.is_multiple_of(p) {
            value / p
        } else {
            return None;
        };
        in_range(v).then_some(v)
    })
}

/// JSON schemas of `Op`, `OpResult` and `OpError` under `op`, `result`,
/// `error`. The `schema` operation answers with [`Node::schema`], which adds
/// the node's stage kinds under `stages`.
///
/// `$defs.JobKind` lists the built-in kinds and the embedded mode rows' ids (read from
/// the row files alone, without a stage registry); an operator row's id is accepted too.
pub fn schema() -> serde_json::Value {
    let mut v = serde_json::json!({
        "op": schemars::schema_for!(Op),
        "result": schemars::schema_for!(OpResult),
        "error": schemars::schema_for!(OpError),
    });
    let mut kinds: Vec<String> = BUILTIN_KINDS.iter().map(|k| k.name().into()).collect();
    for (_, text) in ModeRegistry::embedded() {
        let id = serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|row| row["id"].as_str().map(String::from));
        if let Some(id) = id.filter(|id| !kinds.contains(id)) {
            kinds.push(id);
        }
    }
    let job_kind = serde_json::json!({
        "type": "string",
        "enum": kinds,
        "description": "A built-in job kind or an embedded mode's id, or the id of an operator mode (modes_list)",
    });
    for part in ["op", "result", "error"] {
        if let Some(defs) = v[part]["$defs"].as_object_mut()
            && defs.contains_key("JobKind")
        {
            defs.insert("JobKind".into(), job_kind.clone());
        }
    }
    v
}

/// A signature record as the `signature_*` ops answer it.
fn signature_result(r: crate::signatures::SignatureRecord) -> OpResult {
    OpResult::Signature(Box::new(r))
}

/// `register_site`: the site's channels from the provider named `provider`. The id is
/// checked by the register id rule before any provider is asked; a provider the node
/// lacks, or one with no sites, is `unknown` naming the registers it has; a register that
/// fails is `other` with its reason.
async fn register_site(
    node: &Node,
    provider: String,
    site_id: String,
) -> Result<OpResult, OpError> {
    crate::register::check_register_id("site_id", &site_id).map_err(other)?;
    let registers: Vec<_> = node
        .knowledge()
        .into_iter()
        .filter(|p| p.gives_assignments())
        .collect();
    let unknown = || OpError::Unknown {
        field: "provider".into(),
        value: provider.clone(),
        known: registers.iter().map(|p| p.name().to_string()).collect(),
    };
    let p = registers
        .iter()
        .find(|p| p.name() == provider)
        .ok_or_else(unknown)?;
    match p.site(&site_id).await {
        None => Err(unknown()),
        Some(Ok(answer)) => Ok(OpResult::RegisterSite(answer)),
        Some(Err(reason)) => Err(other(format!("register_site: {provider}: {reason}"))),
    }
}

fn other(e: impl std::fmt::Display) -> OpError {
    OpError::Other {
        message: e.to_string(),
    }
}

fn range(field: &str, value: u64, min: u64, max: u64) -> Result<(), OpError> {
    if (min..=max).contains(&value) {
        return Ok(());
    }
    Err(OpError::OutOfRange {
        field: field.into(),
        value: value as i64,
        min: min as i64,
        max: max as i64,
        suggested: suggest(value, min, max),
        why: None,
    })
}

fn unknown_source(node: &Node, source: &SourceId) -> OpError {
    let mut known: Vec<String> = node.ports().into_iter().map(|(id, _)| id.0).collect();
    known.sort();
    OpError::Unknown {
        field: "source".into(),
        value: source.0.clone(),
        known,
    }
}

fn unknown_job(node: &Node, job: &JobId) -> OpError {
    let known = node.job_list().into_iter().map(|r| r.id.0).collect();
    OpError::Unknown {
        field: "job".into(),
        value: job.0.clone(),
        known,
    }
}

/// The refusal of a `graph_put` of a replay (`capture_decode`): its graph is its mode's,
/// built for the recording it replays.
fn replay_refusal(node: &Node, job: &JobId) -> Option<OpError> {
    node.job_list()
        .iter()
        .find(|r| &r.id == job)
        .is_some_and(|r| r.replay.is_some())
        .then(|| other("a replay's graph is its mode's"))
}

/// The refusal of a `job_retune` or `graph_put` (`stop` false) or a `job_stop` (`stop`
/// true) of `job` when a controller started it (its record's `owner`: a watch's identify
/// run or that run's trial child): the controller's dwell is not the caller's to spoil,
/// so the caller is pointed at the owner. A stop is refused only while both run, so a
/// stop of one that ended is the usual no-op and a record its owner left behind can
/// still be stopped; a retune of such a record is refused without naming the owner as
/// the job to stop.
fn owned_refusal(node: &Node, job: &JobId, stop: bool) -> Option<OpError> {
    let jobs = node.job_list();
    let rec = jobs.iter().find(|r| &r.id == job)?;
    let owner = rec.owner.as_ref()?;
    let owner_rec = jobs.iter().find(|r| &r.id == owner);
    let by = match owner_rec {
        Some(r) => format!("{} {}", r.kind, owner.0),
        None => format!("job {}", owner.0),
    };
    let owner_runs = owner_rec.is_some_and(|r| r.state == JobState::Running);
    match (stop, owner_runs) {
        (true, true) if rec.state == JobState::Running => Some(other(format!(
            "job {} is run by {by}: stop that job",
            job.0
        ))),
        (true, _) => None,
        (false, true) => Some(other(format!(
            "job {} is run by {by}: stop that job, or start a new one",
            job.0
        ))),
        (false, false) => Some(other(format!(
            "job {} was started by {by}, which is not running: stop it, or start a new job",
            job.0
        ))),
    }
}

fn port_error(e: PortError) -> OpError {
    match e {
        PortError::OutOfRange {
            field,
            value,
            min,
            max,
            suggested,
        } => OpError::OutOfRange {
            field: field.into(),
            value: value.min(i64::MAX as u64) as i64,
            min: min.min(i64::MAX as u64) as i64,
            max: max.min(i64::MAX as u64) as i64,
            suggested: suggested.or_else(|| suggest(value, min, max)),
            why: None,
        },
        e => other(e),
    }
}

fn lease_error(e: LeaseError) -> OpError {
    match e {
        LeaseError::Conflict {
            source,
            holders,
            current,
            options,
        } => OpError::Conflict {
            source,
            holders,
            current,
            options,
        },
        LeaseError::Port(p) => port_error(p),
    }
}

fn node_error(node: &Node, e: NodeError) -> OpError {
    match e {
        NodeError::UnknownSource(s) => unknown_source(node, &s),
        NodeError::UnknownJob(j) => unknown_job(node, &j),
        NodeError::Graph(detail) => OpError::Graph { detail },
        NodeError::Lease(l) => lease_error(l),
        // A range error keeps its corrective shape (`field`, the range, `suggested`);
        // anything else reads as the source's failure.
        NodeError::SourcePort(_, p @ PortError::OutOfRange { .. }) => port_error(p),
        e @ NodeError::SourcePort(..) => other(e),
        NodeError::InputNotRunning(j) => OpError::Other {
            message: format!("job {} is not running", j.0),
        },
        NodeError::NoAudioStream(j) => OpError::Other {
            message: format!("job {} has no audio stream", j.0),
        },
        e @ (NodeError::NoVoice { .. }
        | NodeError::NoPacketStream(..)
        | NodeError::NoChannelStream(_)) => other(e),
        NodeError::Expand(e) => e,
        NodeError::Duplicate { message, job } => OpError::Duplicate { message, job },
        NodeError::Other(message) => OpError::Other { message },
        e @ (NodeError::Io(_) | NodeError::DuplicateSource(_) | NodeError::Stopped(_)) => other(e),
    }
}

/// The source's port, once `want` is checked against its declared ranges, so
/// the corrective error never depends on the port's own `tune`.
fn checked_port(
    node: &Node,
    source: &SourceId,
    want: &Tuning,
) -> Result<std::sync::Arc<dyn Port>, OpError> {
    checked_port_up_to(node, source, want, |caps| caps.max_bandwidth_hz.value().0)
}

/// [`checked_port`] with the widest band given by `max_band` of the
/// capabilities: a scan's band may be as wide as the tune range plus one capture.
fn checked_port_up_to(
    node: &Node,
    source: &SourceId,
    want: &Tuning,
    max_band: impl Fn(&Capabilities) -> u64,
) -> Result<std::sync::Arc<dyn Port>, OpError> {
    let port = node
        .port(source)
        .ok_or_else(|| unknown_source(node, source))?;
    let caps = port.capabilities();
    range(
        "center_hz",
        want.center_hz.0,
        caps.tune_min_hz.value().0,
        caps.tune_max_hz.value().0,
    )?;
    let widest = max_band(caps);
    range("bandwidth_hz", want.bandwidth_hz.0, 1, widest).map_err(|mut e| {
        if let (crate::types::Claim::Measured(cap), OpError::OutOfRange { why, .. }) =
            (&caps.max_bandwidth_hz, &mut e)
            && cap.0 == widest
        {
            *why = Some(format!(
                "insufficient bandwidth: {} delivers at most {} Hz (measured at open)",
                source.0, cap.0
            ));
        }
        e
    })?;
    Ok(port)
}

/// The capture band `id` leased on `port`: the port's current band, else the
/// first holder's (as the lease manager takes it), or `None` once `id` holds
/// no lease (the job already ended).
fn leased_band(node: &Node, port: &dyn Port, id: &JobId) -> Option<Tuning> {
    let holders = node.lease_holders(port.id());
    if !holders.iter().any(|(j, _)| j == id) {
        return None;
    }
    port.current().or_else(|| holders.first().map(|(_, t)| *t))
}

/// `job_start` expands against the pre-tune rate and leases under the same
/// hold of the source's gate as the tune, so no other job can lease in between;
/// this stays as a defensive check for a port whose `current()` moves outside
/// the gate (a fault recovery retuning it), when the lease may share a capture
/// at another rate. Re-expand against the leased rate and relaunch the
/// job under the same id (`job_graph_put`), once; if the rate moves again the
/// job is stopped and the start is a `Conflict`. Kinds without a `channel`
/// node do not depend on the rate and are left alone.
#[allow(clippy::too_many_arguments)]
async fn reconcile_rate(
    node: &Node,
    port: &dyn Port,
    id: &JobId,
    kind: JobKind,
    tuning: Tuning,
    start_params: (Option<Hz>, Option<Sideband>),
    opts: StartOpts<Option<&str>>,
    options: &BTreeMap<String, serde_json::Value>,
    mut expected: Hz,
) -> Result<(), OpError> {
    if !kind.channelised() {
        return Ok(());
    }
    for attempt in 0..2 {
        let Some(leased) = leased_band(node, port, id) else {
            return Ok(());
        };
        if leased.bandwidth_hz == expected {
            return Ok(());
        }
        if attempt == 1 {
            // Best effort: the conflict is the answer whether or not the stop lands.
            let _ = node.job_stop(id).await;
            let holders = node
                .lease_holders(port.id())
                .into_iter()
                .map(|(j, _)| j)
                .filter(|j| j != id)
                .collect();
            return Err(OpError::Conflict {
                source: port.id().clone(),
                holders,
                current: leased,
                options: vec!["retry job_start".into(), "stop one of the holders".into()],
            });
        }
        let graph = match kind.expand_voiced(
            port.id(),
            tuning,
            leased.bandwidth_hz,
            node.bank_bin_rate(port.id(), leased),
            start_params,
            opts,
            &node.modes(),
        ) {
            Ok(mut g) => {
                inject_options(&mut g, options);
                g
            }
            Err(e) => {
                let _ = node.job_stop(id).await;
                return Err(e);
            }
        };
        node.job_graph_set(id, graph, Some(leased.bandwidth_hz))
            .await
            .map_err(|e| node_error(node, e))?;
        expected = leased.bandwidth_hz;
    }
    Ok(())
}

/// `job_start`'s check of `options`: resolved against the one handler the start runs
/// (the row's own or the chosen one) before anything is stopped, tuned or leased.
/// Every option the start names must be one the row's program block declares, and its
/// value one the block allows (naming the option and what is allowed); a start of a
/// kind whose chosen handler declares none (a built-in kind, an in-process row, a
/// handler file's program block without `options`) names no option. The answer fills
/// in every declared option's default, so two starts of the same row see the same map.
pub(crate) fn check_options(
    kind: &JobKind,
    handler: Option<&str>,
    modes: &ModeRegistry,
    asked: &BTreeMap<String, serde_json::Value>,
) -> Result<BTreeMap<String, serde_json::Value>, OpError> {
    // A start of a kind with no mode row (a built-in kind, an elastic kind) names no
    // option; an in-process row's own handler (a row with no program of its own) is the
    // stand-in (`mode_handler` refuses it as not ready).
    let row = kind.mode_row(modes)?;
    let block = row.and_then(|row| mode_handler(modes, row, handler).ok().and_then(|(_, b)| b));
    let Some(block) = block else {
        if asked.is_empty() {
            return Ok(BTreeMap::new());
        }
        return Err(other(format!(
            "{} runs no program that declares options (option {} given)",
            kind.name(),
            asked.keys().next().map(String::as_str).unwrap_or_default()
        )));
    };
    resolve_options(kind, row, &block.options, asked)
}

/// The options `block` declares resolved against `asked`: every declared option's
/// default, with each asked option's value checked (one of its `values`, or within its
/// range) in its place, stored as the form it takes (a whole number as that integer,
/// a number that spells a value as the value's string). The resolved map is what a
/// `job_start` carries into its job (and what a duplicate start compares against).
pub(crate) fn resolve_options(
    kind: &JobKind,
    row: Option<&ModeRow>,
    block: &BTreeMap<String, ProgramOption>,
    asked: &BTreeMap<String, serde_json::Value>,
) -> Result<BTreeMap<String, serde_json::Value>, OpError> {
    let mode = row
        .map(|r| r.id.0.clone())
        .unwrap_or_else(|| kind.name().to_string());
    for name in asked.keys() {
        if !block.contains_key(name) {
            return Err(OpError::Unknown {
                field: format!("options.{name}"),
                value: name.clone(),
                known: block.keys().cloned().collect(),
            });
        }
    }
    let mut resolved = BTreeMap::new();
    for (name, o) in block {
        let v = match asked.get(name) {
            Some(v) => match o.canonical(v) {
                Some(v) => Some(v),
                // A whole number outside its range tells the range: `out_of_range`
                // when it fits the error's numbers, else the option's own refusal.
                // The number is read exactly (`as_i64` first, never through an f64
                // alone), so a value past the floats' 2^53 precision is not rounded
                // onto the edge and accepted.
                None => {
                    let out = match (crate::modes::exact_i128(v), o.min, o.max) {
                        (Some(n), Some(min), Some(max)) if n < min as i128 || n > max as i128 => {
                            let (n, min, max) = (n as i64, min as i64, max as i64);
                            OpError::OutOfRange {
                                field: format!("options.{name}"),
                                value: n,
                                min,
                                max,
                                suggested: match (
                                    u64::try_from(n),
                                    u64::try_from(min),
                                    u64::try_from(max),
                                ) {
                                    (Ok(n), Ok(min), Ok(max)) => suggest(n, min, max),
                                    _ => None,
                                },
                                why: None,
                            }
                        }
                        _ => bad_option(&mode, name, o, v),
                    };
                    return Err(out);
                }
            },
            None => None,
        };
        // A start that named nothing runs the option's default, as the declaration
        // resolved it (a whole-number default stored as that integer).
        let v = v.or_else(|| o.canonical(&o.default));
        if let Some(v) = v {
            resolved.insert(name.clone(), v);
        }
    }
    Ok(resolved)
}

/// An option's value it does not take: what it takes, and what was given.
fn bad_option(mode: &str, name: &str, o: &ProgramOption, v: &serde_json::Value) -> OpError {
    other(format!(
        "{mode} option {name} takes {} ({v} given)",
        o.allowed()
    ))
}

/// The options a start of `kind` runs with, resolved against its handler's program
/// block's declarations (`None`: the row's own): the block's defaults. For the
/// duplicate checks of starts whose options the start has not resolved (a plan's or a
/// set's channel); a start that names options resolves them with [`check_options`].
pub(crate) fn default_options(
    kind: &JobKind,
    handler: Option<&str>,
    modes: &ModeRegistry,
) -> BTreeMap<String, serde_json::Value> {
    let row = kind.mode_row(modes).ok().flatten();
    let block = row
        .as_ref()
        .and_then(|row| mode_handler(modes, row, handler).ok().and_then(|(_, b)| b));
    match (row.as_ref(), block) {
        (Some(row), Some(block)) => {
            resolve_options(kind, Some(row), &block.options, &BTreeMap::new()).unwrap_or_default()
        }
        _ => BTreeMap::new(),
    }
}

/// `job_start`'s checks of `sideband` (`ssb_demod` and a program row's handler take
/// one, every other kind takes none) and `deviation_hz` (only `fm_demod` and
/// `wfm_demod`, within 100..=75000 Hz); the deviation as `Hz`.
pub(crate) fn check_start_params(
    kind: &JobKind,
    deviation_hz: Option<u64>,
    sideband: Option<Sideband>,
    modes: Option<&ModeRegistry>,
) -> Result<Option<Hz>, OpError> {
    // A kind that expands through a mode row (`Mode`, or a dedicated kind whose row is
    // the mode's) lets the row's handler answer both: a program row's sideband is its
    // handler's to take, and a plan channel's check (whose registry this is not) keeps
    // the refusal here, as does every kind with a demodulator of its own.
    let mode_row = kind.mode_id().is_some();
    let builtin = if mode_row {
        modes.and_then(|m| kind.demod(m)).map(|(b, _)| b)
    } else {
        Some(kind.name())
    };
    if sideband.is_some() && builtin != Some("ssb_demod") && !(mode_row && builtin.is_none()) {
        return Err(other(format!(
            "sideband applies only to kind ssb_demod; pass null (kind is {})",
            kind.name()
        )));
    }
    match deviation_hz {
        None => Ok(None),
        Some(_) if !matches!(builtin, Some("fm_demod" | "wfm_demod")) => Err(other(format!(
            "deviation_hz applies only to kinds fm_demod and wfm_demod; pass null (kind is {})",
            kind.name()
        ))),
        Some(d) => {
            range("deviation_hz", d, FM_DEVIATION_MIN_HZ, FM_DEVIATION_MAX_HZ)?;
            Ok(Some(Hz(d)))
        }
    }
}

/// The sideband a start of `kind` runs, resolved against the handler the start chose
/// (a program row's own or a handler file's; a start of a kind with a demodulator of
/// its own runs the kind's own defaults, as [`check_start_params`] checked them):
/// `Some` only when that handler's demodulator is `ssb` — the start's own `sideband`
/// over the demodulator's — and the demodulator's audio needs twice its bandwidth of
/// band (the job's centre is the suppressed carrier, so the band holds both
/// sidebands). A `sideband` named for a handler whose demodulator is not `ssb` is
/// refused naming the handler and the mode; a band narrower than the audio needs is
/// refused as `bandwidth_hz` out of range, naming the least it may be and suggesting
/// the row's own band (the audio sets no top: a start wider than the row's still
/// fits). `job_start` asks this under the source's gate, before a sibling is started,
/// a holder stopped or anything tuned.
pub(crate) fn start_sideband(
    kind: &JobKind,
    handler: Option<&str>,
    sideband: Option<Sideband>,
    bandwidth_hz: u64,
    modes: &ModeRegistry,
) -> Result<Option<Sideband>, OpError> {
    // A kind with a demodulator of its own (or a variant row of one) runs the kind's
    // own defaults, and `job_start` checked the sideband against them already.
    if kind.demod(modes).is_some() {
        return Ok(sideband);
    }
    let Some(row) = kind.mode_row(modes)? else {
        return Ok(sideband);
    };
    let (h, block) = mode_handler(modes, row, handler)?;
    let Some(Demod::Ssb {
        sideband: own,
        audio_bandwidth_hz,
        ..
    }) = block.as_ref().and_then(|b| b.demod.as_ref())
    else {
        return match sideband {
            Some(_) => Err(other(format!(
                "handler {} of {} takes no sideband",
                h.id, row.id.0
            ))),
            None => Ok(None),
        };
    };
    if bandwidth_hz < 2 * audio_bandwidth_hz {
        // The audio has no widest band of its own: a start wider than the row's own
        // still fits (the job's band is the start's, not the row's), so the range
        // names no top.
        return Err(OpError::OutOfRange {
            field: "bandwidth_hz".into(),
            value: bandwidth_hz as i64,
            min: (2 * audio_bandwidth_hz) as i64,
            max: i64::MAX,
            suggested: Some(row.band.bandwidth_hz),
            why: None,
        });
    }
    Ok(Some(sideband.unwrap_or(*own)))
}

/// The params a relaunch of `kind`'s job runs, from the graph `stored` and the
/// handler the relaunch resolved (`handler`; the re-choice a restart or a recovery
/// made, the record's own otherwise): a kind with a demodulator of its own keeps what
/// the stored graph holds; a mode row's job runs what its handler's demodulator takes
/// — an `ssb` one the stored sideband, an `nbfm` one the stored deviation, a handler
/// whose demodulator takes neither nothing. Reading them this way (not straight from
/// the stored graph) is what makes a relaunch that re-chooses away from `ssb`
/// comparable with the job it lands beside: the ordinary duplicate check asks for the
/// `duplicate` the relaunch would run, not the one it last ran.
pub(crate) fn relaunch_start_params(
    kind: &JobKind,
    handler: Option<&str>,
    stored: &Graph,
    modes: &ModeRegistry,
) -> (Option<u64>, Option<Sideband>) {
    if kind.demod(modes).is_some() {
        return kind.start_params(stored);
    }
    let Ok(Some(row)) = kind.mode_row(modes) else {
        return (None, None);
    };
    let Ok((_, block)) = mode_handler(modes, row, handler) else {
        return (None, None);
    };
    match block.as_ref().and_then(|b| b.demod.as_ref()) {
        Some(Demod::Ssb { .. }) => (None, kind.start_params(stored).1),
        Some(Demod::Nbfm { .. }) => (kind.start_params(stored).0, None),
        _ => (None, None),
    }
}

/// `job_start`'s check of `audio_policy`: only a mode whose row `row` names
/// `"$audio_policy"` (a stage with several voices) takes one; any other kind is refused,
/// `audio_policy: <kind> has one voice`. `null` is always accepted.
pub(crate) fn check_audio_policy(
    kind: &JobKind,
    row: Option<&ModeRow>,
    audio_policy: Option<AudioPolicy>,
) -> Result<(), OpError> {
    if audio_policy.is_some() && !row.is_some_and(template::names_audio_policy) {
        return Err(other(format!(
            "audio_policy: {} has one voice",
            kind.name()
        )));
    }
    Ok(())
}

/// `job_start`'s and `plan_start`'s check of `speech_level`: only a mode whose row `row`
/// names `"$speech_level"` (a stage that levels its vocoder speech) takes one; any other
/// kind, an operator's row that predates the placeholder included, is refused,
/// `speech_level: <kind> has no vocoder speech`. `null` is always accepted.
pub(crate) fn check_speech_level(
    kind: &JobKind,
    row: Option<&ModeRow>,
    speech_level: Option<Levelling>,
) -> Result<(), OpError> {
    if speech_level.is_some() && !row.is_some_and(template::names_speech_level) {
        return Err(other(format!(
            "speech_level: {} has no vocoder speech",
            kind.name()
        )));
    }
    Ok(())
}

/// What a refused repeat of the running job `running` of row `row` says it runs with: its
/// `audio_policy` when the row names one, its `speech_level` (the row's default when it
/// asked none) when the row levels speech, and how to change them; empty for a row that
/// takes neither.
fn running_settings(row: &ModeRow, running: Option<&JobRecord>) -> String {
    let mut said = Vec::new();
    let mut what = Vec::new();
    if template::names_audio_policy(row) {
        let policy = running.and_then(|r| r.audio_policy).unwrap_or_default();
        said.push(format!("audio_policy {}", policy.name()));
        what.push("the policy");
    }
    if template::names_speech_level(row) {
        let level = running
            .and_then(|r| r.speech_level)
            .or(row.speech_level)
            .unwrap_or_default();
        said.push(format!("speech_level {}", level.name()));
        what.push("the speech level");
    }
    if said.is_empty() {
        return String::new();
    }
    format!(
        " ({}; a start with replace naming it changes {})",
        said.join(", "),
        what.join(" and ")
    )
}

/// The stream kinds `job_start`'s `needs` may hold: what a decoder outputs. An `artefact`
/// job runs a program row whose `decoder.artefacts` stores the files it writes, or a
/// handler file's entry with one.
const NEEDS_KINDS: [StreamKind; 5] = [
    StreamKind::Event,
    StreamKind::Packet,
    StreamKind::Audio,
    StreamKind::Ts,
    StreamKind::Artefact,
];

/// `job_start`'s `handler`, `needs` and `options`, before anything else is looked at:
/// `needs` holds [`NEEDS_KINDS`] only (else `unknown` on `needs` naming them), and a
/// kind of no mode row takes neither (`<kind> has no handlers`). A `scan` and a
/// `choose` leave the rest of the arm before the check of the options the start named
/// (its own start; the choose's turn), so their options are refused here too, before
/// anything is stopped, tuned or leased. Which handler runs is decided under the
/// source's gate ([`JobKind::start_handler`]).
fn check_handler_fields(
    kind: &JobKind,
    handler: Option<&str>,
    needs: &[StreamKind],
    options: &BTreeMap<String, serde_json::Value>,
) -> Result<(), OpError> {
    if let Some(k) = needs.iter().find(|k| !NEEDS_KINDS.contains(k)) {
        return Err(OpError::Unknown {
            field: "needs".into(),
            value: crate::modes::policy::kind_name(*k),
            known: NEEDS_KINDS
                .iter()
                .map(|k| crate::modes::policy::kind_name(*k))
                .collect(),
        });
    }
    if kind.mode_id().is_none() && (handler.is_some() || !needs.is_empty()) {
        return Err(other(format!("{} has no handlers", kind.name())));
    }
    if !options.is_empty() && matches!(kind, JobKind::Scan | JobKind::Choose) {
        return Err(other(format!(
            "{} runs no program that declares options (option {} given)",
            kind.name(),
            options
                .keys()
                .next()
                .map(String::as_str)
                .unwrap_or_default()
        )));
    }
    Ok(())
}

/// What a `job_start` with `beside` asks, as [`check_beside`] compares it with the job.
struct BesideAsk<'a> {
    kind: &'a JobKind,
    source: &'a SourceId,
    tuning: Tuning,
    deviation_hz: Option<u64>,
    sideband: Option<Sideband>,
    elastic: bool,
    replace: &'a [JobId],
    handler: Option<&'a str>,
}

/// The Send to group a `job_start` with `beside` joins, as [`check_beside`] found it.
struct Beside {
    /// The job `beside` named.
    job: JobId,
    /// The group: the job's own, else its id.
    group: JobId,
    /// The job is in no group yet: once the sibling runs, its `group` is written.
    new_group: bool,
    /// The running members, the handler each runs and the options it resolved (the
    /// named job alone when it has no group yet), oldest first.
    members: Vec<(JobId, String, BTreeMap<String, serde_json::Value>)>,
}

impl Beside {
    /// The refusal of a start of `handler` with `options` that a running member
    /// already runs: the same handler and the same resolved options (decision 14),
    /// so a start that differs only in an option's value is a second sibling.
    fn repeat(
        &self,
        handler: Option<&str>,
        options: &BTreeMap<String, serde_json::Value>,
    ) -> Option<OpError> {
        let h = handler?;
        let (member, _, _) = self
            .members
            .iter()
            .find(|(_, runs, resolved)| runs == h && resolved == options)?;
        Some(OpError::Duplicate {
            job: member.clone(),
            message: format!(
                "handler {h} already runs beside job {} as job {}",
                self.job.0, member.0
            ),
        })
    }
}

/// `job_start`'s `beside` (see [`Op::JobStart`]), under the source's gate once the
/// handler is resolved (before, when none is named, so the policy is not consulted): the
/// job is known (`unknown`), `running`, of a mode row, on the radio, not owned, not
/// elastic and no replay (a recording's decode is no one's sibling; refused before the
/// source is looked up, as a replay's is `node`); `replace` is empty; the band is the
/// job's record's (`tuning`), the first field that differs named; a `handler` is named
/// (else the ready ones the group does not run are listed). A handler a running member
/// of the group already runs, with the same resolved options, is refused by
/// [`Beside::repeat`], with another option value a second sibling, before
/// the ordinary duplicate check.
fn check_beside(
    node: &Node,
    beside: &JobId,
    ask: &BesideAsk<'_>,
    modes: &ModeRegistry,
) -> Result<Beside, OpError> {
    let jobs = node.job_list();
    let Some(rec) = jobs.iter().find(|r| &r.id == beside) else {
        return Err(unknown_job(node, beside));
    };
    if rec.state != JobState::Running {
        return Err(other(format!(
            "job {} is {}",
            beside.0,
            status_name(&rec.state)
        )));
    }
    let cannot = |why: String| other(format!("job {} cannot be sent from: {why}", beside.0));
    if let Some(input) = &rec.input {
        return Err(cannot(format!("it is attached to job {}", input.0)));
    }
    if let Some(owner) = &rec.owner {
        let by = match jobs.iter().find(|r| &r.id == owner) {
            Some(o) => format!("{} {}", o.kind, owner.0),
            None => format!("job {}", owner.0),
        };
        return Err(cannot(format!("it is run by {by}")));
    }
    if rec.elastic {
        return Err(cannot("it is elastic".into()));
    }
    if rec.replay.is_some() {
        return Err(cannot("it is a replay".into()));
    }
    let Some(mode) = node
        .expandable_kind(&rec.kind)
        .and_then(|k| k.loaded_mode(modes).ok().flatten())
    else {
        return Err(cannot(format!("{} has no handlers", rec.kind)));
    };
    if !ask.replace.is_empty() {
        return Err(other(
            "beside: replace must be empty (Send to stops nothing)",
        ));
    }
    let null = || "null".to_string();
    let fields = [
        ("kind", ask.kind.name().to_string(), rec.kind.clone()),
        ("source", ask.source.0.clone(), rec.source.0.clone()),
        (
            "center_hz",
            ask.tuning.center_hz.0.to_string(),
            rec.tuning.center_hz.0.to_string(),
        ),
        (
            "bandwidth_hz",
            ask.tuning.bandwidth_hz.0.to_string(),
            rec.tuning.bandwidth_hz.0.to_string(),
        ),
        (
            "deviation_hz",
            ask.deviation_hz.map_or_else(null, |d| d.to_string()),
            null(),
        ),
        (
            "sideband",
            ask.sideband.map_or_else(null, |s| {
                serde_json::to_value(s)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default()
            }),
            null(),
        ),
        ("elastic", ask.elastic.to_string(), rec.elastic.to_string()),
    ];
    if let Some((field, asked, its)) = fields.into_iter().find(|(_, a, i)| a != i) {
        return Err(other(format!(
            "beside job {}: {field} is {asked}, the job's is {its}",
            beside.0
        )));
    }
    // A record with no handler runs the row's own, as the duplicate rule reads it.
    let own = mode.own_handler();
    let runs = |r: &JobRecord| r.handler.clone().unwrap_or_else(|| own.clone());
    let member = |r: &JobRecord| (r.id.clone(), runs(r), r.options.clone());
    let (group, members) = match &rec.group {
        Some(g) => (
            g.clone(),
            node.group_members(g).iter().map(member).collect(),
        ),
        None => (rec.id.clone(), vec![member(rec)]),
    };
    if ask.handler.is_none() {
        let free: Vec<&str> = mode
            .handlers
            .iter()
            .filter(|h| h.state == ModeState::Ready && !members.iter().any(|(_, r, _)| r == &h.id))
            .map(|h| h.id.as_str())
            .collect();
        // The second-sibling advice only when the mode's row takes options at all:
        // another option value is one to name only when a program declares options.
        let takes_options = members.iter().any(|(_, r, _)| {
            modes
                .program_block(&mode.row.id.0, r)
                .is_some_and(|b| !b.options.is_empty())
        });
        let runs = members
            .iter()
            .map(|(_, r, _)| r.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(other(match (free.is_empty(), takes_options) {
            (true, true) => format!(
                "beside needs a handler: the group already runs {runs}; name one with \
                 another option value for a second sibling"
            ),
            (true, false) => format!("beside needs a handler: the group already runs {runs}"),
            (false, _) => format!("beside needs a handler: one of {}", free.join(", ")),
        }));
    }
    Ok(Beside {
        job: rec.id.clone(),
        group,
        new_group: rec.group.is_none(),
        members,
    })
}

/// `job_start`'s `dwell_scale`: `identify` only (else `other`), in
/// 1..=[`IDENTIFY_DWELL_SCALE_MAX`] (else `out_of_range`).
fn check_dwell_scale(kind: &JobKind, dwell_scale: Option<u32>) -> Result<(), OpError> {
    let Some(s) = dwell_scale else {
        return Ok(());
    };
    if *kind != JobKind::Identify {
        return Err(other(format!(
            "dwell_scale applies only to kind identify; pass null (kind is {})",
            kind.name()
        )));
    }
    range(
        "dwell_scale",
        u64::from(s),
        1,
        u64::from(IDENTIFY_DWELL_SCALE_MAX),
    )
}

/// `job_start`'s `choose`: `choose` only (else `other`), its `up_to` a step from 1 to 3
/// (else `out_of_range`).
fn check_choose(kind: &JobKind, choose: Option<&ChooseParams>) -> Result<(), OpError> {
    let Some(c) = choose else {
        return Ok(());
    };
    if *kind != JobKind::Choose {
        return Err(other(format!(
            "choose applies only to kind choose; pass null (kind is {})",
            kind.name()
        )));
    }
    if let Some(span) = &c.span
        && span.end_ns.0 <= span.start_ns.0
    {
        return Err(other("choose.span: end_ns must be after start_ns"));
    }
    match c.up_to {
        Some(n) => range("choose.up_to", u64::from(n), 1, 3).map_err(|mut e| {
            if let OpError::OutOfRange { why, .. } = &mut e {
                *why = Some("a step of the proof ladder: 1 free, 2 off air, 3 on air".into());
            }
            e
        }),
        None => Ok(()),
    }
}

/// Start a `choose` on `source` over `tuning` for the caller `transport`: its surface
/// is `choose.surface`, else the transport's ([`crate::choice_policy::surface_of`]); the
/// agent transport always asks as `agent` (a surface it names is noted as
/// `surface_note`),
/// and its step what the choice policy gives that surface for `choose.up_to`
/// ([`crate::choice_policy::ChoicePolicy::steps`]); both are kept in its context. It
/// takes no lease, tunes nothing and stops nothing, so `replace` and `beside` are
/// refused.
async fn start_choose(
    node: &Node,
    transport: &str,
    (source, tuning): (SourceId, Tuning),
    choose: ChooseParams,
    replace: &[JobId],
    beside: Option<&JobId>,
) -> Result<OpResult, OpError> {
    if !replace.is_empty() {
        return Err(other("choose stops nothing: replace must be empty"));
    }
    if beside.is_some() {
        return Err(other("choose is sent beside no job: beside must be null"));
    }
    checked_port(node, &source, &tuning)?;
    // The agent asks as the agent: a surface it names is noted, never taken.
    let own = crate::choice_policy::surface_of(transport);
    let (surface, surface_note) = match choose.surface {
        Some(s) if own == crate::choice_policy::Surface::Agent && s != own => (
            own,
            Some(format!(
                "surface {} asked over the agent transport: asked as agent",
                s.as_str()
            )),
        ),
        Some(s) => (s, None),
        None => (own, None),
    };
    let (step, capped) = node.choice_policy().steps(surface, choose.up_to);
    let ask = crate::node::ChooseAsk {
        surface,
        step,
        capped,
        start: choose.start,
        transient: choose.transient,
        span: choose.span,
        surface_note,
    };
    node.choose_start(source, tuning, ask)
        .await
        .map(OpResult::Job)
        .map_err(|e| node_error(node, e))
}

/// `job_start`'s checks of a scan's look: `dwell_ms` (1..=`SCAN_DWELL_MAX_MS`),
/// `average` (1..=`SCAN_AVERAGE_MAX`), `bits` (which the source's depths decide,
/// [`scan_bits_refusal`]), `method` and `bin_hz` (1..=`SCAN_BIN_MAX_HZ`) are for
/// kind `scan` only, as `deviation_hz` is for the FM demodulators; out of range is
/// `out_of_range` naming the field. A `bin_hz` with `method: "stepped"` is `other`,
/// [`SCAN_BIN_HZ_STEPPED`]; a `bits` with `method: "source"` or a `bin_hz` is
/// `other`, [`SCAN_BITS_STEPPED`].
pub(crate) fn check_look(
    kind: &JobKind,
    dwell_ms: Option<u64>,
    average: Option<u32>,
    bits: Option<u8>,
    method: Option<ScanMethod>,
    bin_hz: Option<u64>,
) -> Result<(), OpError> {
    for (field, v, max) in [
        ("dwell_ms", dwell_ms, SCAN_DWELL_MAX_MS),
        (
            "average",
            average.map(u64::from),
            u64::from(SCAN_AVERAGE_MAX),
        ),
        ("bin_hz", bin_hz, SCAN_BIN_MAX_HZ),
    ] {
        let Some(v) = v else { continue };
        if *kind != JobKind::Scan {
            return Err(other(format!(
                "{field} applies only to kind scan; pass null (kind is {})",
                kind.name()
            )));
        }
        range(field, v, 1, max)?;
    }
    for (field, set) in [("bits", bits.is_some()), ("method", method.is_some())] {
        if set && *kind != JobKind::Scan {
            return Err(other(format!(
                "{field} applies only to kind scan; pass null (kind is {})",
                kind.name()
            )));
        }
    }
    if bin_hz.is_some() && method == Some(ScanMethod::Stepped) {
        return Err(other(SCAN_BIN_HZ_STEPPED));
    }
    if bits.is_some() && (method == Some(ScanMethod::Source) || bin_hz.is_some()) {
        return Err(other(SCAN_BITS_STEPPED));
    }
    Ok(())
}

/// Why a scan's `bin_hz` is refused with `method: "stepped"`: a stepped scan's bin is
/// its capture's over its FFT size, so only a source sweeping for itself is asked one.
pub(crate) const SCAN_BIN_HZ_STEPPED: &str = "bin_hz applies to a source that sweeps for itself";

/// Why a scan's `bits` is refused with `method: "source"` or a `bin_hz`: a depth is
/// the source's IQ link's, which only a stepped scan reads.
pub(crate) const SCAN_BITS_STEPPED: &str = "bits applies to a stepped scan";

/// Why a scan's `replace` is refused with `method: "source"`: the source's own sweep
/// takes no lease, so stopping a holder makes no room for it.
pub(crate) const SCAN_REPLACE_STEPPED: &str = "replace applies to a stepped scan";

/// Why `source` (with `caps`) cannot sweep `span` for itself: `source <id> does not
/// sweep <lo>-<hi> Hz for itself` (the span's edges) when its `sweep` does not hold
/// the span, or it has none; `None` when it does.
pub(crate) fn scan_sweep_refusal(
    source: &SourceId,
    caps: &Capabilities,
    span: Tuning,
) -> Option<String> {
    if caps.sweep.as_ref().is_some_and(|s| s.holds(span)) {
        return None;
    }
    let half = span.bandwidth_hz.0 / 2;
    Some(format!(
        "source {} does not sweep {}-{} Hz for itself",
        source.0,
        span.center_hz.0.saturating_sub(half),
        span.center_hz.0.saturating_add(half)
    ))
}

/// Why a scan of `source` (with `caps`) cannot run at `bits`: `bits <n>: source <id>
/// has one sample depth` on a source without depths, `bits <n>: source <id> carries
/// <list>` (`16, 8`) when its depths do not list it; `None` when they do.
pub(crate) fn scan_bits_refusal(
    source: &SourceId,
    caps: &Capabilities,
    bits: u64,
) -> Option<String> {
    if caps.depths.is_empty() {
        return Some(format!(
            "bits {bits}: source {} has one sample depth",
            source.0
        ));
    }
    if caps.depths.iter().any(|d| u64::from(d.bits) == bits) {
        return None;
    }
    let listed: Vec<String> = caps.depths.iter().map(|d| d.bits.to_string()).collect();
    Some(format!(
        "bits {bits}: source {} carries {}",
        source.0,
        listed.join(", ")
    ))
}

/// The capture a scan at `bits` steps at on a source with `caps`: that depth's
/// `max_bandwidth_hz`, or the top-level one (the source's own depth's) without
/// `bits` or for a depth the record does not list.
pub fn scan_capture_hz(caps: &Capabilities, bits: Option<u8>) -> u64 {
    bits.and_then(|b| caps.depths.iter().find(|d| d.bits == b))
        .map_or(caps.max_bandwidth_hz.value().0, |d| {
            d.max_bandwidth_hz.value().0
        })
}

/// An op error with the request field it is about (`plan`, `channels`, `kind`,
/// `deviation_hz`, `sideband`, `attach`, `language`), for a caller that names fields
/// itself (a set file's member).
#[derive(Debug)]
pub(crate) struct FieldError {
    pub field: &'static str,
    pub error: OpError,
}

impl FieldError {
    fn new(field: &'static str, error: OpError) -> Self {
        Self { field, error }
    }
}

/// `job_start`'s refusal of a kind that does not start on the radio (see
/// [`JobKind::startable`]).
pub(crate) fn check_startable(kind: &JobKind) -> Result<(), OpError> {
    match kind.startable() {
        true => Ok(()),
        false => Err(kind.start_refusal()),
    }
}

/// [`check_start_params`] with the field its error is about.
pub(crate) fn check_start_fields(
    kind: &JobKind,
    deviation_hz: Option<u64>,
    sideband: Option<Sideband>,
    modes: Option<&ModeRegistry>,
) -> Result<Option<Hz>, FieldError> {
    check_start_params(kind, deviation_hz, sideband, modes).map_err(|e| {
        let field = match &e {
            OpError::Other { message } if message.starts_with("sideband") => "sideband",
            _ => "deviation_hz",
        };
        FieldError::new(field, e)
    })
}

/// What [`check_plan_start_fields`] resolved: the plan, the channel numbers to start
/// (sorted), the deviation and the attach language.
pub(crate) struct PlanFields {
    pub plan: &'static crate::plans::ChannelPlan,
    pub numbers: Vec<u32>,
    pub deviation: Option<Hz>,
    pub language: String,
}

/// `plan_start`'s checks of its own fields, in order, touching nothing: the plan known,
/// a known `group` given in place of `channels` (see [`plan_group`]), each channel
/// known and listed once (`null` for all), a kind that runs per channel,
/// `deviation_hz` and `sideband` as `job_start` checks them, an attachable `attach`,
/// and `language` only with `attach` and a BCP-47 code. Each error names its field.
pub(crate) fn check_plan_start_fields(
    plan: &str,
    (channels, group): (Option<&[u32]>, Option<&str>),
    kind: &JobKind,
    (deviation_hz, sideband): (Option<u64>, Option<Sideband>),
    (attach, language): (Option<&JobKind>, Option<&str>),
) -> Result<PlanFields, FieldError> {
    let Some(p) = crate::plans::plan(plan) else {
        return Err(FieldError::new(
            "plan",
            OpError::Unknown {
                field: "plan".into(),
                value: plan.into(),
                known: crate::plans::PLANS.iter().map(|p| p.id.into()).collect(),
            },
        ));
    };
    let grouped = match (channels, group) {
        (Some(_), Some(_)) => {
            return Err(FieldError::new(
                "group",
                other(format!(
                    "group: give channels or group, not both ({}'s groups: {})",
                    p.id,
                    group_ids(p).join(", ")
                )),
            ));
        }
        (None, Some(g)) => Some(plan_group(p, g).map_err(|e| FieldError::new("group", e))?),
        (_, None) => None,
    };
    let channels = grouped.as_deref().or(channels);
    let all = crate::plans::channels(p);
    let mut known: Vec<u32> = all.iter().map(|&(n, _)| n).collect();
    known.sort_unstable();
    let numbers: Vec<u32> = match channels {
        None => known,
        Some(listed) => {
            let mut seen = Vec::with_capacity(listed.len());
            for &n in listed {
                if !known.contains(&n) {
                    return Err(FieldError::new(
                        "channels",
                        OpError::Unknown {
                            field: "channels".into(),
                            value: n.to_string(),
                            known: known.iter().map(u32::to_string).collect(),
                        },
                    ));
                }
                if seen.contains(&n) {
                    return Err(FieldError::new(
                        "channels",
                        other(format!("channels: {n} is listed twice")),
                    ));
                }
                seen.push(n);
            }
            seen.sort_unstable();
            seen
        }
    };
    if !kind.startable()
        || matches!(
            kind,
            JobKind::Spectrum
                | JobKind::Scan
                | JobKind::Watch
                | JobKind::Identify
                | JobKind::Choose
        )
    {
        return Err(FieldError::new(
            "kind",
            other(format!("{} cannot be started per channel", kind.name())),
        ));
    }
    let deviation = check_start_fields(kind, deviation_hz, sideband, None)?;
    let language = check_attach_fields(attach, language)?;
    Ok(PlanFields {
        plan: p,
        numbers,
        deviation,
        language,
    })
}

/// The group ids of `plan`, in its order.
fn group_ids(plan: &crate::plans::ChannelPlan) -> Vec<String> {
    plan.groups.iter().map(|g| g.id.to_string()).collect()
}

/// The channels of `plan`'s group `id`: `unknown` on `group`, listing the plan's groups,
/// when it has none of that id.
fn plan_group(plan: &crate::plans::ChannelPlan, id: &str) -> Result<Vec<u32>, OpError> {
    crate::plans::group(plan, id)
        .map(crate::plans::Group::channels)
        .ok_or_else(|| OpError::Unknown {
            field: "group".into(),
            value: id.into(),
            known: group_ids(plan),
        })
}

/// `plan_start`'s checks of `attach` and `language`: an attachable `attach`, and
/// `language` only with `attach` and a BCP-47 code; the language (`en` for `null`).
fn check_attach_fields(
    attach: Option<&JobKind>,
    language: Option<&str>,
) -> Result<String, FieldError> {
    if let Some(a) = attach
        && !a.attachable()
    {
        return Err(FieldError::new(
            "attach",
            other(format!("{} is not attachable", a.name())),
        ));
    }
    if let Some(a) = attach
        && !a.plan_attachable()
    {
        return Err(FieldError::new(
            "attach",
            other(format!(
                "{} captures one decoder job: use job_attach",
                a.name()
            )),
        ));
    }
    if language.is_some() && attach.is_none() {
        return Err(FieldError::new("language", other("language needs attach")));
    }
    let language = language.unwrap_or(ATTACH_LANGUAGE_DEFAULT).to_string();
    if !is_bcp47(&language) {
        return Err(FieldError::new(
            "language",
            other(format!(
                "language {language:?} is not a BCP-47 code such as en, de or pt-BR; pass null for en"
            )),
        ));
    }
    Ok(language)
}

/// Stop the `replace` holders under `guard` (see [`Node::replace_holders`]);
/// nothing to do without a guard, which [`Node::gate_for_replace`] gives only
/// when `replace` names jobs.
async fn replace_under(
    node: &Node,
    source: &SourceId,
    replace: &[JobId],
    guard: Option<&tokio::sync::OwnedMutexGuard<()>>,
) -> Result<(), NodeError> {
    match guard {
        Some(g) => node.replace_holders(source, replace, g).await,
        None => Ok(()),
    }
}

/// After a request with `replace` failed with `e`, outside the source's gate:
/// the named jobs were stopped without idling the port (their stop ran under
/// the gate), so idle it now if nobody holds it. Nothing was stopped when `e`
/// is the refusal of an id, and then nothing is idled.
async fn idle_after_replace(node: &Node, port: &dyn Port, replace: &[JobId], e: &NodeError) {
    if replace.is_empty() || matches!(e, NodeError::UnknownJob(_) | NodeError::Other(_)) {
        return;
    }
    node.idle_if_unheld(port).await;
}

/// Apply `op` on `node` for the caller `transport` (what a hand proposal's
/// `proposed_by` and an accept's `accepted_by` record).
pub(crate) async fn apply(node: &Node, op: Op, transport: &str) -> Result<OpResult, OpError> {
    match op {
        Op::SourceList {} => {
            let mut v: Vec<SourceInfo> = node
                .ports()
                .into_iter()
                .map(|(id, capabilities)| SourceInfo {
                    current: node.port(&id).and_then(|p| p.current()),
                    holders: node
                        .lease_holders(&id)
                        .into_iter()
                        .map(|(j, _)| j)
                        .collect(),
                    elastic: node.lease_elastic(&id),
                    pin: node.pinned(&id),
                    fault: node.source_fault(&id),
                    bank: node.bank(&id).map(|b| BankInfo {
                        bin_hz: b.bin_hz(),
                        consumers: b.consumers(),
                        dropped: b.dropped(),
                    }),
                    gain: node.port(&id).and_then(|p| p.gain()),
                    input: node.port(&id).and_then(|p| p.input()),
                    stats: node.port(&id).and_then(|p| p.stats()),
                    worker: node.port(&id).and_then(|p| p.worker()),
                    position: node.source_position(&id),
                    depth: node.port(&id).and_then(|p| p.depth()),
                    sweeps: node.lease_sweepers(&id),
                    scans_waiting: node.lease_waiting(&id),
                    capture_policy: node.capture_policy(&id),
                    ring: node.ring(&id).map(|r| {
                        let r = r.read().unwrap();
                        RingInfo {
                            seconds: r.capacity_seconds(),
                            held_s: r.held_s(),
                            run_s: r.run_s(),
                            gaps: u32::try_from(r.gaps()).unwrap_or(u32::MAX),
                        }
                    }),
                    id,
                    capabilities,
                })
                .collect();
            v.sort_by(|a, b| a.id.0.cmp(&b.id.0));
            Ok(OpResult::Sources(v))
        }
        Op::SourceEnsure {
            source,
            center_hz,
            bandwidth_hz,
            replace,
            widen: true,
        } => {
            let want = Tuning {
                center_hz,
                bandwidth_hz,
            };
            checked_port(node, &source, &want)?;
            node.source_widen(&source, want, &replace)
                .await
                .map(OpResult::Tuning)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceEnsure {
            source,
            center_hz,
            bandwidth_hz,
            replace,
            widen: false,
        } => {
            let want = Tuning {
                center_hz,
                bandwidth_hz,
            };
            let port = checked_port(node, &source, &want)?;
            let guard = node.gate_for_replace(&source, &replace).await;
            let tuned = match replace_under(node, &source, &replace, guard.as_ref()).await {
                Ok(()) => node
                    .tune_if_unheld(port.as_ref(), want, guard.as_ref())
                    .await
                    .map_err(|e| NodeError::of_lease(&source, e)),
                Err(e) => Err(e),
            };
            drop(guard);
            let (got, tuned) = match tuned {
                Ok(t) => t,
                Err(e) => {
                    idle_after_replace(node, port.as_ref(), &replace, &e).await;
                    return Err(node_error(node, e));
                }
            };
            // Outside the gate: the relaunched jobs' leases take it.
            if tuned {
                node.relaunch_elastic(&source).await;
            }
            Ok(OpResult::Tuning(got))
        }
        Op::SourcePin {
            source,
            center_hz,
            bandwidth_hz,
            replace,
        } => {
            let want = Tuning {
                center_hz,
                bandwidth_hz,
            };
            checked_port(node, &source, &want)?;
            node.source_pin(&source, want, &replace)
                .await
                .map(OpResult::Tuning)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceFree {
            center_hz,
            bandwidth_hz,
        } => {
            let (free, busy) = node.source_free(center_hz.0, bandwidth_hz.0);
            Ok(OpResult::SourceFree { free, busy })
        }
        Op::SourceUnpin { source } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_unpin(&source)
                .await
                .map(|()| OpResult::Ok)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceMeasure { source, replace } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_measure(&source, &replace)
                .await
                .map(|()| OpResult::Ok)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceSetGain { source, gain_db } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_set_gain(&source, gain_db)
                .await
                .map(OpResult::Gain)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceSetInput {
            source,
            channel,
            antenna,
        } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_set_input(&source, Input { channel, antenna })
                .await
                .map(OpResult::Input)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceFit { source } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_fit(&source)
                .await
                .map(OpResult::Tuning)
                .map_err(|e| node_error(node, e))
        }
        Op::SourceSetCapture { source, policy } => {
            if node.port(&source).is_none() {
                return Err(unknown_source(node, &source));
            }
            node.source_set_capture(&source, policy)
                .map(|()| OpResult::Ok)
                .map_err(|e| node_error(node, e))
        }
        Op::JobStart {
            kind,
            source,
            center_hz,
            bandwidth_hz,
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
            elastic,
            replace,
            handler,
            needs,
            options,
            beside,
            choose,
        } => {
            check_startable(&kind)?;
            if elastic && !kind.elastic_capable() {
                return Err(OpError::Other {
                    message: format!("{} cannot be elastic", kind.name()),
                });
            }
            let modes = node.modes();
            let deviation = check_start_params(&kind, deviation_hz, sideband, Some(&modes))?;
            // On a plan channel of the station's region, the plan's deviation when none
            // was asked, as `plan_start` gives it (a job that runs `fm_demod` only).
            let deviation =
                deviation.or_else(|| fm_plan_deviation(&kind, &modes, center_hz.0, &node.region()));
            check_look(&kind, dwell_ms, average, bits, method, bin_hz)?;
            check_dwell_scale(&kind, dwell_scale)?;
            check_choose(&kind, choose.as_ref())?;
            check_handler_fields(&kind, handler.as_deref(), &needs, &options)?;
            // A scan the source sweeps takes no lease: there is no room to make.
            if method == Some(ScanMethod::Source) && !replace.is_empty() {
                return Err(other(SCAN_REPLACE_STEPPED));
            }
            // An unknown or unready mode is refused before anything is tuned, and so are
            // a policy for a mode with one voice and a speech level for one with no
            // vocoder speech.
            let row = kind.mode_row(&modes)?;
            // A row that rides a job's packets has no parent to start it on.
            if let Some(row) = row
                && row
                    .rides
                    .as_ref()
                    .is_some_and(|r| r.stream == RideStream::Packet)
            {
                return Err(other(format!(
                    "{} rides a job's packets: use job_attach",
                    kind.name()
                )));
            }
            check_audio_policy(&kind, row, audio_policy)?;
            check_speech_level(&kind, row, speech_level)?;
            let tuning = Tuning {
                center_hz,
                bandwidth_hz,
            };
            if kind == JobKind::Choose {
                let choose = choose.unwrap_or_default();
                let at = (source, tuning);
                return start_choose(node, transport, at, choose, &replace, beside.as_ref()).await;
            }
            let ask = BesideAsk {
                kind: &kind,
                source: &source,
                tuning,
                deviation_hz,
                sideband,
                elastic,
                replace: &replace,
                handler: handler.as_deref(),
            };
            // A replay's record is on source `node`, which no port serves: refused before
            // the source is looked up, in the beside check's own words.
            if let Some(b) = &beside
                && node
                    .job_list()
                    .iter()
                    .any(|r| &r.id == b && r.replay.is_some())
            {
                check_beside(node, b, &ask, &node.modes())?;
            }
            if let Some(b) = &beside
                && kind == JobKind::Scan
            {
                // A scan is of no mode row, so no job it can be sent beside is a scan:
                // the check refuses it, naming why.
                let _gate = node.gate_guard(&source).await;
                check_beside(node, b, &ask, &node.modes())?;
                return Err(other(format!("{} has no handlers", kind.name())));
            }
            if kind == JobKind::Scan {
                // No tune here: the scan leases its whole band and steps the
                // source itself; on a held source it waits (a lossy one is a conflict).
                let port = checked_port_up_to(node, &source, &tuning, |caps| {
                    let tune =
                        (caps.tune_max_hz.value().0).saturating_sub(caps.tune_min_hz.value().0);
                    tune.saturating_add(caps.max_bandwidth_hz.value().0)
                })?;
                if let Some(why) =
                    bits.and_then(|b| scan_bits_refusal(&source, port.capabilities(), b.into()))
                {
                    return Err(other(why));
                }
                // A scan made to sweep by the source's own means is refused here when
                // the source cannot sweep the span, before anything is stopped.
                if method == Some(ScanMethod::Source)
                    && let Some(why) = scan_sweep_refusal(&source, port.capabilities(), tuning)
                {
                    return Err(other(why));
                }
                let capture = Hz(scan_capture_hz(port.capabilities(), bits));
                let mut graph =
                    kind.expand(&source, tuning, capture, None, None, None, &node.modes())?;
                // The look lives on the scan's `fft` node, where `graph_put` changes
                // it and a resume finds it; absent is the defaults.
                if let Some(p) = graph
                    .nodes
                    .iter_mut()
                    .find(|n| n.kind == "fft")
                    .and_then(|n| n.params.as_object_mut())
                {
                    if let Some(d) = dwell_ms {
                        p.insert("dwell_ms".into(), d.into());
                    }
                    if let Some(a) = average {
                        p.insert("average".into(), a.into());
                    }
                    if let Some(b) = bits {
                        p.insert("bits".into(), b.into());
                    }
                    if let Some(m) = method {
                        p.insert("method".into(), m.name().into());
                    }
                    if let Some(b) = bin_hz {
                        p.insert("bin_hz".into(), b.into());
                    }
                }
                // With `replace`, one hold of the gate covers the start: the named
                // holders are checked (nothing stopped on a bad id), the source is asked
                // to sweep, and only a scan that steps stops them, right before its
                // lease; a sweep the source grants needs no room, so they run on. The
                // elastic jobs a stepped scan displaces stop after.
                let guard = node.gate_for_replace(&source, &replace).await;
                let g = guard.as_ref();
                let (started, after) = match g.map(|g| node.check_replace(&source, &replace, g)) {
                    Some(Err(e)) => (Err(e), AfterGate::Nothing),
                    _ => {
                        node.scan_start_replacing(
                            kind.name(),
                            source,
                            tuning,
                            graph,
                            None,
                            false,
                            g,
                            &replace,
                        )
                        .await
                    }
                };
                drop(guard);
                node.after_gate(after).await;
                return match started {
                    Ok(id) => Ok(OpResult::Job(id)),
                    Err(e) => {
                        idle_after_replace(node, port.as_ref(), &replace, &e).await;
                        Err(node_error(node, e))
                    }
                };
            }
            let port = checked_port(node, &source, &tuning)?;
            // With `replace`, one hold of the source's gate covers stopping the named
            // holders, the tune and the new job's lease: nothing takes the radio in
            // between. The gate is taken always: the duplicate check below must not
            // race a start of the same job.
            let guard = Some(node.gate_guard(&source).await);
            // The handler that runs, decided under the gate with the registry in force,
            // which the expansion below uses too; refused before anything is stopped or
            // tuned. Beside a job a handler must be named: the policy is not consulted
            // for a sibling.
            let modes = node.modes();
            if let Some(b) = &beside
                && handler.is_none()
            {
                // It refuses a sibling with no handler, naming the free ones.
                let refused = check_beside(node, b, &ask, &modes)
                    .err()
                    .unwrap_or_else(|| other("beside needs a handler"));
                drop(guard);
                return Err(refused);
            }
            let resolved = match kind.start_handler(
                handler.as_deref(),
                &needs,
                &modes,
                &node.handler_policy(),
            ) {
                Ok(h) => h,
                Err(e) => {
                    drop(guard);
                    return Err(e);
                }
            };
            // The options the start resolved against its handler, refused before any
            // holder is stopped and anything is tuned or leased. Whether the start
            // named an option itself is the record's first: a start that named the
            // default explicitly is still a duplicate of one that named nothing.
            let options_given = !options.is_empty();
            let options = match check_options(&kind, resolved.as_deref(), &modes, &options) {
                Ok(o) => o,
                Err(e) => {
                    drop(guard);
                    return Err(e);
                }
            };
            // Then the job and the band beside it, and a handler its group runs with
            // the start's resolved options; the ordinary duplicate check below still
            // names a job outside the group.
            let sibling = match beside.as_ref().map(|b| {
                check_beside(node, b, &ask, &modes)
                    .and_then(|s| s.repeat(resolved.as_deref(), &options).map_or(Ok(s), Err))
            }) {
                Some(Err(e)) => {
                    drop(guard);
                    return Err(e);
                }
                Some(Ok(s)) => Some(s),
                None => None,
            };
            // The sideband the job runs, by the handler chosen (a program row's own):
            // only a demodulator that is `ssb` takes one — the start's own over the
            // handler's — and its audio needs twice its bandwidth of band. Both asked
            // under the gate, before a holder is stopped or anything tuned, so a
            // refused start leaves every job and the radio as they were.
            let sideband = match start_sideband(
                &kind,
                resolved.as_deref(),
                sideband,
                tuning.bandwidth_hz.0,
                &modes,
            ) {
                Ok(s) => s,
                Err(e) => {
                    drop(guard);
                    return Err(e);
                }
            };
            // An identical rigid job already runs: refuse, naming it, before anything
            // is stopped or tuned, so a `replace` on a refused start stops nothing. A
            // match that `replace` names is about to stop, so it is no duplicate. Another
            // handler of the mode on the band is another job.
            if !elastic
                && let Some(job) = node
                    .duplicate_of(
                        &source,
                        kind.name(),
                        tuning,
                        (deviation.map(|d| d.0), sideband),
                        resolved.as_deref(),
                        &options,
                    )
                    .filter(|j| !replace.contains(j))
            {
                drop(guard);
                // The policy and the speech level are not part of what makes a job
                // identical: say the running one's, and how to change them.
                let policy = match kind.mode_row(&node.modes()) {
                    Ok(Some(row)) => {
                        let running = node.job_list().into_iter().find(|r| r.id == job);
                        running_settings(row, running.as_ref())
                    }
                    _ => String::new(),
                };
                return Err(OpError::Duplicate {
                    message: format!(
                        "an identical {} already runs on {} at {}/{} Hz as job {}{policy}",
                        kind.name(),
                        source.0,
                        tuning.center_hz.0,
                        tuning.bandwidth_hz.0,
                        job.0
                    ),
                    job,
                });
            }
            if let Err(e) = replace_under(node, &source, &replace, guard.as_ref()).await {
                drop(guard);
                idle_after_replace(node, port.as_ref(), &replace, &e).await;
                return Err(node_error(node, e));
            }
            // The granted capture band: its width is the source rate (Port contract).
            // An elastic job never tunes here: it joins the current capture (or tunes
            // an unheld source to `tuning`) at its lease, which also re-expands its
            // graph for the capture. A rigid tune here relaunches the elastic jobs once
            // the gate is let go (the job's lease, inside the new capture, tunes nothing).
            let (granted, tuned) = match elastic {
                true => (port.current().unwrap_or(tuning), false),
                false => match node
                    .tune_if_unheld(
                        port.as_ref(),
                        node.capture_for(port.as_ref(), tuning),
                        guard.as_ref(),
                    )
                    .await
                {
                    Ok(t) => t,
                    Err(e) => {
                        drop(guard);
                        // A tune the port refused reads as the source's failure, as
                        // `launch_inner` words it (a conflict stays a conflict).
                        let e = NodeError::of_lease(&source, e);
                        idle_after_replace(node, port.as_ref(), &replace, &e).await;
                        return Err(node_error(node, e));
                    }
                },
            };
            let bin_rate = node.bank_bin_rate(&source, granted);
            let (started, after) = match kind.expand_voiced(
                &source,
                tuning,
                granted.bandwidth_hz,
                bin_rate,
                (deviation, sideband),
                StartOpts {
                    audio_policy,
                    speech_level,
                    handler: resolved.as_deref(),
                },
                &modes,
            ) {
                Ok(graph) => {
                    let (r, after) = node
                        .job_start_gated(
                            kind.name(),
                            source.clone(),
                            tuning,
                            graph,
                            Some(granted.bandwidth_hz),
                            elastic,
                            StartOpts {
                                audio_policy,
                                speech_level,
                                handler: StartHandler {
                                    handler: resolved.clone(),
                                    named: handler.is_some(),
                                    needs: needs.clone(),
                                    options: options.clone(),
                                    options_given,
                                    group: sibling.as_ref().map(|s| s.group.clone()),
                                },
                            },
                            match dwell_scale {
                                Some(s) => serde_json::json!({"identify": {"dwell_scale": s}}),
                                None => serde_json::json!({}),
                            },
                            guard.as_ref(),
                            Some(&modes),
                        )
                        .await;
                    // The job sent from joins the group it names once the sibling runs,
                    // under the same gate: a start that failed wrote nothing. A write
                    // that fails is in `persist_errors`; the group holds in memory.
                    if r.is_ok()
                        && let Some(s) = sibling.as_ref().filter(|s| s.new_group)
                    {
                        let _ = node.set_group(&s.job, &s.group);
                    }
                    // The tune above moved the capture; the lease, inside it,
                    // tuned nothing more, so the elastic jobs follow from here.
                    let after = match after {
                        AfterGate::Nothing if tuned && r.is_ok() => AfterGate::Relaunch {
                            source: source.clone(),
                            except: None,
                        },
                        after => after,
                    };
                    (r.map_err(|e| node_error(node, e)), after)
                }
                Err(e) => (Err(e), AfterGate::Nothing),
            };
            drop(guard);
            node.after_gate(after).await;
            let id = match started {
                Ok(id) => id,
                Err(e) => {
                    if !replace.is_empty() {
                        node.idle_if_unheld(port.as_ref()).await;
                    }
                    // The tune above moved the capture and no lease followed it.
                    if tuned {
                        node.relaunch_elastic(&source).await;
                    }
                    return Err(e);
                }
            };
            reconcile_rate(
                node,
                port.as_ref(),
                &id,
                kind,
                tuning,
                (deviation, sideband),
                StartOpts {
                    audio_policy,
                    speech_level,
                    handler: resolved.as_deref(),
                },
                &options,
                granted.bandwidth_hz,
            )
            .await?;
            Ok(OpResult::Job(id))
        }
        Op::JobAttach {
            kind,
            job,
            language,
            stream,
            service,
            picture,
            sound,
        } => {
            if kind == JobKind::Service {
                service_attach(node, job, service, picture, sound).await
            } else if service.is_some() || picture.is_some() || sound.is_some() {
                Err(other(
                    "service, picture and sound apply to service attachments",
                ))
            } else {
                job_attach(node, kind, job, language, stream).await
            }
        }
        Op::JobRetune {
            job,
            center_hz,
            bandwidth_hz,
            bin_hz,
            replace,
        } => job_retune(node, job, center_hz, bandwidth_hz, bin_hz, replace).await,
        Op::PlanStart {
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
        } => {
            plan_start(
                node,
                plan,
                (channels, group),
                kind,
                source,
                (deviation_hz, sideband, speech_level),
                (attach, language),
                replace,
            )
            .await
        }
        Op::StationSet {
            lat,
            lon,
            alt_m,
            region,
            antennas,
        } => {
            let antennas = antennas.unwrap_or_else(|| Station::default_antennas(alt_m));
            let station = Station {
                lat,
                lon,
                alt_m,
                region,
                antennas,
            };
            station.validate().map_err(other)?;
            node.set_station(station)
                .await
                .map(|s| OpResult::Station(Some(s)))
                .map_err(|e| node_error(node, e))
        }
        Op::StationGet {} => Ok(OpResult::Station(node.station())),
        Op::StationClear {} => node
            .clear_station()
            .await
            .map(|()| OpResult::Station(None))
            .map_err(|e| node_error(node, e)),
        Op::CaptureList { signal } => {
            let mut v = node.bursts().list();
            if let Some(b) = signal {
                let (lo, hi) = band_edges(b.center_hz, b.bandwidth_hz);
                v.retain(|r| {
                    let (rlo, rhi) = band_edges(r.center_hz, r.bandwidth_hz);
                    rlo < hi && lo < rhi
                });
            }
            Ok(OpResult::Captures(v))
        }
        Op::CaptureShow { capture } => capture_show(node, &capture),
        Op::CapturePin { capture } => {
            capture_record(node, &capture)?;
            // A volatile capture's samples are copied into the state directory: off the
            // runtime's workers.
            let (store, id) = (node.bursts(), capture.clone());
            tokio::task::spawn_blocking(move || store.pin(&id))
                .await
                .map_err(other)?
                .map_err(|e| other(format!("capture {capture}: {e}")))?;
            capture_show(node, &capture)
        }
        Op::CaptureUnpin { capture } => {
            capture_record(node, &capture)?;
            node.bursts()
                .unpin(&capture)
                .map_err(|e| other(format!("capture {capture}: {e}")))?;
            capture_show(node, &capture)
        }
        Op::CaptureClassify { capture } => capture_classify(node, &capture).await,
        Op::CaptureDelete { capture } => {
            capture_record(node, &capture)?;
            node.bursts().delete(&capture).map_err(other)?;
            // A session whose last capture this was goes with it.
            node.sweep_sessions();
            Ok(OpResult::Ok)
        }
        Op::PacketsList {} => Ok(OpResult::PacketCaptures(node.packets().list())),
        Op::PacketsDelete { capture } => packets_delete(node, &capture),
        Op::ArtefactsList {} => Ok(OpResult::Artefacts(node.artefacts().list())),
        Op::ArtefactsDelete { artefact } => artefacts_delete(node, &artefact),
        Op::SignatureList { state } => Ok(OpResult::Signatures(node.signatures().list(state))),
        Op::SignatureShow { id } => node
            .signatures()
            .get(&id)
            .map(signature_result)
            .ok_or_else(|| node.unknown_signature(&id)),
        Op::SignaturePropose {
            capture,
            name,
            framing,
        } => node
            .signature_propose(&capture, name, framing, transport)
            .await
            .map(signature_result),
        Op::SignatureAccept { id, name } => {
            // The captures' volatile samples are copied into the state directory off the
            // runtime's workers and outside the signature gate; the accept pins them.
            let (staging, stage_id) = (node.shared(), id.clone());
            tokio::task::spawn_blocking(move || staging.signature_stage(&stage_id))
                .await
                .map_err(other)??;
            node.signature_accept(&id, name, transport)
                .map(signature_result)
        }
        Op::SignatureReject { id } => node.signature_reject(&id, transport).map(signature_result),
        Op::SignatureRetract { id } => node.signature_retract(&id).map(signature_result),
        Op::SignatureDelete { id } => node.signature_delete(&id).map(signature_result),
        Op::MixStart { sources } => node
            .mix_start(sources)
            .await
            .map(OpResult::Job)
            .map_err(|e| node_error(node, e)),
        Op::JobList { all } => Ok(OpResult::Jobs(
            node.job_list()
                .into_iter()
                .filter(|r| all || !r.transient)
                .collect(),
        )),
        Op::JobStop { job } => match owned_refusal(node, &job, true) {
            Some(e) => Err(e),
            None => node
                .job_stop(&job)
                .await
                .map(|()| OpResult::Ok)
                .map_err(|e| node_error(node, e)),
        },
        Op::JobRestart { job, replace } => node
            .job_restart(&job, &replace)
            .await
            .map(|()| OpResult::Job(job))
            .map_err(|e| node_error(node, e)),
        Op::JobsStop {
            source,
            kind,
            plan,
            group,
        } => jobs_stop(node, source, kind, plan, group).await,
        Op::JobContext { job } => node
            .job_context(&job)
            .map(OpResult::Context)
            .ok_or_else(|| unknown_job(node, &job)),
        Op::IqRead { selection } => iq_read(node, selection).await,
        Op::StreamList {} => {
            let mut v = node.bus().list();
            v.sort_by(|a, b| a.id.0.cmp(&b.id.0));
            Ok(OpResult::Streams(v))
        }
        Op::StreamTail {
            stream,
            max_frames,
            timeout_ms,
        } => stream_tail(node, stream, max_frames, timeout_ms).await,
        Op::GraphGet { job } => node
            .job_list()
            .into_iter()
            .find(|r| r.id == job)
            .map(|r| OpResult::Graph(r.graph))
            .ok_or_else(|| unknown_job(node, &job)),
        Op::GraphPut { job, graph } => {
            let e = replay_refusal(node, &job).or_else(|| owned_refusal(node, &job, false));
            match e {
                Some(e) => Err(e),
                None => node
                    .job_graph_put(&job, graph)
                    .await
                    .map(|()| OpResult::Ok)
                    .map_err(|e| node_error(node, e)),
            }
        }
        Op::GraphStart { graph } => node
            .graph_start(graph)
            .await
            .map(OpResult::Job)
            .map_err(|e| node_error(node, e)),
        Op::BitsStart {
            capture,
            modulation,
            symbol_rate_baud,
            order,
        } => node
            .bits_start(&capture, modulation, symbol_rate_baud, order)
            .await
            .map(OpResult::Job)
            .map_err(|e| node_error(node, e)),
        Op::CaptureDecode {
            capture,
            kind,
            handler,
            packets,
            options,
        } => node
            .capture_decode(&capture, &kind, handler.as_deref(), packets, &options)
            .await
            .map(OpResult::Job)
            .map_err(|e| node_error(node, e)),
        Op::KnowledgeLookup {
            region,
            center_hz,
            bandwidth_hz,
        } => {
            // One register lookup per provider: a provider that describes the band gives
            // its rows and its reach from that one answer; one that does not is asked for
            // its rows and its reach.
            let station = node.station();
            let signal = crate::register::Signal {
                center_hz,
                bandwidth_hz,
            };
            let (mut allocations, mut signatures, mut reach) = (Vec::new(), Vec::new(), None);
            let mut register: Option<crate::register::RegisterAnswer> = None;
            for p in node.knowledge() {
                let (rows, r) = match p.describe(&region, &signal, station.as_ref()).await {
                    Some(a) => {
                        let r = p.reach_of(&a, &signal, station.as_ref());
                        let rows = a.allocations();
                        register = register.or(Some(a));
                        (rows, r)
                    }
                    None => (
                        p.allocations(&region, center_hz, bandwidth_hz).await,
                        p.reach(&region, center_hz, bandwidth_hz).await,
                    ),
                };
                allocations.extend(rows);
                signatures.extend(p.signatures(center_hz, bandwidth_hz).await);
                reach = reach.or(r);
            }
            Ok(OpResult::Knowledge {
                allocations,
                signatures,
                reach,
                status: register.as_ref().map(|a| a.status.clone()),
                as_of: register.and_then(|a| a.as_of),
            })
        }
        Op::OriginLookup {
            job,
            source,
            center_hz,
            bandwidth_hz,
            modulation,
        } => node
            .origin_lookup(job, source, center_hz, bandwidth_hz, modulation)
            .await
            .map(OpResult::Origins)
            .map_err(|e| node_error(node, e)),
        Op::RegisterSite { provider, site_id } => register_site(node, provider, site_id).await,
        Op::ChannelPlans {} => Ok(OpResult::ChannelPlans {
            plans: crate::plans::PLANS.iter().map(PlanInfo::from).collect(),
        }),
        Op::ModesList {
            family,
            state,
            role,
        } => {
            let (modes, policy) = (node.modes(), node.handler_policy());
            Ok(OpResult::Modes {
                modes: modes
                    .all()
                    .iter()
                    .filter(|m| family.is_none_or(|f| m.row.family == f))
                    .filter(|m| role.is_none_or(|r| m.row.role() == r))
                    .map(|m| ModeInfo::new(m, &modes, &policy))
                    .filter(|m| state.is_none_or(|s| m.state == s))
                    .collect(),
            })
        }
        Op::ThemesList {} => Ok(OpResult::Themes {
            themes: node.themes().all().iter().map(ThemeInfo::from).collect(),
        }),
        Op::SetList {} => Ok(OpResult::Sets(set_list(node))),
        Op::SetStart {
            set,
            radios,
            members,
            replace,
            prefer,
        } => set_start(node, set, radios, members, replace, prefer).await,
        Op::SetStop { set } => set_stop(node, set).await,
        Op::ModesShow { id } => {
            let modes = node.modes();
            match modes.get(&id) {
                Some(m) => Ok(OpResult::Mode {
                    mode: Box::new(ModeDetail::new(m, &modes, &node.handler_policy())),
                }),
                None => Err(OpError::Unknown {
                    field: "id".into(),
                    value: id,
                    known: modes.ids(),
                }),
            }
        }
        Op::ModesReload {} => node
            .modes_reload()
            .await
            .map(OpResult::ModesReloaded)
            .map_err(|e| node_error(node, e)),
        Op::HandlerPolicySet { mode, order } => handler_policy_set(node, mode, order),
        Op::HandlerPolicyGet {} => Ok(OpResult::HandlerPolicy(node.handler_policy())),
        Op::ChoicePolicySet { policy, lease } => {
            let set = match (policy, lease) {
                (Some(p), None) => {
                    p.validate().map_err(|message| OpError::Other { message })?;
                    node.set_choice_policy(|held| *held = p)
                }
                (None, Some(l)) => node.set_choice_policy(|held| held.lease = l),
                _ => {
                    return Err(OpError::Other {
                        message: "choice_policy_set takes exactly one of policy and lease".into(),
                    });
                }
            };
            set.map(OpResult::ChoicePolicy)
                .map_err(|e| node_error(node, e))
        }
        Op::ChoicePolicyGet {} => Ok(OpResult::ChoicePolicy(node.choice_policy())),
        Op::Classify { selection } => classify(node, selection).await,
        Op::Host { probe } => Ok(OpResult::Host(host(node, probe).await)),
        Op::Schema {} => Ok(OpResult::Schema(node.schema())),
    }
}

/// How long `host` with `probe` waits for the trials: under the HTTP transport's 30 s
/// bound on one operation, so a long trial answers `probed: null` instead of timing out.
pub const HOST_PROBE_WAIT_S: u64 = 25;

/// `host`: the CPU as `/proc/cpuinfo` gives it, and the node's probe's video record (with
/// `probe`, after the trials have run again, or as it stands after [`HOST_PROBE_WAIT_S`]
/// while they still run), `None` when the node has no probe.
async fn host(node: &Node, probe: bool) -> crate::host::HostRecord {
    let cpu = tokio::task::spawn_blocking(crate::host::CpuRecord::now)
        .await
        .unwrap_or_default();
    let av = match node.host_probe() {
        Some(p) if probe => {
            let wait = std::time::Duration::from_secs(HOST_PROBE_WAIT_S);
            match tokio::time::timeout(wait, p.av(true)).await {
                Ok(record) => Some(record),
                Err(_) => Some(p.av(false).await),
            }
        }
        Some(p) => Some(p.av(false).await),
        None => None,
    };
    crate::host::HostRecord { cpu, av }
}

/// `handler_policy_set`: check `mode` and every id of `order` against the registry in
/// force (`order`'s against `mode`'s handlers, or with no `mode` every mode's), then
/// store the ranking.
fn handler_policy_set(
    node: &Node,
    mode: Option<ModeId>,
    order: Vec<String>,
) -> Result<OpResult, OpError> {
    let modes = node.modes();
    let mut known: Vec<String> = match &mode {
        Some(id) => match modes.get(&id.0) {
            Some(m) if m.role() == crate::modes::Role::Demodulator => {
                return Err(OpError::Other {
                    message: format!(
                        "{} is a demodulator row: handler_policy_set takes decoder rows",
                        id.0
                    ),
                });
            }
            Some(m) => m.listed_handlers().map(|h| h.id.clone()).collect(),
            None => {
                return Err(OpError::Unknown {
                    field: "mode".into(),
                    value: id.0.clone(),
                    known: modes.ids(),
                });
            }
        },
        None => modes
            .all()
            .iter()
            .flat_map(|m| m.listed_handlers().map(|h| h.id.clone()))
            .collect(),
    };
    if mode.is_none() {
        known.sort();
        known.dedup();
    }
    if let Some(id) = order.iter().find(|id| !known.contains(id)) {
        return Err(OpError::Unknown {
            field: "order".into(),
            value: id.clone(),
            known,
        });
    }
    node.set_handler_policy(mode.as_ref().map(|m| m.0.as_str()), order)
        .map(OpResult::HandlerPolicy)
        .map_err(|e| node_error(node, e))
}

/// `jobs_stop`: stop the running jobs the filters match, those on a radio first (an
/// attached job then usually ends with its input, and stopping it again is a no-op). A
/// record already forgotten from the history has stopped too.
async fn jobs_stop(
    node: &Node,
    source: Option<SourceId>,
    kind: Option<JobKind>,
    plan: Option<String>,
    group: Option<String>,
) -> Result<OpResult, OpError> {
    if let Some(s) = &source
        && node.port(s).is_none()
    {
        return Err(unknown_source(node, s));
    }
    if group.is_some() && plan.is_none() {
        return Err(other("group: needs plan"));
    }
    let channels = match &plan {
        None => None,
        Some(id) => {
            let Some(p) = crate::plans::plan(id) else {
                return Err(OpError::Unknown {
                    field: "plan".into(),
                    value: id.clone(),
                    known: crate::plans::PLANS
                        .iter()
                        .map(|p| p.id.to_string())
                        .collect(),
                });
            };
            let mut on = crate::plans::channels(p);
            if let Some(g) = &group {
                let numbers = plan_group(p, g)?;
                on.retain(|(n, _)| numbers.contains(n));
            }
            Some(on)
        }
    };
    let on_plan = |hz: u64| {
        channels.as_ref().is_none_or(|c| {
            c.iter()
                .any(|&(_, center)| center.abs_diff(hz) <= crate::plans::CHANNEL_MATCH_HZ)
        })
    };
    let mut matched: Vec<_> = node
        .job_list()
        .into_iter()
        .filter(|r| {
            r.state == JobState::Running
                && !r.elastic
                && r.owner.is_none()
                && source.as_ref().is_none_or(|s| r.source == *s)
                && kind.as_ref().is_none_or(|k| r.kind == k.name())
                && on_plan(r.tuning.center_hz.0)
                // A leaseless job's centre is its capture's, not a channel it holds.
                && (plan.is_none() || !r.leaseless())
        })
        .collect();
    matched.sort_by_key(|r| r.input.is_some());
    let (mut stopped, mut failed) = (Vec::new(), Vec::new());
    for r in matched {
        match node.job_stop(&r.id).await {
            Ok(()) | Err(NodeError::UnknownJob(_)) => stopped.push(r.id),
            Err(e) => failed.push(JobStopFailed {
                job: r.id,
                error: node_error(node, e),
            }),
        }
    }
    Ok(OpResult::JobsStopped { stopped, failed })
}

/// `job_attach`: check the kind and language, then attach to `job`'s audio stream (its
/// voice `stream`, when named); `packets` goes to [`packets_attach`], a rider (a row that
/// `rides`, its `language` unused and `stream` refused) to [`rider_attach`].
async fn job_attach(
    node: &Node,
    kind: JobKind,
    job: JobId,
    language: Option<String>,
    stream: Option<String>,
) -> Result<OpResult, OpError> {
    if !kind.attachable() {
        if let Some(m) = rider_row(&node.modes(), &kind) {
            if stream.is_some() {
                let what = match ride_stream(m) {
                    RideStream::Packet => "packet stream",
                    _ => "channel IQ",
                };
                return Err(other(format!(
                    "{} reads the job's {what}: pass stream null",
                    kind.name()
                )));
            }
            return rider_attach(node, &kind, &job).await.map(OpResult::Job);
        }
        return Err(other(format!("{} is not attachable", kind.name())));
    }
    if kind == JobKind::Packets {
        return packets_attach(node, job, stream).await.map(OpResult::Job);
    }
    let language = language.unwrap_or_else(|| ATTACH_LANGUAGE_DEFAULT.into());
    if !is_bcp47(&language) {
        return Err(other(format!(
            "language {language:?} is not a BCP-47 code such as en, de or pt-BR; pass null for en"
        )));
    }
    if !node.job_list().iter().any(|r| r.id == job) {
        return Err(unknown_job(node, &job));
    }
    if let Some(r) = node.stage_readiness(kind.name())
        && !r.ready
    {
        return Err(other(format!(
            "{}: {}",
            kind.name(),
            r.reason.unwrap_or_else(|| "not ready".into())
        )));
    }
    attach_one(node, &kind, &job, &language, stream.as_deref())
        .await
        .map(OpResult::Job)
}

/// The graph of a `service` job reading the transport stream `stream` of the multiplex
/// `job`: `stream_in {"kind": "ts"} -> ts_service {"service"} -> av_decode {"service",
/// "name", "video", "video_codec", "audio_pid", "picture"}`, joined by `ts` edges.
/// `service` is the chosen entry of the multiplex's `context.ts.services` (its `id`,
/// `name` and `video.codec`, the row's `input` chosen by it); `video` whether a picture is
/// decoded, `audio_pid` the sound track's PID (`None`: no sound).
pub fn service_graph(
    job: &JobId,
    stream: &StreamId,
    service: &serde_json::Value,
    video: bool,
    audio_pid: Option<serde_json::Value>,
    picture: Option<&ServicePicture>,
) -> Graph {
    let stages = [
        (
            crate::stream_in::STREAM_IN_KIND,
            serde_json::json!({"job": job, "stream": stream, "kind": "ts"}),
        ),
        ("ts_service", serde_json::json!({"service": service["id"]})),
        (
            "av_decode",
            serde_json::json!({
                "service": service["id"],
                "name": service["name"],
                "video": video,
                "video_codec": service["video"]["codec"],
                "audio_pid": audio_pid,
                "picture": picture,
            }),
        ),
    ];
    let nodes: Vec<_> = stages
        .into_iter()
        .map(|(kind, params)| GraphNode {
            id: NodeId::new(),
            kind: kind.into(),
            params,
        })
        .collect();
    let edges = nodes
        .windows(2)
        .map(|w| Edge {
            from: w[0].id.clone(),
            to: w[1].id.clone(),
            kind: StreamKind::Ts,
        })
        .collect();
    Graph {
        id: GraphId::new(),
        nodes,
        edges,
    }
}

async fn service_attach(
    node: &Node,
    job: JobId,
    selector: Option<ServiceSelector>,
    picture: Option<ServicePicture>,
    sound: Option<String>,
) -> Result<OpResult, OpError> {
    if let Some(name) = picture.as_ref().and_then(|p| p.pipeline.as_deref()) {
        let known = node.modes().av().row_names();
        if !known.iter().any(|k| k == name) {
            return Err(OpError::Unknown {
                field: "picture.pipeline".into(),
                value: name.into(),
                known,
            });
        }
    }
    let record = node
        .job_list()
        .into_iter()
        .find(|r| r.id == job)
        .ok_or_else(|| unknown_job(node, &job))?;
    let input = node
        .job_transport_stream(&job)
        .map_err(|e| node_error(node, e))?;
    let list = record
        .context
        .pointer("/ts/services")
        .and_then(|v| v.as_array())
        .ok_or_else(|| other("waiting for the multiplex service list"))?;
    let choices = list
        .iter()
        .map(|s| format!("{} {}", s["id"], s["name"]))
        .collect::<Vec<_>>()
        .join(", ");
    let selected =
        match selector.ok_or_else(|| other(format!("choose a service from {choices}")))? {
            ServiceSelector::Id(id) => list
                .iter()
                .filter(|s| s["id"].as_u64() == Some(u64::from(id)))
                .collect::<Vec<_>>(),
            ServiceSelector::Name(name) => {
                let exact: Vec<_> = list
                    .iter()
                    .filter(|s| s["name"].as_str() == Some(&name))
                    .collect();
                if exact.is_empty() {
                    list.iter()
                        .filter(|s| {
                            s["name"]
                                .as_str()
                                .is_some_and(|n| n.to_lowercase() == name.to_lowercase())
                        })
                        .collect()
                } else {
                    exact
                }
            }
        };
    let [service] = selected.as_slice() else {
        return Err(other(format!(
            "unknown or ambiguous service; choose an ID from {choices}"
        )));
    };
    if service["scrambled"] == true {
        return Err(other(format!(
            "service {} is scrambled; services: {choices}",
            service["id"]
        )));
    }
    if service["decodable"] == false {
        return Err(other(format!("{}; services: {choices}", service["why"])));
    }
    if picture
        .as_ref()
        .is_some_and(|p| !(2..=4096).contains(&p.width))
    {
        return Err(other("picture width must be 2 to 4096 pixels"));
    }
    let audio = service["audio"]
        .as_array()
        .ok_or_else(|| other("invalid service audio list"))?;
    let audio_pid = match sound.as_deref() {
        Some("off") => None,
        Some(lang) => Some(
            audio
                .iter()
                .find(|a| a["language"] == lang)
                .ok_or_else(|| other(format!("no audio track for {lang}")))?["pid"]
                .clone(),
        ),
        None => audio.first().map(|a| a["pid"].clone()),
    };
    let has_video = service["video"].is_object()
        && !picture
            .as_ref()
            .is_some_and(|p| p.rate == Some(PictureRate::Off));
    if !has_video && audio_pid.is_none() {
        return Err(other("service selection has no picture or sound"));
    }
    let graph = service_graph(
        &job,
        &input,
        service,
        has_video,
        audio_pid,
        picture.as_ref(),
    );
    node.job_attach("service", &job, None, graph)
        .await
        .map(OpResult::Job)
        .map_err(|e| node_error(node, e))
}

/// The load warning `plan_start` gives when more jobs of the attached `kind` run than
/// its stage has slots (`capacity`).
fn load_warning(n: usize, kind: &JobKind, capacity: u32) -> String {
    let stage = match kind {
        JobKind::Transcribe => "speech backend".to_string(),
        k => format!("{} stage", k.name()),
    };
    format!(
        "{n} {} jobs share the {stage}'s {capacity} slots: with the squelch on most channels are silent, so the slots are rarely contested; a busy daemon drops utterances with reason busy",
        kind.name()
    )
}

/// What [`plan_check`] resolved: the plan, the channel numbers to start (sorted), the
/// kind and its start params.
pub(crate) struct PlanChannels {
    pub plan: &'static crate::plans::ChannelPlan,
    pub numbers: Vec<u32>,
    pub kind: JobKind,
    pub deviation: Option<Hz>,
    /// `deviation` is the plan's own, the caller having given none: a running job of
    /// the kind on a channel is that channel's, whatever its deviation.
    pub deviation_from_plan: bool,
    pub sideband: Option<Sideband>,
    /// The handler its channels run: the policy's, as a start naming none gets it
    /// (`None` for a kind of no mode row).
    pub handler: Option<String>,
    /// The `speech_level` every channel's job starts with and keeps (`None`: the row's).
    pub speech_level: Option<Levelling>,
}

impl PlanChannels {
    /// Channel `n`'s band: its centre (0 Hz for a number the plan lacks) and the
    /// plan's channel width.
    pub(crate) fn channel_band(&self, n: u32) -> Tuning {
        let centre = crate::plans::channels(self.plan)
            .into_iter()
            .find(|&(m, _)| m == n)
            .map_or(0, |(_, hz)| hz);
        Tuning {
            center_hz: Hz(centre),
            bandwidth_hz: Hz(self.plan.bandwidth_hz),
        }
    }

    /// The band bounding the channels `numbers` (see [`crate::plans::bounding`]).
    pub(crate) fn bounding(&self, numbers: &[u32]) -> Tuning {
        crate::plans::bounding(self.plan, numbers)
    }
}

/// `plan_start`'s step 1 without `attach`, `language` and the source: the plan's
/// fields as [`check_plan_start_fields`] checks them, then the kind's mode row ready.
/// Nothing has happened yet.
// `set_start` checks a member's channels apart from its attach.
pub(crate) fn plan_check(
    node: &Node,
    plan: &str,
    (channels, group): (Option<Vec<u32>>, Option<&str>),
    kind: JobKind,
    deviation_hz: Option<u64>,
    sideband: Option<Sideband>,
) -> Result<PlanChannels, OpError> {
    plan_check_as(
        node,
        plan,
        (channels, group),
        kind,
        (deviation_hz, sideband),
        (None, None),
    )
    .map(|(pc, _)| pc)
}

/// [`plan_check`] with `plan_start`'s `attach` and `language` checked in their place
/// among the fields (before the mode row); also the attach language.
fn plan_check_as(
    node: &Node,
    plan: &str,
    (channels, group): (Option<Vec<u32>>, Option<&str>),
    kind: JobKind,
    (deviation_hz, sideband): (Option<u64>, Option<Sideband>),
    (attach, language): (Option<&JobKind>, Option<&str>),
) -> Result<(PlanChannels, String), OpError> {
    let PlanFields {
        plan,
        numbers,
        deviation,
        language,
        ..
    } = check_plan_start_fields(
        plan,
        (channels.as_deref(), group),
        &kind,
        (deviation_hz, sideband),
        (attach, language),
    )
    .map_err(|e| e.error)?;
    // A mode some handler can run, and the one its channels get.
    let handler = node.plain_handler(&kind, &node.modes())?;
    // The sideband the plan's channels run, resolved as a `job_start` resolves it
    // (the handler the plan resolved answers it), refused before anything is stopped,
    // tuned or leased: the plan's own refusal, not one channel's.
    let sideband = start_sideband(
        &kind,
        handler.as_deref(),
        sideband,
        plan.bandwidth_hz,
        &node.modes(),
    )?;
    // The plan's own deviation when the caller gave none: data on the plan, not a
    // guess from the channel width.
    let deviation_from_plan =
        deviation.is_none() && kind == JobKind::FmDemod && plan.deviation_hz.is_some();
    let deviation = deviation.or_else(|| {
        (kind == JobKind::FmDemod)
            .then_some(plan.deviation_hz)
            .flatten()
            .map(Hz)
    });
    let pc = PlanChannels {
        plan,
        numbers,
        kind,
        deviation,
        deviation_from_plan,
        sideband,
        handler,
        speech_level: None,
    };
    Ok((pc, language))
}

/// The options a plan's or a set's channel start runs: the handler [`plan_check`]
/// resolved with its option defaults filled in, `default_options` of it — the map
/// resolved once at the preflight, before any channel is found running or started, so
/// the duplicate check and the launches carry the same map whatever a reload or a
/// policy change does between them.
pub(crate) fn plan_channel_options(
    kind: &JobKind,
    handler: Option<&str>,
    modes: &ModeRegistry,
) -> BTreeMap<String, serde_json::Value> {
    default_options(kind, handler, modes)
}

/// `plan_start`'s checks of `attach` and `language` (attachable, a language only with
/// an attach, BCP-47) and of the attached stage's readiness: the language (`en` for
/// `null`) and the stage's readiness (`None` without `attach`). A stage that is not
/// ready is refused as `plan_start` refuses it.
// `set_start` checks a member's attach apart from its channels.
pub(crate) fn plan_attach_check(
    node: &Node,
    attach: &Option<JobKind>,
    language: &Option<String>,
) -> Result<(String, Option<Readiness>), OpError> {
    let language =
        check_attach_fields(attach.as_ref(), language.as_deref()).map_err(|e| e.error)?;
    Ok((language, attach_readiness(node, attach.as_ref())?))
}

/// The readiness of the stage `attach` names (`None` without one, or for a stage
/// that reports none); a stage that is not ready is refused, nothing done.
fn attach_readiness(node: &Node, attach: Option<&JobKind>) -> Result<Option<Readiness>, OpError> {
    let readiness = attach.and_then(|a| node.stage_readiness(a.name()));
    if let (Some(a), Some(r)) = (attach, &readiness)
        && !r.ready
    {
        return Err(other(format!(
            "{}: {}; start without attach",
            a.name(),
            r.reason.as_deref().unwrap_or("not ready")
        )));
    }
    Ok(readiness)
}

/// `plan_start`'s step 2: the channels of `pc` an identical rigid job already runs on
/// `source` (with the running job of the `attach` kind reading it), and the channels
/// left to start. A job `replace` names is about to stop, so its channel is started
/// again. `options` is the map the start's preflight resolved once ([`plan_start`]):
/// the duplicate check compares it, as the launch carries it, so the two never differ.
pub(crate) fn plan_existing(
    node: &Node,
    pc: &PlanChannels,
    source: &SourceId,
    replace: &[JobId],
    attach: &Option<JobKind>,
    options: &BTreeMap<String, serde_json::Value>,
) -> (Vec<PlanExisting>, Vec<u32>) {
    let mut existing = Vec::new();
    let mut to_start = Vec::new();
    for &n in &pc.numbers {
        let band = pc.channel_band(n);
        let dup = node
            .duplicate_of_as(
                source,
                pc.kind.name(),
                band,
                (pc.deviation.map(|d| d.0), pc.sideband),
                pc.handler.as_deref(),
                options,
                !pc.deviation_from_plan,
            )
            .filter(|j| !replace.contains(j));
        match dup {
            Some(job) => existing.push(PlanExisting {
                channel: n,
                center_hz: band.center_hz,
                attached: attach.as_ref().and_then(|a| attached_to(node, &job, a)),
                job,
            }),
            None => to_start.push(n),
        }
    }
    (existing, to_start)
}

/// Two [`AfterGate`]s on `source` as one: either alone, or a relaunch of every
/// elastic job when both ask for something.
fn merge_after(source: &SourceId, a: AfterGate, b: AfterGate) -> AfterGate {
    match (a, b) {
        (AfterGate::Nothing, b) => b,
        (a, AfterGate::Nothing) => a,
        _ => AfterGate::Relaunch {
            source: source.clone(),
            except: None,
        },
    }
}

/// `plan_start`'s step 6: start each channel `to_start` of `pc` on `source` inside the
/// capture `granted`, which the caller already holds under the source's gate (`guard`),
/// in the order given; a start that fails is that channel's refusal and the rest go
/// on. Also what is left for after the gate (run it with [`Node::after_gate`] once the
/// gate goes). `options` is the map the start's preflight resolved once ([`plan_start`]):
/// the launches carry it, never a fresh resolution, so what a channel's job runs and
/// holds is what its duplicate check compared.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plan_start_channels(
    node: &Node,
    pc: &PlanChannels,
    source: &SourceId,
    to_start: &[u32],
    granted: Tuning,
    guard: &tokio::sync::OwnedMutexGuard<()>,
    options: &BTreeMap<String, serde_json::Value>,
    modes: &Arc<ModeRegistry>,
) -> (Vec<PlanStarted>, Vec<PlanRefused>, AfterGate) {
    // Every channel to start counts toward a narrow capture's bank, not only the first.
    node.prepare_bank(source, granted, to_start.len());
    // Sound the plan-channels seam: a test may reload the rows here, between the plan's
    // check of its channels and their launches, and see the launches keep the check's
    // findings.
    #[cfg(feature = "test-fixtures")]
    crate::test_fixtures::pause_on("plan_channels_launch", node.pause_key()).await;
    let bin_rate = node.bank_bin_rate(source, granted);
    let (mut started, mut refused) = (Vec::new(), Vec::new());
    let mut after = AfterGate::Nothing;
    for &n in to_start {
        let tuning = pc.channel_band(n);
        let r = match pc.kind.expand_voiced(
            source,
            tuning,
            granted.bandwidth_hz,
            bin_rate,
            (pc.deviation, pc.sideband),
            StartOpts {
                speech_level: pc.speech_level,
                handler: pc.handler.as_deref(),
                ..StartOpts::default()
            },
            modes,
        ) {
            Ok(graph) => {
                let (r, a) = node
                    .job_start_gated(
                        pc.kind.name(),
                        source.clone(),
                        tuning,
                        graph,
                        Some(granted.bandwidth_hz),
                        false,
                        StartOpts {
                            speech_level: pc.speech_level,
                            handler: StartHandler {
                                handler: pc.handler.clone(),
                                options: options.clone(),
                                ..StartHandler::default()
                            },
                            ..StartOpts::default()
                        },
                        serde_json::json!({}),
                        Some(guard),
                        Some(modes),
                    )
                    .await;
                after = merge_after(source, after, a);
                r.map_err(|e| node_error(node, e))
            }
            Err(e) => Err(e),
        };
        match r {
            Ok(job) => started.push(PlanStarted {
                channel: n,
                center_hz: tuning.center_hz,
                job,
                attached: None,
                attach_error: None,
            }),
            Err(error) => refused.push(PlanRefused {
                channel: n,
                center_hz: tuning.center_hz,
                error,
            }),
        }
    }
    (started, refused, after)
}

/// `plan_start`'s step 7: attach a job of `attach` in `language` to every started job,
/// and to each existing one without one; the warnings (channels that carry no voice,
/// an existing job that could not be attached, the stage's load per its `readiness`).
/// The attach needs no gate (an attached job holds no lease).
pub(crate) async fn plan_attach(
    node: &Node,
    pc: &PlanChannels,
    attach: &JobKind,
    language: &str,
    readiness: &Option<Readiness>,
    started: &mut [PlanStarted],
    existing: &mut [PlanExisting],
) -> Vec<String> {
    let mut warnings = Vec::new();
    // A channel that carries no voice (CB ch22, ch23) gets no attached stage: its
    // demodulator runs, and the warning names the channels left out.
    let no_voice = |n: u32| pc.plan.no_voice.contains(&n);
    let mut skipped: Vec<u32> = started
        .iter()
        .map(|s| s.channel)
        .chain(
            existing
                .iter()
                .filter(|e| e.attached.is_none())
                .map(|e| e.channel),
        )
        .filter(|&n| no_voice(n))
        .collect();
    skipped.sort_unstable();
    if !skipped.is_empty() {
        let chs: Vec<String> = skipped.iter().map(|n| format!("ch{n}")).collect();
        warnings.push(format!(
            "{}: data, no voice: no {} attached",
            chs.join(", "),
            attach.name()
        ));
    }
    for s in started.iter_mut().filter(|s| !no_voice(s.channel)) {
        match attach_one(node, attach, &s.job, language, None).await {
            Ok(id) => s.attached = Some(id),
            Err(e) => s.attach_error = Some(e),
        }
    }
    // An existing entry has no error field: one that cannot be attached stays
    // without, says why in a warning, and a second run tries again.
    for e in existing
        .iter_mut()
        .filter(|e| e.attached.is_none() && !no_voice(e.channel))
    {
        match attach_one(node, attach, &e.job, language, None).await {
            Ok(id) => e.attached = Some(id),
            Err(err) => warnings.push(format!("ch{}: attach failed: {err}", e.channel)),
        }
    }
    if let Some(c) = readiness.as_ref().and_then(|r| r.capacity) {
        let n = node
            .job_list()
            .into_iter()
            .filter(|r| r.state == JobState::Running && r.kind == attach.name())
            .count();
        if n > c as usize {
            warnings.push(load_warning(n, attach, c));
        }
    }
    warnings
}

/// `plan_start`: validate, find the channels already running, preflight the attached
/// stage, stop `replace`, take one lease decision for the band bounding the channels to
/// start, start each in channel-number order under the same hold of the source's gate,
/// then attach to the started jobs (and to the existing ones without one). The
/// composition of [`plan_check`] (with `attach` checked among the fields),
/// [`plan_existing`], [`plan_start_channels`] and [`plan_attach`].
#[allow(clippy::too_many_arguments)]
async fn plan_start(
    node: &Node,
    plan: String,
    (channels, group): (Option<Vec<u32>>, Option<String>),
    kind: JobKind,
    source: SourceId,
    (deviation_hz, sideband, speech_level): (Option<u64>, Option<Sideband>, Option<Levelling>),
    (attach, language): (Option<JobKind>, Option<String>),
    replace: Vec<JobId>,
) -> Result<OpResult, OpError> {
    // 1. Validate: nothing has happened yet.
    // One modes registry from here to the launches: the channels' check and their
    // launches read the same rows, so a reload in between cannot split what the one
    // checked from what the others run.
    let modes = node.modes();
    let (mut pc, language) = plan_check_as(
        node,
        &plan,
        (channels, group.as_deref()),
        kind,
        (deviation_hz, sideband),
        (attach.as_ref(), language.as_deref()),
    )?;
    check_speech_level(&pc.kind, pc.kind.mode_row(&modes)?, speech_level)?;
    pc.speech_level = speech_level;
    let port = node
        .port(&source)
        .ok_or_else(|| unknown_source(node, &source))?;

    // One hold of the source's gate covers every step that follows up to the last
    // start: no other caller's tune slips between the lease decision and the starts.
    let guard = node.gate_guard(&source).await;
    // The options every channel launched below runs: resolved once here, before any
    // channel is found running or started, so the duplicate check and the launches
    // carry the same map (a mode reloaded or a handler re-picked in between cannot
    // split what the two compare and run).
    let options = plan_channel_options(&pc.kind, pc.handler.as_deref(), &modes);
    // 2. The channels an identical rigid job already runs on.
    let (mut existing, to_start) = plan_existing(node, &pc, &source, &replace, &attach, &options);
    // 3. The attached stage must be ready: refused, with nothing done, otherwise.
    let readiness = attach_readiness(node, attach.as_ref())?;
    // The bounding band against the source's ranges before anything is stopped: its
    // width is the corrective `out_of_range`.
    let bounding = pc.bounding(&to_start);
    if !to_start.is_empty() {
        checked_port(node, &source, &bounding)?;
    }
    // 4. Replacements, under the gate.
    if let Err(e) = node.replace_holders(&source, &replace, &guard).await {
        drop(guard);
        idle_after_replace(node, port.as_ref(), &replace, &e).await;
        return Err(node_error(node, e));
    }
    let (mut started, refused, capture) = if to_start.is_empty() {
        drop(guard);
        if !replace.is_empty() {
            node.idle_if_unheld(port.as_ref()).await;
        }
        let capture = port.current().unwrap_or_else(|| pc.bounding(&pc.numbers));
        (Vec::new(), Vec::new(), capture)
    } else {
        // 5. One lease decision for the bounding band, taken as a rigid start of it
        // would be. The lease is held only until the channels hold theirs inside its
        // capture: a rigid lease on a source no rigid job holds would retune it to that
        // one channel.
        let (hold, granted, tuned) = match node.hold_band(port.as_ref(), bounding, &guard).await {
            Ok(t) => t,
            Err(e) => {
                drop(guard);
                // A tune the port refused reads as the source's failure, as
                // `job_start` words it (a conflict stays a conflict).
                let e = match e {
                    LeaseError::Port(p) => NodeError::SourcePort(source.clone(), p),
                    e => NodeError::Lease(e),
                };
                idle_after_replace(node, port.as_ref(), &replace, &e).await;
                return Err(node_error(node, e));
            }
        };
        // 6. Each channel inside the capture, in channel-number order.
        let (started, refused, after) = plan_start_channels(
            node,
            &pc,
            &source,
            &to_start,
            granted,
            &guard,
            &options,
            &node.modes(),
        )
        .await;
        // The tune above moved the capture: the elastic jobs follow once the gate goes.
        let moved = match tuned {
            true => AfterGate::Relaunch {
                source: source.clone(),
                except: None,
            },
            false => AfterGate::Nothing,
        };
        let after = merge_after(&source, moved, after);
        drop(hold);
        drop(guard);
        node.after_gate(after).await;
        if started.is_empty() && !replace.is_empty() {
            node.idle_if_unheld(port.as_ref()).await;
        }
        (started, refused, granted)
    };
    // 7. Attach to every started job, and to each existing one without one.
    let warnings = match &attach {
        Some(a) => {
            plan_attach(
                node,
                &pc,
                a,
                &language,
                &readiness,
                &mut started,
                &mut existing,
            )
            .await
        }
        None => Vec::new(),
    };
    Ok(OpResult::PlanStart {
        plan,
        source,
        capture,
        started,
        existing,
        refused,
        warnings,
    })
}

/// `set_list`: every set with its running instance. A read: it writes nothing, and an
/// instance none of whose jobs runs reads `null` (its file goes at the next
/// `set_start` or `set_stop`).
fn set_list(node: &Node) -> Vec<SetInfo> {
    let states: std::collections::HashMap<JobId, JobState> = node
        .job_list()
        .into_iter()
        .map(|r| (r.id, r.state))
        .collect();
    let live = |j: &JobId| states.get(j).is_some_and(|s| !crate::node::job_ended(s));
    let mut instances = node.set_instances();
    instances.retain(|_, i| i.jobs().any(live));
    node.sets()
        .all()
        .iter()
        .map(|s| {
            let mut info = SetInfo::from(s);
            // A set-level speech level reaches the members whose row has vocoder speech
            // and that name none of their own: the summary says so for those.
            if let Some(l) = s.set.speech_level {
                let modes = node.modes();
                for (m, i) in s.set.members.iter().zip(info.members.iter_mut()) {
                    let row = m.kind().mode_row(&modes).ok().flatten();
                    if m.speech_level().is_none() && row.is_some_and(template::names_speech_level) {
                        i.summary.push_str(&format!(", speech_level {}", l.name()));
                    }
                }
            }
            info.running = instances.get(&info.id).map(|i| SetRunning {
                radios: i.radios.clone(),
                since_ns: i.since_ns,
                members: i
                    .members
                    .iter()
                    .flat_map(|m| {
                        m.jobs.iter().map(|j| SetRunningMember {
                            id: m.id.clone(),
                            job: j.clone(),
                            state: match states.get(j) {
                                Some(s) if !crate::node::job_ended(s) => status_name(s),
                                _ => SET_JOB_ENDED.into(),
                            },
                        })
                    })
                    .collect(),
            });
            info
        })
        .collect()
}

/// What `set_list` reads for a job of an instance that no longer runs.
const SET_JOB_ENDED: &str = "ended";

/// A job state's `status` word (`running`, `stopped`, ...).
fn status_name(s: &JobState) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v["status"].as_str().map(String::from))
        .unwrap_or_default()
}

/// `{role: source, ...}` for a refusal's message.
fn mapping_text(radios: &BTreeMap<String, SourceId>) -> String {
    let pairs: Vec<String> = radios
        .iter()
        .map(|(role, s)| format!("{role}: {}", s.0))
        .collect();
    format!("{{{}}}", pairs.join(", "))
}

/// `radios.a` or `radios.a and radios.b`: the roles a message names.
fn roles_text(roles: &[&str]) -> String {
    let named: Vec<String> = roles.iter().map(|r| format!("radios.{r}")).collect();
    named.join(" and ")
}

/// The band bounding every band of `bands` (lowest edge to highest).
fn bounding_of(bands: impl IntoIterator<Item = Tuning>) -> Tuning {
    let (lo, hi) = bands
        .into_iter()
        .map(|t| band_edges(t.center_hz, t.bandwidth_hz))
        .fold((u64::MAX, 0), |(lo, hi), (l, h)| (lo.min(l), hi.max(h)));
    if lo > hi {
        return Tuning {
            center_hz: Hz(0),
            bandwidth_hz: Hz(0),
        };
    }
    Tuning {
        center_hz: Hz(lo + (hi - lo) / 2),
        bandwidth_hz: Hz(hi - lo),
    }
}

/// Why a set member of `kind` (the set file's `members[index]`) cannot start on this
/// node, when its kind is a mode row: an unknown row is `unknown` on
/// `members[<index>].kind` naming the mode ids, a row no handler can run is `other`
/// (`<state>: <reason>`, the row's own). `None` for a mode some handler can run
/// ([`LoadedMode::startable`]) or a built-in kind without one.
fn member_kind_refusal(kind: &JobKind, index: usize, modes: &ModeRegistry) -> Option<OpError> {
    let id = kind.mode_id()?;
    let Some(m) = modes.get(id) else {
        return Some(OpError::Unknown {
            field: format!("members[{index}].kind"),
            value: id.to_string(),
            known: modes.ids(),
        });
    };
    // A mode some handler can run starts (on the policy's handler).
    let state = match m.state {
        _ if m.startable() => return None,
        ModeState::Broken => "broken",
        _ => "unavailable",
    };
    Some(other(format!(
        "{state}: {}",
        m.reason.as_deref().unwrap_or_default()
    )))
}

/// A set's `watch` member's `params.modes`, when not `null`, against `modes` for its
/// band `bandwidth_hz` ([`crate::node::watch::check_modes_list`], as `job_start` checks
/// a watch's policy); any other member passes.
fn set_watch_modes(
    kind: &JobKind,
    params: Option<&serde_json::Value>,
    modes: &ModeRegistry,
    bandwidth_hz: Hz,
) -> Result<(), String> {
    let list = params
        .and_then(|p| p.get("modes"))
        .and_then(|m| m.as_array());
    let (JobKind::Watch, Some(list)) = (kind, list) else {
        return Ok(());
    };
    let list: Vec<String> = list
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    crate::node::watch::check_modes_list(modes, &list, bandwidth_hz.0)
}

/// A `set_start` member once checked: what it starts and on which source.
struct SetMember<'a> {
    /// Its index in the set file's `members`.
    index: usize,
    id: &'a str,
    role: &'a str,
    source: SourceId,
    what: SetMemberStart,
    /// A `job_start` member: the identical rigid job already running.
    existing_job: Option<JobId>,
    /// A `plan_start` member: the channels already running, and those left to start.
    plan_existing: Vec<PlanExisting>,
    plan_left: Vec<u32>,
    /// What started for it, and what was refused (in start order).
    started_job: Option<JobId>,
    plan_started: Vec<PlanStarted>,
}

/// What a `set_start` member starts.
enum SetMemberStart {
    Job {
        kind: JobKind,
        tuning: Tuning,
        deviation: Option<Hz>,
        sideband: Option<Sideband>,
        /// A `watch` member's params for its `detect` node.
        params: Option<serde_json::Value>,
        audio_policy: Option<AudioPolicy>,
        /// The member's own speech level, else the set's when the row has vocoder speech.
        speech_level: Option<Levelling>,
        /// The handler the member's check resolved (the policy's choice, `null` for a
        /// kind of no row): carried, never resolved again, so the duplicate check and
        /// the launch run the one handler.
        handler: Option<String>,
        /// The member's check's resolution of the handler's options, defaults filled
        /// in: carried, never resolved again, so the map the duplicate check compared
        /// is the one the job's graph and record get.
        options: BTreeMap<String, serde_json::Value>,
        /// The member named an option itself, rather than running the handler's
        /// defaults: the record's `options_given`.
        options_given: bool,
    },
    Plan {
        pc: PlanChannels,
        /// The member's check's resolution of the channels' options (the handler
        /// `pc` resolved, its defaults filled in): carried, never resolved again, so
        /// the map the duplicate check compared is the one the launches give the
        /// channels' jobs.
        options: BTreeMap<String, serde_json::Value>,
        /// `None` also when the attach stage is not ready (a warning says so).
        attach: Option<JobKind>,
        language: String,
        readiness: Option<Readiness>,
    },
}

impl SetMemberStart {
    /// The band the member needs: its own, or its channels' bounding band.
    fn band(&self) -> Tuning {
        match self {
            SetMemberStart::Job { tuning, .. } => *tuning,
            SetMemberStart::Plan { pc, .. } => pc.bounding(&pc.numbers),
        }
    }
}

/// The speech level a set member starts with: its own, else the set's when its row
/// has vocoder speech (any other member is left untouched), else `None` (the row's).
fn set_speech_level(
    own: Option<Levelling>,
    set: Option<Levelling>,
    row: Option<&ModeRow>,
) -> Option<Levelling> {
    own.or(set.filter(|_| row.is_some_and(template::names_speech_level)))
}

/// The first source of `prefer` that can take a `null` role's `bands` now, together with
/// the bands of the roles already on it (`on`): the band bounding them all is within what
/// the source captures at once and `source_free` lists the source as free for it. None
/// when no preferred source can; the role is then picked as without `prefer`.
fn preferred_source(
    node: &Node,
    prefer: &[SourceId],
    bands: &[Tuning],
    on: impl Fn(&SourceId) -> Vec<Tuning>,
) -> Option<SourceId> {
    prefer
        .iter()
        .find(|s| {
            let Some(port) = node.port(s) else {
                return false;
            };
            let band = bounding_of(bands.iter().copied().chain(on(s)));
            band.bandwidth_hz.0 <= port.capabilities().max_bandwidth_hz.value().0
                && node
                    .source_free(band.center_hz.0, band.bandwidth_hz.0)
                    .0
                    .contains(s)
        })
        .cloned()
}

/// The source for `role`, mapped to `null` in a `set_start`: the first of
/// `source_free`'s free sources (id order, `source_list`'s) for `band` that no role of
/// `roles` names and no role picked before it (`picked`) took. None: a `conflict` on the
/// first source (id order) covering the band, `holders` every covering source's holders,
/// `current` that source's capture (else its pin, else `band`), and `options` the prose
/// naming the role, the band and the busy sources as `source_free` gives them, then an
/// unpin for each pinned one; `other` with that prose when no source covers the band.
fn pick_source(
    node: &Node,
    role: &str,
    band: Tuning,
    roles: &[(&str, Option<SourceId>)],
    picked: &[(&str, SourceId)],
) -> Result<SourceId, OpError> {
    let taken_by = |s: &SourceId| {
        roles
            .iter()
            .find(|(_, t)| t.as_ref() == Some(s))
            .map(|(r, _)| *r)
            .or_else(|| picked.iter().find(|(_, t)| t == s).map(|(r, _)| *r))
    };
    let (free, busy) = node.source_free(band.center_hz.0, band.bandwidth_hz.0);
    if let Some(s) = free.iter().find(|s| taken_by(s).is_none()) {
        return Ok(s.clone());
    }
    let mut why: Vec<String> = busy
        .iter()
        .map(|b| {
            let held: Vec<&str> = b.holders.iter().map(|j| j.0.as_str()).collect();
            let mut s = format!("{} (holders [{}]", b.id.0, held.join(", "));
            if let Some(pin) = b.pin {
                s.push_str(&format!(
                    ", pinned at {} Hz ± {} Hz",
                    pin.center_hz.0,
                    pin.bandwidth_hz.0 / 2
                ));
            }
            if let Some(fault) = &b.fault {
                s.push_str(&format!(", fault: {fault}"));
            }
            s.push(')');
            s
        })
        .collect();
    why.extend(
        free.iter()
            .filter_map(|s| taken_by(s).map(|r| format!("{} (named by radios.{r})", s.0))),
    );
    let why = if why.is_empty() {
        "none".to_string()
    } else {
        why.join(", ")
    };
    let prose = format!(
        "radios.{role}: no free source covers {} Hz ± {} Hz; busy: {why}",
        band.center_hz.0,
        band.bandwidth_hz.0 / 2
    );
    let mut covering: Vec<&SourceId> = busy.iter().map(|b| &b.id).chain(&free).collect();
    covering.sort();
    let Some(source) = covering.first().map(|s| (*s).clone()) else {
        return Err(other(prose));
    };
    let mut holders: Vec<JobId> = Vec::new();
    for h in busy.iter().flat_map(|b| &b.holders) {
        if !holders.contains(h) {
            holders.push(h.clone());
        }
    }
    let current = node
        .port(&source)
        .and_then(|p| p.current())
        .or_else(|| busy.iter().find(|b| b.id == source).and_then(|b| b.pin))
        .unwrap_or(band);
    let mut options = vec![prose];
    options.extend(
        busy.iter()
            .filter(|b| b.pin.is_some())
            .map(|b| format!("unpin source {} (source_unpin)", b.id.0)),
    );
    Err(OpError::Conflict {
        source,
        holders,
        current,
        options,
    })
}

impl SetMember<'_> {
    /// The band the member needs: its own, or its channels' bounding band.
    fn band(&self) -> Tuning {
        self.what.band()
    }

    /// The band of what is left to start, `None` when nothing is.
    fn band_to_start(&self) -> Option<Tuning> {
        match &self.what {
            SetMemberStart::Job { tuning, .. } => self.existing_job.is_none().then_some(*tuning),
            SetMemberStart::Plan { pc, .. } => {
                (!self.plan_left.is_empty()).then(|| pc.bounding(&self.plan_left))
            }
        }
    }
}

/// The guard of `source`'s gate among `guards`.
fn gate_of<'g>(
    guards: &'g [(SourceId, tokio::sync::OwnedMutexGuard<()>)],
    source: &SourceId,
) -> &'g tokio::sync::OwnedMutexGuard<()> {
    &guards
        .iter()
        .find(|(s, _)| s == source)
        .expect("every source in use is gated")
        .1
}

/// `job_start` of a set's `job_start` member on `source` inside the capture `capture`,
/// under the source's gate (`guard`): the graph expanded at the capture's rate with the
/// member's audio policy (kept on the job's record), a `watch` member's `params` set on
/// its `detect` node before the start (no restart). A mode runs the policy's handler, as
/// a start naming none gets it. `handler` and `options` are the member's check's
/// resolution, carried to the launch: the map the set's duplicate check compared is
/// the one the job's graph and record get, and the handler the check named is the one
/// the expansion runs, whatever a reload or a policy change does in between. The
/// member's own `options_given` says whether it named an option itself.
#[allow(clippy::too_many_arguments)]
async fn start_set_job(
    node: &Node,
    modes: &Arc<ModeRegistry>,
    source: &SourceId,
    kind: &JobKind,
    handler: Option<&str>,
    options: &BTreeMap<String, serde_json::Value>,
    options_given: bool,
    tuning: Tuning,
    start_params: (Option<Hz>, Option<Sideband>, Option<AudioPolicy>),
    speech_level: Option<Levelling>,
    params: Option<&serde_json::Value>,
    capture: Tuning,
    guard: &tokio::sync::OwnedMutexGuard<()>,
) -> (Result<JobId, OpError>, AfterGate) {
    // Sound the set-member seam: a test may reload the rows here, between the set's
    // check of the member and its launch, and see the launch keep the check's
    // findings.
    #[cfg(feature = "test-fixtures")]
    crate::test_fixtures::pause_on("set_member_launch", node.pause_key()).await;
    let graph = match kind.expand_voiced(
        source,
        tuning,
        capture.bandwidth_hz,
        node.bank_bin_rate(source, capture),
        (start_params.0, start_params.1),
        StartOpts {
            audio_policy: start_params.2,
            speech_level,
            handler,
        },
        modes,
    ) {
        Ok(g) => g,
        Err(e) => return (Err(e), AfterGate::Nothing),
    };
    let mut graph = graph;
    if let Some(p) = params {
        for n in graph.nodes.iter_mut().filter(|n| n.kind == DETECT_STAGE) {
            n.params = p.clone();
        }
    }
    // The member's resolved options, the same map the set's duplicate check compared,
    // given to the job's graph and record, `options_given` saying whether the member
    // named an option itself.
    let (r, after) = node
        .job_start_gated(
            kind.name(),
            source.clone(),
            tuning,
            graph,
            Some(capture.bandwidth_hz),
            false,
            StartOpts {
                audio_policy: start_params.2,
                speech_level,
                handler: StartHandler {
                    handler: handler.map(String::from),
                    options: options.clone(),
                    options_given,
                    ..StartHandler::default()
                },
            },
            serde_json::json!({}),
            Some(guard),
            Some(modes),
        )
        .await;
    (r.map_err(|e| node_error(node, e)), after)
}

/// `set_start`: the spec's eight steps (see [`Op::SetStart`]). Every check comes before
/// the first gate; the gates of the sources in use are held, in source-id order, from
/// the existing check to the last start; every source is decided before any is leased
/// or tuned.
async fn set_start(
    node: &Node,
    set: String,
    radios: BTreeMap<String, Option<SourceId>>,
    members: Option<Vec<String>>,
    replace: Vec<JobId>,
    prefer: Vec<SourceId>,
) -> Result<OpResult, OpError> {
    let set_gate = node.set_gate().await;
    // 1. Checks: nothing has happened yet.
    let sets = node.sets();
    let Some(loaded) = sets.get(&set) else {
        return Err(OpError::Unknown {
            field: "set".into(),
            value: set,
            known: sets.ids(),
        });
    };
    if loaded.state != crate::sets::SetState::Ready {
        return Err(other(format!(
            "set {set} is broken: {}",
            loaded.reason.as_deref().unwrap_or_default()
        )));
    }
    let file = &loaded.set;
    let member_ids = || file.members.iter().map(|m| m.id().to_string()).collect();
    if let Some(list) = &members {
        for (i, id) in list.iter().enumerate() {
            if !file.members.iter().any(|m| m.id() == id) {
                return Err(OpError::Unknown {
                    field: format!("members[{i}]"),
                    value: id.clone(),
                    known: member_ids(),
                });
            }
        }
    }
    let chosen: Vec<(usize, &crate::sets::Member)> = file
        .members
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            members
                .as_ref()
                .is_none_or(|l| l.iter().any(|id| id == m.id()))
        })
        .collect();
    for role in radios.keys() {
        if !file.radios.iter().any(|(r, _)| r == role) {
            return Err(OpError::Unknown {
                field: "radios".into(),
                value: role.clone(),
                known: file.radios.iter().map(|(r, _)| r.clone()).collect(),
            });
        }
    }
    for (i, source) in prefer.iter().enumerate() {
        if node.port(source).is_none() {
            let mut e = unknown_source(node, source);
            if let OpError::Unknown { field, .. } = &mut e {
                *field = format!("prefer[{i}]");
            }
            return Err(e);
        }
    }
    // The source of every role a chosen member uses, in the file's role order; a role
    // mapped to `null` is picked once the members are checked (its band is theirs).
    let mut role_map: Vec<(&str, Option<SourceId>)> = Vec::new();
    for (role, _) in &file.radios {
        if !chosen.iter().any(|(_, m)| m.radio() == role) {
            continue;
        }
        let source = match radios.get(role) {
            None => return Err(other(format!("radios.{role}: unmapped"))),
            Some(s) => s.clone(),
        };
        if let Some(source) = &source
            && node.port(source).is_none()
        {
            let mut e = unknown_source(node, source);
            if let OpError::Unknown { field, .. } = &mut e {
                *field = format!("radios.{role}");
            }
            return Err(e);
        }
        role_map.push((role, source));
    }
    node.prune_set_instances(&set_gate);
    let previous = node.set_instances().remove(&set);
    // Each member: refused (and set aside) when its kind cannot start here, else
    // checked as its op checks it.
    let modes = node.modes();
    let (mut refused, mut warnings) = (Vec::new(), Vec::new());
    let mut passed: Vec<(usize, &crate::sets::Member, SetMemberStart)> = Vec::new();
    for (index, m) in chosen {
        let refuse = |error| SetRefused {
            member: m.id().to_string(),
            channel: None,
            error,
        };
        if let Some(error) = member_kind_refusal(m.kind(), index, &modes) {
            refused.push(refuse(error));
            continue;
        }
        let what = match m {
            crate::sets::Member::JobStart {
                kind,
                center_hz,
                bandwidth_hz,
                deviation_hz,
                sideband,
                options,
                params,
                audio_policy,
                speech_level,
                ..
            } => match check_start_params(kind, *deviation_hz, *sideband, Some(&modes)).and_then(
                |d| {
                    // The member's policy, as `job_start` checks it.
                    let row = kind.mode_row(&modes)?;
                    check_audio_policy(kind, row, *audio_policy)?;
                    check_speech_level(kind, row, *speech_level)?;
                    // A watch's `modes`, checked here as `job_start` checks them, so a row
                    // this node lacks is refused before its radio is held or tuned.
                    match set_watch_modes(kind, params.as_ref(), &modes, *bandwidth_hz) {
                        Err(reason) => Err(other(format!("members[{index}].params.{reason}"))),
                        Ok(()) => Ok(d),
                    }
                },
            ) {
                Ok(deviation) => {
                    // The member's check resolves its handler and the handler's
                    // options once here: the duplicate check below and the launch
                    // carry both, so the map the one compares is the map the other
                    // runs, whatever a modes reload or a policy change does between.
                    // A member that names an option resolves it as `job_start` does,
                    // the named value checked against the handler's declaration.
                    let handler = node.plain_handler(kind, &modes).ok().flatten();
                    let options_given = !options.is_empty();
                    let options = match check_options(kind, handler.as_deref(), &modes, options) {
                        Ok(o) => o,
                        Err(error) => {
                            refused.push(refuse(error));
                            continue;
                        }
                    };
                    // The sideband the member runs, resolved as `job_start` resolves
                    // it and refused as this member's own refusal, before another
                    // member starts, the radio tunes or any lease is taken.
                    let sideband = match start_sideband(
                        kind,
                        handler.as_deref(),
                        *sideband,
                        bandwidth_hz.0,
                        &modes,
                    ) {
                        Ok(s) => s,
                        Err(error) => {
                            refused.push(refuse(error));
                            continue;
                        }
                    };
                    SetMemberStart::Job {
                        kind: kind.clone(),
                        tuning: Tuning {
                            center_hz: *center_hz,
                            bandwidth_hz: *bandwidth_hz,
                        },
                        deviation,
                        sideband,
                        params: params.clone(),
                        audio_policy: *audio_policy,
                        speech_level: set_speech_level(
                            *speech_level,
                            file.speech_level,
                            kind.mode_row(&modes).ok().flatten(),
                        ),
                        handler,
                        options,
                        options_given,
                    }
                }
                Err(error) => {
                    refused.push(refuse(error));
                    continue;
                }
            },
            crate::sets::Member::PlanStart {
                plan,
                channels,
                group,
                kind,
                deviation_hz,
                sideband,
                attach,
                language,
                speech_level,
                ..
            } => {
                let mut pc = match plan_check(
                    node,
                    plan,
                    (channels.clone(), group.as_deref()),
                    kind.clone(),
                    *deviation_hz,
                    *sideband,
                ) {
                    Ok(pc) => pc,
                    Err(error) => {
                        refused.push(refuse(error));
                        continue;
                    }
                };
                let row = kind.mode_row(&modes).ok().flatten();
                if let Err(error) = check_speech_level(kind, row, *speech_level) {
                    refused.push(refuse(error));
                    continue;
                }
                pc.speech_level = set_speech_level(*speech_level, file.speech_level, row);
                // An attach stage that is not ready: the demodulators start without it
                // (a hand `plan_start` refuses the whole op instead).
                let unready = attach.as_ref().and_then(|a| {
                    node.stage_readiness(a.name())
                        .filter(|r| !r.ready)
                        .map(|r| (a, r))
                });
                let (attach, language, readiness) =
                    match (plan_attach_check(node, attach, language), unready) {
                        (Ok((language, readiness)), _) => (attach.clone(), language, readiness),
                        (Err(_), Some((a, r))) => {
                            warnings.push(format!(
                                "members[{index}]: {}: {}; started without attach",
                                a.name(),
                                r.reason.as_deref().unwrap_or("not ready")
                            ));
                            (None, ATTACH_LANGUAGE_DEFAULT.to_string(), None)
                        }
                        (Err(error), None) => {
                            refused.push(refuse(error));
                            continue;
                        }
                    };
                // The member's check resolves the channels' options once here: the
                // duplicate check below and the launches carry the map, so what the
                // one compares is what the others run, whatever happens in between.
                let options = plan_channel_options(&pc.kind, pc.handler.as_deref(), &modes);
                SetMemberStart::Plan {
                    pc,
                    attach,
                    language,
                    readiness,
                    options,
                }
            }
        };
        passed.push((index, m, what));
    }
    // A role mapped to `null` (5.4), roles in the file's order: the first source, in
    // `source_list` order, free for the band bounding the role's members and named by
    // no other role of this request. While the set runs, the instance's source for the
    // role is kept, so the same request run twice is the idempotent re-run. A role
    // whose every member was refused is left out.
    let mut role_source: Vec<(&str, SourceId)> = Vec::new();
    for (role, source) in &role_map {
        let source = match source {
            Some(s) => s.clone(),
            None => {
                let bands: Vec<Tuning> = passed
                    .iter()
                    .filter(|(_, m, _)| m.radio() == *role)
                    .map(|(_, _, what)| what.band())
                    .collect();
                if bands.is_empty() {
                    continue;
                }
                // The bands of the roles already on `s`: named for it, or picked for it.
                let on = |s: &SourceId| -> Vec<Tuning> {
                    let roles_on: Vec<&str> = role_map
                        .iter()
                        .filter(|(r, t)| r != role && t.as_ref() == Some(s))
                        .map(|(r, _)| *r)
                        .chain(role_source.iter().filter(|(_, t)| t == s).map(|(r, _)| *r))
                        .collect();
                    passed
                        .iter()
                        .filter(|(_, m, _)| roles_on.contains(&m.radio()))
                        .map(|(_, _, what)| what.band())
                        .collect()
                };
                match previous.as_ref().and_then(|i| i.radios.get(*role)) {
                    Some(s) if node.port(s).is_some() => s.clone(),
                    _ => match preferred_source(node, &prefer, &bands, on) {
                        Some(s) => s,
                        None => {
                            pick_source(node, role, bounding_of(bands), &role_map, &role_source)?
                        }
                    },
                }
            }
        };
        role_source.push((role, source));
    }
    let source_of = |role: &str| {
        role_source
            .iter()
            .find(|(r, _)| *r == role)
            .map(|(_, s)| s.clone())
            .expect("every chosen member's role is mapped")
    };
    // One instance per set: another mapping of a role it runs is refused.
    if let Some(inst) = &previous
        && role_source
            .iter()
            .any(|(role, s)| inst.radios.get(*role).is_some_and(|t| t != s))
    {
        return Err(other(format!(
            "set {set} runs on {}; set_stop it first",
            mapping_text(&inst.radios)
        )));
    }
    let mut checked: Vec<SetMember> = passed
        .into_iter()
        .map(|(index, m, what)| SetMember {
            index,
            id: m.id(),
            role: m.radio(),
            source: source_of(m.radio()),
            what,
            existing_job: None,
            plan_existing: Vec::new(),
            plan_left: Vec::new(),
            started_job: None,
            plan_started: Vec::new(),
        })
        .collect();
    // The sources in use (source-id order): those with a member left after the checks.
    // A source whose every member was refused is left out.
    let mut in_use: BTreeMap<SourceId, Vec<&str>> = BTreeMap::new();
    for c in &checked {
        let roles = in_use.entry(c.source.clone()).or_default();
        if !roles.contains(&c.role) {
            roles.push(c.role);
        }
    }
    // 2. Each source's bounding band against its ranges.
    for (source, roles) in &in_use {
        let band = bounding_of(
            checked
                .iter()
                .filter(|c| &c.source == source)
                .map(SetMember::band),
        );
        let port = node.port(source).expect("checked above");
        let max = port.capabilities().max_bandwidth_hz.value().0;
        if roles.len() > 1 && band.bandwidth_hz.0 > max {
            let (lo, hi) = band_edges(band.center_hz, band.bandwidth_hz);
            return Err(other(format!(
                "{} share source {}, which captures at most {max} Hz at once; their members span {lo}-{hi} Hz ({} Hz)",
                roles_text(roles),
                source.0,
                band.bandwidth_hz.0
            )));
        }
        checked_port(node, source, &band).map_err(|mut e| {
            if let OpError::OutOfRange { field, .. } = &mut e {
                *field = format!("radios.{}", roles[0]);
            }
            e
        })?;
    }

    // 3. The gates of every source in use, in source-id order, held to the end.
    let mut guards: Vec<(SourceId, tokio::sync::OwnedMutexGuard<()>)> = Vec::new();
    for source in in_use.keys() {
        guards.push((source.clone(), node.gate_guard(source).await));
    }
    // Each `replace` id must hold one of the sources in use.
    let mut replace_on: BTreeMap<SourceId, Vec<JobId>> = BTreeMap::new();
    for id in &replace {
        let holds = in_use
            .keys()
            .find(|s| node.lease_holders(s).iter().any(|(j, _)| j == id));
        match holds {
            Some(s) => replace_on.entry(s.clone()).or_default().push(id.clone()),
            None if !node.job_list().iter().any(|r| &r.id == id) => {
                return Err(unknown_job(node, id));
            }
            None => {
                return Err(other(format!(
                    "job {} does not hold any source of the request",
                    id.0
                )));
            }
        }
    }
    // 4. What already runs. A watch on a `watch` member's band is that member only
    // with the member's policy; with another it is the answer, before anything starts.
    for c in &mut checked {
        match &c.what {
            SetMemberStart::Job {
                kind,
                tuning,
                deviation,
                sideband,
                params,
                handler,
                options,
                ..
            } => {
                // The member's job runs the policy's handler: one on another is not
                // it. The check's resolution, carried: the map the duplicate check
                // compares is the one the launch runs.
                c.existing_job = node
                    .duplicate_of(
                        &c.source,
                        kind.name(),
                        *tuning,
                        (deviation.map(|d| d.0), *sideband),
                        handler.as_deref(),
                        options,
                    )
                    .filter(|j| !replace.contains(j));
                if *kind == JobKind::Watch
                    && let Some(j) = &c.existing_job
                {
                    let want = params.clone().unwrap_or_else(|| serde_json::json!({}));
                    let same = node
                        .job_list()
                        .into_iter()
                        .find(|r| &r.id == j)
                        .is_some_and(|r| node.watch_has_policy(&r.graph, &want));
                    if !same {
                        return Err(other(format!(
                            "watch {} holds this band with other policy; stop it or graph_put it",
                            j.0
                        )));
                    }
                }
            }
            SetMemberStart::Plan {
                pc,
                attach,
                options,
                ..
            } => {
                let (existing, left) =
                    plan_existing(node, pc, &c.source, &replace, attach, options);
                c.plan_existing = existing;
                c.plan_left = left;
            }
        }
    }
    // 5. Replacements, under the gates.
    for (source, ids) in &replace_on {
        if let Err(e) = node
            .replace_holders(source, ids, gate_of(&guards, source))
            .await
        {
            drop(guards);
            for (s, ids) in &replace_on {
                if let Some(port) = node.port(s) {
                    idle_after_replace(node, port.as_ref(), ids, &e).await;
                }
            }
            return Err(node_error(node, e));
        }
    }
    // After a refusal past this point: idle the sources whose holders were replaced.
    let idle_replaced = async |node: &Node| {
        for s in replace_on.keys() {
            if let Some(port) = node.port(s) {
                node.idle_if_unheld(port.as_ref()).await;
            }
        }
    };
    // 6. One decision per source with something to start, all before any tune.
    let mut want: BTreeMap<SourceId, Tuning> = BTreeMap::new();
    for source in in_use.keys() {
        let bands: Vec<Tuning> = checked
            .iter()
            .filter(|c| &c.source == source)
            .filter_map(SetMember::band_to_start)
            .collect();
        if !bands.is_empty() {
            want.insert(source.clone(), bounding_of(bands));
        }
    }
    for (source, band) in &want {
        let port = node.port(source).expect("checked above");
        if let Decision::Conflict {
            holders,
            current,
            options,
        } = node.decide(port.as_ref(), *band, gate_of(&guards, source))
        {
            let held: Vec<&str> = holders.iter().map(|j| j.0.as_str()).collect();
            let mut named = vec![format!(
                "{} ({}) is held by [{}]",
                roles_text(&in_use[source]),
                source.0,
                held.join(", ")
            )];
            named.extend(options);
            drop(guards);
            idle_replaced(node).await;
            return Err(OpError::Conflict {
                source: source.clone(),
                holders,
                current,
                options: named,
            });
        }
    }
    let mut holds = Vec::new();
    let mut granted: BTreeMap<SourceId, Tuning> = BTreeMap::new();
    let mut after: BTreeMap<SourceId, AfterGate> = BTreeMap::new();
    for (source, band) in &want {
        let port = node.port(source).expect("checked above");
        match node
            .hold_band(port.as_ref(), *band, gate_of(&guards, source))
            .await
        {
            Ok((hold, capture, tuned)) => {
                holds.push(hold);
                granted.insert(source.clone(), capture);
                if tuned {
                    after.insert(
                        source.clone(),
                        AfterGate::Relaunch {
                            source: source.clone(),
                            except: None,
                        },
                    );
                }
            }
            Err(e) => {
                // A tune the port refused reads as the source's failure, as `job_start`
                // words it; the sources already tuned stay tuned, nothing has started.
                let e = match e {
                    LeaseError::Port(p) => NodeError::SourcePort(source.clone(), p),
                    e => NodeError::Lease(e),
                };
                drop(holds);
                drop(guards);
                for (_, a) in after {
                    node.after_gate(a).await;
                }
                idle_replaced(node).await;
                return Err(node_error(node, e));
            }
        }
    }
    // 8 (begun before 7). The instance: the roles in use, then each job recorded and
    // written under the gates as soon as it starts, so a future dropped between two
    // starts leaves every started job to `set_stop`.
    let mut inst = previous.unwrap_or_else(|| crate::sets::SetInstance {
        format: crate::sets::SETS_INSTANCE_FORMAT,
        set: set.clone(),
        radios: BTreeMap::new(),
        since_ns: crate::node::now(),
        members: Vec::new(),
    });
    // A role is in use when a member of it is left after the checks (call 8).
    let role_in_use =
        |role: &str, source: &SourceId| in_use.get(source).is_some_and(|r| r.contains(&role));
    for (role, source) in &role_source {
        if role_in_use(role, source) {
            inst.radios.insert(role.to_string(), source.clone());
        }
    }
    let record = |inst: &mut crate::sets::SetInstance, member: &str, job: &JobId| {
        let i = match inst.members.iter().position(|m| m.id == member) {
            Some(i) => i,
            None => {
                inst.members.push(crate::sets::InstanceMember {
                    id: member.to_string(),
                    jobs: Vec::new(),
                });
                inst.members.len() - 1
            }
        };
        if !inst.members[i].jobs.contains(job) {
            inst.members[i].jobs.push(job.clone());
        }
    };
    // Written only once it names a job; a failed write is one warning.
    let keep = |inst: &crate::sets::SetInstance, warnings: &mut Vec<String>| {
        if inst.jobs().next().is_none() {
            return;
        }
        if let Err(e) = node.put_set_instance(inst.clone()) {
            let w = format!("the set's instance was not written: {e}");
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
    };
    // 7. The starts, source by source in the file's role order, each inside its capture.
    // A plan member starts channel by channel, so a narrow capture's bank counts every
    // channel the set starts on it first.
    for (source, capture) in &granted {
        let channels: usize = checked
            .iter()
            .filter(|c| &c.source == source)
            .filter(|c| matches!(c.what, SetMemberStart::Plan { .. }))
            .map(|c| c.plan_left.len())
            .sum();
        node.prepare_bank(source, *capture, channels);
    }
    for (role, _) in &file.radios {
        for c in checked.iter_mut().filter(|c| c.role == role.as_str()) {
            let Some(capture) = granted.get(&c.source).copied() else {
                continue;
            };
            let guard = gate_of(&guards, &c.source);
            let mut a = AfterGate::Nothing;
            match &c.what {
                SetMemberStart::Job {
                    kind,
                    tuning,
                    deviation,
                    sideband,
                    params,
                    audio_policy,
                    speech_level,
                    handler,
                    options,
                    options_given,
                } if c.existing_job.is_none() => {
                    let (r, after_start) = start_set_job(
                        node,
                        &node.modes(),
                        &c.source,
                        kind,
                        handler.as_deref(),
                        options,
                        *options_given,
                        *tuning,
                        (*deviation, *sideband, *audio_policy),
                        *speech_level,
                        params.as_ref(),
                        capture,
                        guard,
                    )
                    .await;
                    a = after_start;
                    match r {
                        Ok(job) => {
                            record(&mut inst, c.id, &job);
                            keep(&inst, &mut warnings);
                            c.started_job = Some(job);
                        }
                        Err(error) => refused.push(SetRefused {
                            member: c.id.to_string(),
                            channel: None,
                            error,
                        }),
                    }
                }
                SetMemberStart::Plan { pc, options, .. } => {
                    // Channel by channel, each recorded as it starts.
                    for &n in &c.plan_left {
                        let (started, no, after_start) = plan_start_channels(
                            node,
                            pc,
                            &c.source,
                            &[n],
                            capture,
                            guard,
                            options,
                            &modes,
                        )
                        .await;
                        a = merge_after(&c.source, a, after_start);
                        for s in started {
                            record(&mut inst, c.id, &s.job);
                            keep(&inst, &mut warnings);
                            c.plan_started.push(s);
                        }
                        refused.extend(no.into_iter().map(|r| SetRefused {
                            member: c.id.to_string(),
                            channel: Some(r.channel),
                            error: r.error,
                        }));
                    }
                }
                _ => {}
            }
            let merged = merge_after(
                &c.source,
                after.remove(&c.source).unwrap_or(AfterGate::Nothing),
                a,
            );
            after.insert(c.source.clone(), merged);
        }
    }
    keep(&inst, &mut warnings);
    drop(holds);
    drop(guards);
    for (_, a) in after {
        node.after_gate(a).await;
    }
    // A source whose holders were replaced and on which nothing started idles if
    // nobody holds it.
    for s in replace_on.keys() {
        let started_on = checked
            .iter()
            .any(|c| &c.source == s && (c.started_job.is_some() || !c.plan_started.is_empty()));
        if let (false, Some(port)) = (started_on, node.port(s)) {
            node.idle_if_unheld(port.as_ref()).await;
        }
    }
    // The attaches, which need no gate (an attached job holds no lease).
    let mut attached_any = false;
    for c in &mut checked {
        let SetMemberStart::Plan {
            pc,
            attach: Some(a),
            language,
            readiness,
            ..
        } = &c.what
        else {
            continue;
        };
        let w = plan_attach(
            node,
            pc,
            a,
            language,
            readiness,
            &mut c.plan_started,
            &mut c.plan_existing,
        )
        .await;
        warnings.extend(w.into_iter().map(|w| format!("members[{}]: {w}", c.index)));
        let ours: Vec<&JobId> = inst.jobs().collect();
        let mut add: Vec<JobId> = c
            .plan_started
            .iter()
            .filter_map(|s| s.attached.clone())
            .collect();
        add.extend(
            c.plan_existing
                .iter()
                .filter(|e| ours.contains(&&e.job))
                .filter_map(|e| e.attached.clone()),
        );
        for job in &add {
            record(&mut inst, c.id, job);
            attached_any = true;
        }
    }
    if attached_any {
        keep(&inst, &mut warnings);
    }
    // The answer, in the file's role order then member order.
    let mut result_radios = BTreeMap::new();
    for (role, source) in &role_source {
        if !role_in_use(role, source) {
            continue;
        }
        let capture = granted.get(source).copied().unwrap_or_else(|| {
            node.port(source)
                .and_then(|p| p.current())
                .unwrap_or_else(|| {
                    bounding_of(
                        checked
                            .iter()
                            .filter(|c| &c.source == source)
                            .map(SetMember::band),
                    )
                })
        });
        result_radios.insert(
            role.to_string(),
            SetRadio {
                source: source.clone(),
                capture,
            },
        );
    }
    let (mut started, mut existing) = (Vec::new(), Vec::new());
    for (role, _) in &file.radios {
        for c in checked.iter().filter(|c| c.role == role.as_str()) {
            if let (SetMemberStart::Job { tuning, .. }, Some(job)) = (&c.what, &c.existing_job) {
                existing.push(SetExisting {
                    member: c.id.to_string(),
                    channel: None,
                    center_hz: tuning.center_hz,
                    job: job.clone(),
                    attached: None,
                });
            }
            existing.extend(c.plan_existing.iter().map(|e| SetExisting {
                member: c.id.to_string(),
                channel: Some(e.channel),
                center_hz: e.center_hz,
                job: e.job.clone(),
                attached: e.attached.clone(),
            }));
            if let (SetMemberStart::Job { tuning, .. }, Some(job)) = (&c.what, &c.started_job) {
                started.push(SetStarted {
                    member: c.id.to_string(),
                    channel: None,
                    center_hz: tuning.center_hz,
                    job: job.clone(),
                    attached: None,
                    attach_error: None,
                });
            }
            started.extend(c.plan_started.iter().map(|s| SetStarted {
                member: c.id.to_string(),
                channel: Some(s.channel),
                center_hz: s.center_hz,
                job: s.job.clone(),
                attached: s.attached.clone(),
                attach_error: s.attach_error.clone(),
            }));
        }
    }
    Ok(OpResult::SetStart {
        set,
        radios: result_radios,
        started,
        existing,
        refused,
        warnings,
    })
}

/// `set_stop`: stop the instance's jobs that still run, those on a radio first, then
/// drop the instance (kept when a stop failed). A set that does not run stops nothing;
/// an id that is neither a set nor an instance is `unknown`.
async fn set_stop(node: &Node, set: String) -> Result<OpResult, OpError> {
    let _set_gate = node.set_gate().await;
    let Some(inst) = node.set_instances().remove(&set) else {
        let sets = node.sets();
        if sets.get(&set).is_none() {
            return Err(OpError::Unknown {
                field: "set".into(),
                value: set,
                known: sets.ids(),
            });
        }
        return Ok(OpResult::SetStopped {
            set,
            stopped: Vec::new(),
            ended: Vec::new(),
            failed: Vec::new(),
        });
    };
    let records = node.job_list();
    let (mut to_stop, mut ended) = (Vec::new(), Vec::new());
    for job in inst.jobs() {
        match records.iter().find(|r| &r.id == job) {
            Some(r) if !crate::node::job_ended(&r.state) => to_stop.push(r),
            _ => ended.push(job.clone()),
        }
    }
    // Jobs on a radio first: an attached job then usually ends with its input, and
    // stopping it again is a no-op.
    to_stop.sort_by_key(|r| r.input.is_some());
    let (mut stopped, mut failed) = (Vec::new(), Vec::new());
    for r in to_stop {
        match node.job_stop(&r.id).await {
            Ok(()) | Err(NodeError::UnknownJob(_)) => stopped.push(r.id.clone()),
            Err(e) => failed.push(JobStopFailed {
                job: r.id.clone(),
                error: node_error(node, e),
            }),
        }
    }
    if failed.is_empty()
        && let Err(e) = node.drop_set_instance(&set)
    {
        return Err(other(format!(
            "set {set}: the instance was not removed: {e}"
        )));
    }
    Ok(OpResult::SetStopped {
        set,
        stopped,
        ended,
        failed,
    })
}

/// The running job of `kind` attached to `job`, if any.
pub(crate) fn attached_to(node: &Node, job: &JobId, kind: &JobKind) -> Option<JobId> {
    node.job_list()
        .into_iter()
        .find(|r| {
            r.state == JobState::Running && r.input.as_ref() == Some(job) && r.kind == kind.name()
        })
        .map(|r| r.id)
}

/// `job_attach`'s tail: attach a job of `kind` to `job`'s audio stream, the
/// language and kind already checked.
pub(crate) async fn attach_one(
    node: &Node,
    kind: &JobKind,
    job: &JobId,
    language: &str,
    voice: Option<&str>,
) -> Result<JobId, OpError> {
    let Some(input) = node.job_list().into_iter().find(|r| &r.id == job) else {
        return Err(unknown_job(node, job));
    };
    let stream = node
        .job_voice_stream(job, voice)
        .map_err(|e| node_error(node, e))?;
    let to = AttachTo {
        voice,
        denoised: JobKind::graph_denoises(&input.graph),
        ..AttachTo::new(job, &stream)
    };
    let graph = kind.expand_attached(&to, language)?;
    node.job_attach(kind.name(), job, voice, graph)
        .await
        .map_err(|e| node_error(node, e))
}

/// `job_attach` of `packets` (its `language` unused): refuse a `stream`, an unknown job,
/// an attached job (its own `stream_in -> packet_capture` edge is a packet output, and a
/// capture of it would name the wrong job), a job with no packet stream or not running,
/// a job whose row cannot be read (see [`capture_row`]), a row with `access: restricted`
/// and a job a running `packets` job already captures; then attach `stream_in ->
/// packet_capture` to `job`'s packet stream, with its centre and row. The node's packets
/// gate is held from the checks to the launch, so two attaches to one job at once make
/// one capture and the other is refused as already captured. The input's source gate is
/// held too, as [`rider_attach`] holds it, so a retune or a graph_put restart cannot move
/// the input between the stream chosen and the capture recorded. Nothing is started on a
/// refusal.
pub(crate) async fn packets_attach(
    node: &Node,
    job: JobId,
    stream: Option<String>,
) -> Result<JobId, OpError> {
    if stream.is_some() {
        return Err(other(
            "packets reads the job's packet stream: pass stream null",
        ));
    }
    let _gate = node.attach_gate().await;
    let Some(input) = node.job_list().into_iter().find(|r| r.id == job) else {
        return Err(unknown_job(node, &job));
    };
    // The input's source gate, held as `rider_attach` holds it: a retune or a graph_put
    // restart holds it from before it stops the run and collects the jobs attached to it
    // (`Inner::hold_attached`) until it has relaunched them. Holding it here makes
    // choosing the input's packet stream and recording the capture one step: the restart
    // either sees the capture and relaunches it, or has moved the input and the capture
    // reads the stream it left. The record is read again under the gate, so a restart
    // that finished first is seen.
    let _source = node.gate_guard(&input.source).await;
    let Some(input) = node.job_list().into_iter().find(|r| r.id == job) else {
        return Err(unknown_job(node, &job));
    };
    if let Some(of) = &input.input {
        return Err(other(format!(
            "packets: job {} is an attached job: attach to its input {}",
            job.0, of.0
        )));
    }
    let packets = node
        .job_packet_stream(&job)
        .map_err(|e| node_error(node, e))?;
    let modes = node.modes();
    let row = capture_row(&input.kind, &modes).map_err(other)?;
    if let Some(by) = attached_to(node, &job, &JobKind::Packets) {
        return Err(other(format!(
            "job {} is already captured by {}",
            job.0, by.0
        )));
    }
    let handler = capture_handler(input.handler.as_deref(), row);
    let to = AttachTo {
        center_hz: input.tuning.center_hz,
        mode: row.map(|r| r.id.0.as_str()),
        access: row.and_then(|r| r.access),
        content: row.and_then(|r| r.content),
        handler: handler.as_deref(),
        ..AttachTo::new(&job, &packets)
    };
    let graph = JobKind::Packets.expand_attached(&to, ATTACH_LANGUAGE_DEFAULT)?;
    node.job_attach(JobKind::Packets.name(), &job, None, graph)
        .await
        .map_err(|e| node_error(node, e))
}

/// The row `kind` expands from when that row rides with a demodulator (its `rides` is
/// set), whatever its state; `None` for a kind of no row, an unknown row and a row that
/// does not ride.
pub(crate) fn rider_row<'a>(modes: &'a ModeRegistry, kind: &JobKind) -> Option<&'a LoadedMode> {
    kind.loaded_mode(modes)
        .ok()
        .flatten()
        .filter(|m| m.row.rides.is_some())
}

/// The index in `graph.edges` of its root channel edge: the first edge of kind `iq`
/// leaving a `channel` node no edge enters. A demodulator's is the stream a rider reads;
/// a rider row's own graph has exactly one ([`crate::modes`] validates `rides`).
pub(crate) fn root_channel_edge(graph: &Graph) -> Option<usize> {
    graph.edges.iter().position(|e| {
        e.kind == StreamKind::Iq
            && graph.nodes.iter().any(|n| {
                n.id == e.from && n.kind == "channel" && !graph.edges.iter().any(|i| i.to == n.id)
            })
    })
}

/// The root `channel` node of `graph` ([`root_channel_edge`]'s source).
fn root_channel_node(graph: &Graph) -> Option<&GraphNode> {
    let e = &graph.edges[root_channel_edge(graph)?];
    graph.nodes.iter().find(|n| n.id == e.from)
}

/// The stream a riding row reads (`rides.stream`); `iq` for a row that does not ride.
pub(crate) fn ride_stream(m: &LoadedMode) -> RideStream {
    m.row
        .rides
        .as_ref()
        .map(|r| r.stream)
        .unwrap_or(RideStream::Iq)
}

/// Whether `m`'s row rides a job's packets rather than its channel IQ.
pub(crate) fn rides_packets(m: &LoadedMode) -> bool {
    ride_stream(m) == RideStream::Packet
}

/// Why the rider row `m` cannot ride on the job `input` now, as every ride refuses it:
/// the row is not ready (`mode <rider> is <state>: <reason>`).
fn rider_ready(m: &LoadedMode, input: &JobRecord) -> Result<(), String> {
    let name = &m.row.id.0;
    if m.state != ModeState::Ready {
        let state = match m.state {
            ModeState::Broken => "broken",
            _ => "unavailable",
        };
        return Err(format!(
            "{name} cannot ride on job {}: mode {name} is {state}: {}",
            input.id.0,
            m.reason.as_deref().unwrap_or_default()
        ));
    }
    Ok(())
}

/// Why the packet rider row `m` cannot ride on the job `input` now, `<rider> cannot ride
/// on job <id>: <why>`: [`rider_ready`]'s refusal, the job's kind is not one its
/// `rides.with` names (`it rides with <modes>, and the job runs <kind>`), or the job's
/// row is restricted, refused as a `packets` capture is ([`capture_row`], whose sentence
/// stands as it is). The job's handler giving packets is the job's packet stream, which
/// only the node knows ([`no_packets_refusal`]).
pub(crate) fn packet_rider_check(
    m: &LoadedMode,
    modes: &ModeRegistry,
    input: &JobRecord,
) -> Result<(), String> {
    let name = &m.row.id.0;
    let refuse = |why: String| format!("{name} cannot ride on job {}: {why}", input.id.0);
    rider_ready(m, input)?;
    let with = m
        .row
        .rides
        .as_ref()
        .map(|r| r.with.as_slice())
        .unwrap_or_default();
    if !with.contains(&input.kind) {
        return Err(refuse(format!(
            "it rides with {}, and the job runs {}",
            with.join(", "),
            input.kind
        )));
    }
    capture_row(&input.kind, modes).map(|_| ())
}

/// The graph of the packet rider row `m` reading the packets `stream` of the job
/// `input`: `stream_in {"job", "kind": "packet", "stream"} -> packet_rider {"parser"}`,
/// joined by a `packet` edge, the row's `packets` decoder naming the parser. Refused with
/// no `stream` (the job gives no packets now) as `it has no packet stream now`. The
/// attach builds it, and so does each launch of the rider after its input's retune or a
/// handler change (`point_attached`), on the input's packet stream then.
pub(crate) fn packet_rider_graph(
    m: &LoadedMode,
    input: &JobRecord,
    stream: Option<&StreamId>,
) -> Result<Graph, String> {
    let name = &m.row.id.0;
    let refuse = |why: String| format!("{name} cannot ride on job {}: {why}", input.id.0);
    let parser = match &m.row.decoder {
        Some(Decoder::Packets(b)) => b.parser.clone(),
        _ => return Err(refuse("its decoder is not a packets parser".into())),
    };
    let stream = stream.ok_or_else(|| refuse("it has no packet stream now".into()))?;
    let input_node = GraphNode {
        id: NodeId::new(),
        kind: crate::stream_in::STREAM_IN_KIND.into(),
        params: serde_json::json!({
            "job": input.id.0,
            "kind": StreamKind::Packet,
            "stream": stream.0,
        }),
    };
    let rider_node = GraphNode {
        id: NodeId::new(),
        kind: crate::ops::PACKET_RIDER_KIND.into(),
        params: serde_json::json!({ "parser": parser }),
    };
    Ok(Graph {
        id: GraphId::new(),
        edges: vec![Edge {
            from: input_node.id.clone(),
            to: rider_node.id.clone(),
            kind: StreamKind::Packet,
        }],
        nodes: vec![input_node, rider_node],
    })
}

/// The refusal of a rider whose parent job's handler gives no packets: `job <id> runs
/// handler <h>, which gives no packets`, naming the handler the job runs now (its
/// record's, else its row's own).
pub(crate) fn no_packets_refusal(modes: &ModeRegistry, input: &JobRecord) -> String {
    let row = JobKind::from_name(&input.kind).and_then(|k| k.mode_row(modes).ok().flatten());
    let handler = capture_handler(input.handler.as_deref(), row).unwrap_or_default();
    format!(
        "job {} runs handler {handler}, which gives no packets",
        input.id.0
    )
}

/// Why the rider row `m` cannot ride on the job `input`'s channel now, `<rider> cannot
/// ride on job <id>: <why>`: [`rider_ready`]'s refusal, the job's kind is not a
/// demodulator its `rides.with` names (`it rides with <kinds>, and the job runs <kind>`,
/// a variant row of a named built-in included), or the job's band is under the row's
/// `min_hz` (`it needs a band of at least <min> Hz, and the job's is <bw> Hz`), its
/// graph has no root channel node (`its graph has no root channel node`) or that node no
/// output rate (`its root channel node gives no out_rate_hz`). Else the output rate of
/// the job's root channel, which the rider's graph is expanded at.
fn rider_check(m: &LoadedMode, modes: &ModeRegistry, input: &JobRecord) -> Result<u64, String> {
    let name = &m.row.id.0;
    let refuse = |why: String| format!("{name} cannot ride on job {}: {why}", input.id.0);
    rider_ready(m, input)?;
    let with = m
        .row
        .rides
        .as_ref()
        .map(|r| r.with.as_slice())
        .unwrap_or_default();
    let runs = JobKind::from_name(&input.kind)
        .and_then(|k| k.demod(modes))
        .map(|(builtin, _)| builtin);
    if !runs.is_some_and(|b| with.iter().any(|w| w == b)) {
        return Err(refuse(format!(
            "it rides with {}, and the job runs {}",
            with.join(", "),
            input.kind
        )));
    }
    let bw = input.tuning.bandwidth_hz.0;
    if !m.row.band.fits(bw) {
        let min = m.row.band.min_hz.unwrap_or(m.row.band.bandwidth_hz);
        return Err(refuse(format!(
            "it needs a band of at least {min} Hz, and the job's is {bw} Hz"
        )));
    }
    let root = root_channel_node(&input.graph)
        .ok_or_else(|| refuse("its graph has no root channel node".into()))?;
    root.params
        .get("out_rate_hz")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| refuse("its root channel node gives no out_rate_hz".into()))
}

/// The graph of the rider row `m` riding on the job `input`'s channel IQ (a row whose
/// `rides.stream` is `iq`; [`packet_rider_graph`] is the packet one) reading `stream`:
/// the row's own in-process graph (its own handler; a handler file's program
/// never rides) at the job's band and its channel's output rate, its root `channel`
/// node replaced, under the same id, by `stream_in {"job", "kind": "iq", "stream"}`. So
/// the rider reads the IQ the demodulator's channel already cuts, and no second channel
/// filters the capture. Refused as [`rider_check`] refuses it, and with no `stream` (the
/// job's channel is between runs) as `it has no channel stream now`. The attach builds it, and
/// so does each launch of the rider (`point_attached`: a relaunch after its input's
/// retune or capture change, a resume), at the input's band and rate then.
pub(crate) fn rider_graph(
    m: &LoadedMode,
    modes: &ModeRegistry,
    input: &JobRecord,
    stream: Option<&StreamId>,
) -> Result<Graph, String> {
    let out = rider_check(m, modes, input)?;
    let name = &m.row.id.0;
    let refuse = |why: String| format!("{name} cannot ride on job {}: {why}", input.id.0);
    let stream = stream.ok_or_else(|| refuse("it has no channel stream now".into()))?;
    let h = m
        .handler(None)
        .filter(|h| h.in_process)
        .ok_or_else(|| refuse("its own handler is not an in-process graph".into()))?;
    let mut graph = template::expand(
        &m.row,
        &h,
        None,
        input.tuning,
        out,
        AudioPolicy::default(),
        None,
        None,
    )
    .map_err(|e| refuse(e.to_string()))?;
    let root = root_channel_node(&graph)
        .map(|n| n.id.clone())
        .ok_or_else(|| refuse("its graph has no root channel node".into()))?;
    let n = graph
        .nodes
        .iter_mut()
        .find(|n| n.id == root)
        .expect("the root found above");
    n.kind = crate::stream_in::STREAM_IN_KIND.into();
    n.params = serde_json::json!({
        "job": input.id.0,
        "kind": StreamKind::Iq,
        "stream": stream.0,
    });
    Ok(graph)
}

/// `job_attach` of a rider: the row of `rider` (one that `rides`, [`rider_row`]) attached
/// to the running job `job`. A row riding channel IQ (`rides.stream: iq`) reads the
/// stream that leaves the job's root `channel` node ([`rider_graph`]); a row riding
/// packets (`stream: packet`) reads the job's packet stream ([`packet_rider_graph`]), and
/// is refused when the handler the job runs gives no packets
/// ([`no_packets_refusal`]) or the job's row is restricted. Its record: kind the row's
/// id, `input` the job, its handler the row's own. It holds no lease and never stops,
/// retunes or replaces its input: it follows it (relaunched under its id on the new
/// stream after a retune or a capture change, `stopped` with its stop) as any attached
/// job does. Refused, nothing started: an unknown job, [`rider_check`]'s or
/// [`packet_rider_check`]'s refusals, a job a running job of the row already rides
/// (`<rider> cannot ride on job <id>: <rider> job <other> already rides on it`), a job
/// not running and one whose stream is between runs ([`rider_graph`],
/// [`packet_rider_graph`]). The attach gate is held from the checks to the launch, so two
/// attaches of one row to one job at once make one rider; the input's source gate is held
/// too, so a retune cannot move the input between the stream chosen and the rider
/// recorded (a retune either relaunches the rider or the rider reads the stream it left).
/// The page's start of a choice, a `choose` with `start` and a watch call this for each of
/// a `ChoiceJob`'s `attach` rows (plan 49.3).
pub(crate) async fn rider_attach(
    node: &Node,
    rider: &JobKind,
    job: &JobId,
) -> Result<JobId, OpError> {
    let _gate = node.attach_gate().await;
    let Some(input) = node.job_list().into_iter().find(|r| &r.id == job) else {
        return Err(unknown_job(node, job));
    };
    // The input's source gate, which a retune holds from before it stops the run and
    // collects the jobs attached to it (`Inner::hold_attached`) until it has relaunched
    // them. Holding it here makes choosing the input's stream and recording the rider one
    // step: a retune either sees the rider and relaunches it, or has moved the input and
    // the rider reads the stream it left. The record is read again under the gate, so a
    // retune that finished first is seen.
    let _source = node.gate_guard(&input.source).await;
    let Some(input) = node.job_list().into_iter().find(|r| &r.id == job) else {
        return Err(unknown_job(node, job));
    };
    let modes = node.modes();
    let Some(m) = rider_row(&modes, rider) else {
        return Err(other(format!("{} is not attachable", rider.name())));
    };
    let packets = rides_packets(m);
    match packets {
        true => packet_rider_check(m, &modes, &input).map_err(other)?,
        false => {
            rider_check(m, &modes, &input).map_err(other)?;
        }
    }
    if let Some(by) = attached_to(node, job, rider) {
        let name = rider.name();
        return Err(other(format!(
            "{name} cannot ride on job {}: {name} job {} already rides on it",
            job.0, by.0
        )));
    }
    let stream = match packets {
        true => match node.job_packet_stream(job) {
            Ok(s) => Some(s),
            Err(NodeError::NoPacketStream(_, _)) => {
                return Err(other(no_packets_refusal(&modes, &input)));
            }
            Err(e) => return Err(node_error(node, e)),
        },
        false => match node.job_channel_stream(job) {
            Ok(s) => Some(s),
            Err(NodeError::NoChannelStream(_)) => None,
            Err(e) => return Err(node_error(node, e)),
        },
    };
    let graph = match packets {
        true => packet_rider_graph(m, &input, stream.as_ref()),
        false => rider_graph(m, &modes, &input, stream.as_ref()),
    }
    .map_err(other)?;
    let handler = crate::modes::handler_file::own_handler_id(&m.row);
    node.job_attach_handled(rider.name(), job, None, Some(handler), graph)
        .await
        .map_err(|e| node_error(node, e))
}

/// The handler of `row`'s mode a graph is expanded for, `handler` (`None`: the row's
/// own), and its program block (`None` in process): `unknown` on `handler` naming the
/// mode's handlers when it has none of that id, `other("<mode>: handler <id> is <state>:
/// <reason>")` when it cannot run.
pub(crate) fn mode_handler(
    modes: &ModeRegistry,
    row: &ModeRow,
    handler: Option<&str>,
) -> Result<
    (
        crate::modes::ModeHandler,
        Option<crate::modes::ProgramBlock>,
    ),
    OpError,
> {
    let mode = &row.id.0;
    let m = modes
        .get(mode)
        .ok_or_else(|| other(format!("unknown mode {mode}")))?;
    // A row with no decoder of its own run by its own (`None`) gets the stand-in, refused
    // below as not ready.
    let h = m.handler(handler).ok_or_else(|| OpError::Unknown {
        field: "handler".into(),
        value: handler.unwrap_or_default().to_string(),
        known: m.listed_handlers().map(|h| h.id.clone()).collect(),
    })?;
    if let Some(why) = crate::modes::policy::unready(&h) {
        return Err(other(format!("{mode}: {why}")));
    }
    let block = match h.in_process {
        true => None,
        false => modes.program_block(mode, &h.id),
    };
    Ok((h, block))
}

/// The graph's `external_decode` node given the start's resolved `options`, so the
/// stage runs the row's program with them. Called at every expansion the start makes
/// ([`reconcile_rate`] re-expands under the same lease), never for a graph with none.
pub(crate) fn inject_options(graph: &mut Graph, options: &BTreeMap<String, serde_json::Value>) {
    if options.is_empty() {
        return;
    }
    for n in graph
        .nodes
        .iter_mut()
        .filter(|n| n.kind == "external_decode")
    {
        n.params["options"] = serde_json::to_value(options).unwrap_or_default();
    }
}

/// The `external_decode` nodes of a graph: their `options` params are resolved against
/// the handler each node names (its row's own when it names none), the same way a
/// `job_start`'s are — an option the row does not declare is refused naming it, a
/// value it does not take is refused naming what it takes — and the resolved map
/// (every declared option's default filled in, whole numbers as their integers) is
/// written back into the node's params, the form the stage runs. One call at every
/// route that stores or launches a whole graph, so no escaped node runs what a
/// `job_start` never checked.
pub(crate) fn check_external_options(
    graph: &mut Graph,
    modes: &ModeRegistry,
) -> Result<(), OpError> {
    for n in graph
        .nodes
        .iter_mut()
        .filter(|n| n.kind == "external_decode")
    {
        let mode = n
            .params
            .get("mode")
            .and_then(|m| m.as_str())
            .unwrap_or_default()
            .to_string();
        let handler = n
            .params
            .get("handler")
            .and_then(|h| h.as_str().map(String::from));
        let kind = JobKind::Mode(ModeId(mode));
        // A decoder whose row cannot be read now — say a `modes reload` removed it, or
        // a broken row's — keeps its stored `options` as they are: the record's own are
        // already resolved (nothing is left to resolve for one that declares none), and
        // the stage itself fails the job naming the row (`unknown mode <id>`), as it did
        // before options, rather than the launch refusing the restart.
        if kind.mode_row(modes).is_err() {
            continue;
        }
        let asked: BTreeMap<String, serde_json::Value> = match n.params.get("options") {
            // Absent: the row's own defaults, filled in below (a graph an older node
            // stored whole, or one a hand named no option on).
            None => BTreeMap::new(),
            Some(asked) => {
                let Some(asked) = asked.as_object() else {
                    return Err(other(format!(
                        "graph node {}: options takes an object",
                        n.id.0
                    )));
                };
                asked.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
        };
        let resolved = check_options(&kind, handler.as_deref(), modes, &asked)?;
        let had_options = n.params.get("options").is_some_and(|o| !o.is_null());
        if !resolved.is_empty() || had_options {
            n.params["options"] = serde_json::to_value(resolved).unwrap_or_default();
        }
    }
    Ok(())
}

/// The handler a capture of a job records: its record's, else (a record from before
/// handlers, which runs the row's own) the own handler of `row`, the job's row; `None` for
/// a job of no row.
pub(crate) fn capture_handler(handler: Option<&str>, row: Option<&ModeRow>) -> Option<String> {
    handler.map(String::from).or_else(|| {
        // A row with no decoder of its own has no own handler to record (its jobs always
        // name theirs).
        row.filter(|r| r.decoder.is_some())
            .map(crate::modes::handler_file::own_handler_id)
    })
}

/// The mode row a running job of `kind` expands from, whose id and `access` its capture
/// records: `None` for a kind of no row (the built-in demodulators, `measure`, a
/// `graph_start` job). A kind that names a row which cannot be read now (gone from the
/// operator's directory, broken or unavailable after a modes reload) is refused, `packets:
/// <kind> has no readable mode row: its access cannot be checked`: a capture never goes
/// ahead without knowing whether its row is restricted. A row with `access: restricted`
/// is refused, `packets: <row> is restricted: its capture waits on access control`. The
/// attach checks it, and so does each launch of a `packets` job (a relaunch after its
/// input's retune, a graph put or a heal: [`crate::node`]'s `point_attached`), so a row
/// edited to restricted or made unreadable since the attach stops the capture.
pub(crate) fn capture_row<'a>(
    kind: &str,
    modes: &'a ModeRegistry,
) -> Result<Option<&'a ModeRow>, String> {
    let Some(k) = JobKind::from_name(kind).filter(|k| !k.leaseless_name()) else {
        return Ok(None);
    };
    let row = k.mode_row(modes).map_err(|_| {
        format!("packets: {kind} has no readable mode row: its access cannot be checked")
    })?;
    if let Some(r) = row
        && r.access == Some(Access::Restricted)
    {
        return Err(format!(
            "packets: {} is restricted: its capture waits on access control",
            r.id.0
        ));
    }
    Ok(row)
}

/// `packets_delete`: an unknown id is `unknown` with the store's ids; one being written
/// is refused naming the `packets` job writing it (else the decoder job it records).
fn packets_delete(node: &Node, capture: &str) -> Result<OpResult, OpError> {
    let store = node.packets();
    match store.delete(capture) {
        Ok(_) => Ok(OpResult::Ok),
        Err(crate::packets::PacketStoreError::Unknown(_)) => Err(OpError::Unknown {
            field: "capture".into(),
            value: capture.into(),
            known: store.list().into_iter().map(|r| r.id).collect(),
        }),
        Err(crate::packets::PacketStoreError::Writing { id, job }) => {
            let by = attached_to(node, &job, &JobKind::Packets).unwrap_or(job);
            Err(other(format!(
                "capture {id} is being written by job {}: stop the packets job first",
                by.0
            )))
        }
        Err(
            e @ (crate::packets::PacketStoreError::Io(_)
            | crate::packets::PacketStoreError::ReadOnly),
        ) => Err(other(format!("capture {capture}: {e}"))),
    }
}

/// `artefacts_delete`: remove the artefact and its file. An unknown id is `unknown`
/// (`field: "artefact"`, `known` the store's ids); a store a served node owns answers
/// `ReadOnly` for a one-shot beside it (`other`, `the artefact store is read-only`).
fn artefacts_delete(node: &Node, artefact: &str) -> Result<OpResult, OpError> {
    let store = node.artefacts();
    match store.delete(artefact) {
        Ok(_) => Ok(OpResult::Ok),
        Err(crate::artefacts::ArtefactError::Unknown(_)) => Err(OpError::Unknown {
            field: "artefact".into(),
            value: artefact.into(),
            known: store.list().into_iter().map(|r| r.id).collect(),
        }),
        Err(e @ crate::artefacts::ArtefactError::ReadOnly) => {
            Err(other(format!("artefact {artefact}: {e}")))
        }
        Err(
            e @ (crate::artefacts::ArtefactError::Io(_) | crate::artefacts::ArtefactError::File(_)),
        ) => Err(other(format!("{artefact}: {e}"))),
        Err(
            e @ (crate::artefacts::ArtefactError::Restricted
            | crate::artefacts::ArtefactError::Budget(_, _)),
        ) => Err(other(e.to_string())),
    }
}

/// `job_retune`: refuse what cannot be retuned (an attached job, an operator's graph, a
/// kind the node does not expand or that is not retunable, a job that is not running, a
/// `replace` naming the job itself), check the band against the source's ranges and the
/// kind's row, then move the job's lease and relaunch it under its id.
async fn job_retune(
    node: &Node,
    job: JobId,
    center_hz: Hz,
    bandwidth_hz: Hz,
    bin_hz: Option<u64>,
    replace: Vec<JobId>,
) -> Result<OpResult, OpError> {
    let Some(rec) = node.job_list().into_iter().find(|r| r.id == job) else {
        return Err(unknown_job(node, &job));
    };
    if let Some(e) = owned_refusal(node, &job, false) {
        return Err(e);
    }
    if rec.kind == JobKind::Scan.name() {
        return scan_retune(node, rec, center_hz, bandwidth_hz, bin_hz, replace).await;
    }
    if bin_hz.is_some() {
        return Err(other(format!(
            "bin_hz applies only to a scan its source sweeps for itself; pass null (kind is {})",
            rec.kind
        )));
    }
    // Before the operator's-graph test: a mute's `graph_put` sets that flag on a mix.
    if rec.kind == JobKind::Mix.name() {
        return Err(other("mix is not retunable"));
    }
    if rec.leaseless() {
        return Err(other(format!(
            "{} has no band: it runs on no radio",
            rec.kind
        )));
    }
    if let Some(input) = &rec.input {
        return Err(other(format!(
            "{} is attached to job {}: retune that job",
            rec.kind, input.0
        )));
    }
    if rec.operator_graph {
        return Err(other(format!(
            "job {} runs an operator graph (graph_put): put a new graph or start a new job",
            job.0
        )));
    }
    let Some(kind) = node.expandable_kind(&rec.kind) else {
        return Err(other(format!(
            "{} is not a kind the node expands: start a new job",
            rec.kind
        )));
    };
    if !kind.retunable() {
        return Err(other(format!("{} is not retunable", kind.name())));
    }
    if rec.state != JobState::Running {
        let state = serde_json::to_value(&rec.state).unwrap_or_default();
        let status = state["status"].as_str().unwrap_or_default();
        return Err(other(format!("job {} is {status}", job.0)));
    }
    if replace.contains(&job) {
        return Err(other(format!("job {} cannot replace itself", job.0)));
    }
    // A Send to group moves as one: the members running beside the job (itself
    // included), never stopped by its retune.
    let members = match &rec.group {
        Some(g) => node.group_members(g),
        None => Vec::new(),
    };
    if let Some(m) = members.iter().find(|m| replace.contains(&m.id)) {
        return Err(other(group_replace_refusal(&m.id)));
    }
    if let Some(m) = members.iter().find(|m| m.id != job && m.operator_graph) {
        return Err(other(format!(
            "job {}, a member of the retuned job's group, runs an operator graph \
             (graph_put): stop it, or put a new graph",
            m.id.0
        )));
    }
    let want = Tuning {
        center_hz,
        bandwidth_hz,
    };
    let port = checked_port(node, &rec.source, &want)?;
    // The row's own width rules (a program row's `min_hz`, and an `ssb` demodulator's
    // twice-its-audio band), before the gate: the expansion would refuse them only
    // after the lease moved and the radio tuned. The program is the job's handler's,
    // and each group member's handler's.
    let modes = node.modes();
    if let Some(row) = kind.mode_row(&modes)? {
        let max = port.capabilities().max_bandwidth_hz.value().0;
        let handlers = std::iter::once(&rec).chain(members.iter().filter(|m| m.id != job));
        for r in handlers {
            let block = r
                .handler
                .as_deref()
                .and_then(|h| modes.program_block(&row.id.0, h));
            template::check_band(row, block.as_ref(), want, max)?;
            template::check_sideband_band(row, block.as_ref(), want.bandwidth_hz.0)?;
        }
    }
    match node.job_retune(&job, &kind, want, &replace).await {
        Ok(()) => Ok(OpResult::Job(job)),
        Err(e) => {
            idle_after_replace(node, port.as_ref(), &replace, &e).await;
            Err(node_error(node, e))
        }
    }
}

/// `job_retune`'s refusal of a `replace` naming `member`, a member of the retuned job's
/// Send to group: a group retune moves it with the job.
pub(crate) fn group_replace_refusal(member: &JobId) -> String {
    format!(
        "replace names job {}, a member of the retuned job's group",
        member.0
    )
}

/// `job_retune` of a `scan`: a scan its source sweeps for itself (its context's
/// `scan.method` `source`) is re-aimed ([`Node::retune_self_sweep`]); a stepped one is
/// `scan is not retunable`, as before. Checked in order: the method, the state (`job
/// <id> is <status>`), `bin_hz` (1..=`SCAN_BIN_MAX_HZ`, `out_of_range`), a non-empty
/// `replace` ([`SCAN_REPLACE_STEPPED`]), a band of at least 1 Hz and the source's
/// `sweep` holding it ([`scan_retune_refusal`]), all before the gate.
async fn scan_retune(
    node: &Node,
    rec: JobRecord,
    center_hz: Hz,
    bandwidth_hz: Hz,
    bin_hz: Option<u64>,
    replace: Vec<JobId>,
) -> Result<OpResult, OpError> {
    let source_scan = rec.context.pointer("/scan/method").and_then(|m| m.as_str())
        == Some(ScanMethod::Source.name());
    if !source_scan {
        return Err(other(format!("{} is not retunable", rec.kind)));
    }
    if rec.state != JobState::Running {
        let state = serde_json::to_value(&rec.state).unwrap_or_default();
        let status = state["status"].as_str().unwrap_or_default();
        return Err(other(format!("job {} is {status}", rec.id.0)));
    }
    if let Some(b) = bin_hz {
        range("bin_hz", b, 1, SCAN_BIN_MAX_HZ)?;
    }
    if !replace.is_empty() {
        return Err(other(SCAN_REPLACE_STEPPED));
    }
    let want = Tuning {
        center_hz,
        bandwidth_hz,
    };
    let port = node
        .port(&rec.source)
        .ok_or_else(|| unknown_source(node, &rec.source))?;
    range("bandwidth_hz", bandwidth_hz.0, 1, u64::MAX)?;
    if let Some(why) = scan_retune_refusal(&rec.source, port.capabilities(), want) {
        return Err(other(why));
    }
    node.retune_self_sweep(&rec.id, want, bin_hz)
        .await
        .map(|()| OpResult::Job(rec.id.clone()))
        .map_err(|e| node_error(node, e))
}

/// Why a scan that runs as its source's own sweep cannot be re-aimed at `span`: the
/// source's `sweep` does not hold it (`source <id> does not sweep <lo>-<hi> Hz for
/// itself: its sweep holds <min>-<max> Hz`, or `... it does not sweep for itself`
/// when it has none now); `None` when it does.
pub(crate) fn scan_retune_refusal(
    source: &SourceId,
    caps: &Capabilities,
    span: Tuning,
) -> Option<String> {
    let why = scan_sweep_refusal(source, caps, span)?;
    Some(match &caps.sweep {
        Some(s) => format!("{why}: its sweep holds {}-{} Hz", s.min_hz.0, s.max_hz.0),
        None => format!("{why}: it does not sweep for itself"),
    })
}

/// The ring's sample rate and centre and the selection's samples, once the
/// selection's band is checked to lie within the ring's band.
fn ring_samples(node: &Node, sel: &Selection) -> Result<(Hz, Hz, Vec<Complex<f32>>), OpError> {
    if node.port(&sel.source).is_none() {
        return Err(unknown_source(node, &sel.source));
    }
    let (start_ns, end_ns) = (sel.span.start_ns, sel.span.end_ns);
    if end_ns.0 <= start_ns.0 {
        // Reported even before the ring has data, as the ring itself would.
        return Err(OpError::Ring {
            detail: RingError::BadSpan { start_ns, end_ns },
        });
    }
    let empty = || OpError::Ring {
        detail: RingError::Empty,
    };
    let ring = node.ring(&sel.source).ok_or_else(empty)?;
    let r = ring.read().unwrap();
    let (rate, center) = (r.sample_rate_hz(), r.center_hz().ok_or_else(empty)?);
    check_band(sel, center, rate)?;
    let samples = r
        .read(sel.span.clone())
        .map_err(|detail| OpError::Ring { detail })?;
    Ok((rate, center, samples))
}

/// `[center - bw/2, center + bw/2]` of the selection must lie within the
/// ring's `[center - rate/2, center + rate/2]`, with a bandwidth of at least 1 Hz.
fn check_band(sel: &Selection, center: Hz, rate: Hz) -> Result<(), OpError> {
    range("selection.bandwidth_hz", sel.bandwidth_hz.0, 1, rate.0)?;
    let (half, ring_half) = (sel.bandwidth_hz.0 / 2, rate.0 / 2);
    range(
        "selection.center_hz",
        sel.center_hz.0,
        center.0.saturating_sub(ring_half).saturating_add(half),
        center.0.saturating_add(ring_half).saturating_sub(half),
    )
}

/// `[lo, hi)` in Hz of a band, the low edge clamped at 0.
fn band_edges(center: Hz, bandwidth: Hz) -> (u64, u64) {
    let half = bandwidth.0 / 2;
    (
        center.0.saturating_sub(half),
        center.0.saturating_add(bandwidth.0 - half),
    )
}

/// `capture_show`: the record `id` and its `.sigmf-meta` as JSON.
fn capture_show(node: &Node, id: &str) -> Result<OpResult, OpError> {
    let record = capture_record(node, id)?;
    let meta = std::fs::read(&record.meta_path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| other(format!("capture {id}: {e}")))?;
    Ok(OpResult::Capture { record, meta })
}

/// The store's record `id`, else an `unknown` error naming `capture` and the known ids.
fn capture_record(node: &Node, id: &str) -> Result<crate::bursts::CaptureRecord, OpError> {
    let store = node.bursts();
    store.get(id).ok_or_else(|| OpError::Unknown {
        field: "capture".into(),
        value: id.into(),
        known: store.list().into_iter().map(|r| r.id).collect(),
    })
}

/// `capture_classify`: the classifiers over the capture's samples in the record's band, with the
/// allocations the record kept. A row proved on the band supersedes the accepted
/// signatures it overlaps.
async fn capture_classify(node: &Node, id: &str) -> Result<OpResult, OpError> {
    let rec = capture_record(node, id)?;
    let Classification {
        labels,
        tried,
        allocations,
        origins,
        register,
        measurement,
    } = node.classify_capture_scored(&rec).await.map_err(other)?;
    let band = Tuning {
        center_hz: rec.center_hz,
        bandwidth_hz: rec.bandwidth_hz,
    };
    node.supersede_proved(&tried, band);
    Ok(OpResult::Classification {
        labels,
        tried,
        allocations,
        origins,
        register: register.map(Box::new),
        features: measurement.map(|m| Box::new(m.features)),
        choice: None,
    })
}

/// The classifiers `set` over the capture `rec`'s samples, whole band, with the
/// allocations the record kept: `capture_classify`, and a hand `capture` job's
/// end-of-run classify of its first window.
pub(crate) async fn classify_capture(
    set: &crate::classify::ClassifierSet,
    rec: &crate::bursts::CaptureRecord,
) -> Result<Classification, String> {
    let read = rec.clone();
    let (meta, samples) = tokio::task::spawn_blocking(move || read.read())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("capture {}: {e}", rec.id))?;
    let allocations: Vec<Allocation> =
        serde_json::from_value(rec.allocations.clone()).unwrap_or_default();
    Ok(set
        .run_all(
            &samples,
            meta.sample_rate_hz,
            meta.center_hz,
            Band {
                offset_hz: rec.center_hz.0 as i64 - meta.center_hz.0 as i64,
                bandwidth_hz: rec.bandwidth_hz,
            },
            None,
            allocations,
        )
        .await)
}

/// The classifier set's answer for the selection's band and span of the source ring,
/// scored against the register, with the samples read, the ring's rate and its centre.
pub(crate) async fn classify_samples(
    node: &Node,
    sel: &Selection,
) -> Result<(Classification, Vec<Complex<f32>>, Hz, Hz), OpError> {
    let (rate, center, samples) = ring_samples(node, sel)?;
    // `check_band` has proved the band lies inside the ring's.
    let band = Band {
        offset_hz: sel.center_hz.0 as i64 - center.0 as i64,
        bandwidth_hz: sel.bandwidth_hz,
    };
    // Asked once per run, before the classifiers: a dead register costs its deadline
    // once, and the classifiers, the origins and the verdict read the same answer.
    let d = node
        .described(&sel.source, sel.center_hz, sel.bandwidth_hz)
        .await;
    let allocations = nearest_of(d.rows.clone());
    let classified = node
        .classifiers()
        .run_all(&samples, rate, center, band, None, allocations)
        .await;
    let scored =
        node.score_classification(classified, &sel.source, sel.center_hz, sel.bandwidth_hz, &d);
    Ok((scored, samples, rate, center))
}

/// Run the classifier set over the selection's band and span of the source ring, and
/// choose the band's job from the answer (step 1). A row proved on the band supersedes
/// the accepted signatures it overlaps.
async fn classify(node: &Node, sel: Selection) -> Result<OpResult, OpError> {
    let (classified, _, rate, center) = classify_samples(node, &sel).await?;
    let modes = node.modes();
    let choice = crate::choice::choose_now(
        &modes,
        modes.weights(),
        &classified,
        &sel,
        &node.region(),
        Some((center, rate)),
    );
    let Classification {
        labels,
        tried,
        allocations,
        origins,
        register,
        measurement,
    } = classified;
    let band = Tuning {
        center_hz: sel.center_hz,
        bandwidth_hz: sel.bandwidth_hz,
    };
    node.supersede_proved(&tried, band);
    Ok(OpResult::Classification {
        labels,
        tried,
        allocations,
        origins,
        register: register.map(Box::new),
        features: measurement.map(|m| Box::new(m.features)),
        choice: Some(Box::new(choice)),
    })
}

/// Most frames and longest wait one `stream_tail` takes.
const TAIL_MAX_FRAMES: u64 = 1000;
const TAIL_MAX_TIMEOUT_MS: u64 = 10_000;

/// `field` = `value` must be in `1..=max`; no suggestion is offered.
fn limit(field: &str, value: u32, max: u64) -> Result<(), OpError> {
    if (1..=max).contains(&(value as u64)) {
        return Ok(());
    }
    Err(OpError::OutOfRange {
        field: field.into(),
        value: value as i64,
        min: 1,
        max: max as i64,
        suggested: None,
        why: None,
    })
}

/// Subscribe to `stream` and collect up to `max` frames within `timeout_ms`.
/// A lagged receiver keeps going and counts the skipped frames in `missed`;
/// a closed stream returns what was collected.
async fn stream_tail(
    node: &Node,
    stream: StreamId,
    max: u32,
    timeout_ms: u32,
) -> Result<OpResult, OpError> {
    limit("max_frames", max, TAIL_MAX_FRAMES)?;
    limit("timeout_ms", timeout_ms, TAIL_MAX_TIMEOUT_MS)?;
    let bus = node.bus();
    let Some((init, mut rx)) = bus.subscribe_with_init(&stream) else {
        let mut known: Vec<String> = bus.list().into_iter().map(|s| s.id.0).collect();
        known.sort();
        return Err(OpError::Unknown {
            field: "stream".into(),
            value: stream.0,
            known,
        });
    };
    // A compressed video stream's kept init comes first.
    let mut out: Vec<FrameSummary> = init.iter().map(FrameSummary::from_frame).collect();
    let mut missed = 0u64;
    let deadline =
        tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
    while out.len() < max as usize {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Err(_) => break,
            Ok(Ok(f)) => out.push(FrameSummary::from_frame(&f)),
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(n))) => missed += n,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
        }
    }
    Ok(OpResult::Frames {
        frames: out,
        missed,
    })
}

/// Write the selection's span from the source ring into the burst store, as a cf32_le
/// SigMF pair, on a blocking thread (not a runtime worker).
async fn iq_read(node: &Node, sel: Selection) -> Result<OpResult, OpError> {
    let (rate, center, samples) = ring_samples(node, &sel)?;
    let count = samples.len();
    let store = node.bursts();
    let band = Tuning {
        center_hz: sel.center_hz,
        bandwidth_hz: sel.bandwidth_hz,
    };
    let rec = tokio::task::spawn_blocking(move || {
        write_ring_slice(&store, &sel, band, (&samples, rate, center), None)
    })
    .await
    .map_err(other)??;
    // Complex baseband: the written band is as wide as the sample rate.
    Ok(OpResult::Iq {
        sample_rate_hz: rate,
        center_hz: center,
        bandwidth_hz: rate,
        samples: count,
        path: rec.meta_path,
        capture: Some(rec.id),
    })
}

/// Store `samples` (at `rate`, centred on `file_center`) read over the selection `sel`
/// as a capture of the burst store: the record's band is `band` (`iq_read`'s the
/// selection's, a trial slice's the band its rows are tried at), the file keeps
/// `file_center` (the ring's, or the band a cut slice was cut to), so the reading side
/// extracts the band from it. It has a fresh `set` and `job` of its own, so replaying it
/// replays this slice alone. A trial slice, written into its `trial` reservation
/// ([`crate::bursts::BurstStore::write_trial`]), counts against the burst policy's trial
/// quota instead of the operator's budget and is stored pinned. It writes files: call it
/// off the runtime's workers.
pub fn write_ring_slice(
    store: &crate::bursts::BurstStore,
    sel: &Selection,
    band: Tuning,
    (samples, rate, file_center): (&[Complex<f32>], Hz, Hz),
    trial: Option<crate::bursts::TrialReservation>,
) -> Result<crate::bursts::CaptureRecord, OpError> {
    let span_ns = samples.len() as u64 * 1_000_000_000 / rate.0.max(1);
    let new = crate::bursts::NewCapture {
        source: sel.source.clone(),
        set: JobId(ulid::Ulid::generate().to_string()),
        center_hz: band.center_hz,
        bandwidth_hz: band.bandwidth_hz,
        sample_rate_hz: rate,
        start_ns: sel.span.start_ns.0,
        end_ns: sel.span.start_ns.0 + span_ns,
        features: serde_json::json!({}),
        signal: None,
        job: JobId(ulid::Ulid::generate().to_string()),
        watch: None,
        allocations: serde_json::json!([]),
        file_center_hz: Some(file_center),
        trial: trial.is_some(),
    };
    match trial {
        Some(reservation) => store.write_trial(new, samples, reservation),
        None => store.write(new, samples),
    }
    .map_err(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scaled dwell is the row's times the scale, capped at 60 s, unless the row's
    /// own dwell is longer: then it is the row's, unscaled.
    #[test]
    fn the_scaled_identify_dwell_is_capped() {
        assert_eq!(IDENTIFY_DWELL_SCALES, [1, 3, 6]);
        assert_eq!(IDENTIFY_DWELL_SCALE_MAX, 6);
        let five: Vec<u64> = IDENTIFY_DWELL_SCALES
            .iter()
            .map(|&s| identify_dwell_ms(5_000, s))
            .collect();
        assert_eq!(five, [5_000, 15_000, 30_000]);
        assert_eq!(identify_dwell_ms(15_000, 6), IDENTIFY_DWELL_CAP_MS);
        assert_eq!(identify_dwell_ms(15_000, 3), 45_000);
        assert_eq!(identify_dwell_ms(60_000, 6), 60_000);
        assert_eq!(identify_dwell_ms(90_000, 6), 90_000);
        assert_eq!(identify_dwell_ms(90_000, 1), 90_000);
        assert_eq!(identify_dwell_ms(u64::MAX, 6), u64::MAX);
    }

    #[test]
    fn suggest_scales_by_powers_of_ten() {
        assert_eq!(
            suggest(101_500, 1_000_000, 6_000_000_000),
            Some(101_500_000)
        );
        assert_eq!(
            suggest(100_000, 100_000_000, 100_000_000),
            Some(100_000_000)
        );
        assert_eq!(
            suggest(2_400_000, 24_000_000, 1_766_000_000),
            Some(24_000_000)
        );
        assert_eq!(
            suggest(101_500_000_000, 1_000_000, 6_000_000_000),
            Some(101_500_000)
        );
        assert_eq!(
            suggest(101_500_001_000, 1_000_000, 6_000_000_000),
            Some(101_500_001)
        );
        assert_eq!(suggest(7, 1_000_000_000, 6_000_000_000), None);
        assert_eq!(suggest(7_000_000_001, 1_000_000, 6_000_000_000), None);
    }

    fn caps_16m() -> Capabilities {
        use crate::types::Claim;
        Capabilities {
            tune_min_hz: Claim::Asserted(Hz(1_000_000)),
            tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
            max_bandwidth_hz: Claim::Asserted(Hz(16_000_000)),
            formats: vec![],
            channels: 1,
            rx: true,
            tx: false,
            remote: false,
            push: false,
            usable_fraction: Claim::Asserted(1.0),
            depths: vec![],
            sweep: None,
        }
    }

    fn t(center_hz: u64, bandwidth_hz: u64) -> Tuning {
        Tuning {
            center_hz: Hz(center_hz),
            bandwidth_hz: Hz(bandwidth_hz),
        }
    }

    #[test]
    fn a_sub_band_scan_is_one_step_as_wide_as_the_span() {
        // The whole capture usable: one step exactly as wide as the span.
        assert_eq!(
            scan_steps(t(100_000_000, 1_000_000), &caps_16m()),
            [t(100_000_000, 1_000_000)]
        );
        // 0.9 usable: one step whose usable part is the span.
        let g = scan_grid(t(100_000_000, 1_000_000), &caps_at(16_000_000, 0.9));
        assert_eq!(g.even, [t(100_000_000, 1_111_112)]);
        assert_eq!(g.stride_hz, 1_000_000);
        assert!(!g.alternates());
    }

    #[test]
    fn a_span_inside_the_stride_is_one_step_whose_edges_fall_outside_it() {
        // The `fft` stage masks `floor(size x edge_mask)` bins at each edge.
        for (span, capture, usable) in [
            (t(464_000_000, 20_000_000), 30_720_000, 0.9),
            (t(464_000_000, 27_648_000), 30_720_000, 0.9),
            (t(100_000_000, 1_000_000), 16_000_000, 0.9),
            (t(464_000_000, 18_000_000), 20_000_000, 0.9),
            (t(464_000_000, 40_000_000), 61_440_000, 0.8),
        ] {
            let g = scan_grid(span, &caps_at(capture, usable));
            assert_eq!(g.even.len(), 1, "{span:?}");
            assert!(!g.alternates());
            let step = g.even[0];
            let bw = span.bandwidth_hz.0;
            // ceil(span / usable), never more than the capture.
            let asked = (bw as f64 / usable).ceil() as u64;
            assert_eq!(step.bandwidth_hz.0, asked.min(capture), "{span:?}");
            assert_eq!(step.center_hz, span.center_hz);
            let edge = scan_edge_mask_in_force(g.alternates(), 0.02, usable);
            assert_eq!(edge, scan_edge_mask(usable));
            let w = step.bandwidth_hz.0 as f64;
            let size = f64::from(spectrum_size(step.bandwidth_hz.0));
            let bin = w / size;
            let e = (size * edge).floor();
            let lo = step.center_hz.0 as f64 - w / 2.0;
            let (unmasked_lo, unmasked_hi) = (lo + e * bin, lo + (size - e) * bin);
            let (span_lo, span_hi) = (
                (span.center_hz.0 - bw / 2) as f64,
                (span.center_hz.0 + bw / 2) as f64,
            );
            // The masked bins lie outside the span, and cover its outside to within a bin.
            assert!(unmasked_lo <= span_lo && unmasked_hi >= span_hi, "{span:?}");
            assert!(
                span_lo - unmasked_lo <= bin,
                "{span:?}: {unmasked_lo} {span_lo}"
            );
            assert!(
                unmasked_hi - span_hi <= bin,
                "{span:?}: {unmasked_hi} {span_hi}"
            );
        }
    }

    #[test]
    fn a_span_between_the_stride_and_the_capture_is_two_steps() {
        // 30.72 MHz captures at 0.9: a 29 MHz span is wider than the 27.648 MHz stride.
        let g = scan_grid(t(464_000_000, 29_000_000), &caps_at(30_720_000, 0.9));
        assert_eq!(g.even.len(), 2);
        assert!(g.even.iter().all(|s| s.bandwidth_hz.0 == 30_720_000));
        assert_eq!(g.stride_hz, 27_648_000);
        assert_eq!(g.even[0].center_hz.0, 464_000_000 - 14_500_000 + 13_824_000);
        assert!(g.alternates());
        // So is a span as wide as the capture.
        let g = scan_grid(t(464_000_000, 30_720_000), &caps_at(30_720_000, 0.9));
        assert_eq!(g.even.len(), 2);
    }

    #[test]
    fn scan_steps_stay_inside_the_tune_range() {
        // 0..40 MHz: steps of 16 MHz at 8, 24 and 40 MHz (the last overruns),
        // the first moved up to keep its capture above the 1 MHz floor.
        assert_eq!(
            scan_steps(t(20_000_000, 40_000_000), &caps_16m()),
            [
                t(9_000_000, 16_000_000),
                t(24_000_000, 16_000_000),
                t(40_000_000, 16_000_000)
            ]
        );
        // A span reaching past the tune ceiling: the last capture ends at it.
        let steps = scan_steps(t(5_990_000_000, 30_000_000), &caps_16m());
        assert_eq!(steps.last(), Some(&t(5_992_000_000, 16_000_000)));
        // A span at the floor: the first capture starts at it.
        assert_eq!(
            scan_steps(t(2_000_000, 4_000_000), &caps_16m()),
            [t(3_000_000, 4_000_000)]
        );
    }

    fn caps_min(tune_min_hz: u64) -> Capabilities {
        let mut c = caps_16m();
        c.tune_min_hz = crate::types::Claim::Asserted(Hz(tune_min_hz));
        c
    }

    fn caps_flags(remote: bool, push: bool) -> Capabilities {
        let mut c = caps_16m();
        c.remote = remote;
        c.push = push;
        c
    }

    #[test]
    fn scan_grid_odd_sweep_shifts_by_a_quarter_step() {
        let g = scan_grid(t(20_000_000, 40_000_000), &caps_16m());
        assert_eq!(g.even, scan_steps(t(20_000_000, 40_000_000), &caps_16m()));
        assert_eq!(
            g.even,
            [
                t(9_000_000, 16_000_000),
                t(24_000_000, 16_000_000),
                t(40_000_000, 16_000_000)
            ]
        );
        // 4, 20, 36, 52 MHz: the first clamped up to the 1 MHz floor + w/2, the
        // last dropped (its band, 44-60 MHz, misses the 0-40 MHz span).
        assert_eq!(
            g.odd,
            [
                t(9_000_000, 16_000_000),
                t(20_000_000, 16_000_000),
                t(36_000_000, 16_000_000)
            ]
        );
        assert_eq!(g.shift_hz(), 4_000_000);
        assert!(g.odd.len() <= g.even.len() + 1);
        assert!(g.alternates());
        assert_eq!(g.steps(0), &g.even[..]);
        assert_eq!(g.steps(1), &g.odd[..]);
        assert_eq!(g.steps(2), &g.even[..]);
    }

    #[test]
    fn scan_grid_drops_a_clamped_duplicate_at_the_tune_floor() {
        // Tune floor 20 MHz: lo = 28 MHz. Odd 4, 20, 36 -> 28, 28, 36 (52 misses
        // the span); even 8, 24, 40 -> 28, 28, 40.
        let g = scan_grid(t(20_000_000, 40_000_000), &caps_min(20_000_000));
        assert_eq!(
            g.odd,
            [t(28_000_000, 16_000_000), t(36_000_000, 16_000_000)]
        );
        assert_eq!(
            g.even,
            [t(28_000_000, 16_000_000), t(40_000_000, 16_000_000)]
        );
    }

    /// Whether `f` falls on an unmasked bin of one of `steps` (rows as wide as
    /// the step): the notch is `notch_hz` wide about each centre, the edge mask
    /// the outer `edge_mask` of each row.
    fn seen_clean(f: f64, steps: &[Tuning], notch_hz: u64, edge_mask: f64) -> bool {
        steps.iter().any(|s| {
            let c = s.center_hz.0 as f64;
            let w = s.bandwidth_hz.0 as f64;
            let (lo, hi) = (c - w / 2.0, c + w / 2.0);
            let notch = scan_notch_in_force(s.bandwidth_hz.0, notch_hz) as f64;
            f >= lo + edge_mask * w && f < hi - edge_mask * w && (f - c).abs() >= notch / 2.0
        })
    }

    /// A source capturing `capture_hz`, of which `usable` is flat.
    fn caps_at(capture_hz: u64, usable: f64) -> Capabilities {
        let mut c = caps_16m();
        c.max_bandwidth_hz = crate::types::Claim::Measured(Hz(capture_hz));
        c.usable_fraction = crate::types::Claim::Asserted(usable);
        c
    }

    #[test]
    fn scan_grid_sees_every_frequency_clean_in_one_of_two_sweeps() {
        let spans = [
            // The 440-488 MHz survey.
            t(464_000_000, 48_000_000),
            // Spans that are not a whole number of steps.
            t(464_000_000, 40_000_000),
            t(464_000_000, 37_000_000),
            t(464_000_000, 45_000_000),
            t(464_000_000, 20_000_000),
            t(1_000_000_000, 100_000_000),
        ];
        let mut cases: Vec<(Tuning, Capabilities)> = Vec::new();
        for caps in [
            caps_at(30_720_000, 0.9),
            caps_at(20_000_000, 0.9),
            caps_16m(),
        ] {
            cases.extend(spans.iter().map(|s| (*s, caps.clone())));
        }
        cases.push((t(1_000_000_000, 1_000_000_000), caps_at(30_720_000, 0.9)));
        for (span, caps) in cases {
            let g = scan_grid(span, &caps);
            if !g.alternates() {
                // A span inside the stride (20 MHz in 30.72 at 0.9): one step, whose
                // notch nothing fills in; see the end of this test.
                continue;
            }
            // The edge mask in force from a configured 0.02: the unused edge at 0.9
            // (`scan_edge_mask(0.9)`, 0.05), the configured 0.02 at 1.0.
            let usable = *caps.usable_fraction.value();
            let edge = scan_edge_mask_in_force(g.alternates(), 0.02, usable);
            if usable < 1.0 {
                assert_eq!(edge, scan_edge_mask(usable));
            }
            let w = g.even[0].bandwidth_hz.0;
            let bin_hz = w as f64 / f64::from(spectrum_size(w));
            assert!(g.odd.len() <= g.even.len() + 1, "{span:?}");
            let start = (span.center_hz.0 - span.bandwidth_hz.0 / 2) as f64;
            let end = start + span.bandwidth_hz.0 as f64;
            let mut f = start + bin_hz / 2.0;
            while f < end {
                assert!(
                    seen_clean(f, &g.even, SCAN_NOTCH_HZ, edge)
                        || seen_clean(f, &g.odd, SCAN_NOTCH_HZ, edge),
                    "{span:?} in {w} Hz captures at {usable}: {f} Hz is masked in both grids"
                );
                f += bin_hz;
            }
        }
        // A one-step span does not alternate: with no mask in force (see
        // `scan_edge_mask_in_force`) it sees everything; the property is moot.
        let g = scan_grid(t(100_000_000, 1_000_000), &caps_16m());
        assert!(!g.alternates());
    }

    #[test]
    fn a_1_ghz_span_at_30_72_msps_and_0_9_is_37_steps_of_27_648_mhz() {
        // 500-1500 MHz: strides of 0.9 x 30.72 MHz, ceil(1000 / 27.648) = 37 steps.
        let g = scan_grid(t(1_000_000_000, 1_000_000_000), &caps_at(30_720_000, 0.9));
        assert_eq!(g.stride_hz, 27_648_000);
        assert_eq!(g.even.len(), 37);
        assert!(g.even.iter().all(|s| s.bandwidth_hz.0 == 30_720_000));
        for (i, s) in g.even.iter().enumerate() {
            assert_eq!(
                s.center_hz.0,
                500_000_000 + 13_824_000 + i as u64 * 27_648_000
            );
        }
        // The last step's usable part reaches the span's top.
        assert!(g.even[36].center_hz.0 + 13_824_000 >= 1_500_000_000);
        assert!(g.alternates());
    }

    #[test]
    fn the_odd_grid_shifts_by_a_quarter_of_the_stride() {
        let g = scan_grid(t(1_000_000_000, 1_000_000_000), &caps_at(30_720_000, 0.9));
        assert_eq!(g.shift_hz(), 6_912_000);
        for (i, s) in g.odd.iter().enumerate() {
            assert_eq!(
                s.center_hz.0,
                500_000_000 + 6_912_000 + i as u64 * 27_648_000
            );
            assert_eq!(s.bandwidth_hz.0, 30_720_000);
        }
        // 38 candidates; the last one's usable part (1516-1544 MHz) misses the span.
        assert_eq!(g.odd.len(), 37);
        // A 20 MHz capture at 0.9: 18 MHz strides, shifted by 4.5 MHz.
        let g = scan_grid(t(464_000_000, 48_000_000), &caps_at(20_000_000, 0.9));
        assert_eq!((g.stride_hz, g.shift_hz()), (18_000_000, 4_500_000));
        assert_eq!(g.even[0].center_hz.0 - g.odd[0].center_hz.0, 4_500_000);
    }

    #[test]
    fn the_unused_edges_of_adjacent_steps_abut() {
        // The `fft` stage masks `floor(size x edge_mask)` bins at each edge. With the
        // edge mask of the usable fraction, each step's unmasked band ends within a bin
        // of the stride boundary it shares with the next step, and no frequency
        // between two steps is masked in both.
        for (capture, usable) in [(30_720_000, 0.9), (20_000_000, 0.9), (61_440_000, 0.8)] {
            let g = scan_grid(t(1_000_000_000, 400_000_000), &caps_at(capture, usable));
            let edge = scan_edge_mask_in_force(g.alternates(), 0.0, usable);
            let size = f64::from(spectrum_size(capture));
            let bin = capture as f64 / size;
            let e = (size * edge).floor();
            let unmasked = |s: &Tuning| {
                let lo = s.center_hz.0 as f64 - capture as f64 / 2.0;
                (lo + e * bin, lo + (size - e) * bin)
            };
            for pair in g.even.windows(2) {
                assert_eq!(pair[1].center_hz.0 - pair[0].center_hz.0, g.stride_hz);
                let boundary = pair[0].center_hz.0 as f64 + g.stride_hz as f64 / 2.0;
                let (_, hi) = unmasked(&pair[0]);
                let (lo, _) = unmasked(&pair[1]);
                assert!(
                    (hi - boundary).abs() <= bin,
                    "{capture} {usable}: {hi}, {boundary}"
                );
                assert!(
                    (lo - boundary).abs() <= bin,
                    "{capture} {usable}: {lo}, {boundary}"
                );
                assert!(lo <= hi, "{capture} {usable}: masked from {hi} to {lo}");
            }
        }
    }

    #[test]
    fn the_edge_mask_in_force_is_at_least_the_unused_edge() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-12;
        assert!(close(scan_edge_mask_in_force(true, 0.02, 0.9), 0.05));
        assert!(close(scan_edge_mask_in_force(true, 0.1, 0.9), 0.1));
        // One step: only the unused edges, which lie outside its span.
        assert!(close(scan_edge_mask_in_force(false, 0.1, 0.9), 0.05));
        assert!(close(scan_edge_mask_in_force(false, 0.1, 1.0), 0.0));
        assert!(close(scan_edge_mask(1.0), 0.0));
        // 0.9 reads 0.05 to the operator, not 0.04999999999999999.
        assert_eq!(scan_edge_mask(0.9), 0.05);
    }

    #[test]
    fn scan_grid_of_one_step_does_not_alternate() {
        let g = scan_grid(t(100_000_000, 1_000_000), &caps_16m());
        assert_eq!(g.even, [t(100_000_000, 1_000_000)]);
        assert_eq!(g.odd, g.even);
        assert!(!g.alternates());
    }

    #[test]
    fn scan_mask_default_follows_the_capabilities() {
        assert!(local_hardware(&caps_flags(false, false)));
        assert!(!local_hardware(&caps_flags(true, false)));
        assert!(!local_hardware(&caps_flags(false, true)));
        // Local hardware gets the notch; every source the edges its usable
        // fraction leaves unused.
        assert_eq!(scan_mask_default(&caps_flags(false, false)), (50_000, 0.0));
        assert_eq!(scan_mask_default(&caps_flags(true, false)), (0, 0.0));
        assert_eq!(scan_mask_default(&caps_flags(false, true)), (0, 0.0));
        assert_eq!(scan_mask_default(&caps_at(30_720_000, 0.9)), (50_000, 0.05));
        let mut remote = caps_at(30_720_000, 0.9);
        remote.remote = true;
        assert_eq!(scan_mask_default(&remote), (0, 0.05));
        assert_eq!(scan_notch_in_force(16_000_000, 300_000), 300_000);
        assert_eq!(scan_notch_in_force(1_200_000, 300_000), 300_000);
        assert_eq!(scan_notch_in_force(1_000_000, 300_000), 0);
        assert_eq!(scan_notch_in_force(48_000, 12_000), 12_000);
        assert_eq!(scan_notch_in_force(16_000_000, u64::MAX), 0);
        assert_eq!(scan_edge_mask_in_force(true, 0.10, 1.0), 0.10);
        assert_eq!(scan_edge_mask_in_force(false, 0.10, 1.0), 0.0);
        assert_eq!(scan_edge_mask_in_force(false, 0.0, 1.0), 0.0);
    }

    #[test]
    fn a_dwell_is_whole_frames_and_never_under_four() {
        // A 12 kHz channel: 240 samples in 20 ms, under one 1024-point frame, so four frames.
        assert_eq!(scan_dwell_samples(20, 12_000, 1024), (4096, 341));
        // 30.72 Msps: 75 whole frames of 8192 are exactly 20 ms.
        assert_eq!(scan_dwell_samples(20, 30_720_000, 8192), (614_400, 20));
        // 16 Msps: 78 frames of 4096, 19.968 ms, rounded to 20.
        assert_eq!(scan_dwell_samples(20, 16_000_000, 4096), (319_488, 20));
        // 100 ms and more: whole rows of 20 a second. At 16 Msps row 0 closes on frame 196
        // and row 1 on frame 391 (1 600 000 samples), not on the floor's 390.
        assert_eq!(scan_dwell_samples(100, 16_000_000, 4096), (391 * 4096, 100));
        // Five rows: row 4 closes at 4 000 000 samples, frame 977.
        assert_eq!(scan_dwell_samples(250, 16_000_000, 4096), (977 * 4096, 250));
        // A 12 kHz channel raised to four frames (341 ms) is already whole rows.
        assert_eq!(scan_dwell_samples(250, 12_000, 1024), (4096, 341));
        for (dwell, rate, size) in [
            (100, 16_000_000, 4096),
            (250, 30_720_000, 8192),
            (130, 12_000, 1024),
            (5000, 2_048_000, 1024),
        ] {
            let (samples, _) = scan_dwell_samples(dwell, rate, size);
            let frames = samples / u64::from(size);
            // The last frame closes a row: the frame before it is short of a boundary it reaches.
            let rows = (0..)
                .find(|&k| spectrum_row_boundary(k, rate, 20) > samples)
                .unwrap();
            assert!(rows >= 1);
            assert!(
                spectrum_row_boundary(rows - 1, rate, 20) > (frames - 1) * u64::from(size),
                "{dwell} ms at {rate}"
            );
        }
    }

    #[test]
    fn the_average_is_capped_to_its_budget() {
        // The default ring budget (4 GiB) gives the averages 512 MiB.
        assert_eq!(scan_average_budget_bytes(4 << 30), 512 << 20);
        // 216 steps of 4096 bins, one row a step: 885 KiB a sweep; 64 fit.
        assert_eq!(scan_average_in_force(64, 512 << 20, 216, 1, 4096), 64);
        // Both grids (432 steps) at 5 s (100 rows a step): 64 sweeps would be 11 GB;
        // 512 MiB holds floor(536870912 / (432 × 100 × 4096)) = 3.
        assert_eq!(scan_average_in_force(64, 512 << 20, 432, 100, 4096), 3);
        // Never under one, even when one sweep does not fit.
        assert_eq!(scan_average_in_force(64, 1000, 432, 100, 4096), 1);
        assert_eq!(scan_average_in_force(1, 0, 0, 0, 0), 1);
        // Rows a step: one under 100 ms; else 20 a second of the samples.
        assert_eq!(scan_rows_per_step(319_488, 20, 16_000_000), 1);
        assert_eq!(scan_rows_per_step(977 * 4096, 250, 16_000_000), 5);
        assert_eq!(scan_rows_per_step(80_000_000, 5000, 16_000_000), 100);
    }

    #[test]
    fn a_dwell_is_capped_to_the_ring_in_whole_rows() {
        // Within the ring: as scan_dwell_samples.
        assert_eq!(
            scan_dwell_within(250, 16_000_000, 4096, 16_000_000),
            scan_dwell_samples(250, 16_000_000, 4096)
        );
        // 5 s of 256 kHz in a 1 s ring: 250 frames of 1024, 20 whole rows, 1000 ms.
        assert_eq!(
            scan_dwell_within(5000, 256_000, 1024, 256_000),
            (256_000, 1000)
        );
        // 5 s of 16 Msps in a 1 s ring (16e6 samples, 3906 whole frames): 19 rows close
        // by frame 3711, the 20th would need frame 3907.
        let (samples, ms) = scan_dwell_within(5000, 16_000_000, 4096, 16_000_000);
        assert!(samples <= 16_000_000, "{samples}");
        assert_eq!((samples, ms), (3711 * 4096, 950));
        // A ring under 100 ms of frames (never made by the node): whole frames that fit.
        assert_eq!(
            scan_dwell_within(20, 16_000_000, 4096, 100_000),
            (24 * 4096, 6)
        );
        // Under one frame: one frame.
        assert_eq!(scan_dwell_within(20, 16_000_000, 4096, 100), (4096, 0));
    }

    #[test]
    fn scan_expands_to_one_fft_node_without_mask_params() {
        // The embedded rows with no stages: Scan and Identify need no row.
        let modes = ModeRegistry::load(&crate::stage::StageRegistry::new(), None);
        let g = JobKind::Scan
            .expand(
                &SourceId("s".into()),
                t(20_000_000, 40_000_000),
                Hz(16_000_000),
                None,
                None,
                None,
                &modes,
            )
            .unwrap();
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.nodes[0].kind, "fft");
        // The size of one 16 MHz capture.
        assert_eq!(
            g.nodes[0].params,
            serde_json::json!({"size": 4096, "window": "hann", "rows_per_s": 20})
        );
        assert!(g.edges.is_empty());
        let id = JobKind::Identify
            .expand(
                &SourceId("s".into()),
                t(100_000_000, 12_500),
                Hz(0),
                None,
                None,
                None,
                &modes,
            )
            .unwrap();
        assert!(id.nodes.is_empty());
    }

    #[test]
    fn wire_shapes_are_tagged() {
        let op = Op::JobStop {
            job: JobId("j".into()),
        };
        assert_eq!(
            serde_json::to_value(&op).unwrap(),
            serde_json::json!({"op": "job_stop", "job": "j"})
        );
        assert_eq!(
            serde_json::to_value(Op::JobList { all: false }).unwrap(),
            serde_json::json!({"op": "job_list", "all": false})
        );
        assert_eq!(
            serde_json::to_value(OpResult::Ok).unwrap(),
            serde_json::json!({"result": "ok"})
        );
        let e = OpError::Ring {
            detail: RingError::Empty,
        };
        let want = serde_json::json!({"error": "ring", "detail": {"cause": "empty"}});
        assert_eq!(serde_json::to_value(&e).unwrap(), want);
        let e = OpError::Other {
            message: "m".into(),
        };
        assert_eq!(
            serde_json::from_value::<OpError>(serde_json::to_value(&e).unwrap()).unwrap(),
            e
        );
    }
}
