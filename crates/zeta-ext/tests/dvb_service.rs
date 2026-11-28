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
fn seconds_of_multiplex() -> Vec<Vec<&'static [u8]>> {
    let mut groups: Vec<Vec<&[u8]>> = vec![vec![]];
    let mut first = None;
    for packet in FIXTURE.chunks(188) {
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
fn slots_of_multiplex(slot: Duration) -> Vec<Vec<&'static [u8]>> {
    let packets: Vec<&[u8]> = FIXTURE.chunks(188).collect();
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
}

struct Run {
    pictures: Vec<Got>,
    /// The thumbnail stream's frames.
    thumbs: Vec<Got>,
    sound: Vec<Got>,
    /// What the decoder noted in its context.
    notes: Vec<serde_json::Value>,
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
    let (gap_at, passes, slot) = match feed {
        Feed::AllAtOnce => {
            publish(&FIXTURE.chunks(188).collect::<Vec<_>>(), false);
            (None, 0, second)
        }
        Feed::SecondBursts => (Some(usize::MAX), 1, second),
        Feed::GapAt(k) => (Some(k), 1, second),
        Feed::Passes(n) => (Some(usize::MAX), n, second),
        Feed::Even(n) => (Some(usize::MAX), n, Duration::from_millis(5)),
    };
    if let Some(gap_at) = gap_at {
        let start = tokio::time::Instant::now();
        let slots = if slot == second {
            seconds_of_multiplex()
        } else {
            slots_of_multiplex(slot)
        };
        let all = slots.iter().cycle().take(slots.len() * passes);
        for (k, packets) in all.enumerate() {
            tokio::time::sleep_until(start + slot * k as u32).await;
            if !packets.is_empty() {
                publish(packets, k == gap_at);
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
    let VideoPart::Init { mime } = &first.0 else {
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
    assert_eq!(parts[0].0, VideoPart::Key, "{name}: a key piece first");
    let mut since = 0;
    for p in &parts {
        since = if p.0 == VideoPart::Key { 0 } else { since + 1 };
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
    let keys: Vec<usize> = parts
        .iter()
        .filter(|p| p.0 == VideoPart::Key)
        .map(|p| p.3)
        .collect();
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
            .filter(|g| piece(g).0 == VideoPart::Key)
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
            serde_json::json!({"row": "vaapi", "device": "/dev/dri/renderD250"}),
            serde_json::json!({"row": "jpeg", "device": null}),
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
        .filter(|g| piece(g).0 == VideoPart::Key)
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
