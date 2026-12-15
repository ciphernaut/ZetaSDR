//! The lifecycle of a service's two programs: start, feed, finish, stop and restart.
use super::inbox::{Inbox, Part, write_stdin};
use super::meter::Meter;
use super::pace::{Out, pictures, pieces, sound, thumbs};
use super::{Clock, InputDrops};
use crate::av_rows::{sound_args, thumb_args};
use crate::av_trial::device_guard;
use crate::pacer::SharedPacer;
use crate::proc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::modes::av_file::AvFile;
use zeta_core::stage::StageError;
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::StreamId;

/// How long a program being restarted may take to release what it has.
const RESTART_DRAIN: Duration = Duration::from_secs(3);
/// How long the thumbnails may go on after the picture's own output has ended.
const THUMB_END: Duration = Duration::from_secs(1);
/// How long, once a program has exited, its stderr may take to be read to its end, so that
/// its last words (a lost device's) are in the tail.
const STDERR_END: Duration = Duration::from_millis(500);

/// The picture program of a service: its row (whose `thumb`, or else the file's, makes the
/// thumbnails), its arguments (the row's, without the thumbnail's), whether its output is
/// compressed (`fmp4`) or whole JPEG pictures, and its two streams.
pub(super) struct PictureRun {
    pub(super) row: zeta_core::modes::av_file::AvRow,
    /// The device it was placed on (`None` on the CPU).
    pub(super) device: Option<String>,
    pub(super) args: Vec<String>,
    pub(super) fmp4: bool,
    pub(super) out: StreamId,
    pub(super) thumb: StreamId,
}

/// What every run of the service's programs shares.
pub(super) struct Service {
    pub(super) executable: std::path::PathBuf,
    /// The operator's policy, when the node's trials are known: each picture program is
    /// checked against it as it starts ([`device_guard`]). `None` for a bare stage.
    pub(super) policy: Option<crate::av_trial::AvPolicy>,
    /// The decoder's `av` file, whose `sound` arguments the sound program runs.
    pub(super) av: Arc<AvFile>,
    /// The picture program. A later change of row or step replaces it and restarts the
    /// picture's program alone: the new program's reader publishes its own init, then goes
    /// on from a key piece, on the same streams.
    pub(super) picture: Option<PictureRun>,
    /// The sound's track (its PID) and output; its program's arguments are made at each
    /// start, with that start's output address.
    pub(super) sound: Option<(u16, StreamId)>,
    pub(super) bus: Arc<StreamBus>,
    pub(super) clock: Clock,
    pub(super) pacer: SharedPacer,
    pub(super) drops: Arc<InputDrops>,
    /// Compressed pieces held back until a key one.
    pub(super) held: Arc<AtomicU64>,
    /// What the picture published, for its load to be followed.
    pub(super) meter: Arc<Meter>,
    /// Runs of the picture's program so far: each new one is the next.
    pub(super) runs: AtomicU64,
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
    /// The task copying its stderr to the tail; `None` once it has read to the end.
    stderr: Option<proc::AbortOnDrop<()>>,
    /// When its exit was first seen: the wait for its stderr ends [`STDERR_END`] after it,
    /// however often the wait is begun again (the feed loop drops it whenever input comes).
    exited_at: Option<tokio::time::Instant>,
    /// The sound's program is given only its own track of the service ([`SoundOnly`]).
    only: Option<std::sync::Mutex<SoundOnly>>,
}

/// What of a service's transport the sound's program is given: every packet but those of the
/// other elementary streams (the picture's, above all), so that its probe reads the sound
/// alone: it starts as soon as it has a moment of sound, however far the picture leads it,
/// and a sound that comes after the picture is still found (a probe that ended on the
/// picture's packets before any sound came left the sound's codec unknown, and the program
/// failed). The tables, and the sound's own packets, pass. A PID is another stream's once
/// one of its packets starts a PES packet. When each of the sound's PES packets was whole is
/// told to the pacer ([`Pacer::arrived`](crate::pacer::Pacer::arrived)), which holds the
/// program's first item from then, not from when it came out after the program's start: by
/// its length when it gives one (sound's do), else when the next begins.
pub(super) struct SoundOnly {
    sound: u16,
    others: std::collections::BTreeSet<u16>,
    pacer: Option<SharedPacer>,
    /// The sound's PES packet still coming.
    pes: Option<Pes>,
}

