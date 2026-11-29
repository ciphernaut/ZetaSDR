//! The readers of the programs' outputs, and the loop that releases what they read through
//! the pacer: whole JPEG pictures, compressed pieces (fragmented MP4, an init and then one
//! fragment per picture), the thumbnails (multipart JPEG, unpaced) and the sound.
//!
//! A picture's reader takes what its program writes as it comes, into a queue bounded by
//! time and bytes ([`Queue::hold`]), and never holds the program back while the pacer waits:
//! a broadcast's picture comes ahead of its sound by the picture decoder's buffer, and a
//! program held back that long by its output stops reading its input, whose inbox then
//! overflows. The sound's reader reads a few items ahead of the pacer and waits
//! ([`Queue::send`]), so the sound program is held back by its output.
use super::Clock;
use super::meter::Meter;
use crate::fmp4::{self, Segment};
use crate::pacer::{Due, PICTURE_AHEAD, Role, SharedPacer, Why};
use crate::proc;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use zeta_core::stream::{Frame, Payload, StreamBus, VideoFormat, VideoPart};
use zeta_core::types::{Hz, Provenance, Span, StreamId, Timestamp};

/// A sound frame: 20 ms at 48 kHz, one channel.
const SOUND_BLOCK: usize = 960;
const SOUND_RATE: u64 = 48_000;
/// How long an overfull reader waits for a next item before it takes the newest it has.
const DRAIN_POLL: Duration = Duration::from_millis(5);
/// Sound items read ahead of the pacer: two seconds, more than the service's first sound
/// waits for its input to show how it comes ([`START_MAX`](crate::pacer::START_MAX)), so the
/// program is not held back by its output meanwhile (its input would then overflow its
/// inbox); a program that runs further ahead is still held back.
const READ_AHEAD: usize = 100;
/// The most bytes of pictures a reader holds for the pacer (besides [`PICTURE_AHEAD`] of
/// them): a bound for a broadcast whose pictures are far larger than their time suggests.
pub(super) const HELD_BYTES: usize = 64 * 1024 * 1024;
/// How often a picture waiting for the sound to set the offset asks again.
const WAIT_POLL: Duration = Duration::from_millis(10);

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

pub(super) fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// An item a reader has read, waiting for the pacer.
struct Item<P> {
    /// Its place in its program's output (pictures only; 0 for sound).
    seq: u64,
    media_ns: u64,
    /// The wall time it came out of the program.
    read_ns: u64,
    duration_ns: u64,
    key: bool,
    payload: P,
}

struct Items<P> {
    /// Each item with its size in bytes.
    queue: VecDeque<(Item<P>, usize)>,
    bytes: usize,
    closed: bool,
}

/// The items a reader has read and the pacer has not released yet.
pub(super) struct Queue<P> {
    items: Mutex<Items<P>>,
    /// An item, or the end, for the pacer.
    ready: Notify,
    /// Room, for a reader that waits ([`Queue::send`]).
    room: Notify,
}

impl<P> Default for Queue<P> {
    fn default() -> Self {
        Self {
            items: Mutex::new(Items {
                queue: VecDeque::new(),
                bytes: 0,
                closed: false,
            }),
            ready: Notify::new(),
            room: Notify::new(),
        }
    }
}

impl<P> Queue<P> {
    /// Holds a picture as it is read, `bytes` long, at once: `false` when the queue is full,
    /// as it would then span more than [`PICTURE_AHEAD`] of media from its oldest item or
    /// hold more than [`HELD_BYTES`]. The newest is the one refused, never an older one
    /// released early (which would break the picture's time with its sound); a compressed
    /// stream's gate then waits for a key piece, since the refused one is missing.
    fn hold(&self, item: Item<P>, bytes: usize) -> bool {
        let mut items = proc::lock(&self.items);
        let span = items
            .queue
            .front()
            .map_or(0, |(oldest, _)| item.media_ns.abs_diff(oldest.media_ns));
        if !items.queue.is_empty()
            && (span > PICTURE_AHEAD.as_nanos() as u64 || items.bytes + bytes > HELD_BYTES)
        {
            return false;
        }
        items.bytes += bytes;
        items.queue.push_back((item, bytes));
        drop(items);
        self.ready.notify_one();
        true
    }

