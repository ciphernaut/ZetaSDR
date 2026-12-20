//! Fixtures the node test targets share (`mod common;`). Each target uses a subset.

#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use zeta_core::node::NodeConfig;
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Hz, StreamId, StreamKind};

/// What a stand-in stage emits for one input frame: (output index, payload) pairs.
pub type MapFn = fn(&Frame) -> Vec<(usize, Payload)>;

/// A stage that maps every frame of its one input through `f`, keeping its provenance.
pub struct MapStage {
    spec: StageSpec,
    f: MapFn,
}

impl MapStage {
    pub fn new(
        kind: &'static str,
        input: StreamKind,
        outputs: &[StreamKind],
        f: MapFn,
    ) -> Arc<Self> {
        Arc::new(Self {
            spec: StageSpec {
                kind,
                inputs: vec![input],
                outputs: outputs.to_vec(),
                params_schema: schemars::json_schema!({"type": "object"}),
            },
            f,
        })
    }
}

#[async_trait]
impl Stage for MapStage {
    fn spec(&self) -> &StageSpec {
        &self.spec
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        _params: serde_json::Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        _ctx: StageContext,
    ) -> Result<(), StageError> {
        let Some(rx) = inputs.first_mut() else {
            return Err(StageError::Failed("expected 1 input".into()));
        };
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                r = rx.recv() => match r {
                    Ok(frame) => {
                        for (i, payload) in (self.f)(&frame) {
                            if let Some(out) = outputs.get(i) {
                                bus.publish(Frame::new(out.clone(), frame.provenance.clone(), payload));
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            }
        }
    }
}

pub fn audio() -> Payload {
    Payload::Audio {
        sample_rate_hz: Hz(48_000),
        channels: 1,
        samples: Arc::from(vec![0.1f32; 480]),
    }
}

pub fn same(f: &Frame) -> Vec<(usize, Payload)> {
    vec![(0, f.payload.clone())]
}

/// A node config over `dir`'s `state` directory: one second of ring, the CPU backend.
pub fn cfg(dir: &Path, resume: bool) -> NodeConfig {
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
        resume,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir: None,
        handlers_dir: None,
    }
}

/// Plan 42's handler fixtures: `adsb_decode` with a handler file `alt` beside the row's
/// own `dump1090` (events only here) and no OnAir, a radio wide enough for it, and a
/// stand-in for zeta-ext's
/// `external_decode` stage (core cannot depend on it).
pub mod handlers {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use tokio::sync::broadcast;
    use tokio_util::sync::CancellationToken;

    use zeta_core::job::JobRecord;
    use zeta_core::modes::ModeRegistry;
    use zeta_core::node::{Node, NodeConfig};
    use zeta_core::ops::{JobKind, Op, OpError, OpResult};
    use zeta_core::port::{IqBlock, IqReceiver, Port, PortError, Tuning};
    use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageRegistry, StageSpec};
    use zeta_core::stream::{Frame, LinkType, Payload, StreamBus};
    use zeta_core::types::{
        Capabilities, Claim, Hz, JobId, Provenance, SampleFormat, SourceId, Span, StreamId,
        StreamKind, Timestamp,
    };

    pub const MODE: &str = "adsb_decode";
    /// The row's own handler: its first program.
    pub const OWN: &str = "dump1090";
    pub const ALT: &str = "alt";
    /// What probing says of alt's program when it is not found.
    pub const ALT_MISSING: &str = "zeta-alt-decoder: missing";
    pub const RADIO: &str = "radio0";

    /// Write `<dir>/handlers/alt.json`: an `adsb_decode` entry running
    /// `<dir>/bin/zeta-alt-decoder` (a stub, so the node finds it) on the row's input and
    /// output, with a pcap `packets` output
    /// when `packets`; the handlers directory.
    pub fn write_alt(dir: &Path, packets: bool) -> PathBuf {
        write_handler(dir, ALT, packets)
    }

