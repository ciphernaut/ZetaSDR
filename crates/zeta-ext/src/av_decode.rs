//! Decode one programme with an operator-installed FFmpeg process. Its outputs keep the
//! broadcast's timestamps (fragmented MP4 pictures, fragmented QuickTime PCM), and the
//! service's pictures and sound leave through one [`Pacer`](crate::pacer::Pacer) on the
//! node's wall clock: a frame's span is its release time and its duration.
use crate::fmp4::{self, Segment};
use crate::pacer::{Due, HOLD, Pacer, SharedPacer};
use crate::proc;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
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

fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// Asks the service's pacer when `media_ns` is due and sleeps until then; the release time.
async fn release(pacer: &SharedPacer, media_ns: u64) -> u64 {
    let (Due::At(due) | Due::Reset(due)) = proc::lock(pacer).due(media_ns, wall_ns());
    let now = wall_ns();
    if due > now {
        tokio::time::sleep(Duration::from_nanos(due - now)).await;
    }
    due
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

/// The picture output: an MP4 fragment per JPEG picture, each released at its own time.
async fn pictures(
    stdout: tokio::process::ChildStdout,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
    pacer: SharedPacer,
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
        let due = release(&pacer, fragment.decode_ns).await;
        if let Some(prov) = stamped(&clock, due, fragment.duration_ns) {
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Video {
                    width,
                    height,
                    format: VideoFormat::Jpeg,
                    frame: Arc::from(jpeg),
                },
            ));
        }
    }
    Ok(())
}

fn sound_span_ns(samples: usize) -> u64 {
    samples as u64 * 1_000_000_000 / SOUND_RATE
}

/// Releases one block of sound at its media time.
async fn send_sound(
    bus: &StreamBus,
    out: &StreamId,
    clock: &Clock,
    pacer: &SharedPacer,
    samples: Vec<f32>,
    media_ns: u64,
) {
    let duration = sound_span_ns(samples.len());
    let due = release(pacer, media_ns).await;
    if let Some(prov) = stamped(clock, due, duration) {
        bus.publish(Frame::new(
            out.clone(),
            prov,
            Payload::Audio {
                sample_rate_hz: Hz(SOUND_RATE),
                channels: 1,
                samples: Arc::from(samples),
            },
        ));
    }
}

/// The sound output: QuickTime fragments of PCM, re-blocked to 20 ms frames, each released
/// at its own time (the fragment's decode time plus the samples before it).
async fn sound(
    listener: TcpListener,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
    pacer: SharedPacer,
) -> Result<(), String> {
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
                send_sound(&bus, &out, &clock, &pacer, rest, pending_ns).await;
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
            send_sound(&bus, &out, &clock, &pacer, block, pending_ns).await;
            pending_ns += sound_span_ns(SOUND_BLOCK);
        }
    }
    if !pending.is_empty() {
        send_sound(&bus, &out, &clock, &pacer, pending, pending_ns).await;
    }
    Ok(())
}

fn pacer_note((resets, dry): (u64, u64)) -> serde_json::Value {
    serde_json::json!({"pacer": {"resets": resets, "dry": dry}})
}

/// Notes the pacer's counters in the job's context when they change, at most once a second.
async fn note_pacer(pacer: SharedPacer, ctx: StageContext) {
    let mut noted = (0, 0);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let counters = proc::lock(&pacer).counters();
        if counters != noted {
            noted = counters;
            ctx.note(pacer_note(counters));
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
        let p: Params =
            serde_json::from_value(params).map_err(|e| StageError::Failed(e.to_string()))?;
        if kinds.len() != outputs.len() {
            return Err(StageError::Failed(
                "av_decode: outputs differ from parameters".into(),
            ));
        }
        let Some(mut input) = inputs.pop() else {
            return Err(StageError::Failed("av_decode needs transport input".into()));
        };
        let executable = proc::find_handler(&["ffmpeg".into()])
            .ok_or_else(|| StageError::Failed("ffmpeg is not installed".into()))?;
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
        // picture are on one clock.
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
        let listener = if let Some(pid) = p.audio_pid {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| StageError::Failed(e.to_string()))?;
            let address = listener
                .local_addr()
                .map_err(|e| StageError::Failed(e.to_string()))?;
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
            args.push(format!("tcp://{address}"));
            Some(listener)
        } else {
            None
        };
        let mut child = proc::spawn(
            &executable,
            &args,
            &[],
            proc::Pipes {
                stdin: true,
                stdout: p.video,
            },
        )
        .map_err(|e| StageError::Failed(e.to_string()))?;
        let tail = proc::Tail::default();
        let _stderr = proc::AbortOnDrop(tokio::spawn(proc::copy_stderr(
            "av_decode".into(),
            child.child.stderr.take().unwrap(),
            tail.clone(),
        )));
        let clock: Clock = Arc::default();
        let pacer: SharedPacer = Arc::new(Mutex::new(Pacer::new(HOLD)));
        let picture_task = child.child.stdout.take().map(|out| {
            proc::AbortOnDrop(tokio::spawn(pictures(
                out,
                bus.clone(),
                outputs[0].clone(),
                clock.clone(),
                pacer.clone(),
            )))
        });
        let sound_task = listener.map(|sock| {
            proc::AbortOnDrop(tokio::spawn(sound(
                sock,
                bus.clone(),
                outputs[usize::from(p.video)].clone(),
                clock.clone(),
                pacer.clone(),
            )))
        });
        ctx.note(
            serde_json::json!({"service":{"id":p.service,"name":p.name},"content":"broadcast"}),
        );
        let _notes = proc::AbortOnDrop(tokio::spawn(note_pacer(pacer.clone(), ctx.clone())));
        let mut stdin = child.child.stdin.take().unwrap();
        let feed = async {
            loop {
                match input.recv().await {
                    Ok(f) => {
                        if let Payload::Ts { data, gap, .. } = f.payload {
                            if gap {
                                proc::lock(&pacer).jump();
                            }
                            *proc::lock(&clock) = Some(f.provenance);
                            stdin
                                .write_all(&data)
                                .await
                                .map_err(|e| StageError::Failed(e.to_string()))?;
                        }
                    }
                    // Transport lost here is a gap like one marked upstream.
                    Err(broadcast::error::RecvError::Lagged(_)) => proc::lock(&pacer).jump(),
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        };
        let mut result = tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            r = feed => r,
            status = child.child.wait() => Err(StageError::Failed(format!("ffmpeg exited ({status:?}): {}",proc::tail_text(&tail)))),
        };
        drop(stdin);
        if result.is_ok() {
            let drain = async {
                let status = child
                    .child
                    .wait()
                    .await
                    .map_err(|e| StageError::Failed(e.to_string()))?;
                if !status.success() {
                    return Err(StageError::Failed(proc::tail_text(&tail)));
                }
                for mut task in [picture_task, sound_task].into_iter().flatten() {
                    (&mut task.0)
                        .await
                        .map_err(|e| StageError::Failed(e.to_string()))?
                        .map_err(StageError::Failed)?;
                }
                Ok(())
            };
            result = tokio::select! {
                _=cancel.cancelled()=>Err(StageError::Cancelled),
                r=tokio::time::timeout(Duration::from_secs(5),drain)=>r.unwrap_or_else(|_|Err(StageError::Failed("ffmpeg timed out draining outputs".into()))),
            };
        }
        proc::reap(&mut child, "av_decode").await;
        // What changed since the last tick.
        let counters = proc::lock(&pacer).counters();
        if counters != (0, 0) {
            ctx.note(pacer_note(counters));
        }
        result
    }
}
