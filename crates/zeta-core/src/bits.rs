//! `bits_start`'s plan and chain: from a capture set's feature record to
//! `capture_in → resample → <demod> → clock_recover → slicer → bit_view`, or, for a
//! signal off the capture's centre, `capture_in → channel [→ resample] → <demod> → ...`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bursts::CaptureRecord;
use crate::classify::FeatureRecord;
use crate::graph::{Edge, Graph, GraphId, Node as GraphNode, NodeId};
use crate::types::{Baud, Hz, SourceId, StreamKind};

/// Samples per symbol the chain runs at (the resampler's target).
pub const SAMPLES_PER_SYMBOL: u64 = 8;

/// Fewest samples per symbol the capture must hold for the chain to start.
pub const MIN_SAMPLES_PER_SYMBOL: u64 = 4;

/// How far the chain rate may stray from `SAMPLES_PER_SYMBOL × baud`, as a fraction,
/// for a ratio to the capture rate the resampler serves exactly.
pub const CHAIN_RATE_TOLERANCE: f64 = 0.0625;

/// The largest reduced `max(L, M)` the resampler takes without snapping: a copy of
/// `zeta_dsp::resample::SNAP_FACTOR`, which `zeta-core` cannot reach.
pub const CHAIN_RATE_FACTOR_MAX: u64 = 2048;

/// The carrier offset, Hz either side, the PSK chain's rate leaves room for: the
/// demodulator's coarse estimate raises the signal to the `order`th power, so the
/// rate must hold `2 × order × PSK_OFFSET_RANGE_HZ`.
pub const PSK_OFFSET_RANGE_HZ: u64 = 2000;

/// `psk_demod`'s grid: its input rate is a whole multiple of this many samples per
/// symbol (`zeta_dsp::psk::OUT_SAMPLES_PER_SYMBOL`).
const PSK_GRID_SAMPLES_PER_SYMBOL: u64 = 4;

/// How many steps of the PSK grid the chain rate search tries above the least rate.
const PSK_RATE_SEARCH_STEPS: u64 = 64;

/// The resampler's passband edge as a fraction of its output rate (the chain rate): a
/// copy of `zeta_dsp::resample::CUTOFF`, which `zeta-core` cannot reach. A signal whose
/// measured band reaches past it from the capture's centre (`|shift| + bandwidth / 2`)
/// is cut by the resampler, so the chain shifts to the measured centre first.
pub const RESAMPLE_PASSBAND_FRACTION: f64 = 0.45;

/// The layer-1 label of a capture with nothing in it: its measured centre is noise's,
/// so the chain does not shift to it.
const NOISE_LABEL: &str = "noise";

/// The shifted chain's channel band as a multiple of the measured bandwidth.
pub const CHANNEL_BAND_FACTOR: f64 = 1.25;

/// The narrowest shifted channel band, in symbols per second of the chain's baud: the
/// keying's main lobe and its first sidelobes.
pub const CHANNEL_MIN_BAND_SYMBOLS: u64 = 4;

/// The pause `capture_in` takes after each pass of the set, ms.
pub const LOOP_PAUSE_MS: u64 = 500;

/// The demodulator the chain runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Modulation {
    Fsk,
    Psk,
    Ook,
}

impl Modulation {
    pub fn name(self) -> &'static str {
        match self {
            Modulation::Fsk => "fsk",
            Modulation::Psk => "psk",
            Modulation::Ook => "ook",
        }
    }

    /// The orders the demodulator takes.
    pub fn orders(self) -> &'static [u8] {
        match self {
            Modulation::Fsk => &[2, 4],
            Modulation::Psk => &[2, 4, 8],
            Modulation::Ook => &[2],
        }
    }

    /// The modulation a layer-1 label names: `fsk` and `fm` (FSK heard through a
    /// discriminator) are FSK.
    pub(crate) fn from_label(label: &str) -> Option<Modulation> {
        match label {
            "fsk" | "fm" => Some(Modulation::Fsk),
            "psk" => Some(Modulation::Psk),
            "ook" => Some(Modulation::Ook),
            _ => None,
        }
    }
}

