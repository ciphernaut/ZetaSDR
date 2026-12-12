//! `job_restart`: a stopped or failed job run again under its id from its kept record,
//! as a resume runs it: under the source's gate, with `replace` as on `job_start`, a
//! `conflict` or a `duplicate` leaving the job as it ended.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use common::handlers as h;
use common::{cfg, until};
use zeta_core::job::{JobRecord, JobState};
use zeta_core::node::Node;
use zeta_core::ops::{JobKind, Op, OpError, OpResult, SourceInfo};
use zeta_core::port::{IqBlock, IqReceiver, Port, PortError, Tuning};
use zeta_core::stage::{
    Backend, PassthroughStage, Stage, StageContext, StageError, StageRegistry, StageSpec,
};
use zeta_core::stream::{Frame, StreamBus};
use zeta_core::types::{Capabilities, Claim, Hz, JobId, SampleFormat, SourceId, StreamId};

const RADIO: &str = "radio0";

/// A radio that tunes to exactly the band asked for.
struct Radio {
    id: SourceId,
    caps: Capabilities,
    cur: Mutex<Option<Tuning>>,
    tx: broadcast::Sender<IqBlock>,
}

impl Radio {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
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
            tx: broadcast::channel(1).0,
        })
    }
}

#[async_trait]
impl Port for Radio {
    fn id(&self) -> &SourceId {
        &self.id
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        tokio::time::sleep(Duration::from_millis(2)).await;
        *self.cur.lock().unwrap() = Some(t);
        Ok(t)
    }
    fn current(&self) -> Option<Tuning> {
        *self.cur.lock().unwrap()
    }
    fn subscribe(&self) -> IqReceiver {
        self.tx.subscribe()
    }
}

/// The `passthrough` stage, failing at once while `trip` is set: a job that fails for a
/// cause that later goes away.
struct Tripping(PassthroughStage, Arc<AtomicBool>);

#[async_trait]
impl Stage for Tripping {
    fn spec(&self) -> &StageSpec {
        self.0.spec()
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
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
        if self.1.load(Ordering::SeqCst) {
            return Err(StageError::Failed("tripped".into()));
        }
        self.0.run(params, inputs, outputs, bus, cancel, ctx).await
    }
}

fn registry(trip: &Arc<AtomicBool>) -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(Tripping(PassthroughStage::new(), trip.clone())));
    r
}

async fn open_tripping(dir: &Path, radios: &[Arc<Radio>], trip: &Arc<AtomicBool>) -> Node {
    let ports: Vec<Arc<dyn Port>> = radios.iter().map(|r| r.clone() as Arc<dyn Port>).collect();
    Node::open(cfg(dir, true), registry(trip), ports)
        .await
        .unwrap()
}

async fn open(dir: &Path, radios: &[Arc<Radio>]) -> Node {
    open_tripping(dir, radios, &Arc::new(AtomicBool::new(false))).await
}

fn band(center_hz: u64, bandwidth_hz: u64) -> Tuning {
    Tuning {
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
    }
}

fn start(t: Tuning, replace: &[&JobId]) -> Op {
    Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: SourceId(RADIO.into()),
        center_hz: t.center_hz,
        bandwidth_hz: t.bandwidth_hz,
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
        replace: replace.iter().map(|j| (*j).clone()).collect(),
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    }
}

fn restart(job: &JobId, replace: &[&JobId]) -> Op {
    Op::JobRestart {
        job: job.clone(),
        replace: replace.iter().map(|j| (*j).clone()).collect(),
    }
}

async fn started(node: &Node, op: Op) -> JobId {
    match within(node.apply(op)).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("expected a job, got {other:?}"),
    }
}

async fn source(node: &Node) -> SourceInfo {
    match node.apply(Op::SourceList {}).await.unwrap() {
        OpResult::Sources(v) => v.into_iter().find(|s| s.id.0 == RADIO).expect("listed"),
        r => panic!("source_list: {r:?}"),
    }
}

