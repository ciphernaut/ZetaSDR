//! The `watch` job: a controller over `fft → detect` that identifies each new signal in
//! its band, keeps the proved decoder (in its capture, or on a free source) and owns
//! what it starts. Run over 1.024 MHz file sources (under the channel bank's 2 Msps
//! threshold) carrying a 1200-baud POCSAG page, an FSK burst no row proves, or noise,
//! 300 kHz above the capture's centre and repeating every 2 s.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use num_complex::Complex;
use serde_json::Value;
use tokio::sync::broadcast;
use zeta_core::capture::{CaptureMeta, write_cf32};
use zeta_core::graph::{Edge, Graph, Node as GraphNode, NodeId};
use zeta_core::job::JobState;
use zeta_core::knowledge::{Allocation, KnowledgeProvider, Signature};
use zeta_core::node::{Node, NodeConfig, NodeError};
use zeta_core::ops::{JobKind, Op, OpResult};
use zeta_core::port::{IqBlock, IqReceiver, Port, PortError, Tuning};
use zeta_core::stage::{
    Backend, PassthroughStage, Stage, StageContext, StageError, StageRegistry, StageSpec,
};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{
    Capabilities, Hz, JobId, Provenance, SourceId, StreamId, StreamKind, Timestamp,
};
use zeta_source_file::{FileOpts, FileSource};

mod common;
use common::until;

const RATE_HZ: u32 = 1_024_000;
/// A well-known POCSAG centre: the burst sits here, so `pocsag_decode` is tried first.
const POCSAG_HZ: u64 = 148_637_500;
const OFFSET_HZ: u64 = 300_000;
/// The capture's centre: the burst is [`OFFSET_HZ`] above it.
const CENTER_HZ: u64 = POCSAG_HZ - OFFSET_HZ;
/// One burst per this many samples (2 s).
const CYCLE: usize = 2 * RATE_HZ as usize;
/// The detector's timing for the tests' time scale: a 2 s cycle stays one signal.
const PERSIST_MS: u64 = 1_500;
const GONE_MS: u64 = 4_000;
/// The re-adoption tests' `gone_ms`: a wider margin for a re-adopted decoder's signal to be
/// seen again on a loaded host (the semantics are those of [`GONE_MS`]).
const READOPT_GONE_MS: u64 = 6_000;

/// Each node runs real-time sources and the watch timing is process-wide: one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixtures {
    _dir: tempfile::TempDir,
    /// The POCSAG page every 2 s.
    pocsag: PathBuf,
    /// A random 2400-baud GFSK burst every 2 s: no row proves it.
    fsk: PathBuf,
    /// The rows of the in-crate decoders with a 1500 ms dwell, for the FSK test's pace.
    quick_modes: PathBuf,
    /// Eight CRC-framed 4800-baud FSK frames every 2 s: [`FRAME_ROW`] proves them.
    framed: PathBuf,
    /// [`Fixtures::quick_modes`] and [`FRAME_ROW`].
    frame_modes: PathBuf,
    /// Three pages at [`SPAN_OFFSETS_HZ`] in a [`SPAN_LOOP`] loop, each every 2 s, the
    /// third only in the loop's seconds 6-14.
    pocsag3: PathBuf,
    /// `pocsag3`'s loop with its pages at [`KNOWN_OFFSETS_HZ`]: none on `pocsag_decode`'s
    /// listed centre, the third (the register's channel) only in the loop's seconds 6-14.
    known3: PathBuf,
    /// The page at [`OFFSET_HZ`] beside the GFSK burst at [`FSK_BESIDE_HZ`], every 2 s.
    pocsag_fsk: PathBuf,
    /// A GFSK burst about 60 kHz wide at [`FSK_BESIDE_HZ`] every 2 s, at the suite's noise.
    wide: PathBuf,
    /// The page at [`OFFSET_HZ`] every 2 s beside a continuous band of shaped noise
    /// [`NOISE_BAND_HZ`] wide at [`NOISE_OFFSET_HZ`]: it fits `pocsag_decode`'s width and
    /// decodes nothing.
    noise12k: PathBuf,
}

/// The span tests' pages, above the capture's centre.
const SPAN_OFFSETS_HZ: [u64; 3] = [200_000, 300_000, 400_000];
/// The known-rank test's pages, above the capture's centre: two unknown pages below
/// [`OFFSET_HZ`] (`pocsag_decode`'s listed centre, where no page sits) and the register's
/// channel above it, which comes on air only after the slot is taken.
const KNOWN_OFFSETS_HZ: [u64; 3] = [150_000, 200_000, 400_000];
/// The span fixture's loop (20 s): ten page cycles.
const SPAN_LOOP: usize = 10 * CYCLE;
/// The cycles of [`SPAN_LOOP`] the third page is in (seconds 6-14).
const SPAN_THIRD_CYCLES: std::ops::Range<usize> = 3..7;
/// Where `pocsag_fsk`'s GFSK burst sits above the capture's centre.
const FSK_BESIDE_HZ: u64 = 100_000;

/// The frame row of the frame-row watch test, at [`POCSAG_HZ`].
const FRAME_ROW: &str = "fsk_test_frames";
const FRAME_BAUD: u32 = 4_800;

/// The frame row's framing: a 16-bit sync, a fixed 272-bit frame, a CRC-16/CCITT.
fn frame_framing() -> Value {
    serde_json::json!({"sync": {"hex": "2dd4", "bits": 16}, "length": {"fixed_bits": 272},
        "crc": "crc16-ccitt"})
}

/// The frame row (as `tests/frame_rows.rs`) on the fixtures' signal centre, with a 4 s
/// dwell.
fn frame_row() -> Value {
    serde_json::json!({
        "id": FRAME_ROW,
        "name": "FSK test frames",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [POCSAG_HZ]},
        "modulation": ["fsk", "fm"],
        "label": "FSK frames",
        "protocol": "frame",
        "decoder": {
            "kind": "frame",
            "demod": {"modulation": "fsk", "symbol_rate_baud": FRAME_BAUD, "order": 2,
                "tone_spacing_hz": null},
            "framing": frame_framing(),
            "parser": "opaque"
        },
        "event": {
            "schema": {"type": "object", "properties": {
                "protocol": {"type": "string"},
                "sync": {"type": "string"},
                "length_bytes": {"type": "integer"},
                "bytes": {"type": "string"},
                "crc_ok": {"type": "boolean"},
                "payload": {"type": "string"}
            }},
            "summary": "frame {length_bytes} B"
        },
        "identify": {"proof": "field", "field": "crc_ok", "min_events": 1, "dwell_ms": 4_000,
            "min_span_ms": 1000, "quick": "frame"},
        "catalogue": []
    })
}

fn fixtures() -> &'static Fixtures {
    static F: OnceLock<Fixtures> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let page = zeta_dsp::synth::pocsag_packet_iq(
            1_234_567,
            3,
            "HELLO ZETA",
            1200,
            RATE_HZ,
            OFFSET_HZ as f64,
        );
        let pocsag = write(dir.path(), "pocsag", &cycle(page.clone(), 1), CENTER_HZ);
        let burst = fsk_burst(OFFSET_HZ, FSK_BAUD, FSK_DEVIATION_HZ);
        let fsk = write(dir.path(), "fsk", &cycle(burst, 2), CENTER_HZ);
        let pocsag3 = write(dir.path(), "pocsag3", &span_loop(), CENTER_HZ);
        let known3 = span_loop_at(KNOWN_OFFSETS_HZ);
        let known3 = write(dir.path(), "known3", &known3, CENTER_HZ);
        let narrow = fsk_burst(FSK_BESIDE_HZ, NARROW_FSK_BAUD, NARROW_FSK_DEVIATION_HZ);
        let beside = cycle_at(sum(&[&page, &narrow]), 4, SPAN_FSK_SNR_DB);
        let pocsag_fsk = write(dir.path(), "pocsag_fsk", &beside, CENTER_HZ);
        let burst = fsk_burst(FSK_BESIDE_HZ, WIDE_FSK_BAUD, WIDE_FSK_DEVIATION_HZ);
        let wide = write(dir.path(), "wide", &cycle(burst, 6), CENTER_HZ);
        let noise12k = write(dir.path(), "noise12k", &noise_beside(&page), CENTER_HZ);
        let quick_modes = dir.path().join("modes");
        std::fs::create_dir_all(&quick_modes).unwrap();
        for (file, text) in zeta_core::modes::ModeRegistry::embedded() {
            let mut row: Value = serde_json::from_str(text).unwrap();
            if row["decoder"]["kind"] != "graph"
                || row["band"]["bandwidth_hz"].as_u64() > Some(12_500)
            {
                continue;
            }
            row["identify"]["dwell_ms"] = 1_500.into();
            let name = Path::new(&file).file_name().unwrap().to_owned();
            std::fs::write(quick_modes.join(name), row.to_string()).unwrap();
        }
        let params = serde_json::json!({"family": "framing", "modulation": "fsk",
            "symbol_rate_baud": FRAME_BAUD, "deviation_hz": 2400.0, "frames": 8,
            "body_bytes": 32, "seed": 7, "framing": frame_framing(), "repeat": 1,
            "offset_hz": OFFSET_HZ as f64});
        let (spec, imp) =
            zeta_dsp::synth::parse_params(params.as_object().unwrap().clone()).unwrap();
        let frames = zeta_dsp::synth::synthesise(&spec, &imp, RATE_HZ, CENTER_HZ);
        let framed = write(dir.path(), "framed", &cycle(frames, 3), CENTER_HZ);
        let frame_modes = dir.path().join("frame_modes");
        std::fs::create_dir_all(&frame_modes).unwrap();
        for entry in std::fs::read_dir(&quick_modes).unwrap() {
            let p = entry.unwrap().path();
            std::fs::copy(&p, frame_modes.join(p.file_name().unwrap())).unwrap();
        }
        let row = frame_row().to_string();
        std::fs::write(frame_modes.join(format!("{FRAME_ROW}.json")), row).unwrap();
        Fixtures {
            _dir: dir,
            pocsag,
            fsk,
            quick_modes,
            framed,
            frame_modes,
            pocsag3,
            known3,
            pocsag_fsk,
            wide,
            noise12k,
        }
    })
}

/// `noise12k`'s band of shaped noise: its width and where it sits above the centre.
const NOISE_BAND_HZ: u64 = 12_000;
const NOISE_OFFSET_HZ: u64 = 350_000;
/// The noise band's power against the page's (both well over the floor).
const NOISE_BAND_POWER: f64 = 0.5;
/// The low-pass shaping the noise band, and the noise segment tiled over a cycle.
const NOISE_TAPS: usize = 1_025;
const NOISE_SEGMENT: usize = CYCLE / 8;

/// The `noise12k` cycle: `page` at its start, a continuous band of white noise through a
/// [`NOISE_BAND_HZ`]/2 low-pass mixed to [`NOISE_OFFSET_HZ`], and the span fixtures'
/// white noise over all.
fn noise_beside(page: &[Complex<f32>]) -> Vec<Complex<f32>> {
    let mut white = vec![Complex::new(0.0f32, 0.0); NOISE_SEGMENT + NOISE_TAPS];
    zeta_dsp::synth::awgn(&mut white, 0.0, 9);
    let taps = zeta_dsp::util::lowpass_taps(NOISE_BAND_HZ as f64 / 2.0, RATE_HZ as f64, NOISE_TAPS);
    // The filter's start-up dropped: the segment is the settled band.
    let band = zeta_dsp::util::fir_decimate(&white, &taps, 1).split_off(NOISE_TAPS);
    let power = band.iter().map(|s| s.norm_sqr() as f64).sum::<f64>() / band.len() as f64;
    let gain = (NOISE_BAND_POWER / power).sqrt() as f32;
    let mut out: Vec<Complex<f32>> = band.iter().cycle().take(CYCLE).map(|s| s * gain).collect();
    mix(&mut out, NOISE_OFFSET_HZ as f64);
    for (o, p) in out.iter_mut().zip(page) {
        *o += *p;
    }
    zeta_dsp::synth::awgn(&mut out, SPAN3_SNR_DB, 10);
    out
}

/// The suite's GFSK burst: 2400 baud, 3 kHz deviation.
const FSK_BAUD: u32 = 2_400;
const FSK_DEVIATION_HZ: f64 = 3_000.0;
/// `pocsag_fsk`'s GFSK burst: narrow enough (about 4 kHz) that no 12.5 kHz row fits it.
const NARROW_FSK_BAUD: u32 = 1_200;
const NARROW_FSK_DEVIATION_HZ: f64 = 1_000.0;
/// The `wide` fixture's GFSK burst: about 60 kHz (Carson), far wider than any 12.5 or
/// 25 kHz row's tolerant fit.
const WIDE_FSK_BAUD: u32 = 9_600;
const WIDE_FSK_DEVIATION_HZ: f64 = 20_000.0;
/// The span fixtures' noise, under each fixture's mean power: each page stands about
/// 34 dB over the floor in a detector bin, where the detector reads it 13-14 kHz wide.
/// (The suite's 20 dB leaves the lone page 50 dB up, its skirts read 19-25 kHz wide, and
/// no 12.5 kHz row fits it; much quieter, its two FSK tones read as two narrow runs.)
const SPAN3_SNR_DB: f32 = 8.0;
const SPAN_FSK_SNR_DB: f32 = 6.0;

/// A random one-second GFSK burst (no row proves it) `offset_hz` above the centre.
fn fsk_burst(offset_hz: u64, baud: u32, deviation_hz: f64) -> Vec<Complex<f32>> {
    let mut state = 0x5eed_u64;
    let symbols: Vec<u8> = (0..baud)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 63) as u8
        })
        .collect();
    let mut burst = zeta_dsp::synth::gfsk_modulate(&symbols, 2, baud, deviation_hz, RATE_HZ);
    mix(&mut burst, offset_hz as f64);
    burst
}

/// The sample-wise sum of `parts`, as long as the longest.
fn sum(parts: &[&[Complex<f32>]]) -> Vec<Complex<f32>> {
    let len = parts.iter().map(|p| p.len()).max().unwrap_or(0);
    let mut out = vec![Complex::new(0.0f32, 0.0); len];
    for p in parts {
        for (o, s) in out.iter_mut().zip(p.iter()) {
            *o += *s;
        }
    }
    out
}

/// The step between `pocsag3`'s page addresses: one batch of frames, so each page sits in
/// the suite page's frame and the detector reads all three alike (a page in frame 0
/// reads 3 kHz wide at the moment the detector announces it).
const SPAN_ADDRESS_STEP: u32 = 8;

/// The `pocsag3` loop: a page at each of [`SPAN_OFFSETS_HZ`] (its own address) at the
/// start of every cycle, the third only in [`SPAN_THIRD_CYCLES`], white noise over all.
fn span_loop() -> Vec<Complex<f32>> {
    span_loop_at(SPAN_OFFSETS_HZ)
}

/// [`span_loop`] with its pages at `offsets_hz`.
fn span_loop_at(offsets_hz: [u64; 3]) -> Vec<Complex<f32>> {
    let pages: Vec<Vec<Complex<f32>>> = offsets_hz
        .iter()
        .enumerate()
        .map(|(n, off)| {
            zeta_dsp::synth::pocsag_packet_iq(
                1_234_567 + SPAN_ADDRESS_STEP * n as u32,
                3,
                "HELLO ZETA",
                1200,
                RATE_HZ,
                *off as f64,
            )
        })
        .collect();
    let two = sum(&[&pages[0], &pages[1]]);
    let three = sum(&[&pages[0], &pages[1], &pages[2]]);
    let mut out = vec![Complex::new(0.0f32, 0.0); SPAN_LOOP];
    for c in 0..SPAN_LOOP / CYCLE {
        let burst = match SPAN_THIRD_CYCLES.contains(&c) {
            true => &three,
            false => &two,
        };
        assert!(burst.len() < CYCLE, "burst {} samples", burst.len());
        out[c * CYCLE..c * CYCLE + burst.len()].copy_from_slice(burst);
    }
    zeta_dsp::synth::awgn(&mut out, SPAN3_SNR_DB, 5);
    out
}

/// `burst` at the start of a [`CYCLE`], the rest silence, with white noise over all.
fn cycle(burst: Vec<Complex<f32>>, seed: u64) -> Vec<Complex<f32>> {
    cycle_at(burst, seed, 20.0)
}

/// [`cycle`] with the noise `snr_db` under the cycle's mean power.
fn cycle_at(mut burst: Vec<Complex<f32>>, seed: u64, snr_db: f32) -> Vec<Complex<f32>> {
    assert!(burst.len() < CYCLE, "burst {} samples", burst.len());
    burst.resize(CYCLE, Complex::new(0.0, 0.0));
    zeta_dsp::synth::awgn(&mut burst, snr_db, seed);
    burst
}

/// Shift `iq` up by `offset_hz`.
fn mix(iq: &mut [Complex<f32>], offset_hz: f64) {
    for (n, s) in iq.iter_mut().enumerate() {
        let cycles = offset_hz * n as f64 / RATE_HZ as f64;
        let ph = 2.0 * std::f64::consts::PI * cycles.fract();
        *s *= Complex::from_polar(1.0, ph as f32);
    }
}

fn write(dir: &Path, stem: &str, iq: &[Complex<f32>], center_hz: u64) -> PathBuf {
    let meta = CaptureMeta {
        sample_rate_hz: Hz(RATE_HZ as u64),
        center_hz: Hz(center_hz),
        start: Timestamp(0),
        annotations: Vec::new(),
    };
    write_cf32(dir, stem, &meta, iq).expect("write fixture")
}

/// Stands in for `zeta-ext`'s `sink_sondehub`: an event input and no outputs, reading
/// until its input closes.
struct FakeSink(StageSpec);

#[async_trait]
impl Stage for FakeSink {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<zeta_core::types::StreamId>,
        _bus: Arc<StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        assert!(outputs.is_empty(), "a sink has no output streams");
        let mut rx = inputs.remove(0);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                r = rx.recv() => if let Err(broadcast::error::RecvError::Closed) = r {
                    return Ok(());
                },
            }
        }
    }
}

/// The failing decoder stage of [`FAIL_ROW`]: it runs [`FAIL_AFTER`], then fails.
const FAIL_STAGE: &str = "fail_decode";
/// How long [`FAIL_STAGE`] runs before it fails: past the watch's start of it.
const FAIL_AFTER: Duration = Duration::from_millis(1_000);

/// A decoder stage that fails [`FAIL_AFTER`] after it starts.
struct Failing(StageSpec);

#[async_trait]
impl Stage for Failing {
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
        _outputs: Vec<zeta_core::types::StreamId>,
        _bus: Arc<StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            _ = tokio::time::sleep(FAIL_AFTER) => Err(StageError::Failed("test: fails".into())),
        }
    }
}

/// The row of the dwell-scale tests, at [`POCSAG_HZ`]: tried first there (priority 1), its
/// own dwell [`LATE_DWELL_MS`], its decoder [`LATE_STAGE`].
const LATE_ROW: &str = "late_test";
/// The decoder stage of [`LATE_ROW`]: its first event comes [`LATE_AFTER`] after it starts.
const LATE_STAGE: &str = "late_decode";
/// [`LATE_ROW`]'s own `identify.dwell_ms`: shorter than [`LATE_AFTER`], so a dwell of 1x
/// misses the proof and one of 3x catches it.
const LATE_DWELL_MS: u64 = 1_000;
const LATE_AFTER: Duration = Duration::from_millis(2_000);

/// A decoder that, like a weak sonde's, gives its first frame only [`LATE_AFTER`] after it
/// starts, then one per input frame.
struct Late(StageSpec);

#[async_trait]
impl Stage for Late {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<zeta_core::types::StreamId>,
        bus: Arc<StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        let start = tokio::time::Instant::now();
        let mut rx = inputs.remove(0);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                r = rx.recv() => match r {
                    Ok(f) if start.elapsed() >= LATE_AFTER => {
                        let ev = serde_json::json!({"protocol": "late"});
                        bus.publish(Frame::new(outputs[0].clone(), f.provenance, Payload::Event(ev)));
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            }
        }
    }
}

/// A modes directory under `dir`: [`Fixtures::quick_modes`]' rows at a 300 ms dwell (so a
/// run that tries them stays short, scaled or not), with [`LATE_ROW`] when `late`.
fn short_modes(dir: &Path, late: bool) -> PathBuf {
    let modes = dir.join("short_modes");
    std::fs::create_dir_all(&modes).unwrap();
    for entry in std::fs::read_dir(&fixtures().quick_modes).unwrap() {
        let p = entry.unwrap().path();
        let mut row: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        row["identify"]["dwell_ms"] = 300.into();
        std::fs::write(modes.join(p.file_name().unwrap()), row.to_string()).unwrap();
    }
    if !late {
        return modes;
    }
    let late = serde_json::json!({
        "id": LATE_ROW,
        "name": "Late proof",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [POCSAG_HZ]},
        "modulation": ["fsk", "fm"],
        "label": "Late",
        "protocol": "late",
        "decoder": {
            "kind": "graph",
            "nodes": [
                {"id": "channel", "kind": "channel", "params": {"center_hz": "$center_hz",
                    "bandwidth_hz": "$bandwidth_hz", "out_rate_hz": "$out_rate_hz"}},
                {"id": "decode", "kind": LATE_STAGE, "params": {}}
            ],
            "edges": [{"from": "channel", "to": "decode", "kind": "iq"}]
        },
        "event": {"schema": {"type": "object", "properties": {"protocol": {"type": "string"}}},
            "summary": "late frame"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": LATE_DWELL_MS,
            "min_span_ms": 1000, "quick": null, "priority": 1},
        "catalogue": []
    });
    std::fs::write(modes.join(format!("{LATE_ROW}.json")), late.to_string()).unwrap();
    modes
}

/// While set, a [`HoldStop`] stage that was cancelled waits for it to clear before it
/// ends: its run's teardown (the lease still held) lasts as long as a test needs. Set
/// through [`hold_stops`] only.
static HOLD_STOPS: AtomicBool = AtomicBool::new(false);

/// [`HOLD_STOPS`] set while this lives: cleared when released or dropped, so a test
/// that panics leaves no later test held.
struct HoldStops;

impl HoldStops {
    fn release(&self) {
        HOLD_STOPS.store(false, Ordering::SeqCst);
    }
}

impl Drop for HoldStops {
    fn drop(&mut self) {
        self.release();
    }
}

fn hold_stops() -> HoldStops {
    HOLD_STOPS.store(true, Ordering::SeqCst);
    HoldStops
}

/// A real stage (`pocsag_decode` in the tests) whose end after a cancel waits while
/// [`HOLD_STOPS`] is set.
struct HoldStop(Arc<dyn Stage>);

#[async_trait]
impl Stage for HoldStop {
    fn spec(&self) -> &StageSpec {
        self.0.spec()
    }
    fn backend(&self) -> Backend {
        self.0.backend()
    }
    fn outputs_for(&self, params: &Value) -> Vec<StreamKind> {
        self.0.outputs_for(params)
    }
    fn check_params(&self, params: &Value) -> Result<(), String> {
        self.0.check_params(params)
    }
    async fn run(
        &self,
        params: Value,
        inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<zeta_core::types::StreamId>,
        bus: Arc<StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let own = tokio_util::sync::CancellationToken::new();
        let run = self.0.run(params, inputs, outputs, bus, own.clone(), ctx);
        tokio::pin!(run);
        tokio::select! {
            r = &mut run => r,
            _ = cancel.cancelled() => {
                while HOLD_STOPS.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                own.cancel();
                run.await
            }
        }
    }
}

/// [`registry`] with `pocsag_decode` wrapped in [`HoldStop`].
fn holding_registry() -> StageRegistry {
    let mut dsp = StageRegistry::new();
    zeta_dsp::register_all(&mut dsp);
    let pocsag = dsp
        .select("pocsag_decode", &[Backend::Cpu])
        .expect("pocsag_decode");
    let mut r = StageRegistry::new();
    r.register(Arc::new(HoldStop(pocsag)));
    registry_into(r)
}

/// [`registry`] with `burst_capture` wrapped in [`HoldStop`].
fn capture_holding_registry() -> StageRegistry {
    let mut dsp = StageRegistry::new();
    zeta_dsp::register_all(&mut dsp);
    let capture = dsp
        .select("burst_capture", &[Backend::Cpu])
        .expect("burst_capture");
    let mut r = StageRegistry::new();
    r.register(Arc::new(HoldStop(capture)));
    registry_into(r)
}

fn registry() -> StageRegistry {
    registry_into(StageRegistry::new())
}

