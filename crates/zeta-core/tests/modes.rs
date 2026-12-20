//! The mode registry: the embedded rows under `modes/`, the operator directory layered
//! over them, and the `modes_list`/`modes_show`/`modes_reload` ops.

use std::path::Path;

use zeta_core::graph::NodeId;
use zeta_core::modes::{
    Access, Container, Decoder, DecoderKind, Family, Identity, InputStream, ModeId, ModeRegistry,
    ModeState, ModeStateChange, ModesReloaded, ProgramOption, RideStream, Role, SERVED_BY_HANDLERS,
    SubjectWaterfall, parse, policy::HandlerPolicy, template, validate,
};
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{ModeDetail, ModeInfo, Op, OpError, OpResult, Sideband};
use zeta_core::port::Tuning;
use zeta_core::stage::{Backend, StageRegistry};
use zeta_core::types::{Hz, StreamKind};

/// The stages the embedded graph rows are written against.
fn stages() -> StageRegistry {
    let mut r = StageRegistry::new();
    zeta_dsp::register_all(&mut r);
    r
}

const EMBEDDED: [&str; 43] = [
    "acars_decode",
    "adsb_decode",
    "ais_decode",
    "am_demod",
    "aprs_decode",
    "apt_decode",
    "ble_decode",
    "dfm_decode",
    "dmr_decode",
    "dsc_decode",
    "dvbs_decode",
    "dvbs_ip_decode",
    "dvbt_decode",
    "flex_decode",
    "fm_demod",
    "gsmr_decode",
    "hfdl_decode",
    "ism_decode",
    "lorawan_decode",
    "lrpt_decode",
    "lte_decode",
    "m17_decode",
    "m20_decode",
    "meters_decode",
    "morse_decode",
    "p25_decode",
    "pocsag_decode",
    "rds_decode",
    "remote_id_decode",
    "rs41_decode",
    "ssb_demod",
    "sstv_decode",
    "sstv_fm_decode",
    "tetra_decode",
    "thread_decode",
    "vdl2_decode",
    "video_decode",
    "wefax_decode",
    "wfm_demod",
    "wifi_decode",
    "wisun_decode",
    "zigbee_decode",
    "zwave_decode",
];

fn cfg(dir: &Path, modes_dir: &Path) -> NodeConfig {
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
        modes_dir: Some(modes_dir.to_path_buf()),
        handlers_dir: None,
    }
}

/// The embedded `pocsag_decode` row with `name` changed.
fn renamed_pocsag(name: &str) -> String {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("pocsag_decode.json"))
        .expect("embedded pocsag_decode");
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    v["name"] = name.into();
    v.to_string()
}

#[test]
fn embedded_rows_parse_and_validate() {
    let stages = stages();
    let embedded = ModeRegistry::embedded();
    assert_eq!(embedded.len(), EMBEDDED.len());
    for (file, text) in &embedded {
        let row = parse(text).unwrap_or_else(|e| panic!("{file}: {e}"));
        validate(&row, &stages).unwrap_or_else(|e| panic!("{file}: {e}"));
    }
    let reg = ModeRegistry::load(&stages, None);
    assert_eq!(reg.ids(), EMBEDDED);
    for m in reg.all() {
        if !m.has_decoder() {
            // Only a handler runs it; the embedded handler's entry stands ready until
            // probed, so the reason says what serves the row.
            assert_eq!(m.state, ModeState::Unavailable, "{}", m.row.id.0);
            assert!(
                m.reason
                    .as_deref()
                    .is_some_and(|r| r.starts_with(SERVED_BY_HANDLERS)),
                "{}: {:?}",
                m.row.id.0,
                m.reason
            );
            continue;
        }
        assert_eq!(m.state, ModeState::Ready, "{}: {:?}", m.row.id.0, m.reason);
        assert_eq!(m.reason, None);
    }
    assert!(reg.startup_lines().is_empty());
}

#[test]
fn a_broken_override_leaves_the_embedded_row_in_force() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pocsag_decode.json"),
        r#"{"id":"pocsag_decode","bogus":1}"#,
    )
    .unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("pocsag_decode").expect("pocsag_decode listed");
    assert_eq!(m.state, ModeState::Ready);
    assert_eq!(m.file, "modes/pocsag_decode.json");
    assert_eq!(m.row.name, "POCSAG pagers");
    let broken: Vec<_> = reg
        .all()
        .iter()
        .filter(|m| m.state == ModeState::Broken)
        .collect();
    assert_eq!(broken.len(), 1, "{broken:?}");
    let b = broken[0];
    assert!(b.reason.as_deref().unwrap().contains("bogus"), "{b:?}");
    assert!(b.file.ends_with("pocsag_decode.json"), "{b:?}");
    assert_eq!(b.row.id.0, "pocsag_decode@pocsag_decode.json");
    let lines = reg.startup_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("zeta: mode pocsag_decode") && lines[0].contains("bogus"),
        "{lines:?}"
    );
}

#[test]
fn an_operator_row_replaces_an_embedded_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("my_pocsag.json");
    std::fs::write(&path, renamed_pocsag("Local pagers")).unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    assert_eq!(reg.ids(), EMBEDDED);
    let m = reg.get("pocsag_decode").unwrap();
    assert_eq!(m.state, ModeState::Ready);
    assert_eq!(m.row.name, "Local pagers");
    assert_eq!(m.file, path.display().to_string());
}

#[test]
fn a_missing_operator_dir_is_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let reg = ModeRegistry::load(&stages(), Some(&dir.path().join("absent")));
    assert_eq!(reg.ids(), EMBEDDED);
}

#[tokio::test]
async fn modes_list_filters_by_family_and_state() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("junk.json"), r#"{"id":"junk_mode","bogus":1}"#).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let list = async |family, state| match node
        .apply(Op::ModesList {
            family,
            state,
            role: None,
        })
        .await
    {
        Ok(OpResult::Modes { modes }) => modes,
        other => panic!("expected modes, got {other:?}"),
    };
    let all = list(None, None).await;
    assert_eq!(all.len(), EMBEDDED.len() + 1, "{all:?}");
    let aviation: Vec<String> = list(Some(Family::Aviation), None)
        .await
        .into_iter()
        .map(|m| m.id.0)
        .collect();
    assert_eq!(
        aviation,
        ["acars_decode", "adsb_decode", "hfdl_decode", "vdl2_decode"]
    );
    let broken = list(None, Some(ModeState::Broken)).await;
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].id.0, "junk_mode");
    assert!(broken[0].reason.as_deref().unwrap().contains("bogus"));
    // The file to fix: an operator row's path, a built-in row's `modes/<id>.json`.
    assert_eq!(
        broken[0].file,
        modes.join("junk.json").display().to_string()
    );
    let pagers = list(Some(Family::Pagers), Some(ModeState::Ready)).await;
    assert_eq!(pagers.len(), 2);
    assert_eq!(pagers[0].id.0, "flex_decode");
    assert_eq!(pagers[1].id.0, "pocsag_decode");
    // The wire form: snake-case `state`, `family` and `decoder_kind`, nullable fields `null`.
    let v = serde_json::to_value(&pagers[1]).unwrap();
    assert_eq!(v["state"], "ready");
    assert_eq!(v["family"], "pagers");
    assert_eq!(v["decoder_kind"], "graph");
    assert_eq!(v["file"], "modes/pocsag_decode.json");
    // A row of several ranges lists them; one of one range keeps the `[lo, hi]` form.
    assert_eq!(
        v["band"]["range_hz"],
        serde_json::json!([
            [138_000_000, 175_000_000],
            [450_000_000, 470_000_000],
            [927_340_000, 936_660_000]
        ])
    );
    assert_eq!(v["band"]["min_hz"], serde_json::Value::Null);
    let back: zeta_core::ops::ModeInfo = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back, pagers[1]);
    let sondes = list(Some(Family::WeatherScience), None).await;
    let one = serde_json::to_value(&sondes[0]).unwrap();
    assert_eq!(
        one["band"]["range_hz"],
        serde_json::json!([400_050_000, 406_000_000])
    );
    let back: zeta_core::ops::ModeInfo = serde_json::from_value(one).unwrap();
    assert_eq!(back, sondes[0]);
    let adsb = list(Some(Family::Aviation), Some(ModeState::Ready)).await;
    let v = serde_json::to_value(&adsb[1]).unwrap();
    assert_eq!(v["id"], "adsb_decode");
    assert_eq!(v["decoder_kind"], "program");
    assert_eq!(v["reason"], serde_json::Value::Null);
    assert_eq!(v["program"], serde_json::Value::Null);
    assert_eq!(v["checked"], serde_json::Value::Null);
    // `family` and `state` read as `null` (no filter) when left out.
    let e = serde_json::from_value::<Op>(serde_json::json!({"op": "modes_list"}));
    assert!(e.is_ok(), "{e:?}");
    let ok = serde_json::from_value::<Op>(
        serde_json::json!({"op": "modes_list", "family": null, "state": "ready"}),
    );
    assert!(ok.is_ok(), "{ok:?}");
}

/// `modes_dir: None` reads no operator directory (the CLI resolves the default): the
/// node lists exactly the built-in rows.
#[tokio::test]
async fn a_node_without_a_modes_dir_lists_only_the_embedded_rows() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        modes_dir: None,
        handlers_dir: None,
        ..cfg(dir.path(), dir.path())
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    assert_eq!(node.modes().ids(), EMBEDDED);
    for m in node.modes().all() {
        // A row with no decoder of its own waits for a probed handler.
        let want = match m.has_decoder() {
            true => ModeState::Ready,
            false => ModeState::Unavailable,
        };
        assert_eq!(m.file, format!("modes/{}.json", m.row.id.0));
        // SatDump's rows ask the program its version as the node opens, so their state
        // is the host's: ready with SatDump installed, unavailable without it.
        if ["apt_decode", "lrpt_decode"].contains(&m.row.id.0.as_str()) {
            continue;
        }
        assert_eq!(m.state, want, "{}", m.row.id.0);
    }
}

/// `reload_modes` reads the operator directory again: a row written after `open` is
/// listed, and a program row keeps the program and state its probe gave it.
#[tokio::test]
async fn reload_modes_picks_up_a_new_row_and_keeps_program_state() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    // As the CLI's probe leaves them: one program found, one not.
    let mut probed = (*node.modes()).clone();
    probed.set_program("adsb_decode", Some("/usr/bin/dump1090".into()), None);
    let missing = "no program found (tried rs41mod)".to_string();
    probed.set_program("rs41_decode", None, Some(missing.clone()));
    node.modes_handle().set(std::sync::Arc::new(probed));
    let mut row: serde_json::Value = serde_json::from_str(&renamed_pocsag("Local pagers")).unwrap();
    row["id"] = "local_pagers".into();
    std::fs::write(modes.join("local_pagers.json"), row.to_string()).unwrap();
    assert!(
        node.modes().get("local_pagers").is_none(),
        "not before the reload"
    );
    let lines = node.reload_modes().unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    let OpResult::Modes { modes: listed } = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
        .unwrap()
    else {
        panic!("modes")
    };
    let new = listed.iter().find(|m| m.id.0 == "local_pagers");
    assert_eq!(new.map(|m| m.state), Some(ModeState::Ready), "{listed:?}");
    let reg = node.modes();
    let adsb = reg.get("adsb_decode").unwrap();
    assert_eq!(adsb.state, ModeState::Ready);
    assert_eq!(adsb.program, Some("/usr/bin/dump1090".into()));
    let rs41 = reg.get("rs41_decode").unwrap();
    assert_eq!(rs41.state, ModeState::Unavailable);
    assert_eq!(rs41.program, None);
    assert_eq!(rs41.reason, Some(missing));
    // A broken file's startup line is returned.
    std::fs::write(modes.join("bad.json"), r#"{"id":"bad_row"}"#).unwrap();
    let lines = node.reload_modes().unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("zeta: mode bad_row"), "{lines:?}");
}

#[tokio::test]
async fn modes_show_unknown_names_the_known_ids() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    match node
        .apply(Op::ModesShow {
            id: "aprs_decode".into(),
        })
        .await
    {
        Ok(OpResult::Mode { mode }) => {
            assert_eq!(mode.row.id.0, "aprs_decode");
            assert_eq!(mode.row.label, "APRS");
            assert_eq!(mode.state, ModeState::Ready);
        }
        other => panic!("expected mode, got {other:?}"),
    }
    let e = node
        .apply(Op::ModesShow { id: "nope".into() })
        .await
        .unwrap_err();
    let OpError::Unknown {
        field,
        value,
        known,
    } = e
    else {
        panic!("expected unknown, got {e:?}");
    };
    assert_eq!(field, "id");
    assert_eq!(value, "nope");
    assert_eq!(known, EMBEDDED);
}

/// A node's own `schema` lists its operator rows in the `kind` enumeration (MCP and
/// `ask` inline `$defs` into each tool's input schema).
#[tokio::test]
async fn node_schema_lists_operator_rows_as_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let mut row: serde_json::Value = serde_json::from_str(&renamed_pocsag("Local")).unwrap();
    row["id"] = "pocsag_local".into();
    std::fs::write(modes.join("pocsag_local.json"), row.to_string()).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Schema(v)) = node.apply(Op::Schema {}).await else {
        panic!("expected schema");
    };
    let mut seen = 0;
    for part in ["op", "result", "error"] {
        let Some(def) = v[part]["$defs"].get("JobKind") else {
            continue;
        };
        seen += 1;
        let kinds: Vec<&str> = def["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|k| k.as_str())
            .collect();
        assert!(kinds.contains(&"pocsag_local"), "{part}: {kinds:?}");
        assert!(kinds.contains(&"fm_demod"), "{part}: {kinds:?}");
        let mut dedup = kinds.clone();
        dedup.sort_unstable();
        dedup.dedup();
        assert_eq!(dedup.len(), kinds.len(), "{part}: {kinds:?}");
    }
    assert!(seen > 0, "no JobKind in {v}");
}

/// A row named for a built-in job kind other than the five decoders would be listed
/// ready and never started (the name maps to the built-in): it loads broken.
#[test]
fn a_built_in_kind_name_is_refused_as_a_row_id() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["fm_demod", "scan", "identify"] {
        let mut row: serde_json::Value = serde_json::from_str(&renamed_pocsag("x")).unwrap();
        row["id"] = id.into();
        std::fs::write(dir.path().join(format!("{id}.json")), row.to_string()).unwrap();
    }
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    // The embedded `fm_demod` row stays in force; the broken file is listed beside it.
    assert_eq!(reg.get("fm_demod").unwrap().state, ModeState::Ready);
    for id in ["fm_demod", "scan", "identify"] {
        let listed = match id {
            "fm_demod" => "fm_demod@fm_demod.json",
            id => id,
        };
        let m = reg.get(listed).unwrap_or_else(|| panic!("{id} listed"));
        assert_eq!(m.state, ModeState::Broken, "{id}");
        assert_eq!(
            m.reason.as_deref(),
            Some(format!("id: {id} is a built-in job kind").as_str()),
            "{id}"
        );
    }
    // The decoder kinds' own names stay operator-replaceable.
    assert_eq!(reg.get("pocsag_decode").unwrap().state, ModeState::Ready);
}

/// An operator program row reading audio (`adsb_decode`'s row with an audio input and an
/// NBFM demod) expands to `channel → nbfm_demod → external_decode`, the demod's squelch off.
#[test]
fn an_audio_program_row_expands_to_channel_nbfm_external() {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .expect("embedded adsb_decode");
    let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
    row["id"] = "audio_sonde".into();
    row["band"]["min_hz"] = serde_json::Value::Null;
    row["decoder"]["input"] = serde_json::json!({
        "stream": "audio", "format": "s16", "rate_hz": 48000, "via": "stdin", "container": "wav"
    });
    row["decoder"]["demod"] =
        serde_json::json!({"kind": "nbfm", "deviation_hz": 5000, "audio_rate_hz": 48000});
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("audio_sonde.json"), row.to_string()).unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_sonde").expect("audio_sonde listed");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let tuning = Tuning {
        center_hz: Hz(402_500_000),
        bandwidth_hz: Hz(12_500),
    };
    // An audio row takes any band its channel can cut.
    template::check_band(&m.row, None, tuning, 2_400_000).unwrap();
    let g = template::expand(
        &m.row,
        &m.handlers[0],
        None,
        tuning,
        48_000,
        Default::default(),
        None,
        None,
    )
    .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "nbfm_demod", "external_decode"]);
    assert_eq!(
        g.nodes[0].params,
        serde_json::json!({"center_hz": 402_500_000, "bandwidth_hz": 12_500, "out_rate_hz": 48_000})
    );
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({"deviation_hz": 5000, "audio_rate_hz": 48000, "squelch": false})
    );
    assert_eq!(
        g.nodes[2].params,
        serde_json::json!({"mode": "audio_sonde", "bandwidth_hz": 12_500})
    );
    let edges: Vec<(&NodeId, &NodeId, StreamKind)> =
        g.edges.iter().map(|e| (&e.from, &e.to, e.kind)).collect();
    assert_eq!(
        edges,
        [
            (&g.nodes[0].id, &g.nodes[1].id, StreamKind::Iq),
            (&g.nodes[1].id, &g.nodes[2].id, StreamKind::Audio),
        ]
    );
}

/// The embedded adsb_decode row as an operator audio program row with `demod` and a
/// `band_hz` band, written to `dir`: the AM and SSB demodulator tests' base row.
fn audio_demod_row(dir: &Path, id: &str, demod: serde_json::Value, band_hz: u64) {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .expect("embedded adsb_decode");
    let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
    row["id"] = id.into();
    row["band"]["min_hz"] = serde_json::Value::Null;
    row["band"]["bandwidth_hz"] = band_hz.into();
    row["decoder"]["input"] = serde_json::json!({
        "stream": "audio", "format": "s16", "rate_hz": 48000, "via": "stdin", "container": "wav"
    });
    row["decoder"]["demod"] = demod;
    std::fs::write(dir.join(format!("{id}.json")), row.to_string()).unwrap();
}

/// An operator program row reading audio through an AM demod expands to
/// `channel → am_demod → external_decode`, the demod's squelch off, its params exactly
/// `AmParams` (no audio bandwidth, `denoise` left at its default).
#[test]
fn an_audio_program_row_expands_to_channel_am_external() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_am",
        serde_json::json!({"kind": "am", "audio_rate_hz": 48000}),
        10_000,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_am").expect("audio_am listed");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let tuning = Tuning {
        center_hz: Hz(131_725_000),
        bandwidth_hz: Hz(10_000),
    };
    let g = template::expand(
        &m.row,
        &m.handlers[0],
        None,
        tuning,
        48_000,
        Default::default(),
        None,
        None,
    )
    .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "am_demod", "external_decode"]);
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({"audio_rate_hz": 48000, "squelch": false})
    );
    let edges: Vec<(&NodeId, &NodeId, StreamKind)> =
        g.edges.iter().map(|e| (&e.from, &e.to, e.kind)).collect();
    assert_eq!(
        edges,
        [
            (&g.nodes[0].id, &g.nodes[1].id, StreamKind::Iq),
            (&g.nodes[1].id, &g.nodes[2].id, StreamKind::Audio),
        ]
    );
}

/// An operator program row reading audio through an SSB demod expands to
/// `channel → ssb_demod → external_decode`, its params exactly `SsbParams` (no squelch,
/// `denoise` left at its default).
#[test]
fn an_audio_program_row_expands_to_channel_ssb_external() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_ssb",
        serde_json::json!({
            "kind": "ssb", "sideband": "usb",
            "audio_rate_hz": 48000, "audio_bandwidth_hz": 2800
        }),
        5600,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_ssb").expect("audio_ssb listed");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(5_600),
    };
    let g = template::expand(
        &m.row,
        &m.handlers[0],
        None,
        tuning,
        48_000,
        Default::default(),
        None,
        None,
    )
    .unwrap();
    let kinds: Vec<&str> = g.nodes.iter().map(|n| n.kind.as_str()).collect();
    assert_eq!(kinds, ["channel", "ssb_demod", "external_decode"]);
    assert_eq!(
        g.nodes[1].params,
        serde_json::json!({
            "sideband": "usb", "audio_rate_hz": 48000, "audio_bandwidth_hz": 2800
        })
    );
    let edges: Vec<(&NodeId, &NodeId, StreamKind)> =
        g.edges.iter().map(|e| (&e.from, &e.to, e.kind)).collect();
    assert_eq!(
        edges,
        [
            (&g.nodes[0].id, &g.nodes[1].id, StreamKind::Iq),
            (&g.nodes[1].id, &g.nodes[2].id, StreamKind::Audio),
        ]
    );
}

/// An SSB demodulator's audio bandwidth is bounded (the `ssb_demod` stage's own bounds):
/// 8000 Hz is refused at row validation. The row's band is 16000 Hz wide — both
/// sidebands of a legal audio bandwidth — so the band rule cannot be what refuses it:
/// the error names `decoder.demod.audio_bandwidth_hz`, the stage's own bound.
#[test]
fn an_audio_program_rows_ssb_audio_bandwidth_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_ssb",
        serde_json::json!({
            "kind": "ssb", "sideband": "usb",
            "audio_rate_hz": 48000, "audio_bandwidth_hz": 8000
        }),
        16_000,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_ssb").expect("audio_ssb listed");
    assert_ne!(m.state, ModeState::Ready, "8000 Hz is out of bounds");
    let reason = m.reason.as_deref().expect("a reason");
    assert!(
        reason.starts_with("decoder.demod.audio_bandwidth_hz"),
        "the error names the stage's own bound, not the band rule: {reason}"
    );
    assert!(reason.contains("8000"), "{reason}");
}

/// An SSB demodulator names its sideband: a row without one is refused at row
/// validation, the error naming the missing field.
#[test]
fn an_audio_program_rows_ssb_needs_its_sideband() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_ssb",
        serde_json::json!({
            "kind": "ssb", "audio_rate_hz": 48000, "audio_bandwidth_hz": 2800
        }),
        5600,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_ssb").expect("audio_ssb listed");
    assert_ne!(m.state, ModeState::Ready, "a sideband is required");
    let reason = m.reason.as_deref().expect("a reason");
    assert!(reason.contains("sideband"), "{reason}");
}

/// `template::expand`'s `sideband` argument overrides the block's own in the `ssb_demod`
/// node: a row whose block says `usb`, expanded with `Some(lsb)`, gives `lsb` in the node.
#[test]
fn an_expand_sideband_overrides_the_blocks_own() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_ssb",
        serde_json::json!({
            "kind": "ssb", "sideband": "usb",
            "audio_rate_hz": 48000, "audio_bandwidth_hz": 2800
        }),
        5600,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_ssb").expect("audio_ssb listed");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(5600),
    };
    let g = template::expand(
        &m.row,
        &m.handlers[0],
        None,
        tuning,
        48_000,
        Default::default(),
        None,
        Some(Sideband::Lsb),
    )
    .unwrap();
    let node = g.nodes.iter().find(|n| n.kind == "ssb_demod").unwrap();
    assert_eq!(node.params["sideband"], "lsb");
}

/// An SSB row's band holds both sidebands: the job's centre is the suppressed carrier,
/// so a row with a 3000 Hz band and a 2800 Hz audio bandwidth is refused, the error
/// naming both numbers.
#[test]
fn an_audio_program_rows_ssb_band_holds_both_sidebands() {
    let dir = tempfile::tempdir().unwrap();
    audio_demod_row(
        dir.path(),
        "audio_ssb",
        serde_json::json!({
            "kind": "ssb", "sideband": "usb",
            "audio_rate_hz": 48000, "audio_bandwidth_hz": 2800
        }),
        3000,
    );
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("audio_ssb").expect("audio_ssb listed");
    assert_ne!(m.state, ModeState::Ready, "a 3000 Hz band is too narrow");
    let reason = m.reason.as_deref().expect("a reason");
    assert!(reason.contains("3000"), "{reason}");
    assert!(reason.contains("5600"), "{reason}");
}

/// An `am` or `ssb` demodulator's audio rate is above zero: the row's graph resamples
/// its audio to it, and a rate of 0 is refused at row validation, the error naming
/// `decoder.demod.audio_rate_hz`. The same refusal meets a handler entry's `demod`
/// (`validate_program` is shared).
#[test]
fn an_audio_program_rows_am_and_ssb_need_an_audio_rate() {
    for kind in ["am", "ssb"] {
        let demod = match kind {
            "am" => serde_json::json!({"kind": "am", "audio_rate_hz": 0}),
            _ => serde_json::json!({
                "kind": "ssb", "sideband": "usb",
                "audio_rate_hz": 0, "audio_bandwidth_hz": 2800
            }),
        };
        let dir = tempfile::tempdir().unwrap();
        audio_demod_row(dir.path(), "audio_demod", demod, 5600);
        let reg = ModeRegistry::load(&stages(), Some(dir.path()));
        let m = reg.get("audio_demod").expect("audio_demod listed");
        assert_ne!(m.state, ModeState::Ready, "{kind}: a rate of 0 is refused");
        let reason = m.reason.as_deref().expect("a reason");
        assert!(
            reason.starts_with("decoder.demod.audio_rate_hz"),
            "{kind}: the error names the field: {reason}"
        );
        assert!(reason.contains('0'), "{kind}: {reason}");
    }
}

/// The RS41 row is an audio program row: `rs41mod` hears the NBFM demod's audio, its band
/// a range rather than a raster, its events carrying a position.
#[test]
fn the_rs41_row_is_an_audio_program_row() {
    let reg = ModeRegistry::load(&stages(), None);
    let m = reg.get("rs41_decode").expect("rs41_decode embedded");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let Some(Decoder::Program(block)) = &m.row.decoder else {
        panic!("a program row")
    };
    assert_eq!(block.input.stream, InputStream::Audio);
    assert_eq!(block.input.container, Container::Wav);
    assert_eq!(block.programs, ["rs41mod"]);
    assert_eq!(m.row.position.as_ref().map(|p| p.lat.as_str()), Some("lat"));
    assert_eq!(m.row.time.as_deref(), Some("datetime"));
    assert_eq!(
        serde_json::to_value(&m.row.band).unwrap()["range_hz"],
        serde_json::json!([400_050_000, 406_000_000])
    );
    assert!(m.row.band.centers_hz.is_empty());
    assert_eq!(m.row.identify.priority, 1);
    for (id, program) in [("dfm_decode", "dfm09mod"), ("m20_decode", "m20mod")] {
        let m = reg.get(id).expect(id);
        let Some(Decoder::Program(block)) = &m.row.decoder else {
            panic!("{id}: a program row")
        };
        assert_eq!(block.programs, [program]);
        assert_eq!(block.input.stream, InputStream::Audio);
        assert_eq!(m.row.identify.priority, 0);
    }
}

#[tokio::test]
async fn modes_list_and_show_carry_the_subject() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("expected modes");
    };
    let info =
        |id: &str| serde_json::to_value(modes.iter().find(|m| m.id.0 == id).unwrap()).unwrap();
    assert_eq!(info("adsb_decode")["subject"]["key"], "icao");
    assert_eq!(info("adsb_decode")["subject"]["waterfall"], "summary");
    // An aircraft heard by ADS-B is the same subject as the one VDL2 names by its address.
    assert_eq!(
        info("adsb_decode")["subject"]["merge"],
        serde_json::json!(["icao"])
    );
    assert_eq!(info("pocsag_decode")["subject"]["key"], "address");
    let Ok(OpResult::Mode { mode }) = node
        .apply(Op::ModesShow {
            id: "adsb_decode".into(),
        })
        .await
    else {
        panic!("expected mode");
    };
    let v = serde_json::to_value(&mode).unwrap();
    assert_eq!(v["row"]["subject"]["columns"].as_array().unwrap().len(), 4);
    assert_eq!(v["row"]["position"]["alt_unit"], "ft");
    assert_eq!(v["row"]["subject"]["track_points"], 100);
    assert_eq!(v["row"]["subject"]["track_min_m"], 500.0);
}

/// The rows a sonde band must never try live where their signals are: FLEX on the
/// catalogue's 151.837-153.363 MHz, AIS on its two channels, APRS around its centres. Out of range
/// (on the sonde band) a row is not `in_range` and never fits.
#[test]
fn flex_ais_and_aprs_are_tried_only_where_they_live() {
    let mut reg = ModeRegistry::load(&stages(), None);
    for id in ["flex_decode", "ais_decode", "aprs_decode"] {
        reg.set_program(id, Some("/stand-in".into()), None);
    }
    let fit = |center_hz: u64, id: &str| {
        let scored = zeta_core::modes::score::score_rows(
            reg.weights(),
            &reg,
            center_hz,
            25_000,
            "fsk",
            &|_| 0.0,
            &|_| 0.0,
        );
        let s = scored.iter().find(|s| s.mode.row.id.0 == id).unwrap();
        (s.in_range, s.fits_band)
    };
    for center in [401_776_000, 403_025_000, 404_026_000] {
        for id in ["flex_decode", "ais_decode", "aprs_decode"] {
            assert_eq!(fit(center, id), (false, false), "{id} at {center} Hz");
        }
    }
    for (center, id) in [
        (152_000_000, "flex_decode"),
        (161_975_000, "ais_decode"),
        (162_025_000, "ais_decode"),
        (144_800_000, "aprs_decode"),
        (144_390_000, "aprs_decode"),
        (145_175_000, "aprs_decode"),
    ] {
        assert_eq!(fit(center, id), (true, true), "{id} at {center} Hz");
    }
    assert_eq!(fit(156_800_000, "ais_decode"), (false, false));
    // APRS lives on its centres (144.390, 144.800 and the AU 145.175 MHz), not all of
    // 2 m: an FM or M17 signal elsewhere on the band gets no centre credit from it.
    for center in [146_500_000, 147_000_000, 144_200_000] {
        assert_eq!(
            fit(center, "aprs_decode"),
            (false, false),
            "aprs at {center} Hz"
        );
    }
    let aprs = reg.get("aprs_decode").unwrap();
    assert!(aprs.row.band.centers_hz.contains(&145_175_000));
}

/// Identify tries a row of several ranges (the catalogue's) in any of them and nowhere
/// between: POCSAG on VHF, UHF and 927.3-936.7 MHz, FLEX on VHF and 927.3-936.6 MHz,
/// APRS on 2 m and 70 cm; the aviation rows only on their international bands (the VHF
/// aeronautical band, 1090 MHz).
#[test]
fn rows_with_several_ranges_are_tried_in_each_and_not_between() {
    let mut reg = ModeRegistry::load(&stages(), None);
    for id in ["flex_decode", "acars_decode", "vdl2_decode", "adsb_decode"] {
        reg.set_program(id, Some("/stand-in".into()), None);
    }
    let fit = |center_hz: u64, bandwidth_hz: u64, id: &str| {
        let scored = zeta_core::modes::score::score_rows(
            reg.weights(),
            &reg,
            center_hz,
            bandwidth_hz,
            "fsk",
            &|_| 0.0,
            &|_| 0.0,
        );
        let s = scored.iter().find(|s| s.mode.row.id.0 == id).unwrap();
        (s.in_range, s.fits_band)
    };
    let cases: [(&str, u64, &[u64], &[u64]); 6] = [
        (
            "pocsag_decode",
            12_500,
            &[
                148_637_500,
                160_000_000,
                466_075_000,
                452_000_000,
                931_000_000,
            ],
            &[137_000_000, 300_000_000, 471_000_000, 937_000_000],
        ),
        (
            "flex_decode",
            25_000,
            &[152_000_000, 929_612_500, 931_000_000],
            &[151_000_000, 500_000_000, 937_000_000],
        ),
        (
            "aprs_decode",
            12_500,
            &[144_800_000, 432_500_000],
            &[146_500_000, 300_000_000, 435_000_000],
        ),
        (
            "acars_decode",
            10_000,
            &[131_550_000, 119_000_000, 136_500_000],
            &[117_000_000, 403_025_000],
        ),
        (
            "vdl2_decode",
            25_000,
            &[136_975_000, 125_000_000],
            &[138_000_000, 403_025_000],
        ),
        (
            "adsb_decode",
            2_400_000,
            &[1_090_000_000],
            &[978_000_000, 403_025_000],
        ),
    ];
    for (id, width, inside, outside) in cases {
        for &center in inside {
            assert_eq!(fit(center, width, id), (true, true), "{id} at {center} Hz");
        }
        for &center in outside {
            assert_eq!(
                fit(center, width, id),
                (false, false),
                "{id} at {center} Hz"
            );
        }
    }
}

#[test]
fn the_restricted_rows_are_the_pagers_digital_voice_dsc_ism_remotes_and_meters() {
    let reg = ModeRegistry::load(&stages(), None);
    let restricted: Vec<&str> = reg
        .all()
        .iter()
        .filter(|m| m.row.access == Some(Access::Restricted))
        .map(|m| m.row.id.0.as_str())
        .collect();
    assert_eq!(
        restricted,
        [
            "dmr_decode",
            "dsc_decode",
            "flex_decode",
            "ism_decode",
            "meters_decode",
            "p25_decode",
            "pocsag_decode"
        ]
    );
}

#[test]
fn a_row_with_a_bad_access_word_is_broken() {
    let dir = tempfile::tempdir().unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&renamed_pocsag("Secret pagers")).unwrap();
    v["id"] = "secret_pagers".into();
    v["access"] = "secret".into();
    std::fs::write(dir.path().join("secret_pagers.json"), v.to_string()).unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("secret_pagers").expect("listed");
    assert_eq!(m.state, ModeState::Broken);
    assert!(
        m.reason.as_deref().unwrap().starts_with("access:"),
        "{:?}",
        m.reason
    );
}

