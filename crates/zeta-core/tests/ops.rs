//! Operation set: corrective errors, job round trip, IQ capture and schema strictness.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use zeta_core::classify::StubClassifier;
use zeta_core::job::JobState;
use zeta_core::knowledge::{Allocation, KnowledgeProvider, Signature};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{
    AUDIO_RATE_HZ, AttachTo, JobKind, Levelling, Op, OpError, OpResult, ScanMethod, Sideband,
    StartOpts, channel_rate_hz, schema,
};
use zeta_core::port::{IqBlock, IqReceiver, Port, PortError, Tuning};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{
    Capabilities, Claim, Hz, SampleFormat, Selection, SourceId, Span, Timestamp,
};
use zeta_core::types::{JobId, StreamId, StreamKind};
use zeta_source_file::{FileOpts, FileSource, fixtures, read_meta};

/// A port tunable over 1 MHz..6 GHz that accepts any in-range request.
struct WidePort {
    id: SourceId,
    caps: Capabilities,
    cur: Mutex<Option<Tuning>>,
    tx: tokio::sync::broadcast::Sender<IqBlock>,
    /// Sleep inside `tune`, to widen the window a concurrent call could race into.
    slow: bool,
    /// `tune` calls so far, counted on entry.
    tunes: std::sync::atomic::AtomicUsize,
    /// What `fault()` reports.
    fault: Mutex<Option<String>>,
}

impl WidePort {
    fn slow(id: &str) -> Self {
        Self {
            slow: true,
            ..Self::new(id)
        }
    }

    fn new(id: &str) -> Self {
        Self {
            slow: false,
            tunes: std::sync::atomic::AtomicUsize::new(0),
            fault: Mutex::new(None),
            id: SourceId(id.into()),
            caps: Capabilities {
                tune_min_hz: Claim::Asserted(Hz(1_000_000)),
                tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
                max_bandwidth_hz: Claim::Asserted(Hz(20_000_000)),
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
            cur: Mutex::new(None),
            tx: tokio::sync::broadcast::channel(1).0,
        }
    }
}

#[async_trait]
impl Port for WidePort {
    fn id(&self) -> &SourceId {
        &self.id
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        self.tunes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.slow {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        *self.cur.lock().unwrap() = Some(t);
        Ok(t)
    }
    fn current(&self) -> Option<Tuning> {
        *self.cur.lock().unwrap()
    }
    fn subscribe(&self) -> IqReceiver {
        self.tx.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.fault.lock().unwrap().clone()
    }
}

fn cfg(dir: &Path) -> NodeConfig {
    NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        state_dir: dir.join("state"),
        ring_seconds: 1.0,
        ring_budget_bytes: u64::MAX,
        scan_dwell_ms: zeta_core::ops::SCAN_DWELL_MS,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir: None,
        handlers_dir: None,
    }
}

fn registry() -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(PassthroughStage::new()));
    r
}

fn file_source(dir: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
    let meta = fixtures::write_tone(dir);
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("file0".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
}

#[tokio::test]
async fn ensure_out_of_range_suggests_dropped_zeros() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    let op = Op::SourceEnsure {
        source: SourceId("hackrf0".into()),
        center_hz: Hz(101_500),
        bandwidth_hz: Hz(200_000),
        replace: vec![],
        widen: false,
    };
    match node.apply(op).await {
        Err(OpError::OutOfRange {
            field,
            value,
            min,
            max,
            suggested,
            ..
        }) => {
            assert_eq!(field, "center_hz");
            assert_eq!((value, min, max), (101_500, 1_000_000, 6_000_000_000));
            assert_eq!(suggested, Some(101_500_000));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
}

#[tokio::test]
async fn ensure_unknown_source_lists_known() {
    let dir = tempfile::tempdir().unwrap();
    let ports: Vec<Arc<dyn Port>> = vec![
        Arc::new(WidePort::new("rtl0")),
        Arc::new(WidePort::new("hackrf0")),
    ];
    let node = Node::open(cfg(dir.path()), registry(), ports)
        .await
        .unwrap();
    let op = Op::SourceEnsure {
        source: SourceId("nope".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(200_000),
        replace: vec![],
        widen: false,
    };
    match node.apply(op).await {
        Err(OpError::Unknown {
            field,
            value,
            known,
        }) => {
            assert_eq!(field, "source");
            assert_eq!(value, "nope");
            assert_eq!(known, vec!["hackrf0".to_string(), "rtl0".to_string()]);
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
}

#[tokio::test]
async fn job_start_passthrough_then_list_then_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: SourceId("file0".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let id = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    };
    match node.apply(Op::JobList { all: false }).await {
        Ok(OpResult::Jobs(jobs)) => {
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].id, id);
            assert_eq!(jobs[0].kind, "passthrough");
            assert_eq!(jobs[0].state, JobState::Running);
        }
        other => panic!("expected Jobs, got {other:?}"),
    }
    assert_eq!(
        node.apply(Op::JobStop { job: id.clone() }).await,
        Ok(OpResult::Ok)
    );
    match node.apply(Op::JobList { all: false }).await {
        Ok(OpResult::Jobs(jobs)) => assert_eq!(jobs[0].state, JobState::Stopped),
        other => panic!("expected Jobs, got {other:?}"),
    }
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
}

/// Wait for the source's ring to fill, then return a 50 ms selection from its start.
async fn selection(node: &Node, center_hz: u64, bandwidth_hz: u64) -> Selection {
    let source = SourceId("file0".into());
    let mut earliest = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        earliest = node
            .ring(&source)
            .and_then(|r| r.read().unwrap().earliest());
        if earliest.is_some() {
            break;
        }
    }
    let start = earliest.expect("ring has data").0;
    Selection {
        source,
        span: Span {
            start_ns: Timestamp(start),
            end_ns: Timestamp(start + 50_000_000),
        },
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
    }
}

#[tokio::test]
async fn iq_read_writes_sigmf_pair() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let selection = selection(&node, 100_000_000, 48_000).await;
    let start = selection.span.start_ns;
    let (rate, samples, path) = match node.apply(Op::IqRead { selection }).await {
        Ok(OpResult::Iq {
            sample_rate_hz,
            samples,
            path,
            ..
        }) => (sample_rate_hz, samples, path),
        other => panic!("expected Iq, got {other:?}"),
    };
    assert_eq!(rate, Hz(48_000));
    assert_eq!(samples, 2400);
    assert!(path.starts_with(dir.path().join("state").join("bursts")));
    let meta_path = path.with_extension("sigmf-meta");
    assert!(meta_path.exists());
    let meta = read_meta(&meta_path).unwrap();
    assert_eq!(meta.datatype, "cf32_le");
    assert_eq!(meta.sample_rate_hz, Hz(48_000));
    assert_eq!(meta.center_hz, Hz(100_000_000));
    assert_eq!(meta.start, start);
    let data = std::fs::metadata(path.with_extension("sigmf-data")).unwrap();
    assert_eq!(data.len(), 2400 * 8);
}

#[tokio::test]
async fn iq_read_writes_into_the_burst_store() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let selection = selection(&node, 100_010_000, 10_000).await;
    let (id, path) = match node.apply(Op::IqRead { selection }).await {
        Ok(OpResult::Iq { capture, path, .. }) => (capture.expect("a capture id"), path),
        other => panic!("expected Iq, got {other:?}"),
    };
    let OpResult::Captures(list) = node.apply(Op::CaptureList { signal: None }).await.unwrap()
    else {
        panic!("captures")
    };
    let rec = list
        .iter()
        .find(|r| r.id == id)
        .expect("capture_list holds it");
    assert_eq!(rec.meta_path, path);
    assert_eq!(
        (rec.center_hz, rec.bandwidth_hz),
        (Hz(100_010_000), Hz(10_000))
    );
    assert!(!rec.trial && !rec.pinned);
}

#[tokio::test]
async fn iq_read_labels_capture_centre_not_selection_centre() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // A 10 kHz band 10 kHz above the ring's 100 MHz centre.
    let selection = selection(&node, 100_010_000, 10_000).await;
    let (center, bandwidth, path) = match node.apply(Op::IqRead { selection }).await {
        Ok(OpResult::Iq {
            center_hz,
            bandwidth_hz,
            path,
            ..
        }) => (center_hz, bandwidth_hz, path),
        other => panic!("expected Iq, got {other:?}"),
    };
    assert_eq!((center, bandwidth), (Hz(100_000_000), Hz(48_000)));
    assert_eq!(read_meta(&path).unwrap().center_hz, Hz(100_000_000));
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let a = &meta["annotations"][0];
    assert_eq!(a["core:label"], "selection");
    assert_eq!(a["core:sample_start"], 0);
    assert_eq!(a["core:sample_count"], 2400);
    assert_eq!(a["core:freq_lower_edge"], 100_005_000);
    assert_eq!(a["core:freq_upper_edge"], 100_015_000);
}

#[tokio::test]
async fn source_ensure_during_job_start_does_not_retune() {
    let dir = tempfile::tempdir().unwrap();
    let port = Arc::new(WidePort::slow("hackrf0"));
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    let source = SourceId("hackrf0".into());
    let job_tuning = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(200_000),
    };
    let start = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: source.clone(),
        center_hz: job_tuning.center_hz,
        bandwidth_hz: job_tuning.bandwidth_hz,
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let ensure = Op::SourceEnsure {
        source,
        center_hz: Hz(433_000_000),
        bandwidth_hz: Hz(200_000),
        replace: vec![],
        widen: false,
    };
    // `job_start` holds the source's gate across its one tune of the unheld source
    // (to learn its rate) and the job's lease, which takes that tune. Send `ensure`
    // once the slow tune has begun: it waits on the gate and lands only after the
    // lease, so it finds the job holding the source.
    let ensured = async {
        while port.tunes.load(std::sync::atomic::Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        node.apply(ensure).await
    };
    let (started, ensured) = tokio::join!(node.apply(start), ensured);
    let job: JobId = match started {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    };
    match ensured {
        Err(OpError::Conflict { holders, .. }) => assert_eq!(holders, vec![job.clone()]),
        Ok(OpResult::Tuning(t)) => assert_eq!(t, job_tuning),
        other => panic!("expected Conflict or the job's tuning, got {other:?}"),
    }
    assert_eq!(port.current(), Some(job_tuning));
    let holders: Vec<JobId> = node
        .lease_holders(&SourceId("hackrf0".into()))
        .into_iter()
        .map(|(j, _)| j)
        .collect();
    assert_eq!(holders, vec![job]);
}

/// A stage that runs until cancelled, registered under another stage's kind
/// so graphs naming DSP stages validate in core tests.
struct IdleStage(zeta_core::stage::StageSpec);

impl IdleStage {
    fn new(kind: &'static str, input: StreamKind, output: StreamKind) -> Self {
        Self(zeta_core::stage::StageSpec {
            kind,
            inputs: vec![input],
            outputs: vec![output],
            params_schema: schemars::json_schema!({}),
        })
    }
}

#[async_trait]
impl zeta_core::stage::Stage for IdleStage {
    fn spec(&self) -> &zeta_core::stage::StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<tokio::sync::broadcast::Receiver<zeta_core::stream::Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<zeta_core::stream::StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        _ctx: zeta_core::stage::StageContext,
    ) -> Result<(), zeta_core::stage::StageError> {
        cancel.cancelled().await;
        Err(zeta_core::stage::StageError::Cancelled)
    }
}

#[tokio::test]
async fn job_start_holds_the_gate_through_its_tune_and_lease() {
    let dir = tempfile::tempdir().unwrap();
    let port = Arc::new(WidePort::slow("hackrf0"));
    let mut reg = registry();
    reg.register(Arc::new(IdleStage::new(
        "channel",
        StreamKind::Iq,
        StreamKind::Iq,
    )));
    reg.register(Arc::new(IdleStage::new(
        "nbfm_demod",
        StreamKind::Iq,
        StreamKind::Audio,
    )));
    let node = Node::open(cfg(dir.path()), reg, vec![port.clone()])
        .await
        .unwrap();
    let source = SourceId("hackrf0".into());
    // A: narrow; WidePort grants the requested band, so its pre-tune rate is 12.5 kHz.
    let a = Op::JobStart {
        options: Default::default(),
        kind: JobKind::FmDemod,
        source: source.clone(),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(12_500),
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    // B: 2 MHz around A's band, asked while A's slow tune is under way. A holds the
    // source's gate from its tune through its lease, so B waits behind A (it cannot
    // slip in between and change the capture A's graph was expanded for) and then
    // conflicts with A's narrow lease.
    let wide = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(2_000_000),
    };
    let b = async {
        while port.tunes.load(std::sync::atomic::Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let g = JobKind::Passthrough
            .expand(&source, wide, wide.bandwidth_hz, None, None, None, &modes())
            .unwrap();
        node.job_start("passthrough", source.clone(), wide, g, None, false)
            .await
    };
    let (a, b) = tokio::join!(node.apply(a), b);
    let a = match a {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    };
    assert!(
        matches!(b, Err(zeta_core::node::NodeError::Lease(_))),
        "{b:?}"
    );
    let narrow = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(12_500),
    };
    assert_eq!(port.current(), Some(narrow));
    let rec = node.job_list().into_iter().find(|r| r.id == a).unwrap();
    assert_eq!(rec.state, JobState::Running);
    // Expanded for the narrow capture and never relaunched.
    let out = rec.graph.nodes[0].params["out_rate_hz"].as_u64().unwrap();
    assert!(out <= 12_500, "{out}");
    assert_eq!(node.job_list().len(), 1);
}

fn variants(op: &Value) -> &Vec<Value> {
    op.get("oneOf")
        .or_else(|| op.get("anyOf"))
        .and_then(Value::as_array)
        .expect("op schema has oneOf/anyOf")
}

#[test]
fn every_op_variant_denies_unknown_fields_and_requires_all() {
    let s = schema();
    let vs = variants(&s["op"]);
    assert_eq!(vs.len(), 66, "one schema per Op variant");
    for v in vs {
        assert_eq!(v["additionalProperties"], Value::Bool(false), "{v}");
        let mut props: Vec<&String> = v["properties"]
            .as_object()
            .expect("properties")
            .keys()
            .collect();
        let mut req: Vec<&str> = v["required"]
            .as_array()
            .expect("required")
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        props.sort();
        req.sort();
        assert_eq!(req, props, "{v}");
        assert!(req.contains(&"op"), "{v}");
    }
    let bad = serde_json::json!({"op": "job_list", "extra": 1});
    assert!(serde_json::from_value::<Op>(bad).is_err());
}

/// Members a strict object may leave out, by the end of the object's path: written only
/// when they say something. A replay's record names its capture in `replay`; every other
/// record has none, so a node from before replays still reads it. `transient` is
/// written only on a transient job's record, and `held` only on a held job's, for the
/// same reason. The host record's pipelines and notes leave out what they have not (a
/// CPU row's `device`, an `ok` row's `reason`), so the record reads as spec 5.7's.
const OPTIONAL_MEMBERS: [(&str, &str); 25] = [
    (".$defs.JobRecord", "replay"),
    (".$defs.JobRecord", "transient"),
    (".$defs.JobRecord", "held"),
    // Written only when the job's start asked one, so a build before it reads the rest.
    (".$defs.JobRecord", "speech_level"),
    // The job's resolved options, written only when its row or handler declares any.
    (".$defs.JobRecord", "options"),
    // The job's start named an option itself, written only when it did.
    (".$defs.JobRecord", "options_given"),
    // A handler's declared option: one form or the other (`values`, or `min` and `max`).
    (".$defs.ProgramOption", "values"),
    (".$defs.ProgramOption", "min"),
    (".$defs.ProgramOption", "max"),
    // A program's input names its `gain` only when the row declares one, so a build
    // before it reads the input's other fields.
    (".$defs.ProgramInput", "gain"),
    // A program block's `artefacts` is written only by a row whose program writes
    // files to keep, so the schema leaves it out when the row declares none (the
    // schema's second `ModeDecoder` variant is the program block).
    (".$defs.ModeDecoder.oneOf[1]", "artefacts"),
    // A row's `artefacts` block may leave `when`, `settle_ms` and `max_bytes` to
    // their defaults, so its schema does not require them.
    (".$defs.ProgramArtefacts", "when"),
    (".$defs.ProgramArtefacts", "settle_ms"),
    (".$defs.ProgramArtefacts", "max_bytes"),
    // A row's `status` block names no event field when only the job's context is
    // polled, so `events` is left to its default.
    (".$defs.ProgramStatus", "events"),
    (".$defs.PipelineRecord", "device"),
    (".$defs.PipelineRecord", "reason"),
    (".$defs.PipelineRecord", "output"),
    (".$defs.PipelineRecord", "sources"),
    (".$defs.PipelineRecord", "full_at"),
    // `host`'s `av` holds the record inline (a nullable object).
    (".$defs.HostRecord.properties.av", "notes"),
    // A service's picture: a rate or a row is given only to hold it (ruling R19).
    (".properties.picture", "rate"),
    (".properties.picture", "pipeline"),
    // A handler reports its `options` name only when it declares some (`options`
    // absent from the answer of a handler that has none).
    (".$defs.ModeHandlerInfo", "options"),
    // A version block reports its `exit` only when it names one (absent from a block
    // that takes the default, which a client older than the field can then read).
    (".$defs.VersionProbe", "exit"),
];

/// Every object schema with properties, anywhere under `v` (including `$defs`),
/// forbids extra fields and requires every property but those [`OPTIONAL_MEMBERS`]
/// names.
fn check_strict(v: &Value, path: &str) {
    match v {
        Value::Object(m) => {
            if let Some(Value::Object(props)) = m.get("properties") {
                assert_eq!(
                    m.get("additionalProperties"),
                    Some(&Value::Bool(false)),
                    "{path} allows extra fields"
                );
                let optional = |k: &str| {
                    OPTIONAL_MEMBERS
                        .iter()
                        .any(|(p, f)| path.ends_with(p) && *f == k)
                };
                let mut want: Vec<&str> = props
                    .keys()
                    .map(String::as_str)
                    .filter(|k| !optional(k))
                    .collect();
                let mut req: Vec<&str> = m
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                want.sort();
                req.sort();
                assert_eq!(req, want, "{path} does not require every property");
            }
            for (k, c) in m {
                check_strict(c, &format!("{path}.{k}"));
            }
        }
        Value::Array(a) => a
            .iter()
            .enumerate()
            .for_each(|(i, c)| check_strict(c, &format!("{path}[{i}]"))),
        _ => {}
    }
}

#[test]
fn nested_schemas_are_strict() {
    let s = schema();
    for key in ["op", "result", "error"] {
        check_strict(&s[key], key);
    }
    // Stage params, as `node.schema()["stages"]` publishes them.
    let mut reg = registry();
    reg.register(Arc::new(zeta_core::stream_in::StreamInStage::new()));
    for st in reg.describe().as_array().unwrap() {
        check_strict(&st["params_schema"], &format!("stages.{}", st["kind"]));
    }
    // stream_tail: provenance fields on every frame, and the missed count.
    let fs = &s["result"]["$defs"]["FrameSummary"];
    for f in ["source", "job", "channel"] {
        assert!(fs["properties"].get(f).is_some(), "FrameSummary.{f}: {fs}");
    }
    let frames = variants(&s["result"])
        .iter()
        .find(|v| v["properties"]["result"]["const"] == "frames")
        .expect("frames result variant");
    let value = &frames["properties"]["value"];
    for f in ["frames", "missed"] {
        assert!(value["properties"].get(f).is_some(), "frames.{f}: {value}");
    }
}

