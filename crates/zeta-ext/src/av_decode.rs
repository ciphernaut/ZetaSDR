//! Decode one programme with an operator-installed FFmpeg process. Its outputs keep the
//! broadcast's timestamps (fragmented MP4 pictures, fragmented QuickTime PCM), and the
//! service's pictures and sound leave through one [`Pacer`](crate::pacer::Pacer) on the
//! node's wall clock: a frame's span is its release time and its duration.
use crate::fmp4::{self, Segment};
use crate::pacer::{Counts, Due, HOLD, Pacer, SharedPacer, Why};
use crate::proc;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use zeta_core::ops::{PictureRate, ServicePicture};
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus, VideoFormat};
use zeta_core::types::{Hz, Provenance, Span, StreamId, StreamKind, Timestamp};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    service: u16,
    name: String,
    video: bool,
    audio_pid: Option<u16>,
    picture: Option<ServicePicture>,
}

pub struct AvDecodeStage(StageSpec);

impl Default for AvDecodeStage {
    fn default() -> Self {
        Self(StageSpec {
            kind: "av_decode",
            inputs: vec![StreamKind::Ts],
            outputs: vec![StreamKind::Video, StreamKind::Audio, StreamKind::Event],
            params_schema: schemars::schema_for!(Params),
        })
    }
}

fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    if !jpeg.starts_with(&[255, 216]) {
        return None;
    }
    let mut bytes = &jpeg[2..];
    while bytes.len() >= 4 && bytes[0] == 255 {
        let size = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if size < 2 || size + 2 > bytes.len() {
            return None;
        }
        if matches!(bytes[1], 0xc0..=0xc2) && size >= 8 {
            return Some((
                u32::from(u16::from_be_bytes([bytes[7], bytes[8]])),
                u32::from(u16::from_be_bytes([bytes[5], bytes[6]])),
            ));
        }
        bytes = &bytes[2 + size..];
    }
    None
}

/// The latest input frame's provenance: the source, job and channel a release keeps.
type Clock = Arc<Mutex<Option<Provenance>>>;

/// A sound frame: 20 ms at 48 kHz, one channel.
const SOUND_BLOCK: usize = 960;
const SOUND_RATE: u64 = 48_000;
/// How long an overfull reader waits for a next item before it takes the newest it has.
const DRAIN_POLL: Duration = Duration::from_millis(5);
/// Items read ahead of the pacer: few, so the program is still held back by its output.
const READ_AHEAD: usize = 8;
/// A PCR step back of more than this (100 ms at 90 kHz) restarts the program.
const BACK_STEP: u64 = 9_000;
/// How long a program being restarted may take to release what it has.
const RESTART_DRAIN: Duration = Duration::from_secs(3);
const PACKET: usize = 188;

fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// The 90 kHz base of a transport packet's PCR, with its PID; `None` when it carries none.
fn pcr(packet: &[u8]) -> Option<(u16, u64)> {
    if packet.len() < 12 || packet[0] != 0x47 || packet[3] & 0x20 == 0 {
        return None;
    }
    if packet[4] < 7 || packet[5] & 0x10 == 0 {
        return None;
    }
    let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
    let base = (u64::from(packet[6]) << 25)
        | (u64::from(packet[7]) << 17)
        | (u64::from(packet[8]) << 9)
        | (u64::from(packet[9]) << 1)
        | (u64::from(packet[10]) >> 7);
    Some((pid, base))
}

/// Whether the clock stepped back from `last` to `next` by more than [`BACK_STEP`]: a looping
/// source, a multiplex restart or the 33-bit wrap. A forward step is not one.
fn stepped_back(last: u64, next: u64) -> bool {
    next + BACK_STEP < last
}

/// Watches the PCR of the first PID that carries one.
#[derive(Default)]
struct ClockWatch {
    pid: Option<u16>,
    last: Option<u64>,
}

impl ClockWatch {
    /// The index of the first packet in `data` whose PCR steps back from the one before.
    fn back_step(&mut self, data: &[u8]) -> Option<usize> {
        for (i, packet) in data.chunks_exact(PACKET).enumerate() {
            let Some((pid, base)) = pcr(packet) else {
                continue;
            };
            if *self.pid.get_or_insert(pid) != pid {
                continue;
            }
            if self
                .last
                .replace(base)
                .is_some_and(|last| stepped_back(last, base))
            {
                return Some(i);
            }
        }
        None
    }
}

