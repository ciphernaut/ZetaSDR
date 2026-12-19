//! Scoring the rows against a measured band (design 7.1): the order `classify` and
//! `identify` try the modes in.

use super::weights::Weights;
use super::{LoadedMode, ModeRegistry, ModeState, Proof};
use crate::knowledge::Allocation;

/// An assignment's bandwidth fits a row's within these factors of `band.bandwidth_hz`.
const ALLOCATION_WIDTH: (f64, f64) = (0.5, 1.5);
/// The layer-1 labels each emission designator's modulation letter is compatible with:
/// `F` also with `wfm` (broadcast F3E/F8E), `A` also with `ook` (keyed A1A/A1D/A2D).
/// `carrier` stays `N`'s alone, so a bare carrier or spur does not agree with every AM row.
/// `ofdm` goes with the letters registers file multicarrier transmissions under: `D`
/// (amplitude and angle together), and the catch-alls `V`, `W` and `X`, which nothing
/// narrower is licensed as.
pub(crate) const DESIGNATOR_LABELS: &[(char, &[&str])] = &[
    ('F', &["fm", "fsk", "wfm"]),
    ('G', &["fm", "fsk", "psk"]),
    ('D', &["psk", "ofdm"]),
    ('V', &["ofdm"]),
    ('W', &["ofdm"]),
    ('X', &["ofdm"]),
    ('A', &["am", "ssb", "ook"]),
    ('H', &["am", "ssb"]),
    ('J', &["am", "ssb"]),
    ('R', &["am", "ssb"]),
    ('N', &["carrier"]),
];

/// The `tx` assignment of `allocs` that fits `row`, the first in their order (a
/// provider lists the nearest first): its decoded designator's `bandwidth_hz` (else the
/// assignment's own `bandwidth_hz`) within 0.5-1.5 times the row's `band.bandwidth_hz`,
/// and its modulation letter compatible with one of the row's `modulation` labels
/// (`F`, `G` with `fm`/`fsk`; `F` with `wfm`; `G`, `D` with `psk`; `A`, `H`, `J`, `R`
/// with `am`/`ssb`; `A` with `ook`; `N` with `carrier`). An assignment without a
/// designator passes the modulation test; one without any bandwidth fits none. Plan rows and receivers never match.
pub fn allocation_match<'a>(row: &LoadedMode, allocs: &'a [Allocation]) -> Option<&'a Allocation> {
    let bw = row.row.band.bandwidth_hz as f64;
    let (lo, hi) = ALLOCATION_WIDTH;
    allocs.iter().filter(|a| is_tx(a)).find(|a| {
        let Some(width) = row_width(a) else {
            return false;
        };
        if !(bw * lo..=bw * hi).contains(&(width.0 as f64)) {
            return false;
        }
        let Some(e) = &a.emission_decoded else {
            return true;
        };
        designator_fits(e.modulation, &row.row.modulation)
    })
}

/// Whether `a` is a licensed transmitter that counts toward a rank: not a receiver,
/// not a plan row.
fn is_tx(a: &Allocation) -> bool {
    a.role.as_deref() == Some("tx") && a.kind.as_deref() != Some("plan")
}

/// An assignment's width: its decoded designator's `bandwidth_hz`, else its own
/// `bandwidth_hz`; `None` without either.
pub(crate) fn row_width(a: &Allocation) -> Option<crate::types::Hz> {
    a.emission_decoded
        .as_ref()
        .map(|e| e.bandwidth_hz)
        .or(a.bandwidth_hz)
}

/// Whether an emission designator's modulation `letter` is compatible with one of the
/// layer-1 `labels` ([`DESIGNATOR_LABELS`]); a letter the table lacks fits none.
pub(crate) fn designator_fits(letter: char, labels: &[String]) -> bool {
    DESIGNATOR_LABELS
        .iter()
        .filter(|(c, _)| *c == letter)
        .flat_map(|(_, compatible)| compatible.iter())
        .any(|l| labels.iter().any(|m| m == l))
}

/// The layer-1 labels a designator's modulation `letter` is compatible with
/// ([`DESIGNATOR_LABELS`]); none for a letter the table lacks.
fn letter_labels(letter: char) -> Vec<&'static str> {
    DESIGNATOR_LABELS
        .iter()
        .filter(|(c, _)| *c == letter)
        .flat_map(|(_, labels)| labels.iter().copied())
        .collect()
}

/// An emission expected at a measured centre (spec 49.2): what the register or a channel
/// plan says the channel carries. It ranks a demodulator; it never proves one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expected {
    /// A `tx` assignment whose band holds the centre: its designator as the register
    /// stores it, and the designator's width.
    Register {
        designator: String,
        bandwidth_hz: u64,
    },
    /// A channel at the centre of a plan with a `deviation_hz` (an FM plan), and the
    /// plan's channel width.
    Plan { id: &'static str, bandwidth_hz: u64 },
}