/// `r` (whose stages come first) with the tests' stages and the DSP stages.
fn registry_into(mut r: StageRegistry) -> StageRegistry {
    r.register(Arc::new(PassthroughStage::new()));
    r.register(Arc::new(Failing(StageSpec {
        kind: FAIL_STAGE,
        inputs: vec![StreamKind::Iq],
        outputs: vec![StreamKind::Event],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    r.register(Arc::new(Late(StageSpec {
        kind: LATE_STAGE,
        inputs: vec![StreamKind::Iq],
        outputs: vec![StreamKind::Event],
        params_schema: schemars::json_schema!({"type": "object"}),
    })));
    r.register(Arc::new(FakeSink(StageSpec {
        kind: "sink_sondehub",
        inputs: vec![StreamKind::Event],
        outputs: vec![],
        params_schema: schemars::json_schema!({
            "type": "object",
            "required": ["callsign"],
            "properties": {"callsign": {"type": "string"}}
        }),
    })));
    zeta_dsp::register_all(&mut r);
    r
}

/// A port that is a file source but for a switch replacing its samples with noise
/// (the burst stops; the noise floor stays).
struct Muting {
    inner: Arc<FileSource>,
    tx: broadcast::Sender<IqBlock>,
    muted: Arc<AtomicBool>,
}

impl Muting {
    fn new(inner: Arc<FileSource>, muted: bool) -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        let flag = Arc::new(AtomicBool::new(muted));
        let mut rx = inner.subscribe();
        let (out, on) = (tx.clone(), flag.clone());
        tokio::spawn(async move {
            let mut seed = 7;
            loop {
                match rx.recv().await {
                    Ok(mut b) => {
                        if on.load(Ordering::Relaxed) {
                            let mut v = vec![Complex::new(0.0f32, 0.0); b.samples.len()];
                            seed += 1;
                            zeta_dsp::synth::awgn(&mut v, 21.0, seed);
                            b.samples = v.into();
                        }
                        let _ = out.send(b);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        Arc::new(Muting {
            inner,
            tx,
            muted: flag,
        })
    }

    fn mute(&self) {
        self.muted.store(true, Ordering::Relaxed);
    }
}

#[async_trait]
impl Port for Muting {
    fn id(&self) -> &SourceId {
        self.inner.id()
    }
    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        self.inner.tune(t).await
    }
    fn current(&self) -> Option<Tuning> {
        self.inner.current()
    }
    fn subscribe(&self) -> IqReceiver {
        self.tx.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.inner.fault()
    }
    async fn idle(&self) {
        self.inner.idle().await
    }
}

/// A looping, real-time, tunable (±2 MHz) file source `id` of `meta`, not yet started.
fn file_source(id: &str, meta: &Path) -> Arc<FileSource> {
    file_source_with(id, meta, true)
}

/// [`file_source`], tunable or not: an untunable one answers every tune with the
/// recording's own band, so a job on another band inside it decodes the burst.
fn file_source_with(id: &str, meta: &Path, tunable: bool) -> Arc<FileSource> {
    let opts = FileOpts {
        realtime: true,
        block_samples: 16_384,
        repeat: true,
        tune_range: tunable.then_some((Hz(CENTER_HZ - 2_000_000), Hz(CENTER_HZ + 2_000_000))),
    };
    Arc::new(FileSource::open(SourceId(id.into()), meta, opts).unwrap())
}

/// A node over `ports` (each source started once the node subscribed), with the node's
/// classifiers and `modes_dir`'s rows.
async fn node_over(
    dir: &Path,
    ports: Vec<(Arc<dyn Port>, Arc<FileSource>)>,
    modes_dir: Option<&Path>,
) -> Node {
    node_over_with(dir, ports, modes_dir, registry()).await
}

/// [`node_over`] with the stages `stages`.
async fn node_over_with(
    dir: &Path,
    ports: Vec<(Arc<dyn Port>, Arc<FileSource>)>,
    modes_dir: Option<&Path>,
    stages: StageRegistry,
) -> Node {
    let cfg = NodeConfig {
        ring_seconds: 4.0,
        modes_dir: modes_dir.map(Path::to_path_buf),
        handlers_dir: None,
        ..common::cfg(dir, true)
    };
    let srcs: Vec<Arc<FileSource>> = ports.iter().map(|(_, s)| s.clone()).collect();
    let node = Node::open(cfg, stages, ports.into_iter().map(|(p, _)| p).collect())
        .await
        .unwrap();
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        node.add_classifier(c);
    }
    for s in srcs {
        s.start();
    }
    node
}

/// A node over one source `rx` of `meta`, muted from the start when `muted`.
async fn node_on(dir: &Path, meta: &Path, muted: bool) -> (Node, Arc<Muting>) {
    let src = file_source("rx", meta);
    let port = Muting::new(src.clone(), muted);
    let node = node_over(dir, vec![(port.clone(), src)], None).await;
    (node, port)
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

/// The watch's graph for the capture with `detect` params `params` (persist and gone
/// timing for the tests unless given).
fn watch_graph(node: &Node, mut params: Value) -> Graph {
    let mut g = JobKind::Watch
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
    for (k, v) in [("persist_ms", PERSIST_MS), ("gone_ms", GONE_MS)] {
        if params.get(k).is_none() {
            params[k] = v.into();
        }
    }
    let detect = g.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params = params;
    g
}

/// Start a watch over the whole capture of `rx` with `detect` params `params`.
async fn start_watch(node: &Node, params: Value) -> JobId {
    let g = watch_graph(node, params);
    node.job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap()
}

/// Every event the watch's event stream carries from now on, across restarts.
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
    /// Collect `job`'s events on `node` (re-subscribing after a restart of the job).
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

    /// The `watch` events in `state` so far.
    fn watch(&self, state: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["protocol"] == "watch" && e["state"] == state)
            .cloned()
            .collect()
    }

    fn signals(&self) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["protocol"] == "signal")
            .cloned()
            .collect()
    }

    fn all(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

fn record(node: &Node, id: &JobId) -> Option<zeta_core::job::JobRecord> {
    node.job_list().into_iter().find(|r| &r.id == id)
}

fn state(node: &Node, id: &JobId) -> Option<JobState> {
    record(node, id).map(|r| r.state)
}

fn running(node: &Node) -> Vec<(String, String)> {
    node.job_list()
        .into_iter()
        .filter(|r| r.state == JobState::Running)
        .map(|r| (r.id.0, r.kind))
        .collect()
}

/// The decoders `watch.decoding` lists.
fn decoding(node: &Node, watch: &JobId) -> Vec<Value> {
    node.job_context(watch)
        .and_then(|c| c["watch"]["decoding"].as_array().cloned())
        .unwrap_or_default()
}

/// Wait for the watch's `decoding` event and return the decoder's id.
async fn decoded(node: &Node, events: &Events, watch: &JobId) -> JobId {
    until("a decoding event", Duration::from_secs(40), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let e = &events.watch("decoding")[0];
    let job = JobId(e["job"].as_str().unwrap().into());
    until("watch.decoding lists it", Duration::from_secs(5), || {
        decoding(node, watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str())
    })
    .await;
    job
}

/// Stop every running job, then check the node holds nothing on `rx`.
async fn stop_all(node: &Node) {
    for (id, _) in running(node) {
        let _ = node.job_stop(&JobId(id)).await;
    }
    until("no lease on rx", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_signal_is_identified_and_the_proved_decoder_kept() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let all = events.all();
    eprintln!("{all:#?}");
    let identifying = events.watch("identifying");
    assert_eq!(identifying.len(), 1, "{all:#?}");
    let d = &events.watch("decoding")[0];
    let at = |e: &Value| all.iter().position(|x| x == e).unwrap();
    assert!(at(&identifying[0]) < at(d), "{all:#?}");
    assert_eq!(d["mode"], "pocsag_decode", "{d}");
    assert_eq!(d["placed"], "capture", "{d}");
    assert_eq!(d["source"], "rx", "{d}");
    assert!(d["signal"]["center_hz"].is_u64(), "{d}");
    assert!(
        d["summary"].as_str().unwrap().contains("pocsag_decode"),
        "{d}"
    );
    // The detector's own announcement came first, on the same stream.
    let new = events.signals();
    assert!(new.iter().any(|s| s["state"] == "new"), "{all:#?}");

    let rec = record(&node, &job).expect("decoder listed");
    assert_eq!(rec.kind, "pocsag_decode");
    assert_eq!(rec.state, JobState::Running);
    assert_eq!(rec.owner, None, "a kept decoder is an ordinary job");
    assert!(
        rec.tuning.center_hz.0.abs_diff(POCSAG_HZ) <= 6_000,
        "{:?}",
        rec.tuning
    );
    let ctx = node.job_context(&watch).unwrap();
    let d0 = &ctx["watch"]["decoding"][0];
    assert_eq!(d0["job"], job.0.as_str(), "{ctx}");
    assert_eq!(d0["mode"], "pocsag_decode", "{ctx}");
    assert_eq!(d0["source"], "rx", "{ctx}");
    assert!(d0["since_ns"].is_u64(), "{ctx}");
    assert!(ctx["watch"]["current"].is_null(), "{ctx}");
    let signals = ctx["watch"]["signals"].as_array().unwrap();
    assert_eq!(signals.len(), 1, "{ctx}");
    assert_eq!(signals[0]["handled"], true, "{ctx}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_inside_another_jobs_band_is_ignored() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    // An operator's job on the burst's band, inside the watch's capture.
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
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
    assert!(matches!(node.apply(op).await, Ok(OpResult::Job(_))));
    until(
        "the detector announces the burst",
        Duration::from_secs(15),
        || events.signals().iter().any(|s| s["state"] == "new"),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let all = events.all();
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    let ctx = node.job_context(&watch).unwrap();
    assert!(
        ctx["watch"]["signals"].as_array().unwrap().is_empty(),
        "{ctx}"
    );
    assert!(ctx["watch"]["current"].is_null(), "{ctx}");
    stop_all(&node).await;
}

/// Start a watch on `band` (inside the capture) with `detect` params `params`.
async fn start_watch_on(node: &Node, band: Tuning, params: Value) -> JobId {
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            band,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    let mut params = params;
    for (k, v) in [("persist_ms", PERSIST_MS), ("gone_ms", GONE_MS)] {
        if params.get(k).is_none() {
            params[k] = v.into();
        }
    }
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params = params;
    node.job_start("watch", rx(), band, g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_narrow_watch_sees_only_its_own_band_of_a_wider_capture() {
    // Seen live 2026-11-05: a 154 kHz watch in a 6 MHz capture announced signals 4 MHz away.
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let narrow = |center_hz| Tuning {
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(150_000),
    };
    // The capture held at the recording's band, as a pin or a wide job holds a radio.
    let pin = Op::SourcePin {
        source: rx(),
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
        replace: vec![],
    };
    node.apply(pin).await.unwrap();
    // On the burst: the control. 300 kHz under the centre: nothing transmits there.
    let on = start_watch_on(&node, narrow(POCSAG_HZ), serde_json::json!({})).await;
    let off = start_watch_on(&node, narrow(CENTER_HZ - OFFSET_HZ), serde_json::json!({})).await;
    let (on_events, off_events) = (Events::of(&node, &on), Events::of(&node, &off));
    until(
        "the watch on the burst announces it",
        Duration::from_secs(15),
        || on_events.signals().iter().any(|s| s["state"] == "new"),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let all = off_events.all();
    assert!(off_events.signals().is_empty(), "{all:#?}");
    assert!(off_events.watch("identifying").is_empty(), "{all:#?}");
    let new = on_events.signals();
    assert!(
        new.iter()
            .all(|s| s["center_hz"].as_u64().unwrap().abs_diff(POCSAG_HZ) <= 75_000),
        "{new:#?}"
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_children_run_inside_the_watch_capture() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let inside = |t: &Tuning| {
        let half = t.bandwidth_hz.0 / 2;
        t.center_hz.0 - half >= CENTER_HZ - RATE_HZ as u64 / 2
            && t.center_hz.0 + half <= CENTER_HZ + RATE_HZ as u64 / 2
    };
    let mut saw_identify = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    while events.watch("decoding").is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no decoding event");
        assert_eq!(port.current(), Some(capture()), "the capture moved");
        let holders = node.lease_holders(&rx());
        assert!(holders.iter().all(|(_, t)| inside(t)), "{holders:?}");
        let identify = node
            .job_list()
            .into_iter()
            .find(|r| r.kind == "identify" && r.state == JobState::Running);
        if let Some(i) = identify {
            assert_eq!(i.owner.as_ref(), Some(&watch), "{i:?}");
            assert!(holders.iter().any(|(j, _)| *j == i.id), "{holders:?}");
            assert!(holders.iter().any(|(j, _)| *j == watch), "{holders:?}");
            saw_identify = true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw_identify, "the identify run was never seen");
    let job = decoded(&node, &events, &watch).await;
    assert_eq!(port.current(), Some(capture()), "the capture moved");
    let holders = node.lease_holders(&rx());
    let ids: Vec<&JobId> = holders.iter().map(|(j, _)| j).collect();
    assert!(ids.contains(&&watch) && ids.contains(&&job), "{holders:?}");
    assert!(holders.iter().all(|(_, t)| inside(t)), "{holders:?}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_signal_is_retried_at_most_three_times() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().fsk);
    // Each retry dwells longer (1, 3, 6 and 6 times each row's dwell): short rows keep
    // the four tries quick.
    let modes = short_modes(dir.path(), false);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&modes),
    )
    .await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let tries = 1 + zeta_core::node::watch::RETRY_MAX as usize;
    until("every try ends unknown", Duration::from_secs(90), || {
        events.watch("unknown").len() >= tries
    })
    .await;
    // Left alone from then on while it persists.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let all = events.all();
    let unknown = events.watch("unknown");
    assert_eq!(unknown.len(), tries, "{all:#?}");
    assert_eq!(events.watch("identifying").len(), tries, "{all:#?}");
    assert!(events.watch("decoding").is_empty(), "{all:#?}");
    for e in &unknown {
        assert!(e["features"]["bandwidth_hz"].is_u64(), "{e}");
        assert!(e["signal"]["center_hz"].is_u64(), "{e}");
        assert!(e["job"].is_string(), "{e}");
    }
    let ctx = node.job_context(&watch).unwrap();
    let s = &ctx["watch"]["signals"][0];
    assert_eq!(s["tries"], tries as u64, "{ctx}");
    assert_eq!(s["handled"], true, "{ctx}");
    // The identify runs and their children are gone with no trace in the history.
    let owned: Vec<_> = node
        .job_list()
        .into_iter()
        .filter(|r| r.owner.is_some())
        .collect();
    assert!(owned.is_empty(), "{owned:#?}");
    assert_eq!(running(&node), [(watch.0.clone(), "watch".to_string())]);
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// A row whose proof comes only after more than its own dwell (a weak sonde's rare frame)
/// is missed by the watch's first identify of the signal and proved by its retry, whose
/// dwell is three times the row's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proof_later_than_the_dwell_is_missed_first_and_proved_on_the_retry() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let modes = short_modes(dir.path(), true);
    let src = file_source("rx", &fixtures().fsk);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&modes),
    )
    .await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    decoded(&node, &events, &watch).await;
    let all = events.all();
    assert_eq!(events.watch("unknown").len(), 1, "{all:#?}");
    assert_eq!(events.watch("identifying").len(), 2, "{all:#?}");
    assert_eq!(events.watch("decoding")[0]["mode"], LATE_ROW, "{all:#?}");
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// An identify started by hand with `dwell_scale` 3 waits three times each row's own
/// dwell, so the late row proves; without it each row's own dwell, so it does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dwell_scale_by_hand_lengthens_each_rows_dwell() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let modes = short_modes(dir.path(), true);
    let src = file_source("rx", &fixtures().fsk);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&modes),
    )
    .await;
    let node = Arc::new(node);
    for (scale, outcome, evidence) in [
        (None, "no_frame", "no late event in 1000 ms"),
        (Some(3), "proved", "decode late_test: "),
    ] {
        let op = Op::JobStart {
            options: Default::default(),
            kind: JobKind::Identify,
            source: rx(),
            center_hz: Hz(POCSAG_HZ),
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
            dwell_scale: scale,
            elastic: false,
            replace: vec![],
            handler: None,
            needs: vec![],
            beside: None,
            choose: None,
        };
        let Ok(OpResult::Job(id)) = node.apply(op).await else {
            panic!("identify did not start");
        };
        let events = Events::of(&node, &id);
        until("identify ends", Duration::from_secs(30), || {
            state(&node, &id) != Some(JobState::Running)
        })
        .await;
        let all = events.all();
        let late = all
            .iter()
            .find(|e| e["protocol"] == "candidate" && e["mode"] == LATE_ROW)
            .unwrap_or_else(|| panic!("{scale:?}: no {LATE_ROW} candidate: {all:#?}"));
        assert_eq!(late["outcome"], outcome, "{scale:?}: {late}");
        let got = late["evidence"].as_str().unwrap_or_default();
        assert!(got.starts_with(evidence), "{scale:?}: {late}");
        stop_all(&node).await;
    }
}

/// A licence register's answer, after `delay`: `rows` when given, else one transmitter
/// licensed for 16K0F1D at the centre of whatever band it is asked about.
struct Register {
    rows: Option<Vec<Allocation>>,
    delay: Duration,
}

impl Register {
    /// One transmitter licensed for 16K0F1D at the centre asked about.
    fn licensed() -> Register {
        Register {
            rows: None,
            delay: Duration::ZERO,
        }
    }

    /// `rows`, whatever it is asked.
    fn with(rows: Vec<Allocation>) -> Register {
        Register {
            rows: Some(rows),
            delay: Duration::ZERO,
        }
    }

    /// [`Register::with`] answering after `delay`.
    fn slow(rows: Vec<Allocation>, delay: Duration) -> Register {
        Register {
            rows: Some(rows),
            delay,
        }
    }
}

/// A transmitter licensed at `center_hz` for `bw_hz` (`emission`, decoded) to
/// `licensee` at `site`, `km` from the station.
fn assignment(
    center_hz: u64,
    bw_hz: u64,
    emission: &str,
    licensee: &str,
    site: &str,
    km: f64,
) -> Allocation {
    Allocation {
        provider: "register".into(),
        region: "AU".into(),
        min_hz: Hz(center_hz - bw_hz / 2),
        max_hz: Hz(center_hz + bw_hz / 2),
        service: "assignment".into(),
        note: None,
        kind: Some("assignment".into()),
        licensee: Some(licensee.into()),
        site: Some(site.into()),
        distance_km: Some(km),
        center_hz: Some(Hz(center_hz)),
        bandwidth_hz: Some(Hz(bw_hz)),
        role: Some("tx".into()),
        emission: Some(emission.into()),
        emission_decoded: zeta_core::emission::parse_emission(emission),
        ..Allocation::default()
    }
}

#[async_trait]
impl KnowledgeProvider for Register {
    fn name(&self) -> &str {
        "register"
    }
    fn gives_assignments(&self) -> bool {
        true
    }
    async fn allocations(&self, region: &str, center_hz: Hz, _bandwidth_hz: Hz) -> Vec<Allocation> {
        tokio::time::sleep(self.delay).await;
        if let Some(rows) = &self.rows {
            return rows.clone();
        }
        vec![Allocation {
            region: region.into(),
            ..assignment(
                center_hz.0,
                16_000,
                "16K0F1D",
                "Test Telemetry Pty Ltd",
                "Mt Gravatt",
                7.6,
            )
        }]
    }
    async fn signatures(&self, _center_hz: Hz, _bandwidth_hz: Hz) -> Vec<Signature> {
        vec![]
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_summary_names_the_licensee() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().fsk);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&fixtures().quick_modes),
    )
    .await;
    node.add_knowledge(Arc::new(Register::licensed()));
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    until("an unknown", Duration::from_secs(60), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let e = &events.watch("unknown")[0];
    let summary = e["summary"].as_str().unwrap();
    // The measurement, then the register's transmitter.
    assert!(summary.contains(" kHz"), "{e}");
    let register = "; register says 16K0F1D (16 kHz FM data) Test Telemetry Pty Ltd, \
        Mt Gravatt, 8 km (identify 1 of";
    assert!(summary.contains(register), "{e}");
    let licensee = "Test Telemetry Pty Ltd";
    assert_eq!(e["allocations"][0]["licensee"], licensee, "{e}");
    // The origins ride beside the allocations: the provider asked, the site lit.
    assert_eq!(
        e["origins"]["providers"],
        serde_json::json!(["learned", "register"]),
        "{e}"
    );
    assert_eq!(
        e["origins"]["origins"][0]["allocation"]["licensee"], licensee,
        "{e}"
    );
    // The signal keeps the verdict's record and register answer.
    let ctx = node.job_context(&watch).unwrap();
    let s = &ctx["watch"]["signals"][0];
    assert!(s["features"]["bandwidth_hz"].is_u64(), "{ctx}");
    assert_eq!(s["allocations"][0]["licensee"], licensee, "{ctx}");
    stop_all(&node).await;
}

/// A register that describes every band and cannot be reached.
struct Unreachable;

#[async_trait]
impl KnowledgeProvider for Unreachable {
    fn name(&self) -> &str {
        "register"
    }
    fn gives_assignments(&self) -> bool {
        true
    }
    async fn allocations(&self, _: &str, _: Hz, _: Hz) -> Vec<Allocation> {
        vec![]
    }
    async fn signatures(&self, _: Hz, _: Hz) -> Vec<Signature> {
        vec![]
    }
    async fn describe(
        &self,
        region: &str,
        _: &zeta_core::register::Signal,
        _: Option<&zeta_core::station::Station>,
    ) -> Option<zeta_core::register::RegisterAnswer> {
        Some(zeta_core::register::RegisterAnswer::unreachable(
            "register",
            region,
            "candidates: timed out after 5000 ms".into(),
        ))
    }
}

/// The watch words the register as Identify does: an unreachable register reads as
/// unreachable, never as nothing at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_summary_says_an_unreachable_register() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().fsk);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&fixtures().quick_modes),
    )
    .await;
    node.add_knowledge(Arc::new(Unreachable));
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    until("an unknown", Duration::from_secs(60), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let e = &events.watch("unknown")[0];
    let summary = e["summary"].as_str().unwrap();
    let register = "; register unreachable: candidates: timed out after 5000 ms (identify 1 of";
    assert!(summary.contains(register), "{e}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_signal_stops_its_decoder() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 2_000);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    port.mute();
    until("a lost event", Duration::from_secs(20), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["mode"], "pocsag_decode", "{lost}");
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    assert!(decoding(&node, &watch).is_empty());
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// A signal whose `gone` came while identify ran sends no other `gone`: its proved
/// decoder still counts its silence from the verdict and is dropped once silent. The
/// detector here holds a signal for a minute (`gone_ms`), so only the `gone` the test
/// injects on the watch's stream during identify can start that count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_gone_during_identify_still_times_out() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 2_000);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({"gone_ms": 60_000})).await;
    let events = Events::of(&node, &watch);
    until("an identifying event", Duration::from_secs(20), || {
        !events.watch("identifying").is_empty()
    })
    .await;
    let signal = events.watch("identifying")[0]["signal"].clone();
    let out = node
        .job_outputs(&watch)
        .into_iter()
        .find(|(k, _)| *k == StreamKind::Event)
        .unwrap()
        .1;
    let prov = node
        .bus()
        .list()
        .into_iter()
        .find(|i| i.id == out)
        .unwrap()
        .provenance;
    let gone = serde_json::json!({
        "protocol": "signal",
        "state": "gone",
        "center_hz": signal["center_hz"],
        "bandwidth_hz": signal["bandwidth_hz"],
    });
    node.bus()
        .publish(Frame::new(out, prov, Payload::Event(gone)));
    let job = decoded(&node, &events, &watch).await;
    port.mute();
    until("a lost event", Duration::from_secs(20), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert!(
        lost["summary"]
            .as_str()
            .unwrap()
            .contains("gone and silent"),
        "{lost}"
    );
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owned_jobs_never_take_a_history_slot() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    // A full history of the operator's own stopped jobs, each on a band of its own (so
    // none replaces another as its re-run).
    let mut mine = Vec::new();
    for i in 0..zeta_core::node::JOB_HISTORY_MAX {
        let band = Tuning {
            bandwidth_hz: Hz(capture().bandwidth_hz.0 - i as u64),
            ..capture()
        };
        let g = JobKind::Passthrough
            .expand(&rx(), band, Hz(0), None, None, None, &node.modes())
            .unwrap();
        let id = node
            .job_start("passthrough", rx(), band, g, None, false)
            .await
            .unwrap();
        node.job_stop(&id).await.unwrap();
        mine.push(id);
    }
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let identify = JobId(
        events.watch("identifying")[0]["job"]
            .as_str()
            .unwrap()
            .into(),
    );
    until("the identify run is gone", Duration::from_secs(5), || {
        record(&node, &identify).is_none()
    })
    .await;
    let list = node.job_list();
    for id in &mine {
        assert_eq!(state(&node, id), Some(JobState::Stopped), "{list:#?}");
    }
    let owned: Vec<_> = list.iter().filter(|r| r.owner.is_some()).collect();
    assert!(owned.is_empty(), "{owned:#?}");
    assert!(
        !dir.path()
            .join("state/jobs")
            .join(format!("{}.json", identify.0))
            .exists()
    );
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_the_watch_stops_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    assert!(node.lease_holders(&rx()).is_empty());
    assert!(decoding(&node, &watch).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn graph_put_on_the_watch_readopts_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({"gone_ms": READOPT_GONE_MS})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let mut graph = match node.apply(Op::GraphGet { job: watch.clone() }).await {
        Ok(OpResult::Graph(g)) => g,
        r => panic!("graph_get: {r:?}"),
    };
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["threshold_db"] = 12.into();
    let op = Op::GraphPut {
        job: watch.clone(),
        graph,
    };
    assert!(matches!(node.apply(op).await, Ok(OpResult::Ok)));
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    assert_eq!(state(&node, &job), Some(JobState::Running));
    let rec = record(&node, &watch).unwrap();
    assert!(
        rec.capture_rate_hz.is_some(),
        "a detect put keeps the watch re-expandable"
    );
    // Re-adopted, and kept once its signal is seen again (past `gone_ms`).
    tokio::time::sleep(Duration::from_millis(READOPT_GONE_MS + 3_000)).await;
    let listed = decoding(&node, &watch);
    assert_eq!(listed.len(), 1, "{listed:#?}");
    assert_eq!(listed[0]["job"], job.0.as_str());
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    // No second identify: the decoder's signal is its own.
    assert_eq!(events.watch("identifying").len(), 1, "{:#?}", events.all());
    stop_all(&node).await;
}

/// A `job_stop` of the watch that lands while its `graph_put` restart is between the
/// last run's end (which kept the decoder for the next run) and the relaunch: the stop is
/// the last word, so the relaunch is refused, the put says so, and the decoder is stopped
/// as a `job_stop` of a running watch stops it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_during_the_watchs_graph_put_stops_it_and_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({"gone_ms": READOPT_GONE_MS})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let mut graph = match node.apply(Op::GraphGet { job: watch.clone() }).await {
        Ok(OpResult::Graph(g)) => g,
        r => panic!("graph_get: {r:?}"),
    };
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["threshold_db"] = 12.into();
    // Paused after its stop, before its launch: the stop lands while the record is
    // stopped and the restart's relaunch has not recorded it running.
    let (reached, resume) = zeta_core::test_fixtures::pause_at_on("graph_put_stopped", &node);
    let put = {
        let (node, watch) = (node.clone(), watch.clone());
        tokio::spawn(async move { node.apply(Op::GraphPut { job: watch, graph }).await })
    };
    reached.await.unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    tokio::time::timeout(Duration::from_secs(10), node.job_stop(&watch))
        .await
        .expect("the stop returns")
        .unwrap();
    resume.send(()).unwrap();
    match tokio::time::timeout(Duration::from_secs(10), put).await {
        Ok(Ok(Err(zeta_core::ops::OpError::Other { message }))) => assert_eq!(
            message,
            format!(
                "job {} was stopped during its restart: it stays stopped",
                watch.0
            )
        ),
        r => panic!("expected the put refused as stopped, got {r:?}"),
    }
    until("the decoder is stopped", Duration::from_secs(10), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    // The stopped watch no longer lists it, as a teardown leaves the list.
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_readopts_or_drops() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let jobs = dir.path().join("state").join("jobs");
    let file = |id: &JobId| jobs.join(format!("{}.json", id.0));
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({"gone_ms": READOPT_GONE_MS})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    drop(events);
    // The records as a kill mid-decode leaves them: both running, the watch naming it.
    let watch_rec = std::fs::read_to_string(file(&watch)).unwrap();
    let job_rec = std::fs::read_to_string(file(&job)).unwrap();
    let v: Value = serde_json::from_str(&watch_rec).unwrap();
    assert_eq!(v["context"]["watch"]["decoding"][0]["job"], job.0.as_str());
    drop(node);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let restore = || {
        std::fs::write(file(&watch), &watch_rec).unwrap();
        std::fs::write(file(&job), &job_rec).unwrap();
    };
    restore();

    // The burst is still there: the decoder resumes and the watch keeps it.
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let events = Events::of(&node, &watch);
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    assert_eq!(state(&node, &job), Some(JobState::Running));
    tokio::time::sleep(Duration::from_millis(READOPT_GONE_MS + 3_000)).await;
    let listed = decoding(&node, &watch);
    assert_eq!(listed.len(), 1, "{listed:#?}");
    assert_eq!(listed[0]["job"], job.0.as_str());
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    drop(events);
    drop(node);
    tokio::time::sleep(Duration::from_millis(500)).await;
    restore();

    // The burst is gone: the decoder resumes, its signal never reappears, it is dropped.
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, true).await;
    let node = Arc::new(node);
    let events = Events::of(&node, &watch);
    assert_eq!(state(&node, &job), Some(JobState::Running));
    until("the decoder is dropped", Duration::from_secs(15), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    until("watch.decoding is empty", Duration::from_secs(5), || {
        decoding(&node, &watch).is_empty()
    })
    .await;
    let lost = events.watch("lost");
    assert_eq!(lost.len(), 1, "{:#?}", events.all());
    assert_eq!(lost[0]["job"], job.0.as_str());
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decode_on_free_moves_the_decoder_to_a_free_source() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let a = file_source("rx", &fixtures().pocsag);
    let b = file_source_with("rx2", &fixtures().pocsag, false);
    let ports: Vec<(Arc<dyn Port>, Arc<FileSource>)> = vec![(a.clone(), a), (b.clone(), b)];
    let node = node_over(dir.path(), ports, None).await;
    let node = Arc::new(node);
    let params = serde_json::json!({"decode_on": "free", "prefer": ["rx2"]});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let d = &events.watch("decoding")[0];
    assert_eq!(d["placed"], "free", "{d}");
    assert_eq!(d["source"], "rx2", "{d}");
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.source, SourceId("rx2".into()));
    assert_eq!(rec.kind, "pocsag_decode");
    assert_eq!(rec.state, JobState::Running);
    // The child identify proved on the watch's own radio is gone; only the watch holds it.
    let holders: Vec<JobId> = node
        .lease_holders(&rx())
        .into_iter()
        .map(|(j, _)| j)
        .collect();
    assert_eq!(holders, std::slice::from_ref(&watch));
    let holders: Vec<JobId> = node
        .lease_holders(&SourceId("rx2".into()))
        .into_iter()
        .map(|(j, _)| j)
        .collect();
    assert_eq!(holders, std::slice::from_ref(&job));
    // The moved decoder decodes: its own events arrive.
    let stream = node
        .job_outputs(&job)
        .into_iter()
        .find(|(k, _)| *k == StreamKind::Event)
        .unwrap()
        .1;
    let mut rx2 = node.bus().subscribe(&stream).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(f) = rx2.recv().await
                && let Payload::Event(v) = f.payload
                && v["protocol"] == "pocsag"
            {
                return v;
            }
        }
    })
    .await
    .expect("a page decoded on rx2");
    assert_eq!(got["address"], 1_234_567, "{got}");
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    assert!(running(&node).is_empty(), "{:?}", running(&node));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_is_neither_elastic_nor_attachable() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Watch,
        source: rx(),
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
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
        elastic: true,
        replace: vec![],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let e = node.apply(op).await.unwrap_err();
    assert!(e.to_string().contains("watch cannot be elastic"), "{e}");
    let op = Op::JobAttach {
        kind: JobKind::Watch,
        job: JobId::new(),
        language: None,
        service: None,
        picture: None,
        sound: None,
        stream: None,
    };
    let e = node.apply(op).await.unwrap_err();
    assert!(e.to_string().contains("watch is not attachable"), "{e}");
    assert!(node.job_list().is_empty());
}

/// The records a watch owns that are listed.
fn owned(node: &Node, watch: &JobId) -> Vec<zeta_core::job::JobRecord> {
    node.job_list()
        .into_iter()
        .filter(|r| r.owner.as_ref() == Some(watch))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panic_in_the_loop_leaves_no_owned_job_and_no_lease() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    zeta_core::node::watch::test_fault_after("identifying", true);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    until("the watch fails", Duration::from_secs(30), || {
        matches!(state(&node, &watch), Some(JobState::Failed { .. }))
    })
    .await;
    let reason = match state(&node, &watch) {
        Some(JobState::Failed { reason }) => reason,
        s => panic!("{s:?}"),
    };
    assert!(reason.contains("panic"), "{reason}");
    until("nothing runs", Duration::from_secs(15), || {
        running(&node).is_empty()
    })
    .await;
    until("no lease", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    // Past the identify run's dwell: nothing it would have proved is left running.
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    assert!(node.lease_holders(&rx()).is_empty());
    assert!(
        owned(&node, &watch).is_empty(),
        "{:#?}",
        owned(&node, &watch)
    );
    zeta_core::node::watch::test_fault_after("", false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_watch_tears_down_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    zeta_core::node::watch::test_fault_after("decoding", false);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    until("a decoding event", Duration::from_secs(40), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let job = JobId(events.watch("decoding")[0]["job"].as_str().unwrap().into());
    until("the watch fails", Duration::from_secs(10), || {
        matches!(state(&node, &watch), Some(JobState::Failed { .. }))
    })
    .await;
    assert_eq!(
        state(&node, &watch),
        Some(JobState::Failed {
            reason: "watch: test failure".into()
        })
    );
    until("the decoder stops", Duration::from_secs(10), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    until("no lease", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    assert!(decoding(&node, &watch).is_empty());
    zeta_core::node::watch::test_fault_after("", false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn graph_put_with_bad_detect_params_is_refused() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let stream = node.job_outputs(&watch);
    let graph = match node.apply(Op::GraphGet { job: watch.clone() }).await {
        Ok(OpResult::Graph(g)) => g,
        r => panic!("graph_get: {r:?}"),
    };
    for (key, value) in [
        ("edge_mask", serde_json::json!(0.6)),
        ("width_hz", serde_json::json!([30000, 5000])),
    ] {
        let mut bad = graph.clone();
        let detect = bad.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
        detect.params[key] = value;
        let op = Op::GraphPut {
            job: watch.clone(),
            graph: bad,
        };
        let e = node.apply(op).await.unwrap_err();
        assert!(e.to_string().contains(key), "{key}: {e}");
    }
    // Nothing restarted: the same run, its graph and its decoder.
    assert_eq!(node.job_outputs(&watch), stream);
    assert_eq!(record(&node, &watch).unwrap().graph, graph);
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert_eq!(decoding(&node, &watch)[0]["job"], job.0.as_str());
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_with_sondehub_appends_the_sink() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let sondehub = serde_json::json!({
        "callsign": "TEST", "lat": -27.5, "lon": 153.0, "alt_m": 10, "batch_ms": 5000,
        "url": "http://127.0.0.1:1/"
    });
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let graph = match node.apply(Op::GraphGet { job: job.clone() }).await {
        Ok(OpResult::Graph(g)) => g,
        r => panic!("graph_get: {r:?}"),
    };
    let sink = graph
        .nodes
        .iter()
        .find(|n| n.kind == "sink_sondehub")
        .unwrap_or_else(|| panic!("no sink in {graph:#?}"));
    assert_eq!(sink.params, sondehub);
    let edge = graph.edges.iter().find(|e| e.to == sink.id).expect("fed");
    assert_eq!(edge.kind, StreamKind::Event);
    let from = graph.nodes.iter().find(|n| n.id == edge.from).unwrap();
    assert_eq!(from.kind, "pocsag_decode", "{graph:#?}");
    assert_eq!(state(&node, &job), Some(JobState::Running));
    // The row's expansion at the capture rate, the sink stored beside it.
    let rec = record(&node, &job).unwrap();
    assert!(!rec.operator_graph, "{rec:?}");
    assert_eq!(rec.capture_rate_hz, Some(RATE_HZ as u64), "{rec:?}");
    assert_eq!(rec.sinks, vec![sink.clone()], "{rec:?}");
    // The sink adds no stream: the decoder's own event output is still the job's.
    assert!(
        node.job_outputs(&job)
            .iter()
            .any(|(k, _)| *k == StreamKind::Event)
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_without_sondehub_appends_nothing() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let rec = record(&node, &job).unwrap();
    assert!(rec.graph.nodes.iter().all(|n| n.kind != "sink_sondehub"));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stage_with_no_outputs_launches_and_stops_cleanly() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let n = |id: &str, kind: &str, params: Value| GraphNode {
        id: NodeId(id.into()),
        kind: kind.into(),
        params,
    };
    let graph = Graph {
        id: zeta_core::graph::GraphId("sink".into()),
        nodes: vec![
            n("in", "passthrough", serde_json::json!({"kind": "event"})),
            n("out", "sink_sondehub", serde_json::json!({"callsign": "T"})),
        ],
        edges: vec![Edge {
            from: NodeId("in".into()),
            to: NodeId("out".into()),
            kind: StreamKind::Event,
        }],
    };
    // A built-in kind's graph is re-expanded at launch; a put one is launched as stored.
    let first = JobKind::Passthrough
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
    let job = node
        .job_start(
            "passthrough",
            rx(),
            capture(),
            first,
            Some(Hz(RATE_HZ as u64)),
            false,
        )
        .await
        .unwrap();
    node.job_graph_put(&job, graph).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(
        node.debug_stage_count() >= 2,
        "{}",
        node.debug_stage_count()
    );
    // The edge into the sink is still an output of the job, so its events stay tailable.
    assert!(
        node.job_outputs(&job)
            .iter()
            .any(|(k, _)| *k == StreamKind::Event)
    );
    node.job_stop(&job).await.unwrap();
    until("no stages", Duration::from_secs(5), || {
        node.debug_stage_count() == 0
    })
    .await;
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    stop_all(&node).await;
}

/// A row listing its squelched demod after its decoder: the sink is fed by the decoder's
/// events, never the demod's `squelch` events (the pick `--then-tail` makes too).
#[tokio::test]
async fn a_sink_is_fed_by_the_decoder_not_a_squelch_demod_listed_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let tuning = Tuning {
        center_hz: Hz(POCSAG_HZ),
        bandwidth_hz: Hz(12_500),
    };
    let kind = JobKind::from_name("pocsag_decode").unwrap();
    let mut g = kind
        .expand(
            &rx(),
            tuning,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    let decoder = g
        .nodes
        .iter()
        .find(|n| n.kind == "pocsag_decode")
        .unwrap()
        .id
        .clone();
    let chan = g
        .edges
        .iter()
        .find(|e| e.to == decoder)
        .unwrap()
        .from
        .clone();
    let demod = NodeId("late_demod".into());
    g.nodes.push(GraphNode {
        id: demod.clone(),
        kind: "nbfm_demod".into(),
        params: serde_json::json!({"deviation_hz": 5000, "audio_rate_hz": 16000}),
    });
    g.edges.push(Edge {
        from: chan,
        to: demod.clone(),
        kind: StreamKind::Iq,
    });
    let sink = GraphNode {
        id: NodeId("sondehub".into()),
        kind: "sink_sondehub".into(),
        params: serde_json::json!({"callsign": "T"}),
    };
    assert!(
        zeta_core::graph::append_sinks(&mut g, std::slice::from_ref(&sink), &registry()).unwrap()
    );
    let fed = g.edges.iter().find(|e| e.to == sink.id).unwrap();
    assert_eq!(fed.from, decoder, "{g:?}");
    assert_eq!(
        zeta_core::graph::decoder_event_node(&g, &registry()),
        Some(&decoder)
    );
    stop_all(&node).await;
}

/// A decoder whose record carries a sink, resumed where the capture is another rate
/// than the one its graph was expanded for: re-expanded for the new rate (as any row's
/// decoder is) with its sink appended again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sinked_decoder_resumed_at_another_capture_rate_keeps_its_sink() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let tuning = Tuning {
        center_hz: Hz(POCSAG_HZ),
        bandwidth_hz: Hz(12_500),
    };
    let kind = JobKind::from_name("pocsag_decode").unwrap();
    let sink = GraphNode {
        id: NodeId("sondehub".into()),
        kind: "sink_sondehub".into(),
        params: serde_json::json!({"callsign": "T"}),
    };
    let expand = |node: &Node, rate: u64| {
        let mut g = kind
            .expand(&rx(), tuning, Hz(rate), None, None, None, &node.modes())
            .unwrap();
        assert!(
            zeta_core::graph::append_sinks(&mut g, std::slice::from_ref(&sink), &registry())
                .unwrap()
        );
        g
    };
    let old_rate = 2 * RATE_HZ as u64;
    let id = {
        let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
        let rec = zeta_core::job::JobRecord {
            format: zeta_core::job::JOB_RECORD_FORMAT,
            id: JobId::new(),
            kind: "pocsag_decode".into(),
            graph: expand(&node, old_rate),
            source: rx(),
            tuning,
            state: JobState::Running,
            context: serde_json::json!({}),
            created_ns: Timestamp(0),
            input: None,
            capture_rate_hz: Some(old_rate),
            elastic: false,
            operator_graph: false,
            owner: None,
            audio_policy: None,
            speech_level: None,
            stream: None,
            sinks: vec![sink.clone()],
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
        let path = dir
            .path()
            .join("state/jobs")
            .join(format!("{}.json", rec.id.0));
        std::fs::write(path, serde_json::to_vec(&rec).unwrap()).unwrap();
        rec.id
    };
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    until("the decoder resumes", Duration::from_secs(10), || {
        state(&node, &id) == Some(JobState::Running)
    })
    .await;
    let rec = record(&node, &id).unwrap();
    assert_eq!(rec.capture_rate_hz, Some(RATE_HZ as u64), "{rec:?}");
    assert!(!rec.operator_graph, "{rec:?}");
    assert_eq!(rec.sinks, vec![sink.clone()], "{rec:?}");
    let want = expand(&node, RATE_HZ as u64);
    assert!(
        zeta_core::graph::same_pipeline(&rec.graph, &want),
        "{:#?}\nwanted {want:#?}",
        rec.graph
    );
    stop_all(&node).await;
}

/// A `graph_put` of the watch that changes its sink's params: the decoder its next run
/// re-adopts is restarted with the new params (still its row's expansion at the capture
/// rate).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_re_adopted_decoder_takes_the_watchs_new_sink() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let mut graph = record(&node, &watch).unwrap().graph;
    let mut changed = sondehub_params();
    changed["callsign"] = "OTHER".into();
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["sondehub"] = changed.clone();
    node.apply(Op::GraphPut {
        job: watch.clone(),
        graph,
    })
    .await
    .unwrap();
    let sink_params = || {
        record(&node, &job).and_then(|r| {
            r.graph
                .nodes
                .iter()
                .find(|n| n.kind == "sink_sondehub")
                .map(|n| n.params.clone())
        })
    };
    until(
        "the decoder runs with the new sink",
        Duration::from_secs(30),
        || {
            sink_params().as_ref() == Some(&changed)
                && state(&node, &job) == Some(JobState::Running)
        },
    )
    .await;
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.sinks.len(), 1, "{rec:?}");
    assert_eq!(rec.sinks[0].params, changed);
    assert_eq!(rec.capture_rate_hz, Some(RATE_HZ as u64), "{rec:?}");
    assert!(!rec.operator_graph, "{rec:?}");
    until("the watch still keeps it", Duration::from_secs(10), || {
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str() && d["sink_error"].is_null())
    })
    .await;
    stop_all(&node).await;
}

/// `sink` names the stage: one `{kind, params}` or a list, each appended to every kept
/// decoder under its own node, fed by the decoder's events and stored beside its graph.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_with_a_list_of_sinks_appends_each() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let mut other = sondehub_params();
    other["callsign"] = "OTHER".into();
    let sink = serde_json::json!([
        {"kind": "sink_sondehub", "params": sondehub_params()},
        {"kind": "sink_sondehub", "params": other},
    ]);
    let watch = start_watch(&node, serde_json::json!({ "sink": sink })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let rec = record(&node, &job).unwrap();
    let sinks: Vec<&GraphNode> = rec
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == "sink_sondehub")
        .collect();
    assert_eq!(sinks.len(), 2, "{:#?}", rec.graph);
    assert_ne!(sinks[0].id, sinks[1].id);
    assert_eq!(sinks[0].params, sondehub_params());
    assert_eq!(sinks[1].params, other);
    let decoder = rec
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == "pocsag_decode")
        .unwrap();
    for s in &sinks {
        assert!(
            rec.graph
                .edges
                .iter()
                .any(|e| e.from == decoder.id && e.to == s.id && e.kind == StreamKind::Event),
            "{:#?}",
            rec.graph
        );
    }
    assert_eq!(rec.sinks.iter().collect::<Vec<_>>(), sinks, "{rec:?}");
    assert!(!rec.operator_graph, "{rec:?}");
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

/// `sink` is checked at `graph::validate`: a kind with outputs, an unknown kind, both
/// `sink` and `sondehub`, and bad params (named `sink.params.<field>`, or
/// `sink[<i>].params.<field>` in a list) are refused; `sondehub` alone is the shorthand.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_sink_is_checked_against_its_stage() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let check =
        |params: Value| zeta_core::graph::validate(&watch_graph(&node, params), &registry());
    let refused = |params: Value| check(params).unwrap_err().to_string();
    let e =
        refused(serde_json::json!({"sink": {"kind": "passthrough", "params": {"kind": "event"}}}));
    assert!(e.contains("sink.kind: passthrough is not a sink"), "{e}");
    let e = refused(serde_json::json!({"sink": {"kind": "no_such_stage"}}));
    assert!(
        e.contains("sink.kind: no_such_stage stage not registered"),
        "{e}"
    );
    let e =
        refused(serde_json::json!({"sink": {"kind": "sink_sondehub", "params": {"callsign": 5}}}));
    assert!(e.contains("sink.params.callsign"), "{e}");
    let e = refused(serde_json::json!({"sink": [
        {"kind": "sink_sondehub", "params": sondehub_params()},
        {"kind": "sink_sondehub", "params": {"callsign": 5}},
    ]}));
    assert!(e.contains("sink[1].params.callsign"), "{e}");
    let e = refused(serde_json::json!({
        "sink": {"kind": "sink_sondehub", "params": sondehub_params()},
        "sondehub": sondehub_params(),
    }));
    assert!(e.contains("sink and sondehub"), "{e}");
    let e = refused(serde_json::json!({"sondehub": {"callsign": 5}}));
    assert!(e.contains("sink.params.callsign"), "{e}");
    assert!(
        check(serde_json::json!({"sink": {"kind": "sink_sondehub", "params": sondehub_params()}}))
            .is_ok()
    );
    assert!(check(serde_json::json!({"sondehub": sondehub_params()})).is_ok());
    // Refused at `job_start` too, before anything starts.
    let g = watch_graph(
        &node,
        serde_json::json!({"sink": {"kind": "passthrough", "params": {"kind": "event"}}}),
    );
    let e = node
        .job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(
        e.to_string()
            .contains("sink.kind: passthrough is not a sink"),
        "{e}"
    );
    assert!(running(&node).is_empty(), "{:?}", running(&node));
}

/// A decoder kept with its sink by the build before the sinks were stored beside the
/// graph (`operator_graph: true`, no `sinks`, the sink node named `sondehub`): after a
/// node restart it resumes as stored and the watch re-adopts it as it is, with no second
/// sink beside the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_sinked_decoder_is_re_adopted_without_a_second_sink() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let jobs = dir.path().join("state").join("jobs");
    let file = |id: &JobId| jobs.join(format!("{}.json", id.0));
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    drop(events);
    // The decoder's record as the earlier build wrote it.
    let mut old: Value =
        serde_json::from_str(&std::fs::read_to_string(file(&job)).unwrap()).unwrap();
    let sink_id = old["graph"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == "sink_sondehub")
        .expect("the sink")["id"]
        .clone();
    for n in old["graph"]["nodes"].as_array_mut().unwrap() {
        if n["id"] == sink_id {
            n["id"] = "sondehub".into();
        }
    }
    for e in old["graph"]["edges"].as_array_mut().unwrap() {
        if e["to"] == sink_id {
            e["to"] = "sondehub".into();
        }
    }
    old["operator_graph"] = true.into();
    old["capture_rate_hz"] = Value::Null;
    old.as_object_mut().unwrap().remove("sinks");
    let graph: Graph = serde_json::from_value(old["graph"].clone()).unwrap();
    // A mark the re-adoption clears, so the test sees it happen.
    let mut w: Value =
        serde_json::from_str(&std::fs::read_to_string(file(&watch)).unwrap()).unwrap();
    w["context"]["watch"]["decoding"][0]["sink_error"] = "marked".into();
    drop(node);
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(file(&job), old.to_string()).unwrap();
    std::fs::write(file(&watch), w.to_string()).unwrap();

    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let events = Events::of(&node, &watch);
    until(
        "the watch re-adopts the decoder",
        Duration::from_secs(20),
        || {
            decoding(&node, &watch)
                .iter()
                .any(|d| d["job"] == job.0.as_str() && d["sink_error"].is_null())
        },
    )
    .await;
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.state, JobState::Running);
    assert!(rec.operator_graph, "{rec:?}");
    let sinks: Vec<&GraphNode> = rec
        .graph
        .nodes
        .iter()
        .filter(|n| n.kind == "sink_sondehub")
        .collect();
    assert_eq!(sinks.len(), 1, "{:#?}", rec.graph);
    assert_eq!(sinks[0].id, NodeId("sondehub".into()));
    assert!(
        zeta_core::graph::same_pipeline(&rec.graph, &graph),
        "{:#?}",
        rec.graph
    );
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    stop_all(&node).await;
}

fn sondehub_params() -> Value {
    serde_json::json!({
        "callsign": "TEST", "lat": -27.5, "lon": 153.0, "alt_m": 10, "batch_ms": 5000,
        "url": "http://127.0.0.1:1/"
    })
}

/// `prefer` names this node's sources: an unknown id is refused at start and at a put,
/// naming its index, before anything starts or restarts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_preferring_an_unknown_source_is_refused() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let g = watch_graph(&node, serde_json::json!({"prefer": ["rx", "b210"]}));
    let e = node
        .job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("prefer[1]: unknown source b210"),
        "{e}"
    );
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    let watch = start_watch(&node, serde_json::json!({"prefer": ["rx"]})).await;
    let stream = node.job_outputs(&watch);
    let mut graph = record(&node, &watch).unwrap().graph;
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["prefer"] = serde_json::json!(["b210"]);
    let e = node
        .apply(Op::GraphPut {
            job: watch.clone(),
            graph,
        })
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("prefer[0]: unknown source b210"),
        "{e}"
    );
    assert_eq!(node.job_outputs(&watch), stream, "nothing restarted");
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_with_a_bad_sondehub_is_refused() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    // At start: refused naming the field, nothing started.
    let bad = serde_json::json!({ "sondehub": { "callsign": 5 } });
    let g = watch_graph(&node, bad);
    let e = node
        .job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("sink.params.callsign"), "{e}");
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    // At a put: refused before anything restarts.
    let watch = start_watch(&node, serde_json::json!({})).await;
    let stream = node.job_outputs(&watch);
    let mut graph = record(&node, &watch).unwrap().graph;
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["sondehub"] = serde_json::json!({ "lat": 1 });
    let e = node
        .apply(Op::GraphPut {
            job: watch.clone(),
            graph: graph.clone(),
        })
        .await
        .unwrap_err();
    assert!(e.to_string().contains("sink.params"), "{e}");
    assert_eq!(node.job_outputs(&watch), stream, "nothing restarted");
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
    // Without the sink stage registered the same params are refused as such.
    let mut stages = StageRegistry::new();
    stages.register(Arc::new(PassthroughStage::new()));
    zeta_dsp::register_all(&mut stages);
    let mut g = graph;
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params["sondehub"] = sondehub_params();
    let e = zeta_core::graph::validate(&g, &stages).unwrap_err();
    assert!(
        e.to_string()
            .contains("sink.kind: sink_sondehub stage not registered"),
        "{e}"
    );
    assert!(zeta_core::graph::validate(&g, &registry()).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_sink_restart_keeps_the_decoder_without_the_sink() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    zeta_core::node::watch::test_fail_sink_launch(1);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let d = &events.watch("decoding")[0];
    let summary = d["summary"].as_str().unwrap();
    assert!(summary.contains("sink refused"), "{summary}");
    assert!(summary.contains("sink restart failed"), "{summary}");
    assert_eq!(state(&node, &job), Some(JobState::Running));
    let rec = record(&node, &job).unwrap();
    assert!(rec.graph.nodes.iter().all(|n| n.kind != "sink_sondehub"));
    // The fallback is the row's expansion at its capture rate, re-expandable as before.
    assert_eq!(rec.capture_rate_hz, Some(RATE_HZ as u64), "{rec:?}");
    assert!(!rec.operator_graph, "{rec:?}");
    assert!(rec.sinks.is_empty(), "{rec:?}");
    let listed = decoding(&node, &watch);
    assert!(listed[0]["sink_error"].is_string(), "{listed:?}");
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    zeta_core::node::watch::test_fail_sink_launch(0);
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sondehub_sink_without_a_station_keeps_the_decoder() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    assert!(node.station().is_none());
    // A callsign only: the position would come from the station, and there is none.
    let sondehub = serde_json::json!({ "callsign": "TEST" });
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub })).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let d = &events.watch("decoding")[0];
    let summary = d["summary"].as_str().unwrap();
    assert!(summary.contains("sink refused"), "{summary}");
    assert!(summary.contains("no station set"), "{summary}");
    assert_eq!(state(&node, &job), Some(JobState::Running));
    let rec = record(&node, &job).unwrap();
    assert!(rec.graph.nodes.iter().all(|n| n.kind != "sink_sondehub"));
    let listed = decoding(&node, &watch);
    let err = listed[0]["sink_error"].as_str().unwrap_or_default();
    assert!(
        err.starts_with("sink.params.lat: no station set"),
        "{listed:?}"
    );
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decoder_that_cannot_be_relaunched_is_lost_not_decoding() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    zeta_core::node::watch::test_fail_sink_launch(2);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    until("a lost event", Duration::from_secs(40), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert!(
        lost["summary"]
            .as_str()
            .unwrap()
            .contains("relaunch without it failed"),
        "{lost}"
    );
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    assert!(decoding(&node, &watch).is_empty());
    let job = JobId(lost["job"].as_str().unwrap().into());
    assert_ne!(state(&node, &job), Some(JobState::Running));
    zeta_core::node::watch::test_fail_sink_launch(0);
    // Nothing runs it again, so it is no longer a record mid-restart: a later run of the
    // same decoder on its band takes its slot once that run ends.
    let lost = record(&node, &job).unwrap();
    stop_all(&node).await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: serde_json::from_value(serde_json::json!(lost.kind)).unwrap(),
        source: lost.source.clone(),
        center_hz: lost.tuning.center_hz,
        bandwidth_hz: lost.tuning.bandwidth_hz,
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
    let rerun = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        other => panic!("the re-run: {other:?}"),
    };
    node.job_stop(&rerun).await.unwrap();
    until(
        "the lost decoder's record forgotten",
        Duration::from_secs(10),
        || record(&node, &job).is_none(),
    )
    .await;
}

