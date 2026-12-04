//! The vocoder seat (design 38, 5.1): one call's speech through an external program.
//!
//! One call's vocoder is one child process, spawned with an empty environment and killed
//! when dropped: fixed-size feeds on its stdin, 16-bit little-endian mono speech at the
//! spec's rate on its stdout, resampled to 48 kHz and published on the stage's audio
//! output, one frame of audio per feed with that feed's span. What the program takes and
//! gives is the stage's [`VocoderSpec`]; the seat assumes none of it.
//!
//! Level: the programs do not agree on how loud speech is (a codec library's float speech
//! scaled by a fixed factor sits far under an FM channel), so the seat levels what comes
//! back ([`Leveller`]) and keeps the level between the calls of one output
//! ([`SpeechLevel`]).
//!
//! Its exit fails nothing but that call's audio: the job's context says why once, under
//! the spec's context key (`{<context>: {"vocoder": <why>}}`), and the stage spawns it
//! again at its next call. A program that has taken feeds and given nothing back for
//! [`VOCODER_WATCHDOG_MS`] is killed and noted the same way.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use zeta_core::ops::Levelling;
use zeta_core::stage::{StageContext, StageError};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Hz, Provenance, Span, StreamId, Timestamp};

use crate::resample::Resampler;

/// How long a vocoder with feeds outstanding may give nothing back before it is killed,
/// ms.
pub const VOCODER_WATCHDOG_MS: u64 = 2000;
/// The rate of the speech the seat publishes, Hz.
pub const AUDIO_RATE_HZ: u64 = 48_000;
/// How long the vocoders of a finished input may take to hand back their speech.
pub const VOCODER_DRAIN: Duration = Duration::from_secs(2);

/// The frame RMS the leveller steers a call's loud frames to: where the AM and SSB
/// demodulators' AGC puts speech, so a vocoder's call sits beside an analogue channel.
pub const LEVEL_TARGET_RMS: f32 = 0.2;
/// The most the leveller amplifies (30 dB).
pub const LEVEL_MAX_GAIN: f32 = 31.6;
/// The most the leveller attenuates (20 dB).
pub const LEVEL_MIN_GAIN: f32 = 0.1;
/// A frame under this mean square (-55 dBFS) is a pause: it is scaled, not measured, so
/// the gain does not climb through the silence between words.
pub const LEVEL_GATE_MS: f32 = 3.2e-6;
/// How fast the measured level rises to a louder frame, seconds: slow enough that one
/// loud frame (a frame the codec could not correct can decode as a squawk) moves the
/// gain by about two decibels instead of ducking the speech after it.
pub const LEVEL_ATTACK_S: f64 = 0.1;
/// How fast the measured level falls while the speech is quieter, dB a second.
pub const LEVEL_FALL_DB_S: f64 = 6.0;
/// The measured frames at the start of a call over which the level settles on this
/// talker, moving either way at [`LEVEL_SETTLE`] of the distance (in decibels) a frame:
/// the last call's level is where a call starts, not what its talker is held to.
pub const LEVEL_SETTLE_FRAMES: u32 = 15;
pub const LEVEL_SETTLE: f32 = 0.25;

/// The numbers a leveller steers by: the target frame RMS and the most it amplifies and
/// attenuates (as gains).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelParams {
    pub target_rms: f32,
    pub max_gain: f32,
    pub min_gain: f32,
}

impl Default for LevelParams {
    fn default() -> Self {
        Self {
            target_rms: LEVEL_TARGET_RMS,
            max_gain: LEVEL_MAX_GAIN,
            min_gain: LEVEL_MIN_GAIN,
        }
    }
}

impl LevelParams {
    /// A row's numbers: `0 < target_rms <= 1`, the limits in decibels, none negative, all
    /// finite. The error names the param (`level_target_rms`, `level_max_gain_db`,
    /// `level_max_cut_db`).
    pub fn new(target_rms: f64, max_gain_db: f64, max_cut_db: f64) -> Result<Self, String> {
        if !(target_rms.is_finite() && target_rms > 0.0 && target_rms <= 1.0) {
            return Err(format!(
                "level_target_rms: {target_rms} is not a number over 0 and at most 1"
            ));
        }
        for (name, db) in [
            ("level_max_gain_db", max_gain_db),
            ("level_max_cut_db", max_cut_db),
        ] {
            if !(db.is_finite() && db >= 0.0) {
                return Err(format!(
                    "{name}: {db} is not a number of decibels, 0 or more"
                ));
            }
        }
        Ok(Self {
            target_rms: target_rms as f32,
            max_gain: 10f64.powf(max_gain_db / 20.0) as f32,
            min_gain: 10f64.powf(-max_cut_db / 20.0) as f32,
        })
    }
}

/// A voice decoder's speech-level params, flattened into its own: `level` (`auto` or
/// `off`) and the row's numbers, which fall back to the leveller's defaults when absent.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct LevelOpts {
    #[serde(default)]
    pub level: Levelling,
    #[serde(default, deserialize_with = "num_target")]
    pub level_target_rms: Option<f64>,
    #[serde(default, deserialize_with = "num_gain")]
    pub level_max_gain_db: Option<f64>,
    #[serde(default, deserialize_with = "num_cut")]
    pub level_max_cut_db: Option<f64>,
}

/// A number or null; anything else is an error naming `name` (the flattened buffer's own
/// message names no field).
fn opt_num<'de, D: Deserializer<'de>>(d: D, name: &str) -> Result<Option<f64>, D::Error> {
    match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => Ok(n.as_f64()),
        Some(other) => Err(serde::de::Error::custom(format!(
            "{name}: {other} is not a number"
        ))),
    }
}

fn num_target<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    opt_num(d, "level_target_rms")
}

