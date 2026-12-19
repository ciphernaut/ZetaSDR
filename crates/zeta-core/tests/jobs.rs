//! Node job runtime: persistence, stop, resume and the per-source ring.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use num_complex::Complex;

use zeta_core::graph::{Graph, GraphError, GraphId, Node as GraphNode, NodeId};
use zeta_core::job::{JobRecord, JobState};
use zeta_core::node::{Node, NodeConfig, NodeError};
use zeta_core::port::{IqBlock, IqReceiver, Port, PortError, Tuning};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{Capabilities, Claim, Hz, JobId, SampleFormat, SourceId, Timestamp};
use zeta_source_file::{FileOpts, FileSource, fixtures};

fn source(dir: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
    source_with(dir, true)
}

fn source_with(dir: &Path, repeat: bool) -> (Arc<FileSource>, Arc<dyn Port>) {
    let meta = fixtures::write_tone(dir);
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("file0".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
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

fn graph(kind: &str) -> Graph {
    Graph {
        id: GraphId::new(),
        nodes: vec![GraphNode {
            id: NodeId("p".into()),
            kind: kind.into(),
            params: serde_json::json!({"kind": "iq"}),
        }],
        edges: vec![],
    }
}

fn tuning() -> Tuning {
    Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(48_000),
    }
}

fn on_disk(dir: &Path, id: &JobId) -> JobRecord {
    let p = dir
        .join("state")
        .join("jobs")
        .join(format!("{}.json", id.0));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

async fn start_job(node: &Node) -> JobId {
    start_job_at(node, tuning()).await
}

/// A `monitor` job on `band` (inside the capture: [`tuning`] or narrower).
async fn start_job_at(node: &Node, band: Tuning) -> JobId {
    node.job_start(
        "monitor",
        SourceId("file0".into()),
        band,
        graph("passthrough"),
        None,
        false,
    )
    .await
    .unwrap()
}

/// The `i`th of a run of distinct bands inside the capture: [`tuning`] `i` Hz narrower,
/// so no two of them are one job re-run.
fn nth_band(i: usize) -> Tuning {
    Tuning {
        bandwidth_hz: Hz(tuning().bandwidth_hz.0 - i as u64),
        ..tuning()
    }
}

#[tokio::test]
async fn start_writes_record_and_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Running);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].state, JobState::Running);
}

#[tokio::test]
async fn stop_releases_lease_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    assert_eq!(node.lease_holders(&SourceId("file0".into())).len(), 1);
    node.job_stop(&id).await.unwrap();
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Stopped);
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Stopped);
    assert_eq!(node.job_list()[0].state, JobState::Stopped);
    // An ordinary stop, its stages ended on their cancel: nothing was forced.
    assert!(node.job_list()[0].context.get("forced").is_none());
    assert!(on_disk(dir.path(), &id).context.get("forced").is_none());
}

#[tokio::test]
async fn restart_resumes_running_job_with_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    node.job_context_merge(&id, serde_json::json!({"note": "kept"}))
        .unwrap();
    drop(node);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].state, JobState::Running);
    assert_eq!(node.job_context(&id).unwrap()["note"], "kept");
    assert_eq!(node.lease_holders(&SourceId("file0".into())).len(), 1);
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Running);
}

#[tokio::test]
async fn open_without_resume_leaves_records_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    drop(node);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let path = dir
        .path()
        .join("state")
        .join("jobs")
        .join(format!("{}.json", id.0));
    let before = std::fs::read(&path).unwrap();
    let node = Node::open(
        NodeConfig {
            source_positions: Default::default(),
            sets_dir: None,
            burst_policy: Default::default(),
            bursts_dir: None,
            resume: false,
            owns_state_dir: true,
            ..cfg(dir.path())
        },
        registry(),
        vec![],
    )
    .await
    .unwrap();
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].state, JobState::Running);
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before, "record rewritten");
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Running);
}

#[tokio::test]
async fn restart_with_missing_source_marks_failed_not_crash() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    drop(node);
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    match &list[0].state {
        JobState::Failed { reason } => assert!(reason.contains("file0"), "{reason}"),
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(matches!(
        on_disk(dir.path(), &id).state,
        JobState::Failed { .. }
    ));
}

#[tokio::test]
async fn unknown_stage_rejected_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    match node
        .job_start(
            "monitor",
            SourceId("file0".into()),
            tuning(),
            graph("nope"),
            None,
            false,
        )
        .await
    {
        Err(NodeError::Graph(GraphError::UnknownStage { kind, .. })) => assert_eq!(kind, "nope"),
        other => panic!("expected UnknownStage, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_dir(dir.path().join("state").join("jobs"))
            .unwrap()
            .count(),
        0
    );
    assert!(node.job_list().is_empty());
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
}

#[tokio::test]
async fn ring_fills_from_port() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ring = node.ring(&SourceId("file0".into())).expect("ring created");
    assert!(ring.read().unwrap().latest().is_some());
}

fn job_streams(node: &Node, id: &JobId) -> usize {
    node.bus()
        .list()
        .iter()
        .filter(|s| s.provenance.job.as_ref() == Some(id))
        .count()
}

#[tokio::test]
async fn stopped_job_streams_are_unregistered() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    assert!(job_streams(&node, &id) > 0);
    node.job_stop(&id).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(job_streams(&node, &id), 0);
}

#[tokio::test]
async fn port_close_ends_job_as_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source_with(dir.path(), false);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    let mut state = JobState::Running;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        state = node.job_list()[0].state.clone();
        if state != JobState::Running {
            break;
        }
    }
    assert_eq!(state, JobState::Stopped);
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Stopped);
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
    assert_eq!(job_streams(&node, &id), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn stop_persist_failure_leaves_job_running() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    let jobs = dir.path().join("state").join("jobs");
    std::fs::set_permissions(&jobs, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root ignores directory permissions; the failure cannot be provoked this way.
    if std::fs::write(jobs.join("probe"), b"").is_ok() {
        std::fs::set_permissions(&jobs, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: directory permissions are not enforced (running as root?)");
        return;
    }
    let r = node.job_stop(&id).await;
    std::fs::set_permissions(&jobs, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(r, Err(NodeError::Io(_))), "{r:?}");
    assert_eq!(node.job_list()[0].state, JobState::Running);
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Running);
    assert_eq!(node.lease_holders(&SourceId("file0".into())).len(), 1);
    assert!(job_streams(&node, &id) > 0);
    node.job_stop(&id).await.unwrap();
    assert_eq!(node.job_list()[0].state, JobState::Stopped);
}

#[tokio::test]
async fn failed_missing_source_job_resumes_when_source_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    node.job_context_merge(&id, serde_json::json!({"note": "kept"}))
        .unwrap();
    let created = node.job_list()[0].created_ns;
    drop(node);
    let node = Node::open(cfg(dir.path()), registry(), vec![])
        .await
        .unwrap();
    assert!(matches!(node.job_list()[0].state, JobState::Failed { .. }));
    drop(node);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].state, JobState::Running);
    assert_eq!(list[0].created_ns, created);
    assert_eq!(node.job_context(&id).unwrap()["note"], "kept");
    assert_eq!(node.lease_holders(&SourceId("file0".into())).len(), 1);
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Running);
}

#[tokio::test]
async fn duplicate_source_ids_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (_a, pa) = source(dir.path());
    let (_b, pb) = source(dir.path());
    match Node::open(cfg(dir.path()), registry(), vec![pa.clone(), pb.clone()]).await {
        Err(NodeError::DuplicateSource(s)) => assert_eq!(s, SourceId("file0".into())),
        Err(e) => panic!("expected DuplicateSource, got {e:?}"),
        Ok(_) => panic!("expected DuplicateSource, got a node"),
    }
    let node = Node::open(cfg(dir.path()), registry(), vec![pa])
        .await
        .unwrap();
    match node.add_port(pb) {
        Err(NodeError::DuplicateSource(s)) => assert_eq!(s, SourceId("file0".into())),
        other => panic!("expected DuplicateSource, got {other:?}"),
    }
    assert_eq!(node.ports().len(), 1);
}

#[tokio::test]
async fn record_with_mismatched_id_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    node.job_stop(&id).await.unwrap();
    drop(node);
    let jobs = dir.path().join("state").join("jobs");
    let text = std::fs::read_to_string(jobs.join(format!("{}.json", id.0))).unwrap();
    // A valid ULID file name holding another id, and a non-ULID id in its own file.
    let other = JobId::new();
    std::fs::write(jobs.join(format!("{}.json", other.0)), &text).unwrap();
    let bad = text.replace(&id.0, "not-a-ulid");
    std::fs::write(jobs.join("not-a-ulid.json"), bad).unwrap();
    std::fs::write(jobs.join(format!("{}.json.tmp", other.0)), "partial").unwrap();
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let ids: Vec<JobId> = node.job_list().into_iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![id]);
    let mut errors = node.load_errors().to_vec();
    errors.sort();
    let mut want = vec![format!("{}.json", other.0), "not-a-ulid.json".to_string()];
    want.sort();
    assert_eq!(errors, want);
    assert!(!jobs.join(format!("{}.json.tmp", other.0)).exists());
}