/// A `job_stop` of a proved decoder that lands while its sink restart has stopped it and
/// its relaunch waits on the gate of the radio: the stop is the last word, so the relaunch
/// (and the one without the sink) is refused, the decoder stays stopped and is `lost`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_during_a_sink_restart_leaves_the_decoder_stopped() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let hold = zeta_core::node::watch::test_hold_sink_restarts();
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    until("the sink restart waits", Duration::from_secs(40), || {
        zeta_core::node::watch::test_sink_restarts_held() > 0
    })
    .await;
    let child = owned(&node, &watch)
        .into_iter()
        .find(|r| r.kind == "pocsag_decode")
        .unwrap()
        .id;
    // Held from before the restart: the decoder's relaunch with the sink queues on it.
    let gate = node.debug_gate(&rx()).await;
    hold.release();
    until(
        "the restart stopped the decoder",
        Duration::from_secs(30),
        || state(&node, &child) == Some(JobState::Stopped),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), node.job_stop(&child))
        .await
        .expect("the stop returns")
        .unwrap();
    drop(gate);
    until("a lost event", Duration::from_secs(10), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    let summary = lost["summary"].as_str().unwrap();
    assert!(
        summary.contains("was stopped during its restart"),
        "{summary}"
    );
    assert!(!summary.contains("relaunch without it"), "{summary}");
    assert_eq!(state(&node, &child), Some(JobState::Stopped));
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
}

/// A `replace` of the watch that takes the gate of the radio while the sink restart of a
/// proved decoder waits for it: the restart is cancelled with the watch (a task finishes
/// its launch and stops the decoder), so the replace completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_of_the_watch_completes_while_a_sink_restart_is_pending() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    // The sink restart waits once the proof has landed, until the gate is held.
    let hold = zeta_core::node::watch::test_hold_sink_restarts();
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    until("the sink restart waits", Duration::from_secs(40), || {
        zeta_core::node::watch::test_sink_restarts_held() > 0
    })
    .await;
    let child = owned(&node, &watch)
        .into_iter()
        .find(|r| r.kind == "pocsag_decode")
        .unwrap()
        .id;
    assert_eq!(state(&node, &child), Some(JobState::Running));
    // Held from before the restart: the decoder's relaunch with the sink queues on it.
    let gate = node.debug_gate(&rx()).await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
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
        replace: vec![watch.clone()],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let replace = node.apply(op);
    tokio::pin!(replace);
    // Queued on the gate before the sink restart is: the proof comes, the decoder is
    // stopped for the restart and its launch waits on the gate.
    let early = tokio::time::timeout(Duration::from_millis(300), &mut replace).await;
    assert!(early.is_err(), "the replace ran under the gate: {early:?}");
    hold.release();
    until("the decoder is stopped", Duration::from_secs(30), || {
        state(&node, &child) != Some(JobState::Running)
    })
    .await;
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    drop(gate);
    let measure = match tokio::time::timeout(Duration::from_secs(10), replace).await {
        Ok(Ok(OpResult::Job(j))) => j,
        r => panic!(
            "replace of the watch: {r:?} {:?} {:?}",
            node.job_list()
                .iter()
                .map(|r| (r.kind.clone(), r.state.clone(), r.owner.clone()))
                .collect::<Vec<_>>(),
            node.lease_holders(&rx())
        ),
    };
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    // The cancelled restart's task may still be finishing the decoder's launch (it takes
    // the lease) before it stops it: wait for the end state, which a leaked lease never
    // reaches.
    let only_measure = [(measure.0.clone(), "measure".to_string())];
    let holders = || -> Vec<JobId> {
        node.lease_holders(&rx())
            .into_iter()
            .map(|(j, _)| j)
            .collect()
    };
    until(
        "only the measure job runs and holds the radio",
        Duration::from_secs(10),
        || running(&node) == only_measure && holders() == [measure.clone()],
    )
    .await;
    stop_all(&node).await;
}

/// A `replace` naming the proved decoder while its sink restart's stop is still tearing
/// it down (its lease still held): the restart's launch does not undo that stop, so the
/// decoder stays stopped and the watch reports it `lost`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_of_the_decoder_during_its_sink_restart_leaves_it_stopped() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = Muting::new(src.clone(), false);
    let node = node_over_with(dir.path(), vec![(port, src)], None, holding_registry()).await;
    let node = Arc::new(node);
    let held = hold_stops();
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    let events = Events::of(&node, &watch);
    // The sink restart's gated stop of the decoder, its teardown held: stopped, a gated
    // stop's token set, the lease still the decoder's.
    let holds = |id: &JobId| node.lease_holders(&rx()).iter().any(|(j, _)| j == id);
    let tearing_down = || {
        node.job_list().into_iter().find(|r| {
            r.kind == "pocsag_decode"
                && r.state == JobState::Stopped
                && node.debug_gated_stop(&r.id).is_some()
                && holds(&r.id)
        })
    };
    until(
        "the sink restart stops the decoder",
        Duration::from_secs(40),
        || tearing_down().is_some(),
    )
    .await;
    let decoder = tearing_down().unwrap().id;
    let restart = node.debug_gated_stop(&decoder).unwrap();
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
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
        replace: vec![decoder.clone()],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let n = node.clone();
    let replace = tokio::spawn(async move { n.apply(op).await });
    until(
        "the replace stops the decoder",
        Duration::from_secs(10),
        || node.debug_gated_stop(&decoder) != Some(restart),
    )
    .await;
    held.release();
    let r = tokio::time::timeout(Duration::from_secs(10), replace)
        .await
        .expect("the replace returns")
        .unwrap();
    assert!(matches!(r, Ok(OpResult::Job(_))), "{r:?}");
    until(
        "the watch gives up the decoder",
        Duration::from_secs(20),
        || !events.watch("lost").is_empty() || !events.watch("decoding").is_empty(),
    )
    .await;
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    assert_eq!(events.watch("lost")[0]["job"], decoder.0.as_str());
    assert_eq!(state(&node, &decoder), Some(JobState::Stopped));
    assert!(!holds(&decoder), "{:?}", node.lease_holders(&rx()));
    stop_all(&node).await;
}

/// A sink restart that waits on its decoder's restart lock (held here, as a capture move
/// holds it while it relaunches the watch in place and waits for the watch's run to end)
/// gives way to the watch's stop: the stop returns while the lock is still held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sink_restart_waiting_on_the_decoders_restart_lock_lets_the_watch_stop() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let hold = zeta_core::node::watch::test_hold_sink_restarts();
    let watch = start_watch(&node, serde_json::json!({ "sondehub": sondehub_params() })).await;
    until("the sink restart waits", Duration::from_secs(40), || {
        zeta_core::node::watch::test_sink_restarts_held() > 0
    })
    .await;
    let child = owned(&node, &watch)
        .into_iter()
        .find(|r| r.kind == "pocsag_decode")
        .unwrap()
        .id;
    let lock = node
        .debug_restart_guard(&child)
        .await
        .expect("the decoder's record");
    hold.release();
    until(
        "the sink restart goes for the lock",
        Duration::from_secs(5),
        || zeta_core::node::watch::test_sink_restarts_held() == 0,
    )
    .await;
    let stop = tokio::time::timeout(Duration::from_secs(10), node.job_stop(&watch)).await;
    assert!(
        stop.is_ok(),
        "the watch's stop waited on the decoder's restart lock"
    );
    stop.unwrap().unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    drop(lock);
    stop_all(&node).await;
}

/// A fault of the watch's own port fails the watch under the source's name and leaves its
/// decoders to fail on their own with the same prefix, not stopped by the watch: the
/// node's recovery relaunches them with the watch, whose next run re-adopts them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_whose_port_faults_leaves_its_decoders_to_fail_on_their_own() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(src.clone());
    let node = node_over(dir.path(), vec![(port.clone(), src)], None).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    port.set_fault(Some("device unplugged".into()));
    let failed = Some(JobState::Failed {
        reason: "source rx: device unplugged".into(),
    });
    until("the watch fails", Duration::from_secs(10), || {
        matches!(state(&node, &watch), Some(JobState::Failed { .. }))
    })
    .await;
    assert_eq!(state(&node, &watch), failed);
    until("the decoder ends", Duration::from_secs(10), || {
        state(&node, &job) != Some(JobState::Running)
    })
    .await;
    assert_eq!(state(&node, &job), failed);
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    assert!(
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str()),
        "{:?}",
        node.job_context(&watch)
    );
    until("no lease", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
}

/// An hour in milliseconds: a bound the tests' waits never reach.
const HOUR_MS: u64 = 3_600_000;

/// Sets the failed watch's bound (`test_failed_bound_ms`) while it lives; dropped, a
/// test that panicked included, the constant is restored.
struct Bound;

impl Bound {
    fn set(ms: u64) -> Bound {
        zeta_core::node::watch::test_failed_bound_ms(ms);
        Bound
    }

    /// The bound from now on.
    fn to(&self, ms: u64) {
        zeta_core::node::watch::test_failed_bound_ms(ms);
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        zeta_core::node::watch::test_failed_bound_ms(0);
    }
}

fn rx2() -> SourceId {
    SourceId("rx2".into())
}

/// A node over a faultable `rx` and a plain, untunable `rx2`, both of the page.
async fn faultable_and_free(
    dir: &Path,
) -> (Arc<Node>, Arc<zeta_core::test_fixtures::FaultablePort>) {
    faultable_and_free_over(dir, &fixtures().pocsag).await
}

/// [`faultable_and_free`] with both sources over `meta`.
async fn faultable_and_free_over(
    dir: &Path,
    meta: &Path,
) -> (Arc<Node>, Arc<zeta_core::test_fixtures::FaultablePort>) {
    faultable_and_free_with(dir, meta, registry(), &["rx2"]).await
}

/// [`faultable_and_free_over`] with the stages `stages` and the free sources `free`.
async fn faultable_and_free_with(
    dir: &Path,
    meta: &Path,
    stages: StageRegistry,
    free: &[&str],
) -> (Arc<Node>, Arc<zeta_core::test_fixtures::FaultablePort>) {
    let a = file_source("rx", meta);
    let port = zeta_core::test_fixtures::FaultablePort::new(a.clone());
    let mut ports: Vec<(Arc<dyn Port>, Arc<FileSource>)> = vec![(port.clone(), a)];
    for id in free {
        let b = file_source_with(id, meta, false);
        ports.push((b.clone(), b));
    }
    (
        Arc::new(node_over_with(dir, ports, None, stages).await),
        port,
    )
}

/// Start a watch on `rx` that places its decoder on `rx2`: the watch's id and the
/// decoder's, once it is kept there.
async fn watch_decoding_on_rx2(node: &Arc<Node>) -> (JobId, JobId) {
    let params = serde_json::json!({"decode_on": "free", "prefer": ["rx2"],
        "gone_ms": READOPT_GONE_MS});
    let watch = start_watch(node, params).await;
    let events = Events::of(node, &watch);
    let job = decoded(node, &events, &watch).await;
    assert_eq!(record(node, &job).unwrap().source, rx2());
    (watch, job)
}

/// An operator's `fm_demod` on `rx2` at `tuning`.
async fn hand_demod_on_rx2(node: &Node, tuning: Tuning) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::FmDemod,
        source: rx2(),
        center_hz: tuning.center_hz,
        bandwidth_hz: tuning.bandwidth_hz,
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
        Ok(OpResult::Job(j)) => j,
        r => panic!("job_start: {r:?}"),
    }
}

/// Fault `port` and wait for `watch` to fail with it.
async fn fail_the_watch(
    node: &Node,
    port: &zeta_core::test_fixtures::FaultablePort,
    watch: &JobId,
) {
    port.set_fault(Some("device unplugged".into()));
    until("the watch fails", Duration::from_secs(10), || {
        matches!(state(node, watch), Some(JobState::Failed { .. }))
    })
    .await;
    assert_eq!(
        state(node, watch),
        Some(JobState::Failed {
            reason: "source rx: device unplugged".into()
        })
    );
}

/// A watch whose own source faults and stays failed past the bound stops the decoder it
/// placed on another source, `stopped` with a note naming the watch, and leaves an
/// operator's job on the same band alone. Within the bound the decoder runs on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_that_stays_failed_stops_the_decoder_it_placed_on_another_source() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let hand = hand_demod_on_rx2(&node, record(&node, &job).unwrap().tuning).await;
    fail_the_watch(&node, &port, &watch).await;
    // Within the bound: the decoder on the healthy source runs on, still the watch's.
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str()),
        "{:?}",
        node.job_context(&watch)
    );

    bound.to(1);
    until("the decoder is stopped", Duration::from_secs(15), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["note"], format!("watch {} failed", watch.0), "{ctx}");
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    assert_eq!(state(&node, &hand), Some(JobState::Running));
    assert!(matches!(
        state(&node, &watch),
        Some(JobState::Failed { .. })
    ));
    node.job_stop(&hand).await.unwrap();
}

/// A node restarted while the watch is failed counts the bound from the watch's recorded
/// failure, not from the restart: a failure older than the bound stops the resumed
/// decoder at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_counts_the_bound_from_the_watchs_failure() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    // The failure as a node that failed it two hours ago and restarted since reads it.
    let mut w = node.job_context(&watch).unwrap()["watch"].clone();
    let at = w["failed_ns"].as_u64().expect("the failure is recorded");
    w["failed_ns"] = (at - 2 * HOUR_MS * 1_000_000).into();
    node.job_context_merge(&watch, serde_json::json!({ "watch": w }))
        .unwrap();
    node.begin_shutdown();
    until("the decoder lets rx2 go", Duration::from_secs(10), || {
        node.lease_holders(&rx2()).is_empty()
    })
    .await;
    drop(node);

    let (node, _port) = faultable_and_free(dir.path()).await;
    assert!(matches!(
        state(&node, &watch),
        Some(JobState::Failed { .. })
    ));
    until(
        "the resumed decoder is stopped",
        Duration::from_secs(15),
        || state(&node, &job) == Some(JobState::Stopped),
    )
    .await;
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["note"], format!("watch {} failed", watch.0), "{ctx}");
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
}

/// A watch whose source heals within the bound re-adopts the decoder it placed on another
/// source, and the bound of the failure it recovered from stops nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_healed_within_the_bound_keeps_its_decoder_on_another_source() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    port.heal();
    until("the watch runs again", Duration::from_secs(10), || {
        state(&node, &watch) == Some(JobState::Running)
    })
    .await;
    bound.to(1);
    // Past the re-adopted decoder's confirmation, and several of the bound's checks (one a
    // second).
    tokio::time::sleep(Duration::from_millis(READOPT_GONE_MS + 3_000)).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str()),
        "{:?}",
        node.job_context(&watch)
    );
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
}

/// A node over a faultable `rx` and a faultable, untunable `rx2`, both of the page.
async fn faultable_both(
    dir: &Path,
) -> (
    Arc<Node>,
    Arc<zeta_core::test_fixtures::FaultablePort>,
    Arc<zeta_core::test_fixtures::FaultablePort>,
) {
    faultable_both_over(dir, &fixtures().pocsag).await
}

/// [`faultable_both`] with both sources over `meta`.
async fn faultable_both_over(
    dir: &Path,
    meta: &Path,
) -> (
    Arc<Node>,
    Arc<zeta_core::test_fixtures::FaultablePort>,
    Arc<zeta_core::test_fixtures::FaultablePort>,
) {
    let a = file_source("rx", meta);
    let port = zeta_core::test_fixtures::FaultablePort::new(a.clone());
    let b = file_source_with("rx2", meta, false);
    let port2 = zeta_core::test_fixtures::FaultablePort::new(b.clone());
    let ports: Vec<(Arc<dyn Port>, Arc<FileSource>)> = vec![(port.clone(), a), (port2.clone(), b)];
    (Arc::new(node_over(dir, ports, None).await), port, port2)
}

/// A watch still failed at the bound ends the decoder it placed on another source that
/// failed with that source's own fault: off its list and out of the history, so the
/// source's heal does not relaunch it, while an operator's job that failed beside it
/// comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_past_its_bound_ends_a_failed_decoder_it_placed_so_the_heal_leaves_it() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port, port2) = faultable_both(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let hand = hand_demod_on_rx2(&node, record(&node, &job).unwrap().tuning).await;
    fail_the_watch(&node, &port, &watch).await;
    port2.set_fault(Some("device unplugged".into()));
    let failed = Some(JobState::Failed {
        reason: "source rx2: device unplugged".into(),
    });
    until("both jobs on rx2 fail", Duration::from_secs(10), || {
        state(&node, &job) == failed && state(&node, &hand) == failed
    })
    .await;
    // Within the bound the failed decoder stays the watch's.
    assert!(
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str()),
        "{:?}",
        node.job_context(&watch)
    );

    bound.to(1);
    until("the decoder is ended", Duration::from_secs(15), || {
        decoding(&node, &watch).is_empty() && record(&node, &job).is_none()
    })
    .await;
    // The watch keeps a trace of the decoder it ended while it did not run.
    let ended = ended(&node, &watch);
    let entry = ended
        .iter()
        .find(|e| e["job"] == job.0.as_str())
        .unwrap_or_else(|| panic!("{ended:?}"));
    assert_eq!(
        entry["why"],
        "the watch stayed failed past its bound; it had failed: source rx2: device unplugged",
        "{entry}"
    );
    assert!(entry["t_ns"].is_u64(), "{entry}");
    port2.heal();
    until(
        "the operator's job comes back",
        Duration::from_secs(15),
        || state(&node, &hand) == Some(JobState::Running),
    )
    .await;
    until("the recovery is over", Duration::from_secs(10), || {
        node.debug_fault_episode(&rx2()).is_none()
    })
    .await;
    assert_eq!(record(&node, &job), None);
    assert!(
        node.lease_holders(&rx2()).iter().all(|(j, _)| *j != job),
        "{:?}",
        node.lease_holders(&rx2())
    );
    assert!(matches!(
        state(&node, &watch),
        Some(JobState::Failed { .. })
    ));
    node.job_stop(&hand).await.unwrap();
}

/// Heal `port2` (`rx2`, whose fault episode is open) and wait for its recovery to end, then
/// check `job`, a decoder the watch dropped, did not come back: no run of it, no lease.
async fn heal_rx2_and_check_gone(
    node: &Node,
    port2: &zeta_core::test_fixtures::FaultablePort,
    job: &JobId,
) {
    until(
        "rx2's fault episode is open",
        Duration::from_secs(10),
        || node.debug_fault_episode(&rx2()).is_some(),
    )
    .await;
    port2.heal();
    until("rx2's recovery is over", Duration::from_secs(15), || {
        node.debug_fault_episode(&rx2()).is_none()
    })
    .await;
    assert_ne!(state(node, job), Some(JobState::Running));
    assert!(
        node.lease_holders(&rx2()).iter().all(|(j, _)| j != job),
        "{:?}",
        node.lease_holders(&rx2())
    );
}

/// A decoder the running watch placed on another source, ended by that source's fault, is
/// dropped and ended as the watch's: the source's heal does not bring it back unlisted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decoder_its_own_sources_fault_ended_does_not_come_back_unlisted() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, port2) = faultable_both(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let events = Events::of(&node, &watch);
    port2.set_fault(Some("device unplugged".into()));
    until(
        "the watch drops the decoder",
        Duration::from_secs(15),
        || {
            !decoding(&node, &watch)
                .iter()
                .any(|d| d["job"] == job.0.as_str())
        },
    )
    .await;
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    // It ended the decoder while it did not run: a trace, and an `ended` event.
    let why = "the watch dropped it; it had failed: source rx2: device unplugged";
    until("watch.ended lists it", Duration::from_secs(5), || {
        ended(&node, &watch)
            .iter()
            .any(|e| e["job"] == job.0.as_str() && e["why"] == why)
    })
    .await;
    until("an ended event", Duration::from_secs(5), || {
        !events.watch("ended").is_empty()
    })
    .await;
    let e = &events.watch("ended")[0];
    assert_eq!(e["job"], job.0.as_str(), "{e}");
    assert_eq!(e["why"], why, "{e}");
    heal_rx2_and_check_gone(&node, &port2, &job).await;
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    node.job_stop(&watch).await.unwrap();
}

/// The watch's source faults, then the source of the decoder it placed elsewhere; the
/// watch's source heals first, inside the bound, and its next run does not re-adopt the
/// failed decoder: it is ended as the watch's, so its source's heal does not bring it back
/// unlisted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decoder_not_re_adopted_for_its_own_sources_fault_does_not_come_back_unlisted() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port, port2) = faultable_both(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    port2.set_fault(Some("device unplugged".into()));
    until("the decoder fails", Duration::from_secs(10), || {
        matches!(state(&node, &job), Some(JobState::Failed { .. }))
    })
    .await;
    port.heal();
    until("the watch runs again", Duration::from_secs(15), || {
        state(&node, &watch) == Some(JobState::Running)
    })
    .await;
    until(
        "the run does not re-adopt the decoder",
        Duration::from_secs(20),
        || {
            !decoding(&node, &watch)
                .iter()
                .any(|d| d["job"] == job.0.as_str())
        },
    )
    .await;
    heal_rx2_and_check_gone(&node, &port2, &job).await;
    node.job_stop(&watch).await.unwrap();
}

