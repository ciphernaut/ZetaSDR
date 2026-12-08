//! The `capture_*` ops over a node's burst store: list (narrowed by a signal band),
//! show (with the meta), classify (the window run through the classifiers), delete, and
//! pin and unpin (with the samples of unpinned captures kept in a volatile directory).

use std::path::Path;

use std::sync::Arc;

use num_complex::Complex;
use zeta_core::bursts::{CaptureStore, NewCapture};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{Op, OpError, OpResult, SignalBand};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{Hz, JobId, SourceId};

const RATE_HZ: u32 = 48_000;
const POCSAG_HZ: u64 = 148_637_500;

async fn open(dir: &Path) -> Node {
    open_as(dir, true).await
}

/// A node over `dir`'s state, its owner (`serve`) or not (a one-shot beside it).
async fn open_as(dir: &Path, owns_state_dir: bool) -> Node {
    open_with(dir, owns_state_dir, None).await
}

/// [`open_as`] keeping unpinned captures' samples in `bursts_dir` (`--bursts-dir`).
async fn open_with(dir: &Path, owns_state_dir: bool, bursts_dir: Option<&Path>) -> Node {
    let cfg = NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: bursts_dir.map(Path::to_path_buf),
        state_dir: dir.join("state"),
        ring_seconds: 1.0,
        ring_budget_bytes: 64 << 20,
        scan_dwell_ms: 20,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir,
        bank_factory: None,
        modes_dir: None,
        handlers_dir: None,
    };
    let mut registry = StageRegistry::new();
    registry.register(Arc::new(PassthroughStage::new()));
    zeta_dsp::register_all(&mut registry);
    let node = Node::open(cfg, registry, vec![]).await.unwrap();
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        node.add_classifier(c);
    }
    node
}

fn new_capture(center_hz: u64, bandwidth_hz: u64, start_ns: u64) -> NewCapture {
    NewCapture {
        source: SourceId("rx".into()),
        set: JobId("set".into()),
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
        sample_rate_hz: Hz(RATE_HZ as u64),
        start_ns,
        end_ns: start_ns + 1_000_000_000,
        features: serde_json::json!({}),
        signal: None,
        job: JobId("cap".into()),
        watch: None,
        allocations: serde_json::json!([]),
        file_center_hz: None,
        trial: false,
    }
}

fn tone(n: usize) -> Vec<Complex<f32>> {
    vec![Complex::new(0.1, 0.0); n]
}

#[tokio::test]
async fn capture_list_filters_by_overlapping_band_and_show_carries_the_meta() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    let a = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    let b = node
        .bursts()
        .write(new_capture(148_637_500, 12_500, 2), &tone(480))
        .unwrap();
    let OpResult::Captures(all) = node.apply(Op::CaptureList { signal: None }).await.unwrap()
    else {
        panic!("captures")
    };
    assert_eq!(all.len(), 2);
    let signal = Some(SignalBand {
        center_hz: Hz(433_925_000),
        bandwidth_hz: Hz(10_000),
    });
    let OpResult::Captures(some) = node.apply(Op::CaptureList { signal }).await.unwrap() else {
        panic!("captures")
    };
    assert_eq!(some.iter().map(|r| &r.id).collect::<Vec<_>>(), [&a.id]);
    let OpResult::Capture { record, meta } = node
        .apply(Op::CaptureShow {
            capture: b.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("capture")
    };
    assert_eq!(record.id, b.id);
    assert_eq!(meta["global"]["core:sample_rate"], RATE_HZ);
    assert_eq!(meta["captures"][0]["core:frequency"], 148_637_500u64);
    let v = serde_json::to_value(Op::CaptureList { signal: None }).unwrap();
    assert!(v["signal"].is_null());
}

