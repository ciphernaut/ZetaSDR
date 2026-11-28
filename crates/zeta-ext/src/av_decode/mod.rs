//! Decode one programme with operator-installed FFmpeg processes: one for the sound and one
//! for the picture, each fed from its own bounded inbox of transport, so a slow picture never
//! costs the sound anything. Their outputs keep the broadcast's timestamps (fragmented MP4
//! pictures, fragmented QuickTime PCM), and the service's pictures and sound leave through
//! one [`Pacer`](crate::pacer::Pacer) on the node's wall clock, whose offset the sound owns:
//! a frame's span is its release time and its duration. The programs' arguments come from
//! the decoder's `av` file ([`crate::av_rows`]): the picture's from the row its
//! `picture.pipeline` names, else the one the node's trials place it on
//! ([`crate::av_trial::AvTrials::choose`]; `jpeg` without them), on that row's device; the
//! sound's from the file's `sound`.
//!
//! A picture program that exits while the service runs never costs the sound (spec 5.2): it
//! is noted (`pipeline_failed`) and an event says so, and it is started again after
//! [`PictureRetry::backoff`], on a fresh init and from a key piece on the same streams. A
//! placed picture whose device fails it within [`START_FAIL`], or whose device was lost
//! under it ([`device_lost`]), or that died through three restarts, moves to the next row in
//! the order, down to `jpeg`; when `jpeg` itself cannot run, the picture is given up and the
//! sound plays on. A named row is never moved: it is started again for as long as the
//! service runs. Only the sound's program exiting fails the job.
//!
//! The picture leaves as the row's output says: whole JPEG pictures, or compressed video
//! (`fmp4`: an init, then one fragment per picture, `key` or `delta`, from a key one after
//! any let go). Its program has a second, small output, the file's `thumb`: JPEG
//! thumbnails, unpaced, on the job's second video stream (role `thumb`).
mod clock;
mod inbox;
mod pace;
mod programs;

use crate::av_rows::{Step, picture_args};
use crate::av_trial::{AvTrials, Choice, Running, TrialsHandle, device_lost};
use crate::pacer::{Counts, HOLD, PICTURE_AHEAD, Pacer, SharedPacer};
use crate::proc;
use async_trait::async_trait;
use clock::{ClockWatch, PACKET};
use inbox::Part;
use programs::{PictureRun, Programs, Service, failed, restart_taking};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use zeta_core::modes::ModesHandle;
use zeta_core::modes::av_file::{self, AvFile, AvOutput, DEFAULT_ROW};
use zeta_core::ops::{PictureRate, ServicePicture};
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Provenance, Span, StreamId, StreamKind, Timestamp};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    service: u16,
    name: String,
    video: bool,
    /// The picture's codec, from the multiplex's service list (`h264`, `mpeg2video`):
    /// which of a row's `input`s runs. Absent from a graph made before it was given.
    #[serde(default)]
    video_codec: Option<String>,
    audio_pid: Option<u16>,
    picture: Option<ServicePicture>,
}

/// The role of a service's thumbnail stream.
pub const THUMB_ROLE: &str = "thumb";

/// Where the stage reads the decoder's `av` file.
enum Rows {
    File(Arc<AvFile>),
    /// The registry's ([`zeta_core::modes::ModeRegistry::av`]) at each start: the
    /// embedded file until one is set.
    Modes(ModesHandle),
}

pub struct AvDecodeStage {
    spec: StageSpec,
    rows: Rows,
    /// The node's trials, which place a picture that names no row and refuse a named row
    /// the operator's reservations forbid. A node's stage has a handle
    /// ([`AvDecodeStage::with_trials`]); while it holds no trials, no reservation is known,
    /// so a named device row is refused and an unnamed picture runs on `jpeg`. A bare stage
    /// (`None`: tests, a stage of its own) has no policy at all and runs a named row, else
    /// `jpeg`, on no device, unchecked.
    trials: Option<TrialsHandle>,
    retry: PictureRetry,
}

