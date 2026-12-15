//! Recovery of a source whose port heals: the node re-applies the source's gain and pin
//! and relaunches, under their own ids, the jobs that failed with the source's fault
//! during this fault episode (attached jobs and a watch's decoders included), leaving
//! every other record alone. Run over a [`FaultablePort`] the tests fault and heal.

#![cfg(feature = "test-fixtures")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use num_complex::Complex;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use zeta_core::capture::{CaptureMeta, write_cf32};
use zeta_core::graph::{Graph, GraphId, Node as GraphNode, NodeId};
use zeta_core::job::{JOB_RECORD_FORMAT, JobRecord, JobState};
use zeta_core::node::{Node, NodeConfig, SHUTDOWN_RUN_END_MS};
use zeta_core::ops::{JobKind, Op, OpResult, SourceInfo};
use zeta_core::port::{Port, Tuning};
use zeta_core::stage::{
    Backend, PassthroughStage, Stage, StageContext, StageError, StageRegistry, StageSpec,
};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::stream_in::StreamInStage;
use zeta_core::test_fixtures::FaultablePort;
use zeta_core::types::{Hz, JobId, SourceId, StreamId, StreamKind, Timestamp};
use zeta_source_file::{FileOpts, FileSource, fixtures};

mod common;
use common::handlers as h;
use common::{MapStage, audio, cfg, same, until};

/// What a `FaultablePort` reports while the device is away, as a worker port does.
const UNPLUGGED: &str = "no samples for 1000 ms (device unplugged?)";
/// The tone recording's centre and rate.
const TONE_HZ: u64 = 100_000_000;
const TONE_RATE_HZ: u64 = 48_000;

/// A stage that fails at once for its own reason, not the source's.
struct FailStage(StageSpec);

#[async_trait]
impl Stage for FailStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<broadcast::Receiver<Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<StreamBus>,
        _cancel: CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        Err(StageError::Failed("own reason".into()))
    }
}

/// A stage with no input, publishing nothing until it is cancelled: a job of this alone
/// has no IQ forwarder, so nothing in it polls the port's fault.
struct IdleStage(StageSpec);

#[async_trait]
impl Stage for IdleStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<broadcast::Receiver<Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<StreamBus>,
        cancel: CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        cancel.cancelled().await;
        Err(StageError::Cancelled)
    }
}

/// A stage with no input that ends only [`SLOW_STOP_MS`] after it is cancelled: a job whose
/// stop takes a while, so a restart's teardown has a window to cut into.
struct SlowStopStage(StageSpec);

/// How long [`SlowStopStage`] takes to end once cancelled.
const SLOW_STOP_MS: u64 = 600;

#[async_trait]
impl Stage for SlowStopStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<broadcast::Receiver<Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<StreamBus>,
        cancel: CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(SLOW_STOP_MS)).await;
        Err(StageError::Cancelled)
    }
}

/// A stage with no input that never ends, not even when cancelled: a job whose
/// supervisor never finishes.
struct StuckStage(StageSpec);

#[async_trait]
impl Stage for StuckStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        _inputs: Vec<broadcast::Receiver<Frame>>,
        _outputs: Vec<StreamId>,
        _bus: Arc<StreamBus>,
        _cancel: CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        std::future::pending().await
    }
}

