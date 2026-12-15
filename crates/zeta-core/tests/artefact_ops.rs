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

/// A node on the tone source whose modes directory holds `row` (the row of the
/// artefacts tests when `None`), running the real `external_decode` stage: the
/// node's state directory owned when `owns_state_dir`, else opened read-only (a
/// one-shot beside a `zeta serve`).
async fn arf_node(dir: &Path, row: Option<Value>, owns_state_dir: bool) -> Node {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join(format!("{MODE}.json")),
        row.unwrap_or_else(plain_row).to_string(),
    )
    .unwrap();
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
        resume: false,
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
    let node = arf_node(dir.path(), None, true).await;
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
    let node = arf_node(dir.path(), Some(no_artefacts), true).await;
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
    let node = arf_node(dir.path(), None, true).await;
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
    let one_shot = arf_node(dir.path(), None, false).await;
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
    let node = arf_node(dir.path(), Some(r), true).await;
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
    let node = arf_node(dir.path(), Some(r), true).await;
    let job = start(&node, None, &[StreamKind::Artefact]).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !matches!(
        node.job_list()
            .into_iter()
            .find(|j| j.id == job)
            .map(|j| j.state),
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
