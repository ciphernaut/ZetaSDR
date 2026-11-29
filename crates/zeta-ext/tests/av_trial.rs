//! The trial (spec 5.5) against a stand-in program (`fake_ffmpeg`) and devices the tests
//! name: what is recorded, what is never opened, the order, the cache and the choice.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use zeta_core::modes::av_file::{self, AvFile};
use zeta_core::modes::{ModeRegistry, ModesHandle};
use zeta_core::stage::{Stage, StageContext, StageRegistry};
use zeta_core::stream::{Frame, Payload, StreamBus, TransportContainer, VideoPart};
use zeta_core::ts_service::TsServiceStage;
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ext::av_decode::{AvDecodeStage, PictureRetry};
use zeta_ext::av_trial::{
    AvPolicy, AvRecord, AvTrials, BUSY, Choice, Device, DeviceSource, FREE, HostProbe,
    PipelineRecord, RESERVED, TrialsHandle,
};

/// A copy of the stand-in program in a directory of its own, so its behaviour and its
/// record of opened devices are this test's.
struct Fake {
    _dir: tempfile::TempDir,
    program: PathBuf,
}

impl Fake {
    fn new() -> Fake {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        for f in [
            "fake_ffmpeg",
            "fake_ffmpeg.py",
            "data/fake-h264.mp4",
            "data/fake-vp9.mp4",
            "data/fake-mjpeg.mp4",
        ] {
            std::fs::copy(here.join(f), dir.path().join(f)).unwrap();
        }
        let program = dir.path().join("fake_ffmpeg");
        Fake { _dir: dir, program }
    }

    /// Lines of `<encoder or *> <behaviour>`: see fake_ffmpeg.py.
    fn behave(&self, text: &str) {
        std::fs::write(self.program.with_extension("behaviour"), text).unwrap();
    }

    /// Every device path a run of the program was given.
    fn opened(&self) -> Vec<String> {
        self.lines("opened")
    }

    /// The arguments of every picture run, one line each.
    fn runs(&self) -> Vec<String> {
        self.lines("runs")
    }