/// How a picture program that exits while its service runs is started again: never at its
/// sound's cost (spec 5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureRetry {
    /// The waits before the first, second and third restart of one row. A row placed by the
    /// trials moves to the next in the order when the third restart dies too; a row the
    /// service names (`picture.pipeline`) is started again after the last wait for ever.
    pub backoff: [Duration; 3],
    /// A run this long counts as recovered: its row's tries start again.
    pub recovered_after: Duration,
}

impl Default for PictureRetry {
    fn default() -> Self {
        Self {
            backoff: [1, 2, 4].map(Duration::from_secs),
            recovered_after: Duration::from_secs(30),
        }
    }
}

/// A picture program that fails this soon after it starts, on a device, did not start: the
/// device is full at the count running, and the service takes the next row.
const START_FAIL: Duration = Duration::from_secs(2);
/// How long the programs may take to end once the input has, besides the pictures still
/// held for their time.
const FINISH: Duration = Duration::from_secs(5);

impl AvDecodeStage {
    fn with(rows: Rows) -> Self {
        Self {
            spec: StageSpec {
                kind: "av_decode",
                inputs: vec![StreamKind::Ts],
                outputs: vec![
                    StreamKind::Video,
                    StreamKind::Video,
                    StreamKind::Audio,
                    StreamKind::Event,
                ],
                params_schema: schemars::schema_for!(Params),
            },
            rows,
            trials: None,
            retry: PictureRetry::default(),
        }
    }

    /// This stage restarting a picture that exits by `retry` (tests shorten it).
    pub fn with_retry(mut self, retry: PictureRetry) -> Self {
        self.retry = retry;
        self
    }

    /// This stage placing pictures by the trials `trials` holds when a service starts (the
    /// node sets them once the rows are loaded).
    pub fn with_trials(mut self, trials: TrialsHandle) -> Self {
        self.trials = Some(trials);
        self
    }

    /// A stage running the rows of `av`.
    pub fn new(av: Arc<AvFile>) -> Self {
        Self::with(Rows::File(av))
    }

    /// A stage running the rows of the registry `modes` holds when a service starts (the
    /// embedded ones and the operator's over them), and the embedded ones until it holds
    /// one: the node sets it once the rows are loaded against the stage registry.
    pub fn deferred(modes: ModesHandle) -> Self {
        Self::with(Rows::Modes(modes))
    }

    fn av(&self) -> Arc<AvFile> {
        match &self.rows {
            Rows::File(av) => av.clone(),
            Rows::Modes(modes) => Arc::new(
                modes
                    .get()
                    .map_or_else(|| av_file::builtin().clone(), |m| m.av().clone()),
            ),
        }
    }
}

impl Default for AvDecodeStage {
    /// A stage running the embedded rows.
    fn default() -> Self {
        Self::new(Arc::new(av_file::builtin().clone()))
    }
}

/// The picture program for `choice`: its row's arguments for `codec` at `step` on its
/// device, its output kind, and the job's picture and thumbnail streams. A row the file
/// lacks is refused with the rows it has.
fn picture_run(
    av: &AvFile,
    choice: &Choice,
    codec: &str,
    step: &Step,
    outputs: &[StreamId],
) -> Result<PictureRun, StageError> {
    let name = &choice.row;
    let row = av.row(name).ok_or_else(|| {
        failed(format!(
            "av_decode: unknown picture.pipeline {name:?}; known: {}",
            av.row_names().join(", ")
        ))
    })?;
    let args = picture_args(row, codec, choice.device.as_deref(), step)
        .map_err(|e| failed(format!("av_decode: {e}")))?;
    Ok(PictureRun {
        row: row.clone(),
        device: choice.device.clone(),
        args,
        fmp4: matches!(row.output, AvOutput::Fmp4 { .. }),
        out: outputs[0].clone(),
        thumb: outputs[1].clone(),
    })
}

/// The job's note of where its picture runs: `{"pipeline": {"row", "device"}}`, the
/// device `null` on the CPU.
fn pipeline_note(choice: &Choice) -> serde_json::Value {
    serde_json::json!({"pipeline": {"row": choice.row, "device": choice.device}})
}

/// The latest input frame's provenance: the source, job and channel a release keeps.
type Clock = Arc<Mutex<Option<Provenance>>>;

