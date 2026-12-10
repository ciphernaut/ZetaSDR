//! The origin query (plan 32, design 4.1): which licensed transmitters a signal on a band
//! may come from, seen from where it was received.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::persist::{now, persist};
use super::{Inner, Node, NodeError};
use crate::bursts::CaptureRecord;
use crate::classify::Classification;
use crate::job::JobRecord;
use crate::knowledge::{Allocation, DEFAULT_REGION, KnowledgeProvider};
use crate::modes::score::{designator_fits, row_width};
use crate::modes::{Identity, ModeRegistry};
use crate::ops::{BITS_KIND, GRAPH_KIND, SignalBand};
use crate::propagation::{Expected, Geometry, InRange, Propagation};
use crate::reach::{Reach, SECTOR_DEG};
use crate::register::{
    Candidate, RegisterAnswer, RegisterState, RegisterStatus, Signal, Verdict, VerdictKind,
    emission_words, level_words,
};
use crate::station::{Antenna, Station};
use crate::stream::{Frame, Payload};
use crate::types::{Baud, Hz, JobId, Provenance, SourceId, Span, StreamId, StreamKind, Timestamp};

/// At most this many origins in one answer, best score first, then nearest.
pub const ORIGIN_SITES: usize = 50;
/// Width term when the row's width is within [`ORIGIN_WIDTH_RANGE`] of the band's.
pub const ORIGIN_WIDTH_FULL: f32 = 0.4;
/// Width term when the row's width is within [`ORIGIN_WIDTH_LOOSE`] of the band's.
pub const ORIGIN_WIDTH_HALF: f32 = 0.2;
/// Width term when the row has no width at all.
pub const ORIGIN_WIDTH_NONE: f32 = 0.1;
/// Row width over band width for the full width term.
pub const ORIGIN_WIDTH_RANGE: (f64, f64) = (0.5, 1.5);
/// Row width over band width for the half width term.
pub const ORIGIN_WIDTH_LOOSE: (f64, f64) = (0.25, 4.0);
/// Modulation term when the designator's letter is compatible with a measured label.
pub const ORIGIN_MODULATION_FITS: f32 = 0.4;
/// Modulation term when there is no designator or no label.
pub const ORIGIN_MODULATION_UNKNOWN: f32 = 0.2;
/// Reach term when the site's distance is known and within the reach, at the station
/// (distance 0) or for a reach with no radius; graded down toward the limit
/// ([`ORIGIN_REACH_FLOOR`]).
pub const ORIGIN_REACH_IN: f32 = 0.2;
/// The share of [`ORIGIN_REACH_IN`] a site exactly at the reach limit keeps: the term
/// falls linearly from the full term at the station to this share at the limit.
pub const ORIGIN_REACH_FLOOR: f32 = 0.5;
/// Reach term when the site's distance is not known (no vantage).
pub const ORIGIN_REACH_UNKNOWN: f32 = 0.1;
/// Decimal places an origin's score is rounded to.
pub const ORIGIN_SCORE_DECIMALS: i32 = 2;
/// How many sites [`summary`] names.
pub const ORIGIN_SUMMARY_SITES: usize = 3;
/// How far above the register's in-range floor (`in_range_floor_dbm`) an expected level
/// must be for the full reach term: the term rises from [`ORIGIN_REACH_FLOOR`]'s share
/// at the floor to the whole of [`ORIGIN_REACH_IN`] this many dB above it.
pub const ORIGIN_LEVEL_SPAN_DB: f64 = 60.0;
/// How far a measured level may sit from a candidate's expected one and still fit it:
/// wide, since the expected level is an estimate, not a prediction.
pub const VERDICT_LEVEL_TOLERANCE_DB: f64 = 20.0;

/// The signal as measured or declared, to find the transmitters it may come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct OriginQuery {
    /// The band's source; its kind decides the vantage ([`vantage_for`]).
    pub source: SourceId,
    pub center_hz: Hz,
    pub bandwidth_hz: Hz,
    /// Layer-1 labels (`fm`, `fsk`, ...); empty when not known.
    pub modulation: Vec<String>,
    #[schemars(required, schema_with = "crate::types::nullable::<Baud>")]
    pub symbol_rate_baud: Option<Baud>,
    #[schemars(required, schema_with = "crate::types::nullable::<JobId>")]
    pub job: Option<JobId>,
    pub at: Timestamp,
}

/// How a row's emission designator agrees with the measured modulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Agree {
    Fits,
    Disagrees,
    Unknown,
}

/// The graded terms an origin's score sums.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Terms {
    pub width: f32,
    pub modulation: f32,
    pub reach: f32,
}

/// The decoded identity that confirmed an origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Confirmed {
    pub field: String,
    pub value: String,
}

/// One lit site: a register row and how well it fits the signal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::knowledge::require_all)]
pub struct Origin {
    /// The row as `knowledge_lookup` gives it.
    pub allocation: Allocation,
    /// 0..1: the sum of `terms`, or 1 once `confirmed`.
    pub score: f32,
    pub agree: Agree,
    pub terms: Terms,
    #[schemars(required, schema_with = "crate::types::nullable::<Confirmed>")]
    pub confirmed: Option<Confirmed>,
    /// The job's newest frame from or to a fixed station ([`heard_of`]); `null` with an
    /// empty tally, and in an answer kept before the tally.
    #[serde(default)]
    #[schemars(required, schema_with = "crate::types::nullable::<Heard>")]
    pub heard: Option<Heard>,
}

/// How a fixed station was heard: its own frame (`from`), or an aircraft's frame
/// addressed to it (`to`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    From,
    To,
}

/// The newest evidence of a fixed station on a job, set on every origin of its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct Heard {
    pub last_ns: Timestamp,
    pub grade: Grade,
}

/// One fixed station in a job's tally (design 4.2): its own frames (`from`) and frames
/// addressed to it (`to`); `first_ns` and `last_ns` span both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct StationSeen {
    pub from: u32,
    pub to: u32,
    pub first_ns: Timestamp,
    pub last_ns: Timestamp,
}

/// The tally key of the anonymous station: one whose own frames name no station.
pub const STATION_ANONYMOUS: &str = "*";

/// What a vantage was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FromKind {
    Station,
    Source,
}

/// Where the query was made from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct From {
    pub lat: f64,
    pub lon: f64,
    pub kind: FromKind,
    /// The source whose position it was; `null` for the station.
    #[schemars(required, schema_with = "crate::types::nullable::<SourceId>")]
    pub source: Option<SourceId>,
}

/// The origin query's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = crate::knowledge::require_all)]
pub struct OriginAnswer {
    pub origins: Vec<Origin>,
    pub band: SignalBand,
    pub source: SourceId,
    pub modulation: Vec<String>,
    #[schemars(required, schema_with = "crate::types::nullable::<Baud>")]
    pub symbol_rate_baud: Option<Baud>,
    #[schemars(required, schema_with = "crate::types::nullable::<From>")]
    pub from: Option<From>,
    /// Why `from` is `null`: `no station set`, `remote source without a position`.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    pub from_note: Option<String>,
    /// The providers asked.
    pub providers: Vec<String>,
    /// Rows the providers that give assignments (a licence register,
    /// `KnowledgeProvider::gives_assignments`) returned in all, before any scoring;
    /// `null` when none of the providers asked gives assignments.
    #[schemars(required, schema_with = "crate::types::nullable::<u32>")]
    pub register_rows: Option<u32>,
    /// Receiver rows seen and not scored.
    pub receivers: u32,
    /// Plan rows seen and not scored.
    pub plans: u32,
    #[schemars(required, schema_with = "crate::types::nullable::<Reach>")]
    pub reach: Option<Reach>,
    pub t_ns: Timestamp,
    /// The job's fixed-station tally when the answer was written, by station key
    /// ([`STATION_ANONYMOUS`] for one its frames do not name); empty for the band form,
    /// a job with no tally, and an answer kept before the tally.
    #[serde(default)]
    #[schemars(required)]
    pub stations: BTreeMap<String, StationSeen>,
    /// The status of the register answer the origins were scored from (`ok`, `partial`
    /// naming the failed queries, `unreachable` with the reason), so an unreachable
    /// register never reads as an empty one; `null` when no provider describes the band,
    /// and in an answer kept before the status was carried.
    #[serde(default)]
    #[schemars(required, schema_with = "crate::types::nullable::<RegisterStatus>")]
    pub register_status: Option<RegisterStatus>,
}

/// Where a source's signals are heard from.
#[derive(Clone, Debug, PartialEq)]
pub enum Vantage {
    /// The node's station (a local radio, a recording).
    Station(Station),
    /// A remote source's own position, with the default antennas.
    Source(Station, SourceId),
    /// No vantage, and why.
    None(&'static str),
}

impl Vantage {
    /// The station value the providers are asked from, if any.
    pub fn station(&self) -> Option<&Station> {
        match self {
            Vantage::Station(s) | Vantage::Source(s, _) => Some(s),
            Vantage::None(_) => None,
        }
    }
}

/// The vantage of `source`: a local source (not `Capabilities.remote`, or not attached,
/// such as a capture's source gone since) is heard at the station; a remote one at its
/// position ([`Inner::source_position`]), with the default antennas and the station's
/// region (else [`DEFAULT_REGION`]).
pub fn vantage_for(inner: &Inner, source: &SourceId) -> Vantage {
    let station = inner.station.lock().unwrap().clone();
    let remote = inner.port(source).is_some_and(|p| p.capabilities().remote);
    if !remote {
        return match station {
            Some(s) => Vantage::Station(s),
            None => Vantage::None("no station set"),
        };
    }
    match inner.source_position(source) {
        Some(p) => {
            let alt_m = p.alt_m.unwrap_or(0.0);
            Vantage::Source(
                Station {
                    lat: p.lat,
                    lon: p.lon,
                    alt_m,
                    region: station.map_or_else(|| DEFAULT_REGION.to_string(), |s| s.region),
                    antennas: Station::default_antennas(alt_m),
                },
                source.clone(),
            )
        }
        None => Vantage::None("remote source without a position"),
    }
}

/// What every provider said about a band from a source's vantage, fetched once
/// ([`described`]): the rows and reach the origins are scored from ([`origins_of`]), and
/// the register answer the verdict is made on ([`verdict`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    pub vantage: Vantage,
    pub region: String,
    /// The providers asked, in order.
    pub providers: Vec<String>,
    /// The answer of the first provider, in order, that describes the band.
    pub register: Option<RegisterAnswer>,
    /// Every provider's rows, in provider order; a describing provider's are its
    /// answer's ([`RegisterAnswer::allocations`]: the candidates in rank order, then the
    /// plan).
    pub rows: Vec<Allocation>,
    /// The reach of the first provider, in order, that has one.
    pub reach: Option<Reach>,
    /// As [`OriginAnswer::register_rows`].
    pub register_rows: Option<u32>,
}

/// Ask every provider about `center_hz`/`bandwidth_hz` from `source`'s vantage, all at
/// once, one register lookup each: a provider that describes the band
/// ([`KnowledgeProvider::describe`]) gives its answer, its rows and its reach from that
/// answer ([`KnowledgeProvider::reach_of`]) and is not asked again; one that does not is
/// asked `allocations_from` and `reach_from`. A provider whose regions
/// ([`KnowledgeProvider::regions`]) do not hold the region is not asked at all. The
/// region is the vantage's, else the station's, else [`DEFAULT_REGION`].
pub async fn described(
    inner: &Inner,
    source: &SourceId,
    center_hz: Hz,
    bandwidth_hz: Hz,
) -> Described {
    let vantage = vantage_for(inner, source);
    let region = match vantage.station() {
        Some(s) => s.region.clone(),
        None => inner
            .station
            .lock()
            .unwrap()
            .as_ref()
            .map_or_else(|| DEFAULT_REGION.to_string(), |s| s.region.clone()),
    };
    let providers: Vec<Arc<dyn KnowledgeProvider>> = inner
        .knowledge
        .read()
        .unwrap()
        .iter()
        .filter(|p| {
            let regions = p.regions();
            regions.is_empty() || regions.iter().any(|r| r.eq_ignore_ascii_case(&region))
        })
        .cloned()
        .collect();
    let names = providers.iter().map(|p| p.name().to_string()).collect();
    let registers = providers.iter().any(|p| p.gives_assignments());
    let from = vantage.station().cloned();
    let signal = Signal {
        center_hz,
        bandwidth_hz,
    };
    // A JoinSet aborts the lookups still running when the caller is dropped.
    let mut set = tokio::task::JoinSet::new();
    let mut ids = HashMap::new();
    for (i, p) in providers.iter().enumerate() {
        let (p, region, from, signal) = (p.clone(), region.clone(), from.clone(), signal.clone());
        let handle = set.spawn(async move {
            let (c, b) = (signal.center_hz, signal.bandwidth_hz);
            match p.describe(&region, &signal, from.as_ref()).await {
                Some(a) => {
                    let reach = p.reach_of(&a, &signal, from.as_ref());
                    (i, a.allocations(), reach, Some(a))
                }
                None => {
                    let rows = p.allocations_from(&region, c, b, from.as_ref()).await;
                    let reach = p.reach_from(&region, c, b, from.as_ref()).await;
                    (i, rows, reach, None)
                }
            }
        });
        ids.insert(handle.id(), i);
    }
    type Said = (Vec<Allocation>, Option<Reach>, Option<RegisterAnswer>);
    let mut answers: Vec<Option<Said>> = vec![None; providers.len()];
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((i, r, re, a)) => answers[i] = Some((r, re, a)),
            // A provider that failed answers nothing; say which.
            Err(e) => {
                let name = ids.get(&e.id()).map_or("?", |&i| providers[i].name());
                eprintln!("zeta: origin: provider {name}: lookup failed ({e})");
            }
        }
    }
    let (mut rows, mut reach, mut register, mut register_rows) = (Vec::new(), None, None, 0);
    for (p, a) in providers.iter().zip(answers) {
        let Some((r, re, a)) = a else { continue };
        if p.gives_assignments() {
            register_rows += r.len() as u32;
        }
        rows.extend(r);
        // The first provider, in order, that has a reach, and the first that describes.
        reach = reach.or(re);
        register = register.or(a);
    }
    Described {
        vantage,
        region,
        providers: names,
        register,
        rows,
        reach,
        register_rows: registers.then_some(register_rows),
    }
}

/// [`described`] for `q`'s band from `q.source`, scored into an answer ([`origins_of`]).
pub async fn origins(inner: &Inner, q: &OriginQuery) -> OriginAnswer {
    origins_of(
        q,
        &described(inner, &q.source, q.center_hz, q.bandwidth_hz).await,
    )
}

/// `d`'s rows scored against `q` into an answer ([`answer`]); a row of the register
/// answer's (found by licence, site id and centre) has its reach term graded from that
/// candidate's geometry and expected level ([`score_row`]).
pub fn origins_of(q: &OriginQuery, d: &Described) -> OriginAnswer {
    answer_with(
        q,
        d.rows.clone(),
        d.reach.clone(),
        &d.vantage,
        d.providers.clone(),
        d.register_rows,
        d.register.as_ref(),
    )
}

/// `d`'s register answer with its [`verdict`] on `origins` (the answer [`origins_of`]
/// scored from `d`); `None` when no provider describes the band.
pub fn judged(d: &Described, origins: &OriginAnswer) -> Option<RegisterAnswer> {
    d.register.clone().map(|mut a| {
        // No caller holds an absolute level yet: `classify` and Identify measure only a
        // signal-to-noise ratio (design 3.3, "Level"), so the level is not compared.
        a.verdict = Some(verdict(&a, origins, None));
        a
    })
}

/// The deduplication key of an origin: licence, site ([`SiteOf`]) and resolved centre.
type SiteKey = (Option<String>, SiteOf, u64);

/// How a row names its site for the deduplication: by its register id when it has one
/// (two sites may share a name, or have none), else by its name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SiteOf {
    Id(String),
    Name(Option<String>),
}

impl SiteOf {
    fn of(a: &Allocation) -> SiteOf {
        match &a.site_id {
            Some(id) => SiteOf::Id(id.clone()),
            None => SiteOf::Name(a.site.clone()),
        }
    }
}

/// A row's centre: its `center_hz`, else the middle of `min_hz..max_hz`.
fn row_center(a: &Allocation) -> u64 {
    a.center_hz.map_or(a.min_hz.0 / 2 + a.max_hz.0 / 2, |h| h.0)
}

/// Score `rows` against `q` into an answer: `tx` assignments scored ([`score_row`]),
/// receivers (`rx` assignments) and plan rows counted, deduplicated by `(licence_no,
/// site, centre)` (the site by its `site_id` when it has one, else by its name; the
/// centre as [`score_row`] resolves it; a row with neither licence nor site id nor site
/// name is never folded) keeping the best score, best first then nearest (no
/// distance last), at most [`ORIGIN_SITES`]. `providers` and `register_rows` are kept as given.
pub fn answer(
    q: &OriginQuery,
    rows: Vec<Allocation>,
    reach: Option<Reach>,
    vantage: &Vantage,
    providers: Vec<String>,
    register_rows: Option<u32>,
) -> OriginAnswer {
    answer_with(q, rows, reach, vantage, providers, register_rows, None)
}

/// [`answer`], a row that is one of `register`'s candidates (the same provider, licence,
/// site id and centre) scored with that candidate's geometry and expected level under
/// the answer's assumptions. The station's antenna is the one the reach was computed
/// for; with no reach at all, the vantage's antenna for the band
/// ([`Station::antenna_for`]).
fn answer_with(
    q: &OriginQuery,
    rows: Vec<Allocation>,
    reach: Option<Reach>,
    vantage: &Vantage,
    providers: Vec<String>,
    register_rows: Option<u32>,
    register: Option<&RegisterAnswer>,
) -> OriginAnswer {
    let (mut receivers, mut plans) = (0, 0);
    let mut best: HashMap<SiteKey, Origin> = HashMap::new();
    let mut unnamed: Vec<Origin> = Vec::new();
    // The vantage's antenna the reach was computed for, else the one for the band.
    let antenna: Option<Antenna> = vantage.station().and_then(|s| {
        reach
            .as_ref()
            .and_then(|r| s.antennas.iter().find(|a| a.id == r.antenna).cloned())
            .or_else(|| reach.is_none().then(|| s.antenna_for(q.center_hz)))
    });
    let antenna = antenna.as_ref();
    let candidates: HashMap<(&str, &str, u64), &Candidate> = register
        .map(|r| {
            r.candidates
                .iter()
                .map(|c| {
                    let key = (c.licence.number.as_str(), c.site.id.as_str());
                    ((key.0, key.1, c.device.center_hz.0), c)
                })
                .collect()
        })
        .unwrap_or_default();
    let expected_of = |a: &Allocation| {
        let r = register.filter(|r| r.provider == a.provider)?;
        let key = (
            a.licence_no.as_deref()?,
            a.site_id.as_deref()?,
            row_center(a),
        );
        let c = candidates.get(&key)?;
        Some((c.geometry.as_ref()?, c.expected.as_ref()?, &r.assumptions))
    };
    for a in rows {
        if a.kind.as_deref() != Some("assignment") {
            plans += 1;
            continue;
        }
        if a.role.as_deref() == Some("rx") {
            receivers += 1;
            continue;
        }
        let Some(o) = score_row(&a, q, reach.as_ref(), antenna, expected_of(&a)) else {
            continue;
        };
        if a.licence_no.is_none() && a.site.is_none() && a.site_id.is_none() {
            unnamed.push(o);
            continue;
        }
        let key = (a.licence_no.clone(), SiteOf::of(&a), row_center(&a));
        if best.get(&key).is_none_or(|kept| o.score > kept.score) {
            best.insert(key, o);
        }
    }
    let mut origins: Vec<Origin> = best.into_values().chain(unnamed).collect();
    origins.sort_by(origin_order);
    origins.truncate(ORIGIN_SITES);
    let (from, from_note) = match vantage {
        Vantage::Station(s) => (
            Some(From {
                lat: s.lat,
                lon: s.lon,
                kind: FromKind::Station,
                source: None,
            }),
            None,
        ),
        Vantage::Source(s, id) => (
            Some(From {
                lat: s.lat,
                lon: s.lon,
                kind: FromKind::Source,
                source: Some(id.clone()),
            }),
            None,
        ),
        Vantage::None(note) => (None, Some((*note).to_string())),
    };
    OriginAnswer {
        origins,
        band: SignalBand {
            center_hz: q.center_hz,
            bandwidth_hz: q.bandwidth_hz,
        },
        source: q.source.clone(),
        modulation: q.modulation.clone(),
        symbol_rate_baud: q.symbol_rate_baud,
        from,
        from_note,
        providers,
        register_rows,
        receivers,
        plans,
        reach,
        t_ns: now(),
        stations: BTreeMap::new(),
        register_status: register.map(|r| r.status.clone()),
    }
}

