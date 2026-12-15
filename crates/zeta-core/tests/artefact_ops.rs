//! `artefacts_list` and `artefacts_delete`: the files a program row's program wrote
//! under its run's output directory, kept in the node's artefact store once they
//! settled (its `decoder.artefacts` block), listed and deleted through the operation
//! set. The sweep that stores them is zeta-ext's (`external.rs`'s tests cover it);
//! here a row runs the fake `fake_artefacts` program through the real
//! `external_decode` stage, so the records the node's jobs write are read the way a
//! caller reads them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{Op, OpError, OpResult};
use zeta_core::port::Port;
use zeta_core::stage::{Backend, StageRegistry};
use zeta_core::types::{JobId, SourceId, StreamKind};
use zeta_source_file::{FileOpts, FileSource, fixtures};

/// The mode id of the artefacts row below.
const MODE: &str = "arf_decode";

/// The row's program: `fake_artefacts`, whose `--mode` argument picks what it writes.
fn program() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../zeta-ext/tests/fake_artefacts")
}

/// The row `id` running `fake_artefacts` with `args`, its `decoder.artefacts` block
/// `artefacts` (none when `null`).
fn row(id: &str, args: &[&str], artefacts: Value) -> Value {
    let mut row = json!({
        "id": id,
        "name": "arf_decode test row",
        "family": "general",
        "band": {"bandwidth_hz": 12500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "ARF",
        "protocol": id,
        "decoder": {
            "kind": "program",
            "programs": [program().display().to_string()],
            "args": args,
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48_000, "via": "stdin"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"}
        },
        "event": {"schema": {"type": "object",
            "properties": {"file": {"type": "string"}, "text": {"type": "string"}}},
            "summary": "line"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000,
            "quick": null},
        "catalogue": []
    });
    if !artefacts.is_null() {
        row["decoder"]["artefacts"] = artefacts;
    }
    row
}

/// The row the tests below start: the `plain` mode, one 64-byte `picture.png`, its
/// settle 200 ms.
fn plain_row() -> Value {
    row(
        MODE,
        &["--out", "$out_dir", "--settle-ms", "200", "plain"],
        json!({"patterns": ["*.png"], "settle_ms": 200}),
    )
}

/// The tone source `file0` (as [`jobs`]'s tests use it).
fn source(dir: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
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

/// A node on the tone source whose modes directory holds `rows` (no row when the
/// slice is empty: the plain row the artefacts tests run), running the real
/// `external_decode` stage: the node's state directory owned when `owns_state_dir`,
/// else opened read-only (a one-shot beside a `zeta serve`). With `resume` the
/// records on disk are resumed at the open, as a `zeta serve` restart does.
async fn arf_node(dir: &Path, rows: &[Value], owns_state_dir: bool, resume: bool) -> Node {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let rows: Vec<Value> = match rows.is_empty() {
        true => vec![plain_row()],
        false => rows.to_vec(),
    };
    for r in &rows {
        std::fs::write(
            modes.join(format!("{}.json", r["id"].as_str().unwrap())),
            r.to_string(),
        )
        .unwrap();
    }
    let (src, port) = source(dir);
    let run_dir = match owns_state_dir {
        // The one-shot beside a serve leaves the state directory as it found it: no
        // run directory of its own is prepared (it starts no program job).
        true => {
            let run = dir.join("state").join("run");
            zeta_ext::prepare_run_dir(&run).unwrap();
            Some(run)
        }
        false => None,
    };
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    let external = zeta_ext::ExternalDecodeStage::deferred(handle.clone());
    stages.register(Arc::new(match run_dir {
        Some(run) => external.with_run_dir(run),
        None => external,
    }));
    let cfg = NodeConfig {
        modes_dir: Some(modes),
        resume,
        owns_state_dir,
        ..base_cfg(dir)
    };
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();
    node
}

/// A node config over `dir`'s `state` directory: one second of ring, the CPU backend.
fn base_cfg(dir: &Path) -> NodeConfig {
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

/// A `job_start` of [`MODE`] on the tone source at 100 MHz, 12.5 kHz wide, with
/// `handler` and `needs`.
fn start_op(handler: Option<&str>, needs: &[StreamKind]) -> Op {
    let mut op = json!({
        "op": "job_start", "kind": MODE, "source": "file0",
        "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
    });
    if let Some(h) = handler {
        op["handler"] = h.into();
    }
    if !needs.is_empty() {
        op["needs"] = serde_json::to_value(needs).unwrap();
    }
    serde_json::from_value(op).expect("a job_start op")
}

/// The job `start_op` starts, failing the test with the refusal's words when it does
/// not.
async fn start(node: &Node, handler: Option<&str>, needs: &[StreamKind]) -> JobId {
    match node.apply(start_op(handler, needs)).await {
        Ok(OpResult::Job(id)) => id,
        Err(e) => panic!("{MODE} start: {e}"),
        r => panic!("{MODE} start: {r:?}"),
    }
}

/// Wait until the node's artefact store holds `n` records.
async fn until_stored(node: &Node, n: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while node.artefacts().list().len() != n {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {n} artefacts; the store holds {:?}",
            node.artefacts().list()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn artefacts_are_listed_with_their_job_mode_and_handler_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let node = arf_node(dir.path(), &[], true, false).await;
    let job = start(&node, None, &[StreamKind::Artefact]).await;
    until_stored(&node, 1).await;
    let Ok(OpResult::Artefacts(listed)) = node.apply(Op::ArtefactsList {}).await else {
        panic!("artefacts_list");
    };
    assert_eq!(listed.len(), 1, "{listed:?}");
    let rec = &listed[0];
    assert_eq!(rec.file, "picture.png");
    assert_eq!(rec.bytes, 64);
    assert_eq!(rec.media_type, "image/png");
    assert_eq!(rec.mode.as_deref(), Some(MODE));
    assert_eq!(rec.handler.as_deref(), Some("fake_artefacts"));
    assert_eq!(rec.job, job);
    assert_eq!(rec.access, None, "the row is not restricted");
    assert!(rec.path.is_file(), "the stored file is gone");
    let id = rec.id.clone();
    let path = rec.path.clone();
    let _ = node.job_stop(&job).await;

    // Deleting by id removes the record and its file.
    node.apply(Op::ArtefactsDelete {
        artefact: id.clone(),
    })
    .await
    .unwrap();
    let Ok(OpResult::Artefacts(after)) = node.apply(Op::ArtefactsList {}).await else {
        panic!("artefacts_list");
    };
    assert!(after.is_empty(), "{after:?}");
    assert!(!path.exists(), "the artefact's file is kept");

    // An unknown id is `unknown`, naming the field and the ids the store holds.
    let e = node
        .apply(Op::ArtefactsDelete {
            artefact: "nope".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        e,
        OpError::Unknown {
            field: "artefact".into(),
            value: "nope".into(),
            known: vec![],
        }
    );
}

/// A start that needs an artefact is refused when no handler of the mode stores any:
/// passed over and named (`outputs no artefact`), a named handler without one the
/// same.
#[tokio::test]
async fn a_start_needing_an_artefact_without_a_handler_that_stores_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // The same row, its `decoder.artefacts` block taken out.
    let no_artefacts = row(
        MODE,
        &["--out", "$out_dir", "--settle-ms", "200", "plain"],
        Value::Null,
    );
    let node = arf_node(dir.path(), &[no_artefacts], true, false).await;
    let e = node
        .apply(start_op(None, &[StreamKind::Artefact]))
        .await
        .unwrap_err();
    assert_eq!(
        e,
        OpError::NoHandler {
            mode: MODE.into(),
            passed: vec![zeta_core::modes::policy::Passed {
                id: "fake_artefacts".into(),
                why: "outputs no artefact".into(),
            }],
        }
    );
    let e = node
        .apply(start_op(Some("fake_artefacts"), &[StreamKind::Artefact]))
        .await
        .unwrap_err();
    assert_eq!(
        e,
        OpError::Other {
            message: format!("{MODE}: handler fake_artefacts outputs no artefact"),
        }
    );
    assert!(node.job_list().is_empty(), "nothing started");
}

/// A one-shot command against a served state directory lists the artefacts a served
/// node stored, and cannot delete them.
#[tokio::test]
async fn a_read_only_node_lists_and_cannot_delete() {
    let dir = tempfile::tempdir().unwrap();
    let node = arf_node(dir.path(), &[], true, false).await;
    let job = start(&node, None, &[]).await;
    until_stored(&node, 1).await;
    let Ok(OpResult::Artefacts(listed)) = node.apply(Op::ArtefactsList {}).await else {
        panic!("artefacts_list");
    };
    let id = listed[0].id.clone();
    let _ = node.job_stop(&job).await;
    drop(node);

    // The same state, opened read-only: what was stored is listed, and a delete is
    // refused.
    let one_shot = arf_node(dir.path(), &[], false, false).await;
    let Ok(OpResult::Artefacts(listed)) = one_shot.apply(Op::ArtefactsList {}).await else {
        panic!("artefacts_list");
    };
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].id, id);
    let e = one_shot
        .apply(Op::ArtefactsDelete { artefact: id })
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("read-only"),
        "a read-only refusal: {e}"
    );
}

/// A row's `decoder.ends` (plan 56 task 25): a program that ends its own run exits 0
/// with its input still open, and that exit is the run's normal end, not a failure —
/// the job's record reads `stopped` with the run's end noted in its context, the file
/// it wrote is stored by its last sweep, and its source's lease is gone. The program
/// is `fake_artefacts`'s `end` mode: it writes `a/one.png`, sleeps a second and exits
/// 0 without ever reading its input.
#[tokio::test]
async fn an_ends_row_exiting_0_with_its_input_open_stops_its_job() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = row(
        MODE,
        &["--out", "$out_dir", "--settle-ms", "200", "end"],
        json!({"patterns": ["a/*.png"], "settle_ms": 200, "when": "exit"}),
    );
    r["decoder"]["ends"] = true.into();
    let node = arf_node(dir.path(), &[r], true, false).await;
    let job = start(&node, None, &[StreamKind::Artefact]).await;

    // The run ends by itself: its record stops, the run's end noted in its context.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while node
        .job_list()
        .into_iter()
        .find(|j| j.id == job)
        .map(|j| j.state)
        != Some(zeta_core::job::JobState::Stopped)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job did not stop by itself: {:?}",
            node.job_list().into_iter().find(|j| j.id == job)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node.job_context(&job).unwrap()["ended"],
        "the program finished",
        "{:?}",
        node.job_context(&job)
    );
    // Its file is stored, and its source's lease is gone.
    until_stored(&node, 1).await;
    let Ok(OpResult::Artefacts(listed)) = node.apply(Op::ArtefactsList {}).await else {
        panic!("artefacts_list");
    };
    assert_eq!(listed[0].file, "a/one.png", "{listed:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Ok(OpResult::Sources(listed)) = node.apply(Op::SourceList {}).await else {
            panic!("source_list");
        };
        if listed[0].holders.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the lease outlived the run: {listed:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The same row without `ends` (plan 56 task 25): a program that exits 0 with its
/// input still open fails its job, as it always has.
#[tokio::test]
async fn a_row_without_ends_exiting_0_with_its_input_open_fails_its_job() {
    let dir = tempfile::tempdir().unwrap();
    let r = row(
        MODE,
        &["--out", "$out_dir", "--settle-ms", "200", "end"],
        json!({"patterns": ["a/*.png"], "settle_ms": 200, "when": "exit"}),
    );
    let node = arf_node(dir.path(), &[r], true, false).await;
    let job = start(&node, None, &[StreamKind::Artefact]).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !matches!(
        node.job_list()
            .into_iter()
            .find(|j| j.id == job)
            .map(|j| j.state.clone()),
        Some(zeta_core::job::JobState::Failed { .. })
    ) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job did not fail: {:?}",
            node.job_list().into_iter().find(|j| j.id == job)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The ends row the tests below run: `fake_artefacts` in its `mode` (`end`: it
/// writes `a/one.png`, sleeps a second and exits 0 without ever reading its input;
/// `endhold` the same, held: it reads a second, stops reading for eight — the feed
/// counts what it drops — then exits), a program that ends its own run
/// (`decoder.ends`, plan 56 task 25).
fn ends_row(mode: &str) -> Value {
    let mut r = row(
        MODE,
        &["--out", "$out_dir", "--settle-ms", "200", mode],
        json!({"patterns": ["a/*.png"], "settle_ms": 200, "when": "exit"}),
    );
    r["decoder"]["ends"] = true.into();
    r
}

/// Wait until the job's record reads `stopped`, its run's end noted in its context.
async fn until_ended(node: &Node, job: &JobId, within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    while node
        .job_list()
        .iter()
        .find(|j| j.id == *job)
        .map(|j| j.state.clone())
        != Some(zeta_core::job::JobState::Stopped)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job did not stop by itself: {:?}",
            node.job_list().into_iter().find(|j| j.id == *job)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node.job_context(job).unwrap()["ended"],
        "the program finished",
        "{:?}",
        node.job_context(job)
    );
}

/// The held end (plan 56 task 25's `endhold` mode): a program that reads its input
/// for a second, stops reading for eight, then exits 0 by itself with its input
/// still open, ends its job the same way — its record stops, not fails, and the
/// tail notes it ended. The count of what the feed dropped behind such a program is
/// a stage-level behaviour, covered in `zeta-ext`'s tests
/// (`a_program_with_ends_that_stops_reading_ends_counting_the_input_it_dropped`,
/// which forces its feed to lag): here the node's flood feed never falls a channel
/// behind its consumer, so no count can be asserted at the node.
#[tokio::test]
async fn an_ends_row_that_holds_before_its_exit_stops_its_run() {
    let dir = tempfile::tempdir().unwrap();
    let node = arf_node(dir.path(), &[ends_row("endhold")], true, false).await;
    let job = start(&node, None, &[StreamKind::Artefact]).await;
    until_ended(&node, &job, Duration::from_secs(25)).await;
}

/// A record its program ended (plan 56 task 25): a node reopened on the same state
/// resumes it into nothing — the record reads stopped, its end note kept, and no
/// lease or stream of the job is held — so a program that finished is never run
/// again. The reopen resumes records, as a `zeta serve` restart does.
#[tokio::test]
async fn an_ends_record_stays_stopped_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let node = arf_node(dir.path(), &[ends_row("end")], true, false).await;
        let job = start(&node, None, &[StreamKind::Artefact]).await;
        until_ended(&node, &job, Duration::from_secs(10)).await;
        job
    };
    let node = arf_node(dir.path(), &[ends_row("end")], true, true).await;
    assert_eq!(
        node.job_list()
            .iter()
            .find(|j| j.id == id)
            .map(|j| j.state.clone()),
        Some(zeta_core::job::JobState::Stopped),
        "the ended record was resumed: {:?}",
        node.job_list()
    );
    assert_eq!(
        node.job_context(&id).unwrap()["ended"],
        "the program finished",
        "{:?}",
        node.job_context(&id)
    );
    assert!(
        node.lease_holders(&SourceId("file0".into())).is_empty(),
        "the lease outlived the run: {:?}",
        node.lease_holders(&SourceId("file0".into()))
    );
    assert!(
        node.bus()
            .list()
            .iter()
            .all(|s| s.provenance.job.as_ref() != Some(&id)),
        "a stream of the ended job: {:?}",
        node.bus().list()
    );
}