#[tokio::test]
async fn modes_list_carries_access() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("expected modes");
    };
    let info =
        |id: &str| serde_json::to_value(modes.iter().find(|m| m.id.0 == id).unwrap()).unwrap();
    assert_eq!(info("pocsag_decode")["access"], "restricted");
    assert_eq!(info("aprs_decode")["access"], serde_json::Value::Null);
}

#[test]
fn a_row_with_a_bad_content_word_is_broken() {
    let dir = tempfile::tempdir().unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&renamed_pocsag("Other")).unwrap();
    v["id"] = "other_content".into();
    v["content"] = "other".into();
    std::fs::write(dir.path().join("other_content.json"), v.to_string()).unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("other_content").expect("listed");
    assert_eq!(m.state, ModeState::Broken);
    let reason = m.reason.as_deref().unwrap();
    assert!(
        reason.starts_with("content:") && reason.contains("unknown variant"),
        "{reason}"
    );
}

#[tokio::test]
async fn modes_list_and_show_carry_content() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&renamed_pocsag("Carrier")).unwrap();
    v["id"] = "carrier_decode".into();
    v["content"] = "network_traffic".into();
    std::fs::write(modes.join("carrier_decode.json"), v.to_string()).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("expected modes");
    };
    let infos: Vec<serde_json::Value> = modes
        .iter()
        .map(|m| serde_json::to_value(m).unwrap())
        .collect();
    let carrier = infos.iter().find(|m| m["id"] == "carrier_decode").unwrap();
    assert_eq!(carrier["content"], "network_traffic");
    // Every embedded row with a decoder of its own reports null but the three that say
    // they carry broadcast content (DVB-T, and the two weather-picture rows); one with
    // none, the modes only OnAir decodes, says what it carries.
    for m in infos.iter().filter(|m| m["id"] != "carrier_decode") {
        let broadcast = matches!(
            m["id"].as_str(),
            Some("dvbt_decode" | "lrpt_decode" | "apt_decode")
        );
        let want = match m["decoder_kind"].is_null() {
            // DVB-S's measurement row has no decoder and carries a broadcast.
            true if m["id"] == "dvbs_decode" => serde_json::json!("broadcast"),
            true => serde_json::json!("network_traffic"),
            // DVB-T's row and the two weather-picture rows say they carry broadcast content.
            false if broadcast => serde_json::json!("broadcast"),
            // ISM remotes and meters name their traffic: each event is one device's.
            false if matches!(m["id"].as_str(), Some("ism_decode" | "meters_decode")) => {
                serde_json::json!("network_traffic")
            }
            false => serde_json::Value::Null,
        };
        assert_eq!(m["content"], want, "{}", m["id"]);
    }
    let Ok(OpResult::Mode { mode }) = node
        .apply(Op::ModesShow {
            id: "carrier_decode".into(),
        })
        .await
    else {
        panic!("expected a mode");
    };
    assert_eq!(
        serde_json::to_value(&mode.row).unwrap()["content"],
        "network_traffic"
    );
}

#[test]
fn the_rows_thin_their_tracks_as_planned() {
    let plan = [
        ("adsb_decode", 100, 500.0),
        ("rs41_decode", 500, 100.0),
        ("dfm_decode", 500, 100.0),
        ("m20_decode", 500, 100.0),
        ("aprs_decode", 100, 50.0),
        ("acars_decode", 100, 1000.0),
        ("rds_decode", 100, 0.0),
        ("vdl2_decode", 100, 1000.0),
        ("hfdl_decode", 100, 1000.0),
        ("ais_decode", 200, 50.0),
        ("m17_decode", 100, 50.0),
    ];
    let reg = ModeRegistry::load(&stages(), None);
    for (id, points, min_m) in plan {
        let row = &reg.all().iter().find(|m| m.row.id.0 == id).unwrap().row;
        let sub = row.subject.as_ref().unwrap();
        assert_eq!((sub.track_points, sub.track_min_m), (points, min_m), "{id}");
    }
}

/// AIS runs one decoder per channel and a vessel alternates between the two, so the row
/// merges on `mmsi`: one row per vessel across both jobs, not one per channel.
#[test]
fn ais_merges_a_vessel_across_its_two_channels() {
    let reg = ModeRegistry::load(&stages(), None);
    let row = &reg
        .all()
        .iter()
        .find(|m| m.row.id.0 == "ais_decode")
        .unwrap()
        .row;
    let sub = row.subject.as_ref().unwrap();
    assert_eq!(sub.key, "mmsi");
    assert_eq!(sub.merge, ["mmsi"]);
}

#[test]
fn the_rows_name_the_planned_subjects() {
    type Plan = (
        &'static str,
        &'static str,
        &'static str,
        SubjectWaterfall,
        &'static [&'static str],
        Option<&'static str>,
        Option<&'static str>,
    );
    use SubjectWaterfall::{Fold, Summary};
    let sondes: &[&str] = &["alt", "vel_v"];
    let plan: [Plan; 12] = [
        (
            "adsb_decode",
            "icao",
            "aircraft",
            Summary,
            &["callsign", "altitude_ft", "ground_speed_kt", "track_deg"],
            Some("track_deg"),
            Some("callsign"),
        ),
        (
            "rs41_decode",
            "id",
            "sondes",
            Fold,
            sondes,
            Some("heading"),
            None,
        ),
        (
            "dfm_decode",
            "id",
            "sondes",
            Fold,
            sondes,
            Some("heading"),
            None,
        ),
        (
            "m20_decode",
            "id",
            "sondes",
            Fold,
            sondes,
            Some("heading"),
            None,
        ),
        (
            "pocsag_decode",
            "address",
            "addresses",
            Summary,
            &["kind", "text"],
            None,
            None,
        ),
        (
            "aprs_decode",
            "src",
            "stations",
            Summary,
            &["dst", "info"],
            Some("course_deg"),
            None,
        ),
        (
            "acars_decode",
            "reg",
            "aircraft",
            Summary,
            &["flight", "label", "text"],
            None,
            Some("flight"),
        ),
        ("rds_decode", "pi", "stations", Fold, &[], None, Some("ps")),
        (
            "vdl2_decode",
            "icao",
            "aircraft",
            Summary,
            &["addr_type", "reg", "flight", "label", "text"],
            None,
            Some("flight"),
        ),
        (
            "hfdl_decode",
            "icao",
            "aircraft",
            Summary,
            &["flight", "gs", "pdu", "text"],
            None,
            Some("flight"),
        ),
        (
            "ais_decode",
            "mmsi",
            "vessels",
            Summary,
            &["name", "callsign", "sog_kt", "cog_deg", "destination"],
            Some("cog_deg"),
            Some("name"),
        ),
        (
            "m17_decode",
            "src",
            "stations",
            Fold,
            &["dst", "type", "can", "encryption"],
            None,
            None,
        ),
    ];
    let reg = ModeRegistry::load(&stages(), None);
    for (id, key, name, waterfall, columns, heading, label) in plan {
        let sub = reg
            .all()
            .iter()
            .find(|m| m.row.id.0 == id)
            .unwrap()
            .row
            .subject
            .clone()
            .unwrap_or_else(|| panic!("{id}: no subject"));
        assert_eq!(sub.key, key, "{id}");
        assert_eq!(sub.name, name, "{id}");
        assert_eq!(sub.waterfall, waterfall, "{id}");
        let fields: Vec<&str> = sub.columns.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(fields, columns, "{id}");
        assert_eq!(sub.heading.as_deref(), heading, "{id}");
        assert_eq!(sub.label.as_deref(), label, "{id}");
    }
}

/// The aircraft data-link rows as plan 30 pins them: dumpvdl2 at 105 kHz beside ACARS,
/// dumphfdl at a Kiwi's 12 kHz on the listed (dial) frequency in kHz.
#[test]
fn the_aircraft_link_rows_are_pinned() {
    let reg = ModeRegistry::load(&stages(), None);
    let row = |id: &str| {
        let m = reg.get(id).unwrap_or_else(|| panic!("{id} listed"));
        assert_eq!(m.state, ModeState::Ready, "{id}: {:?}", m.reason);
        serde_json::to_value(&m.row).unwrap()
    };
    let vdl2 = row("vdl2_decode");
    assert_eq!(vdl2["label"], "VDL2");
    assert_eq!(vdl2["protocol"], "vdl2");
    assert_eq!(vdl2["family"], "aviation");
    assert_eq!(vdl2["band"]["bandwidth_hz"], 25000);
    assert_eq!(vdl2["band"]["centers_hz"][0], 136_975_000);
    assert_eq!(vdl2["subject"]["key"], "icao");
    assert_eq!(vdl2["subject"]["merge"], serde_json::json!(["reg", "icao"]));
    // A ground station's subject carries the last uplink's `reg`: it keeps a row of its own.
    assert_eq!(
        vdl2["subject"]["merge_skip"],
        serde_json::json!({"addr_type": "Ground station"})
    );
    assert_eq!(vdl2["position"]["alt_unit"], "ft");
    assert_eq!(vdl2["decoder"]["input"]["rate_hz"], 105_000);
    assert_eq!(
        vdl2["decoder"]["install"]["debian"],
        serde_json::Value::Null
    );
    assert_eq!(vdl2["identify"]["dwell_ms"], 15000);
    assert_eq!(
        vdl2["decoder"]["output"]["fields"]["reg"],
        serde_json::json!({"pointers": ["/vdl2/avlc/acars/reg"], "trim": "."})
    );
    assert_eq!(
        vdl2["decoder"]["output"]["fields"]["sig_level"],
        "/vdl2/sig_level"
    );

    let hfdl = row("hfdl_decode");
    assert_eq!(hfdl["label"], "HFDL");
    assert_eq!(hfdl["protocol"], "hfdl");
    assert_eq!(hfdl["family"], "aviation");
    assert_eq!(hfdl["band"]["bandwidth_hz"], 6000);
    assert_eq!(hfdl["band"]["centers_hz"], serde_json::json!([]));
    assert_eq!(
        hfdl["band"]["range_hz"],
        serde_json::json!([2_800_000, 22_100_000])
    );
    assert_eq!(hfdl["decoder"]["input"]["rate_hz"], 12000);
    assert!(
        hfdl["decoder"]["args"]
            .as_array()
            .unwrap()
            .contains(&"$center_khz".into()),
        "{hfdl}"
    );
    assert_eq!(
        hfdl["decoder"]["install"]["debian"],
        serde_json::Value::Null
    );
    assert_eq!(hfdl["identify"]["dwell_ms"], 40000);
    assert_eq!(hfdl["subject"]["merge"], serde_json::json!(["reg", "icao"]));
    assert_eq!(hfdl["subject"]["merge_skip"], serde_json::json!({}));
    // A frame from an aircraft whose logon was missed has neither `icao` nor `gs_id`: the
    // summary drops absent fields instead of printing `null`.
    let summary = hfdl["event"]["summary"].as_str().unwrap();
    assert_eq!(summary, "{icao?} {gs_id?} {gs?} {flight?} {pdu?} {text?}");
    let fill = zeta_core::modes::summary::fill;
    assert_eq!(
        fill(summary, &serde_json::json!({"pdu": "Performance data"})),
        "Performance data"
    );
    assert_eq!(
        fill(
            summary,
            &serde_json::json!({"gs_id": 4, "gs": "Example GS"})
        ),
        "4 Example GS"
    );
    let fields = &hfdl["decoder"]["output"]["fields"];
    assert!(fields.get("aircraft_id").is_none(), "{fields}");
    assert_eq!(
        fields["gs_id"],
        serde_json::json!(["/hfdl/spdu/src/id", "/hfdl/lpdu/hfnpdu/gs/id"])
    );
}

/// Only `aprs_decode` declares how its subject matches the register (design 4.6): its
/// `src`, against the `callsign`, the AX.25 SSID stripped.
#[test]
fn aprs_has_an_identity_and_the_other_builtins_none() {
    let reg = ModeRegistry::load(&stages(), None);
    for m in reg.all() {
        let identity = m.row.subject.as_ref().and_then(|s| s.identity.clone());
        if m.row.id.0 == "aprs_decode" {
            assert_eq!(
                identity,
                Some(Identity {
                    field: "src".into(),
                    register: "callsign".into(),
                    strip: Some("ssid".into()),
                })
            );
        } else {
            assert_eq!(identity, None, "{}", m.row.id.0);
        }
    }
}

/// An identity naming a field the event schema lacks, a register field other than
/// `callsign`, or a strip other than `ssid` loads broken, the reason naming the field.
#[test]
fn a_bad_identity_is_broken_naming_the_field() {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("aprs_decode.json"))
        .expect("embedded aprs_decode");
    let stages = stages();
    let cases = [
        ("field", serde_json::json!("nope"), "subject.identity.field"),
        (
            "register",
            serde_json::json!("mmsi"),
            "subject.identity.register",
        ),
        (
            "strip",
            serde_json::json!("prefix"),
            "subject.identity.strip",
        ),
    ];
    for (key, value, field) in cases {
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        v["subject"]["identity"][key] = value;
        let row = parse(&v.to_string()).unwrap();
        let e = validate(&row, &stages).expect_err(field);
        assert_eq!(e.field, field, "{e}");
    }
    // `strip` may be null or left out.
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    v["subject"]["identity"]["strip"] = serde_json::Value::Null;
    validate(&parse(&v.to_string()).unwrap(), &stages).unwrap();
    v["subject"]["identity"]
        .as_object_mut()
        .unwrap()
        .remove("strip");
    validate(&parse(&v.to_string()).unwrap(), &stages).unwrap();
}

/// The embedded `pocsag_decode` row as an operator row `id` naming one handler program
/// that no host has.
fn pocsag_with_a_missing_handler(id: &str) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(&renamed_pocsag("Voice pagers")).unwrap();
    v["id"] = id.into();
    v["decoder"]["handlers"] = serde_json::json!([{
        "programs": ["zeta-no-such-handler"],
        "install": {"debian": "nothing", "url": "https://example.invalid"}
    }]);
    v
}

/// A graph row may name handlers: it validates whole against zeta-dsp's stages.
#[test]
fn a_graph_row_with_handlers_validates() {
    let row = parse(&pocsag_with_a_missing_handler("pocsag_voc").to_string()).unwrap();
    validate(&row, &stages()).unwrap();
    assert_eq!(row.handler_blocks().len(), 1);
}

/// A graph row its probe left unavailable is refused by `job_start` with its reason,
/// as a program row is.
#[tokio::test]
async fn job_start_refuses_an_unavailable_graph_row() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let mut reg = ModeRegistry::load(&stages(), None);
    let reason = "c2dec: missing (apt install codec2; u) — modes: pocsag_decode";
    reg.set_program("pocsag_decode", None, Some(reason.into()));
    // OnAir's and multimon-ng's handlers are missing too, whatever this host has, so that no
    // other handler takes the start the row's own cannot (the node's probe leaves it so).
    reg.set_handler_program(
        "pocsag_decode",
        "onair",
        None,
        Some("onair-rx: missing".into()),
    );
    reg.set_handler_program(
        "pocsag_decode",
        "multimon",
        None,
        Some("multimon-ng: missing".into()),
    );
    let node = Node::open_with_modes(
        cfg(dir.path(), &modes),
        stages(),
        vec![],
        Some(std::sync::Arc::new(reg)),
    )
    .await
    .unwrap();
    let e = node
        .apply(Op::JobStart {
            options: Default::default(),
            kind: zeta_core::ops::JobKind::PocsagDecode,
            source: zeta_core::types::SourceId("src".into()),
            center_hz: Hz(153_350_000),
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
        })
        .await
        .unwrap_err();
    let OpError::Other { message } = &e else {
        panic!("{e:?}");
    };
    assert!(message.contains("unavailable"), "{message}");
    assert!(message.contains("c2dec: missing"), "{message}");
}

/// A reload carries a graph row's probed handler state over, as a program row's.
#[tokio::test]
async fn reload_modes_keeps_a_graph_rows_handler_state() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let row = pocsag_with_a_missing_handler("pocsag_voc");
    std::fs::write(modes.join("pocsag_voc.json"), row.to_string()).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let mut probed = (*node.modes()).clone();
    let reason = "zeta-no-such-handler: missing (u) — modes: pocsag_voc".to_string();
    probed.set_program("pocsag_voc", None, Some(reason.clone()));
    node.modes_handle().set(std::sync::Arc::new(probed));
    node.reload_modes().unwrap();
    let reg = node.modes();
    let m = reg.get("pocsag_voc").unwrap();
    assert_eq!(m.state, ModeState::Unavailable);
    assert_eq!(m.reason, Some(reason));
    assert_eq!(reg.get("pocsag_decode").unwrap().state, ModeState::Ready);
}

#[test]
fn every_embedded_row_emits_events_today() {
    let reg = ModeRegistry::load(&stages(), None);
    for m in reg.all() {
        let want: &[StreamKind] = match m.row.id.0.as_str() {
            // M17's, P25's and DMR's speech is ordinary job audio beside their events.
            "m17_decode" | "p25_decode" | "dmr_decode" => &[StreamKind::Event, StreamKind::Audio],
            // Video is its own stream kind, the fields and the lock events beside it.
            "video_decode" => &[StreamKind::Video, StreamKind::Event],
            // The frame stages publish each frame as a packet beside its event.
            "aprs_decode" => &[StreamKind::Event, StreamKind::Packet],
            // dump1090's Beast output is the ADS-B row's packets.
            "adsb_decode" => &[StreamKind::Event, StreamKind::Packet],
            _ if matches!(m.row.decoder, Some(Decoder::Frame(_))) => {
                &[StreamKind::Event, StreamKind::Packet]
            }
            // A demodulator gives audio, and its squelch's events when it has one.
            "fm_demod" | "am_demod" => &[StreamKind::Audio, StreamKind::Event],
            "wfm_demod" | "ssb_demod" => &[StreamKind::Audio],
            // A program row that stores artefacts gives that stream beside its events.
            _ if matches!(&m.row.decoder, Some(Decoder::Program(p)) if p.artefacts.is_some()) => {
                &[StreamKind::Event, StreamKind::Artefact]
            }
            // A row with no decoder of its own gives nothing until a handler is ready.
            _ if m.row.decoder.is_none() => &[],
            _ => &[StreamKind::Event],
        };
        assert_eq!(m.outputs, want, "{}", m.row.id.0);
    }
}

#[test]
fn rows_that_cut_frames_list_packet() {
    let reg = ModeRegistry::load(&stages(), None);
    for m in reg.all() {
        let id = m.row.id.0.as_str();
        let lists = m.outputs.contains(&StreamKind::Packet);
        match &m.row.decoder {
            Some(Decoder::Frame(_)) => {
                assert_eq!(m.outputs, [StreamKind::Event, StreamKind::Packet], "{id}");
            }
            // APRS cuts frames in process; ADS-B's program writes them (Beast).
            _ if id == "aprs_decode" || id == "adsb_decode" => {
                assert_eq!(m.outputs, [StreamKind::Event, StreamKind::Packet], "{id}");
            }
            _ => assert!(!lists, "{id} lists packet"),
        }
    }
    for id in ["pocsag_decode", "rds_decode", "video_decode"] {
        assert!(!reg.get(id).unwrap().outputs.contains(&StreamKind::Packet));
    }
}

/// The M17 row runs its stage in-process and Codec 2 through its one handler, `c2dec`,
/// optional as the P25 and DMR rows' `zeta-mbe` is: without it the streams are reported
/// with no audio.
#[test]
fn the_m17_row_names_c2dec() {
    let reg = ModeRegistry::load(&stages(), None);
    let m = reg.get("m17_decode").expect("m17_decode listed");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let blocks = m.row.handler_blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].programs, ["c2dec".to_string()]);
    assert!(blocks[0].optional);
    let p25 = reg.get("p25_decode").unwrap().row.handler_blocks();
    assert!(p25[0].optional);
    let v = serde_json::to_value(&m.row).unwrap();
    assert_eq!(v["family"], "amateur_voice");
    assert_eq!(v["band"]["bandwidth_hz"], 12500);
    assert_eq!(v["label"], "M17");
    assert_eq!(v["identify"]["quick"], serde_json::Value::Null);
    assert_eq!(v["catalogue"], serde_json::json!(["m17-rf-protocol"]));
}

#[tokio::test]
async fn modes_list_reports_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("expected modes");
    };
    let aprs = modes.iter().find(|m| m.id.0 == "aprs_decode").unwrap();
    let v = serde_json::to_value(aprs).unwrap();
    assert_eq!(v["outputs"], serde_json::json!(["event", "packet"]));
}

#[test]
fn outputs_of_a_graph_row_are_its_terminal_stages_kinds() {
    let mut row: serde_json::Value =
        serde_json::from_str(&renamed_pocsag("Pagers and voice")).unwrap();
    row["id"] = "pocsag_voice".into();
    row["decoder"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "fm", "kind": "nbfm_demod",
            "params": {"deviation_hz": 3000, "audio_rate_hz": 48000, "squelch": false}
        }));
    row["decoder"]["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "from": "channel", "to": "fm", "kind": "iq"
        }));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pv.json"), row.to_string()).unwrap();
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    let m = reg.get("pocsag_voice").unwrap();
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    assert_eq!(m.outputs, [StreamKind::Event, StreamKind::Audio]);
}

#[test]
fn video_decode_is_embedded_and_validates() {
    let reg = ModeRegistry::load(&stages(), None);
    let m = reg
        .all()
        .iter()
        .find(|m| m.row.id.0 == "video_decode")
        .expect("video_decode is embedded");
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    assert_eq!(format!("{:?}", m.row.family), "Tv");
    assert_eq!(m.row.test.as_ref().unwrap().bandwidth_hz, Some(8_000_000));
}

#[test]
fn a_row_test_without_bandwidth_hz_still_parses() {
    let reg = ModeRegistry::load(&stages(), None);
    let m = reg
        .all()
        .iter()
        .find(|m| m.row.id.0 == "pocsag_decode")
        .unwrap();
    assert_eq!(m.row.test.as_ref().unwrap().bandwidth_hz, None);
}

/// A handler file `id` serving `adsb_decode` with the row's own `input` and `output`
/// (a known-good block), `edit` applied to the whole file.
fn adsb_handler_file(id: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .expect("embedded adsb_decode");
    let row: serde_json::Value = serde_json::from_str(text).unwrap();
    let d = &row["decoder"];
    let mut file = serde_json::json!({
        "id": id,
        "name": "Alternative",
        "programs": ["zeta-alt-decoder"],
        "install": {"url": "https://example.invalid/alt"},
        "modes": {
            "adsb_decode": {
                "args": ["--rate", "$rate_hz", "--port", "$port"],
                "input": d["input"],
                "output": d["output"],
            }
        }
    });
    edit(&mut file);
    file.to_string()
}

/// `entry` (a handler file's mode entry) giving pcap on `$packet_port`, which its args
/// name.
fn with_pcap_port(entry: &mut serde_json::Value) {
    entry["args"]
        .as_array_mut()
        .unwrap()
        .extend(["--pcap-port".into(), "$packet_port".into()]);
    entry["packets"] = serde_json::json!({"via": "tcp", "port": "$packet_port", "parser": "pcap"});
}

/// The registry over the embedded rows with `files` (name, contents) in a handlers
/// directory.
fn with_handler_files(files: &[(&str, &str)]) -> ModeRegistry {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    ModeRegistry::load_with(&stages(), None, Some(dir.path()))
}

/// The first handler file of `reg` read from the handlers directory (not embedded, as
/// `handlers/onair.json` is).
fn operator_file(reg: &ModeRegistry) -> &zeta_core::modes::LoadedHandlerFile {
    reg.handler_files()
        .iter()
        .find(|f| !f.file.starts_with("handlers/"))
        .expect("an operator handler file")
}

/// The ids of `mode`'s handlers, the row's own first.
fn handler_ids(reg: &ModeRegistry, mode: &str) -> Vec<String> {
    reg.get(mode)
        .unwrap()
        .handlers
        .iter()
        .map(|h| h.id.clone())
        .collect()
}

#[test]
fn a_handler_file_adds_a_handler_to_each_mode_it_lists() {
    let reg = with_handler_files(&[("alt.json", &adsb_handler_file("alt", |_| {}))]);
    // The row's own first, then the files' by id: alt beside the embedded onair.
    assert_eq!(
        handler_ids(&reg, "adsb_decode"),
        ["dump1090", "alt", "onair"]
    );
    let own = reg.handler("adsb_decode", "dump1090").unwrap();
    assert!(!own.in_process);
    assert_eq!(own.file, "modes/adsb_decode.json");
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert!(!alt.in_process);
    assert_eq!(alt.name, "Alternative");
    assert_eq!(alt.outputs, [StreamKind::Event]);
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    assert!(alt.file.ends_with("alt.json"), "{}", alt.file);
    let block = reg.program_block("adsb_decode", "alt").unwrap();
    assert_eq!(block.programs, ["zeta-alt-decoder"]);
    assert_eq!(block.install.url, "https://example.invalid/alt");
    assert_eq!(block.args, ["--rate", "$rate_hz", "--port", "$port"]);
    assert_eq!(
        reg.program_block("adsb_decode", "dump1090")
            .unwrap()
            .programs[0],
        "dump1090"
    );

    let with_packets = adsb_handler_file("alt", |f| with_pcap_port(&mut f["modes"]["adsb_decode"]));
    let reg = with_handler_files(&[("alt.json", &with_packets)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.outputs, [StreamKind::Event, StreamKind::Packet]);
    assert!(
        reg.program_block("adsb_decode", "alt")
            .unwrap()
            .packets
            .is_some()
    );

    // A mode no operator file lists has its own handler and the embedded ones; a graph row's own is `builtin`.
    assert_eq!(
        handler_ids(&reg, "aprs_decode"),
        ["builtin", "direwolf", "onair"]
    );
    let builtin = reg.handler("aprs_decode", "builtin").unwrap();
    assert!(builtin.in_process);
    assert_eq!(builtin.state, ModeState::Ready);
    assert_eq!(builtin.outputs, reg.get("aprs_decode").unwrap().outputs);
    assert_eq!(reg.program_block("aprs_decode", "builtin"), None);
    // A graph row with helper programs is `builtin` and in process too, OnAir's after it.
    assert_eq!(handler_ids(&reg, "dmr_decode"), ["builtin", "onair"]);
    assert!(reg.handler("dmr_decode", "builtin").unwrap().in_process);
}

/// `handlers/onair.json` serves its modes, the bus modes and the polled ones: each is a
/// handler of its row, last in its list, whose program is `onair-rx`, at the receiver's
/// input rate; the modes with packets give events and packets, DVB-T and DVB-S events and their
/// transport stream, the others events only;
/// none is broken.
#[test]
fn the_embedded_onair_handler_serves_its_modes() {
    let mut reg = ModeRegistry::load(&stages(), None);
    zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "onair")
        .expect("the embedded onair file");
    assert_eq!(file.broken_entries(), Vec::<String>::new());
    let events = [StreamKind::Event];
    let both = [StreamKind::Event, StreamKind::Packet];
    let ts = [StreamKind::Event, StreamKind::Ts];
    // (mode id, the streams its OnAir entry gives, its input rate)
    let modes: [(&str, &[StreamKind], u64); 28] = [
        ("pocsag_decode", &events, 1_000_000),
        ("flex_decode", &events, 1_000_000),
        ("acars_decode", &events, 1_000_000),
        ("aprs_decode", &both, 240_000),
        ("ais_decode", &both, 250_000),
        ("vdl2_decode", &events, 250_000),
        ("hfdl_decode", &events, 24_000),
        ("rs41_decode", &events, 2_000_000),
        ("dfm_decode", &events, 2_000_000),
        ("m20_decode", &events, 2_000_000),
        ("rds_decode", &events, 500_000),
        ("dmr_decode", &events, 48_000),
        ("p25_decode", &events, 250_000),
        ("m17_decode", &events, 250_000),
        // DVB-T also gives its transport stream (`--ts-port`, onair-rx 0.5.0).
        ("dvbt_decode", &ts, 10_000_000),
        // OnAir's Sub-GHz sensors mode (onair-rx 0.6.0), beside the row's own rtl_433.
        ("ism_decode", &events, 250_000),
        // The modes only OnAir decodes: events and each mode's packets.
        ("ble_decode", &both, 4_000_000),
        ("lorawan_decode", &both, 2_000_000),
        ("zigbee_decode", &both, 4_000_000),
        ("thread_decode", &both, 4_000_000),
        ("zwave_decode", &both, 2_000_000),
        ("wifi_decode", &both, 20_000_000),
        ("wisun_decode", &both, 2_000_000),
        ("tetra_decode", &both, 2_000_000),
        ("gsmr_decode", &both, 2_000_000),
        ("lte_decode", &both, 20_000_000),
        ("dvbs_ip_decode", &both, 10_000_000),
        // DVB-S's broadcast row: the same program, no packets, its transport stream
        // (`--ts-port`, onair-rx 0.7.0).
        ("dvbs_decode", &ts, 10_000_000),
    ];
    for (id, outputs, rate) in modes {
        assert_eq!(
            handler_ids(&reg, id).last(),
            Some(&"onair".to_string()),
            "{id}"
        );
        let h = reg.handler(id, "onair").unwrap();
        assert_eq!(h.outputs, outputs, "{id}");
        assert!(!h.in_process, "{id}");
        // Only ever the program, missing or older than the file's 0.6.0 (DVB-S's entry:
        // its own 0.7.0), or its version unread, keeps it from ready.
        if h.state != ModeState::Ready {
            let reason = h.reason.as_deref().unwrap_or_default();
            assert!(onair_program_reason(reason), "{id}: {reason}");
        }
        let block = reg.program_block(id, "onair").unwrap();
        assert_eq!(block.programs, ["onair-rx"], "{id}");
        assert_eq!(block.input.rate_hz, rate, "{id}");
    }
    let aprs = reg.program_block("aprs_decode", "onair").unwrap();
    let packets = aprs.packets.as_ref().expect("onair's packets");
    assert_eq!(
        packets.link_type_numbers().into_iter().collect::<Vec<_>>(),
        [(3, zeta_core::stream::LinkType::Ax25)]
    );
    let ais = reg.program_block("ais_decode", "onair").unwrap();
    let packets = ais.packets.as_ref().expect("onair's AIS packets");
    assert_eq!(
        packets.link_type_numbers().into_iter().collect::<Vec<_>>(),
        [(101, zeta_core::stream::LinkType::RawIp)]
    );
    // OnAir publishes an ACARS message only when its CRC fitted: crc_ok is a constant.
    assert_eq!(
        reg.handler_consts("acars_decode", "onair"),
        std::collections::BTreeMap::from([("crc_ok".to_string(), serde_json::json!(true))])
    );
    // The voice modes' audio is not tapped: DMR and P25 say so, M17's row has no such field.
    for id in ["dmr_decode", "p25_decode"] {
        assert_eq!(
            reg.handler_consts(id, "onair"),
            std::collections::BTreeMap::from([("audio".to_string(), serde_json::json!(false))]),
            "{id}"
        );
    }
    assert!(reg.handler_consts("m17_decode", "onair").is_empty());
    // Analog video missed the listing bar (no one rate locks a full FPV swing and keeps
    // real time on an empty channel): OnAir is not one of its handlers.
    assert_eq!(handler_ids(&reg, "video_decode"), ["builtin"]);
    assert!(reg.handler("video_decode", "onair").is_none());
    assert_eq!(reg.program_block("video_decode", "onair"), None);
}

/// Whether `reason` is one the probe of `onair-rx` gives: missing, older than the
/// embedded file's least version (or `dvbs_decode`'s own), or its version not read.
fn onair_program_reason(reason: &str) -> bool {
    reason.starts_with("onair-rx: missing")
        || reason.contains(" is older than 0.6.0 (")
        || reason.contains(" is older than 0.7.0 (")
        || reason.contains(": its version could not be read (")
}

/// OnAir's entry for `ism_decode` decodes as the row's own rtl_433 does: the same added
/// decoder, Kerui's left out, the same input gain, and the same fields but the measured
/// frequency, which OnAir does not give.
#[test]
fn the_onair_ism_entry_matches_the_rows_own_decoder() {
    let row: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/ism_decode.json")).unwrap();
    let file: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/onair.json")).unwrap();
    let (own, onair) = (&row["decoder"], &file["modes"]["ism_decode"]);
    let after = |block: &serde_json::Value, flag: &str| {
        let args = block["args"].as_array().unwrap();
        let i = args.iter().position(|a| a == flag).expect("the flag");
        args[i + 1].as_str().unwrap().to_string()
    };
    assert_eq!(after(own, "-X"), after(onair, "--flex"));
    assert_eq!(
        after(own, "-R"),
        format!("-{}", after(onair, "--no-decoder"))
    );
    assert_eq!(own["input"], onair["input"]);
    let mut fields = own["output"]["fields"].clone();
    fields.as_object_mut().unwrap().remove("freq");
    assert_eq!(fields, onair["output"]["fields"]);
}

/// OnAir writes Z-Wave MPDUs as link type 148 (USER1), which the node names for Mode S:
/// the entry remaps it to USER2 (149), so a capture is not dissected as Mode S.
#[test]
fn the_onair_zwave_entry_writes_user2_not_mode_s() {
    let mut reg = ModeRegistry::load(&stages(), None);
    zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "onair")
        .unwrap();
    assert_eq!(file.broken_entries(), Vec::<String>::new());
    let block = reg.program_block("zwave_decode", "onair").unwrap();
    let packets = block.packets.as_ref().expect("onair's Z-Wave packets");
    assert_eq!(
        packets.link_type_numbers().into_iter().collect::<Vec<_>>(),
        [(148, zeta_core::stream::LinkType::Other(149))]
    );
}

