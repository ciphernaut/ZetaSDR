//! Decode one programme with operator-installed FFmpeg processes: one for the sound and one
//! for the picture, each fed from its own bounded inbox of transport, so a slow picture never
//! costs the sound anything. Their outputs keep the broadcast's timestamps (fragmented MP4
//! pictures, fragmented QuickTime PCM), and the service's pictures and sound leave through
//! one [`Pacer`](crate::pacer::Pacer) on the node's wall clock, whose offset the sound owns:
//! a frame's span is its release time and its duration.
mod clock;
mod inbox;
mod pace;
mod programs;

use crate::pacer::{Counts, HOLD, Pacer, SharedPacer};
use crate::proc;
use async_trait::async_trait;
use clock::{ClockWatch, PACKET};
use programs::{Service, failed, restart_taking};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::ops::{PictureRate, ServicePicture};
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Provenance, StreamId, StreamKind};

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

/// The latest input frame's provenance: the source, job and channel a release keeps.
type Clock = Arc<Mutex<Option<Provenance>>>;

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