/// A stage error's own words, without the `stage failed: ` it is shown with.
fn words(e: StageError) -> String {
    match e {
        StageError::Failed(words) => words,
        other => other.to_string(),
    }
}

/// What wakes the feed loop.
enum Wake {
    Input(Result<Frame, broadcast::error::RecvError>),
    /// The picture's program exited, in these words, its last stderr lines one by one.
    PictureDied(String, Vec<String>),
    /// The picture, down, is due to start again.
    Restart,
}

/// Where a service's picture runs, and what is done when its program exits.
struct Life {
    choice: Choice,
    /// The service counted on its row and device while it runs there.
    running: Option<Running>,
    /// The places it moved from after it failed there.
    left: Vec<Choice>,
    /// When the program running now started.
    began: Instant,
    /// Restarts of this row since it last ran for `retry.recovered_after`.
    tries: usize,
    /// When the picture, down, starts again.
    restart_at: Option<Instant>,
    /// A named row waits for its lost device (and has said so).
    waiting: bool,
    /// Run just before a named row asks whether its device is lost, in tests.
    #[cfg(test)]
    before_check: Option<Box<dyn Fn() + Send + Sync>>,
    trials: Option<Arc<AvTrials>>,
    /// The service names its row (`picture.pipeline`): it is never moved.
    named: bool,
    retry: PictureRetry,
    codec: String,
    step: Step,
    outputs: Vec<StreamId>,
    ctx: StageContext,
}