/// A watch that will not re-adopt a decoder on its own source that its source's fault
/// ended (the port healthy again) waits for that source's gate to end it; a `replace`
/// holding the gate that stops the watch is not kept waiting on it. The watch gives way,
/// its teardown ends the decoder, and nothing the watch placed runs afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_holding_the_gate_is_not_kept_waiting_by_a_watch_ending_a_dropped_decoder() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(src.clone());
    let node = Arc::new(node_over(dir.path(), vec![(port.clone(), src)], None).await);
    let watch = start_watch(&node, serde_json::json!({"gone_ms": READOPT_GONE_MS})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    fail_the_watch(&node, &port, &watch).await;
    until("the decoder fails", Duration::from_secs(10), || {
        matches!(state(&node, &job), Some(JobState::Failed { .. }))
    })
    .await;
    node.begin_shutdown();
    until("rx is let go", Duration::from_secs(10), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    drop(events);
    drop(node);
    // The watch as a node that stopped while it ran leaves it, its decoder failed with
    // the source's fault: the next start resumes the watch, not the decoder.
    let file = dir.path().join(format!("state/jobs/{}.json", watch.0));
    let mut rec: zeta_core::job::JobRecord =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    rec.state = JobState::Running;
    std::fs::write(&file, serde_json::to_vec(&rec).unwrap()).unwrap();

    let waits = zeta_core::node::watch::test_gate_waits();
    let src = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(src.clone());
    let node = Arc::new(node_over(dir.path(), vec![(port, src)], None).await);
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    // The gate, held as a `replace` holds it.
    let gate = node.debug_gate(&rx()).await;
    until(
        "the watch waits for the gate to end the decoder",
        Duration::from_secs(20),
        || zeta_core::node::watch::test_gate_waits() > waits,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), node.debug_stop_gated(&watch))
        .await
        .expect("the stop returns while the gate is held")
        .unwrap();
    drop(gate);
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    until("nothing holds rx", Duration::from_secs(10), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    // The teardown marked it the watch's: out of the history, for no heal to bring back.
    until(
        "the decoder leaves the history",
        Duration::from_secs(10),
        || record(&node, &job).is_none(),
    )
    .await;
    assert!(
        node.job_list().iter().all(|r| r.state != JobState::Running),
        "{:?}",
        running(&node)
    );
}

/// A port over a file source that counts its idles.
struct Idling {
    inner: Arc<FileSource>,
    idles: AtomicUsize,
}

impl Idling {
    fn idles(&self) -> usize {
        self.idles.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Port for Idling {
    fn id(&self) -> &SourceId {
        self.inner.id()
    }
    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        self.inner.tune(t).await
    }
    fn current(&self) -> Option<Tuning> {
        self.inner.current()
    }
    fn subscribe(&self) -> IqReceiver {
        self.inner.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.inner.fault()
    }
    async fn idle(&self) {
        self.idles.fetch_add(1, Ordering::SeqCst);
        self.inner.idle().await
    }
}

/// A node over a tunable `rx` and a plain, untunable `rx2` that counts its idles.
async fn free_rx2_counting_idles(dir: &Path) -> (Arc<Node>, Arc<Idling>) {
    let a = file_source("rx", &fixtures().pocsag);
    let b = file_source_with("rx2", &fixtures().pocsag, false);
    let idling = Arc::new(Idling {
        inner: b.clone(),
        idles: AtomicUsize::new(0),
    });
    let ports: Vec<(Arc<dyn Port>, Arc<FileSource>)> = vec![(a.clone(), a), (idling.clone(), b)];
    (Arc::new(node_over(dir, ports, None).await), idling)
}

/// A healthy watch on `rx` keeping its decoder on `rx2`, replaced by a `job_start` that
/// holds `rx`'s gate while something else holds `rx2`'s (a crossed replace, or a set's
/// start holding both): the replace answers, the decoder is stopped, and once `rx2`'s
/// gate is let go the radio nobody holds is idled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_of_a_healthy_watch_is_not_kept_waiting_by_its_decoders_gate() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, rx2_port) = free_rx2_counting_idles(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let gate = node.debug_gate(&rx2()).await;
    let idles = rx2_port.idles();
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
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
        replace: vec![watch.clone()],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let measure = match tokio::time::timeout(Duration::from_secs(10), node.apply(op))
        .await
        .expect("the replace answers while rx2's gate is held")
    {
        Ok(OpResult::Job(j)) => j,
        r => panic!("replace of the watch: {r:?}"),
    };
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    drop(gate);
    until("rx2 is idled", Duration::from_secs(10), || {
        rx2_port.idles() > idles
    })
    .await;
    assert!(
        node.lease_holders(&rx2()).is_empty(),
        "{:?}",
        node.lease_holders(&rx2())
    );
    node.job_stop(&measure).await.unwrap();
}

/// A stop of a healthy watch whose caller holds the gates of both the watch's source and
/// its decoder's, taken in source-id order as a set's start takes them, ends the watch and
/// its decoder on the other source.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_holding_both_gates_ends_a_watch_and_its_decoder_elsewhere() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, rx2_port) = free_rx2_counting_idles(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let gates = (node.debug_gate(&rx()).await, node.debug_gate(&rx2()).await);
    let idles = rx2_port.idles();
    tokio::time::timeout(Duration::from_secs(10), node.debug_stop_gated(&watch))
        .await
        .expect("the stop returns while both gates are held")
        .unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    drop(gates);
    until("rx2 is idled", Duration::from_secs(10), || {
        rx2_port.idles() > idles
    })
    .await;
    until("nothing holds rx or rx2", Duration::from_secs(10), || {
        node.lease_holders(&rx()).is_empty() && node.lease_holders(&rx2()).is_empty()
    })
    .await;
}

/// A node over a faultable `rx` alone, `rx2` absent.
async fn faultable_alone(dir: &Path) -> Arc<Node> {
    let a = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(a.clone());
    Arc::new(node_over(dir, vec![(port as Arc<dyn Port>, a)], None).await)
}

/// A restart past the bound with the decoder's source absent (the decoder not resumed)
/// ends it all the same: off the watch's list and out of the history, so the next start
/// with the source back does not resume it with no watch to stop it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_past_the_bound_ends_a_decoder_not_resumed() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    // The failure as a node that failed it two hours ago and restarted since reads it.
    let mut w = node.job_context(&watch).unwrap()["watch"].clone();
    let at = w["failed_ns"].as_u64().expect("the failure is recorded");
    w["failed_ns"] = (at - 2 * HOUR_MS * 1_000_000).into();
    node.job_context_merge(&watch, serde_json::json!({ "watch": w }))
        .unwrap();
    node.begin_shutdown();
    until("the decoder lets rx2 go", Duration::from_secs(10), || {
        node.lease_holders(&rx2()).is_empty()
    })
    .await;
    drop(node);

    let node = faultable_alone(dir.path()).await;
    until("the decoder is ended", Duration::from_secs(15), || {
        decoding(&node, &watch).is_empty() && record(&node, &job).is_none()
    })
    .await;
    let file = dir
        .path()
        .join("state/jobs")
        .join(format!("{}.json", job.0));
    assert!(!file.exists(), "{}", file.display());
    node.begin_shutdown();
    drop(node);

    let (node, _port) = faultable_and_free(dir.path()).await;
    assert_eq!(record(&node, &job), None);
    assert!(node.lease_holders(&rx2()).is_empty());
    assert!(matches!(
        state(&node, &watch),
        Some(JobState::Failed { .. })
    ));
}

/// The operator's `job_stop` of a watch its port's fault failed ends the decoder it placed
/// on another source at once, well inside the bound, and leaves an operator's job on the
/// same band alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_of_a_failed_watch_stops_the_decoder_it_placed_elsewhere() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    let hand = hand_demod_on_rx2(&node, record(&node, &job).unwrap().tuning).await;
    fail_the_watch(&node, &port, &watch).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));

    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    assert_eq!(state(&node, &hand), Some(JobState::Running));
    node.job_stop(&hand).await.unwrap();
}

/// The operator's `job_stop` of a watch its port's fault failed is a stop: the heal of its
/// source does not run it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_of_a_failed_watch_is_not_undone_by_the_heal() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(src.clone());
    let node = Arc::new(node_over(dir.path(), vec![(port.clone(), src)], None).await);
    let watch = start_watch(&node, serde_json::json!({})).await;
    fail_the_watch(&node, &port, &watch).await;

    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    port.heal();
    until("the recovery is over", Duration::from_secs(10), || {
        node.debug_fault_episode(&rx()).is_none()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    assert!(
        node.job_list().iter().all(|r| r.state != JobState::Running),
        "{:?}",
        running(&node)
    );
}

/// The operator's `job_stop` of a watch its port's fault failed ends the decoder it kept
/// on that source too, failed with the same fault: it leaves the history, so the heal
/// does not relaunch it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_of_a_failed_watch_ends_its_failed_decoder_for_the_heal() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = zeta_core::test_fixtures::FaultablePort::new(src.clone());
    let node = Arc::new(node_over(dir.path(), vec![(port.clone(), src)], None).await);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    fail_the_watch(&node, &port, &watch).await;
    until("the decoder fails", Duration::from_secs(10), || {
        matches!(state(&node, &job), Some(JobState::Failed { .. }))
    })
    .await;

    node.job_stop(&watch).await.unwrap();
    assert_eq!(record(&node, &job), None);
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    port.heal();
    until("the recovery is over", Duration::from_secs(10), || {
        node.debug_fault_episode(&rx()).is_none()
    })
    .await;
    assert_eq!(record(&node, &job), None);
    stop_all(&node).await;
}

/// The operator's `job_stop` of a failed watch, dropped while it waits for the gate of a
/// decoder's source (a transport's timeout), still ends the failed decoder it placed
/// there once the gate is free: it leaves the history, and that source's heal does not
/// bring it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_of_a_failed_watch_dropped_at_a_gate_still_ends_the_decoder() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port, port2) = faultable_both(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    port2.set_fault(Some("device unplugged".into()));
    until("the decoder fails", Duration::from_secs(10), || {
        matches!(state(&node, &job), Some(JobState::Failed { .. }))
    })
    .await;

    let gate = node.debug_gate(&rx2()).await;
    {
        // Dropped once the decoder is off the watch's list, waiting for rx2's gate.
        let stop = node.job_stop(&watch);
        tokio::pin!(stop);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !decoding(&node, &watch).is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "the list is taken");
            tokio::select! {
                r = &mut stop => panic!("the stop returned with the gate held: {r:?}"),
                _ = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
    }
    assert!(matches!(state(&node, &job), Some(JobState::Failed { .. })));
    drop(gate);
    until(
        "the decoder leaves the history",
        Duration::from_secs(10),
        || record(&node, &job).is_none(),
    )
    .await;
    heal_rx2_and_check_gone(&node, &port2, &job).await;
    assert!(
        node.job_list().iter().all(|r| r.state != JobState::Running),
        "{:?}",
        running(&node)
    );
}

/// A watch resumed at a start waits for another source's gate to end the decoder it placed
/// there, not resumed (the source is absent), and is stopped meanwhile: the stop does not
/// wait for that gate, and the decoder ends `stopped` as the watch's or gone. Its mark is
/// made again under the gate once it is free (whether a recovery that read the record
/// first relaunched it is not raced here); the next start, with the source back, runs
/// nothing there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_stopped_while_another_sources_gate_is_held_ends_its_decoder_there() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    node.begin_shutdown();
    until("the decoder lets rx2 go", Duration::from_secs(10), || {
        node.lease_holders(&rx2()).is_empty()
    })
    .await;
    drop(node);

    let waits = zeta_core::node::watch::test_gate_waits();
    let node = faultable_alone(dir.path()).await;
    // The resumed run waits for the decoder to run before it ends it.
    let gate = node.debug_gate(&rx2()).await;
    until(
        "the watch waits for rx2's gate to end the decoder",
        Duration::from_secs(20),
        || zeta_core::node::watch::test_gate_waits() > waits,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), node.job_stop(&watch))
        .await
        .expect("the stop returns while rx2's gate is held")
        .unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    let left = state(&node, &job);
    assert!(
        matches!(left, None | Some(JobState::Stopped)),
        "the decoder: {left:?}"
    );
    drop(gate);
    node.begin_shutdown();
    drop(node);

    let (node, _port) = faultable_and_free(dir.path()).await;
    let left = state(&node, &job);
    assert!(
        matches!(left, None | Some(JobState::Stopped)),
        "the decoder: {left:?}"
    );
    assert!(node.lease_holders(&rx2()).is_empty());
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
}

/// A running watch replaced by a rigid job while its port faults (the fault comes between
/// the replace's stop and the run's exit, which then keeps its decoders for a recovery)
/// ends what it kept as a `job_stop` does: the decoder in its capture and the one it
/// placed on another source, both failed with their sources' faults, end, its list is
/// empty, and the heal of either source relaunches neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_of_a_watch_whose_port_faults_ends_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, port, port2) = faultable_both_over(dir.path(), &fixtures().pocsag3).await;
    // The first page goes to rx2, which is then not free: the second stays in the capture.
    let mut params = span_params(&["pocsag_decode"]);
    params["decode_on"] = "free".into();
    params["prefer"] = serde_json::json!(["rx2"]);
    params["max_decoders"] = 2.into();
    let watch = start_watch(&node, params).await;
    let jobs = n_decoders_without_identify(&node, &watch, 2).await;
    let mut on: Vec<String> = jobs
        .iter()
        .map(|j| record(&node, j).unwrap().source.0)
        .collect();
    on.sort();
    assert_eq!(on, ["rx", "rx2"], "{:?}", node.job_context(&watch));

    let (reached, resume) = zeta_core::test_fixtures::pause_at("watch_end");
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
        bandwidth_hz: Hz(POCSAG_WIDTH_HZ),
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
        replace: vec![watch.clone()],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let replace = tokio::spawn({
        let node = node.clone();
        async move { node.apply(op).await }
    });
    tokio::time::timeout(Duration::from_secs(10), reached)
        .await
        .expect("the watch's run ends")
        .unwrap();
    // Both radios fault while the replace holds rx's gate and the run is still to exit,
    // and both decoders fail with them: each source's heal would relaunch its own.
    port.set_fault(Some("device unplugged".into()));
    port2.set_fault(Some("device unplugged".into()));
    until("both decoders fail", Duration::from_secs(10), || {
        jobs.iter()
            .all(|j| matches!(state(&node, j), Some(JobState::Failed { .. })))
    })
    .await;
    resume.send(()).unwrap();
    let r = tokio::time::timeout(Duration::from_secs(15), replace)
        .await
        .expect("the replace returns")
        .unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped), "{r:?}");
    let ended = |j: &JobId| matches!(state(&node, j), None | Some(JobState::Stopped));
    until(
        "both decoders end, off the watch's list",
        Duration::from_secs(15),
        || decoding(&node, &watch).is_empty() && jobs.iter().all(ended),
    )
    .await;

    for (id, p) in [(rx(), &port), (rx2(), &port2)] {
        until("the fault episode is open", Duration::from_secs(10), || {
            node.debug_fault_episode(&id).is_some()
        })
        .await;
        p.heal();
        until("the recovery is over", Duration::from_secs(15), || {
            node.debug_fault_episode(&id).is_none()
        })
        .await;
    }
    for j in &jobs {
        let left = state(&node, j);
        assert!(
            matches!(left, None | Some(JobState::Stopped)),
            "{j:?}: {left:?}"
        );
        for s in [rx(), rx2()] {
            assert!(
                node.lease_holders(&s).iter().all(|(h, _)| h != j),
                "{:?}",
                node.lease_holders(&s)
            );
        }
    }
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    stop_all(&node).await;
}

/// A failed watch inside its bound that lists a decoder on another source is kept from
/// the history prune at a restart, however many records ended after it: the bound still
/// finds it, and stops the decoder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_watch_inside_its_bound_outlives_the_history_cap_at_a_restart() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    fail_the_watch(&node, &port, &watch).await;
    node.begin_shutdown();
    until("the decoder lets rx2 go", Duration::from_secs(10), || {
        node.lease_holders(&rx2()).is_empty()
    })
    .await;
    drop(node);
    // The history filled past its cap with records that ended after the watch failed,
    // each on its own band (so none is a re-run of another).
    let jobs = dir.path().join("state/jobs");
    let decoder: zeta_core::job::JobRecord =
        serde_json::from_slice(&std::fs::read(jobs.join(format!("{}.json", job.0))).unwrap())
            .unwrap();
    let after = wall_ns();
    for i in 0..=zeta_core::node::JOB_HISTORY_MAX as u64 {
        let mut r = decoder.clone();
        r.id = JobId::new();
        r.state = JobState::Stopped;
        r.context = serde_json::json!({});
        r.created_ns = Timestamp(after + i);
        r.tuning.center_hz = Hz(r.tuning.center_hz.0 + (i + 1) * 25_000);
        std::fs::write(
            jobs.join(format!("{}.json", r.id.0)),
            serde_json::to_vec(&r).unwrap(),
        )
        .unwrap();
    }

    let (node, _port) = faultable_and_free(dir.path()).await;
    assert!(
        matches!(state(&node, &watch), Some(JobState::Failed { .. })),
        "{:?}",
        state(&node, &watch)
    );
    assert!(
        decoding(&node, &watch)
            .iter()
            .any(|d| d["job"] == job.0.as_str()),
        "{:?}",
        node.job_context(&watch)
    );
    bound.to(1);
    until("the decoder is stopped", Duration::from_secs(15), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["note"], format!("watch {} failed", watch.0), "{ctx}");
}

/// Whether `watch.decoding` lists `job`.
fn lists(node: &Node, watch: &JobId, job: &JobId) -> bool {
    decoding(node, watch)
        .iter()
        .any(|d| d["job"] == job.0.as_str())
}

/// The operator's `job_restart` of `job`.
async fn restart(node: &Node, job: &JobId) -> Result<OpResult, zeta_core::ops::OpError> {
    let op = Op::JobRestart {
        job: job.clone(),
        replace: vec![],
    };
    node.apply(op).await
}

/// The entries of `watch.ended` (the decoders the watch ended while they did not run).
fn ended(node: &Node, watch: &JobId) -> Vec<Value> {
    node.job_context(watch)
        .and_then(|c| c["watch"]["ended"].as_array().cloned())
        .unwrap_or_default()
}

/// Start a watch on `rx` with `params` that places its decoder on `rx2`, fail the watch
/// by its source's fault, then stop the decoder: the failed watch still lists it. The
/// watch's id and the decoder's.
async fn failed_watch_listing_a_stopped_decoder(
    node: &Arc<Node>,
    port: &zeta_core::test_fixtures::FaultablePort,
    mut params: Value,
) -> (JobId, JobId) {
    params["decode_on"] = "free".into();
    params["prefer"] = serde_json::json!(["rx2"]);
    if params.get("modes").is_none() {
        params["gone_ms"] = READOPT_GONE_MS.into();
    }
    let watch = start_watch(node, params).await;
    until("a decoder", Duration::from_secs(40), || {
        !decoding(node, &watch).is_empty()
    })
    .await;
    let job = JobId(decoding(node, &watch)[0]["job"].as_str().unwrap().into());
    assert_eq!(record(node, &job).unwrap().source, rx2());
    fail_the_watch(node, port, &watch).await;
    node.job_stop(&job).await.unwrap();
    assert_eq!(state(node, &job), Some(JobState::Stopped));
    assert!(lists(node, &watch, &job), "{:?}", node.job_context(&watch));
    (watch, job)
}

/// Under the default `on_restart` (`release`), a `job_restart` of a decoder its failed
/// watch still lists takes it off the watch's list, noted `released`: it runs as the
/// operator's job past the watch's bound. Once the watch's source heals, the watch runs,
/// lists no decoder and starts none on the signal the released one serves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_decoder_is_released_from_its_failed_watch() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job) =
        failed_watch_listing_a_stopped_decoder(&node, &port, serde_json::json!({})).await;
    let before = wall_ns();
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(
        !lists(&node, &watch, &job),
        "{:?}",
        node.job_context(&watch)
    );
    let released = node.job_context(&job).unwrap()["released"].clone();
    assert_eq!(released["from"], watch.0.as_str(), "{released}");
    assert_eq!(released["by"], "job_restart", "{released}");
    assert!(
        released["t_ns"].as_u64().is_some_and(|t| t >= before),
        "{released}"
    );
    // Past the bound and several of its checks (one a second): the decoder runs on.
    bound.to(200);
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    let ctx = node.job_context(&job).unwrap();
    assert!(ctx.get("note").is_none(), "{ctx}");

    let events = Events::of(&node, &watch);
    port.heal();
    until("the watch runs again", Duration::from_secs(15), || {
        state(&node, &watch) == Some(JobState::Running)
    })
    .await;
    until("the watch sees the signal", Duration::from_secs(30), || {
        events.signals().iter().any(|e| e["state"] == "new")
    })
    .await;
    // Several of the loop's passes after the signal: it was left to the released decoder.
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert!(
        events.watch("identifying").is_empty() && events.watch("decoding").is_empty(),
        "{:#?}",
        events.all()
    );
    assert!(
        decoding(&node, &watch).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    assert_eq!(state(&node, &job), Some(JobState::Running));
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &job), Some(JobState::Running));
    node.job_stop(&job).await.unwrap();
}

/// A released decoder no longer counts against `max_decoders`: the healed watch at one
/// decoder starts one on another signal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_released_decoder_frees_its_watchs_slot() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free_over(dir.path(), &fixtures().pocsag3).await;
    let mut params = span_params(&["pocsag_decode"]);
    params["max_decoders"] = 1.into();
    let (watch, job) = failed_watch_listing_a_stopped_decoder(&node, &port, params).await;
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    assert!(!lists(&node, &watch, &job));
    port.heal();
    until(
        "the healed watch decodes another page",
        SPAN_ALL_THREE,
        || {
            let ids = decoder_ids(&node, &watch);
            ids.len() == 1 && ids[0] != job
        },
    )
    .await;
    let other = decoder_ids(&node, &watch)[0].clone();
    assert_ne!(
        decoder_center(&node, &other),
        decoder_center(&node, &job),
        "a second decoder on the released one's page"
    );
    assert_eq!(state(&node, &job), Some(JobState::Running));
    node.job_stop(&watch).await.unwrap();
    node.job_stop(&job).await.unwrap();
}

/// With `on_restart: keep`, the restarted decoder stays the watch's, noted `kept_by`: the
/// bound stops it with the watch's note, and as it ran, `watch.ended` does not list it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_decoder_kept_by_its_failed_watch_is_stopped_at_the_bound() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let params = serde_json::json!({"on_restart": "keep"});
    let (watch, job) = failed_watch_listing_a_stopped_decoder(&node, &port, params).await;
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(lists(&node, &watch, &job), "{:?}", node.job_context(&watch));
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["kept_by"], watch.0.as_str(), "{ctx}");
    assert!(ctx.get("released").is_none(), "{ctx}");
    bound.to(200);
    until(
        "the bound stops the decoder",
        Duration::from_secs(15),
        || state(&node, &job) == Some(JobState::Stopped),
    )
    .await;
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["note"], format!("watch {} failed", watch.0), "{ctx}");
    assert!(decoding(&node, &watch).is_empty());
    let ended = ended(&node, &watch);
    assert!(
        ended.iter().all(|e| e["job"] != job.0.as_str()),
        "{ended:?}"
    );
}

/// The bound takes a failed watch's decoders off its list at once, then ends them one at
/// a time. A decoder the operator restarts meanwhile, before the bound reaches it, is
/// still the watch's to release: it runs on, noted `released`, without the bound's note.
/// Here the bound waits on the first decoder's stop (on `rx2`), its stage's end held,
/// while the second (on `rx3`) is restarted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decoder_restarted_while_the_bound_ends_another_is_released() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let free = ["rx2", "rx3"];
    let (node, port) =
        faultable_and_free_with(dir.path(), &fixtures().pocsag3, holding_registry(), &free).await;
    let mut params = span_params(&["pocsag_decode"]);
    params["decode_on"] = "free".into();
    params["prefer"] = serde_json::json!(free);
    let watch = start_watch(&node, params).await;
    let placed = |n: &Node| {
        let on = |j: &JobId| record(n, j).map(|r| r.source.0);
        let ids = decoder_ids(n, &watch);
        let at = |s: &str| ids.iter().find(|j| on(j).as_deref() == Some(s)).cloned();
        at("rx2").zip(at("rx3"))
    };
    until("a decoder on each free source", SPAN_ALL_THREE, || {
        placed(&node).is_some()
    })
    .await;
    let (mut first, mut second) = placed(&node).unwrap();
    // The bound ends them in list order: `first` is the one it reaches first.
    let ids = decoder_ids(&node, &watch);
    let pos = |j: &JobId| ids.iter().position(|i| i == j);
    if pos(&second) < pos(&first) {
        std::mem::swap(&mut first, &mut second);
    }
    fail_the_watch(&node, &port, &watch).await;
    node.job_stop(&second).await.unwrap();
    assert_eq!(state(&node, &first), Some(JobState::Running));
    assert!(lists(&node, &watch, &second));

    let hold = hold_stops();
    bound.to(200);
    until(
        "the bound stops the first decoder",
        Duration::from_secs(15),
        || state(&node, &first) == Some(JobState::Stopped),
    )
    .await;
    assert!(!lists(&node, &watch, &second), "taken with the first");
    match restart(&node, &second).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, second),
        r => panic!("job_restart: {r:?}"),
    }
    hold.release();
    let on = record(&node, &first).unwrap().source;
    until("the bound is done", Duration::from_secs(15), || {
        node.lease_holders(&on).iter().all(|(j, _)| *j != first)
    })
    .await;
    // Several of the bound's checks (one a second) past its end of the first.
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert_eq!(state(&node, &second), Some(JobState::Running));
    let ctx = node.job_context(&second).unwrap();
    assert_eq!(ctx["released"]["from"], watch.0.as_str(), "{ctx}");
    assert!(ctx.get("note").is_none(), "{ctx}");
    assert!(decoding(&node, &watch).is_empty());
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &second), Some(JobState::Running));
    node.job_stop(&second).await.unwrap();
}

/// An operator's `measure` on `source` at the page's band; its id.
async fn measure_on(node: &Node, source: SourceId) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source,
        center_hz: Hz(POCSAG_HZ),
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
        Ok(OpResult::Job(j)) => j,
        r => panic!("measure: {r:?}"),
    }
}

/// List `attached` and `choose` in the watch's `watch.decoding` entry of `job`, as a
/// choosing watch keeps them (the jobs here stand in for its riders and its `choose`).
fn list_with(node: &Node, watch: &JobId, job: &JobId, attached: &[&JobId], choose: Option<&JobId>) {
    let mut w = node.job_context(watch).unwrap()["watch"].clone();
    let entry = (w["decoding"].as_array_mut().unwrap().iter_mut())
        .find(|d| d["job"] == job.0.as_str())
        .unwrap();
    entry["attached"] = attached
        .iter()
        .map(|j| j.0.as_str())
        .collect::<Vec<_>>()
        .into();
    if let Some(c) = choose {
        entry["choose"] = c.0.as_str().into();
    }
    node.job_context_merge(watch, serde_json::json!({ "watch": w }))
        .unwrap();
}

/// A failed watch on `rx` whose decoder runs on `rx2`, with `rx_jobs` operator jobs on
/// `rx` that failed with the watch's fault: the watch's id, the decoder's, and theirs.
async fn failed_watch_beside(
    node: &Arc<Node>,
    port: &zeta_core::test_fixtures::FaultablePort,
    rx_jobs: usize,
) -> (JobId, JobId, Vec<JobId>) {
    let params = serde_json::json!({
        "decode_on": "free", "prefer": ["rx2"], "gone_ms": READOPT_GONE_MS,
    });
    let watch = start_watch(node, params).await;
    until("a decoder", Duration::from_secs(40), || {
        !decoding(node, &watch).is_empty()
    })
    .await;
    let job = JobId(decoding(node, &watch)[0]["job"].as_str().unwrap().into());
    assert_eq!(record(node, &job).unwrap().source, rx2());
    let mut on_rx = Vec::new();
    for _ in 0..rx_jobs {
        on_rx.push(measure_on(node, rx()).await);
    }
    fail_the_watch(node, port, &watch).await;
    for j in &on_rx {
        until("the job fails with rx", Duration::from_secs(10), || {
            matches!(state(node, j), Some(JobState::Failed { .. }))
        })
        .await;
    }
    (watch, job, on_rx)
}

/// A decoder released from its failed watch takes the jobs attached to it with it, each
/// noted `released` as it is: the bound ends neither, and the heal of the rider's source
/// brings back nothing that is neither the watch's nor noted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_released_decoders_riders_are_released_with_it() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job, on_rx) = failed_watch_beside(&node, &port, 1).await;
    let rider = on_rx[0].clone();
    list_with(&node, &watch, &job, &[&rider], None);
    node.job_stop(&job).await.unwrap();
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    for j in [&job, &rider] {
        let ctx = node.job_context(j).unwrap();
        assert_eq!(ctx["released"]["from"], watch.0.as_str(), "{j:?}: {ctx}");
        assert_eq!(ctx["released"]["by"], "job_restart", "{ctx}");
    }
    let t = |j: &JobId| node.job_context(j).unwrap()["released"]["t_ns"].clone();
    assert_eq!(t(&job), t(&rider));
    assert!(decoding(&node, &watch).is_empty());
    // Past the bound and several of its checks (one a second).
    bound.to(200);
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    let r = record(&node, &rider).expect("the rider is not ended as the watch's");
    assert_eq!(r.owner, None);
    assert!(
        ended(&node, &watch).is_empty(),
        "{:?}",
        ended(&node, &watch)
    );

    port.heal();
    until(
        "the rider comes back with rx",
        Duration::from_secs(15),
        || state(&node, &rider) == Some(JobState::Running),
    )
    .await;
    // Every job that runs is the watch's, listed, or noted released from it.
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    for r in node.job_list() {
        if r.state != JobState::Running || r.id == watch || lists(&node, &watch, &r.id) {
            continue;
        }
        assert!(
            r.owner.is_some() || r.context["released"]["from"] == watch.0.as_str(),
            "{:?} runs, neither the watch's nor noted: {}",
            r.id,
            r.context
        );
    }
    stop_all(&node).await;
}

/// A rider the operator restarts on its own leaves its decoder's entry, noted `released`;
/// the decoder and the entry stay the watch's, and the bound ends the decoder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_restarted_on_its_own_is_released_alone() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job, _) = failed_watch_beside(&node, &port, 0).await;
    let rider = measure_on(&node, rx2()).await;
    list_with(&node, &watch, &job, &[&rider], None);
    node.job_stop(&rider).await.unwrap();
    match restart(&node, &rider).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, rider),
        r => panic!("job_restart: {r:?}"),
    }
    let ctx = node.job_context(&rider).unwrap();
    assert_eq!(ctx["released"]["from"], watch.0.as_str(), "{ctx}");
    assert!(lists(&node, &watch, &job), "{:?}", node.job_context(&watch));
    assert!(
        listed_attached(&node, &watch, &job).is_empty(),
        "{:?}",
        node.job_context(&watch)
    );
    assert!(node.job_context(&job).unwrap().get("released").is_none());
    bound.to(200);
    until(
        "the bound stops the decoder",
        Duration::from_secs(15),
        || state(&node, &job) == Some(JobState::Stopped),
    )
    .await;
    let ctx = node.job_context(&job).unwrap();
    assert_eq!(ctx["note"], format!("watch {} failed", watch.0), "{ctx}");
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_eq!(state(&node, &rider), Some(JobState::Running));
    assert!(node.job_context(&rider).unwrap().get("note").is_none());
    stop_all(&node).await;
}