    /// Queues `item`, first waiting while `most` are queued: the reader, and so its program,
    /// is held back by the pacer.
    async fn send(&self, item: Item<P>, most: usize) {
        loop {
            {
                let mut items = proc::lock(&self.items);
                if items.queue.len() < most {
                    items.queue.push_back((item, 0));
                    drop(items);
                    self.ready.notify_one();
                    return;
                }
            }
            // A permit stored by a `recv` since the lock was let go is taken here.
            self.room.notified().await;
        }
    }

    /// No more items: the pacer ends once it has taken those queued.
    fn close(&self) {
        proc::lock(&self.items).closed = true;
        self.ready.notify_one();
    }

    /// The oldest item; `None` once the queue is closed and empty.
    async fn recv(&self) -> Option<Item<P>> {
        loop {
            {
                let mut items = proc::lock(&self.items);
                if let Some((item, bytes)) = items.queue.pop_front() {
                    items.bytes -= bytes;
                    drop(items);
                    self.room.notify_one();
                    return Some(item);
                }
                if items.closed {
                    return None;
                }
            }
            self.ready.notified().await;
        }
    }
}

/// Takes the queue's items for as long as the next one comes within [`DRAIN_POLL`]: the
/// newest key item (`item` itself when none is newer), how many were discarded on the way,
/// and whether a newer one was kept.
async fn newest<P>(rx: &Queue<P>, mut item: Item<P>) -> (Item<P>, u64, bool) {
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

/// Releases the queue's items through the pacer as `role`: each one at its due time, to
/// `publish` with the release time. An item of the offset's owner more than its hold and
/// `OVERFULL` ahead makes the reader drop to the newest key item it can read at once, and
/// re-set on that one. A picture following the sound is held until it is due, up to [`PICTURE_AHEAD`], and
/// dropped when past due or due later still; one waiting for the sound to set the offset is
/// held until it has (see [`Pacer::due`]).
///
/// [`Pacer::due`]: crate::pacer::Pacer::due
async fn pace<P>(
    rx: &Queue<P>,
    pacer: &SharedPacer,
    role: Role,
    mut publish: impl FnMut(Item<P>, u64),
) {
    'items: while let Some(mut item) = rx.recv().await {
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
                    let (kept, dropped, newer) = newest(rx, item).await;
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
                // Counted by the pacer.
                Due::Late | Due::Ahead => continue 'items,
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
    queue: &Queue<Picture>,
    pacer: &SharedPacer,
) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut timescale = 0;
    let mut seq = 0;
    while let Some(segment) = fmp4::next_segment(&mut reader, &mut timescale)
        .await
        .map_err(|e| e.to_string())?
    {
        let Segment::Media(fragment) = segment else {
            continue;
        };
        let jpeg = &fragment.bytes[fragment.sample.clone()];
        let (width, height) = jpeg_size(jpeg).ok_or("invalid JPEG dimensions")?;
        seq += 1;
        let item = Item {
            seq,
            media_ns: fragment.decode_ns,
            read_ns: wall_ns(),
            duration_ns: fragment.duration_ns,
            key: fragment.key,
            payload: (width, height, Arc::from(jpeg)),
        };
        if !queue.hold(item, jpeg.len()) {
            proc::lock(pacer).count_ahead(1);
        }
    }
    Ok(())
}

/// What a picture's reader publishes to: the bus, the picture's stream and the latest
/// input's provenance, the meter that counts what it published, and which run of its
/// program it reads (a new run's pictures do not follow the old one's).
pub(super) struct Out {
    pub(super) bus: Arc<StreamBus>,
    pub(super) to: StreamId,
    pub(super) clock: Clock,
    pub(super) meter: Arc<Meter>,
    pub(super) run: u64,
}