/// Whether a unit field's schema `s` is an integer or a `$ref` to a unit type.
/// `Option<T>` (`anyOf` with `null`) and `Claim<T>` (a def whose variants each
/// hold one unit value under `asserted` / `measured`) are unwrapped.
fn unit_typed(s: &Value, defs: &Value) -> bool {
    let is_int =
        |t: &Value| t == "integer" || t.as_array().is_some_and(|a| a.contains(&"integer".into()));
    if is_int(&s["type"]) {
        return true;
    }
    // A list of unit values (`centers_hz`), maybe null (`range_hz`).
    let is_array =
        |t: &Value| t == "array" || t.as_array().is_some_and(|a| a.contains(&"array".into()));
    if is_array(&s["type"]) {
        return unit_typed(&s["items"], defs);
    }
    if let Some(alts) = s["anyOf"].as_array() {
        return alts
            .iter()
            .filter(|a| a["type"] != "null")
            .all(|a| unit_typed(a, defs));
    }
    match s["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        Some("Hz" | "Baud" | "Timestamp") => true,
        Some(n) if n.starts_with("Claim") => defs[n]["oneOf"].as_array().is_some_and(|vs| {
            vs.iter().all(|v| {
                let props = v["properties"].as_object();
                props.is_some_and(|p| p.len() == 1 && p.values().all(|x| unit_typed(x, defs)))
            })
        }),
        _ => false,
    }
}

#[derive(Default)]
struct UnitsSeen {
    hz: usize,
    ns: usize,
    db: usize,
}

fn check_units(v: &Value, defs: &Value, path: &str, seen: &mut UnitsSeen) {
    match v {
        Value::Object(m) => {
            if let Some(Value::Object(props)) = m.get("properties") {
                for (name, s) in props {
                    let unit = ["freq", "rate", "bandwidth", "center"]
                        .iter()
                        .any(|w| name.contains(w))
                        // A source sweep's `calibrated` says its levels are absolute.
                        && name != "calibrated"
                        // A feature record's `symbol_rate_line` names where the rate was read.
                        && name != "symbol_rate_line"
                        // A width rule's `center` is where to centre (`measured`, `dial`).
                        && !(name == "center" && path.ends_with(".ModeWidthRule"))
                        // A service picture's `rate` is a word (`full`, `half`, `keys`, `off`).
                        && !(name == "rate"
                            && (path.ends_with(".ServicePicture") || path.ends_with(".picture")));
                    assert!(
                        !unit || name.ends_with("_hz") || name.ends_with("_baud"),
                        "{path}.{name} is a unit field without _hz/_baud"
                    );
                    let time = [
                        "start",
                        "end",
                        "created",
                        "requested",
                        "earliest",
                        "latest",
                        "time",
                    ]
                    .iter()
                    .any(|w| name.contains(w))
                        // Counts of stream restarts and read timeouts, not times.
                        && !["restarts", "timeouts"].contains(&name.as_str())
                        // A mode row's `time` names the event field holding a time.
                        && !(name == "time" && path.ends_with(".ModeRow"))
                        // `plan_start`'s `started` lists the channels it started, and
                        // `set_stop`'s `ended` the jobs that had already ended.
                        && name != "started"
                        // A program block's `ends` is a yes/no, not a time.
                        && name != "ended"
                        && name != "ends"
                        // A worker record's `starting` is what its start is doing.
                        && name != "starting"
                        // A register link's `far_end` is the site at its other end.
                        && name != "far_end"
                        // `job_start`'s `choose.start` says to start the answer's job.
                        && !(name == "start" && path.ends_with(".properties.choose"));
                    // `_ns` is an instant; `_ms` a duration (a timeout), plain integer.
                    assert!(
                        !time || name.ends_with("_ns") || name.ends_with("_ms"),
                        "{path}.{name} is a time field without _ns/_ms"
                    );
                    // A learned signature's burst shape keeps the feature record's
                    // measured milliseconds (a number, maybe null), not a timeout; a
                    // knowledge `Signature` inlines it as its nullable `burst`; a `classify`
                    // answer's `features` is the feature record itself.
                    let burst = path.ends_with(".Burst")
                        || path.ends_with(".Signature.properties.burst")
                        || path.ends_with(".value.properties.features");
                    // A nullable one (`job_start`'s `dwell_ms`) is an integer or `null`.
                    if name.ends_with("_ms") && !burst {
                        let integer = s["type"] == "integer"
                            || s["type"] == serde_json::json!(["integer", "null"]);
                        assert!(integer, "{path}.{name} is not an integer: {s}");
                    }
                    if ["_hz", "_ns", "_baud"].iter().any(|u| name.ends_with(u)) {
                        assert!(unit_typed(s, defs), "{path}.{name} is not a unit type: {s}");
                    }
                    // `_db` (and a gain's own `db`) is decibels: a number, maybe null.
                    let db = name == "db" || name.ends_with("_db");
                    if db {
                        let number = s["type"] == "number"
                            || s["type"]
                                .as_array()
                                .is_some_and(|a| a.contains(&Value::from("number")));
                        assert!(number, "{path}.{name} is not a number: {s}");
                    }
                    seen.hz += name.ends_with("_hz") as usize;
                    seen.ns += name.ends_with("_ns") as usize;
                    seen.db += db as usize;
                }
            }
            for (k, c) in m {
                check_units(c, defs, &format!("{path}.{k}"), seen);
            }
        }
        Value::Array(a) => a
            .iter()
            .enumerate()
            .for_each(|(i, c)| check_units(c, defs, &format!("{path}[{i}]"), seen)),
        _ => {}
    }
}

#[test]
fn unit_fields_carry_their_unit() {
    let s = schema();
    let mut seen = UnitsSeen::default();
    for key in ["op", "result", "error"] {
        assert!(s[key].is_object(), "schema has {key}");
        check_units(&s[key], &s[key]["$defs"], key, &mut seen);
    }
    assert!(seen.hz > 0, "no _hz field seen");
    assert!(seen.ns > 0, "no _ns field seen");
    assert!(seen.db > 0, "no _db field seen");
}

struct TestProvider;

#[async_trait]
impl KnowledgeProvider for TestProvider {
    fn name(&self) -> &str {
        "test"
    }
    async fn allocations(
        &self,
        region: &str,
        _center_hz: Hz,
        _bandwidth_hz: Hz,
    ) -> Vec<Allocation> {
        vec![Allocation {
            provider: "test".into(),
            region: region.into(),
            min_hz: Hz(144_000_000),
            max_hz: Hz(148_000_000),
            service: "amateur".into(),
            note: None,
            ..Allocation::default()
        }]
    }
    async fn signatures(&self, _center_hz: Hz, _bandwidth_hz: Hz) -> Vec<Signature> {
        vec![]
    }
}

#[tokio::test]
async fn knowledge_lookup_op_returns_allocations_from_provider() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    node.add_knowledge(Arc::new(TestProvider));
    let op = Op::KnowledgeLookup {
        region: "AU".into(),
        center_hz: Hz(144_800_000),
        bandwidth_hz: Hz(25_000),
    };
    let result = node.apply(op).await;
    let v = serde_json::to_value(result.as_ref().unwrap()).unwrap();
    assert_eq!(v["value"]["reach"], Value::Null, "{v}");
    assert_eq!(
        v["value"]["allocations"][0]["distance_km"],
        Value::Null,
        "{v}"
    );
    // An older node's answer, without `reach` or the assignment fields, still loads.
    let old: OpResult = serde_json::from_value(serde_json::json!({
        "result": "knowledge",
        "value": {"allocations": [{"provider": "p", "region": "AU", "min_hz": 1,
            "max_hz": 2, "service": "s", "note": null}], "signatures": []},
    }))
    .unwrap();
    let OpResult::Knowledge {
        allocations: old_allocations,
        reach: None,
        ..
    } = old
    else {
        panic!("{old:?}");
    };
    assert_eq!(old_allocations[0].kind, None);
    assert_eq!(old_allocations[0].emission_decoded, None);
    // An allocation on its own (a static provider's file) loads without them too.
    let a: Allocation = serde_json::from_value(serde_json::json!({"provider": "p",
        "region": "AU", "min_hz": 1, "max_hz": 2, "service": "s", "note": null}))
    .unwrap();
    assert_eq!(a.distance_km, None);
    // ... nor without the register's status and data date.
    let OpResult::Knowledge {
        status: None,
        as_of: None,
        ..
    } = serde_json::from_value(serde_json::json!({
        "result": "knowledge",
        "value": {"allocations": [], "signatures": [], "reach": null},
    }))
    .unwrap()
    else {
        panic!("an older answer loads with no status");
    };
    match result {
        Ok(OpResult::Knowledge {
            allocations,
            signatures,
            reach,
            status,
            as_of,
        }) => {
            assert_eq!(reach, None);
            // No provider describes the band: no register status to give.
            assert_eq!((status, as_of), (None, None));
            assert_eq!(allocations.len(), 1);
            assert_eq!(allocations[0].provider, "test");
            assert_eq!(allocations[0].region, "AU");
            assert!(signatures.is_empty());
        }
        other => panic!("expected Knowledge, got {other:?}"),
    }
}

/// A register that describes every band with `answer`, counting what it is asked.
struct Describing {
    answer: zeta_core::register::RegisterAnswer,
    describes: std::sync::atomic::AtomicUsize,
    others: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl KnowledgeProvider for Describing {
    fn name(&self) -> &str {
        "register"
    }
    fn gives_assignments(&self) -> bool {
        true
    }
    async fn allocations(&self, _: &str, _: Hz, _: Hz) -> Vec<Allocation> {
        self.others
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        vec![]
    }
    async fn signatures(&self, _: Hz, _: Hz) -> Vec<Signature> {
        vec![]
    }
    async fn reach(&self, _: &str, _: Hz, _: Hz) -> Option<zeta_core::reach::Reach> {
        self.others
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        None
    }
    async fn describe(
        &self,
        _: &str,
        _: &zeta_core::register::Signal,
        _: Option<&zeta_core::station::Station>,
    ) -> Option<zeta_core::register::RegisterAnswer> {
        self.describes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(self.answer.clone())
    }
    fn reach_of(
        &self,
        _: &zeta_core::register::RegisterAnswer,
        _: &zeta_core::register::Signal,
        _: Option<&zeta_core::station::Station>,
    ) -> Option<zeta_core::reach::Reach> {
        None
    }
}

#[tokio::test]
async fn knowledge_lookup_asks_a_describing_register_once_and_gives_its_status() {
    use std::sync::atomic::Ordering::SeqCst;
    use zeta_core::register::{RegisterAnswer, RegisterState};
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let mut answer = RegisterAnswer::unreachable("register", "AU", "timed out".into());
    answer.as_of = Some("2026-01-01T00:00:00.000Z".into());
    let p = Arc::new(Describing {
        answer,
        describes: Default::default(),
        others: Default::default(),
    });
    node.add_knowledge(p.clone());
    let op = Op::KnowledgeLookup {
        region: "AU".into(),
        center_hz: Hz(144_800_000),
        bandwidth_hz: Hz(25_000),
    };
    let Ok(OpResult::Knowledge {
        allocations,
        status,
        as_of,
        ..
    }) = node.apply(op).await
    else {
        panic!("expected Knowledge");
    };
    assert_eq!((p.describes.load(SeqCst), p.others.load(SeqCst)), (1, 0));
    assert!(allocations.is_empty());
    let status = status.expect("the register's status");
    assert_eq!(status.state, RegisterState::Unreachable);
    assert_eq!(status.reason.as_deref(), Some("timed out"));
    assert_eq!(as_of.as_deref(), Some("2026-01-01T00:00:00.000Z"));
}

#[tokio::test]
async fn channel_plans_lists_uhf_cb_au() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::ChannelPlans { plans }) = node.apply(Op::ChannelPlans {}).await else {
        panic!("expected ChannelPlans");
    };
    assert_eq!(
        plans.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["uhf_cb_au", "acars_vhf", "ais_vhf"]
    );
    let ais = &plans[2];
    assert_eq!((ais.bandwidth_hz, ais.channels.len()), (Hz(25_000), 2));
    assert_eq!(ais.channels[1].note.as_deref(), Some("channel B, 88B"));
    let p = &plans[0];
    assert_eq!((p.id.as_str(), p.region.as_str()), ("uhf_cb_au", "au"));
    assert_eq!((p.bandwidth_hz, p.adjacent_hz), (Hz(12_500), Hz(12_500)));
    assert_eq!(p.channels.len(), 80);
    let ch = |n| p.channels.iter().find(|c| c.number == n).unwrap();
    assert_eq!(ch(22).note.as_deref(), Some("data, no voice"));
    assert_eq!(ch(20).note, None);
    assert_eq!(ch(20).center_hz, Hz(476_900_000));
    assert!(
        p.channels
            .windows(2)
            .all(|w| w[0].center_hz.0 < w[1].center_hz.0)
    );
    // Wire shape: `note` is required and nullable.
    let v = serde_json::to_value(&plans).unwrap();
    assert!(v[0]["channels"][0].get("note").is_some_and(Value::is_null));
    let s = schema();
    let op = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "channel_plans")
        .expect("channel_plans variant");
    assert_eq!(op["properties"].as_object().unwrap().len(), 1);
    let note = &s["result"]["$defs"]["PlanChannel"]["properties"]["note"];
    assert_eq!(note["type"], serde_json::json!(["string", "null"]));
    let req = s["result"]["$defs"]["PlanChannel"]["required"]
        .as_array()
        .unwrap();
    assert!(req.contains(&"note".into()));
}

#[tokio::test]
async fn classify_op_runs_stub_and_returns_empty_labels() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    node.add_classifier(Arc::new(StubClassifier));
    src.start();
    let selection = selection(&node, 100_000_000, 48_000).await;
    let Ok(OpResult::Classification {
        labels,
        tried,
        allocations,
        origins,
        register,
        features,
        choice,
    }) = node.apply(Op::Classify { selection }).await
    else {
        panic!("expected Classification");
    };
    assert!(labels.is_empty() && tried.is_empty() && allocations.is_empty());
    // The stub measured nothing: no features, and nothing to choose from.
    assert!(features.is_none());
    let choice = choice.expect("classify answers a choice");
    assert!(choice.job.is_none(), "{choice:?}");
    assert_eq!(
        choice.reason.as_deref(),
        Some("layer 1 did not measure the band")
    );
    // No provider describes the band: no register answer.
    assert!(register.is_none());
    // Every classify scores its origins; with no register there are none to light.
    let origins = origins.expect("origins");
    assert!(origins.origins.is_empty() && origins.register_rows.is_none());
}

/// A licence register's answer: one transmitter, 16K0F1D, and one plan row.
struct RegisterProvider;

#[async_trait]
impl KnowledgeProvider for RegisterProvider {
    fn name(&self) -> &str {
        "register"
    }
    async fn allocations(&self, region: &str, center_hz: Hz, _bandwidth_hz: Hz) -> Vec<Allocation> {
        vec![
            Allocation {
                provider: "register".into(),
                region: region.into(),
                min_hz: Hz(center_hz.0 - 8_000),
                max_hz: Hz(center_hz.0 + 8_000),
                service: "assignment".into(),
                note: None,
                kind: Some("assignment".into()),
                licensee: Some("Test Paging Pty Ltd".into()),
                site: Some("Mt Coot-tha".into()),
                distance_km: Some(12.3),
                center_hz: Some(center_hz),
                bandwidth_hz: Some(Hz(16_000)),
                role: Some("tx".into()),
                emission: Some("16K0F1D".into()),
                emission_decoded: zeta_core::emission::parse_emission("16K0F1D"),
                ..Allocation::default()
            },
            Allocation {
                provider: "register".into(),
                region: region.into(),
                min_hz: Hz(center_hz.0 - 1_000_000),
                max_hz: Hz(center_hz.0 + 1_000_000),
                service: "fixed primary".into(),
                note: None,
                kind: Some("plan".into()),
                ..Allocation::default()
            },
        ]
    }
    async fn signatures(&self, _center_hz: Hz, _bandwidth_hz: Hz) -> Vec<Signature> {
        vec![]
    }
}

#[tokio::test]
async fn classify_lists_allocations_beside_the_labels() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    node.add_classifier(Arc::new(StubClassifier));
    node.add_knowledge(Arc::new(RegisterProvider));
    src.start();
    let selection = selection(&node, 100_000_000, 48_000).await;
    let Ok(OpResult::Classification { allocations, .. }) =
        node.apply(Op::Classify { selection }).await
    else {
        panic!("expected Classification");
    };
    // The assignment first, then the plan row.
    assert_eq!(allocations.len(), 2, "{allocations:?}");
    assert_eq!(allocations[1].kind.as_deref(), Some("plan"));
    assert_eq!(
        allocations[0].licensee.as_deref(),
        Some("Test Paging Pty Ltd")
    );
    // An older node's answer, without `allocations`, still loads.
    let old: OpResult = serde_json::from_value(serde_json::json!({
        "result": "classification",
        "value": {"labels": [], "tried": []},
    }))
    .unwrap();
    assert!(matches!(old, OpResult::Classification { allocations, .. } if allocations.is_empty()));
    // A stored `Classification` without `origins` loads with `None`.
    let stored: zeta_core::classify::Classification =
        serde_json::from_value(serde_json::json!({"labels": [], "tried": []})).unwrap();
    assert!(stored.origins.is_none());
    // One stored before the register answer (every other field, no `register`) loads
    // with `None`, as does the op's answer from such a node.
    let stored: zeta_core::classify::Classification = serde_json::from_value(
        serde_json::json!({"labels": [], "tried": [], "allocations": [], "origins": null}),
    )
    .unwrap();
    assert!(stored.register.is_none());
    let old: OpResult = serde_json::from_value(serde_json::json!({
        "result": "classification",
        "value": {"labels": [], "tried": [], "allocations": [], "origins": null},
    }))
    .unwrap();
    assert!(matches!(
        old,
        OpResult::Classification { register: None, .. }
    ));
}

#[tokio::test]
async fn iq_read_rejects_band_outside_ring() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let selection = selection(&node, 433_000_000, 12_500).await;
    match node.apply(Op::IqRead { selection }).await {
        Err(OpError::OutOfRange {
            field,
            value,
            min,
            max,
            ..
        }) => {
            assert_eq!(field, "selection.center_hz");
            assert_eq!(value, 433_000_000);
            // 100 MHz ring at 48 kHz: centres keeping a 12.5 kHz band inside it.
            assert_eq!((min, max), (99_982_250, 100_017_750));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
}

#[tokio::test]
async fn iq_read_rejects_zero_bandwidth() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let selection = selection(&node, 100_000_000, 0).await;
    match node.apply(Op::IqRead { selection }).await {
        Err(OpError::OutOfRange {
            field,
            value,
            min,
            max,
            ..
        }) => {
            assert_eq!(field, "selection.bandwidth_hz");
            assert_eq!((value, min, max), (0, 1, 48_000));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
}

#[tokio::test]
async fn conflict_reports_current_tuning_and_real_options() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    let source = SourceId("hackrf0".into());
    let held = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(200_000),
    };
    let start = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: source.clone(),
        center_hz: held.center_hz,
        bandwidth_hz: held.bandwidth_hz,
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let job = match node.apply(start).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    };
    let ensure = Op::SourceEnsure {
        source: source.clone(),
        center_hz: Hz(433_000_000),
        bandwidth_hz: Hz(200_000),
        replace: vec![],
        widen: false,
    };
    match node.apply(ensure).await {
        Err(OpError::Conflict {
            source: s,
            holders,
            current,
            options,
        }) => {
            assert_eq!(s, source);
            assert_eq!(
                options,
                vec![
                    "stop one of the holders".to_string(),
                    "choose a band inside current".to_string(),
                    format!("retry with replace: [{}]", job.0),
                ]
            );
            assert_eq!(holders, vec![job]);
            assert_eq!(current, held);
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
}

#[tokio::test]
async fn schema_op_lists_registered_stages() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let v = match node.apply(Op::Schema {}).await {
        Ok(OpResult::Schema(v)) => v,
        other => panic!("expected Schema, got {other:?}"),
    };
    for key in ["op", "result", "error"] {
        assert_eq!(v[key], schema()[key], "{key}");
    }
    let stages = v["stages"].as_array().expect("stages array");
    assert_eq!(stages.len(), 1);
    let p = &stages[0];
    assert_eq!(p["kind"], "passthrough");
    assert!(p["inputs"].as_array().unwrap().contains(&"iq".into()));
    assert!(p["outputs"].as_array().unwrap().contains(&"iq".into()));
    assert_eq!(p["params_schema"]["additionalProperties"], false);
    assert!(p["params_schema"]["properties"]["kind"].is_object());
}

