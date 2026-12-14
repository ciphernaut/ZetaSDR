//! End to end: file source -> node ring -> `Op::Classify` -> layered labels.
#![cfg(feature = "test-fixtures")]

use std::sync::Arc;
use std::time::Duration;

use num_complex::Complex;
use zeta_core::classify::{Classification, FeatureRecord, Label, Outcome};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{Op, OpResult, Sideband};
use zeta_core::port::Port;
use zeta_core::stage::{Backend, StageRegistry};
use zeta_core::types::{Hz, Selection, SourceId, Span, Timestamp};
use zeta_dsp::fixtures::{
    aprs_packet_iq, awgn, nbfm_modulate, pocsag_packet_iq, speech_like, ssb_modulate, tone,
    write_fixture,
};
use zeta_source_file::{FileOpts, FileSource};

const CENTER: u64 = 144_800_000;

/// A node over `iq` at 48 kHz centred on [`CENTER`], with the DSP classifiers
/// registered and at least 2 s in the ring. Played in real time, so the
/// first 2 s are still in the ring for several `classify` calls.
async fn node_over(dir: &std::path::Path, iq: &[Complex<f32>]) -> Node {
    node_over_with(dir, iq, CENTER, None).await
}

/// As [`node_over`], the capture centred on `center_hz`.
async fn node_over_with(
    dir: &std::path::Path,
    iq: &[Complex<f32>],
    center_hz: u64,
    modes_dir: Option<std::path::PathBuf>,
) -> Node {
    let meta = write_fixture(dir, "fixture", iq, 48_000, center_hz);
    let opts = FileOpts {
        realtime: true,
        block_samples: 4800,
        repeat: true,
        tune_range: None,
    };
    let source = SourceId("file0".into());
    let src = Arc::new(FileSource::open(source.clone(), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    let mut reg = StageRegistry::new();
    zeta_dsp::register_all(&mut reg);
    let cfg = NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        state_dir: dir.join("state"),
        ring_seconds: 600.0,
        ring_budget_bytes: u64::MAX,
        scan_dwell_ms: zeta_core::ops::SCAN_DWELL_MS,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir,
        handlers_dir: None,
    };
    let node = Node::open(cfg, reg, vec![port]).await.unwrap();
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        node.add_classifier(c);
    }
    src.start();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(ring) = node.ring(&source) {
            let latest = ring.read().unwrap().latest();
            if latest.is_some_and(|t| t.0 >= 2_000_000_000) {
                break;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "ring never filled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    node
}

/// `Op::Classify` over the first 2 s of `file0`, band `center_hz ± bandwidth_hz/2`.
async fn classify(node: &Node, center_hz: u64, bandwidth_hz: u64) -> Vec<Label> {
    classify_span(node, center_hz, bandwidth_hz, 2_000_000_000)
        .await
        .labels
}

/// `Op::Classify` over the first `span_ns` of `file0`: the labels and what was tried.
async fn classify_span(
    node: &Node,
    center_hz: u64,
    bandwidth_hz: u64,
    span_ns: u64,
) -> Classification {
    let selection = Selection {
        source: SourceId("file0".into()),
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(span_ns),
        },
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
    };
    let c = match node.apply(Op::Classify { selection }).await {
        Ok(OpResult::Classification {
            labels,
            tried,
            allocations,
            origins,
            register,
            ..
        }) => Classification {
            labels,
            tried,
            allocations,
            origins,
            register: register.map(|r| *r),
            measurement: None,
        },
        other => panic!("expected a classification, got {other:?}"),
    };
    eprintln!("classification at {center_hz}: {c:?}");
    c
}

/// The outcome `tried` lists for `mode`, if it lists it.
fn outcome(c: &Classification, mode: &str) -> Option<Outcome> {
    c.tried.iter().find(|t| t.mode == mode).map(|t| t.outcome)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_reports_what_it_tried() {
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 12_500, 2_000_000_000).await;
    assert_eq!(outcome(&c, "aprs_decode"), Some(Outcome::Proved), "{c:?}");
    assert_eq!(
        outcome(&c, "pocsag_decode"),
        Some(Outcome::NoFrame),
        "{c:?}"
    );
    let aprs = c
        .labels
        .iter()
        .find(|l| l.layer == 2 && l.name == "APRS")
        .unwrap_or_else(|| panic!("{c:?}"));
    assert_eq!(aprs.confidence, 1.0);
    assert!(
        aprs.evidence.starts_with("decode aprs_decode: "),
        "{aprs:?}"
    );
    // Highest score first.
    assert!(
        c.tried.windows(2).all(|w| w[0].score >= w[1].score),
        "{c:?}"
    );
    assert_eq!(c.tried[0].mode, "aprs_decode", "{c:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_selection_reports_skipped_rows_and_a_layer1_label() {
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 12_500, 500_000_000).await;
    assert!(!c.tried.is_empty(), "{c:?}");
    // Every row that fits is skipped: a decoder by spanning less than its minimum,
    // and the three intercept program rows (SSTV, WeFax) because they have no quick
    // attempt to run. The other rows keep their coverage: only these may be skipped
    // quick, not every program row.
    for t in &c.tried {
        let intercept_pictures = matches!(
            t.mode.as_str(),
            "sstv_decode" | "sstv_fm_decode" | "wefax_decode"
        );
        let skipped = if intercept_pictures {
            matches!(t.outcome, Outcome::SkippedSpan | Outcome::SkippedQuick)
        } else {
            matches!(t.outcome, Outcome::SkippedSpan)
        };
        assert!(skipped, "{t:?} in {c:?}");
    }
    assert_eq!(c.labels.iter().filter(|l| l.layer == 1).count(), 1, "{c:?}");
    assert!(
        !c.labels.iter().any(|l| l.evidence.starts_with("decode ")),
        "{c:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn program_rows_are_skipped_quick() {
    let dir = tempfile::tempdir().unwrap();
    // A 25 kHz FSK burst on VDL2's worldwide channel: a program row in range there that
    // scores (vdl2_decode's 25 kHz band matches) is tried but has no quick attempt.
    const VDL2_HZ: u64 = 136_975_000;
    let node = node_over_with(dir.path(), &ais_capture(), VDL2_HZ, None).await;
    let c = classify_span(&node, VDL2_HZ, 25_000, 2_000_000_000).await;
    assert_eq!(
        outcome(&c, "vdl2_decode"),
        Some(Outcome::SkippedQuick),
        "{c:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wide_rows_are_skipped_on_a_narrow_box() {
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 12_500, 2_000_000_000).await;
    assert_eq!(
        outcome(&c, "rds_decode"),
        Some(Outcome::SkippedBand),
        "{c:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_op_returns_layer1_and_layer2_labels() {
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let labels = classify(&node, CENTER, 12_500).await;
    assert!(labels.iter().any(|l| l.layer == 1), "{labels:?}");
    assert!(
        labels
            .iter()
            .any(|l| l.layer == 2 && l.name == "APRS" && l.confidence == 1.0),
        "{labels:?}"
    );
}

/// APRS 12 kHz above centre plus an FM tone 12 kHz below it, 10 dB stronger.
fn aprs_beside_tone() -> Vec<Complex<f32>> {
    let aprs = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 12_000.0);
    let audio = tone(48_000, aprs.len(), 1_000.0, 1.0);
    let fm = nbfm_modulate(&audio, 48_000, 48_000, 2_500.0, -12_000.0);
    aprs.iter().zip(&fm).map(|(a, t)| a + t * 3.16).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_honours_selection_band() {
    let dir = tempfile::tempdir().unwrap();
    let node = node_over(dir.path(), &aprs_beside_tone()).await;
    let above = classify(&node, CENTER + 12_000, 12_500).await;
    assert!(above.iter().any(|l| l.layer == 1), "{above:?}");
    assert!(
        above.iter().any(|l| l.layer == 2 && l.name == "APRS"),
        "{above:?}"
    );
    let below = classify(&node, CENTER - 12_000, 12_500).await;
    assert!(below.iter().any(|l| l.layer == 1), "{below:?}");
    // The tone below decodes to nothing; only the catalogue names its band.
    assert!(
        !below.iter().any(|l| l.layer == 2 && l.name == "APRS"),
        "{below:?}"
    );
    assert!(
        below
            .iter()
            .filter(|l| l.layer == 2)
            .all(|l| l.evidence.starts_with("catalogue ")),
        "{below:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ten_khz_box_still_tries_aprs() {
    // Narrower than the row's 12 500 Hz: fitted, and extracted, as 12 500 Hz.
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 10_000, 2_000_000_000).await;
    assert_eq!(outcome(&c, "aprs_decode"), Some(Outcome::Proved), "{c:?}");
    assert_eq!(
        outcome(&c, "pocsag_decode"),
        Some(Outcome::NoFrame),
        "{c:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_40_khz_box_decodes_on_its_own_channel() {
    // A box between 12 500 Hz and the RDS gate runs the quick attempts on the
    // selection's own 40 kHz channel, as before the rows.
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 40_000, 2_000_000_000).await;
    assert_eq!(outcome(&c, "aprs_decode"), Some(Outcome::Proved), "{c:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_packet_10_khz_off_a_40_khz_box_centre_is_proved_on_the_row_width_slice() {
    // POCSAG 10 kHz above the centre of a 40 kHz box: the box's own channel fails, the
    // 12 500 Hz slice at the measured centre decodes.
    let dir = tempfile::tempdir().unwrap();
    let mut iq = pocsag_packet_iq(1234567, 3, "HELLO ZETA", 1200, 48_000, 10_000.0);
    // A noise floor, so the measured occupied band is the signal's and not the whole box.
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut uniform = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f32 / (1u64 << 53) as f32 - 0.5
    };
    for x in iq.iter_mut() {
        *x += Complex::new(uniform(), uniform()) * 0.6;
    }
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 40_000, 2_000_000_000).await;
    assert_eq!(outcome(&c, "pocsag_decode"), Some(Outcome::Proved), "{c:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sonde_rows_do_not_fill_the_tried_list_outside_their_range() {
    let dir = tempfile::tempdir().unwrap();
    let iq = aprs_packet_iq("VK3ABC", "APRS", ">hi", 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 12_500, 2_000_000_000).await;
    for sonde in ["rs41_decode", "dfm_decode", "m20_decode"] {
        assert_eq!(outcome(&c, sonde), None, "{c:?}");
    }
    assert!(outcome(&c, "pocsag_decode").is_some(), "{c:?}");
    assert!(outcome(&c, "aprs_decode").is_some(), "{c:?}");
}

/// `m17_decode` (a graph row with no quick attempt, whose empty centre list scores
/// anywhere) is left out of classify's list, so it never takes POCSAG's slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m17_takes_no_classify_slot_from_pocsag() {
    let dir = tempfile::tempdir().unwrap();
    let iq = pocsag_packet_iq(1234567, 3, "HELLO ZETA", 1200, 48_000, 0.0);
    let node = node_over(dir.path(), &iq).await;
    let c = classify_span(&node, CENTER, 12_500, 2_000_000_000).await;
    assert_eq!(outcome(&c, "m17_decode"), None, "{c:?}");
    assert_eq!(outcome(&c, "pocsag_decode"), Some(Outcome::Proved), "{c:?}");
    // No list of the rows in range: whatever else is in range, m17 is never tried.
    assert!(!c.tried.iter().any(|t| t.mode == "m17_decode"), "{c:?}");
}

/// AIS channel A.
const AIS_A_HZ: u64 = 161_975_000;

/// The `ais` family's capture at 48 kHz: three type 1 reports from MMSI 503000001.
fn ais_capture() -> Vec<Complex<f32>> {
    let p = serde_json::json!({
        "family": "ais", "mmsi": 503000001, "lat": -27.3842, "lon": 153.1175,
        "sog_kt": 12.3, "cog_deg": 45.0, "name": null, "repeat": 3
    });
    let (spec, imp) = zeta_dsp::synth::parse_params(p.as_object().unwrap().clone()).unwrap();
    zeta_dsp::synth::synthesise(&spec, &imp, 48_000, AIS_A_HZ)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_proves_ais_on_its_channel() {
    let dir = tempfile::tempdir().unwrap();
    let node = node_over_with(dir.path(), &ais_capture(), AIS_A_HZ, None).await;
    let c = classify_span(&node, AIS_A_HZ, 25_000, 2_000_000_000).await;
    assert_eq!(outcome(&c, "ais_decode"), Some(Outcome::Proved), "{c:?}");
    let label = c
        .labels
        .iter()
        .find(|l| l.layer == 2 && l.name == "AIS")
        .unwrap_or_else(|| panic!("no AIS label: {c:?}"));
    // The file repeats, so the 2 s span holds more than the three reports.
    assert!(
        label.evidence.starts_with("decode ais_decode: ")
            && label
                .evidence
                .ends_with(" AIS frames CRC-clean; first MMSI 503000001 type 1"),
        "{label:?}"
    );
}

/// `Op::Classify` over the first 2 s of `file0`: the measured features it answers.
async fn classify_features(node: &Node, center_hz: u64, bandwidth_hz: u64) -> FeatureRecord {
    let selection = Selection {
        source: SourceId("file0".into()),
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(2_000_000_000),
        },
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(bandwidth_hz),
    };
    match node.apply(Op::Classify { selection }).await {
        Ok(OpResult::Classification { features, .. }) => *features.expect("layer 1 measured"),
        other => panic!("expected a classification, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_answers_the_measured_features_as_fields() {
    let dir = tempfile::tempdir().unwrap();
    let mut iq = nbfm_modulate(&speech_like(48_000, 3.0), 48_000, 48_000, 2_500.0, 0.0);
    awgn(&mut iq, 25.0, 5);
    let node = node_over(dir.path(), &iq).await;
    let f = classify_features(&node, CENTER, 20_000).await;
    assert!(f.bandwidth_hz.0 > 0, "{f:?}");
    // As sent: 2500 Hz x 0.5 x 0.408 (three tones over 3) x 0.770 (the tremolo) x 0.707
    // (on half the time) is 278 Hz RMS.
    let rms = f.audio_rms_hz.expect("audio_rms_hz");
    assert!((200..2_500).contains(&rms.0), "{f:?}");
    assert!(f.power99_hz.is_some_and(|w| w.0 > 0), "{f:?}");
    assert_eq!(f.ssb, None, "{f:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classify_answers_the_ssb_side_and_dial() {
    // The voice-like fixture of layer1.rs: 700 + 1900 Hz plus a weak 2700 Hz line.
    let audio: Vec<f32> = tone(48_000, 48_000, 700.0, 0.7)
        .iter()
        .zip(tone(48_000, 48_000, 1_900.0, 0.3))
        .zip(tone(48_000, 48_000, 2_700.0, 0.15))
        .map(|((a, b), c)| a + b + c)
        .collect();
    for (usb, side) in [(true, Sideband::Usb), (false, Sideband::Lsb)] {
        let dir = tempfile::tempdir().unwrap();
        let mut iq = ssb_modulate(&audio, 48_000, 48_000, usb, 0.0);
        awgn(&mut iq, 20.0, 9);
        let node = node_over(dir.path(), &iq).await;
        let f = classify_features(&node, CENTER, 48_000).await;
        let ssb = f.ssb.unwrap_or_else(|| panic!("no ssb feature: {f:?}"));
        assert_eq!(ssb.sideband, side, "{f:?}");
        // The suppressed carrier sits at the block centre.
        assert!(ssb.dial_hz.0.abs_diff(CENTER) <= 250, "{f:?}");
    }
}