/// A sound PES packet still coming: its time, the bytes it is long (0: not given) and those
/// come so far.
struct Pes {
    media_ns: u64,
    need: usize,
    got: usize,
}

impl SoundOnly {
    pub(super) fn new(sound: u16, pacer: Option<SharedPacer>) -> Self {
        Self {
            sound,
            others: Default::default(),
            pacer,
            pes: None,
        }
    }

    /// Follows a packet of the sound's PES packets, telling the pacer when each is coming and
    /// when it is whole.
    fn track(&mut self, packet: &[u8], pacer: &SharedPacer) {
        let now = super::pace::wall_ns();
        let mut pacer = proc::lock(pacer);
        let Some(pes) = pes_start(packet) else {
            if let Some(p) = &mut self.pes {
                p.got += ts_payload(packet).len();
                if p.need > 0 && p.got >= p.need {
                    pacer.arrived(p.media_ns, now);
                    self.pes = None;
                }
            }
            return;
        };
        // The one before is whole by now, at the latest.
        if let Some(p) = self.pes.take() {
            pacer.arrived(p.media_ns, now);
        }
        let Some(pts) = pes_pts(packet) else {
            return;
        };
        let length = pes
            .get(4..6)
            .map_or(0, |l| usize::from(u16::from_be_bytes([l[0], l[1]])));
        let p = Pes {
            media_ns: pts * 1_000_000_000 / 90_000,
            need: if length == 0 { 0 } else { 6 + length },
            got: pes.len(),
        };
        if p.need > 0 && p.got >= p.need {
            pacer.arrived(p.media_ns, now);
        } else {
            pacer.arriving(p.media_ns);
            self.pes = Some(p);
        }
    }

    /// `data`'s packets for the sound's program: `data` itself when all of them are, `None`
    /// when none are.
    pub(super) fn keep(&mut self, data: &Arc<[u8]>) -> Option<Arc<[u8]>> {
        let packets = data.chunks_exact(super::clock::PACKET);
        let mut kept = Vec::new();
        let mut all = true;
        for packet in packets {
            let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
            if pid == self.sound {
                if let Some(pacer) = self.pacer.clone() {
                    self.track(packet, &pacer);
                }
            } else if !self.others.contains(&pid) && starts_pes(packet) {
                self.others.insert(pid);
            }
            if self.others.contains(&pid) {
                if all {
                    all = false;
                    kept.reserve(data.len());
                    kept.extend_from_slice(&data[..data.len() - remaining(data, packet)]);
                }
            } else if !all {
                kept.extend_from_slice(packet);
            }
        }
        match (all, kept.is_empty()) {
            (true, _) => Some(data.clone()),
            (false, true) => None,
            (false, false) => Some(Arc::from(kept)),
        }
    }
}

/// A transport packet's payload (after its adaptation field), empty when it has none.
fn ts_payload(packet: &[u8]) -> &[u8] {
    if packet[3] & 0x10 == 0 {
        return &[];
    }
    let at = if packet[3] & 0x20 != 0 {
        5 + usize::from(packet[4])
    } else {
        4
    };
    packet.get(at..).unwrap_or(&[])
}

/// How many bytes of `data` start at `packet` (a slice of it).
fn remaining(data: &[u8], packet: &[u8]) -> usize {
    data.as_ptr_range().end as usize - packet.as_ptr() as usize
}

/// The PES packet a transport packet starts, from its start code on.
pub(super) fn pes_start(packet: &[u8]) -> Option<&[u8]> {
    if packet[0] != 0x47 || packet[1] & 0x40 == 0 || packet[3] & 0x10 == 0 {
        return None;
    }
    let at = if packet[3] & 0x20 != 0 {
        5 + usize::from(packet[4])
    } else {
        4
    };
    packet.get(at..).filter(|pes| pes.starts_with(&[0, 0, 1]))
}

/// Whether a transport packet starts a PES packet (a stream's, not a table's).
fn starts_pes(packet: &[u8]) -> bool {
    pes_start(packet).is_some()
}