impl Life {
    /// Publishes `{"type": "picture", "row", "device", "state", "why"}` on the job's event
    /// stream.
    fn event(&self, service: &Service, state: &str, why: Option<&str>) {
        let Some(out) = self.outputs.last() else {
            return;
        };
        let now = pace::wall_ns();
        let mut prov = proc::lock(&service.clock).clone().unwrap_or(Provenance {
            source: self.ctx.source.clone(),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(0),
                end_ns: Timestamp(0),
            },
        });
        prov.span = Span {
            start_ns: Timestamp(now),
            end_ns: Timestamp(now),
        };
        service.bus.publish(Frame::new(
            out.clone(),
            prov,
            Payload::Event(serde_json::json!({
                "type": "picture",
                "row": self.choice.row,
                "device": self.choice.device,
                "state": state,
                "why": why,
            })),
        ));
    }

    fn note_picture(&self, words: String) {
        eprintln!("[av_decode] picture: {words}");
        self.ctx.note(serde_json::json!({ "picture": words }));
    }

    /// The picture's program has started on `choice`.
    fn started(&mut self, service: &Service) {
        self.running = self.trials.as_ref().map(|t| t.started(&self.choice));
        self.began = Instant::now();
        self.restart_at = None;
        self.waiting = false;
        self.ctx.note(pipeline_note(&self.choice));
        self.event(service, "started", None);
    }

    /// A clock step's restart started the picture's program again: a start (the note and the
    /// event), which is a fresh run when the picture was down or moved (`fresh`), and
    /// otherwise the same run going on, so a source that loops often never stops its row's
    /// tries from starting again after `recovered_after`.
    fn clock_restarted(&mut self, service: &Service, fresh: bool) {
        if fresh {
            self.started(service);
            return;
        }
        self.restart_at = None;
        self.ctx.note(pipeline_note(&self.choice));
        self.event(service, "started", None);
    }

    /// Why the device the picture is placed on is lost now ([`AvTrials::is_lost`]), if it is.
    fn lost_now(&self) -> Option<String> {
        let device = self.choice.device.as_deref()?;
        self.trials.as_ref()?.is_lost(device)
    }

    /// Whether the picture may start where it is placed: never on a lost device, which
    /// outranks everything else. An unnamed picture there moves to the next row at once (and
    /// may start there); a named one waits, asking again after the last of
    /// [`PictureRetry::backoff`], until a trial clears the device.
    fn may_start(&mut self, service: &mut Service) -> bool {
        let Some(why) = self.lost_now() else {
            return true;
        };
        let (row, device) = (
            self.choice.row.clone(),
            self.choice.device.clone().unwrap_or_default(),
        );
        if self.named {
            if !self.waiting {
                self.waiting = true;
                self.note_picture(format!(
                    "{row} waits for {device} (lost: {why}; a new trial clears it)"
                ));
                self.event(service, "waiting", Some(&why));
            }
            self.restart_at =
                Some(Instant::now() + self.retry.backoff[self.retry.backoff.len() - 1]);
            return false;
        }
        // `next_after` passes over every row on a lost device, so the next is never on one.
        self.move_on(
            service,
            &format!("its device {device} is lost ({why})"),
            "was not started, its device lost",
            false,
        );
        service.picture.is_some()
    }

    /// A picture's program would not start, in `words`: as [`Life::died`], a run of no
    /// length (so a long run before it does not start its row's tries again).
    fn start_failed(&mut self, service: &mut Service, words: &str) {
        self.began = Instant::now();
        self.died(service, words, &[words.to_string()]);
    }

    /// The picture's program exited, or would not start, in `words` (`lines`: its last
    /// stderr lines, each read alone for a lost device): noted, and the picture started
    /// again here after a wait, moved to the next row, or given up.
    fn died(&mut self, service: &mut Service, words: &str, lines: &[String]) {
        let ran = self.began.elapsed();
        let row = self.choice.row.clone();
        let place = self
            .choice
            .device
            .clone()
            .unwrap_or_else(|| "the CPU".into());
        drop(self.running.take());
        self.event(service, "failed", Some(words));
        let on_device = self.choice.device.is_some();
        // A placed picture whose device would not take it: with others running there the
        // device is full at them; alone, it is this start's failure, noted in its words.
        let early = !self.named && on_device && ran < START_FAIL;
        let said_lost = on_device && lines.iter().any(|line| device_lost(line));
        if let Some(t) = self.trials.as_ref().filter(|_| said_lost) {
            t.lost(&self.choice, words);
        }
        // Lost in its own words, or by another service's on the same device.
        let lost = said_lost || self.lost_now().is_some();
        match self.trials.as_ref() {
            Some(t) if early && t.running_on(&self.choice) > 0 => t.filled(&self.choice),
            _ => self.ctx.note(serde_json::json!({"pipeline_failed": {
                "row": row,
                "device": self.choice.device,
                "reason": words,
            }})),
        }
        if ran >= self.retry.recovered_after {
            self.tries = 0;
        }
        let waits = self.retry.backoff.len();
        if self.named && lost {
            #[cfg(test)]
            if let Some(hook) = &self.before_check {
                hook();
            }
            // It waits for the device, never reopening it before a trial has cleared it. When
            // the device is not (or no longer) marked lost (no trials to mark it; a trial
            // cleared it meanwhile), it is retried at its back-off as any named row.
            if !self.may_start(service) {
                return;
            }
        }
        if self.named {
            let wait = self.retry.backoff[self.tries.min(waits - 1)];
            self.tries += 1;
            self.note_picture(format!(
                "{row} on {place} exited; picture.pipeline names it, so it starts again in \
                 {:.1} s and is never moved",
                wait.as_secs_f64()
            ));
            self.restart_at = Some(Instant::now() + wait);
            return;
        }
        if !(early || lost || self.tries >= waits) {
            let wait = self.retry.backoff[self.tries];
            self.tries += 1;
            self.note_picture(format!(
                "{row} on {place} exited; it starts again in {:.1} s (try {} of {waits})",
                wait.as_secs_f64(),
                self.tries
            ));
            self.restart_at = Some(Instant::now() + wait);
            return;
        }
        let why = if lost {
            "exited, its device lost"
        } else if early {
            "did not start"
        } else {
            "exited after three restarts"
        };
        self.move_on(service, words, why, true);
    }

    /// Moves the picture to the next row in the order off the places it left (it `why` there,
    /// in `words`), to start at once; or gives it up when there is none.
    /// `exited`: it ran and exited there (else it was not started at all).
    fn move_on(&mut self, service: &mut Service, words: &str, why: &str, exited: bool) {
        let row = self.choice.row.clone();
        let place = self
            .choice
            .device
            .clone()
            .unwrap_or_else(|| "the CPU".into());
        drop(self.running.take());
        self.left.push(self.choice.clone());
        let next = self.trials.as_ref().map_or_else(Choice::jpeg, |t| {
            t.next_after(&service.av, &self.codec, &self.left)
        });
        let run = if self.left.contains(&next) {
            None
        } else {
            picture_run(&service.av, &next, &self.codec, &self.step, &self.outputs).ok()
        };
        let Some(run) = run else {
            let how = if exited { "exited" } else { "not started" };
            self.note_picture(format!("none ({row} {how}: {words})"));
            self.event(service, "none", Some(words));
            service.picture = None;
            self.restart_at = None;
            return;
        };
        self.note_picture(format!(
            "{row} on {place} {why}; the picture moves to {}",
            next.row
        ));
        service.picture = Some(run);
        self.choice = next;
        self.tries = 0;
        self.restart_at = Some(Instant::now());
    }

    /// Starts the picture if it is down and due: `Restart` came.
    async fn restart(&mut self, service: &mut Service, programs: &mut Programs) {
        self.restart_at = None;
        if programs.has_picture() || service.picture.is_none() || !self.may_start(service) {
            return;
        }
        match programs.start_picture(service).await {
            Ok(()) => self.started(service),
            Err(e) => self.start_failed(service, &words(e)),
        }
    }
}

