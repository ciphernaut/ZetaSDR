//! Job records: what a node persists so jobs, ids and context survive restart.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::graph::Graph;
use crate::ops::{AudioPolicy, Levelling, StartOpts};
use crate::port::Tuning;
use crate::types::{JobId, SourceId, Timestamp};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub enum JobState {
    Created,
    Running,
    Paused,
    Stopped,
    Failed { reason: String },
}

/// Current on-disk format of [`JobRecord`].
pub const JOB_RECORD_FORMAT: u32 = 1;

/// A persisted job.
///
/// Format policy: records are `deny_unknown_fields`; every field added after
/// format 1 must carry `#[serde(default)]`; a loader bumps `JOB_RECORD_FORMAT`
/// only when a field is removed or its meaning changes, and `load_records`
/// reports any record whose `format > JOB_RECORD_FORMAT` in `load_errors` as
/// `"<file>: format N newer than supported 1"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = require_format)]
pub struct JobRecord {
    /// Record format version; absent in files written before versioning (format 1).
    #[serde(default = "JobRecord::current_format")]
    pub format: u32,
    pub id: JobId,
    pub kind: String,
    pub graph: Graph,
    pub source: SourceId,
    pub tuning: Tuning,
    pub state: JobState,
    pub context: serde_json::Value,
    pub created_ns: Timestamp,
    /// The job an attached job reads its stream from (`job_attach`); `null` for a job on
    /// the radio. An attached job holds no lease and copies `source` and `tuning` from it.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<JobId>")]
    pub input: Option<JobId>,
    /// The capture rate (the source's `bandwidth_hz`) the node expanded `graph` for, so a
    /// resume at another rate re-expands a built-in kind; `null` for a graph the node did
    /// not expand for a rate (`graph_put`, `scan`, attached jobs), which launches as stored.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<u64>")]
    pub capture_rate_hz: Option<u64>,
    /// Started with `elastic` (a `spectrum` job only): it follows the source's capture
    /// instead of holding it, so `tuning` is the capture it last joined.
    #[serde(default)]
    pub elastic: bool,
    /// The graph was set by an operator (`graph_put`), not expanded by the node: it is
    /// launched as stored and never re-expanded. Lets a record without
    /// `capture_rate_hz` written before that field existed (whose graph the node did
    /// expand) be told apart from an operator's graph.
    #[serde(default)]
    pub operator_graph: bool,
    /// The controller job that started this one and owns it (a `watch` owns the
    /// `identify` runs it starts and their children); `null` for an operator's job. An
    /// owned record is dropped from the history as soon as it stops or fails, so it
    /// never takes one of the kept slots.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<JobId>")]
    pub owner: Option<JobId>,
    /// The `audio_policy` the job was started with (a mode whose stage has several
    /// voices): what its main audio stream carries, filled into its graph at every
    /// expansion, so a restart or a retune resumes it. `null`: the row's default
    /// (`first_active`), and for every other job.
    #[serde(default)]
    #[schemars(schema_with = "crate::modes::nullable_enum::<AudioPolicy>")]
    pub audio_policy: Option<AudioPolicy>,
    /// The `speech_level` the job was started with (a mode whose row levels its vocoder
    /// speech): filled into its graph at every expansion, so a restart or a retune
    /// resumes it. Absent from the record when the start asked none (`null` reads as
    /// absent too): the job then follows its row's default at each expansion. A record
    /// written before the field reads as absent. A build from before the field parses a
    /// record of a job that asked none but refuses the `level` param its stored graph
    /// now carries, and does not parse one that asked: no rollback past this build
    /// without clearing the DMR, P25 and M17 jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::modes::nullable_enum::<Levelling>")]
    pub speech_level: Option<Levelling>,
    /// The voice of its input an attached job reads (`job_attach`'s `stream`: a role
    /// among the input row's `voices`); `null` for the input's main audio stream, and for
    /// a job on the radio. A relaunch reads the same voice.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<String>")]
    pub stream: Option<String>,
    /// The sinks the node appends to `graph` at every expansion of it (the feed a `watch`
    /// gives the decoders it keeps): nodes of stages with an `event` input and no
    /// outputs, each fed by the graph's decoder events ([`crate::graph::append_sinks`]).
    /// `graph` already carries them; a re-expansion at another capture rate appends them
    /// again. Empty for every other job (and in a record written before the field).
    #[serde(default)]
    pub sinks: Vec<crate::graph::Node>,
    /// The handler that runs the job's mode row (`job_start`'s `handler`, or the
    /// policy's choice): one of the mode's `handlers` (`modes_list`). `null` for a kind
    /// of no mode row, an attached job, and a record written before handlers (which runs
    /// the row's own).
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<String>")]
    pub handler: Option<String>,
    /// The options the start resolved against its handler (the row's `options`, the
    /// start's given values, defaults filled in), run into its graph at every
    /// expansion. Empty for a job of no options (a record written before options reads
    /// as empty).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, serde_json::Value>,
    /// The start named an option itself (`job_start`'s `options` held one), rather than
    /// running the handler's defaults: a relaunch keeps what the record's `options`
    /// say either way, so the flag only tells the two apart. A plan's and a set's
    /// channel starts, and a `graph_start`, name none. Written only when set, so a
    /// node built before it reads every record that is not one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub options_given: bool,
    /// `handler` was named by the start, not chosen by the policy: a relaunch that finds
    /// it no longer ready fails the job instead of choosing again.
    #[serde(default)]
    pub handler_named: bool,
    /// The stream kinds the start needed (`job_start`'s `needs`): a relaunch that chooses
    /// the handler again chooses among those giving them. Empty for none.
    #[serde(default)]
    pub needs: Vec<crate::types::StreamKind>,
    /// The Send to group the job runs in: the id of the job the first Send to named
    /// (`job_start`'s `beside`), on that job and on every sibling started beside it or
    /// beside a sibling; `null` on a job never sent from. A bare key: the job it names may
    /// have stopped, or its record have been pruned. Not `plan_start`'s or `jobs_stop`'s
    /// `group` (a channel plan's group).
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<JobId>")]
    pub group: Option<JobId>,
    /// The capture a `capture_decode` job replays (the id the request named); absent,
    /// not `null`, on every other job, so a node built before replays still reads each
    /// record that is not one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<String>,
    /// A short-lived job (a `choose` started with `transient`): never resumed, dropped
    /// from the history as soon as it stops, and left out of `job_list` unless asked
    /// with `all`. Written only when set, so a node built before it reads every record.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transient: bool,
    /// The job runs held (a `watch`'s answer on probation while its `choose` settles):
    /// the mix leaves it out, and a `transcribe` attached to it keeps its lines until the
    /// hold lifts. Not a mute. Written only when set, so a node built before it reads
    /// every record that is not held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Hold>,
}

