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
//! A picture also follows its load (spec 5.6, [`Follower`]): once a second the stage
//! measures the media time of the pictures it published (after the pacer: a picture held
//! because it leads the sound is on time) and its program's CPU; a picture under real time
//! for three seconds steps down its row's steps, then moves to a row the trials measured at
//! least [`CHEAPER_BY`](crate::av_trial::CHEAPER_BY) cheaper, and tries back up after a
//! minute with room. A second whose input was damaged is not judged, nor one in which the
//! picture's program was not fed the picture's clear packets ([`meter::Fed`]: none for
//! 2.5 s, so a feed in lumps a second apart is a feed), nor the [`FED_HOLD`] after one:
//! then nothing is blamed on the picture (it is not stepped or moved, and only a program
//! that exits is started again), the words say what does not come (`no input from the
//! multiplex`, `the service is sending no picture`, `the picture is scrambled`), and the
//! picture goes on by itself when the feed does. When the trials finish
//! (at start, or after a reload), a picture placed while they ran moves once to a row they
//! measured cheaper. The context's `picture` says where the picture is and why, whenever it
//! is not on its first row at the full rate.
//!
//! The picture leaves as the row's output says: whole JPEG pictures, or compressed video
//! (`fmp4`: an init, then one fragment per picture, `key` or `delta`, from a key one after
//! any let go). Its program has a second, small output, the file's `thumb`: JPEG
//! thumbnails, unpaced, on the job's second video stream (role `thumb`).
mod clock;
mod inbox;
mod meter;
mod pace;
mod programs;
mod trouble;

use crate::av_rows::{Step, picture_args};
use crate::av_trial::{AvTrials, Choice, Running, TrialsHandle, device_lost};
use crate::follow::{Follower, Move, REAL_TIME};
use crate::pacer::{Counts, PICTURE_AHEAD, PICTURE_HOLD, Pacer, SOUND_HOLD, SharedPacer};
use crate::proc;
use async_trait::async_trait;
use clock::{ClockWatch, PACKET};
use inbox::Part;
use meter::{Damage, Fed, Lack, Meter};
use programs::{PictureRun, Programs, Service, failed, restart_taking};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use trouble::{Kind, Trouble};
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
    /// [`HELD_SAID_EVERY`] (tests shorten it).
    held_every: Duration,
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
/// How often the picture's load is measured and followed.
const TICK: Duration = Duration::from_secs(1);
/// A picture of which none has been published for this long is missing
/// (`picture_missing`).
const MISSING_AFTER: Duration = Duration::from_secs(4);
/// The window the picture's `ratio` is judged over ([`meter::Meter::ratio`]): long enough
/// that half rate's 12 or 13 pictures a second, or a key picture every second or two, read as
/// real time; short enough that a picture that stops is behind within a second.
const WINDOW: Duration = Duration::from_secs(4);
/// How long after its input last showed damage a service's reception counts as damaged, and
/// a second is not judged: that second and the three before it (the window), as a decoder
/// that lost part of a picture waits for the next key one and the key gate after it.
const RECEPTION_HOLD: Duration = WINDOW;
/// How often at most a picture that cannot keep up where it is announces it (an event), and
/// how long its words stay at the least once announced (through a flap about real time); the
/// ratio in the words is refreshed at most this often.
const HELD_SAID_EVERY: Duration = Duration::from_secs(60);
/// A picture's program that has published nothing this long after it started (with clean
/// input) has failed: it goes through the death path.
const NO_PICTURE_AFTER: Duration = Duration::from_secs(15);
/// A program that shows nothing is blamed for it only when it was fed the picture's packets
/// in at least this many of the last [`meter::FED_SECONDS`] seconds (12 of 15).
const FED_MIN: usize = 12;
/// How long without the picture's clear packets before the words say so.
const QUIET_AFTER: Duration = Duration::from_secs(3);
/// The words of a picture behind name a share of real time: when it keeps less than that
/// by more than [`FIGURE_SLACK`], they are written again, at most this often.
const FIGURE_EVERY: Duration = Duration::from_secs(10);
const FIGURE_SLACK: f64 = 0.1;
/// How long after a second without the picture's packets the picture is not judged: the
/// window that reaches back over it, and the time its program takes to show pictures again.
const FED_HOLD: Duration = Duration::from_secs(8);

/// What a running program has shown ([`Life::shows_nothing`]).
#[derive(Debug, PartialEq)]
enum Shown {
    /// Pictures, or it is too soon to say.
    Fine,
    /// Nothing, and not for the program to answer: its input damaged, or not fed.
    Waits,
    /// Nothing, fed and with its input clean: a failed run, in these words.
    Failed(String),
}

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
            held_every: HELD_SAID_EVERY,
        }
    }

    /// This stage announcing a picture that cannot keep up at most every `every` (tests).
    pub fn with_held_every(mut self, every: Duration) -> Self {
        self.held_every = every;
        self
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

/// The job's note of where its picture runs: `{"pipeline": {"row", "device", "rate"}}`,
/// the device `null` on the CPU.
fn pipeline_note(choice: &Choice, rate: &PictureRate) -> serde_json::Value {
    serde_json::json!({"pipeline": {"row": choice.row, "device": choice.device, "rate": rate_name(rate)}})
}

/// A rate's name on the wire: `full`, `half`, `keys`, `off`.
fn rate_name(rate: &PictureRate) -> &'static str {
    match rate {
        PictureRate::Full => "full",
        PictureRate::Half => "half",
        PictureRate::Keys => "keys",
        PictureRate::Off => "off",
    }
}

/// A rate in words: `full rate`, `half rate`, `key pictures only`.
fn rate_words(rate: &PictureRate) -> &'static str {
    match rate {
        PictureRate::Full => "full rate",
        PictureRate::Half => "half rate",
        PictureRate::Keys => "key pictures only",
        PictureRate::Off => "no picture",
    }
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
    /// A second has passed: the picture's load is measured and followed.
    Tick,
}