/// A decoder released from an entry that holds its `choose` that does not run (here it
/// failed with the watch's own source) ends that `choose` as the watch's: marked, traced
/// in `watch.ended`, and the source's heal does not bring it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_released_decoders_choose_is_ended_as_the_watchs() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let (watch, job, on_rx) = failed_watch_beside(&node, &port, 1).await;
    let choose = on_rx[0].clone();
    list_with(&node, &watch, &job, &[], Some(&choose));
    node.job_stop(&job).await.unwrap();
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    until("the choose is ended", Duration::from_secs(10), || {
        record(&node, &choose).is_none_or(|r| r.owner.as_ref() == Some(&watch))
    })
    .await;
    let ended = ended(&node, &watch);
    let e = ended
        .iter()
        .find(|e| e["job"] == choose.0.as_str())
        .unwrap_or_else(|| panic!("{ended:?}"));
    assert_eq!(
        e["why"], "the watch released its decoder; it had failed: source rx: device unplugged",
        "{e}"
    );
    port.heal();
    until("the watch runs again", Duration::from_secs(15), || {
        state(&node, &watch) == Some(JobState::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    assert_ne!(state(&node, &choose), Some(JobState::Running));
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

/// With `on_restart: refuse`, the restart of a decoder the watch lists is refused, and
/// the record is as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_of_a_listed_decoder_is_refused_under_on_restart_refuse() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _bound = Bound::set(HOUR_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = faultable_and_free(dir.path()).await;
    let params = serde_json::json!({"on_restart": "refuse"});
    let (watch, job) = failed_watch_listing_a_stopped_decoder(&node, &port, params).await;
    let before = record(&node, &job).unwrap();
    match restart(&node, &job).await {
        Err(zeta_core::ops::OpError::Other { message }) => assert_eq!(
            message,
            format!(
                "job {} is listed by watch {} (on_restart: refuse): restart the watch, or start a new job",
                job.0, watch.0
            )
        ),
        r => panic!("expected a refusal, got {r:?}"),
    }
    assert_eq!(record(&node, &job).unwrap(), before);
    assert!(lists(&node, &watch, &job), "{:?}", node.job_context(&watch));
}

/// An `on_restart` other than `release`, `keep` and `refuse` is refused at `job_start` and
/// at `graph_put`, naming the three.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_on_restart_is_refused_at_job_start_and_graph_put() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let refusal = "\"drop\" is not one of \"release\", \"keep\" or \"refuse\"";
    let bad = watch_graph(&node, serde_json::json!({"on_restart": "drop"}));
    let e = node
        .job_start(
            "watch",
            rx(),
            capture(),
            bad,
            Some(Hz(RATE_HZ as u64)),
            false,
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains(refusal), "{e}");
    assert!(running(&node).is_empty(), "{:?}", running(&node));

    let watch = start_watch(&node, serde_json::json!({})).await;
    let graph = match node.apply(Op::GraphGet { job: watch.clone() }).await {
        Ok(OpResult::Graph(g)) => g,
        r => panic!("graph_get: {r:?}"),
    };
    let mut bad = graph.clone();
    let detect = bad.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["on_restart"] = "drop".into();
    let op = Op::GraphPut {
        job: watch.clone(),
        graph: bad,
    };
    let e = node.apply(op).await.unwrap_err();
    assert!(e.to_string().contains(refusal), "{e}");
    assert_eq!(record(&node, &watch).unwrap().graph, graph);
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
}

/// A running watch that waits to re-adopt a decoder that does not run (a node restart's
/// resume, its decoder stopped meanwhile) lets go of it when the operator restarts it:
/// the run does not adopt it, publishes `released`, and the decoder runs on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_watch_lets_go_of_a_decoder_restarted_before_it_adopts_it() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = faultable_and_free(dir.path()).await;
    let (watch, job) = watch_decoding_on_rx2(&node).await;
    node.begin_shutdown();
    until("rx2 is let go", Duration::from_secs(10), || {
        node.lease_holders(&rx2()).is_empty()
    })
    .await;
    drop(node);
    // The decoder as a node that stopped it before it stopped itself leaves it: the next
    // start resumes the watch, listing it, and not the decoder.
    let file = dir.path().join(format!("state/jobs/{}.json", job.0));
    let mut rec: zeta_core::job::JobRecord =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    rec.state = JobState::Stopped;
    std::fs::write(&file, serde_json::to_vec(&rec).unwrap()).unwrap();
    // A stopped job attached to it, listed in its entry as a choosing watch lists a rider.
    // An id the loader reads (a ULID): the decoder's, its last digit changed.
    let (head, last) = job.0.split_at(job.0.len() - 1);
    let rider = JobId(format!("{head}{}", if last == "0" { "1" } else { "0" }));
    let mut r = rec.clone();
    // Of its own kind, so the history does not read it as a re-run of the decoder.
    (r.id, r.input, r.kind) = (rider.clone(), Some(job.clone()), "transcribe".into());
    let jobs = dir.path().join("state/jobs");
    std::fs::write(
        jobs.join(format!("{}.json", rider.0)),
        serde_json::to_vec(&r).unwrap(),
    )
    .unwrap();
    let wfile = jobs.join(format!("{}.json", watch.0));
    let mut w: Value = serde_json::from_slice(&std::fs::read(&wfile).unwrap()).unwrap();
    w["context"]["watch"]["decoding"][0]["attached"] = serde_json::json!([rider.0]);
    std::fs::write(&wfile, serde_json::to_vec(&w).unwrap()).unwrap();

    let (node, _port) = faultable_and_free(dir.path()).await;
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    assert!(lists(&node, &watch, &job));
    let events = Events::of(&node, &watch);
    // The run waits up to 5 s for the decoder to run; the collector subscribes meanwhile.
    tokio::time::sleep(Duration::from_millis(300)).await;
    match restart(&node, &job).await {
        Ok(OpResult::Job(j)) => assert_eq!(j, job),
        r => panic!("job_restart: {r:?}"),
    }
    until(
        "the watch publishes released",
        Duration::from_secs(10),
        || !events.watch("released").is_empty(),
    )
    .await;
    let e = &events.watch("released")[0];
    assert_eq!(e["job"], job.0.as_str(), "{e}");
    // Its rider went with it, named in the one event, and noted as it is.
    assert_eq!(e["riders"], serde_json::json!([rider.0]), "{e}");
    assert_eq!(events.watch("released").len(), 1, "{:#?}", events.all());
    let ctx = node.job_context(&rider).unwrap();
    assert_eq!(ctx["released"]["from"], watch.0.as_str(), "{ctx}");
    until("the watch lists it no more", Duration::from_secs(5), || {
        !lists(&node, &watch, &job)
    })
    .await;
    // Past the adoption's confirmation: the watch has not stopped it.
    tokio::time::sleep(Duration::from_millis(READOPT_GONE_MS + 2_000)).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert!(
        !lists(&node, &watch, &job),
        "{:?}",
        node.job_context(&watch)
    );
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &job), Some(JobState::Running));
    node.job_stop(&job).await.unwrap();
}

/// A node over the FSK fixture with the quick rows: every identify ends unknown.
async fn fsk_node(dir: &Path) -> Arc<Node> {
    let src = file_source("rx", &fixtures().fsk);
    let node = node_over(
        dir,
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&fixtures().quick_modes),
    )
    .await;
    Arc::new(node)
}

/// A job a controller started is the controller's to start again: `job_restart` refuses
/// it naming its owner. An owned record leaves the job list as soon as its run ends, so
/// the watch's capture child is caught `stopped` while its stage's end is held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_of_a_job_a_watch_started_is_refused_naming_the_watch() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().fsk);
    let ports = vec![(src.clone() as Arc<dyn Port>, src)];
    let stages = capture_holding_registry();
    let node =
        Arc::new(node_over_with(dir.path(), ports, Some(&fixtures().quick_modes), stages).await);
    let params = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": 32}});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("a capturing event", Duration::from_secs(60), || {
        !events.watch("capturing").is_empty()
    })
    .await;
    let child = JobId(events.watch("capturing")[0]["job"].as_str().unwrap().into());
    until("the capture child runs", Duration::from_secs(5), || {
        state(&node, &child) == Some(JobState::Running)
    })
    .await;
    assert_eq!(record(&node, &child).unwrap().owner, Some(watch.clone()));
    let hold = hold_stops();
    let stop = {
        let (node, child) = (node.clone(), child.clone());
        tokio::spawn(async move { node.job_stop(&child).await })
    };
    until(
        "the child is stopped, its end held",
        Duration::from_secs(5),
        || state(&node, &child) == Some(JobState::Stopped),
    )
    .await;
    // Refused at once, not after the held end.
    let refused = tokio::time::timeout(Duration::from_secs(5), restart(&node, &child)).await;
    match refused.expect("the refusal does not wait for the run's end") {
        Err(zeta_core::ops::OpError::Other { message }) => assert_eq!(
            message,
            format!(
                "job {} was started by job {}: it is that job's to start again; start a new one",
                child.0, watch.0
            )
        ),
        r => panic!("expected a refusal, got {r:?}"),
    }
    hold.release();
    stop.await.unwrap().unwrap();
    until(
        "the child leaves the job list",
        Duration::from_secs(5),
        || record(&node, &child).is_none(),
    )
    .await;
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_unknown_capture_captures_once_per_signal() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let node = fsk_node(dir.path()).await;
    let params = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": 2}});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("a captured event", Duration::from_secs(60), || {
        !events.watch("captured").is_empty()
    })
    .await;
    // A retry identifies again; it starts no second capture.
    until("a second unknown", Duration::from_secs(60), || {
        events.watch("unknown").len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let all = events.all();
    let at = |e: &Value| all.iter().position(|x| x == e).unwrap();
    let (identifying, unknown) = (events.watch("identifying"), events.watch("unknown"));
    let (capturing, captured) = (events.watch("capturing"), events.watch("captured"));
    assert_eq!(capturing.len(), 1, "{all:#?}");
    assert_eq!(captured.len(), 1, "{all:#?}");
    assert!(at(&identifying[0]) < at(&unknown[0]), "{all:#?}");
    assert!(at(&unknown[0]) < at(&capturing[0]), "{all:#?}");
    assert!(at(&capturing[0]) < at(&captured[0]), "{all:#?}");
    let child = capturing[0]["job"].as_str().unwrap().to_string();
    assert!(capturing[0]["signal"]["center_hz"].is_u64(), "{all:#?}");
    let c = &captured[0];
    assert_eq!(c["signal"], capturing[0]["signal"], "{c}");
    let ids: Vec<String> = c["captures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2, "{c}");
    assert!(c["summary"].as_str().unwrap().contains("captured"), "{c}");
    // The child inherits the watch's unknown verdict: nothing classified.
    assert!(c.get("classified").is_none(), "{c}");
    for id in &ids {
        let rec = node.bursts().get(id).expect("in the store");
        assert_eq!(rec.watch, Some(watch.clone()), "{rec:?}");
        assert_eq!(rec.job, JobId(child.clone()), "{rec:?}");
        assert_eq!(
            rec.signal.as_ref().unwrap()["center_hz"],
            capturing[0]["signal"]["center_hz"],
            "{rec:?}"
        );
        assert!(rec.bandwidth_hz.0 >= 12_500, "{rec:?}");
    }
    let ctx = node.job_context(&watch).unwrap();
    let s = &ctx["watch"]["signals"][0];
    assert_eq!(s["captures"].as_array().unwrap().len(), 2, "{ctx}");
    assert_eq!(s["captured"], true, "{ctx}");
    // The child is gone with no trace in the history.
    assert!(record(&node, &JobId(child)).is_none());
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_capture_child_proposes_once() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let node = fsk_node(dir.path()).await;
    let params = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": 2}});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("a captured event", Duration::from_secs(60), || {
        !events.watch("captured").is_empty()
    })
    .await;
    let child = JobId(
        events.watch("capturing")[0]["job"]
            .as_str()
            .unwrap()
            .to_string(),
    );
    until("one proposal", Duration::from_secs(10), || {
        node.signatures().list(None).len() == 1
    })
    .await;
    let sig = node.signatures().list(None).remove(0);
    assert_eq!(sig.provenance.jobs, [child, watch.clone()], "{sig:?}");
    assert_eq!(sig.provenance.proposed_by, "node", "{sig:?}");
    let captures = events.watch("captured")[0]["captures"].clone();
    assert_eq!(
        serde_json::json!(sig.provenance.captures),
        captures,
        "{sig:?}"
    );
    // The signal's retries identify again; they propose nothing more.
    until("a second unknown", Duration::from_secs(60), || {
        events.watch("unknown").len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(node.signatures().list(None).len(), 1);
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bad_capture_block_is_refused_naming_the_field() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let bad = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": "x"}});
    let g = watch_graph(&node, bad);
    let e = node
        .job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("capture.bursts"), "{e}");
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    // The stage's own check: a zero is named too.
    let zero = serde_json::json!({"capture": {"window_ms": 0}});
    let g = watch_graph(&node, zero);
    let e = node
        .job_start("watch", rx(), capture(), g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("capture.window_ms"), "{e}");
    // At a put: refused before anything restarts.
    let watch = start_watch(&node, serde_json::json!({})).await;
    let stream = node.job_outputs(&watch);
    let mut graph = record(&node, &watch).unwrap().graph;
    let detect = graph.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["capture"] = serde_json::json!({"bursts": "x"});
    let e = node
        .apply(Op::GraphPut {
            job: watch.clone(),
            graph,
        })
        .await
        .unwrap_err();
    assert!(e.to_string().contains("capture.bursts"), "{e}");
    assert_eq!(node.job_outputs(&watch), stream, "nothing restarted");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_the_watch_stops_a_running_capture_child() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let node = fsk_node(dir.path()).await;
    let params = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": 32}});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("a capturing event", Duration::from_secs(60), || {
        !events.watch("capturing").is_empty()
    })
    .await;
    let child = JobId(
        events.watch("capturing")[0]["job"]
            .as_str()
            .unwrap()
            .to_string(),
    );
    assert_eq!(state(&node, &child), Some(JobState::Running));
    node.job_stop(&watch).await.unwrap();
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    until("the child ends", Duration::from_secs(5), || {
        state(&node, &child) != Some(JobState::Running)
    })
    .await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    until("no lease on rx", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    assert!(events.watch("captured").is_empty(), "{:#?}", events.all());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_graphs_fft_edge_is_unfed_but_its_signal_events_are_fed() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let feed = node.bus().feed_of(&rx()).expect("feed");
    let mut feed_rx = node.bus().subscribe(&feed).unwrap();
    let watch = start_watch(&node, serde_json::json!({})).await;
    let end = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut signal = false;
    while let Ok(r) = tokio::time::timeout_at(end, feed_rx.recv()).await {
        let Ok(f) = r else { continue };
        if let Payload::Event(ref v) = f.payload {
            assert!(v.get("q").is_none(), "an fft row reached the feed: {v}");
            if v["protocol"] == "signal" && f.provenance.job.as_ref() == Some(&watch) {
                signal = true;
            }
        }
    }
    assert!(signal, "no signal event from the watch in the feed");
    stop_all(&node).await;
}

/// Accept, straight into the node's store, a signature of the fixture `meta`'s signal
/// (the band at [`OFFSET_HZ`], 12.5 kHz wide) from layer 1's measurement of its burst
/// (the cycle's first second); features only (confidence 0.3), as the node's own
/// proposals are.
async fn accept_signature(node: &Node, meta: &Path) -> zeta_core::signatures::SignatureRecord {
    use zeta_core::classify::{Band, ClassifierSet};
    use zeta_core::signatures::NewSignature;
    let (m, iq) = zeta_core::capture::read_cf32(meta).unwrap();
    let burst = &iq[..RATE_HZ as usize];
    let mut set = ClassifierSet::default();
    for c in zeta_dsp::classifiers(node.modes_handle()) {
        set.register(c);
    }
    let band = Band {
        offset_hz: OFFSET_HZ as i64,
        bandwidth_hz: Hz(12_500),
    };
    let measured = set
        .measure(burst, m.sample_rate_hz, m.center_hz, band)
        .await
        .expect("layer 1 measures the band");
    let new = NewSignature {
        name: Some("test link".into()),
        features: measured.features,
        modulation: measured.label.name,
        framing: None,
        crc_frames: 0,
        evidence: "test".into(),
        source: rx(),
        station: None,
        captures: vec![],
        jobs: vec![],
        allocation: None,
        proposed_by: "cli".into(),
    };
    let store = node.signatures();
    let rec = store.propose(new, 1).unwrap();
    store.accept(&rec.id, None, "cli", 2).unwrap()
}