fn record(node: &Node, id: &JobId) -> JobRecord {
    node.job_list()
        .into_iter()
        .find(|r| &r.id == id)
        .expect("job listed")
}

fn streams(node: &Node, job: &JobId) -> usize {
    node.bus()
        .list()
        .into_iter()
        .filter(|s| s.provenance.job.as_ref() == Some(job))
        .count()
}

/// Fails the test instead of hanging it when the node deadlocks.
async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), f)
        .await
        .expect("no deadlock")
}

#[tokio::test]
async fn a_stopped_job_restarts_under_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let t = band(100_000_000, 48_000);
    let a = started(&node, start(t, &[])).await;
    node.job_stop(&a).await.unwrap();
    assert_eq!(source(&node).await.holders, Vec::<JobId>::new());
    let again = started(&node, restart(&a, &[])).await;
    assert_eq!(again, a);
    let rec = record(&node, &a);
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(rec.tuning, t);
    assert!(streams(&node, &a) > 0);
    let s = source(&node).await;
    assert_eq!(s.holders, vec![a.clone()]);
    // One job, not a copy: the list holds the id once.
    assert_eq!(node.job_list().iter().filter(|r| r.id == a).count(), 1);
}

#[tokio::test]
async fn a_failed_job_restarts_once_its_cause_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let trip = Arc::new(AtomicBool::new(true));
    let node = open_tripping(dir.path(), &[Radio::new(RADIO)], &trip).await;
    let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
    until("the job fails", Duration::from_secs(5), || {
        matches!(record(&node, &a).state, JobState::Failed { .. })
    })
    .await;
    // Its lease is gone once it failed.
    until("the lease is released", Duration::from_secs(5), || {
        node.job_list().iter().all(|r| r.state != JobState::Running)
    })
    .await;
    trip.store(false, Ordering::SeqCst);
    assert_eq!(started(&node, restart(&a, &[])).await, a);
    assert_eq!(record(&node, &a).state, JobState::Running);
    assert_eq!(source(&node).await.holders, vec![a]);
}

#[tokio::test]
async fn a_running_or_unknown_job_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
    match within(node.apply(restart(&a, &[]))).await {
        Err(OpError::Other { message }) => {
            assert_eq!(message, format!("job {} is running", a.0))
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    match within(node.apply(restart(&JobId::new(), &[]))).await {
        Err(OpError::Unknown { .. }) => {}
        other => panic!("expected unknown, got {other:?}"),
    }
    assert_eq!(record(&node, &a).state, JobState::Running);
}

/// A job a `replace` stopped (a gated stop) runs again, and its own `replace` takes the
/// radio back from the job that took it.
#[tokio::test]
async fn a_job_a_replace_stopped_restarts_and_replaces_in_turn() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let (ta, tb) = (band(100_000_000, 48_000), band(433_000_000, 48_000));
    let a = started(&node, start(ta, &[])).await;
    let b = started(&node, start(tb, &[&a])).await;
    assert_eq!(record(&node, &a).state, JobState::Stopped);
    assert_eq!(started(&node, restart(&a, &[&b])).await, a);
    assert_eq!(record(&node, &a).state, JobState::Running);
    assert_eq!(record(&node, &b).state, JobState::Stopped);
    let s = source(&node).await;
    assert_eq!(s.holders, vec![a]);
    assert_eq!(s.current, Some(ta));
}