fn num_gain<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    opt_num(d, "level_max_gain_db")
}

fn num_cut<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    opt_num(d, "level_max_cut_db")
}

impl LevelOpts {
    /// The leveller's numbers, or `None` for `off`. An absent number is the default's
    /// (0.2, 30 dB, 20 dB); a number that makes no sense is an error naming its param.
    pub fn resolve(&self) -> Result<Option<LevelParams>, String> {
        if self.level == Levelling::Off {
            return Ok(None);
        }
        let (def, p) = (
            LevelParams::default(),
            LevelParams::new(
                self.level_target_rms.unwrap_or(f64::from(LEVEL_TARGET_RMS)),
                self.level_max_gain_db.unwrap_or(30.0),
                self.level_max_cut_db.unwrap_or(20.0),
            )?,
        );
        // An absent number is the default's exactly, not its decibels' round trip.
        Ok(Some(LevelParams {
            target_rms: p.target_rms,
            max_gain: self.level_max_gain_db.map_or(def.max_gain, |_| p.max_gain),
            min_gain: self.level_max_cut_db.map_or(def.min_gain, |_| p.min_gain),
        }))
    }
}

/// A flattened field that takes no other key: the params structs lose `serde`'s
/// `deny_unknown_fields` to the flatten, and this puts the denial back.
#[derive(Clone, Debug, Default)]
pub struct NoOtherParams;

impl<'de> Deserialize<'de> for NoOtherParams {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let rest = std::collections::BTreeMap::<String, serde_json::Value>::deserialize(d)?;
        match rest.keys().next() {
            None => Ok(NoOtherParams),
            Some(k) => Err(serde::de::Error::custom(format!("unknown field `{k}`"))),
        }
    }
}

/// `ctx` with its notes kept together: `ctx.note` replaces a top-level key of the job's
/// context, so a note under `dmr` would erase the last one. The returned context merges
/// this stage's notes one level down and hands on the whole key. A sub-key noted as
/// `null` is removed from the key; a top-level `null` passes on and clears the key.
pub fn merging_notes(ctx: StageContext) -> StageContext {
    let Some(inner) = ctx.note.clone() else {
        return ctx;
    };
    let kept = Mutex::new(serde_json::Map::new());
    ctx.with_note(Arc::new(move |v| {
        let serde_json::Value::Object(patch) = v else {
            return inner(v);
        };
        let mut kept = kept.lock().unwrap();
        let mut out = serde_json::Map::new();
        for (k, v) in patch {
            match (v, kept.get_mut(&k)) {
                (serde_json::Value::Object(o), Some(serde_json::Value::Object(have))) => {
                    for (sk, sv) in o {
                        if sv.is_null() {
                            have.remove(&sk);
                        } else {
                            have.insert(sk, sv);
                        }
                    }
                }
                (serde_json::Value::Null, _) => {
                    kept.remove(&k);
                    out.insert(k, serde_json::Value::Null);
                    continue;
                }
                (mut v, _) => {
                    if let serde_json::Value::Object(o) = &mut v {
                        o.retain(|_, sv| !sv.is_null());
                    }
                    kept.insert(k.clone(), v);
                }
            }
            out.insert(k.clone(), kept[&k].clone());
        }
        inner(serde_json::Value::Object(out));
    }))
}

/// The job's launch note: which setting its speech is levelled by.
pub fn note_speech_level(ctx: &StageContext, context: &str, levelling: Levelling) {
    ctx.note(serde_json::json!({ context: {"speech_level": {"setting": levelling.name()}} }));
}

/// The speech level of one audio output, kept between its calls so a call starts at the
/// last one's gain: the mean square of the loud frames, 0 before any speech was heard.
#[derive(Clone, Debug, Default)]
pub struct SpeechLevel {
    ms: Arc<Mutex<f32>>,
    /// Whether an exit or stall note of this output's vocoder stands in the context, so
    /// the next clean call clears it (once) and no call notes otherwise.
    noted_trouble: Arc<AtomicBool>,
}

impl SpeechLevel {
    /// The gain in decibels the leveller would apply at the carried level, within `p`'s
    /// limits; `None` while no frame has been measured (the level is still its initial 0).
    pub fn gain_db(&self, p: &LevelParams) -> Option<f32> {
        let ms = *self.ms.lock().unwrap();
        (ms > 0.0).then(|| 20.0 * Leveller::gain_for(ms, p).log10())
    }
}

/// Levels one call's speech, a feed's frame at a time. The level follows the mean square
/// of the call's loud frames: the first frame heard sets it, a louder frame pulls it up
/// over [`LEVEL_ATTACK_S`] (in decibels, so one squawk does not carry it), and it falls
/// [`LEVEL_FALL_DB_S`] while the frames are quieter, never under the frame in hand. A
/// call's first [`LEVEL_SETTLE_FRAMES`] measured frames move it faster, either way, so a
/// quiet talker after a loud one is not left under the loud one's gain. Each frame's
/// gain is ramped from the last frame's, and the output goes through the mix's soft limit.
struct Leveller {
    level: SpeechLevel,
    params: LevelParams,
    ms: f32,
    gain: f32,
    attack: f32,
    fall: f32,
    /// Measured frames of this call so far, up to [`LEVEL_SETTLE_FRAMES`].
    measured: u32,
}

impl Leveller {
    fn new(level: SpeechLevel, frame_s: f64, params: LevelParams) -> Self {
        let ms = *level.ms.lock().unwrap();
        Self {
            level,
            params,
            ms,
            gain: Self::gain_for(ms, &params),
            attack: (1.0 - (-frame_s / LEVEL_ATTACK_S).exp()) as f32,
            fall: 10f64.powf(-LEVEL_FALL_DB_S * frame_s / 10.0) as f32,
            measured: 0,
        }
    }