/// The stand-ins (registered first, so they win over the dsp stages of the same kind),
/// then the dsp stages (`measure`, and the watch's `fft`, `detect` and decoders).
fn registry() -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(PassthroughStage::new()));
    r.register(Arc::new(StreamInStage::new()));
    r.register(MapStage::new(
        "audio_src",
        StreamKind::Iq,
        &[StreamKind::Audio],
        |_| vec![(0, audio())],
    ));
    r.register(MapStage::new(
        "denoise",
        StreamKind::Audio,
        &[StreamKind::Audio],
        same,
    ));
    r.register(MapStage::new(
        "vad",
        StreamKind::Audio,
        &[StreamKind::Audio, StreamKind::Event],
        |f| {
            vec![
                (0, f.payload.clone()),
                (
                    1,
                    Payload::Event(serde_json::json!({"protocol": "vad", "speech": true})),
                ),
            ]
        },
    ));
    r.register(MapStage::new(
        "transcribe",
        StreamKind::Audio,
        &[StreamKind::Event],
        |_| {
            vec![(
                0,
                Payload::Event(serde_json::json!({"protocol": "transcript", "text": "stand-in"})),
            )]
        },
    ));
    r.register(Arc::new(FailStage(StageSpec {
        kind: "fail_now",
        inputs: vec![StreamKind::Iq],
        outputs: vec![StreamKind::Event],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    r.register(Arc::new(IdleStage(StageSpec {
        kind: "idle_src",
        inputs: vec![],
        outputs: vec![StreamKind::Audio],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    r.register(Arc::new(SlowStopStage(StageSpec {
        kind: "slow_src",
        inputs: vec![],
        outputs: vec![StreamKind::Audio],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    r.register(Arc::new(StuckStage(StageSpec {
        kind: "stuck",
        inputs: vec![],
        outputs: vec![StreamKind::Audio],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    // A station's own frame per input frame, for [`BEACON_ROW`].
    r.register(MapStage::new(
        BEACON_STAGE,
        StreamKind::Iq,
        &[StreamKind::Event],
        |_| {
            vec![(
                0,
                Payload::Event(serde_json::json!({"protocol": "beacon", "id": "b", "own": true})),
            )]
        },
    ));
    zeta_dsp::register_all(&mut r);
    r
}

/// A looping, real-time tone source `id`, tunable 1 MHz either side of its centre.
fn tone(dir: &Path, id: &str) -> Arc<FileSource> {
    let meta = fixtures::write_tone(dir);
    let opts = FileOpts {
        realtime: true,
        block_samples: 4800,
        repeat: true,
        tune_range: Some((Hz(TONE_HZ - 1_000_000), Hz(TONE_HZ + 1_000_000))),
    };
    Arc::new(FileSource::open(SourceId(id.into()), &meta, opts).unwrap())
}

/// A node over a faultable tone source `s` (and the plain sources `others`), started.
async fn node_on(
    dir: &Path,
    resume: bool,
    others: &[&str],
) -> (Arc<Node>, Arc<FaultablePort>, Vec<Arc<FileSource>>) {
    node_on_cfg(dir, cfg(dir, resume), others).await
}

/// [`node_on`] on `config`.
async fn node_on_cfg(
    dir: &Path,
    config: NodeConfig,
    others: &[&str],
) -> (Arc<Node>, Arc<FaultablePort>, Vec<Arc<FileSource>>) {
    let src = tone(dir, "s");
    let port = FaultablePort::new(src.clone());
    let mut srcs = vec![src];
    let mut ports: Vec<Arc<dyn Port>> = vec![port.clone()];
    for id in others {
        let s = tone(dir, id);
        ports.push(s.clone());
        srcs.push(s);
    }
    let node = Node::open(config, registry(), ports).await.unwrap();
    for s in &srcs {
        s.start();
    }
    (Arc::new(node), port, srcs)
}

fn s() -> SourceId {
    SourceId("s".into())
}

fn band(bandwidth_hz: u64) -> Tuning {
    Tuning {
        center_hz: Hz(TONE_HZ),
        bandwidth_hz: Hz(bandwidth_hz),
    }
}

fn one_node(kind: &str, params: Value) -> Graph {
    Graph {
        id: GraphId::new(),
        nodes: vec![GraphNode {
            id: NodeId("n".into()),
            kind: kind.into(),
            params,
        }],
        edges: vec![],
    }
}

async fn start(node: &Node, source: &str, kind: &str, params: Value) -> JobId {
    node.job_start(
        kind,
        SourceId(source.into()),
        band(TONE_RATE_HZ),
        one_node(kind, params),
        None,
        false,
    )
    .await
    .unwrap()
}

async fn start_passthrough(node: &Node, source: &str) -> JobId {
    start(
        node,
        source,
        "passthrough",
        serde_json::json!({"kind": "iq"}),
    )
    .await
}

/// A `measure` job through the op, so its graph is the node's expansion.
async fn start_measure(node: &Node) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: s(),
        center_hz: Hz(TONE_HZ),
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
    match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job_start measure: {r:?}"),
    }
}

fn state(node: &Node, id: &JobId) -> Option<JobState> {
    node.job_list()
        .into_iter()
        .find(|r| &r.id == id)
        .map(|r| r.state)
}

fn failed_unplugged() -> Option<JobState> {
    Some(JobState::Failed {
        reason: format!("source s: {UNPLUGGED}"),
    })
}

async fn source(node: &Node) -> SourceInfo {
    source_of(node, &s()).await
}

async fn source_of(node: &Node, id: &SourceId) -> SourceInfo {
    match node.apply(Op::SourceList {}).await {
        Ok(OpResult::Sources(v)) => v.into_iter().find(|i| &i.id == id).unwrap(),
        r => panic!("source_list: {r:?}"),
    }
}

/// Fault `port` and wait for every one of `jobs` to fail with the fault.
async fn fault(node: &Node, port: &FaultablePort, jobs: &[&JobId]) {
    port.set_fault(Some(UNPLUGGED.into()));
    for id in jobs {
        until(
            "the job fails with the fault",
            Duration::from_secs(10),
            || state(node, id) != Some(JobState::Running),
        )
        .await;
        assert_eq!(state(node, id), failed_unplugged(), "job {}", id.0);
    }
}

async fn stop_all(node: &Node) {
    let running: Vec<JobId> = node
        .job_list()
        .into_iter()
        .filter(|r| r.state == JobState::Running)
        .map(|r| r.id)
        .collect();
    for id in running {
        let _ = node.job_stop(&id).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_heal_restores_pin_gain_and_relaunches_the_failed_jobs_under_their_ids() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let pin = band(TONE_RATE_HZ);
    let op = Op::SourcePin {
        source: s(),
        center_hz: pin.center_hz,
        bandwidth_hz: pin.bandwidth_hz,
        replace: vec![],
    };
    assert!(node.apply(op).await.is_ok());
    let op = Op::SourceSetGain {
        source: s(),
        gain_db: Some(20.0),
    };
    assert!(node.apply(op).await.is_ok());
    let a = start_passthrough(&node, "s").await;
    let b = start_measure(&node).await;
    // Let every stage get going before taking the count.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stages = node.debug_stage_count();
    assert!(stages > 0);

    fault(&node, &port, &[&a, &b]).await;
    assert_eq!(source(&node).await.fault.as_deref(), Some(UNPLUGGED));
    let gains_before = port.gain_calls().len();

    port.heal();
    until("both run again", Duration::from_secs(5), || {
        state(&node, &a) == Some(JobState::Running) && state(&node, &b) == Some(JobState::Running)
    })
    .await;
    let info = source(&node).await;
    assert_eq!(info.pin, Some(pin));
    assert_eq!(info.fault, None);
    let gains = port.gain_calls();
    assert_eq!(gains.len(), gains_before + 1, "{gains:?}");
    assert_eq!(gains.last(), Some(&Some(20.0)));
    until("the stages are back", Duration::from_secs(5), || {
        node.debug_stage_count() == stages
    })
    .await;
    // The same ids, no new records.
    assert_eq!(node.job_list().len(), 2);
    stop_all(&node).await;
}

/// The heal re-applies the recorded input before the gain, as `open` does: the gain a
/// radio keeps can be per channel, so it is set on the channel the source is on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_heal_applies_the_input_before_the_gain() {
    let dir = tempfile::tempdir().unwrap();
    let src = tone(dir.path(), "s");
    let input = |channel, antenna: &str| zeta_core::port::Input {
        channel,
        antenna: antenna.into(),
    };
    let port = FaultablePort::new(src.clone()).with_inputs(vec![
        input(0, "RX2"),
        input(0, "TX/RX"),
        input(1, "RX2"),
        input(1, "TX/RX"),
    ]);
    let node = Node::open(
        cfg(dir.path(), true),
        registry(),
        vec![port.clone() as Arc<dyn Port>],
    )
    .await
    .unwrap();
    src.start();
    let op = Op::SourceSetInput {
        source: s(),
        channel: 1,
        antenna: "RX2".into(),
    };
    assert!(node.apply(op).await.is_ok());
    let op = Op::SourceSetGain {
        source: s(),
        gain_db: Some(20.0),
    };
    assert!(node.apply(op).await.is_ok());
    port.set_fault(Some(UNPLUGGED.into()));
    let before = port.calls().len();

    port.heal();
    until(
        "the input and gain are applied again",
        Duration::from_secs(5),
        || port.calls().len() >= before + 2,
    )
    .await;
    let calls = port.calls();
    assert_eq!(
        calls[before..before + 2],
        ["set_input(1,RX2)", "set_gain(20)"],
        "{calls:?}"
    );
    assert_eq!(source(&node).await.input.unwrap().current, input(1, "RX2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_leaves_stopped_and_self_failed_jobs_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let a = start_passthrough(&node, "s").await;
    let c = start_passthrough(&node, "s").await;
    node.job_stop(&c).await.unwrap();
    let d = start(&node, "s", "fail_now", serde_json::json!({})).await;
    until("d fails", Duration::from_secs(5), || {
        state(&node, &d) != Some(JobState::Running)
    })
    .await;
    let own = Some(JobState::Failed {
        reason: "own reason".into(),
    });
    assert_eq!(state(&node, &d), own);

    fault(&node, &port, &[&a]).await;
    port.heal();
    until("a runs again", Duration::from_secs(5), || {
        state(&node, &a) == Some(JobState::Running)
    })
    .await;
    // Give a wrong relaunch the time to show.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(state(&node, &c), Some(JobState::Stopped));
    assert_eq!(state(&node, &d), own);
    stop_all(&node).await;
}

/// The operator's `job_stop` of a job its source's fault failed is a stop: it reads
/// `stopped` with the reason kept in its context, and the heal does not relaunch it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_of_a_failed_job_is_a_stop_the_heal_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let a = start_passthrough(&node, "s").await;
    let b = start_measure(&node).await;
    fault(&node, &port, &[&a, &b]).await;

    node.job_stop(&a).await.unwrap();
    assert_eq!(state(&node, &a), Some(JobState::Stopped));
    assert_eq!(
        node.job_context(&a).unwrap()["stopped_after"],
        format!("source s: {UNPLUGGED}")
    );
    // A second stop is a no-op, and keeps the reason.
    node.job_stop(&a).await.unwrap();
    assert_eq!(
        node.job_context(&a).unwrap()["stopped_after"],
        format!("source s: {UNPLUGGED}")
    );

    port.heal();
    until("b runs again", Duration::from_secs(5), || {
        state(&node, &b) == Some(JobState::Running)
    })
    .await;
    until("the recovery is over", Duration::from_secs(10), || {
        node.debug_fault_episode(&s()).is_none()
    })
    .await;
    assert_eq!(state(&node, &a), Some(JobState::Stopped));
    stop_all(&node).await;
}

/// The same across a node reopen: the stopped record is not resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_of_a_failed_job_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let a = {
        let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
        let a = start_passthrough(&node, "s").await;
        fault(&node, &port, &[&a]).await;
        node.job_stop(&a).await.unwrap();
        a
    };
    // The resume is done when `open` returns: nothing later relaunches the record.
    let (node, _port, _srcs) = node_on(dir.path(), true, &[]).await;
    assert_eq!(state(&node, &a), Some(JobState::Stopped));
    assert_eq!(
        node.job_context(&a).unwrap()["stopped_after"],
        format!("source s: {UNPLUGGED}")
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_failed_in_an_earlier_episode_is_not_recovered() {
    let dir = tempfile::tempdir().unwrap();
    // A record a node before this one left failed with the source's fault.
    let old = JobRecord {
        format: JOB_RECORD_FORMAT,
        id: JobId::new(),
        kind: "passthrough".into(),
        graph: one_node("passthrough", serde_json::json!({"kind": "iq"})),
        source: s(),
        // A band of its own: `b` below is no re-run of it.
        tuning: band(TONE_RATE_HZ - 1),
        state: JobState::Failed {
            reason: format!("source s: {UNPLUGGED}"),
        },
        context: serde_json::json!({}),
        created_ns: Timestamp(1),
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
        options: Default::default(),
        options_given: false,
        handler_named: false,
        needs: Vec::new(),
        group: None,
        replay: None,
        transient: false,
        held: None,
    };
    let jobs = dir.path().join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(
        jobs.join(format!("{}.json", old.id.0)),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();
    let (node, port, _srcs) = node_on(dir.path(), false, &[]).await;
    assert_eq!(state(&node, &old.id), failed_unplugged());

    let b = start_passthrough(&node, "s").await;
    fault(&node, &port, &[&b]).await;
    port.heal();
    until("b runs again", Duration::from_secs(5), || {
        state(&node, &b) == Some(JobState::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(state(&node, &old.id), failed_unplugged());
    stop_all(&node).await;
}

/// A node stopping as `serve` stops at a SIGTERM: [`Node::begin_shutdown`] at once, the
/// node dropped only once the server has drained, and the same signal ending the source's
/// worker in between (the port faults with the worker's death, as a `systemctl stop` sends
/// it to the whole unit). The jobs that were running resume on the next start; a job that
/// failed before the shutdown stays failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_ending_while_the_node_shuts_down_leaves_its_jobs_to_resume() {
    let dir = tempfile::tempdir().unwrap();
    let own = Some(JobState::Failed {
        reason: "own reason".into(),
    });
    let (a, m, d) = {
        let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
        let a = start_passthrough(&node, "s").await;
        let m = start_measure(&node).await;
        let d = start(&node, "s", "fail_now", serde_json::json!({})).await;
        until("d fails", Duration::from_secs(5), || {
            state(&node, &d) != Some(JobState::Running)
        })
        .await;
        assert_eq!(state(&node, &d), own);

        node.begin_shutdown();
        port.set_fault(Some("soapy worker for s died: exit code 0".into()));
        until("every run has ended", Duration::from_secs(10), || {
            node.debug_stage_count() == 0
        })
        .await;
        (a, m, d)
    };

    let (node, _port, _srcs) = node_on(dir.path(), true, &[]).await;
    for id in [&a, &m] {
        until("the job resumes", Duration::from_secs(5), || {
            state(&node, id) == Some(JobState::Running)
        })
        .await;
    }
    assert_eq!(state(&node, &d), own);
    stop_all(&node).await;
}

/// A `graph_put` of `job` (running on `slow_src`) to `idle_src`, with the node's shutdown
/// (and the source's worker dying with it) landing once the restart's own stop is
/// recorded: inside its teardown, before the relaunch. With `stop`, the operator's
/// `job_stop` follows at once, while the node shuts down. The put's result.
///
/// Not reached: a stop that lands after the restart wrote its graph and before the launch
/// records the job running (what `cuts_restart` in `Inner::stop_with` is for), since
/// nothing here can hold the launch there.
async fn put_cut(
    node: &Arc<Node>,
    port: &FaultablePort,
    job: &JobId,
    stop: bool,
) -> Result<OpResult, zeta_core::ops::OpError> {
    let put = {
        let (node, job) = (node.clone(), job.clone());
        tokio::spawn(async move {
            node.apply(Op::GraphPut {
                job,
                graph: one_node("idle_src", serde_json::json!({})),
            })
            .await
        })
    };
    until(
        "the restart's own stop is recorded",
        Duration::from_secs(5),
        || state(node, job) == Some(JobState::Stopped),
    )
    .await;
    // The signal ends the source's worker too (see the test above), so the relaunch
    // cannot take the source.
    node.begin_shutdown();
    port.set_fault(Some("soapy worker for s died: exit code 0".into()));
    if stop {
        let _ = node.job_stop(job).await;
    }
    put.await.unwrap()
}

/// The kinds of the nodes of `id`'s graph.
fn graph_kinds(node: &Node, id: &JobId) -> Vec<String> {
    record_of(node, id)
        .graph
        .nodes
        .iter()
        .map(|n| n.kind.clone())
        .collect()
}

/// A restart (`graph_put`) the shutdown cuts between its own stop and its relaunch leaves
/// its job to resume at the next start with the new graph, as any running job does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_the_shutdown_cuts_short_resumes_at_the_next_start() {
    for awaited in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let id = {
            let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
            let id = start(&node, "s", "slow_src", serde_json::json!({})).await;
            let put = put_cut(&node, &port, &id, false).await;
            assert!(put.is_err(), "the cut restart's launch is refused: {put:?}");
            if awaited {
                node.shutdown().await;
            }
            until("every run has ended", Duration::from_secs(10), || {
                node.debug_stage_count() == 0
            })
            .await;
            id
        };
        let (node, _port, _srcs) = node_on(dir.path(), true, &[]).await;
        until("the job resumes", Duration::from_secs(5), || {
            state(&node, &id) == Some(JobState::Running)
        })
        .await;
        assert_eq!(graph_kinds(&node, &id), ["idle_src"]);
        stop_all(&node).await;
    }
}

/// The same restart with a `job_stop` in the window, and the shutdown cutting the launch
/// too: the operator's stop is the last word, and the job stays stopped across a start of
/// the node. Without the shutdown the refused launch writes `stopped` itself, so the
/// shutdown is what makes the disk record the test's subject.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_in_a_restarts_window_keeps_the_job_stopped_across_a_start() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
        let id = start(&node, "s", "slow_src", serde_json::json!({})).await;
        let put = put_cut(&node, &port, &id, true).await;
        assert!(
            put.is_err(),
            "the stopped restart's launch is refused: {put:?}"
        );
        until("every run has ended", Duration::from_secs(10), || {
            node.debug_stage_count() == 0
        })
        .await;
        assert_eq!(state(&node, &id), Some(JobState::Stopped));
        id
    };
    let (node, _port, _srcs) = node_on(dir.path(), true, &[]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(state(&node, &id), Some(JobState::Stopped));
    assert_eq!(graph_kinds(&node, &id), ["idle_src"]);
}

/// A row whose decoder ([`BEACON_STAGE`] alone) gives one frame of the anonymous station
/// per input frame.
const BEACON_ROW: &str = "beacon_decode";
const BEACON_STAGE: &str = "beacon_test_decode";

/// `<dir>/modes` holding [`BEACON_ROW`]; the modes directory.
fn write_beacon_row(dir: &Path) -> PathBuf {
    let row = serde_json::json!({
        "id": BEACON_ROW,
        "name": "Test beacon",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [TONE_HZ]},
        "modulation": ["fsk"],
        "label": "Beacon",
        "protocol": "beacon",
        "decoder": {
            "kind": "graph",
            "nodes": [{"id": "decode", "kind": BEACON_STAGE, "params": {}}],
            "edges": []
        },
        "event": {"schema": {"type": "object", "properties": {"protocol": {"type": "string"},
            "id": {"type": "string"}, "own": {"type": "boolean"}}},
            "summary": "beacon {id}"},
        "subject": {
            "station": {"when": {"own": true}, "key": null, "addressed": null},
            "key": "id", "name": "beacon", "waterfall": "summary", "columns": []
        },
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1_000,
            "min_span_ms": 1000, "quick": null},
        "catalogue": []
    });
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join(format!("{BEACON_ROW}.json")), row.to_string()).unwrap();
    modes
}

/// How many frames of the anonymous station `rec`'s context holds as written.
fn written_from(rec: &JobRecord) -> u64 {
    rec.context["stations"]["*"]["from"].as_u64().unwrap_or(0)
}

fn record_of(node: &Node, id: &JobId) -> JobRecord {
    node.job_list().into_iter().find(|r| &r.id == id).unwrap()
}

/// A node stopping as `serve` stops: the awaited shutdown, then the runtime gone with the
/// process. The station counts the run had not written yet (the first frame writes at
/// once, the rest wait out the minute's window) are on disk at the next start.
#[test]
fn an_awaited_shutdown_writes_the_station_counts_not_yet_written() {
    let dir = tempfile::tempdir().unwrap();
    let modes = write_beacon_row(dir.path());
    let config = || NodeConfig {
        modes_dir: Some(modes.clone()),
        ..cfg(dir.path(), false)
    };
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap()
    };
    let rt = runtime();
    let (id, counted) = rt.block_on(async {
        let (node, _port, _srcs) = node_on_cfg(dir.path(), config(), &[]).await;
        let op = Op::JobStart {
            options: Default::default(),
            kind: JobKind::Mode(zeta_core::modes::ModeId(BEACON_ROW.into())),
            source: s(),
            center_hz: Hz(TONE_HZ),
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
        let id = match node.apply(op).await {
            Ok(OpResult::Job(id)) => id,
            r => panic!("job_start {BEACON_ROW}: {r:?}"),
        };
        let from = |node: &Node| {
            node.debug_station_tally(&id)
                .filter(|(_, dirty)| *dirty)
                .and_then(|(seen, _)| seen.get("*").map(|s| u64::from(s.from)))
                .unwrap_or(0)
        };
        until(
            "frames counted and not yet written",
            Duration::from_secs(10),
            || from(&node) >= 5,
        )
        .await;
        let counted = from(&node);
        assert_eq!(
            written_from(&record_of(&node, &id)),
            1,
            "the window wrote early"
        );
        assert_eq!(node.shutdown().await, Vec::<JobId>::new());
        (id, counted)
    });
    // As the process ends after `serve` returns: no task of the node runs on.
    rt.shutdown_background();

    let rt = runtime();
    rt.block_on(async {
        let (node, _port, _srcs) = node_on_cfg(dir.path(), config(), &[]).await;
        let rec = record_of(&node, &id);
        assert_eq!(rec.state, JobState::Running, "the shutdown failed the job");
        let written = written_from(&rec);
        assert!(written >= counted, "{written} written, {counted} counted");
    });
}

/// A job whose supervisor never ends holds the awaited shutdown only to its bound; it is
/// named as abandoned, and its record, as every other, keeps the state that resumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_that_never_ends_holds_the_shutdown_only_to_its_bound() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _srcs) = node_on(dir.path(), false, &[]).await;
    let stuck = start(&node, "s", "stuck", serde_json::json!({})).await;
    let a = start_passthrough(&node, "s").await;
    let began = tokio::time::Instant::now();
    let abandoned = node.shutdown().await;
    let took = began.elapsed();
    assert_eq!(abandoned, vec![stuck.clone()]);
    let bound = Duration::from_millis(SHUTDOWN_RUN_END_MS);
    // The upper side is loose (a loaded host): it tells the bound from no bound at all.
    assert!(took >= bound && took < bound * 2, "took {took:?}");
    for id in [&stuck, &a] {
        assert_eq!(state(&node, id), Some(JobState::Running), "job {}", id.0);
    }
}

/// A source's gate held at the signal does not hold the awaited shutdown: a supervisor lets
/// it go once its run-end work is done, before its port's idle waits for that gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gate_held_at_the_shutdown_does_not_hold_it() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _srcs) = node_on(dir.path(), false, &[]).await;
    let a = start_passthrough(&node, "s").await;
    let gate = node.debug_gate(&s()).await;
    assert_eq!(node.shutdown().await, Vec::<JobId>::new());
    drop(gate);
    assert_eq!(state(&node, &a), Some(JobState::Running));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn history_pruning_keeps_recoverable_records() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &["t"]).await;
    let a = start_passthrough(&node, "s").await;
    let b = start_passthrough(&node, "s").await;
    fault(&node, &port, &[&a, &b]).await;
    // More terminal records than the cap holds, each ending after the two recoverable
    // ones, each on a band of its own (none a re-run of another).
    for i in 0..zeta_core::node::JOB_HISTORY_MAX + 1 {
        let id = node
            .job_start(
                "passthrough",
                SourceId("t".into()),
                band(TONE_RATE_HZ - 1 - i as u64),
                one_node("passthrough", serde_json::json!({"kind": "iq"})),
                None,
                false,
            )
            .await
            .unwrap();
        node.job_stop(&id).await.unwrap();
    }
    let list = node.job_list();
    let terminal = list
        .iter()
        .filter(|r| matches!(r.state, JobState::Stopped | JobState::Failed { .. }))
        .count();
    assert_eq!(terminal, zeta_core::node::JOB_HISTORY_MAX, "they count");
    assert_eq!(state(&node, &a), failed_unplugged());
    assert_eq!(state(&node, &b), failed_unplugged());

    port.heal();
    until("both run again", Duration::from_secs(5), || {
        state(&node, &a) == Some(JobState::Running) && state(&node, &b) == Some(JobState::Running)
    })
    .await;
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attached_job_comes_back_with_its_input() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let input = start(&node, "s", "audio_src", serde_json::json!({})).await;
    let op = Op::JobAttach {
        kind: JobKind::Transcribe,
        job: input.clone(),
        language: None,
        service: None,
        picture: None,
        sound: None,
        stream: None,
    };
    let attached = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job_attach: {r:?}"),
    };
    fault(&node, &port, &[&input]).await;
    until("the attached job ends", Duration::from_secs(5), || {
        state(&node, &attached) != Some(JobState::Running)
    })
    .await;
    assert_eq!(
        state(&node, &attached),
        Some(JobState::Failed {
            reason: format!("input job {} not running", input.0)
        })
    );

    port.heal();
    until("both run again", Duration::from_secs(5), || {
        state(&node, &input) == Some(JobState::Running)
            && state(&node, &attached) == Some(JobState::Running)
    })
    .await;
    // The attached job reads the relaunched input: its transcripts flow again. Its output
    // streams are re-registered by the relaunch, so each attempt reads them afresh.
    let mut flowing = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !flowing && tokio::time::Instant::now() < deadline {
        let stream = node
            .job_outputs(&attached)
            .into_iter()
            .rfind(|(k, _)| *k == StreamKind::Event)
            .map(|(_, s)| s);
        if let Some(mut rx) = stream.and_then(|s| node.bus().subscribe(&s)) {
            // A lagged receiver lost frames, so frames are flowing.
            flowing = matches!(
                tokio::time::timeout(Duration::from_millis(200), rx.recv()).await,
                Ok(Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)))
            );
        }
        if !flowing {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    assert!(flowing, "the attached job's events never flowed again");
    stop_all(&node).await;
}

/// A running job with no IQ forwarder never polls the fault, so it (and a job attached to
/// it) is not waited for: the job that does end is relaunched at once, not after the
/// 10 s bound, and the two are left as they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_fault_does_not_wait_for_a_job_with_no_forwarder() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let idle = start(&node, "s", "idle_src", serde_json::json!({})).await;
    let op = Op::JobAttach {
        kind: JobKind::Transcribe,
        job: idle.clone(),
        language: None,
        service: None,
        picture: None,
        sound: None,
        stream: None,
    };
    let attached = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job_attach: {r:?}"),
    };
    let fed = start_passthrough(&node, "s").await;
    let (fed_before, idle_before) = (node.job_outputs(&fed), node.job_outputs(&idle));

    port.set_fault(Some(UNPLUGGED.into()));
    port.heal_held();
    until(
        "the fed job is relaunched well inside the 10 s bound",
        Duration::from_secs(5),
        || state(&node, &fed) == Some(JobState::Running) && node.job_outputs(&fed) != fed_before,
    )
    .await;
    assert_eq!(port.fault(), None);
    assert_eq!(state(&node, &idle), Some(JobState::Running));
    assert_eq!(state(&node, &attached), Some(JobState::Running));
    assert_eq!(node.job_outputs(&idle), idle_before);
    stop_all(&node).await;
}

/// `source_list` reading the fault opens the episode on its own: here no job runs, so
/// nothing else can have opened it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn source_list_shows_the_episode_fault_then_clears() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    assert_eq!(source(&node).await.fault, None);
    assert_eq!(node.debug_fault_episode(&s()), None);
    port.set_fault(Some(UNPLUGGED.into()));
    // Nothing has looked at the port yet.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(node.debug_fault_episode(&s()), None);
    assert_eq!(source(&node).await.fault.as_deref(), Some(UNPLUGGED));
    assert!(node.debug_fault_episode(&s()).is_some());
    port.heal();
    until("the episode closes", Duration::from_secs(5), || {
        node.debug_fault_episode(&s()).is_none()
    })
    .await;
    assert_eq!(source(&node).await.fault, None);
}

/// A port that is a [`FaultablePort`] but cannot heal (no `healed`, no worker), as a
/// KiwiSDR, another node or an in-process device is.
struct NoHeal(Arc<FaultablePort>);

#[async_trait]
impl Port for NoHeal {
    fn id(&self) -> &SourceId {
        self.0.id()
    }
    fn capabilities(&self) -> &zeta_core::types::Capabilities {
        self.0.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, zeta_core::port::PortError> {
        self.0.tune(t).await
    }
    fn current(&self) -> Option<Tuning> {
        self.0.current()
    }
    fn subscribe(&self) -> zeta_core::port::IqReceiver {
        self.0.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.0.fault()
    }
    async fn idle(&self) {
        self.0.idle().await
    }
}

/// A port that cannot heal opens no episode: the records that fail with its fault are
/// pruned as any other, so its history stays at the cap.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_that_cannot_heal_opens_no_episode_and_its_records_are_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let src = tone(dir.path(), "n");
    let faultable = FaultablePort::new(src.clone());
    let port: Arc<dyn Port> = Arc::new(NoHeal(faultable.clone()));
    let node = Node::open(cfg(dir.path(), true), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // More than the cap holds, all running at once (none a re-run of another).
    let mut jobs = Vec::new();
    for _ in 0..zeta_core::node::JOB_HISTORY_MAX + 5 {
        jobs.push(start_passthrough(&node, "n").await);
    }
    faultable.set_fault(Some(UNPLUGGED.into()));
    let n = SourceId("n".into());
    assert_eq!(source_of(&node, &n).await.fault.as_deref(), Some(UNPLUGGED));
    until("every job ends", Duration::from_secs(10), || {
        node.job_list().iter().all(|r| r.state != JobState::Running)
    })
    .await;
    assert_eq!(node.debug_fault_episode(&n), None);
    let list = node.job_list();
    assert_eq!(
        list.len(),
        zeta_core::node::JOB_HISTORY_MAX,
        "pruned to the cap"
    );
    let want = JobState::Failed {
        reason: format!("source n: {UNPLUGGED}"),
    };
    assert!(list.iter().all(|r| r.state == want), "{list:#?}");
}

// The watch: a 1.024 Msps recording carrying a 1200-baud POCSAG page every 2 s, 300 kHz
// above the capture's centre (as `tests/watch.rs`'s fixture).

const RATE_HZ: u32 = 1_024_000;
const POCSAG_HZ: u64 = 148_637_500;
const OFFSET_HZ: u64 = 300_000;
const CENTER_HZ: u64 = POCSAG_HZ - OFFSET_HZ;
const CYCLE: usize = 2 * RATE_HZ as usize;
const PERSIST_MS: u64 = 1_500;
/// A re-adopted decoder's signal must be seen again within this: a margin for a loaded
/// host, as `tests/watch.rs`'s re-adoption tests use.
const READOPT_GONE_MS: u64 = 6_000;

struct Pocsag {
    _dir: tempfile::TempDir,
    meta: PathBuf,
}

fn pocsag() -> &'static Pocsag {
    static F: OnceLock<Pocsag> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut iq = zeta_dsp::synth::pocsag_packet_iq(
            1_234_567,
            3,
            "HELLO ZETA",
            1200,
            RATE_HZ,
            OFFSET_HZ as f64,
        );
        assert!(iq.len() < CYCLE);
        iq.resize(CYCLE, Complex::new(0.0, 0.0));
        zeta_dsp::synth::awgn(&mut iq, 20.0, 1);
        let meta = CaptureMeta {
            sample_rate_hz: Hz(RATE_HZ as u64),
            center_hz: Hz(CENTER_HZ),
            start: Timestamp(0),
            annotations: Vec::new(),
        };
        let meta = write_cf32(dir.path(), "pocsag", &meta, &iq).unwrap();
        Pocsag { _dir: dir, meta }
    })
}

fn rx() -> SourceId {
    SourceId("rx".into())
}

fn capture() -> Tuning {
    Tuning {
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
    }
}

/// Every event `job`'s event stream carries from now on, across its relaunches.
struct Events {
    seen: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Events {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Events {
    fn of(node: &Arc<Node>, job: &JobId) -> Events {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (node, job, out) = (Arc::downgrade(node), job.clone(), seen.clone());
        let task = tokio::spawn(async move {
            loop {
                let rx = node.upgrade().and_then(|n| {
                    let s = n
                        .job_outputs(&job)
                        .into_iter()
                        .find(|(k, _)| *k == StreamKind::Event)?
                        .1;
                    n.bus().subscribe(&s)
                });
                let Some(mut rx) = rx else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                loop {
                    match rx.recv().await {
                        Ok(f) => {
                            if let Payload::Event(v) = f.payload {
                                out.lock().unwrap().push(v);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            }
        });
        Events { seen, task }
    }

    fn watch(&self, state: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["protocol"] == "watch" && e["state"] == state)
            .cloned()
            .collect()
    }

    fn all(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

fn decoding(node: &Node, watch: &JobId) -> Vec<Value> {
    node.job_context(watch)
        .and_then(|c| c["watch"]["decoding"].as_array().cloned())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_and_its_decoder_come_back_and_nothing_is_lost() {
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let opts = FileOpts {
        realtime: true,
        block_samples: 16_384,
        repeat: true,
        tune_range: Some((Hz(CENTER_HZ - 2_000_000), Hz(CENTER_HZ + 2_000_000))),
    };
    let src = Arc::new(FileSource::open(rx(), &pocsag().meta, opts).unwrap());
    let port = FaultablePort::new(src.clone());
    let node = Node::open(cfg(dir.path(), true), registry(), vec![port.clone()])
        .await
        .unwrap();
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        node.add_classifier(c);
    }
    src.start();
    let node = Arc::new(node);
    let mut graph = JobKind::Watch
        .expand(
            &rx(),
            capture(),
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params = serde_json::json!({"persist_ms": PERSIST_MS, "gone_ms": READOPT_GONE_MS});
    let watch = node
        .job_start(
            "watch",
            rx(),
            capture(),
            graph,
            Some(Hz(RATE_HZ as u64)),
            false,
        )
        .await
        .unwrap();
    let events = Events::of(&node, &watch);
    until("a decoding event", Duration::from_secs(40), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let job = JobId(events.watch("decoding")[0]["job"].as_str().unwrap().into());
    until("watch.decoding lists it", Duration::from_secs(5), || {
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str())
    })
    .await;

    port.set_fault(Some(UNPLUGGED.into()));
    let failed = Some(JobState::Failed {
        reason: format!("source rx: {UNPLUGGED}"),
    });
    for id in [&watch, &job] {
        until("the job fails", Duration::from_secs(10), || {
            state(&node, id) != Some(JobState::Running)
        })
        .await;
        assert_eq!(state(&node, id), failed, "job {}", id.0);
    }
    let lost_before = events.watch("lost").len();
    let identifying_before = events.watch("identifying").len();

    port.heal();
    until("both run again", Duration::from_secs(10), || {
        state(&node, &watch) == Some(JobState::Running)
            && state(&node, &job) == Some(JobState::Running)
    })
    .await;
    // Re-adopted, and kept once its signal is seen again (past `gone_ms`).
    tokio::time::sleep(Duration::from_millis(READOPT_GONE_MS + 3_000)).await;
    let listed = decoding(&node, &watch);
    assert_eq!(listed.len(), 1, "{listed:#?}");
    assert_eq!(listed[0]["job"], job.0.as_str());
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    assert_eq!(
        events.watch("lost").len(),
        lost_before,
        "{:#?}",
        events.all()
    );
    // No second identify: the re-adopted decoder's signal is its own.
    assert_eq!(
        events.watch("identifying").len(),
        identifying_before,
        "{:#?}",
        events.all()
    );
    stop_all(&node).await;
}

/// A mix has no port: a fault leaves it running, silent, and the relaunched job joins it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_leaves_a_mix_running_and_it_picks_the_relaunched_job_up() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let demod = start(&node, "s", "audio_src", serde_json::json!({})).await;
    let mix = match node.apply(Op::MixStart { sources: None }).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("mix_start: {r:?}"),
    };
    let inputs = |n: u64| node.job_context(&mix).unwrap()["mix"]["inputs"] == n;
    until("the mix lists the job", Duration::from_secs(2), || {
        inputs(1)
    })
    .await;

    fault(&node, &port, &[&demod]).await;
    until("the mix drops the job", Duration::from_secs(2), || {
        inputs(0)
    })
    .await;
    assert_eq!(state(&node, &mix), Some(JobState::Running));

    port.heal();
    until("the job comes back", Duration::from_secs(5), || {
        state(&node, &demod) == Some(JobState::Running)
    })
    .await;
    until("the mix picks it up", Duration::from_secs(2), || inputs(1)).await;
    assert_eq!(state(&node, &mix), Some(JobState::Running));
    assert_eq!(
        node.job_list().iter().filter(|r| r.kind == "mix").count(),
        1
    );
    stop_all(&node).await;
}

/// A self-sweep scan reads no fault (it is a blind run), so a held fault's heal does
/// not wait for it: the rigid job that failed of the fault is relaunched at once,
/// not after the 10 s bound, and the scan runs throughout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_heal_does_not_wait_for_a_self_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let src = tone(dir.path(), "s");
    let port = FaultablePort::sweeping(
        src.clone(),
        zeta_core::types::SweepCaps {
            min_hz: Hz(TONE_HZ - 1_000_000),
            max_hz: Hz(TONE_HZ + 1_000_000),
            bin_hz_min: Hz(100),
            rows_per_s_max: 200,
            calibrated: false,
        },
    );
    let node = Node::open(cfg(dir.path(), true), registry(), vec![port.clone()])
        .await
        .unwrap();
    src.start();
    let fed = start_passthrough(&node, "s").await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Scan,
        source: s(),
        center_hz: Hz(TONE_HZ),
        bandwidth_hz: Hz(1_000_000),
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
    let scan = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job_start scan: {r:?}"),
    };
    assert_eq!(node.lease_sweepers(&s()), vec![scan.clone()]);
    fault(&node, &port, &[&fed]).await;
    assert_eq!(state(&node, &scan), Some(JobState::Running));
    let fed_before = node.job_outputs(&fed);
    // The heal finds the port still faulted: every job that polls the fault is waited for.
    port.heal_held();
    until(
        "the rigid job is relaunched well inside the 10 s bound",
        Duration::from_secs(5),
        || {
            assert_eq!(state(&node, &scan), Some(JobState::Running));
            state(&node, &fed) == Some(JobState::Running) && node.job_outputs(&fed) != fed_before
        },
    )
    .await;
    assert_eq!(state(&node, &scan), Some(JobState::Running));
    assert_eq!(node.lease_sweepers(&s()), vec![scan]);
    stop_all(&node).await;
}

/// A [`FaultablePort`] that heals during `open`: at the first gain `open` restores
/// (before it resumes the jobs) it bumps its healed counter and yields, so a heal watcher
/// already running would recover the source then. It counts the node's
/// [`Port::heal_settled`] calls, which a recovery makes.
struct HealsDuringOpen {
    inner: Arc<FaultablePort>,
    healed_once: std::sync::atomic::AtomicBool,
    settled: std::sync::atomic::AtomicU32,
}

#[async_trait]
impl Port for HealsDuringOpen {
    fn id(&self) -> &SourceId {
        self.inner.id()
    }
    fn capabilities(&self) -> &zeta_core::types::Capabilities {
        self.inner.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, zeta_core::port::PortError> {
        self.inner.tune(t).await
    }
    fn current(&self) -> Option<Tuning> {
        self.inner.current()
    }
    fn subscribe(&self) -> zeta_core::port::IqReceiver {
        self.inner.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.inner.fault()
    }
    async fn idle(&self) {
        self.inner.idle().await
    }
    fn gain(&self) -> Option<zeta_core::port::GainInfo> {
        self.inner.gain()
    }
    async fn set_gain(
        &self,
        db: Option<f64>,
    ) -> Result<zeta_core::port::GainInfo, zeta_core::port::PortError> {
        let r = self.inner.set_gain(db).await;
        if !self
            .healed_once
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.inner.heal();
            tokio::task::yield_now().await;
        }
        r
    }
    fn healed(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.inner.healed()
    }
    fn fault_generation(&self) -> u64 {
        self.inner.fault_generation()
    }
    fn heal_settled(&self, seen: u64) {
        self.settled
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.heal_settled(seen);
    }
}

/// A heal reported while `open` runs is recovered once `open` has resumed the jobs, not
/// during it: the heal watcher starts after the resume. (One thread, so nothing runs
/// beside `open` but what its awaits let in.)
#[tokio::test]
async fn a_heal_during_open_is_recovered_after_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    // A first node leaves a gain to restore and a job to resume.
    let (node, _port, srcs) = node_on(dir.path(), true, &[]).await;
    let op = Op::SourceSetGain {
        source: s(),
        gain_db: Some(20.0),
    };
    assert!(node.apply(op).await.is_ok());
    let job = start_passthrough(&node, "s").await;
    drop(node);
    drop(srcs);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let src = tone(dir.path(), "s");
    let probe = Arc::new(HealsDuringOpen {
        inner: FaultablePort::new(src.clone()),
        healed_once: false.into(),
        settled: 0.into(),
    });
    let port: Arc<dyn Port> = probe.clone();
    let node = Node::open(cfg(dir.path(), true), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // Open resumed the job and has not recovered the source yet.
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert_eq!(
        probe.settled.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "recovered during open"
    );
    assert_eq!(probe.inner.gain_calls(), vec![Some(20.0)]);
    // The watcher, started after the resume, recovers it now: the gain again.
    until("the heal is recovered", Duration::from_secs(5), || {
        probe.settled.load(std::sync::atomic::Ordering::SeqCst) == 1
    })
    .await;
    until("the gain is set again", Duration::from_secs(5), || {
        probe.inner.gain_calls() == vec![Some(20.0), Some(20.0)]
    })
    .await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

/// A [`FaultablePort`] that crashes and heals again inside the recovery's gap: once armed,
/// its first [`Port::fault`] call, which the recovery makes to see the fault, answers the
/// fault it holds and then holds a second one (a further crash and hello). The node has
/// read the fault and its generation by then and has not settled the heal, so a node
/// that read the generation at the settle would clear the later fault. That is the
/// window, with no sleep to hit it.
struct SecondCrashInGap {
    inner: Arc<FaultablePort>,
    armed: std::sync::atomic::AtomicBool,
    settled: std::sync::atomic::AtomicU32,
    /// What the port reported right after the first `heal_settled` delegated.
    fault_after_first: Mutex<Option<Option<String>>>,
}

#[async_trait]
impl Port for SecondCrashInGap {
    fn id(&self) -> &SourceId {
        self.inner.id()
    }
    fn capabilities(&self) -> &zeta_core::types::Capabilities {
        self.inner.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, zeta_core::port::PortError> {
        self.inner.tune(t).await
    }
    fn current(&self) -> Option<Tuning> {
        self.inner.current()
    }
    fn subscribe(&self) -> zeta_core::port::IqReceiver {
        self.inner.subscribe()
    }
    fn fault(&self) -> Option<String> {
        let seen = self.inner.fault();
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.inner.set_fault(Some("second crash".into()));
            self.inner.heal_held();
        }
        seen
    }
    async fn idle(&self) {
        self.inner.idle().await
    }
    fn healed(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.inner.healed()
    }
    fn fault_generation(&self) -> u64 {
        self.inner.fault_generation()
    }
    fn heal_settled(&self, seen: u64) {
        use std::sync::atomic::Ordering::SeqCst;
        let first = self.settled.fetch_add(1, SeqCst) == 0;
        self.inner.heal_settled(seen);
        if first {
            *self.fault_after_first.lock().unwrap() = Some(self.inner.fault());
        }
    }
}

/// A second crash and hello between the recovery's wait and its `heal_settled` call is
/// not cleared: the fault stays held, and its jobs are relaunched by the next pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_crash_in_the_settle_gap_stays_held_and_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let src = tone(dir.path(), "s");
    let probe = Arc::new(SecondCrashInGap {
        inner: FaultablePort::new(src.clone()),
        armed: false.into(),
        settled: 0.into(),
        fault_after_first: Mutex::new(None),
    });
    let port: Arc<dyn Port> = probe.clone();
    let node = Node::open(cfg(dir.path(), true), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let job = start_passthrough(&node, "s").await;
    fault(&node, &probe.inner, &[&job]).await;
    // The jobs have ended, so the recovery's read of the fault is the next one.
    probe.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    probe.inner.heal_held();
    until("the second pass settles", Duration::from_secs(10), || {
        probe.settled.load(std::sync::atomic::Ordering::SeqCst) >= 2
            && probe.inner.fault().is_none()
            && state(&node, &job) == Some(JobState::Running)
    })
    .await;
    assert_eq!(
        *probe.fault_after_first.lock().unwrap(),
        Some(Some("second crash".to_string())),
        "the first settle cleared the later fault"
    );
    assert_eq!(probe.settled.load(std::sync::atomic::Ordering::SeqCst), 2);
    stop_all(&node).await;
}

/// A port added to a running node (after `open`) is watched from its `add_port`: its
/// heal relaunches the job that failed of its fault.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_added_after_open_has_its_heals_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(cfg(dir.path(), true), registry(), vec![])
        .await
        .unwrap();
    let src = tone(dir.path(), "s");
    let port = FaultablePort::new(src.clone());
    node.add_port(port.clone()).unwrap();
    src.start();
    let job = start_passthrough(&node, "s").await;
    fault(&node, &port, &[&job]).await;
    port.heal();
    until("the job runs again", Duration::from_secs(5), || {
        state(&node, &job) == Some(JobState::Running)
    })
    .await;
    stop_all(&node).await;
}

/// The `level` param of `rec`'s decode node; `None` when it has none.
fn decode_level(rec: &JobRecord) -> Option<Value> {
    let decode = rec.graph.nodes.iter().find(|n| n.kind == "dmr_decode");
    decode.and_then(|n| n.params.get("level").cloned())
}

/// A DMR job whose record a build from before `speech_level` wrote (no such member, and
/// no `level` on its decode node) resumes on its row's default, `auto`, and a heal
/// relaunches it on the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_from_before_speech_level_resumes_on_the_rows_default() {
    // The record this build writes for a DMR job that asked `off`, on a node of its own.
    let first = tempfile::tempdir().unwrap();
    let (node, _port, _srcs) = node_on(first.path(), false, &[]).await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::from_name("dmr_decode").unwrap(),
        source: s(),
        center_hz: Hz(TONE_HZ),
        bandwidth_hz: Hz(12_500),
        deviation_hz: None,
        sideband: None,
        dwell_ms: None,
        average: None,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: Some(zeta_core::ops::Levelling::Off),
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
        r => panic!("job_start dmr_decode: {r:?}"),
    };
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(decode_level(&rec), Some("off".into()));
    stop_all(&node).await;
    drop(node);
    // As a build before the field wrote it: no `speech_level`, no `level` param.
    let mut old = serde_json::to_value(&rec).unwrap();
    assert_eq!(old["speech_level"], "off");
    old.as_object_mut().unwrap().remove("speech_level");
    for n in old["graph"]["nodes"].as_array_mut().unwrap() {
        n["params"].as_object_mut().unwrap().remove("level");
    }
    let dir = tempfile::tempdir().unwrap();
    let jobs = dir.path().join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(
        jobs.join(format!("{}.json", id.0)),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();

    let (node, port, _srcs) = node_on(dir.path(), true, &[]).await;
    let resumed = || node.job_list().into_iter().find(|r| r.id == id);
    until("the old record resumes", Duration::from_secs(5), || {
        resumed().is_some_and(|r| r.state == JobState::Running)
    })
    .await;
    let rec = resumed().unwrap();
    assert_eq!(rec.speech_level, None);
    assert_eq!(decode_level(&rec), Some("auto".into()));
    // A heal relaunches it from the record, on the row's default still.
    fault(&node, &port, &[&id]).await;
    port.heal();
    until("the job runs again", Duration::from_secs(5), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = resumed().unwrap();
    assert_eq!(rec.speech_level, None);
    assert_eq!(decode_level(&rec), Some("auto".into()));
    stop_all(&node).await;
}

/// Plan 56: a heal relaunches a mode job with its recorded `gain`, not the row's new
/// default: the row's own `gain` default changes to `high` while the source is away,
/// and the job the heal relaunches still runs the `low` the start recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_heal_relaunches_a_mode_job_with_its_recorded_default() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = h::options_cfg(dir.path(), "low", "low");
    let modes = h::registry(&h::stages(None), &cfg, false);
    let port = FaultablePort::new(h::Radio::new());
    let ports: Vec<Arc<dyn Port>> = vec![port.clone()];
    let node = Node::open_with_modes(cfg, h::stages(None), ports, Some(Arc::new(modes)))
        .await
        .unwrap();
    let id = match node.apply(h::start_op(None, &[])).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job start adsb_decode: {r:?}"),
    };
    until("the job runs", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(
        (
            rec.handler.as_deref(),
            rec.options.get("gain").and_then(|g| g.as_str())
        ),
        (Some(h::OWN), Some("low")),
        "{rec:?}"
    );
    assert_eq!(
        h::decode_params(&rec)["options"],
        serde_json::json!({"gain": "low"}),
        "{rec:?}"
    );

    port.set_fault(Some(UNPLUGGED.into()));
    until(
        "the job fails with the fault",
        Duration::from_secs(10),
        || state(&node, &id) != Some(JobState::Running),
    )
    .await;
    h::row_gain_becomes_on(&node, dir.path(), "high");
    port.heal();
    until("the job runs again", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(rec.handler.as_deref(), Some(h::OWN), "{rec:?}");
    assert_eq!(
        rec.options.get("gain").and_then(|g| g.as_str()),
        Some("low"),
        "{rec:?}"
    );
    assert_eq!(
        h::decode_params(&rec)["options"],
        serde_json::json!({"gain": "low"}),
        "{rec:?}"
    );
    stop_all(&node).await;
}

// Plan 56, task 8b: a recovery relaunches the job with the sideband its record holds.

/// A `job_start` of [`h::SB_MODE`] named for the handler the start's `sideband` names,
/// at the fixture's band: the program row whose own handler's demodulator is `ssb`.
fn sb_start(sideband: zeta_core::ops::Sideband) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": h::SB_MODE, "source": "s",
        "center_hz": TONE_HZ, "bandwidth_hz": 6_000,
        "deviation_hz": null, "sideband": sideband, "elastic": false,
        "replace": [], "options": {}, "handler": h::SB_OWN
    }))
    .expect("a job_start op")
}

/// Plan 56, task 8b: a recovery relaunches a failed job with the sideband the start
/// gave, read from the job's graph: the relaunched job runs the `lsb` of its record,
/// not the row's `usb` default.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recovery_relaunches_the_sideband_the_start_gave() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, _modes, _handlers) = h::sideband_cfg(dir.path());
    let src = tone(dir.path(), "s");
    let port = FaultablePort::new(src.clone());
    let ports: Vec<Arc<dyn Port>> = vec![port.clone()];
    let node = Node::open(cfg, h::stages(None), ports).await.unwrap();
    src.start();
    let id = match node.apply(sb_start(zeta_core::ops::Sideband::Lsb)).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("a job, got {r:?}"),
    };
    assert_eq!(
        h::ssb_params(&record_of(&node, &id))["sideband"],
        serde_json::json!("lsb")
    );

    fault(&node, &port, &[&id]).await;
    port.heal();
    until("the job runs again", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = record_of(&node, &id);
    assert_eq!(
        (
            rec.handler.as_deref(),
            h::ssb_params(&rec)["sideband"].as_str()
        ),
        (Some(h::SB_OWN), Some("lsb")),
        "{rec:?}"
    );
    stop_all(&node).await;
}

/// Plan 56 review: a heal relaunches a mode job with the option its start gave, not
/// the row's new default: the row's own `gain` default changes to `high` while the
/// source is away, and the job the heal relaunches still runs the `mid` the start
/// gave it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_heal_relaunches_a_mode_job_with_the_option_the_start_gave() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = h::options_cfg(dir.path(), "low", "low");
    let modes = h::registry(&h::stages(None), &cfg, false);
    let port = FaultablePort::new(h::Radio::new());
    let ports: Vec<Arc<dyn Port>> = vec![port.clone()];
    let node = Node::open_with_modes(cfg, h::stages(None), ports, Some(Arc::new(modes)))
        .await
        .unwrap();
    let start = serde_json::json!({
        "op": "job_start", "kind": h::MODE, "source": h::RADIO,
        "center_hz": 1_090_000_000, "bandwidth_hz": 2_400_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": {"gain": "mid"},
    });
    let id = match node
        .apply(serde_json::from_value::<Op>(start).expect("a job_start op"))
        .await
    {
        Ok(OpResult::Job(id)) => id,
        r => panic!("job start adsb_decode: {r:?}"),
    };
    until("the job runs", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(
        (
            rec.handler.as_deref(),
            rec.options.get("gain").and_then(|g| g.as_str()),
            rec.options_given,
        ),
        (Some(h::OWN), Some("mid"), true),
        "{rec:?}"
    );
    assert_eq!(
        h::decode_params(&rec)["options"],
        serde_json::json!({"gain": "mid"}),
        "{rec:?}"
    );

    port.set_fault(Some(UNPLUGGED.into()));
    until(
        "the job fails with the fault",
        Duration::from_secs(10),
        || state(&node, &id) != Some(JobState::Running),
    )
    .await;
    h::row_gain_becomes_on(&node, dir.path(), "high");
    port.heal();
    until("the job runs again", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(rec.handler.as_deref(), Some(h::OWN), "{rec:?}");
    assert_eq!(
        rec.options.get("gain").and_then(|g| g.as_str()),
        Some("mid"),
        "{rec:?}"
    );
    assert_eq!(
        h::decode_params(&rec)["options"],
        serde_json::json!({"gain": "mid"}),
        "{rec:?}"
    );
    stop_all(&node).await;
}

// Plan 56, task 30: a packet rider follows its parent through a recovery, and fails
// when the parent comes back on a handler that gives no packets.

/// A `job_start` of `adsb_decode` on [`h::RADIO`] with `handler`.
async fn start_adsb(node: &Node, handler: Option<&str>) -> JobId {
    match node.apply(h::start_op(handler, &[])).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("adsb_decode start: {r:?}"),
    }
}

/// A `job_attach` of the packet rider row to `parent`.
async fn attach_packet_rider(node: &Node, parent: &JobId) -> JobId {
    let op = Op::JobAttach {
        kind: JobKind::Mode(zeta_core::modes::ModeId(h::ECHO_ROW.into())),
        job: parent.clone(),
        language: None,
        service: None,
        picture: None,
        sound: None,
        stream: None,
    };
    match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("attach {}: {r:?}", h::ECHO_ROW),
    }
}