impl Expected {
    /// The expected emission's width.
    pub(crate) fn bandwidth_hz(&self) -> u64 {
        match self {
            Expected::Register { bandwidth_hz, .. } | Expected::Plan { bandwidth_hz, .. } => {
                *bandwidth_hz
            }
        }
    }

    /// Its evidence line, on a demodulator row it brought though layer 1's `label` does
    /// not serve the row (whether or not the label was contradicted, as admission is):
    /// `register: <designator> expected here (layer 1 read <label>)` or
    /// `plan: <id> is an FM plan (layer 1 read <label>)`.
    pub(crate) fn line(&self, label: &str) -> String {
        match self {
            Expected::Register { designator, .. } => {
                format!("register: {designator} expected here (layer 1 read {label})")
            }
            Expected::Plan { id, .. } => format!("plan: {id} is an FM plan (layer 1 read {label})"),
        }
    }
}

/// The emissions expected at `center_hz`, each with the layer-1 labels it is compatible
/// with ([`DESIGNATOR_LABELS`]): every `tx` assignment of `allocs` (receivers and plan
/// rows left out) with a decoded designator whose band holds the centre (its designator's
/// width about its centre, each designator once), then a channel of an FM plan of
/// `region` at the centre ([`crate::plans::plan_channel_at`]; a plan with a
/// `deviation_hz`, and not one of its `no_voice` data channels), compatible as an `F`
/// designator is. A designator whose letter no label fits is left out: it says nothing
/// either way.
pub(crate) fn expected_labels(
    allocs: &[Allocation],
    center_hz: u64,
    region: &str,
) -> Vec<(Expected, Vec<&'static str>)> {
    let mut out: Vec<(Expected, Vec<&'static str>)> = Vec::new();
    for a in allocs.iter().filter(|a| is_tx(a)) {
        let (Some(e), Some(designator)) = (&a.emission_decoded, &a.emission) else {
            continue;
        };
        let labels = letter_labels(e.modulation);
        let center = a.center_hz.map_or(
            a.min_hz.0 + a.max_hz.0.saturating_sub(a.min_hz.0) / 2,
            |c| c.0,
        );
        if labels.is_empty() || center.abs_diff(center_hz) > e.bandwidth_hz.0 / 2 {
            continue;
        }
        let expected = Expected::Register {
            designator: designator.clone(),
            bandwidth_hz: e.bandwidth_hz.0,
        };
        if !out.iter().any(|(x, _)| *x == expected) {
            out.push((expected, labels));
        }
    }
    // A data channel of the plan (`no_voice`) expects no FM voice.
    let plan = crate::plans::plan_channel_at(center_hz, region)
        .filter(|(p, n)| !p.no_voice.contains(n))
        .map(|(p, _)| p);
    if let Some(plan) = plan.filter(|p| p.deviation_hz.is_some()) {
        let expected = Expected::Plan {
            id: plan.id,
            bandwidth_hz: plan.bandwidth_hz,
        };
        out.push((expected, letter_labels('F')));
    }
    out
}

/// Whether the expected emission `(expected, labels)` fits `row` for a signal measured
/// `bandwidth_hz` wide: one of the row's `modulation` labels is compatible with it, its
/// width lies within 0.5-1.5 times the row's `band.bandwidth_hz` (as [`allocation_match`]
/// fits an assignment), and the signal is no wider than 1.5 times it (a signal wider than
/// what is expected there is something else; a narrower one may be a pause in it).
pub(crate) fn expected_fits(
    row: &LoadedMode,
    (expected, labels): &(Expected, Vec<&str>),
    bandwidth_hz: u64,
) -> bool {
    let bw = row.row.band.bandwidth_hz as f64;
    let (lo, hi) = ALLOCATION_WIDTH;
    let width = expected.bandwidth_hz() as f64;
    row.row
        .modulation
        .iter()
        .any(|m| labels.contains(&m.as_str()))
        && (bw * lo..=bw * hi).contains(&width)
        && bandwidth_hz as f64 <= width * hi
}

/// `weights.allocation` divided by `1 + rank` when [`allocation_match`] finds a `tx`
/// assignment that fits `row`, else 0. `rank` counts the `tx` assignments (receivers and
/// plan rows left out) before the one that fits, in `allocs` order: a provider lists the
/// strongest expected candidate first, so the register reorders the rows without ever
/// outweighing the old flat bonus.
pub fn allocation_term(row: &LoadedMode, allocs: &[Allocation], weights: &Weights) -> f32 {
    match allocation_match(row, allocs) {
        Some(hit) => {
            let rank = allocs
                .iter()
                .filter(|a| is_tx(a))
                .take_while(|a| !std::ptr::eq(*a, hit))
                .count();
            weights.allocation / (1 + rank) as f32
        }
        None => 0.0,
    }
}

/// Whether identify's, classify's or a watch's own choice of rows passes over `mode`:
/// its row says `identify.when_named` and `named` (the caller's list, `None` for none)
/// does not hold it, or its row says it cannot be proved in a trial
/// (`identify.proof: none`), which no trial of any name can prove.
pub fn passed_over(mode: &LoadedMode, named: Option<&[String]>) -> bool {
    if mode.row.identify.proof == Proof::None {
        return true;
    }
    mode.row.identify.when_named && !named.is_some_and(|n| n.contains(&mode.row.id.0))
}

/// One row's score against a measured band.
#[derive(Clone, Debug)]
pub struct Scored<'a> {
    pub mode: &'a LoadedMode,
    pub score: f32,
    /// Whether the band passed to [`score_rows`] is wide enough for the row
    /// ([`super::Band::fits`]).
    pub fits_band: bool,
    /// Whether the measured centre lies in one of the row's `band.range_hz` spans or
    /// near one of its centres (true for a row without a range); a row out of range
    /// scores nothing for the centre and never fits.
    pub in_range: bool,
    /// Whether the measured bandwidth lies within 0.5-1.5 times the row's (the
    /// `weights.bandwidth` term).
    pub fits_width: bool,
    /// Whether the layer-1 label is one the row presents as (the `weights.modulation`
    /// term).
    pub fits_label: bool,
}