    /// Unity before any speech was measured.
    fn gain_for(ms: f32, p: &LevelParams) -> f32 {
        if ms > 0.0 {
            (p.target_rms / ms.sqrt()).clamp(p.min_gain, p.max_gain)
        } else {
            1.0
        }
    }

    fn process(&mut self, frame: &mut [f32]) {
        if frame.is_empty() {
            return;
        }
        let p = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
        if p.is_finite() && p > LEVEL_GATE_MS {
            self.ms = if self.ms <= 0.0 {
                p
            } else if self.measured < LEVEL_SETTLE_FRAMES {
                self.measured += 1;
                self.ms * (p / self.ms).powf(LEVEL_SETTLE)
            } else if p > self.ms {
                self.ms * (p / self.ms).powf(self.attack)
            } else {
                (self.ms * self.fall).max(p)
            };
            *self.level.ms.lock().unwrap() = self.ms;
        }
        let to = Self::gain_for(self.ms, &self.params);
        let step = (to - self.gain) / frame.len() as f32;
        for s in frame.iter_mut() {
            self.gain += step;
            *s = crate::mix::soft_limit(*s * self.gain);
        }
        self.gain = to;
    }
}

/// What a stage states about the vocoder for one call.
#[derive(Clone, Debug)]
pub struct VocoderSpec {
    /// The program's name in notes: the handler's name, not where it was found.
    pub name: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Bytes handed over per feed.
    pub feed_bytes: usize,
    /// Samples expected back per feed, at `rate_hz`.
    pub feed_samples: usize,
    /// The rate of the program's speech, Hz.
    pub rate_hz: u64,
    /// The job context key the vocoder's notes go under (`"m17"`, `"p25"`, `"dmr"`).
    pub context: &'static str,
}

/// What a vocoder needs from its stage.
#[derive(Clone)]
pub struct VocoderEnv {
    pub bus: Arc<StreamBus>,
    /// The stage's audio output.
    pub out: StreamId,
    pub ctx: StageContext,
    /// The reader tasks of finished vocoders, awaited when the input ends.
    pub drains: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// The output's speech level, carried from call to call.
    pub level: SpeechLevel,
    /// How the speech is levelled; `None` (`off`) publishes the program's speech as it
    /// came, with no measuring and no carried level.
    pub levelling: Option<LevelParams>,
}

impl VocoderEnv {
    /// End `v`'s call: close its input and keep its reader, still publishing the speech
    /// in flight, for [`drain_all`](Self::drain_all).
    pub fn park(&self, mut v: Vocoder) {
        if let Some(h) = v.finish() {
            let mut d = self.drains.lock().unwrap();
            d.retain(|h| !h.is_finished());
            d.push(h);
        }
    }

    /// At the stage's end: after a clean end (`result` ok) every parked reader gets the one
    /// [`VOCODER_DRAIN`] deadline; any still running after it, or every one after a failed
    /// or cancelled run, is aborted (its child is killed with it).
    pub async fn drain_all(&self, result: &Result<(), StageError>) {
        let mut pending: Vec<JoinHandle<()>> = std::mem::take(&mut *self.drains.lock().unwrap());
        if result.is_ok() {
            let _ = tokio::time::timeout(VOCODER_DRAIN, async {
                for h in pending.iter_mut() {
                    let _ = h.await;
                }
            })
            .await;
        }
        pending.iter().for_each(JoinHandle::abort);
    }
}

/// One call's vocoder: feeds in on its stdin, speech out on its stdout to the audio
/// output.
pub struct Vocoder {
    feeds: Option<mpsc::UnboundedSender<Vec<u8>>>,
    spans: Option<mpsc::UnboundedSender<Span>>,
    feed_bytes: usize,
    closing: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
}