#[tokio::test]
async fn a_restart_onto_a_held_radio_is_a_conflict_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let (ta, tb) = (band(100_000_000, 48_000), band(433_000_000, 48_000));
    let a = started(&node, start(ta, &[])).await;
    node.job_stop(&a).await.unwrap();
    let b = started(&node, start(tb, &[])).await;
    match within(node.apply(restart(&a, &[]))).await {
        Err(OpError::Conflict {
            holders, options, ..
        }) => {
            assert_eq!(holders.len(), 1, "{holders:?}");
            assert!(
                options.contains(&format!("retry with replace: [{}]", b.0)),
                "{options:?}"
            );
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(record(&node, &a).state, JobState::Stopped);
    assert_eq!(record(&node, &b).state, JobState::Running);
    assert_eq!(source(&node).await.holders, vec![b]);
}

#[tokio::test]
async fn a_restart_beside_an_identical_running_job_is_a_duplicate_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let t = band(100_000_000, 48_000);
    let a = started(&node, start(t, &[])).await;
    node.job_stop(&a).await.unwrap();
    let b = started(&node, start(t, &[])).await;
    match within(node.apply(restart(&a, &[]))).await {
        Err(OpError::Duplicate { job, message }) => {
            assert_eq!(job, b);
            assert_eq!(
                message,
                format!(
                    "an identical passthrough already runs on {RADIO} at 100000000/48000 Hz as job {}",
                    b.0
                )
            );
        }
        other => panic!("expected a duplicate, got {other:?}"),
    }
    assert_eq!(record(&node, &a).state, JobState::Stopped);
    // Naming it in `replace` makes room: it is no duplicate once it stops.
    assert_eq!(started(&node, restart(&a, &[&b])).await, a);
    assert_eq!(record(&node, &b).state, JobState::Stopped);
    assert_eq!(source(&node).await.holders, vec![a]);
}

#[tokio::test]
async fn a_restarted_job_resumes_after_a_node_restart() {
    let dir = tempfile::tempdir().unwrap();
    let a = {
        let node = open(dir.path(), &[Radio::new(RADIO)]).await;
        let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
        node.job_stop(&a).await.unwrap();
        started(&node, restart(&a, &[])).await
    };
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    assert_eq!(record(&node, &a).state, JobState::Running);
    assert_eq!(source(&node).await.holders, vec![a]);
}

/// The record `id` as its file in the state directory holds it.
fn on_disk(dir: &Path, id: &JobId) -> JobRecord {
    let file = dir.join("state/jobs").join(format!("{}.json", id.0));
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

/// The operator's stop of a failed job keeps the reason as `stopped_after`; a restart is
/// a new run, so the job runs without it, in memory and on disk.
#[tokio::test]
async fn a_restart_clears_the_reason_the_last_run_failed_with() {
    let dir = tempfile::tempdir().unwrap();
    let trip = Arc::new(AtomicBool::new(true));
    let node = open_tripping(dir.path(), &[Radio::new(RADIO)], &trip).await;
    let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
    until("the job fails", Duration::from_secs(5), || {
        matches!(record(&node, &a).state, JobState::Failed { .. })
    })
    .await;
    node.job_stop(&a).await.unwrap();
    assert_eq!(record(&node, &a).context["stopped_after"], "tripped");
    trip.store(false, Ordering::SeqCst);
    assert_eq!(started(&node, restart(&a, &[])).await, a);
    let rec = record(&node, &a);
    assert_eq!(rec.state, JobState::Running);
    assert!(
        rec.context.get("stopped_after").is_none(),
        "{}",
        rec.context
    );
    let disk = on_disk(dir.path(), &a);
    assert!(
        disk.context.get("stopped_after").is_none(),
        "{}",
        disk.context
    );
}

/// A stop cut by the stop's bound leaves `forced` on the record (written as `jobs.rs`
/// tests it); it describes the run that ended, so a restart runs without it.
#[tokio::test]
async fn a_restart_clears_the_note_of_a_forced_stop() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
    node.job_stop(&a).await.unwrap();
    let note = serde_json::json!({"forced": "a stage did not end within 5 s"});
    node.job_context_merge(&a, note).unwrap();
    assert_eq!(started(&node, restart(&a, &[])).await, a);
    let rec = record(&node, &a);
    assert_eq!(rec.state, JobState::Running);
    assert!(rec.context.get("forced").is_none(), "{}", rec.context);
    let disk = on_disk(dir.path(), &a);
    assert!(disk.context.get("forced").is_none(), "{}", disk.context);
}