/// A status line mapped through an entry's field paths, as zeta-ext's `apply_fields`: the
/// first pointer that resolves to a non-null value; the `trim` form strips its characters
/// from a string result.
fn map_fields(
    paths: &std::collections::BTreeMap<String, zeta_core::modes::FieldPath>,
    line: &serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    use zeta_core::modes::FieldPath;
    paths
        .iter()
        .filter_map(|(k, p)| {
            let v = p
                .pointers()
                .iter()
                .filter_map(|p| line.pointer(p))
                .find(|v| !v.is_null())?;
            let v = match (p, v.as_str()) {
                (FieldPath::Trimmed(t), Some(s)) => {
                    serde_json::Value::from(s.trim_matches(|c| t.trim.contains(c)))
                }
                _ => v.clone(),
            };
            Some((k.clone(), v))
        })
        .collect()
}

/// OnAir's `dvbt_decode` entry reads the wrapper's status lines (`fixtures/
/// onair-dvbt-status.jsonl`: two lines `onair-rx` wrote on its own generated multiplex,
/// one before lock and one locked with the service list) as the node's `json_lines` stage
/// does: `output.fields` onto the row's fields, `extra` beside them. Each event passes the
/// row's schema; the locked one carries the signalling and `services` names `ZETA TEST`.
#[test]
fn the_onair_dvbt_entry_maps_a_status_line() {
    let mut reg = ModeRegistry::load(&stages(), None);
    zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let block = reg.program_block("dvbt_decode", "onair").unwrap();
    let fields = block.output.fields.expect("the entry's field map");
    let extra = reg.handler_extra("dvbt_decode", "onair");
    assert_eq!(extra.keys().collect::<Vec<_>>(), ["services"]);
    assert!(reg.handler_consts("dvbt_decode", "onair").is_empty());
    let schema = &reg.get("dvbt_decode").unwrap().row.event.schema;
    let validator = jsonschema::validator_for(schema).unwrap();
    let text = include_str!("fixtures/onair-dvbt-status.jsonl");
    let events: Vec<serde_json::Value> = text
        .lines()
        .map(|l| {
            let line: serde_json::Value = serde_json::from_str(l).unwrap();
            let mut ev = map_fields(&fields, &line);
            ev.extend(map_fields(&extra, &line));
            serde_json::Value::Object(ev)
        })
        .collect();
    assert_eq!(events.len(), 2);
    for ev in &events {
        assert!(validator.is_valid(ev), "{ev}");
        assert!(ev["locked"].is_boolean(), "{ev}");
    }
    let (searching, locked) = (&events[0], &events[1]);
    assert_eq!(searching["locked"], false);
    assert_eq!(searching["lock"], "searching");
    assert!(searching.get("bandwidth_hz").is_none(), "{searching}");
    assert_eq!(locked["locked"], true);
    assert_eq!(locked["lock"], "locked");
    assert_eq!(locked["bandwidth_hz"], 8_000_000);
    assert_eq!(locked["mode"], "8K");
    assert_eq!(locked["guard"], "1/8");
    assert_eq!(locked["constellation"], "64-QAM");
    assert_eq!(locked["code_rate"], "3/4");
    assert!(locked["snr_db"].is_number(), "{locked}");
    let names: Vec<&str> = locked["services"]
        .as_array()
        .expect("services")
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"ZETA TEST"), "{locked}");
}

/// The `dvbs_decode` entry on `onair-rx` 0.7.0's DVB-S status lines
/// (`fixtures/onair-dvbs-status.jsonl`, each run with the entry's `--standard dvbs`: the
/// first locked line on the generated carrier at 2/3 and at 7/8, the line on 2 s of
/// silence, and the line on `onair-gen`'s DVB-S2 carrier, GSE in QPSK 2/3 at 2.279 Msym/s).
/// Each event passes the row's schema; the symbol rate and the offset stay integers; the
/// code rate is the program's own; an unlocked line carries `locked` alone; a DVB-S2
/// carrier does not lock. The entry passes the hint, serves its transport stream on
/// `$ts_port`, gives no packets, and holds `onair-rx` to 0.7.0 alone. The row is passed
/// over unless named.
#[test]
fn the_onair_dvbs_entry_maps_a_status_line() {
    let mut reg = ModeRegistry::load(&stages(), None);
    zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let block = reg.program_block("dvbs_decode", "onair").unwrap();
    assert!(block.packets.is_none(), "the row writes no packets");
    assert!(
        !block.args.iter().any(|a| a.contains("pcap")),
        "{:?}",
        block.args
    );
    let after = |flag: &str| {
        let i = block.args.iter().position(|a| a == flag).expect(flag);
        block.args[i + 1].clone()
    };
    assert_eq!(after("--standard"), "dvbs");
    assert_eq!(after("--ts-port"), "$ts_port");
    let transport = block.transport.as_ref().expect("the transport declaration");
    assert_eq!(
        serde_json::to_value(transport).unwrap(),
        serde_json::json!({"via": "tcp", "port": "$ts_port", "container": "mpegts"})
    );
    // The entry's own least version; the file's stays 0.6.0 for every other entry.
    assert_eq!(block.version.as_ref().unwrap().min, "0.7.0");
    assert_eq!(
        reg.program_block("dvbt_decode", "onair")
            .unwrap()
            .version
            .unwrap()
            .min,
        "0.6.0"
    );
    let fields = block.output.fields.expect("the entry's field map");
    assert_eq!(
        fields.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "code_rate",
            "esno_db",
            "inverted",
            "locked",
            "mer_db",
            "offset_hz",
            "roll_off",
            "roll_off_source",
            "rs_clean",
            "rs_corrected",
            "rs_failed",
            "standard",
            "symbol_rate_baud"
        ]
    );
    let schema = &reg.get("dvbs_decode").unwrap().row.event.schema;
    let validator = jsonschema::validator_for(schema).unwrap();
    let events: Vec<serde_json::Value> = include_str!("fixtures/onair-dvbs-status.jsonl")
        .lines()
        .map(|l| serde_json::Value::Object(map_fields(&fields, &serde_json::from_str(l).unwrap())))
        .collect();
    assert_eq!(events.len(), 4);
    for ev in &events {
        assert!(validator.is_valid(ev), "{ev}");
        assert!(ev["locked"].is_boolean(), "{ev}");
    }
    let (a, b, unlocked, s2) = (&events[0], &events[1], &events[2], &events[3]);
    assert_eq!(a["locked"], true);
    assert_eq!(a["standard"], "dvbs");
    assert_eq!(a["code_rate"], "2/3");
    assert_eq!(b["code_rate"], "7/8");
    assert_eq!(a["esno_db"], 19.9);
    assert_eq!(a["mer_db"], 19.9);
    assert_eq!(a["roll_off"], 0.35);
    assert_eq!(a["roll_off_source"], "measured");
    assert_eq!(a["inverted"], false);
    assert_eq!(a["rs_clean"], 108);
    assert_eq!(a["rs_failed"], 0);
    // An integer stays one: not 1000000.0, and a negative offset stays whole.
    assert!(a["symbol_rate_baud"].is_u64(), "{a}");
    assert_eq!(a["symbol_rate_baud"], 1_000_000);
    assert!(a["offset_hz"].is_i64(), "{a}");
    assert_eq!(a["offset_hz"], -8);
    assert_eq!(
        unlocked,
        &serde_json::json!({"locked": false}),
        "an unlocked line carries locked alone"
    );
    // The summary drops a label with its absent field: an unlocked line reads `locked false`.
    let template = &reg.get("dvbs_decode").unwrap().row.event.summary;
    let fill = zeta_core::modes::summary::fill;
    assert_eq!(fill(template, unlocked), "locked false");
    assert_eq!(
        fill(template, a),
        "locked true · dvbs 2/3 Bd 1000000 Es/N0 19.9"
    );
    // With the entry's `--standard dvbs` a DVB-S2 carrier does not lock: the program skips
    // the DVB-S2 frame hunt, and its line is an unlocked one. Without the hint the same
    // carrier read `locked: true`, `standard: dvbs2` (plan 57, Phase A). The real guard is
    // the assertion above that the entry's args carry `--standard dvbs`; this recorded line
    // only shows the shape the row then sees, the same as the unlocked one.
    assert_eq!(s2, &serde_json::json!({"locked": false}));
    // The row is offered only when named, and has no decoder of its own.
    let row = &reg.get("dvbs_decode").unwrap().row;
    assert!(row.identify.when_named);
    assert!(row.decoder.is_none());
    assert_eq!(row.band.range_hz, None);
}

/// A field built by joining several of a program's fields: the joined form
/// `{"join": [<pointer>, ...], "sep": "<text>"}` round-trips, checks its pointers like
/// the other forms (a list not empty, every pointer starting with `/`), and leaves the
/// subject key to the joined text.
#[test]
fn a_joined_field_path_round_trips_and_checks_its_pointers() {
    use zeta_core::modes::FieldPath;
    let p: FieldPath =
        serde_json::from_value(serde_json::json!({"join": ["/model", "/id"], "sep": ":"})).unwrap();
    p.check("key").unwrap();
    assert_eq!(p.pointers(), ["/model", "/id"]);
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        serde_json::json!({"join": ["/model", "/id"], "sep": ":"})
    );
    let empty: FieldPath =
        serde_json::from_value(serde_json::json!({"join": [], "sep": ":"})).unwrap();
    let e = empty.check("key").unwrap_err();
    assert_eq!(
        (e.field.as_str(), e.error.as_str()),
        ("decoder.output.fields.key", "an empty list")
    );
    let bare: FieldPath =
        serde_json::from_value(serde_json::json!({"join": ["model"], "sep": ":"})).unwrap();
    let e = bare.check("key").unwrap_err();
    assert_eq!(
        (e.field.as_str(), e.error.as_str()),
        (
            "decoder.output.fields.key",
            "a JSON pointer starts with \"/\""
        )
    );
    // A part is one pointer or a list of them, tried in order: the ism_decode device key
    // is the model and the id, else the model and the channel.
    let nested: FieldPath = serde_json::from_value(serde_json::json!({
        "join": ["/model", ["/id", "/channel"]],
        "sep": " "
    }))
    .unwrap();
    nested.check("key").unwrap();
    assert_eq!(nested.pointers(), ["/model", "/id", "/channel"]);
    assert_eq!(
        serde_json::to_value(&nested).unwrap(),
        serde_json::json!({"join": ["/model", ["/id", "/channel"]], "sep": " "})
    );
    // An empty list among the parts is an empty list, as one at the top is.
    let empty_part: FieldPath = serde_json::from_value(serde_json::json!({
        "join": ["/model", []],
        "sep": " "
    }))
    .unwrap();
    let e = empty_part.check("key").unwrap_err();
    assert_eq!(
        (e.field.as_str(), e.error.as_str()),
        ("decoder.output.fields.key", "an empty list")
    );
}

/// `handlers/onair.json` ships in the node: OnAir is `adsb_decode`'s second handler,
/// giving events and packets, ready when `onair-rx` is found and otherwise unavailable
/// with the probe's line; never broken. The row's own handler gives packets too.
#[test]
fn the_embedded_onair_handler_serves_adsb() {
    let mut reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "onair")
        .expect("the embedded onair file");
    assert_eq!(file.file, "handlers/onair.json");
    assert_eq!(file.state, ModeState::Ready, "{:?}", file.reason);
    assert_eq!(file.broken_entries(), Vec::<String>::new());
    // The version it is written for is its least.
    assert_eq!(
        file.handler.as_ref().unwrap().version,
        Some(zeta_core::modes::VersionProbe {
            args: vec!["--version".into()],
            pattern: "^onair-rx (\\d+(?:\\.\\d+)*)".into(),
            min: "0.6.0".into(),
            exit: None,
        })
    );
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "onair"]);
    let both = [StreamKind::Event, StreamKind::Packet];
    assert_eq!(
        reg.handler("adsb_decode", "dump1090").unwrap().outputs,
        both
    );
    zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let onair = reg.handler("adsb_decode", "onair").unwrap();
    assert_eq!(onair.name, "OnAir");
    assert!(!onair.in_process);
    assert_eq!(onair.outputs, both);
    let installed = zeta_core::modes::handlers::find_handler(&["onair-rx".into()]);
    match installed {
        // Found, it is ready when it reports 0.6.0 or over.
        Some(path) if onair.state == ModeState::Ready => {
            assert_eq!(onair.program.as_ref(), Some(&path));
            assert!(onair.version.is_some(), "{onair:?}");
        }
        Some(_) => {
            let reason = onair.reason.as_deref().unwrap_or_default();
            assert!(onair_program_reason(reason), "{reason}");
        }
        None => {
            assert_eq!(onair.state, ModeState::Unavailable);
            let reason = onair.reason.as_deref().unwrap_or_default();
            assert!(reason.starts_with("onair-rx: missing"), "{reason}");
        }
    }
    let block = reg.program_block("adsb_decode", "onair").unwrap();
    assert_eq!(block.programs, ["onair-rx"]);
    assert_eq!(block.input.rate_hz, 2_400_000);
    let packets = block.packets.as_ref().expect("onair's packets");
    assert_eq!(
        packets.link_type_numbers().into_iter().collect::<Vec<_>>(),
        [(147, zeta_core::stream::LinkType::ModeS)]
    );
    let extra: Vec<String> = reg
        .handler_extra("adsb_decode", "onair")
        .into_keys()
        .collect();
    assert_eq!(extra, ["df", "level_dbfs", "tc"]);
}

#[test]
fn an_entry_for_an_unknown_mode_breaks_only_that_entry() {
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["no_such_mode"] = f["modes"]["adsb_decode"].clone();
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Ready, "{:?}", file.reason);
    assert_eq!(file.broken_entries(), ["no_such_mode: no mode of that id"]);
    assert_eq!(
        handler_ids(&reg, "adsb_decode"),
        ["dump1090", "alt", "onair"]
    );
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
}

#[test]
fn an_entry_missing_a_required_event_field_is_broken() {
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["output"]["fields"] =
            serde_json::json!({"callsign": "/callsign"});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Broken);
    assert_eq!(
        alt.reason.as_deref(),
        Some("output.fields: no mapping for icao (the row's subject key)")
    );
    assert_eq!(reg.program_block("adsb_decode", "alt"), None);
    // `fields: null` (the whole parsed object is the event) passes.
    let reg = with_handler_files(&[("alt.json", &adsb_handler_file("alt", |_| {}))]);
    assert_eq!(
        reg.handler("adsb_decode", "alt").unwrap().state,
        ModeState::Ready
    );
}

/// A `$opt.<name>` token belongs in an argument or a file body only: in an entry's
/// own fields (`extra`, `const`) nothing substitutes it, so the entry is broken
/// naming where the token stands, and it stops being offered for the row.
#[test]
fn a_dollar_opt_in_an_entrys_extra_or_const_breaks_the_entry() {
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["extra"] = serde_json::json!({"label": "/$opt.gain"});
        f["modes"]["adsb_decode"]["options"] =
            serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Broken, "{alt:?}");
    assert_eq!(
        alt.reason.as_deref(),
        Some("extra.label: \"/$opt.gain\" takes $opt.<name> only in args or a file body"),
        "{alt:?}"
    );
    // The token is accepted where it is substituted: the row's own run arguments.
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["args"] = serde_json::json!(["--gain", "$opt.gain"]);
        f["modes"]["adsb_decode"]["extra"] = serde_json::json!({"label": "/label"});
        f["modes"]["adsb_decode"]["options"] =
            serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    assert_eq!(
        reg.handler("adsb_decode", "alt").unwrap().state,
        ModeState::Ready
    );
}

#[test]
fn an_extra_field_may_not_shadow_a_row_field() {
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["extra"] = serde_json::json!({"callsign": "/x"});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Broken);
    assert_eq!(
        alt.reason.as_deref(),
        Some("extra.callsign: the row's event schema already has it")
    );
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["extra"] = serde_json::json!({"df": "/df"});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
}

#[test]
fn an_id_of_builtin_or_of_the_rows_own_program_is_refused() {
    let reg = with_handler_files(&[("b.json", &adsb_handler_file("builtin", |_| {}))]);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Broken);
    assert!(
        file.reason.as_deref().unwrap().starts_with("id: "),
        "{file:?}"
    );
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "onair"]);

    let reg = with_handler_files(&[("d.json", &adsb_handler_file("dump1090", |_| {}))]);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Ready, "{file:?}");
    assert_eq!(
        file.broken_entries(),
        ["adsb_decode: id dump1090 is the row's own handler"]
    );
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "onair"]);
    // The row's own handler is untouched.
    assert_eq!(
        reg.program_block("adsb_decode", "dump1090")
            .unwrap()
            .programs[0],
        "dump1090"
    );
}

#[test]
fn an_operator_file_replaces_the_embedded_one_of_its_id() {
    let first = adsb_handler_file("alt", |_| {});
    let second = adsb_handler_file("alt", |f| f["name"] = "Replacement".into());
    let reg = ModeRegistry::load_handler_texts(
        &stages(),
        &[("handlers/alt.json", &first), ("/op/alt.json", &second)],
    );
    assert_eq!(reg.handler_files().len(), 1, "{:?}", reg.handler_files());
    assert_eq!(reg.handler_files()[0].file, "/op/alt.json");
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "alt"]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.name, "Replacement");
    assert_eq!(alt.file, "/op/alt.json");
    // A broken operator file leaves the one in force.
    let reg = ModeRegistry::load_handler_texts(
        &stages(),
        &[("handlers/alt.json", &first), ("/op/alt.json", "{")],
    );
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "alt"]);
    assert_eq!(
        reg.handler("adsb_decode", "alt").unwrap().name,
        "Alternative"
    );
}

#[test]
fn a_broken_handler_file_never_fails_the_load() {
    let reg = with_handler_files(&[("bad.json", "{")]);
    assert_eq!(reg.ids(), EMBEDDED);
    // The rows with no decoder of their own are not ready before a handler is probed.
    let own = reg.all().iter().filter(|m| m.has_decoder()).count();
    assert_eq!(reg.ready().count(), own);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Broken);
    assert!(file.file.ends_with("bad.json"), "{file:?}");
    assert!(file.reason.as_deref().unwrap().contains("EOF"), "{file:?}");
    let lines = reg.startup_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("zeta: handler bad ("), "{lines:?}");
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "onair"]);
}

#[test]
fn a_malformed_entry_breaks_only_itself() {
    let text = adsb_handler_file("alt", |f| {
        let mut bad = f["modes"]["adsb_decode"].clone();
        bad.as_object_mut().unwrap().remove("input");
        f["modes"]["ais_decode"] = bad;
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Ready, "{file:?}");
    let broken = file.broken_entries();
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert!(
        broken[0].starts_with("ais_decode: input: missing field `input`"),
        "{broken:?}"
    );
    assert_eq!(
        handler_ids(&reg, "adsb_decode"),
        ["dump1090", "alt", "onair"]
    );
    assert_eq!(
        reg.handler("adsb_decode", "alt").unwrap().state,
        ModeState::Ready
    );
    assert_eq!(
        handler_ids(&reg, "ais_decode"),
        ["builtin", "ais_catcher", "onair"]
    );
    let lines = reg.startup_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("zeta: handler alt (") && lines[0].contains("): ais_decode: input: "),
        "{lines:?}"
    );
}

/// A handler file written after the node opened is looked up on the reload that reads
/// it: a program no host has makes the handler unavailable, one that exists ready with
/// its path.
#[tokio::test]
async fn a_handler_file_added_before_a_reload_is_probed() {
    let dir = tempfile::tempdir().unwrap();
    let (modes, handlers) = (dir.path().join("modes"), dir.path().join("handlers"));
    std::fs::create_dir_all(&handlers).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers.clone()),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    assert_eq!(
        handler_ids(&node.modes(), "adsb_decode"),
        ["dump1090", "onair"]
    );

    let missing = adsb_handler_file("alt", |f| {
        f["programs"] = serde_json::json!(["zeta-no-such-handler"]);
    });
    std::fs::write(handlers.join("alt.json"), missing).unwrap();
    node.reload_modes().unwrap();
    let reg = node.modes();
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Unavailable, "{alt:?}");
    assert_eq!(
        alt.reason.as_deref(),
        Some("zeta-no-such-handler: missing (https://example.invalid/alt) — modes: adsb_decode")
    );
    assert_eq!(alt.program, None);

    let program = dir.path().join("alt-rx");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let found = adsb_handler_file("alt", |f| {
        f["programs"] = serde_json::json!([program.display().to_string()]);
    });
    std::fs::write(handlers.join("alt.json"), found).unwrap();
    node.reload_modes().unwrap();
    let reg = node.modes();
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.program.as_deref(), Some(program.as_path()));
}

/// A node config on `dir` whose handlers directory holds `alt.json`: an `adsb_decode`
/// handler giving packets beside its events and adding the event field `df`.
fn alt_cfg(dir: &Path) -> NodeConfig {
    let handlers = dir.join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    let alt = adsb_handler_file("alt", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        with_pcap_port(e);
        e["extra"] = serde_json::json!({"df": "/df"});
    });
    std::fs::write(handlers.join("alt.json"), alt).unwrap();
    NodeConfig {
        handlers_dir: Some(handlers),
        ..cfg(dir, &events_only_adsb(dir))
    }
}

/// `<dir>/modes` holding `adsb_decode` as the embedded row without its `packets` block
/// (dump1090 giving events only), so the row's own outputs differ from alt's.
fn events_only_adsb(dir: &Path) -> std::path::PathBuf {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .expect("embedded adsb_decode");
    let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
    let d = row["decoder"].as_object_mut().unwrap();
    d.remove("packets");
    for a in d["args"].as_array_mut().unwrap() {
        if a == "$packet_port" {
            *a = "0".into();
        }
    }
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("adsb_decode.json"), row.to_string()).unwrap();
    modes
}

/// Set what probing found for `adsb_decode`: the row's own program (`None`: dump1090
/// missing) and alt's (`None`: its program missing). The embedded onair's is missing:
/// the node's own probe at open says so on a host without `onair-rx`, and this keeps
/// the union and the pick below the same on a host that has it.
fn probe_adsb(node: &Node, own: Option<&str>, alt: Option<&str>) {
    let mut reg = (*node.modes()).clone();
    let (mode, missing) = ("adsb_decode", |p: &str| format!("{p}: missing"));
    reg.set_handler_program(mode, "onair", None, Some(missing("onair-rx")));
    match own {
        Some(p) => reg.set_program(mode, Some(p.into()), None),
        None => reg.set_program(mode, None, Some(missing("dump1090"))),
    }
    match alt {
        Some(p) => reg.set_handler_program(mode, "alt", Some(p.into()), None),
        None => reg.set_handler_program(mode, "alt", None, Some(missing("zeta-alt-decoder"))),
    }
    node.modes_handle().set(std::sync::Arc::new(reg));
}

async fn policy_set(node: &Node, mode: Option<&str>, order: &[&str]) -> Result<OpResult, OpError> {
    node.apply(Op::HandlerPolicySet {
        mode: mode.map(|m| ModeId(m.into())),
        order: order.iter().map(|s| s.to_string()).collect(),
    })
    .await
}

async fn policy_get(node: &Node) -> HandlerPolicy {
    match node.apply(Op::HandlerPolicyGet {}).await {
        Ok(OpResult::HandlerPolicy(p)) => p,
        other => panic!("expected the policy, got {other:?}"),
    }
}

/// Every mode as `modes_list` reports it.
async fn listed(node: &Node) -> Vec<ModeInfo> {
    match node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    {
        Ok(OpResult::Modes { modes }) => modes,
        other => panic!("expected modes, got {other:?}"),
    }
}

async fn listed_one(node: &Node, id: &str) -> ModeInfo {
    let all = listed(node).await;
    all.into_iter().find(|m| m.id.0 == id).expect("listed")
}

async fn shown(node: &Node, id: &str) -> ModeDetail {
    match node.apply(Op::ModesShow { id: id.into() }).await {
        Ok(OpResult::Mode { mode }) => *mode,
        other => panic!("expected the mode, got {other:?}"),
    }
}

/// An older node's `modes_list` and `modes_show` answers have no `handlers` or `handler`:
/// they read as no handlers and none picked.
#[tokio::test]
async fn an_older_nodes_mode_answers_without_handlers_still_read() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    let mut info = serde_json::to_value(listed_one(&node, "aprs_decode").await).unwrap();
    let mut detail = serde_json::to_value(shown(&node, "aprs_decode").await).unwrap();
    for v in [&mut info, &mut detail] {
        let o = v.as_object_mut().unwrap();
        assert!(o.remove("handlers").is_some() && o.remove("handler").is_some());
    }
    let info: ModeInfo = serde_json::from_value(info).unwrap();
    assert_eq!((info.handlers.len(), info.handler), (0, None));
    let detail: ModeDetail = serde_json::from_value(detail).unwrap();
    assert_eq!((detail.handlers.len(), detail.handler), (0, None));
}

#[tokio::test]
async fn handler_policy_set_persists_and_get_returns_it() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    assert_eq!(policy_get(&node).await, HandlerPolicy::default());
    let mode_only = HandlerPolicy {
        modes: [("adsb_decode".to_string(), vec!["alt".to_string()])].into(),
        all: vec![],
    };
    let r = policy_set(&node, Some("adsb_decode"), &["alt"]).await;
    assert_eq!(r, Ok(OpResult::HandlerPolicy(mode_only.clone())));
    // The file is written as decided: `{"modes": {...}, "all": [...]}`.
    let file = dir.path().join("state/handler-policy.json");
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        on_disk,
        serde_json::json!({"modes": {"adsb_decode": ["alt"]}, "all": []})
    );
    drop(node);
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    assert_eq!(policy_get(&node).await, mode_only);

    // The node-wide ranking sits beside the mode's; an empty order clears each.
    let both = HandlerPolicy {
        all: vec!["alt".into(), "dump1090".into()],
        ..mode_only.clone()
    };
    let r = policy_set(&node, None, &["alt", "dump1090"]).await;
    assert_eq!(r, Ok(OpResult::HandlerPolicy(both.clone())));
    let r = policy_set(&node, Some("adsb_decode"), &[]).await;
    let all_only = HandlerPolicy {
        modes: Default::default(),
        all: both.all.clone(),
    };
    assert_eq!(r, Ok(OpResult::HandlerPolicy(all_only.clone())));
    drop(node);
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    assert_eq!(policy_get(&node).await, all_only);
    let r = policy_set(&node, None, &[]).await;
    assert_eq!(r, Ok(OpResult::HandlerPolicy(HandlerPolicy::default())));
    drop(node);

    // A malformed file reads as the empty policy, with one line saying so.
    std::fs::write(&file, "garbage").unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    assert_eq!(policy_get(&node).await, HandlerPolicy::default());
    let lines: Vec<_> = node
        .load_errors()
        .iter()
        .filter(|l| l.contains("handler-policy.json"))
        .collect();
    assert_eq!(lines.len(), 1, "{:?}", node.load_errors());
    assert!(
        lines[0].starts_with("unreadable handler-policy.json: "),
        "{lines:?}"
    );
}

#[tokio::test]
async fn the_handler_policy_refuses_a_demodulator_row() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    for id in ["fm_demod", "wfm_demod", "am_demod", "ssb_demod"] {
        let r = policy_set(&node, Some(id), &[]).await;
        assert_eq!(
            r,
            Err(OpError::Other {
                message: format!(
                    "{id} is a demodulator row: handler_policy_set takes decoder rows"
                ),
            })
        );
    }
    // Nothing was written.
    assert_eq!(policy_get(&node).await, HandlerPolicy::default());
}

#[tokio::test]
async fn handler_policy_set_refuses_an_id_no_mode_has() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    let unknown = |field: &str, value: &str, known: Vec<String>| {
        Err(OpError::Unknown {
            field: field.into(),
            value: value.into(),
            known,
        })
    };
    let ids = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // A named mode: its own handlers' ids.
    let r = policy_set(&node, Some("adsb_decode"), &["alt", "nope"]).await;
    assert_eq!(
        r,
        unknown("order", "nope", ids(&["dump1090", "alt", "onair"]))
    );
    // Another mode's handler is not this one's.
    let r = policy_set(&node, Some("aprs_decode"), &["alt"]).await;
    assert_eq!(
        r,
        unknown("order", "alt", ids(&["builtin", "direwolf", "onair"]))
    );
    // The node-wide ranking: every handler id of every mode, once each, sorted.
    let mut every: Vec<String> = node
        .modes()
        .all()
        .iter()
        .flat_map(|m| m.handlers.iter().map(|h| h.id.clone()))
        .filter(|id| id != "none")
        .collect();
    every.sort();
    every.dedup();
    for id in ["alt", "builtin", "dump1090"] {
        assert!(every.iter().any(|e| e == id), "{every:?}");
    }
    let r = policy_set(&node, None, &["nope"]).await;
    assert_eq!(r, unknown("order", "nope", every));
    // A mode the node lacks is unknown on `mode`.
    let r = policy_set(&node, Some("nope_decode"), &["alt"]).await;
    assert_eq!(r, unknown("mode", "nope_decode", node.modes().ids()));
    // Nothing was written.
    assert_eq!(policy_get(&node).await, HandlerPolicy::default());
    assert!(!dir.path().join("state/handler-policy.json").exists());
}

#[tokio::test]
async fn modes_list_gives_each_modes_handlers_and_the_policys_pick() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(alt_cfg(dir.path()), stages(), vec![])
        .await
        .unwrap();
    let both = [StreamKind::Event, StreamKind::Packet];

    // The row's program missing, alt found: the mode is ready through alt.
    probe_adsb(&node, None, Some("/opt/alt-rx"));
    let m = listed_one(&node, "adsb_decode").await;
    assert_eq!(m.state, ModeState::Ready);
    assert_eq!(m.handler.as_deref(), Some("alt"));
    assert_eq!(m.program.as_deref(), Some("/opt/alt-rx"));
    assert_eq!(m.reason, None);
    assert_eq!(m.outputs, both);
    let ids: Vec<&str> = m.handlers.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, ["dump1090", "alt", "onair"]);
    let own = &m.handlers[0];
    assert_eq!(own.state, ModeState::Unavailable);
    assert_eq!(own.reason.as_deref(), Some("dump1090: missing"));
    assert_eq!(own.program, None);
    assert!(!own.in_process);
    assert_eq!(own.extra, Vec::<String>::new());
    let alt = &m.handlers[1];
    assert_eq!(alt.name, "Alternative");
    assert_eq!(alt.state, ModeState::Ready);
    assert_eq!(alt.program.as_deref(), Some("/opt/alt-rx"));
    assert_eq!(alt.outputs, both);
    assert_eq!(alt.extra, ["df"]);
    assert!(alt.file.ends_with("alt.json"), "{}", alt.file);
    // The `state` filter reads the reported state.
    let ready = node
        .apply(Op::ModesList {
            family: Some(Family::Aviation),
            state: Some(ModeState::Ready),
            role: None,
        })
        .await;
    let Ok(OpResult::Modes { modes: ready }) = ready else {
        panic!("{ready:?}")
    };
    assert!(ready.iter().any(|r| r.id.0 == "adsb_decode"), "{ready:?}");
    // `modes_show` says the same.
    let s = shown(&node, "adsb_decode").await;
    assert_eq!(
        (&s.state, &s.handler, &s.reason, &s.outputs, &s.handlers),
        (&m.state, &m.handler, &m.reason, &m.outputs, &m.handlers)
    );
    assert_eq!(s.program, Some("/opt/alt-rx".into()));
    // The wire form: `handler` and each handler's nullable fields.
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!(v["handler"], "alt");
    assert_eq!(v["handlers"][0]["program"], serde_json::Value::Null);
    assert_eq!(v["handlers"][1]["extra"], serde_json::json!(["df"]));
    let back: ModeInfo = serde_json::from_value(v).unwrap();
    assert_eq!(back, m);

    // Both found: the row's own leads with no ranking, alt when ranked first; the
    // outputs are both handlers'.
    probe_adsb(&node, Some("/usr/bin/dump1090"), Some("/opt/alt-rx"));
    let m = listed_one(&node, "adsb_decode").await;
    assert_eq!(m.handler.as_deref(), Some("dump1090"));
    assert_eq!(m.program.as_deref(), Some("/usr/bin/dump1090"));
    assert_eq!(m.outputs, both);
    policy_set(&node, Some("adsb_decode"), &["alt"])
        .await
        .unwrap();
    let m = listed_one(&node, "adsb_decode").await;
    assert_eq!(m.handler.as_deref(), Some("alt"));
    assert_eq!(m.program.as_deref(), Some("/opt/alt-rx"));
    assert_eq!(
        shown(&node, "adsb_decode").await.handler.as_deref(),
        Some("alt")
    );

    // None found: the row's own fields.
    probe_adsb(&node, None, None);
    let m = listed_one(&node, "adsb_decode").await;
    assert_eq!(m.state, ModeState::Unavailable);
    assert_eq!(m.handler, None);
    assert_eq!(m.program, None);
    assert_eq!(m.reason.as_deref(), Some("dump1090: missing"));
    // The row's own outputs (this test's row gives events only), not alt's.
    assert_eq!(m.outputs, [StreamKind::Event]);
    assert_eq!(m.handlers[1].state, ModeState::Unavailable);
    assert_eq!(
        m.handlers[1].reason.as_deref(),
        Some("zeta-alt-decoder: missing")
    );
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!(v["handler"], serde_json::Value::Null);
}