/// The `ready` and `unavailable` rows of `modes` (a broken row is never tried) scored
/// against a signal measured at `center_hz`, `bandwidth_hz` wide and labelled `layer1`:
/// `weights.center` (0.4) when `center_hz` lies within `band.bandwidth_hz` of one of `band.centers_hz`, or,
/// for a row that lists no centres, inside one of `band.range_hz`'s spans (or the row has
/// neither, "anywhere"; a row whose `range_hz` and listed centres both exclude
/// `center_hz` scores 0 for it, is not `in_range` and never `fits_band`; a row with
/// centres is `in_range` anywhere in its spans, scored there without the term); `weights.bandwidth`
/// (0.3) when `bandwidth_hz` lies within 0.5-1.5 times `band.bandwidth_hz`; `weights.modulation` (0.3) when `layer1`
/// is in `modulation`
/// (never for an empty list); plus the best `catalogue(id)` among the row's `catalogue`
/// ids, so a catalogue match can lift a row above 1; plus `allocation(row)` (the
/// register's term, [`allocation_term`]). Highest score first; equal scores
/// by `identify.priority` (highest first), then `family`, then `id`. Decoder rows only:
/// a demodulator row proves nothing, so it is never a candidate (the choice ranks them
/// with [`score_demodulators`]).
pub fn score_rows<'a>(
    weights: &Weights,
    modes: &'a ModeRegistry,
    center_hz: u64,
    bandwidth_hz: u64,
    layer1: &str,
    catalogue: &dyn Fn(&str) -> f32,
    allocation: &dyn Fn(&LoadedMode) -> f32,
) -> Vec<Scored<'a>> {
    let at = (center_hz, bandwidth_hz, layer1);
    score_role(
        super::Role::Decoder,
        weights,
        modes,
        at,
        catalogue,
        allocation,
    )
}

/// [`score_rows`] over the demodulator rows instead of the decoders: the order the
/// choice offers them in for a layer-1 label.
pub fn score_demodulators<'a>(
    weights: &Weights,
    modes: &'a ModeRegistry,
    center_hz: u64,
    bandwidth_hz: u64,
    layer1: &str,
    catalogue: &dyn Fn(&str) -> f32,
    allocation: &dyn Fn(&LoadedMode) -> f32,
) -> Vec<Scored<'a>> {
    let at = (center_hz, bandwidth_hz, layer1);
    score_role(
        super::Role::Demodulator,
        weights,
        modes,
        at,
        catalogue,
        allocation,
    )
}

