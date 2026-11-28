//! The readers of the programs' outputs, and the loop that releases what they read through
//! the pacer.
use super::Clock;
use crate::fmp4::{self, Segment};
use crate::pacer::{Due, Role, SharedPacer, Why};
use crate::proc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::BufReader;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use zeta_core::stream::{Frame, Payload, StreamBus, VideoFormat};
use zeta_core::types::{Hz, Provenance, Span, StreamId, Timestamp};

/// A sound frame: 20 ms at 48 kHz, one channel.
const SOUND_BLOCK: usize = 960;
const SOUND_RATE: u64 = 48_000;
/// How long an overfull reader waits for a next item before it takes the newest it has.
const DRAIN_POLL: Duration = Duration::from_millis(5);
/// Items read ahead of the pacer: few, so the program is still held back by its output.
const READ_AHEAD: usize = 8;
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

fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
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
pub(super) async fn pictures(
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
pub(super) async fn sound(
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

#[cfg(test)]
mod tests {
    use super::super::{InputDrops, Tally};
    use super::*;
    use crate::pacer::{Counts, HOLD, Pacer};
    use std::sync::Mutex;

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
}
