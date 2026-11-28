//! Decode one programme with operator-installed FFmpeg processes: one for the sound and one
//! for the picture, each fed from its own bounded inbox of transport, so a slow picture never
//! costs the sound anything. Their outputs keep the broadcast's timestamps (fragmented MP4
//! pictures, fragmented QuickTime PCM), and the service's pictures and sound leave through
//! one [`Pacer`](crate::pacer::Pacer) on the node's wall clock, whose offset the sound owns:
//! a frame's span is its release time and its duration.
use crate::fmp4::{self, Segment};
use crate::pacer::{Counts, Due, HOLD, Pacer, Role, SharedPacer, Why};
use crate::proc;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{Notify, broadcast, mpsc};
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
/// How often a picture waiting for the sound to set the offset asks again.
const WAIT_POLL: Duration = Duration::from_millis(10);
/// Frames of transport a program's inbox holds.
const INBOX: usize = 64;
/// A PCR step back of more than this (100 ms at 90 kHz) restarts the programs.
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
    /// The wall time it came out of the program.
    read_ns: u64,
    duration_ns: u64,
    key: bool,
    payload: P,
}

/// Takes `rx`'s items for as long as the next one comes within [`DRAIN_POLL`]: the newest key
/// item (`item` itself when none is newer), how many were discarded on the way, and whether
/// a newer one was kept.
async fn newest<P>(rx: &mut mpsc::Receiver<Item<P>>, mut item: Item<P>) -> (Item<P>, u64, bool) {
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
    (item, dropped, newer)
}

/// Releases `rx`'s items through the pacer as `role`: each one at its due time, to `publish`
/// with the release time. An item more than `HOLD + OVERFULL` ahead makes the reader drop to
/// the newest key item it can read at once: the offset's owner re-sets on that one, and a
/// picture following the sound releases it when it is due in bounds and drops it too when
/// not. A picture past due on the sound's offset is dropped; one waiting for the sound to set
/// the offset is held until it has (see [`Pacer::due`]).
async fn pace<P>(
    mut rx: mpsc::Receiver<Item<P>>,
    pacer: &SharedPacer,
    role: Role,
    mut publish: impl FnMut(Item<P>, u64),
) {
    'items: while let Some(mut item) = rx.recv().await {
        let mut drained = false;
        let at = loop {
            let due = proc::lock(pacer).due_read(role, item.media_ns, item.read_ns, wall_ns());
            match due {
                Due::At(at)
                | Due::Reset {
                    at,
                    why: Why::Jump | Why::Dry,
                } => break at,
                Due::Reset {
                    at,
                    why: Why::Overfull,
                } => {
                    let (kept, dropped, newer) = newest(&mut rx, item).await;
                    item = kept;
                    let mut pacer = proc::lock(pacer);
                    pacer.count_dropped(dropped);
                    break if newer {
                        pacer.reset_on(item.media_ns, wall_ns())
                    } else {
                        at
                    };
                }
                Due::Wait => tokio::time::sleep(WAIT_POLL).await,
                Due::Late => continue 'items,
                Due::Ahead if !drained => {
                    let (kept, dropped, _) = newest(&mut rx, item).await;
                    item = kept;
                    drained = true;
                    proc::lock(pacer).count_dropped(dropped);
                }
                Due::Ahead => {
                    proc::lock(pacer).count_dropped(1);
                    continue 'items;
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
            read_ns: wall_ns(),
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
    let (read, ()) = tokio::join!(
        read_pictures(stdout, tx),
        pace(rx, &pacer, Role::Picture, publish)
    );
    read
}

fn sound_span_ns(samples: usize) -> u64 {
    samples as u64 * 1_000_000_000 / SOUND_RATE
}

fn sound_item(samples: Vec<f32>, media_ns: u64) -> Item<Vec<f32>> {
    Item {
        media_ns,
        read_ns: wall_ns(),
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
    let (read, ()) = tokio::join!(
        read_sound(listener, tx),
        pace(rx, &pacer, Role::Sound, publish)
    );
    read
}

/// Transport frames a program's input lost because its inbox was full.
#[derive(Default)]
struct InputDrops {
    picture: AtomicU64,
    sound: AtomicU64,
}

/// What the stage notes in the job's context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Tally {
    pacer: Counts,
    picture_input_dropped: u64,
    sound_input_dropped: u64,
}

impl Tally {
    fn now(pacer: &SharedPacer, drops: &InputDrops) -> Self {
        Self {
            pacer: proc::lock(pacer).counts(),
            picture_input_dropped: drops.picture.load(Ordering::Relaxed),
            sound_input_dropped: drops.sound.load(Ordering::Relaxed),
        }
    }

    /// The note for what changed since `before`: `{"pacer": {...}}`, `picture_input_dropped`
    /// and `sound_input_dropped`, each only when it changed. `None` when nothing did.
    fn note(&self, before: &Tally) -> Option<serde_json::Value> {
        let mut note = serde_json::Map::new();
        if self.pacer != before.pacer {
            let c = self.pacer;
            note.insert(
                "pacer".into(),
                serde_json::json!({
                    "resets": c.resets,
                    "dry": c.dry,
                    "overfull": c.overfull,
                    "restarts": c.restarts,
                    "dropped": c.dropped,
                    "late": c.late,
                }),
            );
        }
        if self.picture_input_dropped != before.picture_input_dropped {
            note.insert(
                "picture_input_dropped".into(),
                self.picture_input_dropped.into(),
            );
        }
        if self.sound_input_dropped != before.sound_input_dropped {
            note.insert(
                "sound_input_dropped".into(),
                self.sound_input_dropped.into(),
            );
        }
        (!note.is_empty()).then_some(serde_json::Value::Object(note))
    }
}

/// Notes the pacer's counts and the inputs' losses in the job's context when they change, at
/// most once a second.
async fn note_tally(pacer: SharedPacer, drops: Arc<InputDrops>, ctx: StageContext) {
    let mut noted = Tally::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let now = Tally::now(&pacer, &drops);
        if let Some(note) = now.note(&noted) {
            noted = now;
            ctx.note(note);
        }
    }
}

/// Which of a service's two programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Picture,
    Sound,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Picture => "picture",
            Part::Sound => "sound",
        }
    }
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Arc<[u8]>>,
    closed: bool,
}