/// The 90 kHz PTS of the PES packet a transport packet starts, when it has one.
fn pes_pts(packet: &[u8]) -> Option<u64> {
    let pes = pes_start(packet)?;
    if pes.len() < 14 || pes[7] & 0x80 == 0 {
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

/// Waits until `deadline` at most for the copy of a program's stderr to reach its end.
async fn stderr_end(stderr: &mut Option<proc::AbortOnDrop<()>>, deadline: tokio::time::Instant) {
    if let Some(copy) = stderr
        && tokio::time::timeout_at(deadline, &mut copy.0).await.is_ok()
    {
        *stderr = None;
    }
}

/// A program's exit: its error, and its last stderr lines one by one.
pub(super) struct Exit {
    pub(super) error: StageError,
    pub(super) lines: Vec<String>,
}

/// The service's programs. Each is started, finished and stopped on its own: the picture's
/// can be restarted without touching the sound's.
#[derive(Default)]
pub(super) struct Programs {
    picture: Option<Program>,
    sound: Option<Program>,
}

pub(super) fn failed(e: impl ToString) -> StageError {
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
            None,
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
            stderr: Some(stderr),
            exited_at: None,
            only: None,
        })
    }

    /// Starts the picture's program and its reader; `None` for a service without pictures.
    /// The file's `thumb` arguments follow the row's as a second output, read from a fresh
    /// loopback listener; the thumbnails end with the picture's output, or within
    /// [`THUMB_END`] of it, and their failure is logged, never the picture's.
    async fn spawn_picture(&self) -> Result<Option<Program>, StageError> {
        let Some(picture) = &self.picture else {
            return Ok(None);
        };
        let mut args = picture.args.clone();
        let thumb = if self.av.thumb.is_empty() {
            None
        } else {
            let listener = TcpListener::bind("127.0.0.1:0").await.map_err(failed)?;
            let address = listener.local_addr().map_err(failed)?.to_string();
            args.extend(thumb_args(&self.av, &picture.row, &address));
            Some((listener, picture.thumb.clone()))
        };
        let run = self.runs.fetch_add(1, Ordering::Relaxed) + 1;
        let (bus, out, clock, pacer, held, fmp4) = (
            self.bus.clone(),
            picture.out.clone(),
            self.clock.clone(),
            self.pacer.clone(),
            self.held.clone(),
            picture.fmp4,
        );
        let meter = self.meter.clone();
        // The last check, whatever the row says: the program names the device it was placed
        // on and no other, while anything is reserved.
        if let Some(policy) = &self.policy {
            device_guard(&picture.row, &args, picture.device.as_deref(), policy)
                .map_err(|e| failed(format!("av_decode: {e}")))?;
        }
        self.spawn(Part::Picture, &args, move |proc| {
            let stdout = proc.child.stdout.take().unwrap();
            tokio::spawn(async move {
                let thumbs = thumb.map(|(listener, to)| {
                    proc::AbortOnDrop(tokio::spawn(thumbs(
                        listener,
                        bus.clone(),
                        to,
                        clock.clone(),
                    )))
                });
                let o = Out {
                    bus,
                    to: out,
                    clock,
                    meter,
                    run,
                };
                let read = if fmp4 {
                    pieces(stdout, o, pacer, held).await
                } else {
                    pictures(stdout, o, pacer).await
                };
                if let Some(mut thumbs) = thumbs {
                    match tokio::time::timeout(THUMB_END, &mut thumbs.0).await {
                        Ok(Ok(Err(e))) => eprintln!("[av_decode] thumbnails: {e}"),
                        Err(_) => eprintln!("[av_decode] thumbnails went on past the picture"),
                        Ok(_) => {}
                    }
                }
                read
            })
        })
        .map(Some)
    }

    /// Starts the sound's program, with a fresh loopback listener for its output, and its
    /// reader; `None` for a service without sound.
    async fn spawn_sound(&self) -> Result<Option<Program>, StageError> {
        let Some((pid, out)) = &self.sound else {
            return Ok(None);
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(failed)?;
        let address = listener.local_addr().map_err(failed)?.to_string();
        let args = sound_args(&self.av, *pid, &address);
        let (bus, out, clock, pacer) = (
            self.bus.clone(),
            out.clone(),
            self.clock.clone(),
            self.pacer.clone(),
        );
        proc::lock(&self.pacer).sound_started(super::pace::wall_ns());
        let only = SoundOnly::new(*pid, Some(self.pacer.clone()));
        let mut program = self.spawn(Part::Sound, &args, move |_| {
            tokio::spawn(sound(listener, bus, out, clock, pacer))
        })?;
        program.only = Some(std::sync::Mutex::new(only));
        Ok(Some(program))
    }

    pub(super) async fn start(&self) -> Result<Programs, StageError> {
        Ok(Programs {
            picture: self.spawn_picture().await?,
            sound: self.spawn_sound().await?,
        })
    }
}