/// A `modes_list` answer has to fit the schema the node publishes for its results
/// (`schema`'s `result`): a handler that declares no `options` leaves them out (they
/// are its own when it does), so the schema demands every field each handler reports
/// but `options`.
#[tokio::test]
async fn a_modes_list_answer_fits_the_published_result_schema() {
    let dir = tempfile::tempdir().unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    let opts = adsb_handler_file("opts", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        let args = e["args"].as_array_mut().unwrap();
        args.push("--gain".into());
        args.push("$opt.gain".into());
        e["options"] =
            serde_json::json!({"gain": {"default": "mid", "values": ["low", "mid", "high"]}});
    });
    std::fs::write(handlers.join("opts.json"), opts).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers),
        ..cfg(dir.path(), &events_only_adsb(dir.path()))
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    // The handler that declares options is reported with them, the row's own without.
    let m = listed_one(&node, "adsb_decode").await;
    let with = m
        .handlers
        .iter()
        .find(|h| h.id == "opts")
        .expect("the opts handler");
    assert_eq!(
        with.options.keys().collect::<Vec<_>>(),
        [&"gain".to_string()],
        "{with:?}"
    );
    assert!(m.handlers.iter().any(|h| h.options.is_empty()), "{m:?}");
    // The answer as a whole validates: every mode, every handler, reported state.
    let modes = serde_json::to_value(OpResult::Modes {
        modes: listed(&node).await,
    })
    .unwrap();
    let s = zeta_core::ops::schema();
    let validator = jsonschema::validator_for(&s["result"]).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&modes)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // The schema demands every field a handler reports, but `options`: a handler
    // that declares none leaves them out.
    let h = &s["result"]["$defs"]["ModeHandlerInfo"];
    let required = h["required"].as_array().unwrap();
    assert!(!required.contains(&"options".into()), "{required:?}");
    assert!(required.contains(&"id".into()), "{required:?}");
    assert!(required.contains(&"state".into()), "{required:?}");
}

/// With no handler beyond each row's own (the embedded OnAir, direwolf, multimon,
/// AIS-catcher, acarsdec and intercept files replaced by operator files of their ids
/// serving no mode, so a wrapper installed on the host changes nothing), every mode's
/// own fields read as the row's
/// (the pre-handler listing), and its one handler is the row's own (a row with no decoder
/// of its own lists none, and is unavailable).
#[tokio::test]
async fn a_node_with_no_handlers_beyond_the_rows_lists_modes_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("junk.json"), r#"{"id":"junk_mode","bogus":1}"#).unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    let no_onair = serde_json::json!({
        "id": "onair", "name": "OnAir", "programs": ["onair-rx"],
        "install": {"url": "https://example.invalid/onair"}, "modes": {},
    });
    std::fs::write(handlers.join("onair.json"), no_onair.to_string()).unwrap();
    let no_direwolf = serde_json::json!({
        "id": "direwolf", "name": "direwolf", "programs": ["direwolf"],
        "install": {"url": "https://example.invalid/direwolf"}, "modes": {},
    });
    std::fs::write(handlers.join("direwolf.json"), no_direwolf.to_string()).unwrap();
    let no_ais_catcher = serde_json::json!({
        "id": "ais_catcher", "name": "AIS-catcher", "programs": ["AIS-catcher"],
        "install": {"url": "https://example.invalid/ais-catcher"}, "modes": {},
    });
    std::fs::write(
        handlers.join("ais_catcher.json"),
        no_ais_catcher.to_string(),
    )
    .unwrap();
    let no_multimon = serde_json::json!({
        "id": "multimon", "name": "multimon-ng", "programs": ["multimon-ng"],
        "install": {"url": "https://example.invalid/multimon"}, "modes": {},
    });
    std::fs::write(handlers.join("multimon.json"), no_multimon.to_string()).unwrap();
    let no_acarsdec = serde_json::json!({
        "id": "acarsdec", "name": "acarsdec", "programs": ["acarsdec"],
        "install": {"url": "https://example.invalid/acarsdec"}, "modes": {},
    });
    std::fs::write(handlers.join("acarsdec.json"), no_acarsdec.to_string()).unwrap();
    let no_intercept = serde_json::json!({
        "id": "intercept", "name": "intercept-rx", "programs": ["intercept-rx"],
        "install": {"url": "https://example.invalid/intercept"}, "modes": {},
    });
    std::fs::write(handlers.join("intercept.json"), no_intercept.to_string()).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    // Every kind of answer a probe leaves: found, missing, an optional helper missing,
    // and a check time.
    let mut reg = (*node.modes()).clone();
    reg.set_program("adsb_decode", Some("/usr/bin/dump1090".into()), None);
    reg.set_program("rs41_decode", None, Some("rs41mod: missing".into()));
    reg.set_program("dmr_decode", Some("/usr/bin/zeta-mbe".into()), None);
    reg.set_missing(
        "dmr_decode",
        "zeta-mbe: missing (x; y) — voice silent".into(),
    );
    let checked = dir.path().join("checked.json");
    ModeRegistry::record_checked(&checked, "adsb_decode", 100).unwrap();
    reg.load_checked(&checked);
    node.modes_handle().set(std::sync::Arc::new(reg));

    let reg = node.modes();
    let list = listed(&node).await;
    assert_eq!(list.len(), reg.all().len());
    for info in &list {
        let m = reg.get(&info.id.0).unwrap();
        let id = &info.id.0;
        let before = (
            m.state,
            m.reason.clone(),
            m.program.as_ref().map(|p| p.display().to_string()),
            m.missing.clone(),
            m.outputs.clone(),
            m.checked,
        );
        let now = (
            info.state,
            info.reason.clone(),
            info.program.clone(),
            info.missing.clone(),
            info.outputs.clone(),
            info.checked,
        );
        assert_eq!(now, before, "{id}: {now:?} vs {before:?}");
        let s = shown(&node, id).await;
        let shown_now = (
            s.state,
            s.reason.clone(),
            s.program.as_ref().map(|p| p.display().to_string()),
            s.missing.clone(),
            s.outputs.clone(),
            s.checked,
        );
        assert_eq!(shown_now, before, "{id}: {shown_now:?} vs {before:?}");
        if !m.has_decoder() {
            // A row with no decoder of its own has no handler of its own (its `none`
            // placeholder is never listed); an embedded handler file that serves it
            // stays in the list as its entry, unavailable without its program.
            let listed: Vec<&str> = info.handlers.iter().map(|h| h.id.as_str()).collect();
            assert!(listed.is_empty(), "{id}: {listed:?}");
            assert_eq!(info.handler, None, "{id}");
            assert_eq!(info.state, ModeState::Unavailable, "{id}");
            continue;
        }
        assert_eq!(info.handlers.len(), 1, "{id}");
        assert_eq!(info.handlers[0].id, m.handlers[0].id, "{id}");
        let own = (m.state == ModeState::Ready).then(|| m.handlers[0].id.clone());
        assert_eq!(info.handler, own, "{id}");
    }
    // The probes above are among them.
    let state = |id: &str| list.iter().find(|m| m.id.0 == id).unwrap().state;
    assert_eq!(state("rs41_decode"), ModeState::Unavailable);
    assert_eq!(state("junk_mode"), ModeState::Broken);
}

/// Plan 47: every embedded row with no decoder of its own says what it carries, is
/// checked on a generated fixture under `onair/`, has no quick test, and its notes name
/// where its ranges come from. The DSC and Morse rows are checked on fixtures committed
/// under `modes/fixtures/` (plan 56), each pair generated by the script beside it; the
/// rest are generated into `onair/` by the operator when `modes check` runs.
#[test]
fn the_embedded_rows_with_no_decoder_carry_content_and_a_fixture_test() {
    let mut seen = Vec::new();
    for (file, text) in ModeRegistry::embedded() {
        let row = parse(text).unwrap();
        if row.decoder.is_some() {
            continue;
        }
        let id = &row.id.0;
        seen.push(id.clone());
        // DVB-S's measurement row carries a broadcast, the rest network traffic.
        let content = match id.as_str() {
            "dvbs_decode" => zeta_core::modes::Content::Broadcast,
            _ => zeta_core::modes::Content::NetworkTraffic,
        };
        assert_eq!(row.content, Some(content), "{file}");
        assert!(row.identify.quick.is_none(), "{id}");
        let test = row.test.as_ref().unwrap_or_else(|| panic!("{id}: no test"));
        let v = serde_json::to_value(test).unwrap();
        assert_eq!(v["kind"], "fixture", "{id}");
        let path = v["path"].as_str().unwrap();
        assert!(
            (path.starts_with("onair/") || path.starts_with("fixtures/"))
                && path.ends_with(".sigmf-meta"),
            "{id}: {path}"
        );
        assert!(!v["expect"].as_object().unwrap().is_empty(), "{id}");
        let notes = row.notes.as_deref().unwrap_or_default();
        assert!(
            notes.contains("Ranges and bands:"),
            "{id}: its notes name where its ranges come from"
        );
    }
    for id in [
        "ble_decode",
        "lorawan_decode",
        "zigbee_decode",
        "thread_decode",
        "zwave_decode",
        "wifi_decode",
        "wisun_decode",
        "tetra_decode",
        "gsmr_decode",
        "lte_decode",
        "dvbs_ip_decode",
        "dvbs_decode",
        "dsc_decode",
        "morse_decode",
    ] {
        assert!(
            seen.iter().any(|s| s == id),
            "{id} has no decoder: {seen:?}"
        );
    }
}

/// A program row's own `decoder.output` takes no `const`: only a handler file's entry
/// does, beside its `output`. The key is unknown there, as any other.
#[test]
fn a_row_refuses_constants_of_its_own() {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .expect("embedded adsb_decode");
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    // Without constants a row serialises as before.
    let row = parse(text).unwrap();
    assert!(
        serde_json::to_value(&row).unwrap()["decoder"]["output"]
            .get("const")
            .is_none()
    );
    v["decoder"]["output"]["const"] = serde_json::json!({"msg": 1});
    let e = parse(&v.to_string()).unwrap_err();
    assert_eq!(e.field, "const", "{e}");
    assert!(e.error.starts_with("unknown field `const`"), "{e}");
}

// Plan 47: a row with no decoder of its own, run only by a handler file's entry.

mod common;
use common::handlers::{self as hf, NO_DECODER_REASON, NODEC};

/// [`hf::NODEC`]'s row as written, `edit` applied, parsed and validated.
fn nodec_row(edit: impl FnOnce(&mut serde_json::Value)) -> Result<(), zeta_core::modes::RowError> {
    let dir = tempfile::tempdir().unwrap();
    let modes = hf::write_nodec_row(dir.path());
    let text = std::fs::read_to_string(modes.join(format!("{NODEC}.json"))).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    edit(&mut v);
    validate(&parse(&v.to_string())?, &stages())
}

#[tokio::test]
async fn a_row_with_no_decoder_loads_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(hf::nodec_cfg(dir.path(), None), stages(), vec![])
        .await
        .unwrap();
    let reg = node.modes();
    let m = reg.get(NODEC).unwrap();
    assert!(!m.has_decoder());
    assert!(!m.startable());
    assert_eq!(m.state, ModeState::Unavailable);
    // The stand-in own handler, never ready.
    let own = &m.handlers[0];
    assert_eq!(own.id, zeta_core::modes::handler_file::NO_DECODER);
    assert_eq!((own.name.as_str(), own.in_process), ("none", false));
    assert_eq!(own.state, ModeState::Unavailable);
    assert_eq!(
        own.reason.as_deref(),
        Some("the row has no decoder of its own")
    );
    assert!(own.outputs.is_empty());
    assert_eq!(m.handlers.len(), 1);

    let info = listed_one(&node, NODEC).await;
    assert_eq!(info.state, ModeState::Unavailable);
    assert_eq!(info.reason.as_deref(), Some(NO_DECODER_REASON));
    assert_eq!(info.decoder_kind, None);
    assert!(info.handlers.is_empty(), "{:?}", info.handlers);
    assert_eq!(info.handler, None);
    assert!(info.outputs.is_empty());
    assert!(info.voices.is_empty());
    assert_eq!(info.program, None);
    let v = serde_json::to_value(&info).unwrap();
    assert_eq!(v["decoder_kind"], serde_json::Value::Null);
    let s = shown(&node, NODEC).await;
    assert_eq!(s.row.decoder, None);
    assert_eq!(
        (&s.state, &s.reason, &s.handler, &s.handlers, &s.outputs),
        (
            &info.state,
            &info.reason,
            &info.handler,
            &info.handlers,
            &info.outputs
        )
    );
    // The row file writes `"decoder": null`, and it is required.
    let wire = serde_json::to_value(&s.row).unwrap();
    assert_eq!(wire["decoder"], serde_json::Value::Null);
    let e = nodec_row(|v| {
        v.as_object_mut().unwrap().remove("decoder");
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder", "{e}");
}

#[tokio::test]
async fn a_row_with_no_decoder_is_ready_through_a_handler() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(hf::nodec_cfg(dir.path(), Some(true)), stages(), vec![])
        .await
        .unwrap();
    let program = dir.path().join("bin/zeta-alt-decoder");
    let info = listed_one(&node, NODEC).await;
    assert_eq!(info.state, ModeState::Ready, "{:?}", info.reason);
    assert_eq!(info.reason, None);
    assert_eq!(info.decoder_kind, None);
    let ids: Vec<&str> = info.handlers.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, [hf::ALT]);
    assert_eq!(info.handler.as_deref(), Some(hf::ALT));
    assert_eq!(info.outputs, [StreamKind::Event, StreamKind::Packet]);
    assert_eq!(info.outputs, info.handlers[0].outputs);
    assert_eq!(info.program, Some(program.display().to_string()));
    let s = shown(&node, NODEC).await;
    assert_eq!(
        (&s.state, &s.reason, &s.handler, &s.handlers, &s.outputs),
        (
            &info.state,
            &info.reason,
            &info.handler,
            &info.handlers,
            &info.outputs
        )
    );
    assert_eq!(s.program, Some(program));
    assert!(node.modes().get(NODEC).unwrap().startable());
}

/// The reason of a row with no decoder whose handlers are there but not ready names each
/// one and why, after the probe found its program missing (ruling R1).
#[tokio::test]
async fn a_row_with_no_decoder_names_its_handlers_that_are_not_ready() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(hf::nodec_cfg(dir.path(), Some(false)), stages(), vec![])
        .await
        .unwrap();
    let reg = node.modes();
    let alt = reg.handler(NODEC, hf::ALT).unwrap();
    assert_eq!(alt.state, ModeState::Unavailable, "{alt:?}");
    let why = alt.reason.clone().unwrap();
    assert!(
        why.starts_with("/nonexistent/zeta-test/zeta-alt-decoder: missing"),
        "{why}"
    );
    let reason = format!("{NO_DECODER_REASON}; alt: {why}");
    let info = listed_one(&node, NODEC).await;
    assert_eq!(info.state, ModeState::Unavailable);
    assert_eq!(info.reason.as_deref(), Some(reason.as_str()));
    let ids: Vec<&str> = info.handlers.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, [hf::ALT]);
    assert_eq!(shown(&node, NODEC).await.reason, Some(reason.clone()));
    assert_eq!(
        reg.get(NODEC).unwrap().reason.as_deref(),
        Some(reason.as_str())
    );
}

#[test]
fn a_handler_file_named_none_is_broken() {
    let reg = with_handler_files(&[("n.json", &adsb_handler_file("none", |_| {}))]);
    let file = operator_file(&reg);
    assert_eq!(file.state, ModeState::Broken);
    assert_eq!(file.reason.as_deref(), Some("id: none is reserved"));
    assert_eq!(handler_ids(&reg, "adsb_decode"), ["dump1090", "onair"]);
}

#[test]
fn a_row_with_no_decoder_and_a_quick_test_is_broken() {
    assert_eq!(nodec_row(|_| {}), Ok(()));
    let e = nodec_row(|v| v["identify"]["quick"] = "aprs".into()).unwrap_err();
    assert_eq!(
        (e.field.as_str(), e.error.as_str()),
        ("identify.quick", "a row with no decoder has no quick test")
    );
}

#[test]
fn a_row_with_no_decoder_and_a_synth_test_is_broken() {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .unwrap();
    let adsb: serde_json::Value = serde_json::from_str(text).unwrap();
    let e = nodec_row(|v| v["test"] = adsb["test"].clone()).unwrap_err();
    assert_eq!(
        (e.field.as_str(), e.error.as_str()),
        ("test.kind", "a row with no decoder is checked on a fixture")
    );
    // A fixture test passes.
    let fixture = serde_json::json!({
        "kind": "fixture", "path": "fixtures/nodec.sigmf-meta",
        "expect": {"icao": "7C6B28"}, "within_ms": 5000
    });
    assert_eq!(nodec_row(|v| v["test"] = fixture), Ok(()));
}

#[test]
fn an_entry_for_a_row_with_no_decoder_must_map_every_field() {
    let dir = tempfile::tempdir().unwrap();
    let modes = hf::write_nodec_row(dir.path());
    let handlers = hf::write_nodec_handler(dir.path(), true);
    let path = handlers.join("alt.json");
    let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // Every property of the row's schema but the envelope's and `squawk` mapped.
    let fields: serde_json::Map<String, serde_json::Value> = [
        "icao",
        "msg",
        "callsign",
        "altitude_ft",
        "ground_speed_kt",
        "track_deg",
        "lat",
        "lon",
        "vertical_rate_fpm",
        "on_ground",
    ]
    .iter()
    .map(|f| (f.to_string(), format!("/{f}").into()))
    .collect();
    // The file with its entry a JSON-lines one over `fields`, `edit` applied, served for
    // `mode`.
    let load = |mode: &str, edit: &dyn Fn(&mut serde_json::Value)| {
        let mut f = file.clone();
        let mut e = f["modes"][NODEC].take();
        e["output"] = serde_json::json!({"via": "stdout", "parser": "json_lines"});
        e["output"]["fields"] = fields.clone().into();
        e["args"] = serde_json::json!([]);
        e.as_object_mut().unwrap().remove("packets");
        edit(&mut e);
        f["modes"] = serde_json::json!({ mode: e });
        std::fs::write(&path, f.to_string()).unwrap();
        ModeRegistry::load_with(&stages(), Some(&modes), Some(&handlers))
    };
    let reg = load(NODEC, &|_| {});
    let alt = reg.handler(NODEC, hf::ALT).unwrap();
    assert_eq!(alt.state, ModeState::Broken);
    assert_eq!(
        alt.reason.as_deref(),
        Some(
            "output.fields: squawk is not mapped, and the row has no decoder of its own to \
             fill it"
        )
    );
    // Mapped, or given as a constant, it is filled.
    let reg = load(NODEC, &|e| {
        e["output"]["fields"]["squawk"] = "/squawk".into()
    });
    let alt = reg.handler(NODEC, hf::ALT).unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    let reg = load(NODEC, &|e| e["const"] = serde_json::json!({"squawk": null}));
    let alt = reg.handler(NODEC, hf::ALT).unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    // A row with a decoder of its own fills what an entry leaves out.
    let reg = load("adsb_decode", &|_| {});
    let alt = reg.handler("adsb_decode", hf::ALT).unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
}

/// The embedded `fm_demod` row as JSON, to adapt.
fn embedded_row(id: &str) -> serde_json::Value {
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with(&format!("{id}.json")))
        .unwrap_or_else(|| panic!("embedded {id}"));
    serde_json::from_str(text).unwrap()
}

/// A registry over an operator directory holding `rows` (file stem, row).
fn registry_with(rows: &[(&str, serde_json::Value)]) -> ModeRegistry {
    let dir = tempfile::tempdir().unwrap();
    for (stem, row) in rows {
        std::fs::write(dir.path().join(format!("{stem}.json")), row.to_string()).unwrap();
    }
    ModeRegistry::load(&stages(), Some(dir.path()))
}

#[test]
fn the_four_demodulator_rows_load_ready_with_role_demodulator() {
    let reg = ModeRegistry::load(&stages(), None);
    for id in zeta_core::modes::DEMOD_KINDS {
        let m = reg.get(id).unwrap_or_else(|| panic!("{id} listed"));
        assert_eq!(m.state, ModeState::Ready, "{id}: {:?}", m.reason);
        assert_eq!(m.role(), Role::Demodulator, "{id}");
        assert_eq!(m.row.decoder_kind(), Some(DecoderKind::Builtin), "{id}");
        assert_eq!(m.voices, ["audio"], "{id}");
        assert!(m.outputs.contains(&StreamKind::Audio), "{id}");
    }
    assert_eq!(reg.get("pocsag_decode").unwrap().role(), Role::Decoder);
}

#[test]
fn a_builtin_row_may_carry_its_own_kind_name_and_no_other() {
    let mut graph: serde_json::Value = serde_json::from_str(&renamed_pocsag("x")).unwrap();
    graph["id"] = "fm_demod".into();
    let mut scan = embedded_row("fm_demod");
    scan["id"] = "scan".into();
    scan["decoder"]["builtin"] = "scan".into();
    let reg = registry_with(&[("a", embedded_row("fm_demod")), ("b", graph), ("c", scan)]);
    assert_eq!(reg.get("fm_demod").unwrap().state, ModeState::Ready);
    let broken = reg.get("fm_demod@b.json").unwrap();
    assert_eq!(broken.state, ModeState::Broken);
    assert_eq!(
        broken.reason.as_deref(),
        Some("id: fm_demod is a built-in job kind")
    );
    let scan = reg.get("scan").unwrap();
    assert_eq!(scan.state, ModeState::Broken);
}

#[test]
fn a_builtin_row_naming_an_unknown_kind_is_broken() {
    let mut row = embedded_row("fm_demod");
    row["id"] = "foo_demod".into();
    row["decoder"]["builtin"] = "foo_demod".into();
    let reg = registry_with(&[("foo", row)]);
    let m = reg.get("foo_demod").unwrap();
    assert_eq!(m.state, ModeState::Broken);
    let reason = m.reason.as_deref().unwrap();
    assert!(
        reason.contains("decoder.builtin") && reason.contains("foo_demod"),
        "{reason}"
    );
}

/// The reason the registry gives for the one operator row `row`, which must load broken.
fn broken_reason(id: &str, row: serde_json::Value) -> String {
    let reg = registry_with(&[("x", row)]);
    let m = reg
        .get(&format!("{id}@x.json"))
        .or_else(|| reg.get(id))
        .unwrap_or_else(|| panic!("{id} listed"));
    assert_eq!(m.state, ModeState::Broken, "{id}");
    m.reason.clone().unwrap()
}

fn variant_row(builtin: &str) -> serde_json::Value {
    let mut row = embedded_row(builtin);
    row["id"] = "my_demod".into();
    row
}

#[test]
fn a_builtin_row_must_prove_nothing() {
    let mut row = variant_row("fm_demod");
    row["identify"]["proof"] = "event".into();
    let reason = broken_reason("my_demod", row);
    assert!(reason.starts_with("identify.proof"), "{reason}");
}

/// A program row may say it cannot be proved in a trial (`identify.proof: none`),
/// as `apt_decode` does: nothing it produces during a dwell proves it. It is then
/// no candidate of identify, classify or a watch's choice, and no quick test can
/// claim to prove it.
#[test]
fn a_program_row_may_prove_nothing_in_a_trial() {
    let mut row = embedded_row("acars_decode");
    row["id"] = "my_program".into();
    row["identify"]["proof"] = "none".into();
    row["identify"]["quick"] = serde_json::Value::Null;
    let reg = registry_with(&[("ap", row.clone())]);
    let m = reg
        .all()
        .iter()
        .find(|m| m.row.id.0 == "my_program")
        .expect("my_program listed");
    assert_ne!(m.state, ModeState::Broken, "{:?}", m.reason);

    // A quick test on it would be a proof the row says it does not have.
    row["identify"]["quick"] = "acars".into();
    let reason = broken_reason("my_program", row);
    assert!(reason.starts_with("identify.quick"), "{reason}");
}

#[test]
fn a_builtin_rows_protocol_follows_its_kind() {
    for (builtin, wrong) in [
        ("fm_demod", "none"),
        ("am_demod", "none"),
        ("wfm_demod", "squelch"),
        ("ssb_demod", "squelch"),
    ] {
        let mut row = variant_row(builtin);
        row["protocol"] = wrong.into();
        let reason = broken_reason("my_demod", row);
        assert!(reason.starts_with("protocol"), "{builtin}: {reason}");
    }
}

#[test]
fn a_row_named_for_one_kind_may_not_name_another() {
    let mut row = embedded_row("wfm_demod");
    row["id"] = "fm_demod".into();
    let reason = broken_reason("fm_demod", row);
    assert_eq!(reason, "id: fm_demod is a built-in job kind");
}

fn rule_reason(rule: serde_json::Value) -> String {
    let mut row = variant_row("fm_demod");
    for (k, v) in rule.as_object().unwrap() {
        row["band"]["width_rule"][k] = v.clone();
    }
    broken_reason("my_demod", row)
}

#[test]
fn a_width_rule_scale_must_be_above_zero() {
    let reason = rule_reason(serde_json::json!({"scale": 0.0}));
    assert!(reason.starts_with("band.width_rule.scale"), "{reason}");
}

#[test]
fn a_width_rule_fixed_width_must_be_above_zero() {
    let reason = rule_reason(serde_json::json!({"fixed_hz": 0}));
    assert!(reason.starts_with("band.width_rule.fixed_hz"), "{reason}");
}

#[test]
fn a_width_rule_floor_may_not_exceed_its_fixed_width() {
    let reason = rule_reason(serde_json::json!({"floor_hz": 7000, "fixed_hz": 6000}));
    assert!(reason.starts_with("band.width_rule.floor_hz"), "{reason}");
}

#[test]
fn a_width_rule_voice_cap_must_be_above_zero() {
    let reason = rule_reason(serde_json::json!({"voice_max_hz": 0}));
    assert!(
        reason.starts_with("band.width_rule.voice_max_hz"),
        "{reason}"
    );
}

#[test]
fn an_absent_width_rule_serialises_as_null() {
    let row = embedded_row("pocsag_decode");
    let parsed = zeta_core::modes::parse(&row.to_string()).unwrap();
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back["band"]["width_rule"], serde_json::Value::Null);
}

#[test]
fn an_operator_builtin_row_replaces_the_embedded_one() {
    let mut row = embedded_row("fm_demod");
    row["decoder"]["params"]["deviation_hz"] = 2500.into();
    let reg = registry_with(&[("fm_demod", row)]);
    let m = reg.get("fm_demod").unwrap();
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    let Some(Decoder::Builtin(b)) = &m.row.decoder else {
        panic!("a builtin row");
    };
    assert_eq!(b.params["deviation_hz"], 2500);
}

#[test]
fn a_variant_row_names_a_builtin_under_its_own_id() {
    let mut row = embedded_row("fm_demod");
    row["id"] = "fm_narrow".into();
    let reg = registry_with(&[("fm_narrow", row)]);
    let m = reg.get("fm_narrow").unwrap();
    assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    assert_eq!(m.role(), Role::Demodulator);
}

#[tokio::test]
async fn modes_list_filters_by_role() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let list = async |role| match node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role,
        })
        .await
    {
        Ok(OpResult::Modes { modes }) => modes,
        other => panic!("expected modes, got {other:?}"),
    };
    let ids = |v: Vec<ModeInfo>| v.into_iter().map(|m| m.id.0).collect::<Vec<_>>();
    assert_eq!(
        ids(list(Some(Role::Demodulator)).await),
        ["am_demod", "fm_demod", "ssb_demod", "wfm_demod"]
    );
    let decoders = ids(list(Some(Role::Decoder)).await);
    assert!(
        decoders.iter().all(|i| !i.ends_with("_demod")),
        "{decoders:?}"
    );
    assert_eq!(list(None).await.len(), EMBEDDED.len());
    // A request without `role` reads as null.
    let op: Op = serde_json::from_value(
        serde_json::json!({"op": "modes_list", "family": null, "state": null}),
    )
    .unwrap();
    assert!(matches!(op, Op::ModesList { role: None, .. }));
    // So does a request without `family` or `state`, or with none of the three.
    for req in [
        serde_json::json!({"op": "modes_list", "state": null, "role": null}),
        serde_json::json!({"op": "modes_list", "family": null, "role": null}),
        serde_json::json!({"op": "modes_list"}),
    ] {
        let op: Op = serde_json::from_value(req).unwrap();
        assert!(matches!(
            op,
            Op::ModesList {
                family: None,
                state: None,
                role: None
            }
        ));
    }
    // An unknown field is still refused.
    assert!(
        serde_json::from_value::<Op>(serde_json::json!({"op": "modes_list", "bogus": 1})).is_err()
    );
}

/// A stand-in program `dir/<name>`: a shell script running `body`, written beside it and
/// renamed into place (as an install replaces a program), so it is never run half
/// written.
fn stand_in(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    let tmp = dir.join(format!(".{name}.new"));
    std::fs::write(&tmp, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    path
}

/// The version block of a stand-in `alt-rx`, its least version `min`.
fn alt_version(min: &str) -> serde_json::Value {
    serde_json::json!({"args": ["--version"], "match": "^alt-rx (\\d+(?:\\.\\d+)*)", "min": min})
}

/// The handler file `alt` (serving `adsb_decode`) whose program is `program`, with
/// `version` as its version block (`None`: no block).
fn versioned_alt(program: &Path, version: Option<serde_json::Value>) -> String {
    adsb_handler_file("alt", |f| {
        f["programs"] = serde_json::json!([program.display().to_string()]);
        if let Some(v) = version {
            f["version"] = v;
        }
    })
}

/// The registry with `alt.json` (see [`versioned_alt`]) probed, and the probe's line for
/// it.
fn probed_alt(program: &Path, version: Option<serde_json::Value>) -> (ModeRegistry, String) {
    let mut reg = with_handler_files(&[("alt.json", &versioned_alt(program, version))]);
    let lines = zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let ours: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains(&program.display().to_string()) || l.contains("alt-rx"))
        .collect();
    assert_eq!(ours.len(), 1, "{lines:?}");
    let line = ours[0].clone();
    (reg, line)
}

/// A handler file's program reporting less than the file's `min` is unavailable, the
/// reason naming both versions (and the install URL); so is a program row's whose block
/// names a higher one. Its program is not recorded as runnable.
#[test]
fn a_handler_older_than_its_file_needs_is_unavailable_with_both_versions() {
    let dir = tempfile::tempdir().unwrap();
    let program = stand_in(dir.path(), "alt-rx", "echo 'alt-rx 0.2.0'");
    let (reg, line) = probed_alt(&program, Some(alt_version("0.4.0")));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    // Named by the file's `programs[0]` (here the stand-in's path), as the found and
    // missing lines are.
    let path = program.display();
    let reason = format!(
        "{path} 0.2.0 is older than 0.4.0 (https://example.invalid/alt) — modes: adsb_decode"
    );
    assert_eq!(alt.state, ModeState::Unavailable, "{alt:?}");
    assert_eq!(alt.reason.as_deref(), Some(reason.as_str()));
    assert_eq!(alt.program, None);
    assert_eq!(alt.version, None);
    assert_eq!(line, format!("zeta: handlers: {reason}"));

    // A program row with a least version is probed on its own, as a handler file is.
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let (_, text) = ModeRegistry::embedded()
        .into_iter()
        .find(|(f, _)| f.ends_with("adsb_decode.json"))
        .unwrap();
    let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
    row["decoder"]["programs"] = serde_json::json!([program.display().to_string()]);
    row["decoder"]["version"] = alt_version("0.3");
    // No package named: the hint is the same on every host.
    row["decoder"]["install"] = serde_json::json!({"url": "https://example.invalid/row"});
    std::fs::write(modes.join("adsb_decode.json"), row.to_string()).unwrap();
    let mut reg = ModeRegistry::load(&stages(), Some(&modes));
    assert_eq!(reg.get("adsb_decode").unwrap().state, ModeState::Ready);
    let lines = zeta_core::modes::handlers::probe_row_versions(&mut reg);
    let reason = format!(
        "{path} 0.2.0 is older than 0.3 (https://example.invalid/row) — modes: adsb_decode"
    );
    let m = reg.get("adsb_decode").unwrap();
    assert_eq!(m.state, ModeState::Unavailable);
    assert_eq!(m.reason.as_deref(), Some(reason.as_str()), "{lines:?}");
    assert_eq!(m.program, None);
    assert!(
        lines.contains(&format!("zeta: handlers: {reason}")),
        "{lines:?}"
    );
    // Probed, it is not probed again.
    assert!(zeta_core::modes::handlers::probe_row_versions(&mut reg).is_empty());
}