/// What `bits_start` runs: the job's `context.bits`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BitsPlan {
    /// The set's capture ids, in time order.
    pub captures: Vec<String>,
    pub source: SourceId,
    /// The centre the chain runs on: the capture's, or the measured centre when the
    /// measured band, seen from the capture's centre, reaches past the resampler's
    /// passband ([`RESAMPLE_PASSBAND_FRACTION`] of the chain rate).
    pub center_hz: Hz,
    /// `center_hz` minus the capture's centre: 0 when the chain does not shift.
    pub shift_hz: i64,
    /// The band: the capture's, or when shifting the `channel` stage's band (the
    /// measured bandwidth × [`CHANNEL_BAND_FACTOR`], at least
    /// [`CHANNEL_MIN_BAND_SYMBOLS`] × the baud, and at most what fits inside the capture
    /// about the measured centre: the capture's span less twice the shift; the plan is
    /// refused when that is under the floor).
    pub bandwidth_hz: Hz,
    /// When shifting, the band the channel would take uncut (the measured bandwidth ×
    /// [`CHANNEL_BAND_FACTOR`], at least the floor); `None` when the chain does not shift.
    pub padded_bandwidth_hz: Option<Hz>,
    /// Whether that band was cut to what the capture holds about the measured centre
    /// (`bandwidth_hz` then under `padded_bandwidth_hz`).
    pub clamped: bool,
    pub capture_rate_hz: Hz,
    /// The `channel` stage's output rate when the chain shifts (the capture rate over
    /// the largest whole divisor that keeps it at least the chain rate the capture rate
    /// would take and the band), `None` when it does not.
    pub channel_rate_hz: Option<Hz>,
    pub modulation: Modulation,
    pub symbol_rate_baud: Baud,
    pub order: u8,
    /// The feature record's measured tone spacing, handed to `fsk_demod`; `None` when
    /// the record has none (the demodulator then tracks the tones itself) or the chain
    /// is not FSK.
    pub tone_spacing_hz: Option<Hz>,
    /// The rate the demodulator runs at: the capture (or the channel's output, when
    /// shifting) is resampled to it.
    pub rate_hz: Hz,
}