/// Persist one stopped record, then rewrite its file with `edit` applied to the raw JSON.
async fn reopen_with_edited_record(
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> (Node, JobId, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    src.start();
    let id = start_job(&node).await;
    node.job_stop(&id).await.unwrap();
    drop(node);
    let path = dir
        .path()
        .join("state")
        .join("jobs")
        .join(format!("{}.json", id.0));
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    edit(v.as_object_mut().unwrap());
    std::fs::write(&path, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    let mut c = cfg(dir.path());
    c.resume = false;
    let node = Node::open(c, registry(), vec![port]).await.unwrap();
    (node, id, dir)
}

#[tokio::test]
async fn format_1_record_without_format_field_loads() {
    let (node, id, _dir) = reopen_with_edited_record(|m| {
        assert!(m.remove("format").is_some());
    })
    .await;
    let list = node.job_list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, id);
    assert_eq!(list[0].format, 1);
    assert!(node.load_errors().is_empty());
}

#[tokio::test]
async fn newer_format_record_is_reported_not_loaded() {
    let (node, id, _dir) = reopen_with_edited_record(|m| {
        m.insert("format".into(), serde_json::json!(2));
    })
    .await;
    assert!(node.job_list().is_empty());
    assert_eq!(
        node.load_errors(),
        [format!("{}.json: format 2 newer than supported 1", id.0)]
    );
}

/// A port whose blocks the test sends by hand and whose fault the test sets;
/// a successful `tune` clears the fault, dropping the sender closes the stream.
struct FaultyPort {
    id: SourceId,
    caps: Capabilities,
    cur: Mutex<Option<Tuning>>,
    tx: Mutex<Option<tokio::sync::broadcast::Sender<IqBlock>>>,
    rx: IqReceiver,
    fault: Mutex<Option<String>>,
    idles: std::sync::atomic::AtomicUsize,
}

impl FaultyPort {
    fn new() -> Arc<Self> {
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        Arc::new(Self {
            id: SourceId("flaky".into()),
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
            tx: Mutex::new(Some(tx)),
            rx,
            fault: Mutex::new(None),
            idles: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn send(&self, n: u64) {
        let block = IqBlock {
            t0: Timestamp(n * 1_000_000),
            sample_rate_hz: Hz(48_000),
            center_hz: Hz(100_000_000),
            samples: vec![Complex::new(0.0, 0.0); 48].into(),
        };
        let _ = self.tx.lock().unwrap().as_ref().unwrap().send(block);
    }

    fn close(&self) {
        self.tx.lock().unwrap().take();
    }

    fn set_fault(&self, f: &str) {
        *self.fault.lock().unwrap() = Some(f.into());
    }
}

#[async_trait]
impl Port for FaultyPort {
    fn id(&self) -> &SourceId {
        &self.id
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        *self.cur.lock().unwrap() = Some(t);
        *self.fault.lock().unwrap() = None;
        Ok(t)
    }
    fn current(&self) -> Option<Tuning> {
        *self.cur.lock().unwrap()
    }
    fn subscribe(&self) -> IqReceiver {
        self.rx.resubscribe()
    }
    fn fault(&self) -> Option<String> {
        self.fault.lock().unwrap().clone()
    }
    async fn idle(&self) {
        self.idles.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn start_flaky(node: &Node) -> JobId {
    node.job_start(
        "monitor",
        SourceId("flaky".into()),
        tuning(),
        graph("passthrough"),
        None,
        false,
    )
    .await
    .unwrap()
}

async fn wait_not_running(node: &Node, ms: u64) -> JobState {
    let mut state = JobState::Running;
    for _ in 0..ms / 20 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        state = node.job_list()[0].state.clone();
        if state != JobState::Running {
            break;
        }
    }
    state
}

#[tokio::test]
async fn port_fault_fails_running_job_with_reason() {
    let dir = tempfile::tempdir().unwrap();
    let port = FaultyPort::new();
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    let id = start_flaky(&node).await;
    port.send(0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(node.job_list()[0].state, JobState::Running);
    // No block follows the fault: the job must fail from the periodic check.
    port.set_fault("device gone");
    let state = wait_not_running(&node, 1000).await;
    assert_eq!(
        state,
        JobState::Failed {
            reason: "source flaky: device gone".into()
        }
    );
    assert_eq!(on_disk(dir.path(), &id).state, state);
    assert!(node.lease_holders(&SourceId("flaky".into())).is_empty());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(job_streams(&node, &id), 0);
}

#[tokio::test]
async fn closed_port_without_fault_still_drains_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let port = FaultyPort::new();
    let node = Node::open(cfg(dir.path()), registry(), vec![port.clone()])
        .await
        .unwrap();
    let id = start_flaky(&node).await;
    // The job output is the job stream nothing in the job subscribes to.
    let bus = node.bus();
    let out = bus
        .list()
        .into_iter()
        .filter(|s| s.provenance.job.as_ref() == Some(&id))
        .find(|s| bus.receiver_count(&s.id) == Some(0))
        .expect("job output stream");
    let mut rx = bus.subscribe(&out.id).unwrap();
    for n in 0..3 {
        port.send(n);
    }
    port.close();
    let mut frames = 0;
    while let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
        frames += 1;
    }
    assert_eq!(frames, 3);
    assert_eq!(wait_not_running(&node, 1000).await, JobState::Stopped);
    assert!(node.lease_holders(&SourceId("flaky".into())).is_empty());
}

#[tokio::test]
async fn idle_fires_only_when_the_last_holder_stops() {
    let dir = tempfile::tempdir().unwrap();
    let flaky = FaultyPort::new();
    let port: Arc<dyn Port> = flaky.clone();
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let idles = || flaky.idles.load(std::sync::atomic::Ordering::SeqCst);
    let a = start_flaky(&node).await;
    let b = start_flaky(&node).await;
    assert_eq!(node.lease_holders(&SourceId("flaky".into())).len(), 2);
    node.job_stop(&a).await.unwrap();
    assert_eq!(idles(), 0, "one holder is left");
    node.job_stop(&b).await.unwrap();
    assert_eq!(idles(), 1, "the last holder left");
    // Starting again and stopping idles once more.
    let c = start_flaky(&node).await;
    node.job_stop(&c).await.unwrap();
    assert_eq!(idles(), 2);
}

/// Stopped jobs are history: only the newest `JOB_HISTORY_MAX` terminal
/// records survive, in memory and on disk; a running job is never pruned. (Each on a
/// band of its own, so none replaces another as its re-run.)
#[tokio::test]
async fn stopped_jobs_beyond_the_history_cap_are_forgotten() {
    use zeta_core::node::JOB_HISTORY_MAX;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let keep = start_job(&node).await;
    let mut stopped = Vec::new();
    for i in 0..JOB_HISTORY_MAX + 3 {
        let id = start_job_at(&node, nth_band(i + 1)).await;
        node.job_stop(&id).await.unwrap();
        stopped.push(id);
    }
    let list = node.job_list();
    assert_eq!(list.len(), JOB_HISTORY_MAX + 1, "{list:?}");
    assert!(
        list.iter()
            .any(|r| r.id == keep && r.state == JobState::Running)
    );
    // Replacing the oldest running job's graph stops and relaunches it: the
    // stop must not prune it (history is ordered by when a job ended, not
    // when it started).
    node.job_graph_put(&keep, graph("passthrough"))
        .await
        .unwrap();
    let list = node.job_list();
    assert!(
        list.iter()
            .any(|r| r.id == keep && r.state == JobState::Running),
        "{list:?}"
    );
    // While it was stopped the cap applied once more: one older record went.
    assert_eq!(list.len(), JOB_HISTORY_MAX, "{list:?}");
    let kept: Vec<_> = list
        .iter()
        .filter(|r| r.state == JobState::Stopped)
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(kept, stopped[4..].to_vec(), "the oldest four went");
    let jobs_dir = dir.path().join("state").join("jobs");
    for id in &stopped[..4] {
        assert!(
            !jobs_dir.join(format!("{}.json", id.0)).exists(),
            "{id:?} still on disk"
        );
    }
    assert!(jobs_dir.join(format!("{}.json", stopped[4].0)).exists());
    // Reopening prunes too: write back four stale stopped records, older than
    // everything kept, so the three oldest go and the fourth stays.
    drop(node);
    for (i, id) in stopped[..4].iter().enumerate() {
        let rec = JobRecord {
            id: id.clone(),
            state: JobState::Stopped,
            created_ns: Timestamp(i as u64 + 1),
            tuning: nth_band(i + 1),
            ..on_disk(dir.path(), &stopped[4])
        };
        std::fs::write(
            jobs_dir.join(format!("{}.json", id.0)),
            serde_json::to_vec(&rec).unwrap(),
        )
        .unwrap();
    }
    let (_src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    let list = node.job_list();
    assert_eq!(
        list.iter().filter(|r| r.state == JobState::Stopped).count(),
        JOB_HISTORY_MAX,
        "{list:?}"
    );
    for id in &stopped[..3] {
        assert!(!jobs_dir.join(format!("{}.json", id.0)).exists(), "{id:?}");
        assert!(!list.iter().any(|r| &r.id == id), "{id:?} listed");
    }
    assert!(jobs_dir.join(format!("{}.json", stopped[3].0)).exists());
    assert!(list.iter().any(|r| r.id == stopped[3]));
}

/// The node keeps the 50 newest terminal records.
#[test]
fn the_history_cap_is_50() {
    assert_eq!(zeta_core::node::JOB_HISTORY_MAX, 50);
}

/// A stopped job's re-run (the same kind on the same source and band) takes its
/// predecessor's history slot once it stops: the older record and its file go.
#[tokio::test]
async fn a_rerun_of_a_stopped_job_replaces_its_predecessor() {
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let first = start_job(&node).await;
    node.job_stop(&first).await.unwrap();
    let again = start_job(&node).await;
    // Running, the re-run takes no slot: its predecessor is still kept, through a
    // `graph_put` restart of the re-run too (briefly `stopped` inside it).
    assert_eq!(node.job_list().len(), 2);
    node.job_graph_put(&again, graph("passthrough"))
        .await
        .unwrap();
    assert_eq!(node.job_list().len(), 2, "{:?}", node.job_list());
    node.job_stop(&again).await.unwrap();
    let list = node.job_list();
    let ids: Vec<_> = list.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids, vec![again.clone()], "{list:?}");
    let jobs_dir = dir.path().join("state").join("jobs");
    assert!(!jobs_dir.join(format!("{}.json", first.0)).exists());
    assert!(jobs_dir.join(format!("{}.json", again.0)).exists());
    // Another kind, or another band, is no re-run.
    let narrower = start_job_at(&node, nth_band(1)).await;
    node.job_stop(&narrower).await.unwrap();
    let other = node
        .job_start(
            "other",
            SourceId("file0".into()),
            tuning(),
            graph("passthrough"),
            None,
            false,
        )
        .await
        .unwrap();
    node.job_stop(&other).await.unwrap();
    let mut ids: Vec<_> = node.job_list().into_iter().map(|r| r.id).collect();
    ids.sort();
    let mut want = vec![again, narrower, other];
    want.sort();
    assert_eq!(ids, want);
}

/// A stranger's older stopped record survives any number of re-runs of another job:
/// each re-run replaces its own predecessor, never the oldest record.
#[tokio::test]
async fn a_strangers_record_survives_reruns_of_another_job() {
    use zeta_core::node::JOB_HISTORY_MAX;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = source(dir.path());
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let stranger = start_job_at(&node, nth_band(1)).await;
    node.job_stop(&stranger).await.unwrap();
    // A test's job, run and stopped more times than the history holds.
    let mut last = None;
    for _ in 0..JOB_HISTORY_MAX + 5 {
        let id = start_job(&node).await;
        node.job_stop(&id).await.unwrap();
        last = Some(id);
    }
    let mut ids: Vec<_> = node.job_list().into_iter().map(|r| r.id).collect();
    ids.sort();
    let mut want = vec![stranger, last.unwrap()];
    want.sort();
    assert_eq!(ids, want, "the stranger and the last re-run");
}

/// A stage that ignores its cancel and its input: it ends only when its task is aborted,
/// which drops it and sets `dropped`.
#[cfg(feature = "test-fixtures")]
struct DeafStage {
    spec: zeta_core::stage::StageSpec,
    dropped: Arc<std::sync::atomic::AtomicBool>,
}

/// Sets its flag when dropped: the deaf stage's run holds one.
#[cfg(feature = "test-fixtures")]
struct SetOnDrop(Arc<std::sync::atomic::AtomicBool>);

#[cfg(feature = "test-fixtures")]
impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(feature = "test-fixtures")]
#[async_trait]
impl zeta_core::stage::Stage for DeafStage {
    fn spec(&self) -> &zeta_core::stage::StageSpec {
        &self.spec
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: serde_json::Value,
        _inputs: Vec<tokio::sync::broadcast::Receiver<zeta_core::stream::Frame>>,
        _outputs: Vec<zeta_core::types::StreamId>,
        _bus: Arc<zeta_core::stream::StreamBus>,
        _cancel: tokio_util::sync::CancellationToken,
        _ctx: zeta_core::stage::StageContext,
    ) -> Result<(), zeta_core::stage::StageError> {
        let _flag = SetOnDrop(self.dropped.clone());
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// A stop of a job whose stage ignores its cancel answers once the stop's bound has
/// passed: the stage's task is aborted, the record is `stopped` with the `forced` note,
/// and the run's lease and streams are released as at any end.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn a_stage_that_ignores_its_cancel_is_abandoned_after_the_stop_bound() {
    let dir = tempfile::tempdir().unwrap();
    let meta = fixtures::write_tone(dir.path());
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: Some((Hz(90_000_000), Hz(110_000_000))),
    };
    let src = Arc::new(FileSource::open(SourceId("file0".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut reg = registry();
    reg.register(Arc::new(DeafStage {
        spec: zeta_core::stage::StageSpec {
            kind: "deaf",
            inputs: vec![zeta_core::types::StreamKind::Iq],
            outputs: vec![zeta_core::types::StreamKind::Event],
            params_schema: schemars::json_schema!({"type": "object"}),
        },
        dropped: dropped.clone(),
    }));
    let node = Node::open(cfg(dir.path()), reg, vec![port]).await.unwrap();
    // This node's bound only: the other tests' nodes keep the constant.
    node.test_stop_bound_ms(2000);
    src.start();
    let file0 = SourceId("file0".into());
    let mut deaf = graph("deaf");
    deaf.nodes[0].params = serde_json::json!({});
    let id = node
        .job_start("monitor", file0.clone(), tuning(), deaf, None, false)
        .await
        .unwrap();
    // While the deaf job holds the source, a rigid job on another band is a conflict.
    let elsewhere = Tuning {
        center_hz: Hz(105_000_000),
        ..tuning()
    };
    let r = node
        .job_start(
            "monitor",
            file0.clone(),
            elsewhere,
            graph("passthrough"),
            None,
            false,
        )
        .await;
    assert!(matches!(r, Err(NodeError::Lease(_))), "{r:?}");
    assert!(job_streams(&node, &id) > 0);

    let t = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(5), node.job_stop(&id))
        .await
        .expect("the stop answers within its bound and a margin")
        .unwrap();
    assert!(t.elapsed() >= Duration::from_secs(2), "{:?}", t.elapsed());
    let rec = node.job_list().into_iter().find(|r| r.id == id).unwrap();
    assert_eq!(rec.state, JobState::Stopped);
    assert_eq!(rec.context["forced"], "a stage did not end within 2 s");
    assert_eq!(on_disk(dir.path(), &id).state, JobState::Stopped);
    assert_eq!(
        on_disk(dir.path(), &id).context["forced"],
        "a stage did not end within 2 s"
    );
    assert!(node.lease_holders(&file0).is_empty());
    assert_eq!(job_streams(&node, &id), 0);
    common::until("the deaf stage is dropped", Duration::from_secs(2), || {
        dropped.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    // The source is free: a rigid job on the other band starts.
    node.job_start(
        "monitor",
        file0.clone(),
        elsewhere,
        graph("passthrough"),
        None,
        false,
    )
    .await
    .unwrap();
}

// Plan 42: a job runs the handler it names or the one the policy picks.

mod common;
use common::handlers::{self as h, ALT, MODE, OWN};
use zeta_core::modes::policy::Passed;
use zeta_core::ops::{JobKind, Op, OpError, OpResult};
use zeta_core::sets::SetState;
use zeta_core::types::StreamKind;

/// A node on [`h::Radio`] with the `alt` handler file (packets beside its events when
/// `packets`) and the `external_decode` stand-in.
async fn handler_node(dir: &Path, packets: bool) -> Node {
    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    Node::open(h::cfg(dir, packets), h::stages(None), ports)
        .await
        .unwrap()
}

fn listed(node: &Node, id: &JobId) -> JobRecord {
    node.job_list()
        .into_iter()
        .find(|r| &r.id == id)
        .expect("job listed")
}

/// The params of the job's `external_decode` node.
fn decode_params(rec: &JobRecord) -> serde_json::Value {
    rec.graph
        .nodes
        .iter()
        .find(|n| n.kind == "external_decode")
        .expect("an external_decode node")
        .params
        .clone()
}

/// A `job_start` of `fm_demod` at 100 MHz with `handler` and `needs`.
fn fm_op(handler: Option<&str>, needs: &[StreamKind]) -> zeta_core::ops::Op {
    h::start_kind_op(JobKind::FmDemod, 100_000_000, 12_500, handler, needs)
}

#[tokio::test]
async fn job_start_takes_the_policys_handler_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let chosen = h::start(&node, None, &[]).await;
    let rec = listed(&node, &chosen);
    assert_eq!(
        (rec.handler.as_deref(), rec.handler_named),
        (Some(OWN), false)
    );
    assert_eq!(
        decode_params(&rec),
        serde_json::json!({"mode": MODE, "bandwidth_hz": 2_400_000})
    );
    // `job_list` gives it, and the record on disk keeps it.
    let wire = serde_json::to_value(&rec).unwrap();
    assert_eq!(wire["handler"], OWN);
    assert_eq!(wire["handler_named"], false);
    assert_eq!(on_disk(dir.path(), &chosen).handler.as_deref(), Some(OWN));
    node.job_stop(&chosen).await.unwrap();

    let named = h::start(&node, Some(ALT), &[]).await;
    let rec = listed(&node, &named);
    assert_eq!(
        (rec.handler.as_deref(), rec.handler_named),
        (Some(ALT), true)
    );
    assert_eq!(
        decode_params(&rec),
        serde_json::json!({"mode": MODE, "handler": ALT, "bandwidth_hz": 2_400_000})
    );
    node.job_stop(&named).await.unwrap();
    // A kind of no mode row records none.
    let Ok(OpResult::Job(fm)) = node.apply(fm_op(None, &[])).await else {
        panic!("fm_demod start")
    };
    let rec = listed(&node, &fm);
    assert_eq!((rec.handler, rec.handler_named), (None, false));
    assert_eq!(
        serde_json::to_value(listed(&node, &fm)).unwrap()["handler"],
        serde_json::Value::Null
    );
}

#[tokio::test]
async fn a_named_handler_that_is_unavailable_is_refused_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    h::alt_goes_missing(&node);
    let r = h::try_start(&node, Some(ALT), &[]).await;
    assert_eq!(
        r,
        Err(OpError::Other {
            message: format!("{MODE}: handler {ALT} is unavailable: {}", h::ALT_MISSING),
        })
    );
    assert!(node.job_list().is_empty(), "nothing started");
    // The policy passes it over.
    let id = h::start(&node, None, &[]).await;
    assert_eq!(listed(&node, &id).handler.as_deref(), Some(OWN));
}

/// Set in the re-run of [`a_node_opened_without_the_cli_probes_its_handler_files`] whose
/// environment pins `onair-rx` missing.
const NO_ONAIR_CHILD: &str = "ZETA_JOBS_NO_ONAIR_CHILD";

/// A node opened directly (no `zeta` crate probe before it) looks up its handler files'
/// programs itself: the embedded OnAir with no `onair-rx` is unavailable, with the
/// lookup's reason, and a start naming it is refused with that reason rather than
/// failing at launch. The lookup reads the process's environment, so the test re-runs
/// itself in a child whose `ZETA_HANDLER_ONAIR_RX` names no program (no `set_var` in a
/// threaded test binary): whatever the developer's shell or `PATH` has, it is missing.
#[tokio::test]
async fn a_node_opened_without_the_cli_probes_its_handler_files() {
    if std::env::var_os(NO_ONAIR_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_node_opened_without_the_cli_probes_its_handler_files",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(NO_ONAIR_CHILD, "1")
            .env("ZETA_HANDLER_ONAIR_RX", "/nonexistent/zeta-test/onair-rx")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    let node = Node::open(common::cfg(dir.path(), true), h::stages(None), ports)
        .await
        .unwrap();
    let modes = node.modes();
    let onair = modes.handler(MODE, "onair").expect("the embedded onair");
    assert_eq!(onair.state, zeta_core::modes::ModeState::Unavailable);
    assert_eq!(onair.program, None);
    let reason = onair.reason.clone().unwrap_or_default();
    assert_eq!(
        reason,
        "onair-rx: missing (https://github.com/ciphernaut/onair-rx) — modes: acars_decode, \
         adsb_decode, ais_decode, aprs_decode, ble_decode, dfm_decode, \
         dmr_decode, dvbs_decode, dvbs_ip_decode, dvbt_decode, flex_decode, gsmr_decode, \
         hfdl_decode, ism_decode, lorawan_decode, lte_decode, m17_decode, m20_decode, \
         p25_decode, pocsag_decode, rds_decode, rs41_decode, tetra_decode, \
         thread_decode, vdl2_decode, wifi_decode, wisun_decode, zigbee_decode, \
         zwave_decode"
    );
    let r = h::try_start(&node, Some("onair"), &[]).await;
    assert_eq!(
        r,
        Err(OpError::Other {
            message: format!("{MODE}: handler onair is unavailable: {reason}"),
        })
    );
    assert!(node.job_list().is_empty(), "nothing started");
}

/// Set in the re-run of [`a_launcher_row_with_no_sh_is_unavailable`] whose environment
/// pins `sh` absent.
const NO_SH_CHILD: &str = "ZETA_JOBS_NO_SH_CHILD";

/// A row whose block names a launcher (plan 56, task 28b: `decoder.launch`, a file the
/// node runs through `sh` in place of the program) is only as ready as the shell it
/// needs: with no `sh` on the host the row is `unavailable` saying so, its program
/// found or not, and a start naming it is refused rather than failing at the run. The
/// lookup reads the process's environment, so the test re-runs itself in a child whose
/// `ZETA_HANDLER_SH` names no program (no `set_var` in a threaded test): whatever the
/// developer's shell or `PATH` has, the shell is missing.
#[tokio::test]
async fn a_launcher_row_with_no_sh_is_unavailable() {
    if std::env::var_os(NO_SH_CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_launcher_row_with_no_sh_is_unavailable",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(NO_SH_CHILD, "1")
            .env("ZETA_HANDLER_SH", "/nonexistent/zeta-test/sh")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    // The row under test: `adsb_decode` under an id of its own, its program a script
    // the test writes (found on every host) and its decoder launching through a file.
    let dir = tempfile::tempdir().unwrap();
    let row = |id: &str, version: bool| {
        let (_, text) = zeta_core::modes::ModeRegistry::embedded()
            .into_iter()
            .find(|(f, _)| f.ends_with("adsb_decode.json"))
            .expect("embedded adsb_decode");
        let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
        row["id"] = id.into();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("zeta-launch-decoder");
        std::fs::write(&program, "#!/bin/sh\nexec \"$$@\"\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        row["decoder"]["programs"] = serde_json::json!([program.display().to_string()]);
        row["decoder"]["files"] = serde_json::json!([{"name": "launch", "body": "exec \"$$@\"\n"}]);
        row["decoder"]["launch"] = "launch".into();
        if version {
            // A row its open probes (never ran: the shell is probed first).
            row["decoder"]["version"] = serde_json::json!({
                "args": ["--version"],
                "match": "^zeta-launch-decoder (\\d+(?:\\.\\d+)*)",
                "min": "0",
            });
        }
        row.to_string()
    };
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("launch_decode.json"), row("launch_decode", true)).unwrap();
    // A row without a version block, its probe left to a `modes_reload`'s own.
    std::fs::write(
        modes.join("launch_plain_decode.json"),
        row("launch_plain_decode", false),
    )
    .unwrap();
    let mut cfg = common::cfg(dir.path(), true);
    cfg.modes_dir = Some(modes);

    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    let node = Node::open(cfg, h::stages(None), ports).await.unwrap();
    let modes = node.modes();
    let own = modes
        .all()
        .iter()
        .find(|m| m.row.id.0 == "launch_decode")
        .expect("the launcher row")
        .handler(None)
        .expect("the row's own handler");
    assert_eq!(
        own.state,
        zeta_core::modes::ModeState::Unavailable,
        "{own:?}"
    );
    assert_eq!(
        own.reason.as_deref(),
        Some("sh: missing (a launcher's shell) — modes: launch_decode"),
        "{own:?}"
    );

    // A start naming it is refused, the reason in the text, rather than run: no
    // handler of the row is ready.
    let op = serde_json::json!({
        "op": "job_start", "kind": "launch_decode", "source": h::RADIO,
        "center_hz": 1_090_000_000u64, "bandwidth_hz": 2_400_000u64,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
    });
    let e = node
        .apply(serde_json::from_value(op).unwrap())
        .await
        .expect_err("a start of an unavailable row ran");
    let msg = e.to_string();
    assert!(msg.contains("sh: missing (a launcher's shell)"), "{msg}");
    assert!(node.job_list().is_empty(), "nothing started");

    // The row without a version block, left as loaded at the open, is probed by a
    // reload: unavailable with the same reason.
    node.modes_reload().await.expect("the reload");
    let own = node
        .modes()
        .all()
        .iter()
        .find(|m| m.row.id.0 == "launch_plain_decode")
        .expect("the plain launcher row")
        .handler(None)
        .expect("the row's own handler");
    assert_eq!(
        own.state,
        zeta_core::modes::ModeState::Unavailable,
        "{own:?}"
    );
    assert_eq!(
        own.reason.as_deref(),
        Some("sh: missing (a launcher's shell) — modes: launch_plain_decode"),
        "{own:?}"
    );
}

#[tokio::test]
async fn an_unknown_handler_names_the_known_ones() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let r = h::try_start(&node, Some("nope"), &[]).await;
    assert_eq!(
        r,
        Err(OpError::Unknown {
            field: "handler".into(),
            value: "nope".into(),
            known: vec![OWN.into(), ALT.into()],
        })
    );
    assert!(node.job_list().is_empty(), "nothing started");
}

#[tokio::test]
async fn needs_packet_with_no_such_handler_is_no_handler() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let r = h::try_start(&node, None, &[StreamKind::Packet]).await;
    let passed = |id: &str| Passed {
        id: id.into(),
        why: "outputs no packet".into(),
    };
    assert_eq!(
        r,
        Err(OpError::NoHandler {
            mode: MODE.into(),
            passed: vec![passed(OWN), passed(ALT)],
        })
    );
    // `needs` takes the kinds a decoder outputs only.
    let r = h::try_start(&node, None, &[StreamKind::Iq]).await;
    assert_eq!(
        r,
        Err(OpError::Unknown {
            field: "needs".into(),
            value: "iq".into(),
            known: vec![
                "event".into(),
                "packet".into(),
                "audio".into(),
                "ts".into(),
                "artefact".into(),
            ],
        })
    );
    assert!(node.job_list().is_empty(), "nothing started");

    // With alt giving packets, `needs` picks it over the row's own.
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), true).await;
    let id = h::start(&node, None, &[StreamKind::Packet]).await;
    let rec = listed(&node, &id);
    assert_eq!(
        (rec.handler.as_deref(), rec.handler_named),
        (Some(ALT), false)
    );
}

#[tokio::test]
async fn handler_and_needs_are_refused_on_a_kind_that_is_no_mode_row() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let refused = Err(OpError::Other {
        message: "fm_demod has no handlers".into(),
    });
    assert_eq!(node.apply(fm_op(Some("x"), &[])).await, refused);
    assert_eq!(node.apply(fm_op(None, &[StreamKind::Event])).await, refused);
    assert!(node.job_list().is_empty(), "nothing started");
    assert!(matches!(
        node.apply(fm_op(None, &[])).await,
        Ok(OpResult::Job(_))
    ));
}

#[tokio::test]
async fn the_same_mode_on_the_same_band_with_another_handler_is_not_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let own = h::start(&node, None, &[]).await;
    let alt = h::start(&node, Some(ALT), &[]).await;
    assert_ne!(own, alt);
    // The same handler again is the first's repeat, as before handlers.
    let again = |job: &JobId| {
        Err(OpError::Duplicate {
            message: format!(
                "an identical {MODE} already runs on {} at 1090000000/2400000 Hz as job {}",
                h::RADIO,
                job.0
            ),
            job: job.clone(),
        })
    };
    assert_eq!(h::try_start(&node, None, &[]).await, again(&own));
    assert_eq!(h::try_start(&node, Some(OWN), &[]).await, again(&own));
    assert_eq!(h::try_start(&node, Some(ALT), &[]).await, again(&alt));
    assert_eq!(node.job_list().len(), 2);
}

// Plan 43: Send to starts a sibling beside a running job, and both carry its group.

/// [`handler_node`], with its radio.
async fn handler_node_with_radio(dir: &Path, packets: bool) -> (Node, Arc<h::Radio>) {
    let radio = h::Radio::new();
    let ports: Vec<Arc<dyn Port>> = vec![radio.clone()];
    let node = Node::open(h::cfg(dir, packets), h::stages(None), ports)
        .await
        .unwrap();
    (node, radio)
}

/// The id of a job a start answered.
fn started(r: Result<OpResult, OpError>) -> JobId {
    match r {
        Ok(OpResult::Job(id)) => id,
        r => panic!("a job: {r:?}"),
    }
}

/// Wait until every job of `ids` is listed `Running`.
async fn until_running(node: &Node, ids: &[&JobId]) {
    common::until("the jobs run", Duration::from_secs(10), || {
        ids.iter()
            .all(|id| listed(node, id).state == JobState::Running)
    })
    .await;
}

#[tokio::test]
async fn a_sibling_starts_beside_a_running_job_and_both_carry_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let (node, radio) = handler_node_with_radio(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    until_running(&node, &[&first]).await;
    let tunes = radio.tunes();
    let sib = started(h::start_beside(&node, &first, Some(ALT), &[]).await);
    until_running(&node, &[&first, &sib]).await;
    assert_eq!(listed(&node, &first).group, Some(first.clone()));
    let rec = listed(&node, &sib);
    assert_eq!(rec.group, Some(first.clone()));
    assert_eq!(
        (rec.handler.as_deref(), rec.handler_named),
        (Some(ALT), true)
    );
    assert_eq!(rec.tuning, listed(&node, &first).tuning);
    assert_eq!(radio.tunes(), tunes, "the sibling's start tunes nothing");
    assert_eq!(on_disk(dir.path(), &first).group, Some(first.clone()));
    assert_eq!(on_disk(dir.path(), &sib).group, Some(first.clone()));
    let wire = serde_json::to_value(listed(&node, &sib)).unwrap();
    assert_eq!(wire["group"], first.0.as_str());
}

#[tokio::test]
async fn send_to_from_a_sibling_joins_its_group() {
    let dir = tempfile::tempdir().unwrap();
    h::write_handler(dir.path(), "alt2", false);
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    let sib = started(h::start_beside(&node, &first, Some(ALT), &[]).await);
    let third = started(h::start_beside(&node, &sib, Some("alt2"), &[]).await);
    until_running(&node, &[&first, &sib, &third]).await;
    for id in [&first, &sib, &third] {
        assert_eq!(listed(&node, id).group, Some(first.clone()), "{id:?}");
    }
    let members: Vec<JobId> = node
        .group_members(&first)
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(members, vec![first, sib, third], "oldest first");
}

#[tokio::test]
async fn beside_refuses_a_handler_the_group_already_runs() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    let refused = |handler: &str, member: &JobId| {
        Err(OpError::Duplicate {
            message: format!(
                "handler {handler} already runs beside job {} as job {}",
                first.0, member.0
            ),
            job: member.clone(),
        })
    };
    assert_eq!(
        h::start_beside(&node, &first, Some(OWN), &[]).await,
        refused(OWN, &first)
    );
    assert_eq!(
        listed(&node, &first).group,
        None,
        "a refusal writes no group"
    );
    let sib = started(h::start_beside(&node, &first, Some(ALT), &[]).await);
    assert_eq!(
        h::start_beside(&node, &first, Some(ALT), &[]).await,
        refused(ALT, &sib)
    );
    // Named from the sibling, `beside job` is the job named.
    assert_eq!(
        h::start_beside(&node, &sib, Some(OWN), &[]).await,
        Err(OpError::Duplicate {
            message: format!(
                "handler {OWN} already runs beside job {} as job {}",
                sib.0, first.0
            ),
            job: first.clone(),
        })
    );
    assert_eq!(node.job_list().len(), 2);
}