impl Vocoder {
    /// `spec`'s program for one call, publishing on `env.out` with `prov`.
    pub fn spawn(env: &VocoderEnv, spec: &VocoderSpec, prov: Provenance) -> Result<Self, String> {
        let name = spec.name;
        let mut resampler = Resampler::new(spec.rate_hz, AUDIO_RATE_HZ)
            .map_err(|e| format!("{name}: speech at {} Hz: {e}", spec.rate_hz))?;
        let mut child = tokio::process::Command::new(&spec.program)
            .args(&spec.args)
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("{name} failed to start: {e}"))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = child.stdout.take().expect("piped stdout");
        let (feeds, mut feeds_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (spans, mut spans_rx) = mpsc::unbounded_channel::<Span>();
        let closing = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let writer = tokio::spawn(async move {
            while let Some(b) = feeds_rx.recv().await {
                if stdin.write_all(&b).await.is_err() {
                    break;
                }
            }
        });
        let (bus, out, ctx, done, live) = (
            env.bus.clone(),
            env.out.clone(),
            env.ctx.clone(),
            closing.clone(),
            alive.clone(),
        );
        let (feed_samples, context) = (spec.feed_samples, spec.context);
        let feed_ns = feed_samples as u64 * 1_000_000_000 / spec.rate_hz;
        let (carried, levelling) = (env.level.clone(), env.levelling);
        let mut leveller = env.levelling.map(|p| {
            Leveller::new(
                env.level.clone(),
                feed_samples as f64 / spec.rate_hz as f64,
                p,
            )
        });
        let watchdog = Duration::from_millis(VOCODER_WATCHDOG_MS);
        let reader = tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut speech: Vec<f32> = Vec::new();
            let mut buf = [0u8; 4096];
            let mut last_end = 0u64;
            // The spans of the feeds whose speech has not come back yet.
            let mut outstanding: VecDeque<Span> = VecDeque::new();
            let mut feeding = true;
            // Armed while feeds are outstanding; reset by each read.
            let mut deadline: Option<Instant> = None;
            let stalled = loop {
                tokio::select! {
                    r = stdout.read(&mut buf) => {
                        match r {
                            Ok(0) | Err(_) => break false,
                            Ok(n) => raw.extend_from_slice(&buf[..n]),
                        }
                        while let Ok(s) = spans_rx.try_recv() {
                            outstanding.push_back(s);
                        }
                        let whole = raw.len() / 2 * 2;
                        speech.extend(
                            raw.drain(..whole)
                                .collect::<Vec<u8>>()
                                .chunks(2)
                                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0),
                        );
                        while speech.len() >= feed_samples {
                            let mut chunk: Vec<f32> = speech.drain(..feed_samples).collect();
                            if let Some(l) = leveller.as_mut() {
                                l.process(&mut chunk);
                            }
                            let span = outstanding.pop_front().unwrap_or(Span {
                                start_ns: Timestamp(last_end),
                                end_ns: Timestamp(last_end + feed_ns),
                            });
                            last_end = span.end_ns.0;
                            let samples = resampler.process(&chunk);
                            if samples.is_empty() {
                                continue;
                            }
                            let mut p = prov.clone();
                            p.span = span;
                            bus.publish(Frame::new(
                                out.clone(),
                                p,
                                Payload::Audio {
                                    sample_rate_hz: Hz(AUDIO_RATE_HZ),
                                    channels: 1,
                                    samples: samples.into(),
                                },
                            ));
                        }
                        deadline = (!outstanding.is_empty()).then(|| Instant::now() + watchdog);
                    }
                    s = spans_rx.recv(), if feeding => match s {
                        Some(s) => {
                            if outstanding.is_empty() {
                                deadline = Some(Instant::now() + watchdog);
                            }
                            outstanding.push_back(s);
                        }
                        None => feeding = false,
                    },
                    _ = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)),
                        if deadline.is_some() => break true,
                }
            };
            // The call is over: the gain its speech ended at, when it was levelled.
            if let Some(g) = levelling.and_then(|p| carried.gain_db(&p)) {
                let gain_db = (f64::from(g) * 10.0).round() / 10.0;
                ctx.note(serde_json::json!({ context: {"speech_level": {
                    "setting": "auto", "gain_db": gain_db,
                }}}));
            }
            let why = if stalled {
                let _ = child.kill().await;
                format!("{name} stopped answering: no speech for {VOCODER_WATCHDOG_MS} ms, killed")
            } else {
                match child.wait().await {
                    Ok(s) if s.success() && done.load(Ordering::SeqCst) => {
                        live.store(false, Ordering::SeqCst);
                        // A clean call after a noted exit: the note is stale.
                        if carried.noted_trouble.swap(false, Ordering::SeqCst) {
                            ctx.note(serde_json::json!({ context: {"vocoder": null} }));
                        }
                        return;
                    }
                    Ok(s) => format!("{name} exited: {s}"),
                    Err(e) => format!("{name} exited: {e}"),
                }
            };
            // Not alive before the note: a stage that has seen the note sees the exit.
            live.store(false, Ordering::SeqCst);
            carried.noted_trouble.store(true, Ordering::SeqCst);
            ctx.note(serde_json::json!({ context: {"vocoder": why} }));
        });
        Ok(Self {
            feeds: Some(feeds),
            spans: Some(spans),
            feed_bytes: spec.feed_bytes,
            closing,
            alive,
            writer: Some(writer),
            reader: Some(reader),
        })
    }

    /// Hand over one feed; `bytes.len()` must equal the spec's `feed_bytes`, and a feed of
    /// any other length is dropped.
    pub fn feed(&self, span: Span, bytes: &[u8]) {
        if bytes.len() != self.feed_bytes {
            return;
        }
        if let (Some(s), Some(f)) = (&self.spans, &self.feeds) {
            let _ = s.send(span);
            let _ = f.send(bytes.to_vec());
        }
    }

    /// False once the child has exited or the watchdog killed it.
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Close the input; the reader, still publishing, is returned to be awaited.
    pub fn finish(&mut self) -> Option<JoinHandle<()>> {
        self.closing.store(true, Ordering::SeqCst);
        self.feeds = None;
        self.spans = None;
        self.writer = None;
        self.reader.take()
    }
}

impl Drop for Vocoder {
    fn drop(&mut self) {
        // Not finished: the stage failed or was cancelled, so the child goes too.
        for h in [self.writer.take(), self.reader.take()]
            .into_iter()
            .flatten()
        {
            h.abort();
        }
    }
}