/// What the picture's load was measured from at the last tick.
struct Gauge {
    at: Instant,
    /// The picture program's pid and its CPU ticks.
    ticks: Option<(u32, u64)>,
    /// The input's damage so far, and when it last grew.
    damage: u64,
    damaged_at: Option<Instant>,
    /// When the picture was first expected (the service's start).
    expected_since: Instant,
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
    /// The service holds its rate (`picture.rate`).
    held_rate: bool,
    /// Where a fresh placement puts the picture: its first row (the named one, or the trials'
    /// first with room). Anywhere else, or below the full rate, the `picture` note says where
    /// and why.
    home: String,
    /// Why the picture is where it is: the last move's reason.
    why: Option<String>,
    /// What stands in its way there, in words: held, no cheaper row, no input.
    trouble: Trouble,
    /// The `picture` note last written; `None` once removed.
    noted: Option<String>,
    /// Follows the picture's load; `None` without a picture.
    follower: Option<Follower>,
    gauge: Gauge,
    /// The places it left for its load, the newest last: an Up comes back to them.
    load_left: Vec<Choice>,
    /// The place an Up to another row came from, while it is on trial.
    up_from: Option<Choice>,
    /// The trials' finished count it was placed under.
    trials_seen: u64,
    /// How long it has kept real time without a break.
    on_time: Duration,
    /// When it last announced it cannot keep up where it is (an event).
    held_said: Option<Instant>,
    /// What the feed brings the picture's program.
    fed: Fed,
    /// How often on end it could not keep up, with no window on time between.
    solid: u32,
    /// What its program was last seen to lack, other than what the words say.
    lack_seen: Option<Lack>,
    /// When the program run going on now started: every start, a clock step's too (which
    /// `began` does not count as one). A run is asked for its first picture from here.
    run_began: Instant,
    /// [`HELD_SAID_EVERY`].
    held_every: Duration,
    /// The program run whose first picture the follower was told of.
    told_run: Option<u64>,
    /// The `picture_missing` and `reception` notes, as last written.
    missing: bool,
    reception: bool,
}

impl Life {
    /// The life of a picture placed on `choice` at `step` (`held_rate`: the service names
    /// the rate; `named`: the row), with or without a picture to follow.
    #[allow(clippy::too_many_arguments)]
    fn new(
        choice: Choice,
        step: Step,
        named: bool,
        held_rate: bool,
        video: bool,
        trials: Option<Arc<AvTrials>>,
        retry: PictureRetry,
        codec: String,
        outputs: Vec<StreamId>,
        ctx: StageContext,
    ) -> Self {
        let now = Instant::now();
        let follower = (video && step.rate != PictureRate::Off)
            .then(|| Follower::new(&choice.row, step.rate.clone(), held_rate, named));
        Self {
            home: choice.row.clone(),
            trials_seen: trials.as_ref().map_or(0, |t| t.finished_count()),
            choice,
            running: None,
            left: Vec::new(),
            began: now,
            tries: 0,
            restart_at: None,
            waiting: false,
            #[cfg(test)]
            before_check: None,
            trials,
            named,
            retry,
            codec,
            step,
            outputs,
            ctx,
            held_rate,
            why: None,
            trouble: Trouble::default(),
            noted: None,
            follower,
            gauge: Gauge {
                at: now,
                ticks: None,
                damage: 0,
                damaged_at: None,
                expected_since: now,
            },
            load_left: Vec::new(),
            up_from: None,
            on_time: Duration::ZERO,
            held_said: None,
            fed: Fed::new(now),
            solid: 0,
            lack_seen: None,
            run_began: now,
            held_every: HELD_SAID_EVERY,
            told_run: None,
            missing: false,
            reception: false,
        }
    }