/// A record its program ended is not one a source's fault recovers: the heal
/// relaunches the jobs the fault failed — the watcher job below, still running its
/// plain program — and the ended record reads stopped, its end note kept, with no
/// lease and no stream of it. (Plan 56 task 25.)
#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn an_ends_record_is_not_recovered_after_a_source_fault() {
    use zeta_core::test_fixtures::FaultablePort;

    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join(format!("{MODE}.json")),
        ends_row("end").to_string(),
    )
    .unwrap();
    let watcher = row(
        "arf_watcher",
        &["--out", "$out_dir", "--settle-ms", "200", "plain"],
        json!({"patterns": ["*.png"], "settle_ms": 200}),
    );
    std::fs::write(modes.join("arf_watcher.json"), watcher.to_string()).unwrap();
    let run = dir.path().join("state").join("run");
    zeta_ext::prepare_run_dir(&run).unwrap();
    let (src, port) = source(dir.path());
    let faultable = FaultablePort::new(port);
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(
        zeta_ext::ExternalDecodeStage::deferred(handle.clone()).with_run_dir(run),
    ));
    let cfg = NodeConfig {
        modes_dir: Some(modes),
        owns_state_dir: true,
        ..base_cfg(dir.path())
    };
    let node = Node::open_with_handle(cfg, stages, vec![faultable.clone()], handle)
        .await
        .unwrap();
    src.start();

    // The ends job runs to its own end while the watcher keeps running.
    let ended = start(&node, None, &[StreamKind::Artefact]).await;
    until_ended(&node, &ended, Duration::from_secs(10)).await;
    let op = serde_json::json!({
        "op": "job_start", "kind": "arf_watcher", "source": "file0",
        "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
    });
    let Ok(OpResult::Job(watcher)) = node.apply(serde_json::from_value(op).unwrap()).await else {
        panic!("the watcher started: {:?}", node.job_list());
    };

    // The source faults: the watcher fails, the ended record is not touched.
    faultable.set_fault(Some("no samples for 1000 ms (device unplugged?)".into()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while node
        .job_list()
        .iter()
        .find(|j| j.id == watcher)
        .map(|j| j.state.clone())
        == Some(zeta_core::job::JobState::Running)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the watcher did not fail: {:?}",
            node.job_list()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node.job_list()
            .iter()
            .find(|j| j.id == ended)
            .map(|j| j.state.clone()),
        Some(zeta_core::job::JobState::Stopped),
        "the fault touched the ended record: {:?}",
        node.job_list()
    );

    // The source returns: the watcher is relaunched, the ended record is not.
    faultable.heal();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while node
        .job_list()
        .iter()
        .find(|j| j.id == watcher)
        .map(|j| j.state.clone())
        != Some(zeta_core::job::JobState::Running)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the watcher was not relaunched: {:?}",
            node.job_list()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        node.job_list()
            .iter()
            .find(|j| j.id == ended)
            .map(|j| j.state.clone()),
        Some(zeta_core::job::JobState::Stopped),
        "the ended record was recovered: {:?}",
        node.job_list()
    );
    assert_eq!(
        node.job_context(&ended).unwrap()["ended"],
        "the program finished",
        "{:?}",
        node.job_context(&ended)
    );
    let _ = node.job_stop(&watcher).await;
    assert!(
        node.bus()
            .list()
            .iter()
            .all(|s| s.provenance.job.as_ref() != Some(&ended)),
        "a stream of the ended job: {:?}",
        node.bus().list()
    );
}