#[tokio::test]
async fn reversed_span_is_bad_span_even_before_ring_data() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let selection = Selection {
        source: SourceId("file0".into()),
        span: Span {
            start_ns: Timestamp(2),
            end_ns: Timestamp(1),
        },
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
    };
    assert_eq!(
        node.apply(Op::Classify { selection }).await,
        Err(OpError::Ring {
            detail: zeta_core::ring::RingError::BadSpan {
                start_ns: Timestamp(2),
                end_ns: Timestamp(1)
            }
        })
    );
}

#[tokio::test]
async fn graph_put_rejects_unknown_stage_and_leaves_job_running() {
    use zeta_core::graph::{Graph, GraphError, GraphId, Node as GraphNode, NodeId};
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let start = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: SourceId("file0".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let job = match node.apply(start).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    };
    let before = node.job_list()[0].graph.clone();
    let graph = Graph {
        id: GraphId::new(),
        nodes: vec![GraphNode {
            id: NodeId("x".into()),
            kind: "nope".into(),
            params: serde_json::json!({}),
        }],
        edges: vec![],
    };
    match node
        .apply(Op::GraphPut {
            job: job.clone(),
            graph,
        })
        .await
    {
        Err(OpError::Graph {
            detail: GraphError::UnknownStage { kind, known, .. },
        }) => {
            assert_eq!(kind, "nope");
            assert_eq!(known, vec!["passthrough".to_string()]);
        }
        other => panic!("expected UnknownStage, got {other:?}"),
    }
    let rec = &node.job_list()[0];
    assert_eq!(rec.id, job);
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(rec.graph, before);
    assert_eq!(node.lease_holders(&SourceId("file0".into())).len(), 1);
}

#[test]
fn job_attach_schema_has_a_nullable_language() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_attach")
        .expect("job_attach variant");
    let mut req: Vec<&str> = v["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(
        req,
        [
            "job", "kind", "language", "op", "picture", "service", "sound", "stream"
        ]
    );
    assert_eq!(
        v["properties"]["language"]["type"],
        serde_json::json!(["string", "null"])
    );
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_attach", "kind": "transcribe", "job": "j", "language": null
    }))
    .unwrap();
    assert_eq!(
        op,
        Op::JobAttach {
            kind: JobKind::Transcribe,
            job: JobId("j".into()),
            language: None,
            service: None,
            picture: None,
            sound: None,
            stream: None,
        }
    );
    // `language` is required, if only as null.
    let missing = serde_json::json!({"op": "job_attach", "kind": "transcribe", "job": "j"});
    assert!(serde_json::from_value::<Op>(missing).is_err());
    assert!(JobKind::Transcribe.attachable());
    assert!(!JobKind::WfmDemod.attachable());
}

/// A service picture of a width alone is accepted, by the schema and by the op, and holds
/// neither its rate nor its row; a rate given is held.
#[test]
fn a_service_picture_of_a_width_alone_holds_nothing() {
    let attach = |picture: serde_json::Value| {
        serde_json::json!({
            "op": "job_attach", "kind": "service", "job": "nope", "language": null,
            "stream": null, "service": 1, "sound": null, "picture": picture
        })
    };
    let validator = jsonschema::validator_for(&schema()["op"]).unwrap();
    for picture in [
        serde_json::json!({"width": 640}),
        serde_json::json!({"width": 640, "rate": null, "pipeline": null}),
        serde_json::json!({"width": 640, "rate": "half"}),
    ] {
        let op = attach(picture.clone());
        assert!(
            validator.is_valid(&op),
            "{picture}: {:?}",
            validator
                .iter_errors(&op)
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
        );
        let Op::JobAttach {
            picture: Some(p), ..
        } = serde_json::from_value::<Op>(op).unwrap()
        else {
            panic!("{picture}: a service picture");
        };
        let held = picture.get("rate").is_some_and(|r| !r.is_null());
        assert_eq!(p.rate.is_some(), held, "{picture}");
        assert_eq!(p.pipeline, None);
        assert_eq!(p.width, 640);
    }
    // A width is still needed.
    assert!(!validator.is_valid(&attach(serde_json::json!({"rate": "half"}))));
}

/// A service attach whose `picture` names `pipeline`, on a job that does not exist.
fn attach_service_with(pipeline: &str) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_attach", "kind": "service", "job": "nope", "language": null,
        "stream": null, "service": 1, "sound": null,
        "picture": {"width": 640, "rate": "full", "pipeline": pipeline}
    }))
    .unwrap()
}

#[tokio::test]
async fn a_service_attach_naming_no_row_is_refused_with_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let e = node.apply(attach_service_with("nvenc9")).await.unwrap_err();
    match &e {
        OpError::Unknown {
            field,
            value,
            known,
        } => {
            assert_eq!(
                (field.as_str(), value.as_str()),
                ("picture.pipeline", "nvenc9")
            );
            assert!(known.iter().any(|k| k == "jpeg"), "{known:?}");
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
    assert!(e.to_string().contains("jpeg"), "{e}");
    // A row that exists passes the check, to the job's.
    match node.apply(attach_service_with("jpeg")).await {
        Err(OpError::Unknown { field, .. }) => assert_eq!(field, "job"),
        other => panic!("expected the unknown job, got {other:?}"),
    }
}

#[test]
fn transcribe_expands_attached_to_stream_in_denoise_vad_transcribe() {
    let (job, stream) = (JobId("in".into()), StreamId("s".into()));
    let g = JobKind::Transcribe
        .expand_attached(&AttachTo::new(&job, &stream), "de")
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["stream_in", "denoise", "vad", "transcribe"]);
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"job": "in", "kind": "audio", "stream": "s"})
    );
    assert_eq!(g.nodes[1].params, serde_json::json!({}));
    assert_eq!(g.nodes[2].params, serde_json::json!({}));
    assert_eq!(g.nodes[3].params, serde_json::json!({"language": "de"}));
    assert_eq!(g.edges.len(), 3);
    for (i, e) in g.edges.iter().enumerate() {
        assert_eq!(e.kind, StreamKind::Audio);
        assert_eq!(e.from, g.nodes[i].id);
        assert_eq!(e.to, g.nodes[i + 1].id);
    }
    assert_eq!(
        JobKind::WfmDemod.expand_attached(&AttachTo::new(&job, &stream), "en"),
        Err(OpError::Other {
            message: "wfm_demod is not attachable".into()
        })
    );
    // A transcribe job is never expanded for the radio.
    let t = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
    };
    assert_eq!(
        JobKind::Transcribe.expand(
            &SourceId("s".into()),
            t,
            Hz(48_000),
            None,
            None,
            None,
            &modes()
        ),
        Err(OpError::Other {
            message: "transcribe attaches to a job: use job_attach".into()
        })
    );
}

#[test]
fn spectrum_kind_expands_to_single_fft_node() {
    assert_eq!(JobKind::Spectrum.name(), "spectrum");
    let tuning = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
    };
    let g = JobKind::Spectrum
        .expand(
            &SourceId("file0".into()),
            tuning,
            Hz(48_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes.len(), 1);
    assert!(g.edges.is_empty());
    assert_eq!(g.nodes[0].kind, "fft");
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"size": 1024, "window": "hann", "rows_per_s": 20})
    );
}

#[test]
fn spectrum_expansion_picks_size_from_the_band() {
    let size = |bw: u64| {
        let g = JobKind::Spectrum
            .expand(
                &SourceId("file0".into()),
                Tuning {
                    center_hz: Hz(100_000_000),
                    bandwidth_hz: Hz(bw),
                },
                Hz(bw),
                None,
                None,
                None,
                &modes(),
            )
            .unwrap();
        assert_eq!(g.nodes[0].params["rows_per_s"], 20);
        assert_eq!(g.nodes[0].params["window"], "hann");
        g.nodes[0].params["size"].as_u64().unwrap()
    };
    assert_eq!(size(48_000), 1024);
    assert_eq!(size(24_000_000), 4096);
    assert_eq!(size(50_000_000), 8192);
}

/// A watch's fft targets 1.5 kHz bins (a ~10 kHz sonde spans several), four times a
/// spectrum's resolution: 4096 bins at 6 MHz where a spectrum has 1024.
#[test]
fn watch_expansion_sizes_its_fft_finer_than_a_spectrum() {
    let size = |rate: u64| {
        let g = JobKind::Watch
            .expand(
                &SourceId("file0".into()),
                Tuning {
                    center_hz: Hz(403_000_000),
                    bandwidth_hz: Hz(rate),
                },
                Hz(rate),
                None,
                None,
                None,
                &modes(),
            )
            .unwrap();
        assert_eq!(g.nodes[0].kind, "fft");
        g.nodes[0].params["size"].as_u64().unwrap()
    };
    assert_eq!(size(6_000_000), 4096);
    assert_eq!(size(48_000), 1024);
    assert_eq!(size(20_000_000), 8192);
}

#[test]
fn fm_demod_kind_expands_to_channel_then_nbfm() {
    assert_eq!(JobKind::FmDemod.name(), "fm_demod");
    assert_eq!(
        serde_json::to_value(JobKind::FmDemod).unwrap(),
        serde_json::json!("fm_demod")
    );
    let tuning = Tuning {
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
    };
    let g = JobKind::FmDemod
        .expand(
            &SourceId("file0".into()),
            tuning,
            Hz(48_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.nodes[0].kind, "channel");
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"center_hz": 100_005_000, "bandwidth_hz": 12_500, "out_rate_hz": 48_000})
    );
    assert_eq!(g.nodes[1].kind, "nbfm_demod");
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({"deviation_hz": 5_000, "audio_rate_hz": 48_000, "squelch_db": null, "squelch": true,
            "audio_lowpass_hz": 3_400, "deemphasis_us": 530, "denoise": false})
    );
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
    assert_eq!(g.edges[0].kind, zeta_core::types::StreamKind::Iq);
}

#[test]
fn measure_kind_expands_to_channel_then_measure() {
    assert_eq!(JobKind::Measure.name(), "measure");
    assert_eq!(
        serde_json::to_value(JobKind::Measure).unwrap(),
        serde_json::json!("measure")
    );
    let tuning = Tuning {
        center_hz: Hz(144_812_000),
        bandwidth_hz: Hz(12_500),
    };
    let g = JobKind::Measure
        .expand(
            &SourceId("file0".into()),
            tuning,
            Hz(2_048_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.nodes[0].kind, "channel");
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"center_hz": 144_812_000, "bandwidth_hz": 12_500, "out_rate_hz": 51_200})
    );
    assert_eq!(g.nodes[1].kind, "measure");
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({"bandwidth_hz": 12_500})
    );
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
    assert_eq!(g.edges[0].kind, zeta_core::types::StreamKind::Iq);
    // Channelised, so an unknown source rate is refused.
    assert!(
        JobKind::Measure
            .expand(
                &SourceId("file0".into()),
                tuning,
                Hz(0),
                None,
                None,
                None,
                &modes()
            )
            .is_err()
    );
}

#[test]
fn channel_rate_table() {
    for (rate, bw, want) in [
        (48_000, 12_500, 48_000),
        (12_000, 10_000, 12_000),
        (1_000_000, 12_500, 50_000),
        (2_048_000, 12_500, 51_200),
        (2_400_000, 12_500, 48_000),
        (8_000_000, 12_500, 50_000),
        (10_000_000, 12_500, 50_000),
        (20_000_000, 200_000, 200_000),
        (12_007, 5_000, 12_007),
    ] {
        assert_eq!(channel_rate_hz(rate, bw), want, "{rate} {bw}");
    }
}

#[test]
fn expand_uses_source_rate_for_channel_and_audio() {
    let rates = |g: &zeta_core::graph::Graph| {
        assert_eq!(g.nodes[0].kind, "channel");
        assert_eq!(g.nodes[1].kind, "nbfm_demod");
        (
            g.nodes[0].params["out_rate_hz"].as_u64().unwrap(),
            g.nodes[1].params["audio_rate_hz"].as_u64().unwrap(),
        )
    };
    let src = SourceId("rtl0".into());
    let tuning = Tuning {
        center_hz: Hz(144_800_000),
        bandwidth_hz: Hz(12_500),
    };
    let g = JobKind::FmDemod
        .expand(&src, tuning, Hz(2_048_000), None, None, None, &modes())
        .unwrap();
    assert_eq!(rates(&g), (51_200, AUDIO_RATE_HZ));
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(10_000),
    };
    let g = JobKind::FmDemod
        .expand(&src, tuning, Hz(12_000), None, None, None, &modes())
        .unwrap();
    assert_eq!(rates(&g), (12_000, AUDIO_RATE_HZ));
    let g = JobKind::AprsDecode
        .expand(&src, tuning, Hz(12_000), None, None, None, &modes())
        .unwrap();
    assert_eq!(rates(&g), (12_000, AUDIO_RATE_HZ));
    assert_eq!(g.nodes[1].params["deviation_hz"], 3_000);
}

#[test]
fn bank_served_channel_rate_divides_the_bin_rate() {
    let src = SourceId("b210".into());
    let out = |source_rate: u64, bin_rate: Option<u64>, bw: u64| {
        let tuning = Tuning {
            center_hz: Hz(144_800_000),
            bandwidth_hz: Hz(bw),
        };
        let g = JobKind::FmDemod
            .expand(
                &src,
                tuning,
                Hz(source_rate),
                bin_rate,
                None,
                None,
                &modes(),
            )
            .unwrap();
        g.nodes[0].params["out_rate_hz"].as_u64().unwrap()
    };
    // 2.4 Msps, 8 bins: bin rate 600 kHz. Served by a bin, the channel rate
    // divides the bin rate (50 kHz), not the source rate (48 kHz).
    assert_eq!(out(2_400_000, None, 12_500), 48_000);
    assert_eq!(out(2_400_000, Some(600_000), 12_500), 50_000);
    assert!(600_000 % out(2_400_000, Some(600_000), 12_500) == 0);
    // 8 Msps, 8 bins: bin 1 MHz, bin rate 2 MHz.
    assert_eq!(out(8_000_000, Some(2_000_000), 200_000), 200_000);
    assert_eq!(out(8_000_000, Some(2_000_000), 1_000_000), 1_000_000);
    // Wider than a bin: the source rate decides, as without a bank.
    assert_eq!(
        out(8_000_000, Some(2_000_000), 1_500_000),
        out(8_000_000, None, 1_500_000)
    );
    assert_eq!(out(8_000_000, Some(2_000_000), 1_500_000), 1_600_000);
}