/// `on_unknown: capture` over a signal an accepted signature knows: every identify run
/// ends unknown but names the learned match, so the signal is neither captured nor
/// proposed again, and its retries go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_watch_does_not_capture_a_learned_signal() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let node = fsk_node(dir.path()).await;
    let sig = accept_signature(&node, &fixtures().fsk).await;
    assert!((sig.confidence - 0.3).abs() < 1e-6, "{sig:?}");
    let params = serde_json::json!({"on_unknown": "capture", "capture": {"bursts": 2}});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    // The retry identifies again: the retry schedule is kept.
    until("a second unknown", Duration::from_secs(90), || {
        events.watch("unknown").len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let all = events.all();
    for e in events.watch("unknown") {
        let summary = e["summary"].as_str().unwrap();
        assert!(summary.starts_with("learned test link at "), "{e}");
    }
    assert!(events.watch("capturing").is_empty(), "{all:#?}");
    assert!(events.watch("captured").is_empty(), "{all:#?}");
    let ctx = node.job_context(&watch).unwrap();
    let s = &ctx["watch"]["signals"][0];
    assert_ne!(s["captured"], true, "{ctx}");
    // No proposal beside the accepted record.
    let sigs = node.signatures().list(None);
    assert_eq!(sigs.len(), 1, "{sigs:#?}");
    assert_eq!(sigs[0].id, sig.id);
    assert!(sigs[0].matches >= 2, "{:?}", sigs[0]);
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// A frame row's decoder keeps publishing `timing` (and forwarded `bits`) events on
/// noise: only events in the row's own protocol (`frame`) count as its signal, so once
/// the signal is gone and the frames stop it is dropped after the silence.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frame_row_decoder_is_dropped_when_its_frames_stop() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 2_000);
    let dir = tempfile::tempdir().unwrap();
    let src = file_source("rx", &fixtures().framed);
    let port = Muting::new(src.clone(), false);
    let node = node_over(
        dir.path(),
        vec![(port.clone() as Arc<dyn Port>, src)],
        Some(&fixtures().frame_modes),
    )
    .await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let decoding = &events.watch("decoding")[0];
    assert_eq!(decoding["mode"], FRAME_ROW, "{decoding}");
    port.mute();
    until("a lost event", Duration::from_secs(30), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["mode"], FRAME_ROW, "{lost}");
    assert_eq!(state(&node, &job), Some(JobState::Stopped));
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// The watch's band in the `modes` refusal test: narrower than `rds_decode`'s 200 kHz.
const NARROW_BAND_HZ: u64 = 100_000;
/// The id of the broken operator row the `modes` refusal test loads.
const BROKEN_ROW: &str = "pocsag_broken";

/// `node`'s watch graph `graph` with `modes` set on its `detect` node.
fn with_modes(graph: &Graph, modes: Value) -> Graph {
    let mut g = graph.clone();
    let detect = g.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params["modes"] = modes;
    g
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn graph_put_with_a_bad_modes_list_is_refused() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // An operator row with a bad field: listed `broken`.
    let modes_dir = dir.path().join("modes");
    std::fs::create_dir_all(&modes_dir).unwrap();
    let (_, text) = zeta_core::modes::ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("pocsag_decode.json"))
        .unwrap();
    let mut row: Value = serde_json::from_str(text).unwrap();
    row["id"] = BROKEN_ROW.into();
    row["band"]["bandwidth_hz"] = "x".into();
    std::fs::write(
        modes_dir.join(format!("{BROKEN_ROW}.json")),
        row.to_string(),
    )
    .unwrap();
    let src = file_source("rx", &fixtures().pocsag);
    let port = Muting::new(src.clone(), false);
    let node = node_over(
        dir.path(),
        vec![(port.clone() as Arc<dyn Port>, src)],
        Some(&modes_dir),
    )
    .await;
    let node = Arc::new(node);
    let band = Tuning {
        center_hz: Hz(POCSAG_HZ),
        bandwidth_hz: Hz(NARROW_BAND_HZ),
    };
    // Refused at the start too, starting nothing.
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            band,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    g = with_modes(&g, serde_json::json!(["no_such_mode"]));
    let e = node
        .job_start("watch", rx(), band, g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap_err();
    assert!(
        e.to_string()
            .contains("modes[0]: unknown mode no_such_mode"),
        "{e}"
    );
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    let watch = start_watch_on(&node, band, serde_json::json!({})).await;
    let stream = node.job_outputs(&watch);
    let graph = record(&node, &watch).unwrap().graph;
    let cases = [
        (
            serde_json::json!(["pocsag_decode", "no_such_mode"]),
            "modes[1]: unknown mode no_such_mode".to_string(),
        ),
        (
            serde_json::json!([BROKEN_ROW]),
            format!("modes[0]: {BROKEN_ROW} is broken ("),
        ),
        (
            serde_json::json!(["rds_decode"]),
            format!(
                "modes[0]: rds_decode is 200000 Hz wide; the watch's band is {NARROW_BAND_HZ} Hz"
            ),
        ),
        (serde_json::json!([]), "modes: empty list".to_string()),
    ];
    for (modes, want) in cases {
        let op = Op::GraphPut {
            job: watch.clone(),
            graph: with_modes(&graph, modes.clone()),
        };
        let e = node.apply(op).await.unwrap_err();
        assert!(e.to_string().contains(&want), "{modes}: {e}");
        // Nothing restarted: the same run and its graph.
        assert_eq!(record(&node, &watch).unwrap().graph, graph, "{modes}");
        assert_eq!(node.job_outputs(&watch), stream, "{modes}");
        assert_eq!(state(&node, &watch), Some(JobState::Running), "{modes}");
    }
    // A list of loaded rows that fit the band is taken.
    let op = Op::GraphPut {
        job: watch.clone(),
        graph: with_modes(&graph, serde_json::json!(["pocsag_decode"])),
    };
    node.apply(op).await.unwrap();
    until("the watch runs again", Duration::from_secs(5), || {
        state(&node, &watch) == Some(JobState::Running)
    })
    .await;
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_event_carries_why_and_a_decoding_event_carries_via() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 2_000);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let decoding_event = &events.watch("decoding")[0];
    assert_eq!(decoding_event["via"], "identify", "{decoding_event}");
    assert_eq!(
        decoding_event.get("why"),
        Some(&Value::Null),
        "{decoding_event}"
    );
    assert_eq!(decoding(&node, &watch)[0]["via"], "identify");
    let identifying = &events.watch("identifying")[0];
    assert_eq!(identifying.get("via"), Some(&Value::Null), "{identifying}");
    port.mute();
    until("a lost event", Duration::from_secs(20), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["why"], "gone and silent", "{lost}");
    assert!(
        lost["summary"]
            .as_str()
            .unwrap()
            .contains("gone and silent"),
        "{lost}"
    );
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// The process-wide silence the hold test sets: far longer than the test waits.
const LONG_SILENCE_MS: u64 = 60_000;
/// The hold the hold test's `detect` node sets.
const SHORT_HOLD_MS: u64 = 1_500;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_ms_on_the_detect_node_replaces_the_silence_constant() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, LONG_SILENCE_MS);
    let dir = tempfile::tempdir().unwrap();
    let (node, port) = node_on(dir.path(), &fixtures().pocsag, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, serde_json::json!({"hold_ms": SHORT_HOLD_MS})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let cap = |n: &Node| n.job_context(&watch).map(|c| c["watch"]["cap"].clone());
    until("cap counts the decoder", Duration::from_secs(5), || {
        cap(&node)
            == Some(serde_json::json!({"max": 16, "decoding": 1, "waiting": 0, "choosing": 0}))
    })
    .await;
    port.mute();
    // The detector's `gone` comes `GONE_MS` after the last burst; the hold has run out
    // by then. The silence constant (a minute) would keep it far longer.
    until(
        "a lost event",
        Duration::from_millis(GONE_MS + 6_000),
        || !events.watch("lost").is_empty(),
    )
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["why"], "gone and silent", "{lost}");
    until("cap counts nothing", Duration::from_secs(5), || {
        cap(&node)
            == Some(serde_json::json!({"max": 16, "decoding": 0, "waiting": 0, "choosing": 0}))
    })
    .await;
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// The span tests' detector width window: a page (about 12 kHz) and up.
const SPAN_WIDTH_HZ: [u64; 2] = [6_000, 20_000];
/// The window of the no-fit test: wide enough down to see the narrow GFSK burst.
const SPAN_WIDE_WIDTH_HZ: [u64; 2] = [2_000, 20_000];
/// How near a directly started decoder sits to its page (about a detector bin).
const SPAN_CENTRE_TOLERANCE_HZ: u64 = 1_500;
/// `pocsag_decode`'s channel.
const POCSAG_WIDTH_HZ: u64 = 12_500;
/// Within how long a span watch over `pocsag3` decodes all three pages (the third is
/// on air 8 s of every 20).
const SPAN_ALL_THREE: Duration = Duration::from_secs(30);

/// A span watch's `detect` params: `modes` and the suite's detector timing.
fn span_params(modes: &[&str]) -> Value {
    serde_json::json!({"modes": modes, "persist_ms": PERSIST_MS, "gone_ms": GONE_MS,
        "width_hz": SPAN_WIDTH_HZ})
}

/// Whether `hz` lies within [`SPAN_CENTRE_TOLERANCE_HZ`] of the page `offset_hz` above
/// the centre.
fn on_page(hz: u64, offset_hz: u64) -> bool {
    hz.abs_diff(CENTER_HZ + offset_hz) <= SPAN_CENTRE_TOLERANCE_HZ
}

/// The decoders' job ids `watch.decoding` lists.
fn decoder_ids(node: &Node, watch: &JobId) -> Vec<JobId> {
    decoding(node, watch)
        .iter()
        .filter_map(|d| d["job"].as_str().map(|s| JobId(s.into())))
        .collect()
}

/// Wait until the watch keeps `n` decoders, checking each 250 ms that it owns no
/// record (no identify run); their ids.
async fn n_decoders_without_identify(node: &Node, watch: &JobId, n: usize) -> Vec<JobId> {
    let deadline = tokio::time::Instant::now() + SPAN_ALL_THREE;
    while decoding(node, watch).len() < n {
        let owned = owned(node, watch);
        assert!(owned.is_empty(), "{owned:#?}");
        assert!(
            tokio::time::Instant::now() < deadline,
            "{n} decoders: {:?}",
            node.job_context(watch)
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    decoder_ids(node, watch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_span_watch_starts_a_decoder_per_signal_without_identify() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, span_params(&["pocsag_decode"])).await;
    let events = Events::of(&node, &watch);
    let jobs = n_decoders_without_identify(&node, &watch, 3).await;
    until("three decoding events", Duration::from_secs(5), || {
        events.watch("decoding").len() >= 3
    })
    .await;
    let all = events.all();
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    for e in events.watch("decoding") {
        assert_eq!(e["via"], "modes", "{e}");
        assert_eq!(e["mode"], "pocsag_decode", "{e}");
        assert_eq!(e["placed"], "capture", "{e}");
        let summary = e["summary"].as_str().unwrap();
        assert!(summary.ends_with("on rx (capture, modes)"), "{e}");
    }
    let mut pages = Vec::new();
    for job in &jobs {
        let rec = record(&node, job).unwrap();
        assert_eq!(rec.kind, "pocsag_decode");
        assert_eq!(rec.owner, None, "a kept decoder is an ordinary job");
        assert_eq!(
            rec.tuning.bandwidth_hz,
            Hz(POCSAG_WIDTH_HZ),
            "{:?}",
            rec.tuning
        );
        let page = SPAN_OFFSETS_HZ
            .iter()
            .position(|o| on_page(rec.tuning.center_hz.0, *o));
        assert!(page.is_some(), "{:?}", rec.tuning);
        pages.push(page);
    }
    pages.sort();
    pages.dedup();
    assert_eq!(pages.len(), 3, "one decoder per page: {pages:?}");
    // Each decoder holds its channel inside the capture: no retune.
    let holders = node.lease_holders(&rx());
    for job in &jobs {
        assert!(holders.iter().any(|(j, _)| j == job), "{holders:?}");
    }
    let ctx = node.job_context(&watch).unwrap();
    for d in ctx["watch"]["decoding"].as_array().unwrap() {
        assert_eq!(d["via"], "modes", "{ctx}");
    }
    for s in ctx["watch"]["signals"].as_array().unwrap() {
        assert_eq!(s["fits"], serde_json::json!(["pocsag_decode"]), "{ctx}");
        assert_eq!(s["waiting"], false, "{ctx}");
    }
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_fitting_no_listed_mode_is_unknown_at_once() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(1_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag_fsk, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["width_hz"] = serde_json::json!(SPAN_WIDE_WIDTH_HZ);
    params["on_unknown"] = "capture".into();
    params["capture"] = serde_json::json!({"bursts": 1});
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let near_burst = |hz: u64| hz.abs_diff(CENTER_HZ + FSK_BESIDE_HZ) <= 5_000;
    let burst = |e: &Value| e["signal"]["center_hz"].as_u64().is_some_and(near_burst);
    let identifies = |n: &Node| {
        n.job_list()
            .into_iter()
            .filter(|r| r.kind == "identify")
            .count()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    loop {
        assert_eq!(identifies(&node), 0, "no identify runs");
        let unknown = events.watch("unknown").iter().filter(|e| burst(e)).count();
        let decoded = events
            .watch("decoding")
            .iter()
            .any(|e| on_page(e["signal"]["center_hz"].as_u64().unwrap_or(0), OFFSET_HZ));
        // The first unknown and a retry, and the capture's end.
        if unknown >= 2 && decoded && !events.watch("captured").is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{:#?}",
            events.all()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let all = events.all();
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    let d = &events.watch("decoding")[0];
    assert_eq!(d["via"], "modes", "{d}");
    let unknown: Vec<Value> = events
        .watch("unknown")
        .into_iter()
        .filter(|e| burst(e))
        .collect();
    for e in &unknown {
        let summary = e["summary"].as_str().unwrap();
        assert!(summary.starts_with("unknown at "), "{e}");
        assert!(summary.contains("no listed mode fits"), "{e}");
        assert!(summary.ends_with(" kHz"), "{e}");
        // No identify ran: no job, no verdict's register answer or origins.
        assert!(e["job"].is_null(), "{e}");
        assert!(e["allocations"].is_null(), "{e}");
        assert!(e["origins"].is_null(), "{e}");
    }
    // Captured once, the retry included.
    let (capturing, captured) = (events.watch("capturing"), events.watch("captured"));
    assert_eq!(capturing.len(), 1, "{all:#?}");
    assert_eq!(captured.len(), 1, "{all:#?}");
    assert!(burst(&captured[0]), "{all:#?}");
    let ids = captured[0]["captures"].as_array().unwrap();
    assert_eq!(ids.len(), 1, "{all:#?}");
    let rec = node.bursts().get(ids[0].as_str().unwrap()).expect("stored");
    assert_eq!(rec.watch, Some(watch.clone()), "{rec:?}");
    let ctx = node.job_context(&watch).unwrap();
    let s = ctx["watch"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["center_hz"].as_u64().is_some_and(near_burst))
        .cloned()
        .unwrap();
    assert_eq!(s["fits"], serde_json::json!([]), "{ctx}");
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_fitting_modes_run_a_restricted_identify() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // The span fixture's page: the suite's lone page reads too wide for a 12.5 kHz row.
    let src = file_source("rx", &fixtures().pocsag_fsk);
    let node = node_over(
        dir.path(),
        vec![(src.clone() as Arc<dyn Port>, src)],
        Some(&fixtures().quick_modes),
    )
    .await;
    let node = Arc::new(node);
    let listed = ["pocsag_decode", "aprs_decode"];
    let watch = start_watch(&node, span_params(&listed)).await;
    let events = Events::of(&node, &watch);
    until("an identifying event", Duration::from_secs(20), || {
        !events.watch("identifying").is_empty()
    })
    .await;
    let identify = JobId(
        events.watch("identifying")[0]["job"]
            .as_str()
            .unwrap()
            .into(),
    );
    let tried = Events::of(&node, &identify);
    if let Some(rec) = record(&node, &identify) {
        assert_eq!(rec.owner.as_ref(), Some(&watch), "{rec:?}");
        assert_eq!(
            rec.context["identify"]["candidates"],
            serde_json::json!(listed),
            "{rec:?}"
        );
    }
    let job = decoded(&node, &events, &watch).await;
    let all = events.all();
    let d = &events.watch("decoding")[0];
    assert_eq!(d["via"], "identify", "{d}");
    assert_eq!(d["mode"], "pocsag_decode", "{d}");
    assert_eq!(events.watch("identifying").len(), 1, "{all:#?}");
    assert_eq!(decoding(&node, &watch)[0]["via"], "identify");
    let candidates: Vec<Value> = tried
        .all()
        .into_iter()
        .filter(|e| e["protocol"] == "candidate")
        .collect();
    assert!(!candidates.is_empty(), "{:#?}", tried.all());
    for c in &candidates {
        let mode = c["mode"].as_str().unwrap();
        assert!(listed.contains(&mode), "{c}");
    }
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

/// The detector's `gone_ms` of the second-new test: shorter than the 2 s page cycle, so
/// the page goes and comes back each cycle.
const FLAP_GONE_MS: u64 = 500;
/// The second-new test's `persist_ms`: shorter than one page, so each burst is announced.
const FLAP_PERSIST_MS: u64 = 500;
/// How long the second-new test watches the flapping page after its first decoder.
const FLAP_WATCH: Duration = Duration::from_secs(10);
/// How many `new`s of the page the second-new test must see to have tested anything.
const FLAP_NEWS_MIN: usize = 3;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_new_on_a_decoded_channel_starts_nothing() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // The span fixture's page (the burst beside it is under the width window).
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag_fsk, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["gone_ms"] = FLAP_GONE_MS.into();
    params["persist_ms"] = FLAP_PERSIST_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    tokio::time::sleep(FLAP_WATCH).await;
    let all = events.all();
    let news = events
        .signals()
        .iter()
        .filter(|s| s["state"] == "new")
        .filter(|s| on_page(s["center_hz"].as_u64().unwrap_or(0), OFFSET_HZ))
        .count();
    assert!(news >= FLAP_NEWS_MIN, "the page flaps: {all:#?}");
    assert_eq!(events.watch("decoding").len(), 1, "{all:#?}");
    assert_eq!(decoder_ids(&node, &watch), [job]);
    let decoders = node
        .job_list()
        .into_iter()
        .filter(|r| r.kind == "pocsag_decode")
        .count();
    assert_eq!(decoders, 1, "{:#?}", node.job_list());
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hand_started_decoder_inside_the_band_is_left_alone() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    // The capture held at the recording's band, as a pin holds a radio.
    let pin = Op::SourcePin {
        source: rx(),
        center_hz: Hz(CENTER_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
        replace: vec![],
    };
    node.apply(pin).await.unwrap();
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::from_name("pocsag_decode").unwrap(),
        source: rx(),
        center_hz: Hz(CENTER_HZ + OFFSET_HZ),
        bandwidth_hz: Hz(POCSAG_WIDTH_HZ),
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
    let hand = match node.apply(op).await {
        Ok(OpResult::Job(j)) => j,
        r => panic!("job_start: {r:?}"),
    };
    let watch = start_watch(&node, span_params(&["pocsag_decode"])).await;
    let deadline = tokio::time::Instant::now() + SPAN_ALL_THREE;
    while decoding(&node, &watch).len() < 2 {
        assert!(!decoder_ids(&node, &watch).contains(&hand));
        assert!(
            tokio::time::Instant::now() < deadline,
            "{:?}",
            node.job_context(&watch)
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // Two cycles more: the hand-started page never gets a second decoder.
    tokio::time::sleep(Duration::from_millis(2 * GONE_MS)).await;
    let ids = decoder_ids(&node, &watch);
    assert_eq!(ids.len(), 2, "{:?}", node.job_context(&watch));
    assert!(!ids.contains(&hand), "{ids:?}");
    for job in &ids {
        let rec = record(&node, job).unwrap();
        assert!(!on_page(rec.tuning.center_hz.0, OFFSET_HZ), "{rec:?}");
    }
    node.job_stop(&watch).await.unwrap();
    until("the watch's decoders stop", Duration::from_secs(10), || {
        ids.iter()
            .all(|j| state(&node, j) != Some(JobState::Running))
    })
    .await;
    assert_eq!(state(&node, &hand), Some(JobState::Running));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_a_span_watch_stops_every_decoder() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, span_params(&["pocsag_decode"])).await;
    let jobs = n_decoders_without_identify(&node, &watch, 3).await;
    node.job_stop(&watch).await.unwrap();
    until("none of the three runs", Duration::from_secs(10), || {
        jobs.iter()
            .all(|j| state(&node, j) == Some(JobState::Stopped))
    })
    .await;
    assert_eq!(state(&node, &watch), Some(JobState::Stopped));
    until("no lease on rx", Duration::from_secs(5), || {
        node.lease_holders(&rx()).is_empty()
    })
    .await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_of_a_span_watch_stops_its_decoders() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let watch = start_watch(&node, span_params(&["pocsag_decode"])).await;
    let jobs = n_decoders_without_identify(&node, &watch, 3).await;
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::Measure,
        source: rx(),
        center_hz: Hz(POCSAG_HZ),
        bandwidth_hz: Hz(POCSAG_WIDTH_HZ),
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
        replace: vec![watch.clone()],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    };
    let measure = match node.apply(op).await {
        Ok(OpResult::Job(j)) => j,
        r => panic!("replace of the watch: {r:?}"),
    };
    until(
        "the watch and its decoders stop",
        Duration::from_secs(10),
        || {
            state(&node, &watch) == Some(JobState::Stopped)
                && jobs
                    .iter()
                    .all(|j| state(&node, j) == Some(JobState::Stopped))
        },
    )
    .await;
    let only_measure = [(measure.0.clone(), "measure".to_string())];
    until("only the measure job runs", Duration::from_secs(10), || {
        running(&node) == only_measure
    })
    .await;
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_span_watch_with_decode_on_free_starts_its_decoder_on_a_free_source() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let a = file_source("rx", &fixtures().pocsag_fsk);
    let b = file_source_with("rx2", &fixtures().pocsag_fsk, false);
    let ports: Vec<(Arc<dyn Port>, Arc<FileSource>)> = vec![(a.clone(), a), (b.clone(), b)];
    let node = node_over(dir.path(), ports, None).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["decode_on"] = "free".into();
    params["prefer"] = serde_json::json!(["rx2"]);
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let jobs = n_decoders_without_identify(&node, &watch, 1).await;
    let job = jobs[0].clone();
    until("a decoding event", Duration::from_secs(5), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let d = &events.watch("decoding")[0];
    assert_eq!(d["via"], "modes", "{d}");
    assert_eq!(d["placed"], "free", "{d}");
    assert_eq!(d["source"], "rx2", "{d}");
    assert!(
        d["summary"]
            .as_str()
            .unwrap()
            .ends_with("on rx2 (free, modes)"),
        "{d}"
    );
    assert!(
        events.watch("identifying").is_empty(),
        "{:#?}",
        events.all()
    );
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.source, SourceId("rx2".into()));
    assert_eq!(rec.kind, "pocsag_decode");
    assert_eq!(rec.tuning.bandwidth_hz, Hz(POCSAG_WIDTH_HZ), "{rec:?}");
    assert!(on_page(rec.tuning.center_hz.0, OFFSET_HZ), "{rec:?}");
    let ctx = node.job_context(&watch).unwrap();
    assert_eq!(ctx["watch"]["decoding"][0]["placed"], "free", "{ctx}");
    assert_eq!(ctx["watch"]["decoding"][0]["via"], "modes", "{ctx}");
    // Only the watch holds its own radio; the decoder holds the free one.
    let holders = |s: &str| -> Vec<JobId> {
        node.lease_holders(&SourceId(s.into()))
            .into_iter()
            .map(|(j, _)| j)
            .collect()
    };
    assert_eq!(holders("rx"), std::slice::from_ref(&watch));
    assert_eq!(holders("rx2"), std::slice::from_ref(&job));
    node.job_stop(&watch).await.unwrap();
    until("the decoder stops", Duration::from_secs(10), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
}

/// A width window wide enough for the suite's loud page (read 19-25 kHz).
const LOUD_WIDTH_HZ: [u64; 2] = [6_000, 40_000];
/// A width window wide enough for the `wide` fixture's burst.
const WIDE_WIDTH_HZ: [u64; 2] = [6_000, 200_000];
/// Identify's own width fit: the most a 12.5 kHz row takes by it.
const IDENTIFY_FIT_MAX_HZ: u64 = POCSAG_WIDTH_HZ * 3 / 2;
/// The span fit's upper bound for a 12.5 kHz row.
const SPAN_FIT_MAX_HZ: u64 = 2 * POCSAG_WIDTH_HZ;

/// Publish a `detect` announcement `state` of a signal at `center_hz`, `bandwidth_hz`
/// wide, on `watch`'s event stream, as the detector would.
fn announce(node: &Node, watch: &JobId, state: &str, center_hz: u64, bandwidth_hz: u64) {
    let out = node
        .job_outputs(watch)
        .into_iter()
        .find(|(k, _)| *k == StreamKind::Event)
        .unwrap()
        .1;
    let prov = node
        .bus()
        .list()
        .into_iter()
        .find(|i| i.id == out)
        .unwrap()
        .provenance;
    let v = serde_json::json!({"protocol": "signal", "state": state, "center_hz": center_hz,
        "bandwidth_hz": bandwidth_hz, "snr_db": 30.0});
    node.bus().publish(Frame::new(out, prov, Payload::Event(v)));
}

/// The width the detector reads a strong 12.5 kHz page at (its skirts).
const PAGE_READ_WIDE_HZ: u64 = 22_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_read_wide_still_starts_its_decoder_directly() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // Noise only: the one signal is the announcement the test makes, read as wide as the
    // detector reads the suite's loud page (19-25 kHz), wider than identify's rule takes.
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag, true).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["width_hz"] = serde_json::json!(LOUD_WIDTH_HZ);
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    const { assert!(PAGE_READ_WIDE_HZ > IDENTIFY_FIT_MAX_HZ) };
    until("the watch runs its loop", Duration::from_secs(5), || {
        node.job_context(&watch)
            .is_some_and(|c| c["watch"]["cap"].is_object())
    })
    .await;
    announce(&node, &watch, "new", POCSAG_HZ, PAGE_READ_WIDE_HZ);
    let jobs = n_decoders_without_identify(&node, &watch, 1).await;
    until("a decoding event", Duration::from_secs(5), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let all = events.all();
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    let d = &events.watch("decoding")[0];
    assert_eq!(d["via"], "modes", "{d}");
    assert_eq!(d["signal"]["bandwidth_hz"], PAGE_READ_WIDE_HZ, "{d}");
    let rec = record(&node, &jobs[0]).unwrap();
    assert_eq!(rec.kind, "pocsag_decode");
    assert_eq!(rec.tuning.center_hz, Hz(POCSAG_HZ), "{rec:?}");
    assert_eq!(rec.tuning.bandwidth_hz, Hz(POCSAG_WIDTH_HZ), "{rec:?}");
    let ctx = node.job_context(&watch).unwrap();
    assert_eq!(
        ctx["watch"]["signals"][0]["fits"],
        serde_json::json!(["pocsag_decode"]),
        "{ctx}"
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_far_wider_signal_fits_no_listed_mode() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().wide, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode", "aprs_decode"]);
    params["width_hz"] = serde_json::json!(WIDE_WIDTH_HZ);
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("an unknown", Duration::from_secs(30), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let all = events.all();
    let e = &events.watch("unknown")[0];
    let read = e["signal"]["bandwidth_hz"].as_u64().unwrap();
    assert!(read > SPAN_FIT_MAX_HZ, "{e}");
    let summary = e["summary"].as_str().unwrap();
    assert!(summary.contains("no listed mode fits"), "{e}");
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    assert!(events.watch("decoding").is_empty(), "{all:#?}");
    assert!(owned(&node, &watch).is_empty());
    stop_all(&node).await;
}

/// The cap of the cap tests: two of `pocsag3`'s three pages decode, the third waits.
const CAP: u64 = 2;

/// `watch.cap` in the watch's context.
fn cap_of(node: &Node, watch: &JobId) -> Value {
    node.job_context(watch)
        .map(|c| c["watch"]["cap"].clone())
        .unwrap_or(Value::Null)
}

/// The `watch.signals` the watch marks waiting.
fn waiting_signals(node: &Node, watch: &JobId) -> Vec<Value> {
    node.job_context(watch)
        .and_then(|c| c["watch"]["signals"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s["waiting"] == true)
        .collect()
}

/// The `watch.cooled` channels.
fn cooled(node: &Node, watch: &JobId) -> Vec<Value> {
    node.job_context(watch)
        .and_then(|c| c["watch"]["cooled"].as_array().cloned())
        .unwrap_or_default()
}

/// The centre a decoder runs on.
fn decoder_center(node: &Node, job: &JobId) -> u64 {
    record(node, job).map_or(0, |r| r.tuning.center_hz.0)
}

/// Wait until a span watch over `pocsag3` capped at [`CAP`] decodes two pages and the
/// third waits; the third page's centre.
async fn capped(node: &Node, events: &Events, watch: &JobId) -> u64 {
    until("two decoders and one waiting", SPAN_ALL_THREE, || {
        decoding(node, watch).len() == CAP as usize
            && events.watch("waiting").len() == 1
            && waiting_signals(node, watch).len() == 1
    })
    .await;
    let waiting = events.watch("waiting")[0].clone();
    let summary = waiting["summary"].as_str().unwrap();
    assert!(summary.starts_with("waiting at "), "{waiting}");
    assert!(summary.ends_with(": 2 of 2 decoding"), "{waiting}");
    let hz = waiting["signal"]["center_hz"].as_u64().unwrap();
    assert!(
        on_page(hz, SPAN_OFFSETS_HZ[2]),
        "the third page waits: {waiting}"
    );
    until("cap {2, 2, 1}", Duration::from_secs(5), || {
        cap_of(node, watch)
            == serde_json::json!({"max": CAP, "decoding": 2, "waiting": 1, "choosing": 0})
    })
    .await;
    hz
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cap_queues_and_a_freed_slot_is_taken_by_rank() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["max_decoders"] = CAP.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let third = capped(&node, &events, &watch).await;
    let first = decoder_ids(&node, &watch);
    node.job_stop(&first[0]).await.unwrap();
    until(
        "the waiting page takes the freed slot",
        Duration::from_secs(5),
        || {
            let ids = decoder_ids(&node, &watch);
            ids.len() == CAP as usize
                && !ids.contains(&first[0])
                && ids
                    .iter()
                    .any(|j| decoder_center(&node, j).abs_diff(third) <= SPAN_CENTRE_TOLERANCE_HZ)
        },
    )
    .await;
    until("cap {2, 2, 0}", Duration::from_secs(5), || {
        cap_of(&node, &watch)
            == serde_json::json!({"max": CAP, "decoding": 2, "waiting": 0, "choosing": 0})
    })
    .await;
    assert!(waiting_signals(&node, &watch).is_empty());
    // Never over the cap, and the one waiting event.
    assert_eq!(events.watch("decoding").len(), 3, "{:#?}", events.all());
    assert_eq!(events.watch("waiting").len(), 1, "{:#?}", events.all());
    stop_all(&node).await;
}

/// The quiet-channel test's hold and cooldown: the third page's decoder is lost soon
/// after the page's quiet spell starts (seconds 14-26 of the run), and the channel is
/// cooled past its return (a `new` about 27.5 s into the run).
const QUIET_HOLD_MS: u64 = 2_000;
const QUIET_COOLDOWN_MS: u64 = 15_000;

/// Wall-clock nanoseconds, as the watch's `until_ns`.
fn wall_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quiet_channel_is_held_then_lost_and_cooled() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["hold_ms"] = QUIET_HOLD_MS.into();
    params["cooldown_ms"] = QUIET_COOLDOWN_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let on_third = |hz: u64| on_page(hz, SPAN_OFFSETS_HZ[2]);
    let thirds = |state: &str| -> Vec<Value> {
        events
            .watch(state)
            .into_iter()
            .filter(|e| e["signal"]["center_hz"].as_u64().is_some_and(on_third))
            .collect()
    };
    until("the third page decodes", SPAN_ALL_THREE, || {
        thirds("decoding").len() == 1
    })
    .await;
    until("its decoder is lost", Duration::from_secs(20), || {
        !thirds("lost").is_empty()
    })
    .await;
    let lost = &thirds("lost")[0];
    assert_eq!(lost["why"], "gone and silent", "{lost}");
    // The lost event lands before the job's context holds the cooled channel, so the end
    // state is polled for, not read once (AGENTS.md, "Flaky in CI only").
    until("its channel is cooled", Duration::from_secs(5), || {
        cooled(&node, &watch)
            .iter()
            .any(|c| c["center_hz"].as_u64().is_some_and(on_third))
    })
    .await;
    let cool = cooled(&node, &watch);
    let channel = cool
        .iter()
        .find(|c| c["center_hz"].as_u64().is_some_and(on_third))
        .unwrap_or_else(|| panic!("cooled: {cool:#?}"))
        .clone();
    assert_eq!(channel["why"], "gone and silent", "{channel}");
    assert_eq!(channel["bandwidth_hz"], POCSAG_WIDTH_HZ, "{channel}");
    let until_ns = channel["until_ns"].as_u64().unwrap();
    // The page comes back inside the cooldown: tracked, neither started nor waiting.
    let news = || {
        events
            .signals()
            .iter()
            .filter(|s| s["state"] == "new")
            .filter(|s| s["center_hz"].as_u64().is_some_and(on_third))
            .count()
    };
    let before = news();
    until("the third page returns", Duration::from_secs(20), || {
        news() > before
    })
    .await;
    assert!(wall_ns() < until_ns, "the page returned after the cooldown");
    until("the watch tracks it", Duration::from_secs(5), || {
        node.job_context(&watch).is_some_and(|c| {
            c["watch"]["signals"].as_array().is_some_and(|s| {
                s.iter()
                    .any(|x| x["present"] == true && x["center_hz"].as_u64().is_some_and(on_third))
            })
        })
    })
    .await;
    // After the cooldown it starts again, and not before.
    until(
        "a decoder after the cooldown",
        Duration::from_millis(QUIET_COOLDOWN_MS + 10_000),
        || thirds("decoding").len() == 2,
    )
    .await;
    let again = &thirds("decoding")[1];
    assert!(again["t_ns"].as_u64().unwrap() >= until_ns, "{again}");
    assert!(events.watch("waiting").is_empty(), "{:#?}", events.all());
    stop_all(&node).await;
}

/// The unproven test's `confirm_ms`: the page's decoder publishes within it (a page every
/// 2 s, decoded at its end), the noise's never does.
const CONFIRM_MS: u64 = 5_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unproven_decoder_is_stopped_and_its_channel_cooled() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().noise12k, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["confirm_ms"] = CONFIRM_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let near_noise = |hz: u64| hz.abs_diff(CENTER_HZ + NOISE_OFFSET_HZ) <= SPAN_CENTRE_TOLERANCE_HZ;
    let on_noise = |e: &Value| e["signal"]["center_hz"].as_u64().is_some_and(near_noise);
    until("the noise's decoder starts", SPAN_ALL_THREE, || {
        events
            .watch("decoding")
            .iter()
            .any(|e| on_noise(e) && e["via"] == "modes")
    })
    .await;
    until(
        "it is lost unproven",
        Duration::from_millis(CONFIRM_MS + 5_000),
        || events.watch("lost").iter().any(on_noise),
    )
    .await;
    let lost = events.watch("lost").into_iter().find(on_noise).unwrap();
    assert_eq!(lost["why"], "unproven", "{lost}");
    let summary = lost["summary"].as_str().unwrap();
    assert!(summary.contains("unproven"), "{lost}");
    let job = JobId(lost["job"].as_str().unwrap().into());
    until("its job stops", Duration::from_secs(5), || {
        state(&node, &job) == Some(JobState::Stopped)
    })
    .await;
    let cool = cooled(&node, &watch);
    let named = cool
        .iter()
        .any(|c| c["why"] == "unproven" && c["center_hz"].as_u64().is_some_and(near_noise));
    assert!(named, "{cool:#?}");
    // The page publishes: its decoder is kept past the confirm.
    let page = events
        .watch("decoding")
        .into_iter()
        .find(|e| {
            e["signal"]["center_hz"]
                .as_u64()
                .is_some_and(|hz| on_page(hz, OFFSET_HZ))
        })
        .unwrap_or_else(|| panic!("{:#?}", events.all()));
    let page_job = JobId(page["job"].as_str().unwrap().into());
    tokio::time::sleep(Duration::from_millis(CONFIRM_MS)).await;
    assert_eq!(decoder_ids(&node, &watch), std::slice::from_ref(&page_job));
    assert_eq!(state(&node, &page_job), Some(JobState::Running));
    let page_lost = events
        .watch("lost")
        .iter()
        .any(|e| e["job"] == page_job.0.as_str());
    assert!(!page_lost, "{:#?}", events.all());
    stop_all(&node).await;
}

/// The churn test's timing: each start of the noise's decoder is unproven quickly, and
/// its channel and retry come round soon after.
const CHURN_CONFIRM_MS: u64 = 1_500;
const CHURN_COOLDOWN_MS: u64 = 1_000;
const CHURN_RETRY_MS: u64 = 1_000;
/// How long the churn test watches for a start past the last try: several rounds.
const CHURN_QUIET: Duration = Duration::from_secs(10);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_carrier_no_decoder_proves_stops_being_restarted_after_its_tries() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(CHURN_RETRY_MS, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().noise12k, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["confirm_ms"] = CHURN_CONFIRM_MS.into();
    params["cooldown_ms"] = CHURN_COOLDOWN_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let near_noise = |hz: u64| hz.abs_diff(CENTER_HZ + NOISE_OFFSET_HZ) <= SPAN_CENTRE_TOLERANCE_HZ;
    let on_noise = |e: &Value| e["signal"]["center_hz"].as_u64().is_some_and(near_noise);
    let count = |state: &str| events.watch(state).iter().filter(|e| on_noise(e)).count();
    // The first start and RETRY_MAX more, each lost unproven.
    let starts = zeta_core::node::watch::RETRY_MAX as usize + 1;
    until(
        "every try is lost unproven",
        Duration::from_secs(40),
        || count("lost") >= starts,
    )
    .await;
    tokio::time::sleep(CHURN_QUIET).await;
    let all = events.all();
    assert_eq!(count("decoding"), starts, "{all:#?}");
    assert_eq!(count("lost"), starts, "{all:#?}");
    for e in events.watch("lost").iter().filter(|e| on_noise(e)) {
        assert_eq!(e["why"], "unproven", "{e}");
    }
    // Still tracked and present, left alone.
    let ctx = node.job_context(&watch).unwrap();
    let noise = ctx["watch"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["center_hz"].as_u64().is_some_and(near_noise))
        .cloned()
        .unwrap_or_else(|| panic!("{ctx}"));
    assert_eq!(noise["present"], true, "{noise}");
    assert_eq!(noise["handled"], true, "{noise}");
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// The failing row: `pocsag_decode`'s channel and centres, decoded by [`FAIL_STAGE`].
const FAIL_ROW: &str = "fail_test";

/// A modes dir under `dir` holding [`FAIL_ROW`] alone.
fn fail_modes(dir: &Path) -> PathBuf {
    let modes = dir.join("fail_modes");
    std::fs::create_dir_all(&modes).unwrap();
    let embedded = zeta_core::modes::ModeRegistry::embedded();
    let (_, text) = embedded
        .iter()
        .find(|(f, _)| f.ends_with("pocsag_decode.json"))
        .expect("pocsag_decode embedded");
    let mut row: Value = serde_json::from_str(text).unwrap();
    row["id"] = FAIL_ROW.into();
    row["name"] = "Failing test decoder".into();
    row["label"] = "FAIL".into();
    row["protocol"] = FAIL_ROW.into();
    row["catalogue"] = serde_json::json!([]);
    row.as_object_mut().unwrap().remove("test");
    for n in row["decoder"]["nodes"].as_array_mut().unwrap() {
        if n["id"] == "decode" {
            n["kind"] = FAIL_STAGE.into();
        }
    }
    std::fs::write(modes.join(format!("{FAIL_ROW}.json")), row.to_string()).unwrap();
    modes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_decoder_that_keeps_failing_stops_being_restarted_after_its_tries() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(CHURN_RETRY_MS, 0);
    let dir = tempfile::tempdir().unwrap();
    let modes = fail_modes(dir.path());
    let src = file_source("rx", &fixtures().pocsag);
    let node = node_over(dir.path(), vec![(src.clone() as _, src)], Some(&modes)).await;
    assert_eq!(
        node.modes().get(FAIL_ROW).map(|m| m.state),
        Some(zeta_core::modes::ModeState::Ready)
    );
    let node = Arc::new(node);
    let mut params = span_params(&[FAIL_ROW]);
    params["cooldown_ms"] = CHURN_COOLDOWN_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let on = |e: &Value| {
        e["signal"]["center_hz"]
            .as_u64()
            .is_some_and(|hz| on_page(hz, OFFSET_HZ))
    };
    let count = |state: &str| events.watch(state).iter().filter(|e| on(e)).count();
    // The first start and RETRY_MAX more, each failing.
    let starts = zeta_core::node::watch::RETRY_MAX as usize + 1;
    until("every try starts", Duration::from_secs(40), || {
        count("decoding") >= starts
    })
    .await;
    tokio::time::sleep(CHURN_QUIET).await;
    let all = events.all();
    assert_eq!(count("decoding"), starts, "{all:#?}");
    // Failed, not lost: no `lost` events; still tracked and present, left alone.
    assert!(events.watch("lost").is_empty(), "{all:#?}");
    let ctx = node.job_context(&watch).unwrap();
    let page = ctx["watch"]["signals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["center_hz"]
                .as_u64()
                .is_some_and(|hz| on_page(hz, OFFSET_HZ))
        })
        .cloned()
        .unwrap_or_else(|| panic!("{ctx}"));
    assert_eq!(page["present"], true, "{page}");
    assert_eq!(page["handled"], true, "{page}");
    assert!(decoder_ids(&node, &watch).is_empty(), "{ctx}");
    stop_all(&node).await;
    zeta_core::node::watch::test_timing(0, 0);
}

/// The jobs_stop test's cooldown: the stopped channels rest this long before they start
/// again.
const STOPPED_COOLDOWN_MS: u64 = 2_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_stop_of_the_decoders_frees_the_cap() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["max_decoders"] = CAP.into();
    params["cooldown_ms"] = STOPPED_COOLDOWN_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    let third = capped(&node, &events, &watch).await;
    let first = decoder_ids(&node, &watch);
    let op = Op::JobsStop {
        source: Some(rx()),
        kind: JobKind::from_name("pocsag_decode"),
        plan: None,
        group: None,
    };
    match node.apply(op).await {
        Ok(OpResult::JobsStopped { stopped, failed }) => {
            assert!(failed.is_empty(), "{failed:?}");
            for j in &first {
                assert!(stopped.contains(j), "{stopped:?}");
            }
        }
        r => panic!("jobs_stop: {r:?}"),
    }
    until("the slots fill again", Duration::from_secs(20), || {
        let ids = decoder_ids(&node, &watch);
        ids.len() == CAP as usize
            && ids
                .iter()
                .all(|j| !first.contains(j) && state(&node, j) == Some(JobState::Running))
    })
    .await;
    // The waiting page took a slot.
    let ids = decoder_ids(&node, &watch);
    let took = ids
        .iter()
        .any(|j| decoder_center(&node, j).abs_diff(third) <= SPAN_CENTRE_TOLERANCE_HZ);
    assert!(took, "{:?}", node.job_context(&watch));
    for j in &first {
        assert_eq!(state(&node, j), Some(JobState::Stopped));
    }
    let cap = cap_of(&node, &watch);
    assert_eq!(cap["decoding"], CAP, "{cap}");
    stop_all(&node).await;
}

/// The re-adoption test's hold: past the detector's `gone_ms`, and past the third page's
/// quiet spell (seconds 13-27 of a run, between its last decoded page and its next `new`).
const READOPT_HOLD_MS: u64 = 20_000;
/// How long the re-adoption test watches the resumed watch.
const READOPT_WATCH: Duration = Duration::from_secs(25);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_span_watch_is_readopted_with_the_hold() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    const { assert!(READOPT_HOLD_MS > READOPT_GONE_MS) };
    let dir = tempfile::tempdir().unwrap();
    let jobs = dir.path().join("state").join("jobs");
    let file = |id: &JobId| jobs.join(format!("{}.json", id.0));
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["gone_ms"] = READOPT_GONE_MS.into();
    params["hold_ms"] = READOPT_HOLD_MS.into();
    let watch = start_watch(&node, params).await;
    let ids = n_decoders_without_identify(&node, &watch, 3).await;
    // The records as a kill mid-decode leaves them.
    let recs: Vec<(PathBuf, String)> = std::iter::once(&watch)
        .chain(ids.iter())
        .map(|id| (file(id), std::fs::read_to_string(file(id)).unwrap()))
        .collect();
    let v: Value = serde_json::from_str(&recs[0].1).unwrap();
    let kept = v["context"]["watch"]["decoding"].as_array().unwrap().len();
    assert_eq!(kept, 3, "{v}");
    drop(node);
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (path, text) in &recs {
        std::fs::write(path, text).unwrap();
    }
    // The recording starts over: the third page is quiet for its first 6 s, longer than
    // `gone_ms`, shorter than the hold.
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    let node = Arc::new(node);
    let events = Events::of(&node, &watch);
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    tokio::time::sleep(READOPT_WATCH).await;
    let mut listed = decoder_ids(&node, &watch);
    listed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut want = ids.clone();
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(listed, want, "{:?}", node.job_context(&watch));
    for j in &ids {
        assert_eq!(state(&node, j), Some(JobState::Running));
    }
    assert!(events.watch("lost").is_empty(), "{:#?}", events.all());
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    stop_all(&node).await;
}

/// The seeding test's register: one 12.5 kHz data transmitter licensed at the second
/// page of `pocsag3` (which is also `pocsag_decode`'s listed centre).
fn telco() -> Allocation {
    telco_at(CENTER_HZ + SPAN_OFFSETS_HZ[1])
}

/// A 12.5 kHz data transmitter licensed at `center_hz` to Telco, Mount X, 3 km away.
fn telco_at(center_hz: u64) -> Allocation {
    assignment(center_hz, 12_500, "12K5F1D", "Telco", "Mount X", 3.0)
}

/// The `watch.known` record.
fn known(node: &Node, watch: &JobId) -> Value {
    node.job_context(watch)
        .map(|c| c["watch"]["known"].clone())
        .unwrap_or_default()
}

/// The known channels' `(center_hz, from)`.
fn known_channels(node: &Node, watch: &JobId) -> Vec<(u64, String)> {
    known(node, watch)["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|k| {
            (
                k["center_hz"].as_u64().unwrap_or(0),
                k["from"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The known-rank test's cooldown: the stopped decoder's channel stays out of the race
/// for the freed slot.
const RANK_COOLDOWN_MS: u64 = 30_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn known_channels_rank_first_and_name_the_licensee() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().known3, false).await;
    let licensed = CENTER_HZ + KNOWN_OFFSETS_HZ[2];
    node.add_knowledge(Arc::new(Register::with(vec![telco_at(licensed)])));
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["max_decoders"] = 1.into();
    params["cooldown_ms"] = RANK_COOLDOWN_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("the known channels", Duration::from_secs(5), || {
        known_channels(&node, &watch)
            == [
                (POCSAG_HZ, "row".to_string()),
                (licensed, "register".to_string()),
            ]
    })
    .await;
    let k = known(&node, &watch);
    assert_eq!(k["providers"], 1, "{k}");
    assert_eq!(k["assignments"], 1, "{k}");
    let register = &k["channels"][1];
    assert_eq!(register["licensee"], "Telco", "{k}");
    assert_eq!(register["site"], "Mount X", "{k}");
    assert_eq!(register["mode"], "pocsag_decode", "{k}");
    assert_eq!(register["sites"], 1, "{k}");
    assert_eq!(register["bandwidth_hz"], POCSAG_WIDTH_HZ, "{k}");
    assert_eq!(k["channels"][0]["sites"], 0, "{k}");
    // An unknown page takes the one slot; the other unknown page and, once on air, the
    // register's channel wait.
    let on = |s: &Value, off: u64| s["center_hz"].as_u64().is_some_and(|hz| on_page(hz, off));
    until("one decoding and two waiting", SPAN_ALL_THREE, || {
        let waiting = waiting_signals(&node, &watch);
        decoder_ids(&node, &watch).len() == 1
            && waiting.len() == 2
            && waiting.iter().any(|s| on(s, KNOWN_OFFSETS_HZ[2]))
    })
    .await;
    let first = decoder_ids(&node, &watch);
    let running = decoder_center(&node, &first[0]);
    assert!(
        on_page(running, KNOWN_OFFSETS_HZ[0]) || on_page(running, KNOWN_OFFSETS_HZ[1]),
        "an unknown page decodes first: {running}"
    );
    // The freed slot goes to the known channel over the unknown page that waited longer.
    node.job_stop(&first[0]).await.unwrap();
    until(
        "the register's channel takes the freed slot",
        Duration::from_secs(5),
        || {
            let ids = decoder_ids(&node, &watch);
            ids.len() == 1 && on_page(decoder_center(&node, &ids[0]), KNOWN_OFFSETS_HZ[2])
        },
    )
    .await;
    let e = events
        .watch("decoding")
        .into_iter()
        .find(|e| on(&e["signal"], KNOWN_OFFSETS_HZ[2]))
        .unwrap_or_else(|| panic!("{:#?}", events.all()));
    let summary = e["summary"].as_str().unwrap();
    assert!(
        summary.contains("; register says 12K5F1D (12.5 kHz FM data) Telco, Mount X, 3 km"),
        "{e}"
    );
    // The unknown page still waits.
    until("the unknown page waits", Duration::from_secs(5), || {
        let waiting = waiting_signals(&node, &watch);
        waiting.len() == 1 && !on(&waiting[0], KNOWN_OFFSETS_HZ[2])
    })
    .await;
    stop_all(&node).await;
}

/// The seeding test's hold: the seeded decoder is lost this long after its start.
const SEED_HOLD_MS: u64 = 2_000;
/// How long the seeding test's register takes: the test's event collector subscribes
/// meanwhile, so it sees the seeded decoder's `decoding`.
const SEED_REGISTER_DELAY: Duration = Duration::from_millis(500);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seed_known_starts_the_known_channel_before_any_signal() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // Noise only: the detector never announces a signal.
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, true).await;
    node.add_knowledge(Arc::new(Register::slow(vec![telco()], SEED_REGISTER_DELAY)));
    let node = Arc::new(node);
    let mut params = span_params(&["pocsag_decode"]);
    params["seed_known"] = true.into();
    params["hold_ms"] = SEED_HOLD_MS.into();
    let watch = start_watch(&node, params).await;
    let events = Events::of(&node, &watch);
    until("a seeded decoder", Duration::from_secs(10), || {
        !events.watch("decoding").is_empty()
    })
    .await;
    let e = events.watch("decoding")[0].clone();
    assert_eq!(e["via"], "modes", "{e}");
    assert_eq!(e["mode"], "pocsag_decode", "{e}");
    let center = CENTER_HZ + SPAN_OFFSETS_HZ[1];
    assert_eq!(e["signal"]["center_hz"], center, "{e}");
    let news = || {
        events
            .signals()
            .iter()
            .filter(|s| s["state"] == "new")
            .count()
    };
    assert_eq!(news(), 0, "{:#?}", events.all());
    // The row's centre and the register's are one channel: one decoder.
    let job = JobId(e["job"].as_str().unwrap().into());
    assert_eq!(decoder_center(&node, &job), center);
    until(
        "it is lost",
        Duration::from_millis(SEED_HOLD_MS + 5_000),
        || !events.watch("lost").is_empty(),
    )
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["why"], "not seen again", "{lost}");
    assert_eq!(events.watch("decoding").len(), 1, "{:#?}", events.all());
    assert_eq!(news(), 0, "{:#?}", events.all());
    stop_all(&node).await;
}

/// The unreachable register's delay before it answers nothing.
const UNREACHABLE_DELAY: Duration = Duration::from_millis(50);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreachable_register_leaves_known_from_rows_only() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port) = node_on(dir.path(), &fixtures().pocsag3, false).await;
    node.add_knowledge(Arc::new(Register::slow(Vec::new(), UNREACHABLE_DELAY)));
    let node = Arc::new(node);
    let watch = start_watch(&node, span_params(&["pocsag_decode"])).await;
    until("the row's channel only", Duration::from_secs(5), || {
        known_channels(&node, &watch) == [(POCSAG_HZ, "row".to_string())]
    })
    .await;
    let k = known(&node, &watch);
    assert_eq!(k["providers"], 1, "{k}");
    assert_eq!(k["assignments"], 0, "{k}");
    n_decoders_without_identify(&node, &watch, 2).await;
    stop_all(&node).await;
}

/// A span watch listing `fm_demod`, over an FSK burst on channel 1 of `uhf_cb_au`, starts
/// the demodulator directly (no identify): `start_on` gives it the plan's deviation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_started_fm_demod_on_a_plan_channel_gets_the_plans_deviation() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let plan = zeta_core::plans::plan("uhf_cb_au").unwrap();
    let channel_hz = zeta_core::plans::channels(plan)[0].1;
    let centre_hz = channel_hz - OFFSET_HZ;
    let burst = fsk_burst(OFFSET_HZ, FSK_BAUD, FSK_DEVIATION_HZ);
    let meta = write(dir.path(), "cb", &cycle(burst, 9), centre_hz);
    let src = file_source_with("rx", &meta, false);
    let node = node_over(dir.path(), vec![(src.clone() as Arc<dyn Port>, src)], None).await;
    let tuning = Tuning {
        center_hz: Hz(centre_hz),
        bandwidth_hz: Hz(RATE_HZ as u64),
    };
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            tuning,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    let detect = g.nodes.iter_mut().find(|n| n.kind == "detect").unwrap();
    detect.params = span_params(&["fm_demod"]);
    let watch = node
        .job_start("watch", rx(), tuning, g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap();
    until("a demodulator", Duration::from_secs(60), || {
        node.job_list().into_iter().any(|r| r.kind == "fm_demod")
    })
    .await;
    let rec = node
        .job_list()
        .into_iter()
        .find(|r| r.kind == "fm_demod")
        .unwrap();
    let demod = rec
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == "nbfm_demod")
        .unwrap();
    assert_eq!(demod.params["deviation_hz"], 2_500, "{rec:?}");
    assert!(state(&node, &watch).is_some());
    stop_all(&node).await;
}

// A watch with `on_signal: choose` (plan 48): each new signal starts the node's choice for
// it, with a transcriber attached; an unproved demodulator a decoder could still prove
// otherwise starts held on probation (out of the mix, its transcript kept) until the
// watch's own `choose` settles: lifted when the choice stands, replaced when it does not.

/// What the [`Scribe`] stand-in answers for each line.
const SCRIBE_TEXT: &str = "a line the scribe heard";
/// The scribe answers a line for every this much audio it is given.
const SCRIBE_LINE_S: f64 = 0.5;

/// Stands in for `zeta-speech`'s `transcribe`: a line for every [`SCRIBE_LINE_S`] of audio
/// (counted in `answered`), kept while its input is held and published, in order, once
/// the hold lifts; dropped when it is stopped (or its input ends) still held.
struct Scribe {
    spec: StageSpec,
    answered: Arc<AtomicUsize>,
}

#[async_trait]
impl Stage for Scribe {
    fn spec(&self) -> &StageSpec {
        &self.spec
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: tokio_util::sync::CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let (Some(rx), Some(out)) = (inputs.first_mut(), outputs.first().cloned()) else {
            return Err(StageError::Failed("expected 1 input and 1 output".into()));
        };
        let mut kept: Vec<Provenance> = Vec::new();
        let mut heard_s = 0.0;
        let publish = |kept: &mut Vec<Provenance>| {
            for prov in kept.drain(..) {
                let line = serde_json::json!({"protocol": "transcript", "text": SCRIBE_TEXT,
                    "language": "en"});
                bus.publish(Frame::new(out.clone(), prov, Payload::Event(line)));
            }
        };
        loop {
            if !ctx.is_held() {
                publish(&mut kept);
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                r = rx.recv() => match r {
                    Ok(f) => {
                        if let Payload::Audio { sample_rate_hz, channels, samples } = &f.payload {
                            let per = f64::from(*channels).max(1.0) * sample_rate_hz.0.max(1) as f64;
                            heard_s += samples.len() as f64 / per;
                            if heard_s >= SCRIBE_LINE_S {
                                heard_s = 0.0;
                                self.answered.fetch_add(1, Ordering::SeqCst);
                                kept.push(f.provenance.clone());
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        if !ctx.is_held() {
                            publish(&mut kept);
                        }
                        return Ok(());
                    }
                },
            }
        }
    }
}

/// The suite's stages with the attached chain's: the real `stream_in`, a `vad` passing
/// its audio on, and the [`Scribe`] counting its lines in `answered`.
fn choice_registry(answered: Arc<AtomicUsize>) -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(zeta_core::stream_in::StreamInStage::new()));
    r.register(common::MapStage::new(
        "vad",
        StreamKind::Audio,
        &[StreamKind::Audio, StreamKind::Event],
        |f| vec![(0, f.payload.clone())],
    ));
    r.register(Arc::new(Scribe {
        spec: StageSpec {
            kind: "transcribe",
            inputs: vec![StreamKind::Audio],
            outputs: vec![StreamKind::Event],
            params_schema: schemars::json_schema!({"type": "object"}),
        },
        answered,
    }));
    registry_into(r)
}

/// `uhf_cb_au` channel 1, a voice channel whose plan deviation is 2500 Hz: the choose
/// tests' signals sit on it, [`OFFSET_HZ`] above the capture's centre.
fn cb_ch1_hz() -> u64 {
    let plan = zeta_core::plans::plan("uhf_cb_au").unwrap();
    zeta_core::plans::channels(plan)[0].1
}

/// One 300 ms burst of three tones under a tremolo every 600 ms: voice enough for layer
/// 1 (as `tests/choose.rs` makes it).
fn speech_like(rate_hz: u32, seconds: f32) -> Vec<f32> {
    use std::f64::consts::PI;
    let len = (rate_hz as f64 * seconds as f64) as usize;
    let period = rate_hz as usize * 600 / 1000;
    let burst = rate_hz as usize * 300 / 1000;
    (0..len)
        .map(|n| {
            if n % period >= burst {
                return 0.0;
            }
            let t = n as f64 / rate_hz as f64;
            let tones: f64 = [220.0, 440.0, 1320.0]
                .iter()
                .map(|f| (2.0 * PI * f * t).sin())
                .sum::<f64>()
                / 3.0;
            let tremolo = 0.75 + 0.25 * (2.0 * PI * 4.0 * t).sin();
            (0.5 * tremolo * tones) as f32
        })
        .collect()
}

/// Voice frequency modulated at 2500 Hz deviation [`OFFSET_HZ`] above the centre, its
/// carrier always up, under 25 dB of noise; 4 s, looped by the source.
fn cb_voice() -> Vec<Complex<f32>> {
    let audio = speech_like(48_000, 4.0);
    let mut iq = zeta_dsp::synth::nbfm_modulate(&audio, 48_000, RATE_HZ, 2_500.0, OFFSET_HZ as f64);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 21);
    iq
}

/// Six superframes of a DMR call [`OFFSET_HZ`] above the centre, under 25 dB of noise:
/// layer 1 reads it as FM, and only the DMR decoder proves it. Looped, the call goes on.
fn cb_dmr() -> Vec<Complex<f32>> {
    let params = serde_json::json!({
        "family": "dmr", "color_code": 5, "src": 9990001, "dst": 9990, "superframes": 6
    });
    let (spec, imp) = zeta_dsp::synth::parse_params(params.as_object().unwrap().clone()).unwrap();
    let mut iq = zeta_dsp::synth::synthesise(&spec, &imp, RATE_HZ, cb_ch1_hz());
    mix(&mut iq, OFFSET_HZ as f64);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 22);
    iq
}

/// Six tones (400 Hz to 2.4 kHz) amplitude modulated at index 0.8 on a carrier
/// [`OFFSET_HZ`] above the centre, under 25 dB of noise (as `tests/choice.rs` makes AM):
/// `am_demod`, which no decoder row could prove otherwise on a UHF channel.
fn cb_am() -> Vec<Complex<f32>> {
    let n = 48_000 * 2;
    let mut audio = vec![0.0_f32; n];
    for k in 1..=6 {
        let f = 400.0 * k as f64;
        for (i, a) in audio.iter_mut().enumerate() {
            let t = i as f64 / 48_000.0;
            *a += ((2.0 * std::f64::consts::PI * f * t).sin() / 6.0) as f32;
        }
    }
    let mut iq = zeta_dsp::synth::am_modulate(&audio, 48_000, RATE_HZ, 0.8, OFFSET_HZ as f64);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 23);
    iq
}

