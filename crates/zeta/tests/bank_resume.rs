//! The channel bank on the real chain: channel stages take it whether their jobs start
//! fresh or resume (the factory reaches `Node::open`), and the path each took, the
//! source's bank and the lag by stage kind are all observable.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use num_complex::Complex;
use zeta_core::bank::{BANK_MIN_CHANNELS, BankFactory};
use zeta_core::job::JobState;
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{BankInfo, JobKind, Op, OpResult, SourceInfo};
use zeta_core::port::{Port, Tuning};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{Hz, JobId, SourceId};
use zeta_dsp::bank::PfbBankFactory;
use zeta_source_file::{FileOpts, FileSource};

const CENTER_HZ: u64 = 27_000_000;
/// Wide enough for a bank: 8 bins of 256 000 Hz.
const RATE_HZ: u32 = 2_048_000;
const STEP_HZ: u64 = 25_000;
const CHANNELS: usize = 16;
const BANDWIDTH_HZ: u64 = 12_500;

/// The lag counters are process-wide: the tests run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn registry() -> StageRegistry {
    let mut r = StageRegistry::new();
    r.register(Arc::new(PassthroughStage::new()));
    zeta_dsp::register_all(&mut r);
    r
}

fn cfg(dir: &Path, bank_factory: Option<Arc<dyn BankFactory>>) -> NodeConfig {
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
        resume: true,
        owns_state_dir: true,
        bank_factory,
        modes_dir: None,
        handlers_dir: None,
    }
}

fn pfb() -> Option<Arc<dyn BankFactory>> {
    Some(Arc::new(PfbBankFactory))
}

/// Channel `i`'s centre: 25 kHz steps either side of the capture's centre.
fn channel_hz(i: usize) -> u64 {
    CENTER_HZ - 8 * STEP_HZ + i as u64 * STEP_HZ
}

/// One second at [`RATE_HZ`] of a tone on every channel.
fn fixture(dir: &Path) -> PathBuf {
    let n = RATE_HZ as usize;
    let iq: Vec<Complex<f32>> = (0..n)
        .map(|k| {
            (0..CHANNELS).fold(Complex::new(0.0, 0.0), |acc, i| {
                let f = channel_hz(i) as f64 - CENTER_HZ as f64;
                let ph = 2.0 * std::f64::consts::PI * (k as f64 * f / RATE_HZ as f64).fract();
                acc + Complex::from_polar(0.05, ph as f32)
            })
        })
        .collect();
    zeta_dsp::fixtures::write_fixture(dir, "cb", &iq, RATE_HZ, CENTER_HZ)
}