/// Why, and since when, a job is held ([`JobRecord::held`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Hold {
    /// What holds it: `probation` (a watch's unproved answer while its `choose` settles).
    pub reason: String,
    /// When the hold began, in nanoseconds since the Unix epoch.
    pub since_ns: u64,
}

/// Schemars omits serde-defaulted fields from `required` (and `#[schemars(required)]`
/// cannot override that for deserialisation); a record is always written with
/// `format`, `input`, `capture_rate_hz`, `elastic`, `operator_graph`, `owner`,
/// `audio_policy`, `stream`, `sinks`, `handler`, `handler_named`, `needs` and `group`,
/// so the published schema requires them. `replay` is written only on a replay's record,
/// `transient` only on a transient job's, `held` only on a held job's and `speech_level`
/// only on a job whose start asked one, so they stay optional.
fn require_format(schema: &mut schemars::Schema) {
    if let Some(req) = schema
        .ensure_object()
        .entry("required")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
    {
        for f in [
            "format",
            "input",
            "capture_rate_hz",
            "elastic",
            "operator_graph",
            "owner",
            "audio_policy",
            "stream",
            "sinks",
            "handler",
            "handler_named",
            "needs",
            "group",
        ] {
            if !req.iter().any(|r| r == f) {
                req.push(f.into());
            }
        }
    }
}

impl JobRecord {
    fn current_format() -> u32 {
        JOB_RECORD_FORMAT
    }

    /// Whether the job runs on no radio: its record's source is the node's placeholder
    /// [`NODE_SOURCE`](crate::node::NODE_SOURCE) (a `mix`, a `graph_start` job). It takes
    /// no lease, launches with no port, resumes after the jobs on a radio and has no band
    /// to retune.
    pub fn leaseless(&self) -> bool {
        self.source.0 == crate::node::NODE_SOURCE
    }