#[test]
fn fm_demod_expansion_outputs_48k_audio() {
    assert_eq!(AUDIO_RATE_HZ, 48_000);
    let tuning = Tuning {
        center_hz: Hz(98_100_000),
        bandwidth_hz: Hz(200_000),
    };
    let g = JobKind::FmDemod
        .expand(
            &SourceId("rtl0".into()),
            tuning,
            Hz(1_000_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes[0].kind, "channel");
    assert_eq!(g.nodes[0].params["out_rate_hz"], 200_000);
    assert_eq!(g.nodes[1].kind, "nbfm_demod");
    assert_eq!(g.nodes[1].params["audio_rate_hz"], 48_000);
}

#[test]
fn expand_rejects_band_wider_than_channel_rate() {
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(20_000),
    };
    let err = JobKind::FmDemod
        .expand(
            &SourceId("kiwi0".into()),
            tuning,
            Hz(12_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap_err();
    assert_eq!(
        err,
        OpError::OutOfRange {
            field: "bandwidth_hz".into(),
            value: 20_000,
            min: 1,
            max: 12_000,
            suggested: None,
            why: None,
        }
    );
}

#[test]
fn expand_rejects_unknown_source_rate() {
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(10_000),
    };
    let err = JobKind::AprsDecode
        .expand(
            &SourceId("kiwi0".into()),
            tuning,
            Hz(0),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap_err();
    assert_eq!(
        err,
        OpError::Other {
            message: "source rate unknown: tune returned bandwidth_hz 0".into(),
        }
    );
}

#[tokio::test]
async fn stream_tail_unknown_stream_lists_known() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let span = Span {
        start_ns: Timestamp(0),
        end_ns: Timestamp(1),
    };
    let prov = |s: &str| zeta_core::types::Provenance {
        source: SourceId(s.into()),
        job: None,
        channel: None,
        span: span.clone(),
    };
    let a = node.bus().register(StreamKind::Event, prov("a"));
    let b = node.bus().register(StreamKind::Audio, prov("b"));
    // The node's own `ops` stream and the replays' feed are always known too.
    let replay = node
        .bus()
        .feed_of(&SourceId(zeta_core::node::REPLAY_SOURCE.into()))
        .unwrap();
    let mut want = vec![a.0, b.0, node.ops_stream().0, replay.0];
    want.sort();
    let op = Op::StreamTail {
        stream: StreamId("nope".into()),
        max_frames: 1,
        timeout_ms: 10,
    };
    match node.apply(op).await {
        Err(OpError::Unknown {
            field,
            value,
            known,
        }) => {
            assert_eq!(field, "stream");
            assert_eq!(value, "nope");
            assert_eq!(known, want);
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
}

fn tail_prov() -> zeta_core::types::Provenance {
    zeta_core::types::Provenance {
        source: SourceId("s".into()),
        job: Some(JobId("j".into())),
        channel: Some(zeta_core::types::ChannelId("c".into())),
        span: Span {
            start_ns: Timestamp(10),
            end_ns: Timestamp(20),
        },
    }
}

#[tokio::test]
async fn stream_tail_times_out_with_empty_when_no_frames() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let id = node.bus().register(StreamKind::Text, tail_prov());
    let t0 = std::time::Instant::now();
    let r = node
        .apply(Op::StreamTail {
            stream: id,
            max_frames: 3,
            timeout_ms: 100,
        })
        .await;
    let took = t0.elapsed();
    assert_eq!(
        r,
        Ok(OpResult::Frames {
            frames: vec![],
            missed: 0
        })
    );
    assert!(took >= Duration::from_millis(100), "{took:?}");
    assert!(took < Duration::from_millis(300), "{took:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_tail_returns_collected_when_stream_closes() {
    use zeta_core::stream::{Frame, Payload};
    let dir = tempfile::tempdir().unwrap();
    let node = Arc::new(
        Node::open(cfg(dir.path()), registry(), vec![])
            .await
            .unwrap(),
    );
    let bus = node.bus();
    let id = bus.register(StreamKind::Text, tail_prov());
    let (n, sid) = (node.clone(), id.clone());
    let t0 = std::time::Instant::now();
    let tail = tokio::spawn(async move {
        n.apply(Op::StreamTail {
            stream: sid,
            max_frames: 10,
            timeout_ms: 5000,
        })
        .await
    });
    // Publish only once the tail has subscribed.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while bus.receiver_count(&id).unwrap_or(0) < 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "tail never subscribed"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for t in ["one", "two"] {
        bus.publish(Frame::new(id.clone(), tail_prov(), Payload::Text(t.into())));
    }
    bus.unregister(&id);
    let (frames, missed) = match tail.await.unwrap() {
        Ok(OpResult::Frames { frames, missed }) => (frames, missed),
        other => panic!("expected Frames, got {other:?}"),
    };
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "closed stream must end the tail"
    );
    assert_eq!(missed, 0);
    assert_eq!(frames.len(), 2);
    for (f, t) in frames.iter().zip(["one", "two"]) {
        assert_eq!(f.stream, id);
        assert_eq!(f.source, SourceId("s".into()));
        assert_eq!(f.job, Some(JobId("j".into())));
        assert_eq!(f.channel, Some(zeta_core::types::ChannelId("c".into())));
        assert_eq!(f.kind, StreamKind::Text);
        assert_eq!((f.start_ns, f.end_ns), (Timestamp(10), Timestamp(20)));
        assert_eq!(f.payload, Value::String(t.into()));
    }
}

#[tokio::test]
async fn stream_tail_counts_missed_frames() {
    use zeta_core::stream::{Frame, Payload};
    let dir = tempfile::tempdir().unwrap();
    let node = Arc::new(
        Node::open(cfg(dir.path()), registry(), vec![])
            .await
            .unwrap(),
    );
    let bus = node.bus();
    let id = bus.register(StreamKind::Text, tail_prov());
    let (n, sid) = (node.clone(), id.clone());
    let tail = tokio::spawn(async move {
        n.apply(Op::StreamTail {
            stream: sid,
            max_frames: 1000,
            timeout_ms: 5000,
        })
        .await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while bus.receiver_count(&id).unwrap_or(0) < 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "tail never subscribed"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Single-threaded runtime: the tail cannot drain while these are
    // published, so it falls more than the bus capacity behind.
    const SENT: u64 = 600;
    for i in 0..SENT {
        bus.publish(Frame::new(
            id.clone(),
            tail_prov(),
            Payload::Text(i.to_string()),
        ));
    }
    bus.unregister(&id);
    let (frames, missed) = match tail.await.unwrap() {
        Ok(OpResult::Frames { frames, missed }) => (frames, missed),
        other => panic!("expected Frames, got {other:?}"),
    };
    assert!(missed > 0, "missed {missed}");
    assert_eq!(frames.len() as u64 + missed, SENT);
    assert_eq!(frames.last().unwrap().payload, Value::String("599".into()));
}

#[tokio::test]
async fn stream_tail_validates_limits() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let id = node.bus().register(StreamKind::Text, tail_prov());
    for (max_frames, timeout_ms, field, value, max) in [
        (0, 10, "max_frames", 0, 1000),
        (1001, 10, "max_frames", 1001, 1000),
        (1, 0, "timeout_ms", 0, 10_000),
        (1, 10_001, "timeout_ms", 10_001, 10_000),
    ] {
        let r = node
            .apply(Op::StreamTail {
                stream: id.clone(),
                max_frames,
                timeout_ms,
            })
            .await;
        assert_eq!(
            r,
            Err(OpError::OutOfRange {
                field: field.into(),
                value,
                min: 1,
                max,
                suggested: None,
                why: None,
            })
        );
    }
}

fn fm_tuning() -> Tuning {
    Tuning {
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
    }
}

#[test]
fn fm_demod_default_deviation_is_5000() {
    let g = JobKind::FmDemod
        .expand(
            &SourceId("file0".into()),
            fm_tuning(),
            Hz(48_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes[1].params["deviation_hz"], 5_000);
    assert_eq!(zeta_core::ops::FM_DEVIATION_DEFAULT_HZ, 5_000);
}

#[test]
fn deviation_param_reaches_nbfm_node() {
    let g = JobKind::FmDemod
        .expand(
            &SourceId("file0".into()),
            fm_tuning(),
            Hz(48_000),
            None,
            Some(Hz(2_500)),
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes[1].params["deviation_hz"], 2_500);
}

#[test]
fn the_builtin_rows_hold_the_old_constants() {
    use zeta_core::ops::demod_defaults;
    let modes = modes();
    let fm = demod_defaults(&modes, "fm_demod");
    assert_eq!(
        (fm.deviation_hz, fm.audio_lowpass_hz, fm.deemphasis_us),
        (Some(5_000), Some(3_400), Some(530))
    );
    let wfm = demod_defaults(&modes, "wfm_demod");
    assert_eq!(
        (wfm.deviation_hz, wfm.deemphasis_us),
        (Some(75_000), Some(50))
    );
    assert_eq!(
        demod_defaults(&modes, "ssb_demod").audio_bandwidth_hz,
        Some(2_800)
    );
    assert_eq!(demod_defaults(&modes, "am_demod").deviation_hz, None);
}

/// A node on the DSP stages with `rows` (file stem, row) in its `--modes-dir`, a source
/// `hackrf0` reaching UHF, and `region` as its station's when given.
async fn demod_node(dir: &Path, rows: &[(&str, Value)], region: Option<&str>) -> Node {
    let modes_dir = dir.join("modes");
    std::fs::create_dir_all(&modes_dir).unwrap();
    for (stem, row) in rows {
        std::fs::write(modes_dir.join(format!("{stem}.json")), row.to_string()).unwrap();
    }
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    let mut c = cfg(dir);
    c.modes_dir = Some(modes_dir);
    let node = Node::open(c, stages, vec![Arc::new(WidePort::new("hackrf0"))])
        .await
        .unwrap();
    if let Some(region) = region {
        node.apply(Op::StationSet {
            lat: -27.3842,
            lon: 153.1175,
            alt_m: 4.0,
            region: region.into(),
            antennas: None,
        })
        .await
        .unwrap();
    }
    node
}

/// The centre of channel 1 of `uhf_cb_au`, from the plans module.
fn cb_centre() -> u64 {
    let plan = zeta_core::plans::plan("uhf_cb_au").unwrap();
    zeta_core::plans::channels(plan)[0].1
}

fn start_at(kind: JobKind, center_hz: u64, deviation_hz: Option<u64>) -> Op {
    let mut op = start_with(kind, deviation_hz);
    if let Op::JobStart {
        center_hz: c,
        bandwidth_hz: b,
        ..
    } = &mut op
    {
        (*c, *b) = (Hz(center_hz), Hz(12_500));
    }
    op
}

/// The record of the job `r` started.
fn started(node: &Node, r: Result<OpResult, OpError>) -> zeta_core::job::JobRecord {
    let Ok(OpResult::Job(id)) = r else {
        panic!("a job: {r:?}");
    };
    node.job_list().into_iter().find(|j| j.id == id).unwrap()
}

#[tokio::test]
async fn a_direct_fm_demod_on_a_plan_channel_gets_the_plans_deviation() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    let r = node
        .apply(start_at(JobKind::FmDemod, cb_centre(), None))
        .await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        2_500
    );
}

#[tokio::test]
async fn an_asked_deviation_beats_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    let r = node
        .apply(start_at(JobKind::FmDemod, cb_centre(), Some(4_000)))
        .await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        4_000
    );
}

#[tokio::test]
async fn a_plan_of_another_region_gives_no_deviation() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], Some("US")).await;
    let r = node
        .apply(start_at(JobKind::FmDemod, cb_centre(), None))
        .await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        5_000
    );
}

fn demod_row(id: &str, builtin: &str, params: Value) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../modes/{builtin}.json"));
    let mut row: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    row["id"] = id.into();
    row["decoder"]["params"] = params;
    row
}

#[tokio::test]
async fn an_operator_row_changes_the_default_deviation() {
    let dir = tempfile::tempdir().unwrap();
    let row = demod_row(
        "fm_demod",
        "fm_demod",
        serde_json::json!({"deviation_hz": 3000}),
    );
    let node = demod_node(dir.path(), &[("fm_demod", row)], None).await;
    // Off any plan: the row's deviation.
    let r = node
        .apply(start_at(JobKind::FmDemod, 100_005_000, None))
        .await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        3_000
    );
}

#[tokio::test]
async fn a_variant_row_starts_with_its_own_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let row = demod_row(
        "fm_narrow",
        "fm_demod",
        serde_json::json!({"deviation_hz": 2000}),
    );
    let node = demod_node(dir.path(), &[("fm_narrow", row)], None).await;
    let kind = JobKind::Mode(zeta_core::modes::ModeId("fm_narrow".into()));
    let r = node.apply(start_at(kind.clone(), 100_005_000, None)).await;
    let rec = started(&node, r);
    assert_eq!(rec.kind, "fm_narrow");
    assert_eq!(rec.graph.nodes[1].kind, "nbfm_demod");
    assert_eq!(rec.graph.nodes[1].params["deviation_hz"], 2_000);
    node.apply(Op::JobStop { job: rec.id }).await.unwrap();
    // The deviation is accepted on a variant of fm_demod, a sideband is not.
    let r = node
        .apply(start_at(kind.clone(), 100_005_000, Some(1_500)))
        .await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        1_500
    );
    let mut ssb = start_at(kind, 100_005_000, None);
    if let Op::JobStart { sideband, .. } = &mut ssb {
        *sideband = Some(Sideband::Lsb);
    }
    match node.apply(ssb).await {
        Err(OpError::Other { message }) => {
            assert!(message.starts_with("sideband applies only"), "{message}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_variant_row_on_a_plan_channel_gets_the_plans_deviation() {
    let dir = tempfile::tempdir().unwrap();
    let row = demod_row(
        "fm_narrow",
        "fm_demod",
        serde_json::json!({"deviation_hz": 2000}),
    );
    let node = demod_node(dir.path(), &[("fm_narrow", row)], None).await;
    let kind = JobKind::Mode(zeta_core::modes::ModeId("fm_narrow".into()));
    let r = node.apply(start_at(kind, cb_centre(), None)).await;
    assert_eq!(
        started(&node, r).graph.nodes[1].params["deviation_hz"],
        2_500,
        "a builtin fm_demod row takes the plan's, as fm_demod does"
    );
}

fn start_with(kind: JobKind, deviation_hz: Option<u64>) -> Op {
    Op::JobStart {
        options: Default::default(),
        kind,
        source: SourceId("hackrf0".into()),
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
        deviation_hz,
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    }
}

/// `job_start` of `kind` on `hackrf0` at `center_hz` asking `speech_level`.
fn start_levelled(kind: JobKind, center_hz: u64, speech_level: Option<Levelling>) -> Op {
    let mut op = start_at(kind, center_hz, None);
    if let Op::JobStart {
        speech_level: s, ..
    } = &mut op
    {
        *s = speech_level;
    }
    op
}

/// `plan_start` of `kind` on channel 1 of `uhf_cb_au` on `hackrf0` asking `speech_level`.
fn plan_levelled(kind: JobKind, speech_level: Option<Levelling>) -> Op {
    Op::PlanStart {
        plan: "uhf_cb_au".into(),
        channels: Some(vec![1]),
        group: None,
        kind,
        source: SourceId("hackrf0".into()),
        deviation_hz: None,
        sideband: None,
        speech_level,
        attach: None,
        language: None,
        replace: vec![],
    }
}

/// The `level` param of `rec`'s decode node (a voice row's one node after its channel),
/// absent when the node has none.
fn decode_level(rec: &zeta_core::job::JobRecord) -> Option<Value> {
    rec.graph
        .nodes
        .iter()
        .find(|n| n.kind.ends_with("_decode"))
        .unwrap_or_else(|| panic!("a decode node: {:?}", rec.graph))
        .params
        .get("level")
        .cloned()
}

/// The P25 row as an operator wrote it in `--modes-dir` before `speech_level`, under its
/// own id: a vocoder stage, and neither the default nor the placeholder.
fn p25_row_before_speech_level(id: &str) -> Value {
    let mut row: Value =
        serde_json::from_str(include_str!("../../../modes/p25_decode.json")).unwrap();
    row["id"] = id.into();
    row.as_object_mut().unwrap().remove("speech_level");
    row["decoder"]["nodes"][1]["params"]
        .as_object_mut()
        .unwrap()
        .remove("level");
    row
}

#[tokio::test]
async fn speech_level_is_refused_on_a_kind_without_vocoder_speech() {
    let dir = tempfile::tempdir().unwrap();
    let old = "old_p25_decode";
    let node = demod_node(dir.path(), &[(old, p25_row_before_speech_level(old))], None).await;
    let old = JobKind::from_name(old).unwrap();
    for kind in [JobKind::FmDemod, JobKind::PocsagDecode, old.clone()] {
        let refusal = Err(OpError::Other {
            message: format!("speech_level: {} has no vocoder speech", kind.name()),
        });
        let r = node
            .apply(start_levelled(
                kind.clone(),
                cb_centre(),
                Some(Levelling::Off),
            ))
            .await;
        assert_eq!(r, refusal, "job_start {kind:?}");
        let r = node
            .apply(plan_levelled(kind.clone(), Some(Levelling::Off)))
            .await;
        assert_eq!(r, refusal, "plan_start {kind:?}");
    }
    assert!(node.job_list().is_empty(), "nothing started");
    // Without one, the operator's row runs, its decode node levelled by the stage's
    // default (no `level` param).
    let r = node.apply(start_levelled(old, cb_centre(), None)).await;
    let rec = started(&node, r);
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(decode_level(&rec), None);
}

#[tokio::test]
async fn a_job_keeps_the_speech_level_it_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    let dmr = JobKind::from_name("dmr_decode").unwrap();
    let r = node
        .apply(start_levelled(dmr, 420_000_000, Some(Levelling::Off)))
        .await;
    let rec = started(&node, r);
    assert_eq!(decode_level(&rec), Some("off".into()));
    assert_eq!(rec.speech_level, Some(Levelling::Off));
    let Ok(OpResult::Jobs(jobs)) = node.apply(Op::JobList { all: false }).await else {
        panic!("job_list");
    };
    let listed = serde_json::to_value(&jobs).unwrap();
    assert_eq!(listed[0]["speech_level"], "off", "{listed}");
    // A retune expands the graph again, from the record.
    let r = node
        .apply(Op::JobRetune {
            job: rec.id.clone(),
            center_hz: Hz(420_025_000),
            bandwidth_hz: Hz(12_500),
            bin_hz: None,
            replace: vec![],
        })
        .await;
    assert_eq!(r, Ok(OpResult::Job(rec.id.clone())));
    let rec = node
        .job_list()
        .into_iter()
        .find(|j| j.id == rec.id)
        .unwrap();
    assert_eq!(rec.tuning.center_hz, Hz(420_025_000));
    assert_eq!(decode_level(&rec), Some("off".into()));
    assert_eq!(rec.speech_level, Some(Levelling::Off));
}

/// A second start of a running voice job is a duplicate whatever it asks, saying the
/// running job's settings: the policy and the speech level for DMR, the speech level
/// alone (the row's default when the job asked none) for M17.
#[tokio::test]
async fn a_repeat_start_says_the_running_speech_level() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    let duplicate = |r: Result<OpResult, OpError>| match r {
        Err(OpError::Duplicate { message, .. }) => message,
        r => panic!("a duplicate: {r:?}"),
    };
    let dmr = JobKind::from_name("dmr_decode").unwrap();
    let first = started(
        &node,
        node.apply(start_levelled(
            dmr.clone(),
            420_000_000,
            Some(Levelling::Off),
        ))
        .await,
    );
    let again = node
        .apply(start_levelled(dmr, 420_000_000, Some(Levelling::Auto)))
        .await;
    assert_eq!(
        duplicate(again),
        format!(
            "an identical dmr_decode already runs on hackrf0 at 420000000/12500 Hz as job {} \
             (audio_policy first_active, speech_level off; a start with replace naming it \
             changes the policy and the speech level)",
            first.id.0
        )
    );
    let m17 = JobKind::from_name("m17_decode").unwrap();
    let first = started(
        &node,
        node.apply(start_levelled(m17.clone(), 420_000_000, None))
            .await,
    );
    let again = node
        .apply(start_levelled(m17, 420_000_000, Some(Levelling::Auto)))
        .await;
    assert_eq!(
        duplicate(again),
        format!(
            "an identical m17_decode already runs on hackrf0 at 420000000/12500 Hz as job {} \
             (speech_level off; a start with replace naming it changes the speech level)",
            first.id.0
        )
    );
}

#[tokio::test]
async fn a_job_left_on_the_rows_default_follows_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    let m17 = JobKind::from_name("m17_decode").unwrap();
    let r = node.apply(start_levelled(m17, 420_000_000, None)).await;
    let rec = started(&node, r);
    // M17's row says `off` until it has been heard.
    assert_eq!(decode_level(&rec), Some("off".into()));
    assert_eq!(rec.speech_level, None);
    let written = serde_json::to_value(&rec).unwrap();
    assert!(written.get("speech_level").is_none(), "{written}");
    let on_disk: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join(format!("state/jobs/{}.json", rec.id.0))).unwrap(),
    )
    .unwrap();
    assert!(on_disk.get("speech_level").is_none(), "{on_disk}");
}

#[test]
fn a_null_speech_level_is_not_serialised() {
    let dmr = || JobKind::from_name("dmr_decode").unwrap();
    let op = serde_json::to_value(start_levelled(dmr(), 420_000_000, None)).unwrap();
    assert!(op.get("speech_level").is_none(), "{op}");
    let op =
        serde_json::to_value(start_levelled(dmr(), 420_000_000, Some(Levelling::Auto))).unwrap();
    assert_eq!(op["speech_level"], "auto", "{op}");
    let op = serde_json::to_value(plan_levelled(dmr(), None)).unwrap();
    assert!(op.get("speech_level").is_none(), "{op}");
    let op = serde_json::to_value(plan_levelled(dmr(), Some(Levelling::Off))).unwrap();
    assert_eq!(op["speech_level"], "off", "{op}");
    // A request that leaves it out reads `null`, and both read back.
    let v = serde_json::json!({"op":"job_start","kind":"dmr_decode","source":"hackrf0",
        "center_hz":420_000_000,"bandwidth_hz":12_500,"deviation_hz":null,"sideband":null,
        "elastic":false,"replace":[]});
    let op: Op = serde_json::from_value(v).unwrap();
    assert!(
        matches!(
            op,
            Op::JobStart {
                speech_level: None,
                ..
            }
        ),
        "{op:?}"
    );
    for v in [
        serde_json::to_value(start_levelled(dmr(), 420_000_000, Some(Levelling::Off))).unwrap(),
        serde_json::to_value(plan_levelled(dmr(), Some(Levelling::Off))).unwrap(),
    ] {
        let op: Op = serde_json::from_value(v).unwrap();
        assert!(
            matches!(
                op,
                Op::JobStart {
                    speech_level: Some(Levelling::Off),
                    ..
                } | Op::PlanStart {
                    speech_level: Some(Levelling::Off),
                    ..
                }
            ),
            "{op:?}"
        );
    }
}

/// Both ops describe `speech_level` as nullable, `auto` or `off`, and require it right
/// after `job_start`'s `audio_policy` (after `plan_start`'s `sideband`), as `dwell_scale`
/// is required: the guide lists it. A request from before it still reads (see
/// [`a_null_speech_level_is_not_serialised`]).
#[test]
fn job_start_and_plan_start_schemas_require_a_nullable_speech_level() {
    let s = schema();
    for (op, after) in [("job_start", "audio_policy"), ("plan_start", "sideband")] {
        let v = variants(&s["op"])
            .iter()
            .find(|v| v["properties"]["op"]["const"] == op)
            .expect("variant");
        let p = &v["properties"]["speech_level"];
        assert_eq!(
            p["type"],
            serde_json::json!(["string", "null"]),
            "{op}: {p}"
        );
        assert_eq!(
            p["enum"],
            serde_json::json!(["auto", "off", null]),
            "{op}: {p}"
        );
        assert!(p.get("default").is_none(), "{op}: {p}");
        let req = v["required"].as_array().unwrap();
        let at = req.iter().position(|f| f == "speech_level");
        let at = at.unwrap_or_else(|| panic!("{op}: {req:?}"));
        assert_eq!(req[at - 1], after, "{op}: {req:?}");
    }
}

#[tokio::test]
async fn plan_regions_match_case_insensitively() {
    for region in ["au", "AU", "Au"] {
        let dir = tempfile::tempdir().unwrap();
        let node = demod_node(dir.path(), &[], Some(region)).await;
        let r = node
            .apply(start_at(JobKind::FmDemod, cb_centre(), None))
            .await;
        assert_eq!(
            started(&node, r).graph.nodes[1].params["deviation_hz"],
            2_500,
            "{region}"
        );
    }
}

/// No `world` plan carries a deviation, so what is checked is that a `world` plan
/// applies in any region: the plan is found for a station in `US`.
#[test]
fn a_world_plan_applies_in_any_region() {
    let plan = zeta_core::plans::plan("acars_vhf").unwrap();
    assert_eq!(plan.region, "world");
    assert_eq!(plan.deviation_hz, None);
    let centre = zeta_core::plans::channels(plan)[0].1;
    for region in ["US", "au", "EU"] {
        let (found, _) = zeta_core::plans::plan_channel_at(centre, region).expect(region);
        assert_eq!(found.id, "acars_vhf", "{region}");
    }
    // A plan of one region is not found from another.
    let cb = zeta_core::plans::channels(zeta_core::plans::plan("uhf_cb_au").unwrap())[0].1;
    assert!(zeta_core::plans::plan_channel_at(cb, "US").is_none());
}