/// A job outside the group running the handler on the band is the ordinary duplicate,
/// checked after the group's (design call 28).
#[tokio::test]
async fn beside_a_handler_run_outside_the_group_is_a_duplicate_naming_that_job() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    let stranger = h::start(&node, Some(ALT), &[]).await;
    assert_eq!(
        h::start_beside(&node, &first, Some(ALT), &[]).await,
        Err(OpError::Duplicate {
            message: format!(
                "an identical {MODE} already runs on {} at 1090000000/2400000 Hz as job {}",
                h::RADIO,
                stranger.0
            ),
            job: stranger.clone(),
        })
    );
    assert_eq!(listed(&node, &first).group, None);
    assert_eq!(listed(&node, &stranger).group, None);
}

#[tokio::test]
async fn beside_without_a_handler_names_the_free_ones() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    assert_eq!(
        h::start_beside(&node, &first, None, &[]).await,
        Err(OpError::Other {
            message: format!("beside needs a handler: one of {ALT}"),
        })
    );
    started(h::start_beside(&node, &first, Some(ALT), &[]).await);
    assert_eq!(
        h::start_beside(&node, &first, None, &[]).await,
        Err(OpError::Other {
            message: format!("beside needs a handler: the group already runs dump1090, {ALT}"),
        })
    );
}

/// The Send-to group's second-sibling advice is given only when the mode's program
/// declares options: a beside start naming no handler of a mode whose row takes
/// options is told to name another option value, the group already running the row's
/// one handler.
#[tokio::test]
async fn a_beside_start_naming_no_handler_of_a_mode_with_options_is_told_the_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let first = started(node.apply(options_op(serde_json::json!({}))).await);
    until_running(&node, &[&first]).await;
    let op = serde_json::from_value::<Op>(serde_json::json!({
        "op": "job_start", "kind": OPT_MODE, "source": "file0",
        "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": {}, "beside": first.0,
    }))
    .expect("a job_start op");
    assert_eq!(
        node.apply(op).await,
        Err(OpError::Other {
            message: concat!(
                "beside needs a handler: the group already runs fake_lines; ",
                "name one with another option value for a second sibling"
            )
            .into(),
        })
    );
    let _ = node.job_stop(&first).await;
}

#[tokio::test]
async fn beside_refuses_a_band_that_is_not_the_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    let refused = |field: &str, asked: &str, its: &str| {
        Err(OpError::Other {
            message: format!(
                "beside job {}: {field} is {asked}, the job's is {its}",
                first.0
            ),
        })
    };
    let apply = |op: serde_json::Value| node.apply(serde_json::from_value(op).unwrap());
    let mut op = h::beside_op(&node, &first, Some(ALT), &[]);
    op["center_hz"] = 1_090_001_000u64.into();
    assert_eq!(
        apply(op).await,
        refused("center_hz", "1090001000", "1090000000")
    );
    let mut op = h::beside_op(&node, &first, Some(ALT), &[]);
    op["bandwidth_hz"] = 2_000_000u64.into();
    assert_eq!(
        apply(op).await,
        refused("bandwidth_hz", "2000000", "2400000")
    );
    // A `replace` is refused with it: Send to stops nothing.
    let mut op = h::beside_op(&node, &first, Some(ALT), &[]);
    op["replace"] = serde_json::json!([first.0]);
    assert_eq!(
        apply(op).await,
        Err(OpError::Other {
            message: "beside: replace must be empty (Send to stops nothing)".into(),
        })
    );
    // An unknown job is `unknown`.
    let ghost = JobId::new();
    let mut op = h::beside_op(&node, &first, Some(ALT), &[]);
    op["beside"] = ghost.0.clone().into();
    assert!(matches!(
        apply(op).await,
        Err(OpError::Unknown { field, value, .. }) if field == "job" && value == ghost.0
    ));
    assert_eq!(node.job_list().len(), 1, "nothing started");
    assert_eq!(listed(&node, &first).group, None);
}

#[tokio::test]
async fn beside_refuses_a_job_that_cannot_be_sent_from() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let Ok(OpResult::Job(fm)) = node.apply(fm_op(None, &[])).await else {
        panic!("fm_demod start")
    };
    until_running(&node, &[&fm]).await;
    let op = serde_json::json!({
        "op": "job_start", "kind": MODE, "source": h::RADIO,
        "center_hz": 100_000_000u64, "bandwidth_hz": 12_500u64,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "handler": ALT, "needs": [], "beside": fm.0,
    });
    assert_eq!(
        node.apply(serde_json::from_value(op).unwrap()).await,
        Err(OpError::Other {
            message: format!("job {} cannot be sent from: fm_demod has no handlers", fm.0),
        })
    );
}

#[tokio::test]
async fn beside_refuses_a_stopped_job_and_writes_no_group() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    node.job_stop(&first).await.unwrap();
    common::until("the job stops", Duration::from_secs(10), || {
        listed(&node, &first).state == JobState::Stopped
    })
    .await;
    assert_eq!(
        h::start_beside(&node, &first, Some(ALT), &[]).await,
        Err(OpError::Other {
            message: format!("job {} is stopped", first.0),
        })
    );
    assert_eq!(listed(&node, &first).group, None);
    assert_eq!(node.job_list().len(), 1);
}

#[tokio::test]
async fn stopping_the_first_member_leaves_its_sibling_running_in_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    let sib = started(h::start_beside(&node, &first, Some(ALT), &[]).await);
    until_running(&node, &[&first, &sib]).await;
    node.job_stop(&first).await.unwrap();
    common::until("the first job stops", Duration::from_secs(10), || {
        listed(&node, &first).state == JobState::Stopped
    })
    .await;
    let rec = listed(&node, &sib);
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(rec.group, Some(first.clone()));
    let members: Vec<JobId> = node
        .group_members(&first)
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(members, vec![sib]);
}

#[tokio::test]
async fn a_failed_sibling_start_leaves_the_first_job_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let first = h::start(&node, None, &[]).await;
    until_running(&node, &[&first]).await;
    let before = listed(&node, &first);
    h::alt_goes_missing(&node);
    assert_eq!(
        h::start_beside(&node, &first, Some(ALT), &[]).await,
        Err(OpError::Other {
            message: format!("{MODE}: handler {ALT} is unavailable: {}", h::ALT_MISSING),
        })
    );
    let after = listed(&node, &first);
    assert_eq!(after.state, JobState::Running);
    assert_eq!(after.group, None);
    assert_eq!(after.tuning, before.tuning);
    assert_eq!(on_disk(dir.path(), &first).group, None);
    assert_eq!(node.job_list().len(), 1);
}

/// History keeps one terminal record per handler: a stopped job of another handler on
/// the same band is no re-run of the first (both records stay, run side by side or one
/// after the other), while a re-run on the same handler still takes its predecessor's
/// slot. A record from before handlers counts as the row's own handler's.
#[tokio::test]
async fn a_stopped_job_of_another_handler_keeps_its_record() {
    let dir = tempfile::tempdir().unwrap();
    let node = handler_node(dir.path(), false).await;
    let ids = |node: &Node| {
        let mut ids: Vec<JobId> = node.job_list().into_iter().map(|r| r.id).collect();
        ids.sort();
        ids
    };
    let sorted = |mut v: Vec<JobId>| {
        v.sort();
        v
    };
    // Side by side, then stopped.
    let own = h::start(&node, Some(OWN), &[]).await;
    let alt = h::start(&node, Some(ALT), &[]).await;
    node.job_stop(&own).await.unwrap();
    node.job_stop(&alt).await.unwrap();
    assert_eq!(ids(&node), sorted(vec![own.clone(), alt.clone()]));
    // One after the other: alt again, started after the own job ended.
    let alt2 = h::start(&node, Some(ALT), &[]).await;
    node.job_stop(&alt2).await.unwrap();
    assert_eq!(ids(&node), sorted(vec![own.clone(), alt2.clone()]));
    // The own record made one from before handlers: the next own job is its re-run.
    drop(node);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let p = dir
        .path()
        .join("state")
        .join("jobs")
        .join(format!("{}.json", own.0));
    let mut old: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    old["handler"] = serde_json::Value::Null;
    old["handler_named"] = false.into();
    std::fs::write(&p, old.to_string()).unwrap();
    let node = handler_node(dir.path(), false).await;
    assert_eq!(listed(&node, &own).handler, None);
    let own2 = h::start(&node, None, &[]).await;
    assert_eq!(listed(&node, &own2).handler.as_deref(), Some(OWN));
    node.job_stop(&own2).await.unwrap();
    assert_eq!(ids(&node), sorted(vec![alt2, own2]));
}

// Plan 47: a row with no decoder of its own starts only through a handler.

/// A node on [`h::Radio`] over [`h::nodec_cfg`] (`handler` as there) with the
/// `external_decode` stand-in, its sets read from `<dir>/sets`.
async fn nodec_node(dir: &Path, handler: Option<bool>) -> Node {
    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    let cfg = NodeConfig {
        sets_dir: Some(dir.join("sets")),
        ..h::nodec_cfg(dir, handler)
    };
    Node::open(cfg, h::stages(None), ports).await.unwrap()
}

/// `mode nodec_decode is unavailable: <reason>`.
fn nodec_refusal(reason: &str) -> Result<OpResult, OpError> {
    Err(OpError::Other {
        message: format!("mode {} is unavailable: {reason}", h::NODEC),
    })
}

#[tokio::test]
async fn a_row_with_no_decoder_starts_through_its_handler() {
    let dir = tempfile::tempdir().unwrap();
    let node = nodec_node(dir.path(), Some(true)).await;
    // Named by none, the policy's pick runs, and the record names it.
    let Ok(OpResult::Job(id)) = node.apply(h::nodec_op(None)).await else {
        panic!("nodec_decode start")
    };
    let rec = listed(&node, &id);
    assert_eq!(
        (rec.handler.as_deref(), rec.handler_named),
        (Some(ALT), false)
    );
    assert_eq!(
        decode_params(&rec),
        serde_json::json!({"mode": h::NODEC, "handler": ALT, "bandwidth_hz": 2_400_000})
    );
    assert_eq!(on_disk(dir.path(), &id).handler.as_deref(), Some(ALT));
    node.job_stop(&id).await.unwrap();
    // Named, it runs; the stand-in is refused with its reason, never launched.
    let Ok(OpResult::Job(named)) = node.apply(h::nodec_op(Some(ALT))).await else {
        panic!("nodec_decode start naming alt")
    };
    assert_eq!(listed(&node, &named).handler.as_deref(), Some(ALT));
    node.job_stop(&named).await.unwrap();
    let before = node.job_list().len();
    assert_eq!(
        node.apply(h::nodec_op(Some("none"))).await,
        Err(OpError::Other {
            message: format!(
                "{}: handler none is unavailable: the row has no decoder of its own",
                h::NODEC
            ),
        })
    );
    // An unknown one names the handlers there are, the stand-in left out.
    assert_eq!(
        node.apply(h::nodec_op(Some("nope"))).await,
        Err(OpError::Unknown {
            field: "handler".into(),
            value: "nope".into(),
            known: vec![ALT.into()],
        })
    );
    assert_eq!(node.job_list().len(), before, "nothing more started");

    // No handler file serving it: refused with the row's reason.
    let dir = tempfile::tempdir().unwrap();
    let node = nodec_node(dir.path(), None).await;
    let refusal = nodec_refusal(h::NO_DECODER_REASON);
    assert_eq!(node.apply(h::nodec_op(None)).await, refusal);
    let needs = h::start_kind_op(
        JobKind::Mode(zeta_core::modes::ModeId(h::NODEC.into())),
        1_090_000_000,
        2_400_000,
        None,
        &[StreamKind::Packet],
    );
    assert_eq!(node.apply(needs).await, refusal);
    assert!(node.job_list().is_empty(), "nothing started");

    // Its handler's program missing: the reason names it.
    let dir = tempfile::tempdir().unwrap();
    let node = nodec_node(dir.path(), Some(false)).await;
    let why = node
        .modes()
        .handler(h::NODEC, ALT)
        .and_then(|a| a.reason.clone())
        .unwrap();
    let reason = format!("{}; {ALT}: {why}", h::NO_DECODER_REASON);
    assert_eq!(node.apply(h::nodec_op(None)).await, nodec_refusal(&reason));
    assert!(node.job_list().is_empty(), "nothing started");
}

/// Every other way a job starts refuses a row with no decoder and no handler, with the
/// row's reason: a set's member, a set's watch naming it, a watch's `graph_put` naming
/// it, a plan, and a capture's replay. (Identify passes over it: `identify.rs`.)
#[tokio::test]
async fn nothing_starts_a_row_with_no_decoder_and_no_handler() {
    let dir = tempfile::tempdir().unwrap();
    let sets = dir.path().join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let member = |id: &str, kind: &str, params: &str| {
        format!(
            r#"{{"id": "{id}", "radio": "r", "op": "job_start", "kind": "{kind}",
                "center_hz": 1090000000, "bandwidth_hz": 2400000, "deviation_hz": null,
                "sideband": null{params}}}"#
        )
    };
    let set = format!(
        r#"{{"id": "nodec", "name": "nodec", "notes": "", "radios": {{"r": {{"note": "any"}}}},
            "members": [{}, {}]}}"#,
        member("decoder", h::NODEC, ""),
        member(
            "watch",
            "watch",
            &format!(r#", "params": {{"modes": ["{}"]}}"#, h::NODEC)
        ),
    );
    std::fs::write(sets.join("nodec.json"), set).unwrap();
    let node = nodec_node(dir.path(), None).await;
    let reason = h::NO_DECODER_REASON;

    // A set: each member refused, nothing started.
    let r = node
        .apply(Op::SetStart {
            set: "nodec".into(),
            radios: [("r".to_string(), Some(SourceId(h::RADIO.into())))]
                .into_iter()
                .collect(),
            members: None,
            replace: vec![],
            prefer: vec![],
        })
        .await;
    let Ok(OpResult::SetStart {
        started, refused, ..
    }) = r
    else {
        panic!("set_start: {r:?}")
    };
    assert!(started.is_empty(), "{started:?}");
    let refusals: Vec<(String, String)> = refused
        .iter()
        .map(|r| (r.member.clone(), r.error.to_string()))
        .collect();
    assert_eq!(refusals.len(), 2, "{refusals:?}");
    for (member, error) in &refusals {
        assert!(error.contains(reason), "{member}: {error}");
    }

    // A watch's `modes` naming it, put on a running watch.
    let watch = h::start_kind_op(JobKind::Watch, 1_090_000_000, 2_400_000, None, &[]);
    let Ok(OpResult::Job(watch)) = node.apply(watch).await else {
        panic!("watch start")
    };
    let mut graph = listed(&node, &watch).graph;
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["modes"] = serde_json::json!([h::NODEC]);
    let r = node
        .apply(Op::GraphPut {
            job: watch.clone(),
            graph,
        })
        .await;
    let e = r.expect_err("graph_put naming the row");
    assert!(e.to_string().contains(reason), "{e}");
    node.job_stop(&watch).await.unwrap();

    // A plan.
    let r = node
        .apply(Op::PlanStart {
            plan: "uhf_cb_au".into(),
            channels: Some(vec![1]),
            group: None,
            kind: JobKind::Mode(zeta_core::modes::ModeId(h::NODEC.into())),
            source: SourceId(h::RADIO.into()),
            deviation_hz: None,
            sideband: None,
            speech_level: None,
            attach: None,
            language: None,
            replace: vec![],
        })
        .await;
    let text = match &r {
        Ok(OpResult::PlanStart {
            started, refused, ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            serde_json::to_string(refused).unwrap()
        }
        Err(e) => e.to_string(),
        r => panic!("plan_start: {r:?}"),
    };
    assert!(text.contains(reason), "{text}");

    // A capture's replay.
    let rate = 2_400_000u64;
    let iq = vec![Complex::new(0.0f32, 0.0); rate as usize / 10];
    let capture = node
        .bursts()
        .write(
            zeta_core::bursts::NewCapture {
                source: SourceId(h::RADIO.into()),
                set: JobId("nodec".into()),
                center_hz: Hz(1_090_000_000),
                bandwidth_hz: Hz(rate),
                sample_rate_hz: Hz(rate),
                start_ns: 1_760_000_000_000_000_000,
                end_ns: 1_760_000_000_100_000_000,
                features: serde_json::json!({}),
                signal: None,
                job: JobId("nodec".into()),
                watch: None,
                allocations: serde_json::json!([]),
                file_center_hz: None,
                trial: false,
            },
            &iq,
        )
        .unwrap()
        .id;
    for packets in [false, true] {
        let r = node
            .apply(Op::CaptureDecode {
                capture: capture.clone(),
                kind: h::NODEC.into(),
                handler: None,
                packets,
                options: std::collections::BTreeMap::new(),
            })
            .await;
        assert_eq!(r, nodec_refusal(reason), "packets {packets}");
    }
    assert!(
        node.job_list()
            .iter()
            .all(|r| r.kind != h::NODEC && r.state != JobState::Running),
        "{:?}",
        node.job_list()
    );
}