/// A watch's bound that stops a decoder leaves `note: "watch <id> failed"` (written as
/// `watch.rs` tests it); it describes the run that ended, so a restart runs without it.
/// Any other note is someone else's and stays.
#[tokio::test]
async fn a_restart_clears_the_watch_bounds_note_and_only_that_note() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), &[Radio::new(RADIO)]).await;
    let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
    node.job_stop(&a).await.unwrap();
    let note = serde_json::json!({"note": "watch 01JWATCH failed"});
    node.job_context_merge(&a, note).unwrap();
    assert_eq!(started(&node, restart(&a, &[])).await, a);
    let rec = record(&node, &a);
    assert_eq!(rec.state, JobState::Running);
    assert!(rec.context.get("note").is_none(), "{}", rec.context);
    let disk = on_disk(dir.path(), &a);
    assert!(disk.context.get("note").is_none(), "{}", disk.context);
    // The operator's own note, or one in another form, is not the bound's.
    for kept in [
        "the operator's own words",
        "watch failed",
        "a watch 01J failed",
    ] {
        node.job_stop(&a).await.unwrap();
        node.job_context_merge(&a, serde_json::json!({ "note": kept }))
            .unwrap();
        assert_eq!(started(&node, restart(&a, &[])).await, a);
        assert_eq!(record(&node, &a).context["note"], kept);
    }
}

/// An edit of a kept record.
type Edit = fn(&mut JobRecord);

/// A node reopened over the radio on `dir`, whose state holds a stopped job edited by
/// `edit` into another kind of record (as a replay, a `packets` capture or a `choose`
/// leaves one), and that job's id.
async fn reopened_with(dir: &Path, edit: Edit) -> (Node, JobId) {
    let a = {
        let node = open(dir, &[Radio::new(RADIO)]).await;
        let a = started(&node, start(band(100_000_000, 48_000), &[])).await;
        node.job_stop(&a).await.unwrap();
        a
    };
    let mut rec = on_disk(dir, &a);
    edit(&mut rec);
    let file = dir.join("state/jobs").join(format!("{}.json", a.0));
    std::fs::write(file, serde_json::to_vec(&rec).unwrap()).unwrap();
    (open(dir, &[Radio::new(RADIO)]).await, a)
}

/// A replay, a `packets` capture and a `choose` each start afresh, never under an old id:
/// a restart of one is refused in its own words, and the record is as it was.
#[tokio::test]
async fn a_replay_a_packet_capture_and_a_choose_are_refused_in_their_own_words() {
    let cases: [(Edit, &str); 3] = [
        (
            |r| r.replay = Some("capture-1".into()),
            "a replay is not restarted: decode the capture again",
        ),
        (
            |r| r.kind = JobKind::Packets.name().into(),
            "packet capture does not resume: attach again",
        ),
        (
            |r| r.kind = JobKind::Choose.name().into(),
            "a choose is not restarted: start a new one",
        ),
    ];
    for (edit, why) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (node, a) = reopened_with(dir.path(), edit).await;
        let before = record(&node, &a);
        assert_eq!(before.state, JobState::Stopped);
        match within(node.apply(restart(&a, &[]))).await {
            Err(OpError::Other { message }) => assert_eq!(message, format!("job {}: {why}", a.0)),
            other => panic!("{why}: expected a refusal, got {other:?}"),
        }
        assert_eq!(record(&node, &a), before);
        assert!(source(&node).await.holders.is_empty());
    }
}

// Plan 56: a job's options follow it through a restart.

/// The handlers module's options row over this file's `Radio`: the row's own decoder
/// and `alt`'s file entry both declare `gain` (`own_default` and `alt_default` their
/// defaults), so a job of the mode runs with an option whichever handler runs.
async fn options_node(dir: &Path, own_default: &str, alt_default: &str) -> Node {
    let cfg = h::options_cfg(dir, own_default, alt_default);
    let modes = h::registry(&h::stages(None), &cfg, false);
    let ports: Vec<Arc<dyn Port>> = vec![Radio::new(RADIO)];
    Node::open_with_modes(cfg, h::stages(None), ports, Some(Arc::new(modes)))
        .await
        .unwrap()
}