/// An item a reader has read, waiting for the pacer.
struct Item<P> {
    media_ns: u64,
    duration_ns: u64,
    key: bool,
    payload: P,
}

/// Releases `rx`'s items through the pacer: each one at its due time, to `publish` with the
/// release time. An overfull item (more than `HOLD + OVERFULL` ahead) makes the reader drop
/// to the newest key item it can read at once, and the offset is re-set on that one.
async fn pace<P>(
    mut rx: mpsc::Receiver<Item<P>>,
    pacer: &SharedPacer,
    mut publish: impl FnMut(Item<P>, u64),
) {
    while let Some(mut item) = rx.recv().await {
        let due = proc::lock(pacer).due(item.media_ns, wall_ns());
        let at = match due {
            Due::At(at)
            | Due::Reset {
                at,
                why: Why::Jump | Why::Dry,
            } => at,
            Due::Reset {
                at,
                why: Why::Overfull,
            } => {
                let mut dropped = 0;
                let mut newer = false;
                while let Ok(Some(next)) = tokio::time::timeout(DRAIN_POLL, rx.recv()).await {
                    // Either the item kept so far or `next` is discarded.
                    dropped += 1;
                    if next.key {
                        item = next;
                        newer = true;
                    }
                }
                let mut pacer = proc::lock(pacer);
                pacer.count_dropped(dropped);
                if newer {
                    pacer.reset_on(item.media_ns, wall_ns())
                } else {
                    at
                }
            }
        };
        let now = wall_ns();
        if at > now {
            tokio::time::sleep(Duration::from_nanos(at - now)).await;
        }
        publish(item, at);
    }
}

/// The latest input's provenance with the span `[due, due + duration_ns)`.
fn stamped(clock: &Clock, due: u64, duration_ns: u64) -> Option<Provenance> {
    let mut prov = proc::lock(clock).clone()?;
    prov.span = Span {
        start_ns: Timestamp(due),
        end_ns: Timestamp(due + duration_ns),
    };
    Some(prov)
}

/// One JPEG picture: width, height and bytes.
type Picture = (u32, u32, Arc<[u8]>);

async fn read_pictures(
    stdout: tokio::process::ChildStdout,
    tx: mpsc::Sender<Item<Picture>>,
) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut timescale = 0;
    while let Some(segment) = fmp4::next_segment(&mut reader, &mut timescale)
        .await
        .map_err(|e| e.to_string())?
    {
        let Segment::Media(fragment) = segment else {
            continue;
        };
        let jpeg = &fragment.bytes[fragment.sample.clone()];
        let (width, height) = jpeg_size(jpeg).ok_or("invalid JPEG dimensions")?;
        let item = Item {
            media_ns: fragment.decode_ns,
            duration_ns: fragment.duration_ns,
            key: fragment.key,
            payload: (width, height, Arc::from(jpeg)),
        };
        if tx.send(item).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// The picture output: an MP4 fragment per JPEG picture, each released at its own time.
async fn pictures(
    stdout: tokio::process::ChildStdout,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
    pacer: SharedPacer,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel(READ_AHEAD);
    let publish = |item: Item<Picture>, at| {
        let (width, height, frame) = item.payload;
        if let Some(prov) = stamped(&clock, at, item.duration_ns) {
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Video {
                    width,
                    height,
                    format: VideoFormat::Jpeg,
                    frame,
                },
            ));
        }
    };
    let (read, ()) = tokio::join!(read_pictures(stdout, tx), pace(rx, &pacer, publish));
    read
}

fn sound_span_ns(samples: usize) -> u64 {
    samples as u64 * 1_000_000_000 / SOUND_RATE
}

fn sound_item(samples: Vec<f32>, media_ns: u64) -> Item<Vec<f32>> {
    Item {
        media_ns,
        duration_ns: sound_span_ns(samples.len()),
        key: true,
        payload: samples,
    }
}