/// The largest whole divisor `d` of `rate_hz` with `rate_hz / d` at least `least_hz`:
/// the output rate a `channel` stage can decimate `rate_hz` to; `rate_hz` itself when
/// none is smaller.
fn channel_out_rate(rate_hz: u64, least_hz: u64) -> u64 {
    let most = rate_hz / least_hz.max(1);
    (1..=most.max(1))
        .rev()
        .find(|d| rate_hz.is_multiple_of(*d))
        .map_or(rate_hz, |d| rate_hz / d)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// `max(L, M)` of `rate / capture_rate` reduced.
fn factor(rate: u64, capture_rate: u64) -> u64 {
    let g = gcd(rate, capture_rate).max(1);
    (rate / g).max(capture_rate / g)
}

/// The rate the chain resamples a `capture_rate_hz` capture to. FSK and OOK: the rate
/// strictly within `SAMPLES_PER_SYMBOL × baud × (1 ± CHAIN_RATE_TOLERANCE)` whose ratio
/// to the capture rate reduces to the smallest `max(L, M)` (at most
/// [`CHAIN_RATE_FACTOR_MAX`]), ties to the nearest to `SAMPLES_PER_SYMBOL × baud`;
/// that rate itself when none reduces that far. PSK: the smallest multiple of
/// `psk_demod`'s grid (`4 × baud`) at least `max(SAMPLES_PER_SYMBOL × baud, 2 × order ×`
/// [`PSK_OFFSET_RANGE_HZ`]`)` whose ratio reduces to at most [`CHAIN_RATE_FACTOR_MAX`],
/// stepping up the grid; the least such multiple when none does within the search.
pub fn chain_rate_hz(
    capture_rate_hz: u64,
    symbol_rate_baud: u32,
    modulation: Modulation,
    order: u8,
) -> u64 {
    let baud = symbol_rate_baud as u64;
    let target = SAMPLES_PER_SYMBOL * baud;
    if capture_rate_hz == 0 || baud == 0 {
        return target;
    }
    if modulation == Modulation::Psk {
        let grid = PSK_GRID_SAMPLES_PER_SYMBOL * baud;
        let least = target.max(2 * order as u64 * PSK_OFFSET_RANGE_HZ);
        let first = least.div_ceil(grid);
        return (first..first + PSK_RATE_SEARCH_STEPS)
            .map(|k| k * grid)
            .find(|&r| factor(r, capture_rate_hz) <= CHAIN_RATE_FACTOR_MAX)
            .unwrap_or(first * grid);
    }
    let span = target as f64 * CHAIN_RATE_TOLERANCE;
    let (lo, hi) = (target as f64 - span, target as f64 + span);
    // Every rate whose reduced ratio has a denominator M <= the limit is
    // `capture_rate × L / M`: walk M, then the L that land strictly inside the window.
    let mut best: Option<(u64, u64, u64)> = None;
    for m in 1..=CHAIN_RATE_FACTOR_MAX {
        let l_lo = (lo * m as f64 / capture_rate_hz as f64).floor() as u64;
        let l_hi = (hi * m as f64 / capture_rate_hz as f64).ceil() as u64;
        for l in l_lo.max(1)..=l_hi {
            let num = capture_rate_hz * l;
            if !num.is_multiple_of(m) {
                continue;
            }
            let r = num / m;
            if !(lo < r as f64 && (r as f64) < hi) {
                continue;
            }
            let f = factor(r, capture_rate_hz);
            if f > CHAIN_RATE_FACTOR_MAX {
                continue;
            }
            let key = (f, r.abs_diff(target), r);
            if best.is_none_or(|b| key < b) {
                best = Some(key);
            }
        }
    }
    best.map_or(target, |(_, _, r)| r)
}

/// The chain `bits_start` runs over `set` (the named capture's set, in time order),
/// each `None` taken from `features` (the named capture's record) or, for the
/// modulation, the layer-1 `label`.
pub fn bits_plan(
    set: &[CaptureRecord],
    features: &FeatureRecord,
    label: Option<&str>,
    modulation: Option<Modulation>,
    symbol_rate_baud: Option<Baud>,
    order: Option<u8>,
) -> Result<BitsPlan, String> {
    let first = set.first().ok_or("no captures in the set")?;
    for r in &set[1..] {
        if r.sample_rate_hz != first.sample_rate_hz {
            return Err(format!(
                "capture {}: {} Hz differs from {}'s {} Hz",
                r.id, r.sample_rate_hz.0, first.id, first.sample_rate_hz.0
            ));
        }
        if r.center_hz != first.center_hz {
            return Err(format!(
                "capture {}: {} Hz differs from {}'s {} Hz",
                r.id, r.center_hz.0, first.id, first.center_hz.0
            ));
        }
    }
    let rate = symbol_rate_baud
        .or(features.symbol_rate_baud)
        .ok_or("no symbol rate measured; give symbol_rate_baud")?;
    if rate.0 == 0 {
        return Err("symbol_rate_baud: at least 1".into());
    }
    let modulation = match modulation {
        Some(m) => m,
        None => label.and_then(Modulation::from_label).ok_or_else(|| {
            format!(
                "no modulation measured (label {}); give modulation",
                label.unwrap_or("none")
            )
        })?,
    };
    let orders = modulation.orders();
    let order = match order {
        Some(n) if orders.contains(&n) => n,
        Some(n) => {
            let names: Vec<String> = orders.iter().map(u8::to_string).collect();
            let list = match names.split_last() {
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
                None => String::new(),
            };
            return Err(format!(
                "order: {n} is not {list} for {}",
                modulation.name()
            ));
        }
        None => features
            .order
            .filter(|n| modulation != Modulation::Ook && orders.contains(n))
            .unwrap_or(2),
    };
    let capture_rate = first.sample_rate_hz.0;
    let need = MIN_SAMPLES_PER_SYMBOL * rate.0 as u64;
    if need > capture_rate {
        return Err(format!(
            "symbol_rate_baud {} needs {need} Hz; the capture holds {capture_rate} Hz",
            rate.0
        ));
    }
    let chain_rate = chain_rate_hz(capture_rate, rate.0, modulation, order);
    let shift_hz = features.center_hz.0 as i64 - first.center_hz.0 as i64;
    // Centring helps only a signal off the centre; a noise label measured no signal.
    let reach = shift_hz.unsigned_abs() as f64 + features.bandwidth_hz.0 as f64 / 2.0;
    let shifts = shift_hz != 0
        && label != Some(NOISE_LABEL)
        && reach > RESAMPLE_PASSBAND_FRACTION * chain_rate as f64;
    let (center_hz, shift_hz, bandwidth_hz, padded_bandwidth_hz, channel_rate_hz, rate_hz) =
        if shifts {
            let floor = CHANNEL_MIN_BAND_SYMBOLS * rate.0 as u64;
            let padded =
                ((features.bandwidth_hz.0 as f64 * CHANNEL_BAND_FACTOR).ceil() as u64).max(floor);
            let (lo, hi) = (
                first.center_hz.0 as i128 - capture_rate as i128 / 2,
                first.center_hz.0 as i128 + capture_rate as i128 / 2,
            );
            // The widest band about the measured centre inside the capture: twice the
            // distance to its nearer edge (the capture less twice the shift).
            let c = features.center_hz.0 as i128;
            let room = (2 * (c - lo).min(hi - c)).max(0) as u64;
            if room < floor {
                return Err(format!(
                    "the measured centre {} Hz leaves {room} Hz of the capture {lo}..={hi} Hz about it, under the {floor} Hz the chain needs ({CHANNEL_MIN_BAND_SYMBOLS} x {} Bd)",
                    features.center_hz.0, rate.0
                ));
            }
            // A weak signal's measured band reaches into the noise, past the capture: the
            // channel takes what fits.
            let band = padded.min(room);
            let out = channel_out_rate(capture_rate, chain_rate.max(band));
            (
                features.center_hz,
                shift_hz,
                Hz(band),
                Some(Hz(padded)),
                Some(Hz(out)),
                chain_rate_hz(out, rate.0, modulation, order),
            )
        } else {
            (
                first.center_hz,
                0,
                first.bandwidth_hz,
                None,
                None,
                chain_rate,
            )
        };
    Ok(BitsPlan {
        captures: set.iter().map(|r| r.id.clone()).collect(),
        source: first.source.clone(),
        center_hz,
        shift_hz,
        bandwidth_hz,
        clamped: padded_bandwidth_hz.is_some_and(|p| p.0 > bandwidth_hz.0),
        padded_bandwidth_hz,
        capture_rate_hz: first.sample_rate_hz,
        channel_rate_hz,
        modulation,
        symbol_rate_baud: rate,
        order,
        tone_spacing_hz: features
            .tone_spacing_hz
            .filter(|s| modulation == Modulation::Fsk && s.0 > 0),
        rate_hz: Hz(rate_hz),
    })
}

/// The plan's graph: `capture_in` (looping, paced, [`LOOP_PAUSE_MS`] between passes) →
/// `resample` (or, when the plan shifts, `channel` at its centre, band and
/// `channel_rate_hz`, then `resample` unless that is already the chain rate) → `demod` (`fsk_demod` given the plan's `tone_spacing_hz`, `null` when it
/// has none) → `clock` → `slicer` → `bit_view`.
/// The three decision nodes of a chain, as `(id, kind, params)`: the demodulator
/// (`demod`: `fsk_demod`, `psk_demod` or `ook_demod`), `clock_recover` (`clock`) and the
/// slicer (`slicer`), for `modulation` at `symbol_rate_baud` and `order` (FSK's
/// `tone_spacing_hz`, `None` for the demodulator's own estimate). `bits_graph` and a
/// frame row's expansion both build their chain from these.
pub fn decision_nodes(
    modulation: Modulation,
    symbol_rate_baud: u32,
    order: u8,
    tone_spacing_hz: Option<u64>,
) -> [(&'static str, &'static str, serde_json::Value); 3] {
    use serde_json::{Value, json};
    let baud = symbol_rate_baud;
    let demod = match modulation {
        Modulation::Fsk => (
            "fsk_demod",
            json!({
                "symbol_rate_baud": baud,
                "order": order,
                "tone_spacing_hz": tone_spacing_hz,
            }),
        ),
        Modulation::Psk => (
            "psk_demod",
            json!({"symbol_rate_baud": baud, "order": order}),
        ),
        Modulation::Ook => ("ook_demod", json!({"symbol_rate_baud": baud})),
    };
    // The default Mueller and Müller detector mistimes 4-level input, and on OOK it
    // reads no timing across a keyed plateau (both strobes on the same level): early-late
    // takes the slope at the on/off edges.
    let algorithm = match (modulation, order) {
        (Modulation::Fsk, 4) | (Modulation::Ook, _) => json!("early_late"),
        _ => Value::Null,
    };
    let (levels, constellation) = match modulation {
        Modulation::Fsk => (order, Value::Null),
        Modulation::Psk => (
            2,
            json!(match order {
                2 => "bpsk",
                4 => "qpsk",
                _ => "8psk",
            }),
        ),
        Modulation::Ook => (2, Value::Null),
    };
    [
        ("demod", demod.0, demod.1),
        (
            "clock",
            "clock_recover",
            json!({"symbol_rate_baud": baud, "algorithm": algorithm}),
        ),
        (
            "slicer",
            crate::ops::SLICER_STAGE,
            json!({"levels": levels, "constellation": constellation}),
        ),
    ]
}

pub fn bits_graph(plan: &BitsPlan) -> Graph {
    use serde_json::{Value, json};
    let mut nodes: Vec<(&str, &str, Value, StreamKind)> = vec![(
        "capture_in",
        crate::ops::CAPTURE_IN_STAGE,
        json!({
            "captures": plan.captures,
            "loop": true,
            "realtime": true,
            "loop_pause_ms": LOOP_PAUSE_MS,
        }),
        StreamKind::Iq,
    )];
    if let Some(out) = plan.channel_rate_hz {
        nodes.push((
            "channel",
            "channel",
            json!({
                "center_hz": plan.center_hz.0,
                "bandwidth_hz": plan.bandwidth_hz.0,
                "out_rate_hz": out.0,
            }),
            StreamKind::Iq,
        ));
    }
    if plan.channel_rate_hz != Some(plan.rate_hz) {
        nodes.push((
            "resample",
            "resample",
            json!({"out_rate_hz": plan.rate_hz.0}),
            StreamKind::Iq,
        ));
    }
    let decision = decision_nodes(
        plan.modulation,
        plan.symbol_rate_baud.0,
        plan.order,
        plan.tone_spacing_hz.map(|s| s.0),
    );
    let leaving = [StreamKind::Audio, StreamKind::Audio, StreamKind::Event];
    nodes.extend(
        decision
            .into_iter()
            .zip(leaving)
            .map(|((id, kind, params), k)| (id, kind, params, k)),
    );
    nodes.push(("bit_view", "bit_view", json!({}), StreamKind::Event));
    let edges = nodes
        .windows(2)
        .map(|w| Edge {
            from: NodeId(w[0].0.into()),
            to: NodeId(w[1].0.into()),
            kind: w[0].3,
        })
        .collect();
    Graph {
        id: GraphId::new(),
        nodes: nodes
            .into_iter()
            .map(|(id, kind, params, _)| GraphNode {
                id: NodeId(id.into()),
                kind: kind.into(),
                params,
            })
            .collect(),
        edges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::JobId;

    fn features(rate: Option<u32>, order: Option<u8>) -> FeatureRecord {
        FeatureRecord {
            bandwidth_hz: Hz(12_000),
            center_hz: Hz(433_920_000),
            symbol_rate_baud: rate.map(Baud),
            snr_db: 20.0,
            burst: true,
            duty: Some(0.5),
            bursts: Some(2),
            burst_ms: Some(50.0),
            period_ms: Some(100.0),
            order,
            tone_spacing_hz: Some(Hz(4800)),
            symbol_rate_line: None,
            power99_hz: None,
            audio_rms_hz: None,
            ssb: None,
        }
    }

    fn record(id: &str, rate: u64, start_ns: u64) -> CaptureRecord {
        CaptureRecord {
            id: id.into(),
            meta_path: format!("/tmp/{id}.sigmf-meta").into(),
            data_path: format!("/tmp/{id}.sigmf-data").into(),
            source: SourceId("rx".into()),
            set: JobId("set".into()),
            center_hz: Hz(433_920_000),
            bandwidth_hz: Hz(20_000),
            sample_rate_hz: Hz(rate),
            start_ns,
            end_ns: start_ns + 200_000_000,
            bytes: 0,
            features: serde_json::json!({}),
            signal: None,
            job: JobId("cap".into()),
            watch: None,
            allocations: serde_json::json!([]),
            pinned: false,
            written_ns: 0,
            trial: false,
            trial_pin: true,
            training: None,
            store: crate::bursts::CaptureStore::State,
        }
    }

    fn reduced(rate: u64, capture: u64) -> u64 {
        factor(rate, capture)
    }

    #[test]
    fn chain_rate_is_eight_samples_per_symbol_when_exact() {
        assert_eq!(chain_rate_hz(48_000, 4800, Modulation::Fsk, 2), 38_400);
    }

    #[test]
    fn chain_rate_picks_a_rate_the_resampler_serves() {
        let r = chain_rate_hz(48_000, 4789, Modulation::Fsk, 2);
        let target = 8.0 * 4789.0;
        assert!(
            (r as f64 - target).abs() < target * CHAIN_RATE_TOLERANCE,
            "{r}"
        );
        assert!(reduced(r, 48_000) <= CHAIN_RATE_FACTOR_MAX, "{r}");
    }

    #[test]
    fn chain_rate_for_psk_lands_on_the_demodulators_grid() {
        let r = chain_rate_hz(48_000, 4800, Modulation::Psk, 2);
        assert_eq!(r % 19_200, 0, "{r}");
        assert!(r >= 38_400, "{r}");
        assert!(reduced(r, 48_000) <= CHAIN_RATE_FACTOR_MAX, "{r}");
        let r = chain_rate_hz(48_000, 1200, Modulation::Psk, 4);
        assert_eq!(r % 4_800, 0, "{r}");
        assert!(r >= 16_000, "{r}");
        assert!(reduced(r, 48_000) <= CHAIN_RATE_FACTOR_MAX, "{r}");
    }

    #[test]
    fn the_plan_fills_nulls_from_the_features_and_builds_the_chain() {
        let set = [record("01A", 48_000, 1), record("01B", 48_000, 2)];
        let plan = bits_plan(
            &set,
            &features(Some(4800), Some(2)),
            Some("fsk"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.modulation, Modulation::Fsk);
        assert_eq!(plan.symbol_rate_baud, Baud(4800));
        assert_eq!(plan.order, 2);
        assert_eq!(plan.rate_hz, Hz(38_400));
        assert_eq!(plan.captures, ["01A", "01B"]);
        let g = bits_graph(&plan);
        let ids: Vec<&str> = g.nodes.iter().map(|n| n.id.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "capture_in",
                "resample",
                "demod",
                "clock",
                "slicer",
                "bit_view"
            ]
        );
        let slicer = &g.nodes[4];
        assert_eq!(slicer.params["levels"], 2);
        assert!(slicer.params["constellation"].is_null());
        assert_eq!(
            g.nodes[0].params["captures"],
            serde_json::json!(["01A", "01B"])
        );
        assert_eq!(g.nodes[0].params["loop"], true);
        assert_eq!(g.nodes[0].params["realtime"], true);
        assert_eq!(g.nodes[0].params["loop_pause_ms"], LOOP_PAUSE_MS);
        assert_eq!(g.nodes[1].params["out_rate_hz"], 38_400);
        assert_eq!(g.nodes[2].kind, "fsk_demod");
        assert!(g.nodes[3].params["algorithm"].is_null());
        let kinds: Vec<StreamKind> = g.edges.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                StreamKind::Iq,
                StreamKind::Iq,
                StreamKind::Audio,
                StreamKind::Audio,
                StreamKind::Event
            ]
        );
    }

    /// The wide capture's offset: the operator's remote 482 kHz above a 433.4 MHz
    /// capture centre.
    const OFF_HZ: u64 = 482_000;
    const WIDE_RATE: u64 = 2_048_000;

    #[test]
    fn an_off_centre_signal_gets_a_channel_at_its_measured_centre() {
        let mut wide = record("01W", WIDE_RATE, 1);
        wide.center_hz = Hz(433_400_000);
        let mut f = features(Some(3200), None);
        f.center_hz = Hz(433_400_000 + OFF_HZ);
        f.bandwidth_hz = Hz(30_000);
        let plan = bits_plan(&[wide.clone()], &f, None, Some(Modulation::Ook), None, None).unwrap();
        assert_eq!(plan.center_hz, Hz(433_882_000));
        assert_eq!(plan.shift_hz, OFF_HZ as i64);
        assert_eq!(plan.bandwidth_hz, Hz(37_500));
        assert_eq!(plan.padded_bandwidth_hz, Some(Hz(37_500)));
        assert!(!plan.clamped);
        // 2 048 000 / 50: the largest whole divisor keeping the 37 500 Hz band, then
        // resampled to the chain rate the channel's output takes (3/5 of it: 7.68 samples
        // per symbol).
        assert_eq!(plan.channel_rate_hz, Some(Hz(40_960)));
        let chain = chain_rate_hz(40_960, 3200, Modulation::Ook, 2);
        assert_eq!(chain, 24_576);
        assert_eq!(plan.rate_hz, Hz(chain));
        let g = bits_graph(&plan);
        let ids: Vec<&str> = g.nodes.iter().map(|n| n.id.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "capture_in",
                "channel",
                "resample",
                "demod",
                "clock",
                "slicer",
                "bit_view"
            ]
        );
        let ch = &g.nodes[1];
        assert_eq!(ch.kind, "channel");
        assert_eq!(ch.params["center_hz"], 433_882_000u64);
        assert_eq!(ch.params["bandwidth_hz"], 37_500);
        assert_eq!(ch.params["out_rate_hz"], 40_960);
        assert_eq!(g.nodes[2].params["out_rate_hz"], chain);
        assert!(g.edges[..3].iter().all(|e| e.kind == StreamKind::Iq));
        // A narrower signal: 2 048 000 / 80 is the chain rate itself, so no resample.
        let mut narrow = f.clone();
        narrow.bandwidth_hz = Hz(12_000);
        let plan = bits_plan(
            &[wide.clone()],
            &narrow,
            None,
            Some(Modulation::Ook),
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.bandwidth_hz, Hz(15_000));
        assert_eq!(plan.channel_rate_hz, Some(Hz(25_600)));
        assert_eq!(plan.rate_hz, Hz(25_600));
        let ids: Vec<String> = bits_graph(&plan)
            .nodes
            .iter()
            .map(|n| n.id.0.clone())
            .collect();
        assert_eq!(ids[1..3], ["channel", "demod"]);
        // The OOK clock is early-late.
        assert_eq!(g.nodes[4].params["algorithm"], "early_late");
        // Inside the resampler's passband (0.45 × 25 600 = 11 520 Hz from the centre):
        // 8000 Hz off with a 2000 Hz band reaches 9000 Hz, so no channel and the band the
        // capture's.
        let mut near = f.clone();
        near.center_hz = Hz(433_400_000 + 8_000);
        near.bandwidth_hz = Hz(2_000);
        let plan = bits_plan(
            &[wide.clone()],
            &near,
            None,
            Some(Modulation::Ook),
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.center_hz, Hz(433_400_000));
        assert_eq!(plan.shift_hz, 0);
        assert_eq!(plan.channel_rate_hz, None);
        assert_eq!(plan.padded_bandwidth_hz, None);
        assert!(!plan.clamped);
        assert_eq!(plan.bandwidth_hz, wide.bandwidth_hz);
        let g = bits_graph(&plan);
        assert!(g.nodes.iter().all(|n| n.kind != "channel"));
        assert_eq!(g.nodes[1].kind, "resample");
        // 6000 Hz off with a 12 000 Hz band reaches 12 000 Hz: past the edge, shifted.
        near.center_hz = Hz(433_400_000 + 6_000);
        near.bandwidth_hz = Hz(12_000);
        let plan = bits_plan(
            &[wide.clone()],
            &near,
            None,
            Some(Modulation::Ook),
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.shift_hz, 6_000);
        assert!(plan.channel_rate_hz.is_some());
        // A capture layer 1 labels noise is not shifted, however far its centre.
        let plan = bits_plan(
            &[wide.clone()],
            &f,
            Some("noise"),
            Some(Modulation::Ook),
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.shift_hz, 0);
        assert_eq!(plan.channel_rate_hz, None);
        assert!(bits_graph(&plan).nodes.iter().all(|n| n.kind != "channel"));
        // A measured centre whose capture holds under the 4 x baud floor about it is
        // refused: 4000 Hz to the capture's edge is 8000 Hz, under 12 800.
        f.center_hz = Hz(433_400_000 + 1_020_000);
        let e = bits_plan(&[wide], &f, None, Some(Modulation::Ook), None, None).unwrap_err();
        assert_eq!(
            e,
            "the measured centre 434420000 Hz leaves 8000 Hz of the capture 432376000..=434424000 Hz about it, under the 12800 Hz the chain needs (4 x 3200 Bd)"
        );
    }

    /// The HackRF window of a weak remote (`ook-remote-hackrf-sparse-3`, 62 500 Hz at
    /// 433 882 000 Hz) measured 56 580 Hz about 433 883 709 Hz, mostly noise: padded it
    /// is 70 725 Hz, wider than the capture. The channel takes what fits about the
    /// measured centre, the capture less twice the shift, not a refusal.
    #[test]
    fn a_measured_band_past_the_capture_is_clamped_to_what_fits() {
        let mut capture = record("01S", 62_500, 1);
        capture.center_hz = Hz(433_882_000);
        capture.bandwidth_hz = Hz(60_000);
        let mut f = features(Some(3200), None);
        f.center_hz = Hz(433_883_709);
        f.bandwidth_hz = Hz(56_580);
        let plan = bits_plan(&[capture.clone()], &f, Some("ook"), None, None, None).unwrap();
        assert_eq!(plan.shift_hz, 1_709);
        assert_eq!(plan.bandwidth_hz, Hz(62_500 - 2 * 1_709));
        // The context records the cut: the padded width it wanted, and that it was cut.
        assert_eq!(plan.padded_bandwidth_hz, Some(Hz(70_725)));
        assert!(plan.clamped);
        let ctx = serde_json::to_value(&plan).unwrap();
        assert_eq!(ctx["padded_bandwidth_hz"], 70_725);
        assert_eq!(ctx["clamped"], true);
        let g = bits_graph(&plan);
        let ch = g
            .nodes
            .iter()
            .find(|n| n.kind == "channel")
            .expect("a channel");
        assert_eq!(ch.params["bandwidth_hz"], 62_500 - 2 * 1_709);
        // An odd room is kept whole: 1 Hz more shift, 2 Hz less band.
        f.center_hz = Hz(433_883_710);
        let plan = bits_plan(&[capture], &f, Some("ook"), None, None, None).unwrap();
        assert_eq!(plan.bandwidth_hz, Hz(62_500 - 2 * 1_710));
    }

    #[test]
    fn the_fsk_demod_takes_the_measured_tone_spacing() {
        let set = [record("01A", 48_000, 1)];
        let mut f = features(Some(4800), Some(2));
        let plan = bits_plan(&set, &f, Some("fsk"), None, None, None).unwrap();
        assert_eq!(plan.tone_spacing_hz, Some(Hz(4800)));
        assert_eq!(bits_graph(&plan).nodes[2].params["tone_spacing_hz"], 4800);
        f.tone_spacing_hz = None;
        let plan = bits_plan(&set, &f, Some("fsk"), None, None, None).unwrap();
        assert!(bits_graph(&plan).nodes[2].params["tone_spacing_hz"].is_null());
        // Only FSK takes it.
        f.tone_spacing_hz = Some(Hz(4800));
        let plan = bits_plan(&set, &f, None, Some(Modulation::Ook), None, None).unwrap();
        assert_eq!(plan.tone_spacing_hz, None);
    }

    #[test]
    fn a_symbol_rate_of_zero_is_refused() {
        let set = [record("01A", 48_000, 1)];
        let given = bits_plan(
            &set,
            &features(Some(4800), None),
            Some("fsk"),
            None,
            Some(Baud(0)),
            None,
        );
        assert_eq!(given.unwrap_err(), "symbol_rate_baud: at least 1");
        let recorded = bits_plan(
            &set,
            &features(Some(0), None),
            Some("fsk"),
            None,
            None,
            None,
        );
        assert_eq!(recorded.unwrap_err(), "symbol_rate_baud: at least 1");
    }

    #[test]
    fn the_plan_builds_the_psk_and_4fsk_chains() {
        let set = [record("01A", 48_000, 1)];
        let plan = bits_plan(
            &set,
            &features(Some(2400), None),
            None,
            Some(Modulation::Psk),
            None,
            Some(4),
        )
        .unwrap();
        let g = bits_graph(&plan);
        assert_eq!(g.nodes[2].kind, "psk_demod");
        assert_eq!(g.nodes[4].params["levels"], 2);
        assert_eq!(g.nodes[4].params["constellation"], "qpsk");
        let plan = bits_plan(
            &set,
            &features(Some(2400), Some(4)),
            Some("fsk"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(plan.order, 4);
        let g = bits_graph(&plan);
        assert_eq!(g.nodes[3].params["algorithm"], "early_late");
        assert_eq!(g.nodes[4].params["levels"], 4);
        let e = bits_plan(
            &set,
            &features(Some(2400), None),
            None,
            Some(Modulation::Fsk),
            None,
            Some(8),
        )
        .unwrap_err();
        assert_eq!(e, "order: 8 is not 2 or 4 for fsk");
    }

    #[test]
    fn the_plan_refuses_without_a_rate_or_a_modulation() {
        let set = [record("01A", 48_000, 1)];
        let e = bits_plan(
            &set,
            &features(None, None),
            Some("fsk"),
            Some(Modulation::Fsk),
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(e, "no symbol rate measured; give symbol_rate_baud");
        let e = bits_plan(
            &set,
            &features(Some(4800), None),
            Some("am"),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(e, "no modulation measured (label am); give modulation");
    }

    #[test]
    fn the_plan_refuses_a_rate_the_capture_cannot_hold() {
        let set = [record("01A", 48_000, 1)];
        let e = bits_plan(
            &set,
            &features(None, None),
            None,
            Some(Modulation::Fsk),
            Some(Baud(20_000)),
            None,
        )
        .unwrap_err();
        assert_eq!(
            e,
            "symbol_rate_baud 20000 needs 80000 Hz; the capture holds 48000 Hz"
        );
    }

    #[test]
    fn the_plan_refuses_a_set_of_mixed_rates() {
        let set = [record("01A", 48_000, 1), record("01B", 96_000, 2)];
        let e = bits_plan(
            &set,
            &features(Some(4800), None),
            Some("fsk"),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(e, "capture 01B: 96000 Hz differs from 01A's 48000 Hz");
    }
}