// Plan 56, task 6: a program row's options — resolution and identity.

/// The mode id of the options row below.
const OPT_MODE: &str = "opts_decode";

/// The row of the options tests: `fake_lines` (zeta-ext's) run with `--gain $opt.gain
/// --limit $opt.limit`, an option of each form, its own events on stdout.
fn options_row(gain: &str, limit: u64) -> serde_json::Value {
    options_row_of(
        serde_json::json!(["--gain", "$opt.gain", "--limit", "$opt.limit"]),
        serde_json::json!({
            "gain": {"default": gain, "values": ["low", "mid", "high"]},
            "limit": {"default": limit, "min": 1, "max": 10}
        }),
    )
}

/// The row of the options tests with its decoder's `args` and `options` given whole:
/// `fake_lines` (zeta-ext's), its own events on stdout.
fn options_row_of(args: serde_json::Value, options: serde_json::Value) -> serde_json::Value {
    let mut row = serde_json::json!({
        "id": OPT_MODE,
        "name": "opts_decode options row",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "OPTS",
        "protocol": "opts",
        "decoder": {
            "kind": "program",
            "programs": [
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../zeta-ext/tests/fake_lines")
                    .display()
                    .to_string()
            ],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"}
        },
        "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000,
            "quick": null},
        "catalogue": []
    });
    row["decoder"]["args"] = args;
    row["decoder"]["options"] = options;
    row
}

/// A node on the tone source over a modes directory holding `row`, its program rows run
/// by the real `external_decode` (zeta-ext's), not the stand-in.
async fn options_node(dir: &Path, row: serde_json::Value) -> Node {
    options_node_over(dir, row, None).await
}

/// [`options_node`] with the one-member set `opts` over [`OPT_MODE`]: its member starts
/// on the `file0` source at the `job_start` band the options tests use, so a
/// `set_start` runs the whole set route — the member's check, its duplicate look and
/// its launch — on the real `external_decode`.
async fn options_set_node(dir: &Path, row: serde_json::Value) -> Node {
    let sets = dir.join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let set = format!(
        r#"{{"id": "opts", "name": "opts", "notes": "", "radios": {{"r": {{"note": "opts"}}}},
            "members": [
              {{"id": "m", "radio": "r", "op": "job_start", "kind": "{OPT_MODE}",
                "center_hz": 100000000, "bandwidth_hz": 12500, "deviation_hz": null,
                "sideband": null}}]}}"#
    );
    std::fs::write(sets.join("opts.json"), set).unwrap();
    options_node_over(dir, row, Some(sets)).await
}

/// [`options_set_node`] over [`options_node`]: the one-member set `opts` over
/// [`OPT_MODE`], its member naming `options` of the row (`null` for none, running the
/// handler's own defaults).
async fn options_set_node_of(
    dir: &Path,
    row: serde_json::Value,
    options: serde_json::Value,
) -> Node {
    let sets = dir.join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let set = format!(
        r#"{{"id": "opts", "name": "opts", "notes": "", "radios": {{"r": {{"note": "opts"}}}},
            "members": [
              {{"id": "m", "radio": "r", "op": "job_start", "kind": "{OPT_MODE}",
                "center_hz": 100000000, "bandwidth_hz": 12500, "deviation_hz": null,
                "sideband": null, "options": {options}}}]}}"#
    );
    std::fs::write(sets.join("opts.json"), set).unwrap();
    options_node_over(dir, row, Some(sets)).await
}

/// [`options_node`] with several one-member sets over [`OPT_MODE`], each of a `(id,
/// options)` entry: the member of `id` with its `options` (`null` for no `options`
/// field, running the handler's own defaults).
async fn options_node_sets(
    dir: &Path,
    row: serde_json::Value,
    sets: &[(&str, Option<serde_json::Value>)],
) -> Node {
    let sets_dir = dir.join("sets");
    std::fs::create_dir_all(&sets_dir).unwrap();
    for (id, options) in sets {
        let options = match options {
            Some(o) => format!(", \"options\": {o}"),
            None => String::new(),
        };
        let set = format!(
            r#"{{"id": "{id}", "name": "{id}", "notes": "", "radios": {{"r": {{"note": "{id}"}}}},
                "members": [
                  {{"id": "m", "radio": "r", "op": "job_start", "kind": "{OPT_MODE}",
                    "center_hz": 100000000, "bandwidth_hz": 12500, "deviation_hz": null,
                    "sideband": null{options}}}]}}"#
        );
        std::fs::write(sets_dir.join(format!("{id}.json")), set).unwrap();
    }
    options_node_over(dir, row, Some(sets_dir)).await
}

/// [`options_node`] with the operator's sets directory `sets` beside its modes one.
async fn options_node_over(dir: &Path, row: serde_json::Value, sets: Option<PathBuf>) -> Node {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join(format!("{OPT_MODE}.json")), row.to_string()).unwrap();
    let (src, port) = source(dir);
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(
        zeta_ext::ExternalDecodeStage::deferred(handle.clone()).with_env([
            ("FAKE_LINES", r#"{"text":"{argv}"}"#),
            ("FAKE_AFTER_BYTES", "0"),
            ("FAKE_REPEAT_BYTES", "4800"),
        ]),
    ));
    let cfg = NodeConfig {
        modes_dir: Some(modes),
        sets_dir: sets,
        ..cfg(dir)
    };
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();
    node
}

/// A `job_start` of [`OPT_MODE`] at 100 MHz, 12.5 kHz wide, with `options`.
fn options_op(options: serde_json::Value) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": OPT_MODE, "source": "file0",
        "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": options,
    }))
    .expect("a job_start op")
}

/// The first event of `job`'s event stream within `within`: the `fake_lines` row's own
/// event, its `text` the program's substituted arguments.
async fn options_event(node: &Node, job: &JobId, within: Duration) -> String {
    let mut rx = None;
    let deadline = tokio::time::Instant::now() + within;
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no event from job {job:?}"
        );
        if rx.is_none()
            && let Some(s) = node
                .bus()
                .list()
                .into_iter()
                .find(|s| s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(job))
        {
            rx = node.bus().subscribe(&s.id);
        }
        if let Some(rx) = &mut rx {
            while let Ok(f) = rx.try_recv() {
                if let zeta_core::stream::Payload::Event(v) = f.payload
                    && let Some(t) = v["text"].as_str()
                {
                    return t.to_string();
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Plan 56, task 25b: the row of the ask-to-finish test — zeta-ext's `fake_finish`,
/// which ignores the end of its input and finishes 300 ms after it is asked.
fn finish_row() -> serde_json::Value {
    serde_json::json!({
        "id": OPT_MODE,
        "name": "opts_decode options row",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "OPTS",
        "protocol": "opts",
        "decoder": {
            "kind": "program",
            "programs": [
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../zeta-ext/tests/fake_finish")
                    .display()
                    .to_string()
            ],
            "args": ["--finish-ms", "300"],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "finish": {"signal": "int", "grace_ms": 20_000},
            "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"}
        },
        "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000,
            "quick": null},
        "catalogue": []
    })
}

/// Plan 56, task 25b: a stop asks its program to finish by a signal (`decoder.finish`):
/// the program exits 0 soon after the ask, and the stop answers within its bound with
/// the run ended cleanly — the job `stopped` without the `forced` note, its lease gone,
/// and a second job on the same band starts at once.
#[tokio::test]
async fn a_stopped_job_whose_program_is_asked_to_finish_ends_within_the_stop_bound() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), finish_row()).await;
    // Subscribed before the job starts: its events — the pid line first — are on the
    // source's feed.
    let bus = node.bus();
    let feed = bus
        .feed_of(&SourceId("file0".into()))
        .expect("the source's feed");
    let mut rx = bus.subscribe(&feed).expect("subscribe to the feed");
    let r = node.apply(options_op(serde_json::json!({}))).await;
    let Ok(OpResult::Job(first)) = r else {
        panic!("{r:?}")
    };
    // The stop asks only a program ready to be asked: its signal handlers are installed
    // by the time its pid line is on the feed, an ask before them a plain kill.
    common::until("the program's pid line", Duration::from_secs(10), || {
        rx.try_recv()
            .ok()
            .is_some_and(|f| f.provenance.job.as_ref() == Some(&first))
    })
    .await;
    let t = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(5), node.job_stop(&first))
        .await
        .expect("the stop answers within its bound and a margin")
        .unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "the stop ended at {:?}, without waiting for the program's finish",
        t.elapsed()
    );
    let rec = listed(&node, &first);
    assert_eq!(rec.state, JobState::Stopped);
    assert!(
        rec.context.get("forced").is_none(),
        "a program that finished was forced: {:?}",
        rec.context
    );
    assert!(node.lease_holders(&SourceId("file0".into())).is_empty());
    let r = node.apply(options_op(serde_json::json!({}))).await;
    let Ok(OpResult::Job(second)) = r else {
        panic!("{r:?}")
    };
    until_running(&node, &[&second]).await;
    let _ = node.job_stop(&second).await;
}

/// Plan 56, task 14: the option check example (`docs/examples/option-check/`) starts
/// as its README says, its committed directory on `PATH`: a start with `mark: b`
/// reads an event with `mark` `b`. Without the directory on `PATH` the row reads
/// `unavailable` with its program named. The lookup reads the process's environment,
/// so the test re-runs itself in children (no `set_var` in a threaded test binary).
const OPTION_CHECK_WITH: &str = "ZETA_JOBS_OPTION_CHECK_WITH";
const OPTION_CHECK_WITHOUT: &str = "ZETA_JOBS_OPTION_CHECK_WITHOUT";

/// The committed option check example's directory.
fn option_check_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/option-check")
}

#[tokio::test]
async fn the_option_check_example_starts_with_its_mark() {
    if std::env::var_os(OPTION_CHECK_WITH).is_none()
        && std::env::var_os(OPTION_CHECK_WITHOUT).is_none()
    {
        // The lookup reads the process's environment, so each case re-runs this test in a
        // child with its own `PATH`: the same as the parent's, with the example's directory
        // added for one child and held back from the other (python3's own directory stays
        // on both, so the child that lacks the script still runs as the README's host does).
        let dir = option_check_dir();
        let base: Vec<PathBuf> =
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|p| p != &dir)
                .collect();
        let with = std::env::join_paths(std::iter::once(dir).chain(base.iter().cloned())).unwrap();
        let without = std::env::join_paths(base).unwrap();
        for (marker, path) in [(OPTION_CHECK_WITH, with), (OPTION_CHECK_WITHOUT, without)] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "the_option_check_example_starts_with_its_mark",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(marker, "1")
                .env_remove("ZETA_HANDLER_OPTION_CHECK_PY")
                .env("PATH", path)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{text}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (src, port) = source(tmp.path());
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(zeta_ext::ExternalDecodeStage::deferred(
        handle.clone(),
    )));
    let cfg = NodeConfig {
        modes_dir: Some(option_check_dir()),
        ..cfg(tmp.path())
    };
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();
    if std::env::var_os(OPTION_CHECK_WITHOUT).is_some() {
        // Without the directory on `PATH` the row reads `unavailable`, and its reason is
        // the missing-program diagnostic itself: the program's name, and that it is
        // missing, with where to install it from.
        let modes = node.modes();
        let m = modes.get("option_check").expect("the row");
        assert_eq!(
            m.state,
            zeta_core::modes::ModeState::Unavailable,
            "{:?}",
            m.reason
        );
        let reason = m.reason.as_deref().unwrap_or_default().to_string();
        assert!(
            reason.contains("option-check.py: missing (https://example.invalid/option-check)"),
            "{reason}"
        );
        return;
    }
    let r = node
        .apply(
            serde_json::from_value(serde_json::json!({
                "op": "job_start", "kind": "option_check", "source": "file0",
                "center_hz": 100_000_000, "bandwidth_hz": 12_500,
                "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
                "options": {"mark": "b"},
            }))
            .expect("a job_start op"),
        )
        .await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    // Its first event carries the mark its start named.
    let mut rx = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no event from job {id:?}"
        );
        if rx.is_none()
            && let Some(s) = node
                .bus()
                .list()
                .into_iter()
                .find(|s| s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(&id))
        {
            rx = node.bus().subscribe(&s.id);
        }
        if let Some(rx) = &mut rx {
            while let Ok(f) = rx.try_recv() {
                if let zeta_core::stream::Payload::Event(v) = f.payload {
                    assert_eq!(v["mark"], "b", "{v}");
                    let _ = node.job_stop(&id).await;
                    return;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_good_option_runs_with_the_substituted_argument() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let r = node
        .apply(options_op(serde_json::json!({"gain": "high", "limit": 9})))
        .await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain high --limit 9");
    let rec = listed(&node, &id);
    assert_eq!(
        serde_json::to_value(&rec).unwrap()["options"],
        serde_json::json!({"gain": "high", "limit": 9})
    );
    let _ = node.job_stop(&id).await;
}

#[tokio::test]
async fn a_start_with_no_options_uses_the_defaults_and_the_record_shows_them() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let r = node.apply(options_op(serde_json::json!({}))).await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain mid --limit 5");
    // The record holds the resolved map, defaults filled in, so a restart keeps it.
    let rec = serde_json::to_value(listed(&node, &id)).unwrap();
    assert_eq!(
        rec["options"],
        serde_json::json!({"gain": "mid", "limit": 5})
    );
    assert_eq!(
        on_disk(dir.path(), &id).options,
        std::collections::BTreeMap::from([
            ("gain".to_string(), serde_json::json!("mid")),
            ("limit".to_string(), serde_json::json!(5))
        ])
    );
    let _ = node.job_stop(&id).await;
}

#[tokio::test]
async fn a_bad_option_value_is_refused_and_holds_no_lease() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    // A value outside the option's own values; a fraction of a range (an argument
    // takes no fraction).
    for (options, wanted) in [
        (
            serde_json::json!({"gain": "huge"}),
            "gain takes low, mid, high (\"huge\" given)",
        ),
        (
            serde_json::json!({"limit": 5.5}),
            "limit takes 1..=10 (5.5 given)",
        ),
    ] {
        assert_eq!(
            node.apply(options_op(options)).await,
            Err(OpError::Other {
                message: format!("{OPT_MODE} option {wanted}"),
            })
        );
    }
    // A whole number outside its range tells the range: the `out_of_range` the other
    // `job_start` fields give, naming the option and what it takes.
    assert_eq!(
        node.apply(options_op(serde_json::json!({"limit": 11})))
            .await,
        Err(OpError::OutOfRange {
            field: "options.limit".into(),
            value: 11,
            min: 1,
            max: 10,
            suggested: None,
            why: None,
        })
    );
    // An option the row does not declare.
    assert_eq!(
        node.apply(options_op(serde_json::json!({"nope": "low"})))
            .await,
        Err(OpError::Unknown {
            field: "options.nope".into(),
            value: "nope".into(),
            known: vec!["gain".into(), "limit".into()],
        })
    );
    // A start of a kind whose row runs no program declares no options: asked for,
    // named.
    assert_eq!(
        node.apply(
            serde_json::from_value(serde_json::json!({
                "op": "job_start", "kind": "fm_demod", "source": "file0",
                "center_hz": 100_000_000, "bandwidth_hz": 12_500,
                "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
                "options": {"gain": "low"},
            }))
            .expect("a job_start op")
        )
        .await,
        Err(OpError::Other {
            message: "fm_demod runs no program that declares options (option gain given)".into(),
        })
    );
    // Nothing started, so no lease is held.
    common::until("no lease held", Duration::from_secs(2), || {
        node.lease_holders(&SourceId("file0".into())).is_empty()
    })
    .await;
    assert!(node.job_list().is_empty(), "{:?}", node.job_list());
}

/// An integer past what an f64 tells apart is compared exactly: 9007199254740993
/// (`as_i64` exact) is outside a range ending 9007199254740992, not f64-rounded onto
/// its edge and accepted.
#[tokio::test]
async fn a_whole_number_past_the_floats_precision_is_compared_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(
        dir.path(),
        options_row_of(
            serde_json::json!(["--limit", "$opt.limit"]),
            serde_json::json!({"limit": {"default": 1, "min": 1, "max": 9007199254740992u64}}),
        ),
    )
    .await;
    assert_eq!(
        node.apply(options_op(
            serde_json::json!({"limit": 9007199254740993i64})
        ))
        .await,
        Err(OpError::OutOfRange {
            field: "options.limit".into(),
            value: 9007199254740993,
            min: 1,
            max: 9007199254740992,
            suggested: None,
            why: None,
        })
    );
}

/// A negative whole number outside a range that spans negatives is `out_of_range`,
/// like a positive one outside: the range tells, not the option's taken values.
#[tokio::test]
async fn a_negative_whole_number_outside_its_range_is_out_of_range() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(
        dir.path(),
        options_row_of(
            serde_json::json!(["--offset", "$opt.offset"]),
            serde_json::json!({"offset": {"default": 0, "min": -5, "max": 0}}),
        ),
    )
    .await;
    let err = node
        .apply(options_op(serde_json::json!({"offset": -6})))
        .await;
    let OpResult::Job(id) = node
        .apply(options_op(serde_json::json!({"offset": -5})))
        .await
        .expect("-5 is within the range")
    else {
        panic!("a job")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--offset -5");
    let rec = serde_json::to_value(listed(&node, &id)).unwrap();
    assert_eq!(rec["options"], serde_json::json!({"offset": -5}));
    let _ = node.job_stop(&id).await;
    match err {
        Err(e @ OpError::OutOfRange { .. }) => {
            assert_eq!(e.to_string(), "options.offset -6 out of range -5..=0")
        }
        other => panic!("{other:?}"),
    }
}

/// A number given for a list option matches the value its own decimal print spells
/// (`1.5` matches `"1.5"`): what a CLI sends as a number is read as the value.
#[tokio::test]
async fn a_fractional_number_matches_the_values_string_it_prints() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(
        dir.path(),
        options_row_of(
            serde_json::json!(["--gain", "$opt.gain"]),
            serde_json::json!({"gain": {"default": "1.5", "values": ["1.5", "2.5"]}}),
        ),
    )
    .await;
    let OpResult::Job(id) = node
        .apply(options_op(serde_json::json!({"gain": 1.5})))
        .await
        .expect("1.5 prints 1.5")
    else {
        panic!("a job")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain 1.5");
    let rec = serde_json::to_value(listed(&node, &id)).unwrap();
    assert_eq!(rec["options"], serde_json::json!({"gain": "1.5"}));
    let _ = node.job_stop(&id).await;
}