/// A `job_start` of the handlers module's row, `handler` named when given, with
/// `options`, at the ADS-B band.
fn options_start(handler: Option<&str>, options: serde_json::Value) -> Op {
    let mut op = serde_json::json!({
        "op": "job_start", "kind": h::MODE, "source": RADIO,
        "center_hz": 1_090_000_000, "bandwidth_hz": 2_400_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": options,
    });
    if let Some(handler) = handler {
        op["handler"] = handler.into();
    }
    serde_json::from_value(op).expect("a job_start op")
}

/// What `op` answers, as an id.
async fn started_op(node: &Node, op: Op) -> JobId {
    match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("a job_start: {r:?}"),
    }
}

/// Plan 56: a restart runs the job's recorded default, not the row's new one. The row's
/// own `gain` default changes on disk while the job is stopped (`low` to `high`) and
/// the node rereads it, and the restarted job still runs `low`: the job's options were
/// resolved at the start, so a later default changes nothing for this job.
#[tokio::test]
async fn a_restart_runs_the_recorded_default_not_the_rown_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), "low", "low").await;
    let id = h::start(&node, None, &[]).await;
    let rec = record(&node, &id);
    assert_eq!(
        (
            rec.handler.as_deref(),
            rec.options.get("gain").and_then(|g| g.as_str()),
            rec.options_given,
        ),
        (Some(h::OWN), Some("low"), false),
        "{rec:?}"
    );
    node.job_stop(&id).await.unwrap();

    h::row_gain_becomes_on(&node, dir.path(), "high");
    match node
        .apply(Op::JobRestart {
            job: id.clone(),
            replace: vec![],
        })
        .await
    {
        Ok(OpResult::Job(j)) => assert_eq!(j, id),
        other => panic!("a restart, got {other:?}"),
    }
    until("the job runs again", Duration::from_secs(10), || {
        matches!(record(&node, &id).state, JobState::Running)
    })
    .await;
    let rec = record(&node, &id);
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
    let disk = on_disk(dir.path(), &id);
    assert_eq!(
        disk.options.get("gain").and_then(|g| g.as_str()),
        Some("low"),
        "{disk:?}"
    );
    let _ = node.job_stop(&id).await;
}

/// Plan 56: a restart runs the option the start gave, not the default the row has
/// since taken: the row's own `gain` default changes on disk while the job is stopped
/// (`low` to `high`), and the restarted job still runs the `mid` the start gave it.
#[tokio::test]
async fn a_restart_runs_a_given_option_not_the_rown_new_default() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), "low", "low").await;
    let id = started_op(
        &node,
        options_start(None, serde_json::json!({"gain": "mid"})),
    )
    .await;
    let rec = record(&node, &id);
    assert_eq!(
        (
            rec.handler.as_deref(),
            rec.options.get("gain").and_then(|g| g.as_str()),
            rec.options_given,
        ),
        (Some(h::OWN), Some("mid"), true),
        "{rec:?}"
    );
    node.job_stop(&id).await.unwrap();

    h::row_gain_becomes_on(&node, dir.path(), "high");
    match node
        .apply(Op::JobRestart {
            job: id.clone(),
            replace: vec![],
        })
        .await
    {
        Ok(OpResult::Job(j)) => assert_eq!(j, id),
        other => panic!("a restart, got {other:?}"),
    }
    until("the job runs again", Duration::from_secs(10), || {
        matches!(record(&node, &id).state, JobState::Running)
    })
    .await;
    let rec = record(&node, &id);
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
    let _ = node.job_stop(&id).await;
}

