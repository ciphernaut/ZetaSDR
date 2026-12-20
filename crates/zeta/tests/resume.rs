//! Resume on the real chain: a built-in graph persisted for one capture rate is
//! re-expanded for the rate the source actually runs at; a `job_graph_put` graph is not,
//! unless the put changed only a demodulator's carried params.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use zeta_core::graph::{Edge, Graph, Node as GraphNode, NodeId};
use zeta_core::job::{JOB_RECORD_FORMAT, JobRecord, JobState};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{JobKind, Op, OpResult};
use zeta_core::port::{Port, Tuning};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{Hz, JobId, SourceId, StreamKind, Timestamp};
use zeta_source_file::{FileOpts, FileSource};

const CENTER_HZ: u64 = 104_700_000;
/// Narrow enough for a 160 kHz channel at 480 000 Hz (a divisor of it) that does not
/// divide 240 000 Hz.
const BANDWIDTH_HZ: u64 = 160_000;

fn registry() -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(PassthroughStage::new()));
    zeta_dsp::register_all(&mut r);
    r
}

/// The mode rows a node with [`registry`] loads.
fn modes() -> zeta_core::modes::ModeRegistry {
    zeta_core::modes::ModeRegistry::load(&registry(), None)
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

/// A looping, real-time file source `speech` of a 1 kHz tone, wideband FM at `rate_hz`.
fn wfm_port(dir: &Path, rate_hz: u32) -> (Arc<FileSource>, Arc<dyn Port>) {
    let audio = zeta_dsp::fixtures::tone(48_000, 48_000, 1_000.0, 0.5);
    let iq = zeta_dsp::fixtures::wfm_modulate(&audio, 48_000, rate_hz, 75_000.0, 0.0, true);
    let meta =
        zeta_dsp::fixtures::write_fixture(dir, &format!("wfm{rate_hz}"), &iq, rate_hz, CENTER_HZ);
    let opts = FileOpts {
        realtime: true,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("speech".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
}

fn tuning() -> Tuning {
    Tuning {
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(BANDWIDTH_HZ),
    }
}

fn on_disk(dir: &Path, id: &JobId) -> JobRecord {
    let p = dir
        .join("state")
        .join("jobs")
        .join(format!("{}.json", id.0));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn record(node: &Node, id: &JobId) -> JobRecord {
    node.job_list()
        .into_iter()
        .find(|r| &r.id == id)
        .expect("job listed")
}

fn nbfm(graph: &Graph) -> serde_json::Value {
    graph
        .nodes
        .iter()
        .find(|n| n.kind == "nbfm_demod")
        .unwrap()
        .params
        .clone()
}

/// Start a `kind` job on `speech` at [`tuning`].
async fn start(node: &Node, kind: JobKind) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind,
        source: SourceId("speech".into()),
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(BANDWIDTH_HZ),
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
    match node.apply(op).await.unwrap() {
        OpResult::Job(id) => id,
        r => panic!("job_start: {r:?}"),
    }
}

fn out_rate(graph: &Graph) -> u64 {
    let ch = graph.nodes.iter().find(|n| n.kind == "channel").unwrap();
    ch.params["out_rate_hz"].as_u64().unwrap()
}

#[tokio::test]
async fn resume_reexpands_a_builtin_graph_for_the_actual_rate() {
    let dir = tempfile::tempdir().unwrap();
    let source = SourceId("speech".into());
    let graph = JobKind::WfmDemod
        .expand(&source, tuning(), Hz(480_000), None, None, None, &modes())
        .unwrap();
    assert_eq!(out_rate(&graph), 160_000);
    assert_ne!(
        240_000 % out_rate(&graph),
        0,
        "the stored graph cannot run at 240 kHz"
    );
    let rec = JobRecord {
        format: JOB_RECORD_FORMAT,
        id: JobId::new(),
        kind: "wfm_demod".into(),
        graph,
        source,
        tuning: tuning(),
        state: JobState::Running,
        context: serde_json::json!({}),
        created_ns: Timestamp(1),
        input: None,
        capture_rate_hz: Some(480_000),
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
        jobs.join(format!("{}.json", rec.id.0)),
        serde_json::to_vec(&rec).unwrap(),
    )
    .unwrap();

    let (src, port) = wfm_port(dir.path(), 240_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // Long enough for the channel stage to have seen blocks: a graph it cannot run fails.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(record(&node, &rec.id).state, JobState::Running);
    let disk = on_disk(dir.path(), &rec.id);
    assert_eq!(disk.capture_rate_hz, Some(240_000));
    assert_eq!(240_000 % out_rate(&disk.graph), 0, "{:?}", disk.graph);
    assert_eq!(disk.graph, record(&node, &rec.id).graph);
    // The demodulator keeps its parameters.
    let demod = |g: &Graph| {
        g.nodes
            .iter()
            .find(|n| n.kind == "wfm_demod")
            .unwrap()
            .params
            .clone()
    };
    assert_eq!(demod(&disk.graph), demod(&rec.graph));
}

/// A record written before `capture_rate_hz` existed (an upgrade) carries no rate, but its
/// graph was still expanded by the node: it is re-expanded for the actual rate, not failed.
#[tokio::test]
async fn resume_reexpands_a_record_written_before_the_rate_was_kept() {
    let dir = tempfile::tempdir().unwrap();
    let source = SourceId("speech".into());
    let graph = JobKind::WfmDemod
        .expand(&source, tuning(), Hz(480_000), None, None, None, &modes())
        .unwrap();
    assert_ne!(240_000 % out_rate(&graph), 0);
    let id = JobId::new();
    let legacy = serde_json::json!({
        "format": 1,
        "id": id.0,
        "kind": "wfm_demod",
        "graph": graph,
        "source": source,
        "tuning": tuning(),
        "state": {"status": "running"},
        "context": {},
        "created_ns": 1,
        "input": null
    });
    let jobs = dir.path().join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(
        jobs.join(format!("{}.json", id.0)),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();

    let (src, port) = wfm_port(dir.path(), 240_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(record(&node, &id).state, JobState::Running);
    let disk = on_disk(dir.path(), &id);
    assert_eq!(disk.capture_rate_hz, Some(240_000));
    assert_eq!(240_000 % out_rate(&disk.graph), 0, "{:?}", disk.graph);
}

/// A `graph_put` that changes the topology (a node added) is the operator's graph: it is
/// launched as stored, never re-expanded.
#[tokio::test]
async fn graph_put_that_changes_the_topology_is_an_operator_graph() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let (src, port) = wfm_port(dir.path(), 240_000);
        let node = Node::open(cfg(dir.path()), registry(), vec![port])
            .await
            .unwrap();
        src.start();
        let id = start(&node, JobKind::WfmDemod).await;
        assert_eq!(on_disk(dir.path(), &id).capture_rate_hz, Some(240_000));
        let mut graph = record(&node, &id).graph;
        let demod = graph
            .nodes
            .iter()
            .find(|n| n.kind == "wfm_demod")
            .unwrap()
            .id
            .clone();
        let tap = NodeId::new();
        graph.nodes.push(GraphNode {
            id: tap.clone(),
            kind: "passthrough".into(),
            params: serde_json::json!({"kind": "audio"}),
        });
        graph.edges.push(Edge {
            from: demod,
            to: tap,
            kind: StreamKind::Audio,
        });
        node.apply(Op::GraphPut {
            job: id.clone(),
            graph,
        })
        .await
        .unwrap();
        assert_eq!(on_disk(dir.path(), &id).capture_rate_hz, None);
        assert!(on_disk(dir.path(), &id).operator_graph);
        id
    };
    let put = on_disk(dir.path(), &id);
    assert_eq!(put.state, JobState::Running);

    let (src, port) = wfm_port(dir.path(), 480_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let disk = on_disk(dir.path(), &id);
    assert_eq!(disk.graph, put.graph, "launched as stored");
    assert_eq!(disk.capture_rate_hz, None);
    assert_eq!(record(&node, &id).graph, put.graph);
}

/// A `graph_put` that changes only a demodulator's carried params (here `squelch_db`) keeps
/// the job the node's: a resume at another capture rate re-expands it, carrying the value.
#[tokio::test]
async fn graph_put_of_only_the_squelch_keeps_the_graph_reexpandable() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let (src, port) = wfm_port(dir.path(), 480_000);
        let node = Node::open(cfg(dir.path()), registry(), vec![port])
            .await
            .unwrap();
        src.start();
        let id = start(&node, JobKind::FmDemod).await;
        let mut graph = record(&node, &id).graph;
        assert_eq!(out_rate(&graph), 160_000);
        for n in graph.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
            n.params["squelch_db"] = serde_json::json!(-50);
        }
        node.apply(Op::GraphPut {
            job: id.clone(),
            graph,
        })
        .await
        .unwrap();
        let disk = on_disk(dir.path(), &id);
        assert!(!disk.operator_graph);
        assert_eq!(disk.capture_rate_hz, Some(480_000));
        assert_eq!(nbfm(&disk.graph)["squelch_db"], -50);
        id
    };

    let (src, port) = wfm_port(dir.path(), 240_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    // Long enough for the channel stage to have seen blocks: a graph it cannot run fails.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(record(&node, &id).state, JobState::Running);
    let disk = on_disk(dir.path(), &id);
    assert!(!disk.operator_graph);
    assert_eq!(disk.capture_rate_hz, Some(240_000));
    assert_eq!(240_000 % out_rate(&disk.graph), 0, "{:?}", disk.graph);
    assert_eq!(nbfm(&disk.graph)["squelch_db"], -50);
    assert_eq!(nbfm(&disk.graph)["squelch"], true);
}

/// Records written before the squelch: their demodulator nodes carry no `squelch` param.
/// On resume an `aprs_decode` graph (its demodulator feeds the decoder) gets `squelch:
/// false` and so one event stream; an `fm_demod` graph gets `squelch: true` and `squelch_db:
/// null`, both persisted and shown in the record (`graph_get`).
#[tokio::test]
async fn resume_fills_in_the_squelch_params_of_a_pre_squelch_record() {
    let dir = tempfile::tempdir().unwrap();
    let source = SourceId("speech".into());
    let narrow = Tuning {
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(12_500),
    };
    let jobs = dir.path().join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    let mut ids = Vec::new();
    for kind in [JobKind::AprsDecode, JobKind::FmDemod] {
        let mut graph = kind
            .expand(&source, narrow, Hz(240_000), None, None, None, &modes())
            .unwrap();
        for n in graph.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
            let p = n.params.as_object_mut().unwrap();
            p.remove("squelch");
            p.remove("squelch_db");
        }
        let rec = JobRecord {
            format: JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: kind.name().into(),
            graph,
            source: source.clone(),
            tuning: narrow,
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: Timestamp(1),
            input: None,
            // The rate the source runs at: no re-expansion, the stored graph runs as is.
            capture_rate_hz: Some(240_000),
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
        std::fs::write(
            jobs.join(format!("{}.json", rec.id.0)),
            serde_json::to_vec(&rec).unwrap(),
        )
        .unwrap();
        ids.push(rec.id);
    }
    let (src, port) = wfm_port(dir.path(), 240_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let nbfm = |g: &Graph| {
        g.nodes
            .iter()
            .find(|n| n.kind == "nbfm_demod")
            .unwrap()
            .params
            .clone()
    };
    let events = |id: &JobId| {
        node.bus()
            .list()
            .into_iter()
            .filter(|s| {
                s.kind == zeta_core::types::StreamKind::Event
                    && s.provenance.job.as_ref() == Some(id)
            })
            .count()
    };
    let (aprs, fm) = (&ids[0], &ids[1]);
    for id in [aprs, fm] {
        assert_eq!(record(&node, id).state, JobState::Running, "{id:?}");
    }
    let p = nbfm(&on_disk(dir.path(), aprs).graph);
    assert_eq!(p["squelch"], false, "{p}");
    assert!(p.get("squelch_db").is_some_and(|v| v.is_null()), "{p}");
    assert_eq!(nbfm(&record(&node, aprs).graph), p);
    assert_eq!(
        events(aprs),
        1,
        "aprs_decode: the decoder's event stream only"
    );
    let p = nbfm(&on_disk(dir.path(), fm).graph);
    assert_eq!(p["squelch"], true, "{p}");
    assert!(p.get("squelch_db").is_some_and(|v| v.is_null()), "{p}");
    assert_eq!(nbfm(&record(&node, fm).graph), p);
    assert_eq!(events(fm), 1, "fm_demod: its squelch events");
    // `graph_put` of a graph without the params fills them in the same way.
    let mut g = record(&node, aprs).graph;
    for n in g.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
        n.params.as_object_mut().unwrap().remove("squelch");
    }
    node.apply(Op::GraphPut {
        job: aprs.clone(),
        graph: g,
    })
    .await
    .unwrap();
    assert_eq!(nbfm(&on_disk(dir.path(), aprs).graph)["squelch"], false);
}

/// ch20 of the AU UHF CB plan, where the [`cb_port`] capture is centred.
const CB_CENTER_HZ: u64 = 476_900_000;
/// ch59, the CB channel the guard tests listen on.
const CH59_HZ: u64 = 476_887_500;

/// A looping, real-time file source `speech` centred on ch20 at `rate_hz`: an FM tone on ch20.
fn cb_port(dir: &Path, rate_hz: u32) -> (Arc<FileSource>, Arc<dyn Port>) {
    let audio = zeta_dsp::fixtures::tone(48_000, 48_000, 1_000.0, 0.5);
    let iq = zeta_dsp::fixtures::nbfm_modulate(&audio, 48_000, rate_hz, 5_000.0, 0.0);
    let meta =
        zeta_dsp::fixtures::write_fixture(dir, &format!("cb{rate_hz}"), &iq, rate_hz, CB_CENTER_HZ);
    let opts = FileOpts {
        realtime: true,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("speech".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
}

/// A CB `fm_demod` recorded before the adjacent-channel guard gains it when resumed at
/// another rate; a `graph_put` that turns it off (`guard_hz: null`) keeps the job the
/// node's, and the `null` survives the next resume.
#[tokio::test]
async fn a_resumed_cb_job_gains_the_guard_and_keeps_it_off_once_put_off() {
    let dir = tempfile::tempdir().unwrap();
    let id = write_plan12_ch59(dir.path(), 480_000);
    let channel = |g: &Graph| {
        g.nodes
            .iter()
            .find(|n| n.kind == "channel")
            .unwrap()
            .params
            .clone()
    };
    {
        let (src, port) = cb_port(dir.path(), 240_000);
        let node = Node::open(cfg(dir.path()), registry(), vec![port])
            .await
            .unwrap();
        src.start();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(record(&node, &id).state, JobState::Running);
        let disk = on_disk(dir.path(), &id);
        assert_eq!(disk.capture_rate_hz, Some(240_000));
        let p = nbfm(&disk.graph);
        assert_eq!(
            (&p["guard_hz"], &p["guard_db"], &p["channel_hz"]),
            (&12_500.into(), &12.into(), &12_500.into()),
            "{p}"
        );
        assert_eq!(channel(&disk.graph)["wide_hz"], 37_500);

        let mut graph = record(&node, &id).graph;
        for n in graph.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
            n.params["guard_hz"] = serde_json::Value::Null;
        }
        node.apply(Op::GraphPut {
            job: id.clone(),
            graph,
        })
        .await
        .unwrap();
        let disk = on_disk(dir.path(), &id);
        assert!(!disk.operator_graph);
        assert!(nbfm(&disk.graph)["guard_hz"].is_null());
    }

    let (src, port) = cb_port(dir.path(), 480_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(record(&node, &id).state, JobState::Running);
    let disk = on_disk(dir.path(), &id);
    assert!(!disk.operator_graph);
    assert_eq!(disk.capture_rate_hz, Some(480_000));
    let p = nbfm(&disk.graph);
    assert!(p.get("guard_hz").is_some_and(|v| v.is_null()), "{p}");
    assert_eq!(p["channel_hz"], 12_500, "{p}");
}

/// Write a running `fm_demod` record on ch59 as plan 12 left it (no guard params), expanded
/// for `rate_hz`; its id.
fn write_plan12_ch59(dir: &Path, rate_hz: u64) -> JobId {
    let source = SourceId("speech".into());
    let ch59 = Tuning {
        center_hz: Hz(CH59_HZ),
        bandwidth_hz: Hz(12_500),
    };
    let mut graph = JobKind::FmDemod
        .expand(&source, ch59, Hz(rate_hz), None, None, None, &modes())
        .unwrap();
    for n in &mut graph.nodes {
        let p = n.params.as_object_mut().unwrap();
        for k in ["wide_hz", "guard_hz", "guard_db", "channel_hz"] {
            p.remove(k);
        }
    }
    let rec = JobRecord {
        format: JOB_RECORD_FORMAT,
        id: JobId::new(),
        kind: JobKind::FmDemod.name().into(),
        graph,
        source,
        tuning: ch59,
        state: JobState::Running,
        context: serde_json::json!({}),
        created_ns: Timestamp(1),
        input: None,
        capture_rate_hz: Some(rate_hz),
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
    let jobs = dir.join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(
        jobs.join(format!("{}.json", rec.id.0)),
        serde_json::to_vec(&rec).unwrap(),
    )
    .unwrap();
    rec.id
}

/// A plan-12 CB record resumed at the rate it was expanded for gains the guard too, and a
/// later squelch-only `graph_put` keeps it the node's.
#[tokio::test]
async fn a_cb_job_resumed_at_its_own_rate_gains_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let id = write_plan12_ch59(dir.path(), 240_000);
    let (src, port) = cb_port(dir.path(), 240_000);
    let node = Node::open(cfg(dir.path()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(record(&node, &id).state, JobState::Running);
    let disk = on_disk(dir.path(), &id);
    assert_eq!(nbfm(&disk.graph)["guard_hz"], 12_500, "{:?}", disk.graph);
    let ch = disk
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == "channel")
        .unwrap();
    assert_eq!(ch.params["wide_hz"], 37_500);

    let mut graph = record(&node, &id).graph;
    for n in graph.nodes.iter_mut().filter(|n| n.kind == "nbfm_demod") {
        n.params["squelch_db"] = serde_json::json!(-50);
    }
    node.apply(Op::GraphPut {
        job: id.clone(),
        graph,
    })
    .await
    .unwrap();
    let disk = on_disk(dir.path(), &id);
    assert!(!disk.operator_graph);
    assert_eq!(nbfm(&disk.graph)["squelch_db"], -50);
}

const ADSB_HZ: u64 = 1_090_000_000;
const ADSB_RATE_HZ: u64 = 2_400_000;
const ADSB_SECRET: &str = "adsb-resume-secret";
/// What the fake dump1090 says (an identification message).
const FAKE_IDENT: &str =
    "MSG,1,1,1,ABCDEF,1,2026/10/20,12:00:00.000,2026/10/20,12:00:00.000,ZETA1   ,,,,,,,,,,,0\r";

/// Write a running `adsb_decode` record as a node before plan 16 left it on source
/// `adsb`: the graph `channel -> adsb_decode {}` at 2.4 MHz, the node's own (expanded
/// for that rate) or, with `operator_graph`, as a `graph_put` left it (no rate; resume
/// launches it as stored); its id.
fn write_old_adsb(dir: &Path, operator_graph: bool) -> JobId {
    use zeta_core::graph::GraphId;
    let tuning = Tuning {
        center_hz: Hz(ADSB_HZ),
        bandwidth_hz: Hz(ADSB_RATE_HZ),
    };
    let (channel, decode) = (NodeId::new(), NodeId::new());
    let graph = Graph {
        id: GraphId::new(),
        nodes: vec![
            GraphNode {
                id: channel.clone(),
                kind: "channel".into(),
                params: serde_json::json!({
                    "center_hz": ADSB_HZ,
                    "bandwidth_hz": ADSB_RATE_HZ,
                    "out_rate_hz": ADSB_RATE_HZ,
                }),
            },
            GraphNode {
                id: decode.clone(),
                kind: "adsb_decode".into(),
                params: serde_json::json!({}),
            },
        ],
        edges: vec![Edge {
            from: channel,
            to: decode,
            kind: StreamKind::Iq,
        }],
    };
    let rec = JobRecord {
        format: JOB_RECORD_FORMAT,
        id: JobId::new(),
        kind: "adsb_decode".into(),
        graph,
        source: SourceId("adsb".into()),
        tuning,
        state: JobState::Running,
        context: serde_json::json!({}),
        created_ns: Timestamp(1 + u64::from(operator_graph)),
        input: None,
        capture_rate_hz: (!operator_graph).then_some(ADSB_RATE_HZ),
        elastic: false,
        operator_graph,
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
    let jobs = dir.join("state").join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(
        jobs.join(format!("{}.json", rec.id.0)),
        serde_json::to_vec(&rec).unwrap(),
    )
    .unwrap();
    rec.id
}

/// `zeta serve` on `dir` with the 2.4 MHz Mode S fixture as source `adsb` and dump1090
/// pinned to the fake (repeating its line, so a late tail still sees one).
fn adsb_serve(dir: &Path) -> common::ServeProc {
    let iq = zeta_dsp::fixtures::modes_frame_iq(0x4840D6, "ZETA1", 200, ADSB_RATE_HZ as u32);
    let meta = zeta_dsp::fixtures::write_fixture(dir, "adsb", &iq, ADSB_RATE_HZ as u32, ADSB_HZ);
    let fake = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zeta-ext/tests/fake_dump1090")
        .canonicalize()
        .unwrap();
    let src = format!("adsb={}", meta.display());
    common::ServeProc::start_env(
        dir,
        ADSB_SECRET,
        &["--source-file", &src],
        &[
            ("ZETA_HANDLER_DUMP1090", fake.to_str().unwrap()),
            ("ZETA_PLUGIN_ENV_FAKE_SBS_LINE", FAKE_IDENT),
            ("ZETA_PLUGIN_ENV_FAKE_REPEAT_MS", "200"),
        ],
    )
}

fn adsb_remote(serve: &common::ServeProc, args: &[&str]) -> serde_json::Value {
    let out = common::zeta_remote(&serve.url, ADSB_SECRET, args)
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&out.stderr)))
}

/// `id`'s state on the node.
fn adsb_status(serve: &common::ServeProc, id: &JobId) -> serde_json::Value {
    let jobs = adsb_remote(serve, &["job", "list"]);
    jobs["value"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id.0.as_str())
        .unwrap_or_else(|| panic!("{} not listed: {jobs}", id.0))["state"]
        .clone()
}

/// The first `adsb` event on `id`'s event stream within 10 s.
fn adsb_event(serve: &common::ServeProc, id: &JobId) -> serde_json::Value {
    let streams = adsb_remote(serve, &["stream", "list"]);
    let stream = streams["value"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["provenance"]["job"] == id.0.as_str() && s["kind"] == "event")
        .unwrap_or_else(|| panic!("no event stream of {}: {streams}", id.0))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let args = [
        "stream",
        "tail",
        "--stream",
        &stream,
        "--max-frames",
        "1",
        "--timeout-ms",
        "10000",
    ];
    let tail = adsb_remote(serve, &args);
    let frames = tail["value"]["frames"].as_array().expect("frames");
    assert!(!frames.is_empty(), "no adsb event: {tail}");
    frames[0]["payload"].clone()
}

/// The stage kinds of `id`'s graph, in node order.
fn adsb_kinds(serve: &common::ServeProc, id: &JobId) -> Vec<String> {
    let graph = adsb_remote(serve, &["graph", "get", "--job", &id.0]);
    graph["value"]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("{graph}"))
        .iter()
        .filter_map(|n| n["kind"].as_str().map(String::from))
        .collect()
}

/// Pre-plan-16 `adsb_decode` records (`channel -> adsb_decode`) resume on `zeta serve`
/// and decode: the node's own is re-expanded to today's `channel -> external_decode`,
/// an operator's (`graph_put`) runs as stored through the `adsb_decode` alias stage,
/// which runs the registry's row.
#[test]
fn an_old_adsb_graph_resumes_through_the_alias() {
    let dir = tempfile::tempdir().unwrap();
    let node_own = write_old_adsb(dir.path(), false);
    let operator = write_old_adsb(dir.path(), true);
    let serve = adsb_serve(dir.path());
    for id in [&node_own, &operator] {
        assert_eq!(adsb_status(&serve, id)["status"], "running", "{}", id.0);
    }
    assert_eq!(
        adsb_kinds(&serve, &node_own),
        ["channel", "external_decode"]
    );
    assert_eq!(adsb_kinds(&serve, &operator), ["channel", "adsb_decode"]);
    for id in [&node_own, &operator] {
        let ev = adsb_event(&serve, id);
        assert_eq!(ev["protocol"], "adsb", "{ev}");
        assert_eq!(ev["summary"], "ABCDEF ZETA1", "{ev}");
        assert_eq!(adsb_status(&serve, id)["status"], "running", "{}", id.0);
    }
}

/// Both ways an ADS-B job runs take a capture of dump1090's Beast frames: a job started
/// as `adsb_decode` (today's `channel -> external_decode`) and an operator graph on the
/// `adsb_decode` alias stage. Each gets a `packets` attachment whose capture fills with
/// `mode_s` packets.
#[test]
fn both_adsb_routes_take_a_packets_capture() {
    let dir = tempfile::tempdir().unwrap();
    let alias = write_old_adsb(dir.path(), true);
    let serve = adsb_serve(dir.path());
    assert_eq!(adsb_status(&serve, &alias)["status"], "running");
    let center = ADSB_HZ.to_string();
    // Narrower than the alias job's band, so not its duplicate.
    let width = 2_000_000.to_string();
    let started = adsb_remote(
        &serve,
        &[
            "job",
            "start",
            "--kind",
            "adsb_decode",
            "--source",
            "adsb",
            "--center-hz",
            &center,
            "--bandwidth-hz",
            &width,
        ],
    );
    let started = JobId(
        started["value"]
            .as_str()
            .unwrap_or_else(|| panic!("job start: {started}"))
            .to_string(),
    );
    assert_eq!(adsb_kinds(&serve, &started), ["channel", "external_decode"]);
    assert_eq!(adsb_kinds(&serve, &alias), ["channel", "adsb_decode"]);
    for id in [&started, &alias] {
        let att = adsb_remote(
            &serve,
            &["job", "attach", "--kind", "packets", "--job", &id.0],
        );
        assert!(att.get("error").is_none(), "{}: {att}", id.0);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let list = adsb_remote(&serve, &["packets", "list"]);
        let filled = |id: &JobId| {
            list["value"].as_array().unwrap().iter().any(|r| {
                r["job"] == id.0.as_str()
                    && r["link_type"] == "mode_s"
                    && r["packets"].as_u64() > Some(0)
            })
        };
        if filled(&started) && filled(&alias) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no mode_s capture of both: {list}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// A `graph_put` naming the `adsb_decode` alias loads: today's graph with its decoder
/// node put back as `adsb_decode {}` restarts the job on the alias, and it decodes.
#[test]
fn graph_put_naming_adsb_decode_loads() {
    let dir = tempfile::tempdir().unwrap();
    let id = write_old_adsb(dir.path(), false);
    let serve = adsb_serve(dir.path());
    assert_eq!(adsb_status(&serve, &id)["status"], "running");
    let mut graph = adsb_remote(&serve, &["graph", "get", "--job", &id.0])["value"].clone();
    for n in graph["nodes"].as_array_mut().unwrap() {
        if n["kind"] == "external_decode" {
            n["kind"] = "adsb_decode".into();
            n["params"] = serde_json::json!({});
        }
    }
    let file = dir.path().join("graph.json");
    std::fs::write(&file, graph.to_string()).unwrap();
    let put = adsb_remote(
        &serve,
        &[
            "graph",
            "put",
            "--job",
            &id.0,
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(put.get("error").is_none(), "{put}");
    assert_eq!(adsb_status(&serve, &id)["status"], "running");
    assert_eq!(adsb_kinds(&serve, &id), ["channel", "adsb_decode"]);
    let ev = adsb_event(&serve, &id);
    assert_eq!(ev["protocol"], "adsb", "{ev}");
    assert_eq!(ev["summary"], "ABCDEF ZETA1", "{ev}");
    assert_eq!(adsb_status(&serve, &id)["status"], "running");
}

const MUX_SECRET: &str = "resume-service-row-secret-0123";
const MUX_HZ: u64 = 100_000_000;
/// The picture width of the operator's row, whatever the service asks for.
const NARROW: u64 = 200;

/// `zeta serve` on `dir` with source `mux` (8 MHz of nothing: the stand-in multiplex drops
/// its IQ), a handler `ts_fake` running zeta-ext's `fake_ts` as a `dvbt_decode` (as ui.rs's
/// `fake_handlers` does), and an operator's `av` file adding the row `narrow`: the `jpeg`
/// row at a fixed 200 pixels wide.
fn mux_serve(dir: &Path) -> common::ServeProc {
    mux_serve_as(dir, "dvbt_decode")
}

/// [`mux_serve`], `ts_fake` serving `mode` through OnAir's entry for it: its transport
/// declaration and field map as the embedded file has them, its arguments only the
/// stand-in's, its input rate the source's, and no least version of its own (the stand-in
/// file asks none).
fn mux_serve_as(dir: &Path, mode: &str) -> common::ServeProc {
    let iq = vec![num_complex::Complex::new(0.0f32, 0.0); 800_000];
    let meta = zeta_dsp::fixtures::write_fixture(dir, "mux", &iq, 8_000_000, MUX_HZ);
    let handlers = dir.join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    let onair: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/onair.json")).unwrap();
    let mut entry = onair["modes"][mode].clone();
    entry["args"] = serde_json::json!(["--ts-port", "$ts_port"]);
    entry["input"]["rate_hz"] = serde_json::json!(8_000_000);
    entry.as_object_mut().unwrap().remove("version");
    let ts_fake = serde_json::json!({
        "id": "ts_fake", "name": "Stand-in multiplex", "programs": ["fake_ts"],
        "install": {"url": "https://example.invalid/ts_fake"},
        "modes": {mode: entry}
    });
    std::fs::write(handlers.join("ts_fake.json"), ts_fake.to_string()).unwrap();
    let mut narrow = zeta_core::modes::av_file::builtin()
        .row("jpeg")
        .unwrap()
        .clone();
    narrow.name = "narrow".into();
    narrow.proven = false;
    for arg in &mut narrow.picture {
        *arg = arg.replace("scale=$width:", &format!("scale={NARROW}:"));
    }
    let mine = serde_json::json!({
        "id": "mine", "name": "Mine", "kind": "av", "pipelines": [narrow]
    });
    std::fs::write(handlers.join("mine.json"), mine.to_string()).unwrap();
    let fake_ts = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zeta-ext/tests/fake_ts")
        .canonicalize()
        .unwrap();
    let src = format!("mux={}", meta.display());
    common::ServeProc::start_env(
        dir,
        MUX_SECRET,
        &[
            "--source-file",
            &src,
            "--handlers-dir",
            handlers.to_str().unwrap(),
        ],
        &[
            ("ZETA_HANDLER_FAKE_TS", fake_ts.to_str().unwrap()),
            ("ZETA_HANDLER_ONAIR_RX", "/nonexistent/zeta-test/onair-rx"),
        ],
    )
}

async fn mux_op(c: &zeta_client::NodeClient, v: serde_json::Value) -> serde_json::Value {
    match c.apply_value(v.clone()).await.expect("the node answers") {
        Ok(r) => r["value"].clone(),
        Err(e) => panic!("{v} refused: {e}"),
    }
}

/// Polls `check` every 200 ms for up to `secs` seconds; its first `Some`.
async fn until<T, F: std::future::Future<Output = Option<T>>>(
    secs: u64,
    what: &str,
    mut check: impl FnMut() -> F,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(t) = check().await {
            return t;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The width of a picture on `job`'s picture stream (its video stream with no role), once
/// one comes.
async fn picture_width(c: &zeta_client::NodeClient, job: &str) -> Option<u64> {
    let streams = mux_op(c, serde_json::json!({"op": "stream_list"})).await;
    let stream =
        streams.as_array()?.iter().find(|s| {
            s["kind"] == "video" && s["role"].is_null() && s["provenance"]["job"] == job
        })?["id"]
            .clone();
    let tail = mux_op(
        c,
        serde_json::json!({"op": "stream_tail", "stream": stream, "max_frames": 1,
                           "timeout_ms": 2000}),
    )
    .await;
    tail["frames"].as_array()?.first()?["payload"]["width"].as_u64()
}

/// Plan 50: the node fills the decoder's rows, the operator's among them, before it resumes
/// the jobs it saved (`node_setup::load_modes` sets the modes handle the `av_decode` stage
/// reads before `open_with` resumes), so a saved service job naming an operator's row
/// starts on that row again: before the rows were there it would fail, its row unknown.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resumed_service_job_starts_on_an_operators_row() {
    if zeta_ext::proc::find_handler(&["ffmpeg".into()]).is_none() {
        eprintln!("skipped: ffmpeg is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut serve = mux_serve(dir.path());
    let c = zeta_client::NodeClient::new(&serve.url, MUX_SECRET).unwrap();
    let mux = mux_op(
        &c,
        serde_json::json!({"op": "job_start", "kind": "dvbt_decode", "source": "mux",
            "center_hz": MUX_HZ, "bandwidth_hz": 7_680_000, "deviation_hz": null,
            "sideband": null, "elastic": false, "replace": [], "handler": "ts_fake"}),
    )
    .await;
    let mux = mux.as_str().unwrap().to_string();
    until(20, "the multiplex lists its services", || async {
        let jobs = mux_op(&c, serde_json::json!({"op": "job_list"})).await;
        let job = jobs
            .as_array()?
            .iter()
            .find(|j| j["id"] == mux.as_str())?
            .clone();
        job["context"]["ts"]["services"]
            .as_array()?
            .first()
            .map(|_| ())
    })
    .await;
    let service = mux_op(
        &c,
        serde_json::json!({"op": "job_attach", "kind": "service", "job": mux,
            "service": "ZETA TEST 1", "sound": null, "language": null, "stream": null,
            "picture": {"width": 640, "rate": "full", "pipeline": "narrow"}}),
    )
    .await;
    let service = service.as_str().unwrap().to_string();
    let width = until(20, "a picture before the restart", || {
        picture_width(&c, &service)
    })
    .await;
    assert_eq!(width, NARROW);
    assert!(serve.terminate(Duration::from_secs(15)).is_some());
    drop(serve);

    let serve = mux_serve(dir.path());
    let c = zeta_client::NodeClient::new(&serve.url, MUX_SECRET).unwrap();
    let width = until(30, "a picture after the restart", || {
        picture_width(&c, &service)
    })
    .await;
    assert_eq!(width, NARROW, "the resumed job runs the operator's row");
    let jobs = mux_op(&c, serde_json::json!({"op": "job_list"})).await;
    let record = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == service.as_str())
        .unwrap()
        .clone();
    assert_eq!(record["state"]["status"], "running", "{record}");
}

/// Plan 57: `dvbs_decode`'s OnAir entry gives its transport stream to the service path as
/// DVB-T's does. Run through that entry (its `transport` declaration as embedded), a stand-in
/// multiplex lists its four services in the job's context; a `service` attach to the
/// scrambled one is refused naming it, and one to `ZETA TEST 1` starts and shows a picture.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dvbs_job_lists_its_services_and_attaches_one() {
    if zeta_ext::proc::find_handler(&["ffmpeg".into()]).is_none() {
        eprintln!("skipped: ffmpeg is not installed");
        return;
    }
    let onair: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/onair.json")).unwrap();
    assert_eq!(
        onair["modes"]["dvbs_decode"]["transport"],
        serde_json::json!({"via": "tcp", "port": "$ts_port", "container": "mpegts"})
    );
    let dir = tempfile::tempdir().unwrap();
    let serve = mux_serve_as(dir.path(), "dvbs_decode");
    let c = zeta_client::NodeClient::new(&serve.url, MUX_SECRET).unwrap();
    let mux = mux_op(
        &c,
        serde_json::json!({"op": "job_start", "kind": "dvbs_decode", "source": "mux",
            "center_hz": MUX_HZ, "bandwidth_hz": 4_000_000, "deviation_hz": null,
            "sideband": null, "elastic": false, "replace": [], "handler": "ts_fake"}),
    )
    .await;
    let mux = mux.as_str().unwrap().to_string();
    let services = until(20, "the carrier lists its services", || async {
        let jobs = mux_op(&c, serde_json::json!({"op": "job_list"})).await;
        let job = jobs
            .as_array()?
            .iter()
            .find(|j| j["id"] == mux.as_str())?
            .clone();
        let services = job["context"]["ts"]["services"].as_array()?.clone();
        (services.len() == 4).then_some(services)
    })
    .await;
    let names: Vec<&str> = services.iter().filter_map(|s| s["name"].as_str()).collect();
    assert_eq!(
        names,
        ["ZETA TEST 1", "ZETA TEST 2", "ZETA RADIO", "ZETA SCRAMBLED"]
    );
    let attach = |service: &str| {
        serde_json::json!({"op": "job_attach", "kind": "service", "job": mux,
            "service": service, "sound": null, "language": null, "stream": null,
            "picture": null})
    };
    let refused = c
        .apply_value(attach("ZETA SCRAMBLED"))
        .await
        .expect("the node answers")
        .expect_err("a scrambled service is refused");
    assert!(
        refused.to_string().contains("service 4 is scrambled"),
        "{refused}"
    );
    let service = mux_op(&c, attach("ZETA TEST 1")).await;
    let service = service.as_str().unwrap().to_string();
    let width = until(20, "a picture of ZETA TEST 1", || {
        picture_width(&c, &service)
    })
    .await;
    assert!(width > 0);
}