/// Plan 56, task 29: the two SatDump rows on copies of their shipped `modes/*.json`,
/// their program replaced by `fake_artefacts`' SatDump-shaped modes. A program that
/// ends its own run (`ends`) stops the job normally, its products stored under their
/// paths, its source's lease released, and a restart resumes the record without
/// running it again — the row's blocks, not a stand-in's.
mod weather_picture_rows {
    use super::*;

    /// A capture 288 kHz wide with a tone at 100 MHz, for a row whose band is wider
    /// than the tone fixture's 48 kHz capture.
    fn wide_source(dir: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
        const RATE: u64 = 288_000;
        let meta = dir.join("wide.sigmf-meta");
        let data = dir.join("wide.sigmf-data");
        let mut bytes = Vec::with_capacity(RATE as usize * 8);
        for n in 0..RATE as usize {
            let phase = 2.0 * std::f64::consts::PI * 1000.0 * n as f64 / RATE as f64;
            bytes.extend_from_slice(&((0.5 * phase.cos()) as f32).to_le_bytes());
            bytes.extend_from_slice(&((0.5 * phase.sin()) as f32).to_le_bytes());
        }
        std::fs::write(&data, bytes).unwrap();
        std::fs::write(
            &meta,
            r#"{"global":{"core:datatype":"cf32_le","core:sample_rate":288000,"core:version":"1.0.0"},
"captures":[{"core:sample_start":0,"core:frequency":100000000}],"annotations":[]}"#,
        )
        .unwrap();
        let src = Arc::new(
            FileSource::open(
                SourceId("file0".into()),
                &meta,
                FileOpts {
                    realtime: false,
                    block_samples: 4800,
                    repeat: true,
                    tune_range: None,
                },
            )
            .unwrap(),
        );
        (src.clone(), src)
    }

    /// A node on [`wide_source`] whose modes directory holds `rows`, running the real
    /// `external_decode` stage, as [`arf_node`] builds one.
    async fn picture_node(dir: &Path, rows: &[Value], resume: bool) -> Node {
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        for r in rows {
            std::fs::write(
                modes.join(format!("{}.json", r["id"].as_str().unwrap())),
                r.to_string(),
            )
            .unwrap();
        }
        let (src, port) = wide_source(dir);
        let run = dir.join("state").join("run");
        zeta_ext::prepare_run_dir(&run).unwrap();
        let handle = zeta_ext::ModesHandle::default();
        let mut stages = StageRegistry::new();
        zeta_dsp::register_all(&mut stages);
        stages.register(Arc::new(
            zeta_ext::ExternalDecodeStage::deferred(handle.clone()).with_run_dir(run),
        ));
        let cfg = NodeConfig {
            modes_dir: Some(modes),
            resume,
            owns_state_dir: true,
            ..base_cfg(dir)
        };
        let node = Node::open_with_handle(cfg, stages, vec![port], handle)
            .await
            .unwrap();
        src.start();
        node
    }

    /// The shipped row `id` running `fake_artefacts` in `mode`, the row's `artefacts`
    /// (its patterns included) and `ends` kept; its SatDump-only blocks dropped.
    fn shipped(id: &str, mode: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../modes")
            .join(format!("{id}.json"));
        let mut r: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        r["decoder"]["programs"] = json!([program().display().to_string()]);
        r["decoder"]["args"] = json!(["--out", "$out_dir", "--settle-ms", "200", mode]);
        let d = r["decoder"].as_object_mut().unwrap();
        for k in ["version", "launch", "files", "options", "status"] {
            d.remove(k);
        }
        r
    }

    /// A `job_start` of `kind` on the tone source at 100 MHz, `band_width_hz` wide.
    fn start_kind(kind: &str, band_width_hz: u64) -> Op {
        let op = json!({
            "op": "job_start", "kind": kind, "source": "file0",
            "center_hz": 100_000_000, "bandwidth_hz": band_width_hz,
            "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        });
        serde_json::from_value(op).expect("a job_start op")
    }

    /// The files a row's fake writes, by their record's `file`.
    fn stored(node: &Node) -> Vec<String> {
        node.artefacts()
            .list()
            .iter()
            .map(|r| r.file.clone())
            .collect()
    }

    /// One row's run: the job ends by itself, its record `stopped` with the end noted,
    /// its files stored under their paths, its lease gone; a reopen of the same state
    /// keeps it stopped and notes its end again.
    async fn ends_stores_and_stays_stopped(id: &str, mode: &str, want: &[&str]) {
        let dir = tempfile::tempdir().unwrap();
        let row = shipped(id, mode);
        let width = row["band"]["bandwidth_hz"].as_u64().unwrap();
        let job = {
            let node = picture_node(dir.path(), std::slice::from_ref(&row), false).await;
            let Ok(OpResult::Job(job)) = node.apply(start_kind(id, width)).await else {
                panic!("{id} start");
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
            while node
                .job_list()
                .iter()
                .find(|j| j.id == job)
                .map(|j| j.state.clone())
                != Some(zeta_core::job::JobState::Stopped)
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{id}: the job did not stop by itself: {:?}",
                    node.job_list().into_iter().find(|j| j.id == job)
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(
                node.job_context(&job).unwrap()["ended"],
                "the program finished",
                "{:?}",
                node.job_context(&job)
            );
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let got = stored(&node);
                if want.iter().all(|w| got.iter().any(|g| g == w)) {
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{id}: the files are not stored: {got:?}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(
                node.lease_holders(&SourceId("file0".into())).is_empty(),
                "{id}: the lease outlived the run: {:?}",
                node.lease_holders(&SourceId("file0".into()))
            );
            job
        };
        let node = picture_node(dir.path(), std::slice::from_ref(&row), true).await;
        assert_eq!(
            node.job_list()
                .iter()
                .find(|j| j.id == job)
                .map(|j| j.state.clone()),
            Some(zeta_core::job::JobState::Stopped),
            "{id}: the ended record was resumed: {:?}",
            node.job_list()
        );
        assert_eq!(
            node.job_context(&job).unwrap()["ended"],
            "the program finished"
        );
        assert!(
            node.lease_holders(&SourceId("file0".into())).is_empty(),
            "{id}: a lease after the reopen"
        );
    }

    #[tokio::test]
    async fn an_lrpt_row_that_ends_stores_its_products_and_stays_stopped() {
        ends_stores_and_stays_stopped(
            "lrpt_decode",
            "satdump-end",
            &["MSU-MR/MSU-MR-1.png", "dataset.json"],
        )
        .await;
    }

    #[tokio::test]
    async fn an_apt_row_that_ends_stores_its_products_and_stays_stopped() {
        ends_stores_and_stays_stopped(
            "apt_decode",
            "satdump-apt-end",
            &["APT-A.png", "product.cbor", "dataset.json"],
        )
        .await;
    }
}