/// Transport frames a program's input lost because its inbox was full, and compressed
/// pieces held back until a key one.
#[derive(Default)]
struct InputDrops {
    picture: AtomicU64,
    sound: AtomicU64,
    held: Arc<AtomicU64>,
}

/// What the stage notes in the job's context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Tally {
    pacer: Counts,
    picture_input_dropped: u64,
    sound_input_dropped: u64,
    picture_held_to_key: u64,
}

impl Tally {
    fn now(pacer: &SharedPacer, drops: &InputDrops) -> Self {
        Self {
            pacer: proc::lock(pacer).counts(),
            picture_input_dropped: drops.picture.load(Ordering::Relaxed),
            sound_input_dropped: drops.sound.load(Ordering::Relaxed),
            picture_held_to_key: drops.held.load(Ordering::Relaxed),
        }
    }

    /// The note for what changed since `before`: `{"pacer": {...}}`, `picture_input_dropped`,
    /// `sound_input_dropped` and `picture_held_to_key` (compressed pieces held back after
    /// one was let go, until a key one), each only when it changed. `None` when nothing
    /// did.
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
                    "ahead": c.ahead,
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
        if self.picture_held_to_key != before.picture_held_to_key {
            note.insert(
                "picture_held_to_key".into(),
                self.picture_held_to_key.into(),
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
        &self.spec
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    /// The picture and its thumbnails when the service has video, the sound when it has a
    /// sound track, and the events.
    fn outputs_for(&self, params: &serde_json::Value) -> Vec<StreamKind> {
        let mut outputs = vec![];
        if params["video"] == true {
            outputs.extend([StreamKind::Video, StreamKind::Video]);
        }
        if params["audio_pid"].is_number() {
            outputs.push(StreamKind::Audio);
        }
        outputs.push(StreamKind::Event);
        outputs
    }
    /// The second video output is the thumbnails' (`thumb`); the picture's has no role, so
    /// what reads a job's video stream reads the picture.
    fn output_roles(&self, params: &serde_json::Value) -> Vec<Option<&'static str>> {
        let mut roles = vec![None; self.outputs_for(params).len()];
        if params["video"] == true {
            roles[1] = Some(THUMB_ROLE);
        }
        roles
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
        let av = self.av();
        // The arguments are the `av` file's (`handlers/ffmpeg.json`, see `av_rows`): the
        // input's own timestamps are kept to the outputs, so the two programs, reading the
        // same packets, are on one clock. ffmpeg does not mend a step back under `-copyts`,
        // so the stage restarts both on one (`ClockWatch`). The row is found before the
        // program, so a row the file lacks is named whatever is installed. A picture that
        // names its row (`picture.pipeline`) is held to it; else the trials place it.
        let trials = self.trials.as_ref().and_then(TrialsHandle::get);
        // A node's stage whose trials are not set yet knows no reservation.
        let unset = self.trials.is_some() && trials.is_none();
        let named = p.picture.as_ref().and_then(|s| s.pipeline.clone());
        let codec = p.video_codec.clone().unwrap_or_default();
        let step = Step {
            width: p.picture.as_ref().map_or(640, |s| s.width),
            rate: p
                .picture
                .as_ref()
                .map_or(PictureRate::Full, |s| s.rate.clone()),
        };
        // A named row the node may not run (its devices reserved) is refused here, before
        // any program starts.
        // The rows judged are the ones this start runs (`av`), never another copy.
        let choice = match &trials {
            Some(t) if p.video => t
                .choose(&av, &codec, named.as_deref(), None)
                .map_err(|e| failed(format!("av_decode: {e}")))?
                .unwrap_or_else(Choice::jpeg),
            _ if unset && p.video => match named.as_deref() {
                Some(name)
                    if av
                        .row(name)
                        .is_some_and(|r| r.device != av_file::DeviceClass::None) =>
                {
                    return Err(failed(format!(
                        "av_decode: picture.pipeline {name} runs on a device, and the node's \
                         picture trials are not set yet, so its reserved devices are not known"
                    )));
                }
                Some(name) => Choice {
                    row: name.into(),
                    device: None,
                },
                None => Choice::jpeg(),
            },
            _ => Choice {
                row: named.clone().unwrap_or_else(|| DEFAULT_ROW.into()),
                device: None,
            },
        };
        let picture = if p.video {
            Some(picture_run(&av, &choice, &codec, &step, &outputs)?)
        } else {
            None
        };
        let executable = proc::find_handler(&av.programs).ok_or_else(|| {
            let program = av.programs.first().map_or("ffmpeg", String::as_str);
            failed(format!("{program} is not installed"))
        })?;
        let sound = p
            .audio_pid
            .map(|pid| (pid, outputs[if p.video { 2 } else { 0 }].clone()));
        // The sound, when there is any, owns the offset.
        let pacer: SharedPacer = Arc::new(Mutex::new(if sound.is_some() {
            Pacer::with_sound(HOLD)
        } else {
            Pacer::new(HOLD)
        }));
        let drops = Arc::<InputDrops>::default();
        let mut service = Service {
            executable,
            policy: trials.as_ref().map(|t| t.policy().clone()),
            av,
            picture,
            sound,
            bus,
            clock: Arc::default(),
            pacer: pacer.clone(),
            drops: drops.clone(),
            held: drops.held.clone(),
        };
        ctx.note(
            serde_json::json!({"service":{"id":p.service,"name":p.name},"content":"broadcast"}),
        );
        let mut life = Life {
            choice,
            running: None,
            left: Vec::new(),
            began: Instant::now(),
            tries: 0,
            restart_at: None,
            waiting: false,
            #[cfg(test)]
            before_check: None,
            trials: trials.clone(),
            named: named.is_some(),
            retry: self.retry.clone(),
            codec,
            step,
            outputs,
            ctx: ctx.clone(),
        };
        // The first start too never opens a lost device: an unnamed picture moves first, and
        // a named one waits (the sound, if any, starts alone) until a trial clears it.
        let parked = if p.video && !life.may_start(&mut service) {
            service.picture.take()
        } else {
            None
        };
        if p.video && parked.is_none() && service.picture.is_none() && service.sound.is_none() {
            return Err(failed("av_decode: no picture (its device is lost)"));
        }
        let mut programs = service.start().await?;
        if parked.is_some() {
            service.picture = parked;
        } else if p.video && service.picture.is_some() {
            life.started(&service);
        }
        let _notes = proc::AbortOnDrop(tokio::spawn(note_tally(
            pacer.clone(),
            drops.clone(),
            ctx.clone(),
        )));
        let mut watch = ClockWatch::default();
        let mut result = 'feed: loop {
            let restart_at = life.restart_at;
            let wake = tokio::select! {
                _ = cancel.cancelled() => break Err(StageError::Cancelled),
                (part, exit) = programs.exited() => match part {
                    // Only the sound's program exiting fails the job.
                    Part::Sound => break Err(exit.error),
                    Part::Picture => Wake::PictureDied(words(exit.error), exit.lines),
                },
                _ = tokio::time::sleep_until(restart_at.unwrap_or_else(Instant::now)),
                    if restart_at.is_some() => Wake::Restart,
                f = input.recv() => Wake::Input(f),
            };
            let frame = match wake {
                Wake::Input(f) => f,
                // The feed goes on meanwhile: the old program is stopped, not drained.
                Wake::PictureDied(words, lines) => {
                    programs.drop_picture().await;
                    life.died(&mut service, &words, &lines);
                    // A service with no sound has nothing left once its picture is given up.
                    if service.picture.is_none() && service.sound.is_none() {
                        break Err(failed(format!("av_decode: no picture ({words})")));
                    }
                    continue;
                }
                Wake::Restart => {
                    life.restart(&mut service, &mut programs).await;
                    if service.picture.is_none() && service.sound.is_none() {
                        break Err(failed("av_decode: no picture (it would not start again)"));
                    }
                    continue;
                }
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
                // The picture restarts with the sound, but never on a lost device: an unnamed
                // one moves first, a named one is kept out of this start and waits.
                let was_down = !programs.has_picture();
                let placed = life.choice.clone();
                let parked = if service.picture.is_some() && !life.may_start(&mut service) {
                    service.picture.take()
                } else {
                    None
                };
                let held = match restart_taking(&mut programs, &service, &cancel, &mut input).await
                {
                    Ok(held) => held,
                    Err(e) => break 'feed Err(e),
                };
                if parked.is_some() {
                    service.picture = parked;
                    drop(life.running.take());
                }
                if held.gap {
                    proc::lock(&pacer).jump();
                }
                // The picture's new program, or its failure to start, which costs the sound
                // nothing: it is handled as any picture's.
                if let Some(e) = held.picture_failed {
                    life.start_failed(&mut service, &words(e));
                    if service.picture.is_none() && service.sound.is_none() {
                        break 'feed Err(failed(
                            "av_decode: no picture (it would not start again)",
                        ));
                    }
                } else if programs.has_picture() {
                    life.clock_restarted(&service, was_down || life.choice != placed);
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
        // A picture's reader may hold up to PICTURE_AHEAD of pictures still to release.
        if result.is_ok() {
            result = programs.finish(FINISH + PICTURE_AHEAD, &cancel).await;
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

    /// A service with sound whose picture is on x264, and its `Life`, the program running now
    /// having begun past `recovered_after` ago.
    fn long_run() -> (Service, Life) {
        let (mut service, outputs) = programs::test_service("/bin/cat", true, None, None);
        let step = Step {
            width: 640,
            rate: PictureRate::Full,
        };
        let x264 = Choice {
            row: "x264".into(),
            device: None,
        };
        service.picture = Some(picture_run(&service.av, &x264, "h264", &step, &outputs).unwrap());
        let retry = PictureRetry::default();
        let life = Life {
            choice: x264,
            running: None,
            left: Vec::new(),
            began: Instant::now()
                .checked_sub(retry.recovered_after + Duration::from_secs(10))
                .unwrap(),
            tries: 0,
            restart_at: None,
            waiting: false,
            before_check: None,
            trials: None,
            named: false,
            retry,
            codec: "h264".into(),
            step,
            outputs,
            ctx: StageContext::new(zeta_core::types::SourceId("t".into())),
        };
        (service, life)
    }

    /// Devices as a test names them, never opened.
    struct NoDevices;

    impl crate::av_trial::DeviceSource for NoDevices {
        fn devices(&self) -> Vec<crate::av_trial::Device> {
            Vec::new()
        }
        fn memory(&self, _: &crate::av_trial::Device) -> Option<(u64, u64)> {
            None
        }
        fn open(&self, _: &crate::av_trial::Device) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A named vaapi picture on a card, as [`long_run`] but on the card and named.
    fn named_on_card(trials: Option<Arc<AvTrials>>) -> (Service, Life) {
        let (mut service, mut life) = long_run();
        life.choice = Choice {
            row: "vaapi".into(),
            device: Some("/dev/dri/renderD201".into()),
        };
        life.named = true;
        life.trials = trials;
        life.began = Instant::now();
        service.picture = Some(
            picture_run(&service.av, &life.choice, "h264", &life.step, &life.outputs).unwrap(),
        );
        (service, life)
    }

    const LOST: &str = "amdgpu: The CS has cancelled because the context is lost.";

    #[tokio::test]
    async fn a_named_picture_that_says_lost_with_no_trials_is_retried() {
        let (mut service, mut life) = named_on_card(None);
        life.died(&mut service, LOST, &[LOST.to_string()]);
        // Nothing could mark the device, so it is retried at its first wait, not left down.
        let at = life.restart_at.expect("retried");
        let wait = at - Instant::now();
        assert!(wait <= life.retry.backoff[0], "{wait:?}");
        assert_eq!((life.tries, life.waiting), (1, false));
        assert_eq!(life.choice.row, "vaapi");
    }

    #[tokio::test]
    async fn a_named_picture_whose_mark_is_cleared_before_the_check_is_retried() {
        let av = Arc::new(zeta_core::modes::av_file::builtin().clone());
        let policy = crate::av_trial::AvPolicy {
            no_trial: true,
            ..Default::default()
        };
        let trials = AvTrials::with_devices(av, policy, None, Arc::new(NoDevices));
        let (mut service, mut life) = named_on_card(Some(trials.clone()));
        // A trial ends between the program's lost words marking the card and the check.
        let clearing = trials.clone();
        life.before_check = Some(Box::new(move || clearing.forget_lost()));
        life.died(&mut service, LOST, &[LOST.to_string()]);
        assert!(trials.is_lost("/dev/dri/renderD201").is_none());
        let at = life.restart_at.expect("retried");
        assert!(at - Instant::now() <= life.retry.backoff[0]);
        assert_eq!((life.tries, life.waiting), (1, false));
        // And without the clearing, it waits for the card instead.
        let (mut service, mut life) = named_on_card(Some(trials.clone()));
        life.died(&mut service, LOST, &[LOST.to_string()]);
        assert!(life.waiting);
        assert!(trials.is_lost("/dev/dri/renderD201").is_some());
    }

    #[tokio::test]
    async fn a_clock_step_does_not_start_a_running_pictures_run_again() {
        let (service, mut life) = long_run();
        let began = life.began;
        // The picture was running when the clock stepped back: the same run goes on.
        life.clock_restarted(&service, false);
        assert_eq!(life.began, began);
        assert!(life.began.elapsed() >= life.retry.recovered_after);
        // It was down (or moved): this is a fresh run.
        life.clock_restarted(&service, true);
        assert!(life.began.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_start_that_fails_after_a_long_run_still_counts_its_tries() {
        // The last program ran past `recovered_after` before it died.
        let (mut service, mut life) = long_run();
        life.died(&mut service, "the program died", &[]);
        assert_eq!(life.tries, 1, "a long run starts the count again");
        // Then each start fails: a run of no length, so the count goes on and the row moves.
        for tries in 2..=3 {
            life.start_failed(&mut service, "it would not start");
            assert_eq!((life.tries, life.choice.row.as_str()), (tries, "x264"));
        }
        life.start_failed(&mut service, "it would not start");
        assert_eq!(life.choice, Choice::jpeg());
        assert_eq!(life.left.len(), 1);
        assert!(life.restart_at.is_some());
    }

    #[test]
    fn a_picture_comes_with_a_thumb_stream_after_it() {
        let stage = AvDecodeStage::default();
        let tv = serde_json::json!({"video": true, "audio_pid": 257});
        assert_eq!(
            stage.outputs_for(&tv),
            [
                StreamKind::Video,
                StreamKind::Video,
                StreamKind::Audio,
                StreamKind::Event
            ]
        );
        assert_eq!(
            stage.output_roles(&tv),
            [None, Some(THUMB_ROLE), None, None]
        );
        let radio = serde_json::json!({"video": false, "audio_pid": 257});
        assert_eq!(stage.output_roles(&radio), [None, None]);
        let picture = serde_json::json!({"video": true, "audio_pid": null});
        assert_eq!(stage.output_roles(&picture), [None, Some(THUMB_ROLE), None]);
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
