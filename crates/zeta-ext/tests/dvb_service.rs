//! A synthetic multiplex through the service filter and the installed AV decoder.
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::modes::av_file;
use zeta_core::stage::{Stage, StageContext};
use zeta_core::stream::{Frame, Payload, StreamBus, TransportContainer, VideoFormat, VideoPart};
use zeta_core::ts_service::TsServiceStage;
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ext::av_decode::AvDecodeStage;
use zeta_ext::av_trial::{AvPolicy, AvTrials, Choice, Device, DeviceSource, TrialsHandle};

const FIXTURE: &[u8] = include_bytes!("../../../modes/fixtures/tv-test.ts");
const MS: i64 = 1_000_000;

fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

fn no_ffmpeg() -> bool {
    if zeta_ext::proc::find_handler(&["ffmpeg".into()]).is_none() {
        eprintln!("skipped: ffmpeg is not installed");
        return true;
    }
    false
}

/// A frame as the test received it: the wall time it arrived and the frame.
struct Got {
    at_ns: u64,
    frame: Frame,
}

impl Got {
    fn start(&self) -> i64 {
        self.frame.provenance.span.start_ns.0 as i64
    }
    fn end(&self) -> i64 {
        self.frame.provenance.span.end_ns.0 as i64
    }
    /// How long after its span's start the frame arrived.
    fn late(&self) -> i64 {
        self.at_ns as i64 - self.start()
    }
}

/// Records every frame of `rx` with its arrival time until the stream closes.
fn collect(mut rx: broadcast::Receiver<Frame>) -> tokio::task::JoinHandle<Vec<Got>> {
    tokio::spawn(async move {
        let mut got = Vec::new();
        loop {
            match rx.recv().await {
                Ok(frame) => got.push(Got {
                    at_ns: wall_ns(),
                    frame,
                }),
                Err(broadcast::error::RecvError::Lagged(n)) => panic!("lagged {n}"),
                Err(broadcast::error::RecvError::Closed) => return got,
            }
        }
    })
}

/// The 90 kHz PCR base of a packet that carries one.
fn pcr(packet: &[u8]) -> Option<u64> {
    let adaptation = packet[3] & 0x20 != 0 && packet[4] >= 7 && packet[5] & 0x10 != 0;
    adaptation.then(|| {
        (u64::from(packet[6]) << 25)
            | (u64::from(packet[7]) << 17)
            | (u64::from(packet[8]) << 9)
            | (u64::from(packet[9]) << 1)
            | (u64::from(packet[10]) >> 7)
    })
}

/// The multiplex's packets grouped by the second of PCR they follow.
fn seconds_of_multiplex(mux: &[u8]) -> Vec<Vec<&[u8]>> {
    let mut groups: Vec<Vec<&[u8]>> = vec![vec![]];
    let mut first = None;
    for packet in mux.chunks(188) {
        if let Some(base) = pcr(packet) {
            let first = *first.get_or_insert(base);
            let second = ((base - first) / 90_000) as usize;
            while groups.len() <= second {
                groups.push(vec![]);
            }
        }
        groups.last_mut().unwrap().push(packet);
    }
    groups
}

/// The multiplex's packets in groups of `slot` each at the file's own byte rate (the bytes
/// between its first and last PCR over the time between them), as `fake_ts` sends it. PCRs
/// are tens of ms apart, so grouping by the PCR alone would make clumps, not an even stream.
fn slots_of_multiplex(mux: &[u8], slot: Duration) -> Vec<Vec<&[u8]>> {
    let packets: Vec<&[u8]> = mux.chunks(188).collect();
    let pcrs: Vec<(usize, u64)> = packets
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, pcr(p)?)))
        .collect();
    let ((i0, t0), (i1, t1)) = (pcrs[0], *pcrs.last().unwrap());
    // Packets a slot holds, in thousandths of a packet.
    let per_slot =
        (i1 - i0) as u128 * 90_000 * slot.as_nanos() * 1000 / (u128::from(t1 - t0) * 1_000_000_000);
    let mut groups: Vec<Vec<&[u8]>> = vec![];
    for (i, packet) in packets.into_iter().enumerate() {
        let k = (i as u128 * 1000 / per_slot) as usize;
        while groups.len() <= k {
            groups.push(vec![]);
        }
        groups[k].push(packet);
    }
    groups
}

enum Feed {
    AllAtOnce,
    SecondBursts,
    /// As `SecondBursts`, with the first frame of the given second marked `gap`.
    GapAt(usize),
    /// As `SecondBursts`, the fixture this many times end to end: its clock steps back between
    /// them, as a looping source's does.
    Passes(usize),
    /// As `Passes`, in frames of 5 ms of the multiplex each, sent every 5 ms (as `fake_ts`
    /// sends a live stream), not a second at a time.
    Even(usize),
    /// As `Even(1)`, but nothing is fed for the second duration once the first has passed:
    /// the feed stops, and goes on from where it stopped.
    Stall(Duration, Duration),
}

struct Run {
    pictures: Vec<Got>,
    /// The thumbnail stream's frames.
    thumbs: Vec<Got>,
    sound: Vec<Got>,
    /// What the decoder noted in its context.
    notes: Vec<serde_json::Value>,
    /// The wall time each packet of the multiplex's first pass was given to the stage (empty
    /// when it was given all at once).
    fed: Vec<u64>,
}

/// Runs `ts_service` and `av_decode` over the fixture for `service`, fed as `feed` says,
/// its sound on PID 257 and its picture on the `jpeg` row.
async fn run(service: u16, video: bool, feed: Feed) -> Run {
    run_with(service, video, Some(257), None, feed).await
}

/// As [`run`], with the sound's PID (`None`: a service without sound) and the picture's row.
async fn run_with(
    service: u16,
    video: bool,
    audio_pid: Option<u16>,
    pipeline: Option<&str>,
    feed: Feed,
) -> Run {
    run_at(service, video, audio_pid, pipeline, "full", feed).await
}

/// As [`run_with`], the picture (when a row is named) at `rate`.
async fn run_at(
    service: u16,
    video: bool,
    audio_pid: Option<u16>,
    pipeline: Option<&str>,
    rate: &str,
    feed: Feed,
) -> Run {
    let stage = AvDecodeStage::default();
    run_stage(stage, service, video, audio_pid, pipeline, rate, feed).await
}

/// As [`run_at`], on `stage`.
async fn run_stage(
    stage: AvDecodeStage,
    service: u16,
    video: bool,
    audio_pid: Option<u16>,
    pipeline: Option<&str>,
    rate: &str,
    feed: Feed,
) -> Run {
    run_on(
        stage, FIXTURE, service, video, audio_pid, pipeline, rate, feed,
    )
    .await
}