/// An entry's own least version: `handlers/onair.json` as an operator's file whose program
/// is a stand-in `onair-rx`, its `dvbs_decode` entry naming 0.7.0. At 0.6.0 (the file's
/// floor) that entry is unavailable, its reason naming both versions and the install URL, in
/// a line of its own; every other entry is ready with the version read. The program runs
/// once. At 0.7.0 every entry is ready.
#[test]
fn an_entry_older_than_its_own_least_version_is_unavailable_alone() {
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let onair = |program: &Path| {
        let mut f: serde_json::Value =
            serde_json::from_str(include_str!("../../../handlers/onair.json")).unwrap();
        f["programs"] = serde_json::json!([program.display().to_string()]);
        f["modes"]["dvbs_decode"]["version"] = serde_json::json!({"min": "0.7.0"});
        f.to_string()
    };
    let answer = |version: &str| {
        stand_in(
            dir.path(),
            "onair-rx",
            &format!(
                "echo run >> '{}'\necho 'onair-rx {version}'",
                runs.display()
            ),
        )
    };
    let program = answer("0.6.0");
    let mut reg = with_handler_files(&[("onair.json", &onair(&program))]);
    let lines = zeta_core::modes::handlers::probe_handler_files(&mut reg);
    let path = program.display();
    let why = format!(
        "{path} 0.6.0 is older than 0.7.0 (https://github.com/ciphernaut/onair-rx) — modes: \
         dvbs_decode"
    );
    let dvbs = reg.handler("dvbs_decode", "onair").unwrap();
    assert_eq!(dvbs.state, ModeState::Unavailable, "{dvbs:?}");
    assert_eq!(dvbs.reason.as_deref(), Some(why.as_str()));
    assert_eq!(dvbs.program, None);
    // The row has no decoder of its own: its reason carries the handler's.
    let row = reg.get("dvbs_decode").unwrap();
    assert!(
        row.reason.as_deref().unwrap_or_default().contains(&why),
        "{:?}",
        row.reason
    );
    assert!(
        lines.contains(&format!("zeta: handlers: {why}")),
        "{lines:?}"
    );
    for id in ["dvbt_decode", "dvbs_ip_decode", "dfm_decode", "wifi_decode"] {
        let h = reg.handler(id, "onair").unwrap();
        assert_eq!(h.state, ModeState::Ready, "{id}: {h:?}");
        assert_eq!(h.version.as_deref(), Some("0.6.0"), "{id}");
        assert_eq!(h.program.as_deref(), Some(program.as_path()), "{id}");
    }
    // One run of the program asks the version for every entry.
    assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);

    let program = answer("0.7.0");
    let mut reg = with_handler_files(&[("onair.json", &onair(&program))]);
    let lines = zeta_core::modes::handlers::probe_handler_files(&mut reg);
    assert!(
        // (the host's other programs may be older than their files ask: only this one)
        lines
            .iter()
            .all(|l| !(l.contains("onair-rx") && l.contains("is older than"))),
        "{lines:?}"
    );
    for id in ["dvbs_decode", "dvbt_decode"] {
        let h = reg.handler(id, "onair").unwrap();
        assert_eq!(h.state, ModeState::Ready, "{id}: {h:?}");
        assert_eq!(h.version.as_deref(), Some("0.7.0"), "{id}");
    }
    // A row with no decoder of its own is served by its ready handlers.
    assert_eq!(
        reg.get("dvbs_decode").unwrap().reason.as_deref(),
        Some(format!("{SERVED_BY_HANDLERS} onair").as_str())
    );
}

/// At its file's `min` or over it (on stdout or stderr), the handler is ready with its
/// program and the version it reported, which the probe's line names.
#[test]
fn a_handler_at_or_over_its_floor_is_ready_and_its_version_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    for (body, read) in [
        ("echo 'alt-rx 0.4.0'; echo 'built today'", "0.4.0"),
        ("echo 'alt-rx 0.10.1'", "0.10.1"),
        ("echo 'alt-rx 1.0' >&2", "1.0"),
    ] {
        let program = stand_in(dir.path(), "alt-rx", body);
        let (reg, line) = probed_alt(&program, Some(alt_version("0.4.0")));
        let alt = reg.handler("adsb_decode", "alt").unwrap();
        assert_eq!(alt.state, ModeState::Ready, "{body}: {alt:?}");
        assert_eq!(alt.reason, None, "{body}");
        assert_eq!(alt.program.as_deref(), Some(program.as_path()), "{body}");
        assert_eq!(alt.version.as_deref(), Some(read), "{body}");
        let path = program.display();
        assert_eq!(
            line,
            format!("zeta: handlers: {path}: found {path} (handler alt, version {read})"),
            "{body}"
        );
    }
}

/// A program that answers with no version the block reads is unavailable with what
/// happened: an old one that does not know the argument (its usage on stderr, exit 2),
/// one that prints its version and then fails (a non-zero exit is never a version read),
/// one that prints nothing, one whose line does not match.
#[test]
fn a_handler_whose_version_cannot_be_read_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    for (body, what) in [
        (
            "echo 'usage: alt-rx --mode <m>' >&2; exit 2",
            "it exited with status 2".to_string(),
        ),
        (
            "echo 'alt-rx 0.4.0'; exit 1",
            "it exited with status 1".to_string(),
        ),
        ("exit 0", "it printed nothing".to_string()),
        (
            "echo 'alt-rx version unknown'",
            "nothing it printed matched ^alt-rx (\\d+(?:\\.\\d+)*)".to_string(),
        ),
    ] {
        let program = stand_in(dir.path(), "alt-rx", body);
        let (reg, line) = probed_alt(&program, Some(alt_version("0.4.0")));
        let alt = reg.handler("adsb_decode", "alt").unwrap();
        let path = program.display();
        let reason = format!("{path}: its version could not be read ({what}) — modes: adsb_decode");
        assert_eq!(alt.state, ModeState::Unavailable, "{body}");
        assert_eq!(alt.reason.as_deref(), Some(reason.as_str()), "{body}");
        assert_eq!(alt.program, None, "{body}");
        assert_eq!(line, format!("zeta: handlers: {reason}"), "{body}");
    }
}

/// A version block may name the exit status its probe expects (`exit`, 0 unless given),
/// for a program that prints its version only with its usage text and then ends non-zero.
/// With `"exit": 1`, a run that ends 1 and matches is a version read. Any other status
/// is not: 0 (the program now answers some other way) or 2. The banner is the second
/// line it prints, so the block's `match` is not anchored at the start of the output.
#[test]
fn a_version_block_may_name_the_exit_status_it_expects() {
    let dir = tempfile::tempdir().unwrap();
    let mut version = alt_version("0.4.0");
    version["match"] = serde_json::json!("(?m)^alt-rx (\\d+(?:\\.\\d+)*)");
    version["exit"] = serde_json::json!(1);
    let program = stand_in(
        dir.path(),
        "alt-rx",
        "echo 'Missing input' >&2; echo 'alt-rx 0.4.1' >&2; exit 1",
    );
    let (reg, line) = probed_alt(&program, Some(version.clone()));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.version.as_deref(), Some("0.4.1"));
    let path = program.display();
    assert_eq!(
        line,
        format!("zeta: handlers: {path}: found {path} (handler alt, version 0.4.1)")
    );
    // Under the floor it is refused by its version, as with any block.
    let mut newer = version.clone();
    newer["min"] = serde_json::json!("0.5");
    let (reg, _) = probed_alt(&program, Some(newer));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Unavailable);
    assert!(
        alt.reason
            .as_deref()
            .unwrap()
            .contains("0.4.1 is older than 0.5"),
        "{alt:?}"
    );
    for (body, what) in [
        ("echo 'alt-rx 0.4.1'; exit 0", "it exited with status 0"),
        ("echo 'alt-rx 0.4.1'; exit 2", "it exited with status 2"),
    ] {
        let program = stand_in(dir.path(), "alt-rx", body);
        let (reg, line) = probed_alt(&program, Some(version.clone()));
        let alt = reg.handler("adsb_decode", "alt").unwrap();
        let path = program.display();
        let reason = format!("{path}: its version could not be read ({what}) — modes: adsb_decode");
        assert_eq!(alt.state, ModeState::Unavailable, "{body}");
        assert_eq!(alt.reason.as_deref(), Some(reason.as_str()), "{body}");
        assert_eq!(line, format!("zeta: handlers: {reason}"), "{body}");
    }
}

/// A block that names `exit` must see that exact status. A program that prints a matching
/// banner, fills its output to the read cap and then hangs is never seen to end: it is
/// unavailable, where a block without `exit` reads what the cap held. One that prints as
/// much and then ends with the status named is read: its output past the cap is drained,
/// not cut, so it ends by itself.
#[test]
fn a_capped_probe_with_exit_named_must_still_end_with_that_status() {
    let dir = tempfile::tempdir().unwrap();
    let fill = "echo 'alt-rx 0.4.1' >&2; head -c 8192 /dev/zero | tr '\\0' 'x' >&2";
    let mut named = alt_version("0.4.0");
    named["exit"] = serde_json::json!(1);

    let hangs = stand_in(dir.path(), "alt-rx", &format!("{fill}; sleep 30"));
    let (reg, _) = probed_alt(&hangs, Some(named.clone()));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Unavailable, "{alt:?}");
    let reason = alt.reason.as_deref().unwrap();
    assert!(
        reason.contains(": its version could not be read (no answer within 2 s)"),
        "{reason}"
    );
    // Without `exit`, the cap's behaviour is as before: what was read is the answer.
    let (reg, _) = probed_alt(&hangs, Some(alt_version("0.4.0")));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.version.as_deref(), Some("0.4.1"));

    for (end, state) in [
        ("exit 1", ModeState::Ready),
        ("exit 0", ModeState::Unavailable),
        ("kill -9 $$", ModeState::Unavailable),
    ] {
        let program = stand_in(dir.path(), "alt-rx", &format!("{fill}; {end}"));
        let (reg, _) = probed_alt(&program, Some(named.clone()));
        let alt = reg.handler("adsb_decode", "alt").unwrap();
        assert_eq!(alt.state, state, "{end}: {alt:?}");
    }
}

/// A version block that names no `exit` is reported without one, so a client written
/// before the field reads the answer (it refuses a field it does not know), and the
/// published schema does not demand it. A block that names one reports it.
#[test]
fn a_version_block_without_exit_serialises_without_it() {
    let reg = ModeRegistry::load(&stages(), None);
    let version = |id: &str| {
        let file = reg.handler_files().iter().find(|f| f.id == id).unwrap();
        serde_json::to_value(file.handler.as_ref().unwrap().version.as_ref().unwrap()).unwrap()
    };
    let onair = version("onair");
    assert_eq!(
        onair.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["args", "match", "min"],
        "{onair}"
    );
    assert_eq!(version("acarsdec")["exit"], 1);
    // A program row's block, as `modes_show` reports it.
    let adsb = serde_json::to_value(&reg.get("adsb_decode").unwrap().row).unwrap();
    let block = &adsb["decoder"]["version"];
    assert!(block.is_null() || block.get("exit").is_none(), "{block}");
    let s = zeta_core::ops::schema();
    let def = &s["result"]["$defs"]["VersionProbe"];
    let required = def["required"].as_array().unwrap();
    assert!(!required.contains(&"exit".into()), "{required:?}");
    assert!(required.contains(&"min".into()), "{required:?}");
    assert!(def["properties"].get("exit").is_some(), "{def}");
}

/// A program that never answers is stopped at the timeout: the probe returns within it
/// (and a little), the handler unavailable, and the process the program started (which
/// holds its pipes) is killed with it.
#[test]
fn a_version_probe_that_hangs_is_cut_at_its_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    let program = stand_in(
        dir.path(),
        "alt-rx",
        &format!("sleep 30 & echo $! > '{}'; wait", pid.display()),
    );
    let started = std::time::Instant::now();
    let (reg, _) = probed_alt(&program, Some(alt_version("0.4.0")));
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Unavailable);
    assert_eq!(
        alt.reason.as_deref(),
        Some(
            format!(
                "{}: its version could not be read (no answer within 2 s) — modes: adsb_decode",
                program.display()
            )
            .as_str()
        )
    );
    // The program's own child went with its group (polled: the kill is asynchronous).
    let sleeper = std::fs::read_to_string(&pid).unwrap();
    let proc_dir = Path::new("/proc").join(sleeper.trim());
    let gone = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while proc_dir.exists() && std::time::Instant::now() < gone {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!proc_dir.exists(), "pid {} still runs", sleeper.trim());
}

/// The read is capped: a program that prints its version and then megabytes is read
/// to the cap, stopped there and ready; one whose version comes after the cap is
/// unavailable. Neither waits for the timeout.
#[test]
fn a_version_probe_reads_at_most_its_cap() {
    let dir = tempfile::tempdir().unwrap();
    let flood = "head -c 4000000 /dev/zero | tr '\\0' x";
    let program = stand_in(
        dir.path(),
        "alt-rx",
        &format!("echo 'alt-rx 0.4.2'; {flood}; echo"),
    );
    let started = std::time::Instant::now();
    let (reg, _) = probed_alt(&program, Some(alt_version("0.4.0")));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.version.as_deref(), Some("0.4.2"));
    let program = stand_in(
        dir.path(),
        "alt-rx",
        &format!("{flood}; echo; echo 'alt-rx 0.4.2'"),
    );
    let (reg, _) = probed_alt(&program, Some(alt_version("0.4.0")));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Unavailable);
    assert_eq!(
        alt.reason.as_deref(),
        Some(
            format!(
                "{}: its version could not be read (nothing in the first 4096 bytes it \
                 printed matched ^alt-rx (\\d+(?:\\.\\d+)*)) — modes: adsb_decode",
                program.display()
            )
            .as_str()
        )
    );
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
}

/// A handler file without a `version` block is looked up and never run: its program
/// (which leaves a mark when run) is found and ready, no version read.
#[test]
fn a_handler_file_without_a_version_block_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mark = dir.path().join("ran");
    let program = stand_in(
        dir.path(),
        "alt-rx",
        &format!("touch '{}'; echo 'alt-rx 0.1.0'", mark.display()),
    );
    let (reg, line) = probed_alt(&program, None);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready);
    assert_eq!(alt.program.as_deref(), Some(program.as_path()));
    assert_eq!(alt.version, None);
    let path = program.display();
    assert_eq!(
        line,
        format!("zeta: handlers: {path}: found {path} (handler alt)")
    );
    assert!(!mark.exists(), "the program was run");
}

/// A reload carries the probe of an unchanged program without running it again; the
/// program replaced (another size and time at the same path), the reload probes it
/// again: the newer one is ready.
#[tokio::test]
async fn a_replaced_program_is_probed_again_on_reload() {
    let dir = tempfile::tempdir().unwrap();
    let (modes, handlers) = (dir.path().join("modes"), dir.path().join("handlers"));
    std::fs::create_dir_all(&handlers).unwrap();
    let runs = dir.path().join("runs");
    let counted =
        |version: &str| format!("echo run >> '{}'; echo 'alt-rx {version}'", runs.display());
    let program = stand_in(dir.path(), "alt-rx", &counted("0.2.0"));
    let file = versioned_alt(&program, Some(alt_version("0.4.0")));
    std::fs::write(handlers.join("alt.json"), file).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers.clone()),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    let times_run = || {
        std::fs::read_to_string(&runs)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let alt = || node.modes().handler("adsb_decode", "alt").unwrap().clone();
    assert_eq!(alt().state, ModeState::Unavailable, "{:?}", alt());
    assert_eq!(times_run(), 1);

    // Unchanged: carried, not run.
    let lines = node.reload_modes().unwrap();
    assert!(lines.iter().all(|l| !l.contains("alt-rx")), "{lines:?}");
    assert_eq!(alt().state, ModeState::Unavailable);
    assert!(
        alt()
            .reason
            .unwrap()
            .starts_with(&format!("{} 0.2.0 is older than 0.4.0", program.display())),
        "{:?}",
        alt()
    );
    assert_eq!(times_run(), 1);

    // Replaced by a newer one: probed again, ready.
    stand_in(
        dir.path(),
        "alt-rx",
        &format!("{} # 0.4.1", counted("0.4.1")),
    );
    let lines = node.reload_modes().unwrap();
    let path = program.display();
    assert!(
        lines.contains(&format!(
            "zeta: handlers: {path}: found {path} (handler alt, version 0.4.1)"
        )),
        "{lines:?}"
    );
    assert_eq!(alt().state, ModeState::Ready, "{:?}", alt());
    assert_eq!(alt().version.as_deref(), Some("0.4.1"));
    assert_eq!(times_run(), 2);
}

/// A probe that could not read the version (here the program fails once, as one that
/// gave no answer at a loaded start) is not carried: the reload probes the unchanged
/// program again, and it is ready.
#[tokio::test]
async fn an_unread_version_is_probed_again_on_reload() {
    let dir = tempfile::tempdir().unwrap();
    let (modes, handlers) = (dir.path().join("modes"), dir.path().join("handlers"));
    std::fs::create_dir_all(&handlers).unwrap();
    let (runs, settled) = (dir.path().join("runs"), dir.path().join("settled"));
    let script = format!(
        "echo run >> '{}'; [ -e '{}' ] || exit 1; echo 'alt-rx 0.4.1'",
        runs.display(),
        settled.display()
    );
    let program = stand_in(dir.path(), "alt-rx", &script);
    let file = versioned_alt(&program, Some(alt_version("0.4.0")));
    std::fs::write(handlers.join("alt.json"), file).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers.clone()),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    let times_run = || {
        std::fs::read_to_string(&runs)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let alt = || node.modes().handler("adsb_decode", "alt").unwrap().clone();
    assert_eq!(alt().state, ModeState::Unavailable, "{:?}", alt());
    let reason = alt().reason.unwrap();
    assert!(
        reason.contains(": its version could not be read ("),
        "{reason}"
    );
    assert_eq!(times_run(), 1);

    // The program unchanged, its next run answers: the reload runs it again.
    std::fs::write(&settled, "").unwrap();
    node.reload_modes().unwrap();
    assert_eq!(times_run(), 2);
    assert_eq!(alt().state, ModeState::Ready, "{:?}", alt());
    assert_eq!(alt().version.as_deref(), Some("0.4.1"));
}

/// A version block's `exit` is an exit status, a whole number from 0 to 255: anything
/// else breaks its handler file at load, alone. One in range loads; `null` is a block
/// that names none.
#[test]
fn a_version_block_exit_out_of_range_breaks_the_file_alone() {
    let program = Path::new("/nonexistent/alt-rx");
    let load = |exit: serde_json::Value| {
        let mut v = alt_version("0.4.0");
        v["exit"] = exit;
        let good = adsb_handler_file("other", |_| {});
        with_handler_files(&[
            ("alt.json", &versioned_alt(program, Some(v))),
            ("other.json", &good),
        ])
    };
    for bad in [
        serde_json::json!(256),
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!("1"),
    ] {
        let reg = load(bad.clone());
        let file = reg
            .handler_files()
            .iter()
            .find(|f| f.file.ends_with("alt.json"))
            .unwrap();
        assert_eq!(file.state, ModeState::Broken, "{bad}");
        assert!(file.reason.is_some(), "{bad}");
        assert_eq!(
            handler_ids(&reg, "adsb_decode"),
            ["dump1090", "onair", "other"],
            "{bad}"
        );
    }
    for good in [0, 1, 255] {
        let reg = load(serde_json::json!(good));
        let file = reg
            .handler_files()
            .iter()
            .find(|f| f.file.ends_with("alt.json"))
            .unwrap();
        assert_ne!(file.state, ModeState::Broken, "{good}: {:?}", file.reason);
        assert_eq!(
            file.handler
                .as_ref()
                .unwrap()
                .version
                .as_ref()
                .unwrap()
                .exit,
            Some(good)
        );
    }
}

/// A version block whose `match` is not a regular expression with one group, or whose
/// `min` is not dotted numbers, breaks its handler file at load (the other files and the
/// embedded one load), and a program row's breaks the row.
#[test]
fn a_bad_version_block_breaks_the_file_alone() {
    let program = Path::new("/nonexistent/alt-rx");
    for (edit, field) in [
        (("match", "^alt-rx \\d+"), "version.match"),
        (("match", "^alt-rx (\\d+) (\\d+)"), "version.match"),
        (("match", "^alt-rx (\\d+"), "version.match"),
        (("min", "0.4.x"), "version.min"),
        (("min", ""), "version.min"),
        (("min", "v0.4"), "version.min"),
    ] {
        let mut v = alt_version("0.4.0");
        v[edit.0] = edit.1.into();
        let good = adsb_handler_file("other", |_| {});
        let reg = with_handler_files(&[
            ("alt.json", &versioned_alt(program, Some(v.clone()))),
            ("other.json", &good),
        ]);
        let bad = reg
            .handler_files()
            .iter()
            .find(|f| f.file.ends_with("alt.json"))
            .unwrap();
        assert_eq!(bad.state, ModeState::Broken, "{v}");
        let reason = bad.reason.as_deref().unwrap();
        assert!(reason.starts_with(&format!("{field}: ")), "{v}: {reason}");
        assert_eq!(
            handler_ids(&reg, "adsb_decode"),
            ["dump1090", "onair", "other"],
            "{v}"
        );
        let onair = reg
            .handler_files()
            .iter()
            .find(|f| f.id == "onair")
            .unwrap();
        assert_eq!(onair.state, ModeState::Ready);

        let mut row: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
        row["decoder"]["version"] = v.clone();
        let e = parse(&row.to_string()).and_then(|r| validate(&r, &stages()).map(|_| r));
        let e = e.expect_err("a bad block breaks the row");
        assert_eq!(e.field, format!("decoder.{field}"), "{v}: {e}");
    }
    // The good block loads in both.
    let mut row: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
    row["decoder"]["version"] = alt_version("0.4.0");
    let r = parse(&row.to_string()).unwrap();
    validate(&r, &stages()).unwrap();
}

/// Versions compare number by number, a missing number read as 0 and what follows the
/// numbers ignored.
#[test]
fn a_dotted_version_compares_by_number() {
    use zeta_core::modes::handlers::version_at_least;
    assert!(version_at_least("0.10.0", "0.4.0"));
    assert!(!version_at_least("0.4.0", "0.10.0"));
    assert!(version_at_least("0.4", "0.4.0"));
    assert!(version_at_least("0.4.0", "0.4"));
    assert!(!version_at_least("0.3.9", "0.4"));
    assert!(version_at_least("0.4.0-rc1", "0.4.0"));
    assert!(!version_at_least("0.4.0-rc1", "0.4.1"));
    assert!(version_at_least("1", "0.99.99"));
    assert!(version_at_least("0.04.0", "0.4.0"));
    assert!(version_at_least(
        "12345678901234567890.1",
        "12345678901234567890"
    ));
    assert!(!version_at_least("v0.4.0", "0.1"));
}

// ---- Choice 49: a decoder row rides with a demodulator ----

/// The embedded `rds_decode` row as JSON, renamed, for a row-file test.
fn rds_row(id: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/rds_decode.json")).unwrap();
    v["id"] = id.into();
    edit(&mut v);
    v.to_string()
}

fn ride_load(files: &[(&str, String)]) -> (tempfile::TempDir, ModeRegistry) {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let reg = ModeRegistry::load(&stages(), Some(dir.path()));
    (dir, reg)
}

fn ride_broken(reg: &ModeRegistry, id: &str) -> String {
    let m = reg.get(id).expect("listed");
    assert_eq!(m.state, ModeState::Broken, "{id}");
    m.reason.clone().unwrap()
}

#[test]
fn rds_decode_rides_with_wfm_demod() {
    let reg = ModeRegistry::load(&stages(), None);
    let rds = reg.get("rds_decode").unwrap();
    assert_eq!(rds.state, ModeState::Ready);
    let rides = rds.row.rides.as_ref().expect("rides");
    assert_eq!(rides.with, vec!["wfm_demod".to_string()]);
    assert_eq!(rides.stream, zeta_core::modes::RideStream::Iq);
    let ridden: Vec<&str> = reg
        .ridden_by(rds)
        .iter()
        .map(|m| m.row.id.0.as_str())
        .collect();
    assert_eq!(ridden, vec!["wfm_demod"]);
    let wfm = reg.get("wfm_demod").unwrap();
    let riders: Vec<&str> = reg
        .riders_of(wfm)
        .iter()
        .map(|m| m.row.id.0.as_str())
        .collect();
    assert_eq!(riders, vec!["rds_decode"]);
    // A demodulator no row rides with has no riders.
    assert!(reg.riders_of(reg.get("fm_demod").unwrap()).is_empty());
    assert!(reg.ridden_by(wfm).is_empty());
}

#[test]
fn a_variant_demodulator_row_is_ridden_too() {
    let wfm: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/wfm_demod.json")).unwrap();
    let mut v = wfm.clone();
    v["id"] = "wfm_wide".into();
    let (_d, reg) = ride_load(&[("wfm_wide.json", v.to_string())]);
    let rds = reg.get("rds_decode").unwrap();
    let ridden: Vec<&str> = reg
        .ridden_by(rds)
        .iter()
        .map(|m| m.row.id.0.as_str())
        .collect();
    assert_eq!(ridden, vec!["wfm_demod", "wfm_wide"]);
    let riders = reg.riders_of(reg.get("wfm_wide").unwrap());
    assert_eq!(riders.len(), 1);
    assert_eq!(riders[0].row.id.0, "rds_decode");
}

#[test]
fn a_rides_naming_no_demodulator_kind_breaks_the_row() {
    let (_d, reg) = ride_load(&[
        (
            "empty_rider.json",
            rds_row("empty_rider", |v| {
                v["rides"]["with"] = serde_json::json!([])
            }),
        ),
        (
            "not_demod.json",
            rds_row("not_demod", |v| {
                v["rides"]["with"] = serde_json::json!(["wfm_demod", "aprs_decode"]);
            }),
        ),
    ]);
    assert!(ride_broken(&reg, "empty_rider").starts_with("rides.with:"));
    let r = ride_broken(&reg, "not_demod");
    assert!(
        r.starts_with("rides.with:") && r.contains("aprs_decode"),
        "{r}"
    );
}

#[test]
fn a_demodulator_or_a_program_row_cannot_ride() {
    let wfm: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/wfm_demod.json")).unwrap();
    let mut demod = wfm.clone();
    demod["id"] = "wfm_rides".into();
    demod["rides"] = serde_json::json!({"with": ["fm_demod"], "stream": "iq"});
    let rs41: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/rs41_decode.json")).unwrap();
    let mut program = rs41.clone();
    program["id"] = "rs41_rides".into();
    program["rides"] = serde_json::json!({"with": ["fm_demod"], "stream": "iq"});
    let (_d, reg) = ride_load(&[
        ("wfm_rides.json", demod.to_string()),
        ("rs41_rides.json", program.to_string()),
        // A root channel with two leaving edges, or one that is not iq, cannot be replaced.
        (
            "not_iq.json",
            rds_row("not_iq", |v| {
                v["decoder"]["edges"] =
                    serde_json::json!([{ "from": "channel", "to": "decode", "kind": "audio" }]);
            }),
        ),
        (
            "two_edges.json",
            rds_row("two_edges", |v| {
                v["decoder"]["edges"] = serde_json::json!([
                    { "from": "channel", "to": "decode", "kind": "iq" },
                    { "from": "channel", "to": "decode", "kind": "iq" }
                ]);
            }),
        ),
    ]);
    let r = ride_broken(&reg, "wfm_rides");
    assert!(r.starts_with("rides:") && r.contains("demodulator"), "{r}");
    let r = ride_broken(&reg, "rs41_rides");
    assert!(
        r.starts_with("rides:") && r.contains("external program"),
        "{r}"
    );
    for id in ["two_edges", "not_iq"] {
        let r = ride_broken(&reg, id);
        assert!(
            r.starts_with("rides:") && r.contains("exactly one leaving edge, of kind iq"),
            "{id}: {r}"
        );
    }
    // The shipped riding row is not touched by the broken ones.
    assert_eq!(reg.get("rds_decode").unwrap().state, ModeState::Ready);
}

#[test]
fn a_graph_without_one_iq_root_channel_cannot_ride() {
    let (_d, reg) = ride_load(&[(
        "no_channel.json",
        rds_row("no_channel", |v| {
            v["decoder"]["nodes"][0]["kind"] = "resample".into();
            v["decoder"]["nodes"][0]["params"] = serde_json::json!({"out_rate_hz": 240000});
        }),
    )]);
    let r = ride_broken(&reg, "no_channel");
    assert!(r.starts_with("rides:") && r.contains("root channel"), "{r}");
}

#[test]
fn a_riding_row_with_no_in_process_graph_is_broken() {
    let (_d, reg) = ride_load(&[(
        "no_decoder.json",
        rds_row("no_decoder", |v| v["decoder"] = serde_json::Value::Null),
    )]);
    let r = ride_broken(&reg, "no_decoder");
    assert!(
        r.starts_with("rides:") && r.contains("in-process graph"),
        "{r}"
    );
}

#[test]
fn riders_of_lists_a_broken_rider_and_the_caller_checks_state() {
    let (_d, reg) = ride_load(&[(
        "audio_rider.json",
        rds_row("audio_rider", |v| v["rides"]["stream"] = "audio".into()),
    )]);
    let riders = reg.riders_of(reg.get("wfm_demod").unwrap());
    let audio = riders.iter().find(|m| m.row.id.0 == "audio_rider").unwrap();
    assert_eq!(audio.state, ModeState::Broken);
    assert!(
        reg.ridden_by(audio)
            .iter()
            .any(|m| m.row.id.0 == "wfm_demod")
    );
}

#[test]
fn rides_audio_is_refused_until_built() {
    let (_d, reg) = ride_load(&[(
        "audio_rider.json",
        rds_row("audio_rider", |v| v["rides"]["stream"] = "audio".into()),
    )]);
    assert_eq!(
        ride_broken(&reg, "audio_rider"),
        "rides.stream: audio is not built yet"
    );
}

// ---- Plan 56, task 30: a row that rides a job's packets ----

/// A row riding `adsb_decode`'s packets, as JSON: the embedded `rds_decode` row with a
/// `packets` decoder, `id` and `edit` applied.
fn packet_rider_row(id: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/rds_decode.json")).unwrap();
    v["id"] = id.into();
    v["decoder"] = serde_json::json!({"kind": "packets", "parser": "echo"});
    v["rides"] = serde_json::json!({"with": ["adsb_decode"], "stream": "packet"});
    // `rds_decode`'s own quick test is refused on a row that rides packets.
    v["identify"]["quick"] = serde_json::Value::Null;
    v["test"] = serde_json::Value::Null;
    v["catalogue"] = serde_json::json!([]);
    v.as_object_mut().unwrap().remove("subject");
    edit(&mut v);
    v.to_string()
}

#[test]
fn a_packet_rider_parses() {
    let row = parse(&packet_rider_row("echo_ride", |_| {})).unwrap();
    assert_eq!(row.decoder_kind(), Some(DecoderKind::Packets));
    let rides = row.rides.as_ref().expect("rides");
    assert_eq!(rides.with, vec!["adsb_decode".to_string()]);
    assert_eq!(rides.stream, RideStream::Packet);
    validate(&row, &stages()).unwrap();
}

/// A row that rides a job's packets has no in-process trial of its own: `job_attach`
/// proves it, on a job that gives packets. So `identify.quick` on it is refused, and
/// `classify` can never prove it (the task 30 review).
#[test]
fn a_packet_rider_has_no_quick_test() {
    let (_d, reg) = ride_load(&[(
        "echo_ride.json",
        packet_rider_row("echo_ride", |v| {
            v["identify"]["quick"] = "rds".into();
        }),
    )]);
    let r = ride_broken(&reg, "echo_ride");
    assert!(
        r.starts_with("identify.quick:") && r.contains("job_attach"),
        "{r}"
    );
}

#[test]
fn a_packet_riders_with_names_modes_that_exist() {
    let (_d, reg) = ride_load(&[(
        "echo_ride.json",
        packet_rider_row("echo_ride", |v| {
            v["rides"]["with"] = serde_json::json!(["adsb_decode", "no_such_mode"]);
        }),
    )]);
    let r = ride_broken(&reg, "echo_ride");
    assert!(
        r.starts_with("rides.with:") && r.contains("no_such_mode"),
        "{r}"
    );
}

#[test]
fn a_packets_decoder_needs_the_packet_stream_and_the_reverse() {
    let (_d, reg) = ride_load(&[
        (
            "packets_iq.json",
            packet_rider_row("packets_iq", |v| v["rides"]["stream"] = "iq".into()),
        ),
        (
            "iq_packets.json",
            rds_row("iq_packets", |v| v["rides"]["stream"] = "packet".into()),
        ),
    ]);
    let r = ride_broken(&reg, "packets_iq");
    assert!(r.starts_with("decoder:") && r.contains("packet"), "{r}");
    let r = ride_broken(&reg, "iq_packets");
    assert!(r.starts_with("rides:") && r.contains("packets"), "{r}");
}

#[tokio::test]
async fn modes_list_carries_rides() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let info = serde_json::to_value(listed_one(&node, "rds_decode").await).unwrap();
    assert_eq!(
        info["rides"],
        serde_json::json!({"with": ["wfm_demod"], "stream": "iq"})
    );
    let typed = listed_one(&node, "rds_decode").await;
    assert_eq!(typed.rides.unwrap().with, vec!["wfm_demod".to_string()]);
    assert_eq!(
        serde_json::to_value(listed_one(&node, "aprs_decode").await).unwrap()["rides"],
        serde_json::Value::Null
    );
    let detail = serde_json::to_value(&shown(&node, "rds_decode").await.row).unwrap();
    assert_eq!(detail["rides"]["stream"], "iq");
    // An older node's answer has no `rides`: it reads as none.
    let mut old = serde_json::to_value(listed_one(&node, "rds_decode").await).unwrap();
    old.as_object_mut().unwrap().remove("rides");
    let old: ModeInfo = serde_json::from_value(old).unwrap();
    assert!(old.rides.is_none());
}

/// `modes_list` names each row's short label and, for a demodulator row, the built-in kind
/// it runs: the built-in row's own and an operator variant's alike (what a rider's
/// `rides.with` is matched against); a decoder row has none. An older node's answer reads
/// as none.
#[tokio::test]
async fn modes_list_carries_label_and_builtin() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let mut wide: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/wfm_demod.json")).unwrap();
    wide["id"] = "wfm_wide".into();
    wide["name"] = "Wide FM (a variant)".into();
    std::fs::write(modes.join("wfm_wide.json"), wide.to_string()).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let rds = serde_json::to_value(listed_one(&node, "rds_decode").await).unwrap();
    assert_eq!(
        (&rds["label"], &rds["builtin"]),
        (&"RDS".into(), &serde_json::Value::Null)
    );
    let wfm = listed_one(&node, "wfm_demod").await;
    assert_eq!(
        (wfm.label.as_str(), wfm.builtin.as_deref()),
        ("wfm", Some("wfm_demod"))
    );
    let variant = listed_one(&node, "wfm_wide").await;
    assert_eq!(variant.state, ModeState::Ready, "{variant:?}");
    assert_eq!(variant.builtin.as_deref(), Some("wfm_demod"));
    let mut old = serde_json::to_value(listed_one(&node, "rds_decode").await).unwrap();
    old.as_object_mut().unwrap().remove("label");
    old.as_object_mut().unwrap().remove("builtin");
    let old: ModeInfo = serde_json::from_value(old).unwrap();
    assert_eq!((old.label.as_str(), old.builtin), ("", None));
}

