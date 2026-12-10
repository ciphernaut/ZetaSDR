//! A decoded event's envelope: `protocol`, `summary` and `t_ns` on top of the
//! decoder's own fields (after the row's `derive` entries), the summary filled from the
//! mode row's template, plus a normalised `position` when the row maps one.

use serde_json::Value;

use super::{AltUnit, ModeRow, derive};

/// Metres in a foot.
const FT_M: f64 = 0.3048;

/// What a template drops with an absent optional field: the separator run just before it.
fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '·' | ':' | '>' | ',')
}

fn present<'a>(event: &'a Value, field: &str) -> Option<&'a Value> {
    event.get(field).filter(|v| !v.is_null())
}

/// A summary placeholder's number format: `:.N` or `:+.N` (`N` 0-6 decimals, `+` a
/// sign on positive numbers too).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NumberFormat {
    plus: bool,
    decimals: usize,
}

/// The highest `N` of a `:.N` format.
const MAX_DECIMALS: usize = 6;

/// A placeholder's inside split into its names (`a`, `a?`, `a?b`) and its number
/// format, when it ends in a well-formed `:.N` or `:+.N`; `None` otherwise.
pub(super) fn split_format(inner: &str) -> Option<(&str, NumberFormat)> {
    let (names, spec) = inner.rsplit_once(':')?;
    let (plus, spec) = match spec.strip_prefix('+') {
        Some(s) => (true, s),
        None => (false, spec),
    };
    let decimals = spec
        .strip_prefix('.')
        .filter(|d| d.len() == 1)
        .and_then(|d| d.parse::<usize>().ok())
        .filter(|&d| d <= MAX_DECIMALS)?;
    Some((names, NumberFormat { plus, decimals }))
}

/// A value's text: strings unquoted, numbers as printed (or under `format` when one is
/// given), booleans `true`/`false`, `null` the literal `null`, nested values compact JSON.
fn text(v: Option<&Value>, format: Option<NumberFormat>) -> String {
    match (v, format) {
        (None | Some(Value::Null), _) => "null".into(),
        (Some(Value::String(s)), _) => s.clone(),
        (Some(Value::Number(n)), Some(f)) => match (n.as_f64(), f.plus) {
            (Some(x), true) => format!("{x:+.*}", f.decimals),
            (Some(x), false) => format!("{x:.*}", f.decimals),
            (None, _) => n.to_string(),
        },
        (Some(v), _) => v.to_string(),
    }
}

/// An optional placeholder's name split into its label and its field: `MCC mcc` is the
/// label `MCC ` (with its space) and the field `mcc`; a plain `mcc` has no label.
pub(super) fn optional_label(name: &str) -> (&str, &str) {
    match name.rsplit_once(' ') {
        Some((label, field)) if !label.is_empty() && !field.is_empty() => {
            (&name[..label.len() + 1], field)
        }
        _ => ("", name),
    }
}