    fn lines(&self, what: &str) -> Vec<String> {
        std::fs::read_to_string(self.program.with_extension(what))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    /// The built-in rows named, run by this program; each tried on `codecs` only, to keep
    /// the runs short.
    fn rows(&self, names: &[&str], codecs: &[&str]) -> Arc<AvFile> {
        let mut av = av_file::builtin().clone();
        av.programs = vec![self.program.display().to_string()];
        av.pipelines.retain(|r| names.contains(&r.name.as_str()));
        for row in &mut av.pipelines {
            let any = row.input["*"].clone();
            row.input = codecs
                .iter()
                .map(|c| (c.to_string(), any.clone()))
                .collect();
        }
        Arc::new(av)
    }
}

/// Devices as a test lists them: those whose node refuses to open, and their memory.
#[derive(Default)]
struct Devices {
    list: Vec<Device>,
    refuse: Vec<String>,
    memory: BTreeMap<String, (u64, u64)>,
    /// Every device the trial opened.
    asked: Mutex<Vec<String>>,
    /// Every device the trial read the memory of.
    read: Mutex<Vec<String>>,
    /// Every line the trials said to the operator, in place of the node's stderr.
    said: Mutex<Vec<String>>,
    /// Devices whose group the account joined after the process started.
    joined: Vec<String>,
}

impl Devices {
    fn touched(&self) -> Vec<String> {
        let mut all = self.asked.lock().unwrap().clone();
        all.extend(self.read.lock().unwrap().iter().cloned());
        all
    }
}

impl DeviceSource for Devices {
    fn devices(&self) -> Vec<Device> {
        self.list.clone()
    }
    fn memory(&self, d: &Device) -> Option<(u64, u64)> {
        self.read.lock().unwrap().push(d.path.clone());
        self.memory.get(&d.path).copied()
    }
    fn open(&self, d: &Device) -> std::io::Result<()> {
        self.asked.lock().unwrap().push(d.path.clone());
        if self.refuse.contains(&d.path) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
    fn say(&self, line: &str) {
        self.said.lock().unwrap().push(line.into());
    }
    fn joined_after_start(&self, d: &Device) -> bool {
        self.joined.contains(&d.path)
    }
}

/// Paths no host has, so nothing here could open a real device.
fn card(n: u32, driver: &str) -> Device {
    Device {
        path: format!("/dev/dri/renderD{n}"),
        driver: driver.into(),
        pci: Some(format!("0000:{:02x}:00.0", n - 190)),
        group: Some("render".into()),
    }
}

fn policy() -> AvPolicy {
    AvPolicy::default()
}

/// The record once the trials have finished.
async fn finished(t: &AvTrials, within: Duration) -> AvRecord {
    let until = Instant::now() + within;
    loop {
        let r = t.record();
        if r.probed.is_some() {
            return r;
        }
        assert!(
            Instant::now() < until,
            "trials not done in {within:?}: {r:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Trials run to the end.
async fn tried(
    av: Arc<AvFile>,
    policy: AvPolicy,
    state_dir: Option<PathBuf>,
    devices: Arc<Devices>,
) -> (Arc<AvTrials>, AvRecord) {
    let t = AvTrials::with_devices(av, policy, state_dir, devices);
    t.start();
    let r = finished(&t, Duration::from_secs(90)).await;
    (t, r)
}

fn pipeline<'a>(r: &'a AvRecord, row: &str, device: Option<&str>) -> &'a PipelineRecord {
    r.pipelines
        .iter()
        .find(|p| p.row == row && p.device.as_deref() == device)
        .unwrap_or_else(|| panic!("no {row} on {device:?} in {:#?}", r.pipelines))
}

fn state<'a>(r: &'a AvRecord, device: &str) -> &'a str {
    &r.devices.iter().find(|d| d.device == device).unwrap().state
}

/// A service picture naming `pipeline` started on `stage` with no input: its error, which
/// must come at once, before any program could run.
async fn refused(stage: AvDecodeStage, pipeline: &str) -> String {
    let bus = Arc::new(StreamBus::new(16));
    let source = SourceId("t".into());
    let prov = Provenance {
        source: source.clone(),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let input = bus.register(StreamKind::Ts, prov.clone());
    let outputs = vec![
        bus.register(StreamKind::Video, prov.clone()),
        bus.register(StreamKind::Video, prov.clone()),
        bus.register(StreamKind::Event, prov),
    ];
    let params = serde_json::json!({"service": 1, "name": "T", "video": true, "audio_pid": null,
        "picture": {"width": 640, "rate": "full", "pipeline": pipeline}});
    let ran = tokio::time::timeout(
        Duration::from_secs(10),
        stage.run(
            params,
            vec![bus.subscribe(&input).unwrap()],
            outputs,
            bus.clone(),
            CancellationToken::new(),
            StageContext::new(source),
        ),
    )
    .await
    .expect("refused at once");
    format!("{:?}", ran.expect_err("refused"))
}

/// The test multiplex: its service 1 has an H.264 picture.
const MULTIPLEX: &[u8] = include_bytes!("../../../modes/fixtures/tv-test.ts");

/// What a service's H.264 picture did on `stage`.
struct Shown {
    /// What the decoder noted in its context.
    notes: Vec<serde_json::Value>,
    /// The parts of the picture stream's frames, in order.
    parts: Vec<VideoPart>,
    /// How the decoder ended.
    ended: Result<(), String>,
}

/// Runs `ts_service` and `av_decode` over the test multiplex for the picture of its service
/// 1 (no sound), on the row `pipeline` names or else the one `stage` places it on, to the
/// end of the multiplex.
async fn shown(stage: AvDecodeStage, pipeline: Option<&str>) -> Shown {
    let bus = Arc::new(StreamBus::new(512));
    let source = SourceId("tv-test".into());
    let prov = Provenance {
        source: source.clone(),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let mux = bus.register(StreamKind::Ts, prov.clone());
    let single = bus.register(StreamKind::Ts, prov.clone());
    let picture = bus.register(StreamKind::Video, prov.clone());
    let thumb = bus.register(StreamKind::Video, prov.clone());
    let event = bus.register(StreamKind::Event, prov.clone());
    let mut pictures = bus.subscribe(&picture).unwrap();
    let parts = tokio::spawn(async move {
        let mut parts = Vec::new();
        loop {
            match pictures.recv().await {
                Ok(frame) => {
                    if let Payload::Video { part, .. } = &frame.payload {
                        parts.extend(part.clone());
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return parts,
            }
        }
    });
    let stop = CancellationToken::new();
    let (filter_rx, out, sender, cancel) = (
        bus.subscribe(&mux).unwrap(),
        single.clone(),
        bus.clone(),
        stop.clone(),
    );
    let ctx = StageContext::new(source.clone());
    let filter = tokio::spawn(async move {
        TsServiceStage::default()
            .run(
                serde_json::json!({"service": 1}),
                vec![filter_rx],
                vec![out],
                sender,
                cancel,
                ctx,
            )
            .await
    });
    let params = serde_json::json!({"service": 1, "name": "T", "video": true, "video_codec": "h264", "audio_pid": null,
        "picture": pipeline.map(|row| serde_json::json!({"width": 640, "rate": "full", "pipeline": row}))});
    let notes = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = StageContext::new(source);
    let noted = notes.clone();
    ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
    let (decoder_rx, sender, cancel) = (bus.subscribe(&single).unwrap(), bus.clone(), stop.clone());
    let outputs = vec![picture.clone(), thumb.clone(), event];
    let decoder = tokio::spawn(async move {
        stage
            .run(params, vec![decoder_rx], outputs, sender, cancel, ctx)
            .await
    });
    // In four parts over two seconds. The stand-in must be one that goes on to the end of
    // its input (`live`), since a program that ends before its input has failed.
    let packets: Vec<&[u8]> = MULTIPLEX.chunks(188).collect();
    for second in packets.chunks(packets.len().div_ceil(4)) {
        for chunk in second.chunks(50) {
            bus.publish(Frame::new(
                mux.clone(),
                prov.clone(),
                Payload::Ts {
                    container: TransportContainer::Mpegts,
                    gap: false,
                    data: Arc::from(chunk.concat()),
                },
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    bus.unregister(&mux);
    tokio::time::timeout(Duration::from_secs(10), filter)
        .await
        .expect("the filter ends with its input")
        .unwrap()
        .unwrap();
    bus.unregister(&single);
    let ended = tokio::time::timeout(Duration::from_secs(20), decoder)
        .await
        .expect("the decoder ends with its input")
        .unwrap()
        .map_err(|e| format!("{e:?}"));
    bus.unregister(&picture);
    bus.unregister(&thumb);
    let notes = notes.lock().unwrap().clone();
    Shown {
        notes,
        parts: parts.await.unwrap(),
        ended,
    }
}

/// An operator's `av` file of `rows` (JSON), run by `fake`.
fn operator_file(fake: &Fake, rows: serde_json::Value) -> String {
    serde_json::json!({"id": "mine", "name": "Mine", "kind": "av",
        "programs": [fake.program.display().to_string()], "pipelines": rows})
    .to_string()
}

/// The registry of the built-in rows with the operator's `file` over them.
fn registry_with(file: &str) -> Arc<ModeRegistry> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mine.json"), file).unwrap();
    Arc::new(ModeRegistry::load_with(
        &StageRegistry::new(),
        None,
        Some(dir.path()),
    ))
}

/// The built-in row `name` as JSON, renamed `to`.
fn row_json(name: &str, to: &str) -> serde_json::Value {
    let mut row = serde_json::to_value(av_file::builtin().row(name).unwrap()).unwrap();
    row["name"] = to.into();
    row
}

/// Where `t` places a picture of `codec`, named or not.
fn pick(t: &AvTrials, codec: &str, named: Option<&str>) -> Choice {
    t.choose(&t.rows(), codec, named, None)
        .unwrap()
        .expect("a place, without cheaper_than")
}

fn on(row: &str, device: Option<&str>) -> Choice {
    Choice {
        row: row.into(),
        device: device.map(String::from),
    }
}

const AMD: &str = "/dev/dri/renderD201";
const AMD2: &str = "/dev/dri/renderD202";
const NVIDIA: &str = "/dev/dri/renderD200";

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_encoder_that_will_not_open_is_recorded_in_words() {
    let fake = Fake::new();
    fake.behave("h264_vaapi refuse-device\n");
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu"), card(202, "amdgpu")],
        refuse: vec![AMD2.into()],
        ..Devices::default()
    });
    let state_dir = tempfile::tempdir().unwrap();
    let dir = Some(state_dir.path().to_path_buf());
    let (_t, r) = tried(fake.rows(&["vaapi"], &["h264"]), policy(), dir, devices).await;
    // Refusals the operator can cure (by adding the account to the group) are not kept:
    // the next start tries again.
    assert!(!state_dir.path().join("av-trial.json").exists());
    // The program refused it: the row is not ok, in words.
    let words = |d: &str| {
        format!(
            "the node's account may not open {d} (permission denied; the device belongs to group render)"
        )
    };
    let vaapi = pipeline(&r, "vaapi", Some(AMD));
    assert!(!vaapi.ok);
    assert_eq!(vaapi.reason.as_deref(), Some(words(AMD).as_str()));
    assert_eq!(state(&r, AMD), FREE);
    // The node could not open the other's node: the device says so, and no run had it.
    assert_eq!(state(&r, AMD2), words(AMD2));
    let other = pipeline(&r, "vaapi", Some(AMD2));
    assert_eq!(other.reason.as_deref(), Some(words(AMD2).as_str()));
    assert!(
        !fake.opened().iter().any(|d| d == AMD2),
        "{:?}",
        fake.opened()
    );
    assert!(fake.opened().iter().any(|d| d == AMD));
    assert_eq!(r.order, ["jpeg"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reserved_device_is_never_opened() {
    let fake = Fake::new();
    // The QSV row fails on a card of another make, as it would.
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\nh264_qsv fail no QSV device\n");
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        memory: [(NVIDIA.to_string(), (1, 100)), (AMD.to_string(), (1, 100))].into(),
        ..Devices::default()
    });
    let reserve = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let rows = fake.rows(&["jpeg", "vaapi", "nvenc", "qsv"], &["h264"]);
    let (_t, r) = tried(rows, reserve, None, devices.clone()).await;
    assert_eq!(state(&r, NVIDIA), RESERVED);
    assert_eq!(state(&r, AMD), FREE);
    // Not opened by a run, nor by the node, nor its memory read.
    assert!(
        !fake.opened().iter().any(|d| d == NVIDIA),
        "{:?}",
        fake.opened()
    );
    assert!(
        !devices.touched().iter().any(|d| d == NVIDIA),
        "{:?}",
        devices.touched()
    );
    // The NVIDIA row cannot name its card, so with one reserved it is not run at all.
    let nvenc = pipeline(&r, "nvenc", None);
    assert!(!nvenc.ok);
    assert!(
        nvenc.reason.as_deref().unwrap().contains("reserved"),
        "{nvenc:?}"
    );
    assert!(
        r.pipelines
            .iter()
            .all(|p| p.device.as_deref() != Some(NVIDIA))
    );
    let vaapi = pipeline(&r, "vaapi", Some(AMD));
    assert!(vaapi.ok, "{vaapi:?}");
    let qsv = pipeline(&r, "qsv", Some(AMD));
    assert!(!qsv.ok && qsv.reason.as_deref().unwrap().contains("no QSV device"));
    assert_eq!(r.order[0], "vaapi", "{:?}", r.order);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reserve_matches_path_pci_address_and_driver() {
    let fake = Fake::new();
    let amd = card(201, "amdgpu");
    for reserve in [
        amd.path.clone(),
        amd.pci.clone().unwrap(),
        amd.driver.clone(),
    ] {
        let devices = Arc::new(Devices {
            list: vec![amd.clone()],
            ..Devices::default()
        });
        let held = AvPolicy {
            reserve: vec![reserve.clone()],
            ..policy()
        };
        let (_t, r) = tried(
            fake.rows(&["vaapi"], &["h264"]),
            held,
            None,
            devices.clone(),
        )
        .await;
        assert_eq!(state(&r, AMD), RESERVED, "{reserve}");
        let vaapi = pipeline(&r, "vaapi", None);
        assert!(
            vaapi
                .reason
                .as_deref()
                .unwrap()
                .contains("reserved by the operator"),
            "{reserve}: {vaapi:?}"
        );
        assert!(devices.touched().is_empty(), "{reserve}");
    }
    assert!(fake.opened().is_empty(), "{:?}", fake.opened());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_trial_is_killed_and_recorded() {
    let fake = Fake::new();
    fake.behave("* hang\n");
    let state_dir = tempfile::tempdir().unwrap();
    let t = AvTrials::with_devices(
        fake.rows(&["jpeg"], &["h264"]),
        policy(),
        Some(state_dir.path().to_path_buf()),
        Arc::new(Devices::default()),
    );
    let began = Instant::now();
    t.start();
    assert!(began.elapsed() < Duration::from_millis(500), "start waited");
    // While it runs, a service is placed on jpeg.
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    let r = finished(&t, Duration::from_secs(25)).await;
    let jpeg = pipeline(&r, "jpeg", None);
    assert!(!jpeg.ok);
    let reason = jpeg.reason.as_deref().unwrap();
    assert!(reason.contains("did not finish in 20 s"), "{reason}");
    // A run killed at its deadline may finish another time: not kept.
    assert!(!state_dir.path().join("av-trial.json").exists());
    // Killed, not left behind: no process runs the stand-in any more.
    let me = fake.program.display().to_string();
    let left: Vec<String> = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|e| std::fs::read(e.ok()?.path().join("cmdline")).ok())
        .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
        .filter(|c| c.contains(&me))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_row_fails_at_under_1_5() {
    let fake = Fake::new();
    fake.behave("libx264 slow\n* ok 8\n");
    let (t, r) = tried(
        fake.rows(&["jpeg", "x264"], &["h264"]),
        policy(),
        None,
        Arc::new(Devices::default()),
    )
    .await;
    let x264 = pipeline(&r, "x264", None);
    assert!(!x264.ok, "{x264:?}");
    assert!(x264.sources["h264"].speed < 1.5, "{x264:?}");
    assert!(x264.reason.as_deref().unwrap().contains("1.5"), "{x264:?}");
    assert!(pipeline(&r, "jpeg", None).ok);
    assert_eq!(r.order, ["jpeg"]);
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
}

/// Rows of known cost: x264 the cheapest, then vp9, then jpeg.
fn costed(fake: &Fake) {
    fake.behave("libx264 ok 8 0.01\nlibvpx-vp9 ok 8 0.04\nmjpeg ok 8 0.08\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_order_is_by_measured_cpu_and_prefer_overrides() {
    let fake = Fake::new();
    costed(&fake);
    let rows = fake.rows(&["jpeg", "x264", "vp9"], &["h264"]);
    let none = Arc::new(Devices::default());
    let (t, r) = tried(rows.clone(), policy(), None, none.clone()).await;
    assert_eq!(r.order, ["x264", "vp9", "jpeg"], "{:#?}", r.pipelines);
    let cpu = |row: &str| pipeline(&r, row, None).sources["h264"].cpu;
    assert!(cpu("x264") < cpu("vp9") && cpu("vp9") < cpu("jpeg"));
    assert_eq!(pick(&t, "h264", None), on("x264", None));
    let prefer = AvPolicy {
        prefer: vec!["jpeg".into(), "vp9".into()],
        ..policy()
    };
    let (t, r) = tried(rows, prefer, None, none).await;
    assert_eq!(r.order, ["jpeg", "vp9", "x264"]);
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_device_is_left_out_unless_allowed() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        memory: [(AMD.to_string(), (95, 100))].into(),
        ..Devices::default()
    });
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    let (t, r) = tried(rows.clone(), policy(), None, devices.clone()).await;
    assert_eq!(state(&r, AMD), BUSY);
    assert!(pipeline(&r, "vaapi", Some(AMD)).ok);
    assert_eq!(r.order, ["jpeg"]);
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    let allowed = AvPolicy {
        busy_ok: true,
        ..policy()
    };
    let (t, r) = tried(rows, allowed, None, devices).await;
    assert_eq!(r.order, ["vaapi", "jpeg"]);
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cache_is_used_until_the_rows_change() {
    let fake = Fake::new();
    let state_dir = tempfile::tempdir().unwrap();
    let dir = Some(state_dir.path().to_path_buf());
    let none = Arc::new(Devices::default());
    let rows = fake.rows(&["jpeg"], &["h264"]);
    let (_t, first) = tried(rows.clone(), policy(), dir.clone(), none.clone()).await;
    assert!(pipeline(&first, "jpeg", None).ok);
    assert!(state_dir.path().join("av-trial.json").is_file());
    assert!(
        state_dir
            .path()
            .join("av-trial/h264-1920x1080.ts")
            .is_file()
    );
    // The same program, rows, devices and policy: the record is taken as it was, and no
    // trial runs (one would fail now).
    fake.behave("* fail boom\n");
    let t = AvTrials::with_devices(rows.clone(), policy(), dir.clone(), none.clone());
    assert_eq!(t.record(), first);
    t.start();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(t.record(), first);
    // Another policy is another record.
    let other = AvTrials::with_devices(
        rows.clone(),
        AvPolicy {
            busy_ok: true,
            ..policy()
        },
        dir.clone(),
        none.clone(),
    );
    assert_eq!(other.record().probed, None);
    // Changed rows: tried again.
    let mut changed = (*rows).clone();
    changed.pipelines[0].notes = Some("changed".into());
    let (_t, again) = tried(Arc::new(changed), policy(), dir, none).await;
    let jpeg = pipeline(&again, "jpeg", None);
    assert!(!jpeg.ok);
    assert!(jpeg.reason.as_deref().unwrap().contains("boom"), "{jpeg:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn choose_falls_back_to_jpeg() {
    let fake = Fake::new();
    fake.behave("* fail nope\n");
    let rows = fake.rows(&["jpeg", "x264", "vaapi"], &["h264"]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    // Before any trial: jpeg, and a named row as named.
    let t = AvTrials::with_devices(rows.clone(), policy(), None, devices.clone());
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    assert_eq!(pick(&t, "h264", Some("x264")), on("x264", None));
    // A named device row takes a device of its class the node may open, untried.
    assert_eq!(pick(&t, "h264", Some("vaapi")), on("vaapi", Some(AMD)));
    // Every row failed: jpeg still, and a named one is still held.
    let (t, r) = tried(rows.clone(), policy(), None, devices.clone()).await;
    assert!(r.pipelines.iter().all(|p| !p.ok), "{:#?}", r.pipelines);
    assert_eq!(r.order, ["jpeg"]);
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    assert_eq!(pick(&t, "mpeg2video", None), on("jpeg", None));
    assert_eq!(pick(&t, "h264", Some("vaapi")), on("vaapi", Some(AMD)));
    // With no trial, the order is --av-prefer, then jpeg, untried.
    let off = AvPolicy {
        no_trial: true,
        prefer: vec!["x264".into(), "nine".into()],
        ..policy()
    };
    let untouched = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let t = AvTrials::with_devices(rows, off, None, untouched.clone());
    t.start();
    assert_eq!(t.record().order, ["x264", "jpeg"]);
    assert_eq!(pick(&t, "h264", None), on("x264", None));
    assert_eq!(pick(&t, "h264", Some("vaapi")), on("vaapi", Some(AMD)));
    assert_eq!(t.av(true).await.probed, None);
    // Nothing was opened or read.
    assert!(untouched.touched().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn choose_skips_a_full_device() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu"), card(202, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(
        fake.rows(&["jpeg", "vaapi"], &["h264"]),
        policy(),
        None,
        devices,
    )
    .await;
    assert_eq!(r.order, ["vaapi", "jpeg"]);
    // Only H.264 was measured: a codec the trial did not measure (or a service whose codec
    // is not known) is never placed on the card.
    assert_eq!(pick(&t, "mpeg2video", None), on("jpeg", None));
    assert_eq!(pick(&t, "", None), on("jpeg", None));
    let first = pick(&t, "h264", None);
    assert_eq!(first, on("vaapi", Some(AMD)));
    let one = t.started(&first);
    // A second service on the same card would not start: it is full at one.
    let second = pick(&t, "h264", None);
    assert_eq!(second, first);
    drop(t.started(&second));
    assert_eq!(t.running_on(&second), 1);
    t.filled(&second);
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD2)));
    // After a failure on both cards, the next place is the CPU's.
    assert_eq!(
        t.next_after(&t.rows(), "h264", &[on("vaapi", Some(AMD2))]),
        on("jpeg", None)
    );
    let full = pipeline(&t.record(), "vaapi", Some(AMD)).clone();
    assert_eq!((full.running, full.full_at), (1, Some(1)));
    // When the first ends there is room again.
    drop(one);
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD)));
    assert_eq!(pipeline(&t.record(), "vaapi", Some(AMD)).running, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn choose_cheaper_than_never_returns_a_dearer_row() {
    let fake = Fake::new();
    costed(&fake);
    let (t, r) = tried(
        fake.rows(&["jpeg", "x264", "vp9"], &["h264"]),
        policy(),
        None,
        Arc::new(Devices::default()),
    )
    .await;
    assert_eq!(r.order, ["x264", "vp9", "jpeg"]);
    let cheaper = |than: &str| t.choose(&t.rows(), "h264", None, Some(than)).unwrap();
    assert_eq!(
        cheaper("jpeg"),
        Some(on("x264", None)),
        "{:#?}",
        r.pipelines
    );
    assert_eq!(cheaper("vp9"), Some(on("x264", None)));
    // Nothing is cheaper than the cheapest: stay.
    assert_eq!(cheaper("x264"), None);
    // With the cheapest full, nothing cheaper than vp9 has room: stay on vp9.
    let x264 = on("x264", None);
    let g = t.started(&x264);
    t.filled(&x264);
    assert_eq!(cheaper("vp9"), None);
    assert_eq!(cheaper("jpeg"), Some(on("vp9", None)));
    drop(g);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_device_row_on_reserved_cards_is_refused() {
    let fake = Fake::new();
    let rows = fake.rows(&["jpeg", "vaapi", "nvenc", "qsv"], &["h264"]);
    let devices = |list| {
        Arc::new(Devices {
            list,
            ..Devices::default()
        })
    };
    let reserving = |r: &[&str]| AvPolicy {
        reserve: r.iter().map(|s| s.to_string()).collect(),
        ..policy()
    };
    // Every NVIDIA card reserved: nvenc is refused in words, the AMD card's rows held.
    let t = AvTrials::with_devices(
        rows.clone(),
        reserving(&["nvidia"]),
        None,
        devices(vec![card(200, "nvidia"), card(201, "amdgpu")]),
    );
    let e = t
        .choose(&t.rows(), "h264", Some("nvenc"), None)
        .unwrap_err();
    assert!(
        e.starts_with("picture.pipeline nvenc: row nvenc cannot name its device")
            && e.contains("the operator has reserved nvidia (/dev/dri/renderD200)"),
        "{e}"
    );
    assert_eq!(pick(&t, "h264", Some("vaapi")), on("vaapi", Some(AMD)));
    assert_eq!(pick(&t, "h264", Some("jpeg")), on("jpeg", None));
    // Every render node of the class reserved: vaapi and qsv say so, not "no device given".
    let t = AvTrials::with_devices(
        rows.clone(),
        reserving(&["amdgpu"]),
        None,
        devices(vec![card(201, "amdgpu")]),
    );
    for row in ["vaapi", "qsv"] {
        let e = t.choose(&t.rows(), "h264", Some(row), None).unwrap_err();
        assert!(
            e.contains(&format!("picture.pipeline {row}"))
                && e.contains("reserved by the operator"),
            "{e}"
        );
    }
    // One of two NVIDIA cards reserved: nvenc cannot name the other, so it is refused.
    let t = AvTrials::with_devices(
        rows.clone(),
        reserving(&[NVIDIA]),
        None,
        devices(vec![card(200, "nvidia"), card(203, "nvidia")]),
    );
    let e = t
        .choose(&t.rows(), "h264", Some("nvenc"), None)
        .unwrap_err();
    assert!(
        e.contains("cannot name its device") && e.contains(NVIDIA),
        "{e}"
    );
    // No device of the class at all.
    let t = AvTrials::with_devices(rows, policy(), None, devices(vec![]));
    let e = t
        .choose(&t.rows(), "h264", Some("vaapi"), None)
        .unwrap_err();
    assert!(e.contains("no device of class drm_render"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_nvenc_on_a_reserved_card_runs_nothing() {
    let fake = Fake::new();
    let rows = fake.rows(&["jpeg", "nvenc"], &["h264"]);
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia")],
        ..Devices::default()
    });
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let handle = TrialsHandle::default();
    handle.set(AvTrials::with_devices(
        rows.clone(),
        held,
        None,
        devices.clone(),
    ));
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    let e = refused(stage, "nvenc").await;
    assert!(
        e.contains("picture.pipeline nvenc") && e.contains("reserved"),
        "{e}"
    );
    // No program ran, and no device was opened or read.
    assert!(fake.runs().is_empty(), "{:?}", fake.runs());
    assert!(fake.opened().is_empty());
    assert!(devices.touched().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_listing_is_not_cached() {
    let fake = Fake::new();
    fake.behave("-encoders fail\n");
    let state_dir = tempfile::tempdir().unwrap();
    let dir = Some(state_dir.path().to_path_buf());
    let none = Arc::new(Devices::default());
    let rows = fake.rows(&["jpeg"], &["h264"]);
    let (_t, r) = tried(rows.clone(), policy(), dir.clone(), none.clone()).await;
    let jpeg = pipeline(&r, "jpeg", None);
    assert!(
        !jpeg.ok && jpeg.reason.as_deref().unwrap().contains("-encoders"),
        "{jpeg:?}"
    );
    assert!(!state_dir.path().join("av-trial.json").exists());
    // The next start tries again, and a good record is kept.
    fake.behave("");
    let t = AvTrials::with_devices(rows.clone(), policy(), dir.clone(), none.clone());
    assert_eq!(t.record().probed, None, "nothing cached");
    t.start();
    let r = finished(&t, Duration::from_secs(90)).await;
    assert!(pipeline(&r, "jpeg", None).ok);
    assert!(state_dir.path().join("av-trial.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_account_is_part_of_the_cache_key() {
    let fake = Fake::new();
    let state_dir = tempfile::tempdir().unwrap();
    let dir = Some(state_dir.path().to_path_buf());
    let none = Arc::new(Devices::default());
    let rows = fake.rows(&["jpeg"], &["h264"]);
    let (_t, first) = tried(rows.clone(), policy(), dir.clone(), none.clone()).await;
    let path = state_dir.path().join("av-trial.json");
    let mut cache: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let account = cache["key"]["account"].clone();
    assert!(
        account["uid"].is_u64() && account["groups"].is_array(),
        "{account}"
    );
    // Taken while the account is the same.
    let t = AvTrials::with_devices(rows.clone(), policy(), dir.clone(), none.clone());
    assert_eq!(t.record(), first);
    // Another group list (the operator added the account to a device's group): tried again.
    cache["key"]["account"]["groups"]
        .as_array_mut()
        .unwrap()
        .push(4_000_000.into());
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    let t = AvTrials::with_devices(rows, policy(), dir, none);
    assert_eq!(t.record().probed, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_nvidia_cards_memory_is_not_read_while_another_is_reserved() {
    let fake = Fake::new();
    let other = "/dev/dri/renderD203";
    let full = [(other.to_string(), (95, 100))].into();
    // One of two reserved by path: the other is opened but its memory is not read (that
    // would attach both), so it counts as free.
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(203, "nvidia")],
        memory: full,
        ..Devices::default()
    });
    let held = AvPolicy {
        reserve: vec![NVIDIA.into()],
        ..policy()
    };
    let (_t, r) = tried(fake.rows(&["jpeg"], &["h264"]), held, None, devices.clone()).await;
    assert_eq!(state(&r, NVIDIA), RESERVED);
    assert_eq!(state(&r, other), FREE);
    assert!(
        devices.read.lock().unwrap().is_empty(),
        "{:?}",
        devices.read
    );
    assert_eq!(*devices.asked.lock().unwrap(), [other]);
    // With none reserved it is read, and found busy.
    let devices = Arc::new(Devices {
        list: vec![card(203, "nvidia")],
        memory: [(other.to_string(), (95, 100))].into(),
        ..Devices::default()
    });
    let (_t, r) = tried(
        fake.rows(&["jpeg"], &["h264"]),
        policy(),
        None,
        devices.clone(),
    )
    .await;
    assert_eq!(state(&r, other), BUSY);
    assert_eq!(*devices.read.lock().unwrap(), [other]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_added_by_a_reload_is_judged_as_it_will_run() {
    let fake = Fake::new();
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        ..Devices::default()
    });
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let modes = ModesHandle::default();
    modes.set(registry_with(&operator_file(&fake, serde_json::json!([]))));
    let t = AvTrials::following(modes.clone(), held, None, devices.clone());
    // As loaded: qsv is on the AMD card; there is no row mynv.
    assert_eq!(pick(&t, "h264", Some("qsv")), on("qsv", Some(AMD)));
    assert!(t.choose(&t.rows(), "h264", Some("mynv"), None).is_err());
    // A reload adds a copy of nvenc under another name (no $device), and moves qsv to the
    // NVIDIA class.
    let mut qsv = row_json("qsv", "qsv");
    qsv["device"] = "nvidia".into();
    let file = operator_file(&fake, serde_json::json!([row_json("nvenc", "mynv"), qsv]));
    modes.set(registry_with(&file));
    assert!(
        t.rows().row("mynv").is_some(),
        "the trials read the reloaded rows"
    );
    let e = t.choose(&t.rows(), "h264", Some("mynv"), None).unwrap_err();
    assert!(
        e.contains("row mynv cannot name its device") && e.contains(NVIDIA),
        "{e}"
    );
    let e = t.choose(&t.rows(), "h264", Some("qsv"), None).unwrap_err();
    assert!(
        e.contains("no device of class nvidia the node may open"),
        "{e}"
    );
    // The stage, reading the same registry, refuses the new row before any program runs.
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::deferred(modes).with_trials(handle);
    let e = refused(stage, "mynv").await;
    assert!(e.contains("row mynv cannot name its device"), "{e}");
    assert!(fake.runs().is_empty(), "{:?}", fake.runs());
    assert!(fake.opened().is_empty());
    assert!(devices.touched().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_that_cannot_name_its_device_waits_for_no_reservation() {
    let fake = Fake::new();
    // An operator's VAAPI row with no $device: ffmpeg would open the first render node.
    let mut rows = (*fake.rows(&["jpeg"], &["h264"])).clone();
    let mut myva = av_file::builtin().row("vaapi").unwrap().clone();
    myva.name = "myva".into();
    for args in myva.input.values_mut() {
        for a in args.iter_mut() {
            *a = a.replace(":$device", "");
        }
    }
    rows.pipelines.push(myva);
    let rows = Arc::new(rows);
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let words = |e: &str| {
        e.contains("row myva cannot name its device")
            && e.contains("the operator has reserved nvidia (/dev/dri/renderD200)")
    };
    // The only device is the reserved one: not tried, not opened, not read.
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia")],
        ..Devices::default()
    });
    let (t, r) = tried(rows.clone(), held.clone(), None, devices.clone()).await;
    let myva = pipeline(&r, "myva", None);
    assert!(
        !myva.ok && words(myva.reason.as_deref().unwrap()),
        "{myva:?}"
    );
    assert!(devices.touched().is_empty(), "{:?}", devices.touched());
    assert!(!fake.runs().iter().any(|r| r.contains("h264_vaapi")));
    assert!(words(
        &t.choose(&t.rows(), "h264", Some("myva"), None).unwrap_err()
    ));
    // With an AMD card free beside it, still not: the program's pick is not the class's.
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(rows, held, None, devices).await;
    let myva = pipeline(&r, "myva", None);
    assert!(
        !myva.ok && words(myva.reason.as_deref().unwrap()),
        "{myva:?}"
    );
    assert!(!fake.runs().iter().any(|r| r.contains("h264_vaapi")));
    assert!(fake.opened().is_empty());
    assert!(words(
        &t.choose(&t.rows(), "h264", Some("myva"), None).unwrap_err()
    ));
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_trial_never_places_on_a_reserved_card() {
    let fake = Fake::new();
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    // --av-no-trial --av-prefer vaapi, its only card reserved: jpeg, and nothing touched.
    let off = |reserve: &str| AvPolicy {
        reserve: vec![reserve.into()],
        prefer: vec!["vaapi".into()],
        no_trial: true,
        ..policy()
    };
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let t = AvTrials::with_devices(rows.clone(), off("amdgpu"), None, devices.clone());
    t.start();
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    assert!(t.choose(&t.rows(), "h264", Some("vaapi"), None).is_err());
    assert!(devices.touched().is_empty());
    // One of two cards reserved: the other.
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu"), card(202, "amdgpu")],
        ..Devices::default()
    });
    let t = AvTrials::with_devices(rows, off(AMD), None, devices.clone());
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD2)));
    assert!(devices.touched().is_empty());
    assert!(fake.runs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_stage_before_its_trials_refuses_a_device_row() {
    let fake = Fake::new();
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    // The node's handle, not set yet: no reservation is known.
    let stage = AvDecodeStage::new(rows).with_trials(TrialsHandle::default());
    let e = refused(stage, "vaapi").await;
    assert!(e.contains("picture trials are not set yet"), "{e}");
    assert!(fake.runs().is_empty(), "{:?}", fake.runs());
}

/// The built-in `vaapi` row as `name`, with its input for every codec replaced by `input`
/// (a list per codec).
fn vaapi_as(name: &str, input: &[(&str, &[&str])]) -> av_file::AvRow {
    let mut row = av_file::builtin().row("vaapi").unwrap().clone();
    row.name = name.into();
    row.input = input
        .iter()
        .map(|(c, a)| (c.to_string(), a.iter().map(|s| s.to_string()).collect()))
        .collect();
    row
}

/// `fake`'s rows `names` (on H.264), with `extra` rows after them.
fn rows_with(fake: &Fake, names: &[&str], extra: Vec<av_file::AvRow>) -> Arc<AvFile> {
    let mut rows = (*fake.rows(names, &["h264"])).clone();
    rows.pipelines.extend(extra);
    Arc::new(rows)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_row_is_judged_on_the_arguments_it_runs() {
    let fake = Fake::new();
    // $device in the H.264 input only: any other codec runs `-hwaccel vaapi` bare.
    let split = vaapi_as(
        "split",
        &[
            ("h264", &["-hwaccel", "vaapi", "-hwaccel_device", "$device"]),
            ("*", &["-hwaccel", "vaapi"]),
        ],
    );
    let rows = rows_with(&fake, &["jpeg"], vec![split]);
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        ..Devices::default()
    });
    let t = AvTrials::with_devices(rows.clone(), held.clone(), None, devices.clone());
    // For H.264 the vector that runs names its device: held on the AMD card.
    assert_eq!(
        t.choose(&t.rows(), "h264", Some("split"), None).unwrap(),
        Some(on("split", Some(AMD)))
    );
    // For MPEG-2, or a codec not known, the bare vector would run: refused.
    for codec in ["mpeg2video", ""] {
        let e = t.choose(&t.rows(), codec, Some("split"), None).unwrap_err();
        assert!(
            e.contains("row split cannot name its device"),
            "{codec}: {e}"
        );
    }
    // A trial runs every source it claims: it is not tried at all.
    let (_t, r) = tried(rows, held, None, devices).await;
    let split = pipeline(&r, "split", None);
    assert!(
        split
            .reason
            .as_deref()
            .unwrap()
            .contains("cannot name its device"),
        "{split:?}"
    );
    assert!(fake.opened().is_empty(), "{:?}", fake.opened());
    assert!(!fake.runs().iter().any(|r| r.contains("h264_vaapi")));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_check_refuses_a_run_that_names_another_device() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    // It names $device, so it passes the rule, but it also opens the reserved card by path.
    let pinned = vaapi_as(
        "pinned",
        &[(
            "*",
            &[
                "-hwaccel",
                "vaapi",
                "-hwaccel_device",
                "/dev/dri/renderD200",
                "-metadata",
                "note=$device",
            ],
        )],
    );
    let rows = rows_with(&fake, &["jpeg"], vec![pinned]);
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        ..Devices::default()
    });
    // The trial does not start it.
    let (t, r) = tried(rows.clone(), held, None, devices).await;
    let pinned = pipeline(&r, "pinned", Some(AMD));
    assert!(!pinned.ok);
    let reason = pinned.reason.as_deref().unwrap();
    assert!(
        reason.contains("name another device") && reason.contains("not started"),
        "{reason}"
    );
    assert!(fake.opened().is_empty(), "{:?}", fake.opened());
    assert!(!fake.runs().iter().any(|r| r.contains("renderD200")));
    // Nor does a service naming it, at the point its program would start.
    let handle = TrialsHandle::default();
    handle.set(t);
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    let e = refused(stage, "pinned").await;
    assert!(e.contains("name another device"), "{e}");
    assert!(fake.opened().is_empty(), "{:?}", fake.opened());
    assert!(!fake.runs().iter().any(|r| r.contains("renderD200")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reservation_that_matches_nothing_is_said_and_still_holds() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    // A device row with no $device: VAAPI's own pick.
    let myva = vaapi_as("myva", &[("*", &["-hwaccel", "vaapi"])]);
    let rows = rows_with(&fake, &["jpeg", "vaapi"], vec![myva]);
    // A misspelt driver: it matches no device.
    let typo = AvPolicy {
        reserve: vec!["nvida".into()],
        ..policy()
    };
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let state = tempfile::tempdir().unwrap();
    let dir = Some(state.path().to_path_buf());
    let (t, r) = tried(rows.clone(), typo.clone(), dir.clone(), devices.clone()).await;
    const NOTE: &str =
        "--av-reserve nvida matches no device; found: /dev/dri/renderD201 (amdgpu, 0000:0b:00.0)";
    assert_eq!(r.notes, [NOTE]);
    // Said to the operator on stderr when the trial runs, once.
    let said = |d: &Devices| d.said.lock().unwrap().clone();
    assert_eq!(said(&devices), [format!("zeta: av trial: {NOTE}")]);
    // Said again at a start that takes the cache, and at one that runs no trial.
    let again = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let cached = AvTrials::with_devices(rows.clone(), typo.clone(), dir.clone(), again.clone());
    assert!(cached.record().probed.is_some(), "the cache was not taken");
    assert_eq!(said(&again), [format!("zeta: av: {NOTE}")]);
    let off = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let no_trial = AvPolicy {
        no_trial: true,
        ..typo.clone()
    };
    AvTrials::with_devices(rows.clone(), no_trial, None, off.clone());
    assert_eq!(said(&off), [format!("zeta: av: {NOTE}")]);
    // A reservation that matches says nothing.
    let quiet = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let matching = AvPolicy {
        reserve: vec!["amdgpu".into()],
        no_trial: true,
        ..policy()
    };
    AvTrials::with_devices(rows, matching, None, quiet.clone());
    assert!(said(&quiet).is_empty(), "{:?}", said(&quiet));
    // The rows that cannot name their device are still held back.
    let myva = pipeline(&r, "myva", None);
    let reason = myva.reason.as_deref().unwrap();
    assert!(
        reason.contains("row myva cannot name its device")
            && reason.contains("nvida (matching no device found)"),
        "{reason}"
    );
    assert!(t.choose(&t.rows(), "h264", Some("myva"), None).is_err());
    // A row that names its device runs on the card the typo did not reserve.
    assert!(pipeline(&r, "vaapi", Some(AMD)).ok);
    for run in fake.runs().iter().filter(|r| r.contains("h264_vaapi")) {
        assert!(run.contains(AMD), "{run}");
    }
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reloaded_class_is_never_placed_on_the_old_device() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n* fail nope\n");
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let modes = ModesHandle::default();
    modes.set(registry_with(&operator_file(&fake, serde_json::json!([]))));
    let t = AvTrials::following(modes.clone(), policy(), None, devices);
    t.start();
    let r = finished(&t, Duration::from_secs(120)).await;
    assert!(pipeline(&r, "vaapi", Some(AMD)).ok, "{:#?}", r.pipelines);
    assert_eq!(pick(&t, "h264", None), on("vaapi", Some(AMD)));
    // A reload moves vaapi to the NVIDIA class: the measured record on the AMD card no
    // longer places it, and there is no NVIDIA card.
    let mut vaapi = row_json("vaapi", "vaapi");
    vaapi["device"] = "nvidia".into();
    modes.set(registry_with(&operator_file(
        &fake,
        serde_json::json!([vaapi]),
    )));
    assert_eq!(pick(&t, "h264", None), on("jpeg", None));
    let e = t
        .choose(&t.rows(), "h264", Some("vaapi"), None)
        .unwrap_err();
    assert!(e.contains("no device of class nvidia"), "{e}");
}

/// The guard lets a placed service start: the last check passes the arguments a device row
/// really runs, and its program opens the free card alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_placed_service_starts_on_the_free_card_while_another_is_reserved() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    let held = AvPolicy {
        reserve: vec!["nvidia".into()],
        ..policy()
    };
    let devices = Arc::new(Devices {
        list: vec![card(200, "nvidia"), card(201, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(rows.clone(), held, None, devices.clone()).await;
    assert_eq!(state(&r, NVIDIA), RESERVED);
    assert!(pipeline(&r, "vaapi", Some(AMD)).ok, "{:#?}", r.pipelines);
    assert_eq!(r.order.first().map(String::as_str), Some("vaapi"));
    let trial_runs = fake.runs().len();
    // The service's own program: the canned picture, then on until its input ends.
    fake.behave("h264_vaapi live 2 0.01\n");
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    // Unnamed: the trials place it.
    let run = shown(stage, None).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let placed: Vec<_> = run.notes.iter().filter_map(|n| n.get("pipeline")).collect();
    assert_eq!(
        placed,
        [&serde_json::json!({"row": "vaapi", "device": AMD, "rate": "full"})],
        "{:?}",
        run.notes
    );
    assert!(
        run.notes.iter().all(|n| n.get("pipeline_failed").is_none()),
        "{:?}",
        run.notes
    );
    // Its program was started, once, on the arguments the guard passed: the vaapi row's,
    // from the service's own input, naming the free card.
    let runs = fake.runs();
    assert_eq!(runs.len(), trial_runs + 1, "{runs:#?}");
    let service = runs.last().unwrap();
    assert!(
        service.contains("-c:v h264_vaapi")
            && service.contains(&format!("-init_hw_device vaapi=va:{AMD} "))
            && !service.contains("-hwaccel")
            && service.contains("pipe:0")
            && service.contains("tcp://127.0.0.1:"),
        "{service}"
    );
    // And it gave pictures: an init, then pieces from a key one.
    assert!(
        matches!(run.parts.first(), Some(VideoPart::Init { mime, .. }) if mime.contains("avc1.")),
        "{:?}",
        run.parts.first()
    );
    assert!(run.parts.get(1).is_some_and(|p| p.is_key()));
    assert!(run.parts.len() > 25, "{} parts", run.parts.len());
    // Nothing, in the trial or the service, was given or asked of the reserved card.
    let opened = fake.opened();
    assert!(opened.len() > 1, "{opened:?}");
    assert!(opened.iter().all(|d| d == AMD), "{opened:?}");
    assert!(runs.iter().all(|r| !r.contains(NVIDIA)), "{runs:#?}");
    assert!(!devices.touched().contains(&NVIDIA.to_string()));
    // The service is over: nothing is left running on the card.
    let vaapi = t.record();
    assert_eq!(pipeline(&vaapi, "vaapi", Some(AMD)).running, 0);
}

/// What a service with sound did on `stage` ([`served`]).
struct Served {
    notes: Vec<serde_json::Value>,
    /// The picture stream's parts, in order (an init, a key, a delta), with the stream each
    /// came on.
    parts: Vec<(VideoPart, zeta_core::types::StreamId)>,
    /// When each of `parts` was released, wall nanoseconds.
    part_at: Vec<u64>,
    /// The sound frames' spans, in nanoseconds.
    sound: Vec<(u64, u64)>,
    /// The events of the job's event stream.
    events: Vec<serde_json::Value>,
    /// When each event was published, wall nanoseconds.
    event_at: Vec<u64>,
    ended: Result<(), String>,
}

impl Served {
    /// The `picture` events: (state, row).
    fn picture_events(&self) -> Vec<(String, String)> {
        self.events
            .iter()
            .filter(|e| e["type"] == "picture")
            .map(|e| {
                (
                    e["state"].as_str().unwrap_or_default().to_string(),
                    e["row"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// The `picture` events of `state`: (row, rate, why).
    fn picture_events_of(&self, state: &str) -> Vec<(String, String, String)> {
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
        self.events
            .iter()
            .filter(|e| e["type"] == "picture" && e["state"] == state)
            .map(|e| (text(&e["row"]), text(&e["rate"]), text(&e["why"])))
            .collect()
    }

    /// The `pipeline` notes, in order: (row, rate).
    fn placed(&self) -> Vec<(String, String)> {
        self.notes
            .iter()
            .filter_map(|n| n.get("pipeline"))
            .map(|p| {
                (
                    p["row"].as_str().unwrap_or_default().to_string(),
                    p["rate"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// The rows of the `pipeline` notes, in order.
    fn pipelines(&self) -> Vec<String> {
        self.notes
            .iter()
            .filter_map(|n| n.get("pipeline"))
            .map(|p| p["row"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn failed(&self) -> Vec<&serde_json::Value> {
        self.notes
            .iter()
            .filter_map(|n| n.get("pipeline_failed"))
            .collect()
    }

    /// The `picture` notes, in order.
    fn picture_notes(&self) -> Vec<String> {
        self.notes
            .iter()
            .filter_map(|n| n.get("picture")?.as_str().map(String::from))
            .collect()
    }

    /// Breaks in the sound: consecutive frames more than 1 ms apart.
    fn sound_breaks(&self) -> usize {
        self.sound_breaks_at().len()
    }

    /// Each break in the sound: (ms after the first frame, its length in ms).
    fn sound_breaks_at(&self) -> Vec<(u64, u64)> {
        self.sound
            .windows(2)
            .filter(|w| w[1].0.abs_diff(w[0].1) > 1_000_000)
            .map(|w| {
                (
                    (w[0].1 - self.sound[0].0) / 1_000_000,
                    w[1].0.abs_diff(w[0].1) / 1_000_000,
                )
            })
            .collect()
    }

    /// The times between consecutive pictures that are over a second, in seconds, and how
    /// many pictures came after the last of them.
    fn picture_stops(&self) -> (Vec<f64>, usize) {
        let mut stops = Vec::new();
        let mut after = self.part_at.len();
        for (k, w) in self.part_at.windows(2).enumerate() {
            let gap = w[1].saturating_sub(w[0]) as f64 / 1e9;
            if gap > 1.0 {
                stops.push(gap);
                after = self.part_at.len() - (k + 1);
            }
        }
        (stops, after)
    }

    /// The `picture` notes as written, the removals (`null`) too.
    fn picture_written(&self) -> Vec<Option<String>> {
        self.notes
            .iter()
            .filter_map(|n| n.get("picture"))
            .map(|p| p.as_str().map(String::from))
            .collect()
    }

    /// The states of the `picture` events but the first `started`.
    fn acted(&self) -> Vec<String> {
        self.picture_events()
            .into_iter()
            .skip(1)
            .map(|(state, _)| state)
            .collect()
    }
}

/// What goes wrong with a service's feed ([`served_fed`]).
#[derive(Default, Clone, Copy)]
struct Fault {
    /// Every n-th packet of the picture's PID (256) is flagged as damaged in reception: the
    /// service's filter drops them and says so.
    flag_every: Option<usize>,
    /// Nothing at all is fed between these seconds.
    stall: Option<(u32, u32)>,
    /// The picture's PID carries nothing between these seconds; the rest flows (the tables
    /// ten times a second, as a multiplex sends them, however thin this one is spread). Its
    /// packets are numbered on from where they stopped, so the input shows no damage.
    quiet: Option<(u32, u32)>,
    /// The picture's packets are scrambled between these seconds.
    scrambled: Option<(u32, u32)>,
    /// From this second on the feed comes in lumps this many ms apart, not every 5 ms. (Not
    /// from the start: the stand-in's sound keeps its own time whatever it is fed, so a
    /// start in lumps sets the pacer's offset as no real program's sound would.)
    lumps: Option<(u32, u32)>,
}

/// Runs `ts_service` and `av_decode` over the test multiplex for service 1 with its sound
/// (PID 257), fed evenly over `seconds`, its picture on the row `pipeline` names or else the
/// one `stage` places it on. The stand-in makes the sound (see fake_ffmpeg.py).
async fn served(stage: AvDecodeStage, pipeline: Option<&str>, seconds: u32) -> Served {
    served_passes(stage, pipeline, seconds, 1).await
}

/// As [`served`], the multiplex `passes` times end to end over the `seconds`: its clock
/// steps back between them, as a looping source's does, and the stage restarts its programs.
async fn served_passes(
    stage: AvDecodeStage,
    pipeline: Option<&str>,
    seconds: u32,
    passes: usize,
) -> Served {
    served_with(stage, pipeline, seconds, passes, true).await
}

/// As [`served_passes`]; without sound (a picture-only service) when `with_sound` is false.
async fn served_with(
    stage: AvDecodeStage,
    pipeline: Option<&str>,
    seconds: u32,
    passes: usize,
    with_sound: bool,
) -> Served {
    let picture =
        pipeline.map(|row| serde_json::json!({"width": 640, "rate": "full", "pipeline": row}));
    served_as(stage, picture, seconds, passes, with_sound).await
}

/// As [`served_with`], the service's `picture` as given (`None`: `null`, the node's choice).
async fn served_as(
    stage: AvDecodeStage,
    asked: Option<serde_json::Value>,
    seconds: u32,
    passes: usize,
    with_sound: bool,
) -> Served {
    served_flagged(stage, asked, seconds, passes, with_sound, None).await
}

/// As [`served_as`], every `flag_every`-th packet of the picture's PID (256) flagged as
/// damaged in reception, when given: the service's filter drops them and says so.
async fn served_flagged(
    stage: AvDecodeStage,
    asked: Option<serde_json::Value>,
    seconds: u32,
    passes: usize,
    with_sound: bool,
    flag_every: Option<usize>,
) -> Served {
    let fault = Fault {
        flag_every,
        ..Fault::default()
    };
    served_fed(stage, asked, seconds, passes, with_sound, fault).await
}

/// As [`served_as`], the feed at `fault`.
async fn served_fed(
    stage: AvDecodeStage,
    asked: Option<serde_json::Value>,
    seconds: u32,
    passes: usize,
    with_sound: bool,
    fault: Fault,
) -> Served {
    let flag_every = fault.flag_every;
    let bus = Arc::new(StreamBus::new(4096));
    let source = SourceId("tv-test".into());
    let prov = Provenance {
        source: source.clone(),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let mux = bus.register(StreamKind::Ts, prov.clone());
    let single = bus.register(StreamKind::Ts, prov.clone());
    let picture = bus.register(StreamKind::Video, prov.clone());
    let thumb = bus.register(StreamKind::Video, prov.clone());
    let sound = bus.register(StreamKind::Audio, prov.clone());
    let event = bus.register(StreamKind::Event, prov.clone());
    let collect = |mut rx: tokio::sync::broadcast::Receiver<Frame>| {
        tokio::spawn(async move {
            let mut got = Vec::new();
            loop {
                match rx.recv().await {
                    Ok(frame) => got.push(frame),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        panic!("lagged {n}")
                    }
                    Err(_) => return got,
                }
            }
        })
    };
    let pictures = collect(bus.subscribe(&picture).unwrap());
    let sounds = collect(bus.subscribe(&sound).unwrap());
    let events = collect(bus.subscribe(&event).unwrap());
    let stop = CancellationToken::new();
    let (filter_rx, out, sender, cancel) = (
        bus.subscribe(&mux).unwrap(),
        single.clone(),
        bus.clone(),
        stop.clone(),
    );
    let ctx = StageContext::new(source.clone());
    let filter = tokio::spawn(async move {
        TsServiceStage::default()
            .run(
                serde_json::json!({"service": 1}),
                vec![filter_rx],
                vec![out],
                sender,
                cancel,
                ctx,
            )
            .await
    });
    let params = serde_json::json!({"service": 1, "name": "T", "video": true,
        "video_codec": "h264", "audio_pid": with_sound.then_some(257), "picture": asked});
    let notes = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = StageContext::new(source);
    let noted = notes.clone();
    ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
    let (decoder_rx, sender, cancel) = (bus.subscribe(&single).unwrap(), bus.clone(), stop.clone());
    let mut outputs = vec![picture.clone(), thumb.clone()];
    if with_sound {
        outputs.push(sound.clone());
    }
    outputs.push(event.clone());
    let decoder = tokio::spawn(async move {
        stage
            .run(params, vec![decoder_rx], outputs, sender, cancel, ctx)
            .await
    });
    // The multiplex, spread evenly over the time: the stand-ins read their input away and
    // keep their own time, until it ends.
    let mut picture_packets = 0;
    let owned: Vec<Vec<u8>> = MULTIPLEX
        .chunks(188)
        .cycle()
        .take(MULTIPLEX.len() / 188 * passes)
        .map(|p| {
            let mut p = p.to_vec();
            if u16::from_be_bytes([p[1] & 0x1f, p[2]]) == 256 {
                picture_packets += 1;
                if flag_every.is_some_and(|n| picture_packets % n == 0) {
                    p[1] |= 0x80;
                }
            }
            p
        })
        .collect();
    let packets: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
    // In 5 ms slots, as a live source feeds: input wins the feed loop's wait every few ms.
    // The multiplex is spread over the whole time (but a stall's), so the service is fed for
    // as long as it runs: its programs are judged only on what they are fed.
    let slots = seconds as usize * 200;
    let start = tokio::time::Instant::now();
    let within = |span: Option<(u32, u32)>, k: usize| {
        span.is_some_and(|(from, to)| (from as usize * 200..to as usize * 200).contains(&k))
    };
    let fed_slots = (0..slots).filter(|k| !within(fault.stall, *k)).count();
    let pid = |p: &[u8]| u16::from_be_bytes([p[1] & 0x1f, p[2]]);
    let publish = |data: &mut Vec<u8>| {
        if data.is_empty() {
            return;
        }
        bus.publish(Frame::new(
            mux.clone(),
            prov.clone(),
            Payload::Ts {
                container: TransportContainer::Mpegts,
                gap: false,
                data: Arc::from(std::mem::take(data)),
            },
        ));
    };
    let lump = |k: usize| match fault.lumps {
        Some((from, ms)) if k >= from as usize * 200 => ms as usize / 5,
        _ => 1,
    };
    let (mut n, mut counter, mut data) = (0, 0u8, Vec::new());
    for k in 0..slots {
        tokio::time::sleep_until(start + Duration::from_millis(5) * k as u32).await;
        if within(fault.stall, k) {
            continue;
        }
        let slot = &packets[n * packets.len() / fed_slots..(n + 1) * packets.len() / fed_slots];
        n += 1;
        let quiet = within(fault.quiet, k);
        for p in slot {
            if pid(p) != 256 {
                data.extend_from_slice(p);
                continue;
            }
            if quiet {
                continue;
            }
            let mut p = p.to_vec();
            if fault.quiet.is_some() && p[3] & 0x10 != 0 {
                counter = (counter + 1) & 0x0f;
                p[3] = (p[3] & 0xf0) | counter;
            }
            if within(fault.scrambled, k) {
                p[3] |= 0x80;
            }
            data.extend_from_slice(&p);
        }
        if quiet && k % 20 == 0 {
            let table = packets.iter().find(|p| pid(p) == 0).expect("a PAT");
            data.extend_from_slice(table);
        }
        if k % lump(k) == 0 {
            publish(&mut data);
        }
    }
    publish(&mut data);
    tokio::time::sleep_until(start + Duration::from_secs(seconds.into())).await;
    bus.unregister(&mux);
    tokio::time::timeout(Duration::from_secs(10), filter)
        .await
        .expect("the filter ends with its input")
        .unwrap()
        .unwrap();
    bus.unregister(&single);
    let ended = tokio::time::timeout(Duration::from_secs(30), decoder)
        .await
        .expect("the decoder ends with its input")
        .unwrap()
        .map_err(|e| format!("{e:?}"));
    for s in [&picture, &thumb, &sound, &event] {
        bus.unregister(s);
    }
    let (parts, part_at) = pictures
        .await
        .unwrap()
        .into_iter()
        .filter_map(|f| match f.payload {
            Payload::Video { part: Some(p), .. } => {
                Some(((p, f.stream.clone()), f.provenance.span.start_ns.0))
            }
            _ => None,
        })
        .unzip();
    let sound = sounds
        .await
        .unwrap()
        .into_iter()
        .map(|f| (f.provenance.span.start_ns.0, f.provenance.span.end_ns.0))
        .collect();
    let (events, event_at) = events
        .await
        .unwrap()
        .into_iter()
        .filter_map(|f| match f.payload {
            Payload::Event(v) => Some((v, f.provenance.span.start_ns.0)),
            _ => None,
        })
        .unzip();
    let notes = notes.lock().unwrap().clone();
    Served {
        notes,
        parts,
        part_at,
        sound,
        events,
        event_at,
        ended,
    }
}

/// Short waits, so a test sees several restarts.
fn quick() -> PictureRetry {
    PictureRetry {
        backoff: [100, 200, 400].map(Duration::from_millis),
        recovered_after: Duration::from_secs(30),
    }
}

/// A stage on `fake`'s rows `names` (H.264 only), placing by trials of `policy` that never
/// run (`--av-no-trial`: the order is `prefer`, then `jpeg`), with `retry`.
fn untried_stage(
    fake: &Fake,
    names: &[&str],
    prefer: &[&str],
    retry: PictureRetry,
) -> AvDecodeStage {
    let rows = fake.rows(names, &["h264"]);
    let policy = AvPolicy {
        prefer: prefer.iter().map(|s| s.to_string()).collect(),
        no_trial: true,
        ..policy()
    };
    let handle = TrialsHandle::default();
    handle.set(AvTrials::with_devices(
        rows.clone(),
        policy,
        None,
        Arc::new(Devices::default()),
    ));
    AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(retry)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_program_that_dies_is_restarted_and_the_sound_never_stops() {
    let fake = Fake::new();
    // The first run dies a second and a half in; the next lives.
    fake.behave("libx264@1 die-after 1500 the fake encoder died\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 6).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    // Noted once, in the program's words; the job went on.
    let failed = run.failed();
    assert_eq!(failed.len(), 1, "{:?}", run.notes);
    assert_eq!(failed[0]["row"], "x264");
    assert!(
        failed[0]["reason"]
            .as_str()
            .unwrap()
            .contains("the fake encoder died"),
        "{:?}",
        failed[0]
    );
    assert_eq!(run.pipelines(), ["x264", "x264"], "{:?}", run.notes);
    assert_eq!(
        run.picture_events(),
        [
            ("started".into(), "x264".into()),
            ("failed".into(), "x264".into()),
            ("started".into(), "x264".into()),
        ]
    );
    // A new init, then a key, on the same stream.
    let parts: Vec<&VideoPart> = run.parts.iter().map(|(p, _)| p).collect();
    let inits: Vec<usize> = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| matches!(p, VideoPart::Init { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(inits.len(), 2, "{parts:?}");
    assert!(parts[inits[1] + 1].is_key());
    // Each program its own generation, carried by its init and every key after it.
    let generations: Vec<Option<u64>> = parts.iter().map(|p| p.generation()).collect();
    assert_eq!(generations[inits[0]], Some(1));
    assert_eq!(generations[inits[1]], Some(2));
    for (i, g) in generations.iter().enumerate() {
        if let Some(g) = g {
            assert_eq!(*g, if i < inits[1] { 1 } else { 2 }, "piece {i}: {parts:?}");
        }
    }
    assert!(run.parts.iter().all(|(_, s)| *s == run.parts[0].1));
    // The sound never stopped: one run of contiguous spans through it all.
    assert!(run.sound.len() > 200, "{} sound frames", run.sound.len());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
    // Only the picture's program ran again.
    assert_eq!(fake.lines("sound-runs").len(), 1);
    assert_eq!(fake.runs().len(), 2, "{:#?}", fake.runs());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_deaths_in_a_row_move_the_picture_to_the_next_row() {
    let fake = Fake::new();
    fake.behave("libx264 die-after 300 the fake encoder died\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], quick());
    let run = served(stage, None, 6).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let started = |row: &str| ("started".to_string(), row.to_string());
    let failed = |row: &str| ("failed".to_string(), row.to_string());
    // The first run and three restarts, each dying; then the next row, which lives.
    assert_eq!(
        run.picture_events(),
        [
            started("x264"),
            failed("x264"),
            started("x264"),
            failed("x264"),
            started("x264"),
            failed("x264"),
            started("x264"),
            failed("x264"),
            started("jpeg"),
        ]
    );
    assert_eq!(run.pipelines(), ["x264", "x264", "x264", "x264", "jpeg"]);
    assert_eq!(run.failed().len(), 4);
    assert!(
        run.picture_notes().iter().any(|n| n.contains("jpeg")),
        "{:?}",
        run.picture_notes()
    );
    assert_eq!(run.sound_breaks(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_device_is_not_used_again_until_a_trial() {
    let fake = Fake::new();
    let trial_behaviour = "h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n";
    fake.behave(trial_behaviour);
    // A second row on the same card, as an operator's file might add.
    let other = vaapi_as(
        "vaapi2",
        &[(
            "h264",
            &[
                "$skip",
                "-init_hw_device",
                "vaapi=va:$device",
                "-filter_hw_device",
                "va",
            ],
        )],
    );
    let rows = rows_with(&fake, &["jpeg", "vaapi"], vec![other]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(rows.clone(), policy(), None, devices).await;
    assert!(pipeline(&r, "vaapi2", Some(AMD)).ok, "{:#?}", r.pipelines);
    let first = r.order.first().cloned().unwrap();
    assert!(first.starts_with("vaapi"), "{:?}", r.order);
    let trial_runs = fake.runs().len();
    // On the service, the card's context is lost two and a half seconds in (past the start).
    fake.behave(
        "h264_vaapi die-after 2500 amdgpu: The CS has cancelled because the context is lost. This context is innocent.\nmjpeg clock\n",
    );
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(quick());
    let run = served(stage, None, 6).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    // Straight to the next row off the card, not back to it, nor to the other row on it.
    assert_eq!(run.pipelines(), [first.as_str(), "jpeg"], "{:?}", run.notes);
    let on_card = fake.runs()[trial_runs..]
        .iter()
        .filter(|r| r.contains(AMD))
        .count();
    assert_eq!(on_card, 1, "{:#?}", fake.runs());
    // The record says so for every row on the card, and another service is not placed there.
    let record = t.record();
    for row in ["vaapi", "vaapi2"] {
        let p = pipeline(&record, row, Some(AMD));
        assert!(!p.ok, "{row}");
        assert!(
            p.reason
                .as_deref()
                .is_some_and(|r| r.contains("context is lost")),
            "{row}: {:?}",
            p.reason
        );
    }
    assert_eq!(pick(&t, "h264", None), Choice::jpeg());
    // A trial tries both again, and the card is placed on once more.
    fake.behave(trial_behaviour);
    t.av(true).await;
    let record = t.record();
    assert!(pipeline(&record, "vaapi", Some(AMD)).ok);
    assert!(pipeline(&record, "vaapi2", Some(AMD)).ok);
    assert_eq!(pick(&t, "h264", None).device.as_deref(), Some(AMD));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_pipeline_is_retried_not_moved() {
    let fake = Fake::new();
    fake.behave("libx264 die-after 300 the fake encoder died\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &[], quick());
    let run = served(stage, Some("x264"), 6).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let rows = run.pipelines();
    // Past the three tries, still on its row, at the last wait.
    assert!(rows.len() >= 6, "{rows:?}");
    assert!(rows.iter().all(|r| r == "x264"), "{rows:?}");
    assert!(run.failed().len() >= 6);
    let notes = run.picture_notes();
    assert!(
        notes.iter().any(|n| n.contains("picture.pipeline")),
        "{notes:?}"
    );
    assert_eq!(run.sound_breaks(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_that_cannot_be_made_at_all_leaves_the_sound_playing() {
    let fake = Fake::new();
    fake.behave("* die-after 200 the fake encoder died\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], quick());
    let run = served(stage, None, 7).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert_eq!(
        run.pipelines(),
        [
            "x264", "x264", "x264", "x264", "jpeg", "jpeg", "jpeg", "jpeg"
        ]
    );
    let notes = run.picture_notes();
    assert!(
        notes.last().is_some_and(
            |n| n.starts_with("none (jpeg exited: ") && n.contains("the fake encoder died")
        ),
        "{notes:?}"
    );
    assert_eq!(
        run.picture_events().last(),
        Some(&("none".to_string(), "jpeg".to_string()))
    );
    // The sound played on to the end.
    assert!(run.sound.len() > 300, "{} sound frames", run.sound.len());
    assert_eq!(run.sound_breaks(), 0);
}

#[test]
fn the_words_of_a_lost_device_are_known() {
    use zeta_ext::av_trial::device_lost;
    for words in [
        "amdgpu: The CS has cancelled because the context is lost. This context is innocent.",
        "amdgpu: VRAM is lost due to GPU reset!",
        "[h264_vaapi @ 0x1] Failed to end picture encode issue: 23 (internal encoding error).",
        "vk: device lost",
        "ring vcn_dec_0 timeout, signaled seq=1",
    ] {
        assert!(device_lost(words), "{words}");
    }
    for words in [
        "the fake encoder died",
        "Packet corrupt (stream = 0, dts = 1)",
        "timeout before the ring",
        "error during decoding, then a timeout",
        "a string with a timeout",
        "the ringtimeout",
    ] {
        assert!(!device_lost(words), "{words}");
    }
    // A program's tail, taken line by line: `during` on one line and `timeout` on the next
    // are not a ring's timeout, even where the lines are shown joined.
    let tail = ["error during decoding", "connection timeout"];
    assert!(!tail.iter().any(|l| device_lost(l)));
    assert!(!device_lost(&tail.join("; ")));
    let tail = [
        "[h264 @ 0x1] error during decoding",
        "amdgpu: ring vcn_enc_0.0 timeout, signaled seq=1, emitted seq=2",
    ];
    assert!(tail.iter().any(|l| device_lost(l)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clock_step_whose_picture_does_not_start_again_costs_the_sound_nothing() {
    let fake = Fake::new();
    // The first run lives to the clock's step back; the run after the step dies at once;
    // the next lives.
    fake.behave(
        "libx264@1 clock\nlibx264@2 fail the fake encoder would not start\nlibx264 clock\nmjpeg clock\n",
    );
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], quick());
    let run = served_passes(stage, None, 8, 2).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let restarts = run
        .notes
        .iter()
        .rev()
        .find_map(|n| n.get("pacer")?.get("restarts")?.as_u64())
        .unwrap_or(0);
    assert_eq!(restarts, 1, "{:?}", run.notes);
    let started = |row: &str| ("started".to_string(), row.to_string());
    assert_eq!(
        run.picture_events(),
        [
            started("x264"),
            started("x264"),
            ("failed".into(), "x264".into()),
            started("x264"),
        ]
    );
    assert_eq!(run.failed().len(), 1);
    // The sound was restarted with the picture and played on: one break, at the step.
    assert!(run.sound_breaks() <= 1, "{} breaks", run.sound_breaks());
    let step = run.sound.len() / 2;
    assert!(run.sound.len() > 300, "{} sound frames", run.sound.len());
    assert!(run.sound[step..].len() > 100);
    assert_eq!(fake.lines("sound-runs").len(), 2);
}

/// A dying program's last words are read once its stderr has ended, not only what was read
/// when it exited: here they reach stderr 100 ms after the program has gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_words_of_a_program_are_read_after_it_exits() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let (t, _) = tried(rows.clone(), policy(), None, devices).await;
    fake.behave(
        "h264_vaapi die-then-say 2500 amdgpu: The CS has cancelled because the context is lost.\nmjpeg clock\n",
    );
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(quick());
    let run = served(stage, None, 5).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert_eq!(run.pipelines(), ["vaapi", "jpeg"], "{:?}", run.notes);
    assert!(
        run.failed()[0]["reason"]
            .as_str()
            .is_some_and(|r| r.contains("context is lost")),
        "{:?}",
        run.failed()
    );
    assert!(!pipeline(&t.record(), "vaapi", Some(AMD)).ok);
}

/// A picture's death is reported within the stderr wait's bound (half a second) of its exit,
/// even while a child of the program holds its stderr open for two seconds and input comes
/// every 5 ms (each of which begins the stage's wait for an exit again).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_is_reported_at_its_bound_whatever_holds_stderr() {
    let fake = Fake::new();
    fake.behave(
        "libx264@1 die-holding 1500 2000 the fake encoder died\nlibx264 clock\nmjpeg clock\n",
    );
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 6).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let at = |state: &str| {
        run.events
            .iter()
            .zip(&run.event_at)
            .find(|(e, _)| e["type"] == "picture" && e["state"] == state)
            .map(|(_, at)| *at)
            .unwrap_or_else(|| panic!("no {state} event: {:?}", run.events))
    };
    let after = (at("failed") - at("started")) as f64 / 1e9;
    eprintln!("the death was reported {after:.2} s after the start (it died 1.5 s in)");
    // It died 1.5 s after it began (plus its own start); the child held stderr 2 s more.
    assert!(after < 2.8, "reported {after:.2} s after the start");
    assert_eq!(run.failed().len(), 1);
}

/// The trials of `fake`'s rows jpeg and vaapi on one AMD card, run (vaapi first).
async fn on_the_card(fake: &Fake) -> (Arc<AvTrials>, Arc<AvFile>) {
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(rows.clone(), policy(), None, devices).await;
    assert_eq!(r.order.first().map(String::as_str), Some("vaapi"));
    (t, rows)
}

/// The runs since `from` that name the card.
fn on_card_since(fake: &Fake, from: usize) -> usize {
    fake.runs()[from..]
        .iter()
        .filter(|r| r.contains(AMD))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_on_a_device_another_lost_moves_without_reopening_it() {
    let fake = Fake::new();
    let (t, rows) = on_the_card(&fake).await;
    // This service's program dies in words of its own, after another service lost the card.
    fake.behave("h264_vaapi die-after 2500 the fake encoder died\nmjpeg clock\n");
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(quick());
    let run = tokio::spawn(served(stage, None, 6));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let marked = fake.runs().len();
    t.lost(&on("vaapi", Some(AMD)), "amdgpu: the context is lost");
    let run = run.await.unwrap();
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert_eq!(on_card_since(&fake, marked), 0, "{:#?}", fake.runs());
    assert_eq!(run.pipelines(), ["vaapi", "jpeg"], "{:?}", run.notes);
    assert!(
        run.picture_notes()
            .iter()
            .any(|n| n.contains("its device lost") && n.ends_with("moves to jpeg")),
        "{:?}",
        run.picture_notes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_row_waits_for_its_lost_device_and_runs_again_after_a_trial() {
    let fake = Fake::new();
    let (t, rows) = on_the_card(&fake).await;
    fake.behave("h264_vaapi die-after 2500 the fake encoder died\nmjpeg clock\n");
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(quick());
    let run = tokio::spawn(served(stage, Some("vaapi"), 10));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let marked = fake.runs().len();
    t.lost(&on("vaapi", Some(AMD)), "amdgpu: the context is lost");
    // It dies 2.5 s in, and then waits: nothing opens the card, though it asks every 0.4 s.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(on_card_since(&fake, marked), 0, "{:#?}", fake.runs());
    // A trial clears the card, and the named row starts on it again by itself.
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    t.av(true).await;
    let tried = fake.runs().len();
    fake.behave("h264_vaapi clock\n");
    let until = Instant::now() + Duration::from_secs(3);
    while on_card_since(&fake, tried) == 0 {
        assert!(
            Instant::now() < until,
            "not started again: {:#?}",
            fake.runs()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let run = run.await.unwrap();
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let notes = run.picture_notes();
    assert!(
        notes.iter().any(|n| n
            == "vaapi waits for /dev/dri/renderD201 (lost: amdgpu: the context is lost; a new trial clears it)"),
        "{notes:?}"
    );
    let rows = run.pipelines();
    assert!(
        rows.len() >= 2 && rows.iter().all(|r| r == "vaapi"),
        "{rows:?}"
    );
    assert!(
        run.picture_events()
            .contains(&("waiting".to_string(), "vaapi".to_string()))
    );
}

/// A named row attached on a card another service has lost opens nothing until a trial has
/// cleared the card: with sound, the sound starts alone and plays; without, nothing starts
/// and the job runs on, waiting. Either way the picture starts by itself after the trial.
async fn attached_on_a_lost_card(with_sound: bool) {
    let fake = Fake::new();
    let (t, rows) = on_the_card(&fake).await;
    fake.behave("h264_vaapi clock\nmjpeg clock\n");
    t.lost(&on("vaapi", Some(AMD)), "amdgpu: the context is lost");
    let marked = fake.runs().len();
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows)
        .with_trials(handle)
        .with_retry(quick());
    let run = tokio::spawn(served_with(stage, Some("vaapi"), 8, 1, with_sound));
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(on_card_since(&fake, marked), 0, "{:#?}", fake.runs());
    assert_eq!(fake.lines("sound-runs").len(), usize::from(with_sound));
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    t.av(true).await;
    let tried = fake.runs().len();
    fake.behave("h264_vaapi clock\n");
    let until = Instant::now() + Duration::from_secs(3);
    while on_card_since(&fake, tried) == 0 {
        assert!(Instant::now() < until, "not started: {:#?}", fake.runs());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let run = run.await.unwrap();
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(
        run.picture_notes().iter().any(|n| n
            == "vaapi waits for /dev/dri/renderD201 (lost: amdgpu: the context is lost; a new trial clears it)"),
        "{:?}",
        run.picture_notes()
    );
    let events = run.picture_events();
    assert_eq!(
        events.first(),
        Some(&("waiting".to_string(), "vaapi".to_string()))
    );
    assert!(events.contains(&("started".to_string(), "vaapi".to_string())));
    if with_sound {
        assert!(run.sound.len() > 300, "{} sound frames", run.sound.len());
        assert_eq!(run.sound_breaks(), 0);
    } else {
        assert!(run.sound.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_row_attached_on_a_lost_card_waits_with_its_sound_playing() {
    attached_on_a_lost_card(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_picture_only_row_attached_on_a_lost_card_waits() {
    attached_on_a_lost_card(false).await;
}

/// `next_after` passes over every row on a lost device: a placed picture whose restart finds
/// both cards lost goes to the CPU, and neither card is opened again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_whose_cards_are_all_lost_goes_to_the_cpu() {
    let fake = Fake::new();
    fake.behave("h264_vaapi ok 8 0.01\nmjpeg ok 8 0.05\n");
    let rows = fake.rows(&["jpeg", "vaapi"], &["h264"]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu"), card(202, "amdgpu")],
        ..Devices::default()
    });
    let (t, r) = tried(rows.clone(), policy(), None, devices).await;
    assert!(pipeline(&r, "vaapi", Some(AMD)).ok && pipeline(&r, "vaapi", Some(AMD2)).ok);
    // Its program dies 2.5 s in (past the start), in words of its own; its restart, a second later, is
    // where both cards are found lost.
    fake.behave("h264_vaapi die-after 2500 the fake encoder died\nmjpeg clock\n");
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    let run = tokio::spawn(served(stage, None, 7));
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    let marked = fake.runs().len();
    t.lost(&on("vaapi", Some(AMD)), "amdgpu: the context is lost");
    t.lost(&on("vaapi", Some(AMD2)), "amdgpu: the context is lost");
    let run = run.await.unwrap();
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let since = &fake.runs()[marked..];
    assert!(
        since.iter().all(|r| !r.contains(AMD) && !r.contains(AMD2)),
        "{since:#?}"
    );
    let rows = run.pipelines();
    assert_eq!(rows.last().map(String::as_str), Some("jpeg"), "{rows:?}");
    // Moved without a run there: the words say it was not started.
    let notes = run.picture_notes();
    assert!(
        notes
            .iter()
            .any(|n| n.contains("was not started, its device lost")
                && n.ends_with("moves to jpeg")
                && !n.contains("exited")),
        "{notes:?}"
    );
}

/// The record holds a row `row` on the CPU.
fn has_row(r: &AvRecord, row: &str) -> bool {
    r.pipelines.iter().any(|p| p.row == row)
}

/// Poll `t`'s record until `done` holds of it, for at most `within`.
async fn until_record(
    t: &AvTrials,
    within: Duration,
    done: impl Fn(&AvRecord) -> bool,
) -> AvRecord {
    let until = Instant::now() + within;
    loop {
        let r = t.record();
        if done(&r) {
            return r;
        }
        assert!(Instant::now() < until, "not in {within:?}: {r:#?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_trials_follow_a_reload_that_changes_the_picture_rows() {
    let fake = Fake::new();
    fake.behave("libx264 ok 8 0.01\nmjpeg ok 8 0.05\n* fail nope\n");
    let devices = Arc::new(Devices::default());
    let modes = ModesHandle::default();
    let file = |rows: serde_json::Value| registry_with(&operator_file(&fake, rows));
    modes.set(file(serde_json::json!([])));
    let t = AvTrials::following(modes.clone(), policy(), None, devices);
    t.start();
    let first = finished(&t, Duration::from_secs(120)).await;
    assert_eq!(pick(&t, "h264", None), on("x264", None));
    let runs = fake.runs().len();
    // A reload that leaves the picture rows as they were tries nothing.
    modes.set(file(serde_json::json!([])));
    t.rows_reloaded();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(t.record(), first);
    assert_eq!(fake.runs().len(), runs);
    // A reload that adds a row: measured again in the background. Meanwhile the record
    // says so (`probed` null) and services are still placed by the last measured one.
    modes.set(file(serde_json::json!([row_json("x264", "x264b")])));
    t.rows_reloaded();
    assert_eq!(t.record().probed, None);
    assert_eq!(pick(&t, "h264", None), on("x264", None));
    // A second change while that runs is tried once it ends.
    modes.set(file(serde_json::json!([
        row_json("x264", "x264b"),
        row_json("x264", "x264c")
    ])));
    t.rows_reloaded();
    let again = until_record(&t, Duration::from_secs(120), |r| {
        r.probed.is_some() && has_row(r, "x264c")
    })
    .await;
    assert!(pipeline(&again, "x264b", None).ok, "{:#?}", again.pipelines);
    assert!(pipeline(&again, "x264c", None).ok, "{:#?}", again.pipelines);
    // Once: nothing more runs after the record that holds the rows as they are.
    let runs = fake.runs().len();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(fake.runs().len(), runs, "{:#?}", fake.runs());
    assert_eq!(t.record().probed, again.probed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_tries_nothing_where_no_trial_was_started() {
    let fake = Fake::new();
    let modes = ModesHandle::default();
    let file = |rows: serde_json::Value| registry_with(&operator_file(&fake, rows));
    modes.set(file(serde_json::json!([])));
    // A one-shot command's trials (never started), and a node's with --av-no-trial.
    let one_shot = AvTrials::following(modes.clone(), policy(), None, Arc::new(Devices::default()));
    let off = AvTrials::following(
        modes.clone(),
        AvPolicy {
            no_trial: true,
            ..policy()
        },
        None,
        Arc::new(Devices::default()),
    );
    off.start();
    modes.set(file(serde_json::json!([row_json("x264", "x264b")])));
    one_shot.rows_reloaded();
    off.rows_reloaded();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(fake.runs().is_empty(), "{:#?}", fake.runs());
    for t in [&one_shot, &off] {
        let r = t.record();
        assert_eq!(r.probed, None);
        assert!(r.pipelines.iter().all(|p| !p.ok), "{:#?}", r.pipelines);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_says_when_the_process_predates_the_accounts_group() {
    let fake = Fake::new();
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu"), card(202, "amdgpu")],
        refuse: vec![AMD.into(), AMD2.into()],
        joined: vec![AMD2.into()],
        ..Devices::default()
    });
    let (_t, r) = tried(fake.rows(&["vaapi"], &["h264"]), policy(), None, devices).await;
    let words = |d: &str, late: &str| {
        format!(
            "the node's account may not open {d} (permission denied; the device belongs to \
             group render{late})"
        )
    };
    // Not in the group: only the refusal.
    assert_eq!(state(&r, AMD), words(AMD, ""));
    // In it by the group database, not by this process: restart.
    let late = "; the account is in that group but this process was started before it joined; \
                restart the node's service manager or log in again";
    assert_eq!(state(&r, AMD2), words(AMD2, late));
    assert_eq!(
        pipeline(&r, "vaapi", Some(AMD2)).reason.as_deref(),
        Some(words(AMD2, late).as_str())
    );
}

/// A picture the host cannot keep up with (the stand-in at half of real time) steps down to
/// half rate within the first fifteen seconds: its program alone starts again, at half
/// rate (its arguments say so), the context's `picture` says where and why, a `stepped`
/// event is published, and the sound never breaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_picture_steps_down_and_says_why() {
    let fake = Fake::new();
    fake.behave("libx264@1 crawl 0.5\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 15).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let notes = run.picture_notes();
    eprintln!(
        "picture notes {notes:?}; events {:?}",
        run.picture_events_of("stepped")
    );
    assert!(
        notes.iter().any(
            |n| n.starts_with("x264 at half rate (x264 on the CPU kept 0.")
                && n.ends_with(" of real time)")
        ),
        "{notes:?}"
    );
    let stepped = run.picture_events_of("stepped");
    assert_eq!(stepped.len(), 1, "{:?}", run.events);
    assert!(
        !run.notes.iter().any(|n| n.get("reception").is_some()),
        "the input was clean"
    );
    assert_eq!(
        (stepped[0].0.as_str(), stepped[0].1.as_str()),
        ("x264", "half")
    );
    assert!(stepped[0].2.contains("of real time"), "{stepped:?}");
    let placed = run.placed();
    assert_eq!(
        placed,
        [
            ("x264".to_string(), "full".to_string()),
            ("x264".into(), "half".into())
        ],
        "{:?}",
        run.notes
    );
    // The program alone ran again, at half rate.
    let runs = fake.runs();
    assert_eq!(runs.len(), 2, "{runs:#?}");
    assert!(!runs[0].contains("select=not(mod(n"), "{}", runs[0]);
    assert!(runs[1].contains("select=not(mod(n"), "{}", runs[1]);
    assert_eq!(fake.lines("sound-runs").len(), 1);
    assert!(run.sound.len() > 500, "{} sound frames", run.sound.len());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
}

/// A picture whose row and rate the service names cannot step or move: it drops pictures
/// there, and the context's `picture` says so; nothing starts again, and the sound plays on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_rate_drops_pictures_and_says_so() {
    let fake = Fake::new();
    fake.behave("libx264 crawl 0.5\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &[], PictureRetry::default());
    let run = served(stage, Some("x264"), 12).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let notes = run.picture_notes();
    assert!(
        notes.iter().any(
            |n| n.starts_with("x264 at full rate, held, dropping pictures (0.")
                && n.ends_with(" of real time)")
        ),
        "{notes:?}"
    );
    // Said once when it began, not every few seconds while it lasts.
    assert_eq!(run.picture_events_of("held").len(), 1, "{:?}", run.events);
    let held_notes = notes.iter().filter(|n| n.contains("held")).count();
    assert_eq!(held_notes, 1, "{notes:?}");
    assert!(run.picture_events_of("stepped").is_empty());
    assert!(run.picture_events_of("moved").is_empty());
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
}

/// Trials as the stand-in measures them, the service's own runs behaving as `service`
/// says: x264 first (`prefer`), then vp9 (5 % cheaper), then jpeg (far cheaper).
async fn measured(fake: &Fake, prefer: &[&str], service: &str) -> (Arc<AvTrials>, Arc<AvFile>) {
    fake.behave(&format!(
        "libx264 ok 2 0.40\nlibvpx-vp9 ok 2 0.38\nmjpeg ok 2 0.05\n{service}"
    ));
    let rows = fake.rows(&["jpeg", "x264", "vp9"], &["h264"]);
    let policy = AvPolicy {
        prefer: prefer.iter().map(|s| s.to_string()).collect(),
        ..policy()
    };
    let (t, r) = tried(rows.clone(), policy, None, Arc::new(Devices::default())).await;
    eprintln!(
        "order {:?}; costs {:?}",
        r.order,
        r.pipelines
            .iter()
            .map(|p| (p.row.clone(), p.sources.get("h264").map(|s| s.cpu)))
            .collect::<Vec<_>>()
    );
    (t, rows)
}

/// A picture held at key pictures only that keeps under real time moves to a row the trial
/// measured at least a quarter cheaper (jpeg), passing over one measured only a little
/// cheaper (vp9, earlier in the order); at the rate it holds, its sound unbroken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_at_its_lowest_step_moves_only_to_a_row_a_quarter_cheaper() {
    let fake = Fake::new();
    let (t, rows) = measured(
        &fake,
        &["x264", "vp9"],
        "libx264:service crawl 0.4\nlibvpx-vp9:service clock\nmjpeg:service clock\n",
    )
    .await;
    let r = t.record();
    assert_eq!(r.order, ["x264", "vp9", "jpeg"], "{r:#?}");
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    let keys = serde_json::json!({"width": 640, "rate": "keys", "pipeline": null});
    let run = served_as(stage, Some(keys), 14, 1, true).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert_eq!(
        run.placed(),
        [
            ("x264".to_string(), "keys".to_string()),
            ("jpeg".into(), "keys".into())
        ],
        "{:?}",
        run.notes
    );
    let moved = run.picture_events_of("moved");
    assert_eq!(moved.len(), 1, "{:?}", run.events);
    assert_eq!(moved[0].0, "jpeg");
    let notes = run.picture_notes();
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("jpeg at key pictures only (x264 on the CPU kept 0.")),
        "{notes:?}"
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
}

/// A service placed while the first trials ran is on jpeg; once they finish it moves, once,
/// to the row they measured cheaper (x264), its sound unbroken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_placed_while_the_trials_ran_moves_once_they_finish() {
    let fake = Fake::new();
    // The trial finds x264 far cheaper than jpeg; the service's runs keep real time.
    fake.behave("libx264 ok 2 0.05\nmjpeg ok 2 0.40\nlibx264:service clock\nmjpeg:service clock\n");
    let rows = fake.rows(&["jpeg", "x264"], &["h264"]);
    let t = AvTrials::with_devices(rows.clone(), policy(), None, Arc::new(Devices::default()));
    let handle = TrialsHandle::default();
    handle.set(t.clone());
    let stage = AvDecodeStage::new(rows).with_trials(handle);
    let service = tokio::spawn(served(stage, None, 14));
    // The service starts first, while nothing is measured; then the trials run.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    t.start();
    let r = finished(&t, Duration::from_secs(60)).await;
    assert_eq!(r.order.first().map(String::as_str), Some("x264"), "{r:#?}");
    let run = service.await.unwrap();
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert_eq!(run.pipelines(), ["jpeg", "x264"], "{:?}", run.notes);
    let moved = run.picture_events_of("moved");
    assert_eq!(moved.len(), 1, "{:?}", run.events);
    assert_eq!(moved[0].0, "x264");
    assert!(
        moved[0]
            .2
            .contains("the trials measured x264 cheaper than jpeg"),
        "{moved:?}"
    );
    // On its first row now: no `picture` words left.
    assert!(
        run.notes
            .iter()
            .rev()
            .find_map(|n| n.get("picture"))
            .is_none_or(|p| p.is_null()),
        "{:?}",
        run.notes
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
}

/// A picture that falls behind on a card another service joined a few seconds before, and
/// moves off it, finds the card full at the services left on it: none more is placed there
/// until the next trial.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_off_a_card_another_service_just_joined_finds_the_card_full() {
    let fake = Fake::new();
    // The trial: the card dearer than jpeg (so jpeg is the cheaper row), placed first by
    // `prefer`. The first service's run on the card crawls; the second's keeps time.
    fake.behave(
        "h264_vaapi@4 crawl 0.4\nh264_vaapi:service clock\nmjpeg:service clock\n\
         h264_vaapi ok 2 0.40\nmjpeg ok 2 0.05\n",
    );
    let rows = rows_with(&fake, &["jpeg", "vaapi"], vec![]);
    let devices = Arc::new(Devices {
        list: vec![card(201, "amdgpu")],
        ..Devices::default()
    });
    let policy = AvPolicy {
        prefer: vec!["vaapi".into()],
        ..policy()
    };
    let (t, r) = tried(rows.clone(), policy, None, devices).await;
    assert_eq!(r.order.first().map(String::as_str), Some("vaapi"), "{r:#?}");
    assert_eq!(fake.lines("count-h264_vaapi"), ["3"], "the trial's runs");
    let stage = || {
        let handle = TrialsHandle::default();
        handle.set(t.clone());
        AvDecodeStage::new(rows.clone()).with_trials(handle)
    };
    let keys = serde_json::json!({"width": 640, "rate": "keys", "pipeline": null});
    let first = tokio::spawn(served_as(stage(), Some(keys), 14, 1, true));
    tokio::time::sleep(Duration::from_secs(4)).await;
    let second = served_as(stage(), None, 9, 1, true).await;
    let first = first.await.unwrap();
    assert_eq!(first.ended, Ok(()), "{:?}", first.notes);
    assert_eq!(
        first.placed(),
        [
            ("vaapi".to_string(), "keys".to_string()),
            ("jpeg".into(), "keys".into())
        ],
        "{:?}",
        first.notes
    );
    assert_eq!(second.pipelines(), ["vaapi"], "{:?}", second.notes);
    let card = pipeline(&t.record(), "vaapi", Some(AMD)).full_at;
    assert_eq!(card, Some(1), "full at the one service left on it");
    assert_eq!(first.sound_breaks(), 0);
}

/// The most pieces the key gate held back in a run (`picture_held_to_key`).
fn held_to_key(run: &Served) -> u64 {
    run.notes
        .iter()
        .filter_map(|n| n.get("picture_held_to_key")?.as_u64())
        .max()
        .unwrap_or(0)
}

/// A picture whose program stalls 600 ms once a second (`lurch`): its late pieces are let go
/// and the key gate holds the rest to the next key. The input is clean, so those seconds are
/// load, judged: it steps down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gate_that_holds_after_late_pieces_on_clean_input_steps_down() {
    let fake = Fake::new();
    fake.behave("libx264@1 lurch 25 600\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 15).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(held_to_key(&run) > 0, "the gate held: {:?}", run.notes);
    assert!(
        !run.notes.iter().any(|n| n.get("reception").is_some()),
        "{:?}",
        run.notes
    );
    assert_eq!(
        run.picture_events_of("stepped").len(),
        1,
        "{:?}",
        run.events
    );
    assert_eq!(run.sound_breaks(), 0);
}

/// The same lurching picture, its input damaged in reception all along (one picture packet
/// in ten flagged): the key gate holds as before, but after damage, so no second is judged
/// and nothing steps down. The context says the reception is damaged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gate_that_holds_after_damaged_input_steps_nothing_down() {
    let fake = Fake::new();
    fake.behave("libx264@1 lurch 25 600\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served_flagged(stage, None, 15, 1, true, Some(10)).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(
        run.notes
            .iter()
            .any(|n| n.get("reception") == Some(&"damaged".into())),
        "{:?}",
        run.notes
    );
    assert!(held_to_key(&run) > 0, "the gate held: {:?}", run.notes);
    assert!(
        run.picture_events_of("stepped").is_empty(),
        "{:?}\n{:?}",
        run.events,
        run.notes
    );
    assert_eq!(run.placed(), [("x264".to_string(), "full".to_string())]);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
}

/// A held picture that catches up says so no more once it has kept real time for the window:
/// the words go (it is on its first row at the full rate again).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_picture_that_catches_up_says_so_no_more() {
    let fake = Fake::new();
    fake.behave("libx264 crawl-then 9500 0.5\nmjpeg clock\n");
    // The words stay a while after the last fall behind (through a flap): 5 s here.
    let stage = untried_stage(&fake, &["jpeg", "x264"], &[], PictureRetry::default())
        .with_held_every(Duration::from_secs(5));
    let held = serde_json::json!({"width": 640, "rate": "full", "pipeline": "x264"});
    let run = served_flagged(stage, Some(held), 20, 1, true, None).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let said: Vec<&serde_json::Value> = run.notes.iter().filter_map(|n| n.get("picture")).collect();
    assert!(
        said.first()
            .and_then(|n| n.as_str())
            .is_some_and(|n| n.contains("held, dropping")),
        "{said:?}"
    );
    assert_eq!(
        said.last(),
        Some(&&serde_json::Value::Null),
        "the words went: {said:?}"
    );
    assert_eq!(run.picture_events_of("held").len(), 1, "{:?}", run.events);
    assert_eq!(fake.runs().len(), 1);
}

/// A picture stepped down whose next program is slow to give its first picture (6 s: the
/// restart comes about a second after the step, so this is what leaves a window reaching
/// back across the start three judged seconds of the gap): the new run is judged on its own
/// pictures, a window after its first, so the start's gap is never read as falling behind:
/// one step down, not a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_program_slow_to_start_is_not_judged_on_its_start() {
    let fake = Fake::new();
    fake.behave("libx264@1 crawl 0.5\nlibx264@2 start-late 6000\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 22).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let stepped = run.picture_events_of("stepped");
    assert_eq!(stepped.len(), 1, "{stepped:?}\n{:?}", run.notes);
    assert_eq!(
        run.placed(),
        [
            ("x264".to_string(), "full".to_string()),
            ("x264".into(), "half".into())
        ],
        "{:?}",
        run.notes
    );
    assert_eq!(fake.runs().len(), 2, "{:#?}", fake.runs());
    assert_eq!(run.sound_breaks(), 0);
}

/// A picture program that runs and shows nothing (reads its input, writes no picture), with
/// its input clean and the sound flowing: 15 s on, it is a failed run (`no picture in 15 s`,
/// noted once), stopped and started again; the sound never breaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_that_shows_nothing_is_treated_as_failed() {
    let fake = Fake::new();
    fake.behave("libx264@1 mute\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 22).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let failed = run.failed();
    assert_eq!(failed.len(), 1, "{:?}", run.notes);
    assert!(
        failed[0]["reason"]
            .as_str()
            .unwrap_or_default()
            .starts_with("no picture in 15 s"),
        "{failed:?}"
    );
    let failed_at: Vec<u64> = run
        .events
        .iter()
        .zip(&run.event_at)
        .filter(|(e, _)| e["type"] == "picture" && e["state"] == "failed")
        .map(|(_, at)| *at)
        .collect();
    let started_at = run.event_at[0];
    let after_s = (failed_at[0] - started_at) as f64 / 1e9;
    assert!(
        (14.5..18.0).contains(&after_s),
        "acted {after_s:.1} s after the start"
    );
    assert_eq!(run.pipelines(), ["x264", "x264"], "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 2);
    assert!(run.sound.len() > 900, "{} sound frames", run.sound.len());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.notes);
}

/// The same program with its input damaged all along: nothing is restarted, and the words
/// say it waits for a key picture.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_that_shows_nothing_on_damaged_input_waits_for_a_key() {
    let fake = Fake::new();
    fake.behave("libx264 mute\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served_flagged(stage, None, 20, 1, true, Some(10)).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    let notes = run.picture_notes();
    assert!(
        notes
            .iter()
            .any(|n| n == "x264 at full rate, waiting for a key picture (reception damaged)"),
        "{notes:?}"
    );
    assert_eq!(fake.runs().len(), 1);
    // The sound never breaks, at its start either: the stream's first gap mark no longer
    // re-sets a sound already begun (measured: no break in five runs, two on two CPUs).
    assert_eq!(run.sound_breaks_at(), [], "breaks (at ms, ms)");
}

/// The feed stops for 20 s (a handler stall, a source fault being healed) under a picture
/// program that shows what it is fed: nothing is restarted, stepped or moved, the words say
/// `no input from the multiplex` while it lasts, and the pictures go on by themselves when
/// the feed does. (The stand-in's sound keeps its own time, so it never breaks here.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_feed_that_stops_restarts_nothing_and_says_why() {
    let fake = Fake::new();
    fake.behave("libx264 fed 256\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let fault = Fault {
        stall: Some((8, 28)),
        ..Fault::default()
    };
    let run = served_fed(stage, None, 44, 1, true, fault).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    eprintln!(
        "picture {:?}; events {:?}; stops {:?}",
        run.picture_written(),
        run.picture_events(),
        run.picture_stops()
    );
    // Nothing restarted, stepped, moved or failed.
    assert!(run.acted().is_empty(), "{:?}", run.events);
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(run.placed(), [("x264".to_string(), "full".to_string())]);
    // The words while it lasts, removed when the feed is back.
    assert_eq!(
        run.picture_written(),
        [
            Some("x264 at full rate, no input from the multiplex".to_string()),
            None
        ]
    );
    // The pictures stopped once, for the stall, and went on afterwards.
    let (stops, after) = run.picture_stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!((19.0..23.0).contains(&stops[0]), "{stops:?}");
    assert!(after > 250, "{after} pictures after the stall");
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// The same stall under a program that has shown nothing yet: it is not blamed for the 15 s
/// it was not fed (no failure, no restart), and the words say what does not come.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_that_shows_nothing_while_the_feed_is_stopped_is_not_blamed() {
    let fake = Fake::new();
    fake.behave("libx264 mute\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let fault = Fault {
        stall: Some((3, 23)),
        ..Fault::default()
    };
    let run = served_fed(stage, None, 30, 1, true, fault).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    assert!(run.acted().is_empty(), "{:?}", run.events);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(
        run.picture_written(),
        [
            Some("x264 at full rate, no input from the multiplex".to_string()),
            None
        ]
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// The picture's PID goes quiet for 20 s while the sound and the tables flow: the program is
/// not blamed, nothing is restarted or moved, the words say `the service is sending no
/// picture`, and the pictures go on when its packets do.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_that_sends_no_picture_for_a_while_is_not_blamed() {
    let fake = Fake::new();
    fake.behave("libx264 fed 256\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let fault = Fault {
        quiet: Some((8, 28)),
        ..Fault::default()
    };
    let run = served_fed(stage, None, 44, 1, true, fault).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    eprintln!(
        "picture {:?}; events {:?}; stops {:?}",
        run.picture_written(),
        run.picture_events(),
        run.picture_stops()
    );
    assert!(run.acted().is_empty(), "{:?}", run.events);
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(
        run.picture_written(),
        [
            Some("x264 at full rate, the service is sending no picture".to_string()),
            None
        ]
    );
    let (stops, after) = run.picture_stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!((19.0..23.0).contains(&stops[0]), "{stops:?}");
    assert!(after > 250, "{after} pictures after its packets came again");
    // On the guard for what it is fed, not on a hold for damage: the input showed none.
    assert!(
        !run.notes.iter().any(|n| n.get("reception").is_some()),
        "{:?}",
        run.notes
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// A picture program started again after a death that takes `late_ms` to its first picture.
async fn restarted_late(late_ms: u32, seconds: u32) -> (Fake, Served) {
    let fake = Fake::new();
    fake.behave(&format!(
        "libx264@1 die-after 2000 gone\nlibx264@2 start-late {late_ms}\nlibx264 clock\nmjpeg clock\n"
    ));
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, seconds).await;
    (fake, run)
}

/// A restarted program that takes 3 s, or 8 s, to its first picture survives: only the
/// death before it is a failure, and its pictures come.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_program_slow_to_its_first_picture_survives() {
    let (three, eight) = tokio::join!(restarted_late(3000, 14), restarted_late(8000, 20));
    for (late, (fake, run)) in [(3.0, three), (8.0, eight)] {
        assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
        let failed = run.failed();
        assert_eq!(failed.len(), 1, "{:?}", run.notes);
        assert!(
            failed[0]["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("gone"),
            "{failed:?}"
        );
        assert_eq!(run.acted(), ["failed", "started"], "{:?}", run.events);
        assert_eq!(fake.runs().len(), 2, "{:#?}", fake.runs());
        // Its pictures came, after the death, the wait and its slow start.
        let (stops, after) = run.picture_stops();
        assert_eq!(stops.len(), 1, "{stops:?}");
        assert!(stops[0] > late && stops[0] < late + 4.0, "{stops:?}");
        assert!(after > 50, "{after} pictures from the second program");
        assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
    }
}

/// A program started by a clock step's restart, 20 s into its row's run, that takes 3 s, or
/// 8 s, to its first picture (past the 4 s for which the step counts as damaged input): it
/// has its own 15 s to show one, and is neither failed nor said to wait for a key picture
/// for the run before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_started_by_a_clock_step_has_its_own_time_to_show_a_picture() {
    let (three, eight) = tokio::join!(stepped_late(3000), stepped_late(8000));
    for (fake, run) in [three, eight] {
        assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
        assert!(run.failed().is_empty(), "{:?}", run.notes);
        assert_eq!(run.acted(), ["started"], "{:?}", run.events);
        assert_eq!(run.picture_written(), [], "{:?}", run.notes);
        assert_eq!(fake.runs().len(), 2, "{:#?}", fake.runs());
        let (_, after) = run.picture_stops();
        assert!(after > 200, "{after} pictures from the second program");
    }
}

/// The multiplex twice over 40 s, the program the clock step starts `late_ms` to its first
/// picture.
async fn stepped_late(late_ms: u32) -> (Fake, Served) {
    let fake = Fake::new();
    fake.behave(&format!(
        "libx264@2 start-late {late_ms}\nlibx264 clock\nmjpeg clock\n"
    ));
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served_passes(stage, None, 40, 2).await;
    (fake, run)
}

/// A restarted program that never shows a picture is failed 15 s after its own start, not
/// after the first program's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_program_that_never_shows_is_failed_from_its_own_start() {
    let fake = Fake::new();
    fake.behave("libx264@1 die-after 2000 gone\nlibx264@2 mute\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 24).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let reasons: Vec<&str> = run
        .failed()
        .iter()
        .map(|f| f["reason"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons[0].contains("gone"), "{reasons:?}");
    assert!(reasons[1].starts_with("no picture in 15 s"), "{reasons:?}");
    let at = |state: &str, nth: usize| {
        run.events
            .iter()
            .zip(&run.event_at)
            .filter(|(e, _)| e["type"] == "picture" && e["state"] == state)
            .map(|(_, at)| *at)
            .nth(nth)
            .unwrap()
    };
    let after_s = (at("failed", 1) - at("started", 1)) as f64 / 1e9;
    assert!(
        (14.5..18.0).contains(&after_s),
        "failed {after_s:.1} s after its own start"
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// The picture's packets come scrambled for 20 s (`transport_scrambling_control` set), on a
/// PID already known as the picture's: the program is not judged or blamed, the words say
/// `the picture is scrambled`, and the pictures go on when clear packets do.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_that_turns_scrambled_says_so_and_is_not_blamed() {
    let fake = Fake::new();
    fake.behave("libx264 fed 256\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let fault = Fault {
        scrambled: Some((8, 28)),
        ..Fault::default()
    };
    let run = served_fed(stage, None, 44, 1, true, fault).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    eprintln!(
        "picture {:?}; events {:?}; stops {:?}",
        run.picture_written(),
        run.picture_events(),
        run.picture_stops()
    );
    assert!(run.acted().is_empty(), "{:?}", run.events);
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(
        run.picture_written(),
        [
            Some("x264 at full rate, the picture is scrambled".to_string()),
            None
        ]
    );
    let (stops, after) = run.picture_stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!((19.0..23.0).contains(&stops[0]), "{stops:?}");
    assert!(
        after > 250,
        "{after} pictures after clear packets came again"
    );
    assert!(
        !run.notes.iter().any(|n| n.get("reception").is_some()),
        "{:?}",
        run.notes
    );
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// The service's feed, from its third second on, in lumps 1.2 s apart (an upstream starved
/// under load), so that every sixth second brings nothing; 18 s of it.
async fn fed_in_lumps(behaviour: &str) -> (Fake, Served) {
    let fake = Fake::new();
    fake.behave(behaviour);
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let fault = Fault {
        lumps: Some((3, 1200)),
        ..Fault::default()
    };
    let run = served_fed(stage, None, 18, 1, true, fault).await;
    (fake, run)
}

/// A feed in lumps a second or so apart is a feed. A program that cannot keep up under it
/// is judged all the same: it steps down, and the words say why. A healthy one under the
/// same feed is left alone, and no words are written.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_feed_in_lumps_is_still_judged() {
    let (slow, healthy) = tokio::join!(
        fed_in_lumps("libx264@1 crawl 0.5\nlibx264 clock\nmjpeg clock\n"),
        fed_in_lumps("libx264 clock\nmjpeg clock\n")
    );
    let (fake, run) = slow;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    eprintln!("slow: {:?} {:?}", run.picture_written(), run.acted());
    let stepped = run.picture_events_of("stepped");
    assert_eq!(stepped.len(), 1, "{:?}", run.events);
    assert_eq!(
        (stepped[0].0.as_str(), stepped[0].1.as_str()),
        ("x264", "half")
    );
    let notes = run.picture_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("x264 at half rate (x264 on the CPU kept 0.")
            && notes[0].ends_with(" of real time)"),
        "{notes:?}"
    );
    assert_eq!(fake.runs().len(), 2, "{:#?}", fake.runs());
    assert!(run.failed().is_empty(), "{:?}", run.notes);
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
    let (fake, run) = healthy;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    assert!(run.acted().is_empty(), "{:?}", run.events);
    assert_eq!(run.picture_written(), [], "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 1, "{:#?}", fake.runs());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}

/// A picture program that stops reading while its input flows (it hangs) is to blame: 15 s
/// after its start it is a failed run (`no picture in 15 s`), stopped and started again
/// through the death path, and the sound never breaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_that_stops_reading_while_it_is_fed_is_blamed() {
    let fake = Fake::new();
    fake.behave("libx264@1 hang\nlibx264 clock\nmjpeg clock\n");
    let stage = untried_stage(&fake, &["jpeg", "x264"], &["x264"], PictureRetry::default());
    let run = served(stage, None, 22).await;
    assert_eq!(run.ended, Ok(()), "{:?}", run.notes);
    let failed = run.failed();
    assert_eq!(failed.len(), 1, "{:?}", run.notes);
    assert_eq!(
        failed[0]["reason"],
        "no picture in 15 s (the program ran and was fed, its input clean)"
    );
    let at = |state: &str| {
        run.events
            .iter()
            .zip(&run.event_at)
            .find(|(e, _)| e["type"] == "picture" && e["state"] == state)
            .map(|(_, at)| *at)
            .unwrap()
    };
    let after_s = (at("failed") - at("started")) as f64 / 1e9;
    assert!(
        (14.5..18.0).contains(&after_s),
        "failed {after_s:.1} s after its start"
    );
    // The death path: a wait, then the same row again.
    assert_eq!(run.acted(), ["failed", "started"], "{:?}", run.events);
    assert!(
        run.picture_notes()
            .iter()
            .any(|n| n == "x264 on the CPU exited; it starts again in 1.0 s (try 1 of 3)"),
        "{:?}",
        run.picture_notes()
    );
    assert_eq!(run.pipelines(), ["x264", "x264"], "{:?}", run.notes);
    assert_eq!(fake.runs().len(), 2);
    let (_, after) = run.picture_stops();
    assert!(after > 50, "{after} pictures from the second program");
    assert!(run.sound.len() > 900, "{} sound frames", run.sound.len());
    assert_eq!(run.sound_breaks(), 0, "{:?}", run.sound_breaks_at());
}