/// The rows of `role`, scored and ordered as [`score_rows`] says, at `(center_hz,
/// bandwidth_hz, layer1)`.
fn score_role<'a>(
    role: super::Role,
    weights: &Weights,
    modes: &'a ModeRegistry,
    (center_hz, bandwidth_hz, layer1): (u64, u64, &str),
    catalogue: &dyn Fn(&str) -> f32,
    allocation: &dyn Fn(&LoadedMode) -> f32,
) -> Vec<Scored<'a>> {
    let mut scored: Vec<Scored> = modes
        .all()
        .iter()
        .filter(|m| matches!(m.state, ModeState::Ready | ModeState::Unavailable))
        .filter(|m| m.role() == role)
        .map(|m| {
            let band = &m.row.band;
            let in_range = band
                .range_hz
                .as_ref()
                .is_some_and(|r| r.contains(center_hz));
            let near = band
                .centers_hz
                .iter()
                .any(|&c| center_hz.abs_diff(c) <= band.bandwidth_hz);
            // A row with a range and no listed centre near excludes a centre outside it.
            let in_range_or_none = band.range_hz.is_none() || in_range || near;
            // A row's listed centres say where it is: its range then only bounds where it
            // is tried. A row without centres is credited anywhere in its range.
            let center =
                near || (band.centers_hz.is_empty() && (in_range || band.range_hz.is_none()));
            let bw = band.bandwidth_hz as f64;
            let width = (bw * 0.5..=bw * 1.5).contains(&(bandwidth_hz as f64));
            let modulation = m.row.modulation.iter().any(|l| l == layer1);
            let best = m
                .row
                .catalogue
                .iter()
                .map(|id| catalogue(id))
                .fold(0.0_f32, f32::max);
            let terms = [
                (center, weights.center),
                (width, weights.bandwidth),
                (modulation, weights.modulation),
            ];
            let score = terms
                .iter()
                .filter(|(hit, _)| *hit)
                .map(|(_, s)| s)
                .sum::<f32>()
                + best
                + allocation(m);
            Scored {
                mode: m,
                score,
                fits_band: in_range_or_none && band.fits(bandwidth_hz),
                in_range: in_range_or_none,
                fits_width: width,
                fits_label: modulation,
            }
        })
        .collect();
    rank_scored(&mut scored);
    scored
}