#[tokio::test]
async fn modes_list_says_which_rows_take_a_speech_level() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    let Ok(OpResult::Modes { modes }) = node
        .apply(Op::ModesList {
            family: None,
            state: None,
            role: None,
        })
        .await
    else {
        panic!("expected modes");
    };
    let info =
        |id: &str| serde_json::to_value(modes.iter().find(|m| m.id.0 == id).unwrap()).unwrap();
    assert_eq!(info("dmr_decode")["speech_level"], "auto");
    assert_eq!(info("p25_decode")["speech_level"], "auto");
    assert_eq!(info("m17_decode")["speech_level"], "off");
    assert_eq!(info("fm_demod")["speech_level"], serde_json::Value::Null);
}

/// What `modes_reload` answers on `node`.
async fn modes_reload(node: &Node) -> ModesReloaded {
    match node.apply(Op::ModesReload {}).await {
        Ok(OpResult::ModesReloaded(r)) => r,
        other => panic!("expected the reload's answer, got {other:?}"),
    }
}

/// The entry of `r.states` for `mode` (`handler` `None`: the row as `modes_list` reports
/// it).
fn state_change<'a>(
    r: &'a ModesReloaded,
    mode: &str,
    handler: Option<&str>,
) -> Option<&'a ModeStateChange> {
    r.states
        .iter()
        .find(|s| s.mode == mode && s.handler.as_deref() == handler)
}

/// `local_pagers`: the embedded `pocsag_decode` graph row under another id.
fn local_pagers_row() -> String {
    let mut row: serde_json::Value = serde_json::from_str(&renamed_pocsag("Local pagers")).unwrap();
    row["id"] = "local_pagers".into();
    row.to_string()
}

/// A stub program at `path`, executable: the node looks it up, never needs it to run.
fn install_stub(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A node on `modes` (its operator rows) with the stand-in radio of the handler fixtures.
async fn node_with_radio(dir: &Path, modes: &Path) -> Node {
    let radio = common::handlers::Radio::new();
    let ports: Vec<std::sync::Arc<dyn zeta_core::port::Port>> = vec![radio];
    Node::open(cfg(dir, modes), stages(), ports).await.unwrap()
}

/// A `job_start` of `local_pagers` on the stand-in radio.
fn local_pagers_start() -> Op {
    common::handlers::start_kind_op(
        zeta_core::ops::JobKind::Mode(ModeId("local_pagers".into())),
        153_350_000,
        12_500,
        None,
        &[],
    )
}

/// A row file written to `--modes-dir` after the start is listed after `modes_reload`,
/// and not before; the answer names it among the rows added. A reload with nothing
/// changed adds, removes and changes nothing.
#[tokio::test]
async fn modes_reload_lists_a_row_file_added_since_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    std::fs::write(modes.join("local_pagers.json"), local_pagers_row()).unwrap();
    assert!(
        listed(&node).await.iter().all(|m| m.id.0 != "local_pagers"),
        "not before the reload"
    );
    let r = modes_reload(&node).await;
    assert_eq!(r.added, ["local_pagers"], "{r:?}");
    assert!(r.removed.is_empty() && r.changed.is_empty(), "{r:?}");
    assert_eq!(
        listed_one(&node, "local_pagers").await.state,
        ModeState::Ready
    );
    let again = modes_reload(&node).await;
    assert!(
        again.added.is_empty() && again.removed.is_empty() && again.changed.is_empty(),
        "{again:?}"
    );
}

/// A program installed after the start is found by `modes_reload`, with no restart: a
/// handler file's handler and a graph row's handler program, both missing, move from
/// `unavailable` to ready, and the answer says so with the old and new state.
#[tokio::test]
async fn modes_reload_finds_a_program_installed_since_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let (modes, handlers) = (dir.path().join("modes"), dir.path().join("handlers"));
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::create_dir_all(&handlers).unwrap();
    let bin = dir.path().join("bin");
    let (alt_rx, voc) = (bin.join("zeta-alt-decoder"), bin.join("zeta-voc"));
    let alt = adsb_handler_file("alt", |f| {
        f["programs"] = serde_json::json!([alt_rx.display().to_string()]);
    });
    std::fs::write(handlers.join("alt.json"), alt).unwrap();
    let mut row = pocsag_with_a_missing_handler("pocsag_voc");
    row["decoder"]["handlers"][0]["programs"] = serde_json::json!([voc.display().to_string()]);
    std::fs::write(modes.join("pocsag_voc.json"), row.to_string()).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    let alt_state = |node: &Node| node.modes().handler("adsb_decode", "alt").unwrap().state;
    assert_eq!(
        alt_state(&node),
        ModeState::Unavailable,
        "missing at the start"
    );
    // A reload looks the graph row's handler program up too: missing.
    modes_reload(&node).await;
    assert_eq!(
        listed_one(&node, "pocsag_voc").await.state,
        ModeState::Unavailable
    );

    install_stub(&alt_rx);
    install_stub(&voc);
    let r = modes_reload(&node).await;
    assert_eq!(alt_state(&node), ModeState::Ready);
    assert_eq!(
        node.modes()
            .handler("adsb_decode", "alt")
            .unwrap()
            .program
            .as_deref(),
        Some(alt_rx.as_path())
    );
    assert_eq!(
        listed_one(&node, "pocsag_voc").await.state,
        ModeState::Ready
    );
    let alt = state_change(&r, "adsb_decode", Some("alt")).expect("alt's change");
    assert_eq!(
        (alt.was, alt.now),
        (Some(ModeState::Unavailable), Some(ModeState::Ready))
    );
    assert_eq!(alt.reason, None);
    let voc_row = state_change(&r, "pocsag_voc", None).expect("pocsag_voc's change");
    assert_eq!(
        (voc_row.was, voc_row.now),
        (Some(ModeState::Unavailable), Some(ModeState::Ready))
    );
    assert!(r.added.is_empty() && r.removed.is_empty(), "{r:?}");
}

/// A row file edited into a broken one is listed `broken` after `modes_reload`, with the
/// parse error, as at a start: the good row it was is no longer served, and a start of it
/// is refused. The answer lists the row changed, ready before and broken now, and
/// reports the file.
#[tokio::test]
async fn modes_reload_lists_a_row_edited_to_a_broken_file_as_broken() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let file = modes.join("local_pagers.json");
    std::fs::write(&file, local_pagers_row()).unwrap();
    let node = node_with_radio(dir.path(), &modes).await;
    assert_eq!(
        listed_one(&node, "local_pagers").await.state,
        ModeState::Ready
    );
    let mut broken: serde_json::Value = serde_json::from_str(&local_pagers_row()).unwrap();
    broken["band"]["bandwidth_hz"] = "wide".into();
    std::fs::write(&file, broken.to_string()).unwrap();
    let r = modes_reload(&node).await;
    assert_eq!(r.changed, ["local_pagers"], "{r:?}");
    let s = state_change(&r, "local_pagers", None).expect("local_pagers' change");
    assert_eq!(
        (s.was, s.now),
        (Some(ModeState::Ready), Some(ModeState::Broken))
    );
    let reason = s.reason.clone().unwrap_or_default();
    assert!(reason.contains("\"wide\""), "{reason}");
    assert!(
        r.report
            .iter()
            .any(|l| l.starts_with("zeta: mode local_pagers (") && l.contains("local_pagers.json")),
        "{:?}",
        r.report
    );
    assert_eq!(
        listed_one(&node, "local_pagers").await.state,
        ModeState::Broken
    );
    let e = node.apply(local_pagers_start()).await.unwrap_err();
    assert!(e.to_string().contains("broken"), "{e}");
}

/// A job running on a row that `modes_reload` removes is not touched: it runs on, its
/// graph as it was. A start of the row after the reload is refused.
#[tokio::test]
async fn a_job_on_a_row_modes_reload_removed_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let file = modes.join("local_pagers.json");
    std::fs::write(&file, local_pagers_row()).unwrap();
    let node = node_with_radio(dir.path(), &modes).await;
    let Ok(OpResult::Job(id)) = node.apply(local_pagers_start()).await else {
        panic!("local_pagers did not start");
    };
    let record = |node: &Node| {
        node.job_list()
            .into_iter()
            .find(|r| r.id == id)
            .expect("the job is listed")
    };
    let running = |node: &Node| record(node).state == zeta_core::job::JobState::Running;
    common::until("the job runs", std::time::Duration::from_secs(10), || {
        running(&node)
    })
    .await;
    let graph = record(&node).graph;

    std::fs::remove_file(&file).unwrap();
    let r = modes_reload(&node).await;
    assert_eq!(r.removed, ["local_pagers"], "{r:?}");
    assert!(listed(&node).await.iter().all(|m| m.id.0 != "local_pagers"));
    let rec = record(&node);
    assert_eq!(rec.state, zeta_core::job::JobState::Running, "{rec:?}");
    assert_eq!(rec.graph, graph);
    assert!(
        node.apply(local_pagers_start()).await.is_err(),
        "the row is gone"
    );
    assert!(running(&node));
}

/// A job stopped on a row that `modes_reload` then removed restarts on the graph it was
/// started with, as it does at a node start: `job_restart` is granted, and the job runs
/// with its graph as stored.
#[tokio::test]
async fn a_job_whose_row_a_reload_removed_restarts_on_its_stored_graph() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let file = modes.join("local_pagers.json");
    std::fs::write(&file, local_pagers_row()).unwrap();
    let node = node_with_radio(dir.path(), &modes).await;
    let Ok(OpResult::Job(id)) = node.apply(local_pagers_start()).await else {
        panic!("local_pagers did not start");
    };
    let record = |node: &Node| {
        node.job_list()
            .into_iter()
            .find(|r| r.id == id)
            .expect("the job is listed")
    };
    let is = |node: &Node, state: zeta_core::job::JobState| record(node).state == state;
    let within = std::time::Duration::from_secs(10);
    common::until("the job runs", within, || {
        is(&node, zeta_core::job::JobState::Running)
    })
    .await;
    let graph = record(&node).graph;
    node.apply(Op::JobStop { job: id.clone() }).await.unwrap();
    common::until("the job stops", within, || {
        is(&node, zeta_core::job::JobState::Stopped)
    })
    .await;

    std::fs::remove_file(&file).unwrap();
    let r = modes_reload(&node).await;
    assert_eq!(r.removed, ["local_pagers"], "{r:?}");
    node.apply(Op::JobRestart {
        job: id.clone(),
        replace: vec![],
    })
    .await
    .expect("the restart is granted");
    common::until("the restarted job runs", within, || {
        is(&node, zeta_core::job::JobState::Running)
    })
    .await;
    assert_eq!(record(&node).graph, graph);
}

/// A handler file removed since the start, and one added, show in `modes_reload`'s
/// answer: the one gone with `now` `null`, the new one with `was` `null`.
#[tokio::test]
async fn modes_reload_lists_a_handler_file_added_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (modes, handlers) = (dir.path().join("modes"), dir.path().join("handlers"));
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("alt.json"), adsb_handler_file("alt", |_| {})).unwrap();
    let cfg = NodeConfig {
        handlers_dir: Some(handlers.clone()),
        ..cfg(dir.path(), &modes)
    };
    let node = Node::open(cfg, stages(), vec![]).await.unwrap();
    assert!(node.modes().handler("adsb_decode", "alt").is_some());

    std::fs::remove_file(handlers.join("alt.json")).unwrap();
    std::fs::write(
        handlers.join("alt2.json"),
        adsb_handler_file("alt2", |_| {}),
    )
    .unwrap();
    let r = modes_reload(&node).await;
    let gone = state_change(&r, "adsb_decode", Some("alt")).expect("alt's entry");
    assert_eq!(
        (gone.was, gone.now, gone.reason.as_deref()),
        (Some(ModeState::Unavailable), None, None),
        "{r:?}"
    );
    let new = state_change(&r, "adsb_decode", Some("alt2")).expect("alt2's entry");
    assert_eq!(
        (new.was, new.now),
        (None, Some(ModeState::Unavailable)),
        "{r:?}"
    );
    assert!(new.reason.is_some(), "{r:?}");
    assert!(node.modes().handler("adsb_decode", "alt").is_none());
}

/// A `--modes-dir` moved away since the start cannot be read at `modes_reload`: its rows
/// are gone, and the answer's `report` names the directory and the error. A directory
/// missing when the node last read it is no error, as at a start.
#[tokio::test]
async fn modes_reload_reports_a_modes_dir_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("local_pagers.json"), local_pagers_row()).unwrap();
    let node = Node::open(cfg(dir.path(), &modes), stages(), vec![])
        .await
        .unwrap();
    std::fs::remove_dir_all(&modes).unwrap();
    let r = modes_reload(&node).await;
    assert_eq!(r.removed, ["local_pagers"], "{r:?}");
    let want = format!("zeta: modes dir {}: cannot be read (", modes.display());
    assert!(
        r.report
            .iter()
            .any(|l| l.starts_with(&want) && l.ends_with("); its rows are not loaded")),
        "{:?}",
        r.report
    );
    // Missing at that reload too, it held nothing: no line.
    let again = modes_reload(&node).await;
    assert!(
        again.report.iter().all(|l| !l.contains("cannot be read")),
        "{:?}",
        again.report
    );
}

/// `adsb_decode`'s own row with its decoder edited by `edit`, validated.
fn adsb_program(
    edit: impl FnOnce(&mut serde_json::Value),
) -> Result<(), zeta_core::modes::RowError> {
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
    edit(&mut v["decoder"]);
    validate(&parse(&v.to_string())?, &stages())
}

#[test]
fn a_program_block_declares_files_its_arguments_and_bodies_name() {
    adsb_program(|d| {
        // The row's packet output names `$packet_port`, so its arguments keep it.
        d["args"] = serde_json::json!([
            "--conf",
            "$file.direwolf.conf",
            "--out",
            "$out_dir",
            "--pcap",
            "$packet_port"
        ]);
        d["files"] = serde_json::json!([
            {"name": "direwolf.conf", "body": "KISSPORT $port\nARATE $rate_hz\n"},
            {"name": "other", "body": "$file.direwolf.conf"}
        ]);
    })
    .unwrap();
    let row = parse(&{
        let mut v: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
        v["decoder"]["files"] = serde_json::json!([{"name": "conf", "body": "x"}]);
        v.to_string()
    })
    .unwrap();
    let Some(Decoder::Program(block)) = row.decoder else {
        panic!("a program row")
    };
    assert_eq!(block.files.len(), 1);
    assert_eq!(block.files[0].name, "conf");
    assert_eq!(block.files[0].body, "x");
}

#[test]
fn a_program_file_name_is_a_plain_file_name() {
    for bad in ["", ".", "..", "a/b", "Conf", ".hidden", "sp ace", "conf."] {
        let e = adsb_program(|d| d["files"] = serde_json::json!([{"name": bad, "body": "x"}]))
            .unwrap_err();
        assert_eq!(e.field, "decoder.files[0].name", "{bad:?}: {}", e.error);
    }
}

#[test]
fn program_files_are_checked_at_validation() {
    // `$file.<name>` in arguments names a declared file.
    let e = adsb_program(|d| d["args"] = serde_json::json!(["$file.conf"])).unwrap_err();
    assert_eq!(e.field, "decoder.args[0]", "{}", e.error);
    assert!(e.error.contains("$file.conf"), "{}", e.error);

    // Two files of one name.
    let e = adsb_program(|d| {
        d["files"] =
            serde_json::json!([{"name": "conf", "body": "a"}, {"name": "conf", "body": "b"}])
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.files[1].name", "{}", e.error);

    // A body takes the placeholders arguments take, and no other.
    let e = adsb_program(|d| d["files"] = serde_json::json!([{"name": "conf", "body": "x $nope"}]))
        .unwrap_err();
    assert_eq!(e.field, "decoder.files[0].body", "{}", e.error);
    assert!(e.error.contains("$nope"), "{}", e.error);

    // `$fifo` in a body needs input.via: fifo, and `$fifo` in a body satisfies it.
    let e = adsb_program(|d| d["files"] = serde_json::json!([{"name": "conf", "body": "$fifo"}]))
        .unwrap_err();
    assert_eq!(e.field, "decoder.files[0].body", "{}", e.error);
    adsb_program(|d| {
        d["input"]["via"] = "fifo".into();
        d["args"] = serde_json::json!(["--conf", "$file.conf", "--pcap", "$packet_port"]);
        d["files"] = serde_json::json!([{"name": "conf", "body": "in=$fifo\n"}]);
    })
    .unwrap();
}

/// A program block's `launch`: the name of one of its files, a shell script the node runs
/// in place of the program in the run's own working directory. The block's program stays
/// the program: what is looked up, probed and named in a failure.
#[test]
fn a_program_block_may_launch_through_a_file() {
    let text = {
        let mut v: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
        v["decoder"]["files"] = serde_json::json!([
            {"name": "direwolf.conf", "body": "KISSPORT $port\n"},
            {"name": "launch", "body": "exec \"$$@\"\n"}
        ]);
        v["decoder"]["launch"] = "launch".into();
        v.to_string()
    };
    let row = parse(&text).unwrap();
    let Some(zeta_core::modes::Decoder::Program(block)) = &row.decoder else {
        panic!("a program row");
    };
    assert_eq!(block.launch.as_deref(), Some("launch"));

    // A name the block does not declare is refused, at a row and at a handler's entry
    // alike (there too, at the entry's `launch`).
    let e = adsb_program(|d| {
        d["files"] = serde_json::json!([{"name": "conf", "body": "x"}]);
        d["launch"] = "nope".into();
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.launch", "{}", e.error);

    let text = adsb_handler_file("alt", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        e["files"] = serde_json::json!([{"name": "go", "body": "exec \"$$@\"\n"}]);
        e["launch"] = "go".into();
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(
        alt.state,
        ModeState::Ready,
        "{}",
        alt.reason.clone().unwrap_or_default()
    );
    assert_eq!(
        reg.program_block("adsb_decode", "alt").unwrap().launch,
        Some("go".into())
    );

    let text = adsb_handler_file("alt", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        e["files"] = serde_json::json!([{"name": "go", "body": "exec \"$$@\"\n"}]);
        e["launch"] = "nope".into();
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let file = reg.handler_files().iter().find(|f| f.id == "alt").unwrap();
    assert!(
        file.broken_entries().iter().any(|e| e.contains("launch")),
        "{:?}",
        file.broken_entries()
    );
}

/// The file `launch` names is a script the node runs wholesale, in a shell, so nothing that
/// varies may become text of its own: no placeholder at all in its body, because the
/// program's path and the block's arguments reach it as arguments. Only `$$` passes, as it
/// does anywhere else a `$` is written. Another file of the same block still takes the
/// placeholders a program's arguments take, as its own body always has.
#[test]
fn a_launcher_body_takes_no_placeholder() {
    // A placeholder of any kind in the launcher's body is refused (an unknown one, as
    // any file's body, at the body itself).
    for body in ["exec $center_hz\n", "exec $opt.x\n"] {
        let e = adsb_program(|d| {
            d["options"] = serde_json::json!({"x": {"values": ["a", "b"], "default": "a"}});
            d["files"] = serde_json::json!([{"name": "launch", "body": body}]);
            d["launch"] = "launch".into();
        })
        .unwrap_err();
        assert_eq!(e.field, "decoder.launch", "{body}: {}", e.error);
    }
    let e = adsb_program(|d| {
        d["files"] = serde_json::json!([{"name": "launch", "body": "exec $nope\n"}]);
        d["launch"] = "launch".into();
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.files[0].body", "{}", e.error);

    // `$$` passes, and another file of the same block still takes a known placeholder.
    adsb_program(|d| {
        d["files"] = serde_json::json!([
            {"name": "conf", "body": "in=$rate_hz\n"},
            {"name": "launch", "body": "exec \"$$@\"\n"}
        ]);
        d["launch"] = "launch".into();
    })
    .unwrap();
}

/// `kiss_frames` reads a socket's binary KISS frames, so only `output.via: tcp` takes it: on
/// stdout the row is refused at its `output.parser`.
#[test]
fn a_kiss_frames_parser_needs_a_socket() {
    let e = adsb_program(|d| {
        d["output"]["via"] = "stdout".into();
        d["output"]["port"] = serde_json::Value::Null;
        d["output"]["parser"] = "kiss_frames".into();
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.output.parser", "{}", e.error);
    assert!(e.error.contains("via: tcp"), "{}", e.error);
}

/// `port_max` bounds a block's ports to `1024..=port_max`, below the ephemeral range, so it
/// is at least 1024: a program that needs a port of its own range (direwolf's, 49151) is
/// given one, and `80` is refused, at a row and at a handler's entry alike.
#[test]
fn port_max_is_at_least_1024() {
    adsb_program(|d| d["port_max"] = 49151.into()).unwrap();
    let e = adsb_program(|d| d["port_max"] = 80.into()).unwrap_err();
    assert_eq!(e.field, "decoder.port_max", "{}", e.error);
    assert!(e.error.contains("1024"), "{}", e.error);

    let row: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
    let decoder = &row["decoder"];
    let block = serde_json::json!({
        "args": decoder["args"],
        "input": decoder["input"],
        "output": decoder["output"],
        "port_max": 80
    });
    let text = serde_json::json!({
        "id": "alt",
        "name": "alt",
        "programs": ["onair-rx"],
        "install": {"url": "https://example.org"},
        "modes": {"adsb_decode": block}
    })
    .to_string();
    let reg = with_handler_files(&[("alt.json", &text)]);
    let file = reg.handler_files().iter().find(|f| f.id == "alt").unwrap();
    assert!(
        file.broken_entries().iter().any(|e| e.contains("port_max")),
        "{:?}",
        file.broken_entries()
    );
}

/// A program row's `decoder.finish`: how a program that does not treat the end of its
/// input as the end of its work is asked to finish — a signal sent to its process
/// group, and a grace to exit before it is killed. The signal is `term` or `int`, and
/// `grace_ms` runs from 1000 to 600000.
#[test]
fn a_program_block_may_ask_its_program_to_finish() {
    adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "term", "grace_ms": 20000});
    })
    .unwrap();
    adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "int", "grace_ms": 1000});
    })
    .unwrap();
    // The grace's upper bound, taken.
    adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "int", "grace_ms": 600000});
    })
    .unwrap();

    // The signal is one of the two named.
    let e = adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "hup", "grace_ms": 20000});
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.finish.signal", "{}", e.error);
    assert!(e.error.contains("hup"), "{}", e.error);

    // The grace is bounded, at both ends.
    let e = adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "term", "grace_ms": 999});
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.finish.grace_ms", "{}", e.error);
    assert!(e.error.contains("999"), "{}", e.error);
    let e = adsb_program(|d| {
        d["finish"] = serde_json::json!({"signal": "term", "grace_ms": 600001});
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.finish.grace_ms", "{}", e.error);
    assert!(e.error.contains("600001"), "{}", e.error);

    // The block is read back whole from the row's own program block.
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
    v["decoder"]["finish"] = serde_json::json!({"signal": "int", "grace_ms": 5000});
    let dir = tempfile::tempdir().unwrap();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("adsb_decode.json"), v.to_string()).unwrap();
    let reg = ModeRegistry::load_with(&stages(), Some(&modes), None);
    let block = reg.program_block("adsb_decode", "dump1090").unwrap();
    let finish = block.finish.expect("the finish block");
    assert_eq!((finish.signal.as_str(), finish.grace_ms), ("int", 5000));
}

/// A handler file's entry asks its program to finish the same way: the same block, the
/// same bounds, read back through the entry's program block.
#[test]
fn a_handler_entry_may_ask_its_program_to_finish() {
    let text = adsb_handler_file("fin", |e| {
        e["modes"]["adsb_decode"]["finish"] =
            serde_json::json!({"signal": "term", "grace_ms": 1500});
    });
    let reg = with_handler_files(&[("fin.json", &text)]);
    let fin = reg.handler("adsb_decode", "fin").unwrap();
    assert_eq!(
        fin.state,
        ModeState::Ready,
        "{}",
        fin.reason.clone().unwrap_or_default()
    );
    let block = reg.program_block("adsb_decode", "fin").unwrap();
    let finish = block.finish.expect("the finish block");
    assert_eq!((finish.signal.as_str(), finish.grace_ms), ("term", 1500));

    let text = adsb_handler_file("fin", |e| {
        e["modes"]["adsb_decode"]["finish"] =
            serde_json::json!({"signal": "hup", "grace_ms": 1500});
    });
    let reg = with_handler_files(&[("fin.json", &text)]);
    let file = reg.handler_files().iter().find(|f| f.id == "fin").unwrap();
    assert!(
        file.broken_entries()
            .iter()
            .any(|e| e.contains("finish.signal")),
        "{:?}",
        file.broken_entries()
    );

    let text = adsb_handler_file("fin", |e| {
        e["modes"]["adsb_decode"]["finish"] =
            serde_json::json!({"signal": "term", "grace_ms": 600001});
    });
    let reg = with_handler_files(&[("fin.json", &text)]);
    let file = reg.handler_files().iter().find(|f| f.id == "fin").unwrap();
    assert!(
        file.broken_entries()
            .iter()
            .any(|e| e.contains("finish.grace_ms")),
        "{:?}",
        file.broken_entries()
    );
}

/// A program row's `decoder.artefacts`: the files its program writes under its output
/// directory, which the artefact store keeps. `patterns` names them by glob, `when` says
/// when they are taken, `settle_ms` how long a file must be unchanged for and
/// `max_bytes` how big one may be.
#[test]
fn a_program_block_declares_artefacts() {
    // A block of patterns only: `when` defaults to `settled`, `settle_ms` to 2000 and
    // one file to at most 64 MiB.
    let mut v = embedded_row("adsb_decode");
    v["decoder"]["artefacts"] =
        serde_json::json!({"patterns": ["*.png", "*/MSU-MR/*.png", "a/b/c/*.png"]});
    let row = parse(&v.to_string()).unwrap();
    let Some(Decoder::Program(block)) = row.decoder.as_ref() else {
        panic!("a program row")
    };
    let artefacts = block.artefacts.as_ref().unwrap();
    assert_eq!(
        artefacts.patterns,
        ["*.png", "*/MSU-MR/*.png", "a/b/c/*.png"]
    );
    assert_eq!(artefacts.when, "settled");
    assert_eq!(artefacts.settle_ms, 2000);
    assert_eq!(artefacts.max_bytes, 64 * 1024 * 1024);
    // It round-trips.
    assert_eq!(parse(&v.to_string()).unwrap(), row);
    // A row that declares no artefact block reports no `artefacts` member at all,
    // rather than a null one: `modes show` gains no empty member from it.
    let bare =
        serde_json::to_value(parse(&embedded_row("adsb_decode").to_string()).unwrap()).unwrap();
    assert!(bare["decoder"].get("artefacts").is_none(), "{bare}");
    // A row that declares one reports it, with its defaults filled.
    let reported = serde_json::to_value(&row).unwrap();
    assert_eq!(
        reported["decoder"]["artefacts"],
        serde_json::json!({
            "patterns": ["*.png", "*/MSU-MR/*.png", "a/b/c/*.png"],
            "when": "settled",
            "settle_ms": 2000,
            "max_bytes": 64 * 1024 * 1024,
        }),
        "{reported}",
    );
    // All four keys given.
    adsb_program(|d| {
        d["artefacts"] = serde_json::json!({
            "patterns": ["*/product.cbor"],
            "when": "exit",
            "settle_ms": 2600,
            "max_bytes": 1048576
        });
    })
    .unwrap();
}

/// A restricted row's events are shown to fewer people, so the files its program writes
/// are never stored: an `artefacts` block on such a row is refused.
#[test]
fn a_restricted_row_declares_no_artefacts() {
    let mut v = embedded_row("adsb_decode");
    v["access"] = "restricted".into();
    v["decoder"]["artefacts"] = serde_json::json!({"patterns": ["*.png"]});
    let e = validate(&parse(&v.to_string()).unwrap(), &stages()).unwrap_err();
    assert_eq!(e.field, "decoder.artefacts", "{e}");
    assert!(e.error.contains("restricted"), "{e}");
    // The same row, open, takes the block.
    v["access"] = serde_json::Value::Null;
    validate(&parse(&v.to_string()).unwrap(), &stages()).unwrap();
}

/// A pattern names a file under the output directory: one to four `/`-separated parts,
/// each a glob over one name, so a leading `/`, an empty part, a `.` or `..` part, a
/// `**` and a fifth part are refused.
#[test]
fn an_artefacts_pattern_is_a_path_of_one_to_four_parts() {
    for pattern in [
        "",
        "/a.png",
        "a//b.png",
        "./a.png",
        "../b.png",
        "a/./b.png",
        "a/../b.png",
        "**.png",
        "a/**/b.png",
        "a/b/c/d/e.png",
    ] {
        let e = adsb_program(|d| {
            d["artefacts"] = serde_json::json!({"patterns": [pattern]});
        })
        .unwrap_err();
        assert_eq!(e.field, "decoder.artefacts.patterns[0]", "{pattern:?}: {e}");
    }
    // An empty patterns list names nothing.
    let e = adsb_program(|d| d["artefacts"] = serde_json::json!({"patterns": []})).unwrap_err();
    assert_eq!(e.field, "decoder.artefacts.patterns", "{}", e.error);
}

/// `when` is `settled` (a file is taken once it has stopped changing) or `exit` (the
/// program's clean exit), a file must be given a settle time, and one file may not be
/// of no size.
#[test]
fn artefacts_are_taken_settled_or_at_the_programs_exit() {
    for when in ["settled", "exit"] {
        adsb_program(|d| {
            d["artefacts"] = serde_json::json!({"patterns": ["*.png"], "when": when});
        })
        .unwrap();
    }
    for when in ["never", "run", ""] {
        let e = adsb_program(|d| {
            d["artefacts"] = serde_json::json!({"patterns": ["*.png"], "when": when});
        })
        .unwrap_err();
        assert_eq!(e.field, "decoder.artefacts.when", "{when:?}: {e}");
    }
    for (field, block) in [
        (
            "settle_ms",
            serde_json::json!({"patterns": ["*.png"], "settle_ms": 0}),
        ),
        (
            "max_bytes",
            serde_json::json!({"patterns": ["*.png"], "max_bytes": 0}),
        ),
    ] {
        let e = adsb_program(|d| d["artefacts"] = block).unwrap_err();
        assert_eq!(e.field, format!("decoder.artefacts.{field}"), "{e}");
    }
}

/// A handler file `id` serving `mode` with a JSON-lines entry mapping the row's subject
/// key, `edit` applied to the entry.
fn handler_entry_file(mode: &str, id: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut entry = serde_json::json!({
        "args": ["--rate", "$rate_hz"],
        "input": {"stream": "iq", "format": "cs16", "rate_hz": 12500, "via": "stdin"},
        "output": {
            "via": "stdout",
            "parser": "json_lines",
            "fields": {"address": "/address"}
        }
    });
    edit(&mut entry);
    serde_json::json!({
        "id": id,
        "name": "Alternative",
        "programs": ["zeta-alt-decoder"],
        "install": {"url": "https://example.invalid/alt"},
        "modes": {mode: entry}
    })
    .to_string()
}