#[tokio::test]
async fn a_start_differing_only_by_an_implicit_default_is_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let node = demod_node(dir.path(), &[], None).await;
    // Off any plan the default deviation is 5000 Hz; asking for it is the same job.
    let r = node
        .apply(start_at(JobKind::FmDemod, 100_005_000, None))
        .await;
    let first = started(&node, r).id;
    match node
        .apply(start_at(JobKind::FmDemod, 100_005_000, Some(5_000)))
        .await
    {
        Err(OpError::Duplicate { job, .. }) => assert_eq!(job, first),
        other => panic!("expected a duplicate, got {other:?}"),
    }
}

#[tokio::test]
async fn deviation_out_of_range_names_field() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    // 5 Hz is below 100; the x1000 suggestion (5000 Hz) is in range.
    match node.apply(start_with(JobKind::FmDemod, Some(5))).await {
        Err(OpError::OutOfRange {
            field,
            value,
            min,
            max,
            suggested,
            ..
        }) => {
            assert_eq!(field, "deviation_hz");
            assert_eq!((value, min, max), (5, 100, 75_000));
            assert_eq!(suggested, Some(5_000));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
    assert!(matches!(
        node.apply(start_with(JobKind::FmDemod, Some(75_001))).await,
        Err(OpError::OutOfRange { .. })
    ));
}

#[tokio::test]
async fn deviation_on_other_kind_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    for kind in [JobKind::Measure, JobKind::AprsDecode] {
        match node.apply(start_with(kind.clone(), Some(5_000))).await {
            Err(OpError::Other { message }) => {
                assert!(
                    message.starts_with("deviation_hz applies only"),
                    "{message}"
                );
                assert!(message.contains(kind.name()), "{message}");
            }
            other => panic!("expected Other, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn am_demod_rejects_deviation_hz() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    match node.apply(start_with(JobKind::AmDemod, Some(5_000))).await {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            "deviation_hz applies only to kinds fm_demod and wfm_demod; pass null (kind is am_demod)"
        ),
        other => panic!("expected Other, got {other:?}"),
    }
}

#[test]
fn demod_graphs_carry_the_squelch_params() {
    let tuning = Tuning {
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
    };
    let src = SourceId("file0".into());
    for (kind, demod) in [
        (JobKind::FmDemod, "nbfm_demod"),
        (JobKind::AmDemod, "am_demod"),
    ] {
        let g = kind
            .expand(&src, tuning, Hz(48_000), None, None, None, &modes())
            .unwrap();
        let n = g.nodes.iter().find(|n| n.kind == demod).expect(demod);
        assert_eq!(n.params["squelch_db"], serde_json::Value::Null, "{kind:?}");
        assert!(n.params.get("squelch_db").is_some(), "{kind:?}");
        assert_eq!(n.params["squelch"], true, "{kind:?}");
        // A resumed job expanded again keeps what `graph_put` set.
        let mut stored = g.clone();
        for m in stored.nodes.iter_mut().filter(|m| m.kind == demod) {
            m.params["squelch_db"] = (-70).into();
            m.params["squelch"] = false.into();
        }
        let again = kind
            .reexpand(
                &src,
                tuning,
                Hz(96_000),
                None,
                &stored,
                StartOpts::default(),
                &Default::default(),
                &modes(),
            )
            .unwrap();
        let n = again.nodes.iter().find(|n| n.kind == demod).expect(demod);
        assert_eq!(n.params["squelch_db"], -70, "{kind:?}");
        assert_eq!(n.params["squelch"], false, "{kind:?}");
        // A graph stored before the squelch (no such params) expands with the defaults.
        let mut old = g.clone();
        for m in old.nodes.iter_mut().filter(|m| m.kind == demod) {
            let o = m.params.as_object_mut().unwrap();
            o.remove("squelch_db");
            o.remove("squelch");
        }
        let again = kind
            .reexpand(
                &src,
                tuning,
                Hz(96_000),
                None,
                &old,
                StartOpts::default(),
                &Default::default(),
                &modes(),
            )
            .unwrap();
        let n = again.nodes.iter().find(|n| n.kind == demod).expect(demod);
        assert_eq!(n.params["squelch"], true, "{kind:?}");
    }
    // job_start carries no squelch field (the user's call: always on, automatic).
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    assert!(v["properties"].get("squelch_db").is_none(), "{v}");
    assert!(v["properties"].get("squelch").is_none(), "{v}");
}

#[test]
fn job_start_schema_requires_nullable_deviation() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req = v["required"].as_array().unwrap();
    assert!(req.contains(&"deviation_hz".into()), "{v}");
    let ty = &v["properties"]["deviation_hz"]["type"];
    assert_eq!(ty, &serde_json::json!(["integer", "null"]), "{v}");
}

#[test]
fn job_start_schema_requires_elastic_and_source_list_lists_it() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req = v["required"].as_array().unwrap();
    assert!(req.contains(&"elastic".into()), "{v}");
    assert_eq!(v["properties"]["elastic"]["type"], "boolean", "{v}");
    let si = &s["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"]
            .as_array()
            .unwrap()
            .contains(&"elastic".into()),
        "{si}"
    );
    assert_eq!(si["properties"]["elastic"]["type"], "array", "{si}");
    let rec = &s["result"]["$defs"]["JobRecord"];
    assert!(
        rec["required"]
            .as_array()
            .unwrap()
            .contains(&"elastic".into()),
        "{rec}"
    );
}

#[test]
fn job_start_and_source_ensure_schema_require_replace() {
    let s = schema();
    for op in ["job_start", "source_ensure"] {
        let v = variants(&s["op"])
            .iter()
            .find(|v| v["properties"]["op"]["const"] == op)
            .expect("variant");
        let req = v["required"].as_array().unwrap();
        assert!(req.contains(&"replace".into()), "{op}: {v}");
        assert_eq!(v["properties"]["replace"]["type"], "array", "{op}: {v}");
    }
    let v = serde_json::json!({"op":"source_ensure","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("replace"), "{e}");
    let v = serde_json::json!({"op":"job_start","kind":"passthrough","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,
        "elastic":false});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("replace"), "{e}");
}

#[test]
fn job_start_without_deviation_key_is_rejected() {
    let v = serde_json::json!({"op":"job_start","kind":"passthrough","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("deviation_hz"), "{e}");
    let v = serde_json::json!({"op":"job_start","kind":"passthrough","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("sideband"), "{e}");
    let v = serde_json::json!({"op":"job_start","kind":"passthrough","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("elastic"), "{e}");
    let ok = serde_json::json!({"op":"job_start","kind":"passthrough","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,
        "elastic":false,"replace":[]});
    assert!(serde_json::from_value::<Op>(ok).is_ok());
}

#[tokio::test]
async fn source_list_reports_fault() {
    let dir = tempfile::tempdir().unwrap();
    let wide = Arc::new(WidePort::new("hackrf0"));
    *wide.fault.lock().unwrap() = Some("device gone".into());
    let (_src, file) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![wide, file])
        .await
        .unwrap();
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    let fault = |id: &str| v.iter().find(|s| s.id.0 == id).unwrap().fault.clone();
    assert_eq!(fault("hackrf0"), Some("device gone".into()));
    assert_eq!(fault("file0"), None);
    let json = serde_json::to_value(&v).unwrap();
    assert!(
        json.as_array()
            .unwrap()
            .iter()
            .any(|s| s["fault"].is_null())
    );
    // Required and nullable in the result schema.
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"fault".into()),
        "{si}"
    );
    assert_eq!(
        si["properties"]["fault"]["type"],
        serde_json::json!(["string", "null"]),
        "{si}"
    );
}

/// A `SourceInfo` from a node older than `worker` (a federated source listed by
/// an older node) deserialises with `worker: None`; the schema still marks it
/// required, as every node of this version writes it.
#[tokio::test]
async fn source_info_without_worker_deserialises_with_none() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, file) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![file])
        .await
        .unwrap();
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    let mut json = serde_json::to_value(&v[0]).unwrap();
    json.as_object_mut().unwrap().remove("worker").unwrap();
    let back: zeta_core::ops::SourceInfo = serde_json::from_value(json).unwrap();
    assert_eq!(back.worker, None);
    assert_eq!(back, v[0]);
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"]
            .as_array()
            .unwrap()
            .contains(&"worker".into()),
        "{si}"
    );
}

/// A `SourceInfo` from a node older than `sweeps` (a federated source listed by
/// an older node) deserialises with no sweepers; a node of this version lists
/// none for a source no scan sweeps on.
#[tokio::test]
async fn a_source_record_without_sweeps_still_parses() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, file) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![file])
        .await
        .unwrap();
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    assert!(v[0].sweeps.is_empty());
    let mut json = serde_json::to_value(&v[0]).unwrap();
    assert_eq!(json["sweeps"], serde_json::json!([]), "{json}");
    json.as_object_mut().unwrap().remove("sweeps").unwrap();
    let back: zeta_core::ops::SourceInfo = serde_json::from_value(json).unwrap();
    assert!(back.sweeps.is_empty());
    assert_eq!(back, v[0]);
}

/// A ring from a node older than `held_s`, `run_s` and `gaps` still parses (a federated
/// source listed by an older node); the schema still requires all three.
#[test]
fn a_ring_without_held_run_and_gaps_still_parses() {
    let mut json = serde_json::json!({"seconds": 30.0, "held_s": 12.5, "run_s": 4.0, "gaps": 2});
    for k in ["held_s", "run_s", "gaps"] {
        json.as_object_mut().unwrap().remove(k).unwrap();
    }
    let back: zeta_core::ops::RingInfo = serde_json::from_value(json).unwrap();
    assert_eq!(back.seconds, 30.0);
    assert_eq!((back.held_s, back.run_s, back.gaps), (0.0, 0.0, 0));
    let ri = &schema()["result"]["$defs"]["SourceInfo"]["properties"]["ring"];
    for k in ["held_s", "run_s", "gaps"] {
        assert!(
            ri["required"].as_array().unwrap().contains(&k.into()),
            "{ri}"
        );
    }
}

/// Every node of this version writes `sweeps`, so the result schema requires it.
#[test]
fn the_source_list_schema_requires_sweeps() {
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"]
            .as_array()
            .unwrap()
            .contains(&"sweeps".into()),
        "{si}"
    );
    assert_eq!(si["properties"]["sweeps"]["type"], "array", "{si}");
}

/// `source_list` items carry `stats`: required, nullable (`null` for a source
/// that keeps no stream statistics, such as a recording), and when present an
/// object with every field required and `measured_rate_hz` nullable.
#[tokio::test]
async fn source_list_carries_nullable_stats() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, file) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![file])
        .await
        .unwrap();
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    assert_eq!(v[0].stats, None);
    assert_eq!(v[0].worker, None);
    let json = serde_json::to_value(&v).unwrap();
    assert!(json[0].get("worker").is_some_and(Value::is_null), "{json}");
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"]
            .as_array()
            .unwrap()
            .contains(&"worker".into()),
        "{si}"
    );
    let worker = &si["properties"]["worker"];
    let ty = worker["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{worker}"));
    assert!(ty.contains(&Value::from("null")), "{worker}");
    assert!(ty.contains(&Value::from("object")), "{worker}");
    let wi = worker;
    let mut req: Vec<&str> = wi["required"]
        .as_array()
        .unwrap_or_else(|| panic!("{wi}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(
        req,
        [
            "attachment",
            "link_measure",
            "pid",
            "restarts",
            "since_ns",
            "starting",
            "transport",
            "transport_dropped"
        ],
        "{wi}"
    );
    let json = serde_json::to_value(&v).unwrap();
    assert!(json[0].get("stats").is_some_and(Value::is_null), "{json}");
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"stats".into()),
        "{si}"
    );
    let stats = &si["properties"]["stats"];
    let ty = stats["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{stats}"));
    assert!(ty.contains(&Value::from("null")), "{stats}");
    assert!(ty.contains(&Value::from("object")), "{stats}");
    let mut req: Vec<&str> = stats["required"]
        .as_array()
        .unwrap_or_else(|| panic!("{stats}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(
        req,
        [
            "measured_rate_hz",
            "overflows",
            "restarts",
            "timeouts",
            "tune_gaps"
        ],
        "{stats}"
    );
    let rate = stats["properties"]["measured_rate_hz"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{stats}"));
    assert!(rate.contains(&Value::from("null")), "{stats}");
}

/// `source_list` items carry `bank`: required, nullable, and when present an object
/// with `bin_hz` and `consumers` required and nothing else.
#[test]
fn source_list_schema_has_a_nullable_bank() {
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"bank".into()),
        "{si}"
    );
    let bank = &si["properties"]["bank"];
    let ty = bank["type"].as_array().unwrap_or_else(|| panic!("{bank}"));
    assert!(ty.contains(&Value::from("null")), "{bank}");
    assert!(ty.contains(&Value::from("object")), "{bank}");
    let mut req: Vec<&str> = bank["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(req, ["bin_hz", "consumers", "dropped"], "{bank}");
    assert_eq!(bank["additionalProperties"], Value::Bool(false), "{bank}");
}

/// `source_pin` requires `source`, `center_hz`, `bandwidth_hz` and `replace`;
/// `source_unpin` requires `source`; `source_list` items carry a nullable `pin`.
#[test]
fn source_pin_and_unpin_schema_require_every_field_and_source_list_has_a_nullable_pin() {
    let s = schema();
    let fields = |op: &str| {
        let v = variants(&s["op"])
            .iter()
            .find(|v| v["properties"]["op"]["const"] == op)
            .unwrap_or_else(|| panic!("{op} variant"))
            .clone();
        let mut req: Vec<String> = v["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
        req.sort();
        req
    };
    assert_eq!(
        fields("source_pin"),
        ["bandwidth_hz", "center_hz", "op", "replace", "source"]
    );
    assert_eq!(fields("source_unpin"), ["op", "source"]);
    let v = serde_json::json!({"op":"source_pin","source":"s",
        "center_hz":100_000_000,"bandwidth_hz":48_000});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("replace"), "{e}");
    let v = serde_json::json!({"op":"source_unpin"});
    let e = serde_json::from_value::<Op>(v).unwrap_err().to_string();
    assert!(e.contains("source"), "{e}");
    let si = &s["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"pin".into()),
        "{si}"
    );
    let ty = si["properties"]["pin"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{si}"));
    assert!(ty.contains(&Value::from("null")), "{si}");
    assert!(ty.contains(&Value::from("object")), "{si}");
}

/// `source_set_gain` requires `source` and `gain_db` (a number or `null`);
/// `GainInfo`'s fields are all required, `db` nullable; `source_list` items carry
/// a nullable `gain`.
#[test]
fn source_set_gain_schema_requires_every_field_and_gain_info_is_nullable_db() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "source_set_gain")
        .expect("source_set_gain variant")
        .clone();
    let mut req: Vec<&str> = v["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(req, ["gain_db", "op", "source"]);
    let ty = v["properties"]["gain_db"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{v}"));
    assert!(ty.contains(&Value::from("number")), "{v}");
    assert!(ty.contains(&Value::from("null")), "{v}");
    let e = serde_json::from_value::<Op>(serde_json::json!({"op":"source_set_gain","source":"s"}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("gain_db"), "{e}");
    let op: Op = serde_json::from_value(
        serde_json::json!({"op":"source_set_gain","source":"s","gain_db":null}),
    )
    .unwrap();
    assert_eq!(
        op,
        Op::SourceSetGain {
            source: SourceId("s".into()),
            gain_db: None
        }
    );
    let e = serde_json::from_value::<Op>(
        serde_json::json!({"op":"source_set_gain","source":"s","gain_db":1,"db":1}),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("db"), "{e}");

    let gi = &s["result"]["$defs"]["GainInfo"];
    let mut req: Vec<&str> = gi["required"]
        .as_array()
        .unwrap_or_else(|| panic!("{gi}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(
        req,
        ["automatic", "automatic_available", "db", "max_db", "min_db"]
    );
    assert_eq!(gi["additionalProperties"], Value::Bool(false), "{gi}");
    let ty = gi["properties"]["db"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{gi}"));
    assert!(ty.contains(&Value::from("null")), "{gi}");
    let si = &s["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"gain".into()),
        "{si}"
    );
    let ty = si["properties"]["gain"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{si}"));
    assert!(ty.contains(&Value::from("null")), "{si}");
}

/// `source_set_input` round-trips its JSON and requires `source`, `channel` and
/// `antenna`; `source_list` items carry a nullable, required `input`.
#[test]
fn source_set_input_round_trips_and_requires_every_field() {
    let wire =
        serde_json::json!({"op":"source_set_input","source":"b","channel":1,"antenna":"RX2"});
    let op: Op = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(
        op,
        Op::SourceSetInput {
            source: SourceId("b".into()),
            channel: 1,
            antenna: "RX2".into(),
        }
    );
    assert_eq!(op.name(), "source_set_input");
    assert_eq!(serde_json::to_value(&op).unwrap(), wire);
    let e = serde_json::from_value::<Op>(
        serde_json::json!({"op":"source_set_input","source":"b","channel":1}),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("antenna"), "{e}");

    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "source_set_input")
        .expect("source_set_input variant")
        .clone();
    let mut req: Vec<&str> = v["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    req.sort();
    assert_eq!(req, ["antenna", "channel", "op", "source"]);
    let si = &s["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"input".into()),
        "{si}"
    );
    let ty = si["properties"]["input"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{si}"));
    assert!(ty.contains(&Value::from("null")), "{si}");
}

/// Fields that serialize `null` say so in their schema: `"null"` is in the
/// `type` of each.
#[test]
fn nullable_fields_have_null_in_schema_type() {
    let s = schema();
    let paths = [
        "/result/$defs/Allocation/properties/note",
        "/result/$defs/Provenance/properties/job",
        "/result/$defs/Provenance/properties/channel",
        "/result/$defs/FrameSummary/properties/job",
        "/result/$defs/FrameSummary/properties/channel",
        "/result/$defs/SourceInfo/properties/current",
        "/result/$defs/SourceInfo/properties/pin",
        "/result/$defs/SourceInfo/properties/gain",
        "/result/$defs/GainInfo/properties/db",
        "/result/$defs/SourceInfo/properties/fault",
        "/error/oneOf/0/properties/suggested",
    ];
    for p in paths {
        let f = s.pointer(p).unwrap_or_else(|| panic!("{p} missing"));
        let ty = f["type"].as_array().unwrap_or_else(|| panic!("{p}: {f}"));
        assert!(ty.contains(&Value::from("null")), "{p}: {f}");
    }
    assert_eq!(
        s.pointer("/error/oneOf/0/properties/error/const"),
        Some(&Value::from("out_of_range")),
        "oneOf/0 is OutOfRange"
    );
}

/// `capture_rate_hz` is always written, so required and nullable like `input`; a record
/// written before it existed loads with `None`.
#[test]
fn job_record_capture_rate_is_required_nullable_and_defaults_to_none() {
    let rec = &schema()["result"]["$defs"]["JobRecord"];
    assert!(
        rec["required"]
            .as_array()
            .unwrap()
            .contains(&"capture_rate_hz".into()),
        "{rec}"
    );
    let ty = rec["properties"]["capture_rate_hz"]["type"]
        .as_array()
        .unwrap_or_else(|| panic!("{rec}"));
    assert!(ty.contains(&Value::from("integer")), "{rec}");
    assert!(ty.contains(&Value::from("null")), "{rec}");
    let v = serde_json::json!({
        "format": 1,
        "id": "01J00000000000000000000000",
        "kind": "passthrough",
        "graph": {"id": "g", "nodes": [], "edges": []},
        "source": "s",
        "tuning": {"center_hz": 1, "bandwidth_hz": 1},
        "state": {"status": "running"},
        "context": {},
        "created_ns": 0,
        "input": null
    });
    let r: zeta_core::job::JobRecord = serde_json::from_value(v).unwrap();
    assert_eq!(r.capture_rate_hz, None);
}

#[test]
fn wfm_expansion_is_channel_then_wfm_demod() {
    assert_eq!(JobKind::WfmDemod.name(), "wfm_demod");
    assert_eq!(
        serde_json::to_value(JobKind::WfmDemod).unwrap(),
        serde_json::json!("wfm_demod")
    );
    let tuning = Tuning {
        center_hz: Hz(104_900_000),
        bandwidth_hz: Hz(200_000),
    };
    for (deviation, want) in [(None, 75_000), (Some(Hz(50_000)), 50_000)] {
        let g = JobKind::WfmDemod
            .expand(
                &SourceId("b210".into()),
                tuning,
                Hz(1_000_000),
                None,
                deviation,
                None,
                &modes(),
            )
            .unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.nodes[0].kind, "channel");
        assert_eq!(
            g.nodes[0].params,
            serde_json::json!({"center_hz": 104_900_000, "bandwidth_hz": 200_000, "out_rate_hz": 200_000})
        );
        assert_eq!(g.nodes[1].kind, "wfm_demod");
        assert_eq!(
            g.nodes[1].params,
            serde_json::json!({"deviation_hz": want, "audio_rate_hz": 48_000, "deemphasis_us": 50,
                "stereo": false})
        );
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].from, g.nodes[0].id);
        assert_eq!(g.edges[0].to, g.nodes[1].id);
        assert_eq!(g.edges[0].kind, StreamKind::Iq);
    }
}

#[test]
fn am_expansion_is_channel_then_am_demod() {
    assert_eq!(JobKind::AmDemod.name(), "am_demod");
    assert_eq!(
        serde_json::to_value(JobKind::AmDemod).unwrap(),
        serde_json::json!("am_demod")
    );
    let tuning = Tuning {
        center_hz: Hz(121_500_000),
        bandwidth_hz: Hz(10_000),
    };
    let g = JobKind::AmDemod
        .expand(
            &SourceId("b210".into()),
            tuning,
            Hz(48_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert_eq!(g.nodes.len(), 2);
    assert_eq!(g.nodes[0].kind, "channel");
    assert_eq!(g.nodes[1].kind, "am_demod");
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({"audio_rate_hz": 48_000, "squelch_db": null, "squelch": true, "denoise": false})
    );
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
    assert_eq!(g.edges[0].kind, StreamKind::Iq);
}

#[test]
fn ssb_expansion_defaults_to_usb() {
    assert_eq!(JobKind::SsbDemod.name(), "ssb_demod");
    assert_eq!(
        serde_json::to_value(JobKind::SsbDemod).unwrap(),
        serde_json::json!("ssb_demod")
    );
    let tuning = Tuning {
        center_hz: Hz(14_200_000),
        bandwidth_hz: Hz(3_000),
    };
    for (sideband, name) in [
        (None, "usb"),
        (Some(Sideband::Usb), "usb"),
        (Some(Sideband::Lsb), "lsb"),
    ] {
        let g = JobKind::SsbDemod
            .expand(
                &SourceId("kiwi".into()),
                tuning,
                Hz(48_000),
                None,
                None,
                sideband,
                &modes(),
            )
            .unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.nodes[0].kind, "channel");
        assert_eq!(g.nodes[1].kind, "ssb_demod");
        assert_eq!(
            g.nodes[1].params,
            serde_json::json!({"sideband": name, "audio_rate_hz": AUDIO_RATE_HZ, "audio_bandwidth_hz": 2_800, "denoise": false})
        );
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].from, g.nodes[0].id);
        assert_eq!(g.edges[0].to, g.nodes[1].id);
        assert_eq!(g.edges[0].kind, StreamKind::Iq);
    }
}

#[tokio::test]
async fn job_start_rejects_sideband_on_other_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    let op: Op = serde_json::from_value(serde_json::json!({"op":"job_start","kind":"fm_demod",
        "source":"hackrf0","center_hz":100_005_000,"bandwidth_hz":12_500,
        "deviation_hz":null,"sideband":"usb","elastic":false,"replace":[]}))
    .unwrap();
    match node.apply(op).await {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            "sideband applies only to kind ssb_demod; pass null (kind is fm_demod)"
        ),
        other => panic!("expected Other, got {other:?}"),
    }
    // deviation_hz stays null-only for ssb_demod.
    match node.apply(start_with(JobKind::SsbDemod, Some(5_000))).await {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            "deviation_hz applies only to kinds fm_demod and wfm_demod; pass null (kind is ssb_demod)"
        ),
        other => panic!("expected Other, got {other:?}"),
    }
}