/// Plan 56: a restart of a job whose options are its own refuses when its handler is
/// gone: the options were resolved for the handler the policy chose, so another handler
/// must not run them. The job stays stopped and nothing is started.
#[tokio::test]
async fn a_restart_of_a_job_whose_options_are_its_own_refuses_without_its_handler() {
    let dir = tempfile::tempdir().unwrap();
    let node = options_node(dir.path(), "low", "high").await;
    let ranked = node
        .apply(Op::HandlerPolicySet {
            mode: Some(zeta_core::modes::ModeId(h::MODE.into())),
            order: vec![h::ALT.into()],
        })
        .await;
    assert!(ranked.is_ok(), "{ranked:?}");
    let id = started_op(
        &node,
        options_start(None, serde_json::json!({"gain": "mid"})),
    )
    .await;
    let rec = record(&node, &id);
    assert_eq!(
        (rec.handler.as_deref(), rec.options_given),
        (Some(h::ALT), true),
        "{rec:?}"
    );
    node.job_stop(&id).await.unwrap();

    // A row default changed on disk too, so the refusal cannot be confused with the
    // job taking the new default: the named handler is the one that must answer.
    h::row_gain_becomes_on(&node, dir.path(), "high");
    // The handler's program is gone for real, as a probe finds it: the fake program
    // moved, the rows read again, the handler refused by its own words.
    h::alt_program_goes_missing(&node, dir.path()).await;
    match node
        .apply(Op::JobRestart {
            job: id.clone(),
            replace: vec![],
        })
        .await
    {
        Err(OpError::Other { message }) => assert_eq!(
            message,
            format!(
                "handler {} is not ready ({}), and the job's options are its own",
                h::ALT,
                h::alt_probe_missing(dir.path())
            )
        ),
        other => panic!("a refusal, got {other:?}"),
    }
    // The job stays stopped, nothing was relaunched on the row's new default.
    let rec = record(&node, &id);
    assert_eq!(rec.state, JobState::Stopped, "{rec:?}");
    assert_eq!(
        rec.options.get("gain").and_then(|g| g.as_str()),
        Some("mid"),
        "{rec:?}"
    );
    assert!(source(&node).await.holders.is_empty());
}

// Plan 56, task 8b: a restart runs the sideband the job's record holds.

/// A `job_start` of [`h::SB_MODE`] named for the handler `sideband` names, at the
/// fixture's band: the program row whose own handler's demodulator is `ssb`.
fn sb_start(sideband: zeta_core::ops::Sideband) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": h::SB_MODE, "source": RADIO,
        "center_hz": 7_100_000, "bandwidth_hz": 6_000,
        "deviation_hz": null, "sideband": sideband, "elastic": false,
        "replace": [], "options": {}, "handler": h::SB_OWN
    }))
    .expect("a job_start op")
}

/// [`sb_start`] naming no handler: the policy chooses (the row's own now, another
/// handler once that one is gone), so a restart of the job falls back as it re-chooses.
fn sb_choosing_start(sideband: zeta_core::ops::Sideband) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": h::SB_MODE, "source": RADIO,
        "center_hz": 7_100_000, "bandwidth_hz": 6_000,
        "deviation_hz": null, "sideband": sideband, "elastic": false,
        "replace": [], "options": {}
    }))
    .expect("a job_start op")
}