/// A handler entry's `artefacts` is checked against its row: an open row's may be
/// declared, a restricted row's may not (the entry is checked against its row, which is
/// where a `decoder: null` row's program is declared).
#[test]
fn a_handler_entry_declares_artefacts_for_open_rows_only() {
    // An open row's handler entry: accepted, on the entry's program block.
    let text = adsb_handler_file("alt", |f| {
        f["modes"]["adsb_decode"]["artefacts"] =
            serde_json::json!({"patterns": ["*.png"], "when": "exit"});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    let block = reg.program_block("adsb_decode", "alt").unwrap();
    assert_eq!(block.artefacts.as_ref().unwrap().when, "exit");

    // A restricted row's entry: refused.
    let text = handler_entry_file("pocsag_decode", "alt", |e| {
        e["artefacts"] = serde_json::json!({"patterns": ["*.png"]});
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("pocsag_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Broken, "{alt:?}");
    assert_eq!(
        alt.reason.as_deref(),
        Some("artefacts: a restricted row stores no artefacts")
    );

    // A row with no decoder of its own: the entry is its program, and a restricted
    // one may not declare artefacts either.
    let dir = tempfile::tempdir().unwrap();
    let mut row = embedded_row("adsb_decode");
    row["access"] = "restricted".into();
    row["decoder"] = serde_json::Value::Null;
    row["test"] = serde_json::Value::Null;
    row["catalogue"] = serde_json::json!([]);
    row["identify"]["quick"] = serde_json::Value::Null;
    row["id"] = "nodec_restricted".into();
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("nodec_restricted.json"), row.to_string()).unwrap();
    let fields: serde_json::Map<String, serde_json::Value> = [
        "icao",
        "msg",
        "callsign",
        "altitude_ft",
        "ground_speed_kt",
        "track_deg",
        "lat",
        "lon",
        "vertical_rate_fpm",
        "on_ground",
        "squawk",
    ]
    .iter()
    .map(|f| (f.to_string(), format!("/{f}").into()))
    .collect();
    let text = handler_entry_file("nodec_restricted", "alt", |e| {
        e["output"]["fields"] = fields.into();
        e["artefacts"] = serde_json::json!({"patterns": ["*.png"]});
    });
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("alt.json"), text).unwrap();
    let reg = ModeRegistry::load_with(&stages(), Some(&modes), Some(&handlers));
    let alt = reg.handler("nodec_restricted", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Broken, "{alt:?}");
    assert_eq!(
        alt.reason.as_deref(),
        Some("artefacts: a restricted row stores no artefacts")
    );
}

/// `handlers/direwolf.json` ships in the node: direwolf is `aprs_decode`'s second handler,
/// fed 22050 Hz audio from `nbfm`, reading its KISS frames from the port its configuration
/// names. Its configuration is one of its files; its rate is given twice, as the file and as
/// the arguments; and its ports are taken below 49151, which direwolf's KISS port needs.
#[test]
fn the_embedded_direwolf_handler_serves_aprs() {
    let reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "direwolf")
        .expect("the embedded direwolf file");
    assert_eq!(file.file, "handlers/direwolf.json");
    assert_eq!(
        file.broken_entries(),
        Vec::<String>::new(),
        "{:?}",
        file.reason
    );
    let block = reg.program_block("aprs_decode", "direwolf").unwrap();
    assert_eq!(block.programs, ["direwolf"]);
    assert_eq!(block.input.rate_hz, 22050);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Tcp);
    assert_eq!(block.output.port.as_deref(), Some("$port"));
    assert_eq!(block.output.parser, zeta_core::modes::Parser::KissFrames);
    assert_eq!(block.port_max, Some(49151));
    assert_eq!(block.files.len(), 1);
    assert_eq!(block.files[0].name, "direwolf.conf");
    // The default KISS port (8001) is turned off before the chosen one is opened, and the
    // AGW port is off: only `$port` listens.
    let body = &block.files[0].body;
    assert!(body.contains("KISSPORT 0\nKISSPORT $port\n"), "{body}");
    assert!(body.contains("AGWPORT 0\n"), "{body}");
    assert!(block.files[0].body.contains("ARATE $rate_hz"));
    assert!(
        block.args.windows(2).any(|w| w == ["-r", "$rate_hz"]),
        "{:?}",
        block.args
    );
}

/// `handlers/multimon.json` ships in the node: multimon-ng is `pocsag_decode`'s second handler,
/// fed 22050 Hz audio from `nbfm`, reading its text lines from stdout through the `multimon`
/// parser. Its arguments name the three POCSAG rates and the alphanumeric form.
#[test]
fn the_embedded_multimon_handler_serves_pocsag() {
    let reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "multimon")
        .expect("the embedded multimon file");
    assert_eq!(file.file, "handlers/multimon.json");
    assert_eq!(
        file.broken_entries(),
        Vec::<String>::new(),
        "{:?}",
        file.reason
    );
    assert_eq!(
        handler_ids(&reg, "pocsag_decode"),
        ["builtin", "multimon", "onair"]
    );
    let block = reg.program_block("pocsag_decode", "multimon").unwrap();
    assert_eq!(block.programs, ["multimon-ng"]);
    assert_eq!(block.input.rate_hz, 22050);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Stdout);
    assert_eq!(block.output.parser, zeta_core::modes::Parser::Multimon);
    // Its version probe runs with its own arguments, and reads the banner multimon-ng
    // prints on stderr at 1.5.0, the least the file takes.
    assert_eq!(
        file.handler.as_ref().unwrap().version,
        Some(zeta_core::modes::VersionProbe {
            args: ["-t", "raw", "-a", "POCSAG1200", "-"]
                .map(String::from)
                .into(),
            pattern: "^multimon-ng (\\d+(?:\\.\\d+)*)".into(),
            min: "1.5.0".into(),
            exit: None,
        })
    );
    assert_eq!(
        block.args,
        [
            "-t",
            "raw",
            "-a",
            "POCSAG512",
            "-a",
            "POCSAG1200",
            "-a",
            "POCSAG2400",
            "-q",
            "-"
        ]
    );
}

/// `$$` is a literal `$` in arguments and bodies. `$HOME`, `${x}` and a bare `$` are still
/// refused. A name stops before a full stop that follows it, so `$file.conf.` is the file
/// and a dot, and an undeclared `$file.nope.` is reported as `$file.nope`.
#[test]
fn a_dollar_is_written_twice_and_a_file_name_stops_before_a_dot() {
    adsb_program(|d| {
        d["args"] = serde_json::json!(["--lit", "$$HOME", "--pcap", "$packet_port"]);
        d["files"] = serde_json::json!([{"name": "conf", "body": "cost $$5 $$port"}]);
    })
    .unwrap();
    for body in ["$HOME", "${x}", "end $"] {
        let e = adsb_program(|d| d["files"] = serde_json::json!([{"name": "conf", "body": body}]))
            .unwrap_err();
        assert_eq!(e.field, "decoder.files[0].body", "{body}: {}", e.error);
    }
    adsb_program(|d| {
        d["args"] = serde_json::json!(["--conf", "$file.conf", "--pcap", "$packet_port"]);
        d["files"] = serde_json::json!([{"name": "conf", "body": "see $file.conf."}]);
    })
    .unwrap();
    let e = adsb_program(|d| {
        d["args"] = serde_json::json!(["$file.nope.", "--pcap", "$packet_port"]);
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.args[0]", "{}", e.error);
    assert!(e.error.contains("placeholder $file.nope ("), "{}", e.error);
}

/// A name that ends in a dot is refused at validation, and the error says why: a
/// `$file.<name>` placeholder reads that dot as a full stop, so the file could not be named.
#[test]
fn a_file_name_that_ends_in_a_dot_is_refused_and_says_why() {
    let e = adsb_program(|d| d["files"] = serde_json::json!([{"name": "conf.", "body": "x"}]))
        .unwrap_err();
    assert_eq!(e.field, "decoder.files[0].name");
    assert!(e.error.contains("ends in a dot"), "{}", e.error);
    assert!(e.error.contains("full stop"), "{}", e.error);
}

#[test]
fn a_handler_entry_takes_files_and_checks_them() {
    let text = adsb_handler_file("alt", |f| {
        let args = f["modes"]["adsb_decode"]["args"].as_array_mut().unwrap();
        args.extend(["--conf".into(), "$file.alt.conf".into()]);
        f["modes"]["adsb_decode"]["files"] =
            serde_json::json!([{"name": "alt.conf", "body": "port=$port\n"}]);
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    let block = reg.program_block("adsb_decode", "alt").unwrap();
    assert_eq!(block.files.len(), 1);
    assert_eq!(block.files[0].name, "alt.conf");

    let text = adsb_handler_file("alt", |f| {
        let args = f["modes"]["adsb_decode"]["args"].as_array_mut().unwrap();
        args.extend(["--conf".into(), "$file.alt.conf".into()]);
        f["modes"]["adsb_decode"]["files"] =
            serde_json::json!([{"name": "alt.conf", "body": "$nope"}]);
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    assert_eq!(
        reg.handler("adsb_decode", "alt").unwrap().state,
        ModeState::Broken
    );
}

/// `handlers/acarsdec.json` ships in the node: acarsdec (the f00b4r0 fork) is
/// `acars_decode`'s second handler. It is fed the channel's audio from `am` as `s16` at
/// 48 kHz on stdin (`-m 4`: four times its 12 kHz base rate) and prints one JSON object a
/// message on stdout, read by `json_lines`. `-A` keeps aircraft messages only, which is
/// what lets the entry say `downlink` is true of every event; the program prints only
/// blocks whose check passed, so `crc_ok` is constant too. `lat`, `lon` and `alt_ft` are
/// not mapped: the row reads them from the text. `ack` is not mapped: the program writes
/// `false` for none, which the row's string field cannot hold.
#[test]
fn the_embedded_acarsdec_handler_serves_acars() {
    let reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "acarsdec")
        .expect("the embedded acarsdec file");
    assert_eq!(file.file, "handlers/acarsdec.json");
    assert_eq!(
        file.broken_entries(),
        Vec::<String>::new(),
        "{:?}",
        file.reason
    );
    assert_eq!(
        handler_ids(&reg, "acars_decode"),
        ["builtin", "acarsdec", "onair"]
    );
    let block = reg.program_block("acars_decode", "acarsdec").unwrap();
    assert_eq!(block.programs, ["acarsdec"]);
    assert_eq!(block.input.rate_hz, 48_000);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Stdout);
    assert_eq!(block.output.parser, zeta_core::modes::Parser::JsonLines);
    assert_eq!(
        block.args,
        [
            "-A",
            "-m",
            "4",
            "--sndfile",
            "file=/dev/stdin,subtype=2,endian=little",
            "--output",
            "json:file"
        ]
    );
    let fields = block.output.fields.as_ref().unwrap();
    let mapped: Vec<&str> = fields.keys().map(String::as_str).collect();
    assert_eq!(
        mapped,
        [
            "block_id", "flight", "label", "mode", "msg_no", "reg", "text"
        ]
    );
    assert_eq!(
        reg.handler_consts("acars_decode", "acarsdec"),
        std::collections::BTreeMap::from([
            ("crc_ok".to_string(), serde_json::json!(true)),
            ("downlink".to_string(), serde_json::json!(true)),
        ])
    );
    // The fork has no way to print its version and end 0 before 4.7: `-h` prints its
    // banner, then its usage, and ends 1, from 4.3 to 4.7 alike.
    assert_eq!(
        file.handler.as_ref().unwrap().version,
        Some(zeta_core::modes::VersionProbe {
            args: vec!["-h".into()],
            pattern: "(?m)^Acarsdec v?(\\d+(?:\\.\\d+)*)\\S* Copyright [^\\n]*Thibaut VARENE"
                .into(),
            min: "4.3".into(),
            exit: Some(1),
        })
    );
}

/// The shipped `acarsdec.json`'s version block admits the f00b4r0 fork only, by the
/// banner its `-h` prints before its usage (exit 1): the packaged 4.4.1 build, which
/// reports 4.3.1, is ready. The original lineage's banner names no second author and is
/// refused, as is a fork older than the floor.
#[test]
fn the_acarsdec_version_block_admits_the_fork_only() {
    let text = include_str!("../../../handlers/acarsdec.json");
    let file: serde_json::Value = serde_json::from_str(text).unwrap();
    let version = file["version"].clone();
    let dir = tempfile::tempdir().unwrap();
    let banner = |line: &str| format!("echo '{line}' >&2; echo 'Usage: acarsdec' >&2; exit 1");
    let fork = "Acarsdec 4.3.1-1-21-gdfd62e2 Copyright (c) 2007-2022,2025 Thierry Leconte, \
                (c) 2024-2025 Thibaut VARENE";
    let program = stand_in(dir.path(), "acarsdec", &banner(fork));
    let (reg, _) = probed_alt(&program, Some(version.clone()));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.version.as_deref(), Some("4.3.1"));
    // A build from a tagged checkout names its version as `git describe` does, with a `v`.
    let tagged = "Acarsdec v4.4.1 Copyright (c) 2007-2022,2025 Thierry Leconte, \
                  (c) 2024-2025 Thibaut VARENE";
    let program = stand_in(dir.path(), "acarsdec", &banner(tagged));
    let (reg, _) = probed_alt(&program, Some(version.clone()));
    let alt = reg.handler("adsb_decode", "alt").unwrap();
    assert_eq!(alt.state, ModeState::Ready, "{alt:?}");
    assert_eq!(alt.version.as_deref(), Some("4.4.1"));
    for (line, what) in [
        (
            "Acarsdec v3.7 Copyright (c) 2022 Thierry Leconte",
            "nothing it printed matched",
        ),
        (
            "Acarsdec 4.3.1 Copyright (c) 2022 Thierry Leconte",
            "nothing it printed matched",
        ),
        (
            "Acarsdec 4.2 Copyright (c) 2022 Thierry Leconte, (c) 2024 Thibaut VARENE",
            "4.2 is older than 4.3",
        ),
        (
            "Acarsdec v4.2 Copyright (c) 2022 Thierry Leconte, (c) 2024 Thibaut VARENE",
            "4.2 is older than 4.3",
        ),
    ] {
        let program = stand_in(dir.path(), "acarsdec", &banner(line));
        let (reg, _) = probed_alt(&program, Some(version.clone()));
        let alt = reg.handler("adsb_decode", "alt").unwrap();
        assert_eq!(alt.state, ModeState::Unavailable, "{line}");
        assert!(alt.reason.as_deref().unwrap().contains(what), "{alt:?}");
    }
}

/// `handlers/ais_catcher.json` ships in the node: AIS-catcher is `ais_decode`'s second
/// handler. It is fed the job's one channel as `cf32` at 48 kHz on stdin and run with
/// `-c X`, its mode for one channel at the input's centre, so the row's 25 kHz band needs
/// no second channel. It prints one JSON object a message (`-o 5`, its full decoded form),
/// read by `json_lines`: AIS-catcher joins the sentences of a long message itself, so a
/// two-sentence static report is one event with its destination, where the one-sentence
/// `nmea` parser would give half a report and a blank event. The channel letter is asked
/// blank (`?`): the program cannot know which channel the job is on, and its JSON repeats
/// the `?`, so the entry maps no `channel`.
#[test]
fn the_embedded_ais_catcher_handler_serves_ais() {
    let reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "ais_catcher")
        .expect("the embedded ais_catcher file");
    assert_eq!(file.file, "handlers/ais_catcher.json");
    assert_eq!(
        file.broken_entries(),
        Vec::<String>::new(),
        "{:?}",
        file.reason
    );
    assert_eq!(
        handler_ids(&reg, "ais_decode"),
        ["builtin", "ais_catcher", "onair"]
    );
    let block = reg.program_block("ais_decode", "ais_catcher").unwrap();
    assert_eq!(block.programs, ["AIS-catcher"]);
    assert_eq!(block.input.rate_hz, 48_000);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::Cf32);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Stdout);
    assert_eq!(block.output.parser, zeta_core::modes::Parser::JsonLines);
    assert!(block.demod.is_none());
    assert!(
        !block
            .output
            .fields
            .as_ref()
            .unwrap()
            .contains_key("channel"),
        "the program cannot know the job's channel"
    );
    let fields = block.output.fields.as_ref().unwrap();
    for f in [
        "mmsi",
        "msg_type",
        "nmea",
        "name",
        "callsign",
        "destination",
    ] {
        assert!(fields.contains_key(f), "{f}");
    }
    // Its banner, on stderr for `-h`, reads `AIS-catcher (build <date>) v0.71-0-g<commit>`.
    assert_eq!(
        file.handler.as_ref().unwrap().version,
        Some(zeta_core::modes::VersionProbe {
            args: vec!["-h".into()],
            pattern: "AIS-catcher \\(build [^)]*\\) v(\\d+(?:\\.\\d+)*)".into(),
            min: "0.71".into(),
            exit: None,
        })
    );
    assert_eq!(
        block.args,
        [
            "-c", "X", "?", "-r", "CF32", ".", "-s", "$rate_hz", "-o", "5"
        ]
    );
}

/// `handlers/intercept.json` ships in the node: intercept-rx, the wrapper around
/// iNTERCEPT's decoders, is the only handler of the DSC and Morse rows (plan 56). Its
/// entries hold their own demodulators, NBFM at the deviation of VHF channel 70 for
/// DSC and upper-sideband SSB for Morse, each feeding the program `s16` audio on stdin
/// at the rate its mode reads, `--rate` naming it. It prints one JSON object a call or
/// a run of text on stdout, read by `json_lines`.
#[test]
fn the_embedded_intercept_handler_serves_dsc_and_morse() {
    let reg = ModeRegistry::load(&stages(), None);
    let file = reg
        .handler_files()
        .iter()
        .find(|f| f.id == "intercept")
        .expect("the embedded intercept file");
    assert_eq!(file.file, "handlers/intercept.json");
    assert_eq!(
        file.broken_entries(),
        Vec::<String>::new(),
        "{:?}",
        file.reason
    );
    for (id, handler) in [("dsc_decode", "intercept"), ("morse_decode", "intercept")] {
        assert_eq!(handler_ids(&reg, id), ["none", handler], "{id}");
    }
    let block = reg.program_block("dsc_decode", "intercept").unwrap();
    assert_eq!(block.programs, ["intercept-rx"]);
    assert_eq!(block.input.stream, zeta_core::modes::InputStream::Audio);
    assert_eq!(block.input.rate_hz, 48_000);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Stdout);
    assert_eq!(block.output.parser, zeta_core::modes::Parser::JsonLines);
    assert_eq!(
        block.demod,
        Some(zeta_core::modes::Demod::Nbfm {
            deviation_hz: 2_500,
            audio_rate_hz: 48_000,
        })
    );
    assert_eq!(block.args, ["--mode", "dsc", "--rate", "$rate_hz"]);
    let fields = block.output.fields.as_ref().unwrap();
    let mut mapped: Vec<&str> = fields.keys().map(String::as_str).collect();
    mapped.sort_unstable();
    assert_eq!(
        mapped,
        [
            "category",
            "dest_mmsi",
            "eos_text",
            "format_text",
            "lat",
            "lon",
            "nature_text",
            "source_mmsi",
            "time_utc",
        ]
    );
    assert_eq!(
        reg.handler_consts("dsc_decode", "intercept"),
        std::collections::BTreeMap::new()
    );
    assert_eq!(reg.handler_extra("dsc_decode", "intercept").len(), 3);

    let block = reg.program_block("morse_decode", "intercept").unwrap();
    assert_eq!(block.programs, ["intercept-rx"]);
    assert_eq!(block.input.stream, zeta_core::modes::InputStream::Audio);
    assert_eq!(block.input.rate_hz, 22_050);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(block.output.via, zeta_core::modes::OutputVia::Stdout);
    assert_eq!(block.output.parser, zeta_core::modes::Parser::JsonLines);
    assert_eq!(
        block.demod,
        Some(zeta_core::modes::Demod::Ssb {
            sideband: zeta_core::ops::Sideband::Usb,
            audio_rate_hz: 22_050,
            audio_bandwidth_hz: 3_000,
        })
    );
    assert_eq!(block.args, ["--mode", "morse", "--rate", "$rate_hz"]);
    let fields = block.output.fields.as_ref().unwrap();
    let mut mapped: Vec<&str> = fields.keys().map(String::as_str).collect();
    mapped.sort_unstable();
    assert_eq!(mapped, ["text", "tone_hz", "wpm"]);
    assert_eq!(reg.handler_extra("morse_decode", "intercept").len(), 1);
    // The wrapper answers `--version` with `intercept-rx 0.2.3` on stdout, exiting 0.
    assert_eq!(
        file.handler.as_ref().unwrap().version,
        Some(zeta_core::modes::VersionProbe {
            args: vec!["--version".into()],
            pattern: "^intercept-rx (\\d+(?:\\.\\d+)*)".into(),
            min: "0.2.3".into(),
            exit: None,
        })
    );
}

/// The embedded `intercept` handler serves the SSTV and WeFax rows too (plan 56,
/// task 21c). Both SSTV rows share one protocol and one event schema, so their
/// entries differ only in demodulator: `ssb` at 48 kHz for the SSB row, `nbfm` at
/// 48 kHz for the NBFM one. WeFax's entry takes the row's `ioc` and `lpm` options
/// as arguments and maps the shape its program echoes back, and each row stores its
/// program's picture (`artefacts`) as a `*.png`.
#[test]
fn the_embedded_intercept_handler_serves_sstv_and_wefax() {
    let reg = ModeRegistry::load(&stages(), None);
    for (id, handler) in [
        ("sstv_decode", "intercept"),
        ("sstv_fm_decode", "intercept"),
        ("wefax_decode", "intercept"),
    ] {
        assert_eq!(handler_ids(&reg, id), ["none", handler], "{id}");
    }

    // The SSB row: USB demodulated to 48 kHz audio, the picture taken as PNG.
    let block = reg.program_block("sstv_decode", "intercept").unwrap();
    assert_eq!(block.programs, ["intercept-rx"]);
    assert_eq!(block.input.stream, zeta_core::modes::InputStream::Audio);
    assert_eq!(block.input.rate_hz, 48_000);
    assert_eq!(block.input.format, zeta_core::modes::SampleFormat::S16);
    assert_eq!(
        block.demod,
        Some(zeta_core::modes::Demod::Ssb {
            sideband: zeta_core::ops::Sideband::Usb,
            audio_rate_hz: 48_000,
            audio_bandwidth_hz: 3_000,
        })
    );
    assert_eq!(
        block.args,
        [
            "--mode",
            "sstv",
            "--rate",
            "$rate_hz",
            "--out-dir",
            "$out_dir"
        ]
    );
    let artefacts = block.artefacts.clone().unwrap();
    assert_eq!(artefacts.patterns, ["*.png"]);
    assert_eq!(artefacts.when, "settled");
    assert!(block.options.is_empty());
    let fields = block.output.fields.as_ref().unwrap();
    let mut mapped: Vec<&str> = fields.keys().map(String::as_str).collect();
    mapped.sort_unstable();
    assert_eq!(mapped, ["bytes", "file", "height", "mode", "width"]);

    // The FM row: the same program and picture, the channel demodulated as NBFM.
    let block = reg.program_block("sstv_fm_decode", "intercept").unwrap();
    assert_eq!(block.programs, ["intercept-rx"]);
    assert_eq!(block.input.stream, zeta_core::modes::InputStream::Audio);
    assert_eq!(block.input.rate_hz, 48_000);
    assert_eq!(
        block.demod,
        Some(zeta_core::modes::Demod::Nbfm {
            deviation_hz: 2_300,
            audio_rate_hz: 48_000,
        })
    );
    assert_eq!(
        block.args,
        [
            "--mode",
            "sstv",
            "--rate",
            "$rate_hz",
            "--out-dir",
            "$out_dir"
        ]
    );
    let artefacts = block.artefacts.clone().unwrap();
    assert_eq!(artefacts.patterns, ["*.png"]);
    assert!(block.options.is_empty());

    // The WeFax row: USB at 22.05 kHz, `--ioc` and `--lpm` set by row options.
    let block = reg.program_block("wefax_decode", "intercept").unwrap();
    assert_eq!(block.programs, ["intercept-rx"]);
    assert_eq!(block.input.rate_hz, 22_050);
    assert_eq!(
        block.demod,
        Some(zeta_core::modes::Demod::Ssb {
            sideband: zeta_core::ops::Sideband::Usb,
            audio_rate_hz: 22_050,
            audio_bandwidth_hz: 3_000,
        })
    );
    assert_eq!(
        block.args,
        [
            "--mode",
            "wefax",
            "--rate",
            "$rate_hz",
            "--out-dir",
            "$out_dir",
            "--ioc",
            "$opt.ioc",
            "--lpm",
            "$opt.lpm",
        ]
    );
    assert!(
        reg.handler_consts("wefax_decode", "intercept").is_empty(),
        "the page's shape is the line's, not a fixed pair"
    );
    let fields = block.output.fields.as_ref().unwrap();
    let mut mapped: Vec<&str> = fields.keys().map(String::as_str).collect();
    mapped.sort_unstable();
    assert_eq!(mapped, ["bytes", "file", "height", "ioc", "lpm", "width"]);
    for (name, default, values) in [
        ("ioc", "576", vec!["576".to_string(), "288".to_string()]),
        ("lpm", "120", vec!["120".to_string(), "60".to_string()]),
    ] {
        let opt = block.options.get(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(opt.default, serde_json::json!(default), "{name}");
        assert_eq!(opt.values, Some(values), "{name}");
        assert_eq!(opt.min, None, "{name}");
        assert_eq!(opt.max, None, "{name}");
    }
    let artefacts = block.artefacts.clone().unwrap();
    assert_eq!(artefacts.patterns, ["*.png"]);

    // One version floor for the whole file: each entry demands 0.2.3, the
    // version whose WeFax monitor keeps listening after a page.
    for mode in ["sstv_decode", "sstv_fm_decode", "wefax_decode"] {
        let b = reg.program_block(mode, "intercept").unwrap();
        assert_eq!(
            b.version,
            Some(zeta_core::modes::VersionProbe {
                args: vec!["--version".into()],
                pattern: "^intercept-rx (\\d+(?:\\.\\d+)*)".into(),
                min: "0.2.3".into(),
                exit: None,
            }),
            "{mode}"
        );
    }
}

/// The SSTV and WeFax rows' notes tell the operator where to put the job's centre
/// with the default handler entries: the SSB rows' on the suppressed carrier (a
/// signal there reads as its own audio frequency), the FM row's channel centred
/// on the carrier, so the demodulator reads the audio the fixtures placed about
/// the capture centre.
#[test]
fn the_sstv_and_wefax_rows_notes_name_the_jobs_centre() {
    let reg = ModeRegistry::load(&stages(), None);
    for id in ["sstv_decode", "wefax_decode"] {
        let notes = reg.get(id).expect("{id}: the row").row.notes.as_deref();
        let notes = notes.unwrap();
        assert!(notes.contains("on the suppressed carrier"), "{id}: {notes}");
    }
    let notes = reg
        .get("sstv_fm_decode")
        .expect("the row")
        .row
        .notes
        .as_deref();
    let notes = notes.unwrap();
    assert!(notes.contains("centred on the carrier"), "{notes}");
}

/// The Morse row's notes tell the operator where to put the job's centre with the
/// default USB handler entry: about 700 Hz below the carrier, the beat note the
/// decoder reads, as the row's own fixture places its centre. A job centred on the
/// carrier itself puts the keyed tone at DC, and the decode is garbled.
#[test]
fn the_morse_rows_notes_name_the_jobs_offset_from_the_carrier() {
    let row = parse(include_str!("../../../modes/morse_decode.json")).unwrap();
    let notes = row.notes.as_deref().unwrap();
    assert!(notes.contains("700 Hz below the carrier"), "{notes}");
}

/// The option check example (`docs/examples/option-check/`) is a valid modes
/// directory: its row, started as its README says, checks a job start's `options` on
/// a live node with nothing of the plan's later phases present. Its program is the
/// script beside it, committed executable with a `python3` shebang.
#[test]
fn the_option_check_example_dir_validates() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/option-check");
    let reg = ModeRegistry::load(&stages(), Some(&dir));
    let m = reg.get("option_check").expect("the option check example");
    assert_ne!(m.state, ModeState::Broken, "{:?}", m.reason);
    assert!(m.has_decoder(), "{:?}", m.reason);
    let Decoder::Program(block) = m.row.decoder.as_ref().expect("a program row") else {
        panic!("a program row")
    };
    assert_eq!(block.programs, ["option-check.py"]);
    let mark = block.options.get("mark").expect("the mark option");
    assert_eq!(mark.default, serde_json::json!("a"));
    assert_eq!(
        mark.values,
        Some(vec!["a".to_string(), "b".to_string(), "c".to_string()])
    );
    // The script is committed executable, with a `python3` shebang.
    let script = dir.join("option-check.py");
    let text = std::fs::read_to_string(&script).unwrap();
    assert!(text.starts_with("#!/usr/bin/env python3\n"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&script).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "the script carries a execute bit");
    }
    // The finish check row (plan 56, task 25b) is a valid row of the same directory:
    // asked to finish by `term` within its 5 s grace, its program the script beside it.
    let fin = reg.get("finish_check").expect("the finish check example");
    assert_ne!(fin.state, ModeState::Broken, "{:?}", fin.reason);
    let Decoder::Program(fin_block) = fin.row.decoder.as_ref().expect("a program row") else {
        panic!("a program row")
    };
    assert_eq!(fin_block.programs, ["finish-check.py"]);
    let finish = fin_block.finish.as_ref().expect("the finish block");
    assert_eq!(
        (finish.signal.as_str(), finish.grace_ms),
        ("term", 5000),
        "{:?}",
        fin_block.finish
    );
    let script = dir.join("finish-check.py");
    let text = std::fs::read_to_string(&script).unwrap();
    assert!(text.starts_with("#!/usr/bin/env python3\n"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&script).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "the finish script carries a execute bit");
    }
}
/// A program block declares the options a `job start` may set (plan 56, task 6): a
/// closed list of strings (`values`, its `default` one of them, each value a plain
/// word), or a number range (`min`..=`max`, its `default` within). An argument or a
/// file body names one as `$opt.<name>`.
#[test]
fn a_program_block_declares_options_of_both_forms() {
    adsb_program(|d| {
        d["options"] = serde_json::json!({
            "gain": {"default": "mid", "values": ["low", "mid", "high"]},
            "capture_s": {"default": 30, "min": 1, "max": 600}
        });
        d["args"] = serde_json::json!([
            "--gain",
            "$opt.gain",
            "--for",
            "$opt.capture_s",
            "--pcap",
            "$packet_port"
        ]);
    })
    .unwrap();
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/adsb_decode.json")).unwrap();
    v["decoder"]["options"] = serde_json::json!({
        "gain": {"default": "mid", "values": ["low", "mid", "high"]},
        "capture_s": {"default": 30, "min": 1, "max": 600}
    });
    let row = parse(&v.to_string()).unwrap();
    let Some(Decoder::Program(block)) = row.decoder else {
        panic!("a program row")
    };
    assert_eq!(block.options.len(), 2);
    assert_eq!(
        block.options["gain"],
        zeta_core::modes::ProgramOption {
            default: serde_json::json!("mid"),
            values: Some(vec!["low".into(), "mid".into(), "high".into()]),
            min: None,
            max: None,
        }
    );
    assert_eq!(block.options["capture_s"].default, serde_json::json!(30));
    assert_eq!(
        (
            block.options["capture_s"].min,
            block.options["capture_s"].max
        ),
        (Some(1.0), Some(600.0))
    );
}

/// A default outside its own values, or outside its range, is refused at validation.
#[test]
fn an_option_default_outside_what_it_may_take_is_refused() {
    for (option, how) in [
        (
            serde_json::json!({"default": "huge", "values": ["low", "mid", "high"]}),
            "its own values",
        ),
        (
            serde_json::json!({"default": 0, "min": 1, "max": 600}),
            "1..=600",
        ),
        (
            serde_json::json!({"default": 601, "min": 1, "max": 600}),
            "1..=600",
        ),
    ] {
        let e = adsb_program(|d| d["options"] = serde_json::json!({"gain": option})).unwrap_err();
        assert_eq!(e.field, "decoder.options.gain", "{}", e.error);
        assert!(e.error.contains(how), "{}", e.error);
    }
}

/// An option is one form or the other: a list that also gives a range, or neither, is
/// refused, as is an empty list.
#[test]
fn an_option_is_a_list_or_a_range_not_both_or_neither() {
    for option in [
        serde_json::json!({"default": "mid", "values": ["mid"], "min": 1, "max": 2}),
        serde_json::json!({"default": "mid", "min": 1, "max": 2}),
        serde_json::json!({"default": "mid", "values": []}),
        serde_json::json!({"default": "mid", "values": ["mid"], "max": 2}),
        serde_json::json!({"default": 1, "values": ["mid"]}),
    ] {
        let e = adsb_program(|d| d["options"] = serde_json::json!({"gain": option})).unwrap_err();
        assert_eq!(e.field, "decoder.options.gain", "{option}: {}", e.error);
    }
    // A list's default is a string, a range's a number.
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": 3, "values": ["low", "mid"]}})
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.options.gain", "{}", e.error);
}

/// An option name is `^[a-z][a-z0-9_]*$`, and a string value is limited to plain
/// word characters: no free text reaches an argument or a file.
#[test]
fn an_option_name_and_its_string_values_are_checked() {
    for name in ["Gain", "gain-db", "2gain", "sp ace", ""] {
        let e = adsb_program(|d| {
            d["options"] = serde_json::json!({name: {"default": "mid", "values": ["mid"]}})
        })
        .unwrap_err();
        assert_eq!(e.field, "decoder.options", "{name:?}: {}", e.error);
        assert!(e.error.contains(name) || name.is_empty(), "{}", e.error);
    }
    for value in [
        "plain words",
        "semi;colon",
        "back\\slash",
        "quo'te",
        "new\nline",
    ] {
        let e = adsb_program(|d| {
            d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["low", value]}})
        })
        .unwrap_err();
        assert_eq!(
            e.field, "decoder.options.gain.values[1]",
            "{value:?}: {}",
            e.error
        );
    }
}

/// An option's range may span negative numbers: its default is read as a whole
/// number over them, not an unsigned one.
#[test]
fn an_option_range_may_span_negative_numbers() {
    adsb_program(|d| {
        d["options"] = serde_json::json!({"balance": {"default": -2, "min": -5, "max": 0}});
    })
    .unwrap();
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({"balance": {"default": -5.5, "min": -5, "max": 0}});
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.options.balance", "{}", e.error);
    assert!(e.error.contains("-5.5"), "{}", e.error);
}

/// An option's `values` list holds each value once.
#[test]
fn an_option_values_list_holds_no_repeated_entry() {
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({
            "gain": {"default": "low", "values": ["low", "mid", "low"]}
        });
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.options.gain.values[2]", "{}", e.error);
    assert!(e.error.contains("repeats"), "{}", e.error);
    // The values of one entry are unique, not across options.
    adsb_program(|d| {
        d["options"] = serde_json::json!({
            "gain": {"default": "low", "values": ["low", "mid"]},
            "limit": {"default": "mid", "values": ["mid", "high"]}
        });
    })
    .unwrap();
}

/// A `$opt.<name>` belongs in an argument or a file body only: anywhere else in a
/// program block (the version probe's arguments, a program's name) it is never
/// substituted, so it is refused at validation, naming where it stands.
#[test]
fn a_dollar_opt_outside_an_argument_or_a_file_body_is_refused() {
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
        d["version"] =
            serde_json::json!({"args": ["-V", "$opt.gain"], "match": "^v(\\d+)", "min": "0.4.0"});
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.version.args[1]", "{}", e.error);
    assert!(e.error.contains("$opt.gain"), "{}", e.error);
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
        d["programs"] = serde_json::json!(["$opt.gain"]);
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.programs[0]", "{}", e.error);
    assert!(e.error.contains("$opt.gain"), "{}", e.error);
    // The run arguments and the file bodies keep taking them.
    adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
        let mut args = d["args"].as_array_mut().unwrap().clone();
        args.push("--gain".into());
        args.push("$opt.gain".into());
        d["args"] = serde_json::Value::Array(args);
        d["files"] =
            serde_json::json!([{"name": "conf", "body": "gain $opt.gain\n$packet_port\n"}]);
    })
    .unwrap();
}