/// The picture output: an MP4 fragment per JPEG picture, each released at its own time.
pub(super) async fn pictures(
    stdout: tokio::process::ChildStdout,
    o: Out,
    pacer: SharedPacer,
) -> Result<(), String> {
    let queue = Queue::default();
    let Out {
        bus,
        to: out,
        clock,
        meter,
        run,
    } = o;
    let publish = |item: Item<Picture>, at| {
        let (width, height, frame) = item.payload;
        if let Some(prov) = stamped(&clock, at, item.duration_ns) {
            meter.published(run, item.seq, item.media_ns, item.duration_ns);
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Video {
                    width,
                    height,
                    format: VideoFormat::Jpeg,
                    frame,
                    part: None,
                },
            ));
        }
    };
    let read = async {
        let read = read_pictures(stdout, &queue, &pacer).await;
        queue.close();
        read
    };
    let (read, ()) = tokio::join!(read, pace(&queue, &pacer, Role::Picture, publish));
    read
}

/// One piece the reader read: a fragment (`moof` + `mdat`) whole, and its place in the
/// program's output.
struct Piece {
    seq: u64,
    bytes: Arc<[u8]>,
}

/// The picture program's init segment.
#[derive(Clone)]
struct Init {
    width: u32,
    height: u32,
    mime: String,
    bytes: Arc<[u8]>,
}

/// Which pieces the pacer releases go out. A compressed piece needs every one before it
/// back to a key piece, so after one is let go (late, ahead, or drained by an overfull
/// reader) the pieces are held back until a key one. When the pacer's offset is set anew
/// ([`Pacer::epoch`]) the pieces are on a new mapping to the wall clock, and a player
/// starts afresh: the init goes out again, before the next key piece ([`KeyGate::afresh`]).
/// A new program (a restart, or a change of row) starts a new gate, so its first piece out
/// is a key one after its own init.
///
/// [`Pacer::epoch`]: crate::pacer::Pacer::epoch
pub(super) struct KeyGate {
    /// The piece expected next.
    next: u64,
    /// The pacer's epoch when the last piece came.
    epoch: Option<u64>,
    /// Pieces are held back until a key one.
    want_key: bool,
    /// The init goes out before the next piece out.
    want_init: bool,
}

impl Default for KeyGate {
    fn default() -> Self {
        Self {
            next: 0,
            epoch: None,
            want_key: true,
            want_init: true,
        }
    }
}

impl KeyGate {
    /// Starts afresh: the next piece out is a key one, the init before it.
    pub(super) fn afresh(&mut self) {
        self.want_key = true;
        self.want_init = true;
    }

    /// Whether piece `seq` (`key` or not), released under the pacer's `epoch`, goes out:
    /// `Some(true)` with the init before it, `Some(false)` alone, `None` held back.
    fn pass(&mut self, seq: u64, key: bool, epoch: u64) -> Option<bool> {
        if self.epoch.is_some_and(|e| e != epoch) {
            self.afresh();
        }
        if seq != self.next {
            self.want_key = true;
        }
        self.next = seq + 1;
        self.epoch = Some(epoch);
        if self.want_key && !key {
            return None;
        }
        self.want_key = false;
        Some(std::mem::take(&mut self.want_init))
    }
}

async fn read_pieces(
    stdout: tokio::process::ChildStdout,
    queue: &Queue<Piece>,
    pacer: &SharedPacer,
    init: Arc<Mutex<Option<Init>>>,
) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut timescale = 0;
    let mut seq = 0;
    while let Some(segment) = fmp4::next_segment(&mut reader, &mut timescale)
        .await
        .map_err(|e| e.to_string())?
    {
        let fragment = match segment {
            Segment::Init(bytes) => {
                let mime = fmp4::mime(&bytes)
                    .ok_or("the picture's init segment names no codec a browser plays")?;
                let (width, height) =
                    fmp4::size(&bytes).ok_or("the picture's init segment gives no size")?;
                *proc::lock(&init) = Some(Init {
                    width,
                    height,
                    mime,
                    bytes: Arc::from(bytes),
                });
                continue;
            }
            Segment::Media(fragment) => fragment,
        };
        let bytes = fragment.bytes.len();
        let item = Item {
            seq,
            media_ns: fragment.decode_ns,
            read_ns: wall_ns(),
            duration_ns: fragment.duration_ns,
            key: fragment.key,
            payload: Piece {
                seq,
                bytes: Arc::from(fragment.bytes),
            },
        };
        // A piece refused leaves a gap in the sequence, so the gate waits for a key one.
        seq += 1;
        if !queue.hold(item, bytes) {
            proc::lock(pacer).count_ahead(1);
        }
    }
    Ok(())
}