#[tokio::test]
async fn the_same_start_twice_is_a_duplicate_and_another_option_value_is_another_job() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let r = node
        .apply(options_op(serde_json::json!({"gain": "high", "limit": 9})))
        .await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    until_running(&node, &[&id]).await;
    // The same start again is a duplicate, naming the running job.
    assert_eq!(
        node.apply(options_op(serde_json::json!({"gain": "high", "limit": 9})))
            .await,
        Err(OpError::Duplicate {
            message: format!(
                "an identical {OPT_MODE} already runs on file0 at 100000000/12500 Hz as job {}",
                id.0
            ),
            job: id.clone(),
        })
    );
    // A start that differs only in a resolved option is another job; the lease decides
    // whether both fit, and here both do.
    let r = node
        .apply(options_op(serde_json::json!({"gain": "low", "limit": 9})))
        .await;
    let Ok(OpResult::Job(other)) = r else {
        panic!("{r:?}")
    };
    until_running(&node, &[&id, &other]).await;
    let event = options_event(&node, &other, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain low --limit 9");
    // A start that names the default explicitly duplicates one that named nothing.
    let r = node.apply(options_op(serde_json::json!({}))).await;
    let Ok(OpResult::Job(defaults)) = r else {
        panic!("{r:?}")
    };
    until_running(&node, &[&defaults]).await;
    assert_eq!(
        node.apply(options_op(serde_json::json!({"gain": "mid", "limit": 5})))
            .await,
        Err(OpError::Duplicate {
            message: format!(
                "an identical {OPT_MODE} already runs on file0 at 100000000/12500 Hz as job {}",
                defaults.0
            ),
            job: defaults.clone(),
        })
    );
    let _ = node.job_stop(&id).await;
    let _ = node.job_stop(&other).await;
    let _ = node.job_stop(&defaults).await;
}

/// A whole number sent as a fraction (`5.0`, `1e1`) is read as the integer it is, so
/// an explicit default still matches one filled in: the record stores the integer,
/// the same number named again is a duplicate, and a fraction is refused elsewhere.
#[tokio::test]
async fn a_whole_number_given_as_a_fraction_is_read_as_the_integer() {
    for as_number in [5u64, 10] {
        let dir = tempfile::tempdir().unwrap();
        let node = options_node(dir.path(), options_row("mid", as_number)).await;
        // `{"limit": 5.0}` — a fraction the row takes as its whole number.
        let fraction: serde_json::Value =
            serde_json::from_str(&format!("{{\"limit\": {as_number}.0}}")).unwrap();
        let r = node.apply(options_op(fraction)).await;
        let Ok(OpResult::Job(id)) = r else {
            panic!("{r:?}")
        };
        until_running(&node, &[&id]).await;
        // The record holds the integer, not the fraction it was sent as.
        let rec = listed(&node, &id);
        assert_eq!(
            rec.options.get("limit"),
            Some(&serde_json::json!(as_number)),
            "{rec:?}"
        );
        // A start that named nothing runs the same map: a duplicate.
        assert_eq!(
            node.apply(options_op(serde_json::json!({}))).await,
            Err(OpError::Duplicate {
                message: format!(
                    "an identical {OPT_MODE} already runs on file0 at 100000000/12500 Hz as job {}",
                    id.0
                ),
                job: id.clone(),
            })
        );
        let _ = node.job_stop(&id).await;
    }
}

/// A range option takes the text of a number too: the CLI sends `--option rate=1e3`
/// as the string it wrote (the number it parses to prints `1000.0`), and the range
/// resolves it to the integer it is, as it did when the CLI sent a number.
#[tokio::test]
async fn a_range_option_takes_a_number_written_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let r = node
        .apply(options_op(serde_json::json!({"limit": "1e1"})))
        .await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain mid --limit 10");
    let rec = listed(&node, &id);
    assert_eq!(
        rec.options.get("limit"),
        Some(&serde_json::json!(10)),
        "{rec:?}"
    );
    let _ = node.job_stop(&id).await;
}

/// An option of words takes the number whose decimal form is one of them (a CLI's
/// `--option baud=1200` sends the number it parses), and stores the word; a number
/// whose form is none of them is refused naming what it takes.
#[tokio::test]
async fn a_word_option_takes_the_number_whose_word_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let row = options_row_of(
        serde_json::json!(["--baud", "$opt.baud"]),
        serde_json::json!({"baud": {"default": "1200", "values": ["1200", "9600"]}}),
    );
    let node = options_node(dir.path(), row).await;
    let r = node
        .apply(options_op(serde_json::json!({"baud": 1200})))
        .await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--baud 1200");
    // The record holds the word, a string like the row declares it.
    let rec = listed(&node, &id);
    assert_eq!(rec.options.get("baud"), Some(&serde_json::json!("1200")));
    // A number whose word is not one of the values is refused.
    assert_eq!(
        node.apply(options_op(serde_json::json!({"baud": 2400})))
            .await,
        Err(OpError::Other {
            message: format!("{OPT_MODE} option baud takes 1200, 9600 (2400 given)"),
        })
    );
    let _ = node.job_stop(&id).await;
}

/// A word option whose words look like numbers keeps the text it was written with: a
/// JSON number compares by the text it prints (`1.0` is `"1.0"`, never a whole number
/// `1`), and a word the number would not print (`1.50`, `1e3`) arrives as the string a
/// CLI sends, so the row takes it.
#[tokio::test]
async fn a_number_option_word_keeps_the_text_it_was_written_with() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(
        dir.path(),
        options_row_of(
            serde_json::json!(["--rate", "$opt.rate"]),
            serde_json::json!({
                "rate": {"default": "1.0", "values": ["1.0", "1.50", "1e3"]}
            }),
        ),
    )
    .await;
    for (given, word) in [
        (serde_json::json!(1.0), "1.0"),
        (serde_json::json!("1.50"), "1.50"),
        (serde_json::json!("1e3"), "1e3"),
    ] {
        let r = node
            .apply(options_op(serde_json::json!({"rate": given})))
            .await;
        let Ok(OpResult::Job(id)) = r else {
            panic!("{r:?}")
        };
        let event = options_event(&node, &id, Duration::from_secs(10)).await;
        assert_eq!(event, format!("--rate {word}"));
        let rec = listed(&node, &id);
        assert_eq!(
            rec.options.get("rate"),
            Some(&serde_json::json!(word)),
            "{rec:?}"
        );
        let _ = node.job_stop(&id).await;
    }
}

/// A graph started whole (`graph_start`, `graph_put`) names the row on its
/// `external_decode` node, and its resolved `options`: the stage reads them unchecked
/// by any `job_start`, so they are checked against the row's declaration before the
/// graph runs, naming the option and what it takes. Nothing starts.
#[tokio::test]
async fn a_graph_started_whole_names_an_option_the_row_does_not_take() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let graph: Graph = serde_json::from_value(serde_json::json!({
        "id": "g",
        "nodes": [{
            "id": "d", "kind": "external_decode",
            "params": {
                "mode": OPT_MODE, "bandwidth_hz": 12_500,
                "options": {"gain": "other text"}
            }
        }],
        "edges": [],
    }))
    .unwrap();
    assert_eq!(
        node.apply(Op::GraphStart {
            graph: graph.clone()
        })
        .await,
        Err(OpError::Other {
            message: format!("{OPT_MODE} option gain takes low, mid, high (\"other text\" given)"),
        })
    );
    assert!(node.job_list().is_empty(), "{:?}", node.job_list());
    // A `graph_put` of one on a running job is refused the same way: the job keeps
    // its graph and runs on.
    let Ok(OpResult::Job(id)) = node.apply(options_op(serde_json::json!({}))).await else {
        panic!("a start")
    };
    until_running(&node, &[&id]).await;
    assert_eq!(
        node.apply(Op::GraphPut {
            job: id.clone(),
            graph,
        })
        .await,
        Err(OpError::Other {
            message: format!("{OPT_MODE} option gain takes low, mid, high (\"other text\" given)"),
        })
    );
    let rec = listed(&node, &id);
    assert_eq!(rec.state, JobState::Running, "{rec:?}");
    let _ = node.job_stop(&id).await;
}

/// Plan 56: the resolved options a job runs belong to one handler's program. A
/// re-expansion of its graph under another handler (here the row's own, the start
/// having named `alt`) is refused naming the option that handler does not declare,
/// never put on its node to run. The options the handler does declare are resolved
/// again and put on the node: the map the start resolved, whole.
#[test]
fn a_reexpansion_refuses_the_options_of_another_handler() {
    let dir = tempfile::tempdir().unwrap();
    let modes_dir = dir.path().join("modes");
    let handlers_dir = dir.path().join("handlers");
    std::fs::create_dir_all(&modes_dir).unwrap();
    std::fs::create_dir_all(&handlers_dir).unwrap();
    std::fs::write(
        modes_dir.join(format!("{OPT_MODE}.json")),
        options_row("mid", 5).to_string(),
    )
    .unwrap();
    // `alt` serves the row with a program of its own: it declares `alt_gain` where the
    // row's own declares `gain` and `limit`.
    let program = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zeta-ext/tests/fake_lines")
        .display()
        .to_string();
    let alt = serde_json::json!({
        "id": "alt",
        "name": "alt",
        "programs": [program],
        "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"},
        "modes": {OPT_MODE: {
            "args": ["--alt", "$opt.alt_gain"],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
            "output": {"via": "stdout", "parser": "json_lines"},
            "options": {"alt_gain": {"default": "mid", "values": ["low", "mid", "high"]}}
        }},
    });
    std::fs::write(handlers_dir.join("alt.json"), alt.to_string()).unwrap();

    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    let modes =
        zeta_core::modes::ModeRegistry::load_with(&stages, Some(&modes_dir), Some(&handlers_dir));
    let kind = JobKind::Mode(zeta_core::modes::ModeId(OPT_MODE.into()));
    let source = SourceId("file0".into());
    let tuning = Tuning {
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(12_500),
    };
    let stored: Graph = serde_json::from_value(serde_json::json!({
        "id": "stored", "nodes": [], "edges": [],
    }))
    .unwrap();
    let alt_opts = zeta_core::ops::StartOpts {
        audio_policy: None,
        speech_level: None,
        handler: Some("alt"),
    };
    // The `gain` the start resolved for the row's own: under `alt` it is refused
    // naming the option, before anything of the re-expansion runs.
    assert_eq!(
        kind.reexpand_carrying(
            &source,
            tuning,
            Hz(48_000),
            None,
            &stored,
            alt_opts,
            &std::collections::BTreeMap::from([
                ("gain".to_string(), serde_json::json!("high")),
                ("limit".to_string(), serde_json::json!(9)),
            ]),
            &modes,
            &zeta_core::ops::RETUNE_CARRIED_PARAMS,
        ),
        Err(OpError::Unknown {
            field: "options.gain".into(),
            value: "gain".into(),
            known: vec!["alt_gain".into()],
        })
    );
    // The `alt_gain` `alt` declares is resolved against it and reaches its node.
    let g = kind
        .reexpand_carrying(
            &source,
            tuning,
            Hz(48_000),
            None,
            &stored,
            alt_opts,
            &std::collections::BTreeMap::from([(
                "alt_gain".to_string(),
                serde_json::json!("high"),
            )]),
            &modes,
            &zeta_core::ops::RETUNE_CARRIED_PARAMS,
        )
        .unwrap();
    let node = g
        .nodes
        .iter()
        .find(|n| n.kind == "external_decode")
        .expect("a decode node");
    assert_eq!(
        node.params["handler"],
        "alt",
        "{}",
        serde_json::to_string_pretty(&node.params).unwrap()
    );
    assert_eq!(
        node.params["options"],
        serde_json::json!({"alt_gain": "high"})
    );
}

/// The node's next event text `want` appears within `within` (events flow on streams
/// whose provenance carries no job after a restart, so every event stream is read, and
/// the run before a restart may still deliver one of its own events first). Panics
/// naming the last text seen when `within` passes.
async fn options_event_becoming(node: &Node, want: &str, within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    let mut last = String::new();
    // Live receivers by stream id, so an event published while the loop sleeps is
    // still held for the next drain (a receiver dropped between drains would miss it).
    let mut rxs: std::collections::BTreeMap<
        zeta_core::types::StreamId,
        tokio::sync::broadcast::Receiver<zeta_core::stream::Frame>,
    > = Default::default();
    loop {
        for s in node.bus().list() {
            if s.kind == StreamKind::Event
                && !rxs.contains_key(&s.id)
                && let Some(rx) = node.bus().subscribe(&s.id)
            {
                rxs.insert(s.id.clone(), rx);
            }
        }
        for rx in rxs.values_mut() {
            while let Ok(f) = rx.try_recv() {
                if let zeta_core::stream::Payload::Event(v) = f.payload
                    && let Some(t) = v["text"].as_str()
                {
                    last = t.to_string();
                    if last == want {
                        return;
                    }
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the node still on {last:?}, waiting for {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The `external_decode` node of `job`'s stored graph, with its params set to
/// `options`-`v`.
async fn options_node_of(node: &Node, job: &JobId, v: serde_json::Value) -> Graph {
    let OpResult::Graph(mut graph) = node
        .apply(Op::GraphGet { job: job.clone() })
        .await
        .expect("the job's graph")
    else {
        panic!("a graph")
    };
    let n = graph
        .nodes
        .iter_mut()
        .find(|n| n.kind == "external_decode")
        .expect("the row's decoder node");
    if v.is_null() {
        if let Some(m) = n.params.as_object_mut() {
            m.remove("options");
        }
    } else {
        n.params["options"] = v;
    }
    graph
}

/// The `external_decode` node of `job`'s stored graph.
async fn stored_decoder(node: &Node, job: &JobId) -> zeta_core::graph::Node {
    let OpResult::Graph(graph) = node
        .apply(Op::GraphGet { job: job.clone() })
        .await
        .expect("the job's graph")
    else {
        panic!("a graph")
    };
    graph
        .nodes
        .into_iter()
        .find(|n| n.kind == "external_decode")
        .expect("the row's decoder node")
}

/// A `graph_put` of the job's own graph with the `external_decode` node's `options`
/// edited resolves them against the row's declaration, as a `job_start`'s are: the
/// defaults filled in for the ones the graph leaves out, a whole number sent as a
/// decimal (`5.0`) run as that integer (`5`), and the record keeps the resolved map.
#[tokio::test]
async fn a_graph_put_resolves_the_options_the_graph_names() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let Ok(OpResult::Job(id)) = node.apply(options_op(serde_json::json!({}))).await else {
        panic!("a start")
    };
    let graph = options_node_of(
        &node,
        &id,
        serde_json::json!({"gain": "high", "limit": 5.0}),
    )
    .await;
    node.apply(Op::GraphPut {
        job: id.clone(),
        graph,
    })
    .await
    .expect("the graph put");
    options_event_becoming(&node, "--gain high --limit 5", Duration::from_secs(10)).await;
    assert_eq!(
        stored_decoder(&node, &id)
            .await
            .params
            .get("options")
            .cloned(),
        Some(serde_json::json!({"gain": "high", "limit": 5})),
    );
    // The options the graph leaves out are filled from the row's declaration: the
    // restarted job runs them.
    let graph = options_node_of(&node, &id, serde_json::json!({"gain": "high"})).await;
    node.apply(Op::GraphPut {
        job: id.clone(),
        graph,
    })
    .await
    .expect("the graph put");
    options_event_becoming(&node, "--gain high --limit 5", Duration::from_secs(10)).await;
    let _ = node.job_stop(&id).await;
}

/// A `graph_put` naming a value the row does not take is refused before the running
/// job is stopped: the put fails naming the option, and the job keeps running with
/// the options it started with.
#[tokio::test]
async fn a_graph_put_refuses_a_bad_value_before_the_job_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let Ok(OpResult::Job(id)) = node.apply(options_op(serde_json::json!({}))).await else {
        panic!("a start")
    };
    options_event_becoming(&node, "--gain mid --limit 5", Duration::from_secs(10)).await;
    let graph = options_node_of(&node, &id, serde_json::json!({"gain": "other text"})).await;
    let e = node
        .job_graph_put(&id, graph)
        .await
        .expect_err("the put refused");
    assert!(
        e.to_string().contains("option gain takes low, mid, high"),
        "{e}"
    );
    // The refused put stopped nothing: the job keeps running with its own options.
    let rec = listed(&node, &id);
    assert_eq!(rec.state, JobState::Running, "{rec:?}");
    assert_eq!(
        stored_decoder(&node, &id)
            .await
            .params
            .get("options")
            .cloned(),
        Some(serde_json::json!({"gain": "mid", "limit": 5})),
    );
    let _ = node.job_stop(&id).await;
}
/// A `graph_start` graph's `external_decode` node names `options` the same way a
/// `graph_put`'s does: resolved against the row's declaration (checked, the defaults
/// filled in, a whole number sent as a decimal run as that integer) before the job is
/// launched, so the started job runs them and its record keeps them resolved.
#[tokio::test]
async fn a_graph_start_resolves_the_options_its_decoder_names() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    // A capture in the store to root the graph's replay chain.
    let rate = 48_000u64;
    let iq = vec![Complex::new(0.0f32, 0.0); rate as usize];
    let cap = node
        .bursts()
        .write(
            zeta_core::bursts::NewCapture {
                source: SourceId("file0".into()),
                set: JobId("c".into()),
                center_hz: Hz(100_000_000),
                bandwidth_hz: Hz(12_500),
                sample_rate_hz: Hz(rate),
                start_ns: 1_760_000_000_000_000_000,
                end_ns: 1_760_000_001_000_000_000,
                features: serde_json::json!({}),
                signal: None,
                job: JobId("c".into()),
                watch: None,
                allocations: serde_json::json!([]),
                file_center_hz: None,
                trial: false,
            },
            &iq,
        )
        .unwrap()
        .id;
    let graph: Graph = serde_json::from_value(serde_json::json!({
        "id": "g",
        "nodes": [
            {"id": "c", "kind": "capture_in",
             "params": {"captures": [cap], "loop": true, "realtime": false}},
            {"id": "d", "kind": "external_decode",
             "params": {"mode": OPT_MODE, "bandwidth_hz": 12_500,
                        "options": {"gain": "high"}}}
        ],
        "edges": [{"from": "c", "to": "d", "kind": "iq"}],
    }))
    .unwrap();
    let Ok(OpResult::Job(id)) = node.apply(Op::GraphStart { graph }).await else {
        panic!("a start")
    };
    options_event_becoming(&node, "--gain high --limit 5", Duration::from_secs(10)).await;
    assert_eq!(
        stored_decoder(&node, &id)
            .await
            .params
            .get("options")
            .cloned(),
        Some(serde_json::json!({"gain": "high", "limit": 5})),
    );
    let _ = node.job_stop(&id).await;
}

/// `job_start`'s `options` may name none with an explicit `null`: it reads as the
/// empty map, the same start as one that left the field out.
#[tokio::test]
async fn a_null_options_field_reads_as_absent() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let r = node.apply(options_op(serde_json::Value::Null)).await;
    let Ok(OpResult::Job(id)) = r else {
        panic!("{r:?}")
    };
    let event = options_event(&node, &id, Duration::from_secs(10)).await;
    assert_eq!(event, "--gain mid --limit 5");
    // A start that named nothing is the same start: a duplicate.
    assert_eq!(
        node.apply(options_op(serde_json::json!({}))).await,
        Err(OpError::Duplicate {
            message: format!(
                "an identical {OPT_MODE} already runs on file0 at 100000000/12500 Hz as job {}",
                id.0
            ),
            job: id.clone(),
        })
    );
    let _ = node.job_stop(&id).await;
}

/// A `scan` and a `choose` run no program a `job_start`'s `options` could set: asked
/// for one, they are refused at the start's own checks, before anything is stopped (a
/// `replace` naming a running job), tuned or leased.
#[tokio::test]
async fn a_scan_and_a_choose_with_options_are_refused_before_their_replace_stops_anything() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let Ok(OpResult::Job(id)) = node.apply(options_op(serde_json::json!({}))).await else {
        panic!("a start")
    };
    until_running(&node, &[&id]).await;
    for kind in ["scan", "choose"] {
        let op: Op = serde_json::from_value(serde_json::json!({
            "op": "job_start", "kind": kind, "source": "file0",
            "center_hz": 100_000_000, "bandwidth_hz": 12_500,
            "deviation_hz": null, "sideband": null, "elastic": false,
            "replace": [id.0], "options": {"gain": "low"},
        }))
        .expect("a job_start op");
        assert_eq!(
            node.apply(op).await,
            Err(OpError::Other {
                message: format!(
                    "{kind} runs no program that declares options (option gain given)"
                ),
            })
        );
        // The job the refused start named in `replace` was still running when it
        // returned, nothing stopped for the refused start.
        assert_eq!(
            listed(&node, &id).state,
            JobState::Running,
            "{kind} stopped the replaced job"
        );
    }
    let _ = node.job_stop(&id).await;
}

/// A mode's listed handler that declares no options carries no `options` block at all:
/// a typed client from before options reads the answer without it.
#[tokio::test]
async fn a_listed_handler_declaring_no_options_carries_no_options_block() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("modes_list")
    };
    // The options row's own handler declares two.
    let opts = modes
        .iter()
        .find(|m| m.id.0 == OPT_MODE)
        .expect("the options row listed");
    let handlers = serde_json::to_value(&opts.handlers).unwrap();
    assert_eq!(
        handlers[0]["options"],
        serde_json::json!({
            "gain": {"default": "mid", "min": null, "max": null,
                     "values": ["low", "mid", "high"]},
            "limit": {"default": 5, "min": 1.0, "max": 10.0, "values": null}
        }),
        "{handlers}"
    );
    // A handler that declares none is listed without the block.
    let plain = modes
        .iter()
        .find(|m| m.handlers.iter().any(|h| h.options.is_empty()))
        .expect("a handler with no options listed");
    let handlers = serde_json::to_value(&plain.handlers).unwrap();
    for h in handlers.as_array().unwrap() {
        assert!(h.get("options").is_none(), "{h}");
        // The same answer reads back with none.
        let h: zeta_core::ops::ModeHandlerInfo =
            serde_json::from_value(h.clone()).expect("a handler");
        assert!(h.options.is_empty());
    }
}