#[tokio::test]
async fn capture_classify_runs_the_classifiers_over_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    let mut iq = zeta_dsp::synth::pocsag_packet_iq(1_234_567, 3, "HELLO ZETA", 1200, RATE_HZ, 0.0);
    // Two seconds (the rows' shortest span is one) over a noise floor, so the measured
    // occupied band is the signal's and not the whole window.
    iq.resize(2 * RATE_HZ as usize, Complex::new(0.0, 0.0));
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    for x in iq.iter_mut() {
        let mut uniform = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f32 / (1u64 << 53) as f32 - 0.5
        };
        *x += Complex::new(uniform(), uniform()) * 0.6;
    }
    let rec = node
        .bursts()
        .write(new_capture(POCSAG_HZ, 12_500, 1), &iq)
        .unwrap();
    let OpResult::Classification { labels, tried, .. } = node
        .apply(Op::CaptureClassify { capture: rec.id })
        .await
        .unwrap()
    else {
        panic!("classification")
    };
    assert!(
        labels.iter().any(|l| l.name == "POCSAG"),
        "{labels:?} {tried:?}"
    );
}

#[tokio::test]
async fn capture_delete_refuses_a_pinned_capture() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    node.bursts().pin(&rec.id).unwrap();
    let err = node
        .apply(Op::CaptureDelete {
            capture: rec.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        err,
        OpError::Other {
            message: format!("capture {} is pinned", rec.id)
        }
    );
    assert!(node.bursts().get(&rec.id).is_some());
}

#[tokio::test]
async fn an_unknown_capture_is_unknown_naming_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    for op in [
        Op::CaptureShow {
            capture: "nope".into(),
        },
        Op::CaptureClassify {
            capture: "nope".into(),
        },
        Op::CaptureDelete {
            capture: "nope".into(),
        },
        Op::CapturePin {
            capture: "nope".into(),
        },
        Op::CaptureUnpin {
            capture: "nope".into(),
        },
    ] {
        let Err(OpError::Unknown {
            field,
            value,
            known,
        }) = node.apply(op).await
        else {
            panic!("unknown")
        };
        assert_eq!((field.as_str(), value.as_str()), ("capture", "nope"));
        assert_eq!(known, std::slice::from_ref(&rec.id));
    }
    let r = node
        .apply(Op::CaptureDelete { capture: rec.id })
        .await
        .unwrap();
    assert_eq!(r, OpResult::Ok);
    assert!(node.bursts().get("nope").is_none());
}

/// `classify` (over a source's ring) and `capture_classify` (a stored window) both answer
/// `origins`, scored on the measured layer-1 label and from the capture's own source.
#[tokio::test]
async fn classify_and_capture_classify_return_origins_scored_on_the_measured_label() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    // A pure tone 1 kHz above the centre, in a 6 kHz record band.
    let iq: Vec<Complex<f32>> = (0..2 * RATE_HZ as usize)
        .map(|k| {
            let ph = 2.0 * std::f64::consts::PI * (k as f64 * 1_000.0 / RATE_HZ as f64);
            Complex::from_polar(0.5, ph as f32)
        })
        .collect();
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 6_000, 1), &iq)
        .unwrap();
    let OpResult::Classification {
        labels, origins, ..
    } = node
        .apply(Op::CaptureClassify { capture: rec.id })
        .await
        .unwrap()
    else {
        panic!("classification")
    };
    let l1 = labels.iter().find(|l| l.layer == 1).expect("layer 1");
    let origins = origins.expect("capture_classify scores origins");
    // The capture's source is gone from the node: it reads as local, from the record.
    assert_eq!(origins.source, SourceId("rx".into()));
    assert_eq!(origins.band.center_hz, Hz(433_920_000));
    assert_eq!(origins.band.bandwidth_hz, Hz(6_000));
    assert_eq!(origins.modulation, vec![l1.name.clone()]);
}

#[tokio::test]
async fn capture_classify_reads_the_records_band_not_the_whole_file() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    // A pure tone 1 kHz above the centre, 6 kHz record band inside a 48 kHz file.
    let iq: Vec<Complex<f32>> = (0..2 * RATE_HZ as usize)
        .map(|k| {
            let ph = 2.0 * std::f64::consts::PI * (k as f64 * 1_000.0 / RATE_HZ as f64);
            Complex::from_polar(0.5, ph as f32)
        })
        .collect();
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 6_000, 1), &iq)
        .unwrap();
    let OpResult::Classification { labels, .. } = node
        .apply(Op::CaptureClassify { capture: rec.id })
        .await
        .unwrap()
    else {
        panic!("classification")
    };
    let l1 = labels.iter().find(|l| l.layer == 1).expect("layer 1");
    assert_eq!(l1.name, "carrier", "{labels:?}");
}