/// A node on [`h::Radio`] whose `adsb_decode` row's own handler (`dump1090`) gives no
/// packets and whose `alt` gives packets, its modes directory holding [`h::ECHO_ROW`].
async fn packet_node(dir: &Path) -> (Arc<Node>, Arc<FaultablePort>) {
    let config = h::cfg(dir, true);
    h::write_echo_row(dir);
    let port = FaultablePort::new(h::Radio::new());
    let ports: Vec<Arc<dyn Port>> = vec![port.clone()];
    let node = Node::open(config, h::stages(Some(h::ALT)), ports)
        .await
        .unwrap();
    (Arc::new(node), port)
}

/// The radio's parent under `alt` (the only handler ready while the row's own is marked
/// missing), then the row's own ready again and the rider attached to it.
async fn parent_and_rider(node: &Node) -> (JobId, JobId) {
    h::own_goes_missing(node);
    let parent = start_adsb(node, None).await;
    assert_eq!(record_handler(node, &parent).as_deref(), Some(h::ALT));
    node.modes_reload().await.unwrap();
    let rider = attach_packet_rider(node, &parent).await;
    assert!(packet_event(node, &rider, "echo", 5000).await.is_some());
    (parent, rider)
}

fn record_handler(node: &Node, id: &JobId) -> Option<String> {
    node.job_list()
        .into_iter()
        .find(|r| r.id == *id)
        .and_then(|r| r.handler)
}