/// `job_start`'s `options` is required and an object of name to value, or `null`, and
/// required after `needs` as the guide lists it; a request from before it reads it as
/// `{}`, and an explicit `null` reads the same.
#[test]
fn job_start_schema_requires_options_after_needs() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req = v["required"].as_array().unwrap();
    assert!(req.contains(&"options".into()), "{v}");
    let want = req
        .iter()
        .position(|r| r == "needs")
        .and_then(|i| req.get(i + 1));
    assert_eq!(want, Some(&serde_json::json!("options")), "{v}");
    let p = &v["properties"]["options"];
    assert_eq!(p["type"], serde_json::json!(["object", "null"]), "{v}");
    // A request from before the field still reads, as `{}`.
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "dmr_decode", "source": "hackrf0",
        "center_hz": 420_000_000, "bandwidth_hz": 12_500, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": []
    }))
    .unwrap();
    assert!(
        matches!(op, Op::JobStart { ref options, .. } if options.is_empty()),
        "{op:?}"
    );
    // A request that names none with an explicit `null` reads the same.
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "dmr_decode", "source": "hackrf0",
        "center_hz": 420_000_000, "bandwidth_hz": 12_500, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": [], "options": null
    }))
    .unwrap();
    assert!(
        matches!(op, Op::JobStart { ref options, .. } if options.is_empty()),
        "{op:?}"
    );
}

#[test]
fn job_start_schema_has_nullable_sideband() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req = v["required"].as_array().unwrap();
    assert!(req.contains(&"sideband".into()), "{v}");
    let p = &v["properties"]["sideband"];
    assert_eq!(p["type"], serde_json::json!(["string", "null"]), "{v}");
    assert_eq!(p["enum"], serde_json::json!(["usb", "lsb", null]), "{v}");
    assert_eq!(
        serde_json::to_value(Sideband::Lsb).unwrap(),
        serde_json::json!("lsb")
    );
}

#[test]
fn pocsag_decode_expands_channel_to_decoder() {
    let src = SourceId("b210".into());
    let tuning = Tuning {
        center_hz: Hz(152_000_000),
        bandwidth_hz: Hz(12_500),
    };
    assert_eq!(JobKind::PocsagDecode.name(), "pocsag_decode");
    let g = JobKind::PocsagDecode
        .expand(&src, tuning, Hz(48_000), None, None, None, &modes())
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "pocsag_decode"]);
    assert_eq!(g.nodes[1].params, serde_json::json!({}));
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].kind, StreamKind::Iq);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
}

#[test]
fn rds_decode_expands_channel_to_decoder() {
    let src = SourceId("b210".into());
    let tuning = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(200_000),
    };
    assert_eq!(JobKind::RdsDecode.name(), "rds_decode");
    let g = JobKind::RdsDecode
        .expand(&src, tuning, Hz(240_000), None, None, None, &modes())
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "rds_decode"]);
    assert_eq!(g.nodes[1].params, serde_json::json!({}));
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].kind, StreamKind::Iq);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
}

/// `adsb_decode`'s program row: a channel at the narrowest exact divisor of the source
/// rate (the adaptor resamples to dump1090's 2.4 MHz) into `external_decode`.
#[test]
fn adsb_row_expands_to_channel_then_external_decode() {
    let src = SourceId("b210".into());
    assert_eq!(JobKind::AdsbDecode.name(), "adsb_decode");
    let modes = modes();
    // (source rate, band, the channel's out_rate_hz)
    for (rate, bw, want) in [
        (2_400_000u64, 2_400_000u64, Some(2_400_000u64)),
        (2_048_000, 2_000_000, Some(2_048_000)),
        (8_000_000, 2_400_000, None),
    ] {
        let tuning = Tuning {
            center_hz: Hz(1_090_000_000),
            bandwidth_hz: Hz(bw),
        };
        let g = JobKind::AdsbDecode
            .expand(&src, tuning, Hz(rate), None, None, None, &modes)
            .unwrap();
        let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
        assert_eq!(kinds, ["channel", "external_decode"]);
        let out = g.nodes[0].params["out_rate_hz"].as_u64().unwrap();
        assert_eq!(out, channel_rate_hz(rate, bw), "{rate} {bw}");
        if let Some(want) = want {
            assert_eq!(out, want, "{rate} {bw}");
        }
        assert_eq!(rate % out, 0, "{rate} {bw}: {out} divides the source rate");
        assert!(out >= bw, "{rate} {bw}: {out}");
        assert_eq!(
            g.nodes[0].params,
            serde_json::json!({"center_hz": 1_090_000_000, "bandwidth_hz": bw, "out_rate_hz": out})
        );
        assert_eq!(
            g.nodes[1].params,
            serde_json::json!({"mode": "adsb_decode", "bandwidth_hz": bw})
        );
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].kind, StreamKind::Iq);
        assert_eq!(g.edges[0].from, g.nodes[0].id);
        assert_eq!(g.edges[0].to, g.nodes[1].id);
    }
}

#[test]
fn adsb_expand_refuses_narrow_band() {
    let src = SourceId("b210".into());
    let tuning = Tuning {
        center_hz: Hz(1_090_000_000),
        bandwidth_hz: Hz(1_000_000),
    };
    match JobKind::AdsbDecode.expand(&src, tuning, Hz(8_000_000), None, None, None, &modes()) {
        Err(OpError::OutOfRange {
            field,
            value,
            min,
            max,
            suggested,
            ..
        }) => {
            assert_eq!(field, "bandwidth_hz");
            assert_eq!(value, 1_000_000);
            assert_eq!(min, 2_000_000);
            assert_eq!(max, 8_000_000);
            assert_eq!(suggested, Some(2_400_000));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
}

#[test]
fn acars_decode_expands_channel_to_decoder() {
    let src = SourceId("b210".into());
    let tuning = Tuning {
        center_hz: Hz(131_550_000),
        bandwidth_hz: Hz(10_000),
    };
    assert_eq!(JobKind::AcarsDecode.name(), "acars_decode");
    let g = JobKind::AcarsDecode
        .expand(&src, tuning, Hz(240_000), None, None, None, &modes())
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "acars_decode"]);
    assert_eq!(g.nodes[1].params, serde_json::json!({}));
    assert_eq!(g.edges.len(), 1);
    assert_eq!(g.edges[0].kind, StreamKind::Iq);
    assert_eq!(g.edges[0].from, g.nodes[0].id);
    assert_eq!(g.edges[0].to, g.nodes[1].id);
}

/// An `fm_demod` at `center_hz` on a 1 024 000 Hz capture whose bank has 256 000 Hz bins.
fn cb_graph(center_hz: u64) -> zeta_core::graph::Graph {
    let tuning = Tuning {
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(12_500),
    };
    JobKind::FmDemod
        .expand(
            &SourceId("b210".into()),
            tuning,
            Hz(1_024_000),
            Some(256_000),
            None,
            None,
            &modes(),
        )
        .unwrap()
}

#[test]
fn plan_channels_carry_the_guard() {
    let g = cb_graph(476_887_500);
    assert_eq!(g.nodes[0].kind, "channel");
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"center_hz": 476_887_500, "bandwidth_hz": 12_500, "out_rate_hz": 51_200, "wide_hz": 37_500})
    );
    assert_eq!(g.nodes[1].kind, "nbfm_demod");
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({
            "deviation_hz": 5_000, "audio_rate_hz": 48_000, "squelch_db": null, "squelch": true,
            "guard_hz": 12_500, "guard_db": 12, "channel_hz": 12_500,
            "audio_lowpass_hz": 3_400, "deemphasis_us": 530, "denoise": false,
        })
    );
    // Too narrow a channel rate for three raster steps: no guard.
    let narrow = JobKind::FmDemod
        .expand(
            &SourceId("b210".into()),
            Tuning {
                center_hz: Hz(476_887_500),
                bandwidth_hz: Hz(12_500),
            },
            Hz(25_000),
            None,
            None,
            None,
            &modes(),
        )
        .unwrap();
    assert!(narrow.nodes[0].params.get("wide_hz").is_none());
    assert!(narrow.nodes[1].params.get("guard_hz").is_none());
}

#[test]
fn off_plan_graphs_are_unchanged() {
    use zeta_core::graph::{Edge, Graph, GraphId, Node as GraphNode, NodeId, same_pipeline};
    // Plan 12's graph, literally, plus the voice shaping fm_demod carries since 2026-11-01.
    let (channel, demod) = (NodeId::new(), NodeId::new());
    let plan12 = Graph {
        id: GraphId::new(),
        nodes: vec![
            GraphNode {
                id: channel.clone(),
                kind: "channel".into(),
                params: serde_json::json!({"center_hz": 147_050_000, "bandwidth_hz": 12_500, "out_rate_hz": 51_200}),
            },
            GraphNode {
                id: demod.clone(),
                kind: "nbfm_demod".into(),
                params: serde_json::json!({"deviation_hz": 5_000, "audio_rate_hz": 48_000, "squelch_db": null, "squelch": true,
                    "audio_lowpass_hz": 3_400, "deemphasis_us": 530, "denoise": false}),
            },
        ],
        edges: vec![Edge {
            from: channel,
            to: demod,
            kind: zeta_core::types::StreamKind::Iq,
        }],
    };
    let g = cb_graph(147_050_000);
    assert!(same_pipeline(&g, &plan12), "{g:?}");
}

#[test]
fn reexpand_carries_the_guard_params() {
    let src = SourceId("b210".into());
    let tuning = Tuning {
        center_hz: Hz(476_887_500),
        bandwidth_hz: Hz(12_500),
    };
    let mut stored = cb_graph(476_887_500);
    for n in stored.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
        n.params["guard_hz"] = serde_json::Value::Null;
        n.params["guard_db"] = 20.into();
    }
    let again = JobKind::FmDemod
        .reexpand(
            &src,
            tuning,
            Hz(512_000),
            None,
            &stored,
            StartOpts::default(),
            &Default::default(),
            &modes(),
        )
        .unwrap();
    let demod = &again.nodes[1].params;
    assert!(
        demod.get("guard_hz").is_some_and(|v| v.is_null()),
        "{demod}"
    );
    assert_eq!(demod["guard_db"], 20, "{demod}");
    assert_eq!(demod["channel_hz"], 12_500, "{demod}");
    assert_eq!(again.nodes[0].params["wide_hz"], 37_500);
    // A graph stored before the guard (plan 12) gains it on re-expansion.
    let mut old = cb_graph(476_887_500);
    old.nodes[0]
        .params
        .as_object_mut()
        .unwrap()
        .remove("wide_hz");
    for k in ["guard_hz", "guard_db", "channel_hz"] {
        old.nodes[1].params.as_object_mut().unwrap().remove(k);
    }
    let again = JobKind::FmDemod
        .reexpand(
            &src,
            tuning,
            Hz(512_000),
            None,
            &old,
            StartOpts::default(),
            &Default::default(),
            &modes(),
        )
        .unwrap();
    assert_eq!(again.nodes[1].params["guard_hz"], 12_500);
    assert_eq!(again.nodes[0].params["wide_hz"], 37_500);
}

/// `cb_graph(476_900_000)` as an operator put it: squelch -70 dB and no guard.
fn operator_stored() -> zeta_core::graph::Graph {
    let mut stored = cb_graph(476_900_000);
    for n in stored.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
        n.params["squelch_db"] = (-70).into();
        n.params["guard_hz"] = serde_json::Value::Null;
    }
    stored
}

fn retune_expand(tuning: Tuning) -> zeta_core::graph::Graph {
    JobKind::FmDemod
        .reexpand_carrying(
            &SourceId("b210".into()),
            tuning,
            Hz(1_024_000),
            Some(256_000),
            &operator_stored(),
            StartOpts::default(),
            &Default::default(),
            &modes(),
            &zeta_core::ops::RETUNE_CARRIED_PARAMS,
        )
        .unwrap()
}

fn plan_tuning(center_hz: u64, bandwidth_hz: u64) -> Tuning {
    Tuning {
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
    }
}

#[test]
fn reexpand_carrying_squelch_only_rederives_the_guard_at_the_new_band() {
    let g = retune_expand(plan_tuning(476_887_500, 12_500));
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"center_hz": 476_887_500, "bandwidth_hz": 12_500, "out_rate_hz": 51_200, "wide_hz": 37_500})
    );
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({
            "deviation_hz": 5_000, "audio_rate_hz": 48_000, "squelch_db": -70, "squelch": true,
            "guard_hz": 12_500, "guard_db": 12, "channel_hz": 12_500,
            "audio_lowpass_hz": 3_400, "deemphasis_us": 530, "denoise": false,
        })
    );
}

#[test]
fn reexpand_carrying_squelch_only_drops_the_guard_off_plan() {
    let g = retune_expand(plan_tuning(476_905_000, 12_500));
    assert!(g.nodes[0].params.get("wide_hz").is_none(), "{g:?}");
    for k in ["guard_hz", "guard_db", "channel_hz"] {
        assert!(g.nodes[1].params.get(k).is_none(), "{k}: {g:?}");
    }
    assert_eq!(g.nodes[1].params["squelch_db"], -70);
}

#[test]
fn a_width_preset_on_a_plan_channel_changes_channel_hz_and_wide_hz() {
    let g = retune_expand(plan_tuning(476_900_000, 25_000));
    assert_eq!(g.nodes[0].params["bandwidth_hz"], 25_000);
    assert_eq!(g.nodes[0].params["wide_hz"], 50_000);
    assert_eq!(g.nodes[1].params["channel_hz"], 25_000);
    assert_eq!(g.nodes[1].params["guard_hz"], 12_500);
}

/// The mode registry a node with the DSP stages loads: every embedded row ready.
fn modes() -> zeta_core::modes::ModeRegistry {
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    zeta_core::modes::ModeRegistry::load(&stages, None)
}

/// Plan 15's `aprs_decode`, `pocsag_decode`, `rds_decode` and `acars_decode` arms of
/// `JobKind::expand`, verbatim, at the channel rate `out` that `expand` picks.
fn legacy_expand(kind: &JobKind, tuning: Tuning, out: u64) -> zeta_core::graph::Graph {
    use zeta_core::graph::{Edge, Graph, GraphId, Node as GraphNode, NodeId};
    match kind {
        JobKind::AprsDecode => {
            let (channel, demod, decode) = (NodeId::new(), NodeId::new(), NodeId::new());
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
                        id: demod.clone(),
                        kind: "nbfm_demod".into(),
                        // The decoder reads every block, however weak: no squelch.
                        params: serde_json::json!({
                            "deviation_hz": 3_000,
                            "audio_rate_hz": AUDIO_RATE_HZ,
                            "squelch_db": null,
                            "squelch": false,
                        }),
                    },
                    GraphNode {
                        id: decode.clone(),
                        kind: "aprs_decode".into(),
                        params: serde_json::json!({}),
                    },
                ],
                edges: vec![
                    Edge {
                        from: channel,
                        to: demod.clone(),
                        kind: StreamKind::Iq,
                    },
                    Edge {
                        from: demod,
                        to: decode,
                        kind: StreamKind::Audio,
                    },
                ],
            }
        }
        JobKind::PocsagDecode => {
            let (channel, decode) = (NodeId::new(), NodeId::new());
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
                        id: decode.clone(),
                        kind: "pocsag_decode".into(),
                        params: serde_json::json!({}),
                    },
                ],
                edges: vec![Edge {
                    from: channel,
                    to: decode,
                    kind: StreamKind::Iq,
                }],
            }
        }
        JobKind::RdsDecode => {
            let (channel, decode) = (NodeId::new(), NodeId::new());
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
                        id: decode.clone(),
                        kind: "rds_decode".into(),
                        params: serde_json::json!({}),
                    },
                ],
                edges: vec![Edge {
                    from: channel,
                    to: decode,
                    kind: StreamKind::Iq,
                }],
            }
        }
        JobKind::AcarsDecode => {
            let (channel, decode) = (NodeId::new(), NodeId::new());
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
                        id: decode.clone(),
                        kind: "acars_decode".into(),
                        params: serde_json::json!({}),
                    },
                ],
                edges: vec![Edge {
                    from: channel,
                    to: decode,
                    kind: StreamKind::Iq,
                }],
            }
        }
        other => panic!("no legacy arm for {other:?}"),
    }
}