/// A `$opt.<name>` in an argument or a file body names a declared option; one that is
/// not declared is refused as an unknown placeholder.
#[test]
fn a_dollar_opt_names_a_declared_option() {
    let e = adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
        d["args"] = serde_json::json!(["--gain", "$opt.gain", "--nope", "$opt.nope"]);
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.args[3]", "{}", e.error);
    assert!(e.error.contains("$opt.nope"), "{}", e.error);
    let e = adsb_program(|d| {
        d["files"] = serde_json::json!([{"name": "conf", "body": "gain $opt.gain\n"}]);
    })
    .unwrap_err();
    assert_eq!(e.field, "decoder.files[0].body", "{}", e.error);
    assert!(e.error.contains("$opt.gain"), "{}", e.error);
    // With the option declared the body takes it.
    adsb_program(|d| {
        d["options"] = serde_json::json!({"gain": {"default": "mid", "values": ["mid"]}});
        d["files"] = serde_json::json!([{"name": "conf", "body": "gain $opt.gain\n"}]);
    })
    .unwrap();
}

/// `modes_show` lists each handler's options: the row's own program block's (`builtin`),
/// and each handler file entry's, as `ModeHandlerInfo.options`.
#[tokio::test]
async fn modes_show_lists_each_handlers_options() {
    let dir = tempfile::tempdir().unwrap();
    // The row's own decoder declares a list option; alt's entry a range one.
    let modes = events_only_adsb(dir.path());
    let row_path = modes.join("adsb_decode.json");
    let mut row: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&row_path).unwrap()).unwrap();
    row["decoder"]["options"] = serde_json::json!({
        "gain": {"default": "mid", "values": ["low", "mid", "high"]}
    });
    row["decoder"]["args"] = serde_json::json!(["--gain", "$opt.gain"]);
    std::fs::write(&row_path, row.to_string()).unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    let alt = adsb_handler_file("alt", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        e["options"] = serde_json::json!({"capture_s": {"default": 30, "min": 1, "max": 600}});
        e["args"] = serde_json::json!(["--for", "$opt.capture_s"]);
        with_pcap_port(e);
    });
    std::fs::write(handlers.join("alt.json"), alt).unwrap();
    let node = Node::open(
        NodeConfig {
            handlers_dir: Some(handlers),
            modes_dir: Some(modes.clone()),
            ..cfg(dir.path(), &modes)
        },
        stages(),
        vec![],
    )
    .await
    .unwrap();
    let s = shown(&node, "adsb_decode").await;
    let own = s.handlers.iter().find(|h| h.id == "dump1090").expect("own");
    assert_eq!(
        own.options,
        [(
            "gain".to_string(),
            ProgramOption {
                default: serde_json::json!("mid"),
                values: Some(vec!["low".into(), "mid".into(), "high".into()]),
                min: None,
                max: None,
            }
        )]
        .into()
    );
    let alt = s.handlers.iter().find(|h| h.id == "alt").expect("alt");
    assert_eq!(
        alt.options,
        [(
            "capture_s".to_string(),
            ProgramOption {
                default: serde_json::json!(30),
                values: None,
                min: Some(1.0),
                max: Some(600.0),
            }
        )]
        .into()
    );
}

/// Plan 56, task 8b: `modes_show` says, per handler, whether it takes a sideband and
/// its default: the row's own `ssb` demodulator takes one, defaulting to `usb`, and
/// the `nbfm` handler file's demodulator takes none.
#[tokio::test]
async fn modes_show_says_per_handler_whether_it_takes_a_sideband() {
    let dir = tempfile::tempdir().unwrap();
    let (cfg, _modes, _handlers) = hf::sideband_cfg(dir.path());
    let node = Node::open(cfg, hf::stages(None), vec![]).await.unwrap();
    let s = shown(&node, hf::SB_MODE).await;
    let own = s
        .handlers
        .iter()
        .find(|h| h.id == hf::SB_OWN)
        .expect("the own handler listed");
    assert_eq!(own.sideband, Some(Sideband::Usb));
    let nbfm = s
        .handlers
        .iter()
        .find(|h| h.id == hf::NBFM)
        .expect("the nbfm handler listed");
    assert_eq!(nbfm.sideband, None);

    // `modes_list`'s narrowed handler rows say the same.
    let info = listed_one(&node, hf::SB_MODE).await;
    let own = info
        .handlers
        .iter()
        .find(|h| h.id == hf::SB_OWN)
        .expect("the own handler listed");
    assert_eq!(own.sideband, Some(Sideband::Usb));
}
/// The `device` values (`ism_decode`'s subject key) of the row's first two events, as the
/// sorted distinct set: one value per subject. The row runs hermetically, rtl_433 replaced
/// by zeta-ext's `fake_lines`, which writes `lines`, the recorded lines of two events.
async fn ism_devices(lines: &str) -> Vec<String> {
    use std::time::Duration;
    use zeta_core::ops::OpResult;
    use zeta_core::port::Port;
    use zeta_core::stream::Payload;
    use zeta_core::types::{SourceId, StreamKind};
    use zeta_source_file::{FileOpts, FileSource, fixtures};

    let dir = tempfile::tempdir().unwrap();
    let mut row: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/ism_decode.json")).unwrap();
    row["decoder"]["programs"] = serde_json::json!([Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zeta-ext/tests/fake_lines")
        .display()
        .to_string()]);
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("ism_decode.json"), row.to_string()).unwrap();

    // The tone fixture relabelled at the row's first centre, so the job's centre is one
    // the row covers (`write_tone` keeps an existing meta).
    std::fs::write(
        dir.path().join("tone.sigmf-meta"),
        r#"{"global":{"core:datatype":"cf32_le","core:sample_rate":48000,"core:version":"1.0.0"},
"captures":[{"core:sample_start":0,"core:frequency":433920000}],"annotations":[]}"#,
    )
    .unwrap();
    let meta = fixtures::write_tone(dir.path());
    let src = std::sync::Arc::new(
        FileSource::open(
            SourceId("file0".into()),
            &meta,
            FileOpts {
                realtime: false,
                block_samples: 4800,
                repeat: true,
                tune_range: None,
            },
        )
        .unwrap(),
    );
    let port: std::sync::Arc<dyn Port> = src.clone();
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(std::sync::Arc::new(
        zeta_ext::ExternalDecodeStage::deferred(handle.clone()).with_env([
            ("FAKE_LINES", lines),
            ("FAKE_AFTER_BYTES", "0"),
            ("FAKE_REPEAT_BYTES", "4800"),
        ]),
    ));
    let cfg = NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        state_dir: dir.path().join("state"),
        ring_seconds: 1.0,
        ring_budget_bytes: 64 << 20,
        scan_dwell_ms: 20,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir: Some(modes),
        handlers_dir: None,
    };
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();

    // The row's first centre (433.92 MHz), a band the 48 kHz tone source can serve.
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "ism_decode", "source": "file0",
        "center_hz": 433_920_000, "bandwidth_hz": 48_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": {},
    }))
    .expect("a job_start op");
    let job = match node.apply(op).await {
        Ok(OpResult::Job(job)) => job,
        other => panic!("expected a job, got {other:?}"),
    };

    // The two events, each with its own `device`: the subjects.
    let mut rx = None;
    let mut devices = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while devices.len() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no second event from job {job:?}; got {devices:?}"
        );
        if rx.is_none()
            && let Some(s) =
                node.bus().list().into_iter().find(|s| {
                    s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(&job)
                })
        {
            rx = node.bus().subscribe(&s.id);
        }
        if let Some(rx) = &mut rx {
            while let Ok(f) = rx.try_recv() {
                if let Payload::Event(v) = f.payload
                    && let Some(d) = v["device"].as_str()
                {
                    devices.push(d.to_string());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    devices.sort();
    devices.dedup();
    devices
}

/// Plan 56, task 26: the `ism_decode` row's subject key, a field joined from the device's
/// model and its id or channel (task 23's path). Two recorded-form lines of one model on
/// channels A and B with no id give two subjects: each line's model and channel join into
/// its own `device`, the row's subject key. A key of the model alone would give one subject
/// for both.
#[tokio::test]
async fn ism_decode_keys_two_channels_of_one_model_as_two_subjects() {
    let devices = ism_devices(
        "{\"model\":\"Acurite-Tower\",\"channel\":\"A\"}\n\
         {\"model\":\"Acurite-Tower\",\"channel\":\"B\"}",
    )
    .await;
    assert_eq!(
        devices,
        vec!["Acurite-Tower A".to_string(), "Acurite-Tower B".to_string()],
        "{devices:?}"
    );
}

/// Plan 56, task 26 (a): two different models with one id are two subjects through
/// the shipped `device` key, which joins the model and the id. A key of the id alone
/// would fold two devices of different kinds into one.
#[tokio::test]
async fn ism_decode_keys_two_models_of_one_id_as_two_subjects() {
    let devices = ism_devices(
        "{\"model\":\"Acurite-Tower\",\"id\":42}\n\
         {\"model\":\"Bresser-Thermo\",\"id\":42}",
    )
    .await;
    assert_eq!(
        devices,
        vec![
            "Acurite-Tower 42".to_string(),
            "Bresser-Thermo 42".to_string()
        ],
        "{devices:?}"
    );
}

/// Plan 56, task 26, review: rtl_433's Proove/Nexa/KlikAanKlikUit decoder gives the
/// transmitter's fixed `id` and a per-command `channel`, so one multichannel remote's two
/// presses differ only by channel. They are one device, one subject: the key is the model
/// and the id when the line has an id.
#[tokio::test]
async fn ism_decode_keys_two_channels_of_one_remote_as_one_subject() {
    let devices = ism_devices(
        "{\"model\":\"Proove-Security\",\"id\":42,\"channel\":1}\n\
         {\"model\":\"Proove-Security\",\"id\":42,\"channel\":2}",
    )
    .await;
    assert_eq!(
        devices,
        vec!["Proove-Security 42".to_string()],
        "{devices:?}"
    );
}

/// Plan 56, task 26 (a): the shipped `meters_decode` row through the rtl_tcp bridge, rtlamr
/// replaced by zeta-ext's `fake_rtl_client`, which connects to the job's IQ port, reads
/// some IQ and writes rtlamr's lines (an SCM and an IDM of one made-up meter, an SCM of
/// another). The row's subject key is the meter's id, whatever the message type, so the
/// three events are two subjects; the job's context carries the bridge's rates, the
/// delivered one the row's.
#[tokio::test]
async fn meters_decode_keys_a_meter_by_its_id_across_message_types() {
    use std::time::Duration;
    use zeta_core::ops::OpResult;
    use zeta_core::port::Port;
    use zeta_core::stream::Payload;
    use zeta_core::types::{SourceId, StreamKind};
    use zeta_source_file::{FileOpts, FileSource, fixtures};

    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("lines.json");
    std::fs::write(
        &lines,
        "{\"Type\":\"SCM\",\"Message\":{\"ID\":12345678,\"Type\":7,\"Consumption\":123456}}\n\
         {\"Type\":\"IDM\",\"Message\":{\"ERTType\":7,\"ERTSerialNumber\":12345678,\"LastConsumptionCount\":123457}}\n\
         {\"Type\":\"SCM\",\"Message\":{\"ID\":23456789,\"Type\":12,\"Consumption\":42}}\n",
    )
    .unwrap();
    let mut row: serde_json::Value =
        serde_json::from_str(include_str!("../../../modes/meters_decode.json")).unwrap();
    let rate = row["decoder"]["input"]["rate_hz"].as_u64().unwrap();
    row["decoder"]["programs"] = serde_json::json!([Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zeta-ext/tests/fake_rtl_client")
        .display()
        .to_string()]);
    row["decoder"]["args"] = serde_json::json!([
        "--port",
        "$iq_port",
        "--read",
        "4096",
        "--lines-file",
        lines.display().to_string()
    ]);
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join("meters_decode.json"), row.to_string()).unwrap();

    // The tone fixture relabelled at the row's centre and at 250 kHz, a band over the
    // row's least (`write_tone` keeps an existing meta).
    std::fs::write(
        dir.path().join("tone.sigmf-meta"),
        r#"{"global":{"core:datatype":"cf32_le","core:sample_rate":250000,"core:version":"1.0.0"},
"captures":[{"core:sample_start":0,"core:frequency":912600000}],"annotations":[]}"#,
    )
    .unwrap();
    let meta = fixtures::write_tone(dir.path());
    let src = std::sync::Arc::new(
        FileSource::open(
            SourceId("file0".into()),
            &meta,
            FileOpts {
                realtime: true,
                block_samples: 4800,
                repeat: true,
                tune_range: None,
            },
        )
        .unwrap(),
    );
    let port: std::sync::Arc<dyn Port> = src.clone();
    let handle = zeta_ext::ModesHandle::default();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(std::sync::Arc::new(
        zeta_ext::ExternalDecodeStage::deferred(handle.clone()),
    ));
    let mut cfg = cfg(dir.path(), &modes);
    cfg.state_dir = dir.path().join("state");
    let node = Node::open_with_handle(cfg, stages, vec![port], handle)
        .await
        .unwrap();
    src.start();

    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "job_start", "kind": "meters_decode", "source": "file0",
        "center_hz": 912_600_000, "bandwidth_hz": 250_000,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        "options": {},
    }))
    .expect("a job_start op");
    let job = match node.apply(op).await {
        Ok(OpResult::Job(job)) => job,
        other => panic!("expected a job, got {other:?}"),
    };

    // The three events, each keyed by its meter.
    let mut rx = None;
    let mut meters = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while meters.len() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no third event from job {job:?}; got {meters:?}"
        );
        if rx.is_none()
            && let Some(s) =
                node.bus().list().into_iter().find(|s| {
                    s.kind == StreamKind::Event && s.provenance.job.as_ref() == Some(&job)
                })
        {
            rx = node.bus().subscribe(&s.id);
        }
        if let Some(rx) = &mut rx {
            while let Ok(f) = rx.try_recv() {
                // The fake's own report lines carry no meter.
                if let Payload::Event(v) = f.payload
                    && let Some(m) = v["meter"].as_u64()
                {
                    assert_eq!(v["access"], "restricted", "{v}");
                    meters.push((m, v["type"].as_str().unwrap_or_default().to_string()));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        meters,
        [
            (12_345_678, "SCM".to_string()),
            (12_345_678, "IDM".to_string()),
            (23_456_789, "SCM".to_string())
        ]
    );
    let mut subjects: Vec<u64> = meters.iter().map(|(m, _)| *m).collect();
    subjects.dedup();
    assert_eq!(subjects, [12_345_678, 23_456_789]);

    // The bridge's rates: the band leased, and the row's rate delivered.
    let rates = |node: &Node| {
        node.job_list()
            .into_iter()
            .find(|r| r.id == job)
            .map(|r| r.context["external"]["rtl_tcp"].clone())
            .unwrap_or_default()
    };
    common::until(
        "the job notes the bridge's rates",
        Duration::from_secs(10),
        || !rates(&node).is_null(),
    )
    .await;
    let rates = rates(&node);
    assert_eq!(rates["leased_hz"], 250_000, "{rates}");
    assert_eq!(rates["delivered_hz"], rate, "{rates}");
}

/// Plan 56, task 29: the two SatDump rows — what their programs are given, how their
/// status is read, what they store, and how their runs end. The values are the ones
/// Step 1 measured: cf32 is the widest baseband type, 160 kHz holds both Meteor
/// pipelines (the 72k needs 144 kHz), 60 kHz is above APT's 50 kHz floor, the LRPT
/// run is asked to finish with SIGINT (1.2.2 crashed on SIGTERM when a run was stopped
/// mid-run), and the 80k pipeline was seen to decode, so it ships as an option.
#[test]
fn the_satdump_rows_carry_their_args_and_their_blocks() {
    let rows = ModeRegistry::embedded();
    let row = |id: &str| -> serde_json::Value {
        let (_, text) = rows
            .iter()
            .find(|(f, _)| f.ends_with(&format!("{id}.json")))
            .unwrap_or_else(|| panic!("{id} embedded"));
        serde_json::from_str(text).unwrap()
    };

    let lrpt = row("lrpt_decode");
    let d = &lrpt["decoder"];
    assert_eq!(d["programs"], serde_json::json!(["satdump"]));
    for arg in [
        "live",
        "$opt.pipeline",
        "$out_dir",
        "--baseband_type",
        "cf32",
        "--timeout",
        "$opt.timeout_s",
        "--finish_processing",
        "--http_server",
        "127.0.0.1:$status_port",
    ] {
        assert!(
            d["args"].as_array().unwrap().iter().any(|a| a == arg),
            "{arg} missing from {}",
            d["args"]
        );
    }
    assert_eq!(d["input"]["rate_hz"], 160000);
    assert_eq!(lrpt["band"]["bandwidth_hz"], 160000);
    assert_eq!(d["ends"], true);
    assert_eq!(d["artefacts"]["when"], "exit");
    assert_eq!(
        d["artefacts"]["patterns"],
        serde_json::json!(["*/*.png", "*/product.cbor", "dataset.json"])
    );
    assert_eq!(
        d["finish"],
        serde_json::json!({"signal": "int", "grace_ms": 18000})
    );
    assert_eq!(
        d["options"]["timeout_s"],
        serde_json::json!({"default": 900, "min": 10, "max": 3600})
    );
    assert_eq!(
        d["options"]["pipeline"]["values"],
        serde_json::json!(["meteor_m2-x_lrpt", "meteor_m2-x_lrpt_80k"])
    );
    assert_eq!(d["status"]["events"], serde_json::json!(["lock"]));
    assert_eq!(
        d["status"]["fields"]["lock"],
        serde_json::json!([
            "/ccsds_conv_concat_decoder/deframer_lock",
            "/meteor_lrpt_decoder/deframer_lock"
        ])
    );
    assert_eq!(d["files"][0]["name"], "satdump-launch");
    assert_eq!(d["launch"], "satdump-launch");

    let apt = row("apt_decode");
    let d = &apt["decoder"];
    assert_eq!(d["args"][1], "noaa_apt");
    assert!(
        !d["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "--finish_processing"),
        "APT's finish processing crashes 1.2.2: {}",
        d["args"]
    );
    assert_eq!(d["input"]["rate_hz"], 60000);
    assert_eq!(apt["band"]["bandwidth_hz"], 60000);
    assert_eq!(
        apt["band"]["centers_hz"],
        serde_json::json!([137100000, 137620000, 137912500])
    );
    assert_eq!(d["ends"], true);
    assert_eq!(
        d["artefacts"]["patterns"],
        serde_json::json!(["*.png", "product.cbor", "dataset.json"])
    );
    assert_eq!(
        d["finish"],
        serde_json::json!({"signal": "term", "grace_ms": 5000})
    );
    assert_eq!(d["status"]["events"], serde_json::json!([]));
    assert_eq!(
        d["status"]["fields"]["unsynced_lines"],
        serde_json::json!("/noaa_apt_decoder/unsynced_lines")
    );
}

/// Plan 56, task 29's review: the two SatDump launchers. A plugin is judged by its
/// real name, so an alias cannot carry a hardware driver in; a set that stages no
/// plugin, or lacks the row's decoder, stops the run before SatDump can fall back to
/// its compiled-in plugin directory. The run also gets a config home of its own, so
/// the operator's settings cannot turn product processing back on.
const SATDUMP_STUB: &str = r#"#!/usr/bin/env python3
import json, os, pathlib
home = pathlib.Path(os.environ.get("HOME", ""))
user = json.loads((home / ".config/satdump/settings.json").read_text())
master = json.loads(pathlib.Path("satdump_cfg.json").read_text())
def merge(a, b):
    for k, v in b.items():
        if isinstance(v, dict) and isinstance(a.get(k), dict):
            merge(a[k], v)
        else:
            a[k] = v
merge(master, user)
general = master.get("satdump_general", {})
print(json.dumps({
    "home": str(home),
    "auto": general.get("auto_process_products", {}).get("value"),
    "log": general.get("log_to_file", {}).get("value"),
    "tle": general.get("tle_update_interval", {}).get("value"),
    "plugins": sorted(os.listdir("plugins")),
    "tles": (home / ".config/satdump/satdump_tles.txt").is_file(),
}))
"#;

/// A compact master config — one line, an earlier `"value": true` before the auto
/// processing setting — as an operator's own copy may be. The old awk edit replaced
/// the first `"value": true` of that line, leaving auto processing on.
const COMPACT_MASTER: &str = r#"{"user_interface":{"play_audio":{"value":true}},"satdump_general":{"auto_process_products":{"value":true},"log_to_file":{"value":true},"tle_update_interval":{"value":"1 day"}}}"#;

/// The SatDump rows and the plugin each pipeline needs.
const SATDUMP_ROWS: [(&str, &str); 2] = [
    ("lrpt_decode", "libmeteor_support.so"),
    ("apt_decode", "libanalog_support.so"),
];

/// The launcher of SatDump row `id`, as the node writes it (`$$` unescaped).
fn satdump_launcher(id: &str) -> String {
    let rows = ModeRegistry::embedded();
    let (_, text) = rows
        .iter()
        .find(|(f, _)| f.ends_with(&format!("{id}.json")))
        .unwrap_or_else(|| panic!("{id} embedded"));
    let row: serde_json::Value = serde_json::from_str(text).unwrap();
    let name = row["decoder"]["launch"].as_str().expect("a launcher");
    let body = row["decoder"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .and_then(|f| f["body"].as_str())
        .expect("the launcher's body");
    let mut out = String::new();
    for piece in zeta_core::modes::program_pieces(body) {
        match piece {
            zeta_core::modes::Piece::Text(t) => out.push_str(t),
            zeta_core::modes::Piece::Dollar => out.push('$'),
            zeta_core::modes::Piece::Token(t) => out.push_str(t),
        }
    }
    out
}

/// A tiny real shared object, built once by the host's C compiler: it exports the
/// `loader` entry point SatDump looks up. The launcher accepts a staged plugin only
/// if it is a real, loadable ELF shared object, so the success paths need one.
fn stub_plugin() -> &'static [u8] {
    static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BYTES.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("stub.c");
        let out = dir.path().join("stub.so");
        std::fs::write(&src, "void *loader(void) { return 0; }\n").unwrap();
        let built = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&out)
            .arg(&src)
            .status();
        assert!(
            matches!(built, Ok(s) if s.success()),
            "cc could not build the stub plugin"
        );
        std::fs::read(&out).unwrap()
    })
}

/// A fake SatDump at `<root>/bin/satdump` with `<root>/lib/satdump/plugins` holding
/// the (real, loadable) plugin files `files` and the links `links`: the launcher
/// finds the plugin directory from the program's own path. Nothing loads them, so no
/// driver is touched. Returns the program's path.
fn stub_satdump(root: &Path, files: &[&str], links: &[(&str, &str)]) -> std::path::PathBuf {
    let bin = root.join("bin");
    let plugins = root.join("lib/satdump/plugins");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&plugins).unwrap();
    let program = bin.join("satdump");
    std::fs::write(&program, SATDUMP_STUB).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for f in files {
        std::fs::write(plugins.join(f), stub_plugin()).unwrap();
    }
    for (name, target) in links {
        std::os::unix::fs::symlink(target, plugins.join(name)).unwrap();
    }
    program
}

/// Run SatDump row `id`'s launcher in `work` over [`stub_satdump`]'s `root`, with
/// `op_home` as the operator's home and `work/satdump_cfg.json` as the master config.
fn run_satdump_launcher(
    id: &str,
    root: &Path,
    work: &Path,
    op_home: &Path,
) -> std::process::Output {
    let launcher = work.join("launch");
    std::fs::write(&launcher, satdump_launcher(id)).unwrap();
    std::process::Command::new("sh")
        .arg(&launcher)
        .arg(root.join("bin/satdump"))
        .current_dir(work)
        .env("HOME", op_home)
        .output()
        .unwrap()
}

#[test]
fn a_satdump_launcher_stages_resolved_plugins_and_keeps_its_config_private() {
    for (id, decoder) in SATDUMP_ROWS {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(
            root.path(),
            &[decoder, "libnoaa_support.so", "libfake_sdr_support.so"],
            &[("libalias.so", "libfake_sdr_support.so")],
        );
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let op_cfg = op_home.path().join(".config/satdump");
        std::fs::create_dir_all(&op_cfg).unwrap();
        std::fs::write(
            op_cfg.join("settings.json"),
            r#"{"satdump_general":{"auto_process_products":{"value":true}}}"#,
        )
        .unwrap();
        std::fs::write(op_cfg.join("satdump_tles.txt"), "a\nb\n").unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(
            out.status.success(),
            "{id}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["auto"].as_bool(), Some(false), "{id}: {v}");
        assert_eq!(v["log"].as_bool(), Some(false), "{id}: {v}");
        assert_eq!(v["tle"].as_str(), Some("Never"), "{id}: {v}");
        assert_eq!(
            v["home"].as_str(),
            Some(
                work.path()
                    .join("satdump-home")
                    .display()
                    .to_string()
                    .as_str()
            ),
            "{id}: {v}"
        );
        assert_eq!(v["tles"].as_bool(), Some(true), "{id}: {v}");
        let plugins = v["plugins"].as_array().unwrap();
        assert!(plugins.iter().any(|p| p == decoder), "{id}: {v}");
        assert!(
            !plugins.iter().any(|p| p == "libfake_sdr_support.so"),
            "{id}: a driver was staged: {v}"
        );
        assert!(
            !plugins.iter().any(|p| p == "libalias.so"),
            "{id}: an alias was staged: {v}"
        );
    }
}

#[test]
fn a_satdump_launcher_refuses_a_plugin_set_with_only_the_drivers() {
    for (id, _) in SATDUMP_ROWS {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(
            root.path(),
            &["libfake_sdr_support.so"],
            &[("libalias.so", "libfake_sdr_support.so")],
        );
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(!out.status.success(), "{id}: the launcher ran anyway");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("no plugin to stage"), "{id}: {err}");
        assert!(out.stdout.is_empty(), "{id}: the program ran: {out:?}");
    }
}

#[test]
fn a_satdump_launcher_refuses_a_plugin_set_without_its_decoder() {
    for (id, decoder) in SATDUMP_ROWS {
        let other = match id {
            "lrpt_decode" => "libanalog_support.so",
            _ => "libmeteor_support.so",
        };
        let root = tempfile::tempdir().unwrap();
        stub_satdump(root.path(), &[other], &[]);
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(!out.status.success(), "{id}: the launcher ran anyway");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(decoder), "{id}: {err}");
        assert!(out.stdout.is_empty(), "{id}: the program ran: {out:?}");
    }
}

/// A staged plugin that is not a real shared object would fail SatDump's `dlopen`,
/// and a set of them that all fail leaves SatDump to its compiled-in plugin
/// directory, the hardware drivers among them. The launcher judges each file, not
/// its name alone, and stops before the program runs.
#[test]
fn a_satdump_launcher_refuses_a_truncated_decoder() {
    for (id, decoder) in SATDUMP_ROWS {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(root.path(), &[decoder, "libnoaa_support.so"], &[]);
        let plugins = root.path().join("lib/satdump/plugins");
        let full = stub_plugin();
        std::fs::write(plugins.join(decoder), &full[..100]).unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(!out.status.success(), "{id}: the launcher ran anyway");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(decoder), "{id}: {err}");
        assert!(err.contains("loadable"), "{id}: {err}");
        assert!(out.stdout.is_empty(), "{id}: the program ran: {out:?}");
    }
}

/// SatDump skips a directory that is named like a plugin, so counting staged names
/// is not enough: a directory named for the decoder passes that count while loading
/// nothing, and with nothing else the compiled-in drivers would load.
#[test]
fn a_satdump_launcher_refuses_a_directory_named_like_its_decoder() {
    for (id, decoder) in SATDUMP_ROWS {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(root.path(), &["libnoaa_support.so"], &[]);
        let plugins = root.path().join("lib/satdump/plugins");
        std::fs::create_dir(plugins.join(decoder)).unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(!out.status.success(), "{id}: the launcher ran anyway");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(decoder), "{id}: {err}");
        assert!(err.contains("loadable"), "{id}: {err}");
        assert!(out.stdout.is_empty(), "{id}: the program ran: {out:?}");
    }
}

/// A set with no loadable file at all: every entry is a regular file with the right
/// name, but none loads, so SatDump would load the compiled-in drivers.
#[test]
fn a_satdump_launcher_refuses_a_set_that_cannot_load() {
    for (id, decoder) in SATDUMP_ROWS {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(root.path(), &[decoder, "libnoaa_support.so"], &[]);
        let plugins = root.path().join("lib/satdump/plugins");
        std::fs::write(plugins.join(decoder), b"").unwrap();
        std::fs::write(plugins.join("libnoaa_support.so"), b"not an elf").unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        let out = run_satdump_launcher(id, root.path(), work.path(), op_home.path());
        assert!(!out.status.success(), "{id}: the launcher ran anyway");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("loadable"), "{id}: {err}");
        assert!(out.stdout.is_empty(), "{id}: the program ran: {out:?}");
    }
}

/// Run SatDump row `id`'s launcher as [`run_satdump_launcher`] does, in its own
/// process group, and send `signal` to that group after `after_ms`: the finish ask
/// arriving while the launcher stages its plugins. `slow` is put first on `PATH`.
fn run_satdump_launcher_signalled(
    id: &str,
    root: &Path,
    work: &Path,
    op_home: &Path,
    slow: &Path,
    signal: &str,
    after_ms: u64,
) -> std::process::Output {
    use std::os::unix::process::CommandExt;

    let launcher = work.join("launch");
    std::fs::write(&launcher, satdump_launcher(id)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut cmd = std::process::Command::new("sh");
    cmd.arg(&launcher)
        .arg(root.join("bin/satdump"))
        .current_dir(work)
        .env("HOME", op_home)
        .env(
            "PATH",
            format!("{}:{}", slow.display(), path.to_string_lossy()),
        )
        .process_group(0);
    let child = cmd.spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(after_ms));
    let group = format!("-{}", child.id());
    let sent = std::process::Command::new("kill")
        .args(["-s", signal, "--", &group])
        .status()
        .unwrap();
    assert!(sent.success(), "{id}: kill {signal} to {group} failed");
    child.wait_with_output().unwrap()
}

/// A finish signal that arrives while the launcher stages its plugins ends the run
/// cleanly: the program is not started, so there is nothing to finish, and the
/// launcher exits 0 rather than dying by the signal. A recording trap is used, not
/// an ignored signal, which would stay ignored across `exec` and leave SatDump
/// unable to see its own ask.
#[test]
fn a_finish_signal_during_the_launchers_staging_ends_it_cleanly() {
    for (id, decoder, signal) in [
        ("lrpt_decode", "libmeteor_support.so", "INT"),
        ("apt_decode", "libanalog_support.so", "TERM"),
    ] {
        let root = tempfile::tempdir().unwrap();
        stub_satdump(root.path(), &[decoder, "libnoaa_support.so"], &[]);
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("satdump_cfg.json"), COMPACT_MASTER).unwrap();
        let op_home = tempfile::tempdir().unwrap();
        // A readelf that takes its time, so staging is still running when the ask
        // arrives; its `-Ws` answer names the `loader` symbol the launcher needs.
        let slow = tempfile::tempdir().unwrap();
        let readelf = slow.path().join("readelf");
        std::fs::write(
            &readelf,
            "#!/bin/sh\nsleep 0.4\nif [ \"$1\" = \"-Ws\" ]; then\n  \
             echo '     1: 0000000000000000     0 FUNC    GLOBAL DEFAULT    1 loader'\n\
             fi\nexit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&readelf, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let out = run_satdump_launcher_signalled(
            id,
            root.path(),
            work.path(),
            op_home.path(),
            slow.path(),
            signal,
            200,
        );
        assert!(
            out.status.success(),
            "{id}: the launcher did not end cleanly on {signal}: {:?} {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "{id}: SatDump ran although the ask came while staging: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

/// A handler entry takes a program row's `status` block, and its `$status_port` is
/// accepted in its arguments: the program a handler runs can report its own state, as
/// SatDump does.
#[test]
fn a_handler_entry_may_poll_its_programs_status() {
    let text = adsb_handler_file("alt", |f| {
        let e = &mut f["modes"]["adsb_decode"];
        e["args"]
            .as_array_mut()
            .unwrap()
            .extend(["--status".into(), "127.0.0.1:$status_port".into()]);
        e["status"] = serde_json::json!({
            "via": "http", "port": "$status_port", "path": "/api", "interval_ms": 500,
            "fields": {"lock": "/lock"}, "events": ["lock"]
        });
    });
    let reg = with_handler_files(&[("alt.json", &text)]);
    let file = operator_file(&reg).handler.as_ref().expect("a ready file");
    let block = file.modes["adsb_decode"].program_block(file);
    let status = block.status.expect("the entry's status block");
    assert_eq!(status.path, "/api");
    assert_eq!(status.interval_ms, 500);
    assert_eq!(status.events, ["lock"]);
    assert_eq!(
        status.fields.get("lock"),
        Some(&zeta_core::modes::FieldPath::One("/lock".into()))
    );
    assert!(
        block.args.iter().any(|a| a == "127.0.0.1:$status_port"),
        "{}",
        block.args.join(" ")
    );
}