/// Order `scored` as [`score_rows`] does: highest score first; equal scores by
/// `identify.priority` (highest first), then `family`, then `id`.
pub(crate) fn rank_scored(scored: &mut [Scored]) {
    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(
                b.mode
                    .row
                    .identify
                    .priority
                    .cmp(&a.mode.row.identify.priority),
            )
            .then(a.mode.row.family.cmp(&b.mode.row.family))
            .then(a.mode.row.id.cmp(&b.mode.row.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::StageRegistry;

    const CENTER_SCORE: f32 = 0.4;
    const BANDWIDTH_SCORE: f32 = 0.3;
    const ALLOCATION_SCORE: f32 = 0.2;

    fn ids(scored: &[Scored]) -> Vec<(String, f32, bool)> {
        scored
            .iter()
            .map(|s| (s.mode.row.id.0.clone(), s.score, s.fits_band))
            .collect()
    }

    /// The embedded rows, every one ready (the graph rows' stages are not registered
    /// here, so they load broken).
    fn registry() -> ModeRegistry {
        let mut modes = ModeRegistry::load(&StageRegistry::new(), None);
        for m in &mut modes.modes {
            m.state = ModeState::Ready;
        }
        modes
    }

    fn set_state(modes: &mut ModeRegistry, id: &str, state: ModeState) {
        for m in &mut modes.modes {
            if m.row.id.0 == id {
                m.state = state;
            }
        }
    }

    #[test]
    fn aprs_at_144_800_scores_highest_and_wide_rows_do_not_fit() {
        let modes = registry();
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            144_800_000,
            12_500,
            "fm",
            &|_| 0.0,
            &|_| 0.0,
        ));
        assert_eq!(got[0].0, "aprs_decode");
        assert!((got[0].1 - 1.0).abs() < 1e-6, "{got:?}");
        assert!(got[0].2, "{got:?}");
        // POCSAG: bandwidth and modulation, not the centre.
        let pocsag = got.iter().find(|g| g.0 == "pocsag_decode").unwrap();
        assert!((pocsag.1 - 0.6).abs() < 1e-6, "{got:?}");
        // FLEX's range starts at 151.8 MHz: 144.8 MHz earns it no centre credit, so it
        // neither ties APRS nor outranks POCSAG there.
        let flex = got.iter().find(|g| g.0 == "flex_decode").unwrap();
        assert!(
            flex.1 < got[0].1,
            "flex is out of range at 144.8 MHz: {got:?}"
        );
        let rds = got.iter().find(|g| g.0 == "rds_decode").unwrap();
        assert!(!rds.2, "rds needs 150 kHz: {got:?}");
        let adsb = got.iter().find(|g| g.0 == "adsb_decode").unwrap();
        assert!(!adsb.2, "adsb needs 2 MHz: {got:?}");
        assert!(got.windows(2).all(|w| w[0].1 >= w[1].1), "{got:?}");
    }

    #[test]
    fn catalogue_scores_lift_a_row_and_broken_rows_are_not_scored() {
        let mut modes = registry();
        let cat = |id: &str| {
            if id == "radio-data-system-rds" {
                0.7
            } else {
                0.0
            }
        };
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            104_900_000,
            150_000,
            "wfm",
            &cat,
            &|_| 0.0,
        ));
        assert_eq!(got[0].0, "rds_decode", "{got:?}");
        // Centre granted (no list), bandwidth, modulation, plus the catalogue's 0.7.
        assert!((got[0].1 - 1.7).abs() < 1e-6, "{got:?}");
        assert!(got[0].2, "150 kHz meets rds's min_hz");
        set_state(&mut modes, "rds_decode", ModeState::Broken);
        set_state(&mut modes, "adsb_decode", ModeState::Unavailable);
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            104_900_000,
            150_000,
            "wfm",
            &cat,
            &|_| 0.0,
        ));
        assert!(got.iter().all(|g| g.0 != "rds_decode"), "{got:?}");
        assert!(got.iter().any(|g| g.0 == "adsb_decode"), "{got:?}");
    }

    /// A copy of `adsb_decode` (ready) under `id`, edited by `edit`.
    fn add_row(modes: &mut ModeRegistry, id: &str, edit: impl FnOnce(&mut super::super::ModeRow)) {
        let mut m = modes.get("adsb_decode").unwrap().clone();
        m.row.id = super::super::ModeId(id.into());
        edit(&mut m.row);
        modes.modes.push(m);
    }

    #[test]
    fn a_centre_inside_the_range_scores_the_centre_term() {
        let mut modes = registry();
        add_row(&mut modes, "sonde", |r| {
            r.band.centers_hz = vec![];
            r.band.range_hz = Some([400_050_000, 406_000_000].into());
            r.band.bandwidth_hz = 10_000;
            r.modulation = vec![];
            r.catalogue = vec![];
        });
        let sonde = |center_hz| {
            score_rows(
                &Weights::default(),
                &modes,
                center_hz,
                1,
                "noise",
                &|_| 0.0,
                &|_| 0.0,
            )
            .iter()
            .find(|s| s.mode.row.id.0 == "sonde")
            .unwrap()
            .score
        };
        assert!((sonde(402_500_000) - CENTER_SCORE).abs() < 1e-6);
        assert!(
            (sonde(400_050_000) - CENTER_SCORE).abs() < 1e-6,
            "inclusive"
        );
        // An empty centre list with a range is not "anywhere".
        assert_eq!(sonde(410_000_000), 0.0);
        // A centre near a listed one still scores, range or not.
        add_row(&mut modes, "both", |r| {
            r.band.range_hz = Some([400_050_000, 406_000_000].into());
        });
        let both = score_rows(
            &Weights::default(),
            &modes,
            1_090_000_000,
            1,
            "noise",
            &|_| 0.0,
            &|_| 0.0,
        );
        let both = both.iter().find(|s| s.mode.row.id.0 == "both").unwrap();
        assert!((both.score - CENTER_SCORE).abs() < 1e-6, "{}", both.score);
    }

    /// A row's `band` as `json` gives it.
    fn band(json: serde_json::Value) -> super::super::Band {
        serde_json::from_value(json).unwrap()
    }

    /// A row of two ranges is in range in either, and out between them.
    #[test]
    fn a_two_range_row_is_in_range_in_both_and_out_between() {
        let mut modes = registry();
        add_row(&mut modes, "pager", |r| {
            r.band = band(serde_json::json!({
                "bandwidth_hz": 12_500, "centers_hz": [],
                "range_hz": [[138_000_000, 175_000_000], [450_000_000, 470_000_000]],
            }));
            r.modulation = vec![];
            r.catalogue = vec![];
        });
        let pager = |center_hz| {
            let scored = score_rows(
                &Weights::default(),
                &modes,
                center_hz,
                12_500,
                "noise",
                &|_| 0.0,
                &|_| 0.0,
            );
            let s = scored.iter().find(|s| s.mode.row.id.0 == "pager").unwrap();
            (s.in_range, s.fits_band, s.score)
        };
        let both = CENTER_SCORE + BANDWIDTH_SCORE;
        for center_hz in [148_000_000, 175_000_000, 450_000_000, 466_000_000] {
            let (in_range, fits, score) = pager(center_hz);
            assert!(in_range && fits, "{center_hz}");
            assert!((score - both).abs() < 1e-6, "{center_hz}: {score}");
        }
        for center_hz in [137_000_000, 300_000_000, 470_000_001] {
            let (in_range, fits, score) = pager(center_hz);
            assert!(!in_range && !fits, "{center_hz}");
            assert!(
                (score - BANDWIDTH_SCORE).abs() < 1e-6,
                "{center_hz}: {score}"
            );
        }
    }

    /// A row that lists centres scores the centre term near them only: its range bounds
    /// where it is tried, so a centre elsewhere in the range is a candidate scored
    /// without it (POCSAG over all of 138-175 MHz does not tie APRS on 144.8 MHz).
    #[test]
    fn a_range_bounds_a_row_with_centres_without_crediting_its_centre() {
        let mut modes = registry();
        add_row(&mut modes, "pager", |r| {
            r.band = band(serde_json::json!({
                "bandwidth_hz": 12_500, "centers_hz": [148_637_500],
                "range_hz": [[138_000_000, 175_000_000], [450_000_000, 470_000_000]],
            }));
            r.modulation = vec![];
            r.catalogue = vec![];
        });
        let pager = |center_hz| {
            let scored = score_rows(
                &Weights::default(),
                &modes,
                center_hz,
                12_500,
                "noise",
                &|_| 0.0,
                &|_| 0.0,
            );
            let s = scored.iter().find(|s| s.mode.row.id.0 == "pager").unwrap();
            (s.in_range, s.score)
        };
        let (in_range, score) = pager(148_637_500);
        assert!(in_range);
        assert!(
            (score - CENTER_SCORE - BANDWIDTH_SCORE).abs() < 1e-6,
            "{score}"
        );
        for center_hz in [144_800_000, 460_000_000] {
            let (in_range, score) = pager(center_hz);
            assert!(in_range, "{center_hz}");
            assert!(
                (score - BANDWIDTH_SCORE).abs() < 1e-6,
                "{center_hz}: {score}"
            );
        }
        assert!(!pager(300_000_000).0);
    }

    #[test]
    fn priority_breaks_ties_first() {
        let mut modes = registry();
        // Equal score and family; the priority-1 row sorts first though its id is later.
        add_row(&mut modes, "zz_sonde", |r| r.identify.priority = 1);
        add_row(&mut modes, "aa_sonde", |r| r.identify.priority = 0);
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            1_090_000_000,
            1,
            "noise",
            &|_| 0.0,
            &|_| 0.0,
        ));
        let order: Vec<&str> = got
            .iter()
            .filter(|g| g.0.ends_with("_sonde") || g.0 == "adsb_decode")
            .map(|g| g.0.as_str())
            .collect();
        assert_eq!(order, ["zz_sonde", "aa_sonde", "adsb_decode"], "{got:?}");
        // A negative priority sorts after the default.
        add_row(&mut modes, "a_low", |r| r.identify.priority = -1);
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            1_090_000_000,
            1,
            "noise",
            &|_| 0.0,
            &|_| 0.0,
        ));
        // Only the other priority -1 rows that score here (dmr_decode and p25_decode, a
        // later family) follow it.
        let after: Vec<&str> = got
            .iter()
            .skip_while(|g| g.0 != "a_low")
            .skip(1)
            .filter(|g| g.1 > 0.0)
            .map(|g| g.0.as_str())
            .collect();
        assert_eq!(after, ["dmr_decode", "p25_decode"], "{got:?}");
    }

    /// On a 12.5 kHz FM signal at a centre a row names, that row is tried before
    /// `p25_decode`, whose empty centre list scores it level anywhere.
    #[test]
    fn a_row_naming_the_centre_goes_before_p25() {
        let modes = registry();
        for (center_hz, row) in [(144_800_000, "aprs_decode"), (148_637_500, "pocsag_decode")] {
            let got = ids(&score_rows(
                &Weights::default(),
                &modes,
                center_hz,
                12_500,
                "fm",
                &|_| 0.0,
                &|_| 0.0,
            ));
            let pos = |id: &str| got.iter().position(|g| g.0 == id).unwrap();
            let (named, p25) = (&got[pos(row)], &got[pos("p25_decode")]);
            assert!((named.1 - p25.1).abs() < 1e-6, "they tie: {got:?}");
            assert!(pos(row) < pos("p25_decode"), "{row} first: {got:?}");
        }
    }

    /// A row marked `identify.when_named` is passed over unless the caller names it.
    #[test]
    fn a_row_marked_when_named_is_passed_over_unless_named() {
        let modes = registry();
        let marked = modes.get("dvbs_ip_decode").unwrap();
        assert!(marked.row.identify.when_named);
        assert!(passed_over(marked, None));
        assert!(passed_over(marked, Some(&["rds_decode".to_string()])));
        assert!(!passed_over(marked, Some(&["dvbs_ip_decode".to_string()])));
        // DVB-S's measurement row is passed over unless named, as DVB-S IP is.
        let dvbs = modes.get("dvbs_decode").unwrap();
        assert!(dvbs.row.identify.when_named);
        assert!(passed_over(dvbs, None));
        assert!(!passed_over(dvbs, Some(&["dvbs_decode".to_string()])));
        // The two weather-picture rows are offered only when named, as DVB-S IP is.
        for id in ["apt_decode", "lrpt_decode"] {
            let m = modes.get(id).unwrap();
            assert!(m.row.identify.when_named, "{id}");
            assert!(passed_over(m, None), "{id}");
        }
        // The meter row is too: a meter's messages come seldom, each on one hop of a
        // 26 MHz span, so a trial of the row on a band rarely ends.
        let meters = modes.get("meters_decode").unwrap();
        assert!(meters.row.identify.when_named);
        assert!(passed_over(meters, None));
        assert!(!passed_over(meters, Some(&["meters_decode".to_string()])));
        // A row that says it cannot be proved in a trial is passed over even when
        // named: no trial of it can end it. APT's pictures come only at its exit.
        let apt = modes.get("apt_decode").unwrap();
        assert_eq!(apt.row.identify.proof, Proof::None);
        assert!(passed_over(apt, Some(&["apt_decode".to_string()])));
        // Every other embedded row is offered as before, but for the demodulators,
        // which prove nothing and are no decoder row of a trial either.
        for m in modes.all().iter().filter(|m| {
            !matches!(
                m.row.id.0.as_str(),
                "dvbs_decode"
                    | "dvbs_ip_decode"
                    | "morse_decode"
                    | "apt_decode"
                    | "lrpt_decode"
                    | "meters_decode"
            ) && m.row.identify.proof != Proof::None
        }) {
            assert!(!passed_over(m, None), "{}", m.row.id.0);
        }
    }

    #[test]
    fn equal_scores_order_by_family_then_id() {
        let modes = registry();
        // Nothing matches but the empty centre lists of video, rds, dvbs_ip (no range either), m17, morse, wefax, dmr and p25.
        let got = ids(&score_rows(
            &Weights::default(),
            &modes,
            1,
            1,
            "noise",
            &|_| 0.0,
            &|_| 0.0,
        ));
        let order: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
        // dvbs and video (tv, by id), rds, dvbs_ip, m17 and morse at 0.4 (tv, broadcast, satellite, then amateur_voice by id), then dmr and
        // p25 (two_way, by id) at 0.4 with priority -1; wefax then joins the amateur_voice group at 0.4. Then at 0 rs41 (priority 1),
        // then tv (dvbt, outside its range), aviation (acars, adsb, hfdl, vdl2), maritime (ais, dsc),
        // satellite (apt, lrpt, their centres off the 1 Hz asked), two_way (tetra), cellular_rail (gsmr, lte),
        // pagers (flex, pocsag), iot (ble, ism, lorawan, meters, thread, wifi, wisun, zigbee, zwave),
        // weather_science (dfm, m20), amateur_digital, then the sstv rows (amateur_voice, their fixed centres not matching),
        // then remote_id_decode (general, a packet rider whose band does not fit the 1 Hz asked).
        assert_eq!(
            order,
            [
                "dvbs_decode",
                "video_decode",
                "rds_decode",
                "dvbs_ip_decode",
                "m17_decode",
                "morse_decode",
                "wefax_decode",
                "dmr_decode",
                "p25_decode",
                "rs41_decode",
                "dvbt_decode",
                "acars_decode",
                "adsb_decode",
                "hfdl_decode",
                "vdl2_decode",
                "ais_decode",
                "dsc_decode",
                "apt_decode",
                "lrpt_decode",
                "tetra_decode",
                "gsmr_decode",
                "lte_decode",
                "flex_decode",
                "pocsag_decode",
                "ble_decode",
                "ism_decode",
                "lorawan_decode",
                "meters_decode",
                "thread_decode",
                "wifi_decode",
                "wisun_decode",
                "zigbee_decode",
                "zwave_decode",
                "dfm_decode",
                "m20_decode",
                "aprs_decode",
                "sstv_decode",
                "sstv_fm_decode",
                "remote_id_decode"
            ]
        );
    }

    /// A transmitter of `designator` (and `bandwidth_hz` when given) in role `role`.
    fn assignment(designator: Option<&str>, bandwidth_hz: Option<u64>, role: &str) -> Allocation {
        Allocation {
            kind: Some("assignment".into()),
            role: Some(role.into()),
            emission: designator.map(Into::into),
            emission_decoded: designator.and_then(crate::emission::parse_emission),
            bandwidth_hz: bandwidth_hz.map(crate::types::Hz),
            ..Allocation::default()
        }
    }

    #[test]
    fn a_fitting_transmitter_adds_the_allocation_term() {
        let modes = registry();
        let row = |id| modes.get(id).unwrap();
        let fm = [assignment(Some("16K0F1D"), None, "tx")];
        // POCSAG: 12.5 kHz, fm/fsk. ACARS: 10 kHz, am: 16 kHz is over 1.5 times.
        assert_eq!(
            allocation_term(row("pocsag_decode"), &fm, &Weights::default()),
            ALLOCATION_SCORE
        );
        assert_eq!(
            allocation_term(row("acars_decode"), &fm, &Weights::default()),
            0.0
        );
        // The modulation letter must suit the row: A3E is AM, not FM.
        let am = [assignment(Some("10K0A3E"), None, "tx")];
        assert_eq!(
            allocation_term(row("pocsag_decode"), &am, &Weights::default()),
            0.0
        );
        assert_eq!(
            allocation_term(row("acars_decode"), &am, &Weights::default()),
            ALLOCATION_SCORE
        );
        // No designator: the assignment's own bandwidth, and the modulation test passes.
        let bare = [assignment(None, Some(12_500), "tx")];
        assert_eq!(
            allocation_term(row("pocsag_decode"), &bare, &Weights::default()),
            ALLOCATION_SCORE
        );
        // Receivers, plan rows and a width-less assignment never score.
        assert_eq!(
            allocation_term(
                row("pocsag_decode"),
                &[assignment(Some("16K0F1D"), None, "rx")],
                &Weights::default()
            ),
            0.0
        );
        let mut plan = assignment(Some("16K0F1D"), None, "tx");
        plan.kind = Some("plan".into());
        assert_eq!(
            allocation_term(row("pocsag_decode"), &[plan], &Weights::default()),
            0.0
        );
        assert_eq!(
            allocation_term(
                row("pocsag_decode"),
                &[assignment(None, None, "tx")],
                &Weights::default()
            ),
            0.0
        );
        // The term is added to the row's score.
        let with = score_rows(
            &Weights::default(),
            &modes,
            148_637_500,
            12_500,
            "fsk",
            &|_| 0.0,
            &|m| allocation_term(m, &fm, &Weights::default()),
        );
        let pocsag = with
            .iter()
            .find(|s| s.mode.row.id.0 == "pocsag_decode")
            .unwrap();
        assert!(
            (pocsag.score - (1.0 + ALLOCATION_SCORE)).abs() < 1e-6,
            "{}",
            pocsag.score
        );
    }

    #[test]
    fn a_row_fitting_the_top_candidate_gets_the_whole_bonus_and_lower_ranks_get_less() {
        let modes = registry();
        let row = |id| modes.get(id).unwrap();
        let allocs = [
            assignment(Some("6K00A3E"), None, "tx"),
            assignment(Some("16K0F1D"), None, "tx"),
        ];
        assert_eq!(
            allocation_term(row("acars_decode"), &allocs, &Weights::default()),
            ALLOCATION_SCORE
        );
        assert_eq!(
            allocation_term(row("pocsag_decode"), &allocs, &Weights::default()),
            ALLOCATION_SCORE / 2.0
        );
    }

    #[test]
    fn the_bonus_never_exceeds_todays() {
        let modes = registry();
        let allocs: Vec<Allocation> = (0..7)
            .map(|i| match i % 3 {
                0 => assignment(Some("6K00A3E"), None, "tx"),
                1 => assignment(Some("16K0F1D"), None, "tx"),
                _ => assignment(None, Some(12_500), "tx"),
            })
            .collect();
        for m in modes.all() {
            let t = allocation_term(m, &allocs, &Weights::default());
            assert!((0.0..=ALLOCATION_SCORE).contains(&t), "{}: {t}", m.row.id.0);
        }
    }

    #[test]
    fn receivers_and_plan_rows_do_not_count_toward_rank() {
        let modes = registry();
        let mut plan = assignment(Some("6K00A3E"), None, "tx");
        plan.kind = Some("plan".into());
        let allocs = [
            assignment(Some("6K00A3E"), None, "rx"),
            plan,
            assignment(Some("16K0F1D"), None, "tx"),
        ];
        assert_eq!(
            allocation_term(
                modes.get("pocsag_decode").unwrap(),
                &allocs,
                &Weights::default()
            ),
            ALLOCATION_SCORE
        );
    }

    #[test]
    fn a_graded_bonus_reorders_close_rows_but_not_a_clear_lead() {
        let modes = registry();
        // The register's top candidate is the AM one: acars gets the whole bonus (0.2),
        // pocsag half (0.1). Nothing else matches, so a catalogue term sets the margin.
        let allocs = [
            assignment(Some("6K00A3E"), None, "tx"),
            assignment(Some("16K0F1D"), None, "tx"),
        ];
        let order = |pocsag_lead: f32, with: bool| -> Vec<String> {
            let catalogue = move |id: &str| if id == "pocsag" { pocsag_lead } else { 0.0 };
            score_rows(
                &Weights::default(),
                &modes,
                1,
                1,
                "noise",
                &catalogue,
                &|m| {
                    if with {
                        allocation_term(m, &allocs, &Weights::default())
                    } else {
                        0.0
                    }
                },
            )
            .iter()
            .map(|s| s.mode.row.id.0.clone())
            .collect()
        };
        let pos = |v: &[String], id: &str| v.iter().position(|x| x == id).unwrap();
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort();
            v
        };
        // A lead of 0.05 is closer than the bonus: the register flips the two.
        let (plain, graded) = (order(0.05, false), order(0.05, true));
        assert!(pos(&plain, "pocsag_decode") < pos(&plain, "acars_decode"));
        assert!(pos(&graded, "acars_decode") < pos(&graded, "pocsag_decode"));
        assert_eq!(sorted(&plain), sorted(&graded), "the set never changes");
        // A lead of 0.5 is more than the bonus: pocsag still leads.
        let graded = order(0.5, true);
        assert!(pos(&graded, "pocsag_decode") < pos(&graded, "acars_decode"));
    }
}