    /// [`write_alt`] for a handler file of id `id` (its program `zeta-<id>-decoder`).
    pub fn write_handler(dir: &Path, id: &str, packets: bool) -> PathBuf {
        let (_, text) = ModeRegistry::embedded()
            .into_iter()
            .find(|(f, _)| f.ends_with("adsb_decode.json"))
            .expect("embedded adsb_decode");
        let row: serde_json::Value = serde_json::from_str(text).unwrap();
        let d = &row["decoder"];
        let mut entry = serde_json::json!({
            "args": ["--rate", "$rate_hz", "--port", "$port"],
            "input": d["input"],
            "output": d["output"],
        });
        if packets {
            entry["args"] = serde_json::json!([
                "--rate",
                "$rate_hz",
                "--port",
                "$port",
                "--pcap-port",
                "$packet_port"
            ]);
            entry["packets"] = serde_json::json!({
                "via": "tcp", "port": "$packet_port", "parser": "pcap"
            });
        }
        // The node looks the program up when it opens (never running it: the stand-in
        // stage runs instead), so it must exist for the handler to be ready.
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join(format!("zeta-{id}-decoder"));
        std::fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let file = serde_json::json!({
            "id": id,
            "name": "Alternative",
            "programs": [program.display().to_string()],
            "install": {"url": "https://example.invalid/alt"},
            "modes": {MODE: entry},
        });
        let handlers = dir.join("handlers");
        std::fs::create_dir_all(&handlers).unwrap();
        std::fs::write(handlers.join(format!("{id}.json")), file.to_string()).unwrap();
        // The embedded OnAir replaced by a file serving no mode: these fixtures' mode has
        // the row's own handler and the files written here, nothing else.
        let no_onair = serde_json::json!({
            "id": "onair", "name": "OnAir", "programs": ["onair-rx"],
            "install": {"url": "https://example.invalid/onair"}, "modes": {},
        });
        std::fs::write(handlers.join("onair.json"), no_onair.to_string()).unwrap();
        handlers
    }

    /// `<dir>/modes` holding `adsb_decode` as the embedded row without its `packets`
    /// block (dump1090 giving events only), so the row's own handler outputs no packets.
    pub fn write_events_only_row(dir: &Path) -> PathBuf {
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
        std::fs::write(modes.join(format!("{MODE}.json")), row.to_string()).unwrap();
        modes
    }

    /// Plan 47's row with no decoder of its own: `adsb_decode` as `nodec_decode`, its
    /// `decoder`, `test` and `catalogue` emptied.
    pub const NODEC: &str = "nodec_decode";
    /// The reason of [`NODEC`] when no handler file has an entry for it.
    pub const NO_DECODER_REASON: &str = "no decoder of its own, and no handler for it is ready";

    /// `<dir>/modes` holding [`NODEC`]; the modes directory.
    pub fn write_nodec_row(dir: &Path) -> PathBuf {
        let (_, text) = ModeRegistry::embedded()
            .into_iter()
            .find(|(f, _)| f.ends_with("adsb_decode.json"))
            .expect("embedded adsb_decode");
        let mut row: serde_json::Value = serde_json::from_str(text).unwrap();
        row["id"] = NODEC.into();
        row["name"] = "No decoder of its own".into();
        row["decoder"] = serde_json::Value::Null;
        row["test"] = serde_json::Value::Null;
        row["catalogue"] = serde_json::json!([]);
        row["identify"]["quick"] = serde_json::Value::Null;
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{NODEC}.json")), row.to_string()).unwrap();
        modes
    }

    /// Write `<dir>/handlers/alt.json` serving [`NODEC`] with adsb's input and output,
    /// and packets, run by `<dir>/bin/zeta-alt-decoder` (a stub, so the node finds it)
    /// when `found`, else by a program no host has; and the embedded OnAir replaced by a
    /// file serving no mode. The handlers directory.
    pub fn write_nodec_handler(dir: &Path, found: bool) -> PathBuf {
        let handlers = write_handler(dir, ALT, true);
        let path = handlers.join(format!("{ALT}.json"));
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let entry = file["modes"][MODE].clone();
        file["modes"] = serde_json::json!({ NODEC: entry });
        if !found {
            file["programs"] = serde_json::json!(["/nonexistent/zeta-test/zeta-alt-decoder"]);
        }
        std::fs::write(&path, file.to_string()).unwrap();
        handlers
    }

    /// [`super::cfg`] (resuming) over [`write_nodec_row`]'s row, with
    /// [`write_nodec_handler`]'s file (`Some(found)`) or with no handler file serving it
    /// (`None`: OnAir's replaced by one serving no mode).
    pub fn nodec_cfg(dir: &Path, handler: Option<bool>) -> NodeConfig {
        let handlers = match handler {
            Some(found) => write_nodec_handler(dir, found),
            None => {
                let handlers = write_nodec_handler(dir, true);
                std::fs::remove_file(handlers.join(format!("{ALT}.json"))).unwrap();
                handlers
            }
        };
        NodeConfig {
            handlers_dir: Some(handlers),
            modes_dir: Some(write_nodec_row(dir)),
            ..super::cfg(dir, true)
        }
    }