/// As [`run_stage`], over the multiplex `mux_bytes`.
#[allow(clippy::too_many_arguments)]
async fn run_on(
    stage: AvDecodeStage,
    mux_bytes: &[u8],
    service: u16,
    video: bool,
    audio_pid: Option<u16>,
    pipeline: Option<&str>,
    rate: &str,
    feed: Feed,
) -> Run {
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
    let register = |k| bus.register(k, prov.clone());
    let mux = register(StreamKind::Ts);
    let single = register(StreamKind::Ts);
    let picture = video.then(|| register(StreamKind::Video));
    let thumb = video.then(|| register(StreamKind::Video));
    let sound = audio_pid.map(|_| register(StreamKind::Audio));
    let pictures = picture.as_ref().map(|p| collect(bus.subscribe(p).unwrap()));
    let thumbs = thumb.as_ref().map(|p| collect(bus.subscribe(p).unwrap()));
    let sounds = sound.as_ref().map(|s| collect(bus.subscribe(s).unwrap()));
    let filter_rx = bus.subscribe(&mux).unwrap();
    let decoder_rx = bus.subscribe(&single).unwrap();
    let stop = CancellationToken::new();
    let (sender, out, ctx, cancel) = (
        bus.clone(),
        single.clone(),
        StageContext::new(source.clone()),
        stop.clone(),
    );
    let filter = tokio::spawn(async move {
        TsServiceStage::default()
            .run(
                serde_json::json!({ "service": service }),
                vec![filter_rx],
                vec![out],
                sender,
                cancel,
                ctx,
            )
            .await
    });
    let picture_params =
        pipeline.map(|row| serde_json::json!({"width": 640, "rate": rate, "pipeline": row}));
    let args = serde_json::json!({"service":service,"name":"ZETA TEST","video":video,
        "audio_pid":audio_pid,"picture":picture_params});
    let notes = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = StageContext::new(source);
    let noted = notes.clone();
    ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
    let (sender, cancel) = (bus.clone(), stop.clone());
    let mut outputs: Vec<_> = picture
        .iter()
        .chain(&thumb)
        .chain(&sound)
        .cloned()
        .collect();
    outputs.push(register(StreamKind::Event));
    let decoder = tokio::spawn(async move {
        stage
            .run(args, vec![decoder_rx], outputs, sender, cancel, ctx)
            .await
    });
    let publish = |packets: &[&[u8]], gap: bool| {
        for (i, chunk) in packets.chunks(50).enumerate() {
            bus.publish(Frame::new(
                mux.clone(),
                prov.clone(),
                Payload::Ts {
                    container: TransportContainer::Mpegts,
                    gap: gap && i == 0,
                    data: Arc::from(chunk.concat()),
                },
            ));
        }
    };
    let second = Duration::from_secs(1);
    let stall = match feed {
        Feed::Stall(at, long) => Some((at, long)),
        _ => None,
    };
    let (gap_at, passes, slot) = match feed {
        Feed::AllAtOnce => {
            publish(&mux_bytes.chunks(188).collect::<Vec<_>>(), false);
            (None, 0, second)
        }
        Feed::Stall(..) => (Some(usize::MAX), 1, Duration::from_millis(5)),
        Feed::SecondBursts => (Some(usize::MAX), 1, second),
        Feed::GapAt(k) => (Some(k), 1, second),
        Feed::Passes(n) => (Some(usize::MAX), n, second),
        Feed::Even(n) => (Some(usize::MAX), n, Duration::from_millis(5)),
    };
    let mut fed = Vec::new();
    if let Some(gap_at) = gap_at {
        let start = tokio::time::Instant::now();
        let slots = if slot == second {
            seconds_of_multiplex(mux_bytes)
        } else {
            slots_of_multiplex(mux_bytes, slot)
        };
        let all = slots.iter().cycle().take(slots.len() * passes);
        for (k, packets) in all.enumerate() {
            let at = slot * k as u32;
            let held = stall.filter(|s| at >= s.0).map_or(Duration::ZERO, |s| s.1);
            tokio::time::sleep_until(start + at + held).await;
            if !packets.is_empty() {
                publish(packets, k == gap_at);
            }
            if k < slots.len() {
                fed.extend(std::iter::repeat_n(wall_ns(), packets.len()));
            }
        }
    }
    bus.unregister(&mux);
    tokio::time::timeout(Duration::from_secs(5), filter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    bus.unregister(&single);
    tokio::time::timeout(Duration::from_secs(10), decoder)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    for s in picture.iter().chain(&thumb).chain(&sound) {
        bus.unregister(s);
    }
    let got = |c: Option<tokio::task::JoinHandle<Vec<Got>>>| async move {
        match c {
            Some(c) => c.await.unwrap(),
            None => vec![],
        }
    };
    let notes = notes.lock().unwrap().clone();
    Run {
        pictures: got(pictures).await,
        thumbs: got(thumbs).await,
        sound: got(sounds).await,
        notes,
        fed,
    }
}

/// The last `pacer` counters the decoder noted, `(resets, dry)`.
fn pacer_noted(run: &Run) -> Option<(u64, u64)> {
    run.notes.iter().rev().find_map(|n| {
        let p = n.get("pacer")?;
        Some((p["resets"].as_u64()?, p["dry"].as_u64()?))
    })
}

/// The span starts of the first of each run of items `bright` holds for.
fn onsets(frames: &[Got], bright: impl Fn(&Got) -> bool) -> Vec<i64> {
    let mut was = false;
    let mut out = Vec::new();
    for f in frames {
        let is = bright(f);
        if is && !was {
            out.push(f.start());
        }
        was = is;
    }
    out
}

fn samples(got: &Got) -> &[f32] {
    match &got.frame.payload {
        Payload::Audio {
            sample_rate_hz,
            channels,
            samples,
        } => {
            assert_eq!((sample_rate_hz.0, *channels), (48_000, 1));
            samples
        }
        p => panic!("expected sound, got {p:?}"),
    }
}

fn jpeg(got: &Got) -> &[u8] {
    match &got.frame.payload {
        Payload::Video {
            width,
            format,
            frame,
            ..
        } => {
            assert_eq!(*width, 640);
            assert_eq!(*format, VideoFormat::Jpeg);
            assert!(frame.starts_with(&[0xff, 0xd8]) && frame.ends_with(&[0xff, 0xd9]));
            frame
        }
        p => panic!("expected a picture, got {p:?}"),
    }
}

fn mean_luma(jpeg: &[u8]) -> f64 {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    let pixels = decoder.decode().unwrap();
    pixels.iter().map(|&p| f64::from(p)).sum::<f64>() / pixels.len() as f64
}

/// Median and worst of how late frames arrived after their spans' starts, in ms.
fn lateness(frames: &[Got]) -> (f64, f64) {
    let mut late: Vec<_> = frames.iter().map(Got::late).collect();
    late.sort();
    let ms = |n: i64| n as f64 / MS as f64;
    (ms(late[late.len() / 2]), ms(*late.last().unwrap()))
}

/// Consecutive spans start `step` apart within `within`; no frame arrived before its span's
/// start; the median frame arrived within 10 ms of it and the worst within 40 ms (one picture).
/// The arrival is taken in the test's own receiving task, so a loaded host's wake-up delays
/// count too: on the field host, beside the live node, medians were about 1 ms and the worst
/// of seven runs 10.2 ms, so 10 ms for every frame would flake.
fn assert_even(what: &str, frames: &[Got], step: i64, within: i64) {
    assert!(frames.len() > 20, "{what}: {} frames", frames.len());
    for w in frames.windows(2) {
        let d = w[1].start() - w[0].start();
        assert!(
            (d - step).abs() <= within,
            "{what}: spans {} ms apart",
            d as f64 / MS as f64
        );
    }
    let (median, worst) = lateness(frames);
    eprintln!(
        "{what}: {} frames, published late by median {median:.2} ms, worst {worst:.2} ms",
        frames.len()
    );
    for f in frames {
        assert!(f.end() > f.start());
        assert!(f.late() >= 0, "{what}: published before its span");
    }
    assert!(
        median <= 10.,
        "{what}: median {median:.2} ms after the span's start"
    );
    assert!(
        worst <= 40.,
        "{what}: worst {worst:.2} ms after the span's start"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn service_decodes_moving_pictures_and_audible_samples() {
    if no_ffmpeg() {
        return;
    }
    let run = run(1, true, Feed::AllAtOnce).await;
    let pictures: Vec<_> = run.pictures.iter().map(jpeg).collect();
    assert!(pictures.len() > 25 && pictures.windows(2).any(|p| p[0] != p[1]));
    assert!(
        run.sound
            .iter()
            .any(|f| samples(f).iter().any(|s| s.abs() > 0.1))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pictures_and_sound_leave_evenly() {
    if no_ffmpeg() {
        return;
    }
    let run = run(1, true, Feed::SecondBursts).await;
    for p in &run.pictures {
        jpeg(p);
        assert_eq!(p.end() - p.start(), 40 * MS);
    }
    assert_even("pictures", &run.pictures, 40 * MS, 5 * MS);
    let full = &run.sound[..run.sound.len() - 1];
    for s in full {
        assert_eq!(samples(s).len(), 960);
        assert_eq!(s.end() - s.start(), 20 * MS);
    }
    assert_even("sound", &run.sound, 20 * MS, MS / 1000);
    // The service's sound and picture are on one clock: within a picture of each other.
    let first = (run.pictures[0].start() - run.sound[0].start()).abs();
    assert!(first < 40 * MS, "first picture and sound {first} ns apart");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_flash_and_the_beep_leave_together() {
    if no_ffmpeg() {
        return;
    }
    let run = run(1, true, Feed::SecondBursts).await;
    // The fixture flashes and beeps together at the start of every second.
    let flashes = onsets(&run.pictures, |p| mean_luma(jpeg(p)) > 200.);
    let beeps = onsets(&run.sound, |s| samples(s).iter().any(|s| s.abs() > 0.1));
    assert!(flashes.len() >= 3, "{} flashes", flashes.len());
    assert_eq!(flashes.len(), beeps.len());
    for (flash, beep) in flashes.iter().zip(&beeps) {
        let skew = flash - beep;
        eprintln!(
            "flash {} ms after the first picture, skew to its beep {:.2} ms",
            (flash - run.pictures[0].start()) / MS,
            skew as f64 / MS as f64
        );
        assert!(skew.abs() < 40 * MS, "skew {skew} ns");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gap_mark_resets_the_pacer_and_is_noted() {
    if no_ffmpeg() {
        return;
    }
    let steady = run(1, true, Feed::SecondBursts).await;
    assert_eq!(pacer_noted(&steady), None, "{:?}", steady.notes);
    let run = run(1, true, Feed::GapAt(2)).await;
    let (resets, _) = pacer_noted(&run).expect("a pacer note");
    assert!(resets >= 1, "{:?}", run.notes);
    assert!(run.pictures.len() > 25 && run.sound.len() > 50);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_radio_service_paces_sound_alone() {
    if no_ffmpeg() {
        return;
    }
    let run = run(3, false, Feed::SecondBursts).await;
    assert!(run.pictures.is_empty());
    assert_even("radio sound", &run.sound, 20 * MS, MS / 1000);
    assert!(
        run.sound
            .iter()
            .any(|f| samples(f).iter().any(|s| s.abs() > 0.1))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_looping_source_keeps_its_pictures_and_sound() {
    if no_ffmpeg() {
        return;
    }
    let run = run(1, true, Feed::Passes(2)).await;
    let pacer = run
        .notes
        .iter()
        .rev()
        .find_map(|n| n.get("pacer"))
        .expect("a pacer note")
        .clone();
    eprintln!(
        "twice: {} pictures, {} sound frames, {pacer}",
        run.pictures.len(),
        run.sound.len()
    );
    assert_eq!(pacer["restarts"], 1, "{pacer}");
    assert!(pacer["dry"].as_u64().unwrap() <= 1, "{pacer}");
    // One pass of the fixture gives 100 pictures and 201 sound frames: the second pass gives
    // at least 80 % of that again.
    assert!(run.pictures.len() >= 180, "{} pictures", run.pictures.len());
    assert!(run.sound.len() >= 361, "{} sound frames", run.sound.len());
    for (what, frames) in [("pictures", &run.pictures), ("sound", &run.sound)] {
        for w in frames.windows(2) {
            assert!(
                w[1].start() >= w[0].end(),
                "{what}: spans overlap or go back"
            );
        }
    }
    let half = run.pictures.len() / 2;
    assert!(
        run.pictures[half..]
            .windows(2)
            .any(|p| jpeg(&p[0]) != jpeg(&p[1]))
    );
    assert!(
        run.sound[run.sound.len() / 2..]
            .iter()
            .any(|f| samples(f).iter().any(|s| s.abs() > 0.1))
    );
}

/// Set in the re-run of this test binary whose programs run through `stall_ffmpeg`.
const STALL_CHILD: &str = "ZETA_DVB_SERVICE_STALL_CHILD";
/// What the stalled run prints for the parent: its picture count.
const STALLED: &str = "stalled pictures: ";

/// This binary's test `test` again, in a child process whose ffmpeg is `stall_ffmpeg` with
/// the stall file `var` (a `STALL_*` name) present. The wrapper is chosen through the
/// environment, and there is no `set_var` in a threaded test binary.
async fn in_stalled_child(test: &str, var: &str) -> std::process::Output {
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("dvb-service-{test}-{}", std::process::id()));
    std::fs::write(&file, b"").unwrap();
    let out = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
        .env(STALL_CHILD, "1")
        .env(
            "ZETA_HANDLER_FFMPEG",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/stall_ffmpeg"),
        )
        .env(format!("ZETA_PLUGIN_ENV_{var}"), &file)
        .output()
        .await
        .unwrap();
    let _ = std::fs::remove_file(&file);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The child's summary, for the log.
    for line in String::from_utf8_lossy(&out.stderr).lines() {
        if line.starts_with("stalled: ") {
            eprintln!("{line}");
        }
    }
    out
}

/// Sound breaks: consecutive frames more than 1 ms apart, as (where, how long) in ms from
/// the first sound frame.
fn sound_breaks(run: &Run) -> Vec<(f64, f64)> {
    let first = run.sound[0].start();
    let ms = |ns: i64| (ns as f64 / MS as f64).round();
    run.sound
        .windows(2)
        .filter(|w| (w[1].start() - w[0].end()).abs() > MS)
        .map(|w| (ms(w[0].end() - first), ms(w[1].start() - w[0].end())))
        .collect()
}

/// Gaps of more than 1 ms between consecutive pictures, in ms.
fn picture_gaps(run: &Run) -> Vec<f64> {
    run.pictures
        .windows(2)
        .map(|w| w[1].start() - w[0].end())
        .filter(|d| *d > MS)
        .map(|d| d as f64 / MS as f64)
        .collect()
}

/// The last value the decoder noted for the top-level key `key`, 0 when none.
fn noted(run: &Run, key: &str) -> u64 {
    run.notes
        .iter()
        .rev()
        .find_map(|n| n.get(key)?.as_u64())
        .unwrap_or(0)
}

/// The last `pacer` note's counter `key`, 0 when there is none.
fn pacer_count(run: &Run, key: &str) -> u64 {
    run.notes
        .iter()
        .rev()
        .find_map(|n| n.get("pacer")?.get(key)?.as_u64())
        .unwrap_or(0)
}

/// A picture held back 3 s in every 4 s (`stall_ffmpeg`; longer than the pacer holds a
/// picture for the sound, about 1.5 s here, so that it costs some) costs pictures, never sound: over
/// three passes of the fixture (12 s), each sound frame follows the one before within 1 ms,
/// except once at each of the two restarts the clock's steps back make; the pictures shown
/// are fewer than an unstalled run's; the late ones were dropped, and only the restarts
/// re-set the pacer. The wrapper is set through the environment, so the stalled run is this
/// test again in a child process (no `set_var` in a threaded test binary), while the parent
/// makes the unstalled run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_picture_leaves_the_sound_whole() {
    if no_ffmpeg() {
        return;
    }
    if std::env::var_os(STALL_CHILD).is_none() {
        let child = in_stalled_child("a_stalled_picture_leaves_the_sound_whole", "STALL_FILE");
        let (steady, out) = tokio::join!(run(1, true, Feed::Passes(3)), child);
        let text = String::from_utf8_lossy(&out.stdout);
        // `--nocapture` prints a test's output after its `test … ` line, on the same line.
        let stalled: usize = text
            .lines()
            .find_map(|l| l.split(STALLED).nth(1))
            .expect("the stalled run's picture count")
            .trim()
            .parse()
            .unwrap();
        eprintln!(
            "pictures shown: {} unstalled, {stalled} stalled",
            steady.pictures.len()
        );
        assert!(
            stalled < steady.pictures.len(),
            "{stalled} stalled pictures, {} unstalled",
            steady.pictures.len()
        );
        return;
    }
    let run = run(1, true, Feed::Passes(3)).await;
    let restarts = pacer_count(&run, "restarts");
    let breaks = sound_breaks(&run);
    eprintln!(
        "stalled: {} sound frames, released late by median and worst {:.1?} ms, breaks (ms) {breaks:?}; {} pictures, gaps (ms) \
         {:?}; notes {:?}",
        run.sound.len(),
        lateness(&run.sound),
        run.pictures.len(),
        picture_gaps(&run),
        run.notes.last()
    );
    assert!(
        breaks.len() as u64 <= restarts,
        "{} breaks in the sound, {restarts} restarts: {breaks:?}",
        breaks.len()
    );
    assert_eq!(restarts, 2);
    assert!(run.sound.len() >= 540, "{} sound frames", run.sound.len());
    assert!(pacer_count(&run, "late") > 0, "{:?}", run.notes);
    assert!(pacer_count(&run, "resets") <= restarts, "{:?}", run.notes);
    println!("{STALLED}{}", run.pictures.len());
}

/// A picture program that stops reading its input (`stall_ffmpeg` SIGSTOPs it for 3 s in
/// every 4 s, longer than the input pipe and the inbox hold) costs the picture its input, never the sound: fed evenly in 5 ms frames as a
/// live stream is, over three passes of the fixture, the picture's inbox fills and drops
/// frames for the picture alone, the sound's drops none, and each sound frame follows the one
/// before within 1 ms except once at each of the two restarts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_that_stops_reading_leaves_the_sound_whole() {
    if no_ffmpeg() {
        return;
    }
    if std::env::var_os(STALL_CHILD).is_none() {
        in_stalled_child(
            "a_picture_that_stops_reading_leaves_the_sound_whole",
            "STALL_INPUT_FILE",
        )
        .await;
        return;
    }
    let run = run(1, true, Feed::Even(3)).await;
    let restarts = pacer_count(&run, "restarts");
    let breaks = sound_breaks(&run);
    let (picture_lost, sound_lost) = (
        noted(&run, "picture_input_dropped"),
        noted(&run, "sound_input_dropped"),
    );
    eprintln!(
        "stalled: {} sound frames, released late by median and worst {:.1?} ms, breaks (ms) {breaks:?}; {} pictures, gaps (ms) {:?}; \
         picture_input_dropped {picture_lost}, sound_input_dropped {sound_lost}; pacer {:?}",
        run.sound.len(),
        lateness(&run.sound),
        run.pictures.len(),
        picture_gaps(&run),
        run.notes.iter().rev().find_map(|n| n.get("pacer"))
    );
    assert!(
        breaks.len() as u64 <= restarts,
        "{} breaks in the sound, {restarts} restarts: {breaks:?}",
        breaks.len()
    );
    assert_eq!(restarts, 2);
    assert!(picture_lost > 0, "the picture's inbox never filled");
    assert_eq!(sound_lost, 0);
    assert!(run.sound.len() >= 540, "{} sound frames", run.sound.len());
    // The picture goes on between the stops (about 3 s of it in the 12 s).
    assert!(run.pictures.len() > 50, "{} pictures", run.pictures.len());
}

/// A compressed stream's piece: its part, and its size.
fn piece(got: &Got) -> (VideoPart, u32, u32, usize) {
    match &got.frame.payload {
        Payload::Video {
            width,
            height,
            format,
            frame,
            part,
        } => {
            assert_eq!(*format, VideoFormat::Fmp4);
            (part.clone().expect("a part"), *width, *height, frame.len())
        }
        p => panic!("expected a piece, got {p:?}"),
    }
}

/// Checks a compressed run: an init first naming `codecs`, then pieces 40 ms apart, a key
/// at least every 25; prints their sizes and bit rate.
fn assert_compressed(name: &str, run: &Run, codecs: &str) {
    let first = piece(&run.pictures[0]);
    let VideoPart::Init { mime, .. } = &first.0 else {
        panic!("{name}: the first frame is {:?}", first.0)
    };
    assert!(
        mime.starts_with(&format!("video/mp4; codecs=\"{codecs}")),
        "{name}: {mime}"
    );
    assert_eq!((first.1, first.2 % 2), (640, 0), "{name}: {first:?}");
    let pieces: Vec<_> = run.pictures[1..].iter().collect();
    let parts: Vec<_> = pieces.iter().map(|g| piece(g)).collect();
    assert!(
        parts.iter().all(|p| !matches!(p.0, VideoPart::Init { .. })),
        "{name}: one init"
    );
    assert!(parts[0].0.is_key(), "{name}: a key piece first");
    let mut since = 0;
    for p in &parts {
        since = if p.0.is_key() { 0 } else { since + 1 };
        assert!(since < 25, "{name}: 25 deltas in a row");
    }
    let frames: Vec<Got> = run.pictures[1..]
        .iter()
        .map(|g| Got {
            at_ns: g.at_ns,
            frame: g.frame.clone(),
        })
        .collect();
    assert_even(name, &frames, 40 * MS, 5 * MS);
    let keys: Vec<usize> = parts.iter().filter(|p| p.0.is_key()).map(|p| p.3).collect();
    let deltas: Vec<usize> = parts
        .iter()
        .filter(|p| p.0 == VideoPart::Delta)
        .map(|p| p.3)
        .collect();
    let mean = |v: &[usize]| v.iter().sum::<usize>() / v.len().max(1);
    let span_s = (frames.last().unwrap().end() - frames[0].start()) as f64 / 1e9;
    let bytes: usize = parts.iter().map(|p| p.3).sum();
    eprintln!(
        "{name}: init {} B, {} keys of mean {} B, {} deltas of mean {} B (largest {} B), {:.0} kbit/s",
        first.3,
        keys.len(),
        mean(&keys),
        deltas.len(),
        mean(&deltas),
        deltas.iter().max().unwrap_or(&0),
        bytes as f64 * 8. / span_s / 1000.
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_x264_row_publishes_an_init_then_keyed_fragments() {
    if no_ffmpeg() {
        return;
    }
    let run = run_with(1, true, Some(257), Some("x264"), Feed::SecondBursts).await;
    assert_compressed("x264", &run, "avc1.");
    // The sound is as on the jpeg row, and the pieces on its clock.
    assert_even(
        "sound",
        &run.sound[..run.sound.len() - 1],
        20 * MS,
        MS / 1000,
    );
    let first = (run.pictures[1].start() - run.sound[0].start()).abs();
    assert!(first < 80 * MS, "first piece and sound {first} ns apart");
    assert_eq!(noted(&run, "picture_held_to_key"), 0, "{:?}", run.notes);
    // The pieces carry the broadcast's own time, whatever the programs' probe: the fixture's
    // first picture is at 1.48 s.
    let (Payload::Video { frame: init, .. }, Payload::Video { frame: piece, .. }) = (
        &run.pictures[0].frame.payload,
        &run.pictures[1].frame.payload,
    ) else {
        panic!("an init and a piece first")
    };
    let at = first_decode_ns(init, piece).await;
    assert!(
        at.abs_diff(1_480_000_000) < 1_000_000,
        "first piece at {at} ns"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_vp9_row_publishes_an_init_then_keyed_fragments() {
    if no_ffmpeg() {
        return;
    }
    let run = run_with(1, true, Some(257), Some("vp9"), Feed::SecondBursts).await;
    assert_compressed("vp9", &run, "vp09.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_thumb_stream_carries_small_jpegs() {
    if no_ffmpeg() {
        return;
    }
    for row in [None, Some("x264")] {
        let run = run_with(1, true, Some(257), row, Feed::SecondBursts).await;
        let thumbs = &run.thumbs;
        // The fixture is four seconds: about two thumbnails a second.
        assert!(
            (6..=10).contains(&thumbs.len()),
            "{row:?}: {} thumbnails",
            thumbs.len()
        );
        let mut sizes = Vec::new();
        for t in thumbs {
            let Payload::Video {
                width,
                height,
                format,
                frame,
                part,
            } = &t.frame.payload
            else {
                panic!("expected a picture")
            };
            assert_eq!((*width, *format, part), (120, VideoFormat::Jpeg, &None));
            assert!(*height > 0 && *height < 120, "{height}");
            assert!(frame.starts_with(&[0xff, 0xd8]));
            sizes.push(frame.len());
        }
        eprintln!(
            "{row:?}: {} thumbnails of mean {} B",
            thumbs.len(),
            sizes.iter().sum::<usize>() / sizes.len()
        );
        // Unpaced: each is published as it comes, never waiting for the pictures' hold, so
        // the first comes before the first picture is released.
        assert!(
            thumbs[0].at_ns < run.pictures[0].at_ns,
            "{row:?}: the first thumbnail waited for the pictures"
        );
        assert_eq!(pacer_noted(&run), None, "{row:?}: {:?}", run.notes);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picture_only_service_runs() {
    if no_ffmpeg() {
        return;
    }
    for row in [None, Some("x264")] {
        let run = run_with(1, true, None, row, Feed::SecondBursts).await;
        assert!(run.sound.is_empty());
        assert!(!run.thumbs.is_empty(), "{row:?}: no thumbnails");
        match row {
            None => {
                run.pictures.iter().for_each(|p| {
                    jpeg(p);
                });
                assert_even("picture only", &run.pictures, 40 * MS, 5 * MS);
            }
            Some(name) => assert_compressed(name, &run, "avc1."),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_compressed_rows_at_half_rate_key_each_second() {
    if no_ffmpeg() {
        return;
    }
    // Both encoders also put a key on the fixture's flash each second (a scene cut), so on
    // this fixture the gaps hold at a two-second interval too; the interval itself is pinned
    // by `av_rows`' unit test. On a broadcast without such cuts, these are the gaps the
    // interval alone makes. x264 keys the half-rate interval as well as the cuts (measured:
    // 8 keys at `-g 13`, 4 at `-g 25`), so at least 6 shows the interval is the halved one;
    // VP9 keys the cuts alone here (4 either way), so it is held to the gaps.
    for (row, least) in [("x264", 6), ("vp9", 3)] {
        let run = run_at(1, true, Some(257), Some(row), "half", Feed::SecondBursts).await;
        let keys: Vec<i64> = run
            .pictures
            .iter()
            .filter(|g| piece(g).0.is_key())
            .map(Got::start)
            .collect();
        let pieces = run.pictures.len() - 1;
        eprintln!("{row} at half: {pieces} pieces, {} keys", keys.len());
        assert!(
            (40..=60).contains(&pieces),
            "{row}: {pieces} pieces at half rate"
        );
        assert!(keys.len() >= least, "{row}: {} keys", keys.len());
        for w in keys.windows(2) {
            let apart = w[1] - w[0];
            assert!(
                apart <= 1_100 * MS,
                "{row}: key pieces {} ms apart",
                apart / MS
            );
        }
    }
}

/// Render nodes as a test names them, never opened by the test's node.
struct Cards(Vec<Device>);

impl DeviceSource for Cards {
    fn devices(&self) -> Vec<Device> {
        self.0.clone()
    }
    fn memory(&self, _: &Device) -> Option<(u64, u64)> {
        None
    }
    fn open(&self, _: &Device) -> std::io::Result<()> {
        Ok(())
    }
}

/// A stage placing pictures by `trials`.
fn placed_by(trials: Arc<AvTrials>) -> AvDecodeStage {
    let handle = TrialsHandle::default();
    handle.set(trials);
    AvDecodeStage::default().with_trials(handle)
}

/// The `pipeline` notes the decoder made, in order.
fn pipelines(run: &Run) -> Vec<serde_json::Value> {
    run.notes
        .iter()
        .filter_map(|n| n.get("pipeline").cloned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_placed_picture_whose_device_fails_moves_to_the_next_row() {
    if no_ffmpeg() {
        return;
    }
    // A render node no host has: the vaapi row fails at once on it.
    let card = Device {
        path: "/dev/dri/renderD250".into(),
        driver: "amdgpu".into(),
        pci: None,
        group: None,
    };
    let policy = AvPolicy {
        prefer: vec!["vaapi".into()],
        no_trial: true,
        ..AvPolicy::default()
    };
    let trials = AvTrials::with_devices(
        Arc::new(av_file::builtin().clone()),
        policy,
        None,
        Arc::new(Cards(vec![card])),
    );
    let run = run_stage(
        placed_by(trials.clone()),
        1,
        true,
        Some(257),
        None,
        "full",
        Feed::SecondBursts,
    )
    .await;
    assert_eq!(
        pipelines(&run),
        [
            serde_json::json!({"row": "vaapi", "device": "/dev/dri/renderD250", "rate": "full"}),
            serde_json::json!({"row": "jpeg", "device": null, "rate": "full"}),
        ],
        "{:?}",
        run.notes
    );
    // The pictures are the jpeg row's from its start (the fixture's first second or two went to
    // the program that failed, and the next starts at a key picture), and the sound went on.
    assert!(run.pictures.len() > 25, "{} pictures", run.pictures.len());
    let is_jpeg = |g: &Got| match &g.frame.payload {
        Payload::Video { format, .. } => *format == VideoFormat::Jpeg,
        _ => false,
    };
    assert!(run.pictures.iter().all(is_jpeg));
    assert!(run.sound.len() > 150, "{} sound frames", run.sound.len());
    // Nothing else ran on the card: the failure is this start's, noted in the program's
    // words, and the card is not marked full.
    let failed: Vec<_> = run
        .notes
        .iter()
        .filter_map(|n| n.get("pipeline_failed"))
        .collect();
    assert_eq!(failed.len(), 1, "{:?}", run.notes);
    assert_eq!(
        (&failed[0]["row"], &failed[0]["device"]),
        (
            &serde_json::json!("vaapi"),
            &serde_json::json!("/dev/dri/renderD250")
        )
    );
    let reason = failed[0]["reason"].as_str().unwrap();
    assert!(reason.contains("renderD250"), "{reason}");
    let vaapi = |t: &AvTrials| {
        let r = t.record();
        let p = r.pipelines.iter().find(|p| p.row == "vaapi").unwrap();
        (p.running, p.full_at)
    };
    assert_eq!(vaapi(&trials), (0, None));
    // With another service on the card, the same failure marks it full at that one.
    let other = trials.started(&Choice {
        row: "vaapi".into(),
        device: Some("/dev/dri/renderD250".into()),
    });
    let run = run_stage(
        placed_by(trials.clone()),
        1,
        true,
        Some(257),
        None,
        "full",
        Feed::SecondBursts,
    )
    .await;
    assert_eq!(pipelines(&run).len(), 2, "{:?}", run.notes);
    assert!(run.notes.iter().all(|n| n.get("pipeline_failed").is_none()));
    assert_eq!(vaapi(&trials), (1, Some(1)));
    drop(other);
}

/// The decode time of the first fragment after `init`, in nanoseconds.
async fn first_decode_ns(init: &[u8], piece: &[u8]) -> u64 {
    let bytes = [init, piece].concat();
    let mut r = &bytes[..];
    let mut timescale = 0;
    while let Some(s) = zeta_ext::fmp4::next_segment(&mut r, &mut timescale)
        .await
        .unwrap()
    {
        if let zeta_ext::fmp4::Segment::Media(f) = s {
            return f.decode_ns;
        }
    }
    panic!("no fragment")
}

/// The vaapi row on a card this account may open: set `ZETA_TEST_VAAPI=1` to run it (the
/// node's own account on a host with a VAAPI card; skipped otherwise). The NVIDIA cards are
/// reserved, so only a render node of another driver is used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_vaapi_row_on_a_card_publishes_an_init_then_keyed_fragments() {
    if no_ffmpeg() {
        return;
    }
    if std::env::var_os("ZETA_TEST_VAAPI").is_none() {
        eprintln!("skipped: ZETA_TEST_VAAPI is not set");
        return;
    }
    let policy = AvPolicy {
        reserve: vec!["nvidia".into()],
        no_trial: true,
        ..AvPolicy::default()
    };
    let trials = AvTrials::new(Arc::new(av_file::builtin().clone()), policy, None);
    let run = run_stage(
        placed_by(trials),
        1,
        true,
        Some(257),
        Some("vaapi"),
        "full",
        Feed::SecondBursts,
    )
    .await;
    let noted = pipelines(&run);
    eprintln!("vaapi: {noted:?}");
    assert_eq!(noted.len(), 1, "{:?}", run.notes);
    assert_eq!(noted[0]["row"], "vaapi");
    assert_compressed("vaapi", &run, "avc1.");
    let Payload::Video { frame: init, .. } = &run.pictures[0].frame.payload else {
        panic!("an init first")
    };
    let Payload::Video { frame: first, .. } = &run.pictures[1].frame.payload else {
        panic!("a piece after it")
    };
    // The broadcast's own timestamps are kept to the fragments.
    let at = first_decode_ns(init, first).await;
    eprintln!("vaapi: first fragment at {:.3} s", at as f64 / 1e9);
    assert!(at > 1_000_000_000, "first fragment at {at} ns");
    let keys = run
        .pictures
        .iter()
        .skip(1)
        .filter(|g| piece(g).0.is_key())
        .count();
    eprintln!(
        "vaapi: {} pieces, {keys} keys, {} thumbnails",
        run.pictures.len() - 1,
        run.thumbs.len()
    );
    assert!(keys >= 4, "{keys} keys");
    assert!(
        (6..=10).contains(&run.thumbs.len()),
        "{} thumbnails",
        run.thumbs.len()
    );
}

/// A packet's PID.
fn pid_of(packet: &[u8]) -> u16 {
    u16::from_be_bytes([packet[1] & 0x1f, packet[2]])
}

/// The 90 kHz PTS of a packet that starts a PES packet with one.
fn pes_pts(packet: &[u8]) -> Option<u64> {
    if packet[1] & 0x40 == 0 || packet[3] & 0x10 == 0 {
        return None;
    }
    let at = if packet[3] & 0x20 != 0 {
        5 + usize::from(packet[4])
    } else {
        4
    };
    let pes = packet.get(at..)?;
    if pes.len() < 14 || pes[..3] != [0, 0, 1] || pes[7] & 0x80 == 0 {
        return None;
    }
    let p = &pes[9..14];
    Some(
        (u64::from(p[0] >> 1 & 7) << 30)
            | (u64::from(p[1]) << 22)
            | (u64::from(p[2] >> 1) << 15)
            | (u64::from(p[3]) << 7)
            | u64::from(p[4] >> 1),
    )
}

/// Packets a second of `mux`, at its own byte rate from its first PCR to its last: the rate
/// an even feed ([`Feed::Even`]) sends it at.
fn packet_rate(mux: &[u8]) -> f64 {
    let pcrs: Vec<(usize, u64)> = mux
        .chunks(188)
        .enumerate()
        .filter_map(|(i, p)| Some((i, pcr(p)?)))
        .collect();
    let ((i0, t0), (i1, t1)) = (pcrs[0], *pcrs.last().unwrap());
    (i1 - i0) as f64 * 90_000. / (t1 - t0) as f64
}

/// The PES starts of `pid` in `mux`: (PTS, packet index).
fn pes_starts(mux: &[u8], pid: u16) -> Vec<(u64, usize)> {
    mux.chunks(188)
        .enumerate()
        .filter(|(_, p)| pid_of(p) == pid)
        .filter_map(|(i, p)| Some((pes_pts(p)?, i)))
        .collect()
}

/// Service 1's picture and sound PIDs in a multiplex the tests make (as in the fixture).
const PICTURE_PID: u16 = 256;
const SOUND_PID: u16 = 257;
const NULL_PID: u16 = 0x1fff;

/// How long after the picture packets of each PTS the sound packets of the nearest PTS come
/// in `mux` fed evenly, in seconds: their median, least and most.
fn sound_after_picture(mux: &[u8]) -> (f64, f64, f64) {
    let rate = packet_rate(mux);
    let sound = pes_starts(mux, SOUND_PID);
    let mut after: Vec<f64> = pes_starts(mux, PICTURE_PID)
        .into_iter()
        .map(|(pts, i)| {
            let (_, j) = sound.iter().min_by_key(|(p, _)| p.abs_diff(pts)).unwrap();
            (*j as f64 - i as f64) / rate
        })
        .collect();
    after.sort_by(f64::total_cmp);
    (after[after.len() / 2], after[0], *after.last().unwrap())
}

/// A service made at test time as the fixture's service 1 is (a flash and a beep at the start
/// of each second; H.264 picture on PID 256, MP2 sound on 257, one sound frame to a PES), but
/// at a broadcast's rate (8 Mbit/s of 576-line picture in a constant 10 Mbit/s padded with
/// null packets), with each sound PES moved later in the stream to `lead` after the picture
/// of the same PTS, as a broadcast multiplexer sends them: the picture of a moment comes
/// ahead of its sound by the picture decoder's buffer. The timestamps are the encoder's (lip
/// sync holds by construction); only the packets' order changes. A sound packet takes the
/// place of the first null packet at or after its time, and a moved one leaves a null
/// packet; nulls are added at the end for the last of the sound. The multiplex's clock (PCR,
/// on the picture's PID) is made `lead + 0.5 s` behind the timestamps (`-muxdelay`), so even
/// the moved sound comes before its time.
///
/// It starts as a live multiplex does when a service is attached, in the middle: at a key
/// picture's packets, with the sound of `lead` before it in the packets around them (a
/// stream made from its first second would hold no sound for the first `lead`, and the
/// programs' probe would wait for it with the picture's packets in hand, which hides the
/// lead). `seconds` of picture follow; it gives them and how many pictures they are. The
/// result is checked here, and kept in the target's temporary directory.
fn leading_multiplex(lead: Duration, seconds: u32) -> (Vec<u8>, usize) {
    leading_multiplex_with(lead, seconds, 0)
}

/// As [`leading_multiplex`], with `pes_payload` bytes of sound to a PES packet at the least
/// (ffmpeg's `-pes_payload_size`; 0 is one sound frame, 24 ms of this MP2, to a packet; 2304
/// is eight, 192 ms; 2930, ffmpeg's own and the fixture's, ten, 240 ms).
fn leading_multiplex_with(lead: Duration, seconds: u32, pes_payload: u32) -> (Vec<u8>, usize) {
    let ffmpeg = zeta_ext::proc::find_handler(&["ffmpeg".into()]).unwrap();
    let delay = format!("{:.3}", lead.as_secs_f64() + 0.5);
    // Whole seconds made before the cut, so that it falls on a key picture.
    let skip = (lead.as_secs_f64() + 0.5).ceil() as u32;
    let made_s = seconds + skip;
    let picture = format!(
        "testsrc2=size=720x576:rate=50:duration={made_s},\
         drawbox=w=iw:h=ih:color=white:t=fill:enable='lt(mod(t,1),0.08)',\
         tinterlace=mode=interleave_top"
    );
    let sound = format!("aevalsrc='0.4*sin(2*PI*1000*t)*lt(mod(t,1),0.08)':s=48000:d={made_s}");
    let made = std::process::Command::new(ffmpeg)
        .args(["-v", "error", "-f", "lavfi", "-i", &picture])
        .args(["-f", "lavfi", "-i", &sound])
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "libx264",
            "-threads:v",
            "1",
        ])
        .args(["-preset", "veryfast", "-flags:v", "+ilme+ildct"])
        .args(["-x264-params", "tff=1:scenecut=0:weightp=0:nal-hrd=cbr"])
        .args(["-g", "25", "-b:v", "8M", "-minrate", "8M", "-maxrate", "8M"])
        .args(["-bufsize", "8M", "-c:a", "mp2", "-b:a", "96k"])
        .args(["-program", "program_num=1:title=ZETA TEST 1:st=0:st=1"])
        .args(["-muxdelay", &delay, "-muxpreload", &delay])
        .args(["-muxrate", "10000000", "-pes_payload_size"])
        .arg(pes_payload.to_string())
        .args(["-f", "mpegts", "pipe:1"])
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let made = made.stdout;
    let shift = (lead.as_secs_f64() * packet_rate(&made)).round() as usize;
    // A long packet is moved from its own place by the lead less how far after its picture
    // the multiplexer put it already.
    let native = sound_after_picture(&made).0;
    let own_shift = ((lead.as_secs_f64() - native).max(0.) * packet_rate(&made)).round() as usize;
    let pictures = pes_starts(&made, PICTURE_PID);
    let mut null = [0xffu8; 188];
    null[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    // The sound packets with where each should go; the rest in place, a null in each sound
    // packet's.
    let mut out: Vec<[u8; 188]> = Vec::new();
    let mut sound: Vec<([u8; 188], usize)> = Vec::new();
    let mut target = 0;
    for (i, p) in made.chunks(188).enumerate() {
        let packet: [u8; 188] = p.try_into().unwrap();
        if pid_of(p) != SOUND_PID {
            out.push(packet);
            continue;
        }
        if let Some(pts) = pes_pts(p) {
            target = if pes_payload == 0 {
                let (_, at) = pictures
                    .iter()
                    .min_by_key(|(v, _)| v.abs_diff(pts))
                    .unwrap();
                at + shift
            } else {
                // A long packet's own place, as the multiplexer put it on its clock, moved
                // `lead` later: by the picture of the nearest time, its place would move as
                // far as the pictures' order of decoding does from their times.
                i + own_shift
            };
        }
        // In order, after the one before.
        target = target.max(sound.last().map_or(0, |s| s.1 + 1));
        sound.push((packet, target));
        out.push(null);
    }
    let mut at = 0;
    for (packet, target) in sound {
        at = at.max(target);
        while at < out.len() && pid_of(&out[at]) != NULL_PID {
            at += 1;
        }
        while out.len() <= at {
            out.push(null);
        }
        out[at] = packet;
        at += 1;
    }
    // The cut: at the programme table (PID 0, every 100 ms) before the picture's PES of the
    // key picture `skip` seconds in (`-g 25` and no scene cuts: a key picture each second),
    // so the tables come before it; the pictures are those from that key on.
    let key_pts = pictures[0].0 + u64::from(skip) * 90_000;
    let &(_, key) = pictures
        .iter()
        .find(|(pts, _)| *pts == key_pts)
        .expect("a key picture at a whole second");
    let cut = out[..key]
        .iter()
        .rposition(|p| pid_of(p) == 0)
        .expect("a table before the key");
    let mux = out[cut..].concat();
    let shown = pes_starts(&mux, PICTURE_PID)
        .iter()
        .filter(|(pts, _)| *pts >= key_pts)
        .count();
    let (median, least, most) = sound_after_picture(&mux);
    let name = match pes_payload {
        0 => format!("leading-{}ms-{seconds}s.ts", lead.as_millis()),
        n => format!("leading-{}ms-{seconds}s-pes{n}.ts", lead.as_millis()),
    };
    let _ = std::fs::write(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(&name),
        &mux,
    );
    eprintln!(
        "{name}: {} packets, {shown} pictures; the sound of a PTS comes {:.0} ms after its \
         picture (median; least {:.0}, most {:.0}), {:.0} ms before the move",
        mux.len() / 188,
        median * 1e3,
        least * 1e3,
        most * 1e3,
        sound_after_picture(&made).0 * 1e3
    );
    // A long PES packet's time is its first frame's, the picture nearest it up to half a
    // packet away, and it keeps the multiplexer's own place for it.
    let near = match pes_payload {
        0 => 0.04,
        _ => 0.15 + sound_pes_ms(&mux) / 2e3,
    };
    assert!(
        (median - lead.as_secs_f64()).abs() < near,
        "the sound comes {median} s after the picture, not {lead:?}"
    );
    (mux, shown)
}

/// What a run with the picture leading the sound showed: pictures published of those made,
/// the pacer's counts, the picture input's losses, and the skew of each flash to its beep.
struct Led {
    pictures: usize,
    made: usize,
    dropped: u64,
    ahead: u64,
    /// The sound's re-sets for being behind.
    dry: u64,
    input_dropped: u64,
    skews_ms: Vec<f64>,
}

/// Two runs of [`led_on`] at once, each in its own task. In one task, the first to end held
/// the other's feed while it read its pictures (JPEG decoding, seconds of it in a debug
/// build), so the other's sound was starved and re-set as dry, and its last beep came after
/// that re-set: an artefact of the test, not of the stage.
async fn led_together(
    a: (Duration, (Vec<u8>, usize)),
    b: (Duration, (Vec<u8>, usize)),
) -> (Led, Led) {
    let (a, b) = tokio::join!(
        tokio::spawn(led_on(a.0, a.1)),
        tokio::spawn(led_on(b.0, b.1))
    );
    (a.unwrap(), b.unwrap())
}

/// Runs service 1 of [`leading_multiplex`] (`lead`, `seconds`) through the stage with its
/// sound, on the `jpeg` row, fed evenly at real time.
async fn led_by(lead: Duration, seconds: u32) -> Led {
    led_on(lead, leading_multiplex(lead, seconds)).await
}

/// As [`led_by`], on a multiplex already made: made first, since making one holds its
/// thread, which would hold another run's feed in the same task. Runs side by side are each
/// their own task ([`led_together`]): reading one's pictures holds its thread too.
async fn led_on(lead: Duration, (mux, made): (Vec<u8>, usize)) -> Led {
    let run = run_on(
        AvDecodeStage::default(),
        &mux,
        1,
        true,
        Some(SOUND_PID),
        None,
        "full",
        Feed::Even(1),
    )
    .await;
    let flashes = onsets(&run.pictures, |p| mean_luma(jpeg(p)) > 200.);
    let beeps = onsets(&run.sound, |s| samples(s).iter().any(|s| s.abs() > 0.1));
    // Each flash against the beep nearest it.
    let skews_ms: Vec<f64> = flashes
        .iter()
        .filter_map(|f| beeps.iter().map(|b| f - b).min_by_key(|d| d.abs()))
        .map(|d| d as f64 / MS as f64)
        .collect();
    let led = Led {
        pictures: run.pictures.len(),
        made,
        dropped: pacer_count(&run, "dropped"),
        ahead: pacer_count(&run, "ahead"),
        dry: pacer_count(&run, "dry"),
        input_dropped: noted(&run, "picture_input_dropped"),
        skews_ms,
    };
    eprintln!(
        "lead {lead:?}: {} of {} pictures, {} flashes and {} beeps, skews (ms) {:.1?}; \
         picture_input_dropped {}; pacer {:?}",
        led.pictures,
        led.made,
        flashes.len(),
        beeps.len(),
        led.skews_ms,
        led.input_dropped,
        run.notes.iter().rev().find_map(|n| n.get("pacer"))
    );
    led
}

/// Every picture arrives, in step with its sound: at least 90 % of those made, none dropped
/// as ahead or for a full inbox, a flash each second, each within 80 ms of its beep.
fn assert_all_arrive(lead: Duration, led: &Led) {
    assert!(
        led.pictures * 10 >= led.made * 9,
        "lead {lead:?}: {} of {} pictures",
        led.pictures,
        led.made
    );
    assert_eq!(
        (led.dropped, led.ahead, led.dry),
        (0, 0, 0),
        "lead {lead:?}: dropped, ahead, dry"
    );
    assert_eq!(led.input_dropped, 0, "lead {lead:?}: picture_input_dropped");
    assert!(
        led.skews_ms.len() + 1 >= led.made / 25,
        "lead {lead:?}: {} flashes matched",
        led.skews_ms.len()
    );
    for skew in &led.skews_ms {
        assert!(
            skew.abs() < 80.,
            "lead {lead:?}: a flash {skew} ms from its beep"
        );
    }
}

/// A broadcast's picture leads its sound at arrival by its decoder's buffer, often about a
/// second: on the sound's offset each picture is then due about 1.5 s after it is read. It
/// is held and released with its sound, never dropped as ahead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pictures_that_lead_the_sound_by_a_second_all_arrive() {
    if no_ffmpeg() {
        return;
    }
    let lead = Duration::from_millis(1_200);
    assert_all_arrive(lead, &led_by(lead, 8).await);
}

/// As [`pictures_that_lead_the_sound_by_a_second_all_arrive`], at a short lead and a long one
/// (the sound never re-set at 2.5 s either, once each run had its own task).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pictures_that_lead_the_sound_by_less_or_more_all_arrive() {
    if no_ffmpeg() {
        return;
    }
    let (short, long) = (Duration::from_millis(300), Duration::from_millis(2_500));
    let (a, b) = (leading_multiplex(short, 8), leading_multiplex(long, 8));
    let (a, b) = led_together((short, a), (long, b)).await;
    assert_all_arrive(short, &a);
    assert_all_arrive(long, &b);
}

/// The picture's reader takes what its program writes as it comes, whatever the pacer still
/// holds, so the program never stops reading: ten seconds of a clean stream fed evenly at
/// real time, the picture 1.2 s ahead of the sound, lose nothing at the picture's inbox; nor
/// do they at 0.3 s, where a reader that waited for the pacer held its program back the
/// longest (its pictures were held, not dropped as ahead).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clean_stream_never_overflows_the_picture_inbox() {
    if no_ffmpeg() {
        return;
    }
    let leads = [Duration::from_millis(1_200), Duration::from_millis(300)];
    let made = leads.map(|lead| leading_multiplex(lead, 10));
    let [a, b] = made;
    let (a, b) = led_together((leads[0], a), (leads[1], b)).await;
    for (lead, led) in leads.iter().zip([a, b]) {
        assert_eq!(led.input_dropped, 0, "lead {lead:?}: picture_input_dropped");
        assert_eq!(led.dry, 0, "lead {lead:?}: dry");
    }
}

/// A damaged multiplex makes pictures go missing however fast the host is: eight seconds of
/// the picture's packets all flagged (dropped by the service's filter, each frame's loss
/// marked) with the picture program idle step nothing down. The context says the reception
/// is damaged and the pictures missing; the picture stays on its row at the full rate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn damaged_reception_steps_nothing_down() {
    if no_ffmpeg() {
        return;
    }
    let (mut mux, _) = leading_multiplex(Duration::from_millis(300), 20);
    let packets = mux.len() / 188;
    // Seconds 5 to 13 of the 20: every picture packet flagged (then seven clean seconds,
    // past the stage's reception hold, before the input ends).
    for (i, p) in mux.chunks_mut(188).enumerate() {
        if (packets / 4..packets * 13 / 20).contains(&i) && pid_of(p) == PICTURE_PID {
            p[1] |= 0x80;
        }
    }
    let run = run_on(
        AvDecodeStage::default(),
        &mux,
        1,
        true,
        Some(SOUND_PID),
        None,
        "full",
        Feed::Even(1),
    )
    .await;
    let placed: Vec<_> = run
        .notes
        .iter()
        .filter_map(|n| n.get("pipeline"))
        .map(|p| {
            (
                p["row"].as_str().unwrap_or("").to_string(),
                p["rate"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let seen =
        |key: &str, value: serde_json::Value| run.notes.iter().any(|n| n.get(key) == Some(&value));
    eprintln!(
        "damaged: {} pictures; placed {placed:?}; reception damaged {}, pictures missing {}; picture notes {:?}",
        run.pictures.len(),
        seen("reception", "damaged".into()),
        seen("picture_missing", true.into()),
        run.notes
            .iter()
            .filter_map(|n| n.get("picture"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        placed,
        [("jpeg".to_string(), "full".to_string())],
        "{:?}",
        run.notes
    );
    assert!(seen("reception", "damaged".into()), "{:?}", run.notes);
    assert!(
        seen("picture_missing", true.into()),
        "the pictures went missing: {:?}",
        run.notes
    );
    // And both clear once the multiplex is whole again.
    let last = |key: &str| run.notes.iter().rev().find_map(|n| n.get(key)).cloned();
    assert_eq!(
        last("reception"),
        Some(serde_json::Value::Null),
        "{:?}",
        run.notes
    );
    assert_eq!(
        last("picture_missing"),
        Some(serde_json::Value::Null),
        "{:?}",
        run.notes
    );
}

/// A percentile of `values` (sorted here), `p` in `[0, 1]`.
fn percentile(values: &mut [f64], p: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * p).round() as usize]
}

/// The median media time between `mux`'s sound PES packets, in ms: how much sound a packet
/// holds.
fn sound_pes_ms(mux: &[u8]) -> f64 {
    let mut gaps: Vec<f64> = pes_starts(mux, SOUND_PID)
        .windows(2)
        .map(|w| (w[1].0 - w[0].0) as f64 / 90.)
        .collect();
    percentile(&mut gaps, 0.5)
}

/// What a run adds to the multiplex it was fed: for each published sound frame and picture,
/// how long after the packet carrying its media time was given to the stage the frame was
/// published (its span's start), in seconds; and the time from the first packet to the first
/// sound and to the first picture.
struct Added {
    sound: Vec<f64>,
    pictures: Vec<f64>,
    first_sound: f64,
    first_picture: f64,
}

/// Measures a run of service 1 of a [`leading_multiplex`] `mux`. A published frame does not
/// carry its media time, so it is found:
/// - the sound's from its first frame, whose time is that of the first sound PES packet the
///   stage was given (after the first programme map table: the service's filter passes
///   nothing before it), and the frames' spans after it (one offset releases them all);
///   checked: each beep, at the start of a whole second of media, must come out within 15 ms
///   (less than one 24 ms sound frame) of the time of a flash picture (whole seconds from the
///   key picture the multiplex starts at), which holds only if the first sound frame carries
///   the broadcast's own time;
/// - a picture's from the flash before it, plus how far its span is after the flash's; each
///   flash takes its second from the beep published nearest it, which must be within 80 ms
///   (lip sync, asserted for every flash).
///
/// Only frames published at least `after` from the first packet are measured. The sound must
/// not break (a break is a re-set, whose new offset this does not follow).
fn added(run: &Run, mux: &[u8], after: Duration) -> Added {
    assert!(
        !run.sound.is_empty() && !run.pictures.is_empty(),
        "{} sound frames and {} pictures published: {:?}",
        run.sound.len(),
        run.pictures.len(),
        run.notes
    );
    assert_eq!(
        sound_breaks(run),
        vec![],
        "the sound broke: {:?}",
        run.notes
    );
    let ns = |pts: u64| (pts * 1_000_000_000 / 90_000) as i64;
    let fed0 = run.fed[0] as i64;
    let pictures = pes_starts(mux, PICTURE_PID);
    let sound = pes_starts(mux, SOUND_PID);
    let key = ns(pictures[0].0);
    let pmt = mux
        .chunks(188)
        .position(|p| pid_of(p) == 0x1000)
        .expect("a programme map table");
    let first = sound.iter().find(|(_, i)| *i > pmt).expect("sound").0;
    let (sound0, media0) = (run.sound[0].start(), ns(first));
    let media_of = |start: i64| media0 + (start - sound0);
    // When the packet carrying `media` (the PES of the PTS nearest it, or the last at or
    // before it) was given to the stage.
    let arrival = |starts: &[(u64, usize)], media: i64, nearest: bool| {
        let (_, i) = if nearest {
            *starts
                .iter()
                .min_by_key(|(p, _)| ns(*p).abs_diff(media))
                .unwrap()
        } else {
            *starts
                .iter()
                .rev()
                .find(|(p, _)| ns(*p) <= media)
                .unwrap_or(&starts[0])
        };
        run.fed[i] as i64
    };
    let since = |at: i64| at - fed0 >= after.as_nanos() as i64;
    // Each beep: its onset's release time and its media time, a whole second's.
    let loud = |s: &Got| samples(s).iter().position(|v| v.abs() > 0.1);
    let mut beeps: Vec<(i64, i64)> = Vec::new();
    let mut was = false;
    for s in &run.sound {
        let at = loud(s);
        if let (Some(i), false) = (at, was) {
            let onset = s.start() + i as i64 * 1_000_000_000 / 48_000;
            let media = media_of(onset);
            let second = key + ((media - key) as f64 / 1e9).round() as i64 * 1_000_000_000;
            assert!(
                (media - second).abs() < 15 * MS,
                "a beep at {:.3} s of media, not at a whole second ({:.3} s): the first sound \
                 frame does not carry the broadcast's time",
                media as f64 / 1e9,
                second as f64 / 1e9
            );
            beeps.push((onset, second));
        }
        was = at.is_some();
    }
    let sound_added = run
        .sound
        .iter()
        .filter(|s| since(s.start()))
        .map(|s| (s.start() - arrival(&sound, media_of(s.start()), false)) as f64 / 1e9)
        .collect();
    // Each flash: its span's start and its media time, its beep's, within 80 ms of it.
    let flashes: Vec<(i64, i64)> = onsets(&run.pictures, |p| mean_luma(jpeg(p)) > 200.)
        .into_iter()
        .map(|f| {
            let &(b, second) = beeps
                .iter()
                .min_by_key(|(b, _)| b.abs_diff(f))
                .expect("a beep");
            assert!(
                b.abs_diff(f) < 80 * MS as u64,
                "a flash at {:.3} s has no beep within 80 ms (the nearest {:.0} ms off)",
                (f - fed0) as f64 / 1e9,
                (b - f) as f64 / 1e6
            );
            (f, second)
        })
        .collect();
    let mut picture_added = Vec::new();
    for p in &run.pictures {
        let s = p.start();
        let Some(&(at, media)) = flashes.iter().rev().find(|(f, _)| *f <= s) else {
            continue;
        };
        if since(s) {
            picture_added.push((s - arrival(&pictures, media + (s - at), true)) as f64 / 1e9);
        }
    }
    Added {
        sound: sound_added,
        pictures: picture_added,
        first_sound: (sound0 - fed0) as f64 / 1e9,
        first_picture: (run.pictures[0].start() - fed0) as f64 / 1e9,
    }
}

/// Runs service 1 of `mux` (a [`leading_multiplex`] of `lead`) through the stage fed as
/// `feed`, and prints and gives its added delays: (sound median, the node's part of a
/// picture's median, first sound), in seconds. Nothing is lost: every one of the `made`
/// pictures is published, none dropped by the pacer (`late`, `ahead`, `dropped`) nor at a
/// program's input, and every one published after the first five seconds is measured.
async fn measured(
    what: &str,
    lead: Duration,
    (mux, made): (&[u8], usize),
    feed: Feed,
) -> (f64, f64, f64) {
    let lumps = matches!(feed, Feed::SecondBursts);
    let run = run_on(
        AvDecodeStage::default(),
        mux,
        1,
        true,
        Some(SOUND_PID),
        None,
        "full",
        feed,
    )
    .await;
    let after = Duration::from_secs(5);
    let mut a = added(&run, mux, after);
    // The context says what the first sound waited for, once.
    let start: Vec<_> = run
        .notes
        .iter()
        .filter_map(|n| n.get("sound_start"))
        .collect();
    let [serde_json::Value::String(start)] = &start[..] else {
        panic!("{what}: sound_start {start:?}")
    };
    if lumps {
        assert_eq!(
            start,
            "waited 1.2 s for even sound (it came in lumps); the service plays that much later",
            "{what}"
        );
    } else {
        assert!(
            start.starts_with("waited ") && start.ends_with(" ms for even sound"),
            "{what}: {start}"
        );
    }
    let lost = [
        pacer_count(&run, "late"),
        pacer_count(&run, "ahead"),
        pacer_count(&run, "dropped"),
        noted(&run, "picture_input_dropped"),
        noted(&run, "sound_input_dropped"),
    ];
    assert_eq!(
        lost, [0; 5],
        "{what}: late, ahead, dropped, picture and sound input dropped: {:?}",
        run.notes
    );
    assert_eq!(
        run.pictures.len(),
        made,
        "{what}: pictures published: {:?}",
        run.notes
    );
    let fed0 = run.fed[0] as i64;
    let later = run
        .pictures
        .iter()
        .filter(|p| p.start() - fed0 >= after.as_nanos() as i64)
        .count();
    assert!(
        a.sound.len() > 300 && a.pictures.len() == later,
        "{what}: {} sound frames and {} of {later} pictures measured",
        a.sound.len(),
        a.pictures.len(),
    );
    let arrival_lead = sound_after_picture(mux).0;
    let (sound_median, sound_p95) = (
        percentile(&mut a.sound, 0.5),
        percentile(&mut a.sound, 0.95),
    );
    let (picture_median, picture_p95) = (
        percentile(&mut a.pictures, 0.5),
        percentile(&mut a.pictures, 0.95),
    );
    eprintln!(
        "{what} ({:.0} ms of sound to a PES packet, lead {lead:?}): added delay: sound median \
         {:.0} ms, p95 {:.0} ms ({} frames); pictures median {:.0} ms, p95 {:.0} ms ({} \
         pictures), of which the broadcast's lead {:.0} ms and the node's {:.0} ms; first sound \
         {:.0} ms, first picture {:.0} ms after the first input; {start}; pacer {:?}",
        sound_pes_ms(mux),
        sound_median * 1e3,
        sound_p95 * 1e3,
        a.sound.len(),
        picture_median * 1e3,
        picture_p95 * 1e3,
        a.pictures.len(),
        arrival_lead * 1e3,
        (picture_median - arrival_lead) * 1e3,
        a.first_sound * 1e3,
        a.first_picture * 1e3,
        run.notes.iter().rev().find_map(|n| n.get("pacer"))
    );
    (sound_median, picture_median - arrival_lead, a.first_sound)
}

/// The bounds of an even input: a regression to the sound's slow start being kept as delay
/// (1.37 s of sound, 1.38 s of the node's part of a picture's, first sound at 1.33 s before
/// it was cured) fails them.
fn assert_little(what: &str, (sound, picture, first_sound): (f64, f64, f64)) {
    assert!(sound < 0.6, "{what}: sound median {sound} s");
    assert!(
        picture < 0.6,
        "{what}: the node's part of the pictures' delay {picture} s"
    );
    assert!(first_sound < 0.8, "{what}: first sound {first_sound} s");
}

/// How much delay the stage adds, measured (and printed) on the picture-leading input as a
/// live attach sees it: 1.2 s of lead, started mid-stream, fed evenly at real time, one sound
/// frame (24 ms) to a PES packet. A picture's added delay includes the broadcast's own lead of
/// its picture over its sound, which lip sync requires it to wait; the part the node adds on
/// top is printed beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stage_adds_little_delay_to_sound_and_pictures() {
    if no_ffmpeg() {
        return;
    }
    let lead = Duration::from_millis(1_200);
    let (mux, made) = leading_multiplex(lead, 15);
    let even = measured("even", lead, (&mux, made), Feed::Even(1)).await;
    assert_little("24 ms PES", even);
}

/// As [`the_stage_adds_little_delay_to_sound_and_pictures`], with eight and ten sound frames
/// (192 and 240 ms) to a PES packet, as many multiplexers send: an even input whose packets
/// are far apart is still even.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stage_adds_little_delay_with_long_sound_pes_packets() {
    if no_ffmpeg() {
        return;
    }
    let lead = Duration::from_millis(1_200);
    for (bytes, ms) in [(2_304, 192.), (2_930, 240.)] {
        let (mux, made) = leading_multiplex_with(lead, 15, bytes);
        assert!(
            (sound_pes_ms(&mux) - ms).abs() < 1.,
            "{} ms",
            sound_pes_ms(&mux)
        );
        let what = format!("{ms} ms PES");
        let shape = measured(&what, lead, (&mux, made), Feed::Even(1)).await;
        assert_little(&what, shape);
    }
}

/// An input that comes a second at a time is held for its lumps: the sound waits for the
/// input to show how it comes (1.2 s at most) and then plays that far behind it for as long
/// as it plays, without a break, and loses nothing (a lump of a second of the multiplex at
/// once used to overflow the picture program's inbox).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lumpy_input_is_held_for_its_lumps() {
    if no_ffmpeg() {
        return;
    }
    let lead = Duration::from_millis(1_200);
    let (mux, made) = leading_multiplex(lead, 15);
    let (sound, picture, first_sound) =
        measured("lumpy", lead, (&mux, made), Feed::SecondBursts).await;
    // The 1.2 s wait, and each lump's own advance: a lump brings up to a second of the
    // multiplex before its time (a frame late in it arrived with its start).
    assert!(
        sound < 2.5 && picture < 2.5,
        "lumpy: {sound} s, {picture} s"
    );
    assert!(first_sound < 1.5, "lumpy: first sound {first_sound} s");
}

/// The feed stops for 20 s (a handler stall, a source fault being healed) and goes on where
/// it stopped, under the real programs: nothing is restarted, stepped or moved, the words
/// say `no input from the multiplex` while it lasts, the pictures go on by themselves, and
/// the sound's one break is the stall itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_feed_that_stops_costs_only_the_stall() {
    if no_ffmpeg() {
        return;
    }
    let (mux, made) = leading_multiplex(Duration::from_secs(1), 16);
    let (at, long) = (Duration::from_secs(6), Duration::from_secs(20));
    let run = run_on(
        AvDecodeStage::default(),
        &mux,
        1,
        true,
        Some(SOUND_PID),
        None,
        "full",
        Feed::Stall(at, long),
    )
    .await;
    let pictures: Vec<_> = run.notes.iter().filter_map(|n| n.get("picture")).collect();
    let breaks = sound_breaks(&run);
    let stops: Vec<f64> = picture_gaps(&run)
        .into_iter()
        .filter(|g| *g > 1000.)
        .collect();
    eprintln!(
        "{} of {made} pictures; picture notes {pictures:?}; sound breaks {breaks:?}; picture \
         stops {stops:?}; pacer {:?}",
        run.pictures.len(),
        run.notes.iter().rev().find_map(|n| n.get("pacer"))
    );
    // Nothing restarted, stepped, moved or failed: one program, placed once.
    let placed = run.notes.iter().filter(|n| n.get("pipeline").is_some());
    assert_eq!(placed.count(), 1, "{:?}", run.notes);
    assert!(
        run.notes.iter().all(|n| n.get("pipeline_failed").is_none()),
        "{:?}",
        run.notes
    );
    // The words while it lasts, removed when the feed is back.
    assert_eq!(
        pictures,
        [
            &serde_json::json!("jpeg at full rate, no input from the multiplex"),
            &serde_json::Value::Null
        ]
    );
    // The sound breaks once, for the stall and no longer.
    assert_eq!(breaks.len(), 1, "{breaks:?}");
    let stall_ms = long.as_secs_f64() * 1e3;
    assert!(
        (breaks[0].1 - stall_ms).abs() < 1500.,
        "the sound's break {breaks:?} against a stall of {stall_ms} ms"
    );
    // The pictures stop once, and nearly all of those made are shown.
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!((stops[0] - stall_ms).abs() < 2500., "{stops:?}");
    assert!(
        run.pictures.len() * 10 >= made * 8,
        "{} of {made} pictures",
        run.pictures.len()
    );
}