/// QuickTime fragments of PCM, re-blocked to 20 ms items (the fragment's decode time plus
/// the samples before it).
async fn read_sound(listener: TcpListener, tx: mpsc::Sender<Item<Vec<f32>>>) -> Result<(), String> {
    let (socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(socket);
    let mut timescale = 0;
    // Samples not yet sent, and the media time of the first of them.
    let mut pending: Vec<f32> = Vec::new();
    let mut pending_ns = 0;
    while let Some(segment) = fmp4::next_segment(&mut reader, &mut timescale)
        .await
        .map_err(|e| e.to_string())?
    {
        let Segment::Media(fragment) = segment else {
            continue;
        };
        if u64::from(timescale) != SOUND_RATE {
            return Err(format!("sound at {timescale} Hz, not {SOUND_RATE}"));
        }
        // A fragment that does not follow on (a jump in the broadcast's time) starts afresh,
        // after what is left of the one before.
        let next = pending_ns + sound_span_ns(pending.len());
        if pending.is_empty() || next.abs_diff(fragment.decode_ns) > 1_000_000 {
            if !pending.is_empty() {
                let rest = std::mem::take(&mut pending);
                if tx.send(sound_item(rest, pending_ns)).await.is_err() {
                    return Ok(());
                }
            }
            pending_ns = fragment.decode_ns;
        }
        pending.extend(
            fragment.bytes[fragment.sample.clone()]
                .chunks_exact(2)
                .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.),
        );
        while pending.len() >= SOUND_BLOCK {
            let block = pending.drain(..SOUND_BLOCK).collect();
            if tx.send(sound_item(block, pending_ns)).await.is_err() {
                return Ok(());
            }
            pending_ns += sound_span_ns(SOUND_BLOCK);
        }
    }
    if !pending.is_empty() {
        let _ = tx.send(sound_item(pending, pending_ns)).await;
    }
    Ok(())
}

/// The sound output: 20 ms frames, each released at its own time.
async fn sound(
    listener: TcpListener,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
    pacer: SharedPacer,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel(READ_AHEAD);
    let publish = |item: Item<Vec<f32>>, at| {
        if let Some(prov) = stamped(&clock, at, item.duration_ns) {
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Audio {
                    sample_rate_hz: Hz(SOUND_RATE),
                    channels: 1,
                    samples: Arc::from(item.payload),
                },
            ));
        }
    };
    let (read, ()) = tokio::join!(read_sound(listener, tx), pace(rx, &pacer, publish));
    read
}

fn pacer_note(counts: Counts) -> serde_json::Value {
    serde_json::json!({"pacer": {
        "resets": counts.resets,
        "dry": counts.dry,
        "restarts": counts.restarts,
        "dropped": counts.dropped,
    }})
}

/// Notes the pacer's counts in the job's context when they change, at most once a second.
async fn note_pacer(pacer: SharedPacer, ctx: StageContext) {
    let mut noted = Counts::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let counts = proc::lock(&pacer).counts();
        if counts != noted {
            noted = counts;
            ctx.note(pacer_note(counts));
        }
    }
}

/// What every run of the service's program shares.
struct Service {
    executable: std::path::PathBuf,
    args: Vec<String>,
    /// Where in `args` the sound output's address goes, when there is sound.
    sound_at: Option<usize>,
    picture_out: Option<StreamId>,
    sound_out: Option<StreamId>,
    bus: Arc<StreamBus>,
    clock: Clock,
    pacer: SharedPacer,
}

/// One run of the program, with its readers.
struct Program {
    proc: proc::Proc,
    stdin: Option<tokio::process::ChildStdin>,
    tasks: Vec<proc::AbortOnDrop<Result<(), String>>>,
    tail: proc::Tail,
    _stderr: proc::AbortOnDrop<()>,
}

fn failed(e: impl ToString) -> StageError {
    StageError::Failed(e.to_string())
}

impl Service {
    async fn start(&self) -> Result<Program, StageError> {
        let mut args = self.args.clone();
        let listener = match self.sound_at {
            Some(at) => {
                let listener = TcpListener::bind("127.0.0.1:0").await.map_err(failed)?;
                args[at] = format!("tcp://{}", listener.local_addr().map_err(failed)?);
                Some(listener)
            }
            None => None,
        };
        let mut proc = proc::spawn(
            &self.executable,
            &args,
            &[],
            proc::Pipes {
                stdin: true,
                stdout: self.picture_out.is_some(),
            },
        )
        .map_err(failed)?;
        let tail = proc::Tail::default();
        let stderr = proc::AbortOnDrop(tokio::spawn(proc::copy_stderr(
            "av_decode".into(),
            proc.child.stderr.take().unwrap(),
            tail.clone(),
        )));
        let mut tasks = Vec::new();
        if let (Some(out), Some(stdout)) = (&self.picture_out, proc.child.stdout.take()) {
            tasks.push(proc::AbortOnDrop(tokio::spawn(pictures(
                stdout,
                self.bus.clone(),
                out.clone(),
                self.clock.clone(),
                self.pacer.clone(),
            ))));
        }
        if let (Some(out), Some(listener)) = (&self.sound_out, listener) {
            tasks.push(proc::AbortOnDrop(tokio::spawn(sound(
                listener,
                self.bus.clone(),
                out.clone(),
                self.clock.clone(),
                self.pacer.clone(),
            ))));
        }
        Ok(Program {
            stdin: proc.child.stdin.take(),
            proc,
            tasks,
            tail,
            _stderr: stderr,
        })
    }
}