    /// A `job_start` of [`NODEC`] on [`RADIO`] at 1090 MHz, 2.4 MHz wide, with `handler`.
    pub fn nodec_op(handler: Option<&str>) -> Op {
        start_kind_op(
            JobKind::Mode(zeta_core::modes::ModeId(NODEC.into())),
            1_090_000_000,
            2_400_000,
            handler,
            &[],
        )
    }

    /// [`super::cfg`] (resuming) reading the handlers directory [`write_alt`] writes and
    /// the row [`write_events_only_row`] writes.
    pub fn cfg(dir: &Path, packets: bool) -> NodeConfig {
        NodeConfig {
            handlers_dir: Some(write_alt(dir, packets)),
            modes_dir: Some(write_events_only_row(dir)),
            ..super::cfg(dir, true)
        }
    }

    /// The registry a node on `cfg` loads against `stages`, with alt's program missing
    /// (as probing finds it) when `alt_missing`.
    pub fn registry(stages: &StageRegistry, cfg: &NodeConfig, alt_missing: bool) -> ModeRegistry {
        let mut reg = ModeRegistry::load_with(
            stages,
            cfg.modes_dir.as_deref(),
            cfg.handlers_dir.as_deref(),
        );
        if alt_missing {
            reg.set_handler_program(MODE, ALT, None, Some(ALT_MISSING.into()));
        }
        reg
    }

    /// Make alt's program missing on the running `node`, as a probe would.
    pub fn alt_goes_missing(node: &Node) {
        let mut reg = (*node.modes()).clone();
        reg.set_handler_program(MODE, ALT, None, Some(ALT_MISSING.into()));
        node.modes_handle().set(Arc::new(reg));
    }

    /// Make `program` missing on the running `node` for real: the program file is
    /// moved away (beside it, `-gone`) and the rows are read again as a
    /// `modes_reload` reads them, every program probed, so the handler that runs
    /// `program` is refused by its own words. The stub the tests run keeps running;
    /// only the probe's view changes.
    pub async fn program_goes_missing(node: &Node, program: &Path) {
        assert!(program.is_absolute(), "{program:?} is not absolute");
        let gone = program.with_file_name(format!(
            "{}-gone",
            program.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(program, &gone).expect("the program moves away");
        match node.apply(Op::ModesReload {}).await {
            Ok(_) => {}
            Err(e) => panic!("a modes reload: {e:?}"),
        }
    }

    /// Make alt's program missing on the running `node` for real, as a probe finds
    /// it: [`program_goes_missing`] of `dir`'s `bin/zeta-alt-decoder`.
    pub async fn alt_program_goes_missing(node: &Node, dir: &Path) {
        program_goes_missing(node, &dir.join("bin").join("zeta-alt-decoder")).await
    }

    /// What probing says of alt's program once [`alt_program_goes_missing`] moved it:
    /// its path, why the handler is not ready, and the modes it serves.
    pub fn alt_probe_missing(dir: &Path) -> String {
        format!(
            "{}: missing (https://example.invalid/alt) — modes: {MODE}",
            dir.join("bin").join("zeta-alt-decoder").display()
        )
    }

    /// Rewrite `dir`'s alt handler file, its mode entry's `gain` default now `default`,
    /// and reread the rows and the handler files into the running `node` (the same read
    /// an open makes, without the probe a `modes_reload` runs), so the node's next
    /// launch of `alt` resolves `gain` against the new default.
    pub fn alt_gain_becomes_on(node: &Node, dir: &Path, default: &str) {
        let alt_path = dir.join("handlers").join(format!("{ALT}.json"));
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&alt_path).unwrap()).unwrap();
        file["modes"][MODE]["options"]["gain"]["default"] = serde_json::Value::from(default);
        std::fs::write(&alt_path, file.to_string()).unwrap();
        let modes = ModeRegistry::load_with(
            &stages(None),
            Some(&dir.join("modes")),
            Some(&dir.join("handlers")),
        );
        node.modes_handle().set(Arc::new(modes));
    }

