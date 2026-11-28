//! A synthetic multiplex through the service filter and the installed AV decoder.
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::stage::{Stage, StageContext};
use zeta_core::stream::{Frame, Payload, StreamBus, TransportContainer, VideoFormat};
use zeta_core::ts_service::TsServiceStage;
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ext::av_decode::AvDecodeStage;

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

/// The multiplex's packets grouped by the second of PCR they follow.
fn seconds_of_multiplex() -> Vec<Vec<&'static [u8]>> {
    let mut groups: Vec<Vec<&[u8]>> = vec![vec![]];
    let mut first = None;
    for packet in FIXTURE.chunks(188) {
        let adaptation = packet[3] & 0x20 != 0 && packet[4] >= 7 && packet[5] & 0x10 != 0;
        if adaptation {
            let base = (u64::from(packet[6]) << 25)
                | (u64::from(packet[7]) << 17)
                | (u64::from(packet[8]) << 9)
                | (u64::from(packet[9]) << 1)
                | (u64::from(packet[10]) >> 7);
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

enum Feed {
    AllAtOnce,
    SecondBursts,
    /// As `SecondBursts`, with the first frame of the given second marked `gap`.
    GapAt(usize),
    /// As `SecondBursts`, the fixture this many times end to end: its clock steps back between
    /// them, as a looping source's does.
    Passes(usize),
}

struct Run {
    pictures: Vec<Got>,
    sound: Vec<Got>,
    /// What the decoder noted in its context.
    notes: Vec<serde_json::Value>,
}

/// Runs `ts_service` and `av_decode` over the fixture for `service`, fed as `feed` says.
async fn run(service: u16, video: bool, feed: Feed) -> Run {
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
    let sound = register(StreamKind::Audio);
    let pictures = picture.as_ref().map(|p| collect(bus.subscribe(p).unwrap()));
    let sounds = collect(bus.subscribe(&sound).unwrap());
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
    let args = serde_json::json!({"service":service,"name":"ZETA TEST","video":video,"audio_pid":257,"picture":null});
    let notes = Arc::new(Mutex::new(Vec::new()));
    let mut ctx = StageContext::new(source);
    let noted = notes.clone();
    ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
    let (sender, cancel) = (bus.clone(), stop.clone());
    let mut outputs: Vec<_> = picture.iter().cloned().collect();
    outputs.extend([sound.clone(), register(StreamKind::Event)]);
    let decoder = tokio::spawn(async move {
        AvDecodeStage::default()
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
    let (gap_at, passes) = match feed {
        Feed::AllAtOnce => {
            publish(&FIXTURE.chunks(188).collect::<Vec<_>>(), false);
            (None, 0)
        }
        Feed::SecondBursts => (Some(usize::MAX), 1),
        Feed::GapAt(k) => (Some(k), 1),
        Feed::Passes(n) => (Some(usize::MAX), n),
    };
    if let Some(gap_at) = gap_at {
        let start = tokio::time::Instant::now();
        let seconds = seconds_of_multiplex();
        let all = seconds.iter().cycle().take(seconds.len() * passes);
        for (k, second) in all.enumerate() {
            tokio::time::sleep_until(start + Duration::from_secs(k as u64)).await;
            publish(second, k == gap_at);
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
    if let Some(p) = &picture {
        bus.unregister(p);
    }
    bus.unregister(&sound);
    let pictures = match pictures {
        Some(p) => p.await.unwrap(),
        None => vec![],
    };
    let notes = notes.lock().unwrap().clone();
    Run {
        pictures,
        sound: sounds.await.unwrap(),
        notes,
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

/// The last `pacer` note's counter `key`, 0 when there is none.
fn pacer_count(run: &Run, key: &str) -> u64 {
    run.notes
        .iter()
        .rev()
        .find_map(|n| n.get("pacer")?.get(key)?.as_u64())
        .unwrap_or(0)
}

/// A picture held back 1.5 s in every 3 s (`stall_ffmpeg`) costs pictures, never sound: over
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
        let stall = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("dvb-service-stall-{}", std::process::id()));
        std::fs::write(&stall, b"").unwrap();
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_stalled_picture_leaves_the_sound_whole",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(STALL_CHILD, "1")
            .env(
                "ZETA_HANDLER_FFMPEG",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/stall_ffmpeg"),
            )
            .env("ZETA_PLUGIN_ENV_STALL_FILE", &stall)
            .output();
        let (steady, out) = tokio::join!(run(1, true, Feed::Passes(3)), child);
        let _ = std::fs::remove_file(&stall);
        let out = out.unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // The stalled run's summary, for the log.
        for line in String::from_utf8_lossy(&out.stderr).lines() {
            if line.starts_with("stalled: ") {
                eprintln!("{line}");
            }
        }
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
    let first = run.sound[0].start();
    let ms = |ns: i64| (ns as f64 / MS as f64).round();
    // (where, how long), in ms from the first sound frame.
    let breaks: Vec<(f64, f64)> = run
        .sound
        .windows(2)
        .filter(|w| (w[1].start() - w[0].end()).abs() > MS)
        .map(|w| (ms(w[0].end() - first), ms(w[1].start() - w[0].end())))
        .collect();
    let picture_gaps: Vec<f64> = run
        .pictures
        .windows(2)
        .map(|w| w[1].start() - w[0].end())
        .filter(|d| *d > MS)
        .map(|d| d as f64 / MS as f64)
        .collect();
    eprintln!(
        "stalled: {} sound frames, breaks (ms) {breaks:?}; {} pictures, gaps (ms) \
         {picture_gaps:?}; notes {:?}",
        run.sound.len(),
        run.pictures.len(),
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