/// A node over one source `rx` of `iq` (centred [`OFFSET_HZ`] under [`cb_ch1_hz`]), the
/// muting port, and the count of the lines its scribes answered.
async fn choice_node(
    dir: &Path,
    iq: &[Complex<f32>],
) -> (Arc<Node>, Arc<Muting>, Arc<AtomicUsize>) {
    let meta = write(dir, "choice", iq, cb_ch1_hz() - OFFSET_HZ);
    let src = file_source_with("rx", &meta, false);
    let port = Muting::new(src.clone(), false);
    let answered = Arc::new(AtomicUsize::new(0));
    let ports = vec![(port.clone() as Arc<dyn Port>, src)];
    let node = node_over_with(dir, ports, None, choice_registry(answered.clone())).await;
    (Arc::new(node), port, answered)
}

/// Give `node` a station in a region no channel plan is of: the CB channel the choice
/// fixtures sit on is then no FM plan's channel, so layer 1's label alone chooses, as these
/// tests of the watch need (spec 49.2 would answer `fm_demod` for an `am` or `unknown`
/// read on an FM plan's channel). The demo station's position.
async fn no_channel_plan(node: &Node) {
    let station = zeta_core::station::Station {
        lat: -27.3842,
        lon: 153.1175,
        alt_m: 4.0,
        region: "ZZ".into(),
        antennas: zeta_core::station::Station::default_antennas(4.0),
    };
    node.set_station(station).await.expect("the station is set");
    assert!(zeta_core::plans::plan_channel_at(cb_ch1_hz(), &node.region()).is_none());
}