impl Program {
    async fn write(&mut self, data: &[u8], cancel: &CancellationToken) -> Result<(), StageError> {
        let Program { stdin, tail, .. } = self;
        let (Some(stdin), false) = (stdin.as_mut(), data.is_empty()) else {
            return Ok(());
        };
        tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            r = stdin.write_all(data) => r.map_err(|e| failed(format!(
                "ffmpeg input: {e}: {}",
                proc::tail_text(tail)
            ))),
        }
    }

    /// Closes the input and waits, at most `within`, for the program to exit and its readers
    /// to release what it wrote; then reaps it.
    async fn finish(
        &mut self,
        within: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), StageError> {
        drop(self.stdin.take());
        let Program {
            proc, tasks, tail, ..
        } = self;
        let drain = async {
            let status = proc.child.wait().await.map_err(failed)?;
            if !status.success() {
                return Err(failed(proc::tail_text(tail)));
            }
            for task in tasks.iter_mut() {
                (&mut task.0)
                    .await
                    .map_err(failed)?
                    .map_err(StageError::Failed)?;
            }
            Ok(())
        };
        let result = tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            r = tokio::time::timeout(within, drain) => r.unwrap_or_else(|_| Err(failed("ffmpeg timed out draining outputs"))),
        };
        proc::reap(&mut self.proc, "av_decode").await;
        result
    }
}