    /// What every expansion of the job's graph fills in from its start: its
    /// `audio_policy`, `speech_level` and `handler`.
    pub fn start_opts(&self) -> StartOpts<Option<&str>> {
        StartOpts {
            audio_policy: self.audio_policy,
            speech_level: self.speech_level,
            handler: self.handler.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_serialises_tagged_snake_case() {
        assert_eq!(
            serde_json::to_value(JobState::Running).unwrap(),
            serde_json::json!({"status": "running"})
        );
        let f = JobState::Failed { reason: "x".into() };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v, serde_json::json!({"status": "failed", "reason": "x"}));
        assert_eq!(serde_json::from_value::<JobState>(v).unwrap(), f);
    }

    #[test]
    fn a_record_without_input_loads_as_on_the_radio() {
        let v = serde_json::json!({
            "format": 1,
            "id": "01J00000000000000000000000",
            "kind": "passthrough",
            "graph": {"id": "g", "nodes": [], "edges": []},
            "source": "s",
            "tuning": {"center_hz": 1, "bandwidth_hz": 1},
            "state": {"status": "stopped"},
            "context": {},
            "created_ns": 0
        });
        let r: JobRecord = serde_json::from_value(v).unwrap();
        assert_eq!(r.input, None);
        assert_eq!(
            serde_json::to_value(&r).unwrap()["input"],
            serde_json::Value::Null
        );
        // A record from before voices: no policy and the main stream, written as `null`.
        assert_eq!((r.audio_policy, r.stream.as_deref()), (None, None));
        let written = serde_json::to_value(&r).unwrap();
        assert_eq!(written["audio_policy"], serde_json::Value::Null);
        assert_eq!(written["stream"], serde_json::Value::Null);
        // A record from before handlers: none named, written as `null` and `false`.
        assert_eq!((r.handler.as_deref(), r.handler_named), (None, false));
        assert_eq!(written["handler"], serde_json::Value::Null);
        assert_eq!(written["handler_named"], false);
        assert!(r.needs.is_empty());
        assert_eq!(written["needs"], serde_json::json!([]));
    }

    #[test]
    fn a_record_without_group_loads_and_writes_null() {
        let v = serde_json::json!({
            "id": "01J00000000000000000000000",
            "kind": "adsb_decode",
            "graph": {"id": "g", "nodes": [], "edges": []},
            "source": "s",
            "tuning": {"center_hz": 1, "bandwidth_hz": 1},
            "state": {"status": "running"},
            "context": {},
            "created_ns": 0
        });
        let r: JobRecord = serde_json::from_value(v).unwrap();
        // A record from before Send to: in no group, written as `null`.
        assert_eq!(r.group, None);
        assert_eq!(
            serde_json::to_value(&r).unwrap()["group"],
            serde_json::Value::Null
        );
        let schema = serde_json::to_value(schemars::schema_for!(JobRecord)).unwrap();
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "group"),
            "a record is always written with its group"
        );
    }

    #[test]
    fn a_record_without_replay_loads_and_writes_no_replay_member() {
        let v = serde_json::json!({
            "id": "01J00000000000000000000000",
            "kind": "aprs_decode",
            "graph": {"id": "g", "nodes": [], "edges": []},
            "source": "s",
            "tuning": {"center_hz": 1, "bandwidth_hz": 1},
            "state": {"status": "running"},
            "context": {},
            "created_ns": 0
        });
        let mut r: JobRecord = serde_json::from_value(v).unwrap();
        // Not a replay: no member at all, so a node built before replays reads it.
        assert_eq!(r.replay, None);
        let written = serde_json::to_value(&r).unwrap();
        assert!(written.get("replay").is_none(), "{written}");
        let schema = serde_json::to_value(schemars::schema_for!(JobRecord)).unwrap();
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "replay"),
            "a record that is not a replay is written without it"
        );
        assert!(schema["properties"].get("replay").is_some(), "{schema}");
        // A replay's record names its capture, and reads back the same.
        r.replay = Some("01CAP".into());
        let written = serde_json::to_value(&r).unwrap();
        assert_eq!(written["replay"], "01CAP");
        assert_eq!(serde_json::from_value::<JobRecord>(written).unwrap(), r);
    }

    #[test]
    fn a_record_without_speech_level_loads_and_writes_no_speech_level_member() {
        let v = serde_json::json!({
            "id": "01J00000000000000000000000",
            "kind": "dmr_decode",
            "graph": {"id": "g", "nodes": [], "edges": []},
            "source": "s",
            "tuning": {"center_hz": 1, "bandwidth_hz": 1},
            "state": {"status": "running"},
            "context": {},
            "created_ns": 0
        });
        let mut r: JobRecord = serde_json::from_value(v).unwrap();
        // From before the field, or left on the row's default: no member at all, so a
        // node built before the field reads it.
        assert_eq!(r.speech_level, None);
        assert_eq!(r.start_opts().speech_level, None);
        let written = serde_json::to_value(&r).unwrap();
        assert!(written.get("speech_level").is_none(), "{written}");
        let schema = serde_json::to_value(schemars::schema_for!(JobRecord)).unwrap();
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "speech_level"),
            "a record left on its row's default is written without it"
        );
        assert_eq!(
            schema["properties"]["speech_level"]["enum"],
            serde_json::json!(["auto", "off", null]),
            "{schema}"
        );
        // A job that asked keeps it, and reads back the same.
        r.speech_level = Some(Levelling::Off);
        let written = serde_json::to_value(&r).unwrap();
        assert_eq!(written["speech_level"], "off");
        assert_eq!(r.start_opts().speech_level, Some(Levelling::Off));
        assert_eq!(serde_json::from_value::<JobRecord>(written).unwrap(), r);
    }
}