#[tokio::test]
async fn a_ring_slice_record_reads_its_selection_not_the_ring() {
    use zeta_core::types::{Selection, Span, Timestamp};
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    // A pure tone 2 kHz above the selection's centre, which sits 10 kHz below the ring's
    // centre (the ring is as wide as the sample rate).
    let rate = RATE_HZ;
    let ring_center = Hz(433_930_000);
    let off = -8_000.0f64;
    let iq: Vec<Complex<f32>> = (0..2 * rate as usize)
        .map(|k| {
            let ph = 2.0 * std::f64::consts::PI * (k as f64 * off / rate as f64);
            Complex::from_polar(0.5, ph as f32)
        })
        .collect();
    let sel = Selection {
        source: SourceId("rx".into()),
        span: Span {
            start_ns: Timestamp(1),
            end_ns: Timestamp(1 + 2_000_000_000),
        },
        center_hz: Hz(433_920_000),
        bandwidth_hz: Hz(6_000),
    };
    let band = zeta_core::port::Tuning {
        center_hz: sel.center_hz,
        bandwidth_hz: sel.bandwidth_hz,
    };
    let rec = zeta_core::ops::write_ring_slice(
        &node.bursts(),
        &sel,
        band,
        (&iq, Hz(rate as u64), ring_center),
        None,
    )
    .unwrap();
    assert_eq!(
        (rec.center_hz, rec.bandwidth_hz),
        (sel.center_hz, sel.bandwidth_hz)
    );
    assert!(!rec.trial);
    assert_ne!(rec.set, rec.job);
    let OpResult::Classification {
        labels, origins, ..
    } = node
        .apply(Op::CaptureClassify { capture: rec.id })
        .await
        .unwrap()
    else {
        panic!("classification")
    };
    let l1 = labels.iter().find(|l| l.layer == 1).expect("layer 1");
    assert_eq!(l1.name, "carrier", "{labels:?}");
    let band = origins.expect("origins").band;
    assert_eq!(
        (band.center_hz, band.bandwidth_hz),
        (Hz(433_920_000), Hz(6_000))
    );
}

#[tokio::test]
async fn a_node_without_a_cutter_has_none_and_cuts_with_the_one_installed() {
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).await;
    assert!(node.debug_cutter().is_none(), "opened with a cutter");
    node.set_cutter(Arc::new(zeta_dsp::channel::Cutter));
    let cutter = node.debug_cutter().expect("the cutter set on the node");
    let (out, rate) = cutter
        .cut(&tone(48_000), Hz(RATE_HZ as u64), 0, Hz(12_500))
        .expect("a band inside the block");
    assert_eq!((out.len(), rate), (48_000, Hz(RATE_HZ as u64)));
}

/// A trial slice a `choose` still holds pinned: a one-shot beside the running node leaves
/// it pinned and does not write the store's index; the owner's next start, which no
/// `choose` survives, unpins it.
#[tokio::test]
async fn only_the_owner_unpins_a_trial_slice_at_start() {
    use zeta_core::bursts::{BurstPolicy, BurstStore};
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let store = BurstStore::open(&state, BurstPolicy::default()).unwrap();
    let samples = tone(RATE_HZ as usize);
    let held = store.reserve_trial(samples.len() as u64 * 8).unwrap();
    let trial = NewCapture {
        trial: true,
        ..new_capture(POCSAG_HZ, 12_500, 1)
    };
    let slice = store.write_trial(trial, &samples, held).unwrap();
    assert!(slice.pinned);
    let index = state.join("bursts").join("index.json");
    let before = (
        std::fs::read(&index).unwrap(),
        std::fs::metadata(&index).unwrap().modified().unwrap(),
    );

    // A one-shot: the pin stands, and the index is as the owner wrote it.
    let one_shot = open_as(dir.path(), false).await;
    assert!(one_shot.bursts().get(&slice.id).unwrap().pinned);
    drop(one_shot);
    let after = (
        std::fs::read(&index).unwrap(),
        std::fs::metadata(&index).unwrap().modified().unwrap(),
    );
    assert!(after == before, "the one-shot rewrote the index");

    // The owner's start: no choose survived it, so the slice is let go.
    let owner = open(dir.path()).await;
    assert!(!owner.bursts().get(&slice.id).unwrap().pinned);
    drop(owner);
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    let rec = on_disk
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == slice.id.as_str())
        .unwrap();
    assert_eq!(rec["pinned"], false, "{rec}");
}

