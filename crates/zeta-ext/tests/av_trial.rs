//! The trial (spec 5.5) against a stand-in program (`fake_ffmpeg`) and devices the tests
//! name: what is recorded, what is never opened, the order, the cache and the choice.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zeta_core::modes::av_file::{self, AvFile};
use zeta_ext::av_trial::{
    AvPolicy, AvRecord, AvTrials, BUSY, Choice, Device, DeviceSource, FREE, HostProbe,
    PipelineRecord, RESERVED,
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
        std::fs::read_to_string(self.program.with_extension("opened"))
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
    /// Every device the trial opened or read the memory of.
    asked: Mutex<Vec<String>>,
}

impl DeviceSource for Devices {
    fn devices(&self) -> Vec<Device> {
        self.list.clone()
    }
    fn memory(&self, d: &Device) -> Option<(u64, u64)> {
        self.asked.lock().unwrap().push(d.path.clone());
        self.memory.get(&d.path).copied()
    }
    fn open(&self, d: &Device) -> std::io::Result<()> {
        self.asked.lock().unwrap().push(d.path.clone());
        if self.refuse.contains(&d.path) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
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
    let (_t, r) = tried(fake.rows(&["vaapi"], &["h264"]), policy(), None, devices).await;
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
        !devices.asked.lock().unwrap().iter().any(|d| d == NVIDIA),
        "{:?}",
        devices.asked.lock().unwrap()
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
        assert!(devices.asked.lock().unwrap().is_empty(), "{reserve}");
    }
    assert!(fake.opened().is_empty(), "{:?}", fake.opened());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_trial_is_killed_and_recorded() {
    let fake = Fake::new();
    fake.behave("* hang\n");
    let t = AvTrials::with_devices(
        fake.rows(&["jpeg"], &["h264"]),
        policy(),
        None,
        Arc::new(Devices::default()),
    );
    let began = Instant::now();
    t.start();
    assert!(began.elapsed() < Duration::from_millis(500), "start waited");
    // While it runs, a service is placed on jpeg.
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
    let r = finished(&t, Duration::from_secs(25)).await;
    let jpeg = pipeline(&r, "jpeg", None);
    assert!(!jpeg.ok);
    let reason = jpeg.reason.as_deref().unwrap();
    assert!(reason.contains("did not finish in 20 s"), "{reason}");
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
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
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
    assert_eq!(t.choose("h264", None, None), on("x264", None));
    let prefer = AvPolicy {
        prefer: vec!["jpeg".into(), "vp9".into()],
        ..policy()
    };
    let (t, r) = tried(rows, prefer, None, none).await;
    assert_eq!(r.order, ["jpeg", "vp9", "x264"]);
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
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
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
    let allowed = AvPolicy {
        busy_ok: true,
        ..policy()
    };
    let (t, r) = tried(rows, allowed, None, devices).await;
    assert_eq!(r.order, ["vaapi", "jpeg"]);
    assert_eq!(t.choose("h264", None, None), on("vaapi", Some(AMD)));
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
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
    assert_eq!(t.choose("h264", Some("x264"), None), on("x264", None));
    // A named device row takes a device of its class the node may open, untried.
    assert_eq!(
        t.choose("h264", Some("vaapi"), None),
        on("vaapi", Some(AMD))
    );
    // Every row failed: jpeg still, and a named one is still held.
    let (t, r) = tried(rows.clone(), policy(), None, devices.clone()).await;
    assert!(r.pipelines.iter().all(|p| !p.ok), "{:#?}", r.pipelines);
    assert_eq!(r.order, ["jpeg"]);
    assert_eq!(t.choose("h264", None, None), on("jpeg", None));
    assert_eq!(t.choose("mpeg2video", None, None), on("jpeg", None));
    assert_eq!(
        t.choose("h264", Some("vaapi"), None),
        on("vaapi", Some(AMD))
    );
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
    assert_eq!(t.choose("h264", None, None), on("x264", None));
    assert_eq!(
        t.choose("h264", Some("vaapi"), None),
        on("vaapi", Some(AMD))
    );
    assert_eq!(t.av(true).await.probed, None);
    // Nothing was opened or read.
    assert!(untouched.asked.lock().unwrap().is_empty());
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
    let first = t.choose("h264", None, None);
    assert_eq!(first, on("vaapi", Some(AMD)));
    let one = t.started(&first);
    // A second service on the same card would not start: it is full at one.
    let second = t.choose("h264", None, None);
    assert_eq!(second, first);
    drop(t.started(&second));
    t.filled(&second);
    assert_eq!(t.choose("h264", None, None), on("vaapi", Some(AMD2)));
    let full = pipeline(&t.record(), "vaapi", Some(AMD)).clone();
    assert_eq!((full.running, full.full_at), (1, Some(1)));
    // When the first ends there is room again.
    drop(one);
    assert_eq!(t.choose("h264", None, None), on("vaapi", Some(AMD)));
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
    assert_eq!(
        t.choose("h264", None, Some("jpeg")),
        on("x264", None),
        "{:#?}",
        r.pipelines
    );
    assert_eq!(t.choose("h264", None, Some("vp9")), on("x264", None));
    // Nothing is cheaper than the cheapest: it stays.
    assert_eq!(t.choose("h264", None, Some("x264")), on("x264", None));
    // With the cheapest full, nothing cheaper than vp9 has room: stay on vp9.
    let x264 = on("x264", None);
    let g = t.started(&x264);
    t.filled(&x264);
    assert_eq!(t.choose("h264", None, Some("vp9")), on("vp9", None));
    assert_eq!(t.choose("h264", None, Some("jpeg")), on("vp9", None));
    drop(g);
}