/// A node on [`h::Radio`] with the options row (its own handler declaring two) and a
/// one-member set over it, so a plan and a set start [`OPT_MODE`] — a kind whose jobs
/// run with options resolved.
async fn radio_options_node(dir: &Path) -> Node {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let row = options_row("mid", 5);
    std::fs::write(modes.join(format!("{OPT_MODE}.json")), row.to_string()).unwrap();
    let sets = dir.join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let set = format!(
        r#"{{"id": "opts", "name": "opts", "notes": "", "radios": {{"r": {{"note": "UHF CB"}}}},
            "members": [
              {{"id": "m", "radio": "r", "op": "job_start", "kind": "{OPT_MODE}",
                "center_hz": 476425000, "bandwidth_hz": 12500, "deviation_hz": null,
                "sideband": null}}]}}"#
    );
    std::fs::write(sets.join("opts.json"), set).unwrap();
    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    let cfg = NodeConfig {
        modes_dir: Some(modes),
        sets_dir: Some(sets),
        ..cfg(dir)
    };
    Node::open(cfg, h::stages(None), ports).await.unwrap()
}

/// A `plan_start` of [`OPT_MODE`] on channels 1 and 2 of the UHF CB plan.
fn options_plan() -> Op {
    Op::PlanStart {
        plan: "uhf_cb_au".into(),
        channels: Some(vec![1, 2]),
        group: None,
        kind: JobKind::Mode(zeta_core::modes::ModeId(OPT_MODE.into())),
        source: SourceId(h::RADIO.into()),
        deviation_hz: None,
        sideband: None,
        speech_level: None,
        attach: None,
        language: None,
        replace: vec![],
    }
}

/// A plan's channel start names no option of the row its kind runs: the job's record
/// holds the handler's resolved defaults, so the same plan started again names those
/// channels existing rather than starting beside them.
#[tokio::test]
async fn a_plan_of_a_kind_whose_row_declares_options_started_again_names_its_channels_existing() {
    let dir = tempfile::tempdir().unwrap();
    let node = radio_options_node(dir.path()).await;
    let Ok(OpResult::PlanStart { started, .. }) = node.apply(options_plan()).await else {
        panic!("the first plan")
    };
    let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
    let refs: Vec<&JobId> = ids.iter().collect();
    until_running(&node, &refs).await;
    for id in &ids {
        assert_eq!(
            listed(&node, id).options,
            std::collections::BTreeMap::from([
                ("gain".to_string(), serde_json::json!("mid")),
                ("limit".to_string(), serde_json::json!(5)),
            ]),
            "{id:?}"
        );
    }
    match node.apply(options_plan()).await {
        Ok(OpResult::PlanStart {
            started,
            existing,
            refused,
            ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            let channels: Vec<u32> = existing.iter().map(|e| e.channel).collect();
            assert_eq!(channels, vec![1, 2], "{existing:?}");
            assert!(refused.is_empty(), "{refused:?}");
        }
        r => panic!("the second plan: {r:?}"),
    }
    for id in &ids {
        let _ = node.job_stop(id).await;
    }
}

/// A set's member start names no option of the row its kind runs: the job's record
/// holds the handler's resolved defaults, so the same set started again names the
/// member existing rather than starting beside it.
#[tokio::test]
async fn a_set_of_a_kind_whose_row_declares_options_started_again_names_its_member_existing() {
    let dir = tempfile::tempdir().unwrap();
    let node = radio_options_node(dir.path()).await;
    let op = Op::SetStart {
        set: "opts".into(),
        radios: [("r".to_string(), Some(SourceId(h::RADIO.into())))]
            .into_iter()
            .collect(),
        members: None,
        replace: vec![],
        prefer: vec![],
    };
    let Ok(OpResult::SetStart { started, .. }) = node.apply(op.clone()).await else {
        panic!("the first set")
    };
    let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
    let refs: Vec<&JobId> = ids.iter().collect();
    until_running(&node, &refs).await;
    for id in &ids {
        assert_eq!(
            listed(&node, id).options,
            std::collections::BTreeMap::from([
                ("gain".to_string(), serde_json::json!("mid")),
                ("limit".to_string(), serde_json::json!(5)),
            ]),
            "{id:?}"
        );
    }
    match node.apply(op).await {
        Ok(OpResult::SetStart {
            started,
            existing,
            refused,
            ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            assert_eq!(existing.len(), 1, "{existing:?}");
            assert!(refused.is_empty(), "{refused:?}");
        }
        r => panic!("the second set: {r:?}"),
    }
    for id in &ids {
        let _ = node.job_stop(id).await;
    }
}

/// A plan's channel launch, as a set's member launch, runs the options map its
/// preflight resolved — the row's own handler's defaults, never a map resolved again
/// at the launch — so the graph the job runs (`external_decode`'s `options`) is the
/// map its duplicate check compared, and the program's arguments are substituted from
/// it. The whole route, end to end, on the real `external_decode` stage.
#[tokio::test]
async fn a_plan_and_a_set_launch_run_the_options_map_their_checks_resolved() {
    // The plan: a channel start that puts a decoder on the air, its graph carrying the
    // map its check resolved.
    {
        let dir = tempfile::tempdir().unwrap();
        let node = radio_options_node(dir.path()).await;
        let Ok(OpResult::PlanStart { started, .. }) = node.apply(options_plan()).await else {
            panic!("the plan")
        };
        let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
        let refs: Vec<&JobId> = ids.iter().collect();
        until_running(&node, &refs).await;
        for id in &ids {
            assert_eq!(
                stored_decoder(&node, id).await.params.get("options"),
                Some(&serde_json::json!({"gain": "mid", "limit": 5})),
                "{id:?}"
            );
            assert_eq!(
                listed(&node, id).options,
                std::collections::BTreeMap::from([
                    ("gain".to_string(), serde_json::json!("mid")),
                    ("limit".to_string(), serde_json::json!(5)),
                ]),
                "{id:?}"
            );
            assert!(!listed(&node, id).options_given, "{id:?}");
            let _ = node.job_stop(id).await;
        }
    }
    // The set: its member's launch runs the map its check resolved, its arguments read
    // from the graph's node.
    {
        let dir = tempfile::tempdir().unwrap();
        let node = options_set_node(dir.path(), options_row("mid", 5)).await;
        let op = Op::SetStart {
            set: "opts".into(),
            radios: [("r".to_string(), Some(SourceId("file0".into())))]
                .into_iter()
                .collect(),
            members: None,
            replace: vec![],
            prefer: vec![],
        };
        let Ok(OpResult::SetStart { started, .. }) = node.apply(op).await else {
            panic!("the set")
        };
        let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
        let refs: Vec<&JobId> = ids.iter().collect();
        until_running(&node, &refs).await;
        for id in &ids {
            assert_eq!(
                stored_decoder(&node, id).await.params.get("options"),
                Some(&serde_json::json!({"gain": "mid", "limit": 5})),
                "{id:?}"
            );
            assert_eq!(
                options_event(&node, id, Duration::from_secs(10)).await,
                "--gain mid --limit 5",
                "{id:?}"
            );
            assert!(!listed(&node, id).options_given, "{id:?}");
            let _ = node.job_stop(id).await;
        }
    }
}

// Plan 56, task 7a: options in a live start — a sibling, a replay and a set member.

/// A `job_start` of [`OPT_MODE`] sent from `beside`, naming the row's own handler
/// (`fake_lines`) with `options`, at the band the options tests use.
fn options_beside(beside: &JobId, options: serde_json::Value) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": OPT_MODE, "source": "file0",
        "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "handler": "fake_lines", "options": options, "beside": beside.0,
    }))
    .expect("a job_start op")
}

/// A sibling sent from a running job of the options row with an option of its own
/// runs with it: the program's arguments are substituted from the start's resolved
/// options, and the job's record keeps them and `options_given`.
#[tokio::test]
async fn a_sibling_sent_with_an_option_runs_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let first = started(node.apply(options_op(serde_json::json!({}))).await);
    until_running(&node, &[&first]).await;
    let sibling = started(
        node.apply(options_beside(&first, serde_json::json!({"gain": "high"})))
            .await,
    );
    until_running(&node, &[&first, &sibling]).await;
    assert_eq!(
        options_event(&node, &sibling, Duration::from_secs(10)).await,
        "--gain high --limit 5"
    );
    let rec = listed(&node, &sibling);
    assert_eq!(
        rec.options,
        std::collections::BTreeMap::from([
            ("gain".to_string(), serde_json::json!("high")),
            ("limit".to_string(), serde_json::json!(5)),
        ]),
        "{rec:?}"
    );
    assert!(rec.options_given, "{rec:?}");
    // The two share the group, as a sibling without options does.
    assert_eq!(listed(&node, &first).group, Some(first.clone()));
    assert_eq!(rec.group, Some(first.clone()));
    let _ = node.job_stop(&first).await;
    let _ = node.job_stop(&sibling).await;
}

/// The same sibling start twice is a duplicate naming the member that already runs
/// it; a start that differs only in the option value is a second sibling, running
/// beside the first with its own arguments.
#[tokio::test]
async fn the_same_sibling_start_twice_is_a_duplicate_and_another_option_value_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let first = started(node.apply(options_op(serde_json::json!({}))).await);
    until_running(&node, &[&first]).await;
    let sibling = started(
        node.apply(options_beside(&first, serde_json::json!({"gain": "high"})))
            .await,
    );
    until_running(&node, &[&sibling]).await;
    assert_eq!(
        node.apply(options_beside(&first, serde_json::json!({"gain": "high"}),))
            .await,
        Err(OpError::Duplicate {
            message: format!(
                "handler fake_lines already runs beside job {} as job {}",
                first.0, sibling.0
            ),
            job: sibling.clone(),
        }),
        "the same start twice"
    );
    // A start that differs only in the option value is a second job: the lease
    // decides whether both fit, and here both do.
    let second = started(
        node.apply(options_beside(&first, serde_json::json!({"gain": "low"})))
            .await,
    );
    until_running(&node, &[&first, &sibling, &second]).await;
    assert_eq!(
        options_event(&node, &second, Duration::from_secs(10)).await,
        "--gain low --limit 5"
    );
    for id in [&first, &sibling, &second] {
        assert_eq!(listed(&node, id).group, Some(first.clone()), "{id:?}");
    }
    let _ = node.job_stop(&first).await;
    let _ = node.job_stop(&sibling).await;
    let _ = node.job_stop(&second).await;
}

/// A sibling whose option the row does not take is refused before anything starts:
/// no sibling job is left behind (the job sent from is still the only one).
#[tokio::test]
async fn a_bad_option_on_a_sibling_is_refused_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let first = started(node.apply(options_op(serde_json::json!({}))).await);
    until_running(&node, &[&first]).await;
    assert_eq!(
        node.apply(options_beside(&first, serde_json::json!({"nope": "low"})))
            .await,
        Err(OpError::Unknown {
            field: "options.nope".into(),
            value: "nope".into(),
            known: vec!["gain".into(), "limit".into()],
        }),
        "an option the row does not declare"
    );
    assert_eq!(
        node.apply(options_beside(&first, serde_json::json!({"gain": "huge"})))
            .await,
        Err(OpError::Other {
            message: format!("{OPT_MODE} option gain takes low, mid, high (\"huge\" given)"),
        }),
        "a value the option does not take"
    );
    // Nothing started: the job sent from is the only one, in no group.
    let jobs = node.job_list();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].id, first, "{jobs:?}");
    assert_eq!(jobs[0].group, None, "{jobs:?}");
    let _ = node.job_stop(&first).await;
}

/// A set's member may name options of its row: the member's job runs with the
/// resolved values (`options_given` set, the program's arguments substituted), and
/// the same set started again names the member existing rather than starting beside
/// it.
#[tokio::test]
async fn a_set_member_with_options_starts_with_them() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_set_node_of(
        dir.path(),
        options_row("mid", 5),
        serde_json::json!({"gain": "low"}),
    )
    .await;
    let op = serde_json::from_value::<Op>(serde_json::json!({
        "op": "set_start", "set": "opts",
        "radios": {"r": "file0"}, "members": null, "replace": [], "prefer": []
    }))
    .expect("a set_start op");
    let Ok(OpResult::SetStart { started, .. }) = node.apply(op.clone()).await else {
        panic!("the first set")
    };
    let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
    let refs: Vec<&JobId> = ids.iter().collect();
    until_running(&node, &refs).await;
    for id in &ids {
        assert_eq!(
            options_event(&node, id, Duration::from_secs(10)).await,
            "--gain low --limit 5",
            "{id:?}"
        );
        let rec = listed(&node, id);
        assert_eq!(
            rec.options,
            std::collections::BTreeMap::from([
                ("gain".to_string(), serde_json::json!("low")),
                ("limit".to_string(), serde_json::json!(5)),
            ]),
            "{rec:?}"
        );
        assert!(rec.options_given, "{rec:?}");
    }
    // The same set again: the member with its options is the one already running.
    match node.apply(op).await {
        Ok(OpResult::SetStart {
            started,
            existing,
            refused,
            ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            assert_eq!(existing.len(), 1, "{existing:?}");
            assert!(refused.is_empty(), "{refused:?}");
        }
        r => panic!("the second set: {r:?}"),
    }
    for id in &ids {
        let _ = node.job_stop(id).await;
    }
}

/// The identity a beside start names the default explicitly for is the resolved map
/// (call 14): a sibling naming the default is the job that already runs the handler
/// beside itself — a duplicate — and one naming another value is a second sibling.
#[tokio::test]
async fn a_beside_start_naming_the_default_option_runs_beside_it_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let first = started(node.apply(options_op(serde_json::json!({}))).await);
    until_running(&node, &[&first]).await;
    // A sibling naming the default (`gain` is `mid`, `limit` is 5) is the first job
    // itself: a duplicate, naming it.
    assert_eq!(
        node.apply(options_beside(&first, serde_json::json!({"gain": "mid"})))
            .await,
        Err(OpError::Duplicate {
            message: format!(
                "handler fake_lines already runs beside job {} as job {}",
                first.0, first.0
            ),
            job: first.clone(),
        }),
        "a sibling naming the default"
    );
    // One naming another value is a second sibling, with its own arguments.
    let second = started(
        node.apply(options_beside(&first, serde_json::json!({"gain": "low"})))
            .await,
    );
    until_running(&node, &[&first, &second]).await;
    assert_eq!(
        options_event(&node, &second, Duration::from_secs(10)).await,
        "--gain low --limit 5"
    );
    let _ = node.job_stop(&first).await;
    let _ = node.job_stop(&second).await;
}

/// A set member naming an option its row does not take is refused before anything
/// starts: the member is refused, nothing of the set is started and no lease is
/// held.
#[tokio::test]
async fn a_bad_option_on_a_set_member_is_refused_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_set_node_of(
        dir.path(),
        options_row("mid", 5),
        serde_json::json!({"gain": "huge"}),
    )
    .await;
    let op = serde_json::from_value::<Op>(serde_json::json!({
        "op": "set_start", "set": "opts",
        "radios": {"r": "file0"}, "members": null, "replace": [], "prefer": []
    }))
    .expect("a set_start op");
    let OpResult::SetStart {
        started, refused, ..
    } = node.apply(op).await.expect("the set starts")
    else {
        panic!("a set_start")
    };
    assert!(started.is_empty(), "{started:?}");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].member, "m", "{refused:?}");
    assert_eq!(
        refused[0].error.to_string(),
        format!("{OPT_MODE} option gain takes low, mid, high (\"huge\" given)"),
        "{refused:?}"
    );
    // Nothing started: no job, no lease.
    assert!(node.job_list().is_empty(), "{:?}", node.job_list());
    common::until("no lease held", Duration::from_secs(2), || {
        node.lease_holders(&SourceId("file0".into())).is_empty()
    })
    .await;
}

/// A set member naming the row's default option explicitly names the member that
/// already runs beside it (call 14): the set's member listing `existing` names the
/// running job, and one naming another value starts a second job beside it.
#[tokio::test]
async fn a_set_member_naming_the_row_s_default_option_runs_beside_the_member_that_named_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node_sets(
        dir.path(),
        options_row("mid", 5),
        &[
            ("plain", None),
            ("dflt", Some(serde_json::json!({"gain": "mid"}))),
            ("other", Some(serde_json::json!({"gain": "low"}))),
        ],
    )
    .await;
    let op = |set: &str| {
        serde_json::from_value::<Op>(serde_json::json!({
            "op": "set_start", "set": set,
            "radios": {"r": "file0"}, "members": null, "replace": [], "prefer": []
        }))
        .expect("a set_start op")
    };
    // The plain set starts the member with the row's defaults resolved (`gain` is
    // `mid`, `limit` is 5), the member naming no option of its own.
    let Ok(OpResult::SetStart {
        started: plain_started,
        ..
    }) = node.apply(op("plain")).await
    else {
        panic!("the plain set")
    };
    let refs: Vec<&JobId> = plain_started.iter().map(|s| &s.job).collect();
    until_running(&node, &refs).await;
    let plain = plain_started[0].job.clone();
    // A set member naming the row's default option explicitly names the member that
    // named nothing: the set's second `set_start` names the member in `existing`,
    // rather than starting a second sibling.
    match node.apply(op("dflt")).await {
        Ok(OpResult::SetStart {
            started,
            existing,
            refused,
            ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            assert_eq!(existing.len(), 1, "{existing:?}");
            assert_eq!(existing[0].member, "m", "{existing:?}");
            assert_eq!(existing[0].job, plain, "{existing:?}");
            assert!(refused.is_empty(), "{refused:?}");
        }
        r => panic!("the dflt set: {r:?}"),
    }
    // One naming another value is a second job beside it, with its own arguments.
    let Ok(OpResult::SetStart {
        started: other_started,
        ..
    }) = node.apply(op("other")).await
    else {
        panic!("the other set")
    };
    let second = other_started[0].job.clone();
    until_running(&node, &[&plain, &second]).await;
    assert_eq!(
        options_event(&node, &second, Duration::from_secs(10)).await,
        "--gain low --limit 5"
    );
    let _ = node.job_stop(&plain).await;
    let _ = node.job_stop(&second).await;
}