/// The record `capture_pin` or `capture_unpin` answered.
fn answered(r: Result<OpResult, OpError>) -> zeta_core::bursts::CaptureRecord {
    match r {
        Ok(OpResult::Capture { record, .. }) => record,
        other => panic!("a capture: {other:?}"),
    }
}

#[tokio::test]
async fn capture_pin_moves_volatile_samples_into_the_state_dir_and_unpin_leaves_them() {
    let dir = tempfile::tempdir().unwrap();
    let volatile = tempfile::tempdir().unwrap();
    let node = open_with(dir.path(), true, Some(volatile.path())).await;
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    assert_eq!(rec.store, CaptureStore::Volatile);
    assert!(rec.data_path.starts_with(volatile.path()));
    let bursts = dir.path().join("state").join("bursts");
    let pin = || Op::CapturePin {
        capture: rec.id.clone(),
    };
    let unpin = || Op::CaptureUnpin {
        capture: rec.id.clone(),
    };
    let pinned = answered(node.apply(pin()).await);
    assert!(pinned.pinned);
    assert_eq!(pinned.store, CaptureStore::State);
    assert!(pinned.data_path.starts_with(&bursts), "{pinned:?}");
    assert!(!rec.data_path.exists());
    assert_eq!(pinned.read().unwrap().1, tone(480));
    // Pinning it again changes nothing.
    assert_eq!(answered(node.apply(pin()).await), pinned);
    // An unpin leaves the samples where they are: they expire with the rest.
    let unpinned = answered(node.apply(unpin()).await);
    assert!(!unpinned.pinned);
    assert_eq!(unpinned.store, CaptureStore::State);
    assert_eq!(unpinned.data_path, pinned.data_path);
    assert_eq!(answered(node.apply(unpin()).await), unpinned);
    // And a capture never pinned unpins to itself.
    let other = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 2), &tone(480))
        .unwrap();
    let same = answered(
        node.apply(Op::CaptureUnpin {
            capture: other.id.clone(),
        })
        .await,
    );
    assert_eq!(same, other);
}

#[tokio::test]
async fn a_reopen_after_the_volatile_dir_is_lost_keeps_only_the_pinned_captures() {
    let dir = tempfile::tempdir().unwrap();
    let volatile = tempfile::tempdir().unwrap();
    let node = open_with(dir.path(), true, Some(volatile.path())).await;
    let kept = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    let lost = node
        .bursts()
        .write(new_capture(148_637_500, 12_500, 2), &tone(480))
        .unwrap();
    answered(
        node.apply(Op::CapturePin {
            capture: kept.id.clone(),
        })
        .await,
    );
    drop(node);
    // A reboot empties the tmpfs.
    std::fs::remove_dir_all(volatile.path()).unwrap();
    let node = open_with(dir.path(), true, Some(volatile.path())).await;
    let OpResult::Captures(all) = node.apply(Op::CaptureList { signal: None }).await.unwrap()
    else {
        panic!("captures")
    };
    assert_eq!(all.iter().map(|r| &r.id).collect::<Vec<_>>(), [&kept.id]);
    assert!(!lost.meta_path.exists());
    // The pinned capture still classifies from its samples in the state directory.
    node.apply(Op::CaptureClassify {
        capture: kept.id.clone(),
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_one_shot_finds_volatile_samples_without_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    let volatile = tempfile::tempdir().unwrap();
    let node = open_with(dir.path(), true, Some(volatile.path())).await;
    let rec = node
        .bursts()
        .write(new_capture(433_920_000, 10_000, 1), &tone(480))
        .unwrap();
    // A one-shot beside the running node, given no `--bursts-dir`.
    let one_shot = open_as(dir.path(), false).await;
    let seen = one_shot.bursts().get(&rec.id).unwrap();
    assert_eq!(seen.data_path, rec.data_path);
    assert_eq!(seen.read().unwrap().1, tone(480));
    // A read-only store refuses the pin, which would move serve's files.
    assert!(
        one_shot
            .apply(Op::CapturePin {
                capture: rec.id.clone()
            })
            .await
            .is_err()
    );
    assert!(rec.data_path.is_file());
    drop(node);
}