/// The answer's order: best score first, a confirmed origin before an equal score, then
/// the higher expected level (a row with one before a row without; the reach term stops
/// rising [`ORIGIN_LEVEL_SPAN_DB`] over the floor, so strong sites tie on score), then
/// nearest, then by licence, site and centre.
fn origin_order(a: &Origin, b: &Origin) -> std::cmp::Ordering {
    let (x, y) = (&a.allocation, &b.allocation);
    b.score
        .total_cmp(&a.score)
        .then_with(|| b.confirmed.is_some().cmp(&a.confirmed.is_some()))
        .then_with(|| strongest_first(x.expected_level_dbm, y.expected_level_dbm))
        .then_with(|| nearest_first(x.distance_km, y.distance_km))
        .then_with(|| x.licence_no.cmp(&y.licence_no))
        .then_with(|| x.site.cmp(&y.site))
        .then_with(|| x.center_hz.map(|h| h.0).cmp(&y.center_hz.map(|h| h.0)))
}

/// Known expected levels first, strongest first, compared in whole dB as they are worded.
fn strongest_first(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(x), Some(y)) => y.round().total_cmp(&x.round()),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// Known distances first, nearest first.
fn nearest_first(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// `a` scored against `q` (design 4.1); `None` unless it is a `tx` assignment whose
/// centre and the band overlap: `|centre - q.center_hz| <= row_width/2 + bandwidth/2`,
/// `row_width` the decoded designator's, else the row's `bandwidth_hz`, else 0 (the
/// centre is the row's `center_hz`, else the middle of `min_hz..max_hz`). The terms:
/// width, by the ratio of `row_width` to the band's ([`ORIGIN_WIDTH_RANGE`],
/// [`ORIGIN_WIDTH_LOOSE`]), times `1 - |centre - q.center_hz| / (row_width/2 +
/// bandwidth/2)` (1 on the band's centre, 0 at the gate's edge) and rounded like the
/// score, so an on-channel row outscores one that only overlaps the band's edge; modulation, the designator's letter against `q.modulation`
/// by `DESIGNATOR_LABELS`; reach, the row's `distance_km` against the reach toward the
/// site ([`Reach::km_toward`] with the row's `bearing_deg` and `antenna`, the vantage's
/// antenna the reach was computed for; `reach.km` when either is missing), graded
/// `ORIGIN_REACH_IN * (1 - (1 - ORIGIN_REACH_FLOOR) * distance / reach)` and rounded
/// (0.2 at the station, 0.1 at the limit, 0 beyond). A reach with no radius, or none at
/// all, holds any known distance at the full term.
///
/// With `expected` (the row's register candidate: its geometry, its expected level and
/// the assumptions behind it) the reach term is graded from that instead (design 3.3):
/// `InRange::No` 0; `Possible` [`ORIGIN_REACH_UNKNOWN`]; `Yes` with a level
/// `ORIGIN_REACH_IN * (ORIGIN_REACH_FLOOR + (1 - ORIGIN_REACH_FLOOR) * s)`, `s` the level's
/// height over `in_range_floor_dbm` in [`ORIGIN_LEVEL_SPAN_DB`], clamped to 0..1; `Yes`
/// without one the full term. Then, when `antenna` has an azimuth and the site's bearing
/// is more than [`SECTOR_DEG`] off it, the term is halved; rounded like the score.
pub fn score_row(
    a: &Allocation,
    q: &OriginQuery,
    reach: Option<&Reach>,
    antenna: Option<&Antenna>,
    expected: Option<(&Geometry, &Expected, &Propagation)>,
) -> Option<Origin> {
    if a.kind.as_deref() != Some("assignment") || a.role.as_deref() != Some("tx") {
        return None;
    }
    let width = row_width(a).map(|h| h.0);
    let center = row_center(a);
    let offset = center.abs_diff(q.center_hz.0);
    let gate = width.unwrap_or(0) / 2 + q.bandwidth_hz.0 / 2;
    if offset > gate {
        return None;
    }
    // How far inside the gate the row's centre sits: 1 on the band's centre, 0 at the
    // gate's edge, so a row that only overlaps the band's edge does not tie the one on it.
    let centred = if gate == 0 {
        1.0
    } else {
        1.0 - offset as f32 / gate as f32
    };
    let grade = match width {
        None => ORIGIN_WIDTH_NONE,
        Some(w) => {
            let r = w as f64 / q.bandwidth_hz.0 as f64;
            let within = |(lo, hi): (f64, f64)| (lo..=hi).contains(&r);
            if within(ORIGIN_WIDTH_RANGE) {
                ORIGIN_WIDTH_FULL
            } else if within(ORIGIN_WIDTH_LOOSE) {
                ORIGIN_WIDTH_HALF
            } else {
                0.0
            }
        }
    };
    let width_term = round_score(grade * centred);
    let (agree, modulation_term) = match &a.emission_decoded {
        Some(e) if !q.modulation.is_empty() => match designator_fits(e.modulation, &q.modulation) {
            true => (Agree::Fits, ORIGIN_MODULATION_FITS),
            false => (Agree::Disagrees, 0.0),
        },
        _ => (Agree::Unknown, ORIGIN_MODULATION_UNKNOWN),
    };
    let reach_term = match (expected, a.distance_km) {
        (Some((g, e, p)), _) => expected_reach(g, e, p, antenna),
        (None, None) => ORIGIN_REACH_UNKNOWN,
        (None, Some(d)) => match reach.and_then(|r| match (a.bearing_deg, antenna) {
            (Some(b), Some(ant)) => r.km_toward(b, ant),
            _ => r.km,
        }) {
            Some(km) if d > km => 0.0,
            // Graded by distance over the reach: the full term at the station, the
            // floor's share at the limit, so a near site outranks a far one.
            Some(km) if km > 0.0 => {
                let share = 1.0 - (1.0 - ORIGIN_REACH_FLOOR) * (d / km) as f32;
                round_score(ORIGIN_REACH_IN * share)
            }
            _ => ORIGIN_REACH_IN,
        },
    };
    let terms = Terms {
        width: width_term,
        modulation: modulation_term,
        reach: reach_term,
    };
    Some(Origin {
        allocation: a.clone(),
        score: round_score(terms.width + terms.modulation + terms.reach),
        agree,
        terms,
        confirmed: None,
        heard: None,
    })
}

/// [`score_row`]'s reach term from a candidate's geometry `g` and expected level `e`
/// under the assumptions `p`, halved for a site behind `antenna`'s beam.
fn expected_reach(g: &Geometry, e: &Expected, p: &Propagation, antenna: Option<&Antenna>) -> f32 {
    let term = match e.in_range {
        InRange::No => 0.0,
        InRange::Possible => ORIGIN_REACH_UNKNOWN,
        InRange::Yes => match e.level_dbm {
            Some(level) => {
                let s = ((level - p.in_range_floor_dbm) / ORIGIN_LEVEL_SPAN_DB).clamp(0.0, 1.0);
                ORIGIN_REACH_IN * (ORIGIN_REACH_FLOOR + (1.0 - ORIGIN_REACH_FLOOR) * s as f32)
            }
            None => ORIGIN_REACH_IN,
        },
    };
    let behind = antenna.and_then(|a| a.azimuth_deg).is_some_and(|az| {
        ((g.bearing_deg - az + 180.0).rem_euclid(360.0) - 180.0).abs() > SECTOR_DEG
    });
    round_score(if behind { term / 2.0 } else { term })
}

/// `score` to [`ORIGIN_SCORE_DECIMALS`] places, so equal sums of the terms compare
/// equal whatever order f32 added them in.
fn round_score(score: f32) -> f32 {
    let scale = 10f32.powi(ORIGIN_SCORE_DECIMALS);
    (score * scale).round() / scale
}

/// `hz` in MHz without trailing zeros: `403.025`.
fn mhz(hz: Hz) -> String {
    let s = format!("{:.6}", hz.0 as f64 / 1e6);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One line for an answer (design 4.3): `<n> sites on <f> MHz: <licensee>, <site>
/// <d> km <agree> <score>, expected about <l> dBm; ...` naming the first
/// [`ORIGIN_SUMMARY_SITES`] (the distance left out when unknown, the level when the
/// register estimated none); `no licensed transmitter on <f> MHz` when nothing
/// is lit (whatever provider lit them). With nothing lit, the register's status
/// ([`OriginAnswer::register_status`]) speaks first: `register unreachable: <reason>`, or
/// `register could not list licences: <reason>; partial answer: <query>, ... failed` when
/// its candidates query failed. Else `register_rows` picks the words: `no register
/// provider` when none of the providers asked gives assignments, `register gave no rows`
/// when they returned none at all (an answer kept without a status, or an empty
/// register there), else `no licensed transmitter on <f> MHz`.
pub fn summary(a: &OriginAnswer) -> String {
    let f = mhz(a.band.center_hz);
    let Some(sites) = summary_sites(a) else {
        if let Some(status) = &a.register_status
            && let Some(reason) = status.licences_failed()
        {
            return match status.state {
                RegisterState::Unreachable => format!("register unreachable: {reason}"),
                _ => format!(
                    "register could not list licences: {reason}{}",
                    status_tail(status)
                ),
            };
        }
        return match a.register_rows {
            None => "no register provider".to_string(),
            Some(0) => "register gave no rows".to_string(),
            Some(_) => format!("no licensed transmitter on {f} MHz"),
        };
    };
    let n = a.origins.len();
    let noun = if n == 1 { "site" } else { "sites" };
    format!("{n} {noun} on {f} MHz: {sites}")
}

/// [`summary`]'s site list, `<licensee>, <site> <d> km <agree> <score>[, expected about
/// <l> dBm]; ...` for the
/// first [`ORIGIN_SUMMARY_SITES`] origins; `None` when nothing is lit.
fn summary_sites(a: &OriginAnswer) -> Option<String> {
    if a.origins.is_empty() {
        return None;
    }
    let sites: Vec<String> = a
        .origins
        .iter()
        .take(ORIGIN_SUMMARY_SITES)
        .map(|o| {
            let al = &o.allocation;
            let name: Vec<&str> = [al.licensee.as_deref(), al.site.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            let mut s = match name.is_empty() {
                true => al.service.clone(),
                false => name.join(", "),
            };
            if let Some(d) = al.distance_km {
                s.push_str(&format!(" {d:.0} km"));
            }
            let agree = match o.agree {
                Agree::Fits => "fits",
                Agree::Disagrees => "disagrees",
                Agree::Unknown => "unknown",
            };
            let level = al
                .expected_level_dbm
                .map(|l| format!(", {}", level_words(l)))
                .unwrap_or_default();
            format!("{s} {agree} {:.1}{level}", o.score)
        })
        .collect();
    Some(sites.join("; "))
}

/// What the node makes of `answer` against the signal `origins` was scored on (design
/// 3.3): `unknown` when the register could not be asked. Else, over the transmitter
/// candidates (only a transmitter can be the signal), a candidate *fits* when its origin
/// (by licence, site id and centre) has a width term above 0 and does not disagree on
/// modulation, and, with `measured_dbm` and an expected level, the two lie within
/// [`VERDICT_LEVEL_TOLERANCE_DB`]. `agrees` when a candidate in range (`InRange::Yes`)
/// fits; `disagrees` when some are in range and none fits; else the same two, `weak`,
/// over the candidates whose range the estimate cannot bound (`Possible`, or no
/// geometry at all: no position to measure from); else `unlicensed`. A partial answer
/// whose candidates query failed is `unknown` too (`register could not list licences:
/// <reason>`): `unlicensed` needs the candidates query's answer. Any other partial answer
/// names its failed queries at the end of the summary. An `agrees` summary on a candidate
/// that is one site of a same-frequency network ([`Candidate::network_sites`] over 1)
/// ends `; one of <n> sites sending it on this frequency (polarisation <p> here)`, the
/// brackets left out when the register holds no polarisation.
pub fn verdict(
    answer: &RegisterAnswer,
    origins: &OriginAnswer,
    measured_dbm: Option<f64>,
) -> Verdict {
    if answer.status.state == RegisterState::Unreachable {
        let reason = answer.status.reason.as_deref().unwrap_or("no reason given");
        return Verdict {
            kind: VerdictKind::Unknown,
            weak: false,
            summary: format!("register unreachable: {reason}"),
        };
    }
    // Without the candidates query's answer nothing is known about licences: never
    // "nothing licensed" (design 2, anti-goals).
    if let Some(reason) = answer.status.licences_failed() {
        return Verdict {
            kind: VerdictKind::Unknown,
            weak: false,
            summary: format!("register could not list licences: {reason}"),
        };
    }
    let origin_of = |c: &Candidate| {
        origins.origins.iter().find(|o| {
            let a = &o.allocation;
            a.licence_no.as_deref() == Some(c.licence.number.as_str())
                && a.site_id.as_deref() == Some(c.site.id.as_str())
                && row_center(a) == c.device.center_hz.0
        })
    };
    let fits = |c: &Candidate| {
        let Some(o) = origin_of(c) else {
            return false;
        };
        let level = match (measured_dbm, c.expected.as_ref().and_then(|e| e.level_dbm)) {
            (Some(m), Some(e)) => (m - e).abs() <= VERDICT_LEVEL_TOLERANCE_DB,
            _ => true,
        };
        o.terms.width > 0.0 && o.agree != Agree::Disagrees && level
    };
    let (mut strong, mut weak): (Vec<&Candidate>, Vec<&Candidate>) = (vec![], vec![]);
    for c in answer
        .candidates
        .iter()
        .filter(|c| c.device.role.as_deref() == Some("tx"))
    {
        match c.expected.as_ref().map(|e| e.in_range) {
            Some(InRange::Yes) => strong.push(c),
            Some(InRange::Possible) | None => weak.push(c),
            Some(InRange::No) => {}
        }
    }
    let pick = |set: &[&Candidate]| -> Option<(VerdictKind, usize)> {
        if set.is_empty() {
            return None;
        }
        Some(match set.iter().position(|c| fits(c)) {
            Some(i) => (VerdictKind::Agrees, i),
            None => (VerdictKind::Disagrees, 0),
        })
    };
    let (kind, weak, c) = match (pick(&strong), pick(&weak)) {
        (Some((k, i)), _) => (k, false, strong[i]),
        (None, Some((k, i))) => (k, true, weak[i]),
        (None, None) => {
            return Verdict {
                kind: VerdictKind::Unlicensed,
                weak: false,
                summary: format!("{}{}", unlicensed_summary(answer), partial_tail(answer)),
            };
        }
    };
    let holder = c
        .holder
        .name
        .clone()
        .unwrap_or_else(|| format!("licence {}", c.licence.number));
    let emission = c
        .device
        .emission_decoded
        .as_ref()
        .map(emission_words)
        .or_else(|| c.device.emission.clone())
        .unwrap_or_else(|| "an unstated emission".into());
    let mut summary = match kind {
        VerdictKind::Agrees => {
            let parts: Vec<String> = [
                Some(holder),
                c.site.name.clone(),
                Some(emission),
                c.geometry
                    .as_ref()
                    .map(|g| format!("{:.0} km", g.distance_km)),
            ]
            .into_iter()
            .flatten()
            .collect();
            // One site of a same-frequency network: the register cannot say which of
            // them was heard, and the polarisation is what may.
            let network = match c.network_sites {
                n if n > 1 => format!(
                    "; one of {n} sites sending it on this frequency{}",
                    c.device
                        .polarisation
                        .as_deref()
                        .map(|p| format!(" (polarisation {p} here)"))
                        .unwrap_or_default()
                ),
                _ => String::new(),
            };
            format!("register agrees: {}{network}", parts.join(", "))
        }
        _ => {
            let label = match origins.modulation.is_empty() {
                true => "unknown".to_string(),
                false => origins.modulation.join("/"),
            };
            let width = origins.band.bandwidth_hz.0 as f64 / 1e3;
            format!(
                "register disagrees: licensed here as {emission} ({holder}); measured {label}, \
                 {width:.1} kHz"
            )
        }
    };
    if weak {
        summary.push_str(match c.expected {
            Some(_) => " (range cannot be bounded on this band)",
            None => " (range not known: no position to measure from)",
        });
    }
    summary.push_str(&partial_tail(answer));
    Verdict {
        kind,
        weak,
        summary,
    }
}

/// `nothing licensed in range; the band is <primary services>`, every service when the
/// plan names no primary one, and `; <n> area-wide licence(s) cover it` when there are
/// area candidates.
fn unlicensed_summary(answer: &RegisterAnswer) -> String {
    let services = |primary_only: bool| {
        let mut names: Vec<&str> = Vec::new();
        for s in answer.plan.iter().flat_map(|p| p.services.iter()) {
            if (s.primary || !primary_only) && !names.contains(&s.name.as_str()) {
                names.push(&s.name);
            }
        }
        names
    };
    let mut names = services(true);
    if names.is_empty() {
        names = services(false);
    }
    let mut out = match names.is_empty() {
        true => "nothing licensed in range; the register gave no band plan".to_string(),
        false => format!(
            "nothing licensed in range; the band is {}",
            names.join(", ")
        ),
    };
    match answer.area_candidates.len() {
        0 => {}
        1 => out.push_str("; 1 area-wide licence covers it"),
        n => out.push_str(&format!("; {n} area-wide licences cover it")),
    }
    out
}

/// `; partial answer: <query>, <query> failed` for a partial answer, else nothing.
fn partial_tail(answer: &RegisterAnswer) -> String {
    status_tail(&answer.status)
}

/// [`partial_tail`] of a register status.
fn status_tail(status: &RegisterStatus) -> String {
    if status.state != RegisterState::Partial {
        return String::new();
    }
    let names: Vec<&str> = status.failed.iter().map(|f| f.query.as_str()).collect();
    format!("; partial answer: {} failed", names.join(", "))
}

/// The newest evidence in a tally (design 4.3): the newest `last_ns` of the keys with
/// an own frame (`from > 0`), graded `from`, when any has one; else the newest of all,
/// graded `to`; `None` for an empty tally. A key's `last_ns` spans both grades.
pub fn heard_of(stations: &BTreeMap<String, StationSeen>) -> Option<Heard> {
    let newest = |grade, keep: fn(&StationSeen) -> bool| {
        stations
            .values()
            .filter(|s| keep(s))
            .map(|s| s.last_ns.0)
            .max()
            .map(|t| Heard {
                last_ns: Timestamp(t),
                grade,
            })
    };
    newest(Grade::From, |s| s.from > 0).or_else(|| newest(Grade::To, |_| true))
}

/// Copy `stations` into `a` and set every origin's `heard` from it ([`heard_of`]):
/// every origin of an answer is a transmitter row.
pub fn apply_stations(a: &mut OriginAnswer, stations: &BTreeMap<String, StationSeen>) {
    let heard = heard_of(stations);
    a.stations = stations.clone();
    for o in &mut a.origins {
        o.heard = heard;
    }
}

/// One line for an answer with a station tally (design 4.3): `<k> ground station[s] on
/// <f> MHz: <entries>; <tail>`. The entries name the first [`ORIGIN_SUMMARY_SITES`]
/// keys by descending `from + to` (ties by key): `<key> heard <n> frames` for a key
/// with an own frame, else `<key> addressed by <n> frames`, the anonymous key
/// ([`STATION_ANONYMOUS`]) reading `uplinks heard <n> frames` (`1 frame` for one, in
/// every form). The tail is
/// [`summary`]'s site list, or [`summary`] whole when nothing is lit. [`summary`]
/// itself with an empty tally.
pub fn station_summary(a: &OriginAnswer) -> String {
    if a.stations.is_empty() {
        return summary(a);
    }
    let total = |s: &StationSeen| u64::from(s.from) + u64::from(s.to);
    let mut keys: Vec<(&String, &StationSeen)> = a.stations.iter().collect();
    keys.sort_by(|(x, s), (y, t)| total(t).cmp(&total(s)).then_with(|| x.cmp(y)));
    let entries: Vec<String> = keys
        .iter()
        .take(ORIGIN_SUMMARY_SITES)
        .map(|(k, s)| match (k.as_str(), s.from > 0) {
            (STATION_ANONYMOUS, _) => format!("uplinks heard {}", frames(s.from)),
            (_, true) => format!("{k} heard {}", frames(s.from)),
            (_, false) => format!("{k} addressed by {}", frames(s.to)),
        })
        .collect();
    let k = a.stations.len();
    let noun = if k == 1 { "station" } else { "stations" };
    let tail = summary_sites(a).unwrap_or_else(|| summary(a));
    format!(
        "{k} ground {noun} on {} MHz: {}; {tail}",
        mhz(a.band.center_hz),
        entries.join(", ")
    )
}

/// `1 frame`, `<n> frames`.
fn frames(n: u32) -> String {
    match n {
        1 => "1 frame".to_string(),
        n => format!("{n} frames"),
    }
}

/// How long a tally's repeats wait for their write, from the run's last write, ms
/// (design 4.3): a new key or a grade rise is written at once.
pub const STATION_REPUBLISH_MS: u64 = 60_000;

/// A job's fixed-station tally in its entry (design 4.2): `seen` as it will be written
/// to `job_context.stations`, `dirty` while it holds counts not written yet, when this
/// run last wrote it (`None` before its first write) and whether a throttle timer is
/// armed (one per job at most). A new entry, on every launch, seeds `seen` from the
/// record's context ([`StationTally::seeded`]), so the counts are the job's, not the run's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StationTally {
    pub seen: BTreeMap<String, StationSeen>,
    pub dirty: bool,
    pub written_ns: Option<Timestamp>,
    pub timer_armed: bool,
}

impl StationTally {
    /// The tally of a record whose context is `context`: its `stations` and its kept
    /// answer's (`origins.stations`, which a fresh lookup persists from the tally in
    /// memory, so it can be ahead of `stations`) merged key by key, field by field
    /// ([`merge_seen`]), so a restart never seeds a count lower than one written; either
    /// one empty when absent or when it does not parse. Clean, never written by this run.
    pub fn seeded(context: &serde_json::Value) -> StationTally {
        let parse = |v: Option<&serde_json::Value>| -> BTreeMap<String, StationSeen> {
            v.and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default()
        };
        let mut seen = parse(context.get("stations"));
        let kept = parse(context.get("origins").and_then(|o| o.get("stations")));
        for (k, s) in kept {
            seen.entry(k)
                .and_modify(|have| *have = merge_seen(have, &s))
                .or_insert(s);
        }
        StationTally {
            seen,
            ..StationTally::default()
        }
    }
}

/// What a launch of `rec` carries of the job's last run, whose record is `old` (`None`
/// for a job with no entry): the station tally is the job's, and the last run's entry
/// holds the newest one (its supervisor's flush may postdate the copy of the record a
/// relaunch carries, a `job_retune`'s), so `old`'s `stations` and kept `origins`
/// replace `rec`'s. A run whose band does not hold `old`'s centre (a retune off the
/// band) hears other stations: it carries no tally, its `stations` dropped and its kept
/// answer's `heard` and `stations` cleared ([`apply_stations`] with none), the answer
/// itself kept. A re-centre within the band keeps everything. Nothing for a context
/// that is not an object.
pub fn carry_stations(old: Option<&JobRecord>, rec: &mut JobRecord) {
    let Some(old) = old else {
        return;
    };
    let off_band = {
        let (c, half) = (rec.tuning.center_hz.0, rec.tuning.bandwidth_hz.0 / 2);
        old.tuning.center_hz.0.abs_diff(c) > half
    };
    let Some(ctx) = rec.context.as_object_mut() else {
        return;
    };
    for k in ["stations", "origins"] {
        if let Some(v) = old.context.get(k) {
            ctx.insert(k.into(), v.clone());
        }
    }
    if !off_band {
        return;
    }
    ctx.remove("stations");
    let Some(kept) = ctx.get_mut("origins") else {
        return;
    };
    match serde_json::from_value::<OriginAnswer>(kept.clone()) {
        Ok(mut a) => {
            apply_stations(&mut a, &BTreeMap::new());
            *kept = serde_json::to_value(&a).expect("an origin answer serialises");
        }
        // Not an answer: at least nothing of it seeds the tally.
        Err(_) => {
            if let Some(o) = kept.as_object_mut() {
                o.remove("stations");
            }
        }
    }
}

/// Two records of one station merged field by field: the larger `from` and `to`, the
/// earlier `first_ns`, the later `last_ns`.
pub fn merge_seen(a: &StationSeen, b: &StationSeen) -> StationSeen {
    StationSeen {
        from: a.from.max(b.from),
        to: a.to.max(b.to),
        first_ns: Timestamp(a.first_ns.0.min(b.first_ns.0)),
        last_ns: Timestamp(a.last_ns.0.max(b.last_ns.0)),
    }
}

/// What a counted frame asks of the tally's write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteNow {
    /// Write now.
    Now,
    /// Arm the job's timer to write after this long.
    Arm(Duration),
    /// A write is due anyway (the timer is armed), or the frame is not the run's.
    Later,
}

/// The throttle of design 4.3 for a frame just counted into `tally` (dirty): a new key
/// or a grade rise writes now; else, with the timer armed, later; else now when this run
/// has not written yet or wrote [`STATION_REPUBLISH_MS`] ago or more; else arm the
/// timer for the rest of the window (the whole window for a clock that went back).
pub fn decide(
    tally: &StationTally,
    key_is_new: bool,
    grade_rose: bool,
    now: Timestamp,
) -> WriteNow {
    if key_is_new || grade_rose {
        return WriteNow::Now;
    }
    if tally.timer_armed {
        return WriteNow::Later;
    }
    let Some(written) = tally.written_ns else {
        return WriteNow::Now;
    };
    let window = Duration::from_millis(STATION_REPUBLISH_MS);
    let since = Duration::from_nanos(now.0.saturating_sub(written.0));
    match window.checked_sub(since) {
        Some(left) if !left.is_zero() => WriteNow::Arm(left),
        _ => WriteNow::Now,
    }
}

/// The tally key a station field's value names: a string trimmed, a number as printed;
/// `None` for a blank string, a missing field or any other value.
fn station_key(v: Option<&serde_json::Value>) -> Option<String> {
    match v? {
        serde_json::Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// How `event` counts in a tally by the row's `station` rule (design 4.2): an event
/// matching `when` is the station's own frame, `from` under the `key` field's value
/// ([`STATION_ANONYMOUS`] with no `key`, or a missing or blank one); any other event with
/// a non-blank `addressed` field is `to` under that value; else nothing.
pub fn station_frame(
    station: &crate::modes::Station,
    event: &serde_json::Value,
) -> Option<(String, Grade)> {
    if station.matches(event) {
        let key = station.key.as_ref().and_then(|k| station_key(event.get(k)));
        return Some((
            key.unwrap_or_else(|| STATION_ANONYMOUS.to_string()),
            Grade::From,
        ));
    }
    let to = station_key(event.get(station.addressed.as_ref()?))?;
    Some((to, Grade::To))
}

/// Count one frame of `grade` at `t` under `key` in `seen`; whether the key is new, and
/// whether a known key's grade rose (its first own frame).
pub fn count(
    seen: &mut BTreeMap<String, StationSeen>,
    key: &str,
    grade: Grade,
    t: Timestamp,
) -> (bool, bool) {
    let new = !seen.contains_key(key);
    let s = seen.entry(key.to_string()).or_insert(StationSeen {
        from: 0,
        to: 0,
        first_ns: t,
        last_ns: t,
    });
    let rose = !new && grade == Grade::From && s.from == 0;
    match grade {
        Grade::From => s.from = s.from.saturating_add(1),
        Grade::To => s.to = s.to.saturating_add(1),
    }
    s.first_ns = Timestamp(s.first_ns.0.min(t.0));
    s.last_ns = Timestamp(s.last_ns.0.max(t.0));
    (new, rose)
}

/// Confirm every origin whose `callsign` equals `value` (both trimmed, case ignored):
/// each one's score becomes 1 and `confirmed` `{field, value}`, its terms stay. The
/// indices of those origins, in answer order; empty, changing nothing, when none
/// matches. The order is left as it was: a caller re-sorts if the order matters.
pub fn confirm(a: &mut OriginAnswer, field: &str, value: &str) -> Vec<usize> {
    let want = value.trim();
    let mut hit = Vec::new();
    for (i, o) in a.origins.iter_mut().enumerate() {
        let matches = o
            .allocation
            .callsign
            .as_deref()
            .is_some_and(|c| c.trim().eq_ignore_ascii_case(want));
        if matches {
            o.score = 1.0;
            o.confirmed = Some(Confirmed {
                field: field.to_string(),
                value: value.to_string(),
            });
            hit.push(i);
        }
    }
    hit
}

/// The identity an event's `identity.field` value `v` carries (design 4.6): a string,
/// trimmed, upper-cased, with an AX.25 `-N` SSID suffix (`N` digits) removed when
/// `strip` is `ssid`; `None` for a non-string or a value left blank.
pub fn identity_value(identity: &Identity, v: &serde_json::Value) -> Option<String> {
    let mut s = v.as_str()?.trim();
    if identity.strip.as_deref() == Some("ssid")
        && let Some((call, n)) = s.rsplit_once('-')
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
    {
        s = call.trim_end();
    }
    (!s.is_empty()).then(|| s.to_ascii_uppercase())
}

/// [`confirm`] `value` (from the event field `field`) in `a`, then re-sort `a` so the
/// confirmed origins, score 1, lead. The republished `summary`,
/// `confirmed <value>: <licensee>, <site>` naming the first confirmed origin after the
/// sort (the parts its row has; its service when it has neither). `None`, changing
/// nothing, when no origin's callsign is `value`, or when every one whose callsign is
/// already has `confirmed.value` `value` (a repeat changes nothing).
pub fn confirm_identity(a: &mut OriginAnswer, field: &str, value: &str) -> Option<String> {
    let want = value.trim();
    let mut matching = a.origins.iter().filter(|o| {
        o.allocation
            .callsign
            .as_deref()
            .is_some_and(|c| c.trim().eq_ignore_ascii_case(want))
    });
    if matching.all(|o| o.confirmed.as_ref().is_some_and(|c| c.value == value)) {
        // No origin matches (`all` of none), or every match is confirmed already.
        return None;
    }
    confirm(a, field, value);
    a.origins.sort_by(origin_order);
    let al = &a
        .origins
        .iter()
        .find(|o| o.confirmed.as_ref().is_some_and(|c| c.value == value))?
        .allocation;
    let name: Vec<&str> = [al.licensee.as_deref(), al.site.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let name = match name.is_empty() {
        true => al.service.clone(),
        false => name.join(", "),
    };
    Some(format!("confirmed {value}: {name}"))
}

/// Re-apply to `fresh` each confirmation `kept` holds ([`confirm`] by its field and
/// value), then re-sort `fresh` when any landed: a fresh lookup replacing a kept answer
/// does not lose an identity confirmed while it was out.
pub fn carry_confirmed(kept: &OriginAnswer, fresh: &mut OriginAnswer) {
    let mut hit = false;
    for c in kept.origins.iter().filter_map(|o| o.confirmed.as_ref()) {
        hit |= !confirm(fresh, &c.field, &c.value).is_empty();
    }
    if hit {
        fresh.origins.sort_by(origin_order);
    }
}

/// Job kinds with no band to look up: the refusal names the kind.
pub const ORIGIN_NO_BAND_KINDS: [&str; 3] = ["mix", "spectrum", "scan"];

/// The refusal of an `origin_lookup` given both forms, neither, or a part of the band.
const ORIGIN_FORMS: &str = "origin_lookup: give job, or source, center_hz and bandwidth_hz";

/// The layer-1 labels a job states by what it runs (design 4.2): a decoder row's
/// `modulation`; a demodulator's kind (`fm_demod`/`nbfm_demod` → `fm`, `am_demod` →
/// `am`, `ssb_demod` → `ssb`, `wfm_demod` → `wfm`); a `bits` or `graph` job's chain
/// demodulator (`fsk_demod` → `fsk`, `psk_demod` → `psk`, `ook_demod` → `ook`); else
/// none (unknown).
pub fn job_modulation(rec: &JobRecord, modes: &ModeRegistry) -> Vec<String> {
    // A demodulator row's `modulation` lists the labels it is offered for; the job
    // itself reads the one it demodulates, below.
    if let Some(m) = modes
        .get(&rec.kind)
        .filter(|m| m.role() == crate::modes::Role::Decoder)
    {
        return m.row.modulation.clone();
    }
    let label = match rec.kind.as_str() {
        "fm_demod" | "nbfm_demod" => Some("fm"),
        "am_demod" => Some("am"),
        "ssb_demod" => Some("ssb"),
        "wfm_demod" => Some("wfm"),
        k if k == BITS_KIND || k == GRAPH_KIND => {
            rec.graph.nodes.iter().find_map(|n| match n.kind.as_str() {
                "fsk_demod" => Some("fsk"),
                "psk_demod" => Some("psk"),
                "ook_demod" => Some("ook"),
                _ => None,
            })
        }
        _ => None,
    };
    label.map(|l| vec![l.to_string()]).unwrap_or_default()
}

/// The modulation a measurement gives the origin query from its layer-1 `label`
/// (`fm`, `fsk`, ...): that label, none for no label or for `noise`.
pub fn measured_modulation(label: Option<&str>) -> Vec<String> {
    label
        .filter(|l| *l != "noise")
        .map(|l| vec![l.to_string()])
        .unwrap_or_default()
}

impl Inner {
    /// `c` with its origins scored from `d` ([`origins_of`]), the band `center_hz` and
    /// `bandwidth_hz` of `source` (`d` was fetched for), the modulation `c` measured
    /// ([`measured_modulation`]), and `d`'s register answer with its verdict
    /// ([`judged`]). A `source` the node no longer has reads as local ([`vantage_for`]).
    pub(crate) fn score_classification(
        &self,
        mut c: Classification,
        source: &SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        d: &Described,
    ) -> Classification {
        let q = OriginQuery {
            source: source.clone(),
            center_hz,
            bandwidth_hz,
            modulation: measured_modulation(
                c.labels
                    .iter()
                    .find(|l| l.layer == 1)
                    .map(|l| l.name.as_str()),
            ),
            symbol_rate_baud: None,
            job: None,
            at: now(),
        };
        let origins = origins_of(&q, d);
        c.register = judged(d, &origins);
        c.origins = Some(origins);
        c
    }

    /// [`crate::ops::classify_capture`] with the origins and the register answer from one
    /// lookup ([`described`]) of the capture's own source and band.
    pub(crate) async fn classify_capture_scored(
        &self,
        rec: &CaptureRecord,
    ) -> Result<Classification, String> {
        let set = self.classifiers.read().unwrap().clone();
        let c = crate::ops::classify_capture(&set, rec).await?;
        let d = described(self, &rec.source, rec.center_hz, rec.bandwidth_hz).await;
        Ok(self.score_classification(c, &rec.source, rec.center_hz, rec.bandwidth_hz, &d))
    }
}

impl Node {
    /// [`described`] from this node.
    pub(crate) async fn described(
        &self,
        source: &SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
    ) -> Described {
        described(&self.inner, source, center_hz, bandwidth_hz).await
    }

    /// [`Inner::score_classification`].
    pub(crate) fn score_classification(
        &self,
        c: Classification,
        source: &SourceId,
        center_hz: Hz,
        bandwidth_hz: Hz,
        d: &Described,
    ) -> Classification {
        self.inner
            .score_classification(c, source, center_hz, bandwidth_hz, d)
    }

    /// [`Inner::classify_capture_scored`].
    pub(crate) async fn classify_capture_scored(
        &self,
        rec: &CaptureRecord,
    ) -> Result<Classification, String> {
        self.inner.classify_capture_scored(rec).await
    }

    /// The `origin_lookup` op (design 4.2): by `job` alone, or by `source`, `center_hz`
    /// and `bandwidth_hz` together (anything else is refused, [`ORIGIN_FORMS`]). The band
    /// form only answers, `modulation` `None` reading as unknown, and refuses a source
    /// the node does not have ([`NodeError::UnknownSource`]) and a band of no width. The
    /// job form reads the band from the job ([`Inner::origin_job`]), publishes the answer
    /// and keeps it.
    pub async fn origin_lookup(
        &self,
        job: Option<JobId>,
        source: Option<SourceId>,
        center_hz: Option<Hz>,
        bandwidth_hz: Option<Hz>,
        modulation: Option<Vec<String>>,
    ) -> Result<OriginAnswer, NodeError> {
        match (job, source, center_hz, bandwidth_hz) {
            (Some(job), None, None, None) => self.inner.origin_job(&job, modulation).await,
            (None, Some(source), Some(center_hz), Some(bandwidth_hz)) => {
                if self.inner.port(&source).is_none() {
                    return Err(NodeError::UnknownSource(source));
                }
                if bandwidth_hz.0 == 0 {
                    return Err(NodeError::Other(
                        "origin_lookup: a band of no width".to_string(),
                    ));
                }
                let q = OriginQuery {
                    source,
                    center_hz,
                    bandwidth_hz,
                    modulation: modulation.unwrap_or_default(),
                    symbol_rate_baud: None,
                    job: None,
                    at: now(),
                };
                Ok(origins(&self.inner, &q).await)
            }
            _ => Err(NodeError::Other(ORIGIN_FORMS.to_string())),
        }
    }
}

impl Inner {
    /// The job form of `origin_lookup`: the band is the job's `tuning` (an attached
    /// job copies its input's; a `bits` job's is its capture's, and the vantage is the
    /// capture's source, `context.bits.source`, its symbol rate the plan's);
    /// `modulation` `None` is [`job_modulation`]. The answer is published as one
    /// `origin` event ([`Inner::publish_origin`]) and merged into the job's context as
    /// `origins`. `UnknownJob` for a job the node does not know; `Other` for a kind in
    /// [`ORIGIN_NO_BAND_KINDS`] or a band of no width.
    async fn origin_job(
        &self,
        id: &JobId,
        modulation: Option<Vec<String>>,
    ) -> Result<OriginAnswer, NodeError> {
        let rec = self
            .jobs
            .lock()
            .unwrap()
            .get(id)
            .map(|e| e.record.clone())
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        if ORIGIN_NO_BAND_KINDS.contains(&rec.kind.as_str()) || rec.tuning.bandwidth_hz.0 == 0 {
            return Err(NodeError::Other(format!(
                "origin_lookup: a {} job has no band",
                rec.kind
            )));
        }
        let bits = (rec.kind == BITS_KIND)
            .then(|| rec.context.get("bits"))
            .flatten();
        let source = bits
            .and_then(|b| serde_json::from_value::<SourceId>(b["source"].clone()).ok())
            .unwrap_or_else(|| rec.source.clone());
        let symbol_rate_baud =
            bits.and_then(|b| serde_json::from_value::<Baud>(b["symbol_rate_baud"].clone()).ok());
        let q = OriginQuery {
            source,
            center_hz: rec.tuning.center_hz,
            bandwidth_hz: rec.tuning.bandwidth_hz,
            modulation: modulation.unwrap_or_else(|| job_modulation(&rec, &self.modes())),
            symbol_rate_baud,
            job: Some(id.clone()),
            at: now(),
        };
        let mut a = origins(self, &q).await;
        // The job's tally as it stands, so the first answer is already marked `heard`.
        apply_stations(&mut a, &self.stations_of(id));
        self.keep_origin(&rec.id, &rec.source, &a)
    }

    /// Merge `a` into job `id`'s context as `origins`, then publish it as one `origin`
    /// event (design 4.3) on the job's event output, and so on its source's feed; nothing
    /// is published when the merge fails (the job is gone). A job with no event output
    /// registered now (an audio demodulator, a job that ended) publishes on a stream
    /// registered for the one frame, with the job's provenance, so the feed still
    /// carries it. `source` is the job's own source.
    /// The kept answer's confirmations carry over ([`carry_confirmed`]), so one that
    /// landed during the register round trip is not lost; the answer as kept.
    pub(super) fn keep_origin(
        &self,
        id: &JobId,
        source: &SourceId,
        a: &OriginAnswer,
    ) -> Result<OriginAnswer, NodeError> {
        let mut out = a.clone();
        self.update_origins(id, source, |kept| {
            if let Some(kept) = kept {
                carry_confirmed(&kept, &mut out);
            }
            Some((out.clone(), station_summary(&out)))
        })?;
        Ok(out)
    }

    /// Under one hold of the jobs lock: hand `update` job `id`'s kept `origins` (`None`
    /// when there are none, or they do not parse) and, when it gives an answer and a
    /// summary, keep that answer as `origins` (persisted) and publish it as one `origin`
    /// event ([`Inner::publish_origin`]). Holding the lock throughout, a lookup and a
    /// confirmation never overwrite each other, and the frames go out in the order the
    /// context changed. `Ok(false)` when `update` gave nothing; `UnknownJob` for a job
    /// the node does not know; a failed persist publishes nothing.
    fn update_origins(
        &self,
        id: &JobId,
        source: &SourceId,
        update: impl FnOnce(Option<OriginAnswer>) -> Option<(OriginAnswer, String)>,
    ) -> Result<bool, NodeError> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs
            .get_mut(id)
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        self.update_origins_of(entry, id, source, update)
    }

    /// [`Inner::update_origins`] on job `id`'s `entry`, under the jobs lock the caller
    /// holds.
    fn update_origins_of(
        &self,
        entry: &mut super::JobEntry,
        id: &JobId,
        source: &SourceId,
        update: impl FnOnce(Option<OriginAnswer>) -> Option<(OriginAnswer, String)>,
    ) -> Result<bool, NodeError> {
        let kept = entry
            .record
            .context
            .get("origins")
            .and_then(|v| serde_json::from_value::<OriginAnswer>(v.clone()).ok());
        let Some((a, summary)) = update(kept) else {
            return Ok(false);
        };
        let ctx = &mut entry.record.context;
        if !ctx.is_object() {
            *ctx = serde_json::json!({});
        }
        let value = serde_json::to_value(&a).expect("an origin answer serialises");
        ctx.as_object_mut()
            .expect("context is an object")
            .insert("origins".into(), value);
        persist(&self.jobs_dir, &entry.record)?;
        let out = entry
            .outputs
            .iter()
            .find(|o| o.kind == StreamKind::Event && self.bus.receiver_count(&o.id).is_some())
            .map(|o| o.id.clone());
        self.publish_origin(out, id, source, &a, summary);
        Ok(true)
    }

    /// A decoded identity `value` (from the event field `field`) seen by job `id`
    /// (design 4.6): every kept origin whose callsign is `value` is confirmed
    /// ([`confirm_identity`]), the answer kept and republished with `summary`
    /// `confirmed <value>: <licensee>, <site>`; true then. False, changing nothing, for
    /// no kept `origins`, no match (confirm-only), or matches all confirmed by `value`
    /// already (a repeat).
    pub(super) fn confirm_origin(
        &self,
        id: &JobId,
        source: &SourceId,
        field: &str,
        value: &str,
    ) -> bool {
        self.update_origins(id, source, |kept| {
            let mut a = kept?;
            let summary = confirm_identity(&mut a, field, value)?;
            Some((a, summary))
        })
        .unwrap_or(false)
    }

    /// Count one frame of `grade` at `t_ns` under `key` in run `run` of job `id`'s tally
    /// (design 4.2), leaving it dirty, and decide its write ([`decide`], by the wall
    /// clock); an `Arm` marks the job's timer armed, so the caller spawns the one timer
    /// ([`Inner::arm_stations`]). `Later`, counting nothing, when the job is gone or a
    /// later run took its entry.
    pub(super) fn note_station(
        &self,
        id: &JobId,
        run: u64,
        key: &str,
        grade: Grade,
        t_ns: Timestamp,
    ) -> WriteNow {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(entry) = jobs.get_mut(id).filter(|e| e.run == run) else {
            return WriteNow::Later;
        };
        let tally = &mut entry.stations;
        let (new, rose) = count(&mut tally.seen, key, grade, t_ns);
        tally.dirty = true;
        let w = decide(tally, new, rose, now());
        if matches!(w, WriteNow::Arm(_)) {
            tally.timer_armed = true;
        }
        w
    }

    /// Write run `run` of job `id`'s tally when it is dirty (design 4.3): into
    /// `job_context.stations`, and, with a kept answer, onto that answer
    /// ([`apply_stations`]: `heard` and `stations`, its confirmations kept), which is
    /// republished with [`station_summary`]; one persist either way. With no kept answer
    /// nothing is published. False, changing nothing, for a clean tally, a job gone, or
    /// a run that is not the entry's (an older run never overwrites a newer tally); false
    /// too for a failed persist, reported in `persist_errors` and left dirty, so a later
    /// write retries (the window still runs from this attempt).
    pub(super) fn write_stations(&self, id: &JobId, run: u64, source: &SourceId) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(entry) = jobs
            .get_mut(id)
            .filter(|e| e.run == run && e.stations.dirty)
        else {
            return false;
        };
        let seen = entry.stations.seen.clone();
        let ctx = &mut entry.record.context;
        if !ctx.is_object() {
            *ctx = serde_json::json!({});
        }
        let value = serde_json::to_value(&seen).expect("a tally serialises");
        ctx.as_object_mut()
            .expect("context is an object")
            .insert("stations".into(), value);
        let kept = self.update_origins_of(entry, id, source, |kept| {
            let mut a = kept?;
            apply_stations(&mut a, &seen);
            let summary = station_summary(&a);
            Some((a, summary))
        });
        let written = match kept {
            Ok(true) => Ok(()),
            Ok(false) => persist(&self.jobs_dir, &entry.record),
            Err(e) => Err(e),
        };
        entry.stations.written_ns = Some(now());
        match written {
            Ok(()) => {
                entry.stations.dirty = false;
                true
            }
            Err(e) => {
                self.persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("job {}: stations: {e}", id.0));
                false
            }
        }
    }

    /// Job `id`'s station tally now (empty for a job the node does not know): what a
    /// fresh lookup by job answers with ([`Inner::origin_job`]).
    pub(super) fn stations_of(&self, id: &JobId) -> BTreeMap<String, StationSeen> {
        self.jobs
            .lock()
            .unwrap()
            .get(id)
            .map(|e| e.stations.seen.clone())
            .unwrap_or_default()
    }

    /// Run `run` of job `id`'s throttle timer (design 4.3): after `after`, unless `token`
    /// (the run's) is cancelled first, disarm the job's timer and write its tally
    /// ([`Inner::write_stations`], a no-op when it is clean). A cancelled run's timer does
    /// nothing: the supervisor flushes the tally at the run's end. Holds the node weakly.
    pub(super) fn arm_stations(
        inner: std::sync::Weak<Inner>,
        (id, run, source): (JobId, u64, SourceId),
        token: tokio_util::sync::CancellationToken,
        after: Duration,
    ) {
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = token.cancelled() => return,
                _ = tokio::time::sleep(after) => {}
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            if let Some(e) = inner
                .jobs
                .lock()
                .unwrap()
                .get_mut(&id)
                .filter(|e| e.run == run)
            {
                e.stations.timer_armed = false;
            }
            inner.write_stations(&id, run, &source);
        });
    }

    /// Publish `a` as one `origin` event on `out`, the job's event output, or, with none
    /// (an audio demodulator, a job that ended), on a stream registered for the one frame
    /// with the job's provenance, so the source's feed still carries it.
    fn publish_origin(
        &self,
        out: Option<StreamId>,
        id: &JobId,
        source: &SourceId,
        a: &OriginAnswer,
        summary: String,
    ) {
        let payload = serde_json::json!({
            "protocol": "origin",
            "job": id.0,
            "source": a.source.0,
            "band": a.band,
            "modulation": a.modulation,
            "from": a.from,
            "from_note": a.from_note,
            "origins": a.origins,
            "providers": a.providers,
            "register_rows": a.register_rows,
            "receivers": a.receivers,
            "plans": a.plans,
            "reach": a.reach,
            "stations": a.stations,
            "summary": summary,
            "t_ns": a.t_ns.0,
        });
        let prov = Provenance {
            source: source.clone(),
            job: Some(id.clone()),
            channel: None,
            span: Span {
                start_ns: a.t_ns,
                end_ns: a.t_ns,
            },
        };
        let (stream, transient) = match out {
            Some(s) => (s, false),
            None => (self.bus.register(StreamKind::Event, prov.clone()), true),
        };
        self.bus
            .publish(Frame::new(stream.clone(), prov, Payload::Event(payload)));
        if transient {
            self.bus.unregister(&stream);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emission::parse_emission;
    use crate::modes::score::DESIGNATOR_LABELS;
    use crate::port::{IqReceiver, Port, PortError, Tuning};
    use crate::types::{Capabilities, Claim, PositionFrom, SampleFormat, SourcePosition};
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};

    const CENTER: u64 = 403_025_000;

    fn tx(emission: Option<&str>, bw: Option<u64>, center: u64, km: Option<f64>) -> Allocation {
        Allocation {
            provider: "acma".into(),
            region: "AU".into(),
            min_hz: Hz(center),
            max_hz: Hz(center),
            service: "Land Mobile".into(),
            note: None,
            kind: Some("assignment".into()),
            licensee: Some("Example Water Authority".into()),
            site: Some("Example Hill".into()),
            site_id: None,
            lat: Some(-27.35),
            lon: Some(153.08),
            distance_km: km,
            bearing_deg: km.map(|_| 315.0),
            power_w: None,
            eirp_w: None,
            expected_level_dbm: None,
            center_hz: Some(Hz(center)),
            bandwidth_hz: bw.map(Hz),
            licence_no: Some("0000001".into()),
            callsign: None,
            role: Some("tx".into()),
            emission: emission.map(str::to_string),
            emission_decoded: emission.and_then(parse_emission),
            as_of: None,
        }
    }

    fn q(modulation: &[&str], center: u64, bw: u64) -> OriginQuery {
        OriginQuery {
            source: SourceId("radio".into()),
            center_hz: Hz(center),
            bandwidth_hz: Hz(bw),
            modulation: modulation.iter().map(|m| m.to_string()).collect(),
            symbol_rate_baud: None,
            job: None,
            at: Timestamp(0),
        }
    }

    fn reach(km: Option<f64>) -> Reach {
        Reach {
            km,
            class: crate::reach::ReachClass::Uhf,
            antenna: "discone".into(),
            note: None,
        }
    }

    fn demo_station() -> Station {
        Station {
            lat: -27.3842,
            lon: 153.1175,
            alt_m: 4.0,
            region: "AU".into(),
            antennas: vec![],
        }
    }

    fn empty_answer(origins: Vec<Origin>, register_rows: Option<u32>) -> OriginAnswer {
        OriginAnswer {
            origins,
            band: SignalBand {
                center_hz: Hz(CENTER),
                bandwidth_hz: Hz(12_500),
            },
            source: SourceId("radio".into()),
            modulation: vec![],
            symbol_rate_baud: None,
            from: None,
            from_note: None,
            providers: register_rows.map_or_else(Vec::new, |_| vec!["acma".into()]),
            register_rows,
            receivers: 0,
            plans: 0,
            reach: None,
            t_ns: Timestamp(0),
            stations: BTreeMap::new(),
            register_status: None,
        }
    }

    #[test]
    fn the_frequency_gate_uses_the_designator_width_then_the_row_width_then_zero() {
        let band = q(&[], CENTER, 12_500);
        // 16K0: 8000 + 6250 >= 10000.
        assert!(
            score_row(
                &tx(Some("16K0F1D"), None, CENTER + 10_000, None),
                &band,
                None,
                None,
                None
            )
            .is_some()
        );
        // The designator wins over the row's own width.
        assert!(
            score_row(
                &tx(Some("16K0F1D"), Some(1_000), CENTER + 10_000, None),
                &band,
                None,
                None,
                None
            )
            .is_some()
        );
        // The row's width when there is no designator: 10000 + 6250 >= 10000.
        assert!(
            score_row(
                &tx(None, Some(20_000), CENTER + 10_000, None),
                &band,
                None,
                None,
                None
            )
            .is_some()
        );
        // No width at all: 0 + 6250 < 7000.
        assert!(
            score_row(
                &tx(None, None, CENTER + 7_000, None),
                &band,
                None,
                None,
                None
            )
            .is_none()
        );
        assert!(
            score_row(
                &tx(None, None, CENTER + 6_000, None),
                &band,
                None,
                None,
                None
            )
            .is_some()
        );
        assert!(
            score_row(
                &tx(None, None, CENTER - 6_000, None),
                &band,
                None,
                None,
                None
            )
            .is_some()
        );
    }

    #[test]
    fn width_grades_are_0_4_0_2_0_and_0_1() {
        let band = q(&[], CENTER, 12_500);
        let width = |bw: Option<u64>| {
            score_row(&tx(None, bw, CENTER, None), &band, None, None, None)
                .unwrap()
                .terms
                .width
        };
        assert_eq!(width(Some(12_500)), ORIGIN_WIDTH_FULL);
        assert_eq!(width(Some(37_500)), ORIGIN_WIDTH_HALF);
        assert_eq!(width(Some(100_000)), 0.0);
        assert_eq!(width(None), ORIGIN_WIDTH_NONE);
        assert_eq!(
            (ORIGIN_WIDTH_FULL, ORIGIN_WIDTH_HALF, ORIGIN_WIDTH_NONE),
            (0.4, 0.2, 0.1)
        );
    }

    /// The field host's 2026-11-08 band lookup: a 200 kHz band measured at 97.893 MHz gave
    /// the on-channel 97.9 MHz station and the 97.7 MHz rows (193 kHz off, inside the gate
    /// only by their edge) the same 0.80. The width term is graded by how far the row's
    /// centre sits inside the gate, so the fitting site is the brightest.
    #[test]
    fn an_on_channel_row_outscores_one_that_only_overlaps_the_band_edge() {
        let band = q(&["fm"], 97_893_000, 200_000);
        let row = |center| {
            score_row(
                &tx(Some("200KF8E"), None, center, Some(10.0)),
                &band,
                Some(&reach(Some(100.0))),
                None,
                None,
            )
            .unwrap()
        };
        let on = row(97_900_000);
        let edge = row(97_700_000);
        assert_eq!(on.agree, Agree::Fits);
        assert_eq!(edge.agree, Agree::Fits);
        // 7 kHz off, against a 200 kHz reach: the width term barely moves.
        assert!(on.terms.width > 0.38, "{:?}", on.terms);
        // 193 kHz off, only just inside: next to nothing.
        assert!(edge.terms.width < 0.05, "{:?}", edge.terms);
        assert!(
            on.score > edge.score + 0.3,
            "{} vs {}",
            on.score,
            edge.score
        );
        // The other terms keep their weights (10 km of a 100 km reach: 0.19), and the
        // score stays rounded.
        assert_eq!((on.terms.modulation, on.terms.reach), (0.4, 0.19));
        assert_eq!((edge.terms.modulation, edge.terms.reach), (0.4, 0.19));
        assert_eq!(on.score, round_score(on.score));
        // At the band's centre the term is the full grade.
        assert_eq!(row(97_893_000).terms.width, ORIGIN_WIDTH_FULL);
    }

    /// A live FM lookup (2026-11-08): an on-channel station near the field host tied at 0.79
    /// with one near the edge of a 300 km reach. The reach term is graded by distance
    /// over the reach: full at the station, half at the limit, none beyond.
    #[test]
    fn the_near_on_channel_row_outranks_the_far_one_within_reach() {
        let band = q(&["wfm"], 97_893_000, 200_000);
        let r = reach(Some(300.0));
        let row = |km| {
            score_row(
                &tx(Some("200KF8E"), None, 97_900_000, Some(km)),
                &band,
                Some(&r),
                None,
                None,
            )
            .unwrap()
        };
        let (near, far) = (row(5.0), row(266.0));
        assert!(near.score > far.score, "{} vs {}", near.score, far.score);
        assert!(
            near.terms.reach > far.terms.reach,
            "{:?} {:?}",
            near.terms,
            far.terms
        );
        // Full at the station, half the term at the reach limit, none beyond.
        assert_eq!(row(0.0).terms.reach, ORIGIN_REACH_IN);
        assert_eq!(
            row(300.0).terms.reach,
            round_score(ORIGIN_REACH_IN * ORIGIN_REACH_FLOOR)
        );
        assert_eq!(row(301.0).terms.reach, 0.0);
        assert_eq!(row(150.0).terms.reach, 0.15);
        // The term and the score stay rounded.
        assert_eq!(far.terms.reach, round_score(far.terms.reach));
        assert_eq!(far.score, round_score(far.score));
        // A reach with no radius holds any known distance at the full term.
        let any = score_row(
            &tx(Some("200KF8E"), None, 97_900_000, Some(266.0)),
            &band,
            Some(&reach(None)),
            None,
            None,
        )
        .unwrap();
        assert_eq!(any.terms.reach, ORIGIN_REACH_IN);
    }

    #[test]
    fn modulation_fits_disagrees_unknown_against_each_letter() {
        let all: Vec<&str> = DESIGNATOR_LABELS
            .iter()
            .flat_map(|(_, l)| l.iter().copied())
            .collect();
        for (letter, labels) in DESIGNATOR_LABELS {
            let designator = format!("16K0{letter}3E");
            let row = tx(Some(&designator), None, CENTER, None);
            assert_eq!(row.emission_decoded.as_ref().unwrap().modulation, *letter);
            let fit = score_row(&row, &q(&[labels[0]], CENTER, 16_000), None, None, None).unwrap();
            assert_eq!(
                (fit.agree, fit.terms.modulation),
                (Agree::Fits, ORIGIN_MODULATION_FITS),
                "{letter}"
            );
            let other = all.iter().find(|l| !labels.contains(l)).unwrap();
            let bad = score_row(&row, &q(&[other], CENTER, 16_000), None, None, None).unwrap();
            assert_eq!(
                (bad.agree, bad.terms.modulation),
                (Agree::Disagrees, 0.0),
                "{letter}"
            );
            let none = score_row(&row, &q(&[], CENTER, 16_000), None, None, None).unwrap();
            assert_eq!(
                (none.agree, none.terms.modulation),
                (Agree::Unknown, ORIGIN_MODULATION_UNKNOWN)
            );
        }
        let bare = score_row(
            &tx(None, Some(16_000), CENTER, None),
            &q(&["fm"], CENTER, 16_000),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!((bare.agree, bare.terms.modulation), (Agree::Unknown, 0.2));
    }

    /// The field host's broadcast band lookups: layer 1 labels a broadcast FM station
    /// `wfm`, and an F8E (or F3E) row must agree with it rather than disagree. The other
    /// letters cover the labels layer 1 can emit for their emissions too: `A` keyed
    /// (A1A, A1D, A2D) reads as `ook`; `carrier` stays `N`'s alone.
    #[test]
    fn a_wfm_band_agrees_with_an_f8e_row_and_keyed_a_rows_with_ook() {
        let fits = |designator: &str, label: &str, bw: u64| {
            let row = tx(Some(designator), None, 97_900_000, Some(5.0));
            score_row(&row, &q(&[label], 97_900_000, bw), None, None, None)
                .unwrap()
                .agree
        };
        assert_eq!(fits("200KF8E", "wfm", 200_000), Agree::Fits);
        assert_eq!(fits("180KF3E", "wfm", 200_000), Agree::Fits);
        assert_eq!(fits("16K0A1D", "ook", 16_000), Agree::Fits);
        // A bare carrier (or a spur) does not agree with an AM row.
        assert_eq!(fits("12K5A3E", "carrier", 12_500), Agree::Disagrees);
        // Phase modulation and the sidebands still disagree with a broadcast label.
        assert_eq!(fits("16K0G3E", "wfm", 16_000), Agree::Disagrees);
        assert_eq!(fits("200KJ3E", "wfm", 200_000), Agree::Disagrees);
    }

    #[test]
    fn reach_scores_in_unknown_and_out() {
        let band = q(&[], CENTER, 12_500);
        let r = reach(Some(50.0));
        let term = |km: Option<f64>| {
            score_row(
                &tx(None, Some(12_500), CENTER, km),
                &band,
                Some(&r),
                None,
                None,
            )
            .unwrap()
            .terms
            .reach
        };
        assert_eq!(term(Some(0.0)), ORIGIN_REACH_IN);
        // 9 km of 50: 0.2 * (1 - 0.5 * 0.18).
        assert_eq!(term(Some(9.0)), 0.18);
        assert_eq!(term(None), ORIGIN_REACH_UNKNOWN);
        assert_eq!(term(Some(90.0)), 0.0);
        assert_eq!((ORIGIN_REACH_IN, ORIGIN_REACH_UNKNOWN), (0.2, 0.1));
        let full = score_row(
            &tx(Some("12K5F3E"), None, CENTER, Some(0.0)),
            &q(&["fm"], CENTER, 12_500),
            Some(&r),
            None,
            None,
        )
        .unwrap();
        assert!((full.score - 1.0).abs() < 1e-6, "{}", full.score);
    }

    #[test]
    fn a_width_less_row_lights_unknown() {
        let o = score_row(
            &tx(None, None, CENTER, None),
            &q(&["fm"], CENTER, 12_500),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(o.agree, Agree::Unknown);
        assert_eq!(o.terms.width, ORIGIN_WIDTH_NONE);
        assert!(o.confirmed.is_none());
    }

    #[test]
    fn a_receiver_or_plan_row_is_never_an_origin() {
        let mut rx = tx(None, Some(12_500), CENTER, None);
        rx.role = Some("rx".into());
        assert!(score_row(&rx, &q(&[], CENTER, 12_500), None, None, None).is_none());
        let mut plan = tx(None, Some(12_500), CENTER, None);
        plan.kind = Some("plan".into());
        assert!(score_row(&plan, &q(&[], CENTER, 12_500), None, None, None).is_none());
    }

    #[test]
    fn receivers_and_plans_are_counted_not_scored() {
        let mut rx = tx(None, Some(12_500), CENTER, None);
        rx.role = Some("rx".into());
        let mut plan = tx(None, None, CENTER, None);
        plan.kind = Some("plan".into());
        plan.role = None;
        let rows = vec![tx(None, Some(12_500), CENTER, None), rx, plan];
        let a = answer(
            &q(&[], CENTER, 12_500),
            rows,
            None,
            &Vantage::None("no station set"),
            vec!["acma".into()],
            None,
        );
        assert_eq!((a.origins.len(), a.receivers, a.plans), (1, 1, 1));
        assert_eq!(a.from_note.as_deref(), Some("no station set"));
        assert!(a.from.is_none());
    }

    #[test]
    fn dedup_keeps_the_best_and_the_cap_orders_best_then_nearest() {
        let band = q(&[], CENTER, 12_500);
        let rows = vec![
            tx(None, Some(100_000), CENTER, None),
            tx(None, Some(12_500), CENTER, None),
        ];
        let a = answer(
            &band,
            rows,
            None,
            &Vantage::None("no station set"),
            vec![],
            None,
        );
        assert_eq!(a.origins.len(), 1);
        assert_eq!(a.origins[0].terms.width, ORIGIN_WIDTH_FULL);

        let wide = q(&[], CENTER, 1_000_000);
        let rows: Vec<Allocation> = (0..60u64)
            .map(|i| {
                // Three widths (three scores), distances mixed with some unknown.
                let bw = [1_000_000, 300_000, 5_000_000][(i % 3) as usize];
                let km = (i % 4 != 0).then_some(((i * 7) % 23) as f64);
                tx(None, Some(bw), CENTER + i * 1_000, km)
            })
            .collect();
        let a = answer(
            &wide,
            rows,
            Some(reach(Some(500.0))),
            &Vantage::None("remote source without a position"),
            vec![],
            None,
        );
        assert_eq!(a.origins.len(), ORIGIN_SITES);
        assert_eq!(ORIGIN_SITES, 50);
        let mut ties = 0;
        for w in a.origins.windows(2) {
            assert!(w[0].score >= w[1].score);
            if w[0].score == w[1].score {
                ties += 1;
                match (w[0].allocation.distance_km, w[1].allocation.distance_km) {
                    (Some(x), Some(y)) => assert!(x <= y),
                    (None, Some(_)) => panic!("None before a distance"),
                    _ => {}
                }
            }
        }
        assert!(ties > 0);
    }

    #[test]
    fn confirm_sets_score_one_and_keeps_terms() {
        let band = q(&["fm"], CENTER, 12_500);
        let plain = score_row(
            &tx(None, Some(12_500), CENTER, None),
            &band,
            None,
            None,
            None,
        )
        .unwrap();
        let mut row = tx(Some("16K0F3E"), None, CENTER, Some(17.0));
        row.callsign = Some("XX4EX".into());
        let marked = score_row(&row, &band, None, None, None).unwrap();
        let mut a = empty_answer(vec![plain, marked.clone()], Some(2));
        let before = a.clone();
        assert!(confirm(&mut a, "callsign", "XX4ZZ").is_empty());
        assert_eq!(a, before);
        assert_eq!(confirm(&mut a, "callsign", " xx4ex "), vec![1]);
        assert_eq!(a.origins[1].score, 1.0);
        assert_eq!(a.origins[1].terms, marked.terms);
        assert_eq!(
            a.origins[1].confirmed,
            Some(Confirmed {
                field: "callsign".into(),
                value: " xx4ex ".into()
            })
        );
        assert_eq!(a.origins[0], before.origins[0]);
    }

    #[test]
    fn the_schemas_require_every_field_and_round_trip() {
        let schema = serde_json::to_value(schemars::schema_for!(OriginAnswer)).unwrap();
        let mut required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        required.sort_unstable();
        let mut props: Vec<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        props.sort_unstable();
        assert_eq!(required, props);
        assert_eq!(schema["properties"]["from"]["type"][1], "null");
        assert_eq!(schema["properties"]["stations"]["type"], "object");
        let origin = serde_json::to_value(schemars::schema_for!(Origin)).unwrap();
        assert!(
            origin["required"]
                .as_array()
                .unwrap()
                .contains(&"heard".into())
        );
        assert_eq!(origin["properties"]["heard"]["type"][1], "null");
        let query = serde_json::to_value(schemars::schema_for!(OriginQuery)).unwrap();
        assert_eq!(query["required"].as_array().unwrap().len(), 7);
        let band = q(&["fm"], CENTER, 12_500);
        let o = score_row(
            &tx(Some("16K0F3E"), None, CENTER, None),
            &band,
            None,
            None,
            None,
        )
        .unwrap();
        let a = answer(
            &band,
            vec![o.allocation.clone()],
            None,
            &Vantage::Station(demo_station()),
            vec!["acma".into()],
            None,
        );
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["origins"][0]["agree"], "fits");
        assert_eq!(v["from"]["kind"], "station");
        assert_eq!(serde_json::from_value::<OriginAnswer>(v).unwrap(), a);
        let mut extra = serde_json::to_value(&band).unwrap();
        extra["extra"] = 1.into();
        assert!(serde_json::from_value::<OriginQuery>(extra).is_err());
    }

    #[test]
    fn a_noise_or_missing_label_gives_no_modulation() {
        assert_eq!(measured_modulation(Some("fm")), vec!["fm".to_string()]);
        assert!(measured_modulation(Some("noise")).is_empty());
        assert!(measured_modulation(None).is_empty());
    }

    #[test]
    fn summary_has_four_forms() {
        let band = q(&["fm"], CENTER, 12_500);
        let near = tx(Some("12K5F3E"), None, CENTER, Some(17.2));
        let mut second = tx(Some("12K5F3E"), None, CENTER, None);
        second.licensee = Some("Example Broadcasting".into());
        second.site = Some("Example Ridge".into());
        second.licence_no = Some("0000002".into());
        let mut origins: Vec<Origin> = [near, second.clone(), second.clone(), second]
            .iter()
            .map(|r| score_row(r, &band, Some(&reach(Some(150.0))), None, None).unwrap())
            .collect();
        origins[0].score = 0.9;
        let a = empty_answer(origins, Some(4));
        let s = summary(&a);
        assert!(
            s.starts_with(
                "4 sites on 403.025 MHz: Example Water Authority, Example Hill 17 km fits 0.9; \
                 Example Broadcasting, Example Ridge fits 0.9; "
            ),
            "{s}"
        );
        assert_eq!(s.matches("; ").count(), ORIGIN_SUMMARY_SITES - 1, "{s}");
        assert_eq!(
            summary(&empty_answer(vec![], Some(3))),
            "no licensed transmitter on 403.025 MHz"
        );
        assert_eq!(
            summary(&empty_answer(vec![], Some(0))),
            "register gave no rows"
        );
        assert_eq!(summary(&empty_answer(vec![], None)), "no register provider");
    }

    #[test]
    fn summary_tells_an_unreachable_register_from_an_empty_one() {
        let status = |state, reason: Option<&str>, failed: &[(&str, &str)]| RegisterStatus {
            state,
            reason: reason.map(str::to_string),
            failed: failed
                .iter()
                .map(|(q, r)| FailedQuery {
                    query: (*q).into(),
                    reason: (*r).into(),
                })
                .collect(),
        };
        let mut a = empty_answer(vec![], Some(0));
        a.register_status = Some(status(
            RegisterState::Unreachable,
            Some("candidates: timed out after 5000 ms"),
            &[],
        ));
        assert_eq!(
            summary(&a),
            "register unreachable: candidates: timed out after 5000 ms"
        );
        // The plan answered (4 plan rows) and the candidates query did not.
        let mut a = empty_answer(vec![], Some(4));
        a.register_status = Some(status(
            RegisterState::Partial,
            None,
            &[
                ("candidates", "no column `x`"),
                ("area_devices", "timed out"),
            ],
        ));
        assert_eq!(
            summary(&a),
            "register could not list licences: no column `x`; partial answer: candidates, \
             area_devices failed"
        );
        // Another query failing alone leaves the finding as it was.
        a.register_status = Some(status(
            RegisterState::Partial,
            None,
            &[("area_devices", "timed out")],
        ));
        assert_eq!(summary(&a), "no licensed transmitter on 403.025 MHz");
        // An answer that answered empty still says so.
        let mut a = empty_answer(vec![], Some(0));
        a.register_status = Some(status(RegisterState::Ok, None, &[]));
        assert_eq!(summary(&a), "register gave no rows");

        // `origins_of` carries the status of the answer it was scored from.
        let r =
            RegisterAnswer::unreachable("acma", "AU", "candidates: timed out after 5000 ms".into());
        let o = origins_of(&q(&["fm"], CENTER, 12_500), &described_of(&r));
        assert_eq!(o.register_status, Some(r.status.clone()));
        assert_eq!(
            summary(&o),
            "register unreachable: candidates: timed out after 5000 ms"
        );
    }

    /// A tally entry: `from` own frames and `to` addressed ones, last seen at `last`.
    fn seen(from: u32, to: u32, last: u64) -> StationSeen {
        StationSeen {
            from,
            to,
            first_ns: Timestamp(1),
            last_ns: Timestamp(last),
        }
    }

    fn tally(entries: &[(&str, StationSeen)]) -> BTreeMap<String, StationSeen> {
        entries.iter().map(|(k, s)| (k.to_string(), *s)).collect()
    }

    /// A synthetic answer lighting one site, score 0.9.
    fn vhf_answer() -> OriginAnswer {
        let f = 136_975_000;
        let band = q(&[], f, 25_000);
        let mut o = score_row(
            &tx(None, Some(25_000), f, Some(17.2)),
            &band,
            None,
            None,
            None,
        )
        .unwrap();
        o.score = 0.9;
        let mut a = empty_answer(vec![o], Some(1));
        a.band.center_hz = Hz(f);
        a.band.bandwidth_hz = Hz(25_000);
        a
    }

    #[test]
    fn heard_prefers_from_over_a_newer_to() {
        assert_eq!(heard_of(&BTreeMap::new()), None);
        let mixed = tally(&[
            ("1A2B3C", seen(1, 0, 100)),
            ("4D5E6F", seen(2, 4, 150)),
            ("7A8B9C", seen(0, 5, 900)),
        ]);
        assert_eq!(
            heard_of(&mixed),
            Some(Heard {
                last_ns: Timestamp(150),
                grade: Grade::From
            })
        );
        let addressed = tally(&[("1A2B3C", seen(0, 1, 300)), ("4D5E6F", seen(0, 2, 200))]);
        assert_eq!(
            heard_of(&addressed),
            Some(Heard {
                last_ns: Timestamp(300),
                grade: Grade::To
            })
        );
        let h = serde_json::to_value(heard_of(&mixed)).unwrap();
        assert_eq!(h, serde_json::json!({"last_ns": 150, "grade": "from"}));
        assert_eq!(serde_json::to_value(Grade::To).unwrap(), "to");
        assert_eq!(
            serde_json::to_value(seen(1, 2, 3)).unwrap(),
            serde_json::json!({"from": 1, "to": 2, "first_ns": 1, "last_ns": 3})
        );
    }

    #[test]
    fn apply_stations_marks_every_origin() {
        let band = q(&["fm"], CENTER, 12_500);
        let mut second = tx(Some("16K0F3E"), None, CENTER, None);
        second.licence_no = Some("0000002".into());
        let origins = [tx(None, Some(12_500), CENTER, Some(5.0)), second]
            .iter()
            .map(|r| score_row(r, &band, None, None, None).unwrap())
            .collect();
        let mut a = empty_answer(origins, Some(2));
        assert!(a.origins.iter().all(|o| o.heard.is_none()));
        let t = tally(&[("1A2B3C", seen(0, 7, 500)), ("*", seen(2, 0, 400))]);
        apply_stations(&mut a, &t);
        assert_eq!(a.stations, t);
        let want = Some(Heard {
            last_ns: Timestamp(400),
            grade: Grade::From,
        });
        assert!(a.origins.iter().all(|o| o.heard == want), "{a:?}");
        apply_stations(&mut a, &BTreeMap::new());
        assert!(a.stations.is_empty());
        assert!(a.origins.iter().all(|o| o.heard.is_none()));
    }

    #[test]
    fn station_summary_one_heard_two_addressed_and_uplinks() {
        let site = "Example Water Authority, Example Hill 17 km unknown 0.9";
        let mut a = vhf_answer();
        assert_eq!(station_summary(&a), summary(&a));
        a.stations = tally(&[("1A2B3C", seen(3, 0, 10))]);
        assert_eq!(
            station_summary(&a),
            format!("1 ground station on 136.975 MHz: 1A2B3C heard 3 frames; {site}")
        );
        a.stations = tally(&[("1A2B3C", seen(0, 5, 10)), ("4D5E6F", seen(0, 9, 20))]);
        assert_eq!(
            station_summary(&a),
            format!(
                "2 ground stations on 136.975 MHz: 4D5E6F addressed by 9 frames, \
                 1A2B3C addressed by 5 frames; {site}"
            )
        );
        a.stations = tally(&[("*", seen(2, 0, 10))]);
        assert_eq!(
            station_summary(&a),
            format!("1 ground station on 136.975 MHz: uplinks heard 2 frames; {site}")
        );
        // The first ORIGIN_SUMMARY_SITES keys by total, ties by key; a key with any own
        // frame reads `heard`.
        a.stations = tally(&[
            ("D4", seen(1, 1, 10)),
            ("C3", seen(0, 1, 10)),
            ("B2", seen(0, 1, 10)),
            ("A1", seen(0, 1, 10)),
        ]);
        assert_eq!(
            station_summary(&a),
            format!(
                "4 ground stations on 136.975 MHz: D4 heard 1 frame, A1 addressed by 1 frame, \
                 B2 addressed by 1 frame; {site}"
            )
        );
    }

    #[test]
    fn station_summary_reads_one_frame_singular_in_every_form() {
        let site = "Example Water Authority, Example Hill 17 km unknown 0.9";
        let mut a = vhf_answer();
        a.stations = tally(&[
            ("*", seen(1, 0, 10)),
            ("1A2B3C", seen(0, 1, 10)),
            ("4D5E6F", seen(1, 0, 10)),
        ]);
        assert_eq!(
            station_summary(&a),
            format!(
                "3 ground stations on 136.975 MHz: uplinks heard 1 frame, 1A2B3C addressed by \
                 1 frame, 4D5E6F heard 1 frame; {site}"
            )
        );
    }

    #[test]
    fn station_summary_with_no_origins_keeps_todays_tail() {
        let t = tally(&[("1A2B3C", seen(1, 0, 10))]);
        let head = "1 ground station on 403.025 MHz: 1A2B3C heard 1 frame; ";
        for (rows, tail) in [
            (Some(3), "no licensed transmitter on 403.025 MHz"),
            (Some(0), "register gave no rows"),
            (None, "no register provider"),
        ] {
            let mut a = empty_answer(vec![], rows);
            assert_eq!(station_summary(&a), tail);
            a.stations = t.clone();
            assert_eq!(station_summary(&a), format!("{head}{tail}"));
        }
    }

    #[test]
    fn an_answer_persisted_without_heard_and_stations_deserialises() {
        // An answer as a context written before the station tally keeps it.
        let v = serde_json::json!({
            "origins": [{
                "allocation": {
                    "provider": "acma", "region": "AU", "min_hz": 136975000,
                    "max_hz": 136975000, "service": "Aeronautical", "note": null,
                    "kind": "assignment", "licensee": "Example Airways",
                    "site": "Example Hill", "role": "tx"
                },
                "score": 0.6,
                "agree": "unknown",
                "terms": {"width": 0.3, "modulation": 0.2, "reach": 0.1},
                "confirmed": null
            }],
            "band": {"center_hz": 136975000, "bandwidth_hz": 25000},
            "source": "radio",
            "modulation": [],
            "symbol_rate_baud": null,
            "from": null,
            "from_note": "no station set",
            "providers": ["acma"],
            "register_rows": 1,
            "receivers": 0,
            "plans": 0,
            "reach": null,
            "t_ns": 5
        });
        let a: OriginAnswer = serde_json::from_value(v).unwrap();
        assert!(a.stations.is_empty());
        assert_eq!(a.origins.len(), 1);
        assert_eq!(a.origins[0].heard, None);
        // An answer kept before the register's status was carried has none.
        assert_eq!(a.register_status, None);
    }

    #[test]
    fn identity_value_is_stripped_and_compared_case_insensitively() {
        let ssid = Identity {
            field: "src".into(),
            register: "callsign".into(),
            strip: Some("ssid".into()),
        };
        let plain = Identity {
            strip: None,
            ..ssid.clone()
        };
        let v = |s: &str| serde_json::Value::from(s);
        assert_eq!(
            identity_value(&ssid, &v("xx4ex-7")).as_deref(),
            Some("XX4EX")
        );
        assert_eq!(
            identity_value(&ssid, &v(" XX4EX-15 ")).as_deref(),
            Some("XX4EX")
        );
        assert_eq!(identity_value(&ssid, &v("XX4EX")).as_deref(), Some("XX4EX"));
        // Only a numeric `-N` is an SSID.
        assert_eq!(
            identity_value(&ssid, &v("XX4EX-A")).as_deref(),
            Some("XX4EX-A")
        );
        assert_eq!(
            identity_value(&plain, &v("XX4EX-7")).as_deref(),
            Some("XX4EX-7")
        );
        assert_eq!(identity_value(&ssid, &v("  ")), None);
        assert_eq!(identity_value(&ssid, &v("-7")), None);
        assert_eq!(identity_value(&ssid, &serde_json::Value::Null), None);
        assert_eq!(identity_value(&ssid, &serde_json::json!(7)), None);
    }

    #[test]
    fn a_fresh_answer_keeps_the_confirmations_of_the_kept_one() {
        let band = q(&["fm"], CENTER, 12_500);
        let mut best = tx(Some("12K5F3E"), None, CENTER, Some(5.0));
        best.site = Some("Example Ridge".into());
        best.licence_no = Some("0000002".into());
        let mut marked = tx(Some("16K0F1D"), None, CENTER, Some(17.0));
        marked.callsign = Some("XX4EX".into());
        let origins: Vec<Origin> = [best, marked]
            .iter()
            .map(|r| score_row(r, &band, None, None, None).unwrap())
            .collect();
        let fresh = empty_answer(origins, Some(2));
        // The kept answer was confirmed while the fresh lookup was out.
        let mut kept = fresh.clone();
        confirm_identity(&mut kept, "src", "XX4EX").unwrap();
        let mut a = fresh.clone();
        carry_confirmed(&kept, &mut a);
        assert_eq!(a.origins[0].allocation.callsign.as_deref(), Some("XX4EX"));
        assert_eq!(a.origins[0].score, 1.0);
        assert_eq!(
            a.origins[0].confirmed,
            Some(Confirmed {
                field: "src".into(),
                value: "XX4EX".into()
            })
        );
        assert!(a.origins[1].confirmed.is_none());
        // Nothing confirmed kept: the fresh answer is left as it is.
        let mut b = fresh.clone();
        carry_confirmed(&fresh, &mut b);
        assert_eq!(b, fresh);
    }

    #[test]
    fn a_confirmed_origin_goes_first_and_names_itself() {
        let band = q(&["fm"], CENTER, 12_500);
        let mut best = tx(Some("12K5F3E"), None, CENTER, Some(5.0));
        best.licensee = Some("Example Broadcasting".into());
        best.site = Some("Example Ridge".into());
        best.licence_no = Some("0000002".into());
        let mut marked = tx(Some("16K0F1D"), None, CENTER, Some(17.0));
        marked.callsign = Some("XX4EX".into());
        // The same callsign licensed at a second, nearer site.
        let mut second = marked.clone();
        second.site = Some("Example Ridge".into());
        second.licence_no = Some("0000003".into());
        second.distance_km = Some(9.0);
        let origins = [best, marked, second]
            .iter()
            .map(|r| score_row(r, &band, None, None, None).unwrap())
            .collect();
        let mut a = empty_answer(origins, Some(3));
        assert_eq!(confirm_identity(&mut a, "src", "XX4ZZ"), None);
        assert!(a.origins.iter().all(|o| o.confirmed.is_none()));
        let s = confirm_identity(&mut a, "src", "XX4EX").unwrap();
        // Every match is confirmed; the summary names the first after the sort.
        assert_eq!(s, "confirmed XX4EX: Example Water Authority, Example Ridge");
        let sites: Vec<_> = a
            .origins
            .iter()
            .map(|o| o.allocation.site.as_deref())
            .collect();
        assert_eq!(
            sites,
            [
                Some("Example Ridge"),
                Some("Example Hill"),
                Some("Example Ridge")
            ]
        );
        for o in &a.origins[..2] {
            assert_eq!(o.allocation.callsign.as_deref(), Some("XX4EX"));
            assert_eq!(o.score, 1.0);
            assert_eq!(
                o.confirmed,
                Some(Confirmed {
                    field: "src".into(),
                    value: "XX4EX".into()
                })
            );
        }
        assert_eq!(a.origins[2].confirmed, None);
        // A repeat changes nothing, so nothing is republished.
        let before = a.clone();
        assert_eq!(confirm_identity(&mut a, "src", "XX4EX"), None);
        assert_eq!(a, before);
    }

    struct TestPort {
        id: SourceId,
        caps: Capabilities,
        position: Option<SourcePosition>,
        tx: tokio::sync::broadcast::Sender<crate::port::IqBlock>,
    }

    impl TestPort {
        fn port(id: &str, remote: bool, position: Option<SourcePosition>) -> Arc<dyn Port> {
            Arc::new(TestPort {
                id: SourceId(id.into()),
                caps: Capabilities {
                    tune_min_hz: Claim::Asserted(Hz(0)),
                    tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
                    max_bandwidth_hz: Claim::Asserted(Hz(2_000_000)),
                    formats: vec![SampleFormat::Cf32],
                    channels: 1,
                    rx: true,
                    tx: false,
                    remote,
                    push: false,
                    usable_fraction: Claim::Asserted(1.0),
                    depths: vec![],
                    sweep: None,
                },
                position,
                tx: tokio::sync::broadcast::channel(1).0,
            })
        }
    }

    #[async_trait]
    impl Port for TestPort {
        fn id(&self) -> &SourceId {
            &self.id
        }
        fn capabilities(&self) -> &Capabilities {
            &self.caps
        }
        async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
            Ok(t)
        }
        fn current(&self) -> Option<Tuning> {
            None
        }
        fn subscribe(&self) -> IqReceiver {
            self.tx.subscribe()
        }
        fn position(&self) -> Option<SourcePosition> {
            self.position
        }
    }

    /// A position near the demo station (Brisbane Airport), not any real receiver's.
    const KIWI: SourcePosition = SourcePosition {
        lat: -27.47,
        lon: 153.02,
        alt_m: Some(40.0),
        from: PositionFrom::Status,
    };

    async fn node(dir: &std::path::Path) -> super::super::Node {
        node_with(dir, Default::default()).await
    }

    async fn node_with(
        dir: &std::path::Path,
        source_positions: std::collections::BTreeMap<SourceId, SourcePosition>,
    ) -> super::super::Node {
        let cfg = super::super::NodeConfig {
            source_positions,
            burst_policy: Default::default(),
            bursts_dir: None,
            state_dir: dir.join("state"),
            ring_seconds: 1.0,
            ring_budget_bytes: u64::MAX,
            scan_dwell_ms: crate::ops::SCAN_DWELL_MS,
            backends: vec![crate::stage::Backend::Cpu],
            resume: false,
            owns_state_dir: true,
            bank_factory: None,
            modes_dir: None,
            handlers_dir: None,
            sets_dir: None,
        };
        let ports = vec![
            TestPort::port("radio", false, None),
            TestPort::port("kiwi", true, Some(KIWI)),
            TestPort::port("peer", true, None),
        ];
        let n = super::super::Node::open(cfg, crate::stage::StageRegistry::new(), ports)
            .await
            .unwrap();
        n.set_station(demo_station()).await.unwrap();
        n
    }

    #[tokio::test]
    async fn vantage_for_local_remote_with_and_without_position() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        assert_eq!(
            vantage_for(&n.inner, &SourceId("radio".into())),
            Vantage::Station(demo_station())
        );
        let kiwi = Station {
            lat: KIWI.lat,
            lon: KIWI.lon,
            alt_m: 40.0,
            region: "AU".into(),
            antennas: Station::default_antennas(40.0),
        };
        assert_eq!(
            vantage_for(&n.inner, &SourceId("kiwi".into())),
            Vantage::Source(kiwi, SourceId("kiwi".into()))
        );
        assert_eq!(
            vantage_for(&n.inner, &SourceId("peer".into())),
            Vantage::None("remote source without a position")
        );
        n.clear_station().await.unwrap();
        assert_eq!(
            vantage_for(&n.inner, &SourceId("radio".into())),
            Vantage::None("no station set")
        );
    }

    /// Records the `from` each `allocations_from` call saw, and answers one row.
    struct Recording(Mutex<Vec<Option<Station>>>);

    #[async_trait]
    impl KnowledgeProvider for Recording {
        fn name(&self) -> &str {
            "recording"
        }
        fn gives_assignments(&self) -> bool {
            true
        }
        async fn allocations(&self, _: &str, _: Hz, _: Hz) -> Vec<Allocation> {
            unreachable!("origins asks allocations_from")
        }
        async fn signatures(&self, _: Hz, _: Hz) -> Vec<crate::knowledge::Signature> {
            vec![]
        }
        async fn allocations_from(
            &self,
            _: &str,
            c: Hz,
            _: Hz,
            from: Option<&Station>,
        ) -> Vec<Allocation> {
            self.0.lock().unwrap().push(from.cloned());
            vec![tx(Some("12K5F3E"), None, c.0, Some(12.0))]
        }
        async fn reach_from(&self, _: &str, _: Hz, _: Hz, _: Option<&Station>) -> Option<Reach> {
            Some(reach(Some(150.0)))
        }
    }

    #[tokio::test]
    async fn origins_asks_allocations_from_with_the_vantage() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let p = Arc::new(Recording(Mutex::new(vec![])));
        n.add_knowledge(p.clone());
        let mut query = q(&["fm"], CENTER, 12_500);
        query.source = SourceId("kiwi".into());
        let a = origins(&n.inner, &query).await;
        let Vantage::Source(kiwi, _) = vantage_for(&n.inner, &query.source) else {
            panic!("the kiwi has a position");
        };
        assert_eq!(*p.0.lock().unwrap(), vec![Some(kiwi.clone())]);
        let from = a.from.clone().unwrap();
        assert_eq!(
            (from.lat, from.lon, from.kind, from.source),
            (
                kiwi.lat,
                kiwi.lon,
                FromKind::Source,
                Some(SourceId("kiwi".into()))
            )
        );
        assert_eq!(serde_json::to_value(&a).unwrap()["from"]["kind"], "source");
        assert_eq!(
            a.providers,
            vec!["learned".to_string(), "recording".to_string()]
        );
        assert_eq!(a.register_rows, Some(1));
        assert_eq!(a.origins.len(), 1);
        assert_eq!(a.reach, Some(reach(Some(150.0))));
        assert_eq!(a.source, SourceId("kiwi".into()));
        // The local radio asks from the station.
        query.source = SourceId("radio".into());
        let a = origins(&n.inner, &query).await;
        assert_eq!(p.0.lock().unwrap()[1], Some(demo_station()));
        assert_eq!(a.from.unwrap().kind, FromKind::Station);
    }

    /// A register that answers nothing (unreachable, or empty on the band).
    struct SilentRegister;

    #[async_trait]
    impl KnowledgeProvider for SilentRegister {
        fn name(&self) -> &str {
            "acma"
        }
        fn gives_assignments(&self) -> bool {
            true
        }
        async fn allocations(&self, _: &str, _: Hz, _: Hz) -> Vec<Allocation> {
            vec![]
        }
        async fn signatures(&self, _: Hz, _: Hz) -> Vec<crate::knowledge::Signature> {
            vec![]
        }
    }

    #[tokio::test]
    async fn a_plan_only_node_has_no_register_and_a_silent_register_gave_no_rows() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let query = q(&["fm"], CENTER, 12_500);
        // Plans only: the built-in signatures and no assignment row.
        n.add_knowledge(Arc::new(crate::knowledge::StaticKnowledge::builtin()));
        let a = origins(&n.inner, &query).await;
        assert_eq!(
            a.providers,
            vec!["learned".to_string(), "static".to_string()]
        );
        assert_eq!(a.register_rows, None);
        assert_eq!(summary(&a), "no register provider");
        n.add_knowledge(Arc::new(SilentRegister));
        let a = origins(&n.inner, &query).await;
        assert_eq!(
            a.providers,
            vec![
                "learned".to_string(),
                "static".to_string(),
                "acma".to_string()
            ]
        );
        assert_eq!(a.register_rows, Some(0));
        assert_eq!(summary(&a), "register gave no rows");
    }

    #[test]
    fn a_static_provider_gives_assignments_only_with_an_assignment_row() {
        let dir = tempfile::tempdir().unwrap();
        let sigs = dir.path().join("signatures.json");
        std::fs::write(&sigs, "[]").unwrap();
        let allocs = dir.path().join("allocations.json");
        let mut plan = tx(None, None, CENTER, None);
        plan.kind = Some("plan".into());
        std::fs::write(&allocs, serde_json::to_string(&vec![plan]).unwrap()).unwrap();
        let plans = crate::knowledge::StaticKnowledge::from_files(&sigs, Some(&allocs)).unwrap();
        assert!(!plans.gives_assignments());
        let rows = vec![tx(None, Some(12_500), CENTER, None)];
        std::fs::write(&allocs, serde_json::to_string(&rows).unwrap()).unwrap();
        let register = crate::knowledge::StaticKnowledge::from_files(&sigs, Some(&allocs)).unwrap();
        assert!(register.gives_assignments());
    }

    #[test]
    fn the_reach_widens_inside_a_directional_antennas_sector() {
        let band = q(&[], CENTER, 12_500);
        let beam = Antenna {
            id: "yagi".into(),
            kind: crate::station::AntennaKind::Yagi,
            min_hz: Hz(400_000_000),
            max_hz: Hz(410_000_000),
            height_m: 10.0,
            azimuth_deg: Some(315.0),
            elevation_deg: None,
        };
        let mut r = reach(Some(50.0));
        r.antenna = "yagi".into();
        // 90 km on bearing 315: inside the sector the reach doubles to 100 km (0.11 of
        // the graded term, 0.2 * (1 - 0.5 * 0.9)).
        let row = tx(None, Some(12_500), CENTER, Some(90.0));
        let term = |row: &Allocation, ant: Option<&Antenna>| {
            score_row(row, &band, Some(&r), ant, None)
                .unwrap()
                .terms
                .reach
        };
        assert_eq!(term(&row, Some(&beam)), 0.11);
        // Without the antenna, or without a bearing, `reach.km` (50) decides.
        assert_eq!(term(&row, None), 0.0);
        let mut no_bearing = row.clone();
        no_bearing.bearing_deg = None;
        assert_eq!(term(&no_bearing, Some(&beam)), 0.0);
        // Behind the beam the reach halves to 25 km: 30 km is out.
        let mut behind = tx(None, Some(12_500), CENTER, Some(30.0));
        behind.bearing_deg = Some(135.0);
        assert_eq!(term(&behind, Some(&beam)), 0.0);
        // 30 km of 50: 0.2 * (1 - 0.5 * 0.6).
        assert_eq!(term(&behind, None), 0.14);

        // `answer` finds the antenna on the vantage's station by `reach.antenna`.
        let mut station = demo_station();
        station.antennas = vec![beam];
        let a = answer(
            &band,
            vec![row],
            Some(r.clone()),
            &Vantage::Station(station),
            vec!["acma".into()],
            Some(1),
        );
        assert_eq!(a.origins[0].terms.reach, 0.11);
    }

    #[tokio::test]
    async fn a_configured_position_gives_a_remote_source_its_vantage() {
        let dir = tempfile::tempdir().unwrap();
        let configured = SourcePosition {
            lat: -27.40,
            lon: 153.10,
            alt_m: None,
            from: PositionFrom::Configured,
        };
        let n = node_with(
            dir.path(),
            [(SourceId("peer".into()), configured)]
                .into_iter()
                .collect(),
        )
        .await;
        let want = Station {
            lat: -27.40,
            lon: 153.10,
            alt_m: 0.0,
            region: "AU".into(),
            antennas: Station::default_antennas(0.0),
        };
        assert_eq!(
            vantage_for(&n.inner, &SourceId("peer".into())),
            Vantage::Source(want, SourceId("peer".into()))
        );
    }

    /// Answers one `tx` row and does not say it gives assignments.
    struct Undeclared;

    #[async_trait]
    impl KnowledgeProvider for Undeclared {
        fn name(&self) -> &str {
            "undeclared"
        }
        async fn allocations(&self, _: &str, c: Hz, _: Hz) -> Vec<Allocation> {
            vec![tx(Some("12K5F3E"), None, c.0, Some(12.0))]
        }
        async fn signatures(&self, _: Hz, _: Hz) -> Vec<crate::knowledge::Signature> {
            vec![]
        }
    }

    #[tokio::test]
    async fn sites_from_an_undeclared_provider_are_listed_in_the_summary() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        n.add_knowledge(Arc::new(Undeclared));
        let a = origins(&n.inner, &q(&["fm"], CENTER, 12_500)).await;
        assert_eq!((a.register_rows, a.origins.len()), (None, 1));
        let s = summary(&a);
        assert!(
            s.starts_with("1 site on 403.025 MHz: Example Water Authority, Example Hill 12 km"),
            "{s}"
        );
    }

    #[test]
    fn equal_sums_tie_and_order_by_distance() {
        let sum = |t: (f32, f32, f32)| round_score(t.0 + t.1 + t.2);
        assert_eq!(sum((0.1, 0.4, 0.2)), sum((0.4, 0.2, 0.1)));
        assert_eq!(sum((0.1, 0.4, 0.2)), 0.7);
        // With no label every modulation term is 0.2: a width-less row 5 km away
        // (0.1 + 0.2 + 0.2) ties a half-width row with no distance (0.2 + 0.2 + 0.1).
        let band = q(&[], CENTER, 12_500);
        let mut far = tx(None, Some(37_500), CENTER, None);
        far.licence_no = Some("0000002".into());
        let near = tx(None, None, CENTER, Some(5.0));
        let r = reach(Some(150.0));
        let (x, y) = (
            score_row(&near, &band, Some(&r), None, None).unwrap(),
            score_row(&far, &band, Some(&r), None, None).unwrap(),
        );
        assert_eq!((x.score, y.score), (0.5, 0.5));
        for rows in [
            vec![far.clone(), near.clone()],
            vec![near.clone(), far.clone()],
        ] {
            let a = answer(
                &band,
                rows,
                Some(r.clone()),
                &Vantage::None("x"),
                vec![],
                None,
            );
            assert_eq!(a.origins[0].allocation.distance_km, Some(5.0));
            assert_eq!(a.origins[1].allocation.distance_km, None);
        }
    }

    #[test]
    fn rows_without_licence_or_site_are_not_folded_and_centres_resolve() {
        let band = q(&[], CENTER, 12_500);
        let mut a = tx(None, Some(12_500), CENTER, None);
        a.licence_no = None;
        a.site = None;
        let mut b = a.clone();
        b.licensee = Some("Example Broadcasting".into());
        let ans = answer(&band, vec![a, b], None, &Vantage::None("x"), vec![], None);
        assert_eq!(ans.origins.len(), 2);
        // No centre_hz: the resolved centres differ, so the same licence and site stay two.
        let mut c = tx(None, Some(12_500), CENTER, None);
        c.center_hz = None;
        let mut d = c.clone();
        (d.min_hz, d.max_hz) = (Hz(CENTER + 2_000), Hz(CENTER + 2_000));
        let ans = answer(
            &band,
            vec![c.clone(), d],
            None,
            &Vantage::None("x"),
            vec![],
            None,
        );
        assert_eq!(ans.origins.len(), 2);
        // The same resolved centre folds.
        let ans = answer(
            &band,
            vec![c.clone(), c],
            None,
            &Vantage::None("x"),
            vec![],
            None,
        );
        assert_eq!(ans.origins.len(), 1);
    }

    #[test]
    fn sites_fold_by_their_id_and_by_name_only_without_one() {
        let band = q(&[], CENTER, 12_500);
        let none = Vantage::None("x");
        let fold = |rows: Vec<Allocation>| answer(&band, rows, None, &none, vec![], None);
        // Two sites of one name, one licence and one centre: the ids tell them apart.
        let mut a = tx(None, Some(12_500), CENTER, None);
        a.site_id = Some("S1".into());
        let mut b = a.clone();
        b.site_id = Some("S2".into());
        assert_eq!(fold(vec![a.clone(), b.clone()]).origins.len(), 2);
        // Two unnamed sites with ids stay two as well.
        let (mut c, mut d) = (a.clone(), b);
        (c.site, d.site) = (None, None);
        assert_eq!(fold(vec![c, d]).origins.len(), 2);
        // One id under two names is one site.
        let mut renamed = a.clone();
        renamed.site = Some("Example Hill Annex".into());
        assert_eq!(fold(vec![a.clone(), renamed]).origins.len(), 1);
        // Without ids the name still folds.
        let mut e = a;
        e.site_id = None;
        assert_eq!(fold(vec![e.clone(), e]).origins.len(), 1);
    }

    /// A dirty tally last written at `written` (ns), its timer `armed`.
    fn throttle(written: Option<u64>, armed: bool) -> StationTally {
        StationTally {
            seen: tally(&[("1A2B3C", seen(1, 2, 10))]),
            dirty: true,
            written_ns: written.map(Timestamp),
            timer_armed: armed,
        }
    }

    const MS: u64 = 1_000_000;

    #[test]
    fn a_new_key_writes_now() {
        let t = throttle(Some(1_000 * MS), false);
        assert_eq!(
            decide(&t, true, false, Timestamp(1_001 * MS)),
            WriteNow::Now
        );
        // Even with a timer armed, inside the window.
        let t = throttle(Some(1_000 * MS), true);
        assert_eq!(
            decide(&t, true, false, Timestamp(1_001 * MS)),
            WriteNow::Now
        );
    }

    #[test]
    fn a_grade_rise_writes_now() {
        let t = throttle(Some(1_000 * MS), true);
        assert_eq!(
            decide(&t, false, true, Timestamp(1_001 * MS)),
            WriteNow::Now
        );
    }

    #[test]
    fn a_repeat_inside_the_window_arms_the_remainder() {
        let t = throttle(Some(1_000 * MS), false);
        assert_eq!(
            decide(&t, false, false, Timestamp(1_000 * MS + 15_000 * MS)),
            WriteNow::Arm(Duration::from_millis(STATION_REPUBLISH_MS - 15_000))
        );
        // A clock that went back arms the whole window.
        assert_eq!(
            decide(&t, false, false, Timestamp(10 * MS)),
            WriteNow::Arm(Duration::from_millis(STATION_REPUBLISH_MS))
        );
    }

    #[test]
    fn a_repeat_with_a_timer_armed_is_later() {
        let t = throttle(Some(1_000 * MS), true);
        assert_eq!(
            decide(&t, false, false, Timestamp(1_500 * MS)),
            WriteNow::Later
        );
    }

    #[test]
    fn a_repeat_past_the_window_writes_now() {
        let t = throttle(Some(1_000 * MS), false);
        let at = Timestamp(1_000 * MS + STATION_REPUBLISH_MS * MS);
        assert_eq!(decide(&t, false, false, at), WriteNow::Now);
    }

    #[test]
    fn a_runs_first_repeat_writes_now() {
        // A tally seeded at launch has not been written by this run yet.
        let t = throttle(None, false);
        assert_eq!(decide(&t, false, false, Timestamp(5 * MS)), WriteNow::Now);
    }

    /// The station rule of design 4.1 on a VDL2-shaped row.
    fn vdl2_station() -> crate::modes::Station {
        crate::modes::Station {
            when: [("addr_type".to_string(), serde_json::json!("Ground station"))].into(),
            key: Some("icao".into()),
            addressed: Some("dst".into()),
        }
    }

    #[test]
    fn a_station_frame_counts_from_under_key_and_another_to_under_addressed() {
        let s = vdl2_station();
        // On a station's own frame `dst` names the aircraft: ignored.
        let own = serde_json::json!({"addr_type": "Ground station", "icao": " 1A2B3C ",
                                     "dst": "7C1234"});
        assert_eq!(
            station_frame(&s, &own),
            Some(("1A2B3C".to_string(), Grade::From))
        );
        let to = serde_json::json!({"addr_type": "Aircraft", "icao": "7C1234", "dst": "1A2B3C"});
        assert_eq!(
            station_frame(&s, &to),
            Some(("1A2B3C".to_string(), Grade::To))
        );
        // An aircraft frame addressed to nobody, or blank, counts nothing.
        let none = serde_json::json!({"addr_type": "Aircraft", "icao": "7C1234"});
        assert_eq!(station_frame(&s, &none), None);
        let blank = serde_json::json!({"addr_type": "Aircraft", "dst": "  "});
        assert_eq!(station_frame(&s, &blank), None);
        // A numeric key is its printed form; a missing or blank key is the anonymous one.
        let num = serde_json::json!({"addr_type": "Ground station", "icao": 4242});
        assert_eq!(
            station_frame(&s, &num),
            Some(("4242".to_string(), Grade::From))
        );
        let nameless = serde_json::json!({"addr_type": "Ground station", "icao": ""});
        assert_eq!(
            station_frame(&s, &nameless),
            Some((STATION_ANONYMOUS.to_string(), Grade::From))
        );
        let acars = crate::modes::Station {
            when: [("downlink".to_string(), serde_json::json!(false))].into(),
            key: None,
            addressed: None,
        };
        let up = serde_json::json!({"downlink": false, "reg": "VH-XXX"});
        assert_eq!(
            station_frame(&acars, &up),
            Some((STATION_ANONYMOUS.to_string(), Grade::From))
        );
        let down = serde_json::json!({"downlink": true});
        assert_eq!(station_frame(&acars, &down), None);
    }

    #[test]
    fn count_reports_a_new_key_and_a_grade_rise_once() {
        let mut t = BTreeMap::new();
        assert_eq!(
            count(&mut t, "GS1", Grade::To, Timestamp(10)),
            (true, false)
        );
        assert_eq!(
            count(&mut t, "GS1", Grade::To, Timestamp(20)),
            (false, false)
        );
        assert_eq!(
            count(&mut t, "GS1", Grade::From, Timestamp(30)),
            (false, true)
        );
        assert_eq!(
            count(&mut t, "GS1", Grade::From, Timestamp(40)),
            (false, false)
        );
        assert_eq!(
            count(&mut t, "GS2", Grade::From, Timestamp(50)),
            (true, false)
        );
        assert_eq!(
            t["GS1"],
            StationSeen {
                from: 2,
                to: 2,
                first_ns: Timestamp(10),
                last_ns: Timestamp(40)
            }
        );
        assert_eq!(t["GS2"].from, 1);
        // An older frame widens `first_ns` and never pulls `last_ns` back.
        count(&mut t, "GS2", Grade::To, Timestamp(5));
        assert_eq!(
            (t["GS2"].first_ns, t["GS2"].last_ns),
            (Timestamp(5), Timestamp(50))
        );
    }

    #[test]
    fn a_tally_seeds_from_the_context() {
        let t = tally(&[("GS1", seen(3, 4, 9))]);
        let ctx = serde_json::json!({"stations": t, "origins": null});
        let s = StationTally::seeded(&ctx);
        assert_eq!(s.seen, t);
        assert!(!s.dirty && !s.timer_armed && s.written_ns.is_none());
        assert!(StationTally::seeded(&serde_json::json!({})).seen.is_empty());
        let odd = serde_json::json!({"stations": 7});
        assert!(StationTally::seeded(&odd).seen.is_empty());
    }

    #[test]
    fn a_tally_seeds_the_larger_of_the_context_and_the_kept_answer_field_by_field() {
        // A fresh lookup persisted the tally onto the kept answer after the last write
        // of `stations`: a restart must not seed the smaller count.
        let stations = tally(&[
            ("GS1", seen(3, 4, 9)),
            (
                "GS2",
                StationSeen {
                    from: 0,
                    to: 2,
                    first_ns: Timestamp(2),
                    last_ns: Timestamp(20),
                },
            ),
        ]);
        let kept = tally(&[
            (
                "GS1",
                StationSeen {
                    from: 5,
                    to: 1,
                    first_ns: Timestamp(4),
                    last_ns: Timestamp(30),
                },
            ),
            (
                "GS2",
                StationSeen {
                    from: 0,
                    to: 1,
                    first_ns: Timestamp(1),
                    last_ns: Timestamp(10),
                },
            ),
            ("GS3", seen(1, 0, 40)),
        ]);
        let ctx = serde_json::json!({"stations": stations, "origins": {"stations": kept}});
        let s = StationTally::seeded(&ctx);
        let want = tally(&[
            (
                "GS1",
                StationSeen {
                    from: 5,
                    to: 4,
                    first_ns: Timestamp(1),
                    last_ns: Timestamp(30),
                },
            ),
            (
                "GS2",
                StationSeen {
                    from: 0,
                    to: 2,
                    first_ns: Timestamp(1),
                    last_ns: Timestamp(20),
                },
            ),
            ("GS3", seen(1, 0, 40)),
        ]);
        assert_eq!(s.seen, want);
        assert!(!s.dirty);
        let only_kept = serde_json::json!({"origins": {"stations": kept}});
        assert_eq!(StationTally::seeded(&only_kept).seen, kept);
    }

    /// A record of a job `id` on `radio`, to enter in the job table by hand.
    fn record(id: &str) -> JobRecord {
        JobRecord {
            format: crate::job::JOB_RECORD_FORMAT,
            id: JobId(id.into()),
            kind: "fake".into(),
            graph: crate::graph::Graph {
                id: crate::graph::GraphId("g".into()),
                nodes: vec![],
                edges: vec![],
            },
            source: SourceId("radio".into()),
            tuning: crate::port::Tuning {
                center_hz: Hz(136_975_000),
                bandwidth_hz: Hz(25_000),
            },
            state: crate::job::JobState::Running,
            context: serde_json::json!({}),
            created_ns: Timestamp(1),
            input: None,
            capture_rate_hz: None,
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
        }
    }

    /// Enter `rec` in `n`'s job table as run `run`, its tally seeded from its context.
    fn enter(n: &super::super::Node, rec: JobRecord, run: u64) {
        let mut e = super::super::JobEntry::loaded(rec, Timestamp(1));
        e.run = run;
        n.inner.jobs.lock().unwrap().insert(e.record.id.clone(), e);
    }

    #[tokio::test]
    async fn an_older_run_never_overwrites_a_newer_tally() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let (id, source) = (JobId("j1".into()), SourceId("radio".into()));
        let mut rec = record("j1");
        rec.context = serde_json::json!({"stations": tally(&[("GS1", seen(5, 9, 100))])});
        enter(&n, rec, 7);
        assert_eq!(
            n.inner.stations_of(&id)["GS1"].to,
            9,
            "seeded from the record"
        );
        // Run 6 (ended; run 7 took the entry) neither counts nor writes.
        assert_eq!(
            n.inner
                .note_station(&id, 6, "GS1", Grade::To, Timestamp(200)),
            WriteNow::Later
        );
        assert_eq!(
            n.inner
                .note_station(&id, 7, "GS1", Grade::To, Timestamp(200)),
            WriteNow::Now
        );
        let before = n.inner.jobs.lock().unwrap()[&id].record.context.clone();
        assert!(!n.inner.write_stations(&id, 6, &source));
        {
            let jobs = n.inner.jobs.lock().unwrap();
            assert_eq!(jobs[&id].record.context, before);
            assert!(jobs[&id].stations.dirty);
            assert_eq!(jobs[&id].stations.seen["GS1"].to, 10);
        }
        assert!(n.inner.write_stations(&id, 7, &source));
        assert!(
            !n.inner.write_stations(&id, 7, &source),
            "clean: nothing to write"
        );
        let ctx = n.inner.jobs.lock().unwrap()[&id].record.context.clone();
        assert_eq!(ctx["stations"]["GS1"]["to"], 10);
        let disk: JobRecord =
            serde_json::from_slice(&std::fs::read(dir.path().join("state/jobs/j1.json")).unwrap())
                .unwrap();
        assert_eq!(disk.context["stations"]["GS1"]["to"], 10);
        assert_eq!(n.inner.stations_of(&id)["GS1"].to, 10);
    }

    #[tokio::test]
    async fn a_write_with_a_kept_answer_marks_it_heard_and_keeps_its_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let (id, source) = (JobId("j2".into()), SourceId("radio".into()));
        let mut kept = vhf_answer();
        kept.origins[0].confirmed = Some(Confirmed {
            field: "src".into(),
            value: "XX4EX".into(),
        });
        let mut rec = record("j2");
        rec.context = serde_json::json!({"origins": kept});
        enter(&n, rec, 3);
        assert_eq!(
            n.inner
                .note_station(&id, 3, "GS1", Grade::From, Timestamp(300)),
            WriteNow::Now
        );
        assert!(n.inner.write_stations(&id, 3, &source));
        let ctx = n.inner.jobs.lock().unwrap()[&id].record.context.clone();
        let a: OriginAnswer = serde_json::from_value(ctx["origins"].clone()).unwrap();
        assert_eq!(a.stations["GS1"].from, 1);
        assert_eq!(
            a.origins[0].heard,
            Some(Heard {
                last_ns: Timestamp(300),
                grade: Grade::From
            })
        );
        assert_eq!(a.origins[0].confirmed, kept.origins[0].confirmed);
        assert_eq!(ctx["stations"]["GS1"]["from"], 1);
    }

    /// A context holding `t` as `stations` and a kept answer marked with `t`.
    fn context_with(t: &BTreeMap<String, StationSeen>) -> serde_json::Value {
        let mut a = vhf_answer();
        apply_stations(&mut a, t);
        serde_json::json!({"stations": t, "origins": a})
    }

    /// Job `id`'s context and tally now.
    fn entry_now(
        n: &super::super::Node,
        id: &JobId,
    ) -> (serde_json::Value, BTreeMap<String, StationSeen>) {
        let jobs = n.inner.jobs.lock().unwrap();
        (
            jobs[id].record.context.clone(),
            jobs[id].stations.seen.clone(),
        )
    }

    #[tokio::test]
    async fn a_relaunch_from_a_stale_record_keeps_the_flushed_answer() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let id = JobId("j3".into());
        // The old run's flush wrote 10; the relaunch carries a copy taken at 5.
        let mut old = record("j3");
        old.context = context_with(&tally(&[("GS1", seen(2, 10, 100))]));
        enter(&n, old, 4);
        let mut stale = record("j3");
        stale.context = context_with(&tally(&[("GS1", seen(1, 5, 50))]));
        let token = tokio_util::sync::CancellationToken::new();
        let _run = n.inner.record_running(stale, &token).unwrap();
        let (ctx, seen_now) = entry_now(&n, &id);
        assert_eq!(ctx["stations"]["GS1"]["to"], 10);
        assert_eq!(ctx["origins"]["stations"]["GS1"]["to"], 10);
        assert_eq!(ctx["origins"]["origins"][0]["heard"]["last_ns"], 100);
        assert_eq!(seen_now["GS1"].to, 10);
        let disk: JobRecord =
            serde_json::from_slice(&std::fs::read(dir.path().join("state/jobs/j3.json")).unwrap())
                .unwrap();
        assert_eq!(disk.context["origins"]["stations"]["GS1"]["to"], 10);
    }

    #[tokio::test]
    async fn a_retune_off_the_band_drops_the_tally_and_a_recentre_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let t = tally(&[("GS1", seen(2, 10, 100))]);
        for (job, center, keeps) in [("j4", 131_550_000, false), ("j5", 136_980_000, true)] {
            let id = JobId(job.into());
            let mut old = record(job);
            old.context = context_with(&t);
            enter(&n, old.clone(), 4);
            let mut new = old;
            new.tuning.center_hz = Hz(center);
            let token = tokio_util::sync::CancellationToken::new();
            let _run = n.inner.record_running(new, &token).unwrap();
            let (ctx, seen_now) = entry_now(&n, &id);
            let a: OriginAnswer = serde_json::from_value(ctx["origins"].clone()).unwrap();
            assert!(!a.origins.is_empty(), "{job}: the kept answer stays");
            if keeps {
                assert_eq!(seen_now, t, "{job}");
                assert_eq!(ctx["stations"]["GS1"]["to"], 10, "{job}");
                assert_eq!(a.stations, t, "{job}");
                assert!(a.origins.iter().all(|o| o.heard.is_some()), "{job}");
            } else {
                assert!(seen_now.is_empty(), "{job}: {seen_now:?}");
                assert!(ctx.get("stations").is_none(), "{job}: {ctx}");
                assert!(a.stations.is_empty(), "{job}");
                assert!(a.origins.iter().all(|o| o.heard.is_none()), "{job}");
            }
        }
    }

    /// Yield until `done` holds (the timer task runs on this thread), at most 1000 times.
    async fn until(mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..1000 {
            if done() {
                return true;
            }
            tokio::task::yield_now().await;
        }
        done()
    }

    /// Enter job `id` as run 2, count one own frame of `GS1` and write it, then count a
    /// repeat: the window's remainder it arms.
    async fn armed(n: &super::super::Node, id: &JobId, source: &SourceId) -> Duration {
        enter(n, record(&id.0), 2);
        let first = n
            .inner
            .note_station(id, 2, "GS1", Grade::From, Timestamp(100));
        assert_eq!(first, WriteNow::Now);
        assert!(n.inner.write_stations(id, 2, source));
        let WriteNow::Arm(after) = n
            .inner
            .note_station(id, 2, "GS1", Grade::From, Timestamp(200))
        else {
            panic!("a repeat inside the window arms the timer");
        };
        assert!(n.inner.jobs.lock().unwrap()[id].stations.timer_armed);
        after
    }

    #[tokio::test(start_paused = true)]
    async fn an_armed_timer_writes_the_tally_once_past_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let (id, source) = (JobId("j6".into()), SourceId("radio".into()));
        let after = armed(&n, &id, &source).await;
        let token = tokio_util::sync::CancellationToken::new();
        Inner::arm_stations(
            Arc::downgrade(&n.inner),
            (id.clone(), 2, source.clone()),
            token.clone(),
            after,
        );
        let state = || {
            let jobs = n.inner.jobs.lock().unwrap();
            let e = &jobs[&id];
            (
                e.record.context["stations"]["GS1"]["from"].clone(),
                e.stations.dirty,
                e.stations.timer_armed,
                e.stations.written_ns,
            )
        };
        // The timer task starts its sleep now, at the window's start.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(after / 2).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let (from, dirty, timer, written) = state();
        assert_eq!((from, dirty, timer), (serde_json::json!(1), true, true));
        tokio::time::advance(after).await;
        assert!(until(|| !state().1).await, "the timer wrote the tally");
        let (from, dirty, timer, fired) = state();
        assert_eq!((from, dirty, timer), (serde_json::json!(2), false, false));
        assert_ne!(fired, written, "the timer's write is a new one");
        let disk: JobRecord =
            serde_json::from_slice(&std::fs::read(dir.path().join("state/jobs/j6.json")).unwrap())
                .unwrap();
        assert_eq!(disk.context["stations"]["GS1"]["from"], 2);
        // Once: nothing writes again, however long it waits.
        tokio::time::advance(after * 3).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(state().3, fired, "written once");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_runs_timer_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let (id, source) = (JobId("j7".into()), SourceId("radio".into()));
        let after = armed(&n, &id, &source).await;
        let before = n.inner.jobs.lock().unwrap()[&id].record.context.clone();
        let token = tokio_util::sync::CancellationToken::new();
        Inner::arm_stations(
            Arc::downgrade(&n.inner),
            (id.clone(), 2, source.clone()),
            token.clone(),
            after,
        );
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        token.cancel();
        tokio::time::advance(after * 2).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        let jobs = n.inner.jobs.lock().unwrap();
        let e = &jobs[&id];
        assert_eq!(e.record.context, before, "nothing written");
        assert!(
            e.stations.dirty,
            "the count waits for the supervisor's flush"
        );
        assert_eq!(e.stations.seen["GS1"].from, 2);
    }

    use crate::propagation::{Expected, Geometry, InRange, PathMode, Propagation};
    use crate::register::{
        AreaCandidate, Candidate, FailedQuery, PlanSegment, PlanService, RegisterAnswer,
        RegisterState, RegisterStatus, Signal, VerdictKind,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A register candidate on licence `licence` at site `site`, licensed `emission` at
    /// `center`; with `range`, heard `km` away on `bearing` and expected at `level`
    /// (a skywave path for `Possible`); with none, no geometry at all.
    fn cand(
        licence: &str,
        site: &str,
        center: u64,
        emission: &str,
        range: Option<(f64, f64, InRange, Option<f64>)>,
    ) -> Candidate {
        let mut c: Candidate = serde_json::from_value(serde_json::json!({
            "device": {"center_hz": center, "role": "tx", "emission": emission},
            "site": {"id": site, "name": "Example Hill", "lat": -27.35, "lon": 153.08},
            "licence": {"number": licence},
            "holder": {"name": "Example Water Authority"},
        }))
        .unwrap();
        c.device.emission_decoded = parse_emission(emission);
        if let Some((km, bearing, in_range, level)) = range {
            c.geometry = Some(Geometry {
                distance_km: km,
                bearing_deg: bearing,
                off_beam_deg: None,
                horizon_km: None,
                beyond_horizon: false,
            });
            c.expected = Some(Expected {
                mode: match in_range {
                    InRange::Possible => PathMode::Skywave,
                    _ => PathMode::LineOfSight,
                },
                level_dbm: level,
                in_range,
                unknown: vec![],
            });
        }
        c
    }

    /// A plan segment around [`CENTER`] allocating `services` (name, primary).
    fn plan(services: &[(&str, bool)]) -> PlanSegment {
        PlanSegment {
            min_hz: Hz(CENTER - 1_000_000),
            max_hz: Hz(CENTER + 1_000_000),
            services: services
                .iter()
                .map(|(name, primary)| PlanService {
                    name: (*name).into(),
                    primary: *primary,
                    qualifier: None,
                })
                .collect(),
            footnotes: vec![],
        }
    }

    /// An `ok` register answer holding `candidates` and `plan`.
    fn register(candidates: Vec<Candidate>, plan: Vec<PlanSegment>) -> RegisterAnswer {
        let mut a = RegisterAnswer::unreachable("acma", "AU", String::new());
        a.status = RegisterStatus {
            state: RegisterState::Ok,
            reason: None,
            failed: vec![],
        };
        a.matched = candidates.len() as u32;
        a.candidates = candidates;
        a.plan = plan;
        a
    }

    /// What one describing provider gave for `a`, from the demo station.
    fn described_of(a: &RegisterAnswer) -> Described {
        let rows = a.allocations();
        Described {
            vantage: Vantage::Station(demo_station()),
            region: "AU".into(),
            providers: vec!["acma".into()],
            register_rows: Some(rows.len() as u32),
            rows,
            reach: Some(reach(Some(150.0))),
            register: Some(a.clone()),
        }
    }

    /// The verdict on `a` for a signal measured `label`, 12.5 kHz wide on [`CENTER`].
    fn verdict_on(a: &RegisterAnswer, label: &str, measured_dbm: Option<f64>) -> Verdict {
        let o = origins_of(&q(&[label], CENTER, 12_500), &described_of(a));
        verdict(a, &o, measured_dbm)
    }

    /// The register floor of the default assumptions.
    fn floor() -> f64 {
        Propagation::default().in_range_floor_dbm
    }

    /// A describing register: answers `answer` to every `describe`, counting the calls,
    /// and counts any `allocations_from` (which a describing provider is never asked).
    struct Describing {
        answer: RegisterAnswer,
        describes: AtomicUsize,
        rows: AtomicUsize,
    }

    impl Describing {
        fn new(answer: RegisterAnswer) -> Self {
            Self {
                answer,
                describes: AtomicUsize::new(0),
                rows: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl KnowledgeProvider for Describing {
        fn name(&self) -> &str {
            "acma"
        }
        fn gives_assignments(&self) -> bool {
            true
        }
        fn regions(&self) -> Vec<String> {
            vec!["AU".into()]
        }
        async fn allocations(&self, _: &str, _: Hz, _: Hz) -> Vec<Allocation> {
            self.rows.fetch_add(1, Ordering::SeqCst);
            vec![]
        }
        async fn allocations_from(
            &self,
            _: &str,
            _: Hz,
            _: Hz,
            _: Option<&Station>,
        ) -> Vec<Allocation> {
            self.rows.fetch_add(1, Ordering::SeqCst);
            vec![]
        }
        async fn signatures(&self, _: Hz, _: Hz) -> Vec<crate::knowledge::Signature> {
            vec![]
        }
        async fn describe(
            &self,
            _: &str,
            _: &Signal,
            _: Option<&Station>,
        ) -> Option<RegisterAnswer> {
            self.describes.fetch_add(1, Ordering::SeqCst);
            Some(self.answer.clone())
        }
        fn reach_of(&self, _: &RegisterAnswer, _: &Signal, _: Option<&Station>) -> Option<Reach> {
            Some(reach(Some(150.0)))
        }
    }

    #[tokio::test]
    async fn classify_and_origins_share_one_register_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let n = node(dir.path()).await;
        let in_range = Some((12.0, 315.0, InRange::Yes, Some(-80.0)));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "12K5F3E", in_range)],
            vec![plan(&[("LAND MOBILE", true)])],
        );
        let p = Arc::new(Describing::new(a));
        n.add_knowledge(p.clone());
        let rec = n
            .inner
            .bursts
            .write(
                crate::bursts::NewCapture {
                    source: SourceId("radio".into()),
                    set: JobId("set".into()),
                    center_hz: Hz(CENTER),
                    bandwidth_hz: Hz(12_500),
                    sample_rate_hz: Hz(48_000),
                    start_ns: 1,
                    end_ns: 1_000_000_001,
                    features: serde_json::json!({}),
                    signal: None,
                    job: JobId("cap".into()),
                    watch: None,
                    allocations: serde_json::json!([]),
                    file_center_hz: None,
                    trial: false,
                },
                &vec![num_complex::Complex::new(0.1f32, 0.0); 480],
            )
            .unwrap();
        let c = n.inner.classify_capture_scored(&rec).await.unwrap();
        // One register lookup gave the origins and the register answer alike; the
        // describing provider was never asked for its rows separately.
        assert_eq!(p.describes.load(Ordering::SeqCst), 1);
        assert_eq!(p.rows.load(Ordering::SeqCst), 0);
        let origins = c.origins.expect("origins");
        assert_eq!(origins.origins.len(), 1);
        assert_eq!(origins.register_rows, Some(2));
        assert_eq!(origins.reach, Some(reach(Some(150.0))));
        let register = c.register.expect("the register answer");
        assert_eq!(register.candidates.len(), 1);
        assert!(register.verdict.is_some(), "{register:?}");
        // An origin lookup is one lookup too.
        let _ = origins_of_lookup(&n).await;
        assert_eq!(p.describes.load(Ordering::SeqCst), 2);
        assert_eq!(p.rows.load(Ordering::SeqCst), 0);
    }

    /// One `origins` call on [`CENTER`] from the local radio.
    async fn origins_of_lookup(n: &super::super::Node) -> OriginAnswer {
        origins(&n.inner, &q(&["fm"], CENTER, 12_500)).await
    }

    #[test]
    fn the_reach_term_follows_the_expected_level_when_there_is_geometry() {
        let band = q(&[], CENTER, 12_500);
        let p = Propagation::default();
        // 400 km: far outside the 50 km reach, which the geometry overrides.
        let row = tx(None, Some(12_500), CENTER, Some(400.0));
        let r = reach(Some(50.0));
        let g = Geometry {
            distance_km: 400.0,
            bearing_deg: 315.0,
            off_beam_deg: None,
            horizon_km: Some(450.0),
            beyond_horizon: false,
        };
        let term = |in_range, level| {
            let e = Expected {
                mode: PathMode::LineOfSight,
                level_dbm: level,
                in_range,
                unknown: vec![],
            };
            score_row(&row, &band, Some(&r), None, Some((&g, &e, &p)))
                .unwrap()
                .terms
                .reach
        };
        let f = floor();
        assert_eq!(
            term(InRange::Yes, Some(f + ORIGIN_LEVEL_SPAN_DB)),
            ORIGIN_REACH_IN
        );
        assert_eq!(term(InRange::Yes, Some(f + 100.0)), ORIGIN_REACH_IN);
        assert_eq!(
            term(InRange::Yes, Some(f)),
            round_score(ORIGIN_REACH_IN * ORIGIN_REACH_FLOOR)
        );
        assert_eq!(term(InRange::Yes, Some(f + 30.0)), 0.15);
        assert_eq!(term(InRange::Yes, None), ORIGIN_REACH_IN);
        assert_eq!(term(InRange::No, Some(f + 60.0)), 0.0);
        assert_eq!(term(InRange::Possible, None), ORIGIN_REACH_UNKNOWN);
        // No geometry: today's distance over the reach (9 km of 50: 0.18).
        let near = tx(None, Some(12_500), CENTER, Some(9.0));
        let today = score_row(&near, &band, Some(&r), None, None).unwrap();
        assert_eq!(today.terms.reach, 0.18);

        // `origins_of` joins each row to its candidate: a site 400 km away, in range
        // at the top of the span, keeps the whole term against a 150 km reach.
        let far = Some((400.0, 315.0, InRange::Yes, Some(f + ORIGIN_LEVEL_SPAN_DB)));
        let a = register(vec![cand("0000001", "S1", CENTER, "12K5F3E", far)], vec![]);
        let o = origins_of(&q(&["fm"], CENTER, 12_500), &described_of(&a));
        assert_eq!(o.origins[0].terms.reach, ORIGIN_REACH_IN, "{o:?}");
    }

    #[test]
    fn strong_sites_that_tie_on_score_order_by_the_expected_level() {
        // Both sit above the span, so the reach term saturates and the scores tie; the
        // far site is the stronger by 10 dB and must come first, and each says its level.
        let top = floor() + ORIGIN_LEVEL_SPAN_DB;
        let near = Some((12.0, 90.0, InRange::Yes, Some(top + 5.0)));
        let far = Some((60.0, 315.0, InRange::Yes, Some(top + 15.0)));
        let a = register(
            vec![
                cand("0000001", "S1", CENTER, "12K5F3E", near),
                cand("0000002", "S2", CENTER, "12K5F3E", far),
            ],
            vec![],
        );
        let o = origins_of(&q(&["fm"], CENTER, 12_500), &described_of(&a));
        assert_eq!(o.origins[0].score, o.origins[1].score, "{o:?}");
        let sites: Vec<_> = o
            .origins
            .iter()
            .map(|x| x.allocation.site_id.as_deref().unwrap())
            .collect();
        assert_eq!(sites, ["S2", "S1"]);
        assert_eq!(o.origins[0].allocation.expected_level_dbm, Some(top + 15.0));
        let s = summary(&o);
        let level = |x: f64| format!("expected about {x:.0} dBm");
        assert!(
            s.contains(&format!(" 60 km fits 1.0, {}; ", level(top + 15.0))),
            "{s}"
        );
        assert!(
            s.ends_with(&format!(" 12 km fits 1.0, {}", level(top + 5.0))),
            "{s}"
        );
    }

    #[test]
    fn a_station_beam_halves_the_term_of_a_site_behind_it() {
        let band = q(&[], CENTER, 12_500);
        let p = Propagation::default();
        let beam = Antenna {
            id: "yagi".into(),
            kind: crate::station::AntennaKind::Yagi,
            min_hz: Hz(400_000_000),
            max_hz: Hz(410_000_000),
            height_m: 10.0,
            azimuth_deg: Some(0.0),
            elevation_deg: None,
        };
        let e = Expected {
            mode: PathMode::LineOfSight,
            level_dbm: Some(floor() + ORIGIN_LEVEL_SPAN_DB),
            in_range: InRange::Yes,
            unknown: vec![],
        };
        let term = |bearing: f64, ant: Option<&Antenna>| {
            let g = Geometry {
                distance_km: 20.0,
                bearing_deg: bearing,
                off_beam_deg: None,
                horizon_km: Some(50.0),
                beyond_horizon: false,
            };
            let mut row = tx(None, Some(12_500), CENTER, Some(20.0));
            row.bearing_deg = Some(bearing);
            score_row(&row, &band, None, ant, Some((&g, &e, &p)))
                .unwrap()
                .terms
                .reach
        };
        let ahead = term(0.0, Some(&beam));
        assert_eq!(ahead, ORIGIN_REACH_IN);
        assert_eq!(term(180.0, Some(&beam)), round_score(ahead / 2.0));
        // The sector's edge is still inside it.
        assert_eq!(term(SECTOR_DEG, Some(&beam)), ahead);
        // An antenna with no azimuth, or none at all, favours no bearing.
        let mut omni = beam.clone();
        omni.azimuth_deg = None;
        assert_eq!(term(180.0, Some(&omni)), ahead);
        assert_eq!(term(180.0, None), ahead);
    }

    #[test]
    fn a_fitting_candidate_in_range_agrees() {
        let in_range = Some((12.3, 315.0, InRange::Yes, Some(-80.0)));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "12K5F3E", in_range)],
            vec![plan(&[("LAND MOBILE", true)])],
        );
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Agrees, false), "{v:?}");
        assert_eq!(
            v.summary,
            "register agrees: Example Water Authority, Example Hill, 12.5 kHz FM voice, 12 km"
        );
    }

    /// A multicarrier licence (a catch-all emission letter) agrees with a decoded OFDM
    /// signal of its channel's width; a narrowband label on the same band does not.
    #[test]
    fn a_multicarrier_licence_agrees_with_a_decoded_ofdm_signal_of_its_width() {
        let in_range = Some((12.3, 315.0, InRange::Yes, Some(-80.0)));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "6M70V7W", in_range)],
            vec![],
        );
        let on = |labels: &[&str], bw: u64| {
            let o = origins_of(&q(labels, CENTER, bw), &described_of(&a));
            verdict(&a, &o, None)
        };
        let v = on(&["ofdm"], 7_000_000);
        assert_eq!((v.kind, v.weak), (VerdictKind::Agrees, false), "{v:?}");
        let v = on(&["fm"], 7_000_000);
        assert_eq!(v.kind, VerdictKind::Disagrees, "{v:?}");
        // What layer 1 makes of the same multiplex before a decoder proves: no label, and
        // a width under a quarter of the licence's.
        let v = on(&[], 1_500_000);
        assert_eq!(v.kind, VerdictKind::Disagrees, "{v:?}");
        assert!(v.summary.ends_with("measured unknown, 1500.0 kHz"), "{v:?}");
    }

    #[test]
    fn agreeing_with_one_site_of_a_network_says_how_many_sites_send_it() {
        let in_range = Some((12.3, 315.0, InRange::Yes, Some(-80.0)));
        let mut c = cand("0000001", "S1", CENTER, "12K5F3E", in_range);
        c.network_sites = 4;
        let a = register(vec![c.clone()], vec![]);
        let agrees =
            "register agrees: Example Water Authority, Example Hill, 12.5 kHz FM voice, 12 km";
        assert_eq!(
            verdict_on(&a, "fm", None).summary,
            format!("{agrees}; one of 4 sites sending it on this frequency")
        );
        c.device.polarisation = Some("H".into());
        let a = register(vec![c], vec![]);
        assert_eq!(
            verdict_on(&a, "fm", None).summary,
            format!("{agrees}; one of 4 sites sending it on this frequency (polarisation H here)")
        );
    }

    #[test]
    fn candidates_in_range_that_do_not_fit_disagree_and_the_summary_names_both() {
        let in_range = Some((12.0, 315.0, InRange::Yes, Some(-80.0)));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "16K0F1D", in_range)],
            vec![plan(&[("LAND MOBILE", true)])],
        );
        // Measured as AM: the licence is FM.
        let v = verdict_on(&a, "am", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Disagrees, false), "{v:?}");
        assert_eq!(
            v.summary,
            "register disagrees: licensed here as 16 kHz FM data (Example Water Authority); \
             measured am, 12.5 kHz"
        );
        // A licence far wider than the signal does not fit either.
        let a = register(
            vec![cand("0000001", "S1", CENTER, "200KF3E", in_range)],
            vec![],
        );
        let v = verdict_on(&a, "fm", None);
        assert_eq!(v.kind, VerdictKind::Disagrees, "{v:?}");
        assert!(v.summary.contains("200 kHz FM voice"), "{}", v.summary);
        assert!(v.summary.contains("measured fm, 12.5 kHz"), "{}", v.summary);
    }

    #[test]
    fn no_candidate_in_range_is_unlicensed_and_gives_the_band_purpose() {
        let out = Some((400.0, 315.0, InRange::No, Some(-150.0)));
        let services = [("LAND MOBILE", true), ("FIXED", true), ("AMATEUR", false)];
        let mut a = register(
            vec![cand("0000001", "S1", CENTER, "12K5F3E", out)],
            vec![plan(&services)],
        );
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Unlicensed, false), "{v:?}");
        assert_eq!(
            v.summary,
            "nothing licensed in range; the band is LAND MOBILE, FIXED"
        );
        // Area-wide licences are counted.
        let area: AreaCandidate = serde_json::from_value(serde_json::json!({
            "device": {"center_hz": CENTER, "role": "tx"},
            "licence": {"number": "0000009"},
            "holder": {},
        }))
        .unwrap();
        a.area_candidates = vec![area.clone()];
        let v = verdict_on(&a, "fm", None);
        assert_eq!(
            v.summary,
            "nothing licensed in range; the band is LAND MOBILE, FIXED; \
             1 area-wide licence covers it"
        );
        a.area_candidates = vec![area.clone(), area];
        assert!(
            verdict_on(&a, "fm", None)
                .summary
                .ends_with("; 2 area-wide licences cover it")
        );
        // No candidate at all reads the same.
        let empty = register(vec![], vec![plan(&services)]);
        assert_eq!(verdict_on(&empty, "fm", None).kind, VerdictKind::Unlicensed);
    }

    #[test]
    fn an_unreachable_register_is_unknown_not_unlicensed() {
        let a =
            RegisterAnswer::unreachable("acma", "AU", "candidates: timed out after 5000 ms".into());
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Unknown, false), "{v:?}");
        assert_eq!(
            v.summary,
            "register unreachable: candidates: timed out after 5000 ms"
        );
    }

    #[test]
    fn a_partial_answer_whose_candidates_query_failed_is_unknown_not_unlicensed() {
        // The plan answered and the candidates query did not: nothing is known about
        // licences, which must not read as "nothing licensed".
        let mut a = register(vec![], vec![plan(&[("LAND MOBILE", true)])]);
        a.status = RegisterStatus {
            state: RegisterState::Partial,
            reason: None,
            failed: vec![FailedQuery {
                query: "candidates".into(),
                reason: "execute_sql: the answer has no column `site_precision`".into(),
            }],
        };
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Unknown, false), "{v:?}");
        assert_eq!(
            v.summary,
            "register could not list licences: execute_sql: the answer has no column \
             `site_precision`"
        );
        // Another query failing alone still leaves an honest unlicensed verdict.
        a.status.failed[0].query = "area_devices".into();
        let v = verdict_on(&a, "fm", None);
        assert_eq!(v.kind, VerdictKind::Unlicensed, "{v:?}");
        assert!(
            v.summary.ends_with("; partial answer: area_devices failed"),
            "{}",
            v.summary
        );
    }

    #[test]
    fn on_a_skywave_band_the_verdict_is_weak() {
        let possible = Some((900.0, 315.0, InRange::Possible, None));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "12K5F3E", possible)],
            vec![],
        );
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Agrees, true), "{v:?}");
        assert!(
            v.summary
                .ends_with(" (range cannot be bounded on this band)"),
            "{}",
            v.summary
        );
        let v = verdict_on(&a, "am", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Disagrees, true), "{v:?}");
        // With no geometry at all (no station) every candidate counts, weakly.
        let a = register(vec![cand("0000001", "S1", CENTER, "12K5F3E", None)], vec![]);
        let v = verdict_on(&a, "fm", None);
        assert_eq!((v.kind, v.weak), (VerdictKind::Agrees, true), "{v:?}");
    }

    #[test]
    fn a_measured_level_far_from_the_expected_one_does_not_fit() {
        let in_range = Some((12.0, 315.0, InRange::Yes, Some(-80.0)));
        let a = register(
            vec![cand("0000001", "S1", CENTER, "12K5F3E", in_range)],
            vec![],
        );
        let far = verdict_on(&a, "fm", Some(-80.0 - 40.0));
        assert_eq!(far.kind, VerdictKind::Disagrees, "{far:?}");
        let near = verdict_on(&a, "fm", Some(-80.0 - VERDICT_LEVEL_TOLERANCE_DB + 1.0));
        assert_eq!(near.kind, VerdictKind::Agrees, "{near:?}");
        // No measured level: the level is not considered.
        assert_eq!(verdict_on(&a, "fm", None).kind, VerdictKind::Agrees);
    }
}