/// The compressed picture output: an init, then a fragment per picture, each released at
/// its own time, as `key` or `delta`, from a key one after any let go ([`KeyGate`]). What
/// the gate held back is counted in `held`. The init and every key piece carry the program's
/// run as their `generation`: a new program (a restart, a step, a row) is a new one.
pub(super) async fn pieces(
    stdout: tokio::process::ChildStdout,
    o: Out,
    pacer: SharedPacer,
    held: Arc<AtomicU64>,
) -> Result<(), String> {
    let queue = Queue::default();
    let Out {
        bus,
        to: out,
        clock,
        meter,
        run,
    } = o;
    let init: Arc<Mutex<Option<Init>>> = Arc::default();
    let mut gate = KeyGate::default();
    let publish = |item: Item<Piece>, at| {
        let epoch = proc::lock(&pacer).epoch();
        let Some(init_first) = gate.pass(item.payload.seq, item.key, epoch) else {
            held.fetch_add(1, Ordering::Relaxed);
            return;
        };
        // The reader keeps the init before it sends any fragment after it.
        let Some(init) = proc::lock(&init).clone() else {
            gate.afresh();
            held.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let video = |frame, part| Payload::Video {
            width: init.width,
            height: init.height,
            format: VideoFormat::Fmp4,
            frame,
            part: Some(part),
        };
        if init_first && let Some(prov) = stamped(&clock, at, 0) {
            let mime = init.mime.clone();
            bus.publish(Frame::new(
                out.clone(),
                prov,
                video(
                    init.bytes.clone(),
                    VideoPart::Init {
                        mime,
                        generation: run,
                    },
                ),
            ));
        }
        if let Some(prov) = stamped(&clock, at, item.duration_ns) {
            meter.published(run, item.seq, item.media_ns, item.duration_ns);
            let part = if item.key {
                VideoPart::Key { generation: run }
            } else {
                VideoPart::Delta
            };
            bus.publish(Frame::new(
                out.clone(),
                prov,
                video(item.payload.bytes, part),
            ));
        }
    };
    let read = async {
        let read = read_pieces(stdout, &queue, &pacer, init.clone()).await;
        queue.close();
        read
    };
    let (read, ()) = tokio::join!(read, pace(&queue, &pacer, Role::Picture, publish));
    read
}

/// The longest thumbnail taken.
const THUMB_MAX: usize = 4 * 1024 * 1024;

/// The thumbnail output: multipart JPEG (`-f mpjpeg`) from the picture program's second
/// output, each picture published as it comes, unpaced, with a span of the moment it came.
/// A thumbnail is a glance at the service, not a picture to keep time with, so it never
/// touches the pacer.
pub(super) async fn thumbs(
    listener: TcpListener,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
) -> Result<(), String> {
    let (socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
    take_thumbs(socket, |width, height, bytes| {
        if let Some(prov) = stamped(&clock, wall_ns(), 0) {
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Video {
                    width,
                    height,
                    format: VideoFormat::Jpeg,
                    frame: Arc::from(bytes),
                    part: None,
                },
            ));
        }
    })
    .await
}