    /// Plan 56's options row of [`cfg`]: the row's own decoder and `alt`'s file entry
    /// both declare `gain` (`own_default` and `alt_default` their defaults), so a job
    /// of the mode runs with an option whichever handler runs.
    pub fn options_cfg(dir: &Path, own_default: &str, alt_default: &str) -> NodeConfig {
        let cfg = cfg(dir, false);
        let row_path = cfg.modes_dir.as_ref().unwrap().join(format!("{MODE}.json"));
        let mut row: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&row_path).unwrap()).unwrap();
        row["decoder"]["options"] = serde_json::json!({
            "gain": {"default": own_default, "values": ["low", "mid", "high"]}
        });
        std::fs::write(&row_path, row.to_string()).unwrap();
        let alt_path = cfg
            .handlers_dir
            .as_ref()
            .unwrap()
            .join(format!("{ALT}.json"));
        let mut file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&alt_path).unwrap()).unwrap();
        file["modes"][MODE]["options"] = serde_json::json!({
            "gain": {"default": alt_default, "values": ["low", "mid", "high"]}
        });
        std::fs::write(&alt_path, file.to_string()).unwrap();
        cfg
    }

    /// Rewrite `dir`'s row of [`options_cfg`] on disk, its decoder's `gain` default now
    /// `default`; then reread the row and the handler files into the running `node`'s
    /// modes (the same read an open makes, without the probe a `modes_reload` runs), so
    /// the node's next launch resolves `gain` against the new default.
    pub fn row_gain_becomes_on(node: &Node, dir: &Path, default: &str) {
        let row_path = dir.join("modes").join(format!("{MODE}.json"));
        let mut row: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&row_path).unwrap()).unwrap();
        row["decoder"]["options"]["gain"]["default"] = serde_json::Value::from(default);
        std::fs::write(&row_path, row.to_string()).unwrap();
        let modes = ModeRegistry::load_with(
            &stages(None),
            Some(&dir.join("modes")),
            Some(&dir.join("handlers")),
        );
        node.modes_handle().set(Arc::new(modes));
    }

    /// The params of `rec`'s `external_decode` node, whose `options` are the options the
    /// job's program sees.
    pub fn decode_params(rec: &JobRecord) -> serde_json::Value {
        rec.graph
            .nodes
            .iter()
            .find(|n| n.kind == "external_decode")
            .expect("an external_decode node")
            .params
            .clone()
    }

    /// Plan 56, task 8b's row: [`SB_MODE`], a program row whose own handler's `ssb`
    /// demodulator defaults to `usb` (2_800 Hz of audio, so a job of it runs a band of
    /// at least 5_600 Hz), with a handler file [`NBFM`] serving the same mode through an
    /// `nbfm` demodulator — the mixed row the sideband tests start on. Both programs
    /// are stubs the node's probe finds (nothing runs: the stand-in stage does).
    pub const SB_MODE: &str = "sb_decode";
    /// The row's own handler: its program's name.
    pub const SB_OWN: &str = "zeta-sb-decoder";
    /// The handler file's id.
    pub const NBFM: &str = "nbfm";
    /// The `ssb` handler's audio bandwidth, Hz: the row's own demodulator's.
    pub const SB_AUDIO_HZ: u64 = 2_800;
    /// The `aprs_decode` kind's row id, for a program row that replaces it.
    pub const APRS_MODE: &str = "aprs_decode";

    /// [`super::cfg`] (resuming) over [`SB_MODE`]'s row and the [`NBFM`] handler file;
    /// the modes and handlers directories.
    pub fn sideband_cfg(dir: &Path) -> (NodeConfig, PathBuf, PathBuf) {
        let sb_program = dir.join("bin").join("zeta-sb-decoder");
        let nbfm_program = dir.join("bin").join("zeta-nbfm-decoder");
        let stub = |p: &Path| {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).unwrap();
            }
            std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        stub(&sb_program);
        stub(&nbfm_program);
        let audio = |rate: u64| {
            serde_json::json!({
                "stream": "audio", "format": "s16", "rate_hz": rate,
                "via": "stdin", "container": "wav"
            })
        };
        let row = serde_json::json!({
            "id": SB_MODE,
            "name": "Sideband tests row",
            "family": "general",
            "band": {"bandwidth_hz": 6_000, "centers_hz": [], "min_hz": null},
            "modulation": ["ssb"],
            "label": "SB",
            "protocol": "none",
            "decoder": {
                "kind": "program",
                "programs": [sb_program.display().to_string()],
                "args": ["--rate", "$rate_hz"],
                "demod": {
                    "kind": "ssb", "sideband": "usb",
                    "audio_rate_hz": 12_000, "audio_bandwidth_hz": SB_AUDIO_HZ
                },
                "input": audio(12_000),
                "output": {"via": "stdout", "port": null, "parser": "json_lines"},
                "install": {"url": "https://example.invalid/sb"}
            },
            "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
            "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
                "min_span_ms": 1000, "quick": null},
            "catalogue": []
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{SB_MODE}.json")), row.to_string()).unwrap();
        let file = serde_json::json!({
            "id": NBFM,
            "name": "NBFM",
            "programs": [nbfm_program.display().to_string()],
            "install": {"url": "https://example.invalid/nbfm"},
            "modes": {SB_MODE: {
                "args": ["--rate", "$rate_hz"],
                "demod": {"kind": "nbfm", "deviation_hz": 4_000, "audio_rate_hz": 12_000},
                "input": audio(12_000),
                "output": {"via": "stdout", "port": null, "parser": "json_lines"}
            }}
        });
        let handlers = dir.join("handlers");
        std::fs::create_dir_all(&handlers).unwrap();
        std::fs::write(handlers.join(format!("{NBFM}.json")), file.to_string()).unwrap();
        (
            NodeConfig {
                handlers_dir: Some(handlers.clone()),
                modes_dir: Some(modes.clone()),
                ..super::cfg(dir, true)
            },
            modes,
            handlers,
        )
    }

    /// [`super::cfg`] (resuming) over a row of [`APRS_MODE`], the `aprs_decode` kind's
    /// own id, whose decoder is a program with an `ssb` demodulator (as
    /// [`sideband_cfg`]'s row is): the operator's `--modes-dir` replacing the kind's
    /// embedded row, one a start of the dedicated kind expands.
    pub fn aprs_sideband_cfg(dir: &Path) -> NodeConfig {
        let aprs_program = dir.join("bin").join("zeta-aprs-sideband-decoder");
        if let Some(d) = aprs_program.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&aprs_program, "#!/bin/sh\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&aprs_program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let audio = |rate: u64| {
            serde_json::json!({
                "stream": "audio", "format": "s16", "rate_hz": rate,
                "via": "stdin", "container": "wav"
            })
        };
        let row = serde_json::json!({
            "id": APRS_MODE,
            "name": "Aprs sideband tests row",
            "family": "general",
            "band": {"bandwidth_hz": 6_000, "centers_hz": [], "min_hz": null},
            "modulation": ["ssb"],
            "label": "APRS",
            "protocol": "none",
            "decoder": {
                "kind": "program",
                "programs": [aprs_program.display().to_string()],
                "args": ["--rate", "$rate_hz"],
                "demod": {
                    "kind": "ssb", "sideband": "usb",
                    "audio_rate_hz": 12_000, "audio_bandwidth_hz": SB_AUDIO_HZ
                },
                "input": audio(12_000),
                "output": {"via": "stdout", "port": null, "parser": "json_lines"},
                "install": {"url": "https://example.invalid/aprs-sb"}
            },
            "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
            "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
                "min_span_ms": 1000, "quick": null},
            "catalogue": []
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{APRS_MODE}.json")), row.to_string()).unwrap();
        NodeConfig {
            modes_dir: Some(modes),
            ..super::cfg(dir, true)
        }
    }

    /// The `ssb_demod` node's params of `rec`'s graph, the sideband the job runs.
    pub fn ssb_params(rec: &JobRecord) -> serde_json::Value {
        rec.graph
            .nodes
            .iter()
            .find(|n| n.kind == "ssb_demod")
            .expect("an ssb_demod node")
            .params
            .clone()
    }

    /// What probing says of the row's own program when it is not found.
    pub const OWN_MISSING: &str = "dump1090: missing";

    /// Make the row's own program missing in `reg`, as probing finds it.
    pub fn own_missing(reg: &mut ModeRegistry) {
        reg.set_handler_program(MODE, OWN, None, Some(OWN_MISSING.into()));
    }

    /// [`alt_goes_missing`] for the row's own handler.
    pub fn own_goes_missing(node: &Node) {
        let mut reg = (*node.modes()).clone();
        own_missing(&mut reg);
        node.modes_handle().set(Arc::new(reg));
    }

    /// The row's own handler ready again on the running `node`, whatever the host has:
    /// a reload would probe for the real program, which a host may lack. The stand-in
    /// stage runs no program, so the path names none.
    pub fn own_comes_back(node: &Node) {
        let mut reg = (*node.modes()).clone();
        let program = PathBuf::from("/nonexistent/zeta-test/dump1090");
        reg.set_handler_program(MODE, OWN, Some(program), None);
        node.modes_handle().set(Arc::new(reg));
    }

    /// Stands in for `external_decode`: it emits nothing on its events and ends when
    /// cancelled. A job run by the handler `packets_for` names gets a packet output too,
    /// on which it publishes one `user0` packet every 20 ms. Each run's packet is a byte
    /// longer than the last one's (the first is 4 bytes), so a test can tell a packet
    /// of a relaunched parent from one of the run before it.
    pub struct External {
        spec: StageSpec,
        packets_for: Option<&'static str>,
        runs: AtomicU64,
    }

    impl External {
        pub fn new(packets_for: Option<&'static str>) -> Arc<Self> {
            Arc::new(Self {
                spec: StageSpec {
                    kind: "external_decode",
                    inputs: vec![StreamKind::Iq, StreamKind::Audio],
                    outputs: vec![StreamKind::Event, StreamKind::Packet],
                    params_schema: schemars::json_schema!({"type": "object"}),
                },
                packets_for,
                runs: AtomicU64::new(0),
            })
        }
    }

    #[async_trait]
    impl Stage for External {
        fn spec(&self) -> &StageSpec {
            &self.spec
        }
        fn backend(&self) -> Backend {
            Backend::Cpu
        }
        fn outputs_for(&self, params: &serde_json::Value) -> Vec<StreamKind> {
            let handler = params.get("handler").and_then(|h| h.as_str());
            match self.packets_for.is_some() && handler == self.packets_for {
                true => vec![StreamKind::Event, StreamKind::Packet],
                false => vec![StreamKind::Event],
            }
        }
        async fn run(
            &self,
            _params: serde_json::Value,
            _inputs: Vec<broadcast::Receiver<Frame>>,
            outputs: Vec<StreamId>,
            bus: Arc<StreamBus>,
            cancel: CancellationToken,
            ctx: StageContext,
        ) -> Result<(), StageError> {
            let Some(out) = outputs.get(1).cloned() else {
                cancel.cancelled().await;
                return Err(StageError::Cancelled);
            };
            let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
            let mut data = vec![0x8du8, 0x40, 0x62, 0x1d];
            data.resize(3 + run as usize, 0);
            for n in 1u64.. {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(StageError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                let prov = Provenance {
                    source: ctx.source.clone(),
                    job: None,
                    channel: None,
                    span: Span {
                        start_ns: Timestamp(n * 1_000_000),
                        end_ns: Timestamp(n * 1_000_000),
                    },
                };
                let payload = Payload::Packet {
                    link_type: LinkType::User0,
                    data: Arc::from(data.clone()),
                };
                bus.publish(Frame::new(out.clone(), prov, payload));
            }
            Ok(())
        }
    }

    /// A stage registry with the real `packet_capture`, `stream_in` and DSP stages,
    /// [`External`] (packets for `packets_for`'s jobs) and `zeta-ext`'s `packet_rider`.
    pub fn stages(packets_for: Option<&'static str>) -> StageRegistry {
        let mut r = StageRegistry::new();
        zeta_dsp::register_all(&mut r);
        r.register(Arc::new(zeta_core::stream_in::StreamInStage::new()));
        r.register(Arc::new(
            zeta_core::packet_capture::PacketCaptureStage::new(),
        ));
        r.register(Arc::new(zeta_ext::packet_riders::PacketRiderStage::new()));
        r.register(PacketSpit::new());
        r.register(External::new(packets_for));
        r
    }

    /// The row riding `adsb_decode`'s packets ([`write_echo_row`]).
    pub const ECHO_ROW: &str = "echo_ride";

    /// `<dir>/modes/echo_ride.json`: a row that rides a job's packets with the `echo`
    /// parser (`test-fake`), each packet one event of its link type and length; and the
    /// modes directory.
    pub fn write_echo_row(dir: &Path) -> PathBuf {
        write_echo_row_with(dir, ECHO_ROW, &[MODE])
    }

    /// [`write_echo_row`] as `id`, riding the packets of a job of any of `with`.
    pub fn write_echo_row_with(dir: &Path, id: &str, with: &[&str]) -> PathBuf {
        let row = serde_json::json!({
            "id": id,
            "name": "Echo packets",
            "family": "general",
            "band": {"bandwidth_hz": 2_400_000, "centers_hz": []},
            "modulation": [],
            "label": "ECHO",
            "protocol": "echo",
            "decoder": {"kind": "packets", "parser": "echo"},
            "event": {
                "schema": {
                    "type": "object",
                    "properties": {
                        "protocol": {"type": "string"},
                        "link_type": {"type": "integer"},
                        "length_bytes": {"type": "integer"}
                    }
                },
                "summary": "{link_type} {length_bytes} B"
            },
            "identify": {
                "proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000
            },
            "catalogue": [],
            "rides": {"with": with, "stream": "packet"},
            "test": serde_json::Value::Null
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{id}.json")), row.to_string()).unwrap();
        modes
    }

    /// A row riding `adsb_decode`'s IQ that emits packets: the parent of an
    /// [`ECHO_IQ_ROW`] packet rider in the chained-rider tests.
    pub const IQ_PACKET_ROW: &str = "iq_packet_ride";

    /// The packet rider row riding [`IQ_PACKET_ROW`]'s packets ([`write_echo_row_with`]).
    pub const ECHO_IQ_ROW: &str = "echo_ride_iq";

    /// `<dir>/modes/iq_packet_ride.json`: a graph row that rides a `wfm_demod`'s channel
    /// IQ through [`PacketSpit`], so its job gives a packet stream no packet rider of a
    /// demodulator could give. Its events are the echo row's.
    pub fn write_iq_packet_row(dir: &Path) -> PathBuf {
        let row = serde_json::json!({
            "id": IQ_PACKET_ROW,
            "name": "IQ packets",
            "family": "general",
            "band": {"bandwidth_hz": 2_400_000, "centers_hz": []},
            "modulation": [],
            "label": "IQPKT",
            "protocol": "echo",
            "decoder": {
                "kind": "graph",
                "nodes": [
                    {"id": "channel", "kind": "channel", "params": {
                        "center_hz": "$center_hz",
                        "bandwidth_hz": "$bandwidth_hz",
                        "out_rate_hz": "$out_rate_hz"
                    }},
                    {"id": "spit", "kind": "packet_spit", "params": {}}
                ],
                "edges": [{"from": "channel", "to": "spit", "kind": "iq"}]
            },
            "event": {
                "schema": {
                    "type": "object",
                    "properties": {
                        "protocol": {"type": "string"},
                        "link_type": {"type": "integer"},
                        "length_bytes": {"type": "integer"}
                    }
                },
                "summary": "{link_type} {length_bytes} B"
            },
            "identify": {
                "proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000
            },
            "catalogue": [],
            "rides": {"with": ["wfm_demod"], "stream": "iq"},
            "test": serde_json::Value::Null
        });
        let modes = dir.join("modes");
        std::fs::create_dir_all(&modes).unwrap();
        std::fs::write(modes.join(format!("{IQ_PACKET_ROW}.json")), row.to_string()).unwrap();
        modes
    }

    /// Stands in for an in-process decoder that emits packets: one `user0` packet every
    /// 20 ms, whatever its input, so an IQ rider of it has a packet stream to ride.
    pub struct PacketSpit {
        spec: StageSpec,
    }

    impl PacketSpit {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                spec: StageSpec {
                    kind: "packet_spit",
                    inputs: vec![StreamKind::Iq],
                    outputs: vec![StreamKind::Packet],
                    params_schema: schemars::json_schema!({"type": "object"}),
                },
            })
        }
    }

    #[async_trait]
    impl Stage for PacketSpit {
        fn spec(&self) -> &StageSpec {
            &self.spec
        }
        fn backend(&self) -> Backend {
            Backend::Cpu
        }
        async fn run(
            &self,
            _params: serde_json::Value,
            _inputs: Vec<broadcast::Receiver<Frame>>,
            outputs: Vec<StreamId>,
            bus: Arc<StreamBus>,
            cancel: CancellationToken,
            ctx: StageContext,
        ) -> Result<(), StageError> {
            let Some(out) = outputs.first().cloned() else {
                return Err(StageError::Failed("packet_spit needs one output".into()));
            };
            let base = bus
                .list()
                .into_iter()
                .find(|s| s.id == out)
                .map(|s| s.provenance)
                .unwrap_or_else(|| Provenance {
                    source: ctx.source.clone(),
                    job: None,
                    channel: None,
                    span: Span {
                        start_ns: Timestamp(0),
                        end_ns: Timestamp(0),
                    },
                });
            for n in 1u64.. {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(StageError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                let prov = Provenance {
                    span: Span {
                        start_ns: Timestamp(n * 1_000_000),
                        end_ns: Timestamp(n * 1_000_000),
                    },
                    ..base.clone()
                };
                let payload = Payload::Packet {
                    link_type: LinkType::User0,
                    data: Arc::from(vec![0x8du8, 0x40, 0x62, 0x1d]),
                };
                bus.publish(Frame::new(out.clone(), prov, payload));
            }
            Ok(())
        }
    }

    /// A radio that tunes to exactly the band asked for, 20 MHz wide at most, counting
    /// its tunes.
    pub struct Radio {
        id: SourceId,
        caps: Capabilities,
        cur: Mutex<Option<Tuning>>,
        tunes: AtomicUsize,
        tx: broadcast::Sender<IqBlock>,
    }

    impl Radio {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                id: SourceId(RADIO.into()),
                caps: Capabilities {
                    tune_min_hz: Claim::Asserted(Hz(1_000_000)),
                    tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
                    max_bandwidth_hz: Claim::Asserted(Hz(20_000_000)),
                    formats: vec![SampleFormat::Cf32],
                    channels: 1,
                    rx: true,
                    tx: false,
                    remote: false,
                    push: false,
                    usable_fraction: Claim::Asserted(1.0),
                    depths: vec![],
                    sweep: None,
                },
                cur: Mutex::new(None),
                tunes: AtomicUsize::new(0),
                tx: broadcast::channel(1).0,
            })
        }

        /// How many times the radio has been tuned.
        pub fn tunes(&self) -> usize {
            self.tunes.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Port for Radio {
        fn id(&self) -> &SourceId {
            &self.id
        }
        fn capabilities(&self) -> &Capabilities {
            &self.caps
        }
        async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
            self.tunes.fetch_add(1, Ordering::SeqCst);
            *self.cur.lock().unwrap() = Some(t);
            Ok(t)
        }
        fn current(&self) -> Option<Tuning> {
            *self.cur.lock().unwrap()
        }
        fn subscribe(&self) -> IqReceiver {
            self.tx.subscribe()
        }
    }

    /// A `job_start` of `adsb_decode` on [`RADIO`] at 1090 MHz, 2.4 MHz wide, with
    /// `handler` and `needs`.
    pub fn start_op(handler: Option<&str>, needs: &[StreamKind]) -> Op {
        start_kind_op(
            JobKind::AdsbDecode,
            1_090_000_000,
            2_400_000,
            handler,
            needs,
        )
    }

    /// A `job_start` of `kind` on [`RADIO`] at `center_hz`, `bandwidth_hz` wide, with
    /// `handler` and `needs`.
    pub fn start_kind_op(
        kind: JobKind,
        center_hz: u64,
        bandwidth_hz: u64,
        handler: Option<&str>,
        needs: &[StreamKind],
    ) -> Op {
        let mut op = serde_json::json!({
            "op": "job_start", "kind": kind.name(), "source": RADIO,
            "center_hz": center_hz, "bandwidth_hz": bandwidth_hz,
            "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
        });
        if let Some(h) = handler {
            op["handler"] = h.into();
        }
        if !needs.is_empty() {
            op["needs"] = serde_json::to_value(needs).unwrap();
        }
        serde_json::from_value(op).expect("a job_start op")
    }

    /// The job [`start_op`] with `handler` and `needs` starts.
    pub async fn start(node: &Node, handler: Option<&str>, needs: &[StreamKind]) -> JobId {
        match node.apply(start_op(handler, needs)).await {
            Ok(OpResult::Job(id)) => id,
            r => panic!("adsb_decode start: {r:?}"),
        }
    }

    /// What [`start_op`] with `handler` and `needs` answers.
    pub async fn try_start(
        node: &Node,
        handler: Option<&str>,
        needs: &[StreamKind],
    ) -> Result<OpResult, OpError> {
        node.apply(start_op(handler, needs)).await
    }

    /// A `job_start` with `beside` naming `beside`, `handler` and `needs`, copying kind,
    /// source and band from the job's record (as the CLI and the page fill them), as JSON
    /// for a test to change.
    pub fn beside_op(
        node: &Node,
        beside: &JobId,
        handler: Option<&str>,
        needs: &[&str],
    ) -> serde_json::Value {
        let rec = node
            .job_list()
            .into_iter()
            .find(|r| &r.id == beside)
            .expect("the job beside is listed");
        serde_json::json!({
            "op": "job_start", "kind": rec.kind, "source": rec.source.0,
            "center_hz": rec.tuning.center_hz.0, "bandwidth_hz": rec.tuning.bandwidth_hz.0,
            "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
            "handler": handler, "needs": needs, "beside": beside.0,
        })
    }

    /// What [`beside_op`] answers.
    pub async fn start_beside(
        node: &Node,
        beside: &JobId,
        handler: Option<&str>,
        needs: &[&str],
    ) -> Result<OpResult, OpError> {
        let op = beside_op(node, beside, handler, needs);
        node.apply(serde_json::from_value(op).expect("a job_start op"))
            .await
    }
}

/// Poll `f` every 20 ms until it holds, panicking with `what` after `within`.
pub async fn until(what: &str, within: Duration, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + within;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