#[async_trait]
impl Stage for AvDecodeStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    fn outputs_for(&self, params: &serde_json::Value) -> Vec<StreamKind> {
        let mut outputs = vec![];
        if params["video"] == true {
            outputs.push(StreamKind::Video);
        }
        if params["audio_pid"].is_number() {
            outputs.push(StreamKind::Audio);
        }
        outputs.push(StreamKind::Event);
        outputs
    }
    async fn run(
        &self,
        params: serde_json::Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let kinds = self.outputs_for(&params);
        let p: Params = serde_json::from_value(params).map_err(failed)?;
        if kinds.len() != outputs.len() {
            return Err(failed("av_decode: outputs differ from parameters"));
        }
        let Some(mut input) = inputs.pop() else {
            return Err(failed("av_decode needs transport input"));
        };
        let executable = proc::find_handler(&["ffmpeg".into()])
            .ok_or_else(|| failed("ffmpeg is not installed"))?;
        let width = p.picture.as_ref().map_or(640, |s| s.width);
        let mut args = vec![
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "warning",
            "-threads",
            "1",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Keys)) {
            args.extend(["-skip_frame".into(), "nokey".into()]);
        }
        // The input's own timestamps, kept to the outputs: with `-avoid_negative_ts disabled`
        // and `frag_discont`, each fragment's `tfdt` is the broadcast's time, so sound and
        // picture are on one clock. ffmpeg does not mend a step back under `-copyts`, so the
        // stage restarts it on one (`ClockWatch`).
        args.extend(
            [
                "-copyts",
                "-f",
                "mpegts",
                "-analyzeduration",
                "1000000",
                "-i",
                "pipe:0",
            ]
            .map(String::from),
        );
        if p.video {
            let mut filter = format!("yadif,scale={width}:trunc(ow/dar/2)*2,setsar=1");
            if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Half)) {
                filter.push_str(",select=not(mod(n\\,2))");
            }
            args.extend(["-map".into(), "0:v:0".into(), "-vf".into(), filter]);
            args.extend(
                [
                    "-fps_mode",
                    "vfr",
                    "-c:v",
                    "mjpeg",
                    "-threads",
                    "1",
                    "-q:v",
                    "5",
                    "-avoid_negative_ts",
                    "disabled",
                    "-f",
                    "mp4",
                    "-movflags",
                    "frag_every_frame+empty_moov+default_base_moof+frag_discont",
                    "pipe:1",
                ]
                .map(String::from),
            );
        }
        let sound_at = p.audio_pid.map(|pid| {
            args.extend(["-map".into(), format!("0:i:{pid}")]);
            args.extend(
                [
                    "-ac",
                    "1",
                    "-ar",
                    "48000",
                    "-c:a",
                    "pcm_s16le",
                    "-avoid_negative_ts",
                    "disabled",
                    "-f",
                    "mov",
                    "-movflags",
                    "empty_moov+default_base_moof+frag_discont",
                    "-frag_duration",
                    "20000",
                ]
                .map(String::from),
            );
            // The loopback address, set at each start.
            args.push(String::new());
            args.len() - 1
        });
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::new(HOLD)));
        let service = Service {
            executable,
            args,
            sound_at,
            picture_out: p.video.then(|| outputs[0].clone()),
            sound_out: sound_at.map(|_| outputs[usize::from(p.video)].clone()),
            bus,
            clock: Arc::default(),
            pacer: pacer.clone(),
        };
        let mut program = service.start().await?;
        ctx.note(
            serde_json::json!({"service":{"id":p.service,"name":p.name},"content":"broadcast"}),
        );
        let _notes = proc::AbortOnDrop(tokio::spawn(note_pacer(pacer.clone(), ctx.clone())));
        let mut watch = ClockWatch::default();
        let mut result = 'feed: loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => break Err(StageError::Cancelled),
                status = program.proc.child.wait() => break Err(failed(format!(
                    "ffmpeg exited ({status:?}): {}",
                    proc::tail_text(&program.tail)
                ))),
                f = input.recv() => f,
            };
            let (data, gap) = match frame {
                Ok(Frame {
                    payload: Payload::Ts { data, gap, .. },
                    provenance,
                    ..
                }) => {
                    *proc::lock(&service.clock) = Some(provenance);
                    (data, gap)
                }
                Ok(_) => continue,
                // Transport lost here is a gap like one marked upstream.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    proc::lock(&pacer).jump();
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break Ok(()),
            };
            if gap {
                proc::lock(&pacer).jump();
            }
            let mut rest: &[u8] = &data;
            while let Some(i) = watch.back_step(rest) {
                // The clock stepped back: the packets before the step go to this program, which
                // then releases what it has and ends; a new one takes the rest from the step.
                let (before, after) = rest.split_at(i * PACKET);
                if let Err(e) = program.write(before, &cancel).await {
                    break 'feed Err(e);
                }
                match program.finish(RESTART_DRAIN, &cancel).await {
                    Err(StageError::Cancelled) => break 'feed Err(StageError::Cancelled),
                    Err(e) => eprintln!("[av_decode] restarting after a clock step back: {e}"),
                    Ok(()) => {}
                }
                {
                    let mut pacer = proc::lock(&pacer);
                    pacer.jump();
                    pacer.count_restart();
                }
                program = match service.start().await {
                    Ok(program) => program,
                    Err(e) => break 'feed Err(e),
                };
                rest = after;
            }
            if let Err(e) = program.write(rest, &cancel).await {
                break Err(e);
            }
        };
        if result.is_ok() {
            result = program.finish(Duration::from_secs(5), &cancel).await;
        } else {
            proc::reap(&mut program.proc, "av_decode").await;
        }
        // What changed since the last tick.
        let counts = proc::lock(&pacer).counts();
        if counts != Counts::default() {
            ctx.note(pacer_note(counts));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet on `pid` with an adaptation field: `pcr` (90 kHz) when given, else flags 0.
    fn packet(pid: u16, pcr: Option<u64>) -> [u8; PACKET] {
        let mut p = [0xff; PACKET];
        p[..4].copy_from_slice(&[0x47, (pid >> 8) as u8, pid as u8, 0x30]);
        p[4] = 7;
        p[5] = 0;
        if let Some(base) = pcr {
            p[5] = 0x10;
            p[6] = (base >> 25) as u8;
            p[7] = (base >> 17) as u8;
            p[8] = (base >> 9) as u8;
            p[9] = (base >> 1) as u8;
            p[10] = ((base & 1) << 7) as u8 | 0x7e;
            p[11] = 0;
        }
        p
    }

    #[test]
    fn a_packet_with_a_pcr_gives_it() {
        let base = (1 << 33) - 3;
        assert_eq!(pcr(&packet(0x100, Some(base))), Some((0x100, base)));
        assert_eq!(pcr(&packet(0x100, Some(90_000))), Some((0x100, 90_000)));
    }

    #[test]
    fn a_packet_without_a_pcr_gives_none() {
        // Payload only.
        let mut p = packet(0x100, None);
        p[3] = 0x10;
        assert_eq!(pcr(&p), None);
        // An adaptation field without the PCR flag.
        assert_eq!(pcr(&packet(0x100, None)), None);
        // An adaptation field too short to hold one.
        let mut p = packet(0x100, Some(5));
        p[4] = 1;
        assert_eq!(pcr(&p), None);
    }

    fn stream(pcrs: &[u64]) -> Vec<u8> {
        pcrs.iter()
            .flat_map(|&b| {
                let mut v = packet(0x100, Some(b)).to_vec();
                v.extend_from_slice(&packet(0x101, None));
                v
            })
            .collect()
    }

    #[test]
    fn a_backward_step_is_found_at_its_packet() {
        let mut watch = ClockWatch::default();
        // 4 s, then back to the start: the loop of a source.
        let data = stream(&[126_000, 360_000, 486_000, 126_000, 130_000]);
        assert_eq!(watch.back_step(&data), Some(6));
        // From the step on, the clock runs forward again.
        assert_eq!(watch.back_step(&data[6 * PACKET..]), None);
    }

    #[test]
    fn a_wrap_is_a_backward_step() {
        let mut watch = ClockWatch::default();
        let top = 1 << 33;
        assert_eq!(
            watch.back_step(&stream(&[top - 9_000, top - 4_500, 1_000])),
            Some(4)
        );
        assert!(stepped_back(top - 1, 0));
    }

    #[test]
    fn a_forward_step_or_jitter_is_not() {
        let mut watch = ClockWatch::default();
        // Ten seconds forward, then a step back of under 100 ms.
        assert_eq!(
            watch.back_step(&stream(&[0, 900_000, 895_000, 905_000])),
            None
        );
        assert!(!stepped_back(9_000, 0));
        assert!(stepped_back(9_001, 0));
    }

    #[test]
    fn only_the_first_clock_pid_is_watched() {
        let mut watch = ClockWatch::default();
        let mut data = packet(0x100, Some(900_000)).to_vec();
        data.extend_from_slice(&packet(0x200, Some(0)));
        data.extend_from_slice(&packet(0x100, Some(903_600)));
        assert_eq!(watch.back_step(&data), None);
    }

    fn item(n: u32, media_ms: u64) -> Item<u32> {
        Item {
            media_ns: media_ms * 1_000_000,
            duration_ns: 40_000_000,
            key: true,
            payload: n,
        }
    }

    #[tokio::test]
    async fn an_overfull_reader_drops_to_the_newest_item() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::new(HOLD)));
        let (tx, rx) = mpsc::channel(256);
        let released = Arc::new(Mutex::new(Vec::new()));
        let paced = {
            let (pacer, released) = (pacer.clone(), released.clone());
            tokio::spawn(async move {
                pace(rx, &pacer, |item, at| {
                    released.lock().unwrap().push((item.payload, at))
                })
                .await
            })
        };
        // The first item sets the offset and is released after the hold.
        tx.send(item(0, 0)).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while released.lock().unwrap().is_empty() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Then two seconds of pictures at once, from two seconds on.
        let sent = wall_ns();
        for n in 1..=50 {
            tx.send(item(n, 2_000 + u64::from(n - 1) * 40))
                .await
                .unwrap();
        }
        drop(tx);
        paced.await.unwrap();
        let released = released.lock().unwrap().clone();
        let ids: Vec<_> = released.iter().map(|r| r.0).collect();
        assert_eq!(ids, [0, 50], "only the newest of the backlog leaves");
        let at = released[1].1;
        let hold = HOLD.as_nanos() as u64;
        assert!(
            at >= sent && at <= sent + hold + 20_000_000,
            "{}",
            at - sent
        );
        let counts = proc::lock(&pacer).counts();
        assert_eq!((counts.resets, counts.dropped), (1, 49));
        assert_eq!(
            pacer_note(counts),
            serde_json::json!({"pacer": {"resets": 1, "dry": 0, "restarts": 0, "dropped": 49}})
        );
    }
}