/// Reads thumbnails from `socket` to `publish` until it ends. One that cannot be read
/// stops the thumbnails, said once, but the rest of the output is still read and dropped:
/// closing the socket would fail the program's write to its second output, and ffmpeg
/// (6.1) then ends with an error once its input does, which would end the picture with it.
async fn take_thumbs<R: tokio::io::AsyncRead + Unpin>(
    socket: R,
    publish: impl FnMut(u32, u32, Vec<u8>),
) -> Result<(), String> {
    let mut reader = BufReader::new(socket);
    if let Err(e) = read_thumbs(&mut reader, publish).await {
        eprintln!("[av_decode] thumbnails stopped ({e}); the rest of them is read and dropped");
        tokio::io::copy(&mut reader, &mut tokio::io::sink())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn read_thumbs<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    mut publish: impl FnMut(u32, u32, Vec<u8>),
) -> Result<(), String> {
    let mut line = Vec::new();
    let mut length = None;
    loop {
        line.clear();
        if !proc::read_line(reader, &mut line, 1024)
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(());
        }
        let header = std::str::from_utf8(&line)
            .map_err(|e| e.to_string())?
            .trim();
        if let Some((field, n)) = header.split_once(':')
            && field.eq_ignore_ascii_case("content-length")
        {
            length = Some(n.trim().parse::<usize>().map_err(|e| e.to_string())?);
        } else if header.is_empty()
            && let Some(n) = length.take()
        {
            if !(1..=THUMB_MAX).contains(&n) {
                return Err(format!("a thumbnail of {n} bytes"));
            }
            let mut bytes = vec![0; n];
            reader
                .read_exact(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            let (width, height) = jpeg_size(&bytes).ok_or("invalid JPEG dimensions")?;
            publish(width, height, bytes);
        }
    }
}

fn sound_span_ns(samples: usize) -> u64 {
    samples as u64 * 1_000_000_000 / SOUND_RATE
}

fn sound_item(samples: Vec<f32>, media_ns: u64) -> Item<Vec<f32>> {
    Item {
        seq: 0,
        media_ns,
        read_ns: wall_ns(),
        duration_ns: sound_span_ns(samples.len()),
        key: true,
        payload: samples,
    }
}

/// QuickTime fragments of PCM, re-blocked to 20 ms items (the fragment's decode time plus
/// the samples before it).
async fn read_sound(listener: TcpListener, tx: &Queue<Vec<f32>>) -> Result<(), String> {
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
                tx.send(sound_item(rest, pending_ns), READ_AHEAD).await;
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
            tx.send(sound_item(block, pending_ns), READ_AHEAD).await;
            pending_ns += sound_span_ns(SOUND_BLOCK);
        }
    }
    if !pending.is_empty() {
        tx.send(sound_item(pending, pending_ns), READ_AHEAD).await;
    }
    Ok(())
}

/// The sound output: 20 ms frames, each released at its own time.
pub(super) async fn sound(
    listener: TcpListener,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
    pacer: SharedPacer,
) -> Result<(), String> {
    let queue = Queue::default();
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
    let read = async {
        let read = read_sound(listener, &queue).await;
        queue.close();
        read
    };
    let (read, ()) = tokio::join!(read, pace(&queue, &pacer, Role::Sound, publish));
    read
}

#[cfg(test)]
mod tests {
    use super::super::{InputDrops, Tally};
    use super::*;
    use crate::pacer::{Counts, PICTURE_HOLD, Pacer, SOUND_HOLD};
    use std::sync::Mutex;