impl Program {
    /// Resolves when the process exits; while it is still being fed, that is a failure.
    /// Its words are read once its stderr has been read to the end (or for
    /// [`STDERR_END`]): a program that says its last and aborts at once would otherwise
    /// lose that line.
    ///
    /// Cancel-safe: the process's status is kept by `Child` once it is had, and the stderr
    /// wait's deadline is kept here from the first time the exit is seen.
    async fn exited(&mut self) -> Exit {
        let status = self.proc.child.wait().await;
        let deadline = *self
            .exited_at
            .get_or_insert_with(|| tokio::time::Instant::now() + STDERR_END);
        stderr_end(&mut self.stderr, deadline).await;
        Exit {
            error: failed(format!(
                "ffmpeg {} exited ({status:?}): {}",
                self.part.name(),
                proc::tail_text(&self.tail)
            )),
            lines: proc::lock(&self.tail).iter().cloned().collect(),
        }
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
            stderr,
            exited_at,
            ..
        } = self;
        let drain = async {
            let wrote = (&mut writer.0).await.map_err(failed)?;
            let status = proc.child.wait().await.map_err(failed)?;
            let deadline =
                *exited_at.get_or_insert_with(|| tokio::time::Instant::now() + STDERR_END);
            stderr_end(stderr, deadline).await;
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
async fn exited(program: &mut Option<Program>) -> Exit {
    match program {
        Some(p) => p.exited().await,
        None => std::future::pending().await,
    }
}

impl Programs {
    /// Queues `data` for each program, counting what a full inbox lost. The two inboxes are
    /// apart: a full picture inbox never holds the sound back.
    pub(super) fn offer(&self, data: &Arc<[u8]>, drops: &InputDrops) {
        for (program, lost) in [(&self.picture, &drops.picture), (&self.sound, &drops.sound)] {
            let Some(p) = program else {
                continue;
            };
            let data = match &p.only {
                Some(only) => match proc::lock(only).keep(data) {
                    Some(kept) => kept,
                    None => continue,
                },
                None => data.clone(),
            };
            if !p.inbox.offer(data, p.part) {
                lost.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Either program's exit, and which it was.
    pub(super) async fn exited(&mut self) -> (Part, Exit) {
        let Programs { picture, sound } = self;
        tokio::select! {
            e = exited(picture) => (Part::Picture, e),
            e = exited(sound) => (Part::Sound, e),
        }
    }

    /// Stops the picture's program (one that exited is reaped), at once: nothing of it
    /// touches the pacer afterwards, and the sound's is not touched.
    pub(super) async fn drop_picture(&mut self) {
        if let Some(old) = self.picture.take() {
            old.stop().await;
        }
    }

    /// Starts the picture's program from `service`'s picture (the same row again, another
    /// row, or another device): its reader publishes its own init, then goes on from a key
    /// piece, on the same streams. The sound's is not touched.
    pub(super) async fn start_picture(&mut self, service: &Service) -> Result<(), StageError> {
        self.drop_picture().await;
        self.picture = service.spawn_picture().await?;
        Ok(())
    }

    /// Whether the picture's program is running (or has exited and not yet been dropped).
    pub(super) fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    /// The picture program's process id, while it runs.
    pub(super) fn picture_pid(&self) -> Option<u32> {
        self.picture.as_ref().and_then(|p| p.proc.child.id())
    }

    /// Finishes both at once ([`Program::finish`]). A cancel wins; else the sound's error is
    /// returned, and the picture's only logged: a picture never fails the job.
    pub(super) async fn finish(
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
            (picture, sound) => {
                if let Err(e) = picture {
                    eprintln!("[av_decode] {e}");
                }
                sound
            }
        }
    }

    /// Stops both ([`Program::stop`]).
    pub(super) async fn stop(&mut self) {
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
    /// programs' first. `Err` on a cancel or when the new sound cannot start; a picture that
    /// cannot start is left down and its error given back (`Ok(Some)`), for the stage to
    /// handle as any picture's failure; a drain's failure is only logged.
    async fn restart(
        &mut self,
        service: &Service,
        cancel: &CancellationToken,
    ) -> Result<Option<StageError>, StageError> {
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
        self.sound = service.spawn_sound().await?;
        match service.spawn_picture().await {
            Ok(picture) => {
                self.picture = picture;
                Ok(None)
            }
            Err(e) => Ok(Some(e)),
        }
    }
}

/// Transport that came in while the programs restarted.
#[derive(Default)]
pub(super) struct Held {
    pub(super) data: Vec<u8>,
    /// A gap was marked, or the input lagged.
    pub(super) gap: bool,
    /// The input ended.
    pub(super) closed: bool,
    /// The new picture would not start, so it is down.
    pub(super) picture_failed: Option<StageError>,
}

/// [`Programs::restart`], still taking the input meanwhile: the old sound releases what the
/// pacer holds of it (up to about a second and a half), and a live source would otherwise
/// pile up behind the restart and reach the new programs' inboxes all at once, more frames
/// than they hold, or lag the input. What comes in is kept whole for the new programs.
pub(super) async fn restart_taking(
    programs: &mut Programs,
    service: &Service,
    cancel: &CancellationToken,
    input: &mut broadcast::Receiver<Frame>,
) -> Result<Held, StageError> {
    let mut held = Held::default();
    let mut restart = std::pin::pin!(programs.restart(service, cancel));
    loop {
        tokio::select! {
            r = &mut restart => {
                return r.map(|picture_failed| Held { picture_failed, ..held });
            }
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

/// A service for the tests: its programs run `executable`; its sound on PID 257 when
/// `sound`; its picture `picture`; the operator's `policy`. Also its three streams
/// (picture, thumbnails, event).
#[cfg(test)]
pub(super) fn test_service(
    executable: &str,
    sound: bool,
    picture: Option<PictureRun>,
    policy: Option<crate::av_trial::AvPolicy>,
) -> (Service, Vec<StreamId>) {
    use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
    let bus = Arc::new(StreamBus::new(64));
    let prov = Provenance {
        source: SourceId("t".into()),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let outputs = vec![
        bus.register(StreamKind::Video, prov.clone()),
        bus.register(StreamKind::Video, prov.clone()),
        bus.register(StreamKind::Event, prov.clone()),
    ];
    let sound = sound.then(|| (257, bus.register(StreamKind::Audio, prov)));
    let drops = Arc::<InputDrops>::default();
    let service = Service {
        executable: executable.into(),
        policy,
        av: Arc::new(zeta_core::modes::av_file::builtin().clone()),
        picture,
        sound,
        bus,
        clock: Arc::default(),
        pacer: Arc::new(std::sync::Mutex::new(crate::pacer::Pacer::with_sound(
            crate::pacer::SOUND_HOLD,
            crate::pacer::PICTURE_HOLD,
        ))),
        drops: drops.clone(),
        held: drops.held.clone(),
        meter: Arc::default(),
        runs: AtomicU64::new(0),
    };
    (service, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transport packet of `pid`: one that starts a unit (`start`) starts a PES packet when
    /// `pes`, else a table's section; one that does not continues either.
    fn packet(pid: u16, start: bool, pes: bool) -> [u8; 188] {
        let mut p = [0xffu8; 188];
        p[..4].copy_from_slice(&[
            0x47,
            (pid >> 8) as u8 | if start { 0x40 } else { 0 },
            pid as u8,
            0x10,
        ]);
        if start && pes {
            p[4..7].copy_from_slice(&[0, 0, 1]);
        } else if start {
            p[4] = 0;
        }
        p
    }

    /// A sound PES packet's first transport packet: PTS `pts` (90 kHz), `length` bytes after
    /// its length field.
    fn sound_start(pts: u64, length: u16) -> [u8; 188] {
        let mut p = packet(257, true, true);
        p[7] = 0xc0;
        p[8..10].copy_from_slice(&length.to_be_bytes());
        p[10..13].copy_from_slice(&[0x80, 0x80, 5]);
        p[13] = 0x21 | ((pts >> 29) & 0x0e) as u8;
        p[14] = (pts >> 22) as u8;
        p[15] = ((pts >> 14) & 0xfe) as u8 | 1;
        p[16] = (pts >> 7) as u8;
        p[17] = ((pts << 1) & 0xfe) as u8 | 1;
        p
    }

    #[test]
    fn a_sound_packet_is_whole_when_its_length_has_come() {
        let pacer: SharedPacer = Arc::new(std::sync::Mutex::new(crate::pacer::Pacer::with_sound(
            crate::pacer::SOUND_HOLD,
            crate::pacer::PICTURE_HOLD,
        )));
        let mut only = SoundOnly::new(257, Some(pacer.clone()));
        let frame = |packets: &[[u8; 188]]| -> Arc<[u8]> { Arc::from(packets.concat()) };
        // 300 bytes after the length: its first transport packet carries 184 - 6, so it is
        // whole with the next.
        only.keep(&frame(&[sound_start(90_000, 300)]));
        assert_eq!(proc::lock(&pacer).whole(), vec![]);
        assert_eq!(proc::lock(&pacer).coming(), Some(1_000_000_000));
        only.keep(&frame(&[packet(257, false, false)]));
        assert_eq!(proc::lock(&pacer).whole().len(), 1);
        assert_eq!(proc::lock(&pacer).whole()[0].0, 1_000_000_000);
        assert_eq!(proc::lock(&pacer).coming(), None);
        // One that gives no length is whole when the next begins.
        only.keep(&frame(&[
            sound_start(180_000, 0),
            packet(257, false, false),
        ]));
        assert_eq!(proc::lock(&pacer).whole().len(), 1);
        only.keep(&frame(&[sound_start(270_000, 100)]));
        let whole: Vec<u64> = proc::lock(&pacer).whole().iter().map(|w| w.0).collect();
        assert_eq!(whole, [1_000_000_000, 2_000_000_000, 3_000_000_000]);
    }

    #[test]
    fn the_sound_is_given_its_own_stream_and_the_tables_alone() {
        let mut only = SoundOnly::new(257, None);
        let frame = |packets: &[[u8; 188]]| -> Arc<[u8]> { Arc::from(packets.concat()) };
        // Before any stream's PES is seen, all of it passes: the same bytes, not a copy.
        let first = frame(&[packet(0, true, false), packet(256, false, false)]);
        assert!(Arc::ptr_eq(&only.keep(&first).unwrap(), &first));
        // The picture starts a PES packet: from then its PID is left out; the tables, the
        // sound and the null packets pass, in order.
        let mixed = frame(&[
            packet(0, true, false),
            packet(256, true, true),
            packet(257, true, true),
            packet(256, false, false),
            packet(4096, true, false),
            packet(257, false, false),
            packet(0x1fff, false, false),
        ]);
        let kept = only.keep(&mixed).unwrap();
        let want = frame(&[
            packet(0, true, false),
            packet(257, true, true),
            packet(4096, true, false),
            packet(257, false, false),
            packet(0x1fff, false, false),
        ]);
        assert_eq!(&kept[..], &want[..]);
        // A frame of the picture alone gives the sound nothing.
        assert!(only.keep(&frame(&[packet(256, false, false)])).is_none());
        // A frame of the sound alone is passed whole.
        let sound = frame(&[packet(257, true, true)]);
        assert!(Arc::ptr_eq(&only.keep(&sound).unwrap(), &sound));
    }

    #[tokio::test]
    async fn a_picture_that_will_not_start_after_a_clock_step_leaves_the_sound_started() {
        let av = zeta_core::modes::av_file::builtin();
        let held = crate::av_trial::AvPolicy {
            reserve: vec!["nvidia".into()],
            ..Default::default()
        };
        // A device row placed on a card its arguments do not name: the last check refuses
        // it at every start, before any program runs.
        let (mut service, outputs) = test_service("/bin/cat", true, None, Some(held));
        service.picture = Some(PictureRun {
            row: av.row("vaapi").unwrap().clone(),
            device: Some("/dev/dri/renderD201".into()),
            args: vec!["-i".into(), "pipe:0".into(), "pipe:1".into()],
            fmp4: true,
            out: outputs[0].clone(),
            thumb: outputs[1].clone(),
        });
        let mut programs = Programs::default();
        let picture = programs
            .restart(&service, &CancellationToken::new())
            .await
            .expect("the sound starts, so the restart does");
        let e = picture.expect("the picture's failure given back");
        assert!(e.to_string().contains("not started"), "{e}");
        assert!(!programs.has_picture());
        assert!(programs.sound.is_some());
        assert_eq!(proc::lock(&service.pacer).counts().restarts, 1);
        programs.stop().await;
    }
}