/// A program's input: at most [`INBOX`] frames of transport waiting for its stdin, so a
/// program that stops reading costs only its own input.
#[derive(Default)]
struct Inbox {
    queue: Mutex<Queue>,
    ready: Notify,
}

impl Inbox {
    /// Queues `data`; `false` when a frame was lost. When full, the picture's inbox refuses
    /// it, and the sound's drops its oldest frame: a last resort, since the sound program
    /// keeps up unless it has stopped reading.
    fn offer(&self, data: Arc<[u8]>, part: Part) -> bool {
        let mut queue = proc::lock(&self.queue);
        let room = queue.frames.len() < INBOX;
        if !room {
            if part == Part::Picture {
                return false;
            }
            queue.frames.pop_front();
        }
        queue.frames.push_back(data);
        drop(queue);
        self.ready.notify_one();
        room
    }

    /// No more input: the writer ends, closing the program's stdin, once the queue is empty.
    fn close(&self) {
        proc::lock(&self.queue).closed = true;
        self.ready.notify_one();
    }

    async fn next(&self) -> Option<Arc<[u8]>> {
        loop {
            {
                let mut queue = proc::lock(&self.queue);
                if let Some(data) = queue.frames.pop_front() {
                    return Some(data);
                }
                if queue.closed {
                    return None;
                }
            }
            // A permit stored by an `offer` or `close` since the lock was let go is taken here.
            self.ready.notified().await;
        }
    }
}