/// A set member's `options` name is caught at load, when the mode's handlers declare
/// no such name: the set is `broken`, naming the member's field and the known names
/// (the values, checked as `job_start` checks them, when the set starts). A name the
/// row takes loads; its value is the start's own check.
#[tokio::test]
async fn a_set_member_with_an_unknown_option_name_is_broken_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_set_node_of(
        dir.path(),
        options_row("mid", 5),
        serde_json::json!({"gian": "low"}),
    )
    .await;
    let Ok(OpResult::Sets(sets)) = node.apply(Op::SetList {}).await else {
        panic!("set_list")
    };
    let opts = sets
        .iter()
        .find(|s| s.id == "opts")
        .expect("the opts set listed");
    assert_eq!(opts.state, SetState::Broken, "{opts:?}");
    assert_eq!(
        opts.reason.as_deref(),
        Some(concat!(
            "members[0].options: unknown option \"gian\"; ",
            "known: gain, limit"
        )),
        "{opts:?}"
    );
}

/// A set member naming an option of a mode whose readable program blocks declare
/// none is caught at load too: the set is `broken`, naming the member's field and
/// the mode it names taking no options (the values, checked as `job_start` checks
/// them, when the set starts). A mode whose blocks cannot be read (in process,
/// broken) declares none, and passes.
#[tokio::test]
async fn a_set_member_naming_an_option_of_a_mode_that_takes_none_is_broken_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_set_node_of(
        dir.path(),
        options_row_of(
            serde_json::json!(["--gain", "typed"]),
            serde_json::json!({}),
        ),
        serde_json::json!({"gain": "high"}),
    )
    .await;
    let Ok(OpResult::Sets(sets)) = node.apply(Op::SetList {}).await else {
        panic!("set_list")
    };
    let opts = sets
        .iter()
        .find(|s| s.id == "opts")
        .expect("the opts set listed");
    assert_eq!(opts.state, SetState::Broken, "{opts:?}");
    assert_eq!(
        opts.reason.as_deref(),
        Some(concat!(
            "members[0].options: unknown option \"gain\"; ",
            "opts_decode takes no options"
        )),
        "{opts:?}"
    );
}

/// A start's options are resolved against one modes registry, from its check to its
/// launch: a reload between the two (a row dropping an option the start named)
/// changes nothing the job runs, the launch carrying the registry the start checked
/// against rather than the node's newer one.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn a_start_launches_with_the_modes_it_checked_its_options_against() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), options_row("mid", 5)).await;
    let (reached, resume) = zeta_core::test_fixtures::pause_at_on("launch_options", &node);
    let mut applying = Box::pin(node.apply(options_op(serde_json::json!({
        "gain": "high", "limit": 9
    }))));
    tokio::select! {
        r = &mut applying => panic!("the start ended before its launch's check: {r:?}"),
        r = reached => r.expect("the launch reached its check"),
    }
    // Between the start's check and its launch: the row rewritten so the value the
    // start resolved (`gain: high`) is one its handler no longer takes, the registry
    // reloaded on it. The launch still runs the start's options: the job's program
    // gets them (the row's own argument template still names `gain`), not the
    // reload's refusal.
    let narrowed = options_row_of(
        serde_json::json!(["--gain", "$opt.gain", "--limit", "$opt.limit"]),
        serde_json::json!({
            "gain": {"default": "mid", "values": ["low", "mid"]},
            "limit": {"default": 5, "min": 1, "max": 10}
        }),
    );
    std::fs::write(
        dir.path().join("modes").join(format!("{OPT_MODE}.json")),
        narrowed.to_string(),
    )
    .unwrap();
    node.apply(Op::ModesReload {})
        .await
        .expect("the modes reload");
    resume.send(()).expect("the launch resumes");
    let job = started(applying.await);
    until_running(&node, &[&job]).await;
    assert_eq!(
        options_event(&node, &job, Duration::from_secs(10)).await,
        "--gain high --limit 9"
    );
    let rec = listed(&node, &job);
    assert_eq!(
        rec.options,
        std::collections::BTreeMap::from([
            ("gain".to_string(), serde_json::json!("high")),
            ("limit".to_string(), serde_json::json!(9)),
        ]),
        "{rec:?}"
    );
    assert!(rec.options_given, "{rec:?}");
    let _ = node.job_stop(&job).await;
}

/// A set's member launches with the modes the set checked it against: a reload
/// between the set's check of the member and the member's launch (a row dropping the
/// value the member named) changes nothing the member's job runs, the member's
/// launch carrying the registry the set checked against rather than the node's newer
/// one. The set had already stopped nothing and leased nothing when the reload lands.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn a_set_member_launches_with_the_modes_its_set_checked_it_against() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_set_node_of(
        dir.path(),
        options_row("mid", 5),
        serde_json::json!({"gain": "high"}),
    )
    .await;
    let op = serde_json::from_value::<Op>(serde_json::json!({
        "op": "set_start", "set": "opts",
        "radios": {"r": "file0"}, "members": null, "replace": [], "prefer": []
    }))
    .expect("a set_start op");
    // The pause point is the member's launch, up to which the set has checked the
    // member (`gain: high` passes the row's values) and is about to launch it.
    let (reached, resume) = zeta_core::test_fixtures::pause_at_on("set_member_launch", &node);
    let mut applying = Box::pin(node.apply(op));
    tokio::select! {
        r = &mut applying => panic!("the set ended before its member's launch: {r:?}"),
        r = reached => r.expect("the member reached its launch"),
    }
    // Between the set's check of the member and its launch: the row rewritten so the
    // value the member named (`gain: high`) is one its handler no longer takes, the
    // registry reloaded on it. The member still launches with the set's options: its
    // job's program gets them, not the reload's refusal.
    let narrowed = options_row_of(
        serde_json::json!(["--gain", "$opt.gain", "--limit", "$opt.limit"]),
        serde_json::json!({
            "gain": {"default": "mid", "values": ["low", "mid"]},
            "limit": {"default": 5, "min": 1, "max": 10}
        }),
    );
    std::fs::write(
        dir.path().join("modes").join(format!("{OPT_MODE}.json")),
        narrowed.to_string(),
    )
    .unwrap();
    node.apply(Op::ModesReload {})
        .await
        .expect("the modes reload");
    resume.send(()).expect("the member's launch resumes");
    let OpResult::SetStart {
        started, refused, ..
    } = applying.await.expect("the set")
    else {
        panic!("a set_start")
    };
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(started.len(), 1, "{started:?}");
    let job = started[0].job.clone();
    until_running(&node, &[&job]).await;
    assert_eq!(
        options_event(&node, &job, Duration::from_secs(10)).await,
        "--gain high --limit 5"
    );
    let _ = node.job_stop(&job).await;
}

/// A plan's channels launch with the modes the plan checked them against: a reload
/// between the plan's check of its channels and their launches (a row dropping the
/// default a channel resolved) changes nothing the channels' jobs run, the launches
/// carrying the registry the plan checked against rather than the node's newer one.
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn a_plan_s_channels_launch_with_the_modes_its_plan_checked_them_against() {
    let dir = tempfile::tempdir().unwrap();
    let node = radio_options_node(dir.path()).await;
    // The pause point is the plan's channel launches, up to which the plan has
    // resolved its channels' options (the row's defaults, `gain: mid`) and leased the
    // band, and is about to launch them.
    let (reached, resume) = zeta_core::test_fixtures::pause_at_on("plan_channels_launch", &node);
    let mut applying = Box::pin(node.apply(options_plan()));
    tokio::select! {
        r = &mut applying => panic!("the plan ended before its channels' launch: {r:?}"),
        r = reached => r.expect("the plan's channels reached their launch"),
    }
    // Between the plan's check of its channels and their launches: the row rewritten
    // so the default the channels resolved (`gain: mid`) is one its handler no longer
    // takes, the registry reloaded on it. The channels still launch with the plan's
    // options: their jobs' graphs get them, not the reload's refusal.
    let narrowed = options_row_of(
        serde_json::json!(["--gain", "$opt.gain", "--limit", "$opt.limit"]),
        serde_json::json!({
            "gain": {"default": "low", "values": ["low"]},
            "limit": {"default": 5, "min": 1, "max": 10}
        }),
    );
    std::fs::write(
        dir.path().join("modes").join(format!("{OPT_MODE}.json")),
        narrowed.to_string(),
    )
    .unwrap();
    node.apply(Op::ModesReload {})
        .await
        .expect("the modes reload");
    resume.send(()).expect("the plan's channels resume");
    let OpResult::PlanStart {
        started, refused, ..
    } = applying.await.expect("the plan")
    else {
        panic!("a plan_start")
    };
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(started.len(), 2, "{started:?}");
    let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
    let refs: Vec<&JobId> = ids.iter().collect();
    until_running(&node, &refs).await;
    for id in &ids {
        assert_eq!(
            stored_decoder(&node, id).await.params.get("options"),
            Some(&serde_json::json!({"gain": "mid", "limit": 5})),
            "{id:?}"
        );
        let _ = node.job_stop(id).await;
    }
}

// Plan 56, task 8b: a program row's sideband is the job's, by the handler chosen.

/// Plan 56, task 8b's mixed row: the sideband tests' node over it (see
/// [`h::sideband_cfg`]), on a radio.
async fn sideband_node(dir: &Path) -> (Node, Arc<h::Radio>) {
    let (cfg, _modes, _handlers) = h::sideband_cfg(dir);
    let radio = h::Radio::new();
    let ports: Vec<Arc<dyn Port>> = vec![radio.clone()];
    let node = Node::open(cfg, h::stages(None), ports).await.unwrap();
    (node, radio)
}

/// A `job_start` of [`h::SB_MODE`] on [`h::RADIO`] at 7.1 MHz: `handler` named when
/// given, `sideband` when given (`null` leaves the handler's own), `bandwidth_hz` wide,
/// replacing `replace`.
fn sb_op(
    handler: Option<&str>,
    sideband: Option<zeta_core::ops::Sideband>,
    bandwidth_hz: u64,
    replace: Vec<JobId>,
    beside: Option<JobId>,
) -> Op {
    let mut op = serde_json::json!({
        "op": "job_start", "kind": h::SB_MODE, "source": h::RADIO,
        "center_hz": 7_100_000, "bandwidth_hz": bandwidth_hz,
        "deviation_hz": null, "sideband": sideband, "elastic": false,
        "replace": replace, "options": {}
    });
    if let Some(handler) = handler {
        op["handler"] = handler.into();
    }
    if let Some(beside) = beside {
        op["beside"] = beside.0.into();
    }
    serde_json::from_value(op).expect("a job_start op")
}

/// Plan 56, task 8b: the mixed row's `sideband` is the handler's own when the start
/// names none, the start's when it names one, and nothing at all on the `nbfm`
/// handler, whose demodulator is not `ssb`.
#[tokio::test]
async fn a_program_rows_sideband_comes_from_the_handler_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let default = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&default]).await;
    assert_eq!(
        listed(&node, &default).handler.as_deref(),
        Some(h::SB_OWN),
        "the handler the start named"
    );
    assert_eq!(
        h::ssb_params(&listed(&node, &default))["sideband"],
        serde_json::json!("usb"),
        "the handler's own sideband"
    );

    let lsb = started(
        node.apply(sb_op(
            Some(h::SB_OWN),
            Some(zeta_core::ops::Sideband::Lsb),
            6_000,
            vec![],
            None,
        ))
        .await,
    );
    until_running(&node, &[&lsb]).await;
    assert_eq!(
        h::ssb_params(&listed(&node, &lsb))["sideband"],
        serde_json::json!("lsb"),
        "the sideband the start gave"
    );
    assert_eq!(
        h::ssb_params(&on_disk(dir.path(), &lsb))["sideband"],
        serde_json::json!("lsb"),
        "the sideband the record keeps"
    );

    let nbfm = started(
        node.apply(sb_op(Some(h::NBFM), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&nbfm]).await;
    let rec = listed(&node, &nbfm);
    assert_eq!(rec.handler.as_deref(), Some(h::NBFM), "{rec:?}");
    assert!(
        rec.graph.nodes.iter().all(|n| n.kind != "ssb_demod"),
        "the nbfm handler's graph holds no ssb_demod node: {rec:?}"
    );
}

/// Plan 56, task 8b: the sideband given for a handler whose demodulator is not `ssb`
/// is refused naming the handler and the mode, before `replace` stops the job it names.
#[tokio::test]
async fn a_sideband_given_to_an_nbfm_handler_is_refused_before_replace_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let holder = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&holder]).await;

    match node
        .apply(sb_op(
            Some(h::NBFM),
            Some(zeta_core::ops::Sideband::Lsb),
            3_000,
            vec![holder.clone()],
            None,
        ))
        .await
    {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            format!("handler {} of {} takes no sideband", h::NBFM, h::SB_MODE)
        ),
        other => panic!("a refusal, got {other:?}"),
    }
    until_running(&node, &[&holder]).await;
    assert_eq!(
        listed(&node, &holder).state,
        JobState::Running,
        "the replace-named job was not stopped"
    );
    let _ = node.job_stop(&holder).await;
}

/// Plan 56, task 8b: the sideband left out and the sideband naming the handler's own
/// default are one job; the other sideband is another.
#[tokio::test]
async fn an_omitted_sideband_and_the_handlers_own_are_one_job() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let first = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&first]).await;

    match node
        .apply(sb_op(
            Some(h::SB_OWN),
            Some(zeta_core::ops::Sideband::Usb),
            6_000,
            vec![],
            None,
        ))
        .await
    {
        Err(OpError::Duplicate { job, .. }) => assert_eq!(job, first),
        other => panic!("a duplicate, got {other:?}"),
    }

    let lsb = started(
        node.apply(sb_op(
            Some(h::SB_OWN),
            Some(zeta_core::ops::Sideband::Lsb),
            6_000,
            vec![],
            None,
        ))
        .await,
    );
    until_running(&node, &[&lsb]).await;
    assert_eq!(
        h::ssb_params(&listed(&node, &lsb))["sideband"],
        serde_json::json!("lsb")
    );
    let _ = node.job_stop(&first).await;
    let _ = node.job_stop(&lsb).await;
}

/// Plan 56, task 8b: a start of the row whose band is narrower than twice the ssb
/// handler's audio bandwidth is refused before anything is stopped or tuned, with the
/// same refusal as the other narrow bands (what it names: the job's band 3000, the
/// 5600 the handler needs for its 2800 of audio). The audio has no widest band of its
/// own, so the refusal names none: what it names is the least (both numbers) and the
/// row's own 6000 band as the suggestion.
#[tokio::test]
async fn a_start_below_its_handlers_audio_bandwidth_is_refused_naming_both_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let (node, radio) = sideband_node(dir.path()).await;

    let holder = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&holder]).await;
    let tunes = radio.tunes();

    let error = match node
        .apply(sb_op(
            Some(h::SB_OWN),
            None,
            3_000,
            vec![holder.clone()],
            None,
        ))
        .await
    {
        Err(e) => e.to_string(),
        other => panic!("a refusal naming both numbers, got {other:?}"),
    };
    assert_eq!(
        error,
        format!(
            "bandwidth_hz 3000 out of range 5600..={}; did you mean 6000?",
            i64::MAX
        ),
        "the refusal names the least and suggests the row's band, not a false widest"
    );
    assert_eq!(radio.tunes(), tunes, "nothing was tuned");
    until_running(&node, &[&holder]).await;
    let _ = node.job_stop(&holder).await;
}

/// Plan 56, task 8b: a `beside` start must still leave `sideband` null (a sibling
/// takes the group's band, and its sideband is its own handler's): refused with the
/// existing beside sentence, leaving the job beside still running.
#[tokio::test]
async fn beside_still_refuses_a_sideband() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let first = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&first]).await;

    match node
        .apply(sb_op(
            Some(h::NBFM),
            Some(zeta_core::ops::Sideband::Lsb),
            6_000,
            vec![],
            Some(first.clone()),
        ))
        .await
    {
        Err(OpError::Other { message }) => assert!(
            message.starts_with(&format!("beside job {}: sideband is lsb", first.0)),
            "{message}"
        ),
        other => panic!("a refusal, got {other:?}"),
    }
    until_running(&node, &[&first]).await;
    let _ = node.job_stop(&first).await;
}

// Plan 56, tasks 7b and 8b review: the sideband a plan's and a set's channels run.

/// [`sideband_node`]'s node with a sets directory holding `sb_set`: one `job_start`
/// member, a job of [`h::SB_MODE`] at 7.1 MHz `bandwidth_hz` wide, its `sideband` the
/// member names none of its own.
async fn sideband_set_node(dir: &Path, bandwidth_hz: u64) -> (Node, Arc<h::Radio>) {
    let (mut cfg, _, _) = h::sideband_cfg(dir);
    let sets = dir.join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let set = serde_json::json!({
        "id": "sb_set", "name": "Sideband set", "notes": "",
        "radios": {"r": {"note": "any"}},
        "members": [{
            "id": "sb", "radio": "r", "op": "job_start", "kind": h::SB_MODE,
            "center_hz": 7_100_000, "bandwidth_hz": bandwidth_hz,
            "deviation_hz": null, "sideband": null, "options": {}
        }]
    });
    std::fs::write(sets.join("sb_set.json"), set.to_string()).unwrap();
    cfg.sets_dir = Some(sets);
    let radio = h::Radio::new();
    let ports: Vec<Arc<dyn Port>> = vec![radio.clone()];
    (
        Node::open(cfg, h::stages(None), ports).await.unwrap(),
        radio,
    )
}

/// Plan 56, task 8b review: a set's member of a program row runs the check a
/// `job_start` runs, before another member starts, the radio tunes or any lease is
/// taken: a member whose band is too narrow for its handler's audio is refused as the
/// member's own refusal (one member of the set, one refused member), the radio tunes
/// nothing.
#[tokio::test]
async fn a_set_member_below_its_handlers_audio_bandwidth_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (node, radio) = sideband_set_node(dir.path(), 3_000).await;
    let tunes = radio.tunes();

    match node
        .apply(Op::SetStart {
            set: "sb_set".into(),
            radios: [("r".to_string(), Some(SourceId(h::RADIO.into())))]
                .into_iter()
                .collect(),
            members: None,
            replace: vec![],
            prefer: vec![],
        })
        .await
    {
        Ok(OpResult::SetStart {
            started,
            existing,
            refused,
            ..
        }) => {
            assert!(started.is_empty(), "{started:?}");
            assert!(existing.is_empty(), "{existing:?}");
            assert_eq!(refused.len(), 1, "{refused:?}");
            assert_eq!(refused[0].member, "sb", "{refused:?}");
            assert_eq!(
                refused[0].error.to_string(),
                format!(
                    "bandwidth_hz 3000 out of range 5600..={}; did you mean 6000?",
                    i64::MAX
                ),
                "{refused:?}"
            );
        }
        other => panic!("a set start, got {other:?}"),
    }
    assert!(
        node.job_list().into_iter().all(|r| r.kind != h::SB_MODE),
        "nothing of the set started"
    );
    assert_eq!(radio.tunes(), tunes, "nothing was tuned");
}