    fn item(n: u32, media_ms: u64) -> Item<u32> {
        Item {
            seq: u64::from(n),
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
    ) -> (Arc<Queue<u32>>, Released, tokio::task::JoinHandle<()>) {
        let tx = Arc::new(Queue::default());
        let released = Released::default();
        let task = {
            let (pacer, released, rx) = (pacer.clone(), released.clone(), tx.clone());
            tokio::spawn(async move {
                pace(&rx, &pacer, role, |item, at| {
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

    const HOLD_NS: u64 = PICTURE_HOLD.as_nanos() as u64;
    /// Room for a loaded two-CPU runner's late wake-ups.
    const SLACK_NS: u64 = 100_000_000;

    /// The smallest JPEG header [`jpeg_size`] reads: 32 wide, 16 high.
    fn tiny_jpeg() -> Vec<u8> {
        vec![
            0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 16, 0, 32, 1, 1, 0x11, 0, 0xff, 0xd9,
        ]
    }

    fn part(body: &[u8]) -> Vec<u8> {
        let mut p = format!(
            "--ffmpeg\r\nContent-type: image/jpeg\r\nContent-length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        p.extend_from_slice(body);
        p.extend_from_slice(b"\r\n");
        p
    }

    #[tokio::test]
    async fn a_bad_thumbnail_stops_the_thumbnails_but_not_the_program() {
        use tokio::io::AsyncWriteExt;
        let (theirs, ours) = tokio::io::duplex(1024);
        // The program's side: a thumbnail, one that is no JPEG, then a megabyte more of
        // output, every write of which must succeed.
        let writer = tokio::spawn(async move {
            let mut theirs = theirs;
            theirs.write_all(&part(&tiny_jpeg())).await?;
            theirs.write_all(&part(b"not a jpeg")).await?;
            for _ in 0..256 {
                theirs.write_all(&part(&[0u8; 4096])).await?;
            }
            theirs.shutdown().await
        });
        let mut got = Vec::new();
        take_thumbs(ours, |w, h, bytes| got.push((w, h, bytes.len())))
            .await
            .unwrap();
        writer
            .await
            .unwrap()
            .expect("the program's writes all succeed");
        assert_eq!(got, [(32, 16, tiny_jpeg().len())]);
    }

    #[test]
    fn the_gate_passes_pieces_in_order_from_a_key_with_the_init_first() {
        let mut gate = KeyGate::default();
        // A program's first piece is a key one, after the init.
        assert_eq!(gate.pass(0, true, 1), Some(true));
        assert_eq!(gate.pass(1, false, 1), Some(false));
        assert_eq!(gate.pass(2, false, 1), Some(false));
        // Piece 3 was let go: 4 needs it, and so does every delta to the next key, which
        // goes on the same init.
        assert_eq!(gate.pass(4, false, 1), None);
        assert_eq!(gate.pass(5, false, 1), None);
        assert_eq!(gate.pass(6, true, 1), Some(false));
        assert_eq!(gate.pass(7, false, 1), Some(false));
        // The offset set anew: afresh from the next key.
        assert_eq!(gate.pass(8, false, 2), None);
        assert_eq!(gate.pass(9, true, 2), Some(true));
        // Asked to start afresh (a row's new init): the same.
        gate.afresh();
        assert_eq!(gate.pass(10, false, 2), None);
        assert_eq!(gate.pass(11, true, 2), Some(true));
        assert_eq!(gate.pass(12, false, 2), Some(false));
    }

    #[test]
    fn a_key_after_a_let_go_piece_goes_at_once() {
        let mut gate = KeyGate::default();
        assert_eq!(gate.pass(0, true, 1), Some(true));
        // An overfull reader drained 1..=24 and kept the key 25.
        assert_eq!(gate.pass(25, true, 1), Some(false));
        assert_eq!(gate.pass(26, false, 1), Some(false));
        // An overfull re-set: the init again, before that same key.
        assert_eq!(gate.pass(50, true, 2), Some(true));
    }

    #[tokio::test]
    async fn an_overfull_reader_drops_to_the_newest_item() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::new(PICTURE_HOLD)));
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        // The first item sets the offset and is released after the hold.
        tx.send(item(0, 0), 256).await;
        until_released(&released, 1).await;
        // Then two seconds of pictures at once, from two seconds on.
        let sent = wall_ns();
        for n in 1..=50 {
            tx.send(item(n, 2_000 + u64::from(n - 1) * 40), 256).await;
        }
        tx.close();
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
                "resets": 1, "dry": 0, "overfull": 1, "restarts": 0, "dropped": 49, "late": 0,
                "ahead": 0
            }}))
        );
    }

