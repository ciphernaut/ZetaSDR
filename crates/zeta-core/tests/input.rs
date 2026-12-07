//! Live receive input: `source_set_input` switches a port's channel and antenna port
//! through `Port::set_input`, `source_list` shows it as `input`, and the input is
//! persisted in `sources/<id>.json` and re-applied, before the gain, when the node opens.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{Op, OpError, OpResult, SourceInfo};
use zeta_core::port::{Input, InputInfo, Port};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::test_fixtures::FaultablePort;
use zeta_core::types::SourceId;
use zeta_source_file::{FileOpts, FileSource, fixtures};

fn input(channel: u16, antenna: &str) -> Input {
    Input {
        channel,
        antenna: antenna.into(),
    }
}

/// Two channels with two antenna ports each, as a two-channel radio lists them.
fn two_channels() -> Vec<Input> {
    vec![
        input(0, "RX2"),
        input(0, "TX/RX"),
        input(1, "RX2"),
        input(1, "TX/RX"),
    ]
}

/// One channel with two antenna ports.
fn one_channel() -> Vec<Input> {
    vec![input(0, "RX2"), input(0, "TX/RX")]
}

/// A faultable port `file0` over a tone recording, offering `inputs` (none: one input).
fn port(dir: &Path, inputs: Option<Vec<Input>>) -> Arc<FaultablePort> {
    let meta = fixtures::write_tone(dir);
    let opts = FileOpts {
        realtime: false,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let file: Arc<dyn Port> =
        Arc::new(FileSource::open(SourceId("file0".into()), &meta, opts).unwrap());
    let port = FaultablePort::new(file);
    match inputs {
        Some(options) => port.with_inputs(options),
        None => port,
    }
}

fn registry() -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(PassthroughStage::new()));
    r
}

fn cfg(dir: &Path) -> NodeConfig {
    NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        state_dir: dir.join("state"),
        ring_seconds: 1.0,
        ring_budget_bytes: 64 << 20,
        scan_dwell_ms: 20,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir: None,
        handlers_dir: None,
    }
}

async fn open(dir: &Path, port: Arc<FaultablePort>) -> Node {
    Node::open(cfg(dir), registry(), vec![port as Arc<dyn Port>])
        .await
        .unwrap()
}

fn set_input(channel: u16, antenna: &str) -> Op {
    Op::SourceSetInput {
        source: SourceId("file0".into()),
        channel,
        antenna: antenna.into(),
    }
}

async fn sources(node: &Node) -> Vec<SourceInfo> {
    match node.apply(Op::SourceList {}).await.unwrap() {
        OpResult::Sources(v) => v,
        r => panic!("source_list: {r:?}"),
    }
}

fn source_file(dir: &Path) -> PathBuf {
    dir.join("state").join("sources").join("file0.json")
}

fn on_disk(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(source_file(dir)).unwrap()).unwrap()
}

fn other(r: Result<OpResult, OpError>) -> String {
    match r {
        Err(OpError::Other { message }) => message,
        r => panic!("expected other, got {r:?}"),
    }
}

#[tokio::test]
async fn source_set_input_switches_and_lists() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), port(dir.path(), Some(two_channels()))).await;
    let want = InputInfo {
        current: input(1, "RX2"),
        options: two_channels(),
    };
    let got = node.apply(set_input(1, "RX2")).await.unwrap();
    assert_eq!(got, OpResult::Input(want.clone()));
    assert_eq!(sources(&node).await[0].input, Some(want));
    assert_eq!(
        on_disk(dir.path())["input"],
        serde_json::json!({"channel": 1, "antenna": "RX2"})
    );
    let wire = serde_json::to_value(&got).unwrap();
    assert_eq!(wire["result"], "source_input");
    assert_eq!(
        wire["value"]["current"],
        serde_json::json!({"channel": 1, "antenna": "RX2"})
    );
}

#[tokio::test]
async fn the_input_is_recorded_and_restored_before_the_gain() {
    let dir = tempfile::tempdir().unwrap();
    {
        let node = open(dir.path(), port(dir.path(), Some(two_channels()))).await;
        node.apply(set_input(1, "RX2")).await.unwrap();
        let op = Op::SourceSetGain {
            source: SourceId("file0".into()),
            gain_db: Some(40.0),
        };
        node.apply(op).await.unwrap();
    }
    let fresh = port(dir.path(), Some(two_channels()));
    let node = open(dir.path(), fresh.clone()).await;
    assert!(node.load_errors().is_empty(), "{:?}", node.load_errors());
    assert_eq!(fresh.calls(), ["set_input(1,RX2)", "set_gain(40)"]);
    let listed = sources(&node).await.remove(0).input.unwrap();
    assert_eq!(listed.current, input(1, "RX2"));
}

#[tokio::test]
async fn a_refused_input_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), port(dir.path(), Some(two_channels()))).await;
    let m = other(node.apply(set_input(2, "RX2")).await);
    assert_eq!(
        m,
        "input ch 2 RX2: not one of ch 0 RX2, ch 0 TX/RX, ch 1 RX2, ch 1 TX/RX"
    );
    assert_eq!(on_disk(dir.path())["input"], serde_json::Value::Null);
    assert_eq!(
        sources(&node).await[0].input.as_ref().unwrap().current,
        input(0, "RX2")
    );
}

#[tokio::test]
async fn a_recorded_input_the_device_lacks_is_reported_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    {
        let node = open(dir.path(), port(dir.path(), Some(two_channels()))).await;
        node.apply(set_input(1, "RX2")).await.unwrap();
    }
    let before = std::fs::read(source_file(dir.path())).unwrap();
    let node = open(dir.path(), port(dir.path(), Some(one_channel()))).await;
    let errors = node.load_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].starts_with("source file0: input: "), "{errors:?}");
    assert_eq!(
        on_disk(dir.path())["input"],
        serde_json::json!({"channel": 1, "antenna": "RX2"})
    );
    assert_eq!(std::fs::read(source_file(dir.path())).unwrap(), before);
}

#[tokio::test]
async fn a_source_with_one_input_lists_null_and_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path(), port(dir.path(), None)).await;
    assert_eq!(sources(&node).await[0].input, None);
    let wire = serde_json::to_value(&sources(&node).await[0]).unwrap();
    assert_eq!(wire.get("input"), Some(&serde_json::Value::Null), "{wire}");
    let m = other(node.apply(set_input(0, "RX2")).await);
    assert_eq!(m, "source has one input");
    // The record holds the worker's cached capabilities, but no input.
    assert_eq!(on_disk(dir.path())["input"], serde_json::Value::Null);
    match node
        .apply(Op::SourceSetInput {
            source: SourceId("nope".into()),
            channel: 0,
            antenna: "RX2".into(),
        })
        .await
    {
        Err(OpError::Unknown { field, .. }) => assert_eq!(field, "source"),
        r => panic!("{r:?}"),
    }
}