/// `template` filled from `event`'s fields: `{field}` is the field's text (`null` when
/// absent or null); `{field?}` its text, or nothing together with the separator run
/// (spaces, `·`, `:`, `>`, `,`) of the template just before it when it is absent or
/// null; `{MCC a?}` is the same with a label inside it, written before the value, so a
/// label whose value is absent is left out with it; `{a?b}` is `a` when present and
/// non-null, else `b` as `{b}`. Any of these may end in a number format, `{field:.N}` or
/// `{field:+.N}` (`N` 0-6; `{lat?:.4}`), which prints a number with `N` decimals (and a
/// sign with `+`); a value that is not a number renders as without it. Leading and
/// trailing whitespace is trimmed (a template whose leading optional fields are absent
/// starts at its first present one).
pub fn fill(template: &str, event: &Value) -> String {
    let mut out = String::new();
    // Where the literal text after the last substituted value begins: only that
    // text is separator material, never the end of a value.
    let mut literal_from = 0;
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else {
            break;
        };
        out.push_str(&rest[..open]);
        let inner = &rest[open + 1..open + len];
        rest = &rest[open + len + 1..];
        let (names, format) = match split_format(inner) {
            Some((names, f)) => (names, Some(f)),
            None => (inner, None),
        };
        match names.split_once('?') {
            Some((a, "")) => {
                let (label, a) = optional_label(a);
                match present(event, a) {
                    Some(v) => {
                        out.push_str(label);
                        out.push_str(&text(Some(v), format));
                    }
                    None => {
                        let kept = out[literal_from..].trim_end_matches(is_separator).len();
                        out.truncate(literal_from + kept);
                    }
                }
            }
            Some((a, b)) => match present(event, a) {
                Some(v) => out.push_str(&text(Some(v), format)),
                None => out.push_str(&text(event.get(b), format)),
            },
            None => out.push_str(&text(event.get(names), format)),
        }
        literal_from = out.len();
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Whether the number `v` is outside the bounds `property` declares in the row's event
/// schema: `minimum` and `maximum` inclusive, `exclusiveMinimum` and `exclusiveMaximum`
/// exclusive (JSON Schema). A value that is not a number, a bound that is not one, or a
/// property without bounds is within. A whole value against a whole bound is compared
/// exactly: past 2^53 both round to the same `f64`, and a value just outside the bound
/// would read within it.
fn out_of_bounds(property: &Value, v: &Value) -> bool {
    let Some(x) = v.as_f64() else {
        return false;
    };
    let whole = |y: &Value| {
        y.as_i64()
            .map(i128::from)
            .or_else(|| y.as_u64().map(i128::from))
    };
    let to = |b: &Value| match (whole(v), whole(b)) {
        (Some(x), Some(b)) => Some(x.cmp(&b)),
        _ => b.as_f64().and_then(|b| x.partial_cmp(&b)),
    };
    let beyond = |key: &str, out: fn(std::cmp::Ordering) -> bool| {
        property.get(key).and_then(to).is_some_and(out)
    };
    beyond("minimum", |o| o == std::cmp::Ordering::Less)
        || beyond("maximum", |o| o == std::cmp::Ordering::Greater)
        || beyond("exclusiveMinimum", |o| o != std::cmp::Ordering::Greater)
        || beyond("exclusiveMaximum", |o| o != std::cmp::Ordering::Less)
}

/// `fields` with the row's `derive` entries applied first (see [`derive::apply`]), then
/// `protocol` (the row's), `handler` (the id of the handler that decoded it: `builtin`
/// from an in-process row's stages), `summary` (its template filled from `fields`) and
/// `t_ns` set; every field is kept. `t_ns` is the time in the row's `time` field
/// when the event carries a well-formed one, else `start_ns`. With a row `position`
/// map and its `lat` and `lon` fields both numbers, `position` is
/// `{lat, lon, alt_m}` (`alt_m` `null` unless its field is a number, converted from feet
/// when the map's `alt_unit` is `ft`); one carried in `fields` is dropped when the row's
/// own map writes none. A number outside the bounds its event-schema
/// property declares (JSON Schema's `minimum`, `maximum`, `exclusiveMinimum` and
/// `exclusiveMaximum`) reads `null`, before the summary is filled or the position
/// derived: a handler that forwards a raw value the row's own decoder marks not
/// available publishes the same `null`, never a position of its own.
pub fn envelope(row: &ModeRow, handler: &str, start_ns: u64, mut fields: Value) -> Value {
    if let Value::Object(m) = &mut fields {
        derive::apply(&row.derive, m);
    }
    if let Value::Object(m) = &mut fields {
        let bounds = row
            .event
            .schema
            .get("properties")
            .and_then(Value::as_object);
        if let Some(properties) = bounds {
            for (name, property) in properties {
                if m.get(name).is_some_and(|v| out_of_bounds(property, v)) {
                    m.insert(name.clone(), Value::Null);
                }
            }
        }
    }
    let summary = fill(&row.event.summary, &fields);
    let t_ns = row
        .time
        .as_deref()
        .and_then(|t| fields.get(t))
        .and_then(Value::as_str)
        .and_then(parse_utc_ns)
        .unwrap_or(start_ns);
    let number = |name: &str| fields.get(name).filter(|v| v.is_number()).cloned();
    let position = row.position.as_ref().and_then(|p| {
        let alt_m = p
            .alt_m
            .as_deref()
            .and_then(number)
            .map(|a| match (p.alt_unit, a.as_f64()) {
                (AltUnit::Ft, Some(ft)) => Value::from(ft * FT_M),
                _ => a,
            })
            .unwrap_or(Value::Null);
        Some(serde_json::json!({
            "lat": number(&p.lat)?,
            "lon": number(&p.lon)?,
            "alt_m": alt_m,
        }))
    });
    if let Value::Object(m) = &mut fields {
        m.insert("protocol".into(), row.protocol.clone().into());
        m.insert("handler".into(), handler.into());
        m.insert("summary".into(), summary.into());
        m.insert("t_ns".into(), t_ns.into());
        // The row's map writes the position, and one carried in the fields never
        // survives: a lat or lon the bounds nulled publishes no position, so no
        // unchecked one reaches the map.
        if let Some(p) = position {
            m.insert("position".into(), p);
        } else if row.position.is_some() {
            m.remove("position");
        }
        if let Some(a) = row.access {
            m.insert("access".into(), a.word().into());
        }
    }
    fields
}

/// Mark `event` as a replay of the capture `replay`: an object gains `"replay": id`.
/// `None` (a live job) and a value that is not an object leave it as it is.
pub fn mark_replay(event: &mut Value, replay: Option<&str>) {
    if let (Some(id), Value::Object(m)) = (replay, event) {
        m.insert("replay".into(), id.into());
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.f]Z` (UTC, 1-9 fraction digits) as nanoseconds since the
/// UNIX epoch; `None` when malformed, out of range or before 1970.
fn parse_utc_ns(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let digits = |from: usize, len: usize| -> Option<u64> {
        let d = b.get(from..from + len)?;
        d.iter()
            .all(u8::is_ascii_digit)
            .then(|| d.iter().fold(0_u64, |n, c| n * 10 + u64::from(c - b'0')))
    };
    let punct = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if punct.iter().any(|&(i, c)| b.get(i) != Some(&c)) {
        return None;
    }
    let (year, month, day) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    let (hour, minute, second) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    let frac_ns = match &b[19..] {
        [b'Z'] => 0,
        [b'.', f @ .., b'Z'] if (1..=9).contains(&f.len()) => {
            digits(20, f.len())? * 10_u64.pow(9 - f.len() as u32)
        }
        _ => return None,
    };
    if year < 1970
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    secs.checked_mul(1_000_000_000)?.checked_add(frac_ns)
}

fn days_in_month(year: u64, month: u64) -> u64 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to a date on or after it (H. Hinnant's `days_from_civil`).
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_envelope_of_a_replay_carries_the_capture() {
        let row = crate::modes::parse(include_str!("../../../../modes/adsb_decode.json")).unwrap();
        let mut ev = envelope(&row, "builtin", 7, json!({"icao": "7C6B2E"}));
        mark_replay(&mut ev, Some("01CAP"));
        assert_eq!(ev["replay"], "01CAP");
        assert_eq!(ev["icao"], "7C6B2E");
        assert!(ev.get("protocol").is_some());
    }

    #[test]
    fn an_envelope_of_a_live_job_has_no_replay_member() {
        let row = crate::modes::parse(include_str!("../../../../modes/adsb_decode.json")).unwrap();
        let mut ev = envelope(&row, "builtin", 7, json!({"icao": "7C6B2E"}));
        mark_replay(&mut ev, None);
        assert!(ev.get("replay").is_none());
        let mut not_object = json!(3);
        mark_replay(&mut not_object, Some("01CAP"));
        assert_eq!(not_object, json!(3));
    }

    #[test]
    fn fills_fields() {
        let ev =
            json!({"src": "VK3ABC", "dst": "APRS", "n": 7, "ok": true, "o": {"a": 1}, "z": null});
        assert_eq!(
            fill("{src} > {dst}: {n} {ok}", &ev),
            "VK3ABC > APRS: 7 true"
        );
        assert_eq!(fill("{z} {absent} {o}", &ev), "null null {\"a\":1}");
    }

    #[test]
    fn optional_drops_its_separator() {
        // Absent leading optionals leave no leading separator (hfdl_decode's summary).
        let hfdl = "{icao?} {gs_id?} {gs?} {flight?} {pdu?} {text?}";
        assert_eq!(
            fill(hfdl, &json!({"pdu": "Logon confirm"})),
            "Logon confirm"
        );
        assert_eq!(fill(hfdl, &json!({"icao": null, "gs_id": 4})), "4");
        let ev = json!({"ps": "ZETA FM", "pi": "2AB1", "rt": null});
        assert_eq!(fill("{ps?pi} · {rt?}", &ev), "ZETA FM");
        let ev = json!({"pi": "2AB1", "rt": "hello"});
        assert_eq!(fill("{ps?pi} · {rt?}", &ev), "2AB1 · hello");
        let ev = json!({"icao": "7C6B2E", "lat": -37.8});
        assert_eq!(
            fill("{icao} {callsign?} {alt?} {lat?},{lon?}", &ev),
            "7C6B2E -37.8"
        );
        let ev = json!({"icao": "7C6B2E"});
        assert_eq!(
            fill("{icao} {callsign?} {alt?} {lat?},{lon?}", &ev),
            "7C6B2E"
        );
        let ev = json!({"address": 1234567, "text": "HELLO ZETA"});
        assert_eq!(fill("{address}: {text?}", &ev), "1234567: HELLO ZETA");
        // A value ending in a separator keeps it.
        let ev = json!({"a": "x:", "b": null});
        assert_eq!(fill("{a}{b?}", &ev), "x:");
    }

    #[test]
    fn summary_with_a_missing_field_renders_empty() {
        let ev = json!({"a": 1});
        assert_eq!(fill("{a} {b?}", &ev), "1");
        assert_eq!(fill("{a} {b}", &ev), "1 null");
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(
            fill(
                "{alt:.0} m {vel_v:+.1}",
                &json!({"alt": 12000.4, "vel_v": 5.04})
            ),
            "12000 m +5.0"
        );
        assert_eq!(
            fill("{id} {lat?:.4}", &json!({"id": "S1", "lat": -27.41234})),
            "S1 -27.4123"
        );
        // An absent optional drops with its separator, format or not.
        assert_eq!(fill("{id} {lat?:.4}", &json!({"id": "S1"})), "S1");
        // A non-number renders as text; an integer takes the format too.
        assert_eq!(fill("{id:.1}", &json!({"id": "S1"})), "S1");
        assert_eq!(fill("{n:+.2}", &json!({"n": 3})), "+3.00");
        assert_eq!(fill("{a?b:.1}", &json!({"b": 2.26})), "2.3");
        // A suffix that is not a format is part of the name, as today.
        assert_eq!(fill("{a:x}", &json!({"a": 1})), "null");
    }

    /// The embedded ADS-B row with `edit` applied.
    fn row(edit: impl FnOnce(&mut Value)) -> ModeRow {
        let (_, text) = super::super::ModeRegistry::embedded()
            .into_iter()
            .find(|(f, _)| f.ends_with("adsb_decode.json"))
            .unwrap();
        let mut v: Value = serde_json::from_str(text).unwrap();
        edit(&mut v);
        super::super::parse(&v.to_string()).unwrap()
    }

    #[test]
    fn a_restricted_row_marks_its_events() {
        let ev = envelope(
            &row(|v| v["access"] = "restricted".into()),
            "dump1090",
            7,
            json!({"icao": "7C6B28"}),
        );
        assert_eq!(ev["access"], "restricted");
    }

    #[test]
    fn a_plain_row_adds_no_marker() {
        let ev = envelope(&row(|_| {}), "dump1090", 7, json!({"icao": "7C6B28"}));
        assert!(ev.get("access").is_none());
        // The handler that decoded it, as given.
        assert_eq!(ev["handler"], "dump1090");
    }

    fn positioned() -> ModeRow {
        row(|v| v["position"] = json!({"lat": "lat", "lon": "lon", "alt_m": "alt"}))
    }

    #[test]
    fn alt_unit_ft_converts_in_position() {
        let ev = envelope(
            &row(|_| {}),
            "dump1090",
            7,
            json!({"icao": "7C6B28", "lat": -27.4, "lon": 153.1, "altitude_ft": 21000}),
        );
        let alt = ev["position"]["alt_m"].as_f64().unwrap();
        assert!((alt - 6400.8).abs() < 0.001, "{alt}");
        assert_eq!(ev["position"]["lat"], -27.4);
        assert_eq!(ev["position"]["lon"], 153.1);
        assert_eq!(ev["altitude_ft"], 21000, "the event keeps its own unit");
    }

    #[test]
    fn a_fix_with_no_altitude_is_a_partial_position() {
        let ev = envelope(
            &row(|_| {}),
            "dump1090",
            7,
            json!({"icao": "S1", "lat": -27.4, "lon": 153.1, "altitude_ft": null}),
        );
        assert_eq!(ev["position"]["alt_m"], Value::Null);
        assert_eq!(ev["position"]["lat"], -27.4);
        let ev = envelope(
            &row(|_| {}),
            "dump1090",
            7,
            json!({"icao": "S1", "lat": null, "lon": 153.1, "altitude_ft": 100}),
        );
        assert!(ev.get("position").is_none(), "{ev}");
    }

    #[test]
    fn position_added_from_the_map() {
        let ev = envelope(
            &positioned(),
            "dump1090",
            7,
            json!({"icao": "S1", "lat": -27.4, "lon": 153.1, "alt": 12000.5}),
        );
        assert_eq!(
            ev["position"],
            json!({"lat": -27.4, "lon": 153.1, "alt_m": 12000.5})
        );
        assert_eq!(ev["lat"], -27.4, "the fields are kept");
        // A row without a map adds nothing.
        let ev = envelope(
            &row(|v| v["position"] = Value::Null),
            "dump1090",
            7,
            json!({"lat": -27.4, "lon": 153.1}),
        );
        assert!(ev.get("position").is_none(), "{ev}");
    }

    /// A position the fields carry never survives its lat or lon being nulled: the row's
    /// own map writes the position, and one from the program's line is dropped, so no
    /// unchecked position reaches the map.
    #[test]
    fn an_incoming_position_whose_lat_or_lon_is_nulled_is_dropped() {
        let row = crate::modes::parse(include_str!("../../../../modes/ais_decode.json")).unwrap();
        let ev = envelope(
            &row,
            "ais_catcher",
            7,
            json!({
                "mmsi": 503000001, "msg_type": 1, "lat": 92.0, "lon": 182.0,
                "position": {"lat": 92.0, "lon": 182.0, "alt_m": null}
            }),
        );
        assert_eq!(ev["lat"], Value::Null, "{ev}");
        assert_eq!(ev["lon"], Value::Null, "{ev}");
        assert!(ev.get("position").is_none(), "{ev}");
        // In range, the row's own position stands over the incoming one.
        let ev = envelope(
            &row,
            "ais_catcher",
            7,
            json!({
                "mmsi": 503000001, "msg_type": 1, "lat": -27.3842, "lon": 153.1175,
                "position": {"lat": 92.0, "lon": 182.0}
            }),
        );
        assert_eq!(ev["position"]["lat"], -27.3842, "{ev}");
    }

    /// A whole value against a whole bound past 2^53 compares exactly: the f64 each
    /// rounds to would read a value just outside the bound within it.
    #[test]
    fn an_integer_past_2_53_is_compared_exactly() {
        let row = row(|v| {
            v["event"]["schema"]["properties"]["n"] =
                json!({"type": ["integer", "null"], "maximum": 9_007_199_254_740_992_i64});
        });
        let ev = envelope(
            &row,
            "dump1090",
            7,
            json!({"icao": "S1", "n": 9_007_199_254_740_993_i64}),
        );
        assert_eq!(ev["n"], Value::Null, "{ev}");
        // At the bound, and one under it: kept.
        for n in [9_007_199_254_740_992_i64, 9_007_199_254_740_991_i64] {
            let ev = envelope(&row, "dump1090", 7, json!({"icao": "S1", "n": n}));
            assert_eq!(ev["n"], n, "{ev}");
        }
    }

    /// A number outside the bounds its event-schema property declares reads `null`,
    /// whatever decoder forwarded it: `minimum` and `maximum` inclusive,
    /// `exclusiveMinimum` and `exclusiveMaximum` exclusive, a value that is not a number
    /// and a property without bounds kept as it is.
    #[test]
    fn an_out_of_bounds_number_reads_null() {
        let row = row(|v| {
            let props = &mut v["event"]["schema"]["properties"];
            props["alt"] = json!({"type": ["integer", "null"], "minimum": 0, "maximum": 30000});
            props["n"] =
                json!({"type": ["number", "null"], "minimum": 0, "exclusiveMaximum": 10.5});
            props["m"] = json!({"type": ["number", "null"], "maximum": 5, "exclusiveMinimum": -5});
        });
        let ev = envelope(
            &row,
            "dump1090",
            7,
            json!({"icao": "S1", "alt": 30001, "n": 10.5, "m": -5.0, "lat": 91.0}),
        );
        assert_eq!(ev["alt"], Value::Null);
        assert_eq!(ev["n"], Value::Null);
        assert_eq!(ev["m"], Value::Null);
        assert_eq!(ev["icao"], "S1", "the schema's name is a string, kept");
        assert!(ev.get("position").is_none(), "{ev}");
        let ev = envelope(
            &row,
            "dump1090",
            7,
            json!({"icao": "S1", "alt": 30000, "n": 10.4, "m": 5.0, "lat": -27.4, "lon": 153.1}),
        );
        assert_eq!(ev["alt"], 30000, "the bounds are inclusive");
        assert_eq!(ev["n"], 10.4);
        assert_eq!(ev["m"], 5.0);
        assert_eq!(ev["position"]["lat"], -27.4);
    }

    /// The AIS row's bounds are the built-in decoder's own (`ais_msg`): lat 92, lon 182,
    /// course 360.1 and heading 360, all `null` from the built-in, read `null` from any
    /// handler too, and publish no position (the fields AIS-catcher 0.71 forwards raw).
    #[test]
    fn an_out_of_range_ais_position_reads_null() {
        let row = crate::modes::parse(include_str!("../../../../modes/ais_decode.json")).unwrap();
        let ev = envelope(
            &row,
            "ais_catcher",
            7,
            json!({
                "mmsi": 503000001, "msg_type": 1, "repeat": 0, "nav_status": 0,
                "lat": 92.0, "lon": 182.0, "sog_kt": 12.3, "cog_deg": 360.1,
                "heading_deg": 360
            }),
        );
        for field in ["lat", "lon", "cog_deg", "heading_deg"] {
            assert_eq!(ev[field], Value::Null, "{field} in {ev}");
        }
        assert_eq!(ev["sog_kt"], 12.3, "in range, kept");
        assert!(ev.get("position").is_none(), "{ev}");
        assert_eq!(ev["summary"], "503000001 12.3", "{ev}");
        // The built-in's own values stay.
        let ev = envelope(
            &row,
            "builtin",
            7,
            json!({
                "mmsi": 503000001, "msg_type": 1, "repeat": 0, "nav_status": 0,
                "lat": -27.3842, "lon": 153.1175, "sog_kt": 12.3, "cog_deg": 359.9,
                "heading_deg": 359
            }),
        );
        assert_eq!(ev["position"]["lat"], -27.3842);
        assert_eq!(ev["cog_deg"], 359.9, "the last course the built-in gives");
    }

    #[test]
    fn t_ns_comes_from_the_time_field() {
        let timed = row(|v| {
            v["time"] = "datetime".into();
            v["event"]["schema"]["properties"]["datetime"] = json!({"type": "string"});
        });
        let ev = envelope(
            &timed,
            "dump1090",
            7,
            json!({"datetime": "2026-10-28T02:15:30.500Z"}),
        );
        assert_eq!(ev["t_ns"], 1_793_153_730_500_000_000_u64);
        let ev = envelope(
            &timed,
            "dump1090",
            7,
            json!({"datetime": "1970-01-01T00:00:01Z"}),
        );
        assert_eq!(ev["t_ns"], 1_000_000_000_u64);
        let ev = envelope(
            &timed,
            "dump1090",
            7,
            json!({"datetime": "2024-02-29T00:00:00.123456789Z"}),
        );
        assert_eq!(ev["t_ns"], 1_709_164_800_123_456_789_u64);
        for bad in [
            json!("2026-10-28 02:15:30Z"),
            json!("2026-10-28T02:15:30"),
            json!("2026-13-28T02:15:30Z"),
            json!("2026-02-29T02:15:30Z"),
            json!("2026-10-28T24:00:00Z"),
            json!("2026-10-28T02:15:30.Z"),
            json!("1969-12-31T23:59:59Z"),
            json!(1_793_153_730),
            Value::Null,
        ] {
            let ev = envelope(&timed, "dump1090", 7, json!({ "datetime": bad }));
            assert_eq!(ev["t_ns"], 7, "{bad}");
        }
        let ev = envelope(&timed, "dump1090", 7, json!({}));
        assert_eq!(ev["t_ns"], 7);
    }

    #[test]
    fn an_event_without_a_fix_gets_no_position() {
        let row = positioned();
        let ev = envelope(&row, "dump1090", 7, json!({"lon": 153.1, "alt": 100.0}));
        assert!(ev.get("position").is_none(), "{ev}");
        let ev = envelope(&row, "dump1090", 7, json!({"lat": null, "lon": 153.1}));
        assert!(ev.get("position").is_none(), "{ev}");
        let ev = envelope(&row, "dump1090", 7, json!({"lat": "x", "lon": 153.1}));
        assert!(ev.get("position").is_none(), "{ev}");
        let ev = envelope(&row, "dump1090", 7, json!({"lat": -27.4, "lon": 153.1}));
        assert_eq!(
            ev["position"],
            json!({"lat": -27.4, "lon": 153.1, "alt_m": null})
        );
    }

    /// The H1 report of the design, at the demo station.
    const H1: &str = "#M1BPOSS27231E153071,ALPHA,025131,165,BRAVO,025351";

    /// The ADS-B row with `text`, `downlink` and `alt_ft` in its schema, a position map
    /// in feet on `lat`, `lon`, `alt_ft`, and the design's derive entry with `into`.
    fn deriving_into(into: Value) -> ModeRow {
        row(|v| {
            let props = &mut v["event"]["schema"]["properties"];
            props["text"] = json!({"type": ["string", "null"]});
            props["downlink"] = json!({"type": ["boolean", "null"]});
            props["alt_ft"] = json!({"type": ["integer", "null"]});
            v["position"] =
                json!({"lat": "lat", "lon": "lon", "alt_m": "alt_ft", "alt_unit": "ft"});
            v["derive"] = json!([{
                "when": {"downlink": true}, "from": "text", "extract": "acars_position",
                "into": into,
            }]);
        })
    }

    fn deriving() -> ModeRow {
        deriving_into(json!({"lat": "lat", "lon": "lon", "alt_ft": "alt_ft"}))
    }

    #[test]
    fn a_downlink_text_with_a_fix_gets_lat_lon_and_position() {
        let ev = envelope(
            &deriving(),
            "dump1090",
            7,
            json!({"downlink": true, "text": H1}),
        );
        assert_eq!(ev["lat"], -27.385);
        assert_eq!(ev["lon"], 153.11833);
        assert_eq!(ev["alt_ft"], 16_500);
        assert_eq!(ev["position"]["lat"], -27.385);
        assert_eq!(ev["position"]["lon"], 153.11833);
        let alt = ev["position"]["alt_m"].as_f64().unwrap();
        assert!((alt - 16_500.0 * 0.3048).abs() < 0.001, "{alt}");
        assert_eq!(ev["text"], H1, "the text is kept");
    }

    #[test]
    fn a_text_without_a_fix_adds_no_keys() {
        let ev = envelope(
            &deriving(),
            "dump1090",
            7,
            json!({"downlink": true, "text": "FOB 133.7 POSRPT 0054/09"}),
        );
        for key in ["lat", "lon", "alt_ft", "position"] {
            assert!(ev.get(key).is_none(), "{key} in {ev}");
        }
    }

    #[test]
    fn when_not_holding_skips_the_entry() {
        for ev in [
            json!({"downlink": false, "text": H1}),
            json!({"text": H1}),
            json!({"downlink": null, "text": H1}),
        ] {
            let ev = envelope(&deriving(), "dump1090", 7, ev);
            for key in ["lat", "lon", "alt_ft", "position"] {
                assert!(ev.get(key).is_none(), "{key} in {ev}");
            }
        }
    }

    #[test]
    fn a_structured_fix_is_never_overwritten_or_completed() {
        let ev = envelope(
            &deriving(),
            "dump1090",
            7,
            json!({"downlink": true, "text": H1, "lat": -27.38, "lon": 153.12}),
        );
        assert_eq!(ev["lat"], -27.38);
        assert_eq!(ev["lon"], 153.12);
        assert!(ev.get("alt_ft").is_none(), "{ev}");
        assert_eq!(ev["position"]["lat"], -27.38);
        // One axis set: the text never supplies the other, nor the altitude.
        let ev = envelope(
            &deriving(),
            "dump1090",
            7,
            json!({"downlink": true, "text": H1, "lat": -27.38, "lon": null}),
        );
        assert_eq!(ev["lat"], -27.38);
        assert_eq!(ev["lon"], Value::Null);
        assert!(ev.get("alt_ft").is_none(), "{ev}");
        assert!(ev.get("position").is_none(), "{ev}");
        // Null targets are free: the entry runs.
        let ev = envelope(
            &deriving(),
            "dump1090",
            7,
            json!({"downlink": true, "text": H1, "lat": null, "lon": null, "alt_ft": null}),
        );
        assert_eq!(ev["lat"], -27.385);
        assert_eq!(ev["alt_ft"], 16_500);
    }

    #[test]
    fn into_leaving_alt_out_never_writes_it() {
        let row = deriving_into(json!({"lat": "lat", "lon": "lon"}));
        let ev = envelope(&row, "dump1090", 7, json!({"downlink": true, "text": H1}));
        assert_eq!(ev["lat"], -27.385);
        assert!(ev.get("alt_ft").is_none(), "{ev}");
        assert_eq!(ev["position"]["alt_m"], Value::Null);
    }

    #[test]
    fn summary_sees_the_derived_field() {
        let mut row = deriving();
        row.event.summary = "{lat?:.3}".into();
        let ev = envelope(&row, "dump1090", 7, json!({"downlink": true, "text": H1}));
        assert_eq!(ev["summary"], "-27.385");
    }

    #[test]
    fn a_label_inside_an_optional_goes_with_its_field() {
        let t = "PCI {pci} {MCC mcc?} {MNC mnc?} {snr_db?:.1} dB";
        assert_eq!(
            fill(t, &json!({"pci": 7, "mcc": 505, "mnc": 1, "snr_db": 12.34})),
            "PCI 7 MCC 505 MNC 1 12.3 dB"
        );
        assert_eq!(
            fill(t, &json!({"pci": 7, "mcc": null, "snr_db": 12.34})),
            "PCI 7 12.3 dB"
        );
        assert_eq!(
            fill(t, &json!({"pci": 7, "mcc": 505, "snr_db": null})),
            "PCI 7 MCC 505 dB"
        );
    }

    #[test]
    fn alternative_picks_the_present_one() {
        assert_eq!(fill("{a?b}", &json!({"a": "x", "b": "y"})), "x");
        assert_eq!(fill("{a?b}", &json!({"a": null, "b": "y"})), "y");
        assert_eq!(fill("{a?b}", &json!({})), "null");
    }
}