/// A looping, real-time file source `cb` on `meta`.
fn port(meta: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
    let opts = FileOpts {
        realtime: true,
        block_samples: 16_384,
        repeat: true,
        tune_range: None,
    };
    let src = Arc::new(FileSource::open(SourceId("cb".into()), meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
}

async fn start(node: &Node, center_hz: u64) -> JobId {
    let op = Op::JobStart {
        options: Default::default(),
        kind: JobKind::FmDemod,
        source: SourceId("cb".into()),
        center_hz: Hz(center_hz),
        bandwidth_hz: Hz(BANDWIDTH_HZ),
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
        Ok(OpResult::Job(id)) => id,
        r => panic!("job_start at {center_hz} Hz: {r:?}"),
    }
}

async fn sources(node: &Node) -> Vec<SourceInfo> {
    match node.apply(Op::SourceList {}).await {
        Ok(OpResult::Sources(v)) => v,
        r => panic!("source_list: {r:?}"),
    }
}

fn channel_note(node: &Node, id: &JobId) -> serde_json::Value {
    node.job_context(id).expect("job listed")["channel"].clone()
}

/// Poll `f` every 20 ms until it holds, panicking with `what` after `within`.
async fn until(what: &str, within: Duration, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + within;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn bank_note() -> serde_json::Value {
    serde_json::json!({"path": "bank", "bin_hz": 256_000})
}

/// The kinds whose lag count grew since `before`.
fn lagged_since(before: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
    zeta_dsp::lagged_frames_by_kind()
        .into_iter()
        .filter(|(k, n)| {
            let was = before.iter().find(|(b, _)| b == k).map_or(0, |(_, n)| *n);
            *n > was
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_channels_take_the_bank() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = port(&fixture(dir.path()));
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let lagged = zeta_dsp::lagged_frames();
    let mut ids = Vec::new();
    for i in 0..CHANNELS {
        ids.push(start(&node, channel_hz(i)).await);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    for id in &ids {
        assert_eq!(channel_note(&node, id), bank_note(), "job {}", id.0);
    }
    assert_eq!(
        sources(&node).await[0].bank,
        Some(BankInfo {
            bin_hz: 256_000,
            consumers: CHANNELS,
            dropped: 0,
        })
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(zeta_dsp::lagged_frames(), lagged);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumed_channels_take_the_bank_like_fresh_ones() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let meta = fixture(dir.path());
    let ids = {
        let (src, port) = port(&meta);
        let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
            .await
            .unwrap();
        src.start();
        let mut ids = Vec::new();
        for i in 0..CHANNELS {
            ids.push(start(&node, channel_hz(i)).await);
        }
        ids
    };
    let (src, port) = port(&meta);
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let before = zeta_dsp::lagged_frames_by_kind();
    // A resumed job's context keeps the last node's note until its stage writes its
    // own, so the bins taken are what tells every stage is on the bank.
    until(
        "every resumed job running on the bank",
        Duration::from_secs(2),
        || {
            let jobs = node.job_list();
            ids.iter().all(|id| {
                jobs.iter()
                    .any(|r| &r.id == id && r.state == JobState::Running)
                    && channel_note(&node, id) == bank_note()
            }) && node.bank(&SourceId("cb".into())).map(|b| b.consumers()) == Some(CHANNELS)
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(lagged_since(&before), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_factory_the_path_is_direct_and_says_so() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = port(&fixture(dir.path()));
    let node = Node::open(cfg(dir.path(), None), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let id = start(&node, channel_hz(0)).await;
    let direct = serde_json::json!({"path": "direct", "reason": "no bank"});
    until("the direct note", Duration::from_secs(1), || {
        channel_note(&node, &id) == direct
    })
    .await;
    assert_eq!(sources(&node).await[0].bank, None);
}

/// The UHF CB capture of the `uhf_cb_au` plan, under the bank's 2 Msps floor.
const CB_CENTER_HZ: u64 = 476_918_750;
const CB_RATE_HZ: u32 = 1_024_000;

/// One second at [`CB_RATE_HZ`] of a tone on channel 1, as a source `cb` tunable over the
/// UHF CB band.
fn cb_port(dir: &Path) -> (Arc<FileSource>, Arc<dyn Port>) {
    let n = CB_RATE_HZ as usize;
    let f = 476_425_000.0 - CB_CENTER_HZ as f64;
    let iq: Vec<Complex<f32>> = (0..n)
        .map(|k| {
            let ph = 2.0 * std::f64::consts::PI * (k as f64 * f / CB_RATE_HZ as f64).fract();
            Complex::from_polar(0.05, ph as f32)
        })
        .collect();
    let meta = zeta_dsp::fixtures::write_fixture(dir, "cb", &iq, CB_RATE_HZ, CB_CENTER_HZ);
    let opts = FileOpts {
        realtime: true,
        block_samples: 16_384,
        repeat: true,
        tune_range: Some((Hz(470_000_000), Hz(480_000_000))),
    };
    let src = Arc::new(FileSource::open(SourceId("cb".into()), &meta, opts).unwrap());
    let port: Arc<dyn Port> = src.clone();
    (src, port)
}

/// `plan_start` of `fm_demod` on channels 1..=`n` of `uhf_cb_au` on `cb`: the started jobs.
async fn plan_start(node: &Node, n: u32) -> Vec<JobId> {
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "plan_start", "plan": "uhf_cb_au", "channels": (1..=n).collect::<Vec<_>>(),
        "group": null, "kind": "fm_demod", "source": "cb", "deviation_hz": null,
        "sideband": null, "speech_level": null, "attach": null, "language": null,
        "replace": []
    }))
    .unwrap();
    match node.apply(op).await {
        Ok(OpResult::PlanStart { started, .. }) => started.into_iter().map(|s| s.job).collect(),
        r => panic!("plan_start of {n} channels: {r:?}"),
    }
}

fn cb_bank_note() -> serde_json::Value {
    serde_json::json!({"path": "bank", "bin_hz": 128_000})
}

/// Every job of `ids` running with its channel note `note`.
fn all_noted(node: &Node, ids: &[JobId], note: &serde_json::Value) -> bool {
    let jobs = node.job_list();
    ids.iter().all(|id| {
        jobs.iter()
            .any(|r| &r.id == id && r.state == JobState::Running)
            && node.job_context(id).is_some_and(|c| {
                c["channel"]["path"] == note["path"]
                    && note
                        .get("reason")
                        .is_none_or(|r| c["channel"]["reason"] == *r)
                    && note
                        .get("bin_hz")
                        .is_none_or(|b| c["channel"]["bin_hz"] == *b)
            })
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_narrow_capture_with_fewer_channels_than_the_count_stays_direct() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = cb_port(dir.path());
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32 - 1).await;
    let direct = serde_json::json!({"path": "direct", "reason": "no bank"});
    until("every job direct", Duration::from_secs(5), || {
        all_noted(&node, &ids, &direct)
    })
    .await;
    assert_eq!(sources(&node).await[0].bank, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plan_start_reaching_the_count_on_a_narrow_capture_takes_the_bank_and_resumes_on_it() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let ids = {
        let (src, port) = cb_port(dir.path());
        let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
            .await
            .unwrap();
        src.start();
        let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
        until("every job on the bank", Duration::from_secs(5), || {
            all_noted(&node, &ids, &cb_bank_note())
        })
        .await;
        assert_eq!(
            sources(&node).await[0]
                .bank
                .as_ref()
                .map(|b| (b.bin_hz, b.consumers)),
            Some((128_000, BANK_MIN_CHANNELS))
        );
        ids
    };
    // Every channel resumes on the bank, the first as well as the last.
    let (src, port) = cb_port(dir.path());
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    until(
        "every resumed job on the bank",
        Duration::from_secs(5),
        || all_noted(&node, &ids, &cb_bank_note()),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn on_a_narrow_capture_the_job_that_reaches_the_count_takes_the_bank() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let (src, port) = cb_port(dir.path());
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port])
        .await
        .unwrap();
    src.start();
    let first = plan_start(&node, BANK_MIN_CHANNELS as u32 - 1).await;
    let direct = serde_json::json!({"path": "direct", "reason": "no bank"});
    until("the first jobs direct", Duration::from_secs(5), || {
        all_noted(&node, &first, &direct)
    })
    .await;
    // One more channel (plan channel 41, a start of its own) makes the count.
    let last = start(&node, 476_437_500).await;
    until("the last job on the bank", Duration::from_secs(5), || {
        all_noted(&node, std::slice::from_ref(&last), &cb_bank_note())
    })
    .await;
    // The jobs already running keep their path.
    assert!(all_noted(&node, &first, &direct));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_set_whose_plan_member_reaches_the_count_on_a_narrow_capture_takes_the_bank() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let sets = dir.path().join("sets");
    std::fs::create_dir_all(&sets).unwrap();
    let channels: Vec<u32> = (1..=BANK_MIN_CHANNELS as u32).collect();
    let set = serde_json::json!({
        "id": "cb_test", "name": "CB test", "notes": "the bank count on a narrow capture",
        "radios": {"radio": {"note": "a radio that captures the UHF CB band"}},
        "members": [{"id": "cb", "radio": "radio", "op": "plan_start", "plan": "uhf_cb_au",
            "channels": channels, "kind": "fm_demod", "deviation_hz": null,
            "sideband": null, "attach": null, "language": null}]
    });
    std::fs::write(sets.join("cb_test.json"), set.to_string()).unwrap();
    let (src, port) = cb_port(dir.path());
    let config = NodeConfig {
        sets_dir: Some(sets),
        ..cfg(dir.path(), pfb())
    };
    let node = Node::open(config, registry(), vec![port]).await.unwrap();
    src.start();
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "set_start", "set": "cb_test", "radios": {"radio": "cb"},
        "members": null, "replace": [], "prefer": []
    }))
    .unwrap();
    let r = node.apply(op).await;
    assert!(matches!(r, Ok(OpResult::SetStart { .. })), "{r:?}");
    let ids: Vec<JobId> = node
        .job_list()
        .into_iter()
        .filter(|r| r.kind == "fm_demod")
        .map(|r| r.id)
        .collect();
    assert_eq!(ids.len(), BANK_MIN_CHANNELS);
    until("every set job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
}

/// The next tune of a [`MovePort`]: what runs before it and once it is made, how far
/// off the band asked it goes and how long it holds once made: `hold`, or with
/// `hold_until` until that holds (polled, at most [`HOLD_UNTIL_MAX`]).
#[derive(Default)]
struct NextTune {
    before: Option<Box<dyn FnOnce() + Send>>,
    after: Option<Box<dyn FnOnce() + Send>>,
    skew_hz: i64,
    hold: Duration,
    hold_until: Option<Box<dyn Fn() -> bool + Send>>,
}

/// The longest a [`NextTune::hold_until`] holds the tune.
const HOLD_UNTIL_MAX: Duration = Duration::from_secs(10);

/// A [`NextTune::hold_until`]: every job of `ids` without a live run (each failed on the
/// new band, or stopped).
fn until_no_run(node: &Arc<Node>, ids: &[JobId]) -> Box<dyn Fn() -> bool + Send> {
    let (node, ids) = (node.clone(), ids.to_vec());
    Box::new(move || ids.iter().all(|id| !node.debug_has_run(id)))
}

/// A source `cb` over the UHF CB band (a file source) whose next tune the test can
/// shape ([`NextTune`]), to move a capture through a refusal, a stop or a fault, and
/// which reports the fault the test sets and heals as a worker port does.
struct MovePort {
    inner: Arc<FileSource>,
    next: Mutex<Option<NextTune>>,
    fault: Mutex<Option<String>>,
    healed: tokio::sync::watch::Sender<u64>,
}

impl MovePort {
    /// Clear the fault and bump the healed counter, as a respawned worker does.
    fn heal(&self) {
        *self.fault.lock().unwrap() = None;
        self.healed.send_modify(|n| *n += 1);
    }
}

#[async_trait::async_trait]
impl Port for MovePort {
    fn id(&self) -> &SourceId {
        self.inner.id()
    }
    fn capabilities(&self) -> &zeta_core::types::Capabilities {
        self.inner.capabilities()
    }
    async fn tune(&self, t: Tuning) -> Result<Tuning, zeta_core::port::PortError> {
        if let Some(f) = self.fault.lock().unwrap().clone() {
            return Err(zeta_core::port::PortError::Io(f));
        }
        let Some(next) = self.next.lock().unwrap().take() else {
            return self.inner.tune(t).await;
        };
        if let Some(f) = next.before {
            f();
        }
        let center_hz = Hz(t.center_hz.0.saturating_add_signed(next.skew_hz));
        let got = self.inner.tune(Tuning { center_hz, ..t }).await;
        if let Some(f) = next.after {
            f();
        }
        match next.hold_until {
            Some(done) => {
                let deadline = tokio::time::Instant::now() + HOLD_UNTIL_MAX;
                while !done() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            None => tokio::time::sleep(next.hold).await,
        }
        got
    }
    fn current(&self) -> Option<Tuning> {
        self.inner.current()
    }
    fn subscribe(&self) -> zeta_core::port::IqReceiver {
        self.inner.subscribe()
    }
    fn fault(&self) -> Option<String> {
        self.fault.lock().unwrap().clone()
    }
    fn healed(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.healed.subscribe())
    }
}

/// A silent [`MovePort`] at `rate` around [`CB_CENTER_HZ`], started.
fn move_port(dir: &Path, rate: u32) -> Arc<MovePort> {
    let iq = vec![Complex::new(0.0f32, 0.0); rate as usize];
    let meta = zeta_dsp::fixtures::write_fixture(dir, "cb", &iq, rate, CB_CENTER_HZ);
    let opts = FileOpts {
        realtime: true,
        block_samples: 16_384,
        repeat: true,
        tune_range: Some((Hz(470_000_000), Hz(480_000_000))),
    };
    let inner = Arc::new(FileSource::open(SourceId("cb".into()), &meta, opts).unwrap());
    Arc::new(MovePort {
        inner,
        next: Mutex::new(None),
        fault: Mutex::new(None),
        healed: tokio::sync::watch::channel(0).0,
    })
}

/// `source_ensure` with `widen` of `cb` to `center_hz` at `rate`.
async fn widen(node: &Node, center_hz: u64, rate: u32) -> Result<OpResult, String> {
    let op: Op = serde_json::from_value(serde_json::json!({
        "op": "source_ensure", "source": "cb", "center_hz": center_hz,
        "bandwidth_hz": rate, "replace": [], "widen": true
    }))
    .unwrap();
    node.apply(op).await.map_err(|e| format!("{e:?}"))
}

/// Every job of `ids` running, and `cb`'s bank at `band` with `consumers` bins taken
/// (`None`: no bank).
fn moved(node: &Node, ids: &[JobId], band: Tuning, consumers: Option<usize>) -> bool {
    let jobs = node.job_list();
    let running = ids.iter().all(|id| {
        jobs.iter()
            .any(|r| &r.id == id && r.state == JobState::Running)
    });
    let bank = node.bank(&SourceId("cb".into()));
    running
        && match consumers {
            Some(n) => bank.is_some_and(|b| b.band() == band && b.consumers() == n),
            None => bank.is_none(),
        }
}

/// Move `cb` to `center_hz` and back to where it was, each time waiting for `ids` running
/// with the bank `consumers` gives, and still so a second later: no run that waited for
/// its relaunch ended on the new band's first block.
async fn away_and_back(node: &Node, port: &MovePort, ids: &[JobId], consumers: Option<usize>) {
    let home = port.current().unwrap();
    for center_hz in [home.center_hz.0 - 200_000, home.center_hz.0] {
        let rate = home.bandwidth_hz.0 as u32;
        let r = widen(node, center_hz, rate).await;
        assert!(matches!(r, Ok(OpResult::Tuning(_))), "{r:?}");
        let band = Tuning {
            center_hz: Hz(center_hz),
            bandwidth_hz: home.bandwidth_hz,
        };
        until(
            "every job running after the move",
            Duration::from_secs(15),
            || moved(node, ids, band, consumers),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(moved(node, ids, band, consumers), "after {center_hz} Hz");
        assert_eq!(port.current(), Some(band));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_narrow_capture_s_bank_jobs_survive_a_move_away_and_back_on_a_bank() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
        .await
        .unwrap();
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    away_and_back(&node, &port, &ids, Some(BANK_MIN_CHANNELS)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wide_capture_s_bank_jobs_survive_a_widen() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), RATE_HZ);
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
        .await
        .unwrap();
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &bank_note())
    })
    .await;
    away_and_back(&node, &port, &ids, Some(BANK_MIN_CHANNELS)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_narrow_capture_s_direct_jobs_stay_direct_across_a_move_away_and_back() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
        .await
        .unwrap();
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32 - 1).await;
    let direct = serde_json::json!({"path": "direct", "reason": "no bank"});
    until("every job direct", Duration::from_secs(5), || {
        all_noted(&node, &ids, &direct)
    })
    .await;
    // The decision at each tune counts the 19 the capture holds: no bank, so the
    // relaunched jobs stay direct.
    away_and_back(&node, &port, &ids, None).await;
    assert!(all_noted(&node, &ids, &direct));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_move_leaves_every_holder_running_unmarked_on_the_old_capture() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    let home = port.current().unwrap();
    let settled = || {
        moved(&node, &ids, home, Some(BANK_MIN_CHANNELS))
            && ids.iter().all(|id| !node.debug_relaunch_marked(id))
            && port.current() == Some(home)
    };

    // Refused before any tune: the band leaves the holders outside.
    let r = widen(&node, home.center_hz.0 + 900_000, CB_RATE_HZ).await;
    assert!(r.is_err(), "{r:?}");
    assert!(settled());

    // Refused after the tune: the port grants a band 700 kHz off the one asked, which
    // leaves the holders outside, and holds it until every bank-path run has seen its
    // blocks and ended; the capture is tuned back and the runs relaunched there.
    *port.next.lock().unwrap() = Some(NextTune {
        skew_hz: 700_000,
        hold_until: Some(until_no_run(&node, &ids)),
        ..Default::default()
    });
    let r = widen(&node, home.center_hz.0 - 200_000, CB_RATE_HZ).await;
    assert!(r.is_err(), "{r:?}");
    until(
        "every holder running on the old capture's bank",
        Duration::from_secs(15),
        settled,
    )
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(settled());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_stop_during_a_move_stays_stopped() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    // One over the count, so the 20 left still make a bank.
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32 + 1).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    let (stopped, rest) = (ids[0].clone(), ids[1..].to_vec());
    let landed = Arc::new(AtomicBool::new(false));
    let stop = {
        let (node, job, landed) = (node.clone(), stopped.clone(), landed.clone());
        // The stop records the job stopped at once; its reply waits for the run to idle
        // the port, under the gate the move holds. The flag is the record's change.
        Box::new(move || {
            tokio::spawn(async move {
                let stop = node.apply(Op::JobStop { job: job.clone() });
                tokio::pin!(stop);
                loop {
                    tokio::select! {
                        r = &mut stop => {
                            assert!(r.is_ok(), "job_stop: {r:?}");
                            break;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(5)) => {}
                    }
                    let state = node.job_list().into_iter().find(|r| r.id == job);
                    if state.is_some_and(|r| r.state == JobState::Stopped) {
                        landed.store(true, Ordering::SeqCst);
                    }
                }
            });
        })
    };
    // The stop lands while the holders are marked: during the move's tune, which holds
    // until it has, and every other run has failed on the new band.
    let held = until_no_run(&node, &ids);
    let hold_until = {
        let landed = landed.clone();
        Box::new(move || landed.load(Ordering::SeqCst) && held())
    };
    *port.next.lock().unwrap() = Some(NextTune {
        before: Some(stop),
        hold_until: Some(hold_until),
        ..Default::default()
    });
    let home = port.current().unwrap();
    let away = Tuning {
        center_hz: Hz(home.center_hz.0 - 200_000),
        bandwidth_hz: home.bandwidth_hz,
    };
    let r = widen(&node, away.center_hz.0, CB_RATE_HZ).await;
    assert!(
        landed.load(Ordering::SeqCst),
        "the stop landed before the move returned"
    );
    assert!(matches!(r, Ok(OpResult::Tuning(_))), "{r:?}");
    let ended = || {
        node.job_list()
            .iter()
            .any(|r| r.id == stopped && r.state == JobState::Stopped)
            && !node.debug_relaunch_marked(&stopped)
    };
    until(
        "the others on the new bank",
        Duration::from_secs(15),
        || moved(&node, &rest, away, Some(BANK_MIN_CHANNELS)) && ended(),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(ended(), "the stopped job stays stopped");
    let holders = sources(&node).await[0].holders.clone();
    assert!(
        !holders.contains(&stopped),
        "its lease is let go: {holders:?}"
    );
}

/// Every job of `ids` settled after a move: unmarked, and running with a live run or
/// failed with a reason; and every lease holder of `cb` with a live run.
async fn settled_after_move(node: &Node, ids: &[JobId]) -> Result<(), String> {
    let jobs = node.job_list();
    for id in ids {
        let state = jobs.iter().find(|r| &r.id == id).map(|r| r.state.clone());
        let ok = match &state {
            Some(JobState::Running) => node.debug_has_run(id),
            Some(JobState::Failed { reason }) => !reason.is_empty(),
            _ => false,
        };
        if !ok || node.debug_relaunch_marked(id) {
            return Err(format!(
                "job {}: {state:?}, marked {}, run {}",
                id.0,
                node.debug_relaunch_marked(id),
                node.debug_has_run(id)
            ));
        }
    }
    let holders = sources(node).await[0].holders.clone();
    match holders.iter().find(|h| !node.debug_has_run(h)) {
        Some(h) => Err(format!("holder {} has no run", h.0)),
        None => Ok(()),
    }
}

/// Poll [`settled_after_move`] until it holds, panicking with the last miss after `within`.
async fn until_settled(node: &Node, ids: &[JobId], within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        match settled_after_move(node, ids).await {
            Ok(()) => return,
            Err(e) => assert!(tokio::time::Instant::now() < deadline, "timed out: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_cut_short_leaves_no_job_running_without_a_run() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    // The tune is made and holds until the move is dropped, as a transport's timeout drops
    // the op's future, once the bank-path runs have seen the new band and failed marked.
    let away = port.current().unwrap().center_hz.0 - 200_000;
    let task = move_held_by_the_tune(&node, &port, &ids, away).await;
    task.abort();
    assert!(
        task.await.is_err_and(|e| e.is_cancelled()),
        "the move is cut short"
    );
    until_settled(&node, &ids, Duration::from_secs(15)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    if let Err(e) = settled_after_move(&node, &ids).await {
        panic!("a second later: {e}");
    }
    // The runs that failed while marked were relaunched on the capture as it stands.
    let running = node
        .job_list()
        .iter()
        .filter(|r| ids.contains(&r.id) && r.state == JobState::Running)
        .count();
    assert_eq!(running, ids.len(), "{:?}", node.job_list());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_during_a_move_is_recovered_at_the_heal() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    // The port faults once the move's tune is made, while the holders are marked.
    let fault = {
        let port = port.clone();
        Box::new(move || *port.fault.lock().unwrap() = Some("unplugged".into()))
    };
    *port.next.lock().unwrap() = Some(NextTune {
        after: Some(fault),
        hold_until: Some(until_no_run(&node, &ids)),
        ..Default::default()
    });
    let home = port.current().unwrap();
    let _ = widen(&node, home.center_hz.0 - 200_000, CB_RATE_HZ).await;
    // Every holder fails with the source's fault, through the end that opens the fault's
    // recovery: none is left marked or running on nothing.
    let faulted = |node: &Node| {
        let jobs = node.job_list();
        ids.iter().all(|id| {
            jobs.iter().any(|r| {
                &r.id == id
                    && matches!(&r.state, JobState::Failed { reason }
                        if reason.starts_with("source cb: "))
            }) && !node.debug_relaunch_marked(id)
        })
    };
    until(
        "every holder failed with the fault",
        Duration::from_secs(15),
        || faulted(&node),
    )
    .await;
    port.heal();
    until(
        "every holder running again after the heal",
        Duration::from_secs(15),
        || {
            let jobs = node.job_list();
            ids.iter().all(|id| {
                jobs.iter()
                    .any(|r| &r.id == id && r.state == JobState::Running)
                    && node.debug_has_run(id)
            })
        },
    )
    .await;
    until_settled(&node, &ids, Duration::from_secs(5)).await;
}

/// Start a `widen` of `cb` to `away` whose tune holds until the move is dropped, and wait
/// until every job of `ids` has failed while marked (no live run). The caller cuts the
/// move short by aborting the task returned.
async fn move_held_by_the_tune(
    node: &Arc<Node>,
    port: &MovePort,
    ids: &[JobId],
    away: u64,
) -> tokio::task::JoinHandle<Result<OpResult, String>> {
    *port.next.lock().unwrap() = Some(NextTune {
        hold: Duration::from_secs(60),
        ..Default::default()
    });
    let task = {
        let node = node.clone();
        tokio::spawn(async move { widen(&node, away, CB_RATE_HZ).await })
    };
    until(
        "every bank-path run failed while marked",
        Duration::from_secs(15),
        || ids.iter().all(|id| !node.debug_has_run(id)),
    )
    .await;
    assert!(ids.iter().all(|id| node.debug_relaunch_marked(id)));
    task
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retune_after_a_move_cut_short_is_not_undone_by_the_move_s_settle() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    // The settle of the move cut short waits before the gate, as one a client's retry
    // overtakes does.
    let (reached, resume) = zeta_core::test_fixtures::pause_at("cut_settle");
    let away = port.current().unwrap().center_hz.0 - 200_000;
    let task = move_held_by_the_tune(&node, &port, &ids, away).await;
    task.abort();
    reached.await.unwrap();
    // A retune of one held job, inside the capture as it stands, takes the gate first.
    let (job, want) = (ids[0].clone(), away - 150_000);
    let r = node
        .apply(Op::JobRetune {
            job: job.clone(),
            center_hz: Hz(want),
            bandwidth_hz: Hz(BANDWIDTH_HZ),
            bin_hz: None,
            replace: vec![],
        })
        .await;
    assert!(matches!(r, Ok(OpResult::Job(_))), "job_retune: {r:?}");
    resume.send(()).unwrap();
    // The settle holds the gate once another held job runs again; the gate is free for
    // the test once the settle is done.
    until("the settle under way", Duration::from_secs(15), || {
        ids[1..].iter().any(|id| node.debug_has_run(id))
    })
    .await;
    drop(node.debug_gate(&SourceId("cb".into())).await);
    let rec = node.job_list().into_iter().find(|r| r.id == job).unwrap();
    assert_eq!(rec.tuning.center_hz, Hz(want), "{rec:?}");
    assert_eq!(rec.state, JobState::Running);
    assert!(node.debug_has_run(&job), "the retuned job runs");
    until_settled(&node, &ids, Duration::from_secs(15)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_cut_short_inside_its_settle_s_relaunch_leaves_no_job_without_a_run() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let port = move_port(dir.path(), CB_RATE_HZ);
    let node = Arc::new(
        Node::open(cfg(dir.path(), pfb()), registry(), vec![port.clone()])
            .await
            .unwrap(),
    );
    port.inner.start();
    let ids = plan_start(&node, BANK_MIN_CHANNELS as u32).await;
    until("every job on the bank", Duration::from_secs(5), || {
        all_noted(&node, &ids, &cb_bank_note())
    })
    .await;
    // Refused after the tune (the band granted 700 kHz off leaves the holders outside),
    // held until the bank-path runs have failed marked; the settle then relaunches them on
    // the old capture, and the move is cut short inside the first relaunch.
    *port.next.lock().unwrap() = Some(NextTune {
        skew_hz: 700_000,
        hold_until: Some(until_no_run(&node, &ids)),
        ..Default::default()
    });
    let (reached, _resume) = zeta_core::test_fixtures::pause_at("relaunch");
    let home = port.current().unwrap();
    let task = {
        let node = node.clone();
        tokio::spawn(async move { widen(&node, home.center_hz.0 - 200_000, CB_RATE_HZ).await })
    };
    reached.await.unwrap();
    task.abort();
    assert!(task.await.is_err_and(|e| e.is_cancelled()));
    until_settled(&node, &ids, Duration::from_secs(15)).await;
    let cut: Vec<_> = node
        .job_list()
        .into_iter()
        .filter(|r| ids.contains(&r.id) && r.state != JobState::Running)
        .collect();
    assert!(
        cut.len() == 1
            && matches!(&cut[0].state, JobState::Failed { reason } if reason == "move cut short"),
        "{cut:?}"
    );
}