/// The four in-crate decoder kinds expand from their rows to exactly plan 15's graphs,
/// on a bank bin and on the source rate.
#[test]
fn decoder_rows_expand_to_todays_graphs() {
    let src = SourceId("b210".into());
    let modes = modes();
    let cases = [
        (144_800_000u64, 12_500u64, 2_048_000u64, Some(256_000u64)),
        (104_900_000, 200_000, 2_048_000, None),
    ];
    for kind in [
        JobKind::AprsDecode,
        JobKind::PocsagDecode,
        JobKind::RdsDecode,
        JobKind::AcarsDecode,
    ] {
        for (center, bw, rate, bin_rate) in cases {
            let tuning = Tuning {
                center_hz: Hz(center),
                bandwidth_hz: Hz(bw),
            };
            let out = match bin_rate {
                Some(b) if bw <= b / 2 => channel_rate_hz(b, bw),
                _ => channel_rate_hz(rate, bw),
            };
            let g = kind
                .expand(&src, tuning, Hz(rate), bin_rate, None, None, &modes)
                .unwrap();
            let want = legacy_expand(&kind, tuning, out);
            assert!(
                zeta_core::graph::same_pipeline(&g, &want),
                "{kind:?} {center} {bw}: {g:?}\nwant {want:?}"
            );
            // Fresh ids, as the arms gave: no template id leaks into the job's graph.
            for n in &g.nodes {
                assert!(!["channel", "demod", "decode"].contains(&n.id.0.as_str()));
            }
        }
    }
}

/// `job_start` of an id no row has names the ids the registry has, and tunes nothing.
#[tokio::test]
async fn an_unknown_mode_id_names_the_known_ids() {
    let dir = tempfile::tempdir().unwrap();
    let mut stages = registry();
    zeta_dsp::register_all(&mut stages);
    let port = Arc::new(WidePort::new("rtl0"));
    let node = Node::open(cfg(dir.path()), stages, vec![port.clone() as Arc<dyn Port>])
        .await
        .unwrap();
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "nonesuch_decode", "source": "rtl0",
        "center_hz": 929_612_500u64, "bandwidth_hz": 25_000, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": [],
    }))
    .unwrap();
    match node.apply(op).await {
        Err(OpError::Unknown {
            field,
            value,
            known,
        }) => {
            assert_eq!(field, "kind");
            assert_eq!(value, "nonesuch_decode");
            assert!(known.iter().any(|k| k == "fm_demod"), "{known:?}");
            assert!(known.iter().any(|k| k == "pocsag_decode"), "{known:?}");
            assert!(!known.iter().any(|k| k == "transcribe"), "{known:?}");
        }
        other => panic!("expected unknown, got {other:?}"),
    }
    assert!(node.job_list().is_empty());
    assert_eq!(port.current(), None);
}

/// A row's `band.range_hz` bounds only what identify tries: `job_start` runs the row
/// wherever it is asked to, here POCSAG between its VHF and UHF ranges.
#[tokio::test]
async fn job_start_runs_a_row_outside_its_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let mut stages = registry();
    zeta_dsp::register_all(&mut stages);
    let port = Arc::new(WidePort::new("rtl0"));
    let node = Node::open(cfg(dir.path()), stages, vec![port.clone() as Arc<dyn Port>])
        .await
        .unwrap();
    let pocsag = node.modes();
    let pocsag = pocsag.get("pocsag_decode").unwrap();
    let range = serde_json::to_value(&pocsag.row.band).unwrap()["range_hz"].clone();
    assert_eq!(
        range,
        serde_json::json!([
            [138_000_000, 175_000_000],
            [450_000_000, 470_000_000],
            [927_340_000, 936_660_000]
        ])
    );
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "pocsag_decode", "source": "rtl0",
        "center_hz": 300_000_000u64, "bandwidth_hz": 12_500, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": [],
    }))
    .unwrap();
    let id = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected a job, got {other:?}"),
    };
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(rec.state, JobState::Running, "{rec:?}");
    assert_eq!(rec.tuning.center_hz, Hz(300_000_000));
    node.job_stop(&id).await.unwrap();
}

/// `dwell_scale` is `identify`'s alone and takes 1 to 6: anything else is refused before
/// anything is tuned or started.
#[tokio::test]
async fn job_start_refuses_a_dwell_scale_out_of_range_or_on_another_kind() {
    let dir = tempfile::tempdir().unwrap();
    let port = Arc::new(WidePort::new("rtl0"));
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![port.clone() as Arc<dyn Port>],
    )
    .await
    .unwrap();
    let start = |kind: &str, scale: u64| -> Op {
        serde_json::from_value(serde_json::json!({
            "op": "job_start", "kind": kind, "source": "rtl0",
            "center_hz": 100_000_000u64, "bandwidth_hz": 12_500, "deviation_hz": null,
            "sideband": null, "dwell_scale": scale, "elastic": false, "replace": [],
        }))
        .unwrap()
    };
    for scale in [0, 7] {
        match node.apply(start("identify", scale)).await {
            Err(OpError::OutOfRange {
                field, min, max, ..
            }) => assert_eq!((field.as_str(), min, max), ("dwell_scale", 1, 6)),
            other => panic!("dwell_scale {scale}: expected out_of_range, got {other:?}"),
        }
    }
    match node.apply(start("passthrough", 2)).await {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            "dwell_scale applies only to kind identify; pass null (kind is passthrough)"
        ),
        other => panic!("expected other, got {other:?}"),
    }
    assert!(node.job_list().is_empty());
    assert_eq!(port.current(), None);
}

/// A `job_start` without a `dwell_scale` is written without the field, so an older node
/// (which refuses a field it does not know) still takes it; one with a scale names it.
#[test]
fn a_job_start_without_a_dwell_scale_is_written_without_it() {
    let start = |dwell_scale| Op::JobStart {
        options: Default::default(),
        kind: JobKind::Identify,
        source: SourceId("rtl0".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(12_500),
        deviation_hz: None,
        sideband: None,
        dwell_ms: None,
        average: None,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: None,
        dwell_scale,
        elastic: false,
        replace: vec![],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let plain = serde_json::to_value(start(None)).unwrap();
    assert!(plain.get("dwell_scale").is_none(), "{plain}");
    assert_eq!(serde_json::from_value::<Op>(plain).unwrap(), start(None));
    let scaled = serde_json::to_value(start(Some(3))).unwrap();
    assert_eq!(scaled["dwell_scale"], 3, "{scaled}");
    assert_eq!(
        serde_json::from_value::<Op>(scaled).unwrap(),
        start(Some(3))
    );
}

/// Built-in kinds keep their wire names; any other lowercase id is a mode; anything
/// else does not deserialise.
#[test]
fn job_kind_roundtrips_built_ins_and_mode_ids() {
    use zeta_core::modes::ModeId;
    for (wire, kind) in [
        ("passthrough", JobKind::Passthrough),
        ("fm_demod", JobKind::FmDemod),
        ("pocsag_decode", JobKind::PocsagDecode),
        ("adsb_decode", JobKind::AdsbDecode),
        ("transcribe", JobKind::Transcribe),
        ("flex_decode", JobKind::Mode(ModeId("flex_decode".into()))),
        ("m17", JobKind::Mode(ModeId("m17".into()))),
    ] {
        let v = serde_json::Value::from(wire);
        assert_eq!(serde_json::from_value::<JobKind>(v.clone()).unwrap(), kind);
        assert_eq!(serde_json::to_value(&kind).unwrap(), v);
        assert_eq!(kind.name(), wire);
        assert_eq!(JobKind::from_name(wire), Some(kind));
    }
    for bad in ["Nope", "", "9lives", "flex-decode", "a b"] {
        assert!(
            serde_json::from_value::<JobKind>(bad.into()).is_err(),
            "{bad:?}"
        );
        assert_eq!(JobKind::from_name(bad), None, "{bad:?}");
    }
    assert!(serde_json::from_value::<JobKind>(serde_json::json!(3)).is_err());
}

/// A recording as source `id`, tunable over `min_hz..=max_hz` (48 kHz wide at most).
fn ranged_file(dir: &Path, id: &str, min_hz: u64, max_hz: u64) -> Arc<dyn Port> {
    let meta = fixtures::write_tone(dir);
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: Some((Hz(min_hz), Hz(max_hz))),
    };
    Arc::new(FileSource::open(SourceId(id.into()), &meta, opts).unwrap())
}

/// `source_free` on `center_hz`/`bandwidth_hz`: the free ids and the busy entries.
async fn source_free(
    node: &Node,
    center_hz: u64,
    bandwidth_hz: u64,
) -> (Vec<String>, Vec<zeta_core::ops::BusySource>) {
    match node
        .apply(Op::SourceFree {
            center_hz: Hz(center_hz),
            bandwidth_hz: Hz(bandwidth_hz),
        })
        .await
    {
        Ok(OpResult::SourceFree { free, busy }) => (free.into_iter().map(|s| s.0).collect(), busy),
        other => panic!("expected source_free, got {other:?}"),
    }
}

/// Start a job of `kind` on `source` at 403 MHz, 20 kHz wide.
async fn start_on(node: &Node, source: &str, kind: JobKind, elastic: bool) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind,
        source: SourceId(source.into()),
        center_hz: Hz(403_000_000),
        bandwidth_hz: Hz(20_000),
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
        elastic,
        replace: vec![],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected Job, got {other:?}"),
    }
}

#[tokio::test]
async fn source_free_lists_idle_sources_that_cover_the_band() {
    let dir = tempfile::tempdir().unwrap();
    let a = ranged_file(dir.path(), "sonde_a", 400_000_000, 406_000_000);
    let b = ranged_file(dir.path(), "sonde_b", 400_000_000, 406_000_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![a, b])
        .await
        .unwrap();
    let (free, busy) = source_free(&node, 403_000_000, 20_000).await;
    assert_eq!(free, vec!["sonde_a", "sonde_b"]);
    assert!(busy.is_empty(), "{busy:?}");
    let job = start_on(&node, "sonde_a", JobKind::Passthrough, false).await;
    let (free, busy) = source_free(&node, 403_000_000, 20_000).await;
    assert_eq!(free, vec!["sonde_b"]);
    assert_eq!(busy.len(), 1, "{busy:?}");
    assert_eq!(busy[0].id.0, "sonde_a");
    assert_eq!(busy[0].holders, vec![job]);
    assert!(busy[0].elastic.is_empty());
    assert_eq!(busy[0].pin, None);
    assert_eq!(busy[0].fault, None);
}

/// Stands in for the dsp `fft` stage a `spectrum` job runs: idles until cancelled.
struct IdleFft(zeta_core::stage::StageSpec);

#[async_trait]
impl zeta_core::stage::Stage for IdleFft {
    fn spec(&self) -> &zeta_core::stage::StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<tokio::sync::broadcast::Receiver<zeta_core::stream::Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<zeta_core::stream::StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        _ctx: zeta_core::stage::StageContext,
    ) -> Result<(), zeta_core::stage::StageError> {
        cancel.cancelled().await;
        Err(zeta_core::stage::StageError::Cancelled)
    }
}

#[tokio::test]
async fn an_elastic_job_does_not_make_a_source_busy() {
    let dir = tempfile::tempdir().unwrap();
    let mut reg = registry();
    reg.register(Arc::new(IdleFft(zeta_core::stage::StageSpec {
        kind: "fft",
        inputs: vec![StreamKind::Iq],
        outputs: vec![StreamKind::Event],
        params_schema: schemars::json_schema!({}),
    })));
    let node = Node::open(
        cfg(dir.path()),
        reg,
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    start_on(&node, "hackrf0", JobKind::Spectrum, true).await;
    assert_eq!(node.lease_elastic(&SourceId("hackrf0".into())).len(), 1);
    let (free, busy) = source_free(&node, 403_000_000, 20_000).await;
    assert_eq!(free, vec!["hackrf0"]);
    assert!(busy.is_empty(), "{busy:?}");
}

#[tokio::test]
async fn a_pinned_or_faulted_source_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let pinned = ranged_file(dir.path(), "file_pinned", 400_000_000, 406_000_000);
    let faulted = Arc::new(WidePort::new("hackrf_faulted"));
    *faulted.fault.lock().unwrap() = Some("device gone".into());
    let idle = Arc::new(WidePort::new("hackrf_idle"));
    let node = Node::open(cfg(dir.path()), registry(), vec![pinned, faulted, idle])
        .await
        .unwrap();
    let op = Op::SourcePin {
        source: SourceId("file_pinned".into()),
        center_hz: Hz(401_000_000),
        bandwidth_hz: Hz(40_000),
        replace: vec![],
    };
    let Ok(OpResult::Tuning(_)) = node.apply(op).await else {
        panic!("pin refused");
    };
    let pin = node.pinned(&SourceId("file_pinned".into()));
    assert!(pin.is_some());
    let (free, busy) = source_free(&node, 403_000_000, 20_000).await;
    assert_eq!(free, vec!["hackrf_idle"]);
    let ids: Vec<&str> = busy.iter().map(|b| b.id.0.as_str()).collect();
    assert_eq!(ids, vec!["file_pinned", "hackrf_faulted"]);
    assert_eq!(busy[0].pin, pin);
    assert_eq!(busy[0].fault, None);
    assert!(busy[0].holders.is_empty());
    assert_eq!(busy[1].pin, None);
    assert_eq!(busy[1].fault.as_deref(), Some("device gone"));
    // Required, `pin` and `fault` nullable, in the result schema.
    let bs = &schema()["result"]["$defs"]["BusySource"];
    for field in ["id", "holders", "elastic", "pin", "fault"] {
        assert!(
            bs["required"].as_array().unwrap().contains(&field.into()),
            "{field}: {bs}"
        );
    }
    let json = serde_json::to_value(&busy).unwrap();
    assert!(
        json[0]["fault"].is_null() && json[1]["pin"].is_null(),
        "{json}"
    );
}

#[tokio::test]
async fn a_source_that_cannot_cover_the_band_is_in_neither_list() {
    let dir = tempfile::tempdir().unwrap();
    let file = ranged_file(dir.path(), "file0", 400_000_000, 406_000_000);
    let wide = Arc::new(WidePort::new("hackrf0"));
    let node = Node::open(cfg(dir.path()), registry(), vec![file, wide])
        .await
        .unwrap();
    // Outside the range, straddling either edge, and wider than the recording's 48 kHz.
    for (center_hz, bandwidth_hz) in [
        (145_000_000, 20_000),
        (400_005_000, 20_000),
        (405_995_000, 20_000),
        (403_000_000, 100_000),
    ] {
        let (free, busy) = source_free(&node, center_hz, bandwidth_hz).await;
        assert_eq!(free, vec!["hackrf0"], "{center_hz} {bandwidth_hz}");
        assert!(busy.is_empty(), "{center_hz} {bandwidth_hz}: {busy:?}");
    }
    // A band the range just holds is free.
    let (free, _) = source_free(&node, 400_010_000, 20_000).await;
    assert_eq!(free, vec!["file0", "hackrf0"]);
}

#[tokio::test]
async fn source_free_is_read_only() {
    let op = Op::SourceFree {
        center_hz: Hz(403_000_000),
        bandwidth_hz: Hz(20_000),
    };
    assert!(op.read_only());
    assert_eq!(op.name(), "source_free");
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    assert!(matches!(
        node.apply(op).await,
        Ok(OpResult::SourceFree { .. })
    ));
    let log = std::fs::read_to_string(dir.path().join("state").join("ops.log")).unwrap();
    let line: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(line["op"]["op"], "source_free", "{line}");
    assert_eq!(line["outcome"], "ok", "{line}");
    assert!(line.get("result").is_none(), "{line}");
}

/// A rigid `job_start` on an unheld source whose port cannot tune (a device that is not
/// there) is refused under the source's name, as a job that failed on the faulted source
/// reads; a range error on the same port keeps its corrective `field` and `suggested`.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn job_start_on_a_faulted_source_is_refused_naming_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let meta = fixtures::write_tone(dir.path());
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("s".into()), &meta, opts).unwrap());
    let port = zeta_core::test_fixtures::FaultablePort::new(src);
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    port.set_fault(Some("device not found: x".into()));
    let start = |center_hz: u64| Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: SourceId("s".into()),
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(48_000),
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
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    match node.apply(start(100_000_000)).await {
        Err(OpError::Other { message }) => {
            assert_eq!(message, "source s: io: device not found: x")
        }
        other => panic!("expected Other, got {other:?}"),
    }
    match node.apply(start(100_000)).await {
        Err(OpError::OutOfRange {
            field, suggested, ..
        }) => {
            assert_eq!(field, "center_hz");
            assert_eq!(suggested, Some(100_000_000));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
}

/// `source_ensure` and `source_pin` on a source whose port cannot tune are refused under
/// the source's name, as `job_start` is, not as a bare `io: <fault>`.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn source_ensure_and_pin_on_a_faulted_source_are_refused_naming_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let meta = fixtures::write_tone(dir.path());
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("s".into()), &meta, opts).unwrap());
    let port = zeta_core::test_fixtures::FaultablePort::new(src);
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    port.set_fault(Some("device not found: x".into()));
    let ensure = Op::SourceEnsure {
        source: SourceId("s".into()),
        center_hz: Hz(100_010_000),
        bandwidth_hz: Hz(48_000),
        replace: vec![],
        widen: false,
    };
    let pin = Op::SourcePin {
        source: SourceId("s".into()),
        center_hz: Hz(100_010_000),
        bandwidth_hz: Hz(48_000),
        replace: vec![],
    };
    for op in [ensure, pin] {
        let name = op.name();
        match node.apply(op).await {
            Err(OpError::Other { message }) => {
                assert_eq!(message, "source s: io: device not found: x", "{name}")
            }
            other => panic!("{name}: expected Other, got {other:?}"),
        }
    }
}

#[test]
fn demod_graphs_carry_denoise_and_the_voice_shaping() {
    let tuning = Tuning {
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
    };
    let src = SourceId("file0".into());
    for (kind, demod) in [
        (JobKind::FmDemod, "nbfm_demod"),
        (JobKind::AmDemod, "am_demod"),
        (JobKind::SsbDemod, "ssb_demod"),
    ] {
        let g = kind
            .expand(&src, tuning, Hz(48_000), None, None, None, &modes())
            .unwrap();
        let n = g.nodes.iter().find(|n| n.kind == demod).expect(demod);
        assert_eq!(n.params["denoise"], false, "{kind:?}");
        // What `graph_put` set survives a re-expansion and a retune.
        let mut stored = g.clone();
        for m in stored.nodes.iter_mut().filter(|m| m.kind == demod) {
            m.params["denoise"] = true.into();
            if demod == "nbfm_demod" {
                m.params["audio_lowpass_hz"] = serde_json::Value::Null;
                m.params["deemphasis_us"] = 750.into();
            }
        }
        for carried in [None, Some(&zeta_core::ops::RETUNE_CARRIED_PARAMS[..])] {
            let again = match carried {
                None => kind.reexpand(
                    &src,
                    tuning,
                    Hz(96_000),
                    None,
                    &stored,
                    StartOpts::default(),
                    &Default::default(),
                    &modes(),
                ),
                Some(c) => kind.reexpand_carrying(
                    &src,
                    tuning,
                    Hz(96_000),
                    None,
                    &stored,
                    StartOpts::default(),
                    &Default::default(),
                    &modes(),
                    c,
                ),
            }
            .unwrap();
            let n = again.nodes.iter().find(|n| n.kind == demod).expect(demod);
            assert_eq!(n.params["denoise"], true, "{kind:?} {carried:?}");
            if demod == "nbfm_demod" {
                assert_eq!(
                    n.params["audio_lowpass_hz"],
                    serde_json::Value::Null,
                    "{carried:?}"
                );
                assert_eq!(n.params["deemphasis_us"], 750, "{carried:?}");
            }
        }
    }
    // Only the NBFM voice demodulator shapes its audio; the WFM one has its own.
    let g = JobKind::WfmDemod
        .expand(&src, tuning, Hz(480_000), None, None, None, &modes())
        .unwrap();
    assert!(g.nodes.iter().all(|n| n.params.get("denoise").is_none()));
}