/// Plan 56, task 8b: a restart of a program row's job runs the sideband the start
/// gave: the job's record holds it in its graph, and the restart re-reads it from
/// there, not from the row's `usb` default.
#[tokio::test]
async fn a_restart_runs_the_sideband_the_start_gave() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, _modes, _handlers) = h::sideband_cfg(dir.path());
    let ports: Vec<Arc<dyn Port>> = vec![Radio::new(RADIO)];
    let node = Node::open(cfg, h::stages(None), ports).await.unwrap();
    let id = started(&node, sb_start(zeta_core::ops::Sideband::Lsb)).await;
    let rec = record(&node, &id);
    assert_eq!(
        (
            rec.handler.as_deref(),
            h::ssb_params(&rec)["sideband"].as_str()
        ),
        (Some(h::SB_OWN), Some("lsb")),
        "{rec:?}"
    );
    node.job_stop(&id).await.unwrap();
    match node
        .apply(Op::JobRestart {
            job: id.clone(),
            replace: vec![],
        })
        .await
    {
        Ok(OpResult::Job(j)) => assert_eq!(j, id),
        other => panic!("a restart, got {other:?}"),
    }
    until("the job runs again", Duration::from_secs(10), || {
        matches!(record(&node, &id).state, JobState::Running)
    })
    .await;
    let rec = record(&node, &id);
    assert_eq!(
        (
            rec.handler.as_deref(),
            h::ssb_params(&rec)["sideband"].as_str(),
            on_disk(dir.path(), &id).handler.as_deref(),
            h::ssb_params(&on_disk(dir.path(), &id))["sideband"].as_str(),
        ),
        (Some(h::SB_OWN), Some("lsb"), Some(h::SB_OWN), Some("lsb")),
        "{rec:?}"
    );
    let _ = node.job_stop(&id).await;
}

/// Plan 56, task 8b review: a restart whose handler re-chooses away from `ssb` does
/// not run a second job beside an identical one. The SSB handler's program goes
/// missing for real and the rows are read again, so the restart falls back to the
/// NBFM handler file — and a running NBFM job of the same band is the restart's
/// `duplicate`, refused as the ordinary check refuses it, leaving one job.
#[tokio::test]
async fn a_restart_falling_back_from_ssbs_handler_is_a_duplicate_of_the_nbfm_job() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, _modes, _handlers) = h::sideband_cfg(dir.path());
    let radio = Radio::new(RADIO);
    let ports: Vec<Arc<dyn Port>> = vec![radio.clone()];
    let node = Node::open(cfg, h::stages(None), ports).await.unwrap();

    // The falling-back job: no handler named, so the policy chose the row's own, on
    // the lsb the start gave.
    let ssb = started(&node, sb_choosing_start(zeta_core::ops::Sideband::Lsb)).await;
    until("the ssb job runs", Duration::from_secs(10), || {
        matches!(record(&node, &ssb).state, JobState::Running)
    })
    .await;
    // The one the fallback lands beside: the NBFM handler file on the same band.
    let nbfm = started(&node, sb_handler_start(h::NBFM)).await;
    until("the nbfm job runs", Duration::from_secs(10), || {
        matches!(record(&node, &nbfm).state, JobState::Running)
    })
    .await;
    node.job_stop(&ssb).await.unwrap();
    let tuned = radio.current();

    // The SSB handler's program is gone for real, as a probe finds it: the restart
    // falls back to the NBFM handler, whose job already runs.
    h::program_goes_missing(&node, &dir.path().join("bin").join("zeta-sb-decoder")).await;
    match node
        .apply(Op::JobRestart {
            job: ssb.clone(),
            replace: vec![],
        })
        .await
    {
        Err(OpError::Duplicate { message, .. }) => assert!(
            message.contains("already runs"),
            "a duplicate refusal, got {message}"
        ),
        other => panic!("a refusal, got {other:?}"),
    }
    // The NBFM job is untouched and alone on the radio.
    assert_eq!(
        record(&node, &nbfm).state,
        JobState::Running,
        "the nbfm job still runs"
    );
    assert_eq!(
        record(&node, &ssb).state,
        JobState::Stopped,
        "the restarted job stays stopped"
    );
    assert_eq!(radio.current(), tuned, "nothing was tuned");
    let _ = node.job_stop(&nbfm).await;
}

/// A `job_start` of [`h::SB_MODE`] named for the handler file `handler` serves, at the
/// fixture's band: the NBFM handler's job, the one a fallback lands beside.
fn sb_handler_start(handler: &str) -> Op {
    serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": h::SB_MODE, "source": RADIO,
        "center_hz": 7_100_000, "bandwidth_hz": 6_000,
        "deviation_hz": null, "sideband": null, "elastic": false,
        "replace": [], "options": {}, "handler": handler
    }))
    .expect("a job_start op")
}