/// The row's handler `index`, looked up now (so a program installed while the job runs is
/// found at the next call); for a stage run without a row, `fallback` found the same way.
/// `Ok(None)` when it is absent and the row marks it optional, or the stage runs without
/// a row and `fallback` is not on the host and `required` is false.
pub fn program(
    ctx: &StageContext,
    index: usize,
    fallback: &str,
    required: bool,
) -> Result<Option<PathBuf>, String> {
    use zeta_core::modes::handlers::{find_handler, resolve};
    match &ctx.mode {
        Some(row) => match resolve(row, index) {
            Ok(p) => Ok(Some(p)),
            Err(_) if row.handler_blocks().get(index).is_some_and(|b| b.optional) => Ok(None),
            Err(e) => Err(e),
        },
        None => match find_handler(&[fallback.to_string()]) {
            Some(p) => Ok(Some(p)),
            None if required => Err(format!(
                "vocoder: handler {fallback} not found (tried {fallback})"
            )),
            None => Ok(None),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::sync::broadcast;
    use zeta_core::stage::StageContext;
    use zeta_core::stream::{Frame, Payload, StreamBus};
    use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};

    use super::*;

    /// The fakes' name in notes.
    const NAME: &str = "fake-vocoder";
    /// One feed's span, ns (160 samples at 8 kHz).
    const FEED_NS: u64 = 20_000_000;

    fn prov() -> Provenance {
        Provenance {
            source: SourceId("s".into()),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(0),
                end_ns: Timestamp(0),
            },
        }
    }

    fn span(n: u64) -> Span {
        Span {
            start_ns: Timestamp(1_000_000_000 + n * FEED_NS),
            end_ns: Timestamp(1_000_000_000 + (n + 1) * FEED_NS),
        }
    }

    /// A fake program: `body` as a shell script in `dir`. It is run through `/bin/sh`
    /// rather than executed, so a fork elsewhere in the test process that still holds the
    /// script open for writing cannot make the exec fail.
    fn fake(dir: &Path, body: &str) -> PathBuf {
        let script = dir.join("fake-vocoder.sh");
        std::fs::write(&script, format!("PATH=/usr/bin:/bin\n{body}\n")).unwrap();
        script
    }

    /// 96 bytes in, 160 silent samples (320 bytes) out, per feed; exit 0 at the end of
    /// the input.
    const ECHO: &str = r#"while :; do
    n=$(dd bs=96 count=1 iflag=fullblock 2>/dev/null | wc -c)
    [ "$n" -gt 0 ] || exit 0
    head -c 320 /dev/zero
done"#;

    fn spec(script: &Path) -> VocoderSpec {
        VocoderSpec {
            name: NAME,
            program: "/bin/sh".into(),
            args: vec![script.to_str().unwrap().into()],
            feed_bytes: 96,
            feed_samples: 160,
            rate_hz: 8_000,
            context: "p25",
        }
    }

    struct Seat {
        env: VocoderEnv,
        audio: broadcast::Receiver<Frame>,
        notes: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    fn seat() -> Seat {
        let bus = Arc::new(StreamBus::new(1024));
        let out = bus.register(StreamKind::Audio, prov());
        let audio = bus.subscribe(&out).unwrap();
        let notes = Arc::new(Mutex::new(Vec::new()));
        let n = notes.clone();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v| n.lock().unwrap().push(v)));
        Seat {
            env: VocoderEnv {
                bus,
                out,
                ctx,
                drains: Arc::new(Mutex::new(Vec::new())),
                level: SpeechLevel::default(),
                levelling: Some(LevelParams::default()),
            },
            audio,
            notes,
        }
    }

    impl Seat {
        /// The audio frames published so far.
        fn take(&mut self, into: &mut Vec<Frame>) {
            while let Ok(f) = self.audio.try_recv() {
                into.push(f);
            }
        }

        /// The vocoder notes under `p25`.
        fn vocoder_notes(&self) -> Vec<String> {
            self.notes
                .lock()
                .unwrap()
                .iter()
                .filter_map(|n| n["p25"]["vocoder"].as_str().map(String::from))
                .collect()
        }
    }

    /// Poll `f` every 10 ms for up to `limit` until it holds.
    async fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
        let end = tokio::time::Instant::now() + limit;
        while tokio::time::Instant::now() < end {
            if f() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        f()
    }

    /// `n` 20 ms frames of a 400 Hz tone of RMS `rms` at 8 kHz, through `l`; the RMS of
    /// each frame out.
    fn levelled(l: &mut Leveller, rms: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|k| {
                let mut f: Vec<f32> = (0..160)
                    .map(|i| {
                        let t = (k * 160 + i) as f32 / 8000.0;
                        rms * 2f32.sqrt() * (2.0 * std::f32::consts::PI * 400.0 * t).sin()
                    })
                    .collect();
                l.process(&mut f);
                (f.iter().map(|s| s * s).sum::<f32>() / 160.0).sqrt()
            })
            .collect()
    }

    #[test]
    fn quiet_speech_is_brought_to_the_target_and_the_next_call_starts_there() {
        let level = SpeechLevel::default();
        let mut l = Leveller::new(level.clone(), 0.02, LevelParams::default());
        // A vocoder 20 dB under the target: at the target from the second frame (the
        // first ramps up from unity).
        let out = levelled(&mut l, 0.02, 10);
        assert!(out[0] < LEVEL_TARGET_RMS, "{out:?}");
        for r in &out[1..] {
            assert!((r - LEVEL_TARGET_RMS).abs() < 0.01, "{out:?}");
        }
        // A pause is not measured: the word after it is as loud as the one before.
        let quiet = levelled(&mut l, 0.0001, 100);
        assert!(quiet.iter().all(|r| *r < 0.002), "{quiet:?}");
        let out = levelled(&mut l, 0.02, 3);
        assert!((out[2] - LEVEL_TARGET_RMS).abs() < 0.01, "{out:?}");
        // The next call on the output starts at this call's gain.
        let mut next = Leveller::new(level.clone(), 0.02, LevelParams::default());
        let out = levelled(&mut next, 0.02, 2);
        assert!((out[0] - LEVEL_TARGET_RMS).abs() < 0.01, "{out:?}");
        // A talker 20 dB louder, then a call from the quiet one again: each is at the
        // target within 300 ms of its call's start.
        let mut loud = Leveller::new(level.clone(), 0.02, LevelParams::default());
        let out = levelled(&mut loud, 0.2, 20);
        assert!((out[15] - LEVEL_TARGET_RMS).abs() < 0.02, "{out:?}");
        let mut quiet = Leveller::new(level, 0.02, LevelParams::default());
        let out = levelled(&mut quiet, 0.02, 20);
        assert!(out[0] < 0.05, "{out:?}");
        assert!((out[15] - LEVEL_TARGET_RMS).abs() < 0.02, "{out:?}");
    }

    #[test]
    fn one_loud_frame_does_not_duck_the_speech_after_it() {
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, LevelParams::default());
        levelled(&mut l, 0.02, 30);
        // A squawk 12 dB over the speech, then the speech again: it stays within 2.5 dB
        // of the target, and is back within half a decibel in under a second.
        levelled(&mut l, 0.08, 1);
        let out = levelled(&mut l, 0.02, 50);
        assert!(out.iter().all(|r| *r > LEVEL_TARGET_RMS * 0.75), "{out:?}");
        assert!(out[40] > LEVEL_TARGET_RMS * 0.94, "{out:?}");
        // Speech that stays louder is followed within a few hundred ms.
        let out = levelled(&mut l, 0.08, 25);
        assert!((out[24] - LEVEL_TARGET_RMS).abs() < 0.02, "{out:?}");
    }

    #[test]
    fn loud_speech_is_turned_down_at_once_and_the_gain_is_capped() {
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, LevelParams::default());
        // Louder than the target: the first frame ramps down from unity, the rest sit on it.
        let out = levelled(&mut l, 0.6, 5);
        for r in &out[1..] {
            assert!((r - LEVEL_TARGET_RMS).abs() < 0.01, "{out:?}");
        }
        // Speech just over the gate gets the most gain and no more.
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, LevelParams::default());
        let out = levelled(&mut l, 0.002, 5);
        assert!((out[4] - 0.002 * LEVEL_MAX_GAIN).abs() < 0.002, "{out:?}");
    }

    #[test]
    fn the_rows_numbers_are_honoured() {
        let p = LevelParams::new(0.1, 6.0, 20.0).unwrap();
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, p);
        let out = levelled(&mut l, 0.02, 40);
        // 6 dB is the most it amplifies: 0.02 settles at 0.04, short of the 0.1 target.
        assert!((out[39] - 0.04).abs() < 0.001, "{out:?}");
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, p);
        let out = levelled(&mut l, 0.05, 40);
        assert!((out[39] - 0.1).abs() < 0.002, "{out:?}");
        // The target, far from either limit: 0.05 at a gain of 2 is 0.1, not the 0.2 a
        // fixed target would give.
        let p = LevelParams::new(0.1, 30.0, 20.0).unwrap();
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, p);
        let out = levelled(&mut l, 0.05, 40);
        assert!((out[39] - 0.1).abs() < 0.002, "{out:?}");
        // The cut limit: 0.8 wants a gain of 0.125, held at 6 dB down (0.501) to 0.4, not
        // the 0.1 gain a fixed limit would allow.
        let p = LevelParams::new(0.1, 30.0, 6.0).unwrap();
        let mut l = Leveller::new(SpeechLevel::default(), 0.02, p);
        let out = levelled(&mut l, 0.8, 40);
        assert!((out[39] - 0.4).abs() < 0.01, "{out:?}");
    }

    #[test]
    fn numbers_that_make_no_sense_are_refused() {
        for t in [0.0, 1.5, -0.2, f64::NAN, f64::INFINITY] {
            let e = LevelParams::new(t, 30.0, 20.0).unwrap_err();
            assert!(e.starts_with("level_target_rms:"), "{t}: {e}");
        }
        for db in [-1.0, f64::NAN, f64::INFINITY] {
            let e = LevelParams::new(0.2, db, 20.0).unwrap_err();
            assert!(e.starts_with("level_max_gain_db:"), "{db}: {e}");
            let e = LevelParams::new(0.2, 30.0, db).unwrap_err();
            assert!(e.starts_with("level_max_cut_db:"), "{db}: {e}");
        }
        assert_eq!(
            LevelParams::new(0.2, 30.0, 20.0).unwrap().target_rms,
            LEVEL_TARGET_RMS
        );
    }

    /// 96 bytes in; the first feed answers 160 zero samples, every later one 160 samples
    /// at full scale (32767).
    const ZERO_THEN_FULL: &str = r#"first=1