/// The capture of [`choice_node`]'s source.
fn choice_capture() -> Tuning {
    Tuning {
        center_hz: Hz(cb_ch1_hz() - OFFSET_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
    }
}

/// A watch over [`choice_capture`] whose `detect` params are `params` (the suite's
/// detector timing unless given).
async fn start_watch_over(node: &Node, mut params: Value) -> Result<JobId, NodeError> {
    for (k, v) in [("persist_ms", PERSIST_MS), ("gone_ms", GONE_MS)] {
        if params.get(k).is_none() {
            params[k] = v.into();
        }
    }
    let band = choice_capture();
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            band,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params = params;
    node.job_start("watch", rx(), band, g, Some(Hz(RATE_HZ as u64)), false)
        .await
}

/// A watch over [`choice_capture`] with `on_signal: choose`, a transcriber attached, and
/// `extra` beside.
async fn start_choice_watch(node: &Node, extra: Value) -> JobId {
    let mut params = serde_json::json!({"on_signal": "choose", "attach": ["transcribe"]});
    for (k, v) in extra.as_object().unwrap() {
        params[k] = v.clone();
    }
    start_watch_over(node, params).await.unwrap()
}

/// The job attached to `input`, running.
fn attached_to(node: &Node, input: &JobId) -> Option<JobId> {
    node.job_list()
        .into_iter()
        .find(|r| r.input.as_ref() == Some(input) && r.state == JobState::Running)
        .map(|r| r.id)
}

/// Receivers on `job`'s event outputs, subscribed now.
fn event_rxs(node: &Node, job: &JobId) -> Vec<broadcast::Receiver<Frame>> {
    node.job_outputs(job)
        .into_iter()
        .filter(|(k, _)| *k == StreamKind::Event)
        .filter_map(|(_, s)| node.bus().subscribe(&s))
        .collect()
}

/// The `transcript` events left on `rxs`.
fn transcripts(rxs: &mut [broadcast::Receiver<Frame>]) -> Vec<Value> {
    let mut out = Vec::new();
    for rx in rxs {
        loop {
            match rx.try_recv() {
                Ok(f) => {
                    if let Payload::Event(v) = f.payload
                        && v["protocol"] == "transcript"
                    {
                        out.push(v);
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
    out
}

/// The lines of `transcripts.log` naming `job`.
fn logged_lines(dir: &Path, job: &JobId) -> Vec<String> {
    std::fs::read_to_string(dir.join("state/transcripts.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains(&job.0))
        .map(str::to_string)
        .collect()
}

/// A mix over every source.
async fn start_mix(node: &Node) -> JobId {
    match node.apply(Op::MixStart { sources: None }).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("mix_start: {r:?}"),
    }
}

/// How many jobs the mix `m` takes in now.
fn mix_inputs(node: &Node, m: &JobId) -> u64 {
    node.job_context(m)
        .and_then(|c| c["mix"]["inputs"].as_u64())
        .unwrap_or(0)
}

/// The watch's first `decoding` job, once listed with its transcriber attached: the job
/// and the transcriber.
async fn chosen(node: &Node, events: &Events, watch: &JobId) -> (JobId, JobId) {
    let job = decoded(node, events, watch).await;
    until(
        "the transcriber is attached",
        Duration::from_secs(10),
        || attached_to(node, &job).is_some(),
    )
    .await;
    let scribe = attached_to(node, &job).unwrap();
    (job, scribe)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_choose_watch_starts_fm_demod_and_a_transcriber_on_voice() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    let all = events.all();
    assert!(events.watch("identifying").is_empty(), "{all:#?}");
    let d = &events.watch("decoding")[0];
    assert_eq!(d["mode"], "fm_demod", "{d}");
    assert_eq!(d["via"], "choose", "{d}");
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.kind, "fm_demod");
    assert_eq!(rec.owner, None, "a kept job is an ordinary one");
    assert!(
        rec.tuning.center_hz.0.abs_diff(cb_ch1_hz()) <= 1_000,
        "the measured centre: {:?}",
        rec.tuning
    );
    let demod = rec
        .graph
        .nodes
        .iter()
        .find(|n| n.kind == "nbfm_demod")
        .unwrap();
    assert_eq!(demod.params["deviation_hz"], 2_500, "the plan's: {rec:?}");
    assert_eq!(record(&node, &scribe).unwrap().kind, "transcribe");
    let listed = decoding(&node, &watch);
    assert_eq!(
        listed[0]["attached"],
        serde_json::json!([scribe.0]),
        "{listed:#?}"
    );
    assert_eq!(listed[0]["via"], "choose", "{listed:#?}");
    stop_all(&node).await;
    assert_ne!(state(&node, &scribe), Some(JobState::Running));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_voice_signal_is_held_then_joins_the_mix() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, answered) = choice_node(dir.path(), &cb_voice()).await;
    let m = start_mix(&node).await;
    let settle = zeta_core::node::watch::test_hold_choices();
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    let mut lines = event_rxs(&node, &scribe);
    // Held on probation from its start, its choose child running.
    let held = record(&node, &job)
        .unwrap()
        .held
        .expect("held on probation");
    assert_eq!(held.reason, "probation");
    let listed = decoding(&node, &watch);
    assert_eq!(listed[0]["held"], true, "{listed:#?}");
    assert!(listed[0]["choose"].is_string(), "{listed:#?}");
    // A line answered while held is kept, and the mix leaves the job out.
    until("a line answered", Duration::from_secs(10), || {
        answered.load(Ordering::SeqCst) > 0
    })
    .await;
    for _ in 0..5 {
        assert_eq!(mix_inputs(&node, &m), 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        transcripts(&mut lines),
        Vec::<Value>::new(),
        "kept while held"
    );

    // The choose settles on the demodulator: the hold lifts, the job joins the mix and the
    // kept line is published.
    settle.release();
    until("the hold lifts", Duration::from_secs(60), || {
        record(&node, &job).is_some_and(|r| r.held.is_none())
    })
    .await;
    until("the mix takes it in", Duration::from_secs(5), || {
        mix_inputs(&node, &m) == 1
    })
    .await;
    let mut got = Vec::new();
    until("the kept line is published", Duration::from_secs(5), || {
        got.extend(transcripts(&mut lines));
        !got.is_empty()
    })
    .await;
    assert_eq!(got[0]["text"], SCRIBE_TEXT);
    // Unheld at once; its choose may still be trying step 3, and its verdict is taken later.
    until("watch.decoding settles", Duration::from_secs(60), || {
        let d = decoding(&node, &watch);
        assert!(d.len() == 1 && d[0].get("held").is_none(), "{d:#?}");
        d[0].get("choose").is_none()
    })
    .await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert_eq!(state(&node, &scribe), Some(JobState::Running));
    stop_all(&node).await;
}

/// How long a held voice job may wait for its choose's step 2 (a 2 s slice replayed
/// through the digital voice rows) before the hold lifts: well under the step-3 trials'
/// dwells, which the hold no longer waits for.
const STEP_TWO_WITHIN: Duration = Duration::from_secs(8);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hold_lifts_once_step_two_proves_nothing() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let m = start_mix(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let started = tokio::time::Instant::now();
    // Held from its start, until its choose's step 2 has proved nothing; the choose goes
    // on to step 3 unheld.
    until("the hold lifts", STEP_TWO_WITHIN, || {
        record(&node, &job).is_some_and(|r| r.held.is_none())
    })
    .await;
    eprintln!("lifted after {:?}", started.elapsed());
    let d = decoding(&node, &watch);
    assert!(
        d[0]["choose"].is_string(),
        "the choose still tries step 3: {d:#?}"
    );
    assert!(d[0].get("held").is_none(), "{d:#?}");
    until("the mix takes it in", Duration::from_secs(5), || {
        mix_inputs(&node, &m) == 1
    })
    .await;
    let lifted = events.watch("decoding").into_iter().find(|e| {
        e["summary"]
            .as_str()
            .is_some_and(|s| s.contains("step 2 proved nothing"))
    });
    assert!(lifted.is_some(), "{:#?}", events.all());
    // The choose's verdict later (no proof) leaves the job as it is.
    until("the verdict is taken", Duration::from_secs(60), || {
        decoding(&node, &watch)
            .first()
            .is_some_and(|d| d.get("choose").is_none())
    })
    .await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    stop_all(&node).await;
}

/// The summaries of the watch's `decoding` events once `job`'s hold has lifted and the
/// lift's own event (`its choose's step 2 ...`) has arrived: the hold is lifted before that
/// event is published, so reading the events once at the lift can miss it.
async fn lifted_saying(node: &Node, events: &Events, job: &JobId) -> Vec<String> {
    let said = || -> Vec<String> {
        events
            .watch("decoding")
            .into_iter()
            .filter_map(|e| e["summary"].as_str().map(str::to_string))
            .collect()
    };
    until("the hold lifts, saying why", STEP_TWO_WITHIN, || {
        record(node, job).is_some_and(|r| r.held.is_none())
            && said().iter().any(|s| s.contains("its choose's step 2"))
    })
    .await;
    said()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_says_step_two_proved_nothing_only_when_it_ran() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let _m = start_mix(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let said = lifted_saying(&node, &events, &job).await;
    assert!(
        said.iter().any(|s| s.contains("step 2 proved nothing")),
        "{said:#?}"
    );
    assert!(
        !said.iter().any(|s| s.contains("step 2 did not run")),
        "{said:#?}"
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_says_step_two_did_not_run_when_it_did_not() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    // A slice under a second: step 2 is skipped whole.
    let mut policy = zeta_core::choice_policy::ChoicePolicy::default();
    policy.budget.slice_s = 0.5;
    let r = node
        .apply(Op::ChoicePolicySet {
            policy: Some(policy),
            lease: None,
        })
        .await;
    assert!(matches!(r, Ok(OpResult::ChoicePolicy(_))), "{r:?}");
    let _m = start_mix(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let said = lifted_saying(&node, &events, &job).await;
    let want =
        "its choose's step 2 did not run (the policy's slice_s is under 1 s); step 3 goes on";
    assert!(said.iter().any(|s| s.contains(want)), "{said:#?}");
    assert!(
        !said.iter().any(|s| s.contains("step 2 proved nothing")),
        "{said:#?}"
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dmr_signal_never_reaches_the_mix_and_becomes_dmr_decode() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, answered) = choice_node(dir.path(), &cb_dmr()).await;
    let m = start_mix(&node).await;
    let settle = zeta_core::node::watch::test_hold_choices();
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    let mut lines = event_rxs(&node, &scribe);
    assert_eq!(record(&node, &job).unwrap().kind, "fm_demod");
    assert!(record(&node, &job).unwrap().held.is_some(), "held");
    until("a line answered and kept", Duration::from_secs(10), || {
        answered.load(Ordering::SeqCst) > 0
    })
    .await;
    for _ in 0..5 {
        assert_eq!(mix_inputs(&node, &m), 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The choose proves DMR: the transcriber and the held job go, the decoder starts.
    settle.release();
    let dmr = || {
        node.job_list()
            .into_iter()
            .find(|r| r.kind == "dmr_decode" && r.state == JobState::Running)
    };
    until("dmr_decode runs", Duration::from_secs(60), || {
        // Never lifted, so never in the mix, while it runs.
        if let Some(r) = record(&node, &job)
            && r.state == JobState::Running
        {
            assert!(r.held.is_some(), "fm_demod was lifted");
            assert_eq!(mix_inputs(&node, &m), 0);
        }
        dmr().is_some()
    })
    .await;
    until("the held job is stopped", Duration::from_secs(5), || {
        state(&node, &job) != Some(JobState::Running)
            && state(&node, &scribe) != Some(JobState::Running)
    })
    .await;
    let dmr = dmr().unwrap();
    until(
        "watch.decoding names the decoder",
        Duration::from_secs(5),
        || {
            let d = decoding(&node, &watch);
            d.len() == 1 && d[0]["job"] == dmr.id.0.as_str() && d[0]["mode"] == "dmr_decode"
        },
    )
    .await;
    // What the held job's transcriber kept never reaches the bus or the log.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(transcripts(&mut lines), Vec::<Value>::new());
    assert_eq!(logged_lines(dir.path(), &scribe), Vec::<String>::new());
    let replaced = events
        .watch("decoding")
        .into_iter()
        .find(|e| e["mode"] == "dmr_decode")
        .expect("a decoding event for dmr_decode");
    assert_eq!(replaced["via"], "choose", "{replaced}");
    // The decoder gives audio (its main stream): the transcriber is attached to it.
    assert!(node.job_audio_stream(&dmr.id).is_ok(), "dmr_decode's audio");
    until(
        "a transcriber on the decoder",
        Duration::from_secs(5),
        || {
            attached_to(&node, &dmr.id).is_some_and(|t| {
                decoding(&node, &watch)
                    .first()
                    .is_some_and(|d| d["attached"] == serde_json::json!([t.0]))
            })
        },
    )
    .await;
    stop_all(&node).await;
}

/// A held job, a line its transcriber kept, and the choose verdicts held: the node, its
/// muting port, the watch, its events, the job, its transcriber, receivers on the
/// transcriber's events and the hold of the verdicts.
async fn held_with_a_kept_line(
    dir: &Path,
    iq: &[Complex<f32>],
) -> (
    Arc<Node>,
    JobId,
    Events,
    JobId,
    JobId,
    Vec<broadcast::Receiver<Frame>>,
    zeta_core::node::watch::ChoiceHold,
) {
    let (node, _port, answered) = choice_node(dir, iq).await;
    let settle = zeta_core::node::watch::test_hold_choices();
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    let lines = event_rxs(&node, &scribe);
    assert!(record(&node, &job).unwrap().held.is_some(), "held");
    until("a line answered and kept", Duration::from_secs(10), || {
        answered.load(Ordering::SeqCst) > 0
    })
    .await;
    // The watch's choose has ended, its verdict waiting.
    let choose = decoding(&node, &watch)[0]["choose"]
        .as_str()
        .map(|c| JobId(c.into()))
        .expect("a choose child");
    until("the choose ends", Duration::from_secs(60), || {
        state(&node, &choose) != Some(JobState::Running)
    })
    .await;
    (node, watch, events, job, scribe, lines, settle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unproved_verdict_for_another_row_lifts_the_hold() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, watch, events, job, scribe, mut lines, settle) =
        held_with_a_kept_line(dir.path(), &cb_voice()).await;
    // The choose's own later slice guessed another row, proving nothing.
    let _rename = zeta_core::node::watch::test_verdicts_name("am_demod");
    settle.release();
    until("the hold lifts", Duration::from_secs(10), || {
        record(&node, &job).is_some_and(|r| r.held.is_none())
    })
    .await;
    let mut got = Vec::new();
    until("the kept line is published", Duration::from_secs(5), || {
        got.extend(transcripts(&mut lines));
        !got.is_empty()
    })
    .await;
    assert_eq!(got[0]["text"], SCRIBE_TEXT);
    assert_eq!(state(&node, &job), Some(JobState::Running));
    assert_eq!(state(&node, &scribe), Some(JobState::Running));
    let d = decoding(&node, &watch);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0]["job"], job.0.as_str(), "{d:#?}");
    assert_eq!(d[0]["mode"], "fm_demod", "{d:#?}");
    assert!(
        node.job_list().iter().all(|r| r.kind != "am_demod"),
        "nothing replaced it"
    );
    let lifted = events
        .watch("decoding")
        .into_iter()
        .find(|e| {
            e["summary"]
                .as_str()
                .unwrap_or("")
                .contains("hold is lifted")
        })
        .expect("a decoding event for the lift");
    let summary = lifted["summary"].as_str().unwrap();
    assert!(summary.contains("proved nothing (am_demod"), "{summary}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proved_row_that_does_not_start_leaves_its_signal_unknown() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, watch, events, job, scribe, mut lines, settle) =
        held_with_a_kept_line(dir.path(), &cb_dmr()).await;
    // DMR proved, but its row can no longer start.
    let mut reg = (*node.modes()).clone();
    reg.set_program("dmr_decode", None, Some("test: unavailable".into()));
    node.modes_handle().set(Arc::new(reg));
    settle.release();
    until("unknown", Duration::from_secs(10), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let unknown = &events.watch("unknown")[0];
    let summary = unknown["summary"].as_str().unwrap();
    assert!(
        summary.contains("dmr_decode did not start in place of fm_demod"),
        "{summary}"
    );
    // The held job and its transcriber went, what it kept with them; nothing replaced it.
    until("the held job is stopped", Duration::from_secs(5), || {
        state(&node, &job) != Some(JobState::Running)
            && state(&node, &scribe) != Some(JobState::Running)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(transcripts(&mut lines), Vec::<Value>::new());
    assert_eq!(logged_lines(dir.path(), &scribe), Vec::<String>::new());
    assert!(decoding(&node, &watch).is_empty());
    assert!(
        node.job_list()
            .iter()
            .all(|r| r.kind != "dmr_decode" || r.state != JobState::Running)
    );
    // Its signal is retried later, as an unknown.
    let ctx = node.job_context(&watch).unwrap();
    let signal = &ctx["watch"]["signals"][0];
    assert_eq!(signal["tries"], 1, "{ctx}");
    assert_eq!(signal["handled"], false, "{ctx}");
    assert!(signal["next_retry_ns"].is_u64(), "{ctx}");
    stop_all(&node).await;
}

/// How far below the capture's top edge the edge test's voice sits.
const EDGE_GAP_HZ: u64 = 6_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_near_the_capture_edge_is_read_inside_the_ring() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    // The voice EDGE_GAP_HZ under the ring's top edge: twice its width would leave it.
    let offset = RATE_HZ as u64 / 2 - EDGE_GAP_HZ;
    let audio = speech_like(48_000, 4.0);
    let mut iq = zeta_dsp::synth::nbfm_modulate(&audio, 48_000, RATE_HZ, 2_500.0, offset as f64);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 24);
    let meta = write(dir.path(), "edge", &iq, cb_ch1_hz() - offset);
    let src = file_source_with("rx", &meta, false);
    let answered = Arc::new(AtomicUsize::new(0));
    let ports = vec![(src.clone() as Arc<dyn Port>, src)];
    let node = node_over_with(dir.path(), ports, None, choice_registry(answered)).await;
    let node = Arc::new(node);
    let band = Tuning {
        center_hz: Hz(cb_ch1_hz() - offset),
        bandwidth_hz: Hz(RATE_HZ as u64),
    };
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            band,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params = serde_json::json!({
        "on_signal": "choose", "edge_mask": 0.0, "persist_ms": PERSIST_MS, "gone_ms": GONE_MS,
    });
    let watch = node
        .job_start("watch", rx(), band, g, Some(Hz(RATE_HZ as u64)), false)
        .await
        .unwrap();
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    assert!(events.watch("unknown").is_empty(), "{:#?}", events.all());
    let rec = record(&node, &job).unwrap();
    let top = band.center_hz.0 + RATE_HZ as u64 / 2;
    assert!(
        rec.tuning.center_hz.0 + rec.tuning.bandwidth_hz.0 / 2 <= top,
        "inside the ring: {:?}",
        rec.tuning
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_choose_watch_child_takes_the_watchs_step_one() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (_job, _scribe) = chosen(&node, &events, &watch).await;
    until("the watch's choose runs", Duration::from_secs(10), || {
        decoding(&node, &watch)
            .first()
            .is_some_and(|d| d["choose"].is_string())
    })
    .await;
    until("its verdict is taken", Duration::from_secs(60), || {
        decoding(&node, &watch)
            .first()
            .is_some_and(|d| d.get("choose").is_none())
    })
    .await;
    // The child replayed the watch's own slice: no `choose` classified the band again.
    assert_eq!(node.test_choose_classifications(), 0);
    // A choose asked by a caller classifies its own.
    let op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "choose", "source": "rx",
        "center_hz": cb_ch1_hz(), "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "choose": {"up_to": 1},
    }))
    .unwrap();
    let id = match node.apply(op).await {
        Ok(OpResult::Job(id)) => id,
        r => panic!("choose: {r:?}"),
    };
    until("the caller's choose ends", Duration::from_secs(20), || {
        state(&node, &id) != Some(JobState::Running)
    })
    .await;
    assert_eq!(node.test_choose_classifications(), 1);
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_nothing_could_prove_starts_unheld() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_am()).await;
    no_channel_plan(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let job = decoded(&node, &events, &watch).await;
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.kind, "am_demod", "{:#?}", events.all());
    assert_eq!(rec.held, None, "unheld from its start");
    let listed = decoding(&node, &watch);
    assert!(listed[0].get("held").is_none(), "{listed:#?}");
    assert!(
        listed[0].get("choose").is_none(),
        "no choose to wait for: {listed:#?}"
    );
    stop_all(&node).await;
}

/// The squelch hold of the gone-signal test, and its detector's quicker `gone_ms`: the
/// hold, not the detector, decides when the demodulator stops.
const SQUELCH_HOLD_MS: u64 = 3_000;
const QUICK_GONE_MS: u64 = 1_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gone_voice_signal_is_stopped_after_the_squelch_hold() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let policy = serde_json::json!({"hold_ms": SQUELCH_HOLD_MS, "gone_ms": QUICK_GONE_MS});
    let watch = start_choice_watch(&node, policy).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    let open = |want: bool| {
        node.job_context(&job)
            .is_some_and(|c| c["squelch"]["open"] == want)
    };
    until(
        "the squelch opens on the voice",
        Duration::from_secs(10),
        || open(true),
    )
    .await;
    port.mute();
    // Polled closely: when the squelch shut, and the transcriber stopped before its
    // demodulator.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut shut = None;
    let stopped = loop {
        let now = tokio::time::Instant::now();
        if shut.is_none() && open(false) {
            shut = Some(now);
        }
        let demod_runs = state(&node, &job) == Some(JobState::Running);
        let scribe_runs = state(&node, &scribe) == Some(JobState::Running);
        if !demod_runs {
            assert!(
                !scribe_runs,
                "the demodulator stopped before its transcriber"
            );
            break now;
        }
        assert!(now < deadline, "never stopped");
        tokio::time::sleep(Duration::from_millis(2)).await;
    };
    let waited = stopped - shut.expect("the squelch shut before the stop");
    // The detector called it gone well before: the shut squelch's hold kept it running.
    assert!(
        waited >= Duration::from_millis(SQUELCH_HOLD_MS - 300),
        "stopped {waited:?} after the squelch shut"
    );
    until("lost", Duration::from_secs(5), || {
        !events.watch("lost").is_empty()
    })
    .await;
    let lost = &events.watch("lost")[0];
    assert_eq!(lost["job"], job.0.as_str(), "{lost}");
    assert_eq!(lost["why"], "gone and silent", "{lost}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_lifts_a_hold_whose_choose_is_gone() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let jobs = dir.path().join("state").join("jobs");
    let file = |id: &JobId| jobs.join(format!("{}.json", id.0));
    let settle = zeta_core::node::watch::test_hold_choices();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (job, scribe) = chosen(&node, &events, &watch).await;
    until(
        "watch.decoding names its choose",
        Duration::from_secs(5),
        || {
            decoding(&node, &watch)
                .first()
                .is_some_and(|d| d["choose"].is_string() && d["attached"].is_array())
        },
    )
    .await;
    assert!(record(&node, &job).unwrap().held.is_some());
    drop(events);
    // The records as a kill mid-probation leaves them.
    let saved: Vec<(JobId, String)> = [&watch, &job, &scribe]
        .into_iter()
        .map(|id| (id.clone(), std::fs::read_to_string(file(id)).unwrap()))
        .collect();
    drop(node);
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (id, text) in &saved {
        std::fs::write(file(id), text).unwrap();
    }
    settle.release();

    // The held job resumes held; its choose does not; the watch lifts the hold.
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    assert_eq!(state(&node, &job), Some(JobState::Running));
    until("the hold lifts", Duration::from_secs(15), || {
        record(&node, &job).is_some_and(|r| r.held.is_none())
    })
    .await;
    until(
        "watch.decoding keeps it unheld",
        Duration::from_secs(5),
        || {
            let d = decoding(&node, &watch);
            d.len() == 1
                && d[0]["job"] == job.0.as_str()
                && d[0].get("held").is_none()
                && d[0].get("choose").is_none()
        },
    )
    .await;
    assert_eq!(state(&node, &scribe), Some(JobState::Running));
    stop_all(&node).await;
}

/// A packet rider is attached with `job_attach` to a running job, never by a watch
/// (plan 56 phase 56.6): `remote_id_decode` rides a job's packets, which a watch's
/// `attach` can neither start nor find a demodulator for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_refuses_a_packet_rider_in_attach() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let asked = serde_json::json!({"modes": ["fm_demod"], "attach": ["remote_id_decode"]});
    let reason = match start_watch_over(&node, asked).await {
        Err(NodeError::Graph(zeta_core::graph::GraphError::BadParams { reason, .. })) => reason,
        Err(e) => panic!("refused with another error: {e}"),
        Ok(id) => panic!("started {id:?}"),
    };
    // The whole reason is asserted: an accepted watch is the bug, since the rider would
    // never run.
    assert_eq!(
        reason,
        "attach[0]: remote_id_decode is a packet rider: attach it with job_attach to a running job, not in a watch"
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_modes_list_accepts_a_demodulator_row() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    let listed = serde_json::json!({"modes": ["fm_demod", "am_demod", "pocsag_decode"]});
    let ok = start_watch_over(&node, listed)
        .await
        .expect("demodulator rows are listed rows");
    node.job_stop(&ok).await.unwrap();
    let refused = |r: Result<JobId, NodeError>| match r {
        Err(e) => e.to_string(),
        Ok(id) => panic!("started {id:?}"),
    };
    let both = serde_json::json!({"on_signal": "choose", "modes": ["fm_demod"]});
    let both = refused(start_watch_over(&node, both).await);
    assert!(both.contains("on_signal: choose"), "{both}");
    let packets = serde_json::json!({"on_signal": "choose", "attach": ["packets"]});
    let packets = refused(start_watch_over(&node, packets).await);
    assert!(packets.contains("attach[0]: packets"), "{packets}");
    stop_all(&node).await;
}

// A signal layer 1 cannot name (plan 49.4): with decoder rows that fit its width the
// watch keeps nothing and tries them with its own `choose` (event `choosing`); a proof
// starts the decoder, no proof is an unknown try. Layer 1 is made to read `unknown` with
// `test_labels_read`: the DMR generator reads FM at the watch's capture rate, and
// `unknown` only near the detector's floor, where the detector itself wavers.

/// Thirty-one tones 1 kHz apart [`OFFSET_HZ`] above the centre, under 25 dB of noise: a
/// flat band about 30 kHz wide, too wide for every 12.5 kHz row's fit and too narrow for
/// a 200 kHz one's (the watch reads it twice as wide). The tones repeat every
/// millisecond, so the looped file has no seam.
fn cb_wide() -> Vec<Complex<f32>> {
    let n = RATE_HZ as usize * 2;
    let mut iq = vec![Complex::new(0.0_f32, 0.0); n];
    for k in -15_i64..=15 {
        let f = OFFSET_HZ as f64 + k as f64 * 1_000.0;
        let step = Complex::from_polar(1.0, 2.0 * std::f64::consts::PI * f / RATE_HZ as f64);
        let mut z = Complex::from_polar(0.1, (k * k * 37 % 360) as f64 * 0.0174533);
        for s in iq.iter_mut() {
            *s += Complex::new(z.re as f32, z.im as f32);
            z *= step;
        }
    }
    zeta_dsp::synth::awgn(&mut iq, 25.0, 25);
    iq
}

/// The policy's budget with `trial_s` set on `node`.
async fn set_trial_s(node: &Node, trial_s: u32) {
    let mut policy = zeta_core::choice_policy::ChoicePolicy::default();
    policy.budget.trial_s = trial_s;
    let r = node
        .apply(Op::ChoicePolicySet {
            policy: Some(policy),
            lease: None,
        })
        .await;
    assert!(matches!(r, Ok(OpResult::ChoicePolicy(_))), "{r:?}");
}

/// The watch's first `choosing` event, once published: the event and its `choose` child.
async fn choosing(events: &Events) -> (Value, JobId) {
    until("a choosing event", Duration::from_secs(40), || {
        !events.watch("choosing").is_empty()
    })
    .await;
    let e = events.watch("choosing")[0].clone();
    let child = JobId(e["job"].as_str().expect("the choose child").into());
    (e, child)
}

/// The rows a `choosing` event names.
fn rows_of(e: &Value) -> Vec<String> {
    e["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect()
}

/// The trial slices the node holds.
fn trial_slices(node: &Node) -> Vec<zeta_core::bursts::CaptureRecord> {
    node.bursts()
        .list()
        .into_iter()
        .filter(|r| r.trial)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_tries_an_unknown_signal_and_starts_what_proves() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_dmr()).await;
    no_channel_plan(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (e, child) = choosing(&events).await;
    let rows = rows_of(&e);
    assert!(rows.iter().any(|r| r == "dmr_decode"), "{e}");
    let summary = e["summary"].as_str().unwrap();
    assert!(summary.starts_with("choosing at "), "{summary}");
    assert!(summary.contains("dmr_decode"), "{summary}");
    assert_ne!(child, watch);

    // The proof starts the decoder, kept `via: choose`, the transcriber attached.
    let job = decoded(&node, &events, &watch).await;
    let rec = record(&node, &job).unwrap();
    assert_eq!(rec.kind, "dmr_decode", "{:#?}", events.all());
    assert_eq!(rec.held, None);
    let d = &events.watch("decoding")[0];
    assert_eq!(d["mode"], "dmr_decode", "{d}");
    assert_eq!(d["via"], "choose", "{d}");
    assert!(
        d["summary"].as_str().unwrap().contains("proved at step"),
        "{d}"
    );
    until(
        "a transcriber on the decoder",
        Duration::from_secs(10),
        || {
            attached_to(&node, &job).is_some_and(|t| {
                decoding(&node, &watch).first().is_some_and(|d| {
                    d["attached"] == serde_json::json!([t.0]) && d["via"] == "choose"
                })
            })
        },
    )
    .await;
    until("the choose is let go", Duration::from_secs(5), || {
        node.job_context(&watch).is_some_and(|c| {
            c["watch"]["choosing"]
                .as_array()
                .is_some_and(|a| a.is_empty())
        })
    })
    .await;
    // Nothing was started on a guess, and the signal was never unknown.
    assert!(events.watch("unknown").is_empty(), "{:#?}", events.all());
    assert!(
        node.job_list().iter().all(|r| r.kind != "fm_demod"),
        "{:?}",
        running(&node)
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_whose_unknown_proves_nothing_counts_an_unknown_try() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    no_channel_plan(&node).await;
    set_trial_s(&node, 3).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (e, child) = choosing(&events).await;
    let rows = rows_of(&e);
    assert!(rows.iter().any(|r| r == "dmr_decode"), "{e}");
    // Nothing is kept while it tries.
    assert!(decoding(&node, &watch).is_empty());
    until("an unknown", Duration::from_secs(40), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let unknown = &events.watch("unknown")[0];
    let summary = unknown["summary"].as_str().unwrap();
    assert!(summary.contains("its choose proved none of"), "{summary}");
    assert!(summary.contains("dmr_decode"), "{summary}");
    assert_ne!(state(&node, &child), Some(JobState::Running));
    // An unknown try as today: counted, retried later.
    let ctx = node.job_context(&watch).unwrap();
    let signal = &ctx["watch"]["signals"][0];
    assert_eq!(signal["tries"], 1, "{ctx}");
    assert_eq!(signal["handled"], false, "{ctx}");
    assert!(signal["next_retry_ns"].is_u64(), "{ctx}");
    assert_eq!(ctx["watch"]["choosing"], serde_json::json!([]), "{ctx}");
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    assert_eq!(
        running(&node)
            .into_iter()
            .map(|(_, k)| k)
            .collect::<Vec<_>>(),
        ["watch"]
    );
    stop_all(&node).await;
}

/// A choosing watch over `iq` whose step 1 reads `label`, `detect` params `extra`: its
/// first `unknown`, once the watch has published one; no `choose` and no trial slice.
async fn unknown_without_a_choose(iq: &[Complex<f32>], label: &str, extra: Value) -> Value {
    let _label = zeta_core::node::watch::test_labels_read(label);
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), iq).await;
    let watch = start_choice_watch(&node, extra).await;
    let events = Events::of(&node, &watch);
    until("an unknown", Duration::from_secs(40), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let unknown = events.watch("unknown")[0].clone();
    // Long enough for a choose to have started and written its slice.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(events.watch("choosing").is_empty(), "{:#?}", events.all());
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    assert!(trial_slices(&node).is_empty(), "{:?}", trial_slices(&node));
    assert!(
        node.job_list().iter().all(|r| r.kind != "choose"),
        "{:?}",
        node.job_list()
    );
    stop_all(&node).await;
    unknown
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn noise_and_an_unknown_no_row_fits_start_no_choose() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let noise = unknown_without_a_choose(&cb_voice(), "noise", serde_json::json!({})).await;
    let summary = noise["summary"].as_str().unwrap();
    assert!(summary.contains("the band holds noise only"), "{summary}");
    let wide = serde_json::json!({"width_hz": [4_000, 60_000]});
    let unfit = unknown_without_a_choose(&cb_wide(), "unknown", wide).await;
    let summary = unfit["summary"].as_str().unwrap();
    assert!(summary.contains("no row serves unknown"), "{summary}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_stopped_while_choosing_starts_nothing_and_leaves_no_slice_pinned() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let quiet = |node: &Node| {
        node.job_list().iter().all(|r| r.state != JobState::Running)
            && node.lease_holders(&rx()).is_empty()
            && trial_slices(node).iter().all(|t| !t.pinned)
    };

    // Stopped mid-trial: voice no row proves, so the choose is still trying.
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    no_channel_plan(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (_e, child) = choosing(&events).await;
    until("the trial slice is pinned", Duration::from_secs(20), || {
        trial_slices(&node).iter().any(|t| t.pinned)
    })
    .await;
    assert_eq!(state(&node, &child), Some(JobState::Running));
    node.job_stop(&watch).await.unwrap();
    until(
        "the choose, its trials and its slice are let go",
        Duration::from_secs(10),
        || quiet(&node),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(quiet(&node), "{:?}", running(&node));
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    drop(events);
    drop(node);

    // A proof the watch takes only after its stop: nothing is started.
    let dir = tempfile::tempdir().unwrap();
    let settle = zeta_core::node::watch::test_hold_choices();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_dmr()).await;
    no_channel_plan(&node).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (_e, child) = choosing(&events).await;
    until("the choose has proved", Duration::from_secs(40), || {
        state(&node, &child) != Some(JobState::Running)
    })
    .await;
    node.job_stop(&watch).await.unwrap();
    settle.release();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(quiet(&node), "{:?}", running(&node));
    assert!(
        node.job_list().iter().all(|r| r.kind != "dmr_decode"),
        "{:?}",
        node.job_list()
    );
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
}

/// Under the lease setting `widen`, a signal whose rows reach past the capture's edge is
/// still tried: step 1 sets those rows aside (the capture does not hold them there) and
/// could prove nothing, and the watch's `choose` still starts on them, for its step 3 to
/// try by growing the capture (`tests/choose.rs` has that step; a file source cannot grow).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn under_widen_a_signal_at_the_capture_edge_is_still_tried() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    // A narrow voice 4 kHz inside the capture's top edge: past the half width of every
    // row it fits (8 kHz and wider).
    let audio = speech_like(48_000, 4.0);
    let offset = (RATE_HZ / 2) as f64 - 4_000.0;
    let mut iq = zeta_dsp::synth::nbfm_modulate(&audio, 48_000, RATE_HZ, 1_000.0, offset);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 25);
    let (node, _port, _answered) = choice_node(dir.path(), &iq).await;
    no_channel_plan(&node).await;
    set_trial_s(&node, 5).await;
    let r = node
        .apply(Op::ChoicePolicySet {
            policy: None,
            lease: Some(zeta_core::choice_policy::LeaseSetting::Widen),
        })
        .await;
    assert!(matches!(r, Ok(OpResult::ChoicePolicy(_))), "{r:?}");
    let watch = start_choice_watch(&node, serde_json::json!({"edge_mask": 0.0})).await;
    let events = Events::of(&node, &watch);
    let (e, _child) = choosing(&events).await;
    let rows = rows_of(&e);
    assert!(rows.iter().any(|r| r == "dmr_decode"), "{e}");
    // The choose ends with nothing proved: an unknown try naming the rows it had.
    until("an unknown", Duration::from_secs(40), || {
        !events.watch("unknown").is_empty()
    })
    .await;
    let unknown = &events.watch("unknown")[0];
    let summary = unknown["summary"].as_str().unwrap();
    assert!(summary.contains("its choose proved none of"), "{summary}");
    assert!(summary.contains("dmr_decode"), "{summary}");
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tried_signal_holds_its_slot_and_the_watch_says_so() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    no_channel_plan(&node).await;
    set_trial_s(&node, 60).await;
    let watch = start_choice_watch(&node, serde_json::json!({"max_decoders": 1})).await;
    let events = Events::of(&node, &watch);
    let (e, _child) = choosing(&events).await;
    // A second signal well clear of the first, while the only slot is held by the try.
    let other = e["signal"]["center_hz"].as_u64().unwrap() + 100_000;
    announce(&node, &watch, "new", other, 10_000);
    until("the second signal waits", Duration::from_secs(10), || {
        !events.watch("waiting").is_empty()
    })
    .await;
    let waiting = &events.watch("waiting")[0];
    let want = format!(
        "waiting at {:.4} MHz: 0 of 1 decoding, 1 choosing",
        other as f64 / 1e6
    );
    assert_eq!(waiting["summary"], want.as_str(), "{waiting}");
    until("cap counts the try", Duration::from_secs(5), || {
        cap_of(&node, &watch)
            == serde_json::json!({"max": 1, "decoding": 0, "waiting": 1, "choosing": 1})
    })
    .await;
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tried_signal_that_goes_stops_its_choose_and_is_let_go() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    let (node, port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    no_channel_plan(&node).await;
    // Long enough that the choose is still trying when its signal goes.
    set_trial_s(&node, 60).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (_e, child) = choosing(&events).await;
    until("the trial slice is pinned", Duration::from_secs(20), || {
        trial_slices(&node).iter().any(|t| t.pinned)
    })
    .await;
    port.mute();
    let ctx = |key: &str| {
        node.job_context(&watch)
            .map(|c| c["watch"][key].clone())
            .unwrap_or(Value::Null)
    };
    until(
        "the choose stops and the signal is let go",
        Duration::from_secs(30),
        || {
            state(&node, &child) != Some(JobState::Running)
                && trial_slices(&node).iter().all(|t| !t.pinned)
                && ctx("choosing") == serde_json::json!([])
                && ctx("signals") == serde_json::json!([])
        },
    )
    .await;
    // Let go, not tried and failed: no unknown counted, nothing started.
    assert!(events.watch("unknown").is_empty(), "{:#?}", events.all());
    assert!(events.watch("decoding").is_empty(), "{:#?}", events.all());
    assert_eq!(
        running(&node)
            .into_iter()
            .map(|(_, k)| k)
            .collect::<Vec<_>>(),
        ["watch"]
    );
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signal_beside_one_being_tried_starts_no_second_choose() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let _unknown = zeta_core::node::watch::test_labels_read("unknown");
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    no_channel_plan(&node).await;
    set_trial_s(&node, 60).await;
    let watch = start_choice_watch(&node, serde_json::json!({})).await;
    let events = Events::of(&node, &watch);
    let (e, child) = choosing(&events).await;
    let (center, width) = (
        e["signal"]["center_hz"].as_u64().unwrap(),
        e["signal"]["bandwidth_hz"].as_u64().unwrap(),
    );
    let (off, narrow) = (width / 3, (width / 4).max(1));
    let signals = || {
        node.job_context(&watch)
            .and_then(|c| c["watch"]["signals"].as_array().cloned())
            .unwrap_or_default()
    };
    // The tracked signal reads narrow above its first centre...
    announce(&node, &watch, "new", center + off, narrow);
    until("the track moves", Duration::from_secs(5), || {
        signals()
            .first()
            .is_some_and(|s| s["center_hz"] == center + off)
    })
    .await;
    // ...and a new one below it, clear of the track but inside the band being tried.
    announce(&node, &watch, "new", center - off, narrow);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(events.watch("choosing").len(), 1, "{:#?}", events.all());
    assert_eq!(signals().len(), 1, "{:#?}", signals());
    let ctx = node.job_context(&watch).unwrap();
    let choosing = ctx["watch"]["choosing"].as_array().unwrap();
    assert_eq!(choosing.len(), 1, "{ctx}");
    assert_eq!(choosing[0]["choose"], child.0.as_str(), "{ctx}");
    assert_eq!(state(&node, &child), Some(JobState::Running));
    stop_all(&node).await;
}

// A watch attaches riders (plan 49.3): `attach` takes `transcribe` and rows that ride with
// a demodulator, each attached where it applies; a proof of a rider of the kept job's row
// attaches it and lifts the hold, the job kept under its id; stopping the watch stops each
// attached job before its job.

/// The broadcast band the rider tests watch: the capture's centre.
const RDS_CAPTURE_HZ: u64 = 99_750_000;
/// A station's offset from [`RDS_CAPTURE_HZ`]: inside the capture, clear of its DC mask.
const RDS_OFFSET_HZ: i64 = 250_000;

/// A broadcast station with RDS (PI `pi`) `offset_hz` from the capture's centre, at the
/// watch suite's rate, `seconds` long (the station's groups repeated).
fn rds_station(pi: u16, offset_hz: i64, seconds: f32) -> Vec<Complex<f32>> {
    let one = zeta_dsp::synth::rds_station_iq(pi, "ZETA FM ", "HELLO FROM ZETASDR", RATE_HZ);
    let len = (RATE_HZ as f32 * seconds) as usize;
    let mut iq: Vec<Complex<f32>> = one
        .iter()
        .cycle()
        .take(len.max(one.len()))
        .copied()
        .collect();
    mix(&mut iq, offset_hz as f64);
    iq
}

/// Narrowband FM voice at 2500 Hz deviation `offset_hz` from the capture's centre,
/// `seconds` long.
fn voice_at(offset_hz: i64, seconds: f32) -> Vec<Complex<f32>> {
    let audio = speech_like(48_000, seconds);
    let mut iq = zeta_dsp::synth::nbfm_modulate(&audio, 48_000, RATE_HZ, 2_500.0, 0.0);
    mix(&mut iq, offset_hz as f64);
    iq
}

/// The sum of `parts` (cut to the shortest) under 25 dB of noise.
fn band_of(parts: &[Vec<Complex<f32>>], seed: u64) -> Vec<Complex<f32>> {
    let len = parts.iter().map(Vec::len).min().unwrap();
    let mut iq: Vec<Complex<f32>> = (0..len).map(|n| parts.iter().map(|p| p[n]).sum()).collect();
    zeta_dsp::synth::awgn(&mut iq, 25.0, seed);
    iq
}

/// The embedded `rds_decode` row in `dir/modes` with no quick decode: step 1 does not
/// prove it, so the watch's own `choose` must (as `tests/choose.rs` makes it).
fn rds_without_quick(dir: &Path) -> PathBuf {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let (_, rds) = zeta_core::modes::ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("rds_decode.json"))
        .unwrap();
    let mut row: Value = serde_json::from_str(rds).unwrap();
    row["identify"]
        .as_object_mut()
        .unwrap()
        .remove("quick")
        .expect("the row has a quick decode");
    std::fs::write(modes.join("rds_decode.json"), row.to_string()).unwrap();
    modes
}

/// A node over one source `rx` of `iq` centred on [`RDS_CAPTURE_HZ`], its operator rows
/// `modes`, its stages `stages` (the choice suite's when `None`: `stream_in`, a `vad` and
/// the [`Scribe`]).
async fn rds_node(
    dir: &Path,
    iq: &[Complex<f32>],
    modes: Option<&Path>,
    stages: Option<StageRegistry>,
) -> Arc<Node> {
    let meta = write(dir, "fm", iq, RDS_CAPTURE_HZ);
    let src = file_source_with("rx", &meta, false);
    let port = Muting::new(src.clone(), false);
    let ports = vec![(port as Arc<dyn Port>, src)];
    let stages = stages.unwrap_or_else(|| choice_registry(Arc::new(AtomicUsize::new(0))));
    Arc::new(node_over_with(dir, ports, modes, stages).await)
}

/// The capture of [`rds_node`]'s source.
fn rds_capture() -> Tuning {
    Tuning {
        center_hz: Hz(RDS_CAPTURE_HZ),
        bandwidth_hz: Hz(RATE_HZ as u64),
    }
}

/// The `detect` params of a choosing watch over broadcast stations, `extra` beside: a
/// detector that sees a station whole, the suite's timing.
fn rds_watch_params(extra: Value) -> Value {
    let mut p = serde_json::json!({
        "on_signal": "choose", "width_hz": [4_000, 400_000],
        "persist_ms": PERSIST_MS, "gone_ms": GONE_MS,
    });
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

/// A choosing watch over [`rds_capture`] with [`rds_watch_params`]`(extra)`.
async fn start_rds_watch(node: &Node, extra: Value) -> Result<JobId, NodeError> {
    let band = rds_capture();
    let mut g = JobKind::Watch
        .expand(
            &rx(),
            band,
            Hz(RATE_HZ as u64),
            None,
            None,
            None,
            &node.modes(),
        )
        .unwrap();
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params = rds_watch_params(extra);
    node.job_start("watch", rx(), band, g, Some(Hz(RATE_HZ as u64)), false)
        .await
}

/// The running jobs attached to `input`, by kind, sorted.
fn attached_kinds(node: &Node, input: &JobId) -> Vec<(String, JobId)> {
    let mut v: Vec<(String, JobId)> = node
        .job_list()
        .into_iter()
        .filter(|r| r.input.as_ref() == Some(input) && r.state == JobState::Running)
        .map(|r| (r.kind, r.id))
        .collect();
    v.sort();
    v
}

/// The `watch.decoding` entry of `job`.
fn decoding_of(node: &Node, watch: &JobId, job: &JobId) -> Option<Value> {
    decoding(node, watch)
        .into_iter()
        .find(|d| d["job"] == job.0.as_str())
}

/// The ids `watch.decoding` lists as attached to `job`.
fn listed_attached(node: &Node, watch: &JobId, job: &JobId) -> Vec<String> {
    decoding_of(node, watch, job)
        .and_then(|d| d["attached"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// The watch's kept jobs of `kind`, once `n` are listed in `watch.decoding`.
async fn kept_of(node: &Node, watch: &JobId, kind: &str, n: usize) -> Vec<JobId> {
    let of = || -> Vec<JobId> {
        decoding(node, watch)
            .iter()
            .filter(|d| d["mode"] == kind)
            .map(|d| JobId(d["job"].as_str().unwrap().into()))
            .collect()
    };
    until(&format!("{n} kept {kind}"), Duration::from_secs(60), || {
        of().len() >= n
    })
    .await;
    of()
}

/// The summaries of the watch's `decoding` events about `job`.
fn summaries_of(events: &Events, job: &JobId) -> Vec<String> {
    events
        .watch("decoding")
        .iter()
        .filter(|e| e["job"] == job.0.as_str())
        .filter_map(|e| e["summary"].as_str().map(String::from))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_attaches_a_proved_rider_and_lifts_the_hold() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let modes = rds_without_quick(dir.path());
    let iq = band_of(&[rds_station(0x2AB1, RDS_OFFSET_HZ, 2.0)], 31);
    let node = rds_node(dir.path(), &iq, Some(&modes), None).await;
    let watch = start_rds_watch(&node, serde_json::json!({"attach": []}))
        .await
        .unwrap();
    let events = Events::of(&node, &watch);
    let demod = decoded(&node, &events, &watch).await;
    assert_eq!(record(&node, &demod).unwrap().kind, "wfm_demod");
    let first = &events.watch("decoding")[0];
    let summary = first["summary"].as_str().unwrap();
    assert!(summary.contains("held on probation"), "{summary}");
    // The choose proves the rider: it is attached to the kept job, whose hold lifts.
    until(
        "the rider attached and the hold lifted",
        Duration::from_secs(60),
        || {
            decoding_of(&node, &watch, &demod).is_some_and(|d| d.get("held").is_none())
                && listed_attached(&node, &watch, &demod).len() == 1
        },
    )
    .await;
    let rider = JobId(listed_attached(&node, &watch, &demod)[0].clone());
    let rec = record(&node, &rider).unwrap();
    assert_eq!(rec.kind, "rds_decode");
    assert_eq!(rec.input, Some(demod.clone()));
    assert_eq!(rec.state, JobState::Running);
    let d = record(&node, &demod).unwrap();
    assert_eq!((d.state, d.held), (JobState::Running, None));
    let lifted = summaries_of(&events, &demod);
    assert!(
        lifted.iter().any(|s| s
            .contains("its choose proved rds_decode riding on it (proved at step")
            && s.contains("; rds_decode attached; the first answer stands and the hold is lifted")),
        "{lifted:#?}"
    );
    // The job was kept, never replaced: one wfm_demod, one decoder listed.
    assert!(
        lifted.iter().all(|s| !s.contains("in place of")),
        "{lifted:#?}"
    );
    let kinds: Vec<String> = node.job_list().into_iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds.iter().filter(|k| *k == "wfm_demod").count(),
        1,
        "{kinds:?}"
    );
    assert_eq!(decoding(&node, &watch).len(), 1);
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_that_names_a_rider_attaches_it_to_each_job_it_rides_with() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let modes = rds_without_quick(dir.path());
    let iq = band_of(
        &[
            rds_station(0x2AB1, RDS_OFFSET_HZ, 2.0),
            rds_station(0x2AB2, -RDS_OFFSET_HZ, 2.0),
        ],
        32,
    );
    let node = rds_node(dir.path(), &iq, Some(&modes), None).await;
    let watch = start_rds_watch(&node, serde_json::json!({"attach": ["rds_decode"]}))
        .await
        .unwrap();
    let events = Events::of(&node, &watch);
    let demods = kept_of(&node, &watch, "wfm_demod", 2).await;
    // Named, the rider is attached to each as it starts, before any proof (step 1 proves
    // nothing here); the proof that follows finds it riding and attaches no second.
    for demod in &demods {
        until("its rider", Duration::from_secs(10), || {
            listed_attached(&node, &watch, demod).len() == 1
        })
        .await;
        let kinds = attached_kinds(&node, demod);
        assert_eq!(kinds.len(), 1, "{kinds:?}");
        assert_eq!(kinds[0].0, "rds_decode");
        assert_eq!(
            listed_attached(&node, &watch, demod),
            [kinds[0].1.0.clone()]
        );
    }
    for demod in &demods {
        until("the hold lifted", Duration::from_secs(60), || {
            decoding_of(&node, &watch, demod).is_some_and(|d| d.get("held").is_none())
        })
        .await;
        assert_eq!(attached_kinds(&node, demod).len(), 1, "no second rider");
        let s = summaries_of(&events, demod);
        assert!(
            s.iter()
                .any(|s| s.contains("; rds_decode already rides on it;")),
            "{s:#?}"
        );
    }
    assert_eq!(decoding(&node, &watch).len(), 2);
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_with_transcribe_and_a_rider_attaches_both_where_they_apply() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let iq = band_of(
        &[
            rds_station(0x2AB1, RDS_OFFSET_HZ, 4.0),
            voice_at(-RDS_OFFSET_HZ, 4.0),
        ],
        33,
    );
    let node = rds_node(dir.path(), &iq, None, None).await;
    let attach = serde_json::json!({"attach": ["transcribe", "rds_decode"]});
    let watch = start_rds_watch(&node, attach).await.unwrap();
    let wfm = kept_of(&node, &watch, "wfm_demod", 1).await.remove(0);
    let fm = kept_of(&node, &watch, "fm_demod", 1).await.remove(0);
    until(
        "both attached to wfm_demod",
        Duration::from_secs(10),
        || listed_attached(&node, &watch, &wfm).len() == 2,
    )
    .await;
    let kinds: Vec<String> = attached_kinds(&node, &wfm)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(kinds, ["rds_decode", "transcribe"]);
    let listed = listed_attached(&node, &watch, &wfm);
    assert_eq!(
        record(&node, &JobId(listed[0].clone())).unwrap().kind,
        "transcribe"
    );
    assert_eq!(
        record(&node, &JobId(listed[1].clone())).unwrap().kind,
        "rds_decode"
    );
    // The rider does not ride with fm_demod: its job gets the transcriber alone.
    until("a transcriber on fm_demod", Duration::from_secs(10), || {
        listed_attached(&node, &watch, &fm).len() == 1
    })
    .await;
    let kinds: Vec<String> = attached_kinds(&node, &fm)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(kinds, ["transcribe"]);
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_refuses_an_attach_that_is_neither() {
    let _one = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
    for bad in ["fm_demod", "dmr_decode", "packets", "no_such_row"] {
        let attach = serde_json::json!({"on_signal": "choose", "attach": ["transcribe", bad]});
        match start_watch_over(&node, attach).await {
            Err(e) => assert!(
                e.to_string().ends_with(&format!(
                    ": attach[1]: {bad} is not attached by a watch (only transcribe and rows that ride with a demodulator)"
                )),
                "{e}"
            ),
            Ok(id) => panic!("started {id:?} with {bad}"),
        }
    }
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    // `transcribe` and a rider start; a graph put naming neither is refused, the watch
    // running on as it was.
    let ok = serde_json::json!({"on_signal": "choose", "attach": ["transcribe", "rds_decode"]});
    let watch = start_watch_over(&node, ok)
        .await
        .expect("transcribe and a rider");
    let mut g = record(&node, &watch).unwrap().graph;
    g.nodes
        .iter_mut()
        .find(|n| n.kind == "detect")
        .unwrap()
        .params["attach"] = serde_json::json!(["fm_demod"]);
    let e = node.job_graph_put(&watch, g).await.unwrap_err();
    assert!(
        e.to_string()
            .contains("attach[0]: fm_demod is not attached by a watch"),
        "{e}"
    );
    assert_eq!(state(&node, &watch), Some(JobState::Running));
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_the_watch_stops_every_attached_job_first() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let iq = band_of(&[rds_station(0x2AB1, RDS_OFFSET_HZ, 2.0)], 34);
    let node = rds_node(dir.path(), &iq, None, None).await;
    let watch = start_rds_watch(&node, serde_json::json!({"attach": ["transcribe"]}))
        .await
        .unwrap();
    // Step 1 proves the rider: the job starts with the transcriber and the proved rider.
    let demod = kept_of(&node, &watch, "wfm_demod", 1).await.remove(0);
    until("both attached", Duration::from_secs(10), || {
        listed_attached(&node, &watch, &demod).len() == 2
    })
    .await;
    let attached = attached_kinds(&node, &demod);
    let kinds: Vec<&str> = attached.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(kinds, ["rds_decode", "transcribe"]);
    node.job_stop(&watch).await.unwrap();
    for (_, id) in &attached {
        until("the attached job stopped", Duration::from_secs(5), || {
            state(&node, id) == Some(JobState::Stopped)
        })
        .await;
        assert!(
            node.job_outputs(id).is_empty(),
            "no stream of {id:?} is left"
        );
    }
    until("the job stopped", Duration::from_secs(5), || {
        state(&node, &demod) == Some(JobState::Stopped)
    })
    .await;
    assert!(running(&node).is_empty(), "{:?}", running(&node));
    stop_all(&node).await;
}

/// A choosing watch on a node without `stream_in` over one RDS station, its rows in
/// `modes`: the kept `wfm_demod`, once its rider has been tried, and the watch's events.
async fn a_refused_rider(dir: &Path, modes: Option<&Path>) -> (Arc<Node>, JobId, JobId, Events) {
    let iq = band_of(&[rds_station(0x2AB1, RDS_OFFSET_HZ, 2.0)], 35);
    let node = rds_node(dir, &iq, modes, Some(registry())).await;
    let watch = start_rds_watch(&node, serde_json::json!({})).await.unwrap();
    let events = Events::of(&node, &watch);
    let demod = kept_of(&node, &watch, "wfm_demod", 1).await.remove(0);
    until("the rider tried", Duration::from_secs(60), || {
        summaries_of(&events, &demod)
            .iter()
            .any(|s| s.contains("rds_decode did not attach: "))
    })
    .await;
    (node, watch, demod, events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_that_does_not_attach_at_the_start_leaves_the_job_running() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let (node, watch, demod, events) = a_refused_rider(dir.path(), None).await;
    // Step 1 proved the rider: the job starts unheld, the refusal noted, nothing riding.
    let s = summaries_of(&events, &demod);
    assert!(
        s[0].contains("(capture, choice: proved at step 1); rds_decode did not attach: "),
        "{s:#?}"
    );
    assert!(s[0].contains("stream_in"), "{s:#?}");
    assert_running_unheld(&node, &watch, &demod).await;
    stop_all(&node).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_that_does_not_attach_at_its_proof_still_lifts_the_hold() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    let dir = tempfile::tempdir().unwrap();
    let modes = rds_without_quick(dir.path());
    let (node, watch, demod, events) = a_refused_rider(dir.path(), Some(&modes)).await;
    let s = summaries_of(&events, &demod);
    assert!(s[0].contains("held on probation"), "{s:#?}");
    let lifted = s.iter().find(|s| s.contains("did not attach")).unwrap();
    assert!(
        lifted.contains("its choose proved rds_decode riding on it"),
        "{lifted}"
    );
    assert!(
        lifted.ends_with("the first answer stands and the hold is lifted"),
        "{lifted}"
    );
    assert_running_unheld(&node, &watch, &demod).await;
    stop_all(&node).await;
}

/// `demod` runs on unheld, kept by `watch` with nothing attached, and stays so.
async fn assert_running_unheld(node: &Node, watch: &JobId, demod: &JobId) {
    until("unheld", Duration::from_secs(5), || {
        decoding_of(node, watch, demod).is_some_and(|d| d.get("held").is_none())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let rec = record(node, demod).unwrap();
    assert_eq!((rec.state, rec.held), (JobState::Running, None));
    assert!(attached_kinds(node, demod).is_empty());
    assert!(listed_attached(node, watch, demod).is_empty());
}

// Spec 49.2 on a watch: an `unknown` or `am` read on an FM channel plan's channel answers
// `fm_demod`, held while a decoder could still prove otherwise (for `unknown`, the rows
// its width fits; none serves `am` on the channel), and an `unknown` there is no longer
// tried with nothing kept (no `choosing`).

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_and_am_on_a_plan_channel_start_fm_demod() {
    let _one = SERIAL.lock().await;
    zeta_core::node::watch::test_timing(0, 0);
    for label in ["unknown", "am"] {
        let _label = zeta_core::node::watch::test_labels_read(label);
        let dir = tempfile::tempdir().unwrap();
        let (node, _port, _answered) = choice_node(dir.path(), &cb_voice()).await;
        assert!(zeta_core::plans::plan_channel_at(cb_ch1_hz(), &node.region()).is_some());
        let watch = start_choice_watch(&node, serde_json::json!({})).await;
        let events = Events::of(&node, &watch);
        let job = decoded(&node, &events, &watch).await;
        let d = &events.watch("decoding")[0];
        assert_eq!(d["mode"], "fm_demod", "{label}: {d}");
        let summary = d["summary"].as_str().unwrap();
        let listed = decoding_of(&node, &watch, &job).unwrap();
        assert!(
            summary.contains("(capture, choice: best_guess at step 1)"),
            "{label}: {summary}"
        );
        if label == "unknown" {
            // The rows its width fits could still prove it: held while its choose tries.
            assert!(
                summary.contains("; held on probation while its choose tries dmr_decode"),
                "{summary}"
            );
            assert_eq!(listed["held"], true, "{listed}");
            assert!(listed["choose"].is_string(), "{listed}");
        } else {
            // No decoder row serves `am` here: nothing could prove otherwise.
            assert!(!summary.contains("held on"), "{summary}");
            assert!(listed.get("held").is_none(), "{listed}");
        }
        assert!(
            events.watch("choosing").is_empty(),
            "{label}: {:#?}",
            events.all()
        );
        assert!(
            events.watch("unknown").is_empty(),
            "{label}: {:#?}",
            events.all()
        );
        stop_all(&node).await;
    }
}