    /// The picture's place in words: `vaapi on /dev/dri/renderD129`, `x264 on the CPU`.
    fn place(&self) -> String {
        let device = self.choice.device.as_deref().unwrap_or("the CPU");
        format!("{} on {device}", self.choice.row)
    }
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
                "rate": rate_name(&self.step.rate),
                "state": state,
                "why": why,
            })),
        ));
    }

    fn note_picture(&mut self, words: String) {
        eprintln!("[av_decode] picture: {words}");
        self.ctx.note(serde_json::json!({ "picture": words }));
        self.noted = Some(words);
    }

    /// The `picture` note for where the picture runs now, while it runs: none on its first
    /// row at the full rate; else its row and step, with what it cannot keep or why it is
    /// there (`x264 at half rate (vaapi on /dev/dri/renderD129 kept 0.70 of real time)`).
    /// While it is down, the words of its death stand.
    fn compose(&mut self, service: &Service) {
        if service.picture.is_none() || self.restart_at.is_some() || self.waiting {
            return;
        }
        let (row, rate) = (&self.choice.row, rate_words(&self.step.rate));
        let text = match (self.trouble.words(), &self.why) {
            (Some(t), _) => Some(format!("{row} at {rate}, {t}")),
            _ if *row == self.home && self.step.rate == PictureRate::Full => None,
            (None, Some(w)) => Some(format!("{row} at {rate} ({w})")),
            (None, None) => Some(format!("{row} at {rate}")),
        };
        if text != self.noted {
            if let Some(t) = &text {
                eprintln!("[av_decode] picture: {t}");
            }
            self.ctx.note(serde_json::json!({ "picture": text }));
            self.noted = text;
        }
    }

    /// The picture's program has started on `choice`.
    fn started(&mut self, service: &Service) {
        self.running = self.trials.as_ref().map(|t| t.started(&self.choice));
        self.began = Instant::now();
        self.new_run();
        self.restart_at = None;
        self.waiting = false;
        self.ctx.note(pipeline_note(&self.choice, &self.step.rate));
        self.event(service, "started", None);
        if let Some(f) = self.follower.as_mut() {
            f.restarted(Instant::now());
        }
        self.compose(service);
    }

    /// A new run of the picture's program starts now: it is asked for its first picture, and
    /// judged on what it is fed, from here.
    fn new_run(&mut self) {
        self.run_began = Instant::now();
        self.fed.restart(self.run_began);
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
        self.new_run();
        self.ctx.note(pipeline_note(&self.choice, &self.step.rate));
        self.event(service, "started", None);
        if let Some(f) = self.follower.as_mut() {
            f.restarted(Instant::now());
        }
        self.compose(service);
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
        // The words of a run's trouble end with the run.
        self.trouble.clear();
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
        // A row whose arguments cannot be made is passed over for the one after it.
        let moved = loop {
            let next = self.trials.as_ref().map_or_else(Choice::jpeg, |t| {
                t.next_after(&service.av, &self.codec, &self.left)
            });
            if self.left.contains(&next) {
                break None;
            }
            match picture_run(&service.av, &next, &self.codec, &self.step, &self.outputs) {
                Ok(run) => break Some((next, run)),
                Err(e) => {
                    eprintln!("[av_decode] picture: {} passed over: {e}", next.row);
                    self.left.push(next);
                }
            }
        };
        let Some((next, run)) = moved else {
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
        self.why = Some(format!("{row} on {place} {why}"));
        self.trouble.clear();
        if let Some(f) = self.follower.as_mut() {
            f.placed(Instant::now(), &next.row);
        }
        self.load_left.clear();
        self.up_from = None;
        service.picture = Some(run);
        self.choice = next;
        self.tries = 0;
        self.restart_at = Some(Instant::now());
    }

    /// Notes `picture_missing` (no picture published for [`MISSING_AFTER`] while one is to be)
    /// and `reception` (`damaged`: the input showed damage within [`RECEPTION_HOLD`]) when
    /// either changes.
    fn note_flags(&mut self, missing: bool, damaged: bool) {
        if missing != self.missing {
            self.missing = missing;
            self.ctx
                .note(serde_json::json!({"picture_missing": missing.then_some(true)}));
        }
        if damaged != self.reception {
            self.reception = damaged;
            self.ctx
                .note(serde_json::json!({"reception": damaged.then_some("damaged")}));
        }
    }

    /// Stops the picture's program and starts it again at once on what `service.picture`
    /// says now (the Restart wake starts it, through [`Life::may_start`]): the sound is not
    /// touched, and the feed goes on.
    async fn restart_now(&mut self, programs: &mut Programs) {
        programs.drop_picture().await;
        drop(self.running.take());
        self.tries = 0;
        self.restart_at = Some(Instant::now());
    }

    /// The picture to `to` with `run` at `step`, for `why` (published as `state`).
    async fn relocate(
        &mut self,
        service: &mut Service,
        programs: &mut Programs,
        (to, run, step): (Choice, PictureRun, Step),
        why: String,
        state: &str,
    ) {
        drop(self.running.take());
        self.choice = to;
        self.step = step;
        service.picture = Some(run);
        self.event(service, state, Some(&why));
        self.why = Some(why);
        self.trouble.clear();
        self.restart_now(programs).await;
    }

    /// Measures the last second and follows the picture's load (see the module): `damage`
    /// is the input's damage so far.
    async fn tick(&mut self, service: &mut Service, programs: &mut Programs, damage: u64) {
        let now = Instant::now();
        let wall = now
            .saturating_duration_since(self.gauge.at)
            .as_secs_f64()
            .max(1e-3);
        let (_, last_out) = service.meter.read();
        let ratio = service.meter.ratio(now, WINDOW);
        self.gauge.at = now;
        let pid = programs.picture_pid();
        let ticks = pid.and_then(proc::tree_cpu_ticks);
        let load = match (self.gauge.ticks, pid.zip(ticks)) {
            (Some((p0, t0)), Some((p, t))) if p0 == p && t >= t0 => {
                (t - t0) as f64 / proc::USER_HZ as f64 / wall
            }
            _ => 0.0,
        };
        self.gauge.ticks = pid.zip(ticks);
        if damage != self.gauge.damage {
            self.gauge.damage = damage;
            self.gauge.damaged_at = Some(now);
        }
        let damaged = self
            .gauge
            .damaged_at
            .is_some_and(|t| now.saturating_duration_since(t) < RECEPTION_HOLD);
        let since = last_out.map_or(self.gauge.expected_since, |t| {
            t.max(self.gauge.expected_since)
        });
        let missing =
            self.follower.is_some() && now.saturating_duration_since(since) >= MISSING_AFTER;
        self.note_flags(missing, damaged);
        self.better(service, programs).await;
        let running = programs.has_picture() && self.restart_at.is_none() && !self.waiting;
        // A program that runs, is fed and shows nothing is a failed run, as one that exits
        // is. One that is not fed is not judged, and the words say what does not come.
        let mut starved = false;
        if running {
            self.fed.second(now);
            match self.shows_nothing(service, now, damaged) {
                Shown::Failed(words) => {
                    programs.drop_picture().await;
                    let lines = [words.clone()];
                    self.died(service, &words, &lines);
                    self.compose(service);
                    return;
                }
                Shown::Waits => starved = true,
                Shown::Fine => {}
            }
            self.unfed(now);
            starved |= self.fed.unfed_within(now, FED_HOLD);
        }
        let place = self.place();
        let Some(f) = self.follower.as_mut() else {
            return;
        };
        // A new run is judged a window after its own first picture (SETTLE at most): a slow
        // start is never judged on an empty window.
        if let Some((run, at)) = service.meter.first()
            && self.told_run != Some(run)
        {
            self.told_run = Some(run);
            f.first_picture(at, WINDOW);
        }
        // Which seconds are judged (R18): not while the picture is down, and not while the
        // input showed damage within RECEPTION_HOLD (this second or the three before it):
        // pictures then go missing, and the key gate holds after the gap, however fast the
        // host is. A gate that holds with the input clean (late pieces let go under load)
        // is load, and its seconds are judged. Nor a window with too little in it to tell.
        // Nor while its program was not fed the picture's packets, within FED_HOLD.
        let Some(ratio) = ratio.filter(|_| running && !damaged && !starved) else {
            if starved {
                // What it fell behind by just before was the feed's doing too (the feed is
                // known to have stopped only UNFED_AFTER on).
                f.starved(now);
            } else {
                f.unjudged(now);
            }
            self.compose(service);
            return;
        };
        let kept = format!("{place} kept {ratio:.2} of real time");
        let mut mv = f.observe(now, ratio, load);
        self.keeping(now, ratio);
        if let Move::Step(rate) = &mv {
            let mut step = self.step.clone();
            step.rate = rate.clone();
            match picture_run(&service.av, &self.choice, &self.codec, &step, &self.outputs) {
                Ok(run) => {
                    if let Some(f) = self.follower.as_mut() {
                        f.moved(now, false, true);
                    }
                    let to = (self.choice.clone(), run, step);
                    self.relocate(service, programs, to, kept, "stepped").await;
                    self.compose(service);
                    return;
                }
                // A step whose arguments cannot be made: on to the row move instead.
                Err(e) => {
                    eprintln!("[av_decode] picture: no step down: {e}");
                    if let Some(f) = self.follower.as_mut() {
                        mv = f.step_failed();
                    }
                }
            }
        }
        match mv {
            Move::Stay | Move::Step(_) => {}
            Move::Held => self.cannot_keep(service, now, &kept, ratio),
            Move::Row { .. } => self.cheaper(service, programs, now, kept).await,
            Move::Up { row, rate } => self.upward(service, programs, now, row, rate).await,
            Move::Back { row, rate } => {
                let why = format!("{kept} when it tried upward");
                self.back(service, programs, now, row, rate, why).await;
            }
        }
        self.compose(service);
    }

    /// A judged second of `ratio` at `now`. The words of a picture that cannot keep up are
    /// true of it: once it has kept real time for the window they say it fell behind at
    /// times in the last minute ([`HELD_SAID_EVERY`]), with the least it kept then, and
    /// they clear when it has not fallen behind for that long.
    fn keeping(&mut self, now: Instant, ratio: f64) {
        if ratio >= REAL_TIME {
            self.on_time += TICK;
        } else {
            self.on_time = Duration::ZERO;
        }
        let worst = self.trouble.worst(now, self.held_every);
        if self.on_time >= WINDOW {
            self.solid = 0;
        }
        let Some(Kind::Behind { floor, recovered }) = self.trouble.kind() else {
            return;
        };
        if self.on_time < WINDOW {
            return;
        }
        match worst {
            None => self.trouble.clear(),
            Some(worst) if !recovered => {
                let lead = if floor { "no cheaper row" } else { "held" };
                let kind = Kind::Behind {
                    floor,
                    recovered: true,
                };
                let words = format!(
                    "{lead}; fell behind at times in the last minute ({worst:.2} of real time \
                     at worst)"
                );
                self.trouble.set_kept(now, kind, words, worst);
            }
            Some(_) => {}
        }
    }

    /// The picture cannot keep up where it is, held or with no cheaper row. Its words are
    /// always there while that lasts. They are written when it begins, and again every
    /// [`HELD_SAID_EVERY`] as the words then true (dropping pictures now, with the ratio;
    /// or, from [`Life::keeping`], fell behind at times). Between those they are written
    /// again only to stay true: at once when a picture said to have fallen behind at times
    /// falls solidly behind (twice on end with no window on time between), and, at most
    /// every [`FIGURE_EVERY`], when it keeps less than the share they name by more than
    /// [`FIGURE_SLACK`]. It is announced (an event) when it begins, and again at most every
    /// [`HELD_SAID_EVERY`] while it lasts or flaps.
    fn cannot_keep(&mut self, service: &Service, now: Instant, kept: &str, ratio: f64) {
        let floor = !self.named && self.follower.as_ref().is_some_and(Follower::at_floor);
        let words = if floor {
            format!("no cheaper row, dropping pictures ({kept})")
        } else {
            format!("held, dropping pictures ({ratio:.2} of real time)")
        };
        let every = self.held_every;
        self.trouble.fell_behind(now, ratio);
        self.solid += 1;
        let age = self
            .trouble
            .written()
            .map(|t| now.saturating_duration_since(t));
        let stands = match self.trouble.kind() {
            Some(Kind::Behind {
                floor: f,
                recovered,
            }) if f == floor => {
                let fresh = age.is_some_and(|a| a < every);
                let solid = recovered && self.solid >= 2;
                let flatters = self
                    .trouble
                    .figure()
                    .is_some_and(|shown| ratio < shown - FIGURE_SLACK)
                    && age.is_some_and(|a| a >= FIGURE_EVERY);
                fresh && !solid && !flatters
            }
            _ => false,
        };
        if !stands {
            let kind = Kind::Behind {
                floor,
                recovered: false,
            };
            self.trouble.set_kept(now, kind, words.clone(), ratio);
        }
        if self
            .held_said
            .is_none_or(|t| now.saturating_duration_since(t) >= every)
        {
            self.event(service, "held", Some(&words));
            self.held_said = Some(now);
        }
    }

    /// What the running program has shown. One that has published nothing
    /// [`NO_PICTURE_AFTER`] after its run started (`run_began`: its own start, whichever
    /// start that was) has failed, when it was fed the picture's packets in [`FED_MIN`] of
    /// the last seconds and its input was clean. With the input damaged it waits for a key
    /// picture, and says so; not fed, it waits for the feed ([`Life::unfed`] says so).
    fn shows_nothing(&mut self, service: &Service, now: Instant, damaged: bool) -> Shown {
        let run = service.runs.load(Ordering::Relaxed);
        let published = service.meter.first().is_some_and(|(r, _)| r == run);
        let waits = !published
            && now.saturating_duration_since(self.run_began) >= NO_PICTURE_AFTER
            && damaged;
        // The words for a key picture stand only while it waits for one.
        if waits && self.trouble.kind() != Some(Kind::Key) {
            let words = "waiting for a key picture (reception damaged)".into();
            self.trouble.set(now, Kind::Key, words);
        } else if !waits && self.trouble.kind() == Some(Kind::Key) {
            self.trouble.clear();
        }
        if published || now.saturating_duration_since(self.run_began) < NO_PICTURE_AFTER {
            return Shown::Fine;
        }
        if waits || self.fed.fed_seconds() < FED_MIN {
            return Shown::Waits;
        }
        Shown::Failed(format!(
            "no picture in {} s (the program ran and was fed, its input clean)",
            NO_PICTURE_AFTER.as_secs()
        ))
    }

    /// Says when the picture's program is not fed: none of the picture's clear packets for
    /// [`QUIET_AFTER`], with what it lacks ([`Fed::lack`]): `the picture is scrambled`,
    /// `the service is sending no picture` (the rest of it comes), `no input from the
    /// multiplex`. Words already said change only when it lacks something else at two
    /// seconds on end (the first packets of a feed that comes back are not a service
    /// without a picture). The words go when it is fed again.
    fn unfed(&mut self, now: Instant) {
        let said = self.trouble.kind();
        let mine = matches!(
            said,
            Some(Kind::NoInput | Kind::NoPicture | Kind::Scrambled)
        );
        let Some(lack) = self.fed.lack(now) else {
            self.lack_seen = None;
            if mine {
                self.trouble.clear();
            }
            return;
        };
        if self.fed.quiet_for(now) < QUIET_AFTER {
            return;
        }
        let (kind, words) = match lack {
            Lack::Scrambled => (Kind::Scrambled, "the picture is scrambled"),
            Lack::NoPicture => (Kind::NoPicture, "the service is sending no picture"),
            Lack::NoInput => (Kind::NoInput, "no input from the multiplex"),
        };
        if said == Some(kind) {
            self.lack_seen = None;
        } else if mine && self.lack_seen != Some(lack) {
            self.lack_seen = Some(lack);
        } else {
            self.lack_seen = None;
            self.trouble.set(now, kind, words.into());
        }
    }

    /// Behind at its lowest step: to the first row in the order the trials measured cheaper
    /// (a row whose arguments cannot be made is passed over); none, and it stays, saying so.
    async fn cheaper(
        &mut self,
        service: &mut Service,
        programs: &mut Programs,
        now: Instant,
        kept: String,
    ) {
        let mut except = vec![self.choice.clone()];
        let mut step = self.step.clone();
        if !self.held_rate {
            step.rate = PictureRate::Full;
        }
        let found = loop {
            let Some(next) = self
                .trials
                .as_ref()
                .and_then(|t| t.cheaper(&service.av, &self.codec, &self.choice.row, &except))
            else {
                break None;
            };
            match picture_run(&service.av, &next, &self.codec, &step, &self.outputs) {
                Ok(run) => break Some((next, run)),
                Err(e) => {
                    eprintln!("[av_decode] picture: {} passed over: {e}", next.row);
                    except.push(next);
                }
            }
        };
        let Some(f) = self.follower.as_mut() else {
            return;
        };
        let Some((next, run)) = found else {
            f.moved(now, false, false);
            let ratio = service.meter.ratio(now, WINDOW).unwrap_or(0.0);
            self.cannot_keep(service, now, &kept, ratio);
            return;
        };
        f.now_on(&next.row);
        f.moved(now, false, true);
        // A device row it leaves is full at the services on it when another started there
        // shortly before (the count is of the others: this one's guard goes first).
        let from = self.choice.clone();
        let mine = self.running.take().map(|r| r.at());
        if let (Some(t), Some(device), Some(mine)) =
            (self.trials.as_ref(), from.device.as_deref(), mine)
            && t.another_started_on(device, mine)
        {
            t.filled(&from);
        }
        self.load_left.push(from);
        // The step it left, when the new row starts at another.
        let why = if step.rate == self.step.rate {
            kept
        } else {
            format!("{kept} at {}", rate_words(&self.step.rate))
        };
        self.relocate(service, programs, (next, run, step), why, "moved")
            .await;
    }

    /// On time with room for a minute: back to the place before its last move down (`row`,
    /// when another), at `rate`; never onto a device lost meanwhile.
    async fn upward(
        &mut self,
        service: &mut Service,
        programs: &mut Programs,
        now: Instant,
        row: Option<String>,
        rate: PictureRate,
    ) {
        let to = match &row {
            Some(_) => self.load_left.last().cloned(),
            None => Some(self.choice.clone()),
        };
        let lost = to
            .as_ref()
            .and_then(|c| c.device.as_deref())
            .is_some_and(|d| self.trials.as_ref().is_some_and(|t| t.is_lost(d).is_some()));
        let mut step = self.step.clone();
        step.rate = rate;
        let run = to
            .as_ref()
            .filter(|_| !lost)
            .and_then(|c| picture_run(&service.av, c, &self.codec, &step, &self.outputs).ok());
        let (Some(to), Some(run)) = (to, run) else {
            if let Some(f) = self.follower.as_mut() {
                f.moved(now, true, false);
            }
            return;
        };
        if let Some(f) = self.follower.as_mut() {
            f.moved(now, true, true);
        }
        let other = row.is_some();
        if other {
            self.load_left.pop();
            self.up_from = Some(self.choice.clone());
        }
        let home = to.row == self.home && step.rate == PictureRate::Full;
        // It is where it is for the reason it moved down: the Up changes no reason.
        let why = self.why.clone();
        let state = if other { "moved" } else { "stepped" };
        let tried = "tried upward after a minute with room".to_string();
        self.relocate(service, programs, (to, run, step), tried, state)
            .await;
        self.why = if home { None } else { why };
    }

    /// An Up that fell behind on its trial, undone: back to `row` (when another) at `rate`.
    async fn back(
        &mut self,
        service: &mut Service,
        programs: &mut Programs,
        now: Instant,
        row: Option<String>,
        rate: PictureRate,
        why: String,
    ) {
        let to = match row {
            Some(_) => self.up_from.take(),
            None => Some(self.choice.clone()),
        };
        let mut step = self.step.clone();
        step.rate = rate;
        let run = to
            .as_ref()
            .and_then(|c| picture_run(&service.av, c, &self.codec, &step, &self.outputs).ok());
        let Some(f) = self.follower.as_mut() else {
            return;
        };
        let (Some(to), Some(run)) = (to, run) else {
            f.moved(now, false, false);
            return;
        };
        f.moved(now, false, true);
        let state = if to.row == self.choice.row {
            "stepped"
        } else {
            "moved"
        };
        if state == "moved" {
            self.load_left.push(self.choice.clone());
        }
        self.relocate(service, programs, (to, run, step), why, state)
            .await;
    }

    /// The trials finished (at start, or after a reload) since the picture was placed: one
    /// placed while they ran (`jpeg`), unnamed, at the full rate and not moved down, moves
    /// once to the first row they measured cheaper than its own.
    async fn better(&mut self, service: &mut Service, programs: &mut Programs) {
        let Some(t) = self.trials.clone() else {
            return;
        };
        let finished = t.finished_count();
        if finished == self.trials_seen {
            return;
        }
        self.trials_seen = finished;
        let full = self
            .follower
            .as_ref()
            .is_some_and(|f| *f.rate() == PictureRate::Full && !f.moved_down() && !f.at_floor());
        if self.named
            || !full
            || service.picture.is_none()
            || self.restart_at.is_some()
            || self.waiting
        {
            return;
        }
        let from = self.choice.clone();
        let Some(next) = t.cheaper(
            &service.av,
            &self.codec,
            &from.row,
            std::slice::from_ref(&from),
        ) else {
            return;
        };
        let Ok(run) = picture_run(&service.av, &next, &self.codec, &self.step, &self.outputs)
        else {
            return;
        };
        let why = format!("the trials measured {} cheaper than {}", next.row, from.row);
        self.home = next.row.clone();
        if let Some(f) = self.follower.as_mut() {
            f.placed(Instant::now(), &next.row);
        }
        let step = self.step.clone();
        self.relocate(service, programs, (next, run, step), why, "moved")
            .await;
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
        // What the service's first sound waited for, once, as soon as it is known.
        if let Some(words) = proc::lock(&pacer).take_start_words() {
            ctx.note(serde_json::json!({"sound_start": words}));
        }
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
        // Which run of the job this is, first of all: a failure of this run (even one before
        // any program starts) is told from an earlier one's by it.
        ctx.note(serde_json::json!({"service": {
            "id": p.service, "name": p.name, "started_ns": pace::wall_ns(),
        }}));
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
        let held_rate = p.picture.as_ref().and_then(|s| s.rate.clone());
        let step = Step {
            width: p.picture.as_ref().map_or(640, |s| s.width),
            rate: held_rate.clone().unwrap_or(PictureRate::Full),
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
            Pacer::with_sound(SOUND_HOLD, PICTURE_HOLD)
        } else {
            Pacer::new(PICTURE_HOLD)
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
            meter: Arc::<Meter>::default(),
            runs: AtomicU64::new(0),
        };
        ctx.note(serde_json::json!({"content": "broadcast"}));
        let mut life = Life::new(
            choice,
            step,
            named.is_some(),
            held_rate.is_some(),
            p.video,
            trials.clone(),
            self.retry.clone(),
            codec,
            outputs,
            ctx.clone(),
        );
        life.held_every = self.held_every;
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
        let mut damage = Damage::default();
        // Whether any input has come yet.
        let mut fed = false;
        let mut ticker = tokio::time::interval_at(Instant::now() + TICK, TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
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
                _ = ticker.tick(), if p.video => Wake::Tick,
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
                Wake::Tick => {
                    life.tick(&mut service, &mut programs, damage.count).await;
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
                    damage.broken();
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break Ok(()),
            };
            // The first input's mark says only that the stream starts there (the service's
            // filter marks its first frame): nothing came before it for the pacer to jump
            // from, and a sound already begun (a program that writes before it reads) is
            // not re-set by it.
            if gap {
                if fed {
                    proc::lock(&pacer).jump();
                }
                damage.broken();
            }
            fed = true;
            damage.scan(&data);
            let mut rest = data;
            let mut closed = false;
            while let Some(i) = watch.back_step(&rest) {
                // The clock stepped back: the packets before the step go to these programs,
                // which then release what they have and end; new ones take the rest from the
                // step, and what came in while they started.
                let (before, after) = rest.split_at(i * PACKET);
                if !before.is_empty() {
                    life.fed.offered(Instant::now(), before);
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
                    damage.broken();
                }
                damage.scan(&held.data);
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
                life.fed.offered(Instant::now(), &rest);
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
        if let Some(words) = proc::lock(&pacer).take_start_words() {
            ctx.note(serde_json::json!({"sound_start": words}));
        }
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
        let mut life = Life::new(
            x264,
            step,
            false,
            false,
            true,
            None,
            retry.clone(),
            "h264".into(),
            outputs,
            StageContext::new(zeta_core::types::SourceId("t".into())),
        );
        life.began = Instant::now()
            .checked_sub(retry.recovered_after + Duration::from_secs(10))
            .unwrap();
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

    #[tokio::test]
    async fn a_move_passes_over_a_row_whose_arguments_cannot_be_made() {
        // `odd` is next in the order, but it has no input for the service's codec.
        let mut av = av_file::builtin().clone();
        let mut odd = av.row("x264").unwrap().clone();
        odd.name = "odd".into();
        odd.input = [("mpeg2video".to_string(), vec!["$skip".to_string()])]
            .into_iter()
            .collect();
        av.pipelines.push(odd);
        let av = Arc::new(av);
        let policy = crate::av_trial::AvPolicy {
            no_trial: true,
            prefer: vec!["x264".into(), "odd".into()],
            ..Default::default()
        };
        let trials = AvTrials::with_devices(av.clone(), policy, None, Arc::new(NoDevices));
        let (mut service, mut life) = long_run();
        service.av = av;
        life.trials = Some(trials);
        life.move_on(&mut service, "it died", "exited after three restarts", true);
        assert_eq!(life.choice, Choice::jpeg(), "{:?}", life.left);
        assert!(service.picture.is_some(), "given up instead of moved on");
        assert!(life.restart_at.is_some());
    }

    #[tokio::test]
    async fn every_restart_of_the_picture_settles_the_follower_again() {
        // The death path's restart (`started`) and a clock step's (`clock_restarted`) both
        // settle the follower again: a new run is not judged on the old one's window.
        let (service, mut life) = long_run();
        let t0 = Instant::now();
        let f = life.follower.as_mut().unwrap();
        f.first_picture(t0, Duration::ZERO);
        assert!(!f.settling_at(t0 + Duration::from_secs(1)));
        life.started(&service);
        assert!(life.follower.as_ref().unwrap().settling_at(Instant::now()));
        let f = life.follower.as_mut().unwrap();
        f.first_picture(Instant::now(), Duration::ZERO);
        assert!(!f.settling_at(Instant::now() + Duration::from_millis(1)));
        life.clock_restarted(&service, false);
        assert!(life.follower.as_ref().unwrap().settling_at(Instant::now()));
        life.clock_restarted(&service, true);
        assert!(life.follower.as_ref().unwrap().settling_at(Instant::now()));
    }

    #[tokio::test]
    async fn a_held_picture_that_flaps_about_real_time_keeps_true_words_and_speaks_once_a_minute() {
        let (service, mut life) = named_on_card(None);
        // On its own row at the full rate: only the held words are ever said.
        life.home = "vaapi".into();
        let said = Arc::new(Mutex::new(Vec::new()));
        let noted = said.clone();
        life.ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
        let mut events = service.bus.subscribe(life.outputs.last().unwrap()).unwrap();
        let t0 = Instant::now();
        let mut held_from = None;
        const DROPPING: &str = "vaapi at full rate, held, dropping pictures (0.";
        const AT_TIMES: &str =
            "vaapi at full rate, held; fell behind at times in the last minute (0.";
        // Three minutes: behind three seconds, on time five (past the window), by turns, the
        // ratio in the window a different figure each time.
        for s in 0..180u32 {
            let now = t0 + Duration::from_secs(s.into());
            let behind = s % 8 < 3;
            let ratio = if behind {
                0.5 + f64::from(s % 40) / 100.0
            } else {
                1.0
            };
            life.keeping(now, ratio);
            if s % 8 == 2 {
                // The follower's Held, after BEHIND.
                life.cannot_keep(&service, now, &format!("vaapi kept {ratio:.2}"), ratio);
                held_from.get_or_insert(s);
            }
            life.compose(&service);
            if held_from.is_none() {
                continue;
            }
            // From the first Held on the words are never withheld, behind or not.
            let words = life.noted.as_deref().unwrap_or_default();
            assert!(
                words.starts_with(DROPPING) || words.starts_with(AT_TIMES),
                "at {s} s: {words:?}"
            );
            // And once it has kept real time for the window they do not say it is dropping
            // pictures: it fell behind at times.
            if s % 8 >= 6 {
                assert!(words.starts_with(AT_TIMES), "on time at {s} s: {words:?}");
                assert!(words.ends_with(" of real time at worst)"), "{words:?}");
            }
            // The first time it fell behind (0.52), told as it was, then as the worst.
            if s == 2 {
                assert_eq!(
                    words,
                    "vaapi at full rate, held, dropping pictures (0.52 of real time)"
                );
            }
            if s == 6 {
                assert_eq!(
                    words,
                    "vaapi at full rate, held; fell behind at times in the last minute (0.52 of \
                     real time at worst)"
                );
            }
        }
        let mut held = 0;
        while let Ok(f) = events.try_recv() {
            if let Payload::Event(e) = f.payload
                && e["state"] == "held"
            {
                held += 1;
            }
        }
        let written: Vec<String> = said
            .lock()
            .unwrap()
            .iter()
            .filter_map(|n| {
                n.get("picture")
                    .map(|p| p.as_str().unwrap_or_default().to_string())
            })
            .collect();
        // An event when it begins, then at most one a minute: three in three minutes.
        assert_eq!(held, 3, "one event a minute at most over three minutes");
        // The note: at most three writes a minute (dropping pictures now, fell behind at
        // times, cleared). Here two a minute: each wording once.
        assert!(
            written.len() <= 9,
            "at most three note writes a minute: {written:#?}"
        );
        assert_eq!(written.len(), 6, "{written:#?}");
        for (k, words) in written.iter().enumerate() {
            let lead = if k % 2 == 0 { DROPPING } else { AT_TIMES };
            assert!(words.starts_with(lead), "{written:#?}");
        }
        // And they clear once it has not fallen behind for a minute.
        let later = t0 + Duration::from_secs(250);
        for k in 0..5 {
            life.keeping(later + Duration::from_secs(k), 1.0);
        }
        life.compose(&service);
        assert_eq!(life.noted, None);
    }

    /// One second of what the picture's program was offered, ending at `now`.
    fn second(life: &mut Life, now: Instant, picture: bool, sound: bool) {
        if picture {
            life.fed.offered(now, &meter::test_packet(256, Some(0xe0)));
        }
        if sound {
            life.fed.offered(now, &meter::test_packet(257, Some(0xc0)));
        }
        life.fed.second(now);
    }

    const KEPT: &str = "x264 on the CPU kept 0.60 of real time";

    #[tokio::test]
    async fn a_move_a_step_or_a_death_takes_the_words_of_trouble_with_it() {
        let (mut service, mut life) = long_run();
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let dropping = |life: &Life| {
            life.trouble
                .words()
                .is_some_and(|w| w.contains("dropping pictures"))
        };
        life.cannot_keep(&service, at(0), KEPT, 0.6);
        assert!(dropping(&life));
        // A step (or a move for its load): the words are of the place it left.
        let step = Step {
            width: 640,
            rate: PictureRate::Half,
        };
        let run = picture_run(&service.av, &life.choice, "h264", &step, &life.outputs).unwrap();
        let to = (life.choice.clone(), run, step);
        let mut programs = Programs::default();
        life.relocate(&mut service, &mut programs, to, KEPT.into(), "stepped")
            .await;
        assert_eq!((life.trouble.kind(), life.trouble.words()), (None, None));
        // The same trouble again within the minute is said again, never withheld.
        life.cannot_keep(&service, at(10), KEPT, 0.6);
        assert!(dropping(&life));
        // The program dies: its restart starts with no words of the old run.
        life.died(&mut service, "the program died", &[]);
        assert_eq!((life.trouble.kind(), life.trouble.words()), (None, None));
        life.started(&service);
        assert!(
            !life
                .noted
                .as_deref()
                .unwrap_or_default()
                .contains("dropping")
        );
        life.cannot_keep(&service, at(20), KEPT, 0.6);
        assert!(dropping(&life));
        // And a move after its deaths.
        life.move_on(&mut service, "it died", "exited after three restarts", true);
        assert_eq!((life.trouble.kind(), life.trouble.words()), (None, None));
        assert_eq!(life.trouble.worst(at(21), Duration::from_secs(60)), None);
        life.cannot_keep(&service, at(30), KEPT, 0.6);
        assert!(dropping(&life));
    }

    #[tokio::test]
    async fn the_words_for_a_key_picture_go_when_the_input_is_clean_again() {
        let (mut service, mut life) = long_run();
        service.runs.store(1, Ordering::Relaxed);
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        life.run_began = t0;
        for s in 1..=16 {
            second(&mut life, at(s), true, true);
        }
        // Nothing shown in 15 s, the input damaged: it waits for a key picture.
        assert_eq!(life.shows_nothing(&service, at(16), true), Shown::Waits);
        life.compose(&service);
        assert_eq!(
            life.noted.as_deref(),
            Some("x264 at full rate, waiting for a key picture (reception damaged)")
        );
        // The input clean again: the death path acts, and no words of a key picture are left
        // for the next run.
        let shown = life.shows_nothing(&service, at(17), false);
        assert_eq!(
            shown,
            Shown::Failed(
                "no picture in 15 s (the program ran and was fed, its input clean)".into()
            )
        );
        assert_eq!(life.trouble.kind(), None);
        life.died(&mut service, "no picture in 15 s", &[]);
        life.started(&service);
        assert!(
            !life
                .noted
                .as_deref()
                .unwrap_or_default()
                .contains("key picture")
        );
        // Waiting again, and its first picture comes instead: the words go too.
        life.run_began = t0;
        for s in 1..=16 {
            second(&mut life, at(s), true, true);
        }
        assert_eq!(life.shows_nothing(&service, at(16), true), Shown::Waits);
        assert_eq!(life.trouble.kind(), Some(Kind::Key));
        let run = service.runs.load(Ordering::Relaxed);
        service.meter.published(run, 0, 0, 40_000_000);
        assert_eq!(life.shows_nothing(&service, at(17), true), Shown::Fine);
        assert_eq!(life.trouble.kind(), None);
    }

    #[tokio::test]
    async fn a_program_that_is_not_fed_is_not_blamed_and_the_words_say_what_does_not_come() {
        let (service, mut life) = long_run();
        service.runs.store(1, Ordering::Relaxed);
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        life.run_began = t0;
        let tick = |life: &mut Life, s: u64, picture: bool, sound: bool| {
            second(life, at(s), picture, sound);
            let shown = life.shows_nothing(&service, at(s), false);
            life.unfed(at(s));
            life.compose(&service);
            shown
        };
        // Fed for five seconds, then the feed stops for twenty: never blamed, and from the
        // third second without input the words say so.
        for s in 1..=5 {
            assert_eq!(tick(&mut life, s, true, true), Shown::Fine);
            assert_eq!(life.noted, None);
        }
        for s in 6..=25 {
            let shown = tick(&mut life, s, false, false);
            assert_eq!(shown, if s < 15 { Shown::Fine } else { Shown::Waits });
            let words = (s >= 8).then_some("x264 at full rate, no input from the multiplex");
            assert_eq!(life.noted.as_deref(), words, "at {s} s");
        }
        // The sound comes again, the picture's packets do not: said from the second second
        // of it (one second of other packets may be the first of a feed that comes back).
        for s in 26..=30 {
            assert_eq!(tick(&mut life, s, false, true), Shown::Waits);
            let words = if s == 26 {
                "x264 at full rate, no input from the multiplex"
            } else {
                "x264 at full rate, the service is sending no picture"
            };
            assert_eq!(life.noted.as_deref(), Some(words), "at {s} s");
        }
        // Then the picture's packets come scrambled.
        for s in 31..=35 {
            let mut scrambled = meter::test_packet(256, None);
            scrambled[3] |= 0x80;
            life.fed.offered(at(s), &scrambled);
            assert_eq!(tick(&mut life, s, false, true), Shown::Waits);
            let words = if s == 31 {
                "x264 at full rate, the service is sending no picture"
            } else {
                "x264 at full rate, the picture is scrambled"
            };
            assert_eq!(life.noted.as_deref(), Some(words), "at {s} s");
        }
        // The picture's packets again: the words go at once, and a program that still shows
        // nothing is blamed only once it was fed in 12 of the last 15 seconds.
        for s in 36..=47 {
            let shown = tick(&mut life, s, true, true);
            assert_eq!(life.noted, None, "at {s} s");
            if s < 47 {
                assert_eq!(shown, Shown::Waits, "at {s} s");
            } else {
                assert!(matches!(shown, Shown::Failed(_)), "{shown:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_words_of_a_picture_behind_keep_up_with_a_second_fall() {
        let (service, mut life) = named_on_card(None);
        life.home = "vaapi".into();
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let said = Arc::new(Mutex::new(Vec::new()));
        let noted = said.clone();
        life.ctx.note = Some(Arc::new(move |v| noted.lock().unwrap().push(v)));
        let second = |life: &mut Life, s: u64, ratio: f64, held: bool| {
            life.keeping(at(s), ratio);
            if held {
                life.cannot_keep(&service, at(s), "vaapi kept", ratio);
            }
            life.compose(&service);
            life.noted.clone().unwrap_or_default()
        };
        // Behind once, then on time for the window: it fell behind at times.
        assert_eq!(
            second(&mut life, 0, 0.52, true),
            "vaapi at full rate, held, dropping pictures (0.52 of real time)"
        );
        for s in 1..=4 {
            second(&mut life, s, 1.0, false);
        }
        let at_times = "vaapi at full rate, held; fell behind at times in the last minute \
                        (0.52 of real time at worst)";
        assert_eq!(life.noted.as_deref(), Some(at_times));
        // It falls behind again: once is a flap, and the words stand.
        assert_eq!(second(&mut life, 8, 0.50, true), at_times);
        // Twice on end with no window on time between is a solid fall: said at once.
        assert_eq!(
            second(&mut life, 9, 0.48, true),
            "vaapi at full rate, held, dropping pictures (0.48 of real time)"
        );
        // It goes on behind, a little worse: the words stand (0.1 is the slack).
        for s in 10..=25 {
            assert!(second(&mut life, s, 0.40, true).ends_with("(0.48 of real time)"));
        }
        // Much worse than the share they name: written again, but not within 10 s of them.
        for s in 26..=28 {
            assert!(second(&mut life, s, 0.30, true).ends_with("(0.30 of real time)"));
        }
        for s in 29..=35 {
            assert!(second(&mut life, s, 0.10, true).ends_with("(0.30 of real time)"));
        }
        assert!(second(&mut life, 36, 0.10, true).ends_with("(0.10 of real time)"));
        // Better again is no reason to write: the refresh a minute on tells it.
        for s in 37..=60 {
            assert!(second(&mut life, s, 0.60, true).ends_with("(0.10 of real time)"));
        }
        let written = said
            .lock()
            .unwrap()
            .iter()
            .filter(|n| n.get("picture").is_some())
            .count();
        assert_eq!(written, 5, "{:#?}", said.lock().unwrap());
    }

    #[tokio::test]
    async fn every_run_is_asked_for_its_first_picture_from_its_own_start() {
        // A clock step's restart is the same run going on for the row's tries (`began`), and
        // a new program all the same: it has its own 15 s to show a picture.
        let (service, mut life) = long_run();
        service.runs.store(2, Ordering::Relaxed);
        life.run_began = life.began;
        for s in 1..=15 {
            second(
                &mut life,
                Instant::now() + Duration::from_secs(s),
                true,
                true,
            );
        }
        let began = life.began;
        life.clock_restarted(&service, false);
        assert_eq!(life.began, began);
        assert!(life.run_began.elapsed() < Duration::from_secs(1));
        assert_eq!(life.fed.fed_seconds(), 0);
        let now = Instant::now();
        assert_eq!(life.shows_nothing(&service, now, false), Shown::Fine);
        // As a start after a death, or a move.
        life.run_began = began;
        life.started(&service);
        assert!(life.run_began.elapsed() < Duration::from_secs(1));
        assert_eq!(
            life.shows_nothing(&service, Instant::now(), false),
            Shown::Fine
        );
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