while :; do
    n=$(dd bs=96 count=1 iflag=fullblock 2>/dev/null | wc -c)
    [ "$n" -gt 0 ] || exit 0
    if [ "$first" = 1 ]; then
        head -c 320 /dev/zero
        first=0
    else
        # shellcheck disable=SC2046
        printf '\377\177%.0s' $(seq 160)
    fi
done"#;

    #[tokio::test]
    async fn off_publishes_the_programs_speech_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = seat();
        s.env.levelling = None;
        let v = Vocoder::spawn(&s.env, &spec(&fake(dir.path(), ZERO_THEN_FULL)), prov()).unwrap();
        for n in 0..2 {
            v.feed(span(n), &[0; 96]);
        }
        let mut got = Vec::new();
        assert!(
            until(Duration::from_secs(5), || {
                s.take(&mut got);
                got.len() >= 2
            })
            .await,
            "{} frames",
            got.len()
        );
        // What the program wrote, through the same resampler and nothing else.
        let mut r = Resampler::new(8_000, AUDIO_RATE_HZ).unwrap();
        let zeros = vec![0.0f32; 160];
        let full = vec![32_767.0f32 / 32_768.0; 160];
        for (f, want) in got.iter().zip([r.process(&zeros), r.process(&full)]) {
            let Payload::Audio { samples, .. } = &f.payload else {
                panic!("expected audio")
            };
            assert_eq!(&samples[..], &want[..]);
        }
        assert_eq!(s.env.level.gain_db(&LevelParams::default()), None);
    }

    #[tokio::test]
    async fn a_levelled_call_notes_its_gain_when_it_ends_and_an_off_one_notes_none() {
        for levelling in [Some(LevelParams::default()), None] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = seat();
            s.env.levelling = levelling;
            let mut v =
                Vocoder::spawn(&s.env, &spec(&fake(dir.path(), ZERO_THEN_FULL)), prov()).unwrap();
            for n in 0..2 {
                v.feed(span(n), &[0; 96]);
            }
            v.finish().expect("a reader").await.unwrap();
            let notes = s.notes.lock().unwrap().clone();
            let gains: Vec<&serde_json::Value> = notes
                .iter()
                .filter_map(|n| n["p25"]["speech_level"].get("gain_db"))
                .collect();
            if levelling.is_some() {
                // The call ended at the full-scale frame: a cut, to a tenth of a decibel.
                let g = gains.last().expect("a gain note").as_f64().unwrap();
                assert!((-20.0..0.0).contains(&g), "{g}");
                assert_eq!(g, (g * 10.0).round() / 10.0, "{g}");
                assert_eq!(notes[0]["p25"]["speech_level"]["setting"], "auto");
            } else {
                assert!(notes.is_empty(), "{notes:?}");
            }
        }
    }

    #[tokio::test]
    async fn feeds_come_back_as_48k_audio_with_their_spans() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = seat();
        let v = Vocoder::spawn(&s.env, &spec(&fake(dir.path(), ECHO)), prov()).unwrap();
        for n in 0..5 {
            v.feed(span(n), &[0; 96]);
        }
        let mut got = Vec::new();
        assert!(
            until(Duration::from_secs(5), || {
                s.take(&mut got);
                got.len() >= 5
            })
            .await,
            "{} frames",
            got.len()
        );
        assert_eq!(got.len(), 5);
        for (n, f) in got.iter().enumerate() {
            let Payload::Audio {
                sample_rate_hz,
                channels,
                samples,
            } = &f.payload
            else {
                panic!("expected audio")
            };
            assert_eq!((sample_rate_hz.0, *channels), (AUDIO_RATE_HZ, 1));
            assert_eq!(samples.len(), 960);
            assert_eq!(f.provenance.span, span(n as u64));
        }
        assert!(v.alive());
        assert!(s.vocoder_notes().is_empty(), "{:?}", s.vocoder_notes());
    }

    #[tokio::test]
    async fn an_exit_mid_call_notes_once_and_is_not_alive() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake(
            dir.path(),
            "for i in 1 2; do dd bs=96 count=1 iflag=fullblock 2>/dev/null >/dev/null; \
             head -c 320 /dev/zero; done; exit 3",
        );
        let s = seat();
        let mut v = Vocoder::spawn(&s.env, &spec(&script), prov()).unwrap();
        for n in 0..5 {
            v.feed(span(n), &[0; 96]);
        }
        assert!(until(Duration::from_secs(5), || !v.alive()).await);
        // The reader is done once it is awaited: nothing can note after it.
        if let Some(h) = v.finish() {
            h.await.unwrap();
        }
        let notes = s.vocoder_notes();
        assert_eq!(notes.len(), 1, "once: {notes:?}");
        assert!(notes[0].starts_with(&format!("{NAME} exited")), "{notes:?}");
    }

    #[tokio::test]
    async fn a_clean_call_after_an_exit_clears_the_vocoder_note_once() {
        let dir = tempfile::tempdir().unwrap();
        let s = seat();
        let bad = fake(dir.path(), "exit 3");
        let mut v = Vocoder::spawn(&s.env, &spec(&bad), prov()).unwrap();
        assert!(until(Duration::from_secs(5), || !v.alive()).await);
        v.finish().unwrap().await.unwrap();
        let good = dir.path().join("good");
        std::fs::create_dir(&good).unwrap();
        for _ in 0..2 {
            let mut v = Vocoder::spawn(&s.env, &spec(&fake(&good, ECHO)), prov()).unwrap();
            v.feed(span(0), &[0; 96]);
            v.finish().unwrap().await.unwrap();
        }
        let notes: Vec<serde_json::Value> = s.notes.lock().unwrap().clone();
        let vocoder: Vec<&serde_json::Value> = notes
            .iter()
            .filter_map(|n| n["p25"].get("vocoder"))
            .collect();
        assert_eq!(vocoder.len(), 2, "{notes:?}");
        assert!(vocoder[0].is_string() && vocoder[1].is_null(), "{notes:?}");
    }

    fn merged(notes: &[serde_json::Value]) -> Vec<serde_json::Value> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let n = seen.clone();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v| n.lock().unwrap().push(v)));
        let ctx = merging_notes(ctx);
        for v in notes {
            ctx.note(v.clone());
        }
        let out = seen.lock().unwrap().clone();
        out
    }

    #[test]
    fn merging_notes_keeps_the_speech_level_beside_a_later_note() {
        let out = merged(&[
            serde_json::json!({"dmr": {"speech_level": {"setting": "auto"}}}),
            serde_json::json!({"dmr": {"receiver": "x"}}),
        ]);
        assert_eq!(
            out[1],
            serde_json::json!({"dmr": {"speech_level": {"setting": "auto"}, "receiver": "x"}})
        );
    }

    #[test]
    fn merging_notes_removes_a_sub_key_noted_null() {
        let out = merged(&[
            serde_json::json!({"dmr": {"speech_level": {"setting": "auto"}}}),
            serde_json::json!({"dmr": {"vocoder": "zeta-mbe not found, install it"}}),
            serde_json::json!({"dmr": {"vocoder": null}}),
            serde_json::json!({"dmr": {"receiver": "x"}}),
        ]);
        assert_eq!(out[1]["dmr"]["vocoder"], "zeta-mbe not found, install it");
        let expect = serde_json::json!({"speech_level": {"setting": "auto"}});
        assert_eq!(out[2]["dmr"], expect);
        assert_eq!(out[3]["dmr"]["receiver"], "x");
        assert!(out[3]["dmr"].get("vocoder").is_none(), "{out:?}");
        // A null sub-key in a first note is not stored either.
        let first = merged(&[serde_json::json!({"p25": {"vocoder": null}})]);
        assert_eq!(first[0], serde_json::json!({"p25": {}}));
    }

    #[test]
    fn merging_notes_passes_a_non_object_value_through() {
        let out = merged(&[serde_json::json!("plain"), serde_json::json!(3)]);
        assert_eq!(out, [serde_json::json!("plain"), serde_json::json!(3)]);
    }

    #[tokio::test]
    async fn a_hang_is_killed_by_the_watchdog() {
        let dir = tempfile::tempdir().unwrap();
        // It takes the feed and keeps its stdout open, writing nothing.
        let script = fake(
            dir.path(),
            "dd bs=96 count=1 iflag=fullblock 2>/dev/null >/dev/null; exec sleep 60",
        );
        let s = seat();
        let v = Vocoder::spawn(&s.env, &spec(&script), prov()).unwrap();
        let fed = tokio::time::Instant::now();
        v.feed(span(0), &[0; 96]);
        let limit = Duration::from_millis(VOCODER_WATCHDOG_MS + 1_000);
        assert!(until(limit, || !v.alive()).await, "alive after {limit:?}");
        assert!(fed.elapsed() >= Duration::from_millis(VOCODER_WATCHDOG_MS));
        // The note follows the exit.
        assert!(until(Duration::from_secs(5), || !s.vocoder_notes().is_empty()).await);
        let notes = s.vocoder_notes();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("stopped answering"), "{notes:?}");
        assert!(notes[0].contains(NAME), "{notes:?}");
    }

    #[tokio::test]
    async fn finish_publishes_the_speech_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = seat();
        let mut v = Vocoder::spawn(&s.env, &spec(&fake(dir.path(), ECHO)), prov()).unwrap();
        for n in 0..3 {
            v.feed(span(n), &[0; 96]);
        }
        let h = v.finish().expect("a reader");
        h.await.unwrap();
        let mut got = Vec::new();
        s.take(&mut got);
        let spans: Vec<Span> = got.iter().map(|f| f.provenance.span.clone()).collect();
        assert_eq!(spans, [span(0), span(1), span(2)]);
        assert!(!v.alive());
        assert!(s.vocoder_notes().is_empty(), "{:?}", s.vocoder_notes());
    }

    /// The processes whose command line names `script`.
    fn running(script: &Path) -> usize {
        let want = script.to_str().unwrap().as_bytes();
        std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
            .filter(|c| c.windows(want.len()).any(|w| w == want))
            .count()
    }

    #[tokio::test]
    async fn twenty_calls_leave_no_child() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake(dir.path(), ECHO);
        let s = seat();
        for n in 0..20 {
            let mut v = Vocoder::spawn(&s.env, &spec(&script), prov()).unwrap();
            v.feed(span(n), &[0; 96]);
            if let Some(h) = v.finish() {
                s.env.drains.lock().unwrap().push(h);
            }
        }
        let drains: Vec<_> = std::mem::take(&mut *s.env.drains.lock().unwrap());
        for h in drains {
            h.await.unwrap();
        }
        assert!(
            until(Duration::from_secs(5), || running(&script) == 0).await,
            "{} left",
            running(&script)
        );
        assert!(s.vocoder_notes().is_empty(), "{:?}", s.vocoder_notes());
    }

    #[tokio::test]
    async fn a_wrong_sized_feed_is_dropped_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = seat();
        let mut v = Vocoder::spawn(&s.env, &spec(&fake(dir.path(), ECHO)), prov()).unwrap();
        // Sent, the 95 bytes would make one feed with the next one's first byte, and a
        // second from the rest at the end of the input: two frames, the first with
        // this span.
        v.feed(span(0), &[0; 95]);
        v.feed(span(1), &[0; 96]);
        v.finish().expect("a reader").await.unwrap();
        let mut got = Vec::new();
        s.take(&mut got);
        let spans: Vec<Span> = got.iter().map(|f| f.provenance.span.clone()).collect();
        assert_eq!(spans, [span(1)]);
    }

    #[test]
    fn a_program_absent_without_a_row_is_an_error_only_when_required() {
        let ctx = StageContext::new(SourceId("s".into()));
        let e = program(&ctx, 0, "zeta-no-such-vocoder", true).unwrap_err();
        assert!(e.contains("handler zeta-no-such-vocoder not found"), "{e}");
        assert_eq!(program(&ctx, 0, "zeta-no-such-vocoder", false), Ok(None));
    }

    /// The M17 row with its handler made optional and named so no host has it.
    fn optional_row(optional: bool) -> Arc<zeta_core::modes::ModeRow> {
        let mut v: serde_json::Value =
            serde_json::from_str(include_str!("../../../modes/m17_decode.json")).unwrap();
        v["decoder"]["handlers"] = serde_json::json!([{
            "programs": ["zeta-no-such-handler"],
            "optional": optional,
            "install": {"url": "https://example.invalid"}
        }]);
        Arc::new(zeta_core::modes::parse(&v.to_string()).unwrap())
    }

    #[test]
    fn an_optional_handler_absent_is_none() {
        let ctx = StageContext::new(SourceId("s".into())).with_mode(optional_row(true));
        assert_eq!(program(&ctx, 0, "x", false), Ok(None));
        // Required, the same handler absent is the row's error.
        let ctx = StageContext::new(SourceId("s".into())).with_mode(optional_row(false));
        let e = program(&ctx, 0, "x", false).unwrap_err();
        assert!(e.contains("handler zeta-no-such-handler not found"), "{e}");
    }
}