/// Plan 56, task 8b review: a set's member of a program row reaches its sideband: the
/// handler the check resolved for the member runs the member's graph at the band
/// resolved, so a set of a program row member at an adequate band starts with the
/// resolved sideband.
#[tokio::test]
async fn a_set_member_of_a_program_row_opens_with_a_sideband() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_set_node(dir.path(), 6_000).await;

    match node
        .apply(Op::SetStart {
            set: "sb_set".into(),
            radios: [("r".to_string(), Some(SourceId(h::RADIO.into())))]
                .into_iter()
                .collect(),
            members: None,
            replace: vec![],
            prefer: vec![],
        })
        .await
    {
        Ok(OpResult::SetStart {
            started, refused, ..
        }) => {
            assert!(refused.is_empty(), "{refused:?}");
            let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
            let refs: Vec<&JobId> = ids.iter().collect();
            until_running(&node, &refs).await;
            for id in ids {
                assert_eq!(
                    h::ssb_params(&listed(&node, &id))["sideband"],
                    serde_json::json!("usb"),
                    "{id:?}"
                );
            }
        }
        other => panic!("a set start, got {other:?}"),
    }
}

/// A `plan_start` op of [`h::SB_MODE`] on [`h::RADIO`] at the plan's channel `1`,
/// `sideband` `sb`, `replace` `replace`: the sideband the plan's channels run.
fn sb_plan_op(sideband: Option<zeta_core::ops::Sideband>, replace: Vec<JobId>) -> Op {
    let mut op = serde_json::json!({
        "op": "plan_start", "plan": "uhf_cb_au", "channels": [1], "kind": h::SB_MODE,
        "source": h::RADIO, "deviation_hz": null, "sideband": sideband,
        "speech_level": null, "attach": null, "language": null
    });
    op["replace"] = serde_json::to_value(&replace).unwrap_or_default();
    serde_json::from_value(op).expect("a plan_start op")
}

/// Plan 56, task 8b review: a plan's channel of a program row runs the check a
/// `job_start` runs under the source's gate, before a `replace` stops its job, the
/// radio tunes or any lease is taken: the handler the plan resolved (the handler
/// policy's choice, here the NBFM file) takes no sideband, so the whole plan is
/// refused naming it, and the job `replace` names is stopped by nothing.
#[tokio::test]
async fn a_plan_start_of_a_program_row_with_a_sideband_is_refused_before_replace_stops() {
    let dir = tempfile::tempdir().unwrap();
    let (node, radio) = sideband_node(dir.path()).await;
    let ranked = node
        .apply(Op::HandlerPolicySet {
            mode: Some(zeta_core::modes::ModeId(h::SB_MODE.into())),
            order: vec![h::NBFM.into()],
        })
        .await;
    assert!(ranked.is_ok(), "{ranked:?}");

    let holder = started(
        node.apply(sb_op(Some(h::SB_OWN), None, 6_000, vec![], None))
            .await,
    );
    until_running(&node, &[&holder]).await;
    let tunes = radio.tunes();

    match node
        .apply(sb_plan_op(
            Some(zeta_core::ops::Sideband::Lsb),
            vec![holder.clone()],
        ))
        .await
    {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            format!("handler {} of {} takes no sideband", h::NBFM, h::SB_MODE)
        ),
        other => panic!("a refusal, got {other:?}"),
    }
    until_running(&node, &[&holder]).await;
    assert_eq!(
        listed(&node, &holder).state,
        JobState::Running,
        "the replace-named job was not stopped"
    );
    assert_eq!(radio.tunes(), tunes, "nothing was tuned");
    let _ = node.job_stop(&holder).await;
}

/// Plan 56, task 8b review: a plan of a program row runs the sideband its resolved
/// handler takes, as `job_start` does, so a plan of the row with the policy's own
/// handler and a `lsb` opens its channels at `lsb`, and the readback of a channel's
/// job shows it: the record's `ssb_demod` node holds `lsb`.
#[tokio::test]
async fn a_plan_of_a_program_row_runs_the_sideband_the_plan_gave() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let OpResult::PlanStart {
        started, refused, ..
    } = node
        .apply(sb_plan_op(Some(zeta_core::ops::Sideband::Lsb), vec![]))
        .await
        .expect("the plan")
    else {
        panic!("a plan_start")
    };
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(started.len(), 1, "{started:?}");
    let ids: Vec<JobId> = started.iter().map(|s| s.job.clone()).collect();
    let refs: Vec<&JobId> = ids.iter().collect();
    until_running(&node, &refs).await;
    for id in &ids {
        assert_eq!(
            h::ssb_params(&listed(&node, id))["sideband"],
            serde_json::json!("lsb"),
            "{id:?}"
        );
    }
    let _ = node.job_stop(&ids[0]).await;
}

// Plan 56, task 8b review: a dedicated decode kind whose row is a program row.

/// [`h::aprs_sideband_cfg`]'s node on a radio: the `aprs_decode` kind's row replaced
/// by an operator's program row with an `ssb` demodulator, as `--modes-dir` does.
async fn aprs_sideband_node(dir: &Path) -> Node {
    let cfg = h::aprs_sideband_cfg(dir);
    let ports: Vec<Arc<dyn Port>> = vec![h::Radio::new()];
    Node::open(cfg, h::stages(None), ports).await.unwrap()
}

/// Plan 56, task 8b review: a dedicated decode kind (`aprs_decode`) whose row is a
/// program row with an `ssb` demodulator takes a `sideband`, as any program row does:
/// an explicit `lsb` is accepted, not refused as `ssb_demod`-only, and reaches the
/// job's graph, the sideband the handler runs.
#[tokio::test]
async fn a_dedicated_decode_kind_of_a_program_row_takes_a_sideband() {
    let dir = tempfile::tempdir().unwrap();
    let node = aprs_sideband_node(dir.path()).await;

    let start = serde_json::json!({
        "op": "job_start", "kind": "aprs_decode", "source": h::RADIO,
        "center_hz": 144_800_000, "bandwidth_hz": 6_000,
        "deviation_hz": null, "sideband": "lsb", "elastic": false,
        "replace": [], "options": {}
    });
    let id = started(
        node.apply(serde_json::from_value::<Op>(start).expect("a job_start op"))
            .await,
    );
    until_running(&node, &[&id]).await;
    let rec = listed(&node, &id);
    assert_eq!(rec.kind, "aprs_decode", "{rec:?}");
    assert_eq!(
        h::ssb_params(&rec)["sideband"],
        serde_json::json!("lsb"),
        "{rec:?}"
    );
    let _ = node.job_stop(&id).await;
}

/// Plan 56, task 8b review: the sideband is public. `job_list`'s record and the
/// `graph_get` of the same job both show the `lsb` the job runs, as a caller over the
/// CLI, the websocket or MCP reads them.
#[tokio::test]
async fn a_program_rows_sideband_is_public_in_the_record_and_the_graph() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _radio) = sideband_node(dir.path()).await;

    let id = started(
        node.apply(sb_op(
            Some(h::SB_OWN),
            Some(zeta_core::ops::Sideband::Lsb),
            6_000,
            vec![],
            None,
        ))
        .await,
    );
    until_running(&node, &[&id]).await;

    // The sideband as a caller over the CLI, the websocket or MCP reads it: the
    // `ssb_demod` node's params of the serialized record (`job_list`) and of the
    // serialized graph (`graph_get`).
    let sideband = |v: &serde_json::Value| {
        v["nodes"]
            .as_array()
            .and_then(|nodes| {
                nodes
                    .iter()
                    .find(|n| n["kind"] == "ssb_demod")
                    .map(|n| n["params"]["sideband"].clone())
            })
            .unwrap_or_default()
    };
    let Ok(OpResult::Jobs(records)) = node.apply(Op::JobList { all: false }).await else {
        panic!("the job list");
    };
    let record =
        serde_json::to_value(records.iter().find(|r| r.id == id).expect("the job listed")).unwrap();
    assert_eq!(
        sideband(&record["graph"]),
        serde_json::json!("lsb"),
        "job_list's record shows the sideband of the job's demodulator"
    );

    let graph = match node.apply(Op::GraphGet { job: id.clone() }).await {
        Ok(OpResult::Graph(graph)) => graph,
        other => panic!("the graph, got {other:?}"),
    };
    let graph = serde_json::to_value(&graph).unwrap();
    assert_eq!(
        sideband(&graph),
        serde_json::json!("lsb"),
        "graph_get's answer shows the sideband of the job's demodulator"
    );
    let _ = node.job_stop(&id).await;
}

/// Plan 56, task 21c: the two SSTV rows and the WeFax row, run by iNTERCEPT's
/// wrapper through the `intercept` handler file. The shipped file, its program swapped
/// for `program`: an operator's `intercept.json` in `dir`'s `handlers` directory
/// replacing the embedded one (same id), so the node reads the shipped entries with
/// only the program of its own. The version block is kept only when the stand-in
/// answers it (the floor test's; the fake of the two-jobs test answers none, so its
/// block is taken out: the probe then only finds the program).
fn intercept_file(dir: &Path, program: &Path, version: bool) -> PathBuf {
    let mut file: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/intercept.json"))
            .expect("the shipped intercept file");
    file["programs"] = serde_json::json!([program.display().to_string()]);
    if !version {
        file.as_object_mut().unwrap().remove("version");
    }
    let handlers = dir.join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("intercept.json"), file.to_string()).unwrap();
    handlers
}

/// A node over the embedded rows with an `intercept.json` overriding the embedded one,
/// its `program` the test's stand-in (absolute, so the probe finds it whatever the
/// `PATH`): `fake_artefacts` for the two SSTV rows' decode, or a shell script echoing
/// `intercept-rx <version>` when one is named. The real `external_decode` stage runs
/// the rows, its runs under the state directory's `run` (prepared as `serve` does).
async fn intercept_node(dir: &Path, program: &Path, version: Option<&str>) -> Node {
    let handlers = intercept_file(dir, program, version.is_some());
    let run = dir.join("state").join("run");
    zeta_ext::prepare_run_dir(&run).unwrap();
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(
        zeta_ext::ExternalDecodeStage::deferred(handle.clone()).with_run_dir(run),
    ));
    let cfg = NodeConfig {
        handlers_dir: Some(handlers),
        ..cfg(dir)
    };
    let (src, port) = source(dir);
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();
    node
}

/// A `job_start` of `kind` on the tone source at `centre`, its band `bandwidth` wide,
/// run by the `intercept` handler.
fn intercept_start(kind: &str, centre: u64, bandwidth: u64) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": kind, "source": "file0", "handler": "intercept",
        "center_hz": centre, "bandwidth_hz": bandwidth, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": [],
    }))
    .expect("a job_start op")
}

/// The event each of `jobs` published naming its artefact (`fake_artefacts`'s `sstv`
/// mode prints one line a job, held for its file then published with the artefact's
/// id), with the job it belongs to. Every subscription is taken as its stream appears
/// and before any event is read: a bus broadcast reaches only those already
/// subscribed, and reading one job's events while the other's program runs would let
/// the faster program's event pass.
async fn artefact_events(node: &Node, jobs: &[&JobId]) -> Vec<(JobId, serde_json::Value)> {
    let mut rxs: Vec<Option<tokio::sync::broadcast::Receiver<zeta_core::stream::Frame>>> =
        (0..jobs.len()).map(|_| None).collect();
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while events.len() < jobs.len() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no artefact event of {jobs:?}; so far {events:?}"
        );
        for (i, job) in jobs.iter().enumerate() {
            if rxs[i].is_none() {
                rxs[i] = node
                    .bus()
                    .list()
                    .into_iter()
                    .find(|s| {
                        s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(*job)
                    })
                    .and_then(|s| node.bus().subscribe(&s.id));
            }
            if let Some(rx) = &mut rxs[i] {
                while let Ok(f) = rx.try_recv() {
                    if let zeta_core::stream::Payload::Event(v) = f.payload
                        && v.get("artefact").is_some()
                    {
                        events.push(((*job).clone(), v));
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    events
}

/// The two SSTV rows run together on one source, one band each: the SSB row's on the
/// suppressed carrier itself (a tone 1 kHz above it reads as a 1 kHz tone), the FM
/// row's channel centred on the carrier, the tone the fixture placed there. With
/// `fake_artefacts` standing in for the wrapper (its `sstv` mode writing a fixed
/// Robot36 picture and printing the one line naming it), each job's event carries its
/// own artefact id, and the store holds one record per job, each with its own job,
/// row and picture.
#[tokio::test]
async fn two_sstv_jobs_run_together_each_with_its_own_picture() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../zeta-ext/tests/fake_artefacts");
    let node = intercept_node(dir.path(), &fake, None).await;
    let ssb = started(
        node.apply(intercept_start("sstv_decode", 100_000_000, 6_000))
            .await,
    );
    let fm = started(
        node.apply(intercept_start("sstv_fm_decode", 100_001_000, 12_500))
            .await,
    );
    until_running(&node, &[&ssb, &fm]).await;
    let events = artefact_events(&node, &[&ssb, &fm]).await;

    // The store: one record per job, each with its own picture.
    let records = node.artefacts().list();
    assert_eq!(records.len(), 2, "{records:?}");
    let mut by_job = std::collections::BTreeMap::new();
    for rec in &records {
        assert_eq!(rec.handler.as_deref(), Some("intercept"), "{rec:?}");
        assert_eq!(rec.file, "picture.png", "{rec:?}");
        assert_eq!(rec.media_type, "image/png", "{rec:?}");
        assert!(rec.bytes > 500, "{rec:?}: a whole 320x240 PNG");
        assert_eq!(
            std::fs::metadata(&rec.path).unwrap().len(),
            rec.bytes,
            "{rec:?}"
        );
        by_job.insert(rec.job.clone(), rec);
    }
    let (ssb_rec, fm_rec) = (by_job[&ssb], by_job[&fm]);
    assert_eq!(ssb_rec.mode.as_deref(), Some("sstv_decode"), "{ssb_rec:?}");
    assert_eq!(fm_rec.mode.as_deref(), Some("sstv_fm_decode"), "{fm_rec:?}");
    assert_ne!(ssb_rec.id, fm_rec.id, "each job its own artefact");

    // Each job's own final event: its own record's id, the picture's mode and size.
    assert_eq!(events.len(), 2, "{events:?}");
    for (job, ev) in &events {
        let rec = by_job[job];
        assert_eq!(ev["artefact"], serde_json::json!(rec.id), "{ev:?}");
        assert_eq!(ev["mode"], serde_json::json!("Robot36"), "{ev:?}");
        assert_eq!(ev["file"], serde_json::json!("picture.png"), "{ev:?}");
        assert_eq!(ev["width"], serde_json::json!(320), "{ev:?}");
        assert_eq!(ev["height"], serde_json::json!(240), "{ev:?}");
        assert_eq!(ev["bytes"], serde_json::json!(rec.bytes), "{ev:?}");
    }
    let _ = node.job_stop(&ssb).await;
    let _ = node.job_stop(&fm).await;
}

/// A `job_start` of `kind` with the two WeFax options `ioc` and `lpm`.
fn wefax_start(kind: &str, centre: u64, bandwidth: u64, ioc: u64, lpm: u64) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": kind, "source": "file0", "handler": "intercept",
        "center_hz": centre, "bandwidth_hz": bandwidth, "deviation_hz": null,
        "sideband": null, "elastic": false, "replace": [],
        "options": {"ioc": ioc, "lpm": lpm},
    }))
    .expect("a job_start op")
}

/// A WeFax start's chosen options reach its events: the entry passes them to the
/// wrapper, whose line names the page's shape, and the node maps that line's `ioc`
/// and `lpm` instead of stamping a fixed pair. The fake prints a start line and a
/// final one naming the same picture and then reads its input to its end, as the
/// wrapper does: the job is still running after its picture, not failed.
#[tokio::test]
async fn a_wefax_jobs_event_carries_its_chosen_ioc_and_lpm_and_the_job_runs_on() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../zeta-ext/tests/fake_artefacts");
    let node = intercept_node(dir.path(), &fake, None).await;
    let job = started(
        node.apply(wefax_start("wefax_decode", 100_000_000, 6_000, 288, 60))
            .await,
    );
    until_running(&node, &[&job]).await;
    let events = artefact_events(&node, &[&job]).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let ev = &events[0].1;
    assert_eq!(ev["ioc"], serde_json::json!(288), "{ev:?}");
    assert_eq!(ev["lpm"], serde_json::json!(60), "{ev:?}");
    assert_eq!(ev["width"], serde_json::json!(16), "{ev:?}");
    assert_eq!(ev["height"], serde_json::json!(4), "{ev:?}");
    assert_eq!(
        listed(&node, &job).state,
        JobState::Running,
        "the monitor keeps listening after its page"
    );
    let _ = node.job_stop(&job).await;
}

/// The intercept file's one version floor: a stand-in `intercept-rx` reporting a
/// version older than the file's least leaves every row the file serves unavailable,
/// the reason naming both versions and the install; one reporting the floor's own
/// version leaves them all ready, their program the stand-in's. The five rows are the
/// file's whole inventory (the modes tests assert it): DSC and Morse, the two SSTV
/// rows and WeFax.
#[tokio::test]
async fn the_intercept_floor_serves_its_five_rows_only_from_its_own_version() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let stand_in = |version: &str| {
        let path = dir.path().join(format!("intercept-rx-{version}"));
        let tmp = dir.path().join(".stand-in.new");
        std::fs::write(&tmp, format!("#!/bin/sh\necho 'intercept-rx {version}'\n")).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        path
    };
    const MODES: [&str; 5] = [
        "dsc_decode",
        "morse_decode",
        "sstv_decode",
        "sstv_fm_decode",
        "wefax_decode",
    ];
    for (version, older) in [("0.1.0", true), ("0.2.3", false)] {
        let stand_in = stand_in(version);
        let node = intercept_node(&dir.path().join(version), &stand_in, Some(version)).await;
        let reg = node.modes();
        for mode in MODES {
            let h = reg
                .handler(mode, "intercept")
                .unwrap_or_else(|| panic!("{mode}: the intercept handler"));
            if older {
                assert_eq!(
                    h.state,
                    zeta_core::modes::ModeState::Unavailable,
                    "{mode}: {:?}",
                    h.reason
                );
                assert_eq!(h.program, None, "{mode}");
                let path = stand_in.display().to_string();
                assert_eq!(
                    h.reason,
                    Some(format!(
                        "{path} 0.1.0 is older than 0.2.3 \
                         (https://github.com/ciphernaut/intercept-rx) — modes: {}",
                        MODES.join(", ")
                    )),
                    "{mode}"
                );
            } else {
                assert_eq!(
                    h.state,
                    zeta_core::modes::ModeState::Ready,
                    "{mode}: {:?}",
                    h.version
                );
                assert_eq!(h.program, Some(stand_in.clone()), "{mode}");
                assert_eq!(h.version.as_deref(), Some("0.2.3"), "{mode}");
                assert_eq!(h.reason, None, "{mode}");
            }
        }
    }
}