/// Copies the inbox to the program's stdin, and closes it when the inbox is closed and empty.
async fn write_stdin(
    inbox: Arc<Inbox>,
    mut stdin: tokio::process::ChildStdin,
) -> Result<(), String> {
    while let Some(data) = inbox.next().await {
        stdin.write_all(&data).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// What every run of the service's programs shares.
struct Service {
    executable: std::path::PathBuf,
    /// The picture program's arguments and output.
    picture: Option<(Vec<String>, StreamId)>,
    /// The sound program's arguments, the last of them its output address (set at each
    /// start), and output.
    sound: Option<(Vec<String>, StreamId)>,
    bus: Arc<StreamBus>,
    clock: Clock,
    pacer: SharedPacer,
    drops: Arc<InputDrops>,
}

/// One run of one of the service's programs: the process, the writer that feeds its stdin
/// from its inbox, the reader that paces its output, and its stderr tail.
struct Program {
    part: Part,
    proc: proc::Proc,
    inbox: Arc<Inbox>,
    writer: proc::AbortOnDrop<Result<(), String>>,
    reader: proc::AbortOnDrop<Result<(), String>>,
    tail: proc::Tail,
    _stderr: proc::AbortOnDrop<()>,
}

/// The service's programs. Each is started, finished and stopped on its own: the picture's
/// can be restarted without touching the sound's.
#[derive(Default)]
struct Programs {
    picture: Option<Program>,
    sound: Option<Program>,
}

fn failed(e: impl ToString) -> StageError {
    StageError::Failed(e.to_string())
}

impl Service {
    fn spawn(
        &self,
        part: Part,
        args: &[String],
        reader: impl FnOnce(&mut proc::Proc) -> tokio::task::JoinHandle<Result<(), String>>,
    ) -> Result<Program, StageError> {
        let mut proc = proc::spawn(
            &self.executable,
            args,
            &[],
            proc::Pipes {
                stdin: true,
                stdout: part == Part::Picture,
            },
        )
        .map_err(|e| failed(format!("ffmpeg {}: {e}", part.name())))?;
        let tail = proc::Tail::default();
        let stderr = proc::AbortOnDrop(tokio::spawn(proc::copy_stderr(
            format!("av_decode {}", part.name()),
            proc.child.stderr.take().unwrap(),
            tail.clone(),
        )));
        let inbox = Arc::<Inbox>::default();
        let writer = proc::AbortOnDrop(tokio::spawn(write_stdin(
            inbox.clone(),
            proc.child.stdin.take().unwrap(),
        )));
        let reader = proc::AbortOnDrop(reader(&mut proc));
        Ok(Program {
            part,
            proc,
            inbox,
            writer,
            reader,
            tail,
            _stderr: stderr,
        })
    }

    /// Starts the picture's program and its reader; `None` for a service without pictures.
    fn spawn_picture(&self) -> Result<Option<Program>, StageError> {
        let Some((args, out)) = &self.picture else {
            return Ok(None);
        };
        let (bus, out, clock, pacer) = (
            self.bus.clone(),
            out.clone(),
            self.clock.clone(),
            self.pacer.clone(),
        );
        self.spawn(Part::Picture, args, move |proc| {
            let stdout = proc.child.stdout.take().unwrap();
            tokio::spawn(pictures(stdout, bus, out, clock, pacer))
        })
        .map(Some)
    }

    /// Starts the sound's program, with a fresh loopback listener for its output, and its
    /// reader; `None` for a service without sound.
    async fn spawn_sound(&self) -> Result<Option<Program>, StageError> {
        let Some((args, out)) = &self.sound else {
            return Ok(None);
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(failed)?;
        let mut args = args.clone();
        if let Some(address) = args.last_mut() {
            *address = format!("tcp://{}", listener.local_addr().map_err(failed)?);
        }
        let (bus, out, clock, pacer) = (
            self.bus.clone(),
            out.clone(),
            self.clock.clone(),
            self.pacer.clone(),
        );
        self.spawn(Part::Sound, &args, move |_| {
            tokio::spawn(sound(listener, bus, out, clock, pacer))
        })
        .map(Some)
    }

    async fn start(&self) -> Result<Programs, StageError> {
        Ok(Programs {
            picture: self.spawn_picture()?,
            sound: self.spawn_sound().await?,
        })
    }
}

impl Program {
    /// Resolves when the process exits; while it is still being fed, that is a failure.
    async fn exited(&mut self) -> StageError {
        let status = self.proc.child.wait().await;
        failed(format!(
            "ffmpeg {} exited ({status:?}): {}",
            self.part.name(),
            proc::tail_text(&self.tail)
        ))
    }

    /// Closes the input and waits, at most `within`, for the program to take what is queued,
    /// exit, and its reader to release what it wrote; then reaps it.
    async fn finish(
        &mut self,
        within: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), StageError> {
        self.inbox.close();
        let name = self.part.name();
        let Program {
            proc,
            writer,
            reader,
            tail,
            ..
        } = self;
        let drain = async {
            let wrote = (&mut writer.0).await.map_err(failed)?;
            let status = proc.child.wait().await.map_err(failed)?;
            if !status.success() {
                return Err(failed(format!("ffmpeg {name}: {}", proc::tail_text(tail))));
            }
            wrote.map_err(|e| {
                failed(format!(
                    "ffmpeg {name} input: {e}: {}",
                    proc::tail_text(tail)
                ))
            })?;
            (&mut reader.0)
                .await
                .map_err(failed)?
                .map_err(|e| failed(format!("ffmpeg {name}: {e}")))
        };
        let result = tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            r = tokio::time::timeout(within, drain) => r.unwrap_or_else(|_| Err(failed(format!("ffmpeg {name} timed out draining its output")))),
        };
        proc::reap(&mut self.proc, &format!("av_decode {name}")).await;
        result
    }

    /// Stops the writer and the reader, waiting until they have stopped, and reaps the
    /// process: nothing of this run touches the pacer afterwards.
    async fn stop(mut self) {
        for task in [&mut self.writer, &mut self.reader] {
            task.0.abort();
            // A finished task may have been awaited already, by `finish`.
            if !task.0.is_finished() {
                let _ = (&mut task.0).await;
            }
        }
        proc::reap(&mut self.proc, &format!("av_decode {}", self.part.name())).await;
    }
}

/// [`Program::finish`] for a program that may not be there.
async fn finish_one(
    program: Option<&mut Program>,
    within: Duration,
    cancel: &CancellationToken,
) -> Result<(), StageError> {
    match program {
        Some(p) => p.finish(within, cancel).await,
        None => Ok(()),
    }
}

/// Waits for `program` to exit; never, when there is none.
async fn exited(program: &mut Option<Program>) -> StageError {
    match program {
        Some(p) => p.exited().await,
        None => std::future::pending().await,
    }
}

impl Programs {
    /// Queues `data` for each program, counting what a full inbox lost. The two inboxes are
    /// apart: a full picture inbox never holds the sound back.
    fn offer(&self, data: &Arc<[u8]>, drops: &InputDrops) {
        for (program, lost) in [(&self.picture, &drops.picture), (&self.sound, &drops.sound)] {
            if let Some(p) = program
                && !p.inbox.offer(data.clone(), p.part)
            {
                lost.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Either program's exit.
    async fn exited(&mut self) -> StageError {
        let Programs { picture, sound } = self;
        tokio::select! {
            e = exited(picture) => e,
            e = exited(sound) => e,
        }
    }

    /// Finishes both at once ([`Program::finish`]). A cancel wins; else the first error is
    /// returned and the other's is logged.
    async fn finish(
        &mut self,
        within: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), StageError> {
        let (picture, sound) = tokio::join!(
            finish_one(self.picture.as_mut(), within, cancel),
            finish_one(self.sound.as_mut(), within, cancel)
        );
        match (picture, sound) {
            (Err(StageError::Cancelled), _) | (_, Err(StageError::Cancelled)) => {
                Err(StageError::Cancelled)
            }
            (Err(e), Err(other)) => {
                eprintln!("[av_decode] {other}");
                Err(e)
            }
            (Err(e), Ok(())) | (Ok(()), Err(e)) => Err(e),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    /// Stops both ([`Program::stop`]).
    async fn stop(&mut self) {
        for program in [self.picture.take(), self.sound.take()]
            .into_iter()
            .flatten()
        {
            program.stop().await;
        }
    }

    /// Restarts both after a step back in the clock. Each first releases what it has, for at
    /// most [`RESTART_DRAIN`]; the picture of a service with sound only for as long as the
    /// sound does, since once the sound has re-set the offset the picture's old items could
    /// only be dropped, and a slow picture must not hold the sound's restart. The old readers
    /// are stopped before the jump, so no item of theirs takes the re-set meant for the new
    /// programs' first. `Err` on a cancel or when a new program cannot start; a drain's
    /// failure is only logged.
    async fn restart(
        &mut self,
        service: &Service,
        cancel: &CancellationToken,
    ) -> Result<(), StageError> {
        let drained = {
            let Programs { picture, sound } = self;
            let has_sound = sound.is_some();
            let mut picture = std::pin::pin!(finish_one(picture.as_mut(), RESTART_DRAIN, cancel));
            let mut sound = std::pin::pin!(finish_one(sound.as_mut(), RESTART_DRAIN, cancel));
            let mut pictured = None;
            let sounded = loop {
                tokio::select! {
                    r = &mut picture, if pictured.is_none() => {
                        pictured = Some(r);
                        if !has_sound {
                            break Ok(());
                        }
                    }
                    r = &mut sound, if has_sound => break r,
                }
            };
            // A picture still draining when the sound is done is stopped below.
            [pictured.unwrap_or(Ok(())), sounded]
        };
        for r in drained {
            match r {
                Err(StageError::Cancelled) => return Err(StageError::Cancelled),
                Err(e) => eprintln!("[av_decode] restarting after a clock step back: {e}"),
                Ok(()) => {}
            }
        }
        self.stop().await;
        {
            let mut pacer = proc::lock(&service.pacer);
            pacer.jump();
            pacer.count_restart();
        }
        *self = service.start().await?;
        Ok(())
    }
}

/// Transport that came in while the programs restarted.
#[derive(Default)]
struct Held {
    data: Vec<u8>,
    /// A gap was marked, or the input lagged.
    gap: bool,
    /// The input ended.
    closed: bool,
}

/// [`Programs::restart`], still taking the input meanwhile: the old sound releases what the
/// pacer holds of it (up to about a second and a half), and a live source would otherwise
/// pile up behind the restart and reach the new programs' inboxes all at once, more frames
/// than they hold, or lag the input. What comes in is kept whole for the new programs.
async fn restart_taking(
    programs: &mut Programs,
    service: &Service,
    cancel: &CancellationToken,
    input: &mut broadcast::Receiver<Frame>,
) -> Result<Held, StageError> {
    let mut held = Held::default();
    let mut restart = std::pin::pin!(programs.restart(service, cancel));
    loop {
        tokio::select! {
            r = &mut restart => return r.map(|()| held),
            f = input.recv(), if !held.closed => match f {
                Ok(Frame {
                    payload: Payload::Ts { data, gap, .. },
                    provenance,
                    ..
                }) => {
                    *proc::lock(&service.clock) = Some(provenance);
                    held.data.extend_from_slice(&data);
                    held.gap |= gap;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => held.gap = true,
                Err(broadcast::error::RecvError::Closed) => held.closed = true,
            },
        }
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
        if !p.video && p.audio_pid.is_none() {
            return Err(failed("av_decode: neither a picture nor sound to decode"));
        }
        let Some(mut input) = inputs.pop() else {
            return Err(failed("av_decode needs transport input"));
        };
        let executable = proc::find_handler(&["ffmpeg".into()])
            .ok_or_else(|| failed("ffmpeg is not installed"))?;
        let strings = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let common = strings(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "warning",
            "-threads",
            "1",
        ]);
        // The input's own timestamps, kept to the outputs: with `-avoid_negative_ts disabled`
        // and `frag_discont`, each fragment's `tfdt` is the broadcast's time, so the two
        // programs, reading the same packets, are on one clock. ffmpeg does not mend a step
        // back under `-copyts`, so the stage restarts both on one (`ClockWatch`).
        // `-use_editlist 0`: with `empty_moov` no edit list can be meaningful; the output is
        // the same bytes without ffmpeg's warning about it.
        let input_args = strings(&[
            "-copyts",
            "-f",
            "mpegts",
            "-analyzeduration",
            "1000000",
            "-i",
            "pipe:0",
        ]);
        let picture = p.video.then(|| {
            let width = p.picture.as_ref().map_or(640, |s| s.width);
            let mut args = common.clone();
            if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Keys)) {
                args.extend(strings(&["-skip_frame", "nokey"]));
            }
            args.extend(input_args.iter().cloned());
            let mut filter = format!("yadif,scale={width}:trunc(ow/dar/2)*2,setsar=1");
            if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Half)) {
                filter.push_str(",select=not(mod(n\\,2))");
            }
            args.extend(["-map".into(), "0:v:0".into(), "-vf".into(), filter]);
            args.extend(strings(&[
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
                "-use_editlist",
                "0",
                "-f",
                "mp4",
                "-movflags",
                "frag_every_frame+empty_moov+default_base_moof+frag_discont",
                "pipe:1",
            ]));
            (args, outputs[0].clone())
        });
        let sound = p.audio_pid.map(|pid| {
            let mut args = common.clone();
            args.extend(input_args.iter().cloned());
            args.extend(["-map".into(), format!("0:i:{pid}")]);
            args.extend(strings(&[
                "-ac",
                "1",
                "-ar",
                "48000",
                "-c:a",
                "pcm_s16le",
                "-avoid_negative_ts",
                "disabled",
                "-use_editlist",
                "0",
                "-f",
                "mov",
                "-movflags",
                "empty_moov+default_base_moof+frag_discont",
                "-frag_duration",
                "20000",
            ]));
            // The loopback address, set at each start.
            args.push(String::new());
            (args, outputs[usize::from(p.video)].clone())
        });
        // The sound, when there is any, owns the offset.
        let pacer: SharedPacer = Arc::new(Mutex::new(if sound.is_some() {
            Pacer::with_sound(HOLD)
        } else {
            Pacer::new(HOLD)
        }));
        let drops = Arc::<InputDrops>::default();
        let service = Service {
            executable,
            picture,
            sound,
            bus,
            clock: Arc::default(),
            pacer: pacer.clone(),
            drops: drops.clone(),
        };
        let mut programs = service.start().await?;
        ctx.note(
            serde_json::json!({"service":{"id":p.service,"name":p.name},"content":"broadcast"}),
        );
        let _notes = proc::AbortOnDrop(tokio::spawn(note_tally(
            pacer.clone(),
            drops.clone(),
            ctx.clone(),
        )));
        let mut watch = ClockWatch::default();
        let mut result = 'feed: loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => break Err(StageError::Cancelled),
                e = programs.exited() => break Err(e),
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
            let mut rest = data;
            let mut closed = false;
            while let Some(i) = watch.back_step(&rest) {
                // The clock stepped back: the packets before the step go to these programs,
                // which then release what they have and end; new ones take the rest from the
                // step, and what came in while they started.
                let (before, after) = rest.split_at(i * PACKET);
                if !before.is_empty() {
                    programs.offer(&Arc::from(before), &service.drops);
                }
                let held = match restart_taking(&mut programs, &service, &cancel, &mut input).await
                {
                    Ok(held) => held,
                    Err(e) => break 'feed Err(e),
                };
                if held.gap {
                    proc::lock(&pacer).jump();
                }
                closed |= held.closed;
                let mut next = after.to_vec();
                next.extend_from_slice(&held.data);
                rest = Arc::from(next);
            }
            if !rest.is_empty() {
                programs.offer(&rest, &service.drops);
            }
            if closed {
                break Ok(());
            }
        };
        if result.is_ok() {
            result = programs.finish(Duration::from_secs(5), &cancel).await;
        }
        programs.stop().await;
        // What changed since the last tick.
        if let Some(note) = Tally::now(&pacer, &drops).note(&Tally::default()) {
            ctx.note(note);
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
            read_ns: wall_ns(),
            duration_ns: 40_000_000,
            key: true,
            payload: n,
        }
    }

    type Released = Arc<Mutex<Vec<(u32, u64)>>>;

    /// A pacing task for `role` on `pacer`: its sender, what it released (id, at) and the task.
    fn pacing(
        pacer: &SharedPacer,
        role: Role,
    ) -> (
        mpsc::Sender<Item<u32>>,
        Released,
        tokio::task::JoinHandle<()>,
    ) {
        let (tx, rx) = mpsc::channel(256);
        let released = Released::default();
        let task = {
            let (pacer, released) = (pacer.clone(), released.clone());
            tokio::spawn(async move {
                pace(rx, &pacer, role, |item, at| {
                    released.lock().unwrap().push((item.payload, at))
                })
                .await
            })
        };
        (tx, released, task)
    }

    async fn until_released(released: &Released, n: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while released.lock().unwrap().len() < n {
            assert!(tokio::time::Instant::now() < deadline, "not released");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    const HOLD_NS: u64 = HOLD.as_nanos() as u64;
    /// Room for a loaded two-CPU runner's late wake-ups.
    const SLACK_NS: u64 = 100_000_000;

    #[tokio::test]
    async fn an_overfull_reader_drops_to_the_newest_item() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::new(HOLD)));
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        // The first item sets the offset and is released after the hold.
        tx.send(item(0, 0)).await.unwrap();
        until_released(&released, 1).await;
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
        assert!(
            at >= sent && at <= sent + HOLD_NS + SLACK_NS,
            "{}",
            at - sent
        );
        let tally = Tally::now(&pacer, &InputDrops::default());
        assert_eq!(
            (
                tally.pacer.resets,
                tally.pacer.overfull,
                tally.pacer.dropped
            ),
            (1, 1, 49)
        );
        assert_eq!(
            tally.note(&Tally::default()),
            Some(serde_json::json!({"pacer": {
                "resets": 1, "dry": 0, "overfull": 1, "restarts": 0, "dropped": 49, "late": 0
            }}))
        );
    }

    #[tokio::test]
    async fn a_picture_is_held_until_the_sound_sets_the_offset() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::with_sound(HOLD)));
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        tx.send(item(0, 1_010)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            released.lock().unwrap().is_empty(),
            "it waits for the sound"
        );
        // The sound's first item, 10 ms of media before the picture.
        let set = proc::lock(&pacer).due(Role::Sound, 1_000_000_000, wall_ns());
        let Due::At(sound_at) = set else {
            panic!("{set:?}")
        };
        until_released(&released, 1).await;
        assert_eq!(released.lock().unwrap()[0], (0, sound_at + 10_000_000));
        drop(tx);
        paced.await.unwrap();
        assert_eq!(proc::lock(&pacer).counts(), Counts::default());
    }

    #[tokio::test]
    async fn a_picture_behind_or_ahead_of_the_sound_is_dropped_without_a_reset() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::with_sound(HOLD)));
        let start = wall_ns();
        let Due::At(_) = proc::lock(&pacer).due(Role::Sound, 0, start) else {
            panic!("the sound sets the offset")
        };
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        tx.send(item(0, 0)).await.unwrap();
        until_released(&released, 1).await;
        // A picture whose time passed while it was held back: dropped as late.
        tokio::time::sleep(Duration::from_millis(100)).await;
        tx.send(item(1, 40)).await.unwrap();
        // A backlog far ahead of the sound: dropped to the newest, which is dropped too.
        for n in 2..=20 {
            tx.send(item(n, 5_000 + u64::from(n) * 40)).await.unwrap();
        }
        // Then pictures on time again.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let now_ms = (wall_ns() - start) / 1_000_000;
        tx.send(item(21, now_ms)).await.unwrap();
        drop(tx);
        paced.await.unwrap();
        let ids: Vec<_> = released.lock().unwrap().iter().map(|r| r.0).collect();
        assert_eq!(ids, [0, 21]);
        let counts = proc::lock(&pacer).counts();
        assert_eq!(
            (counts.resets, counts.late, counts.dropped),
            (0, 1, 19),
            "{counts:?}"
        );
    }

    #[test]
    fn a_full_picture_inbox_refuses_and_a_full_sound_inbox_drops_its_oldest() {
        let frame = |n: u8| -> Arc<[u8]> { Arc::from([n].as_slice()) };
        let picture = Inbox::default();
        let sound = Inbox::default();
        for n in 0..INBOX as u8 {
            assert!(picture.offer(frame(n), Part::Picture));
            assert!(sound.offer(frame(n), Part::Sound));
        }
        assert!(!picture.offer(frame(255), Part::Picture));
        assert!(!sound.offer(frame(255), Part::Sound));
        let first = |inbox: &Inbox| proc::lock(&inbox.queue).frames.front().unwrap()[0];
        let last = |inbox: &Inbox| proc::lock(&inbox.queue).frames.back().unwrap()[0];
        assert_eq!((first(&picture), last(&picture)), (0, INBOX as u8 - 1));
        assert_eq!((first(&sound), last(&sound)), (1, 255));
    }

    #[tokio::test]
    async fn a_closed_inbox_ends_after_what_it_holds() {
        let inbox = Arc::new(Inbox::default());
        let reader = {
            let inbox = inbox.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                while let Some(data) = inbox.next().await {
                    got.push(data[0]);
                }
                got
            })
        };
        inbox.offer(Arc::from([1u8].as_slice()), Part::Sound);
        tokio::time::sleep(Duration::from_millis(20)).await;
        inbox.offer(Arc::from([2u8].as_slice()), Part::Sound);
        inbox.close();
        let got = tokio::time::timeout(Duration::from_secs(2), reader)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, [1, 2]);
    }

    #[test]
    fn the_note_names_only_what_changed() {
        let mut now = Tally::default();
        assert_eq!(now.note(&Tally::default()), None);
        now.picture_input_dropped = 3;
        assert_eq!(
            now.note(&Tally::default()),
            Some(serde_json::json!({"picture_input_dropped": 3}))
        );
        let before = now;
        now.sound_input_dropped = 1;
        assert_eq!(
            now.note(&before),
            Some(serde_json::json!({"sound_input_dropped": 1}))
        );
    }
}