/// The first event with `protocol` on any of `job`'s event streams within `ms`.
async fn packet_event(
    node: &Node,
    job: &JobId,
    protocol: &str,
    ms: u64,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    let mut rxs: Vec<_> = Vec::new();
    while tokio::time::Instant::now() < deadline {
        if rxs.is_empty() {
            rxs = node
                .bus()
                .list()
                .into_iter()
                .filter(|s| s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(job))
                .filter_map(|s| node.bus().subscribe(&s.id))
                .collect();
        }
        for rx in &mut rxs {
            while let Ok(f) = rx.try_recv() {
                if let Payload::Event(v) = f.payload
                    && v["protocol"] == protocol
                {
                    return Some(v);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_packet_rider_is_recovered_with_its_parent_under_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = packet_node(dir.path()).await;
    let (parent, rider) = parent_and_rider(&node).await;
    // The parent fails of the source's fault; its rider fails with the input.
    port.set_fault(Some(UNPLUGGED.into()));
    until("the parent fails", Duration::from_secs(10), || {
        state(&node, &parent) != Some(JobState::Running)
    })
    .await;
    assert_eq!(
        state(&node, &parent),
        Some(JobState::Failed {
            reason: format!("source {}: {UNPLUGGED}", h::RADIO)
        })
    );
    until(
        "the rider fails with its input",
        Duration::from_secs(10),
        || state(&node, &rider) != Some(JobState::Running),
    )
    .await;
    assert_eq!(
        state(&node, &rider),
        Some(JobState::Failed {
            reason: format!("input job {} not running", parent.0)
        })
    );
    port.heal();
    until(
        "the parent and its rider run again",
        Duration::from_secs(10),
        || {
            state(&node, &parent) == Some(JobState::Running)
                && state(&node, &rider) == Some(JobState::Running)
        },
    )
    .await;
    assert!(
        packet_event(&node, &rider, "echo", 5000).await.is_some(),
        "the rider's events go on after the recovery"
    );
    assert_eq!(record_handler(&node, &rider), Some("builtin".into()));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_packet_rider_fails_when_its_parent_relaunches_on_a_handler_without_packets() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = packet_node(dir.path()).await;
    let (parent, rider) = parent_and_rider(&node).await;
    // The handler the parent was chosen on stops being ready: its next relaunch is on
    // the row's own, which gives no packets.
    h::alt_goes_missing(&node);
    assert_eq!(
        node.apply(Op::JobRetune {
            job: parent.clone(),
            center_hz: Hz(1_092_000_000),
            bandwidth_hz: Hz(2_400_000),
            bin_hz: None,
            replace: vec![],
        })
        .await,
        Ok(OpResult::Job(parent.clone()))
    );
    until("the rider fails", Duration::from_secs(10), || {
        state(&node, &rider) != Some(JobState::Running)
    })
    .await;
    assert_eq!(
        state(&node, &rider),
        Some(JobState::Failed {
            reason: format!(
                "job {} runs handler {}, which gives no packets",
                parent.0,
                h::OWN
            )
        })
    );
    assert_eq!(state(&node, &parent), Some(JobState::Running));
    stop_all(&node).await;
}