    #[tokio::test]
    async fn a_picture_is_held_until_the_sound_sets_the_offset() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::with_sound(SOUND_HOLD, PICTURE_HOLD)));
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        tx.send(item(0, 1_010), 256).await;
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
        tx.close();
        paced.await.unwrap();
        assert_eq!(proc::lock(&pacer).counts(), Counts::default());
    }

    #[tokio::test]
    async fn a_picture_behind_or_ahead_of_the_sound_is_dropped_without_a_reset() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::with_sound(SOUND_HOLD, PICTURE_HOLD)));
        let start = wall_ns();
        let Due::At(_) = proc::lock(&pacer).due(Role::Sound, 0, start) else {
            panic!("the sound sets the offset")
        };
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        tx.send(item(0, 0), 256).await;
        until_released(&released, 1).await;
        // A picture whose time passed while it was held back: dropped as late.
        tokio::time::sleep(Duration::from_millis(100)).await;
        tx.send(item(1, 40), 256).await;
        // Pictures due past PICTURE_AHEAD (5 s on): each dropped as ahead.
        for n in 2..=20 {
            tx.send(item(n, 5_000 + u64::from(n) * 40), 256).await;
        }
        // Then pictures on time again.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let now_ms = (wall_ns() - start) / 1_000_000;
        tx.send(item(21, now_ms), 256).await;
        tx.close();
        paced.await.unwrap();
        let ids: Vec<_> = released.lock().unwrap().iter().map(|r| r.0).collect();
        assert_eq!(ids, [0, 21]);
        let counts = proc::lock(&pacer).counts();
        assert_eq!(
            (counts.resets, counts.late, counts.ahead, counts.dropped),
            (0, 1, 19, 0),
            "{counts:?}"
        );
    }

    #[tokio::test]
    async fn a_picture_ahead_of_the_sound_is_held_to_its_time() {
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::with_sound(SOUND_HOLD, PICTURE_HOLD)));
        let start = wall_ns();
        let Due::At(sound_at) = proc::lock(&pacer).due(Role::Sound, 0, start) else {
            panic!("the sound sets the offset")
        };
        let (tx, released, paced) = pacing(&pacer, Role::Picture);
        // Pictures 1.2 s ahead of the sound, as a broadcast's: due the sound's hold and
        // 1.2 s from now (1.4 s at a 200 ms hold), and on.
        for n in 0..10 {
            assert!(tx.hold(item(n, 1_200 + u64::from(n) * 40), 1));
        }
        tx.close();
        paced.await.unwrap();
        let released = released.lock().unwrap().clone();
        assert_eq!(released.len(), 10, "all of them, none dropped");
        for (n, at) in &released {
            assert_eq!(*at, sound_at + (1_200 + u64::from(*n) * 40) * 1_000_000);
        }
        // Released at their time, not before.
        assert!(wall_ns() >= released[9].1);
        assert_eq!(proc::lock(&pacer).counts(), Counts::default());
    }

    #[test]
    fn the_queue_refuses_the_newest_past_its_time_or_its_bytes() {
        let queue = Queue::default();
        let ahead = PICTURE_AHEAD.as_millis() as u64;
        // An item, then one PICTURE_AHEAD after it: both held.
        assert!(queue.hold(item(0, 10_000), 1));
        assert!(queue.hold(item(1, 10_000 + ahead), 1));
        // One past it is refused, and the queue keeps what it had.
        assert!(!queue.hold(item(2, 10_001 + ahead), 1));
        let held = |q: &Queue<u32>| {
            proc::lock(&q.items)
                .queue
                .iter()
                .map(|(i, _)| i.payload)
                .collect::<Vec<_>>()
        };
        assert_eq!(held(&queue), [0, 1]);
        // By bytes: a first item is always held, the next only within HELD_BYTES.
        let queue = Queue::default();
        assert!(queue.hold(item(0, 0), HELD_BYTES - 10));
        assert!(queue.hold(item(1, 40), 10));
        assert!(!queue.hold(item(2, 80), 1));
        assert_eq!(held(&queue), [0, 1]);
        assert_eq!(proc::lock(&queue.items).bytes, HELD_BYTES);
    }

    #[tokio::test]
    async fn the_queue_gives_its_bytes_back_as_it_is_taken() {
        let queue = Queue::default();
        assert!(queue.hold(item(0, 0), HELD_BYTES));
        assert!(!queue.hold(item(1, 40), 1));
        assert_eq!(queue.recv().await.map(|i| i.payload), Some(0));
        assert!(queue.hold(item(2, 80), HELD_BYTES));
        queue.close();
        assert_eq!(queue.recv().await.map(|i| i.payload), Some(2));
        assert!(queue.recv().await.is_none());
    }
}