#[test]
fn a_wfm_graph_carries_stereo_through_a_reexpansion_and_a_retune() {
    let tuning = Tuning {
        center_hz: Hz(104_900_000),
        bandwidth_hz: Hz(200_000),
    };
    let src = SourceId("b210".into());
    let kind = JobKind::WfmDemod;
    let g = kind
        .expand(&src, tuning, Hz(1_000_000), None, None, None, &modes())
        .unwrap();
    let mut stored = g.clone();
    for n in stored.nodes.iter_mut().filter(|n| n.kind == "wfm_demod") {
        n.params["stereo"] = true.into();
    }
    for carried in [None, Some(&zeta_core::ops::RETUNE_CARRIED_PARAMS[..])] {
        let again = match carried {
            None => kind.reexpand(
                &src,
                tuning,
                Hz(2_000_000),
                None,
                &stored,
                StartOpts::default(),
                &Default::default(),
                &modes(),
            ),
            Some(c) => kind.reexpand_carrying(
                &src,
                tuning,
                Hz(2_000_000),
                None,
                &stored,
                StartOpts::default(),
                &Default::default(),
                &modes(),
                c,
            ),
        }
        .unwrap();
        let n = again.nodes.iter().find(|n| n.kind == "wfm_demod").unwrap();
        assert_eq!(n.params["stereo"], true, "{carried:?}");
    }
}

#[test]
fn an_attached_transcribe_skips_its_own_denoise_when_the_input_denoises() {
    let (job, stream) = (JobId("in".into()), StreamId("s".into()));
    let g = JobKind::Transcribe
        .expand_attached(
            &AttachTo {
                denoised: true,
                ..AttachTo::new(&job, &stream)
            },
            "en",
        )
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["stream_in", "vad", "transcribe"]);
    assert_eq!(g.edges.len(), 2);
    let g = JobKind::Transcribe
        .expand_attached(&AttachTo::new(&job, &stream), "en")
        .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["stream_in", "denoise", "vad", "transcribe"]);
}

/// A classify over a span older than the ring fails `too_old`, and the error's
/// `detail.earliest_ns` is the ring's first retained sample (a number on the wire),
/// so a client can re-issue on what the ring still holds.
#[tokio::test]
async fn too_old_carries_the_rings_earliest_ns() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // The file's timestamps begin at 0, so the span below, 5 s before the ring's first
    // sample, needs the ring to have dropped its first 5 s. Wait for that, so the
    // subtraction cannot underflow on a loaded host.
    let source = SourceId("file0".into());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let earliest = node
            .ring(&source)
            .and_then(|r| r.read().unwrap().earliest());
        if earliest.is_some_and(|t| t.0 >= 5_000_000_000) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ring never passed 5 s: {earliest:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut sel = selection(&node, 100_000_000, 48_000).await;
    let ring_start = sel.span.start_ns.0;
    sel.span = Span {
        start_ns: Timestamp(ring_start - 5_000_000_000),
        end_ns: Timestamp(ring_start - 4_000_000_000),
    };
    let Err(e) = node.apply(Op::Classify { selection: sel }).await else {
        panic!("expected too_old");
    };
    let OpError::Ring {
        detail: zeta_core::ring::RingError::TooOld { earliest_ns, .. },
    } = &e
    else {
        panic!("expected too_old, got {e:?}");
    };
    assert!(
        earliest_ns.0 >= ring_start,
        "{earliest_ns:?} < {ring_start}"
    );
    let json = serde_json::to_value(&e).unwrap();
    assert_eq!(json["detail"]["cause"], "too_old");
    assert_eq!(
        json["detail"]["earliest_ns"],
        serde_json::json!(earliest_ns.0)
    );
}

/// `source_list` carries `ring: {seconds, held_s, run_s, gaps}` once the source's ring exists (the
/// seconds it was sized to, the seconds it holds, the gaps in them) and `null` before; required and nullable in the schema.
#[tokio::test]
async fn source_list_reports_the_ring_depth() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = file_source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let ring =
        |v: &[zeta_core::ops::SourceInfo]| serde_json::to_value(&v[0]).unwrap()["ring"].clone();
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    assert_eq!(ring(&v), Value::Null);
    src.start();
    let _ = selection(&node, 100_000_000, 48_000).await;
    let Ok(OpResult::Sources(v)) = node.apply(Op::SourceList {}).await else {
        panic!("expected sources");
    };
    // `held_s` is what the ring holds now (a slice of the sized second) and `gaps`
    // the timestamp gaps inside it; a file source streams without one.
    let r = ring(&v);
    assert_eq!(r["seconds"], 1.0);
    assert_eq!(r["gaps"], 0);
    let held = r["held_s"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&held), "{r}");
    // No gap: the newest run is all it holds.
    assert_eq!(r["run_s"], r["held_s"]);
    assert_eq!(r.as_object().unwrap().len(), 4, "{r}");
    let si = &schema()["result"]["$defs"]["SourceInfo"];
    assert!(
        si["required"].as_array().unwrap().contains(&"ring".into()),
        "{si}"
    );
}

fn capped_port(id: &str, cap: Claim<Hz>) -> Arc<WidePort> {
    let mut p = WidePort::new(id);
    p.caps.max_bandwidth_hz = cap;
    Arc::new(p)
}

async fn refused_wide_band(cap: Claim<Hz>) -> OpError {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![capped_port("b210", cap)])
        .await
        .unwrap();
    let op = Op::SourceEnsure {
        source: SourceId("b210".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(24_000_000),
        replace: vec![],
        widen: false,
    };
    node.apply(op).await.expect_err("24 MHz is over the cap")
}

#[tokio::test]
async fn a_request_wider_than_a_measured_cap_is_refused_as_insufficient_bandwidth() {
    let err = refused_wide_band(Claim::Measured(Hz(20_480_000))).await;
    let text = "insufficient bandwidth: b210 delivers at most 20480000 Hz (measured at open)";
    match &err {
        OpError::OutOfRange {
            field, max, why, ..
        } => {
            assert_eq!(field, "bandwidth_hz");
            assert_eq!(*max, 20_480_000);
            assert_eq!(why.as_deref(), Some(text));
        }
        other => panic!("expected OutOfRange, got {other:?}"),
    }
    assert!(err.to_string().ends_with(&format!(": {text}")));
    assert_eq!(serde_json::to_value(&err).unwrap()["why"], text);
}

#[tokio::test]
async fn an_asserted_cap_refuses_without_a_why() {
    let err = refused_wide_band(Claim::Asserted(Hz(20_480_000))).await;
    match &err {
        OpError::OutOfRange { why, .. } => assert_eq!(*why, None),
        other => panic!("expected OutOfRange, got {other:?}"),
    }
    let json = serde_json::to_value(&err).unwrap();
    assert_eq!(json["why"], serde_json::Value::Null, "{json}");
    assert!(json.as_object().unwrap().contains_key("why"), "{json}");
}

/// A `job_start` with a scan's look; the rest as [`start_with`] (no deviation).
fn start_look(kind: JobKind, dwell_ms: Option<u64>, average: Option<u32>) -> Op {
    Op::JobStart {
        options: Default::default(),
        kind,
        source: SourceId("hackrf0".into()),
        center_hz: Hz(100_005_000),
        bandwidth_hz: Hz(12_500),
        deviation_hz: None,
        sideband: None,
        dwell_ms,
        average,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: None,
        dwell_scale: None,
        elastic: false,
        replace: vec![],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    }
}

#[tokio::test]
async fn dwell_ms_and_average_out_of_range_name_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    for (op, field, value, max) in [
        (
            start_look(JobKind::Scan, Some(0), None),
            "dwell_ms",
            0,
            5000,
        ),
        (
            start_look(JobKind::Scan, Some(5001), None),
            "dwell_ms",
            5001,
            5000,
        ),
        (start_look(JobKind::Scan, None, Some(0)), "average", 0, 64),
        (start_look(JobKind::Scan, None, Some(65)), "average", 65, 64),
    ] {
        match node.apply(op).await {
            Err(OpError::OutOfRange {
                field: f,
                value: v,
                min,
                max: m,
                ..
            }) => assert_eq!((f.as_str(), v, min, m), (field, value, 1, max)),
            other => panic!("{field} {value}: expected OutOfRange, got {other:?}"),
        }
    }
    assert!(node.job_list().is_empty());
}

#[tokio::test]
async fn a_look_on_another_kind_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(
        cfg(dir.path()),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap();
    let mut bits = start_look(JobKind::Spectrum, None, None);
    if let Op::JobStart { bits, .. } = &mut bits {
        *bits = Some(8);
    }
    for (op, field) in [
        (start_look(JobKind::FmDemod, Some(20), None), "dwell_ms"),
        (start_look(JobKind::Spectrum, None, Some(4)), "average"),
        (bits, "bits"),
    ] {
        match node.apply(op).await {
            Err(OpError::Other { message }) => assert!(
                message.starts_with(&format!("{field} applies only to kind scan; pass null")),
                "{message}"
            ),
            other => panic!("{field}: expected Other, got {other:?}"),
        }
    }
    assert!(node.job_list().is_empty());
}

#[test]
fn job_start_without_the_look_fields_still_parses() {
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "scan", "source": "hackrf0",
        "center_hz": 100_000_000, "bandwidth_hz": 40_000_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
    }))
    .unwrap();
    match op {
        Op::JobStart {
            dwell_ms,
            average,
            bits,
            ..
        } => assert_eq!((dwell_ms, average, bits), (None, None, None)),
        other => panic!("{other:?}"),
    }
    // The schema lists them as required and nullable, as `deviation_hz`.
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req = v["required"].as_array().unwrap();
    for f in ["dwell_ms", "average", "bits"] {
        assert!(req.contains(&f.into()), "{f}: {v}");
        assert_eq!(
            v["properties"][f]["type"],
            serde_json::json!(["integer", "null"]),
            "{f}: {v}"
        );
    }
}

/// [`start_look`] with `method` and `bin_hz`.
fn start_method(kind: JobKind, method: Option<ScanMethod>, bin_hz: Option<u64>) -> Op {
    let mut op = start_look(kind, None, None);
    if let Op::JobStart {
        method: m,
        bin_hz: b,
        ..
    } = &mut op
    {
        (*m, *b) = (method, bin_hz);
    }
    op
}

async fn wide_node(dir: &Path) -> Node {
    Node::open(
        cfg(dir),
        registry(),
        vec![Arc::new(WidePort::new("hackrf0"))],
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn method_and_bin_hz_on_another_kind_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = wide_node(dir.path()).await;
    for (op, field) in [
        (
            start_method(JobKind::Spectrum, Some(ScanMethod::Stepped), None),
            "method",
        ),
        (start_method(JobKind::FmDemod, None, Some(6000)), "bin_hz"),
    ] {
        match node.apply(op).await {
            Err(OpError::Other { message }) => assert_eq!(
                message,
                format!(
                    "{field} applies only to kind scan; pass null (kind is {})",
                    if field == "method" {
                        "spectrum"
                    } else {
                        "fm_demod"
                    }
                )
            ),
            other => panic!("{field}: expected Other, got {other:?}"),
        }
    }
    assert!(node.job_list().is_empty());
}

#[tokio::test]
async fn bin_hz_out_of_range_names_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let node = wide_node(dir.path()).await;
    for value in [0, 1_000_001] {
        match node
            .apply(start_method(JobKind::Scan, None, Some(value)))
            .await
        {
            Err(OpError::OutOfRange {
                field,
                value: v,
                min,
                max,
                ..
            }) => assert_eq!(
                (field.as_str(), v, min, max),
                ("bin_hz", value as i64, 1, 1_000_000)
            ),
            other => panic!("bin_hz {value}: expected OutOfRange, got {other:?}"),
        }
    }
    assert!(node.job_list().is_empty());
}

#[tokio::test]
async fn bin_hz_with_method_stepped_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = wide_node(dir.path()).await;
    let op = start_method(JobKind::Scan, Some(ScanMethod::Stepped), Some(6000));
    match node.apply(op).await {
        Err(OpError::Other { message }) => {
            assert_eq!(message, "bin_hz applies to a source that sweeps for itself")
        }
        other => panic!("expected Other, got {other:?}"),
    }
    assert!(node.job_list().is_empty());
}

#[test]
fn job_start_without_method_still_parses() {
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "scan", "source": "hackrf0",
        "center_hz": 100_000_000, "bandwidth_hz": 40_000_000,
        "deviation_hz": null, "sideband": null, "dwell_ms": null, "average": null,
        "bits": null, "elastic": false, "replace": [],
    }))
    .unwrap();
    match op {
        Op::JobStart { method, bin_hz, .. } => assert_eq!((method, bin_hz), (None, None)),
        other => panic!("{other:?}"),
    }
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "scan", "source": "hackrf0",
        "center_hz": 100_000_000, "bandwidth_hz": 40_000_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "method": "source", "bin_hz": 30000,
    }))
    .unwrap();
    match op {
        Op::JobStart { method, bin_hz, .. } => {
            assert_eq!((method, bin_hz), (Some(ScanMethod::Source), Some(30_000)))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_job_start_schema_requires_method_and_bin_hz_after_bits() {
    let s = schema();
    let v = variants(&s["op"])
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "job_start")
        .expect("job_start variant");
    let req: Vec<&str> = v["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    let at = |f: &str| {
        req.iter()
            .position(|r| *r == f)
            .unwrap_or_else(|| panic!("{f}: {req:?}"))
    };
    assert_eq!(at("method"), at("bits") + 1, "{req:?}");
    assert_eq!(at("bin_hz"), at("bits") + 2, "{req:?}");
    assert_eq!(
        v["properties"]["method"]["type"],
        serde_json::json!(["string", "null"]),
        "{v}"
    );
    assert_eq!(
        v["properties"]["method"]["enum"],
        serde_json::json!(["stepped", "source", null]),
        "{v}"
    );
    assert_eq!(
        v["properties"]["bin_hz"]["type"],
        serde_json::json!(["integer", "null"]),
        "{v}"
    );
    for f in ["method", "bin_hz"] {
        assert!(v["properties"][f].get("default").is_none(), "{f}: {v}");
    }
}

#[tokio::test]
async fn bits_beside_method_source_or_bin_hz_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = wide_node(dir.path()).await;
    for (method, bin_hz) in [(Some(ScanMethod::Source), None), (None, Some(6000))] {
        let mut op = start_method(JobKind::Scan, method, bin_hz);
        if let Op::JobStart { bits, .. } = &mut op {
            *bits = Some(8);
        }
        match node.apply(op).await {
            Err(OpError::Other { message }) => {
                assert_eq!(message, "bits applies to a stepped scan")
            }
            other => panic!("{method:?} {bin_hz:?}: expected Other, got {other:?}"),
        }
    }
    assert!(node.job_list().is_empty());
}

/// A host probe answering a fixed video record, noting each `again` it was asked with and
/// each reload it was told of.
#[derive(Default)]
struct StubProbe {
    asked: Mutex<Vec<bool>>,
    reloads: std::sync::atomic::AtomicUsize,
    /// A re-run never ends: `av(true)` never answers.
    hangs: bool,
}

#[async_trait]
impl zeta_core::host::HostProbe for StubProbe {
    async fn av(&self, again: bool) -> zeta_core::host::AvRecord {
        self.asked.lock().unwrap().push(again);
        if again && self.hangs {
            std::future::pending::<()>().await;
        }
        zeta_core::host::AvRecord {
            program: "ffmpeg 6.1.1".into(),
            probed: Some("2026-11-28T03:10:00Z".into()),
            order: vec!["x264".into(), "jpeg".into()],
            notes: vec!["--av-reserve nvidia matches no device".into()],
            ..Default::default()
        }
    }

    fn rows_reloaded(&self) {
        self.reloads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn host_of(node: &Node, probe: bool) -> zeta_core::host::HostRecord {
    match node.apply(Op::Host { probe }).await {
        Ok(OpResult::Host(record)) => record,
        other => panic!("expected Host, got {other:?}"),
    }
}

#[tokio::test]
async fn host_returns_the_cpu_and_the_probes_record() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let probe = Arc::new(StubProbe::default());
    node.set_host_probe(probe.clone());
    let host = host_of(&node, false).await;
    assert!(host.cpu.threads >= 1, "{:?}", host.cpu);
    assert!(host.cpu.cores >= 1 && host.cpu.cores <= host.cpu.threads);
    let known = ["sse4_2", "avx", "avx2", "fma", "avx512f", "neon"];
    assert!(
        host.cpu
            .features
            .iter()
            .all(|f| known.contains(&f.as_str()))
    );
    let av = host.av.expect("the probe's record");
    assert_eq!(av.order, ["x264", "jpeg"]);
    assert_eq!(av.notes, ["--av-reserve nvidia matches no device"]);
    assert_eq!(*probe.asked.lock().unwrap(), [false]);
    // On the wire: the cpu and av sections, the record as the probe gave it.
    let answer = node.apply(Op::Host { probe: false }).await.unwrap();
    let json = serde_json::to_value(answer).unwrap();
    assert_eq!(json["result"], "host");
    assert_eq!(json["value"]["av"]["program"], "ffmpeg 6.1.1");
    assert!(json["value"]["cpu"]["model"].is_string(), "{json}");
    let op: Op = serde_json::from_value(serde_json::json!({"op": "host"})).unwrap();
    assert_eq!(op, Op::Host { probe: false });
    assert_eq!(op.name(), "host");
}

#[tokio::test]
async fn host_without_a_probe_has_no_av() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let host = host_of(&node, false).await;
    assert!(host.cpu.threads >= 1);
    assert_eq!(host.av, None);
    assert_eq!(host_of(&node, true).await.av, None);
    let json = serde_json::to_value(OpResult::Host(host)).unwrap();
    assert_eq!(json["value"]["av"], Value::Null, "{json}");
}

#[test]
fn host_is_read_only_unless_it_probes() {
    assert!(Op::Host { probe: false }.read_only());
    assert!(!Op::Host { probe: true }.read_only());
}

#[tokio::test]
async fn host_probe_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let probe = Arc::new(StubProbe::default());
    node.set_host_probe(probe.clone());
    host_of(&node, true).await;
    host_of(&node, false).await;
    assert_eq!(*probe.asked.lock().unwrap(), [true, false]);
}

#[tokio::test(start_paused = true)]
async fn host_probe_answers_as_it_stands_when_the_trials_run_long() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let probe = Arc::new(StubProbe {
        hangs: true,
        ..StubProbe::default()
    });
    node.set_host_probe(probe.clone());
    let began = tokio::time::Instant::now();
    let host = host_of(&node, true).await;
    assert_eq!(
        began.elapsed(),
        Duration::from_secs(zeta_core::ops::HOST_PROBE_WAIT_S)
    );
    assert!(host.av.is_some());
    assert_eq!(*probe.asked.lock().unwrap(), [true, false]);
}

#[tokio::test]
async fn a_reload_of_the_rows_is_told_to_the_host_probe() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    // No probe: nothing to tell.
    node.reload_modes().unwrap();
    let probe = Arc::new(StubProbe::default());
    node.set_host_probe(probe.clone());
    node.reload_modes().unwrap();
    assert_eq!(probe.reloads.load(std::sync::atomic::Ordering::SeqCst), 1);
}
